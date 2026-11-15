"""Writes the test models nudl compares against Bambu Studio into a folder
(default .local/models): watertight single shells, so both slicers read them
the same way.

- shelf.stl: a T, a slab overhanging a column on both sides (supports).
- arch.stl: two pillars and a flat bridge between them (bridges, supports).
- pin.stl: a tall thin cylinder (Bambu's auto brim).
- mushroom.stl: a stem under a wide round cap (tree supports).
- ledge.stl: a block with a 45/60/75 degree chamfer staircase (overhang angles).

Usage: python scripts/make_test_models.py [out dir]
"""

import math
import os
import struct
import sys


def write_stl(path, tris):
    with open(path, "wb") as f:
        f.write(b"nudl test model".ljust(80, b" "))
        f.write(struct.pack("<I", len(tris)))
        for a, b, c in tris:
            ux, uy, uz = (b[i] - a[i] for i in range(3))
            vx, vy, vz = (c[i] - a[i] for i in range(3))
            n = (uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx)
            ln = math.sqrt(sum(x * x for x in n)) or 1.0
            f.write(struct.pack("<3f", *(x / ln for x in n)))
            for p in (a, b, c):
                f.write(struct.pack("<3f", *p))
            f.write(b"\0\0")


def area2(poly):
    return sum(poly[i][0] * poly[(i + 1) % len(poly)][1] - poly[(i + 1) % len(poly)][0] * poly[i][1]
               for i in range(len(poly)))


def ear_clip(poly):
    """Triangles (index triples) of a simple counter-clockwise polygon."""
    idx = list(range(len(poly)))
    out = []

    def inside(p, a, b, c):
        def s(p1, p2, p3):
            return (p1[0] - p3[0]) * (p2[1] - p3[1]) - (p2[0] - p3[0]) * (p1[1] - p3[1])
        d1, d2, d3 = s(p, a, b), s(p, b, c), s(p, c, a)
        return d1 >= 0 and d2 >= 0 and d3 >= 0

    while len(idx) > 3:
        for k in range(len(idx)):
            i0, i1, i2 = idx[k - 1], idx[k], idx[(k + 1) % len(idx)]
            a, b, c = poly[i0], poly[i1], poly[i2]
            if (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) <= 0:
                continue
            if any(inside(poly[j], a, b, c) for j in idx if j not in (i0, i1, i2)):
                continue
            out.append((i0, i1, i2))
            idx.pop(k)
            break
        else:
            raise ValueError("polygon is not simple")
    out.append(tuple(idx))
    return out


def extrude_xz(profile, y0, y1):
    """A prism: `profile` drawn in the XZ plane (counter-clockwise seen from
    -Y), extruded from y0 to y1."""
    if area2(profile) < 0:
        profile = profile[::-1]
    tris = []
    for i0, i1, i2 in ear_clip(profile):
        p = [profile[i] for i in (i0, i1, i2)]
        # Front cap faces -Y, back cap +Y.
        tris.append(tuple((x, y0, z) for x, z in p))
        tris.append(tuple((x, y1, z) for x, z in (p[0], p[2], p[1])))
    n = len(profile)
    for i in range(n):
        (ax, az), (bx, bz) = profile[i], profile[(i + 1) % n]
        a0, b0, a1, b1 = (ax, y0, az), (bx, y0, bz), (ax, y1, az), (bx, y1, bz)
        tris.append((a0, b1, b0))
        tris.append((a0, a1, b1))
    return tris


def lathe(profile, cx, cy, segments=96):
    """A solid of revolution about the vertical axis through (cx, cy):
    `profile` is a list of (r, z) from the bottom centre (r = 0) up the outside
    to the top centre (r = 0)."""
    tris = []
    ang = [2 * math.pi * k / segments for k in range(segments)]
    ring = lambda r, z: [(cx + r * math.cos(a), cy + r * math.sin(a), z) for a in ang]
    for (r0, z0), (r1, z1) in zip(profile, profile[1:]):
        a, b = ring(r0, z0), ring(r1, z1)
        for k in range(segments):
            k1 = (k + 1) % segments
            if r0 > 0:
                tris.append((a[k], a[k1], b[k1] if r1 > 0 else b[0]))
            if r1 > 0:
                tris.append((a[k] if r0 > 0 else a[0], b[k1], b[k]))
    return tris


def along_y(tris, c=128.0):
    """Turns a model 90 degrees about Z, so its long side runs along Y:
    Bambu's arrange does that on bed slingers like the A1
    (`align_to_y_axis`), and both slicers must see the same thing."""
    return [tuple((2 * c - p[1], p[0], p[2]) for p in t) for t in tris]


def models():
    c = 128.0
    shelf = [(-5, 0), (5, 0), (5, 20), (20, 20), (20, 23), (-20, 23), (-20, 20), (-5, 20)]
    yield "shelf", along_y(extrude_xz([(x + c, z) for x, z in shelf], c - 5, c + 5))
    arch = [(-25, 0), (-15, 0), (-15, 15), (15, 15), (15, 0), (25, 0), (25, 19), (-25, 19)]
    yield "arch", along_y(extrude_xz([(x + c, z) for x, z in arch], c - 6, c + 6))
    yield "pin", lathe([(0, 0), (3, 0), (3, 60), (0, 60)], c, c)
    cap = [(0, 0), (4, 0), (4, 18)]
    for k in range(0, 13):
        t = math.pi / 2 * k / 12
        cap.append((18 * math.cos(t) if k < 12 else 0.0, 18 + 10 * math.sin(t)))
    yield "mushroom", lathe(cap, c, c)
    ledge = [(-20, 0), (20, 0), (20, 10), (20 + 10 / math.tan(math.radians(45)), 20),
             (-20 - 10 / math.tan(math.radians(60)), 20), (-20, 10)]
    yield "ledge", along_y(extrude_xz([(x + c, z) for x, z in ledge], c - 8, c + 8))


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), "..", ".local", "models")
    os.makedirs(out, exist_ok=True)
    for name, tris in models():
        write_stl(os.path.join(out, name + ".stl"), tris)
        print(f"{name}.stl: {len(tris)} triangles")


if __name__ == "__main__":
    main()
