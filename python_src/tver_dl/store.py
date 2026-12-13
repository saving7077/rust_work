"""JSON persistence for settings, download history and favorites."""
import json
from pathlib import Path

PATH = Path.home() / ".tver_dl" / "data.json"

DEFAULTS = {
    "settings": {"folder": str(Path.home() / "Downloads"), "max_concurrent": 5, "quality": "best"},
    "history": [],    # {"title", "url", "path"}
    "favorites": [],  # {"title", "url"}
}


def load() -> dict:
    data = json.loads(json.dumps(DEFAULTS))
    try:
        saved = json.loads(PATH.read_text(encoding="utf-8"))
        data["settings"].update(saved.get("settings", {}))
        data["history"] = saved.get("history", [])
        data["favorites"] = saved.get("favorites", [])
    except (OSError, ValueError):
        pass
    return data


def save(data: dict) -> None:
    PATH.parent.mkdir(parents=True, exist_ok=True)
    PATH.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
