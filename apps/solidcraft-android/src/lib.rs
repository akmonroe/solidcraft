//! SolidCraft for Android (docs/android.md): thin product entry around [`craft_android`].
//!
//! Shared host logic (IME insets, SAF document rules, FGS state, assistant HTTP) lives in
//! `craft_android`. This crate keeps the NativeActivity entry, JNI / logcat / pthread TLS wrap,
//! the SolidCraft shell around `SolveApp`, the gtrpro agent seed, and the optional control-channel
//! test feature.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod agent_seed;

/// Re-exports of the shared Android host (tests and docs that named these modules before).
pub use craft_android::{HostConfig, documents, graphics, insets, keyboard, resume, write_atomic};

#[cfg(any(target_os = "android", target_os = "linux"))]
pub mod tls_keys;

#[cfg(target_os = "android")]
mod agent_net;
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
    craft_android::agent_http::set_user_agent(HostConfig::SOLIDCRAFT.user_agent);
    if let Err(e) = java::init(HostConfig::SOLIDCRAFT.activity_class) {
        log::error!("Android: activity bridge: {e}");
    }
    craft_android::assistant::set_notification_host(JavaNotificationHost);
    shell::run(app);
    log::logger().flush();
    std::process::exit(0);
}

/// Forwards [`craft_android::assistant::NotificationHost`] calls into the Activity over JNI.
#[cfg(target_os = "android")]
struct JavaNotificationHost;

#[cfg(target_os = "android")]
impl craft_android::assistant::NotificationHost for JavaNotificationHost {
    fn ensure_notification_permission(&self) {
        java::ensure_notification_permission();
    }
    fn assistant_working(&self, step: &str) {
        java::assistant_working(step);
    }
    fn assistant_progress(&self, step: &str) {
        java::assistant_progress(step);
    }
    fn assistant_finished(&self, ok: bool, summary: &str) {
        java::assistant_finished(ok, summary);
    }
    fn assistant_clear_finished(&self) {
        java::assistant_clear_finished();
    }
    fn assistant_approval_needed(&self, id: u64, title: &str) {
        java::assistant_approval_needed(id, title);
    }
    fn assistant_clear_approval(&self) {
        java::assistant_clear_approval();
    }
}
