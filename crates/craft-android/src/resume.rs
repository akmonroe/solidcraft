//! What a start reopens. Android ends an app in the background whenever it wants the memory,
//! without asking, so every start treats the run before as one that may have ended that way: it
//! reopens the designs that run had open and brings back their unsaved changes from the recovery
//! folder, without the "Recover unsaved design?" question a desktop crash gets. Autosave keeps a
//! copy of every change (`recovery_ui`'s `keep_current`), so little or nothing is lost.
//!
//! The run before is known by its marker in the recovery folder ([`MARKER`]): its process id and
//! start time, which name what it left there (`recovery::Run`). As the desktop's reopen guard
//! skips a design the last start died while reopening, a design whose unsaved copy the last start
//! died while bringing back is left to Recover on the start page ([`RESTORING`]).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The marker's file name, in the recovery folder.
pub const MARKER: &str = "android-run.json";

/// A marker is a few numbers: anything bigger is not one.
const MAX_MARKER_BYTES: u64 = 4096;

/// One run of the app: its process and when it started (seconds since 1970).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RunMarker {
    pub pid: u32,
    pub started: u64,
}

/// The run before this one, from its marker in `dir`, which then names this run. `None` on a
/// first start or when the marker doesn't read.
pub fn take_previous(dir: &Path, this: RunMarker) -> Option<RunMarker> {
    let path = dir.join(MARKER);
    let previous = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= MAX_MARKER_BYTES)
        .and_then(|_| std::fs::read(&path).ok())
        .and_then(|bytes| serde_json::from_slice::<RunMarker>(&bytes).ok())
        .filter(|run| *run != this);
    if let Err(e) = write_marker(dir, this) {
        log::warn!("resume: this run's marker was not written: {e}");
    }
    previous
}

fn write_marker(dir: &Path, run: RunMarker) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&run).map_err(std::io::Error::other)?;
    crate::write_atomic(&dir.join(MARKER), &bytes)
}

/// The marker of the unsaved designs a start is bringing back, in the recovery folder.
pub const RESTORING: &str = "android-restoring.json";

/// A start is about to bring back the unsaved copies of `designs` (their names): they are listed
/// until they have opened ([`end_restoring`]).
pub fn begin_restoring(dir: &Path, designs: &[String]) {
    if designs.is_empty() {
        return;
    }
    let written = serde_json::to_vec(designs).map_err(std::io::Error::other).and_then(|bytes| crate::write_atomic(&dir.join(RESTORING), &bytes));
    if let Err(e) = written {
        log::warn!("resume: the restore marker was not written: {e}");
    }
}

/// The designs the start before was bringing back when it ended: a design whose copy stops the
/// app while it opens would stop every start, so a start that finds some lists them and leaves
/// them to Recover on the start page. The marker goes with this read.
pub fn stuck_restoring(dir: &Path) -> Vec<String> {
    let path = dir.join(RESTORING);
    let stuck = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= MAX_RESTORING_BYTES)
        .and_then(|_| std::fs::read(&path).ok())
        .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
        .unwrap_or_default();
    end_restoring(dir);
    stuck
}

/// The copies have opened (or failed to): nothing is being brought back.
pub fn end_restoring(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(RESTORING));
}

/// A list of names: anything bigger is not one.
const MAX_RESTORING_BYTES: u64 = 64 << 10;

/// The design files to reopen, each once, in order: those the run before recorded as open
/// (`recorded`, when it left a record) or else those the settings kept at its last close
/// (`saved`); less those whose unsaved copy comes back instead (`recovered`, the files those
/// copies belong to) and those that stopped a start while being reopened (`stuck`).
pub fn reopen(recorded: Option<Vec<String>>, saved: Vec<String>, recovered: &[String], stuck: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for file in recorded.unwrap_or(saved) {
        if !out.contains(&file) && !recovered.contains(&file) && !stuck.contains(&file) {
            out.push(file);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_start_reads_the_marker_of_the_run_before_and_leaves_its_own() {
        let dir = std::env::temp_dir().join(format!("solidcraft-android-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = RunMarker { pid: 10, started: 1000 };
        assert_eq!(take_previous(&dir, first), None, "a first start");
        let second = RunMarker { pid: 11, started: 2000 };
        assert_eq!(take_previous(&dir, second), Some(first));
        assert_eq!(take_previous(&dir, second), None, "the same run asking again is not a run before");
        std::fs::write(dir.join(MARKER), b"{ not json").unwrap();
        assert_eq!(take_previous(&dir, first), None, "a marker that doesn't read");
        std::fs::write(dir.join(MARKER), vec![b' '; 5000]).unwrap();
        assert_eq!(take_previous(&dir, second), None, "an oversized marker is not read");
        assert_eq!(take_previous(&dir, first), Some(second));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_start_that_ends_while_bringing_designs_back_leaves_them_to_the_next_start_once() {
        let dir = std::env::temp_dir().join(format!("solidcraft-android-restoring-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(stuck_restoring(&dir).is_empty(), "nothing was being brought back");
        let designs = vec!["Bracket".to_string(), "Lid".to_string()];
        begin_restoring(&dir, &designs);
        assert_eq!(stuck_restoring(&dir), designs, "the start ended before they opened");
        assert!(stuck_restoring(&dir).is_empty(), "said once: the start after reopens normally");
        begin_restoring(&dir, &designs);
        end_restoring(&dir);
        assert!(stuck_restoring(&dir).is_empty(), "they opened");
        std::fs::write(dir.join(RESTORING), vec![b'['; 70_000]).unwrap();
        assert!(stuck_restoring(&dir).is_empty(), "an oversized marker is not read");
        assert!(!dir.join(RESTORING).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopens_what_was_open_once_without_recovered_or_stuck_designs() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let recorded = Some(s(&["/d/a.sc", "/d/b.sc", "/d/a.sc", "/d/c.sc"]));
        assert_eq!(reopen(recorded, s(&["/d/old.sc"]), &s(&["/d/b.sc"]), &s(&["/d/c.sc"])), s(&["/d/a.sc"]));
        assert_eq!(reopen(None, s(&["/d/old.sc"]), &[], &[]), s(&["/d/old.sc"]), "no record: the designs open at the last close");
    }
}
