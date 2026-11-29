#!/usr/bin/env bash
# Builds a nudl release from this checkout: the Windows installer and the signed Android APK, named after the
# workspace version ([workspace.package] in Cargo.toml: X.Y.Z, or X.Y.Z-dev.N for a dev build), and prints their
# SHA-256. With --publish it uploads them as GitHub release vX.Y.Z (a dev build as a pre-release) with `gh`.
#
#   scripts/release.sh [--out <dir>] [--skip-windows] [--skip-android] [--publish --notes <file.md>] [--repo owner/repo]
#
# --notes: the release notes, in English, with one or more of `## What's new`, `## Improvements`, `## Fixes`
# (the Discord announcement shows those sections; .github/workflows/discord.yml). A `## Downloads` section with
# both files is appended. Required to publish X.Y.Z; a dev build without it gets a one-line note.
#
# Out: <dir>/nudl-<version>-windows-x64-setup.exe and <dir>/nudl-<version>-android-arm64.apk (default dir:
# <target dir>/dist). Windows: `cargo build --release --locked -p nudl-gui`, then the same for `-p nudl-cli` (apart:
# built together, Slint's features unify and the bridge's tray would carry the app's Skia), then Inno Setup 6
# (ISCC.exe on the PATH or in %LOCALAPPDATA%\Programs\Inno Setup 6) on packaging/windows/nudl.iss, with the
# Visual C++ runtime beside the exes. Android: `scripts/build_android.sh --abi arm64 --release` (the release key,
# see that script). The app's updater (apps/gui/src/update.rs) finds both by these names and checks the SHA-256
# GitHub keeps for each asset. Nothing is published without --publish, and a tag that exists is never moved.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
target_dir=${CARGO_TARGET_DIR:-$root/target}
out=
windows=1
android=1
publish=0
notes=
repo=breadslicer-app/nudl
while [ $# -gt 0 ]; do
    case "$1" in
        --out) out=$2; shift 2 ;;
        --skip-windows) windows=0; shift ;;
        --skip-android) android=0; shift ;;
        --publish) publish=1; shift ;;
        --notes) notes=$2; shift 2 ;;
        --repo) repo=$2; shift 2 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done
[ -n "$out" ] || out=$target_dir/dist

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-dev\.[0-9]+)?$ ]]; then
    echo "the workspace version \"$version\" is not X.Y.Z or X.Y.Z-dev.N" >&2
    exit 1
fi
# Checked before building, so a missing note doesn't cost a full build.
if [ "$publish" = 1 ]; then
    if [ -n "$notes" ]; then
        [ -f "$notes" ] || { echo "--notes: no file $notes" >&2; exit 2; }
        grep -qE "^## (What's new|Improvements|Fixes)[[:space:]]*$" "$notes" || {
            echo "--notes: $notes has none of the sections ## What's new, ## Improvements, ## Fixes" >&2; exit 2; }
    elif [[ "$version" != *-dev.* ]]; then
        echo "--publish of $version needs --notes <file.md> (## What's new / ## Improvements / ## Fixes, in English)" >&2
        exit 2
    fi
fi
numbers=${version%%-*}.0
echo "== nudl $version"
if [ -n "$(git -C "$root" status --porcelain --untracked-files=no 2>/dev/null)" ]; then
    echo "warning: the checkout has uncommitted changes; they go into the build" >&2
fi
mkdir -p "$out"
files=()

if [ "$windows" = 1 ]; then
    echo "== Windows: nudl-gui, nudl, nudl-bridge (release)"
    # Two builds: together, cargo unifies Slint's features and nudl-bridge.exe's tray (software renderer only)
    # would link the app's Skia renderer too.
    CARGO_TARGET_DIR=$target_dir cargo build --manifest-path "$root/Cargo.toml" --release --locked -p nudl-gui
    CARGO_TARGET_DIR=$target_dir cargo build --manifest-path "$root/Cargo.toml" --release --locked -p nudl-cli
    bin=$target_dir/release
    stage=$out/nudl-$version-windows-x64
    rm -rf "$stage"
    mkdir -p "$stage"
    cp "$bin/nudl-gui.exe" "$bin/nudl.exe" "$bin/nudl-bridge.exe" "$root/LICENSE.md" "$root/NOTICE" "$stage/"
    # Rust's MSVC binaries load the Visual C++ runtime: it goes beside them (as Breadslicer ships it).
    # Bash cannot name ProgramFiles(x86) in ${...}.
    pf86=$(printenv 'ProgramFiles(x86)' || echo 'C:/Program Files (x86)')
    pf=$(printenv ProgramFiles || echo 'C:/Program Files')
    vswhere="$pf86/Microsoft Visual Studio/Installer/vswhere.exe"
    vs=$("$vswhere" -latest -products '*' -property installationPath | tr -d '\r')
    crt=$(ls -d "$vs"/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT 2>/dev/null | sort -V | tail -1)
    [ -n "$crt" ] || { echo "no Visual C++ runtime under $vs/VC/Redist" >&2; exit 1; }
    for dll in vcruntime140.dll vcruntime140_1.dll msvcp140.dll; do
        [ -f "$crt/$dll" ] && cp "$crt/$dll" "$stage/"
    done
    iscc=$(command -v ISCC.exe || command -v iscc || true)
    for dir in "${LOCALAPPDATA:-}/Programs/Inno Setup 6" "$pf86/Inno Setup 6" "$pf/Inno Setup 6"; do
        [ -n "$iscc" ] && break
        [ -f "$dir/ISCC.exe" ] && iscc=$dir/ISCC.exe
    done
    [ -n "$iscc" ] || { echo "Inno Setup 6 not found: winget install JRSoftware.InnoSetup" >&2; exit 1; }
    win() { cygpath -w "$1" 2>/dev/null || echo "$1"; }
    # Git Bash would rewrite /Qp and /D... into paths.
    MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp "/DAppVersion=$version" "/DVersionNumbers=$numbers" "/DSourceDir=$(win "$stage")" \
        "/DOutputDir=$(win "$out")" "$(win "$root/packaging/windows/nudl.iss")"
    files+=("$out/nudl-$version-windows-x64-setup.exe")
fi

if [ "$android" = 1 ]; then
    echo "== Android: arm64, release key"
    apk=$out/nudl-$version-android-arm64.apk
    "$root/scripts/build_android.sh" --abi arm64 --release --out "$apk"
    files+=("$apk")
fi

echo "== files"
for f in "${files[@]}"; do
    echo "$(sha256sum "$f" | cut -d' ' -f1)  $(basename "$f")  $(wc -c < "$f") bytes"
done
(cd "$out" && sha256sum "${files[@]##*/}") > "$out/nudl-$version-SHA256SUMS.txt"

if [ "$publish" = 1 ]; then
    [ "$windows" = 1 ] && [ "$android" = 1 ] || { echo "--publish needs both files (no --skip-*)" >&2; exit 1; }
    tag=v$version
    if gh release view "$tag" --repo "$repo" > /dev/null 2>&1; then
        echo "release $tag already exists on $repo: not touched" >&2
        exit 1
    fi
    pre=()
    [[ "$version" == *-dev.* ]] && pre=(--prerelease)
    body=$out/nudl-$version-notes.md
    {
        if [ -n "$notes" ]; then cat "$notes"; echo; else echo "nudl $version (dev build)."; echo; fi
        echo "## Downloads"
        echo
        echo "- Windows: nudl-$version-windows-x64-setup.exe"
        echo "- Android: nudl-$version-android-arm64.apk"
    } > "$body"
    echo "== publishing $tag on $repo"
    gh release create "$tag" "${files[@]}" --repo "$repo" --target "$(git -C "$root" rev-parse HEAD)" \
        --title "nudl $version" "${pre[@]}" --notes-file "$body"
fi
