//! Android foreground-service bridge for the in-app assistant: keep the agent loop alive while
//! the Activity is backgrounded (no window after `Suspended`), show ongoing / finished
//! notifications, and wake the event loop with `UserEvent::RunLogicNow`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::java;

/// True while the Activity has saved for the background (window gone). Capture may skip.
static AWAY: AtomicBool = AtomicBool::new(false);
/// True while we have promoted the assistant foreground service for the current turn.
static FGS_UP: AtomicBool = AtomicBool::new(false);
/// Last progress text pushed to the notification (avoid spamming identical updates).
static LAST_STEP: Mutex<String> = Mutex::new(String::new());
/// Sends `UserEvent::RunLogicNow` once the event loop hands over its proxy.
static LOGIC_WAKE: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();

fn logic_wake_slot() -> &'static Mutex<Option<Arc<dyn Fn() + Send + Sync>>> {
    LOGIC_WAKE.get_or_init(|| Mutex::new(None))
}

/// Remember how to run a logic pass without waiting for a compositor frame (Android Suspended).
pub fn set_logic_wake(waker: impl Fn() + Send + Sync + 'static) {
    let mut slot = logic_wake_slot().lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(Arc::new(waker));
}

/// Wake the event loop: prefer `RunLogicNow` (works with no window).
pub fn wake_logic() {
    let waker = logic_wake_slot().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(waker) = waker {
        waker();
    }
}

pub fn set_away(away: bool) {
    AWAY.store(away, Ordering::Relaxed);
    solidcraft_ui_egui::agent_chat::set_background_capture_skip(away);
}

#[allow(dead_code)] // Read by future capture / diagnostics hooks.
pub fn away() -> bool {
    AWAY.load(Ordering::Relaxed)
}

/// Start the foreground service for an active assistant turn.
pub fn start_working(step: &str) {
    FGS_UP.store(true, Ordering::Relaxed);
    if let Ok(mut last) = LAST_STEP.lock() {
        *last = step.to_string();
    }
    java::ensure_notification_permission();
    java::assistant_working(step);
}

pub fn update_progress(step: &str) {
    if !FGS_UP.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(mut last) = LAST_STEP.lock() {
        if *last == step {
            return;
        }
        *last = step.to_string();
    }
    java::assistant_progress(step);
}

pub fn finish(ok: bool, summary: &str) {
    if !FGS_UP.swap(false, Ordering::Relaxed) {
        return;
    }
    if let Ok(mut last) = LAST_STEP.lock() {
        last.clear();
    }
    java::assistant_finished(ok, summary);
}

pub fn fgs_up() -> bool {
    FGS_UP.load(Ordering::Relaxed)
}
