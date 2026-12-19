"""Generates the Android launcher icons into ../res (run: python tools/make_icon.py).

Design: teal background, white QR "finder" squares + a few data modules, a mint scan line
across the middle. Output:
  res/mipmap-*/ic_launcher.png             legacy icon (rounded square, API < 26 and fallbacks)
  res/mipmap-*/ic_launcher_foreground.png  adaptive foreground (transparent, 108 dp canvas)
  res/mipmap-anydpi-v26/ic_launcher.xml    adaptive icon definition
  res/values/ic_launcher_background.xml    adaptive background colour
Requires Pillow.
"""
import os
from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
RES = os.path.join(HERE, "..", "res")
TEAL_TOP, TEAL_BOTTOM, TEAL_FLAT = (38, 166, 154), (0, 121, 107), "#00897B"
WHITE, MINT = (255, 255, 255, 255), (167, 255, 235, 235)
SS = 4  # supersampling


def motif(size, span):
    """Transparent RGBA layer with the QR motif; `span` = code side as a fraction of the canvas."""
    n = size * SS
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    s = span
    x0 = y0 = (1 - s) / 2
    x1 = y1 = x0 + s
    a = s * 0.42  # finder side
    ring = a * 0.2
    inner = a * 0.44

    def px(v):
        return round(v * n)

    # Rings need holes, so the white shapes are built on an "L" mask and pasted in white.
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    mask = Image.new("L", (n, n), 0)
    m = ImageDraw.Draw(mask)

    def mbox(x, y, w, h, r, v):
        m.rounded_rectangle([px(x), px(y), px(x + w) - 1, px(y + h) - 1], radius=px(r), fill=v)

    for fx, fy in ((x0, y0), (x1 - a, y0), (x0, y1 - a)):
        mbox(fx, fy, a, a, a * 0.16, 255)
        mbox(fx + ring, fy + ring, a - 2 * ring, a - 2 * ring, a * 0.08, 0)
        c = fx + (a - inner) / 2
        mbox(c, fy + (a - inner) / 2, inner, inner, inner * 0.18, 255)
    u = s * 0.11  # data module
    gx, gy = x1 - u, y1 - u
    for dx, dy in ((0, 0), (-1.5, 0), (0, -1.5), (-3, -1.5), (-1.5, -3), (-3, 0), (0, -3)):
        mbox(gx + dx * u, gy + dy * u, u, u, u * 0.2, 255)
    img.paste(Image.new("RGBA", (n, n), WHITE), (0, 0), mask)
    d = ImageDraw.Draw(img)
    # scan line, slightly wider than the code
    ly, th = 0.5, s * 0.045
    d.rounded_rectangle([px(x0 - s * 0.12), px(ly - th / 2), px(x1 + s * 0.12), px(ly + th / 2)],
                        radius=px(th / 2), fill=MINT)
    return img.resize((size, size), Image.LANCZOS)


def legacy(size):
    n = size * SS
    bg = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    grad = Image.new("RGBA", (n, n))
    gd = ImageDraw.Draw(grad)
    for y in range(n):
        t = y / (n - 1)
        gd.line([(0, y), (n, y)], fill=tuple(round(a + (b - a) * t) for a, b in zip(TEAL_TOP, TEAL_BOTTOM)) + (255,))
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, n - 1, n - 1], radius=round(n * 0.22), fill=255)
    bg.paste(grad, (0, 0), mask)
    out = bg.resize((size, size), Image.LANCZOS)
    out.alpha_composite(motif(size, 0.58))
    return out


def main():
    legacy_px = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}
    for name, px in legacy_px.items():
        d = os.path.join(RES, f"mipmap-{name}")
        os.makedirs(d, exist_ok=True)
        legacy(px).save(os.path.join(d, "ic_launcher.png"))
        fg = px * 108 // 48
        motif(fg, 0.46).save(os.path.join(d, "ic_launcher_foreground.png"))
    os.makedirs(os.path.join(RES, "mipmap-anydpi-v26"), exist_ok=True)
    with open(os.path.join(RES, "mipmap-anydpi-v26", "ic_launcher.xml"), "w", encoding="utf-8") as f:
        f.write('<?xml version="1.0" encoding="utf-8"?>\n'
                '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
                '    <background android:drawable="@color/ic_launcher_background"/>\n'
                '    <foreground android:drawable="@mipmap/ic_launcher_foreground"/>\n'
                '</adaptive-icon>\n')
    os.makedirs(os.path.join(RES, "values"), exist_ok=True)
    with open(os.path.join(RES, "values", "ic_launcher_background.xml"), "w", encoding="utf-8") as f:
        f.write('<?xml version="1.0" encoding="utf-8"?>\n<resources>\n'
                f'    <color name="ic_launcher_background">{TEAL_FLAT}</color>\n</resources>\n')
    # 512 px preview (not shipped)
    legacy(512).save(os.path.join(HERE, "icon_preview.png"))


if __name__ == "__main__":
    main()
