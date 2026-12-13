//! Shared Android host for Craft apps (SolidCraft today; FieldCraft later).
//!
//! Platform-neutral modules (insets, keyboard, documents, resume, graphics, assistant FGS
//! state) are tested on the host. Product apps supply JNI / Activity calls through
//! [`assistant::NotificationHost`] and keep their own NativeActivity entry, logcat logger,
//! and pthread TLS wrap.
//!
//! The in-app assistant's **tools** stay with each app (its MCP / control command set). This
//! crate only supplies HTTPS transport, file-backed secrets, and the foreground-service state
//! machine. Context-window compaction lives with each app's chat UI (SolidCraft:
//! `agent_chat::compact`).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod assistant;
pub mod documents;
pub mod graphics;
pub mod insets;
pub mod keyboard;
pub mod resume;

#[cfg(feature = "agent")]
pub mod agent_http;

/// Product identity the Android host needs when building HTTP or naming an Activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostConfig {
    /// Fully-qualified Activity class the product's JNI bridge calls (e.g. `io….SolidCraftActivity`).
    pub activity_class: &'static str,
    /// `User-Agent` for assistant HTTPS.
    pub user_agent: &'static str,
}

impl HostConfig {
    /// SolidCraft's shipped Activity and User-Agent.
    pub const SOLIDCRAFT: HostConfig = HostConfig {
        activity_class: "io.tangencylabs.solidcraft.SolidCraftActivity",
        user_agent: "SolidCraft",
    };
}

/// Write `bytes` to `path` whole or not at all (a copy beside it, renamed over it), making its
/// folder first.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::other("not a file path"));
    };
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{}.tmp", name.to_string_lossy()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents;
    use crate::insets::Insets;

    #[test]
    fn host_config_names_the_solidcraft_activity() {
        assert!(HostConfig::SOLIDCRAFT.activity_class.ends_with(".SolidCraftActivity"));
        assert_eq!(HostConfig::SOLIDCRAFT.user_agent, "SolidCraft");
    }

    #[test]
    fn public_insets_and_document_helpers_stay_usable() {
        let insets = Insets { top: 48.0, bottom: 72.0, keyboard: 600.0, ..Insets::default() };
        assert!(insets.keyboard_up());
        assert_eq!(insets.safe_area(2.0, 1320.0).0.bottom, 300.0);
        assert_eq!(documents::mime_for("shot.png"), "image/png");
        assert_eq!(documents::safe_name("a/../b.sc", None), "b.sc");
    }
}
