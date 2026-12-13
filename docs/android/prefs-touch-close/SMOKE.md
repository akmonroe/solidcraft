# Android Preferences touch-close + assistant compact smoke

## Result
**Emulator UI smoke: blocked.** Nested KVM on the builder and on a fresh sibling VM could not boot an AVD, so live Preferences tap/Back screenshots were not captured.

**Code coverage that did run:**
- Preferences touch-close unit tests (phone portrait/landscape + compact modal) — pass
- Assistant context compaction unit tests (`compact::` + overflow retry) — pass, including a forced small context window that stubs tool results / folds turns / retries once on `context_length_exceeded`

## Environment
| Item | Value |
|---|---|
| Head SHA | see branch tip |
| Branch | `cursor/prefs-touch-close-4ab1` |
| Version | 0.60.4 / versionCode 6000401 |

### Builder host (parent)
`/dev/kvm` present but nested KVM hit `kernel BUG at arch/x86/kvm/x86.c:671` repeatedly; qemu stays ~0% CPU and adb never reaches `device`.

### Sibling fresh VM
No `/dev/kvm`; `clearcpuid=vmx,svm`; `emulator -accel-check` → “KVM requires a CPU that supports vmx or svm”. See `kvm-diag.txt` / `accel-check.txt`.

## Flow outcomes
| Step | Result |
|---|---|
| Button-close (visible Done/close tap) | **not run on emulator**; covered by `preferences_closes_by_touch_targets_and_escape_on_a_phone` |
| Back-close (`KEYCODE_BACK` / Escape) | **not run on emulator**; same unit test |
| Assistant compact (forced small window) | **pass** via `compact::` + `a_conversation_past_the_context_window_compacts_and_retries_once` |
| Screenshots 01–04 | **missing** (blocked by KVM) |

## Needed for a real device smoke
A worker with healthy nested KVM, phone AVD `solidcraft-phone`, install `solidcraft-0.60.4-android-x86_64-test.apk`, then: open Preferences → tap close → reopen → Back, plus optionally set agent context window very small and send a long tool-heavy chat to see “Compacted conversation”.
