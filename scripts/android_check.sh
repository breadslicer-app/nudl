#!/usr/bin/env bash
# Checks that the Android build compiles, without packing an APK: `cargo check -p nudl-gui` for
# aarch64-linux-android with the NDK's clang (build_android.sh's setup), and javac on apps/gui/android/java.
#
#   scripts/android_check.sh
#
# Needs what scripts/build_android.sh needs (ANDROID_HOME, default H:/android/sdk, with an NDK and a platform; a
# JDK 17+; the Rust target aarch64-linux-android). Cargo's target dir: scripts/target_dir.sh.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
sdk=${ANDROID_HOME:-H:/android/sdk}
[ -d "$sdk" ] || { echo "no Android SDK at $sdk (set ANDROID_HOME)" >&2; exit 1; }
newest() { ls -d "$@" 2>/dev/null | sort -V | tail -1 || true; }
ndk=${ANDROID_NDK_HOME:-$(newest "$sdk"/ndk/*)}
platform=$(newest "$sdk"/platforms/android-*)
[ -n "$ndk" ] && [ -n "$platform" ] || { echo "the SDK lacks an NDK or a platform" >&2; exit 1; }
if [ -z "${JAVA_HOME:-}" ]; then
    JAVA_HOME=$(newest "$(dirname "$sdk")"/jdk*)
    [ -n "$JAVA_HOME" ] || JAVA_HOME=$(newest "$HOME"/.jdks/jdk-17*)
fi
[ -x "$JAVA_HOME/bin/javac" ] || [ -x "$JAVA_HOME/bin/javac.exe" ] || { echo "no JDK (set JAVA_HOME)" >&2; exit 1; }
export JAVA_HOME ANDROID_HOME=$sdk ANDROID_SDK_ROOT=$sdk ANDROID_NDK_HOME=$ndk ANDROID_NDK_ROOT=$ndk ANDROID_NDK=$ndk
target_dir=$("$root/scripts/target_dir.sh")
export CARGO_TARGET_DIR=$target_dir

api=29
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) host=windows-x86_64; ext=.cmd; exe=.exe ;;
    Darwin) host=darwin-x86_64; ext=; exe= ;;
    *) host=linux-x86_64; ext=; exe= ;;
esac
tc=$ndk/toolchains/llvm/prebuilt/$host/bin
triple=aarch64-linux-android
export "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$tc/$triple$api-clang$ext"
export "CC_aarch64_linux_android=$tc/$triple$api-clang$ext" "CXX_aarch64_linux_android=$tc/$triple$api-clang++$ext" \
    "AR_aarch64_linux_android=$tc/llvm-ar$exe"

echo "== cargo check -p nudl-gui --target $triple"
cargo check --manifest-path "$root/Cargo.toml" -p nudl-gui --target "$triple"

echo "== javac"
classes=$target_dir/android-check-classes
rm -rf "$classes"
mkdir -p "$classes"
"$JAVA_HOME/bin/javac" --release 8 -nowarn -cp "$platform/android.jar" -d "$classes" \
    $(find "$root/apps/gui/android/java" -name '*.java')
echo "== ok"
