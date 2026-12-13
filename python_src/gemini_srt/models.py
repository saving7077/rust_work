"""번역에 쓸 수 있는 Gemini 모델 목록 (낮은 버전 → 최신 순).

API 키로 `models.list()` 를 조회해 텍스트 생성 모델만 추린다. 조회가 안 되면 FALLBACK 을 쓴다.
"""
from __future__ import annotations

import re

# 오프라인/조회 실패 시 목록 (낮은 버전 → 높은 버전)
FALLBACK = [
    "gemini-2.0-flash-lite",
    "gemini-2.0-flash",
    "gemini-2.5-flash-lite",
    "gemini-2.5-flash",
    "gemini-2.5-pro",
    "gemini-3-flash-preview",
    "gemini-3.1-flash-lite",
    "gemini-3.1-pro-preview",
    "gemini-3.5-flash-lite",
    "gemini-3.5-flash",
    "gemini-flash-lite-latest",
    "gemini-flash-latest",
    "gemini-pro-latest",
]

# 자막 번역과 무관한 모델 (음성/이미지/로봇/도구 전용 등)
_EXCLUDE = ("tts", "image", "transcribe", "robotics", "computer-use", "customtools",
            "embedding", "banana", "omni", "live", "audio", "aqa", "imagen", "veo", "learnlm")


def _sort_key(name: str):
    """(별칭 여부, 버전, 등급, 이름): 'latest' 별칭은 맨 뒤, 나머지는 버전 오름차순."""
    m = re.match(r"gemini-(\d+(?:\.\d+)?)", name)
    version = float(m.group(1)) if m else 0.0
    tier = 2 if "pro" in name else 0 if "lite" in name else 1
    return ("latest" in name, version, tier, name)


def is_translation_model(name: str) -> bool:
    name = name.lower()
    return name.startswith("gemini") and not any(x in name for x in _EXCLUDE)


def sort_models(names) -> list[str]:
    bare = {n.removeprefix("models/") for n in names}
    return sorted((n for n in bare if is_translation_model(n)), key=_sort_key)


def fetch_models(api_key: str) -> list[str]:
    """API 에서 generateContent 를 지원하는 Gemini 텍스트 모델 목록 (오름차순). 실패하면 예외."""
    from google import genai

    client = genai.Client(api_key=api_key)
    names = [m.name for m in client.models.list()
             if "generateContent" in (getattr(m, "supported_actions", None) or [])]
    result = sort_models(names)
    if not result:
        raise RuntimeError("사용 가능한 모델이 없습니다.")
    return result
