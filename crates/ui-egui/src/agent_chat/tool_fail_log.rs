//! Recent failed assistant tool commands: kept for the Assistant panel, capped, and optionally
//! persisted by the host (Android app storage or web localStorage).

use std::collections::VecDeque;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Most failed tool calls kept in the log.
pub const CAP: usize = 200;

/// One failed tool call the Assistant can show again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FailedToolEntry {
    /// When it failed, Unix seconds.
    pub at: u64,
    /// Tool name (`call_command`, `batch`, …).
    pub tool: String,
    /// Short arguments summary (not the full payload).
    pub args: String,
    /// Error text shown to the user.
    pub error: String,
}

/// Host storage for the failed-tool log.
pub trait FailedToolStore: Send + Sync {
    fn load(&self) -> Result<Vec<FailedToolEntry>, String>;
    fn save(&self, entries: &[FailedToolEntry]) -> Result<(), String>;
}

/// In-memory ring buffer, optionally synced to a [`FailedToolStore`].
#[derive(Default)]
pub struct FailedToolLog {
    entries: VecDeque<FailedToolEntry>,
    store: Option<Arc<dyn FailedToolStore>>,
}

impl FailedToolLog {
    pub fn with_store(store: Option<Arc<dyn FailedToolStore>>) -> FailedToolLog {
        let mut log = FailedToolLog { entries: VecDeque::new(), store };
        if let Some(store) = &log.store {
            match store.load() {
                Ok(loaded) => {
                    for e in loaded.into_iter().rev().take(CAP) {
                        log.entries.push_front(e);
                    }
                }
                Err(e) => log::warn!("failed-tool log could not be loaded: {e}"),
            }
        }
        log
    }

    pub fn entries(&self) -> impl Iterator<Item = &FailedToolEntry> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn record(&mut self, tool: impl Into<String>, args: impl Into<String>, error: impl Into<String>) {
        let entry = FailedToolEntry { at: now_secs(), tool: tool.into(), args: truncate(&args.into(), 240), error: truncate(&error.into(), 500) };
        self.entries.push_front(entry);
        while self.entries.len() > CAP {
            self.entries.pop_back();
        }
        self.persist();
    }

    pub fn record_tool_args(&mut self, tool: &str, args: &Value, error: &str) {
        self.record(tool, summarize_args(args), error);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.persist();
    }

    fn persist(&self) {
        let Some(store) = &self.store else { return };
        let snapshot: Vec<_> = self.entries.iter().cloned().collect();
        if let Err(e) = store.save(&snapshot) {
            log::warn!("failed-tool log could not be saved: {e}");
        }
    }
}

fn now_secs() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn truncate(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

/// A short, single-line summary of tool arguments for the log.
pub fn summarize_args(args: &Value) -> String {
    match args {
        Value::Null => String::new(),
        Value::String(s) => truncate(s, 240),
        Value::Object(map) => {
            if let Some(id) = map.get("id").and_then(Value::as_str) {
                if let Some(params) = map.get("params") {
                    return truncate(&format!("{id} {params}"), 240);
                }
                return truncate(id, 240);
            }
            truncate(&args.to_string(), 240)
        }
        other => truncate(&other.to_string(), 240),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    struct Mem(Mutex<Vec<FailedToolEntry>>);

    impl FailedToolStore for Mem {
        fn load(&self) -> Result<Vec<FailedToolEntry>, String> {
            Ok(self.0.lock().map_err(|e| e.to_string())?.clone())
        }
        fn save(&self, entries: &[FailedToolEntry]) -> Result<(), String> {
            *self.0.lock().map_err(|e| e.to_string())? = entries.to_vec();
            Ok(())
        }
    }

    #[test]
    fn the_log_keeps_the_newest_two_hundred_and_clears() {
        let store = Arc::new(Mem(Mutex::new(Vec::new())));
        let mut log = FailedToolLog::with_store(Some(store.clone()));
        for i in 0..250 {
            log.record(format!("tool-{i}"), "{}", "boom");
        }
        assert_eq!(log.len(), CAP);
        assert_eq!(log.entries().next().map(|e| e.tool.as_str()), Some("tool-249"));
        assert_eq!(store.load().unwrap().len(), CAP, "cap is persisted");
        log.clear();
        assert!(log.is_empty());
        assert!(store.load().unwrap().is_empty(), "clear wipes the persisted copy");
    }

    #[test]
    fn a_restart_reloads_the_persisted_log_newest_first() {
        let store = Arc::new(Mem(Mutex::new(Vec::new())));
        {
            let mut log = FailedToolLog::with_store(Some(store.clone()));
            log.record("a", "{}", "one");
            log.record("b", "{}", "two");
        }
        let reloaded = FailedToolLog::with_store(Some(store));
        assert_eq!(reloaded.len(), 2);
        let tools: Vec<_> = reloaded.entries().map(|e| e.tool.as_str()).collect();
        assert_eq!(tools, ["b", "a"], "newest first after reload");
    }

    #[test]
    fn args_summary_prefers_command_id() {
        assert_eq!(summarize_args(&json!({"id": "solid.box", "params": {"length": 10}})), "solid.box {\"length\":10}");
    }
}
