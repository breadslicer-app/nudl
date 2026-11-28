#!/usr/bin/env bash
# md5 of nudl's G-code (and package settings) for A1 / A1 mini cases: run before and after a change and diff;
# the A1 and A1 mini output is pinned (nudl_profile::pinned_output). Usage: scripts/pinned_md5.sh [nudl.exe]
here="$(cd "$(dirname "$0")/.." && pwd)"
N="${1:-${CARGO_TARGET_DIR:-$here/target}/quick-release/nudl.exe}"
M="$here/.local/models"
T=$(mktemp -d)
run() { local name="$1"; shift; "$N" slice "$@" --gcode "$T/$name.gcode" -o "$T/$name.gcode.3mf" >/dev/null 2>&1; printf '%s %s %s\n' "$(md5sum < "$T/$name.gcode" | cut -c1-12)" "$(unzip -p "$T/$name.gcode.3mf" Metadata/project_settings.config | md5sum | cut -c1-8)" "$name"; }
run benchy $M/3DBenchy.stl
run benchy-cool $M/3DBenchy.stl --bed cool
run benchy-sup $M/3DBenchy.stl --set enable_support=1
run shelf-sup $M/shelf.stl --set enable_support=1
run benchy-arachne $M/3DBenchy.stl --set wall_generator=arachne
run mini $M/3DBenchy.stl --machine "Bambu Lab A1 mini 0.4 nozzle"
run multi $M/two-cubes.3mf --filaments "#FFFFFF,#E02020"
run a1-06 $M/shelf.stl --machine "Bambu Lab A1 0.6 nozzle"
rm -rf "$T"
