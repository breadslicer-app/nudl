"""nudl's Windows icon: the noodles mark (ui/main.slint `Mark.noodles`, the
Android launcher icon) in Breadslicer's brand amber on a graphite tile, one
image per size, written as a multi-size .ico (PNG entries).

Small sizes (the tray: 16 px at 100 %, 24 at 150 %, 32 at 200 %) get a
bigger, bolder mark so the noodles stay readable.

    python -I scripts/make_icon.py [out.ico]   (default packaging/windows/nudl.ico)

Needs Pillow.
"""

import io
import struct
import sys
from pathlib import Path

from PIL import Image, ImageDraw

GRAPHITE = (0x17, 0x1A, 0x1D, 255)
AMBER = (0xE2, 0xA7, 0x50, 255)
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SS = 16  # supersampling

# Mark.noodles: three waves on the 24 x 24 grid, each two cubic Béziers.
WAVES = [
    [((3, y), (6, y - 3), (9, y + 3), (12, y)), ((12, y), (15, y - 3), (18, y + 3), (21, y))]
    for y in (7.5, 12.5, 17.5)
]


def bezier(p0, p1, p2, p3, n=48):
    for i in range(n + 1):
        t = i / n
        u = 1 - t
        yield (
            u**3 * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t**3 * p3[0],
            u**3 * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t**3 * p3[1],
        )


def render(size):
    small = size <= 32
    # The mark's scale on the tile and its stroke, in 24-grid units.
    scale, stroke = (0.80, 2.9) if small else (0.66, 2.3)
    margin = 0 if size <= 20 else size / 32
    radius = 0.22
    big = size * SS
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    m = margin * SS
    d.rounded_rectangle((m, m, big - 1 - m, big - 1 - m), radius=(big - 2 * m) * radius, fill=GRAPHITE)
    unit = big / 24
    # Waves 3..21 wide, 4.5..20.5 tall: centre on 12, 12.5 → 12.
    def to_px(p):
        x = (12 + (p[0] - 12) * scale) * unit
        y = (12 + (p[1] - 12.5) * scale) * unit
        return (x, y)

    w = stroke * scale * unit
    for wave in WAVES:
        pts = [to_px(p) for seg in wave for p in bezier(*seg)]
        d.line(pts, fill=AMBER, width=round(w), joint="curve")
        for x, y in (pts[0], pts[-1]):
            d.ellipse((x - w / 2, y - w / 2, x + w / 2, y + w / 2), fill=AMBER)
    return img.resize((size, size), Image.LANCZOS)


def write_ico(images, out):
    pngs = []
    for im in images:
        b = io.BytesIO()
        im.save(b, format="PNG", optimize=True)
        pngs.append(b.getvalue())
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    for im, data in zip(images, pngs):
        s = im.width
        entries += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    out.write_bytes(head + entries + b"".join(pngs))


def main():
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "packaging/windows/nudl.ico"
    write_ico([render(s) for s in SIZES], out)
    print(f"{out}: {', '.join(map(str, SIZES))} px")


if __name__ == "__main__":
    main()
