"""Download TVer episodes by delegating stream extraction to yt-dlp."""
import threading
from pathlib import Path
from typing import Callable, Optional

import yt_dlp

from .subs import convert_subtitles
from .urls import parse_episode_id


class DownloadCancelled(Exception):
    pass


def download(
    url: str,
    out_dir: Path = Path("downloads"),
    quality: str = "best",
    on_info: Optional[Callable[[dict], None]] = None,
    on_progress: Optional[Callable[[float], None]] = None,
    cancel: Optional[threading.Event] = None,
    on_message: Optional[Callable[[str], None]] = None,
) -> Path:
    """Download one episode into out_dir and return the resulting file path.

    on_info(info) is called once metadata (title, duration, ...) is known.
    on_progress(percent) is called during download. Setting `cancel` aborts
    the download by raising DownloadCancelled.
    """
    parse_episode_id(url)  # validate early
    out_dir.mkdir(parents=True, exist_ok=True)

    def hook(d):
        if cancel is not None and cancel.is_set():
            raise DownloadCancelled()
        if on_progress and d.get("status") == "downloading":
            total = d.get("total_bytes") or d.get("total_bytes_estimate")
            if total:
                on_progress(d["downloaded_bytes"] * 100 / total)
            elif d.get("fragment_count"):
                on_progress(d.get("fragment_index", 0) * 100 / d["fragment_count"])

    opts = {
        "format": "bestvideo*+bestaudio/best" if quality == "best" else f"best[height<={quality}]",
        "outtmpl": str(out_dir / "%(series)s" / "%(title)s [%(id)s].%(ext)s"),
        "merge_output_format": "mp4",
        "noplaylist": True,
        "writesubtitles": True,  # TVer's own subtitles only (no auto-generated)
        "subtitleslangs": ["all"],
        "quiet": True,
        "no_warnings": True,
        "noprogress": True,
        "progress_hooks": [hook],
    }
    try:
        with yt_dlp.YoutubeDL(opts) as ydl:
            info = ydl.extract_info(url, download=False)
            if on_info:
                on_info(info)
            if cancel is not None and cancel.is_set():
                raise DownloadCancelled()
            info = ydl.process_ie_result(info, download=True)
            video = Path(ydl.prepare_filename(info)).with_suffix(".mp4")
            subs = convert_subtitles(video)
            if on_message:
                if subs:
                    on_message("자막 저장: " + ", ".join(s.name for s in subs))
                else:
                    on_message("TVer 자막 없음")
            return video
    except yt_dlp.utils.DownloadError as e:
        if isinstance(getattr(e, "exc_info", (None, None))[1], DownloadCancelled):
            raise DownloadCancelled() from e
        raise
