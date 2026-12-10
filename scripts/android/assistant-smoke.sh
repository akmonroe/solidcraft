#!/usr/bin/env bash
# Boot or reuse the tablet AVD, install a test APK if given, reverse the mock port, and run
# scripts/android/assistant-flow.py.
#
#   scripts/android/assistant-smoke.sh
#   scripts/android/assistant-smoke.sh target/android/solidcraft-*-android-x86_64.apk
#   scripts/android/assistant-smoke.sh --keep APK
#   SC_MOCK_PORT=18000 scripts/android/assistant-smoke.sh --no-video APK
#
# See scripts/android/emulator-smoke.sh for SDK and KVM requirements.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
# shellcheck source=scripts/android/env.sh
. "$here/env.sh"

keep=0
no_video=0
apk=""
for arg in "$@"; do
    case "$arg" in
        --keep) keep=1 ;;
        --no-video) no_video=1 ;;
        -h | --help) sed -n '2,12p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) apk="$arg" ;;
    esac
done

port="${SC_MOCK_PORT:-18000}"
adb_bin="$ANDROID_HOME/platform-tools/adb"
emulator="$ANDROID_HOME/emulator/emulator"
avd="${SC_ANDROID_AVD:-solidcraft-tablet}"

if [ "$(uname -s)" = Linux ] && ! { [ -r /dev/kvm ] && [ -w /dev/kvm ]; }; then
    echo "assistant-smoke.sh: /dev/kvm is not usable; see emulator-smoke.sh" >&2
    exit 1
fi

if ! "$adb_bin" get-state >/dev/null 2>&1; then
    if [ -z "$apk" ] || [ ! -f "$apk" ]; then
        echo "assistant-smoke.sh: start an emulator (or pass a test APK to install while booting)" >&2
        exit 1
    fi
    echo "No device: booting via emulator-smoke.sh --keep"
    SC_SMOKE_WAIT=5 "$here/emulator-smoke.sh" --keep "$apk"
fi
started=0

finish() {
    if [ "$started" = 1 ] && [ "$keep" = 0 ]; then
        "$adb_bin" emu kill >/dev/null 2>&1 || true
    fi
}
trap finish EXIT

"$adb_bin" wait-for-device
until [ "$("$adb_bin" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ]; do
    sleep 2
done

if [ -n "$apk" ] && [ -f "$apk" ]; then
    echo "Installing $(basename "$apk")"
    "$adb_bin" install -r "$apk"
fi

flow_args=("$here/assistant-flow.py" "--port" "$port")
if [ "$no_video" = 1 ]; then
    flow_args+=(--no-video)
fi
python3 "${flow_args[@]}"