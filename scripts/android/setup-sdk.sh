#!/usr/bin/env bash
# Install the Android SDK packages the APK build needs, at the versions scripts/android/env.sh
# pins, into $ANDROID_HOME (default ~/Android/Sdk), and the Rust targets for the ABIs.
#
#   scripts/android/setup-sdk.sh            # build only: platform, build-tools, NDK
#   scripts/android/setup-sdk.sh --emulator # also adb, the emulator and its x86_64 image
#
# Needs curl, unzip and a JDK 17 or newer (sdkmanager, javac, d8 and apksigner run on it).
# Accepting the SDK licences is part of installing; read them with `sdkmanager --licenses`.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/android/env.sh
. "$here/env.sh"

emulator=0
for arg in "$@"; do
    case "$arg" in
        --emulator) emulator=1 ;;
        -h | --help)
            sed -n '2,9p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "setup-sdk.sh: unknown option $arg" >&2
            exit 2
            ;;
    esac
done

if ! command -v java >/dev/null 2>&1; then
    echo "setup-sdk.sh: no java on PATH; install a JDK 17 or newer (for example openjdk-21-jdk-headless)" >&2
    exit 1
fi

sdkmanager="$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager"
if [ ! -x "$sdkmanager" ]; then
    echo "Installing the Android command-line tools into $ANDROID_HOME"
    mkdir -p "$ANDROID_HOME/cmdline-tools"
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    curl -sSfL "https://dl.google.com/android/repository/$SC_ANDROID_CMDLINE_TOOLS_ZIP" -o "$tmp/tools.zip"
    echo "$SC_ANDROID_CMDLINE_TOOLS_SHA256  $tmp/tools.zip" | sha256sum --check --quiet
    unzip -q "$tmp/tools.zip" -d "$tmp"
    rm -rf "$ANDROID_HOME/cmdline-tools/latest"
    mv "$tmp/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest"
fi

packages=(
    "platforms;android-$SC_ANDROID_PLATFORM"
    "build-tools;$SC_ANDROID_BUILD_TOOLS"
    "ndk;$SC_ANDROID_NDK"
    "platform-tools"
)
if [ "$emulator" = 1 ]; then
    packages+=("emulator" "$SC_ANDROID_SYSTEM_IMAGE")
fi

yes | "$sdkmanager" --sdk_root="$ANDROID_HOME" --licenses >/dev/null || true
"$sdkmanager" --sdk_root="$ANDROID_HOME" --install "${packages[@]}"

if command -v rustup >/dev/null 2>&1; then
    # From the repository, so the targets go to the toolchain rust-toolchain.toml pins.
    (cd "$here/../.." && rustup target add aarch64-linux-android x86_64-linux-android)
fi

echo "Android SDK ready in $ANDROID_HOME (NDK $SC_ANDROID_NDK, build-tools $SC_ANDROID_BUILD_TOOLS, platform $SC_ANDROID_PLATFORM)"
