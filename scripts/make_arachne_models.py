"""Writes the thin-wall test models for Arachne (variable-width walls).

Usage: python -I scripts/make_arachne_models.py <out dir>

- wedge.stl: a 40 mm long wedge whose width tapers from 0.2 to 3 mm, 8 mm
  tall: every wall count from a single thin line to full walls with infill.
- thin.stl: text-like strokes on a common base plate: ribs 0.3 to 1.3 mm wide,
  a zigzag stroke 0.6 mm wide and a 0.8 mm "E", 6 mm tall (the base is 1 mm).

Long sides run along Y, as Bambu's arrange turns them on the A1.
"""

import os
import struct
import sys


def tri_area2(a, b, c):
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def ccw(poly):
    s = sum(poly[i][0] * poly[(i + 1) % len(poly)][1] - poly[(i + 1) % len(poly)][0] * poly[i][1]
            for i in range(len(poly)))
    return poly if s > 0 else poly[::-1]


def inside(p, a, b, c):
    return tri_area2(a, b, p) >= 0 and tri_area2(b, c, p) >= 0 and tri_area2(c, a, p) >= 0


def ear_clip(poly):
    """Triangulates a simple counter-clockwise polygon."""
    idx = list(range(len(poly)))
    out = []
    guard = 0
    while len(idx) > 3 and guard < 100000:
        guard += 1
        for k in range(len(idx)):
            i0, i1, i2 = idx[k - 1], idx[k], idx[(k + 1) % len(idx)]
            a, b, c = poly[i0], poly[i1], poly[i2]
            if tri_area2(a, b, c) <= 0:
                continue
            if any(inside(poly[j], a, b, c) for j in idx if j not in (i0, i1, i2)):
                continue
            out.append((i0, i1, i2))
            idx.pop(k)
            break
    out.append(tuple(idx))
    return out


def prism(poly, z0, z1):
    """Triangles of a vertical prism over a simple polygon (mm)."""
    poly = ccw(poly)
    tris = []
    for (i, j, k) in ear_clip(poly):
        a, b, c = poly[i], poly[j], poly[k]
        tris.append(((a[0], a[1], z1), (b[0], b[1], z1), (c[0], c[1], z1)))
        tris.append(((a[0], a[1], z0), (c[0], c[1], z0), (b[0], b[1], z0)))
    n = len(poly)
    for i in range(n):
        p, q = poly[i], poly[(i + 1) % n]
        tris.append(((p[0], p[1], z0), (q[0], q[1], z0), (q[0], q[1], z1)))
        tris.append(((p[0], p[1], z0), (q[0], q[1], z1), (p[0], p[1], z1)))
    return tris


def write_stl(path, tris):
    with open(path, "wb") as f:
        f.write(b"nudl arachne test".ljust(80, b" "))
        f.write(struct.pack("<I", len(tris)))
        for t in tris:
            f.write(struct.pack("<3f", 0, 0, 0))
            for v in t:
                f.write(struct.pack("<3f", *v))
            f.write(b"\0\0")


def rect(x0, y0, x1, y1):
    return [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]


def main(out):
    os.makedirs(out, exist_ok=True)
    # Wedge along Y: 0.2 mm wide at y = 0, 3 mm at y = 40.
    wedge = [(-0.1, 0.0), (0.1, 0.0), (1.5, 40.0), (-1.5, 40.0)]
    write_stl(os.path.join(out, "wedge.stl"), prism(wedge, 0.0, 8.0))

    tris = prism(rect(-12.0, -2.0, 12.0, 24.0), 0.0, 1.0)
    x = -11.0
    for w in (0.3, 0.45, 0.6, 0.8, 1.0, 1.3):
        tris += prism(rect(x, 0.0, x + w, 20.0), 1.0, 6.0)
        x += w + 1.5
    # Zigzag stroke 0.6 mm wide.
    pts = [(1.0 + 1.5 * i, 0.0 if i % 2 == 0 else 3.0) for i in range(6)]
    half = 0.3
    left, right = [], []
    for i, (px, py) in enumerate(pts):
        a = pts[max(i - 1, 0)]
        b = pts[min(i + 1, len(pts) - 1)]
        dx, dy = b[0] - a[0], b[1] - a[1]
        ln = (dx * dx + dy * dy) ** 0.5
        nx, ny = -dy / ln, dx / ln
        left.append((px + nx * half, py + ny * half))
        right.append((px - nx * half, py - ny * half))
    zig = [(x, y + 4.0) for (x, y) in left + right[::-1]]
    tris += prism(zig, 1.0, 6.0)
    # An "E" with 0.8 mm strokes, 6 x 9 mm.
    s = 0.8
    e = [(2.0, 10.0), (8.0, 10.0), (8.0, 10.0 + s), (2.0 + s, 10.0 + s), (2.0 + s, 14.5 - s / 2),
         (6.5, 14.5 - s / 2), (6.5, 14.5 + s / 2), (2.0 + s, 14.5 + s / 2), (2.0 + s, 19.0 - s),
         (8.0, 19.0 - s), (8.0, 19.0), (2.0, 19.0)]
    tris += prism(e, 1.0, 6.0)
    write_stl(os.path.join(out, "thin.stl"), tris)
    print("wrote wedge.stl, thin.stl")


if __name__ == "__main__":
    main(sys.argv[1])
