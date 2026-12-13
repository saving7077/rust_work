"""압축/해제/목록 핵심 로직 (Tk 의존 없음).

ZIP(zipfile, 암호는 pyzipper AES), 7z(py7zr), TAR(tarfile)을 지원한다.
"""
import copy
import errno
import os
import shutil
import tarfile
import tempfile
import threading
import zipfile
from typing import Callable, Iterable, Optional

try:
    import py7zr
except ImportError:  # 선택적 임포트: 7z 사용 시에만 오류 안내
    py7zr = None
try:
    import pyzipper
except ImportError:
    pyzipper = None

# 형식 이름 -> 확장자
FORMATS = {
    "zip": ".zip",
    "7z": ".7z",
    "tar": ".tar",
    "tar.gz": ".tar.gz",
    "tar.bz2": ".tar.bz2",
    "tar.xz": ".tar.xz",
}
# 압축 수준 이름 -> 숫자(1~9)
LEVELS = {"fast": 1, "normal": 6, "max": 9}
CONFLICTS = ("overwrite", "skip", "rename")

Progress = Callable[[int, int, str], None]  # (완료 수, 전체 수, 현재 항목)

# pyzipper는 zipfile 복사본을 쓰므로 예외 클래스가 따로 있다.
BAD_ZIP = (zipfile.BadZipFile,) + ((pyzipper.zipfile.BadZipFile,) if pyzipper else ())


class Cancelled(Exception):
    """사용자가 작업을 취소했을 때."""


class ArchiveError(Exception):
    """처리할 수 없는 압축 파일/경로 (메시지는 사용자에게 그대로 보여 줄 수 있다)."""


class PasswordRequired(ArchiveError):
    """암호가 걸린 압축 파일인데 암호가 없을 때."""


class WrongPassword(ArchiveError):
    """암호가 틀렸을 때."""


def level_value(level) -> int:
    if isinstance(level, str) and level in LEVELS:
        return LEVELS[level]
    return max(1, min(9, int(level)))


# ---------------------------------------------------------------- 경로 유틸
def unique_path(path: str) -> str:
    """이미 있으면 'name (1).ext'로 바꿔 덮어쓰기를 피한다 (.tar.gz 같은 이중 확장자 지원)."""
    if not os.path.exists(path):
        return path
    low = path.lower()
    for ext in sorted(FORMATS.values(), key=len, reverse=True):
        if low.endswith(ext):
            base, ext = path[: -len(ext)], path[-len(ext):]
            break
    else:
        base, ext = os.path.splitext(path)
    n = 1
    while os.path.exists(f"{base} ({n}){ext}"):
        n += 1
    return f"{base} ({n}){ext}"


def archive_stem(archive: str) -> str:
    """'a/b.tar.gz' -> 'a/b'"""
    base = os.path.abspath(archive)
    low = base.lower()
    for ext in sorted(list(FORMATS.values()) + [".tgz"], key=len, reverse=True):
        if low.endswith(ext):
            return base[: -len(ext)]
    return os.path.splitext(base)[0]


def default_extract_dir(archive: str) -> str:
    """압축 파일 이름의 폴더. 이미 있으면 번호를 붙인다."""
    base = archive_stem(archive)
    out, n = base, 1
    while os.path.exists(out):
        out = f"{base} ({n})"
        n += 1
    return out


def _safe_target(out_dir: str, name: str) -> str:
    """Zip Slip 방지: 해제 위치가 out_dir 밖이면 거부."""
    root = os.path.realpath(out_dir)
    target = os.path.realpath(os.path.join(root, name.replace("\\", "/")))
    if target != root and not target.startswith(root + os.sep):
        raise ArchiveError(f"안전하지 않은 경로가 포함되어 있습니다: {name}")
    return target


def _resolve_conflict(target: str, policy: str):
    """기존 파일과 충돌 시 정책 적용. 쓸 경로를 반환하고, 건너뛰면 None."""
    if os.path.isfile(target):
        if policy == "skip":
            return None
        if policy == "rename":
            return unique_path(target)
    return target


# ---------------------------------------------------------------- 형식 판별
def detect_format(path: str) -> str:
    """파일 시그니처(매직 넘버)를 우선하고, 모호하면 확장자로 판별한다."""
    try:
        with open(path, "rb") as f:
            head = f.read(8)
            f.seek(257)
            ustar = f.read(5)
    except OSError as ex:
        raise ArchiveError(f"파일을 열 수 없습니다: {ex.strerror or ex}") from ex
    low = path.lower()
    if head[:2] == b"PK" and head[2:4] in (b"\x03\x04", b"\x05\x06", b"\x07\x08"):
        return "zip"
    if head[:6] == b"7z\xbc\xaf\x27\x1c":
        return "7z"
    if ustar == b"ustar":
        return "tar"
    if head[:2] == b"\x1f\x8b":
        return "tar.gz"
    if head[:3] == b"BZh":
        return "tar.bz2"
    if head[:6] == b"\xfd7zXZ\x00":
        return "tar.xz"
    # 시그니처가 없는 오래된 tar 등은 확장자로 판단
    for fmt, ext in sorted(FORMATS.items(), key=lambda kv: -len(kv[1])):
        if low.endswith(ext):
            return fmt
    raise ArchiveError("지원하지 않는 압축 형식이거나 손상된 파일입니다.")


def friendly_error(ex: BaseException) -> str:
    """예외를 사용자가 이해할 수 있는 한국어 메시지로 바꾼다."""
    if isinstance(ex, ArchiveError):
        return str(ex)
    if isinstance(ex, Cancelled):
        return "사용자가 취소했습니다."
    if isinstance(ex, PermissionError):
        return "권한이 없어 파일에 접근할 수 없습니다. (다른 프로그램이 사용 중이거나 보호된 폴더일 수 있습니다.)"
    if isinstance(ex, FileNotFoundError):
        return f"파일 또는 폴더를 찾을 수 없습니다: {ex.filename or ''}"
    if isinstance(ex, OSError) and ex.errno == errno.ENOSPC:
        return "디스크 공간이 부족합니다."
    if isinstance(ex, OSError):
        return f"파일 처리 중 오류가 발생했습니다: {ex.strerror or ex}"
    if isinstance(ex, BAD_ZIP + (tarfile.TarError, EOFError)):
        return "압축 파일이 손상되었거나 올바른 형식이 아닙니다."
    if py7zr is not None and isinstance(ex, py7zr.exceptions.ArchiveError):
        return "압축 파일이 손상되었거나 올바른 형식이 아닙니다."
    return f"알 수 없는 오류: {ex}"


# ---------------------------------------------------------------- 압축
def _collect(sources: Iterable[str]):
    """(실제 경로, 압축 내 경로, 디렉터리 여부). 빈 폴더도 보존한다."""
    items = []
    for src in sources:
        src = os.path.abspath(src)
        if not os.path.exists(src):
            raise ArchiveError(f"경로를 찾을 수 없습니다: {src}")
        root = os.path.dirname(src)
        if os.path.isfile(src):
            items.append((src, os.path.basename(src), False))
            continue
        for cur, dirs, files in os.walk(src):
            rel = os.path.relpath(cur, root).replace(os.sep, "/")
            if not dirs and not files:
                items.append((cur, rel, True))
            for f in files:
                items.append((os.path.join(cur, f), f"{rel}/{f}", False))
    return items


def create_archive(sources, dest: str, fmt: str = "zip", level="normal",
                   password: Optional[str] = None, conflict: str = "rename",
                   on_progress: Optional[Progress] = None,
                   cancel: Optional[threading.Event] = None) -> Optional[str]:
    """sources를 dest로 압축하고 저장 경로를 반환한다. conflict='skip'이고 dest가 있으면 None."""
    if fmt not in FORMATS:
        raise ArchiveError(f"알 수 없는 형식: {fmt}")
    if password and fmt.startswith("tar"):
        raise ArchiveError("TAR 형식은 암호를 지원하지 않습니다. ZIP 또는 7z를 사용하세요.")
    if fmt == "7z" and py7zr is None:
        raise ArchiveError("7z를 사용하려면 py7zr가 필요합니다. (pip install py7zr)")
    if fmt == "zip" and password and pyzipper is None:
        raise ArchiveError("ZIP 암호 압축을 사용하려면 pyzipper가 필요합니다. (pip install pyzipper)")
    lv = level_value(level)
    items = _collect(sources)
    dest = os.path.abspath(dest)
    tmp = dest + ".part"
    skip_paths = {dest, tmp}
    items = [i for i in items if os.path.abspath(i[0]) not in skip_paths]
    if not items:
        raise ArchiveError("압축할 항목이 없습니다.")
    if os.path.exists(dest):
        if conflict == "skip":
            return None
        if conflict == "rename":
            dest = unique_path(dest)
            tmp = dest + ".part"
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    total = len(items)

    try:
        _write_archive(items, tmp, fmt, lv, password, total, on_progress, cancel)
        os.replace(tmp, dest)  # 완성된 뒤에만 최종 이름으로 (덮어쓰기 정책 포함)
    except BaseException:
        try:
            os.remove(tmp)
        except OSError:
            pass
        raise
    return dest


def _write_archive(items, tmp, fmt, lv, password, total, on_progress, cancel):
    def step(done, arc):
        if cancel is not None and cancel.is_set():
            raise Cancelled()
        if on_progress:
            on_progress(done, total, arc)

    if fmt == "zip":
        if password:
            out = pyzipper.AESZipFile(tmp, "w", compression=pyzipper.ZIP_DEFLATED,
                                      compresslevel=lv, encryption=pyzipper.WZ_AES)
            out.setpassword(password.encode("utf-8"))
        else:
            out = zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED, compresslevel=lv)
        with out:
            for done, (path, arc, is_dir) in enumerate(items):
                step(done, arc)
                out.write(path, arc + "/" if is_dir else arc)
    elif fmt == "7z":
        filters = [{"id": py7zr.FILTER_LZMA2, "preset": lv}]
        with py7zr.SevenZipFile(tmp, "w", filters=filters, password=password or None) as out:
            if password:
                out.set_encrypted_header(True)  # 파일 이름까지 암호화
            for done, (path, arc, _is_dir) in enumerate(items):
                step(done, arc)
                out.write(path, arc)
    else:
        if fmt == "tar":
            out = tarfile.open(tmp, "w")
        elif fmt == "tar.xz":
            out = tarfile.open(tmp, "w:xz", preset=lv)
        else:
            out = tarfile.open(tmp, "w:" + fmt.split(".")[1], compresslevel=lv)
        with out:
            for done, (path, arc, _is_dir) in enumerate(items):
                step(done, arc)
                out.add(path, arc, recursive=False)
    if on_progress:
        on_progress(total, total, "")


# ---------------------------------------------------------------- 목록
def list_entries(path: str, password: Optional[str] = None):
    """[(이름, 압축 크기 또는 None, 원본 크기, 디렉터리 여부)]. 압축 크기를 알 수 없으면 None."""
    fmt = detect_format(path)
    if fmt == "zip":
        with _open_zip(path, password) as z:
            return [(_zip_name(i), i.compress_size, i.file_size, i.is_dir())
                    for i in z.infolist()]
    if fmt == "7z":
        with _open_7z(path, password) as z:
            return [(i.filename, i.compressed, i.uncompressed or 0, i.is_directory)
                    for i in z.list()]
    with tarfile.open(path) as t:
        return [(m.name, None, m.size, m.isdir()) for m in t.getmembers()]


def list_archive(path: str, password: Optional[str] = None):
    """[(이름, 크기, 디렉터리 여부)]"""
    return [(n, o, d) for n, _c, o, d in list_entries(path, password)]


def _wanted(name: str, only) -> bool:
    """only(이름/폴더 목록)가 주어지면 그 항목과 하위 항목만 대상으로 한다."""
    if only is None:
        return True
    n = name.replace("\\", "/").strip("/")
    return any(n == o or n.startswith(o + "/") for o in only)


def test_archive(path: str, password: Optional[str] = None,
                 on_progress: Optional[Progress] = None,
                 cancel: Optional[threading.Event] = None) -> int:
    """압축 파일 전체를 읽어 무결성(CRC)을 검사한다. 검사한 항목 수를 반환하고, 문제가 있으면 예외."""
    fmt = detect_format(path)
    count = 0
    if fmt == "zip":
        with _open_zip(path, password) as z:
            members = z.infolist()
            if any(m.flag_bits & 1 for m in members) and not password:
                raise PasswordRequired("암호가 필요한 ZIP 파일입니다.")
            for count, m in enumerate(members, 1):
                _check(cancel)
                if on_progress:
                    on_progress(count - 1, len(members), _zip_name(m))
                if m.is_dir():
                    continue
                try:
                    with z.open(m) as f:
                        while f.read(1 << 20):
                            _check(cancel)
                except RuntimeError as ex:
                    if "password" in str(ex).lower():
                        raise WrongPassword("암호가 올바르지 않습니다.") from ex
                    raise
                except BAD_ZIP as ex:
                    if password:
                        raise WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.") from ex
                    raise ArchiveError(f"손상된 항목이 있습니다: {_zip_name(m)}") from ex
    elif fmt == "7z":
        with _open_7z(path, password) as z:
            if z.needs_password() and not password:
                raise PasswordRequired("암호가 필요한 7z 파일입니다.")
            _check(cancel)
            try:
                bad = z.testzip()
            except Exception as ex:  # noqa: BLE001
                if password:
                    raise WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.") from ex
                raise
            if bad:
                raise ArchiveError(f"손상된 항목이 있습니다: {bad}")
            count = len(z.getnames())
    else:
        with tarfile.open(path) as t:
            members = t.getmembers()
            for count, m in enumerate(members, 1):
                _check(cancel)
                if on_progress:
                    on_progress(count - 1, len(members), m.name)
                if m.isfile():
                    f = t.extractfile(m)
                    while f.read(1 << 20):
                        _check(cancel)
    if on_progress:
        on_progress(count, count, "")
    return count


# ---------------------------------------------------------------- 해제
def _zip_name(info: zipfile.ZipInfo) -> str:
    """UTF-8 플래그가 없으면 cp437로 잘못 디코딩된 이름을 CP949로 복원한다."""
    name = info.filename
    if not info.flag_bits & 0x800:
        try:
            name = name.encode("cp437").decode("cp949")
        except (UnicodeEncodeError, UnicodeDecodeError):
            pass
    return name.replace("\\", "/")


def _open_zip(path, password):
    cls = pyzipper.AESZipFile if pyzipper is not None else zipfile.ZipFile
    z = cls(path)
    if password:
        z.setpassword(password.encode("utf-8"))
    return z


def _open_7z(path, password):
    if py7zr is None:
        raise ArchiveError("7z를 사용하려면 py7zr가 필요합니다. (pip install py7zr)")
    try:
        return py7zr.SevenZipFile(path, password=password or None)
    except py7zr.exceptions.PasswordRequired as ex:
        raise PasswordRequired("암호가 필요한 7z 파일입니다.") from ex
    except (py7zr.exceptions.ArchiveError, Exception) as ex:
        if password and not isinstance(ex, (OSError,)):
            raise WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.") from ex
        raise


def extract_archive(path: str, out_dir: str, password: Optional[str] = None,
                    conflict: str = "rename",
                    on_progress: Optional[Progress] = None,
                    cancel: Optional[threading.Event] = None,
                    only=None):
    """path를 out_dir에 푼다. only(이름/폴더 목록)를 주면 그 항목만 푼다.
    (해제한 수, 건너뛴 수)를 반환한다."""
    if conflict not in CONFLICTS:
        raise ArchiveError(f"알 수 없는 충돌 처리 방식: {conflict}")
    fmt = detect_format(path)
    os.makedirs(out_dir, exist_ok=True)
    if fmt == "zip":
        return _extract_zip(path, out_dir, password, conflict, on_progress, cancel, only)
    if fmt == "7z":
        return _extract_7z(path, out_dir, password, conflict, on_progress, cancel, only)
    return _extract_tar(path, out_dir, conflict, on_progress, cancel, only)


def _check(cancel):
    if cancel is not None and cancel.is_set():
        raise Cancelled()


def _extract_zip(path, out_dir, password, conflict, on_progress, cancel, only=None):
    extracted = skipped = 0
    with _open_zip(path, password) as z:
        members = [m for m in z.infolist() if _wanted(_zip_name(m), only)]
        total = len(members)
        if any(m.flag_bits & 1 for m in members) and not password:
            raise PasswordRequired("암호가 필요한 ZIP 파일입니다.")
        for done, m in enumerate(members):
            _check(cancel)
            name = _zip_name(m)
            target = _safe_target(out_dir, name)
            if on_progress:
                on_progress(done, total, name)
            if m.is_dir():
                os.makedirs(target, exist_ok=True)
                continue
            real = _resolve_conflict(target, conflict)
            if real is None:
                skipped += 1
                continue
            os.makedirs(os.path.dirname(real), exist_ok=True)
            try:
                with z.open(m) as src, open(real, "wb") as dst:
                    shutil.copyfileobj(src, dst)
            except RuntimeError as ex:  # zipfile은 암호 오류를 RuntimeError로 알린다
                _drop(real)
                if "password" in str(ex).lower():
                    raise WrongPassword("암호가 올바르지 않습니다.") from ex
                raise
            except BAD_ZIP as ex:
                _drop(real)
                if password:
                    raise WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.") from ex
                raise
            extracted += 1
    if on_progress:
        on_progress(total, total, "")
    return extracted, skipped


def _drop(path):
    try:
        os.remove(path)
    except OSError:
        pass


def _extract_tar(path, out_dir, conflict, on_progress, cancel, only=None):
    extracted = skipped = 0
    with tarfile.open(path) as t:
        members = [m for m in t.getmembers() if _wanted(m.name, only)]
        total = len(members)
        for done, m in enumerate(members):
            _check(cancel)
            target = _safe_target(out_dir, m.name)
            if m.issym() or m.islnk():
                continue  # 링크는 보안상 건너뜀
            if on_progress:
                on_progress(done, total, m.name)
            if m.isdir():
                os.makedirs(target, exist_ok=True)
                continue
            if not m.isfile():
                continue
            real = _resolve_conflict(target, conflict)
            if real is None:
                skipped += 1
                continue
            if real != target:  # 이름 변경: 멤버 사본의 이름만 바꿔 추출
                m = copy.copy(m)
                m.name = os.path.relpath(real, os.path.realpath(out_dir)).replace(os.sep, "/")
            if hasattr(tarfile, "data_filter"):
                t.extract(m, out_dir, filter="data")
            else:
                t.extract(m, out_dir)
            extracted += 1
    if on_progress:
        on_progress(total, total, "")
    return extracted, skipped


def _extract_7z(path, out_dir, password, conflict, on_progress, cancel, only=None):
    """py7zr는 파일 단위 충돌 처리가 없어, 임시 폴더에 푼 뒤 정책을 적용하며 옮긴다."""
    extracted = skipped = 0
    stage = None
    z = _open_7z(path, password)
    try:
        with z:
            if z.needs_password() and not password:
                raise PasswordRequired("암호가 필요한 7z 파일입니다.")
            names = [n for n in z.getnames() if _wanted(n, only)]
            total = len(names)
            for n in names:
                _safe_target(out_dir, n)
            stage = tempfile.mkdtemp(prefix=".pyarchiver_", dir=out_dir)
            state = {"done": 0}

            class CB(py7zr.callbacks.ExtractCallback):
                def report_start_preparation(self): pass
                def report_postprocess(self): pass
                def report_warning(self, message): pass
                def report_update(self, decompressed_bytes): pass

                def report_start(self, processing_file_path, processing_bytes):
                    # py7zr는 콜백 예외를 보고 스레드에서 삼키므로 여기서 중단할 수 없다.
                    if on_progress:
                        on_progress(state["done"], total, processing_file_path)

                def report_end(self, processing_file_path, wrote_bytes):
                    state["done"] += 1

            _check(cancel)  # 7z 해제는 시작 전/후에만 취소를 확인할 수 있다.
            try:
                z.extract(path=stage, targets=None if only is None else names,
                          callback=CB())
                _check(cancel)
            except (Cancelled, ArchiveError):
                raise
            except OSError:
                raise
            except Exception as ex:
                if password:
                    raise WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.") from ex
                raise
        # 임시 폴더 -> 대상 폴더 (충돌 정책 적용)
        for cur, dirs, files in os.walk(stage):
            rel = os.path.relpath(cur, stage)
            tdir = out_dir if rel == "." else os.path.join(out_dir, rel)
            os.makedirs(tdir, exist_ok=True)
            for f in files:
                real = _resolve_conflict(os.path.join(tdir, f), conflict)
                if real is None:
                    skipped += 1
                    continue
                try:
                    os.replace(os.path.join(cur, f), real)  # 같은 볼륨: 덮어쓰며 이동
                except OSError:
                    shutil.move(os.path.join(cur, f), real)
                extracted += 1
    finally:
        if stage:
            shutil.rmtree(stage, ignore_errors=True)
    if on_progress:
        on_progress(total, total, "")
    return extracted, skipped


