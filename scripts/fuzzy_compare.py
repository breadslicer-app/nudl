"""Fuzzy skin vs Bambu, layer by layer (#58).

Usage: python -I scripts/fuzzy_compare.py <bambu.gcode.3mf|.gcode> <nudl.gcode.3mf|.gcode> [--table] [--sides]

Per layer, for the outer wall (with its overhang pieces): the filament it extrudes (E, mm) and the area
its loops enclose (mm²; Bambu's G2/G3 arcs sampled). Prints the median ratio
nudl/Bambu of each, the share of layers within ±3 % and ±10 %, the total
outer-wall E, the points per mm of outer wall (how dense the fuzz is) and the
filament grams of both files. With --table, every layer. With --sides, where
the fuzz is (painted fuzzy skin): the outer wall's G-code points by the side
of the layer's box they lie on (+X, -X, +Y, -Y), summed over the layers.
"""

import math
import re
import sys
import zipfile


def gcode_text(path):
    if path.endswith(".3mf"):
        z = zipfile.ZipFile(path)
        name = next(n for n in z.namelist() if re.match(r"Metadata/plate_\d+\.gcode$", n))
        return z.read(name).decode("utf-8", "replace")
    return open(path, encoding="utf-8", errors="replace").read()


def grams(text):
    m = re.search(r"total filament weight \[g\] : ([\d.]+)", text) or re.search(r"filament used \[g\] = ([\d.]+)", text)
    return float(m.group(1)) if m else float("nan")


# Overhang pieces of the outer wall count as outer wall: fuzz moves where the
# overhang split falls, so splitting the loop there would make the areas noise.
OUTER = ("Outer wall", "Overhang wall")
ARG = re.compile(r"([XYZEIJF])(-?[\d.]+)")


def layers(text):
    """{layer index: [outer E, enclosed area, outer length, outer points, [(x, y) G-code points]]}."""
    out = {}
    layer = -1
    feature = ""
    x = y = 0.0
    run = []
    stats = None

    def close_run():
        nonlocal run
        if stats is not None and len(run) >= 3:
            a = 0.0
            for (x0, y0), (x1, y1) in zip(run, run[1:] + run[:1]):
                a += x0 * y1 - x1 * y0
            stats[1] += abs(a) / 2.0
        run = []

    for line in text.splitlines():
        if line.startswith("; CHANGE_LAYER"):
            close_run()
            layer += 1
            stats = out.setdefault(layer, [0.0, 0.0, 0.0, 0, []])
            continue
        if line.startswith("; FEATURE:"):
            feature = line.split(":", 1)[1].strip()
            if feature not in OUTER:
                close_run()
            continue
        if not line or line[0] != "G":
            continue
        cmd = line.split(";", 1)[0].split()
        if not cmd or cmd[0] not in ("G0", "G1", "G2", "G3"):
            continue
        a = {k: float(v) for k, v in ARG.findall(line.split(";", 1)[0])}
        nx, ny = a.get("X", x), a.get("Y", y)
        e = a.get("E", 0.0)
        outer = feature in OUTER and stats is not None
        # E without XY is an unretract, not wall.
        if e > 0 and outer and (nx, ny) != (x, y):
            if not run:
                run.append((x, y))
            pts = [(nx, ny)]
            if cmd[0] in ("G2", "G3") and "I" in a:
                cx, cy = x + a.get("I", 0.0), y + a.get("J", 0.0)
                r = math.hypot(x - cx, y - cy)
                a0 = math.atan2(y - cy, x - cx)
                a1 = math.atan2(ny - cy, nx - cx)
                if cmd[0] == "G3":
                    while a1 <= a0:
                        a1 += 2 * math.pi
                else:
                    while a1 >= a0:
                        a1 -= 2 * math.pi
                n = max(2, int(abs(a1 - a0) * r / 0.2))
                pts = [(cx + r * math.cos(a0 + (a1 - a0) * k / n), cy + r * math.sin(a0 + (a1 - a0) * k / n)) for k in range(1, n + 1)]
                stats[2] += abs(a1 - a0) * r
            else:
                stats[2] += math.hypot(nx - x, ny - y)
            run.extend(pts)
            stats[4].append((nx, ny))
            stats[0] += e
            stats[3] += len(pts)
        elif e <= 0 and (nx, ny) != (x, y):
            close_run()
        x, y = nx, ny
    close_run()
    return out


def sides(lay):
    """Outer wall G-code points per side of each layer's box, summed."""
    count = [0, 0, 0, 0]
    for v in lay.values():
        pts = v[4]
        if not pts:
            continue
        x0, x1 = min(p[0] for p in pts), max(p[0] for p in pts)
        y0, y1 = min(p[1] for p in pts), max(p[1] for p in pts)
        for x, y in pts:
            d = [x1 - x, x - x0, y1 - y, y - y0]
            count[d.index(min(d))] += 1
    return count


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    table = "--table" in sys.argv
    ta, tb = gcode_text(args[0]), gcode_text(args[1])
    la, lb = layers(ta), layers(tb)
    common = sorted(k for k in la if k in lb and la[k][0] > 0 and lb[k][0] > 0)
    re_e = [lb[k][0] / la[k][0] for k in common]
    re_a = [lb[k][1] / la[k][1] for k in common if la[k][1] > 0 and lb[k][1] > 0]

    def med(v):
        v = sorted(v)
        return v[len(v) // 2] if v else float("nan")

    def within(v, tol):
        return 100.0 * sum(1 for r in v if abs(r - 1) <= tol) / max(1, len(v))

    ea, eb = sum(v[0] for v in la.values()), sum(v[0] for v in lb.values())
    pa = sum(v[3] for v in la.values()) / max(1e-9, sum(v[2] for v in la.values()))
    pb = sum(v[3] for v in lb.values()) / max(1e-9, sum(v[2] for v in lb.values()))
    ga, gb = grams(ta), grams(tb)
    print(f"layers {len(la)} / {len(lb)} (compared {len(common)})")
    print(f"outer E per layer: median ratio {med(re_e):.4f}, within 3% {within(re_e, 0.03):.0f}%, within 10% {within(re_e, 0.10):.0f}%")
    print(f"outer area per layer: median ratio {med(re_a):.4f}, within 3% {within(re_a, 0.03):.0f}%, within 10% {within(re_a, 0.10):.0f}%")
    print(f"outer E total: bambu {ea:.1f} nudl {eb:.1f} ({100 * (eb / ea - 1):+.2f}%)")
    print(f"outer points per mm: bambu {pa:.2f} nudl {pb:.2f}")
    print(f"grams: bambu {ga:.2f} nudl {gb:.2f} ({100 * (gb / ga - 1):+.2f}%)")
    if "--sides" in sys.argv:
        print("outer points by side (+X -X +Y -Y): bambu", sides(la), "nudl", sides(lb))
    if table:
        for k in common:
            print(f"{k:4d} E {la[k][0]:8.3f} {lb[k][0]:8.3f}  area {la[k][1]:9.2f} {lb[k][1]:9.2f}")


if __name__ == "__main__":
    main()
