"""Subtitle helpers: convert WebVTT (TVer's native format) to SRT."""
import re
from pathlib import Path

_TIMING = re.compile(r"^((?:\d+:)?\d{2}:\d{2}\.\d{3})\s*-->\s*((?:\d+:)?\d{2}:\d{2}\.\d{3})")
_TAG = re.compile(r"<[^>]+>")


def _ts(t: str) -> str:
    if t.count(":") == 1:
        t = "00:" + t
    return t.replace(".", ",")


def vtt_to_srt(text: str) -> str:
    """Convert WebVTT text to SRT text. Raises ValueError if no cues are found."""
    cues = []
    for block in re.split(r"\n\s*\n", text.replace("\r\n", "\n").lstrip("﻿")):
        lines = block.strip().split("\n")
        for idx, line in enumerate(lines):
            m = _TIMING.match(line)
            if m:
                body = _TAG.sub("", "\n".join(lines[idx + 1:])).strip()
                if body:
                    cues.append((_ts(m.group(1)), _ts(m.group(2)), body))
                break
    if not cues:
        raise ValueError("자막 큐를 찾지 못했습니다")
    return "\n".join(f"{n}\n{a} --> {b}\n{body}\n" for n, (a, b, body) in enumerate(cues, 1))


def convert_subtitles(video: Path) -> list[Path]:
    """Convert `<video stem>.<lang>.vtt` files next to `video` into .srt.

    The original .vtt is removed only after the .srt is written; files that
    fail to convert are left as-is. Returns the resulting subtitle paths.
    """
    results = []
    # not glob(): titles contain "[id]", which glob treats as a character class
    prefix = video.stem + "."
    for sub in sorted(p for p in video.parent.iterdir() if p.name.startswith(prefix)):
        if sub.suffix.lower() == ".vtt":
            try:
                srt = sub.with_suffix(".srt")
                srt.write_text(vtt_to_srt(sub.read_text(encoding="utf-8")), encoding="utf-8")
            except (ValueError, OSError, UnicodeDecodeError):
                results.append(sub)
            else:
                sub.unlink()
                results.append(srt)
        elif sub.suffix.lower() in (".srt", ".ttml", ".json3", ".srv3", ".ass", ".lrc"):
            results.append(sub)
    return results
