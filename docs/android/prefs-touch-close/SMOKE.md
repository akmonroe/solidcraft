# Android Preferences touch-close smoke — FAIL (KVM)

## Result
**FAIL.** Could not boot an Android emulator. Nested virtualization / KVM is unavailable on this cloud VM, so the Preferences touch-close flow was not exercised. Screenshots `01`–`04` were not captured.

## Environment
| Item | Value |
|---|---|
| Head SHA | `7aa9aee65ad1e816ca0486b86ab3ecd691542783` |
| Branch | `cursor/prefs-touch-close-4ab1` |
| Commit subject | Android: Preferences closes on touch (0.60.4) |
| Host | Linux cursor 6.12.115+ x86_64 (KVM guest) |
| ANDROID_HOME | `/home/ubuntu/Android/Sdk` |
| AVD attempted | none (blocked before create/boot) |
| Device serial | n/a |
| boot_completed | n/a |
| APK | not installed (no emulator); preferred `solidcraft-0.60.4-android-x86_64-test.apk` absent under `target/android/` |

## KVM / accel diagnosis
```
$ ls -la /dev/kvm
ls: cannot access '/dev/kvm': No such file or directory

$ $ANDROID_HOME/emulator/emulator -accel-check
accel:
3
KVM requires a CPU that supports vmx or svm
accel
```

Kernel command line (host policy) clears nested-virt CPUID bits and disables modules:
- `clearcpuid=vmx,svm`
- `nomodule`
- `kvm.enable_virt_at_load=0`

dmesg:
- `Clearing CPUID bits: vmx svm`
- `kvm_intel: VMX not supported by CPU`
- `kvm_amd: CPU isn't AMD or Hygon`

`/proc/cpuinfo` has neither `vmx` nor `svm`. Guest is itself under KVM (`Hypervisor detected: KVM`, `clocksource=kvm-clock`).

Emulator help: hardware acceleration is required; `-accel off` (TCG) is unsupported unless `ANDROID_I_WANT_MY_TCG=yes`. Per task rules, did **not** loop on a doomed qemu boot.

## Flow outcomes
| Step | Result |
|---|---|
| Button-close (visible Done/close tap) | **not run** |
| Back-close (`KEYCODE_BACK`) | **not run** |
| Screenshots 01–04 | **missing** (blocked by KVM) |

## What was prepared
- Sourced `scripts/android/env.sh`
- Ran `scripts/android/setup-sdk.sh --emulator` successfully (platform 35, build-tools 35.0.0, NDK 29.0.14206865, platform-tools, emulator, `system-images;android-35;default;x86_64`)
- Confirmed `adb` 37.0.3 and emulator binary present
- Did **not** build the APK (would take a long time and is useless without a device)
- Did **not** call `adb kill-server`
- Stopped after accel-check failure as instructed

## Issues
1. **Blocking:** No `/dev/kvm`; nested virt CPUID cleared by host. Same class of failure as the parent VM’s nested-KVM BUG, but here KVM never appears at all.
2. No prebuilt `0.60.4` x86_64 test APK in the workspace or fork releases.
3. `scripts/android/emulator-smoke.sh` correctly refuses to start without readable/writable `/dev/kvm`.

## Needed for a real smoke
A worker/VM with usable nested KVM (`/dev/kvm` present, `emulator -accel-check` OK), then phone AVD `solidcraft-phone` (1080×2340 @ 420dpi) or tablet `solidcraft-tablet`, install x86_64 test APK, and run the prefs open → button close → reopen → Back close screenshot sequence.
