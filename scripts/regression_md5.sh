#!/usr/bin/env bash
# md5 of nudl's G-code over a wide regression set: scripts/pinned_md5.sh's A1 /
# A1 mini cases, every scripts/oracle_suite.sh case, the multi-filament and
# several-object projects and a 2-plate project (--all-plates). Run with the
# old and the new binary and diff, for a change that must leave output alone:
#   scripts/regression_md5.sh old/nudl.exe > before; scripts/regression_md5.sh > after; diff before after
here="$(cd "$(dirname "$0")/.." && pwd)"
N="${1:-${CARGO_TARGET_DIR:-$here/target}/quick-release/nudl.exe}"
M="$here/.local/models"
T=$(mktemp -d)
run() {
  local name="$1"; shift
  if "$N" slice "$@" --no-check --gcode "$T/$name.gcode" -o "$T/$name.gcode.3mf" >/dev/null 2>&1; then
    # Several plates write no single G-code: their plates' G-code in the package.
    if [ -f "$T/$name.gcode" ]; then sum=$(md5sum < "$T/$name.gcode"); else sum=$(unzip -p "$T/$name.gcode.3mf" "Metadata/plate_*.gcode" | md5sum); fi
    printf '%s %s\n' "${sum:0:12}" "$name"
  else
    printf 'FAILED %s\n' "$name"
  fi
}
run benchy $M/3DBenchy.stl
run benchy-cool $M/3DBenchy.stl --bed cool
run benchy-sup $M/3DBenchy.stl --set enable_support=1
run shelf-sup $M/shelf.stl --set enable_support=1
run benchy-arachne $M/3DBenchy.stl --set wall_generator=arachne
run mini $M/3DBenchy.stl --machine "Bambu Lab A1 mini 0.4 nozzle"
run multi $M/two-cubes.3mf --filaments "#FFFFFF,#E02020"
run a1-06 $M/shelf.stl --machine "Bambu Lab A1 0.6 nozzle"
suite=$(sed -n '/^suite="/,/^"/p' "$here/scripts/oracle_suite.sh" | sed '1d;$d')
while IFS='|' read -r name model sets colours; do
  [ -n "$name" ] || continue
  args=()
  for kv in $sets; do args+=(--set "$kv"); done
  [ -n "$colours" ] && args+=(--filaments "$colours")
  run "suite-$name" "$M/$model" --bed cool "${args[@]}"
done <<< "$suite"
for f in "$M"/*.3mf; do
  case "$(basename "$f")" in obj-*|*.gcode.3mf) continue;; esac
  run "3mf-$(basename "$f" .3mf)" "$f"
done
# A filament change by height on two filaments (no tower, #48).
[ -f "$M/codes2/codes-two.3mf" ] && run codes-two-multi "$M/codes2/codes-two.3mf" --filaments "#FFFFFF,#E02020"
[ -f "$here/.local/oracle/two-plates/model.3mf" ] && run two-plates "$here/.local/oracle/two-plates/model.3mf" --all-plates
rm -rf "$T"
