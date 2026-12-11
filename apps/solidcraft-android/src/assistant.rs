//! Android foreground-service bridge for the in-app assistant: keep the agent loop alive while
//! the Activity is backgrounded (no window after `Suspended`), show ongoing / finished /
//! approval notifications, and wake the event loop with `UserEvent::RunLogicNow`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::java;

/// True while the Activity has saved for the background (window gone). Capture may skip.
static AWAY: AtomicBool = AtomicBool::new(false);
/// True while we have promoted the assistant foreground service for the current turn.
static FGS_UP: AtomicBool = AtomicBool::new(false);
/// Set from the notification Stop action; drained on the event-loop thread.
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Pending approval id from the shade Allow/Deny actions; `None` means deny when set with false.
static APPROVAL_ALLOW: Mutex<Option<(u64, bool)>> = Mutex::new(None);
/// Last progress text pushed to the notification (avoid spamming identical updates).
static LAST_STEP: Mutex<String> = Mutex::new(String::new());
/// Last approval id we posted a notification for.
static LAST_APPROVAL: Mutex<Option<u64>> = Mutex::new(None);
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

/// Wake the event loop: prefer `RunLogicNow` (works with no window / while Paused).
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

#[allow(dead_code)]
pub fn away() -> bool {
    AWAY.load(Ordering::Relaxed)
}

/// Notification Stop: cancel as soon as the next logic pass runs (and wake that pass now).
pub fn request_stop() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    wake_logic();
}

pub fn take_stop_requested() -> bool {
    STOP_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Allow/Deny from the approval notification.
pub fn request_approval(id: u64, allow: bool) {
    if let Ok(mut slot) = APPROVAL_ALLOW.lock() {
        *slot = Some((id, allow));
    }
    wake_logic();
}

pub fn take_approval() -> Option<(u64, bool)> {
    APPROVAL_ALLOW.lock().ok().and_then(|mut s| s.take())
}

/// Start the foreground service for an active assistant turn.
pub fn start_working(step: &str) {
    FGS_UP.store(true, Ordering::Relaxed);
    if let Ok(mut last) = LAST_STEP.lock() {
        *last = step.to_string();
    }
    java::ensure_notification_permission();
    // Drop a stale completion from a previous run before showing "working…".
    java::assistant_clear_finished();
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
    finish_inner(ok, summary, false);
}

/// Stop from the shade: always post cancelled / tear down, even if `start_working` never ran
/// (e.g. the turn was cancelled before the first FGS tick).
pub fn finish_forced(ok: bool, summary: &str) {
    finish_inner(ok, summary, true);
}

fn finish_inner(ok: bool, summary: &str, force: bool) {
    let was_up = FGS_UP.swap(false, Ordering::Relaxed);
    if !was_up && !force {
        log::info!("Android: assistant finish skipped (FGS not up): ok={ok}");
        return;
    }
    log::info!(
        "Android: assistant finish ok={ok} force={force} was_up={was_up} summary={}",
        summary.chars().take(80).collect::<String>()
    );
    if let Ok(mut last) = LAST_STEP.lock() {
        last.clear();
    }
    if let Ok(mut last) = LAST_APPROVAL.lock() {
        *last = None;
    }
    java::assistant_clear_approval();
    java::assistant_finished(ok, summary);
}

pub fn fgs_up() -> bool {
    FGS_UP.load(Ordering::Relaxed)
}

/// Show or refresh an "Approval needed" notification for a held request.
pub fn notify_approval(id: u64, title: &str) {
    if let Ok(mut last) = LAST_APPROVAL.lock() {
        if *last == Some(id) {
            return;
        }
        *last = Some(id);
    }
    if !FGS_UP.load(Ordering::Relaxed) {
        // Promote so Allow/Deny can keep the process alive while the shade is open.
        FGS_UP.store(true, Ordering::Relaxed);
        java::ensure_notification_permission();
        java::assistant_clear_finished();
    }
    java::assistant_approval_needed(id, title);
}

pub fn clear_approval_notice() {
    let had = LAST_APPROVAL.lock().ok().and_then(|mut last| last.take());
    if had.is_some() {
        java::assistant_clear_approval();
    }
}

/// On Activity create / cold start: drop a leftover finished banner from a prior process.
pub fn clear_stale_finished() {
    java::assistant_clear_finished();
}
