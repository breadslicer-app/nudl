#!/usr/bin/env bash
# Builds nudl's Android APK: signed with the debug key, or with --release with nudl's release key.
#
#   scripts/build_android.sh [--abi arm64|x86_64|all] [--release] [--install] [--out <file.apk>]
#
# arm64 is for phones, x86_64 for the emulator; the default is both in one APK. The app is `apps/gui`'s library
# built as `libnudl_gui.so` (`cargo rustc --lib --crate-type cdylib`), packed with no Gradle: javac + d8 for
# `apps/gui/android/java`, aapt2 for the manifest and resources, zipalign, apksigner. Assets: a sample model
# (`scripts/make_test_models.py`'s arch) and, when this PC has Bambu Studio, its BBL system profiles (the phone's
# "Ver todos…" catalog). Default profile quick-release, debuggable (`run-as` works), debug key.
#
# --release: the release profile, not debuggable, versionName = the workspace version, signed with the release key
# (an update installs over the app only when signed with the same key). The key: NUDL_RELEASE_KEYSTORE (default
# %APPDATA%/nudl/release/nudl-release.jks, outside the repo; never commit it), its password in
# NUDL_RELEASE_KEYSTORE_PASS or in the .pass file beside it, alias NUDL_RELEASE_KEY_ALIAS (default nudl).
#
# Needs the Android SDK (ANDROID_HOME, default D:/android/sdk) with an NDK, build-tools and a platform, a JDK 17+
# (JAVA_HOME, else D:/android/jdk*, else ~/.jdks/jdk-17*) and the Rust targets aarch64-linux-android and
# x86_64-linux-android. Cargo's target dir: CARGO_TARGET_DIR (default D:/nudl-build/android). The APK lands in
# <target dir>/apk/nudl-<abi>.apk unless --out says otherwise.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
abis=all
profile=quick-release
release=0
install=0
out=
while [ $# -gt 0 ]; do
    case "$1" in
        --abi) abis=$2; shift 2 ;;
        --release) profile=release; release=1; shift ;;
        --install) install=1; shift ;;
        --out) out=$2; shift 2 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done

sdk=${ANDROID_HOME:-D:/android/sdk}
[ -d "$sdk" ] || { echo "no Android SDK at $sdk (set ANDROID_HOME)" >&2; exit 1; }
newest() { ls -d "$@" 2>/dev/null | sort -V | tail -1 || true; }
ndk=${ANDROID_NDK_HOME:-$(newest "$sdk"/ndk/*)}
bt=$(newest "$sdk"/build-tools/*)
platform=$(newest "$sdk"/platforms/android-*)
[ -n "$ndk" ] && [ -n "$bt" ] && [ -n "$platform" ] || { echo "the SDK lacks an NDK, build-tools or a platform" >&2; exit 1; }
if [ -z "${JAVA_HOME:-}" ]; then
    JAVA_HOME=$(newest D:/android/jdk*)
    [ -n "$JAVA_HOME" ] || JAVA_HOME=$(newest "$HOME"/.jdks/jdk-17*)
fi
[ -x "$JAVA_HOME/bin/javac" ] || [ -x "$JAVA_HOME/bin/javac.exe" ] || { echo "no JDK (set JAVA_HOME)" >&2; exit 1; }
export JAVA_HOME ANDROID_HOME=$sdk ANDROID_SDK_ROOT=$sdk ANDROID_NDK_HOME=$ndk ANDROID_NDK_ROOT=$ndk ANDROID_NDK=$ndk
android_jar=$platform/android.jar
target_dir=${CARGO_TARGET_DIR:-D:/nudl-build/android}
export CARGO_TARGET_DIR=$target_dir

# The NDK's clang for a Rust target, at the APK's minimum API.
api=29
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) host=windows-x86_64; ext=.cmd; exe=.exe ;;
    Darwin) host=darwin-x86_64; ext=; exe= ;;
    *) host=linux-x86_64; ext=; exe= ;;
esac
tc=$ndk/toolchains/llvm/prebuilt/$host/bin

case "$abis" in
    all) abis="arm64 x86_64" ;;
    arm64|x86_64) ;;
    *) echo "--abi takes arm64, x86_64 or all" >&2; exit 2 ;;
esac

stage=$target_dir/apk/stage
rm -rf "$stage"
mkdir -p "$stage/lib" "$stage/assets/sample" "$stage/classes"

for abi in $abis; do
    case "$abi" in
        arm64) triple=aarch64-linux-android; dir=arm64-v8a ;;
        x86_64) triple=x86_64-linux-android; dir=x86_64 ;;
    esac
    var=$(echo "$triple" | tr 'a-z-' 'A-Z_')
    low=$(echo "$triple" | tr '-' '_')
    export "CARGO_TARGET_${var}_LINKER=$tc/$triple$api-clang$ext"
    export "CC_$low=$tc/$triple$api-clang$ext" "CXX_$low=$tc/$triple$api-clang++$ext" "AR_$low=$tc/llvm-ar$exe"
    echo "== libnudl_gui.so for $dir ($profile)"
    cargo rustc --manifest-path "$root/Cargo.toml" -p nudl-gui --lib --crate-type cdylib \
        --profile "$profile" --target "$triple"
    mkdir -p "$stage/lib/$dir"
    cp "$target_dir/$triple/$profile/libnudl_gui.so" "$stage/lib/$dir/"
    # Skia and mimalloc are C++/C: ship the NDK's C++ runtime when the library needs it.
    if "$tc/llvm-readelf$exe" -d "$stage/lib/$dir/libnudl_gui.so" | grep -q 'libc++_shared.so'; then
        cp "$ndk/toolchains/llvm/prebuilt/$host/sysroot/usr/lib/$triple/libc++_shared.so" "$stage/lib/$dir/"
    fi
done

echo "== assets"
python -I "$root/scripts/make_test_models.py" "$stage/models" > /dev/null
# The STL header names the model in the app.
python -I - "$stage/models/arch.stl" "$stage/assets/sample/nudl-sample.stl" <<'EOF'
import sys
data = open(sys.argv[1], "rb").read()
open(sys.argv[2], "wb").write(b"Arco (ejemplo)".ljust(80, b" ") + data[80:])
EOF
bbl=
if [ -n "${APPDATA:-}" ] && [ -d "$APPDATA/BambuStudio/system/BBL/machine" ]; then
    bbl=$APPDATA/BambuStudio/system/BBL
fi
if [ -n "$bbl" ]; then
    python -I - "$bbl" "$stage/assets/bbl-profiles.zip" <<'EOF'
import os, sys, zipfile
src, dst = sys.argv[1], sys.argv[2]
n = 0
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED) as z:
    for kind in ("machine", "process", "filament"):
        for d, _, files in os.walk(os.path.join(src, kind)):
            for f in sorted(files):
                if f.endswith(".json"):
                    p = os.path.join(d, f)
                    z.write(p, "BBL/" + os.path.relpath(p, src).replace(os.sep, "/"))
                    n += 1
print(f"bbl-profiles.zip: {n} Bambu profiles, {os.path.getsize(dst) // 1024} KB")
EOF
else
    echo "no Bambu Studio profiles on this PC: the APK has nudl's bundled A1 set only"
fi

echo "== java, dex, resources"
mapfile -t java < <(find "$root/apps/gui/android/java" -name '*.java')
if ! "$JAVA_HOME/bin/javac" -Xlint:-options -encoding UTF-8 --release 8 -cp "$android_jar" -d "$stage/classes" \
    "${java[@]}" > "$stage/javac.log" 2>&1; then
    cat "$stage/javac.log" >&2
    exit 1
fi
mapfile -t classes < <(find "$stage/classes" -name '*.class')
"$bt/d8$( [ "$host" = windows-x86_64 ] && echo .bat )" --min-api $api --lib "$android_jar" --output "$stage" "${classes[@]}"

aapt2=$bt/aapt2$exe
"$aapt2" compile --dir "$root/apps/gui/android/res" -o "$stage/res.zip"
# The workspace's version ([workspace.package] in Cargo.toml); versionCode counts main's commits, so it grows.
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
code=$(git -C "$root" rev-list --count HEAD 2>/dev/null || echo 1)
commit=$(git -C "$root" rev-parse --short HEAD 2>/dev/null || echo dev)
if [ "$release" = 1 ]; then
    name=$version
    debuggable=
else
    name=$version-$commit
    debuggable=--debug-mode
fi
"$aapt2" link -o "$stage/base.apk" -I "$android_jar" --manifest "$root/apps/gui/android/AndroidManifest.xml" \
    --min-sdk-version $api --target-sdk-version 35 --version-code "$code" --version-name "$name" \
    $debuggable -A "$stage/assets" "$stage/res.zip"

echo "== package"
python -I - "$stage" <<'EOF'
import os, sys, zipfile
stage = sys.argv[1]
with zipfile.ZipFile(os.path.join(stage, "base.apk"), "a", zipfile.ZIP_DEFLATED) as z:
    z.write(os.path.join(stage, "classes.dex"), "classes.dex")
    for d, _, files in os.walk(os.path.join(stage, "lib")):
        for f in files:
            p = os.path.join(d, f)
            z.write(p, os.path.relpath(p, stage).replace(os.sep, "/"))
EOF
suffix=$(echo "$abis" | tr ' ' '-')
[ -n "$out" ] || out=$target_dir/apk/nudl-$suffix.apk
"$bt/zipalign$exe" -f -p 4 "$stage/base.apk" "$stage/aligned.apk"

apksigner=$bt/apksigner$( [ "$host" = windows-x86_64 ] && echo .bat )
if [ "$release" = 1 ]; then
    # nudl's release key: never the debug one, and no fallback to it.
    ks=${NUDL_RELEASE_KEYSTORE:-${APPDATA:-$HOME/.config}/nudl/release/nudl-release.jks}
    key=${NUDL_RELEASE_KEY_ALIAS:-nudl}
    [ -f "$ks" ] || { echo "no release keystore at $ks (set NUDL_RELEASE_KEYSTORE; see CLAUDE.md)" >&2; exit 1; }
    # A PKCS12 key's password is the store's: apksigner tries it for the key when --key-pass is not given (one
    # file named twice would be read one line per use).
    if [ -n "${NUDL_RELEASE_KEYSTORE_PASS:-}" ]; then
        pass=env:NUDL_RELEASE_KEYSTORE_PASS
    elif [ -f "${ks%.*}.pass" ]; then
        pass=file:${ks%.*}.pass
    else
        echo "no password for $ks: set NUDL_RELEASE_KEYSTORE_PASS or write ${ks%.*}.pass" >&2
        exit 1
    fi
    "$apksigner" sign --ks "$ks" --ks-pass "$pass" --ks-key-alias "$key" --out "$out" "$stage/aligned.apk"
else
    # The debug key, as Android Studio's.
    ks=${NUDL_DEBUG_KEYSTORE:-$(dirname "$sdk")/debug.keystore}
    if [ ! -f "$ks" ]; then
        "$JAVA_HOME/bin/keytool" -genkeypair -v -keystore "$ks" -storepass android -alias androiddebugkey -keypass android \
            -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US" > /dev/null 2>&1
    fi
    "$apksigner" sign --ks "$ks" --ks-pass pass:android \
        --key-pass pass:android --ks-key-alias androiddebugkey --out "$out" "$stage/aligned.apk"
fi
rm -f "$out.idsig"
echo "== $out ($(( $(wc -c < "$out") / 1024 / 1024 )) MB)"

if [ "$install" = 1 ]; then
    "$sdk/platform-tools/adb$exe" install -r "$out"
fi
