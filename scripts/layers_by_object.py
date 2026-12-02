"""Layers and filament per object of a plate, from its G-code alone: each
extrusion goes to the object whose first-layer box (`bbox_objects` of a
package's `Metadata/plate_1.json`, grown by 3 mm) holds its end point, else
to the one whose box centre is nearest. Works on Bambu's and nudl's G-code
alike (relative E, G1/G2/G3), so per-object layer counts can be compared
without object labels.

Usage: python -I scripts/layers_by_object.py <file.gcode.3mf> [boxes.gcode.3mf]
(the boxes come from the first file unless a second is given). Prints, per
object: layers with extrusion, first and last Z, filament mm.
"""
import json

import re
import sys
import zipfile


def gcode_text(path):
    if path.endswith(".3mf"):
        z = zipfile.ZipFile(path)
        name = next(n for n in z.namelist() if n.endswith(".gcode"))
        return z.read(name).decode("utf-8", "replace")
    return open(path, encoding="utf-8", errors="replace").read()


def boxes(path):
    z = zipfile.ZipFile(path)
    name = next(n for n in z.namelist() if re.fullmatch(r"Metadata/plate_\d+\.json", n))
    objs = json.loads(z.read(name))["bbox_objects"]
    return [(o["name"], o["bbox"]) for o in objs]


def owner(bx, x, y):
    inside = [k for k, (_, b) in enumerate(bx) if b[0] - 3 <= x <= b[2] + 3 and b[1] - 3 <= y <= b[3] + 3]
    if len(inside) == 1:
        return inside[0]
    cands = inside or range(len(bx))
    return min(cands, key=lambda k: ((bx[k][1][0] + bx[k][1][2]) / 2 - x) ** 2 + ((bx[k][1][1] + bx[k][1][3]) / 2 - y) ** 2)


def main():
    text = gcode_text(sys.argv[1])
    bx = boxes(sys.argv[2] if len(sys.argv) > 2 else sys.argv[1])
    n = len(bx)
    zs = [set() for _ in range(n)]
    e = [0.0] * n
    word = re.compile(r"([XYZE])(-?[\d.]+)")
    x = y = z = 0.0
    for line in text.splitlines():
        if not line or line[0] != "G":
            continue
        cmd = line.split(";", 1)[0].split()
        if not cmd or cmd[0] not in ("G0", "G1", "G2", "G3"):
            continue
        vals = dict(word.findall(" ".join(cmd[1:])))
        x = float(vals.get("X", x))
        y = float(vals.get("Y", y))
        z = float(vals.get("Z", z))
        de = float(vals.get("E", 0.0))
        if de > 0 and ("X" in vals or "Y" in vals):
            k = owner(bx, x, y)
            zs[k].add(round(z, 3))
            e[k] += de
    for k in range(n):
        s = sorted(zs[k])
        lo = f"{s[0]:.3f}" if s else "-"
        hi = f"{s[-1]:.3f}" if s else "-"
        print(f"{bx[k][0]}: {len(s)} layers, z {lo}..{hi}, {e[k]:.1f} mm filament")


if __name__ == "__main__":
    main()
