# Android Preferences touch-close + assistant compact smoke

## Result
**0.60.5:** Portrait Preferences close/restore trap fixed in harness. Real-emulator QA on f13oma for 0.60.4 found × leaving a red “Couldn't restore your layout” / `availability` / `panel host environment is not prepared` banner and trapping the window; 0.60.5 always closes Preferences on restore failure and restores catalogue-only when the phone host is unprepared.

**Emulator UI smoke on builder: blocked.** Nested KVM on the builder and on a fresh sibling VM could not boot an AVD, so live Preferences tap/Back screenshots were not captured here.

**Code coverage that did run:**
- Preferences touch-close unit tests (phone portrait/landscape + compact modal) — pass
- `preferences_closes_on_phone_portrait_with_production_panels` — open prefs with production panels; close with ×, Cancel, Escape; assert closed and no availability restore error — pass
- `failed_layout_cancel_closes_without_trapping_the_window` / `a_failed_restore_still_closes_and_notifies` — always-close on restore failure — pass
- Assistant context compaction unit tests (`compact::` + overflow retry) — pass

## Environment
| Item | Value |
|---|---|
| Head SHA | see branch tip |
| Branch | `cursor/prefs-touch-close-4ab1` |
| Version | 0.60.5 / versionCode 6000501 |

### Builder host (parent)
`/dev/kvm` present but nested KVM hit `kernel BUG at arch/x86/kvm/x86.c:671` repeatedly; qemu stays ~0% CPU and adb never reaches `device`.

### Sibling fresh VM
No `/dev/kvm`; `clearcpuid=vmx,svm`; `emulator -accel-check` → “KVM requires a CPU that supports vmx or svm”. See `kvm-diag.txt` / `accel-check.txt`.

## Flow outcomes
| Step | Result |
|---|---|
| Button-close (visible Done/close tap) | **not run on builder emulator**; covered by phone unit tests including production-panel portrait |
| Back-close (`KEYCODE_BACK` / Escape) | **not run on builder emulator**; same unit tests |
| Assistant compact (forced small window) | **pass** via `compact::` + `a_conversation_past_the_context_window_compacts_and_retries_once` |
| Screenshots 01–04 | **missing** on builder (blocked by KVM) |

## Needed for a real device smoke
A worker with healthy nested KVM, phone AVD `solidcraft-phone`, install `solidcraft-0.60.5-android-x86_64-test.apk`, then: open Preferences → tap × → confirm no restore banner and window closed → Cancel → Back.
