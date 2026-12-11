#!/usr/bin/env bash
# Prints the cargo target dir nudl builds into, with forward slashes: CARGO_TARGET_DIR when set, else what cargo
# resolves for this workspace (a `[build] target-dir` in a .cargo/config.toml included), else <repo>/target.
#
#   target_dir=$(scripts/target_dir.sh)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    dir=$CARGO_TARGET_DIR
else
    dir=$(cd "$root" && cargo metadata --format-version 1 --no-deps --offline 2>/dev/null |
        sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' || true)
    [ -n "$dir" ] || dir=$root/target
fi
printf '%s\n' "$dir" | sed 's#\\\\#/#g; s#\\#/#g'
