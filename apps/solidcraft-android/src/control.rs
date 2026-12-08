//! The control channel (docs/control-protocol.md), in test builds only (the `control` feature):
//! a loopback port that a test reaches through `adb forward`, to drive the app with commands and
//! take screenshots of it (scripts/android/emulator-smoke.sh). A build without the feature, the
//! one that ships, has no listener at all.
//!
//! The channel starts only when the Activity was started with a token (`--es control_token`,
//! which it puts in `SOLIDCRAFT_CONTROL_TOKEN`); every connection must show it first.

use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};
use solidcraft_control::ControlRequest;
use solidcraft_control::server::{Hub, Protocol, Summary};
use solidcraft_engine::control_pending;

/// The port when the Activity names none (`--ei control_port`).
const PORT: u16 = 7878;
/// A token shorter than this is refused: anything on the device can reach a loopback port.
const MIN_TOKEN: usize = 16;

/// What SolidCraft's requests mean to the control server, as the desktop app says it.
struct SolidCraft;

impl Protocol for SolidCraft {
    fn summary(&self, method: &str, p: &Value) -> Summary {
        let command = match method {
            "engine.execute" | "command" => p.get("command").and_then(Value::as_str).and_then(solidcraft_engine::find_command).map(|c| c.id),
            _ => None,
        };
        let steps = match method {
            "engine.batch" | "engine.script" => p.get("commands").and_then(Value::as_array).map(Vec::len),
            _ => None,
        };
        Summary {
            what: control_pending::describe(method, p),
            effect: control_pending::effect(method, p),
            command,
            steps,
            long: method == "engine.batch" || method == "assistant.wait",
        }
    }

    fn document(&self) -> &'static str {
        "design"
    }

    fn change_event(&self) -> &'static str {
        "design.changed"
    }

    fn revision_method(&self) -> &'static str {
        "document.revision"
    }

    fn docs(&self) -> &'static str {
        "docs/control-protocol.md"
    }

    fn capabilities(&self) -> Value {
        json!({ "version": env!("CARGO_PKG_VERSION"), "platform": "android" })
    }

    fn background(&self) -> Vec<Value> {
        solidcraft_ui_egui::file_load_running_summary()
    }
}

/// Listen when a token was given: the requests, for `SolveApp::with_control`.
pub fn start(ctx: &egui::Context) -> Option<Receiver<ControlRequest>> {
    let token = std::env::var("SOLIDCRAFT_CONTROL_TOKEN").ok().filter(|t| t.len() >= MIN_TOKEN)?;
    let port = std::env::var("SOLIDCRAFT_CONTROL_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(PORT);
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(e) => {
            log::warn!("control: 127.0.0.1:{port} could not be opened: {e}");
            return None;
        }
    };
    let (tx, rx) = channel();
    let wake = ctx.clone();
    let hub = Arc::new(Hub::new(SolidCraft, move || wake.request_repaint(), solidcraft_engine::MAX_LINE));
    match hub.listen(listener, token, tx, false) {
        Ok(()) => {
            log::info!("control: listening on 127.0.0.1:{port}");
            Some(rx)
        }
        Err(e) => {
            log::warn!("control: not started: {e}");
            None
        }
    }
}
