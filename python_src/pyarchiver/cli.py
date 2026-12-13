"""명령줄 진입점.

  pyarchiver compress --format 7z --output a.7z file1 file2
  pyarchiver extract --here a.zip b.7z c.tar.gz
"""
import argparse
import getpass
import os
import sys

from . import archiver as A
from . import jobs

# 탐색기 메뉴 동작 -> 압축 형식
SHELL_FORMATS = {"zip": "zip", "7z": "7z", "targz": "tar.gz"}


def _bar(done, total, name):
    if total:
        print(f"\r[{done}/{total}] {name[:60]:<60}", end="", flush=True)


def _ask_password(name, wrong):
    if not sys.stdin or not sys.stdin.isatty():
        return None
    print(f"\n{name}: " + ("암호가 틀렸습니다. " if wrong else "") + "암호가 필요합니다.")
    return getpass.getpass("암호(Enter=취소): ") or None


def _build_parser():
    p = argparse.ArgumentParser(prog="pyarchiver", description="Danzi ZIP 압축 도구")
    sub = p.add_subparsers(dest="cmd")
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--password", help="암호 (7z, ZIP)")
    common.add_argument("--conflict", choices=list(A.CONFLICTS), default="rename",
                        help="같은 이름이 있을 때: overwrite/skip/rename (기본 rename)")

    c = sub.add_parser("compress", parents=[common], help="파일/폴더 압축")
    c.add_argument("paths", nargs="+")
    c.add_argument("-o", "--output", help="출력 파일 경로 (--separate이면 출력 폴더)")
    c.add_argument("-f", "--format", default="zip", choices=list(A.FORMATS))
    c.add_argument("-l", "--level", default="normal", choices=list(A.LEVELS))
    c.add_argument("--separate", action="store_true", help="항목마다 개별 압축 파일 생성")

    e = sub.add_parser("extract", parents=[common], help="압축 해제 (여러 개 가능)")
    e.add_argument("archives", nargs="+")
    g = e.add_mutually_exclusive_group()
    g.add_argument("--here", action="store_true", help="압축 파일이 있는 폴더에 풀기")
    g.add_argument("--folder", action="store_true", help="압축 파일 이름의 폴더에 풀기 (기본)")
    e.add_argument("-o", "--output", help="모든 압축 파일을 이 폴더에 풀기")

    l = sub.add_parser("list", help="압축 파일 내용 보기")
    l.add_argument("archive")
    l.add_argument("--password")

    s = sub.add_parser("shell", help="탐색기 우클릭 메뉴 등록/해제")
    s.add_argument("mode", choices=["install", "uninstall"])

    g = sub.add_parser("gui", help="GUI 실행")
    g.add_argument("paths", nargs="*")

    r = sub.add_parser("shell-run", help="(내부용) 탐색기 메뉴에서 호출")
    r.add_argument("--action", required=True,
                   choices=["zip", "7z", "targz", "here", "folder", "open"])
    r.add_argument("paths", nargs="+")
    return p


def _print_results(results):
    print("\n" + jobs.summarize(results))
    return 0 if all(r.ok for r in results) else 1


def main(argv=None) -> int:
    # pythonw로 실행되면 stdout/stderr가 None이라 print가 예외를 던진다.
    for name in ("stdout", "stderr"):
        if getattr(sys, name) is None:
            setattr(sys, name, open(os.devnull, "w", encoding="utf-8"))
    jobs.setup_logging()
    a = _build_parser().parse_args(argv)
    try:
        if a.cmd is None:
            from .gui import App
            App().mainloop()
        elif a.cmd == "gui":
            from .gui import App
            App(paths=a.paths).mainloop()
        elif a.cmd == "shell-run":
            return _shell_run(a)
        elif a.cmd == "compress":
            opt = jobs.Options(a.format, a.level, a.password, a.conflict, a.separate)
            if a.output and not a.separate:
                out = A.create_archive(a.paths, a.output, a.format, a.level, a.password,
                                       a.conflict, _bar)
                results = [jobs.Result(os.path.basename(a.output), out is not None,
                                       "" if out else "이미 있어 건너뜀", out or "")]
            else:
                out_dir = a.output or os.path.dirname(os.path.abspath(a.paths[0]))
                results = jobs.run_compress(a.paths, out_dir, opt, _bar)
            return _print_results(results)
        elif a.cmd == "extract":
            opt = jobs.Options(conflict=a.conflict, password=a.password, extract_here=a.here)
            results = jobs.run_extract(a.archives, opt, a.output, _bar,
                                       ask_password=_ask_password)
            return _print_results(results)
        elif a.cmd == "list":
            for name, size, is_dir in A.list_archive(a.archive, a.password):
                print(f"{'<DIR>' if is_dir else size:>12}  {name}")
        elif a.cmd == "shell":
            from . import shell
            n = shell.install() if a.mode == "install" else shell.uninstall()
            print(f"우클릭 메뉴 키 {n}개를 {'등록' if a.mode == 'install' else '해제'}했습니다.")
    except A.PasswordRequired:
        print("오류: 암호가 필요합니다. --password를 사용하세요.", file=sys.stderr)
        return 1
    except Exception as ex:  # noqa: BLE001
        jobs.log.exception("명령 실패")
        print(f"오류: {A.friendly_error(ex)}", file=sys.stderr)
        return 1
    return 0


def _shell_run(a) -> int:
    """탐색기에서 선택 수만큼 프로세스가 뜨므로, 경로를 모아 하나의 작업으로 실행한다."""
    from . import ipc
    primary, paths = ipc.collect([os.path.abspath(p) for p in a.paths])
    if not primary:
        return 0  # 다른 인스턴스가 대신 처리한다
    from .gui import App
    App(paths=paths, action=a.action).mainloop()
    return 0
