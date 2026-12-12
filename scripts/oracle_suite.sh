#!/usr/bin/env bash
# Slices every test model with nudl and compares it with its Bambu oracle
# (made by scripts/make_test_models.py + scripts/bambu_oracle.sh, see the
# table below), printing the per-feature volumes that differ the most.
#
# Painted supports: paint-* (scripts/make_paint_models.py; Bambu's CLI honours
# `paint_supports` in a 3MF).
#
# Bambu's non-printing parts: vol-* (scripts/make_volume_models.py): an
# infill-density modifier, a walls modifier, negative volumes, a support
# enforcer volume (tree and normal manual supports) and a support blocker.
#
# Bambu's own trees (support_style tree_slim / tree_strong / tree_hybrid,
# `TreeSupport.cpp`): *-slim, *-strong, *-hybrid; *-hybrid-user is the hybrid
# with critical regions only and build plate only (a user's preset). There is
# no oracle for adaptive layers + tree (hybrid in Bambu): its CLI ignores
# adaptive_layer_height.
#
# Several filaments: a fourth field, the slots' colours (`FILAMENTS` for
# bambu_oracle.sh, `--filaments` for nudl). multi-notower is two cubes on two
# filaments with the prime tower off: each change is Bambu's
# `GCode::set_extruder` (#48).
#
# Fuzzy skin (#58): benchy-fuzzy-* per noise type and Arachne mode. Classic
# noise is random in both slicers, so only totals match; the per-layer outer
# wall check is scripts/fuzzy_compare.py. fuzzy-* are blocks with one side
# painted with fuzzy skin (scripts/make_paint_models.py); `fuzzy_compare.py
# --sides` shows where the fuzz is. fuzzy-two: a painted block beside an
# unpainted one with overhangs, which keeps its overhang speeds.
#
# Usage: scripts/oracle_suite.sh [nudl binary] [--make-oracles]
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
nudl="${1:-$here/target/quick-release/nudl.exe}"
make_oracles="${2:-}"
M="$here/.local/models"; O="$here/.local/oracle"; OUT="$here/.local/out/suite"
mkdir -p "$OUT"
# name | model | overrides (key=value, for both slicers) [| filament colours]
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
shelf-hybrid|shelf.stl|enable_support=1 support_style=tree_hybrid
arch-hybrid|arch.stl|enable_support=1 support_style=tree_hybrid
mushroom-hybrid|mushroom.stl|enable_support=1 support_style=tree_hybrid
shelf-slim|shelf.stl|enable_support=1 support_style=tree_slim
arch-slim|arch.stl|enable_support=1 support_style=tree_slim
mushroom-slim|mushroom.stl|enable_support=1 support_style=tree_slim
shelf-strong|shelf.stl|enable_support=1 support_style=tree_strong
arch-strong|arch.stl|enable_support=1 support_style=tree_strong
mushroom-strong|mushroom.stl|enable_support=1 support_style=tree_strong
shelf-hybrid-user|shelf.stl|enable_support=1 support_style=tree_hybrid support_critical_regions_only=1 support_on_build_plate_only=1
mushroom-hybrid-user|mushroom.stl|enable_support=1 support_style=tree_hybrid support_critical_regions_only=1 support_on_build_plate_only=1
paint-slope-enforcer-hybrid|paint-slope-enforcer.3mf|enable_support=1 support_style=tree_hybrid
paint-shelf-blocker-hybrid|paint-shelf-blocker.3mf|enable_support=1 support_style=tree_hybrid
paint-shelf-tree-manual-hybrid|paint-shelf-enforcer.3mf|enable_support=1 support_type=tree(manual) support_style=tree_hybrid
vol-infill|vol-infill.3mf|
vol-walls|vol-walls.3mf|
vol-negative|vol-negative.3mf|
vol-enforcer|vol-enforcer.3mf|enable_support=1 support_type=tree(manual)
vol-enforcer-normal|vol-enforcer.3mf|enable_support=1 support_type=normal(manual)
vol-blocker|vol-blocker.3mf|enable_support=1
multi-notower|two-cubes.3mf|enable_prime_tower=0|#FFFFFF,#E02020
benchy-fuzzy-classic|3DBenchy.stl|fuzzy_skin=external
benchy-fuzzy-perlin|3DBenchy.stl|fuzzy_skin=external fuzzy_skin_noise_type=perlin
benchy-fuzzy-billow|3DBenchy.stl|fuzzy_skin=external fuzzy_skin_noise_type=billow
benchy-fuzzy-ridgedmulti|3DBenchy.stl|fuzzy_skin=external fuzzy_skin_noise_type=ridgedmulti
benchy-fuzzy-voronoi|3DBenchy.stl|fuzzy_skin=external fuzzy_skin_noise_type=voronoi
benchy-fuzzy-arachne|3DBenchy.stl|wall_generator=arachne fuzzy_skin=external
benchy-fuzzy-classic-arachne-extrusion|3DBenchy.stl|wall_generator=arachne fuzzy_skin=external fuzzy_skin_mode=extrusion
benchy-fuzzy-perlin-arachne-displacement|3DBenchy.stl|wall_generator=arachne fuzzy_skin=external fuzzy_skin_noise_type=perlin
benchy-fuzzy-perlin-arachne-extrusion|3DBenchy.stl|wall_generator=arachne fuzzy_skin=external fuzzy_skin_noise_type=perlin fuzzy_skin_mode=extrusion
benchy-fuzzy-perlin-arachne-combined|3DBenchy.stl|wall_generator=arachne fuzzy_skin=external fuzzy_skin_noise_type=perlin fuzzy_skin_mode=combined
fuzzy-side-perlin|fuzzy-side.3mf|fuzzy_skin_noise_type=perlin
fuzzy-side-classic|fuzzy-side.3mf|
fuzzy-split-perlin|fuzzy-split.3mf|fuzzy_skin_noise_type=perlin
fuzzy-side-external-perlin|fuzzy-side.3mf|fuzzy_skin=external fuzzy_skin_noise_type=perlin
fuzzy-two-perlin|fuzzy-two.3mf|fuzzy_skin_noise_type=perlin
"
[ -f "$M/shelf.stl" ] || python -I "$here/scripts/make_test_models.py" "$M" >/dev/null
[ -f "$M/wedge.stl" ] || python -I "$here/scripts/make_arachne_models.py" "$M" >/dev/null
[ -f "$M/fuzzy-two.3mf" ] || python -I "$here/scripts/make_paint_models.py" "$M" >/dev/null
[ -f "$M/vol-blocker.3mf" ] || python -I "$here/scripts/make_volume_models.py" "$M" >/dev/null
echo "$suite" | while IFS='|' read -r name model sets colours; do
  [ -n "$name" ] || continue
  if [ "$make_oracles" = "--make-oracles" ] || [ ! -f "$O/$name/oracle.gcode.3mf" ]; then
    # shellcheck disable=SC2086
    FILAMENTS="$colours" bash "$here/scripts/bambu_oracle.sh" "$M/$model" "$O/$name" $sets >/dev/null
  fi
  args=()
  for kv in $sets; do args+=(--set "$kv"); done
  [ -n "$colours" ] && args+=(--filaments "$colours")
  t=$( { "$nudl" slice "$M/$model" -o "$OUT/$name.gcode.3mf" --bed cool "${args[@]}" | grep -o "total [0-9.]* ms"; } 2>&1 )
  echo "== $name ($t)"
  "$nudl" compare "$O/$name/oracle.gcode.3mf" "$OUT/$name.gcode.3mf" | grep -E "verdict|filament g|retractions|Support|Brim|Skirt|wall mm" | sed 's/^/  /'
done
