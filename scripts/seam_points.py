"""Seam points of a G-code: where each outer-wall loop starts, per layer.

Usage:
  python -I scripts/seam_points.py <a.gcode> [<b.gcode>] [--png out.png] [--rot DEG]

Prints, per file, how many outer-wall loops there are and how the seams are
spread (the spread of seam X/Y over the layers, and how far consecutive
layers' seams move). With two files it also draws both, seen from above and
from the side (Y against Z), into the png. `--rot` turns the second file's
points about the first file's centre (e.g. -90 when Bambu turned the model).
"""

import math
import re
import sys

MOVE = re.compile(r"^G[0-3]\b")
NUM = re.compile(r"([XYZEF])(-?[0-9.]+)")


def seams(path):
    """[(z, x, y)] of every outer-wall loop start."""
    out = []
    x = y = z = 0.0
    feature = ""
    last_extruding = False
    for line in open(path, encoding="utf-8", errors="replace"):
        if line.startswith("; FEATURE:"):
            feature = line.split(":", 1)[1].strip()
            continue
        if not MOVE.match(line):
            continue
        code = line.split(";", 1)[0]
        vals = dict(NUM.findall(code))
        e = float(vals.get("E", 0.0))
        nx, ny = float(vals.get("X", x)), float(vals.get("Y", y))
        if "Z" in vals:
            z = float(vals["Z"])
        extruding = e > 0 and (nx != x or ny != y)
        if not extruding and e == 0 and (nx == x and ny == y):
            # A retraction or a Z hop: not a travel.
            x, y = nx, ny
            continue
        if extruding and not last_extruding and feature == "Outer wall":
            out.append((z, x, y))
        last_extruding = extruding
        x, y = nx, ny
    return out


def stats(name, pts):
    by_z = {}
    for z, x, y in pts:
        by_z.setdefault(round(z, 3), []).append((x, y))
    jumps = []
    zs = sorted(by_z)
    for a, b in zip(zs, zs[1:]):
        for p in by_z[b]:
            jumps.append(min(math.dist(p, q) for q in by_z[a]))
    jumps.sort()
    med = jumps[len(jumps) // 2] if jumps else 0
    p90 = jumps[int(len(jumps) * 0.9)] if jumps else 0
    print(f"{name}: {len(pts)} outer loops on {len(by_z)} layers; seam move layer to layer: "
          f"median {med:.2f} mm, p90 {p90:.2f} mm, >2 mm {sum(j > 2 for j in jumps)}")
    return by_z


def main():
    args = sys.argv[1:]
    png = None
    rot = 0.0
    if "--png" in args:
        i = args.index("--png")
        png = args[i + 1]
        del args[i:i + 2]
    if "--rot" in args:
        i = args.index("--rot")
        rot = float(args[i + 1])
        del args[i:i + 2]
    sets = [seams(p) for p in args]
    if len(sets) == 2 and rot:
        ax = [p[1] for p in sets[0]]
        ay = [p[2] for p in sets[0]]
        bx = [p[1] for p in sets[1]]
        by = [p[2] for p in sets[1]]
        ca = ((min(ax) + max(ax)) / 2, (min(ay) + max(ay)) / 2)
        cb = ((min(bx) + max(bx)) / 2, (min(by) + max(by)) / 2)
        c, s = math.cos(math.radians(rot)), math.sin(math.radians(rot))
        sets[1] = [(z, ca[0] + c * (x - cb[0]) - s * (y - cb[1]), ca[1] + s * (x - cb[0]) + c * (y - cb[1]))
                   for z, x, y in sets[1]]
    for p, s in zip(args, sets):
        stats(p, s)
    if len(sets) == 2:
        # How far each seam of the second file is from the first's on that layer.
        by_z = {}
        for z, x, y in sets[0]:
            by_z.setdefault(round(z, 3), []).append((x, y))
        d = sorted(min((math.dist((x, y), q) for q in by_z.get(round(z, 3), [(1e9, 1e9)])), default=1e9)
                   for z, x, y in sets[1])
        if d:
            print(f"second vs first, same layer: median {d[len(d) // 2]:.2f} mm, "
                  f"within 1 mm {sum(v <= 1 for v in d) / len(d):.0%}, within 3 mm {sum(v <= 3 for v in d) / len(d):.0%}")
    if png:
        from PIL import Image, ImageDraw
        W = 1000
        img = Image.new("RGB", (W * 2, W), (24, 26, 28))
        d = ImageDraw.Draw(img)
        allp = [p for s in sets for p in s]
        x0, x1 = min(p[1] for p in allp), max(p[1] for p in allp)
        y0, y1 = min(p[2] for p in allp), max(p[2] for p in allp)
        z1 = max(p[0] for p in allp)
        span = max(x1 - x0, y1 - y0, 1e-6)
        k = (W - 80) / span
        kz = (W - 80) / max(z1, 1e-6)
        cols = [(255, 140, 20), (80, 200, 255)]
        for s, col in zip(sets, cols):
            for z, x, y in s:
                px, py = 40 + (x - x0) * k, W - 40 - (y - y0) * k
                d.ellipse([px - 2, py - 2, px + 2, py + 2], fill=col)
                qx, qy = W + 40 + (y - y0) * k, W - 40 - z * kz
                d.ellipse([qx - 2, qy - 2, qx + 2, qy + 2], fill=col)
        d.text((10, 10), "top view (X right, Y up); orange = first file, blue = second", fill=(220, 220, 220))
        d.text((W + 10, 10), "side view (Y right, Z up)", fill=(220, 220, 220))
        img.save(png)


if __name__ == "__main__":
    main()
