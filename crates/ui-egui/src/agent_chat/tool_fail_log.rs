//! Recent failed assistant tool commands: kept for the Assistant panel, capped, and optionally
//! persisted by the host (Android app storage or web localStorage).

use std::collections::VecDeque;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Most failed tool calls kept in the log.
pub const CAP: usize = 200;

/// Web localStorage key for the failed-tool log (`apps/solidcraft-web`).
pub const WEB_STORAGE_KEY: &str = "solidcraft.agent.failed-tools";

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

/// Serialize the log for a JSON file or localStorage value.
pub fn entries_to_json(entries: &[FailedToolEntry]) -> Result<String, String> {
    serde_json::to_string(entries).map_err(|e| e.to_string())
}

/// Parse a JSON file or localStorage value into log entries.
pub fn entries_from_json(raw: &str) -> Result<Vec<FailedToolEntry>, String> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(raw).map_err(|e| e.to_string())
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
        let Some(store) = &self.store else {
            log::warn!("failed-tool log has no store; skip persist ({} entries)", self.entries.len());
            return;
        };
        let snapshot: Vec<_> = self.entries.iter().cloned().collect();
        match store.save(&snapshot) {
            Ok(()) => log::info!("failed-tool log persisted {} entries", snapshot.len()),
            Err(e) => log::warn!("failed-tool log could not be saved: {e}"),
        }
    }
}

/// Atomic JSON file store used on Android (`files/.config/solidcraft/agent-failed-tools.json`).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct JsonFileStore {
    path: std::path::PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl JsonFileStore {
    pub fn new(path: std::path::PathBuf) -> JsonFileStore {
        JsonFileStore { path }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl FailedToolStore for JsonFileStore {
    fn load(&self) -> Result<Vec<FailedToolEntry>, String> {
        if !self.path.is_file() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(&self.path).map_err(|e| e.to_string())?;
        entries_from_json(&raw)
    }

    fn save(&self, entries: &[FailedToolEntry]) -> Result<(), String> {
        if entries.is_empty() {
            // Clear deletes the file so a force-stop cannot resurrect a stale copy.
            if self.path.is_file() {
                std::fs::remove_file(&self.path).map_err(|e| e.to_string())?;
                log::info!("failed-tool log deleted {}", self.path.display());
            } else {
                log::info!("failed-tool log clear: no file at {}", self.path.display());
            }
            let tmp = self.path.with_extension("json.tmp");
            if tmp.is_file() {
                let _ = std::fs::remove_file(&tmp);
            }
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let raw = entries_to_json(entries)?;
        // Write beside the file then rename, so a crash mid-write never leaves a half file.
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, raw.as_bytes()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        log::info!("failed-tool log wrote {} entries to {}", entries.len(), self.path.display());
        Ok(())
    }
}

/// In-memory stand-in for web localStorage (same key and JSON shape as the browser store).
#[derive(Default)]
pub struct MapStore {
    key: String,
    map: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl MapStore {
    pub fn new(key: impl Into<String>) -> MapStore {
        MapStore { key: key.into(), map: std::sync::Mutex::new(std::collections::HashMap::new()) }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.map.lock().ok()?.get(key).cloned()
    }
}

impl FailedToolStore for MapStore {
    fn load(&self) -> Result<Vec<FailedToolEntry>, String> {
        let raw = self.map.lock().map_err(|e| e.to_string())?.get(&self.key).cloned().unwrap_or_default();
        entries_from_json(&raw)
    }

    fn save(&self, entries: &[FailedToolEntry]) -> Result<(), String> {
        let mut map = self.map.lock().map_err(|e| e.to_string())?;
        if entries.is_empty() {
            map.remove(&self.key);
            return Ok(());
        }
        map.insert(self.key.clone(), entries_to_json(entries)?);
        Ok(())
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn android_json_file_round_trips_append_clear_and_reload() {
        let dir = std::env::temp_dir().join(format!("sc-failed-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(".config").join("solidcraft").join("agent-failed-tools.json");
        let store = Arc::new(JsonFileStore::new(path.clone()));
        {
            let mut log = FailedToolLog::with_store(Some(store.clone()));
            log.record("solid.box", "{}", "denied");
            log.record("call_command", "solid.extrude", "timeout");
            assert!(path.is_file(), "append creates {path:?}");
            let raw = std::fs::read_to_string(&path).expect("read");
            assert!(raw.contains("solid.box") && raw.contains("call_command"), "{raw}");
        }
        let reloaded = FailedToolLog::with_store(Some(store.clone()));
        assert_eq!(reloaded.len(), 2);
        let tools: Vec<_> = reloaded.entries().map(|e| e.tool.as_str()).collect();
        assert_eq!(tools, ["call_command", "solid.box"]);
        let mut log = FailedToolLog::with_store(Some(store));
        log.clear();
        assert!(!path.is_file(), "clear deletes the persisted file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_local_storage_json_round_trips_on_the_same_key() {
        let store = Arc::new(MapStore::new(WEB_STORAGE_KEY));
        {
            let mut log = FailedToolLog::with_store(Some(store.clone()));
            log.record("a", "{}", "one");
            log.record("b", "{}", "two");
            let raw = store.get(WEB_STORAGE_KEY).expect("saved under the web key");
            assert_eq!(WEB_STORAGE_KEY, "solidcraft.agent.failed-tools");
            let parsed = entries_from_json(&raw).unwrap();
            assert_eq!(parsed.len(), 2);
        }
        let reloaded = FailedToolLog::with_store(Some(store.clone()));
        assert_eq!(reloaded.len(), 2);
        let mut log = FailedToolLog::with_store(Some(store.clone()));
        log.clear();
        assert!(store.get(WEB_STORAGE_KEY).is_none(), "clear removes the web key");
        assert!(FailedToolLog::with_store(Some(store)).is_empty());
    }
}
