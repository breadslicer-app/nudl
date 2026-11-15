"""Draws chosen layers of 2 G-code files side by side, coloured by feature.

Usage: python -I scripts/compare_layers.py <a.gcode> <b.gcode> <out.png> <layer> [layer ...]
Layers are 1-based, as Bambu numbers them. Needs Pillow.
"""
import math
import sys
from PIL import Image, ImageDraw

COLORS = {
    "Outer wall": (255, 140, 0), "Inner wall": (255, 215, 80), "Sparse infill": (170, 40, 40),
    "Internal solid infill": (180, 60, 200), "Top surface": (230, 40, 40), "Bottom surface": (90, 90, 220),
    "Bridge": (60, 160, 230), "Gap infill": (255, 255, 255), "Overhang wall": (40, 200, 120),
    "Floating vertical shell": (120, 220, 220), "Brim": (0, 170, 140), "Skirt": (0, 120, 100),
    "Support": (90, 200, 90), "Support interface": (40, 120, 255), "Support transition": (160, 230, 120),
}

def layers(path):
    out, cur, feat, x, y = [], None, None, 0.0, 0.0
    for line in open(path, encoding="utf-8", errors="replace"):
        if line.startswith("; CHANGE_LAYER"):
            cur = []; out.append(cur); continue
        if line.startswith("; FEATURE:"):
            feat = line.split(":", 1)[1].strip(); continue
        if not (line.startswith("G1 ") or line.startswith("G2 ") or line.startswith("G3 ")):
            continue
        nx, ny, e, i, j = x, y, 0.0, 0.0, 0.0
        for w in line.split(";")[0].split()[1:]:
            k, v = w[0], w[1:]
            try:
                if k == "X": nx = float(v)
                elif k == "Y": ny = float(v)
                elif k == "E": e = float(v)
                elif k == "I": i = float(v)
                elif k == "J": j = float(v)
            except ValueError:
                pass
        if cur is not None and e > 0:
            if line.startswith("G1 "):
                if (nx, ny) != (x, y):
                    cur.append((feat, x, y, nx, ny))
            else:
                # Arc around (x + I, y + J); G2 clockwise, G3 counter-clockwise.
                cx, cy = x + i, y + j
                r = math.hypot(x - cx, y - cy)
                a0, a1 = math.atan2(y - cy, x - cx), math.atan2(ny - cy, nx - cx)
                ccw = line.startswith("G3")
                sweep = (a1 - a0) % (2 * math.pi) if ccw else -((a0 - a1) % (2 * math.pi))
                if sweep == 0:
                    sweep = 2 * math.pi if ccw else -2 * math.pi
                steps = max(4, int(abs(sweep) * 16))
                px, py = x, y
                for s in range(1, steps + 1):
                    a = a0 + sweep * s / steps
                    qx, qy = cx + r * math.cos(a), cy + r * math.sin(a)
                    cur.append((feat, px, py, qx, qy))
                    px, py = qx, qy
        x, y = nx, ny
    return out

def bounds(segs):
    xs = [p for s in segs for p in (s[1], s[3])]; ys = [p for s in segs for p in (s[2], s[4])]
    return min(xs), min(ys), max(xs), max(ys)

def main():
    a, b, out = sys.argv[1], sys.argv[2], sys.argv[3]
    picks = [int(v) for v in sys.argv[4:]]
    la, lb = layers(a), layers(b)
    size, pad = 520, 10
    img = Image.new("RGB", (2 * size + 3 * pad, len(picks) * (size + pad) + pad), (25, 25, 28))
    d = ImageDraw.Draw(img)
    for row, n in enumerate(picks):
        sa = la[n - 1] if n <= len(la) else []
        sb = lb[n - 1] if n <= len(lb) else []
        if not (sa or sb):
            continue
        x0, y0, x1, y1 = bounds(sa + sb)
        scale = (size - 20) / max(x1 - x0, y1 - y0, 1e-6)
        for col, segs in enumerate((sa, sb)):
            ox, oy = pad + col * (size + pad) + 10, pad + row * (size + pad) + 10
            d.rectangle([ox - 10, oy - 10, ox + size - 10, oy + size - 10], outline=(70, 70, 75))
            for f, ax, ay, bx, by in segs:
                c = COLORS.get(f, (200, 200, 200))
                d.line([ox + (ax - x0) * scale, oy + (y1 - ay) * scale, ox + (bx - x0) * scale, oy + (y1 - by) * scale], fill=c, width=1)
            d.text((ox - 4, oy - 8), f"{'A' if col == 0 else 'B'} layer {n}", fill=(220, 220, 220))
    img.save(out)
    print(out, "layers:", len(la), len(lb))

main()
