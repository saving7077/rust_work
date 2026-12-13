"""SRT 파싱/저장 (순수 파이썬)."""
from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path

TIME_RE = re.compile(
    r"(\d{1,2}:\d{2}:\d{2}[,.]\d{1,3})\s*-->\s*(\d{1,2}:\d{2}:\d{2}[,.]\d{1,3})(.*)"
)


@dataclass
class Entry:
    index: int
    start: str
    end: str
    text: str
    extra: str = ""  # 타임라인 뒤 좌표 등 (X1:... 등)


def parse_srt(content: str) -> list[Entry]:
    content = content.lstrip("﻿").replace("\r\n", "\n").replace("\r", "\n")
    entries: list[Entry] = []
    for block in re.split(r"\n\s*\n", content.strip()):
        lines = block.split("\n")
        # 타임라인 줄 위치 탐색 (번호 줄이 없거나 깨진 경우 대비)
        for i, line in enumerate(lines[:3]):
            m = TIME_RE.search(line)
            if m:
                break
        else:
            continue
        text = "\n".join(lines[i + 1:]).strip("\n")
        entries.append(Entry(len(entries) + 1, m.group(1), m.group(2), text, m.group(3).rstrip()))
    return entries


def format_srt(entries: list[Entry]) -> str:
    out = []
    for n, e in enumerate(entries, 1):
        t = f"{e.start.replace('.', ',')} --> {e.end.replace('.', ',')}{e.extra}"
        out.append(f"{n}\n{t}\n{e.text}\n")
    return "\n".join(out)


def read_text(path: Path) -> str:
    raw = path.read_bytes()
    # utf-16 은 BOM 이 있을 때만 시도 (BOM 없는 영어 ANSI 파일이 utf-16 으로 깨져 읽히는 것 방지)
    encs = ["utf-8-sig"]
    if raw.startswith((b"\xff\xfe", b"\xfe\xff")):
        encs.append("utf-16")
    encs += ["cp949", "shift_jis", "cp1252", "latin-1"]
    for enc in encs:
        try:
            return raw.decode(enc)
        except UnicodeError:
            continue
    return raw.decode("utf-8", errors="replace")


def default_output(src: Path) -> Path:
    """movie.en.srt -> movie.ko.srt"""
    stem = re.sub(r"\.(en|eng|english|ja|jp|jpn|japanese)$", "", src.stem, flags=re.I)
    return src.with_name(f"{stem}.ko.srt")
