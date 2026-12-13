"""Command line entry point: python -m tver_dl <url> [<url> ...]"""
import argparse
import sys
from pathlib import Path

from .downloader import download


def main(argv=None) -> int:
    p = argparse.ArgumentParser(prog="tver_dl", description="TVer 에피소드 다운로더")
    p.add_argument("urls", nargs="+", help="https://tver.jp/episodes/... URL")
    p.add_argument("-o", "--out", type=Path, default=Path("downloads"), help="저장 폴더")
    p.add_argument("-q", "--quality", default="best", help="best 또는 최대 세로 해상도(예: 720)")
    args = p.parse_args(argv)

    failed = 0
    for url in args.urls:
        try:
            print(f"저장됨: {download(url, args.out, args.quality)}")
        except Exception as e:  # keep going on remaining URLs
            failed += 1
            print(f"실패: {url}: {e}", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
