"""JSON 설정 저장: ~/.gemini_srt/config.json (API 키 3개 포함, 평문)."""
import json
from pathlib import Path

PATH = Path.home() / ".gemini_srt" / "config.json"
KEY_SLOTS = 3

DEFAULTS = {
    "api_keys": [""] * KEY_SLOTS,  # 순서대로 #1 -> #2 -> #3 사용
    "model": "gemini-3.8-flash",
    "batch": 100,
    "context": 20,
    "temperature": 0.3,
    "outdir": "",
    "description": "",
}


def load() -> dict:
    data = json.loads(json.dumps(DEFAULTS))
    try:
        saved = json.loads(PATH.read_text(encoding="utf-8"))
        data.update({k: v for k, v in saved.items() if k in DEFAULTS})
    except (OSError, ValueError):
        pass
    keys = [str(k).strip() for k in data["api_keys"]][:KEY_SLOTS]
    data["api_keys"] = keys + [""] * (KEY_SLOTS - len(keys))
    return data


def save(data: dict) -> None:
    PATH.parent.mkdir(parents=True, exist_ok=True)
    PATH.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")


def clean_keys(keys) -> list[str]:
    """빈 칸/중복 제거, 순서 유지."""
    out: list[str] = []
    for k in keys:
        k = (k or "").strip().strip('"').strip("'")
        if k and k not in out:
            out.append(k)
    return out
