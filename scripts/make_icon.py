"""Draw the ViPr app icon.  Needs Pillow.   python scripts/make_icon.py

The mark says what the app does: sound bars on the left turn into lines of text on the right (video / audio
in, text out). It sits on the soft accent blue (#8AB4F8 family) rounded square used across the app.
Output (assets/icon/):
  vipr.svg          vector source (detailed version)
  vipr-small.svg    bolder version for tiny sizes; used for the 18 px logo in the app title bar
  vipr-1024.png     master
  vipr-256.png      used as the window / taskbar icon inside the app
  vipr.ico          Windows icon with 16, 24, 32, 48, 64, 128 and 256 px (embedded into vipr.exe by build.rs)

Every shape is a "pill" (a rounded bar) given as (x0, y0, x1, y1) on a 1024 grid. Sizes under 64 px use
thicker shapes with wider spacing so the glyph stays readable at 16 px. The SVGs leave out the faint
light edge that the PNG and ICO sizes of 64 px and up get.
"""

from __future__ import annotations

import io
import struct
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

OUT = Path(__file__).resolve().parent.parent / "assets" / "icon"

TOP = (166, 201, 253)  # gradient top    (#A6C9FD)
BOTTOM = (98, 142, 230)  # gradient bottom (#628EE6)
INK = (21, 23, 28)  # same dark as the app background (#15171C)
INK_HEX = "#15171C"

MARGIN = 31
RADIUS = 230


def pill_v(
    cx: float, h: float, t: float, cy: float = 512
) -> tuple[float, float, float, float]:
    """Vertical pill centred on (cx, cy): total height h, thickness t."""
    return (cx - t / 2, cy - h / 2, cx + t / 2, cy + h / 2)


def pill_h(
    x0: float, x1: float, cy: float, t: float
) -> tuple[float, float, float, float]:
    """Horizontal pill from x0 to x1 (outer edges) at height cy."""
    return (x0, cy - t / 2, x1, cy + t / 2)


def shapes(small: bool) -> list[tuple[float, float, float, float]]:
    if small:
        t = 96
        bars = [pill_v(cx, h, t) for cx, h in [(210, 300), (362, 580), (514, 400)]]
        lines = [
            pill_h(640, 846, 512 - 176, t),
            pill_h(640, 846, 512, t),
            pill_h(640, 770, 512 + 176, t),
        ]
    else:
        t = 80
        bars = [pill_v(cx, h, t) for cx, h in [(214, 240), (324, 520), (434, 360)]]
        lines = [
            pill_h(556, 826, 512 - 164, t),
            pill_h(556, 826, 512, t),
            pill_h(556, 724, 512 + 164, t),
        ]
    # fill more of the tile (the artwork above is drawn around the centre of the 1024 grid)
    grow = 1.0 if small else 1.2
    return [tuple(512 + (v - 512) * grow for v in shape) for shape in bars + lines]


def lerp(a: int, b: int, t: float) -> int:
    return round(a + (b - a) * t)


def draw(size: int) -> Image.Image:
    """Render one icon at `size` px (4x supersampled, then reduced)."""
    ss = 4
    s = size * ss
    k = s / 1024
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))

    # vertical gradient, clipped to the rounded square
    column = Image.new("RGBA", (1, s))
    cp = column.load()
    for y in range(s):
        t = y / (s - 1)
        cp[0, y] = tuple(lerp(TOP[i], BOTTOM[i], t) for i in range(3)) + (255,)
    grad = column.resize((s, s))
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [MARGIN * k, MARGIN * k, s - MARGIN * k, s - MARGIN * k],
        radius=RADIUS * k,
        fill=255,
    )
    img.paste(grad, (0, 0), mask)

    # the mark
    glyph = Image.new("L", (s, s), 0)
    gd = ImageDraw.Draw(glyph)
    for x0, y0, x1, y1 in shapes(small=size < 64):
        gd.rounded_rectangle(
            [x0 * k, y0 * k, x1 * k, y1 * k],
            radius=min(x1 - x0, y1 - y0) / 2 * k,
            fill=255,
        )

    if size >= 64:
        # a faint light edge under the mark gives it a little depth without a blurry shadow
        lift = ImageChops.offset(glyph, 0, round(8 * k))
        lift = ImageChops.multiply(ImageChops.subtract(lift, glyph), mask)
        light = Image.new("RGBA", (s, s), (255, 255, 255, 0))
        light.putalpha(lift.point(lambda v: v * 70 // 255))
        img = Image.alpha_composite(img, light)
    img.paste(INK + (255,), (0, 0), glyph)

    return img.resize((size, size), Image.LANCZOS)


def png_bytes(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def write_ico(path: Path, sizes: list[int]) -> None:
    """ICO with PNG-compressed entries (Windows Vista and newer)."""
    blobs = [(n, png_bytes(draw(n))) for n in sizes]
    head = struct.pack("<HHH", 0, 1, len(blobs))
    offset = 6 + 16 * len(blobs)
    entries = b""
    data = b""
    for n, blob in blobs:
        entries += struct.pack(
            "<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(blob), offset + len(data)
        )
        data += blob
    path.write_bytes(head + entries + data)


def svg(small: bool) -> str:
    rects = "".join(
        f'<rect x="{x0:.0f}" y="{y0:.0f}" width="{x1 - x0:.0f}" height="{y1 - y0:.0f}" rx="{min(x1 - x0, y1 - y0) / 2:.0f}"/>'
        for x0, y0, x1, y1 in shapes(small)
    )
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        '<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="#{TOP[0]:02X}{TOP[1]:02X}{TOP[2]:02X}"/>'
        f'<stop offset="1" stop-color="#{BOTTOM[0]:02X}{BOTTOM[1]:02X}{BOTTOM[2]:02X}"/></linearGradient></defs>'
        f'<rect x="{MARGIN}" y="{MARGIN}" width="{1024 - 2 * MARGIN}" height="{1024 - 2 * MARGIN}" rx="{RADIUS}" fill="url(#g)"/>'
        f'<g fill="{INK_HEX}">{rects}</g></svg>\n'
    )


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "vipr-1024.png").write_bytes(png_bytes(draw(1024)))
    (OUT / "vipr-256.png").write_bytes(png_bytes(draw(256)))
    write_ico(OUT / "vipr.ico", [16, 24, 32, 48, 64, 128, 256])
    (OUT / "vipr.svg").write_text(svg(small=False), encoding="utf-8")
    (OUT / "vipr-small.svg").write_text(svg(small=True), encoding="utf-8")
    for f in sorted(OUT.iterdir()):
        print(f"{f.name:16} {f.stat().st_size / 1024:7.1f} KB")


if __name__ == "__main__":
    main()
