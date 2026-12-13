"""WEBP → PNG/JPEG 변환 로직 (GUI 없음)."""
from pathlib import Path

from PIL import Image

FORMATS = {"PNG": ".png", "JPEG": ".jpg"}


def collect_webp(folder):
    """폴더 안(하위 폴더 제외)의 .webp 파일 목록."""
    return sorted(
        p for p in Path(folder).iterdir() if p.is_file() and p.suffix.lower() == ".webp"
    )


def unique_path(path):
    """이미 있으면 'name (1).ext' 식으로 덮어쓰기를 피한다."""
    if not path.exists():
        return path
    n = 1
    while True:
        cand = path.with_name(f"{path.stem} ({n}){path.suffix}")
        if not cand.exists():
            return cand
        n += 1


def convert_one(src, out_dir, fmt, quality=95):
    """한 파일을 변환하고 출력 경로를 돌려준다."""
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    out = unique_path(out_dir / (Path(src).stem + FORMATS[fmt]))
    with Image.open(src) as im:
        im.seek(0)  # 애니메이션 WEBP 는 첫 프레임만
        im.load()
        if fmt == "JPEG":
            if im.mode in ("RGBA", "LA", "P"):
                rgba = im.convert("RGBA")
                bg = Image.new("RGB", rgba.size, (255, 255, 255))
                bg.paste(rgba, mask=rgba.getchannel("A"))
                im = bg
            else:
                im = im.convert("RGB")
            im.save(out, "JPEG", quality=quality, optimize=True)
        else:
            im.save(out, "PNG", optimize=True)
    return out
