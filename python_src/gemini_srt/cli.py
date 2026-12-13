"""헤드리스 CLI:  python -m gemini_srt.cli movie.en.srt [-o movie.ko.srt] [-k KEY1 -k KEY2 -k KEY3]

API 키 우선순위: -k/--api-key(여러 번 지정 가능) > 환경변수 GEMINI_API_KEY, GEMINI_API_KEY2, GEMINI_API_KEY3
                 > 저장된 설정(~/.gemini_srt/config.json). 키는 지정한 순서대로 #1→#2→#3 사용.
"""
from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

from . import store
from .srt import default_output
from .translator import DEFAULT_MODEL, TranslateError, Translator, run


def main(argv=None) -> int:
    cfg = store.load()
    ap = argparse.ArgumentParser(description="영어/일본어 SRT -> 한국어 SRT (Gemini)")
    ap.add_argument("input", type=Path, help="원본 .srt")
    ap.add_argument("-o", "--output", type=Path, help="출력 경로 (기본: <이름>.ko.srt)")
    ap.add_argument("-k", "--api-key", action="append", default=[], help="API 키 (최대 3개, 반복 지정)")
    ap.add_argument("--save-keys", action="store_true", help="지정한 키를 설정 파일에 저장")
    ap.add_argument("-m", "--model", default=cfg["model"] or DEFAULT_MODEL)
    ap.add_argument("-b", "--batch-size", type=int, default=cfg["batch"])
    ap.add_argument("-c", "--context-size", type=int, default=cfg["context"], help="0 이면 컨텍스트 미사용")
    ap.add_argument("-d", "--description", default=cfg["description"], help="작품 설명/용어/말투 지시")
    ap.add_argument("-t", "--temperature", type=float, default=cfg["temperature"])
    ap.add_argument("--no-resume", action="store_true", help="이전 진행분 무시하고 처음부터")
    a = ap.parse_args(argv)

    env = [os.environ.get(n) for n in ("GEMINI_API_KEY", "GEMINI_API_KEY2", "GEMINI_API_KEY3")]
    keys = store.clean_keys(a.api_key) or store.clean_keys(env) or store.clean_keys(cfg["api_keys"])
    keys = keys[:store.KEY_SLOTS]
    if not keys:
        print("API 키가 없습니다. -k 로 지정하거나 GUI 에서 저장하세요.", file=sys.stderr)
        return 2
    if not a.input.is_file():
        print(f"파일 없음: {a.input}", file=sys.stderr)
        return 2
    if a.save_keys and a.api_key:
        cfg["api_keys"] = keys + [""] * (store.KEY_SLOTS - len(keys))
        store.save(cfg)

    dst = a.output or default_output(a.input)
    try:
        tr = Translator(keys, a.model, a.batch_size, a.context_size, a.description, a.temperature)
        run(a.input, dst, tr, resume=not a.no_resume)
    except KeyboardInterrupt:
        print("\n중단됨. 같은 명령을 다시 실행하면 이어서 번역합니다.")
        return 130
    except TranslateError as e:
        print(f"오류: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
