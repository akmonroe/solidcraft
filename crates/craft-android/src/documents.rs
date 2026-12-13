//! Documents the user picks or hands to the app, through Android's Storage Access Framework.
//!
//! The engine reads and writes files by path, and a picked document is a `content://` uri, which
//! is no path. So every picked document has a file of its own in the app's storage:
//!
//! - Open copies the document in, and the engine opens the copy. A design opened that way, and a
//!   design saved with Save As, stays linked to its document ([`Links`]): each time the design is
//!   saved, the shell copies the saved file back out, so the document the user picked is the one
//!   that changes.
//! - An export is written to a file of its own ([`Outgoing`]) and copied to the document picked
//!   for it once it is written; then the file goes.
//!
//! The copies themselves are the Activity's (Java streams, on a worker thread); this module
//! decides what goes where and when.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// What a picker was opened for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// A file to read; `extensions` are those the command reads (the first names a document
    /// whose name has none).
    Open { extensions: Vec<String> },
    /// Where a design is saved: it stays linked to the document.
    SaveDesign,
    /// Where an export goes.
    Export,
    /// A folder to remember as the place new saves go.
    Folder,
}

/// A picker's answer: a path, or `None` when cancelled or failed.
type Slot = Rc<RefCell<(Option<Option<String>>, Option<Waker>)>>;

/// The pickers waiting for their answers, by request number.
#[derive(Default)]
pub struct Answers {
    next: u32,
    waiting: HashMap<u32, (Purpose, Slot)>,
}

/// The answer to one picker: what the host's picker service returns.
pub struct Answer(Slot);

impl Future for Answer {
    type Output = Option<String>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = self.0.borrow_mut();
        match slot.0.take() {
            Some(answer) => Poll::Ready(answer),
            None => {
                slot.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// The highest request number the Activity is given; Android's request codes are 16 bits.
const MAX_REQUEST: u32 = 0xffff;

impl Answers {
    /// A new request for `purpose`: its number and its answer.
    pub fn ask(&mut self, purpose: Purpose) -> (u32, Answer) {
        self.next = if self.next >= MAX_REQUEST { 1 } else { self.next + 1 };
        let slot: Slot = Rc::default();
        // A request number still waiting from long ago is answered with a cancel.
        if let Some((_, old)) = self.waiting.insert(self.next, (purpose, slot.clone())) {
            fill(&old, None);
        }
        (self.next, Answer(slot))
    }

    /// What request `id` was for, while it waits.
    pub fn purpose(&self, id: u32) -> Option<&Purpose> {
        self.waiting.get(&id).map(|(purpose, _)| purpose)
    }

    /// Answer request `id`; an unknown one is ignored.
    pub fn answer(&mut self, id: u32, path: Option<String>) {
        if let Some((_, slot)) = self.waiting.remove(&id) {
            fill(&slot, path);
        }
    }

    /// Whether any picker is waiting.
    pub fn any(&self) -> bool {
        !self.waiting.is_empty()
    }
}

fn fill(slot: &Slot, path: Option<String>) {
    let mut slot = slot.borrow_mut();
    slot.0 = Some(path);
    if let Some(waker) = slot.1.take() {
        waker.wake();
    }
}

/// The MIME type a picker is told for a file named `name`. Most CAD types have no MIME type a
/// document provider knows, and a provider that knows a type may change the name's extension to
/// its own: those go as `application/octet-stream`, which keeps the name as it is.
pub fn mime_for(name: &str) -> &'static str {
    let ext = extension(name).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// The lower-case extension of a file name, without the dot.
pub fn extension(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && ext.len() <= 16).then(|| ext.to_ascii_lowercase())
}

/// The longest file name kept (bytes); longer ones keep their start and extension.
const MAX_NAME: usize = 120;

/// A name a provider gave, made safe to name a file here: no folders, no control characters or
/// characters Android's storage refuses, not empty, at most [`MAX_NAME`] bytes, and ending in
/// `.ext` of `fallback` when it has no extension (a provider that shows names without one).
pub fn safe_name(name: &str, fallback: Option<&str>) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut clean: String = base.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '*' | ':' | '<' | '>' | '?' | '|')).collect();
    clean = clean.trim().trim_start_matches('.').to_string();
    if clean.is_empty() {
        clean = "document".into();
    }
    if extension(&clean).is_none()
        && let Some(ext) = fallback.filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        clean = format!("{clean}.{ext}");
    }
    if clean.len() > MAX_NAME {
        let ext = extension(&clean).map(|e| format!(".{e}")).unwrap_or_default();
        let mut end = MAX_NAME.saturating_sub(ext.len());
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        clean = format!("{}{ext}", &clean[..end]);
    }
    clean
}

/// Where a document's file lives: in a folder of its own under `root`, named after its uri, so two
/// documents with the same name never share a file and the same document always gets the same
/// one.
pub fn file_for(root: &Path, uri: &str, name: &str) -> PathBuf {
    // FNV-1a: stable across runs and builds, which the hasher of the standard library is not.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in uri.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    root.join(format!("{hash:016x}")).join(name)
}

/// When a file was last changed and its size: what says it changed since.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Stamp {
    pub secs: u64,
    pub nanos: u32,
    pub len: u64,
}

impl Stamp {
    /// The file's stamp, or `None` when it isn't there (or is no file).
    pub fn of(path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?;
        let since = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(Stamp { secs: since.as_secs(), nanos: since.subsec_nanos(), len: meta.len() })
    }
}

/// A design file linked to the document it came from or was saved as.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Link {
    /// The file the engine opens and saves.
    pub path: String,
    /// The document (`content://`).
    pub uri: String,
    /// The document's name, as its provider shows it.
    pub name: String,
    /// The file as it was when last copied out (or in): a different stamp means a save to copy.
    #[serde(default)]
    pub stamp: Option<Stamp>,
}

/// The linked designs, kept in a small file so the links outlive the process.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Links {
    #[serde(default)]
    pub links: Vec<Link>,
}

/// The most links kept; the oldest go first.
const MAX_LINKS: usize = 256;
/// The links file is small; anything bigger is not read.
const MAX_LINKS_BYTES: u64 = 1 << 20;

impl Links {
    /// The links in `file`; none when it isn't there or doesn't read.
    pub fn load(file: &Path) -> Links {
        std::fs::metadata(file)
            .ok()
            .filter(|m| m.is_file() && m.len() <= MAX_LINKS_BYTES)
            .and_then(|_| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<Links>(&bytes).ok())
            .map(|mut links| {
                links.links.truncate(MAX_LINKS);
                links
            })
            .unwrap_or_default()
    }

    /// Write the links to `file`, whole (through a temporary file beside it).
    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, file)
    }

    /// Link `path` to `uri`, replacing a link the path had. `stamp`: the file as it is now, when
    /// it already holds the document (it was copied in), or `None` when its next state is to be
    /// copied out.
    pub fn link(&mut self, path: &str, uri: &str, name: &str, stamp: Option<Stamp>) {
        self.links.retain(|l| l.path != path);
        self.links.push(Link { path: path.into(), uri: uri.into(), name: name.into(), stamp });
        if self.links.len() > MAX_LINKS {
            self.links.remove(0);
        }
    }

    /// The link of `path`.
    pub fn of(&self, path: &str) -> Option<&Link> {
        self.links.iter().find(|l| l.path == path)
    }

    /// The links whose file changed since it was last copied: saves to copy out, with the stamp
    /// each is at now.
    pub fn changed(&self) -> Vec<(Link, Stamp)> {
        self.links
            .iter()
            .filter_map(|l| {
                let now = Stamp::of(Path::new(&l.path))?;
                (l.stamp != Some(now)).then(|| (l.clone(), now))
            })
            .collect()
    }

    /// `path` was copied out at `stamp`.
    pub fn copied(&mut self, path: &str, stamp: Stamp) {
        if let Some(l) = self.links.iter_mut().find(|l| l.path == path) {
            l.stamp = Some(stamp);
        }
    }

    /// Forget the links whose file is gone.
    pub fn prune(&mut self) {
        self.links.retain(|l| Path::new(&l.path).is_file());
    }
}

/// An export on its way to the document picked for it.
#[derive(Clone, Debug)]
pub struct Outgoing {
    /// The file the export is written to.
    pub path: PathBuf,
    /// The document picked for it.
    pub uri: String,
    /// The document's name, for what the status line says.
    pub name: String,
    since: Instant,
    seen: Option<(Stamp, Instant)>,
}

/// Where an [`Outgoing`] export is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Not written yet, or still being written.
    Waiting,
    /// Written and unchanged for [`SETTLED`]: copy it.
    Written,
    /// Nothing was written in [`ABANDONED`] (the export failed or was refused): the picked
    /// document stays empty and goes.
    Abandoned,
}

/// How long a written export must stay unchanged before it is copied.
pub const SETTLED: Duration = Duration::from_millis(750);
/// How long an export may take to appear before its document is given up.
pub const ABANDONED: Duration = Duration::from_secs(600);

impl Outgoing {
    pub fn new(path: PathBuf, uri: &str, name: &str, now: Instant) -> Outgoing {
        Outgoing { path, uri: uri.into(), name: name.into(), since: now, seen: None }
    }

    /// Where the export is at `now`, its file being at `stamp` (`None`: not there yet), while the
    /// app is (`busy`) or isn't writing files.
    pub fn poll(&mut self, now: Instant, stamp: Option<Stamp>, busy: bool) -> State {
        let Some(stamp) = stamp else {
            return if !busy && now.saturating_duration_since(self.since) >= ABANDONED { State::Abandoned } else { State::Waiting };
        };
        match self.seen {
            Some((seen, at)) if seen == stamp => {
                if !busy && now.saturating_duration_since(at) >= SETTLED {
                    State::Written
                } else {
                    State::Waiting
                }
            }
            _ => {
                self.seen = Some((stamp, now));
                State::Waiting
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_reach_the_picker_that_asked() {
        let mut answers = Answers::default();
        let (first, mut a) = answers.ask(Purpose::Export);
        let (second, mut b) = answers.ask(Purpose::SaveDesign);
        assert_ne!(first, second);
        assert_eq!(answers.purpose(second), Some(&Purpose::SaveDesign));
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(Pin::new(&mut a).poll(&mut cx).is_pending());
        answers.answer(second, Some("/x/b.sc".into()));
        answers.answer(999, Some("/nowhere".into()));
        assert_eq!(Pin::new(&mut b).poll(&mut cx), Poll::Ready(Some("/x/b.sc".into())));
        answers.answer(first, None);
        assert_eq!(Pin::new(&mut a).poll(&mut cx), Poll::Ready(None));
        assert!(!answers.any());
    }

    #[test]
    fn mime_types_keep_cad_names_as_they_are() {
        assert_eq!(mime_for("Bracket.step"), "application/octet-stream");
        assert_eq!(mime_for("Bracket.STL"), "application/octet-stream");
        assert_eq!(mime_for("Part.sc"), "application/octet-stream");
        assert_eq!(mime_for("render.PNG"), "image/png");
        assert_eq!(mime_for("sheet.pdf"), "application/pdf");
        assert_eq!(mime_for("noext"), "application/octet-stream");
    }

    #[test]
    fn provider_names_become_safe_file_names() {
        assert_eq!(safe_name("Bracket.step", None), "Bracket.step");
        assert_eq!(safe_name("../../etc/passwd", Some("sc")), "passwd.sc");
        assert_eq!(safe_name("a:b?c.stl", None), "abc.stl");
        assert_eq!(safe_name("  .hidden  ", None), "hidden");
        assert_eq!(safe_name("", Some("step")), "document.step");
        assert_eq!(safe_name("Part", Some("sc")), "Part.sc", "a provider that shows no extension");
        assert_eq!(safe_name("Part", Some("../x")), "Part", "a fallback is an extension, nothing else");
        let long = format!("{}.step", "é".repeat(200));
        let short = safe_name(&long, None);
        assert!(short.len() <= MAX_NAME && short.ends_with(".step") && short.starts_with('é'));
    }

    #[test]
    fn each_document_gets_its_own_stable_file() {
        let root = Path::new("/data/documents");
        let a = file_for(root, "content://a/1", "Part.sc");
        assert_eq!(a, file_for(root, "content://a/1", "Part.sc"));
        assert_ne!(a.parent(), file_for(root, "content://a/2", "Part.sc").parent());
        assert_eq!(a.file_name().and_then(|n| n.to_str()), Some("Part.sc"));
        assert!(a.starts_with(root));
    }

    #[test]
    fn a_linked_design_is_copied_out_after_each_save_and_links_survive_restarts() {
        let dir = std::env::temp_dir().join(format!("solidcraft-android-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let design = dir.join("Part.sc");
        std::fs::write(&design, b"v1").unwrap();
        let path = design.to_string_lossy().to_string();
        let mut links = Links::default();
        links.link(&path, "content://docs/7", "Part.sc", Stamp::of(&design));
        assert!(links.changed().is_empty(), "copied in: nothing to copy out");
        std::fs::write(&design, b"version 2").unwrap();
        let changed = links.changed();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].0.uri, "content://docs/7");
        links.copied(&path, changed[0].1);
        assert!(links.changed().is_empty());
        let file = dir.join("links.json");
        links.save(&file).unwrap();
        assert_eq!(Links::load(&file), links);
        links.link(&path, "content://docs/8", "Part.sc", None);
        assert_eq!(links.links.len(), 1, "a path has one link");
        assert_eq!(links.changed().len(), 1, "a new document is copied out at the next save");
        std::fs::remove_file(&design).unwrap();
        links.prune();
        assert!(links.links.is_empty());
        std::fs::write(&file, b"{oops").unwrap();
        assert_eq!(Links::load(&file), Links::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_export_is_copied_once_written_and_given_up_when_nothing_comes() {
        let t0 = Instant::now();
        let mut out = Outgoing::new(PathBuf::from("/c/outbox/1/Part.step"), "content://d/1", "Part.step", t0);
        let stamp = Stamp { secs: 5, nanos: 0, len: 10 };
        assert_eq!(out.poll(t0, None, false), State::Waiting);
        assert_eq!(out.poll(t0 + Duration::from_millis(100), Some(stamp), false), State::Waiting, "just written");
        let grown = Stamp { len: 20, ..stamp };
        assert_eq!(out.poll(t0 + Duration::from_millis(500), Some(grown), false), State::Waiting, "still growing");
        assert_eq!(out.poll(t0 + Duration::from_millis(1000), Some(grown), true), State::Waiting, "the app is still writing");
        assert_eq!(out.poll(t0 + Duration::from_millis(1300), Some(grown), false), State::Written);
        let mut never = Outgoing::new(PathBuf::from("/c/outbox/2/x.stl"), "content://d/2", "x.stl", t0);
        assert_eq!(never.poll(t0 + ABANDONED, None, true), State::Waiting, "not while the app is busy");
        assert_eq!(never.poll(t0 + ABANDONED, None, false), State::Abandoned);
    }
}
