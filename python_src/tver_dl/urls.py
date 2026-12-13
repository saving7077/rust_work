"""TVer URL parsing and validation."""
import re

_EPISODE_RE = re.compile(r"^https?://(?:www\.)?tver\.jp/episodes/(?P<id>[A-Za-z0-9]+)/?(?:[?#].*)?$")


def parse_episode_id(url: str) -> str:
    """Return the episode ID from a TVer episode URL, or raise ValueError."""
    m = _EPISODE_RE.match(url.strip())
    if not m:
        raise ValueError(f"TVer 에피소드 URL이 아닙니다: {url}")
    return m.group("id")
