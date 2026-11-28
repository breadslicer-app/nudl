"""Benchy toolpaths from nudl's G-code as compact per-layer JSON, for a page to replay the slice.

Usage: python -I scripts/web_toolpaths.py <in.gcode> <out.json>
(the corpus file: `nudl slice 3DBenchy.stl --gcode benchy.gcode --end-lift 15`, default profiles)
Coordinates: integers in units of `unit_mm` (0.05 mm), bed coordinates (A1: 256 x 256 mm, origin front left).
Each path: [feature index, x0, y0, dx1, dy1, dx2, dy2, ...]; arcs (G2/G3) are sampled into short chords.
Only extrusion moves; travels, retractions, wipes and the start/end G-code are left out.
"""
import json, math, re, sys

src, dst = sys.argv[1], sys.argv[2]
U = 0.05
num = re.compile(r"([XYZEIJF])(-?[0-9]*\.?[0-9]+)")
features, fidx = [], {}
layers = []
x = y = 0.0
feature = None
in_body = False
cur = None  # current path: [fi, pts]


def q(v):
    return int(round(v / U))


def flush():
    global cur
    if cur and len(cur[1]) >= 2:
        fi, pts = cur
        out = [fi, pts[0][0], pts[0][1]]
        px, py = pts[0]
        for a, b in pts[1:]:
            if a == px and b == py:
                continue
            out += [a - px, b - py]
            px, py = a, b
        if len(out) > 3:
            layers[-1]["paths"].append(out)
    cur = None


for line in open(src, encoding="utf-8", errors="replace"):
    if line.startswith("; CHANGE_LAYER"):
        in_body = True
        flush()
        layers.append({"z": None, "paths": []})
        continue
    if not in_body:
        continue
    if line.startswith("; Z_HEIGHT:"):
        layers[-1]["z"] = float(line.split(":")[1])
        continue
    if line.startswith("; FEATURE:"):
        flush()
        feature = line.split(":", 1)[1].strip()
        if feature not in fidx:
            fidx[feature] = len(features)
            features.append(feature)
        continue
    if line.startswith("; WIPE_START") or line.startswith(";WIPE_START"):
        flush()
        continue
    if line.startswith("; EXECUTABLE_BLOCK_END") or line.startswith("; MACHINE_END_GCODE_START"):
        flush()
        in_body = False
        continue
    c = line.split(";", 1)[0].strip()
    if not c or c[0] != "G":
        continue
    op = c.split()[0]
    if op not in ("G0", "G1", "G2", "G3"):
        continue
    a = {k: float(v) for k, v in num.findall(c)}
    nx, ny = a.get("X", x), a.get("Y", y)
    e = a.get("E", 0.0)
    if e > 0 and feature is not None and ("X" in a or "Y" in a):
        if cur is None or cur[0] != fidx[feature]:
            flush()
            cur = [fidx[feature], [(q(x), q(y))]]
        if op in ("G2", "G3"):
            cx, cy = x + a.get("I", 0.0), y + a.get("J", 0.0)
            r = math.hypot(x - cx, y - cy)
            a0 = math.atan2(y - cy, x - cx)
            a1 = math.atan2(ny - cy, nx - cx)
            if op == "G2":  # clockwise
                if a1 >= a0:
                    a1 -= 2 * math.pi
            else:
                if a1 <= a0:
                    a1 += 2 * math.pi
            # chords within 0.02 mm of the arc
            step = 2 * math.acos(max(-1.0, min(1.0, 1 - 0.02 / r))) if r > 0.02 else math.pi / 4
            n = max(1, int(math.ceil(abs(a1 - a0) / max(step, 1e-3))))
            for i in range(1, n + 1):
                t = a0 + (a1 - a0) * i / n
                cur[1].append((q(cx + r * math.cos(t)), q(cy + r * math.sin(t))))
        else:
            cur[1].append((q(nx), q(ny)))
    elif "X" in a or "Y" in a:
        flush()
    x, y = nx, ny
flush()
layers = [l for l in layers if l["paths"]]
used = sorted({p[0] for l in layers for p in l["paths"]})
remap = {old: new for new, old in enumerate(used)}
features = [features[i] for i in used]
for l in layers:
    for p in l["paths"]:
        p[0] = remap[p[0]]
out = {
    "about": "Toolpaths of 3DBenchy sliced by nudl 0.2.1 with its default A1 profiles (Bambu Lab A1 0.4 nozzle, "
             "0.20mm Standard @BBL A1, Bambu PLA Basic @BBL A1, textured PEI plate). Extrusion moves only, per layer, "
             "in print order. 3DBenchy (3dbenchy.com), by Creative Tools, now NTI Group, "
             "CC0 1.0: these toolpaths are nudl's slice of the unmodified model.",
    "unit_mm": U,
    "bed_mm": [256, 256],
    "path_format": "[feature index, x0, y0, dx1, dy1, ...], integers in unit_mm; deltas from the previous point",
    "features": features,
    "layers": layers,
}
json.dump(out, open(dst, "w"), separators=(",", ":"))
pts = sum((len(p) - 1) // 2 for l in layers for p in l["paths"])
print(len(layers), "layers", sum(len(l["paths"]) for l in layers), "paths", pts, "points", features)
