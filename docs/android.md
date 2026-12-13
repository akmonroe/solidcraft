# SolidCraft for Android

`apps/solidcraft-android` is SolidCraft on Android tablets and phones: the same app as on the
desktop (the start page, sketches, features, the timeline, the 3D view, export), drawn with wgpu
on Vulkan, or on OpenGL ES where Vulkan fails. It is an APK to sideload; it is not on an app store.

Shared host logic lives in `crates/craft-android` (IME insets, SAF document rules, foreground
service / notification state, assistant HTTPS with webpki roots). The app crate is a thin
NativeActivity entry around `SolveApp`: JNI into the Activity, logcat, pthread TLS wrap, agent
seeding, and the Java Activity / manifest stay there. Products register a
`craft_android::assistant::NotificationHost` for FGS calls. Assistant **tools** stay on
SolidCraft's in-process control/MCP command set, not in `craft-android`.

## Building the APK

Linux (x86_64) with a JDK 17 or newer, `curl`, `unzip` and `zip`, and Rust from `rustup` (the
repository's `rust-toolchain.toml` picks the version):

```sh
scripts/android/setup-sdk.sh            # the SDK packages below, into ~/Android/Sdk ($ANDROID_HOME)
scripts/android/build-apk.sh            # target/android/solidcraft-<version>-android-arm64-v8a.apk
```

`build-apk.sh` builds the Rust library with the NDK's clang for each ABI, compiles the Activity's
Java with `javac` and `d8`, links the manifest and launcher icon with `aapt2`, then aligns the APK
for 16 KiB pages (`zipalign -P 16`) and signs it (`apksigner`). There is no Gradle. Options:

| Option | Builds |
|---|---|
| (none) | arm64-v8a (64-bit ARM phones and tablets), the `release` profile |
| `--abi x86_64`, `--abi all` | the emulator's ABI, or both in one APK |
| `--profile profiling` | release without LTO, incremental: quicker rebuilds while working |
| `--lib-only` | the libraries only |
| `--test` | a test build: debuggable, with the control channel (below). Never ship one. |

The Rust library needs a lot of memory to compile (about 10 GB for `solidcraft-engine`): with
less than 16 GB, set `CARGO_BUILD_JOBS=2` or add swap. A first build takes about an hour on four
cores; a rebuild with `--profile profiling` takes minutes.

The APK is signed with the debug key (`~/.android/debug.keystore`, made when missing), which is
all sideloading needs. Set `SC_ANDROID_KEYSTORE`, `SC_ANDROID_KEYSTORE_PASS`, `SC_ANDROID_KEY_ALIAS`
and `SC_ANDROID_KEY_PASS` to sign with a key of your own. Android only installs an update signed
with the same key as the installed app, so keep using one key.

Every input is pinned (`scripts/android/env.sh`, `rust-toolchain.toml`, `Cargo.lock`), and the
files in the APK get the commit's time (`SOURCE_DATE_EPOCH`), so the same commit, toolchain and
key build the same APK. Beside the APK, `target/android/symbols/<abi>/` keeps the library with its
debug information, for `ndk-stack` and `llvm-symbolizer`; the APK's copy keeps function names, so
crash reports name the functions.

`cargo xtask android` runs clippy for both Android targets: the app's code is behind
`cfg(target_os = "android")`, which a host clippy never compiles. Its platform-neutral parts
(the keyboard's events and visibility, the screen insets, documents, what a start reopens, the
graphics choice, the thread-local keys) are tested on the host:
`cargo test -p craft-android --lib` and `cargo test -p solidcraft-android`.

### Toolchain

| Part | Version |
|---|---|
| Rust | as `rust-toolchain.toml` (1.99.1), targets `aarch64-linux-android`, `x86_64-linux-android` |
| NDK | r29 (29.0.14206865) |
| Build tools | 35.0.0 (`aapt2`, `d8`, `zipalign`, `apksigner`) |
| Platform | android-35 (`android.jar`) |
| JDK | 17 or newer (21 tested) |

### The APK

| | |
|---|---|
| Package | `io.tangencylabs.solidcraft` (`SC_ANDROID_PACKAGE` changes it) |
| Version | the workspace's (`0.58.4`), version code `(major·1000000 + minor·1000 + patch)·100 + build`, the APK build `SC_ANDROID_BUILD` in `env.sh` (5800401) |
| minSdk / targetSdk | 26 (Android 8.0) / 35 (Android 15) |
| ABIs | arm64-v8a; x86_64 with `--abi x86_64` or `all` |
| Permissions | none (a test build: network, for its loopback control port) |

## Installing

Copy the APK to the device and open it (allow installing from that app when Android asks), or
from a computer with USB debugging on:

```sh
adb install -r target/android/solidcraft-0.58.4-android-arm64-v8a.apk
```

## Using it

- **Touch.** One finger orbits the view, two fingers pan and pinch to zoom: a first start turns on
  Preferences › Pen › touchscreen navigation. A tap clicks, as a mouse click does.
- **Typing.** A value picked with a finger (a dimension, a dialog's distance) gets SolidCraft's
  number pad instead of the system keyboard, so the keyboard doesn't cover the view; the pad's
  Keyboard key hands the field to the system keyboard. The first tap on a value selects it, so
  what is typed replaces it; the next tap puts the caret where it lands. A text field brings up
  the system keyboard when it is tapped, and the app's layout makes room above it. A hardware
  keyboard types into any field at once.
- **Pen.** The S Pen (or any stylus) is a pen, not a finger: it picks and selects while fingers
  move the view, and its tilt and pressure reach the app. The first pen offers Pencil mode (pen
  selection taps, palm rejection), as on the web app.
- **Mouse and keyboard.** A mouse, or a keyboard cover's touchpad, is a mouse: hover, right-click,
  the wheel. Keyboard shortcuts work with Ctrl and Shift.
- **Back** is Escape: it closes the system keyboard, the open menu, dialog or tool, and does
  nothing when nothing is open. Leave the app with Home or the app switcher.
- **Interface scale.** The first start picks one for the screen, from 1 to 1.25 by its width in
  points (1.25 on a 2112 × 1320 screen at 240 dpi), and 1.15 on a phone, where text then reads at
  about 14 dp; Preferences › Appearance › Interface scale changes it. A phone that ran an earlier
  build keeps the scale that build chose.

### On a phone

A window under 600 dp wide or under 480 dp tall (Android's compact window classes: a phone either
way up, a narrow split screen, a foldable's outer screen) has the phone layout; a wider one has
the tablet layout, exactly as before. The app decides every frame from the window's size, so
turning the phone, resizing a split screen or unfolding switches at once, and the orientation is
never locked.

- The 3D view takes the whole window below the application bar, inside the system bars and the
  camera cutout. The ribbon becomes a tool bar of 48 dp buttons along the bottom (down the left on
  a phone on its side): the tab's most used tools, Finish Sketch while sketching, and More, a sheet
  with every tool of every tab and the workspace menu.
- The buttons at the view's top left open the Browser and History, and while sketching the sketch's
  options, as drawers and sheets. A tap outside, a swipe on the drawer's title toward its edge, its
  close button or Back closes one; starting a tool or a sketch closes it too.
- A feature's editor (Extrude's distance, a sketch's plane) is a sheet along the bottom, which a
  swipe down on its title folds to its title and OK and Cancel, so the model behind it can be picked;
  on a phone on its side, a sheet at the right. Windows (Preferences, the confirmations) fit the
  screen's width. While the system keyboard is up the tool bar gives it its room, and the layout
  stays above the keyboard.
- The navigation bar is left out (fingers move the view; Fit and the views are in the View tab),
  and so are the status bar and docked panels other than these (the Assistant, the bill of
  materials, the parts library, Render's and Drawing's panels). The panel layout itself is kept: a
  wider window has it back as it was.

### Files

Android apps don't see the file system; documents come and go through the system's document
pickers (the Storage Access Framework), which also reach Google Drive and other providers:

- **Open** shows the picker. The app copies the document into its own storage and opens the copy.
  A design opened this way stays linked to its document: **Save** writes the design and then copies
  it back to the document picked. The link and its access last across an app restart, so Save
  writes the same document again.
- **Save As** (and Save of a new design) asks where to save; the design stays linked to that
  document from then on. Preferences › Design › Designs folder can remember a folder (Storage
  Access Framework, including Google Drive): later saves of new files go straight there.
- **Export** (STEP, STL, 3MF, OBJ, DXF and the rest) asks where to save, and the file goes there
  once it is written. The status line ends with "Saved <name>". A remembered folder is used here too.
- Copies run off the window thread, and the status line says which file is being copied. A write
  keeps the previous document until the new bytes are written in full, and puts them back if the
  write fails.
- The start page lists recent designs, including ones opened from a document provider.
- **Open with** and **Share** from a file manager or another app open the document in SolidCraft.
- Settings, autosave copies, copies of opened documents, crash reports and the log are in the
  app's private storage (Settings › Apps › SolidCraft › Storage clears them).

### The app in the background

Android may end an app in the background at any time. SolidCraft keeps a recovery copy of every
change at once, and when the app goes into the background it writes its settings and the list of
open designs. The next start reopens the designs that were open and brings back their unsaved
changes without asking, and an app ended in the background is not reported as a crash. Turning the
screen, a keyboard cover, split screen and DeX are configuration changes the app handles itself:
they don't restart it.

While the in-app AI assistant is mid-turn, a `dataSync` foreground service keeps the process
alive: the agent loop (provider HTTP and tool calls) continues under a partial wake lock with an
ongoing notification (Stop cancels the turn within about two seconds while backgrounded). Logic
keeps running after `Suspended` drops the window via `UserEvent::RunLogicNow` (winit still drains
user events while Paused). Tool execution is driven from `App::logic` / the FGS pulse, not from
painting. `capture_view` returns immediately while backgrounded. An unanswered gate approval posts
an Allow/Deny notification. When the turn finishes (or is cancelled), a normal notification
replaces the ongoing one. `scripts/android/background-smoke.sh` exercises Home mid-run, Stop,
screen-off, and multi-step mock tools.

## Graphics

Preferences › Graphics › Graphics API: **Automatic** offers wgpu both Vulkan and OpenGL ES, and
wgpu takes Vulkan where the device has it. A start that crashes or never draws the 3D view is
remembered: the next start uses OpenGL ES alone, for as long as that works. Choosing Vulkan or
OpenGL ES there takes effect at the next start (swipe the app away and open it again); as on the
desktop, a newly chosen API whose first start never draws the view is put back to the choice
before it, and the app says so.

Curved faces are evaluated on the GPU where the device evaluates a small plan (a plane, a rational
B-spline and a turned curve) as the kernel does, checked once when the view sets up its
tessellation (`solidcraft_ui_egui::gpu_check`); otherwise bodies are meshed on the CPU. Some
mobile drivers evaluate curved faces wrongly, which showed as missing walls on rounded extrusions
(#17952).

### Thread-local keys

Rust's standard library keeps each `thread_local!` in a pthread key on Android (it has no native
thread-locals there), and bionic gives a process 128 keys, shared with the Android runtime and the
graphics driver. SolidCraft uses about 170, and the first use of one past the limit aborted the app
("fatal runtime error: out of TLS keys", the crash of #17942, which a design with a Pipe reached
on opening). The library's own calls to the key functions go to `src/tls_keys.rs` instead
(`-Wl,--wrap`, `build.rs`), which keeps them in a table per thread, held in one of bionic's keys.

## Testing on an emulator

```sh
scripts/android/setup-sdk.sh --emulator
scripts/android/build-apk.sh --test --abi x86_64
scripts/android/emulator-smoke.sh --keep target/android/solidcraft-0.58.4-android-x86_64-test.apk
scripts/android/smoke-flow.py
```

The smoke test makes an x86_64 AVD with a Galaxy Tab S10 FE's screen (2112 × 1320 at 240 dpi),
boots it without a window, installs the APK, starts the app, and keeps a screenshot and the log in
`target/android/smoke`. It needs hardware virtualization (KVM). The emulator draws with SwiftShader
(software Vulkan and OpenGL ES), which is slow but exercises both renderers.

`smoke-flow.py` then drives the test build through the basic flow with the device's own input:
taps and swipes (`adb shell input`), a two-finger pinch written to the emulator's touchscreen, the
system keyboard's keys and the document picker (`uiautomator`). It starts a new design, sketches
and dimensions a rectangle, extrudes it, orbits and zooms, saves the design and exports STEP and
STL to Downloads, ends the app in the background and checks the design comes back, turns the
screen, presses Back, opens the STEP again, builds the pipe of #17942 and starts again on OpenGL
ES. Its screenshots, a screen recording, the log and `results.json` go to
`target/android/smoke/flow`. It needs `adb root` (an image without Google Play) and the image's
own keyboard, whose keys it taps.

A test build listens for the control channel (docs/control-protocol.md) on the device's loopback
port 7878 when it is started with a token, so a script can drive it:

```sh
adb shell am start -n io.tangencylabs.solidcraft/.SolidCraftActivity --es control_token "$TOKEN"
adb forward tcp:7878 tcp:7878
python3 scripts/android/control.py "$TOKEN" '{"method": "ui.inspect"}'
```

The log: `adb logcat -s SolidCraft` (the app's own lines; crashes and the graphics driver's too
with `adb logcat`).

## Known limitations

- No app store build, and no in-app updates: install a newer APK over the old one.
- The clipboard holds text only (copy and paste between apps works; pictures don't).
- A design linked to a document is saved to the app first and copied to the document after; a
  document edited elsewhere while it is open in SolidCraft is overwritten by the next save.
- Pickers that pick a folder (a plugin's folder field, Preferences › Design's folders) are not
  offered: Android gives no folder paths. Open STEP's "Save as separate files" writes the parts
  beside the app's copy of the STEP file, in app storage, not beside the document.
- While an export or a save is copied to its document, the status line shows the app's own copy's
  path for a moment.
- Features that run other programs (send to a slicer, agent chat's local agents, plugins built
  from source) or need the network (update check, problem reports, Workshop links, usage
  statistics) are not available.
- Tested on an x86_64 emulator with software rendering (SwiftShader Vulkan and OpenGL ES); not yet
  on a real device, so the S Pen's hover, tilt and pressure, a device's own GPU driver, DeX and
  split screen are untested, and so are "Open with" and Share from other apps.
