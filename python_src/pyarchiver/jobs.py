"""여러 항목을 한 번에 처리하는 작업 실행기 + 로그 + 결과 요약 (GUI/CLI 공용, Tk 의존 없음)."""
import logging
import logging.handlers
import os
from dataclasses import dataclass
from typing import Callable, List, Optional

from . import archiver as A

log = logging.getLogger("pyarchiver")


def log_dir() -> str:
    base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~")
    return os.path.join(base, "DanziZIP", "logs")


def setup_logging() -> None:
    """%LOCALAPPDATA%\\DanziZIP\\logs\\pyarchiver.log (회전 로그). 실패해도 앱은 계속 동작한다."""
    if log.handlers:
        return
    log.setLevel(logging.INFO)
    try:
        os.makedirs(log_dir(), exist_ok=True)
        h = logging.handlers.RotatingFileHandler(
            os.path.join(log_dir(), "pyarchiver.log"), maxBytes=512 * 1024,
            backupCount=3, encoding="utf-8")
        h.setFormatter(logging.Formatter("%(asctime)s %(levelname)s %(message)s"))
        log.addHandler(h)
    except OSError:
        log.addHandler(logging.NullHandler())


@dataclass
class Options:
    fmt: str = "zip"
    level: str = "normal"            # fast / normal / max
    password: Optional[str] = None
    conflict: str = "rename"         # overwrite / skip / rename
    separate: bool = False           # 압축: 항목마다 개별 압축 파일
    extract_here: bool = False       # 해제: True=현재 폴더, False=압축 파일 이름의 폴더


@dataclass
class Result:
    name: str
    ok: bool
    message: str = ""     # 실패 사유 또는 부가 설명
    output: str = ""


# (파일별 진행: 완료, 전체, 이름) / (전체 진행: 완료한 작업 수, 전체 작업 수, 작업 이름)
FileProgress = Callable[[int, int, str], None]
OverallProgress = Callable[[int, int, str], None]
# 암호 요청: (압축 파일 이름, 이전 암호가 틀렸는지) -> 암호 또는 None(취소)
AskPassword = Callable[[str, bool], Optional[str]]


def _compress_name(src: str, fmt: str) -> str:
    base = os.path.basename(os.path.abspath(src).rstrip("\\/"))
    if os.path.isfile(src):
        base = os.path.splitext(base)[0] or base
    return base + A.FORMATS[fmt]


def run_compress(sources: List[str], out_dir: str, opt: Options,
                 on_file: Optional[FileProgress] = None,
                 on_overall: Optional[OverallProgress] = None,
                 cancel=None) -> List[Result]:
    """묶어서 하나로, 또는 opt.separate면 항목마다 압축한다."""
    sources = [os.path.abspath(s) for s in sources]
    if opt.separate:
        tasks = [([s], os.path.join(out_dir, _compress_name(s, opt.fmt))) for s in sources]
    else:
        first = sources[0]
        name = _compress_name(first, opt.fmt)
        if len(sources) > 1:  # 'a 외 2개.zip'
            name = name[: -len(A.FORMATS[opt.fmt])] + f" 외 {len(sources) - 1}개" + A.FORMATS[opt.fmt]
        tasks = [(sources, os.path.join(out_dir, name))]
    return _run_compress_tasks(tasks, opt, on_file, on_overall, cancel)


def run_compress_to(sources: List[str], dest: str, opt: Options,
                    on_file: Optional[FileProgress] = None,
                    on_overall: Optional[OverallProgress] = None,
                    cancel=None) -> List[Result]:
    """사용자가 정한 파일 경로(dest) 하나로 모두 묶어 압축한다."""
    return _run_compress_tasks([([os.path.abspath(s) for s in sources], dest)],
                               opt, on_file, on_overall, cancel)


def _run_compress_tasks(tasks, opt, on_file, on_overall, cancel) -> List[Result]:
    results = []
    for i, (srcs, dest) in enumerate(tasks):
        name = os.path.basename(dest)
        if on_overall:
            on_overall(i, len(tasks), name)
        try:
            out = A.create_archive(srcs, dest, opt.fmt, opt.level,
                                   opt.password, opt.conflict, on_file, cancel)
            if out is None:
                results.append(Result(name, True, "이미 있어 건너뜀"))
                log.info("압축 건너뜀(이미 존재): %s", name)
            else:
                results.append(Result(name, True, output=out))
                log.info("압축 완료: %s <- %s", out, srcs)
        except A.Cancelled:
            results.append(Result(name, False, "사용자가 취소했습니다."))
            log.info("압축 취소: %s", name)
            break
        except Exception as ex:  # noqa: BLE001 - 항목별로 실패를 모아 보고한다
            results.append(Result(name, False, A.friendly_error(ex)))
            log.exception("압축 실패: %s", name)
    if on_overall:
        on_overall(len(tasks), len(tasks), "")
    return results


def run_extract(archives: List[str], opt: Options, out_dir: Optional[str] = None,
                on_file: Optional[FileProgress] = None,
                on_overall: Optional[OverallProgress] = None,
                cancel=None, ask_password: Optional[AskPassword] = None,
                only=None) -> List[Result]:
    """여러 압축 파일을 차례로 푼다. out_dir가 없으면 opt.extract_here에 따라 위치를 정한다.
    only를 주면 그 항목(이름/폴더)만 푼다."""
    results = []
    for i, arc in enumerate(archives):
        name = os.path.basename(arc)
        if on_overall:
            on_overall(i, len(archives), name)
        if out_dir:
            dest = out_dir
        elif opt.extract_here:
            dest = os.path.dirname(os.path.abspath(arc))
        else:
            dest = A.archive_stem(arc)
        pw, wrong = opt.password, False
        while True:
            try:
                n, skipped = A.extract_archive(arc, dest, pw, opt.conflict, on_file, cancel,
                                               only)
                msg = f"{n}개 해제" + (f", {skipped}개 건너뜀" if skipped else "")
                results.append(Result(name, True, msg, dest))
                log.info("해제 완료: %s -> %s (%s)", arc, dest, msg)
                break
            except (A.PasswordRequired, A.WrongPassword) as ex:
                if ask_password is None:
                    results.append(Result(name, False, str(ex)))
                    log.warning("암호 오류: %s: %s", arc, ex)
                    break
                pw = ask_password(name, isinstance(ex, A.WrongPassword))
                wrong = True
                if pw is None:
                    results.append(Result(name, False, "암호 입력을 취소했습니다."))
                    break
            except A.Cancelled:
                results.append(Result(name, False, "사용자가 취소했습니다."))
                log.info("해제 취소: %s", arc)
                if on_overall:
                    on_overall(len(archives), len(archives), "")
                return results
            except Exception as ex:  # noqa: BLE001
                results.append(Result(name, False, A.friendly_error(ex)))
                log.exception("해제 실패: %s", arc)
                break
    if on_overall:
        on_overall(len(archives), len(archives), "")
    return results


def run_test(archive: str, password: Optional[str] = None,
             on_file: Optional[FileProgress] = None,
             on_overall: Optional[OverallProgress] = None,
             cancel=None, ask_password: Optional[AskPassword] = None) -> List[Result]:
    """압축 파일 무결성 검사. 암호가 필요하면 ask_password로 다시 묻는다."""
    name = os.path.basename(archive)
    if on_overall:
        on_overall(0, 1, name)
    pw = password
    while True:
        try:
            n = A.test_archive(archive, pw, on_file, cancel)
            log.info("테스트 완료: %s (%d개)", archive, n)
            res = Result(name, True, f"이상 없음 ({n}개 항목)")
            break
        except (A.PasswordRequired, A.WrongPassword) as ex:
            pw = ask_password(name, isinstance(ex, A.WrongPassword)) if ask_password else None
            if pw is None:
                res = Result(name, False, str(ex))
                break
        except A.Cancelled:
            res = Result(name, False, "사용자가 취소했습니다.")
            break
        except Exception as ex:  # noqa: BLE001
            log.exception("테스트 실패: %s", archive)
            res = Result(name, False, A.friendly_error(ex))
            break
    if on_overall:
        on_overall(1, 1, "")
    return [res]


def summarize(results: List[Result]) -> str:
    ok = [r for r in results if r.ok]
    bad = [r for r in results if not r.ok]
    lines = [f"완료: 성공 {len(ok)}개, 실패 {len(bad)}개"]
    for r in ok:
        lines.append(f"  ✔ {r.name}" + (f" — {r.message}" if r.message else ""))
    for r in bad:
        lines.append(f"  ✘ {r.name} — {r.message}")
    return "\n".join(lines)
