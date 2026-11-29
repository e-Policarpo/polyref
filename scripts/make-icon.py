"""Draw the Polyref app icon: a thick book with off-white pages on a background
in the classic polyamory flag palette (blue, red, black, gold π).

Usage: python scripts/make-icon.py      (needs Pillow; macOS for .icns via iconutil)
Writes assets/icon.png (1024 px) and assets/AppIcon.icns.
"""

import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets"
SS = 2  # supersampling factor
N = 1024 * SS

# Classic polyamory flag colours
BLUE_TOP, BLUE_BOTTOM = (40, 70, 255), (8, 20, 150)
RED_TOP, RED_BOTTOM = (232, 34, 44), (170, 16, 26)
RED_BACK = (120, 10, 18)
BLACK = (22, 20, 26)
GOLD, GOLD_DARK = (250, 200, 30), (196, 140, 10)
# Paper
PAGE_TOP, PAGE_SIDE, PAGE_LINE = (248, 244, 232), (233, 226, 208), (205, 196, 174)


def s(*v):
    """Scale design coordinates (1024 grid) to the supersampled canvas."""
    return [x * SS for x in v] if len(v) > 1 else v[0] * SS


def vgradient(size, top, bottom):
    w, h = size
    g = Image.new("RGB", (1, h))
    for y in range(h):
        t = y / max(h - 1, 1)
        g.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    return g.resize((w, h))


def rounded_mask(size, box, radius):
    m = Image.new("L", size, 0)
    ImageDraw.Draw(m).rounded_rectangle(box, radius=radius, fill=255)
    return m


def main():
    img = Image.new("RGBA", (N, N), (0, 0, 0, 0))

    # --- background squircle (macOS icon grid: 824 px body, 100 px margin) ---
    bg_box = s(100, 100, 924, 924)
    shadow = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(s(100, 112, 924, 936), radius=s(185), fill=(0, 0, 0, 90))
    img.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(s(14))))
    img.paste(vgradient((N, N), BLUE_TOP, BLUE_BOTTOM), (0, 0), rounded_mask((N, N), bg_box, s(185)))
    # soft top highlight
    hl = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(hl).ellipse(s(-100, -420, 1124, 520), fill=(255, 255, 255, 30))
    hl = hl.filter(ImageFilter.GaussianBlur(s(60)))
    clip = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    clip.paste(hl, (0, 0), rounded_mask((N, N), bg_box, s(185)))
    img.alpha_composite(clip)

    # --- book geometry: front cover F, depth vector D toward upper right ---
    x0, y0, x1, y1 = 232, 288, 640, 812
    dx, dy = 158, -104
    r = 20

    # shadow under the book
    sh = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(sh).polygon(
        [tuple(s(*p)) for p in [(x0 + 20, y1 + 6), (x1 + 10, y1 + 6), (x1 + dx + 10, y1 + dy + 6), (x0 + dx, y1 + dy + 6)]],
        fill=(0, 0, 40, 150),
    )
    img.alpha_composite(sh.filter(ImageFilter.GaussianBlur(s(22))))

    d = ImageDraw.Draw(img)

    # back cover
    d.rounded_rectangle(s(x0 + dx, y0 + dy, x1 + dx, y1 + dy), radius=s(r), fill=RED_BACK)

    # page block (inset from covers)
    pt, pb, pr, pl = y0 + 14, y1 - 14, x1 - 8, x0 + 30
    right_face = [(pr, pt), (pr + dx, pt + dy), (pr + dx, pb + dy), (pr, pb)]
    top_face = [(pl, pt), (pl + dx, pt + dy), (pr + dx, pt + dy), (pr, pt)]
    d.polygon([tuple(s(*p)) for p in right_face], fill=PAGE_SIDE)
    d.polygon([tuple(s(*p)) for p in top_face], fill=PAGE_TOP)
    # page edges: one line per (visible) sheet, parallel to the cover
    sheets = 26
    for i in range(1, sheets):
        t = i / sheets
        ox, oy = dx * t, dy * t
        shade = PAGE_LINE if i % 3 else (190, 180, 156)
        d.line([tuple(s(pr + ox, pt + oy + 3)), tuple(s(pr + ox, pb + oy - 2))], fill=shade, width=s(1) + 1)
        d.line([tuple(s(pl + ox + 3, pt + oy)), tuple(s(pr + ox - 2, pt + oy))], fill=shade, width=s(1) + 1)

    # gold ribbon bookmark hanging out of the pages
    rx = x1 + dx * 0.55
    ry = pb + dy * 0.55
    ribbon = [(rx - 15, ry - 6), (rx + 15, ry - 6), (rx + 15, ry + 96), (rx, ry + 78), (rx - 15, ry + 96)]
    d.polygon([tuple(s(*p)) for p in ribbon], fill=GOLD_DARK)

    # front cover with gradient
    cover = vgradient((s(x1 - x0), s(y1 - y0)), RED_TOP, RED_BOTTOM)
    img.paste(cover, tuple(s(x0, y0)), rounded_mask(cover.size, (0, 0, cover.size[0] - 1, cover.size[1] - 1), s(r)))
    d = ImageDraw.Draw(img)

    # black spine band with gold bands
    spine_w = 62
    spine = Image.new("RGB", (s(spine_w), s(y1 - y0)), BLACK)
    smask = Image.new("L", spine.size, 0)
    ImageDraw.Draw(smask).rounded_rectangle((0, 0, spine.size[0] + s(r), spine.size[1] - 1), radius=s(r), fill=255)
    img.paste(spine, tuple(s(x0, y0)), smask)
    for yy in (y0 + 58, y0 + 74, y1 - 82, y1 - 66):
        d.rectangle(s(x0, yy, x0 + spine_w, yy + 6), fill=GOLD)
    d.line([tuple(s(x0 + spine_w, y0)), tuple(s(x0 + spine_w, y1 - 1))], fill=(0, 0, 0), width=s(3))

    # cover frame
    inset = 22
    d.rounded_rectangle(
        s(x0 + spine_w + inset, y0 + inset, x1 - inset, y1 - inset), radius=s(10), outline=GOLD, width=s(4)
    )

    # gold π medallion
    cx = (x0 + spine_w + x1) / 2
    cy = (y0 + y1) / 2 - 10
    rad = 112
    d.ellipse(s(cx - rad, cy - rad, cx + rad, cy + rad), fill=GOLD)
    d.ellipse(s(cx - rad + 12, cy - rad + 12, cx + rad - 12, cy + rad - 12), fill=RED_BOTTOM)
    font = ImageFont.truetype("/System/Library/Fonts/Supplemental/Times New Roman Bold.ttf", s(200))
    d.text(tuple(s(cx, cy + 6)), "π", font=font, fill=GOLD, anchor="mm")

    # subtle highlight along the cover's top edge
    d.line([tuple(s(x0 + spine_w + 6, y0 + 3)), tuple(s(x1 - r, y0 + 3))], fill=(255, 120, 120), width=s(2))

    icon = img.resize((1024, 1024), Image.LANCZOS)
    OUT.mkdir(exist_ok=True)
    icon.save(OUT / "icon.png")

    # .icns via iconutil
    if shutil.which("iconutil"):
        with tempfile.TemporaryDirectory() as tmp:
            iconset = Path(tmp) / "AppIcon.iconset"
            iconset.mkdir()
            for size in (16, 32, 128, 256, 512):
                icon.resize((size, size), Image.LANCZOS).save(iconset / f"icon_{size}x{size}.png")
                icon.resize((size * 2, size * 2), Image.LANCZOS).save(iconset / f"icon_{size}x{size}@2x.png")
            subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(OUT / "AppIcon.icns")], check=True)
    print("wrote", OUT / "icon.png")


if __name__ == "__main__":
    main()
