#!/usr/bin/env sh
# Copies Breadslicer's UI kit (theme, icons, controls, dialog) and its font into
# apps/gui. Usage: scripts/sync_breadslicer_kit.sh [path to SoulCrafted-Slicer]
set -eu
src="${1:-$HOME/Projects/SoulCrafted-Slicer}/apps/slicer-gui"
dst="$(dirname "$0")/../apps/gui"
cp "$src/ui/kit/theme.slint" "$src/ui/kit/icons.slint" "$src/ui/kit/controls.slint" "$src/ui/kit/dialog.slint" "$dst/ui/kit/"
cp "$src/assets/fonts/NotoSans-Variable.ttf" "$src/assets/fonts/OFL.txt" "$dst/assets/fonts/"
echo "copied from $src"
