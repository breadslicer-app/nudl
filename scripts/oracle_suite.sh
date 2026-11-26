#!/usr/bin/env bash
# Slices every test model with nudl and compares it with its Bambu oracle
# (made by scripts/make_test_models.py + scripts/bambu_oracle.sh, see the
# table below), printing the per-feature volumes that differ the most.
#
# Painted supports: paint-* (scripts/make_paint_models.py; Bambu's CLI honours
# `paint_supports` in a 3MF).
#
# Usage: scripts/oracle_suite.sh [nudl binary] [--make-oracles]
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
nudl="${1:-$here/target/quick-release/nudl.exe}"
make_oracles="${2:-}"
M="$here/.local/models"; O="$here/.local/oracle"; OUT="$here/.local/out/suite"
mkdir -p "$OUT"
# name | model | overrides (key=value, for both slicers)
suite="
benchy|3DBenchy.stl|
pin|pin.stl|
shelf-brim|shelf.stl|brim_type=outer_only skirt_loops=2
shelf-sup|shelf.stl|enable_support=1
arch-sup|arch.stl|enable_support=1
mushroom-sup|mushroom.stl|enable_support=1
ledge-sup|ledge.stl|enable_support=1
benchy-sup|3DBenchy.stl|enable_support=1
benchy-arachne|3DBenchy.stl|wall_generator=arachne
wedge-arachne|wedge.stl|wall_generator=arachne
thin-arachne|thin.stl|wall_generator=arachne
shelf-arachne|shelf.stl|wall_generator=arachne
paint-slope-enforcer|paint-slope-enforcer.3mf|enable_support=1
paint-shelf-blocker|paint-shelf-blocker.3mf|enable_support=1
paint-shelf-tree-manual|paint-shelf-enforcer.3mf|enable_support=1 support_type=tree(manual)
paint-shelf-normal-manual|paint-shelf-enforcer.3mf|enable_support=1 support_type=normal(manual)
paint-shelf-split-tree-manual|paint-shelf-split.3mf|enable_support=1 support_type=tree(manual)
"
[ -f "$M/shelf.stl" ] || python -I "$here/scripts/make_test_models.py" "$M" >/dev/null
[ -f "$M/wedge.stl" ] || python -I "$here/scripts/make_arachne_models.py" "$M" >/dev/null
[ -f "$M/paint-shelf-split.3mf" ] || python -I "$here/scripts/make_paint_models.py" "$M" >/dev/null
echo "$suite" | while IFS='|' read -r name model sets; do
  [ -n "$name" ] || continue
  if [ "$make_oracles" = "--make-oracles" ] || [ ! -f "$O/$name/oracle.gcode.3mf" ]; then
    # shellcheck disable=SC2086
    bash "$here/scripts/bambu_oracle.sh" "$M/$model" "$O/$name" $sets >/dev/null
  fi
  args=()
  for kv in $sets; do args+=(--set "$kv"); done
  t=$( { "$nudl" slice "$M/$model" -o "$OUT/$name.gcode.3mf" --bed cool "${args[@]}" | grep -o "total [0-9.]* ms"; } 2>&1 )
  echo "== $name ($t)"
  "$nudl" compare "$O/$name/oracle.gcode.3mf" "$OUT/$name.gcode.3mf" | grep -E "verdict|filament g|retractions|Support|Brim|Skirt|wall mm" | sed 's/^/  /'
done
