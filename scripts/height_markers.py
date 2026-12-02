"""`; LAYER_HEIGHT:` markers of two G-code files compared layer by layer:
the first one of each layer (the step from the layer below) and the set of
heights written in the layer (each object's own, re-emitted where it
changes, as Bambu's `GCode::extrude_path` does).

Usage: python -I scripts/height_markers.py <a.gcode|.gcode.3mf> <b.gcode|.gcode.3mf>
Exit 1 when the first markers differ.
"""

import re
import sys
import zipfile


def text(p):
    if p.endswith(".3mf"):
        z = zipfile.ZipFile(p)
        n = next(x for x in z.namelist() if re.fullmatch(r"Metadata/plate_\d+\.gcode", x))
        return z.read(n).decode("utf-8", "replace")
    return open(p, encoding="utf-8", errors="replace").read()


def markers(p):
    layers = {}
    z = None
    cur = None
    for line in text(p).splitlines():
        if line.startswith("; CHANGE_LAYER"):
            cur = []
            z = None
        elif line.startswith("; Z_HEIGHT:") and cur is not None:
            z = round(float(line.split(":")[1]), 3)
            layers[z] = cur
        elif line.startswith("; LAYER_HEIGHT:") and cur is not None:
            cur.append(round(float(line.split(":")[1]), 3))
    return layers


a, b = markers(sys.argv[1]), markers(sys.argv[2])
first = [(z, a[z][:1], b[z][:1]) for z in sorted(set(a) & set(b)) if a[z][:1] != b[z][:1]]
sets = [(z, sorted(set(a[z])), sorted(set(b[z]))) for z in sorted(set(a) & set(b)) if set(a[z]) != set(b[z])]
print(f"layers: {len(a)} vs {len(b)}, only in one: {len(set(a) ^ set(b))}")
print(f"first marker differs at {len(first)} layers {first[:6]}")
print(f"heights written differ at {len(sets)} layers {sets[:6]}")
sys.exit(1 if first or set(a) ^ set(b) else 0)
