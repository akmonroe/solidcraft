//! SolidCraft for Android (docs/android.md): the full SolidCraft UI (`solidcraft_ui_egui::SolveApp`)
//! in a `NativeActivity`, drawn with wgpu (Vulkan, or OpenGL ES where Vulkan fails).
//!
//! The APK holds this library and a small Java Activity (`android/java`), which subclasses
//! `NativeActivity` for what Android only offers in Java: the document pickers of the Storage
//! Access Framework, documents opened from other apps ("Open with"), the on-screen keyboard's
//! text, the screen insets (system bars, cutout, keyboard) and the clipboard. It queues what it
//! hears as JSON events that the shell reads each frame ([`java`]), and starts the app with its
//! environment pointed at the app's own storage.
//!
//! The modules without the Android cfg are plain logic, tested on the host: what the keyboard
//! types ([`keyboard`]), the safe area ([`insets`]), where picked documents live and how they
//! reach their providers ([`documents`]), and what a start reopens ([`resume`]). The thread-local
//! keys the library uses in place of bionic's 128 ([`tls_keys`]) are tested on a Linux host.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod agent_seed;
pub mod documents;
pub mod graphics;
pub mod insets;
pub mod keyboard;
pub mod resume;
#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod tls_keys;

/// Write `bytes` to `path` whole or not at all (a copy beside it, renamed over it), making its
/// folder first.
pub(crate) fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::other("not a file path"));
    };
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{}.tmp", name.to_string_lossy()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(target_os = "android")]
mod agent_net;
#[cfg(target_os = "android")]
mod assistant;
#[cfg(all(target_os = "android", feature = "control"))]
mod control;
#[cfg(target_os = "android")]
mod java;
#[cfg(target_os = "android")]
mod logcat;
#[cfg(target_os = "android")]
mod pointers;
#[cfg(target_os = "android")]
mod shell;

/// The entry point android-activity calls on its `android_main` thread once the Activity is
/// created. It returns when the Activity is destroyed; the process then ends, since a new
/// Activity cannot start winit's event loop a second time in the same process.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    shell::run(app);
    log::logger().flush();
    std::process::exit(0);
}
