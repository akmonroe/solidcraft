#!/usr/bin/env bash
# Build the SolidCraft APK (docs/android.md): the Rust library for each ABI with the NDK, the
# Activity's Java with javac and d8, the manifest and launcher icons with aapt2, then zipalign
# and apksigner. No Gradle: the Android SDK's own build tools, at the versions env.sh pins.
#
#   scripts/android/build-apk.sh                      # arm64-v8a, release, signed with the debug key
#   scripts/android/build-apk.sh --abi x86_64         # for the emulator (also: --abi all)
#   scripts/android/build-apk.sh --profile profiling  # quicker rebuilds while working (no LTO)
#   scripts/android/build-apk.sh --lib-only           # the libraries only, no APK
#   scripts/android/build-apk.sh --test --abi x86_64  # a test build: debuggable, with the control
#                                                     # channel (src/control.rs), never to ship
#
# Output: target/android/solidcraft-<version>-android-<abis>.apk, its SHA-256 beside it, and the
# libraries with their symbols in target/android/symbols/<abi>/ (for ndk-stack and crash reports).
#
# Signing: SC_ANDROID_KEYSTORE (and SC_ANDROID_KEYSTORE_PASS, SC_ANDROID_KEY_ALIAS,
# SC_ANDROID_KEY_PASS) name a release key; without them the debug key (~/.android/debug.keystore,
# made when missing) signs it, which is what sideloading needs. Builds are reproducible for the
# same commit, toolchain and key: file times in the APK come from SOURCE_DATE_EPOCH (default: the
# commit's time).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
# shellcheck source=scripts/android/env.sh
. "$here/env.sh"

abis=(arm64-v8a)
profile=release
lib_only=0
test_build=0
out="$root/target/android"
while [ $# -gt 0 ]; do
    case "$1" in
        --abi)
            shift
            case "${1:-}" in
                all) abis=(arm64-v8a x86_64) ;;
                arm64-v8a | x86_64) abis=("$1") ;;
                *) echo "build-apk.sh: --abi takes arm64-v8a, x86_64 or all" >&2; exit 2 ;;
            esac
            ;;
        --profile) shift; profile="${1:?--profile needs a cargo profile}" ;;
        --lib-only) lib_only=1 ;;
        --out) shift; out="${1:?--out needs a folder}" ;;
        --test) test_build=1 ;;
        -h | --help) sed -n '2,21p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "build-apk.sh: unknown option $1" >&2; exit 2 ;;
    esac
    shift
done

need() {
    if [ ! -e "$1" ]; then
        echo "build-apk.sh: $1 is missing; run scripts/android/setup-sdk.sh" >&2
        exit 1
    fi
}
need "$SC_NDK_BIN/clang"
need "$SC_ANDROID_JAR"
for tool in aapt2 d8 zipalign apksigner; do
    need "$SC_ANDROID_BUILD_TOOLS_DIR/$tool"
done
for tool in java javac keytool zip unzip; do
    command -v "$tool" >/dev/null || { echo "build-apk.sh: no $tool on PATH" >&2; exit 1; }
done

version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)"
# 0.58.3, build 2 -> 5800302: the version, then the APK build of it (SC_ANDROID_BUILD in env.sh),
# so a new APK of the same version installs over the last. A pre-release (0.59.0-rc.1) counts as
# its release. Above 58003, the code the first APKs of 0.58.3 had.
IFS=. read -r major minor patch <<<"${version%%-*}"
version_code=$(((major * 1000000 + minor * 1000 + ${patch:-0}) * 100 + SC_ANDROID_BUILD))
package="${SC_ANDROID_PACKAGE:-io.tangencylabs.solidcraft}"
profile_dir="$profile"
[ "$profile" = dev ] && profile_dir=debug
: "${SOURCE_DATE_EPOCH:=$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)}"
export SOURCE_DATE_EPOCH

mkdir -p "$out"
stage="$out/stage"
rm -rf "$stage"
mkdir -p "$stage/lib" "$out/symbols"

for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
    esac
    triple_env="$(echo "$target" | tr '[:lower:]-' '[:upper:]_')"
    clang="$SC_NDK_BIN/${target}${SC_ANDROID_MIN_SDK}-clang"
    clangxx="$SC_NDK_BIN/${target}${SC_ANDROID_MIN_SDK}-clang++"
    need "$clang"
    export "CC_${target//-/_}=$clang" "CXX_${target//-/_}=$clangxx" "AR_${target//-/_}=$SC_NDK_BIN/llvm-ar"
    export "CARGO_TARGET_${triple_env}_LINKER=$clang"
    # 16 KiB pages (Android 15 devices may have them) and the library's own name for the loader.
    export "CARGO_TARGET_${triple_env}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-soname,libsolidcraft_android.so"
    echo "Building libsolidcraft_android.so for $abi ($target, $profile)"
    features=()
    [ "$test_build" = 1 ] && features=(--features control)
    (cd "$root" && cargo build --locked --profile "$profile" --target "$target" -p solidcraft-android "${features[@]}")
    built="$root/target/$target/$profile_dir/libsolidcraft_android.so"
    need "$built"
    mkdir -p "$stage/lib/$abi" "$out/symbols/$abi"
    cp "$built" "$out/symbols/$abi/libsolidcraft_android.so"
    # The APK's copy keeps its symbol table (crash reports name functions) without debug info.
    "$SC_NDK_BIN/llvm-strip" --strip-debug -o "$stage/lib/$abi/libsolidcraft_android.so" "$built"
done

if [ "$lib_only" = 1 ]; then
    echo "Libraries in $stage/lib"
    exit 0
fi

android="$root/apps/solidcraft-android/android"
echo "Compiling the Activity"
mkdir -p "$stage/classes" "$stage/dex"
mapfile -t sources < <(find "$android/java" -name '*.java' | sort)
javac --release 11 -encoding UTF-8 -nowarn -classpath "$SC_ANDROID_JAR" -d "$stage/classes" "${sources[@]}"
mapfile -t classes < <(find "$stage/classes" -name '*.class' | sort)
"$SC_ANDROID_BUILD_TOOLS_DIR/d8" --release --min-api "$SC_ANDROID_MIN_SDK" --lib "$SC_ANDROID_JAR" --output "$stage/dex" "${classes[@]}"

echo "Linking the manifest and resources"
permissions='<uses-permission android:name="android.permission.INTERNET" /><uses-permission android:name="android.permission.FOREGROUND_SERVICE" /><uses-permission android:name="android.permission.FOREGROUND_SERVICE_DATA_SYNC" /><uses-permission android:name="android.permission.POST_NOTIFICATIONS" /><uses-permission android:name="android.permission.WAKE_LOCK" />'
link_flags=()
if [ "$test_build" = 1 ]; then
    link_flags=(--debug-mode)
fi
sed -e "s/@PACKAGE@/$package/" -e "s/@VERSION_CODE@/$version_code/" -e "s/@VERSION_NAME@/$version/" \
    -e "s|@PERMISSIONS@|$permissions|" "$android/AndroidManifest.xml" >"$stage/AndroidManifest.xml"
mkdir -p "$stage/res/xml"
cp "$android/res/xml/network_security_config.xml" "$stage/res/xml/"
# The launcher icon: the app mark's Linux exports (assets/icons/app), one per density.
icons="$root/assets/icons/app/linux/exports/hicolor"
for pair in mdpi:48 hdpi:64 xhdpi:128 xxhdpi:256 xxxhdpi:256; do
    density="${pair%%:*}"
    size="${pair##*:}"
    mkdir -p "$stage/res/mipmap-$density"
    cp "$icons/${size}x${size}/apps/io.tangencylabs.solidcraft.png" "$stage/res/mipmap-$density/ic_launcher.png"
done
"$SC_ANDROID_BUILD_TOOLS_DIR/aapt2" compile --dir "$stage/res" -o "$stage/res.zip"
"$SC_ANDROID_BUILD_TOOLS_DIR/aapt2" link -o "$stage/base.apk" -I "$SC_ANDROID_JAR" \
    --manifest "$stage/AndroidManifest.xml" \
    --min-sdk-version "$SC_ANDROID_MIN_SDK" --target-sdk-version "$SC_ANDROID_TARGET_SDK" \
    --version-code "$version_code" --version-name "$version" "${link_flags[@]}" \
    "$stage/res.zip"

echo "Packing the APK"
cp "$stage/dex/classes.dex" "$stage/classes.dex"
# The same times for every file, so the same inputs give the same APK.
find "$stage/lib" "$stage/classes.dex" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
unsigned="$stage/unsigned.apk"
cp "$stage/base.apk" "$unsigned"
(cd "$stage" && zip -q -X -D "$unsigned" classes.dex && find lib -type f | sort | zip -q -X -D "$unsigned" -@)
aligned="$stage/aligned.apk"
"$SC_ANDROID_BUILD_TOOLS_DIR/zipalign" -f -P 16 4 "$unsigned" "$aligned"

keystore="${SC_ANDROID_KEYSTORE:-$HOME/.android/debug.keystore}"
if [ -z "${SC_ANDROID_KEYSTORE:-}" ] && [ ! -f "$keystore" ]; then
    echo "Making the debug key $keystore"
    mkdir -p "$(dirname "$keystore")"
    keytool -genkeypair -keystore "$keystore" -storepass android -keypass android -alias androiddebugkey \
        -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US" >/dev/null
fi
abi_name="$(IFS=-; echo "${abis[*]}")"
suffix=""
[ "$test_build" = 1 ] && suffix="-test"
apk="$out/solidcraft-$version-android-$abi_name$suffix.apk"
"$SC_ANDROID_BUILD_TOOLS_DIR/apksigner" sign \
    --ks "$keystore" --ks-pass "pass:${SC_ANDROID_KEYSTORE_PASS:-android}" \
    --ks-key-alias "${SC_ANDROID_KEY_ALIAS:-androiddebugkey}" --key-pass "pass:${SC_ANDROID_KEY_PASS:-android}" \
    --min-sdk-version "$SC_ANDROID_MIN_SDK" --out "$apk" "$aligned"
"$SC_ANDROID_BUILD_TOOLS_DIR/apksigner" verify --min-sdk-version "$SC_ANDROID_MIN_SDK" "$apk"
"$SC_ANDROID_BUILD_TOOLS_DIR/zipalign" -c -P 16 4 "$apk"
(cd "$out" && sha256sum "$(basename "$apk")" >"$(basename "$apk").sha256")
echo "Built $apk ($(du -h "$apk" | cut -f1)), sha256 $(cut -d' ' -f1 "$apk.sha256")"
echo "Package $package, version $version ($version_code), minSdk $SC_ANDROID_MIN_SDK, targetSdk $SC_ANDROID_TARGET_SDK, ABIs ${abis[*]}"
