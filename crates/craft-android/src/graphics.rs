//! Which graphics API a start asks wgpu for.
//!
//! Preferences › Graphics writes `graphics.json`: `backend` (`auto`, `vulkan` or `gl`) and, when
//! the choice changes, a trial (`backend_trial`: the choice before it, and whether a start on the
//! new one began), as on the desktop. A start on a newly chosen API that never comes up sends the
//! next start back to the choice before, which then says so. Automatic offers wgpu both Vulkan
//! and OpenGL ES, and wgpu takes Vulkan where the device has it. This app's own record of each
//! start (`android-graphics.json`) sends the next start to OpenGL ES alone after a start that
//! never came up on Vulkan (a driver that fails or crashes there), and keeps it on OpenGL ES while
//! that works: the app must open, whatever the driver does.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Preferences' graphics settings, in the settings folder.
pub const SETTINGS: &str = "graphics.json";
/// This app's record of the last start, beside them.
pub const RECORD: &str = "android-graphics.json";
const TRIAL: &str = "backend_trial";
/// The files hold a few keys: anything bigger is not read.
const MAX_BYTES: u64 = 64 << 10;
/// The longest choice kept from a trial (the desktop's bound).
const MAX_CHOICE: usize = 256;

/// What a start tried, and what came of it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Record {
    /// `auto`, `vulkan` or `gl`.
    pub tried: String,
    /// The app came up and drew its view on it.
    pub up: bool,
    /// OpenGL ES alone because a start before never came up on Vulkan: kept while it works.
    #[serde(default)]
    pub fallback: bool,
}

/// A Preferences choice on trial in this start: kept once the view is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trial {
    pub requested: String,
    pub previous: String,
}

/// This start's graphics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub record: Record,
    pub trial: Option<Trial>,
    /// A choice that never came up and was put back: that API, and the one in its place.
    pub reverted: Option<(String, String)>,
}

/// The APIs Android has.
fn api(name: &str) -> Option<&'static str> {
    match name {
        "auto" => Some("auto"),
        "vulkan" => Some("vulkan"),
        "gl" => Some("gl"),
        _ => None,
    }
}

fn read_json(path: &Path) -> Option<Value> {
    std::fs::metadata(path).ok().filter(|m| m.is_file() && m.len() <= MAX_BYTES)?;
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn write_json(path: &Path, value: &impl Serialize) {
    let written = serde_json::to_vec(value).map_err(std::io::Error::other).and_then(|bytes| crate::write_atomic(path, &bytes));
    if let Err(e) = written {
        log::warn!("graphics: {} was not written: {e}", path.display());
    }
}

/// The graphics settings in `dir`, as an object (none, unreadable or not an object: empty).
pub fn settings(dir: &Path) -> Map<String, Value> {
    match read_json(&dir.join(SETTINGS)) {
        Some(Value::Object(settings)) => settings,
        _ => Map::new(),
    }
}

/// The API chosen in Preferences (`auto` when none, or one Android lacks).
pub fn chosen(settings: &Map<String, Value>) -> &'static str {
    settings.get("backend").and_then(Value::as_str).and_then(api).unwrap_or("auto")
}

/// The trial at a start, as the desktop has it: one that began and never came up goes back to
/// the choice before; one not begun begins now. Returns the trial running in this start, the
/// choice put back, and whether `settings` changed (to be written before the start).
fn begin_trial(settings: &mut Map<String, Value>) -> (Option<Trial>, Option<(String, String)>, bool) {
    let Some(trial) = settings.get(TRIAL) else { return (None, None, false) };
    let text = |key: &str| trial.get(key).and_then(Value::as_str).map(str::to_string);
    let (requested, previous, started) = (text("requested"), text("previous"), trial.get("started").and_then(Value::as_bool));
    let backend = settings.get("backend").and_then(Value::as_str).map(str::to_string);
    if requested.is_some() && requested != backend {
        // Another edit replaced the choice: the trial is stale.
        settings.remove(TRIAL);
        return (None, None, true);
    }
    let previous = previous.filter(|p| p.len() <= MAX_CHOICE);
    match (requested.filter(|r| api(r).is_some()), previous, started) {
        (Some(requested), Some(previous), _) if requested == previous => {
            settings.remove(TRIAL);
            (None, None, true)
        }
        (Some(requested), Some(previous), Some(true)) => {
            settings.insert("backend".into(), Value::String(previous.clone()));
            settings.remove(TRIAL);
            (None, Some((requested, previous)), true)
        }
        (Some(requested), Some(previous), Some(false)) => {
            if let Some(Value::Object(trial)) = settings.get_mut(TRIAL) {
                trial.insert("started".into(), Value::Bool(true));
            }
            (Some(Trial { requested, previous }), None, true)
        }
        (_, previous, _) => {
            // A damaged trial must not leave the choice it guarded unguarded: back to the choice
            // before when that reads, else Automatic.
            let previous = previous.unwrap_or_else(|| "auto".into());
            let requested = backend.unwrap_or_else(|| "auto".into());
            settings.insert("backend".into(), Value::String(previous.clone()));
            settings.remove(TRIAL);
            (None, Some((requested, previous)), true)
        }
    }
}

/// What to try: the choice, but OpenGL ES alone after a start that never came up on Vulkan (or
/// on both), for as long as that works. A choice on trial is tried as chosen: its own trial
/// puts it back if it fails.
fn decide(chosen: &str, on_trial: bool, before: Option<&Record>) -> Record {
    let failed = before.is_some_and(|b| !b.up && b.tried != "gl");
    let kept = before.is_some_and(|b| b.up && b.fallback);
    let (tried, fallback) = if on_trial || chosen == "gl" {
        (chosen, false)
    } else if failed || kept {
        ("gl", true)
    } else {
        (chosen, false)
    };
    Record { tried: tried.to_string(), up: false, fallback }
}

/// This start's graphics, from the settings and the record in `dir`, both written for it.
pub fn start(dir: &Path) -> Start {
    let mut settings = settings(dir);
    let (trial, reverted, changed) = begin_trial(&mut settings);
    if changed {
        write_json(&dir.join(SETTINGS), &settings);
    }
    let before = read_json(&dir.join(RECORD)).and_then(|v| serde_json::from_value::<Record>(v).ok());
    let record = decide(chosen(&settings), trial.is_some(), before.as_ref());
    if record.fallback && !before.as_ref().is_some_and(|b| b.fallback) {
        log::warn!("graphics: the last start ({}) never came up; starting on OpenGL ES", before.as_ref().map_or("?", |b| b.tried.as_str()));
    }
    write_json(&dir.join(RECORD), &record);
    Start { record, trial, reverted }
}

/// The view came up on this start's API: the record says so, and a choice on trial is kept.
pub fn came_up(dir: &Path, start: &mut Start) {
    start.record.up = true;
    write_json(&dir.join(RECORD), &start.record);
    let Some(trial) = start.trial.take() else { return };
    let mut settings = settings(dir);
    let ours = settings.get(TRIAL).is_some_and(|t| {
        t.get("requested").and_then(Value::as_str) == Some(trial.requested.as_str())
            && t.get("previous").and_then(Value::as_str) == Some(trial.previous.as_str())
            && t.get("started").and_then(Value::as_bool) == Some(true)
    }) && settings.get("backend").and_then(Value::as_str) == Some(trial.requested.as_str());
    // A later edit in Preferences is left alone.
    if ours {
        settings.remove(TRIAL);
        write_json(&dir.join(SETTINGS), &settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("solidcraft-android-graphics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(d: &Path, file: &str, value: Value) {
        std::fs::write(d.join(file), value.to_string()).unwrap();
    }

    fn saved(d: &Path) -> Value {
        Value::Object(settings(d))
    }

    #[test]
    fn automatic_starts_on_both_and_falls_back_to_opengl_es_after_a_start_that_never_came_up() {
        let d = dir("auto");
        let first = start(&d);
        assert_eq!((first.record.tried.as_str(), first.trial.as_ref(), first.reverted.as_ref()), ("auto", None, None));
        // That start never came up (the process died in the driver): OpenGL ES alone, kept while it works.
        let second = start(&d);
        assert_eq!(second.record, Record { tried: "gl".into(), up: false, fallback: true });
        let mut second = second;
        came_up(&d, &mut second);
        assert_eq!(start(&d).record.tried, "gl", "the fallback that works is kept");
        // A fallback start that fails too goes back to both.
        assert_eq!(start(&d).record, Record { tried: "auto".into(), up: false, fallback: false });
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_new_choice_is_on_trial_until_the_view_comes_up_and_goes_back_if_it_never_does() {
        let d = dir("trial");
        write(&d, SETTINGS, json!({"backend": "vulkan", "msaa": 4, "backend_trial": {"previous": "gl", "requested": "vulkan", "started": false}}));
        let mut s = start(&d);
        assert_eq!(s.record.tried, "vulkan");
        assert_eq!(s.trial, Some(Trial { requested: "vulkan".into(), previous: "gl".into() }));
        assert_eq!(saved(&d)["backend_trial"]["started"], json!(true), "the trial's start is written before the window opens");
        came_up(&d, &mut s);
        assert_eq!(saved(&d), json!({"backend": "vulkan", "msaa": 4}), "kept, the other settings as they were");
        // Chosen again, and this time the start never comes up: the next start puts it back.
        write(&d, SETTINGS, json!({"backend": "gl", "backend_trial": {"previous": "vulkan", "requested": "gl", "started": false}}));
        let s = start(&d);
        assert_eq!(s.record.tried, "gl");
        let s = start(&d);
        assert_eq!(s.reverted, Some(("gl".into(), "vulkan".into())));
        assert_eq!(s.record.tried, "vulkan");
        assert_eq!(saved(&d), json!({"backend": "vulkan"}));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_damaged_and_foreign_settings_never_leave_a_choice_unguarded() {
        let d = dir("damaged");
        // Another edit replaced the choice the trial was for.
        write(&d, SETTINGS, json!({"backend": "gl", "backend_trial": {"previous": "auto", "requested": "vulkan", "started": true}}));
        let s = start(&d);
        assert_eq!((s.record.tried.as_str(), s.reverted), ("gl", None));
        assert_eq!(saved(&d), json!({"backend": "gl"}));
        // A trial that doesn't read goes back to the choice before it, or to Automatic.
        write(&d, SETTINGS, json!({"backend": "vulkan", "backend_trial": {"previous": "gl", "requested": "vulkan", "started": "yes"}}));
        assert_eq!(start(&d).reverted, Some(("vulkan".into(), "gl".into())));
        write(&d, SETTINGS, json!({"backend": "vulkan", "backend_trial": {"requested": "vulkan", "previous": "x".repeat(300), "started": false}}));
        let s = start(&d);
        assert_eq!(s.reverted, Some(("vulkan".into(), "auto".into())));
        assert_eq!(saved(&d)["backend"], json!("auto"));
        // An API Android lacks, a file that is not an object, one far too big: Automatic.
        for bytes in [json!({"backend": "metal"}).to_string().into_bytes(), b"[1, 2]".to_vec(), vec![b' '; 70_000], b"{ nope".to_vec()] {
            std::fs::remove_file(d.join(RECORD)).ok();
            std::fs::write(d.join(SETTINGS), bytes).unwrap();
            assert_eq!(start(&d).record.tried, "auto");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_later_edit_in_preferences_is_not_undone_when_the_view_comes_up() {
        let d = dir("later");
        write(&d, SETTINGS, json!({"backend": "vulkan", "backend_trial": {"previous": "auto", "requested": "vulkan", "started": false}}));
        let mut s = start(&d);
        // While this start runs, the user picks OpenGL ES (a new trial).
        let newer = json!({"backend": "gl", "backend_trial": {"previous": "vulkan", "requested": "gl", "started": false}});
        write(&d, SETTINGS, newer.clone());
        came_up(&d, &mut s);
        assert_eq!(saved(&d), newer);
        let _ = std::fs::remove_dir_all(&d);
    }
}
