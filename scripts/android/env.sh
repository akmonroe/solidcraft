# Pinned Android toolchain for the SolidCraft APK (docs/android.md). Sourced by the other
# scripts in this folder; every version the build depends on is named here, so a build on
# another machine uses the same SDK packages.
#
# ANDROID_HOME (or ANDROID_SDK_ROOT) may point at an existing SDK; otherwise the SDK lives in
# ~/Android/Sdk, where Android Studio keeps it too.

# shellcheck shell=bash

: "${ANDROID_HOME:=${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
export ANDROID_HOME
export ANDROID_SDK_ROOT="$ANDROID_HOME"

# The command-line tools zip that bootstraps sdkmanager (cmdline-tools 24.0); sdkmanager checks
# the packages below against the SDK repository's own checksums.
export SC_ANDROID_CMDLINE_TOOLS_ZIP="commandlinetools-linux-17093898_latest.zip"
export SC_ANDROID_CMDLINE_TOOLS_SHA256="c71a5ad028f8cd0ed744b0876beb0007f93d082a7ba3e215685bb2b6420da9d3"

# android.jar the Java shim compiles against, and the API level the app targets.
export SC_ANDROID_PLATFORM="35"
export SC_ANDROID_TARGET_SDK="35"
# The oldest Android the APK installs on (8.0): Vulkan and AHardwareBuffer are there, and wgpu
# falls back to OpenGL ES where Vulkan is not.
export SC_ANDROID_MIN_SDK="26"
# aapt2, d8, zipalign and apksigner.
export SC_ANDROID_BUILD_TOOLS="35.0.0"
# The NDK's clang links the Rust library and builds the C parts of its dependencies.
export SC_ANDROID_NDK="29.0.14206865"
# The emulator image the smoke test boots (scripts/android/emulator-smoke.sh).
export SC_ANDROID_SYSTEM_IMAGE="system-images;android-35;default;x86_64"
# The APK build of this version, the last part of its version code (build-apk.sh): one up for a
# new APK of the same version, so Android installs it over the last; back to 1 for a new version.
export SC_ANDROID_BUILD="2"

export ANDROID_NDK_ROOT="$ANDROID_HOME/ndk/$SC_ANDROID_NDK"
export ANDROID_NDK_HOME="$ANDROID_NDK_ROOT"
export SC_ANDROID_BUILD_TOOLS_DIR="$ANDROID_HOME/build-tools/$SC_ANDROID_BUILD_TOOLS"
export SC_ANDROID_JAR="$ANDROID_HOME/platforms/android-$SC_ANDROID_PLATFORM/android.jar"

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) SC_NDK_HOST="linux-x86_64" ;;
    Darwin-*) SC_NDK_HOST="darwin-x86_64" ;;
    *) SC_NDK_HOST="linux-x86_64" ;;
esac
export SC_NDK_HOST
export SC_NDK_BIN="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/$SC_NDK_HOST/bin"
