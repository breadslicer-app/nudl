"""Where a G-code retracts: counts retractions by the feature printed before
and the one printed after, for one or more files side by side.

Usage: python -I scripts/retraction_contexts.py <a.gcode> [<b.gcode> ...]
"""

import re
import sys
from collections import Counter

E = re.compile(r"\bE(-?[0-9.]+)")


def contexts(path):
    out = Counter()
    feature = "start"
    pending = None
    for line in open(path, encoding="utf-8", errors="replace"):
        if line.startswith("; FEATURE:"):
            feature = line.split(":", 1)[1].strip()
            continue
        if line.startswith("; WIPE_START"):
            continue
        if not line.startswith(("G1", "G2", "G3")):
            continue
        m = E.search(line.split(";", 1)[0])
        if not m:
            continue
        e = float(m.group(1))
        has_xy = " X" in line or " Y" in line
        if e < 0 and not has_xy and pending is None:
            pending = feature
        elif e > 0 and has_xy and pending is not None:
            out[(pending, feature)] += 1
            pending = None
    return out


def main():
    files = sys.argv[1:]
    counts = [contexts(f) for f in files]
    keys = sorted(set().union(*counts), key=lambda k: -max(c[k] for c in counts))
    print("  ".join(f"{i}:{f[-40:]}" for i, f in enumerate(files)))
    for k in keys[:25]:
        print(f"{k[0][:22]:>22} -> {k[1][:22]:<22} " + " ".join(f"{c[k]:>6}" for c in counts))
    print(f"{'total':>48} " + " ".join(f"{sum(c.values()):>6}" for c in counts))


if __name__ == "__main__":
    main()
