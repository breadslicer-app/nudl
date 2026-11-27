#!/usr/bin/env bash
# Slices a model with the installed Bambu Studio CLI, using nudl's bundled A1
# profiles, and unpacks the result as the reference ("oracle") nudl is
# compared against. Prints the wall time and Bambu's own stage timings.
# PROFILES=<dir> takes another flattened set instead (e.g. the A1 mini's, from
# `nudl profiles import bundled <dir> "Bambu Lab A1 mini 0.4 nozzle" "0.20mm Standard @BBL A1M"
# "Bambu PLA Basic @BBL A1M"`).
#
# Usage: scripts/bambu_oracle.sh <model.stl> <out dir> [key=value...] [extra Bambu CLI args...]
# Each key=value overrides that option in the profile written for Bambu (the
# same keys `nudl slice --set` takes), e.g. enable_support=1 brim_type=no_brim.
# Multi-filament: FILAMENTS="#FFFFFF,#E02020,..." loads that many copies of the
# bundled filament, one per colour (the model can be a 3MF whose objects or
# parts carry Bambu's `extruder` metadata; see scripts/make_multi_models.py).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
model="$1"; out="$2"; shift 2
overrides=()
while [ $# -gt 0 ] && [[ "$1" == *=* ]] && [[ "$1" != -* ]]; do overrides+=("$1"); shift; done
bambu="${BAMBU_STUDIO:-/c/Program Files/Bambu Studio/bambu-studio.exe}"
mkdir -p "$out/profiles"
# Bambu's CLI only accepts a process preset for a printer whose name it lists,
# and only when the files say they are system presets.
colours="${FILAMENTS:-}"
python -I - "${PROFILES:-$here/profiles/bbl-a1-0.4}" "$out/profiles" "$colours" "${overrides[@]}" <<'PY'
import json, os, sys
src, dst, colours = sys.argv[1], sys.argv[2], sys.argv[3]
sets = dict(a.split("=", 1) for a in sys.argv[4:])
for f in ("machine.json", "process.json", "filament.json"):
    d = json.load(open(os.path.join(src, f), encoding="utf-8"))
    if f == "process.json":
        d.update(sets)
    d["from"] = "system"
    d["type"] = {"machine.json": "machine", "process.json": "process", "filament.json": "filament"}[f]
    json.dump(d, open(os.path.join(dst, f), "w", encoding="utf-8"), indent=1)
    if f == "filament.json" and colours:
        for i, c in enumerate(colours.split(","), start=1):
            d["filament_colour"] = [c]
            json.dump(d, open(os.path.join(dst, f"filament_{i}.json"), "w", encoding="utf-8"), indent=1)
PY
filaments="profiles/filament.json"
if [ -n "$colours" ]; then
    n=$(echo "$colours" | tr ',' '
' | wc -l)
    filaments=$(seq 1 "$n" | sed 's#.*#profiles/filament_&.json#' | paste -sd';')
fi
ext="${model##*.}"
cp "$model" "$out/model.$ext"
start=$(date +%s.%N)
( cd "$out" && "$bambu" --slice 0 --load-settings "profiles/machine.json;profiles/process.json" \
    --load-filaments "$filaments" "$@" --export-3mf oracle.gcode.3mf --outputdir . "model.$ext" > cli.log 2>&1 ) || true
end=$(date +%s.%N)
python -I - "$out" "$start" "$end" <<'PY'
import json, os, sys, zipfile
out, start, end = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
r = json.load(open(os.path.join(out, "result.json")))
print(f"bambu: {r['error_string']}  wall {end - start:.2f} s")
for p in r.get("sliced_plates", []):
    keys = ("sliced_time", "make_perimeters_time", "infill_time", "generate_support_material_time")
    print("  " + ", ".join(f"{k}={p.get(k)} ms" for k in keys) + f", export_time={r['export_time']} ms")
    grams = ", ".join(f"{f['total_used_g']:.2f}" for f in p["filaments"])
    print(f"  estimate {p['total_predication']:.0f} s, filament {grams} g")
z = zipfile.ZipFile(os.path.join(out, "oracle.gcode.3mf"))
z.extractall(os.path.join(out, "unpacked"))
PY
