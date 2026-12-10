#!/usr/bin/env bash
# Smoke-test an APK on an Android emulator: make (once) an x86_64 tablet AVD from the image
# env.sh pins, boot it without a window, install the APK, start SolidCraft and keep a screenshot
# and the log (docs/android.md, "Testing on an emulator").
#
#   scripts/android/emulator-smoke.sh target/android/solidcraft-<version>-android-x86_64.apk
#   scripts/android/emulator-smoke.sh --keep APK   # leave the emulator running afterwards
#   SC_EMULATOR_FLAGS=-wipe-data scripts/android/emulator-smoke.sh APK   # a fresh data partition
#
# Needs `scripts/android/setup-sdk.sh --emulator` and hardware virtualization (KVM on Linux: the
# user must be able to read and write /dev/kvm). The screenshot and log go to target/android/smoke.
# The AVD's screen is a Galaxy Tab S10 FE's: 2112 x 1320 pixels at 240 dpi.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
# shellcheck source=scripts/android/env.sh
. "$here/env.sh"

keep=0
apk=""
for arg in "$@"; do
    case "$arg" in
        --keep) keep=1 ;;
        -h | --help) sed -n '2,12p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) apk="$arg" ;;
    esac
done
[ -f "$apk" ] || { echo "emulator-smoke.sh: give the APK to install" >&2; exit 2; }

adb="$ANDROID_HOME/platform-tools/adb"
emulator="$ANDROID_HOME/emulator/emulator"
avdmanager="$ANDROID_HOME/cmdline-tools/latest/bin/avdmanager"
package="${SC_ANDROID_PACKAGE:-io.tangencylabs.solidcraft}"
avd="${SC_ANDROID_AVD:-solidcraft-tablet}"
out="$root/target/android/smoke"
mkdir -p "$out"

if [ "$(uname -s)" = Linux ] && ! { [ -r /dev/kvm ] && [ -w /dev/kvm ]; }; then
    echo "emulator-smoke.sh: /dev/kvm is not usable by $(id -un); add the user to its group (or sudo chmod 666 /dev/kvm)" >&2
    exit 1
fi

if ! "$emulator" -list-avds | grep -qx "$avd"; then
    echo "Making the AVD $avd"
    echo no | "$avdmanager" create avd --force -n "$avd" -k "$SC_ANDROID_SYSTEM_IMAGE" >/dev/null
    config="$HOME/.android/avd/$avd.avd/config.ini"
    for setting in hw.lcd.width=2112 hw.lcd.height=1320 hw.lcd.density=240 hw.ramSize=4096 \
        disk.dataPartition.size=6G hw.keyboard=no hw.gpu.enabled=yes hw.gpu.mode=swiftshader_indirect \
        hw.initialOrientation=landscape; do
        key="${setting%%=*}"
        sed -i "/^$key=/d" "$config"
        echo "$setting" >>"$config"
    done
fi

started=0
if ! "$adb" get-state >/dev/null 2>&1; then
    echo "Booting $avd"
    # shellcheck disable=SC2086 # extra flags, split as given
    "$emulator" -avd "$avd" -no-window -no-audio -no-boot-anim -no-snapshot -gpu swiftshader_indirect ${SC_EMULATOR_FLAGS:-} \
        >"$out/emulator.log" 2>&1 &
    started=1
fi
finish() {
    if [ "$started" = 1 ] && [ "$keep" = 0 ]; then
        "$adb" emu kill >/dev/null 2>&1 || true
    fi
}
trap finish EXIT
"$adb" wait-for-device
until [ "$("$adb" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ]; do
    sleep 2
done
"$adb" shell settings put system accelerometer_rotation 0 >/dev/null 2>&1 || true
"$adb" shell settings put system user_rotation 0 >/dev/null 2>&1 || true

echo "Installing $(basename "$apk")"
"$adb" install -r "$apk"
"$adb" logcat -c
"$adb" shell am start -W -n "$package/.SolidCraftActivity"
sleep "${SC_SMOKE_WAIT:-30}"
"$adb" exec-out screencap -p >"$out/launch.png"
"$adb" logcat -d -v threadtime >"$out/logcat.txt"
if ! "$adb" shell pidof "$package" >/dev/null; then
    echo "emulator-smoke.sh: SolidCraft is not running; see $out/logcat.txt" >&2
    exit 1
fi
if grep -E "F DEBUG|Fatal signal|panic on thread|FATAL EXCEPTION" "$out/logcat.txt" >/dev/null; then
    echo "emulator-smoke.sh: the log reports a crash; see $out/logcat.txt" >&2
    exit 1
fi
echo "SolidCraft is running; screenshot $out/launch.png, log $out/logcat.txt"
