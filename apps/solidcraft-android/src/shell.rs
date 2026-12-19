//! The app on Android: the start (folders, log, crash reports, graphics), the eframe app around
//! `SolveApp`, and what the platform asks of it: the documents the pickers answer with, the
//! on-screen keyboard, the screen insets, the Back key, the clipboard, and the app going into the
//! background, where Android may end it without asking.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::wgpu;
use solidcraft_engine::Session;
use solidcraft_ui_egui::toolbar::HeaderLayout;
use solidcraft_ui_egui::{OpenFilter, Services, SolveApp};
use winit::platform::android::activity::AndroidApp;

use craft_android::assistant;
use craft_android::documents::{self, Answers, Links, Outgoing, Purpose, Stamp, State};
use craft_android::graphics;
use craft_android::insets::Insets;
use craft_android::keyboard::{self, Typed, Visibility};
use craft_android::resume;

use crate::java;
use crate::logcat;
use crate::pointers::Pointers;
use crate::tls_keys;

/// The interface scale a phone-sized window starts with: body text of 12 points reads at about 14 dp.
const PHONE_SCALE: f32 = 1.15;

/// The scene's depth and stencil bits (a float depth where the device has it), as the desktop's.
const DEPTH_BITS: u8 = 24;
const FLOAT_DEPTH_BITS: u8 = 32;
const STENCIL_BITS: u8 = 8;

/// Where the app keeps its files. The Activity sets `HOME` (the app's private folder) and
/// `TMPDIR` (its cache) before the library starts, and the engine finds its own folders from
/// them (`XDG_*`).
#[derive(Clone, Debug)]
struct Folders {
    private: PathBuf,
    cache: PathBuf,
}

impl Folders {
    fn find(app: &AndroidApp) -> Folders {
        let env = |key: &str| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let private = env("HOME").or_else(|| app.internal_data_path()).unwrap_or_else(std::env::temp_dir);
        let cache = env("TMPDIR").unwrap_or_else(|| private.join("cache"));
        Folders { private, cache }
    }
    /// eframe's settings (`app.ron`) and `graphics.json`.
    fn settings(&self) -> PathBuf {
        self.private.join(".config").join("solidcraft")
    }
    /// The working copies of designs linked to their documents, and the links.
    fn linked(&self) -> PathBuf {
        self.private.join("documents")
    }
    /// Copies of other documents opened to read (a STEP file, a mesh). Kept: what an import
    /// writes beside its file (a STEP's parts saved as separate files) lives there too.
    fn inbox(&self) -> PathBuf {
        self.private.join("imports")
    }
    /// Exports on their way to their documents.
    fn outbox(&self) -> PathBuf {
        self.cache.join("outbox")
    }
}

/// The wgpu backends for an API a start tries ([`graphics::Record::tried`]).
fn backends(tried: &str) -> wgpu::Backends {
    match tried {
        "gl" => wgpu::Backends::GL,
        "vulkan" => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::VULKAN | wgpu::Backends::GL,
    }
}

/// The window's graphics setup: wgpu on `backends`, the device the viewport asks for
/// (`window_device_request`).
fn wgpu_options(backends: wgpu::Backends) -> eframe::egui_wgpu::WgpuConfiguration {
    let mut options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        setup.instance_descriptor.backends = backends;
        setup.power_preference = wgpu::PowerPreference::HighPerformance;
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| solidcraft_viewport_gpu::window_device_request(adapter, base(adapter)));
    }
    options
}

/// Run the app until the Activity is destroyed.
pub fn run(app: AndroidApp) {
    let folders = Folders::find(&app);
    let log_dir = solidcraft_engine::recovery::data_dir().map(|dir| dir.join("logs"));
    if log_dir.as_deref().and_then(|dir| solidcraft_ui_egui::log_file::install_mirrored(dir, Some(Box::new(logcat::Logcat)))).is_none()
        && log::set_boxed_logger(Box::new(logcat::Logcat)).is_ok()
    {
        log::set_max_level(log::LevelFilter::Info);
    }
    solidcraft_engine::io::set_source_commit(env!("SOLIDCRAFT_COMMIT"));
    solidcraft_ui_egui::help::set_build(env!("SOLIDCRAFT_SHORT_COMMIT"), env!("SOLIDCRAFT_BUILD_DATE"));
    log::info!(
        "SolidCraft {} ({}) started on Android (API {}), files in {}",
        solidcraft_ui_egui::help::VERSION,
        solidcraft_ui_egui::help::commit(),
        AndroidApp::sdk_version(),
        folders.private.display()
    );
    solidcraft_ui_kit::set_clipboard_reader(java::clipboard);
    // Android's many GPU drivers are where an evaluation that compiles has been seen to evaluate
    // curved faces wrongly (#17952): a device's is checked against the kernel's before it is used.
    solidcraft_viewport_gpu::set_tessellation_check(solidcraft_ui_egui::gpu_check::tessellation_agrees);
    solidcraft_engine::kernel::start();
    solidcraft_engine::kernel::rigor::follow_designs();
    solidcraft_engine::use_step_import_store();
    solidcraft_engine::plugin::configure_compile_cache();
    solidcraft_ui_egui::i18n::install();
    solidcraft_look::install_tables();
    solidcraft_ui_egui::workspace::install_tabs();
    solidcraft_ui_egui::navigation_slots::install();
    solidcraft_engine::timing::profile_from_env();
    let crashed = solidcraft_engine::crash::default_dir()
        .map(|dir| {
            let build = solidcraft_engine::crash::Build {
                version: solidcraft_ui_egui::help::VERSION,
                commit: solidcraft_ui_egui::help::commit(),
                built: solidcraft_ui_egui::help::build_date(),
            };
            solidcraft_engine::crash::install(dir, build)
        })
        .unwrap_or_default();
    logcat::install_panic_hook();
    let settings = folders.settings();
    let start = graphics::start(&settings);
    solidcraft_engine::crash::phase("window");
    let options = eframe::NativeOptions {
        android_app: Some(app.clone()),
        persistence_path: Some(settings.join("app.ron")),
        // The window's pass (egui's) has no depth and one sample: the viewport draws its scene
        // offscreen with its own, as on the desktop.
        depth_buffer: 0,
        stencil_buffer: 0,
        multisampling: 1,
        wgpu_options: wgpu_options(backends(&start.record.tried)),
        // Assistant tool waits + HTTP rounds wake a logic pass even after Suspended drops the window.
        event_loop_ready: Some(Box::new(|proxy| {
            let proxy = proxy.clone();
            assistant::set_logic_wake(move || {
                let _ = proxy.send_event(eframe::UserEvent::RunLogicNow { viewport_id: egui::ViewportId::ROOT });
            });
            assistant::set_away_hook(solidcraft_ui_egui::agent_chat::set_background_capture_skip);
            solidcraft_ui_egui::agent_chat::set_extra_wake(assistant::wake_logic);
        })),
        ..Default::default()
    };
    let tried = start.record.tried.clone();
    let result = eframe::run_native(
        "SolidCraft",
        options,
        Box::new(move |cc| Shell::new(cc, app, folders, crashed, start).map(|shell| Box::new(shell) as Box<dyn eframe::App>)),
    );
    if let Err(e) = result {
        log::error!("SolidCraft could not start on {tried}: {e}");
    }
    solidcraft_engine::crash::end_session();
}

/// A copy between a document and a file, running on a worker.
enum Copied {
    /// A picked document copied in, for picker request `request` (`None`: opened from another app).
    In { request: Option<u32>, path: PathBuf, uri: String, name: String, link: bool, result: Result<(), String> },
    /// A linked design's save copied out, at this stamp of its file.
    Saved { path: String, name: String, stamp: Stamp, result: Result<(), String> },
    /// An export copied to its document.
    Exported { path: PathBuf, name: String, result: Result<(), String> },
    /// A new document created in the remembered folder.
    Created { request: u32, name: String, uri: Option<String> },
}

/// What the status line says about a document.
enum Notice {
    /// An export reached its document.
    Saved { name: String },
    /// A copy is running (a slow provider such as Drive).
    Copying { name: String },
    /// A document could not be copied in.
    Unreadable { name: String, reason: String },
    /// A linked design was saved in the app, but its document was not updated.
    NotWritten { name: String, reason: String },
    /// An export could not be copied to its document.
    ExportFailed { name: String, reason: String },
    /// A folder for a document's copy could not be made.
    Failed { name: String, reason: String },
}

impl Notice {
    fn show(self, app: &mut SolveApp) {
        use solidcraft_ui_egui::tr;
        let (text, error) = match self {
            Notice::Saved { name } => (tr!(app, "ui.saved_to", path = &name), false),
            Notice::Copying { name } => (tr!(app, "android.document_copying", name = &name), false),
            Notice::Unreadable { name, reason } => (tr!(app, "android.document_unreadable", name = &name, reason = &reason), true),
            Notice::NotWritten { name, reason } => (tr!(app, "android.document_not_written", name = &name, reason = &reason), true),
            Notice::ExportFailed { name, reason } | Notice::Failed { name, reason } => {
                (tr!(app, "android.export_not_written", name = &name, reason = &reason), true)
            }
        };
        app.set_localized_status(text, error);
    }
}

/// The documents side of the app: the pickers waiting for answers, the designs linked to their
/// documents, the exports on their way out and the copies running. Shared with the picker
/// services in `SolveApp::services`.
struct Documents {
    folders: Folders,
    answers: Answers,
    links: Links,
    outgoing: Vec<Outgoing>,
    /// Paths being copied now (a save is not copied out twice at once).
    copying: Vec<PathBuf>,
    /// The folder picker waiting for its answer.
    folder_request: Option<u32>,
    /// Names being copied, for the progress line.
    copying_names: Vec<String>,
    done_tx: mpsc::Sender<Copied>,
    done_rx: mpsc::Receiver<Copied>,
    ctx: egui::Context,
    /// When the links and exports were last looked at.
    checked: Instant,
}

/// The design files the app links to their documents: a design saved again writes its document.
const DESIGN_EXTENSIONS: [&str; 5] = ["sc", "scprt", "scasm", "solidcraft", "scdwg"];

fn is_design(name: &str) -> bool {
    documents::extension(name).is_some_and(|e| DESIGN_EXTENSIONS.contains(&e.as_str()))
}

/// How often the links and exports are looked at (a stat of each file).
const CHECK_EVERY: Duration = Duration::from_millis(400);

impl Documents {
    fn new(folders: Folders, ctx: &egui::Context) -> Documents {
        let (done_tx, done_rx) = mpsc::channel();
        let mut links = Links::load(&folders.linked().join("links.json"));
        links.prune();
        // Exports are only ever on their way to their documents: those an earlier run left are
        // gone with it.
        let _ = std::fs::remove_dir_all(folders.outbox());
        Documents {
            folders,
            answers: Answers::default(),
            links,
            outgoing: Vec::new(),
            copying: Vec::new(),
            folder_request: None,
            copying_names: Vec::new(),
            done_tx,
            done_rx,
            ctx: ctx.clone(),
            checked: Instant::now(),
        }
    }

    fn save_links(&self) {
        if let Err(e) = self.links.save(&self.folders.linked().join("links.json")) {
            log::warn!("documents: the links were not saved: {e}");
        }
    }

    /// Open's picker: the document is copied in, and the copy opened.
    fn pick_open(&mut self, filters: &[OpenFilter]) -> solidcraft_ui_egui::FilePickerFuture {
        let extensions = OpenFilter::every(filters);
        let (request, answer) = self.answers.ask(Purpose::Open { extensions });
        // Providers type CAD files as they like (most as application/octet-stream), so the
        // picker offers every document and the engine reads the format from the name.
        java::pick_open(request, &[]);
        Box::pin(answer)
    }

    /// A folder to remember: later saves of new files go there without another picker.
    fn pick_folder(&mut self) -> solidcraft_ui_egui::FilePickerFuture {
        let (request, answer) = self.answers.ask(Purpose::Folder);
        self.folder_request = Some(request);
        java::pick_tree();
        Box::pin(answer)
    }

    /// The tree picker answered.
    fn folder_picked(&mut self, uri: Option<String>) {
        let Some(request) = self.folder_request.take() else { return };
        self.answers.answer(request, uri);
    }

    /// Save As's and an export's picker: the engine writes a file of the app's, which goes to
    /// the document picked.
    fn pick_save(&mut self, name: &str, extensions: &[&str]) -> solidcraft_ui_egui::FilePickerFuture {
        let design = extensions.iter().any(|e| DESIGN_EXTENSIONS.contains(e));
        let ext = documents::extension(name).or_else(|| extensions.first().map(|e| e.to_string())).unwrap_or_default();
        let name = documents::safe_name(name, Some(&ext));
        let (request, answer) = self.answers.ask(if design { Purpose::SaveDesign } else { Purpose::Export });
        // A remembered folder takes the new file directly, so Save can go to the shared folder.
        // Creating it talks to the provider, so it runs off the window thread.
        if !java::default_folder().is_empty() {
            let done = self.done_tx.clone();
            let ctx = self.ctx.clone();
            let mime = documents::mime_for(&name).to_string();
            let shown = name.clone();
            let spawned = std::thread::Builder::new().name("document create".into()).spawn(move || {
                let uri = java::create_in_folder(&shown, &mime);
                let _ = done.send(Copied::Created { request, name: shown, uri });
                ctx.request_repaint();
            });
            if spawned.is_ok() {
                return Box::pin(answer);
            }
        }
        java::pick_save(request, &name, documents::mime_for(&name));
        Box::pin(answer)
    }

    /// A picker answered (`uri`: `None` when cancelled).
    fn picked(&mut self, request: u32, uri: Option<String>, name: Option<String>, notices: &mut Vec<Notice>) {
        let Some(purpose) = self.answers.purpose(request).cloned() else { return };
        let Some(uri) = uri else {
            self.answers.answer(request, None);
            return;
        };
        let given = name.unwrap_or_default();
        match purpose {
            Purpose::Open { extensions } => {
                let name = documents::safe_name(&given, extensions.first().map(String::as_str));
                let link = is_design(&name);
                let root = if link { self.folders.linked() } else { self.folders.inbox() };
                let path = documents::file_for(&root, &uri, &name);
                self.copy_in(Some(request), path, uri, name, link);
            }
            Purpose::SaveDesign => {
                let name = documents::safe_name(&given, Some("sc"));
                let path = documents::file_for(&self.folders.linked(), &uri, &name);
                if let Some(dir) = path.parent()
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    notices.push(Notice::Failed { name, reason: e.to_string() });
                    self.answers.answer(request, None);
                    return;
                }
                let text = path.to_string_lossy().into_owned();
                self.links.link(&text, &uri, &name, Stamp::of(&path));
                self.save_links();
                self.answers.answer(request, Some(text));
            }
            Purpose::Folder => {
                self.answers.answer(request, Some(uri));
            }
            Purpose::Export => {
                let name = documents::safe_name(&given, None);
                let path = self.folders.outbox().join(request.to_string()).join(&name);
                if let Some(dir) = path.parent()
                    && let Err(e) = std::fs::create_dir_all(dir)
                {
                    notices.push(Notice::Failed { name, reason: e.to_string() });
                    self.answers.answer(request, None);
                    return;
                }
                self.outgoing.push(Outgoing::new(path.clone(), &uri, &name, Instant::now()));
                self.answers.answer(request, Some(path.to_string_lossy().into_owned()));
            }
        }
    }

    /// Another app handed over a document ("Open with"): copied in, then opened.
    fn opened(&mut self, uri: String, name: String, writable: bool) {
        let name = documents::safe_name(&name, None);
        let link = writable && is_design(&name);
        let root = if is_design(&name) { self.folders.linked() } else { self.folders.inbox() };
        let path = documents::file_for(&root, &uri, &name);
        self.copy_in(None, path, uri, name, link);
    }

    fn copy_in(&mut self, request: Option<u32>, path: PathBuf, uri: String, name: String, link: bool) {
        let done = self.done_tx.clone();
        let ctx = self.ctx.clone();
        self.copying.push(path.clone());
        self.copying_names.push(name.clone());
        let job = path.clone();
        let spawned = std::thread::Builder::new().name("document in".into()).spawn(move || {
            let result = java::copy_in(&uri, &path);
            let _ = done.send(Copied::In { request, path, uri, name, link, result });
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            log::warn!("documents: no thread for a copy: {e}");
            self.copying.retain(|p| *p != job);
            if let Some(request) = request {
                self.answers.answer(request, None);
            }
        }
    }

    fn copy_out(&mut self, path: PathBuf, uri: String, finished: impl FnOnce(Result<(), String>) -> Copied + Send + 'static) {
        let done = self.done_tx.clone();
        let ctx = self.ctx.clone();
        self.copying.push(path.clone());
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.copying_names.push(name.to_string());
        }
        let job = path.clone();
        let spawned = std::thread::Builder::new().name("document out".into()).spawn(move || {
            let result = java::copy_out(&path, &uri);
            let _ = done.send(finished(result));
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            log::warn!("documents: no thread for a copy: {e}");
            self.copying.retain(|p| *p != job);
        }
    }

    /// Once a frame: take up finished copies, and copy out saves and finished exports. Returns
    /// files to open and the status lines to show.
    fn tick(&mut self, busy: bool, open: &mut Vec<String>, notices: &mut Vec<Notice>) {
        while let Ok(copied) = self.done_rx.try_recv() {
            match copied {
                Copied::In { request, path, uri, name, link, result } => {
                    self.copying.retain(|p| *p != path);
                    let text = path.to_string_lossy().into_owned();
                    match result {
                        Ok(()) => {
                            if link {
                                self.links.link(&text, &uri, &name, Stamp::of(&path));
                                self.save_links();
                            }
                            match request {
                                Some(request) => self.answers.answer(request, Some(text)),
                                None => open.push(text),
                            }
                        }
                        Err(why) => {
                            notices.push(Notice::Unreadable { name, reason: why });
                            if let Some(request) = request {
                                self.answers.answer(request, None);
                            }
                        }
                    }
                }
                Copied::Saved { path, name, stamp, result } => {
                    self.copying.retain(|p| p.as_path() != Path::new(&path));
                    match result {
                        Ok(()) => {
                            self.links.copied(&path, stamp);
                            self.save_links();
                            log::info!("documents: {name} written to its document");
                            // The status said where the app's own copy went: say the document's name.
                            notices.push(Notice::Saved { name });
                        }
                        Err(why) => notices.push(Notice::NotWritten { name, reason: why }),
                    }
                }
                Copied::Created { request, name, uri } => {
                    if let Some(uri) = uri {
                        let mut extra = Vec::new();
                        self.picked(request, Some(uri), Some(name), &mut extra);
                        notices.extend(extra);
                    } else {
                        java::pick_save(request, &name, documents::mime_for(&name));
                    }
                }
                Copied::Exported { path, name, result } => {
                    self.copying.retain(|p| *p != path);
                    match result {
                        Ok(()) => notices.push(Notice::Saved { name }),
                        Err(why) => notices.push(Notice::ExportFailed { name, reason: why }),
                    }
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                }
            }
        }
        let now = Instant::now();
        if now.duration_since(self.checked) < CHECK_EVERY {
            return;
        }
        self.checked = now;
        if !busy {
            for (link, stamp) in self.links.changed() {
                let path = PathBuf::from(&link.path);
                if self.copying.contains(&path) {
                    continue;
                }
                let (text, name) = (link.path.clone(), link.name.clone());
                self.copy_out(path, link.uri.clone(), move |result| Copied::Saved { path: text, name, stamp, result });
            }
        }
        let mut waiting = Vec::new();
        for mut out in std::mem::take(&mut self.outgoing) {
            if self.copying.contains(&out.path) {
                waiting.push(out);
                continue;
            }
            match out.poll(now, Stamp::of(&out.path), busy) {
                State::Waiting => waiting.push(out),
                State::Written => {
                    let (path, name) = (out.path.clone(), out.name.clone());
                    self.copy_out(out.path.clone(), out.uri.clone(), move |result| Copied::Exported { path, name, result });
                }
                State::Abandoned => {
                    log::info!("documents: nothing was written for {}; its empty document goes", out.name);
                    java::delete_document(&out.uri);
                    if let Some(dir) = out.path.parent() {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                }
            }
        }
        self.outgoing = waiting;
    }

    /// Whether anything is still on its way to or from a document.
    fn busy(&self) -> bool {
        !self.copying.is_empty() || !self.outgoing.is_empty() || self.answers.any()
    }
}

/// The 3D view's setup on the window's device: compiled beside the window, then adopted.
struct GpuSetup {
    rs: eframe::egui_wgpu::RenderState,
    depth_bits: u8,
    samples: u32,
    supported: Vec<u32>,
    job: Option<solidcraft_ui_egui::starting::Worker<solidcraft_ui_egui::WgpuBuilt>>,
}

struct Shell {
    solve: SolveApp,
    docs: Rc<RefCell<Documents>>,
    keyboard: Visibility,
    /// Whether the UI still wants the soft keyboard after touch-keyboard policy (`touch_keyboard::hold`).
    want_keyboard: bool,
    /// Text being composed on the on-screen keyboard.
    composing: bool,
    insets: Insets,
    pointers: Pointers,
    ctx: egui::Context,
    gpu: Option<GpuSetup>,
    /// This start's graphics, marked up once the view drew.
    graphics: graphics::Start,
    settings: PathBuf,
    /// Frames painted since the view's pipelines were adopted (the second means one was shown).
    frames_after_gpu: u32,
    /// The settings as last written: they are written when they change.
    written_prefs: Option<String>,
    prefs_checked: Instant,
    /// The first frame sets the interface scale for the screen, on a first start.
    first_start: bool,
    /// The app is in the background (saved for it, no frame since): the crash journal knows.
    away: bool,
    /// Last known assistant busy flag, for starting / stopping the foreground service.
    assistant_was_busy: bool,
    /// Phone Assistant sheet was open last frame: closing it forces the IME down so the tool bar
    /// returns even when WindowInsets still report a keyboard height for a while.
    assistant_sheet_open: bool,
    /// When the assistant last looked busy (debounce FGS stop on brief Ready flickers).
    assistant_busy_since: Option<Instant>,
    assistant_idle_since: Option<Instant>,
    /// Unsaved designs from the run before are still opening (`resume::RESTORING`).
    restoring: bool,
    /// Crash summaries from the previous run; reopen/restore waits until the viewport pipeline
    /// worker is started and at least one logic frame has painted (avoids a long stall / ANR on
    /// first tap during GPU startup).
    pending_resume: Option<Vec<solidcraft_engine::crash::Summary>>,
    /// Logic frames since `Shell::new`; resume runs once this is past the first paint.
    startup_frames: u8,
    /// Designs folder as last seen, so a change can remember or forget the save folder.
    seen_designs_folder: Option<String>,
}

/// How often the settings are compared with those written (they are written when they differ).
const PREFS_EVERY: Duration = Duration::from_secs(2);

impl Shell {
    fn new(
        cc: &eframe::CreationContext<'_>,
        app: AndroidApp,
        folders: Folders,
        crashed: Vec<solidcraft_engine::crash::Summary>,
        graphics: graphics::Start,
    ) -> Result<Shell, Box<dyn std::error::Error + Send + Sync>> {
        solidcraft_engine::crash::phase("app setup");
        java::set_wake(&cc.egui_ctx);
        assistant::clear_stale_finished();
        solidcraft_ui_egui::install_logic_input_guard(&cc.egui_ctx);
        solidcraft_ui_egui::fonts::setup_bundled_fonts(&cc.egui_ctx);
        solidcraft_ui_egui::fonts::load_system_fonts_in_background(&cc.egui_ctx);
        solidcraft_ui_egui::fonts::add_system_font_fallback(&cc.egui_ctx);
        let docs = Rc::new(RefCell::new(Documents::new(folders.clone(), &cc.egui_ctx)));
        let settings = folders.settings();
        let mut solve = SolveApp::new(Session::default(), services(&docs, &settings));
        #[cfg(feature = "control")]
        if let Some(requests) = crate::control::start(&cc.egui_ctx) {
            solve = solve.with_control(requests);
        }
        solve.apply_off_thread = Some(solidcraft_ui_egui::dialogs::APPLY_AT_ONCE);
        let stored = cc.storage.and_then(|s| solidcraft_ui_egui::prefs::stored(|key| s.get_string(key)));
        if let Some(prefs) = &stored {
            solve.load_prefs(prefs);
        }
        crate::agent_net::seed_default_agents(&mut solve);
        let failed_store = solve.services.failed_tool_log.clone();
        solve.agent_chat.attach_failed_tool_store(failed_store);
        let graphics_settings = graphics::settings(&settings);
        solve.preferences.graphics_backend = graphics::chosen(&graphics_settings).to_string();
        solve.share_plugin_grants();
        let saved_msaa = graphics_settings
            .get("msaa")
            .and_then(serde_json::Value::as_u64)
            .and_then(|m| u32::try_from(m).ok())
            .filter(|m| [1, 2, 4, 8].contains(m));
        let gpu = cc.wgpu_render_state.as_ref().map(|rs| gpu_setup(&mut solve, rs, saved_msaa));
        let _ = app;
        let mut shell = Shell {
            solve,
            docs,
            keyboard: Visibility::default(),
            want_keyboard: false,
            composing: false,
            insets: Insets::default(),
            pointers: Pointers::default(),
            ctx: cc.egui_ctx.clone(),
            gpu,
            graphics,
            settings,
            frames_after_gpu: 0,
            written_prefs: None,
            prefs_checked: Instant::now(),
            first_start: stored.is_none(),
            away: false,
            assistant_was_busy: false,
            assistant_sheet_open: false,
            assistant_busy_since: None,
            assistant_idle_since: None,
            restoring: false,
            pending_resume: Some(crashed),
            startup_frames: 0,
            seen_designs_folder: None,
        };
        shell.written_prefs = Some(shell.solve.prefs());
        if let Some((requested, previous)) = &shell.graphics.reverted {
            let (requested, previous) =
                (solidcraft_ui_egui::prefs::graphics_backend_label(requested), solidcraft_ui_egui::prefs::graphics_backend_label(previous));
            let text = solidcraft_ui_egui::tr!(&shell.solve, "prefs.graphics_api_start_reverted", requested = &requested, previous = &previous);
            shell.solve.set_localized_status(text, true);
        }
        solidcraft_engine::crash::phase("first frame");
        Ok(shell)
    }

    /// Keep the remembered save folder in step with Preferences › Design › Designs folder.
    /// A folder chosen there is a content URI. Clearing the setting forgets the folder, so the
    /// next save asks where to put the file. Another folder browse does not change this setting.
    fn sync_default_folder(&mut self) {
        let current = self.solve.preferences.designs_folder.clone();
        match &self.seen_designs_folder {
            None => {
                if current.starts_with("content://") {
                    java::remember_default_folder(&current);
                }
                self.seen_designs_folder = Some(current);
            }
            Some(previous) if previous != &current => {
                if current.starts_with("content://") {
                    java::remember_default_folder(&current);
                } else if current.is_empty() {
                    java::clear_default_folder();
                }
                self.seen_designs_folder = Some(current);
            }
            _ => {}
        }
    }

    /// Autosave, then what the run before left: its designs reopened, its unsaved changes
    /// brought back (`resume`); the start page when there is nothing to reopen.
    fn resume(&mut self, crashed: &[solidcraft_engine::crash::Summary]) {
        let app = &mut self.solve;
        let Some(dir) = solidcraft_engine::recovery::default_dir() else {
            solidcraft_ui_egui::prefs::apply_new_design(app);
            app.home.show(app.session.revision);
            return;
        };
        app.reopen_guard_dir = Some(dir.clone());
        solidcraft_ui_egui::recovery_ui::start(app, &dir, Duration::MAX);
        solidcraft_ui_egui::prefs::set_autosave(app);
        // Every change is copied at once: Android may end the app in the background at any time.
        if let Some(autosave) = app.autosave.as_mut() {
            autosave.keep_current = true;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let this = resume::RunMarker { pid: std::process::id(), started: now };
        let previous = resume::take_previous(&dir, this).map(|run| solidcraft_engine::recovery::Run { pid: run.pid, from: run.started, to: now });
        // The files whose unsaved copy comes back.
        let recovered: Vec<String> = app.recoverable.iter().filter_map(|e| e.path.clone()).collect();
        let recorded = previous.as_ref().and_then(|run| solidcraft_engine::recovery::open_designs_of(&dir, run)).map(|open| open.files);
        // The desktop's reopen guard (#5064, `documents::reopen_plan`): a start that died while
        // reopening designs makes the next one reopen none. Only the designs reopened here are
        // marked: a copy brought back below is not reopened, and its mark would stay.
        let stuck = solidcraft_engine::recovery::stuck_reopen(&dir);
        let reopen = if stuck.is_empty() {
            resume::reopen(recorded, solidcraft_ui_egui::documents::designs_to_reopen(app), &recovered, &[])
        } else {
            solidcraft_engine::recovery::clear_reopen(&dir);
            Vec::new()
        };
        solidcraft_engine::recovery::begin_reopen(&dir, &reopen);
        solidcraft_engine::recovery::prune_open_designs(&dir);
        solidcraft_ui_egui::open_elsewhere::start(app);
        for file in &reopen {
            app.open_chosen_file(file);
        }
        // Every unsaved design an earlier run left comes back without asking: on Android the app
        // being ended in the background is no crash. Unless the start before ended while bringing
        // them back: then they wait in Recover on the start page rather than stopping this start too.
        let unrestored = resume::stuck_restoring(&dir);
        let restored = if unrestored.is_empty() {
            let names: Vec<String> = app.recoverable.iter().map(|e| e.name.clone()).collect();
            resume::begin_restoring(&dir, &names);
            solidcraft_ui_egui::recovery_ui::restore_all(app)
        } else {
            let text = solidcraft_ui_egui::tr!(app, "android.restore_skipped", names = &unrestored.join(", "));
            app.set_localized_status(text, true);
            0
        };
        self.restoring = restored > 0;
        if !self.restoring {
            resume::end_restoring(&dir);
        }
        if reopen.is_empty() && restored == 0 {
            solidcraft_ui_egui::prefs::apply_new_design(app);
            if app.preferences.home_on_launch(false, false, false) {
                app.home.show(app.session.revision);
            }
        }
        if !stuck.is_empty() {
            let names: Vec<String> =
                stuck.iter().map(|p| Path::new(p).file_name().map_or_else(|| p.clone(), |n| n.to_string_lossy().into_owned())).collect();
            let text = solidcraft_ui_egui::tr!(app, "android.reopen_skipped", names = &names.join(", "));
            app.set_localized_status(text, true);
        }
        solidcraft_ui_egui::crash_ui::announce(app, crashed);
    }

    /// The 3D view's setup, a step a frame: the shader compile runs beside the window.
    fn gpu_step(&mut self) {
        use solidcraft_ui_egui::starting::{Poll, Worker};
        let start = self.gpu.as_ref().and_then(|gpu| gpu.job.is_none().then(|| (gpu.rs.clone(), gpu.supported.clone(), gpu.depth_bits, gpu.samples)));
        if let Some((rs, supported, depth_bits, samples)) = start {
            let gpu_meshing = !self.solve.cpu_meshing;
            solidcraft_engine::crash::phase("viewport pipelines (shader compile)");
            solidcraft_engine::capture::coming(true);
            // SwiftShader (and slow devices) can take minutes to compile viewport pipelines. Install
            // the CPU picture renderer now so `ui.render` / `capture_view` work during that wait;
            // the worker upgrades to the GPU capturer when the compile finishes.
            solidcraft_ui_egui::gpu::install_cpu_picture_renderer();
            self.solve.viewport.gpu_preparing = true;
            let build = {
                let rs = rs.clone();
                move || {
                    let built = SolveApp::build_wgpu_split(&rs, depth_bits, STENCIL_BITS, samples, gpu_meshing);
                    solidcraft_ui_egui::gpu::install_picture_renderer(&rs);
                    built
                }
            };
            match Worker::spawn("viewport pipelines", self.ctx.clone(), build) {
                Ok(job) => {
                    if let Some(gpu) = self.gpu.as_mut() {
                        gpu.job = Some(job);
                    }
                }
                Err(e) => {
                    log::warn!("viewport pipelines: no thread for them ({e}); compiling on the window's thread");
                    let built = SolveApp::build_wgpu_split(&rs, depth_bits, STENCIL_BITS, samples, gpu_meshing);
                    solidcraft_ui_egui::gpu::install_picture_renderer(&rs);
                    self.solve.adopt_wgpu(&rs, built);
                    self.solve.msaa_supported = supported;
                    solidcraft_ui_egui::prefs::check_msaa(&mut self.solve, samples);
                    solidcraft_engine::crash::phase(solidcraft_engine::crash::RUNNING);
                    self.frames_after_gpu = 1;
                    self.gpu = None;
                }
            }
            return;
        }
        let Some(gpu) = self.gpu.as_mut() else { return };
        let poll = match gpu.job.as_mut() {
            Some(job) => job.poll(),
            None => return,
        };
        match poll {
            Poll::Running => return,
            Poll::Done(built) => {
                self.solve.adopt_wgpu(&gpu.rs, built);
                self.solve.msaa_supported = gpu.supported.clone();
                solidcraft_ui_egui::prefs::check_msaa(&mut self.solve, gpu.samples);
                let info = gpu.rs.adapter.get_info();
                solidcraft_engine::crash::set_environment(&format!(
                    "Renderer: {:?} {} ({:?}, driver {} {}), MSAA {}x",
                    info.backend,
                    info.name,
                    info.device_type,
                    info.driver,
                    info.driver_info,
                    self.solve.viewport.gpu.map_or(gpu.samples, |g| g.samples)
                ));
                self.frames_after_gpu = 1;
            }
            Poll::Failed => {
                self.solve.gpu_unavailable();
                // Keep headless pictures working even when the GPU compile panics.
                solidcraft_ui_egui::gpu::install_cpu_picture_renderer();
                solidcraft_engine::capture::coming(false);
            }
        }
        solidcraft_engine::crash::phase(solidcraft_engine::crash::RUNNING);
        self.gpu = None;
    }

    /// The events the Activity queued: documents, typing, insets.
    fn platform_events(&mut self, raw: &mut egui::RawInput, modifiers: egui::Modifiers) {
        let mut notices = Vec::new();
        let mut open = Vec::new();
        for event in java::take_events() {
            let kind = event.get("kind").and_then(serde_json::Value::as_str).map(str::to_string);
            match kind.as_deref() {
                Some("insets") => match serde_json::from_value::<Insets>(event) {
                    Ok(insets) => {
                        if self.insets.keyboard_up() && !insets.keyboard_up() && !self.want_keyboard {
                            self.keyboard.closed();
                        }
                        self.insets = insets;
                    }
                    Err(e) => log::warn!("Android: insets that don't read: {e}"),
                },
                Some("typed") => match event.get("typed").cloned().map(serde_json::from_value::<Typed>) {
                    Some(Ok(typed)) => raw.events.extend(keyboard::events(typed, modifiers, &mut self.composing)),
                    _ => log::warn!("Android: typing that doesn't read"),
                },
                Some("picked") => {
                    let request = event.get("request").and_then(serde_json::Value::as_u64).and_then(|r| u32::try_from(r).ok());
                    let text = |key: &str| event.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
                    if let Some(request) = request {
                        self.docs.borrow_mut().picked(request, text("uri"), text("name"), &mut notices);
                    }
                }
                Some("folder") => {
                    let uri = event.get("uri").and_then(serde_json::Value::as_str).map(str::to_string);
                    self.docs.borrow_mut().folder_picked(uri);
                }
                Some("opened") => {
                    let text = |key: &str| event.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
                    let writable = event.get("writable").and_then(serde_json::Value::as_bool).unwrap_or(false);
                    if !text("uri").is_empty() {
                        self.docs.borrow_mut().opened(text("uri"), text("name"), writable);
                    }
                }
                Some("assistant_stop") => {
                    log::info!("Android: assistant stop from notification");
                    solidcraft_ui_egui::agent_chat::cancel(&mut self.solve);
                    assistant::finish_forced(false, "Assistant cancelled.");
                    self.assistant_was_busy = false;
                    self.assistant_idle_since = None;
                }
                Some("assistant_approval") => {
                    let id = event.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    let allow = event.get("allow").and_then(serde_json::Value::as_bool).unwrap_or(false);
                    log::info!("Android: assistant approval id={id} allow={allow}");
                    solidcraft_ui_egui::agent_chat::approve(&mut self.solve, id, allow);
                    assistant::clear_approval_notice();
                }
                _ => {}
            }
        }
        let busy = self.solve.file_picker_busy();
        {
            let mut docs = self.docs.borrow_mut();
            let names = std::mem::take(&mut docs.copying_names);
            for name in names {
                notices.push(Notice::Copying { name });
            }
            docs.tick(busy, &mut open, &mut notices);
        }
        for file in open {
            log::info!("Android: opening {file}, which another app handed over");
            self.solve.open_chosen_file(&file);
        }
        for notice in notices {
            notice.show(&mut self.solve);
        }
    }

    /// The settings, written when they changed (eframe's own save comes when the app goes into
    /// the background).
    fn write_prefs(&mut self, storage: &mut dyn eframe::Storage, force: bool) {
        if !force && self.prefs_checked.elapsed() < PREFS_EVERY {
            return;
        }
        self.prefs_checked = Instant::now();
        let Ok(prefs) = self.solve.try_prefs() else { return };
        if self.written_prefs.as_deref() == Some(prefs.as_str()) && !force {
            return;
        }
        storage.set_string(solidcraft_ui_egui::prefs::STORAGE_KEY, prefs.clone());
        storage.flush();
        self.written_prefs = Some(prefs);
    }

    /// A first start's settings for a touch screen, kept as any other setting once chosen: the
    /// interface scale (the desktop's layout wants about 1000 points across, and a finger bigger
    /// controls than a mouse; a phone's layout is made for its narrow window, and takes text to
    /// the 14 dp a phone's own apps read at), and fingers that move the view (one orbits, two pan
    /// and pinch to zoom), as a tablet's other apps do. A pen's taps and Pencil mode stay as
    /// everywhere: the first pen offers Pencil mode (`pen_offer`).
    fn on_first_start(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.first_start) {
            return;
        }
        self.solve.preferences.touchscreen_navigation = true;
        let screen = ctx.content_rect().size() * ctx.zoom_factor();
        let across = screen.x.max(screen.y);
        if across.is_finite() && across > 0.0 {
            let window = ctx.viewport_rect().size() * ctx.zoom_factor();
            let scale = if solidcraft_ui_egui::phone::phone_sized(window.x, window.y) { PHONE_SCALE } else { (across / 1000.0).clamp(1.0, 1.25) };
            self.solve.preferences.ui_scale = (scale * 20.0).round() / 20.0;
            log::info!("Android: interface scale {} for a screen {across:.0} points across", self.solve.preferences.ui_scale);
        }
    }

    /// The layout follows the window's size in dp every frame, so a turn, a split screen or a
    /// fold changes it at once: a phone-sized window has the phone layout
    /// (`solidcraft_ui_egui::phone`) and the application bar's compact order, a wider one the
    /// tablet's, as before.
    fn follow_window_size(&mut self, ctx: &egui::Context) {
        let window = ctx.viewport_rect().size() * ctx.zoom_factor();
        let phone = solidcraft_ui_egui::phone::phone_sized(window.x, window.y);
        if phone != self.solve.phone_layout() {
            log::info!("Android: the {} layout for a window {:.0} by {:.0} dp", if phone { "phone" } else { "tablet" }, window.x, window.y);
        }
        // Hide the phone tool bar only while a field still wants the IME or we are still asking
        // the Activity to show it. Stale WindowInsets keyboard height after the Assistant closes
        // (or after hideSoftInput) must not keep the bar empty through history / rotate / resume.
        let host = solidcraft_ui_egui::host_keyboard(ctx);
        let wants_ime = host.wants_system || ctx.output(|o| o.ime.is_some());
        let keyboard = self.insets.keyboard_up() && (wants_ime || self.keyboard.shown());
        self.solve.set_phone_layout(phone, keyboard);
        self.solve.header = if phone { HeaderLayout::COMPACT } else { HeaderLayout::DESKTOP };
    }

    /// The safe area as egui takes it, and the strips outside it painted as the app bar is.
    fn paint_outside_content(&self, ui: &egui::Ui) {
        let screen = ui.ctx().content_rect().expand2(egui::vec2(0.0, 0.0));
        let full = ui.max_rect();
        let color = solidcraft_theme::Tokens::get().app_bar;
        let painter = ui.painter();
        for strip in [
            egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, screen.min.y)),
            egui::Rect::from_min_max(egui::pos2(full.min.x, screen.max.y), full.max),
            egui::Rect::from_min_max(egui::pos2(full.min.x, screen.min.y), egui::pos2(screen.min.x, screen.max.y)),
            egui::Rect::from_min_max(egui::pos2(screen.max.x, screen.min.y), egui::pos2(full.max.x, screen.max.y)),
        ] {
            if strip.is_positive() {
                painter.rect_filled(strip, 0.0, color);
            }
        }
    }

    /// The on-screen keyboard follows the app's request for text input, and copied text goes to
    /// the system clipboard.
    fn after_frame(&mut self, ctx: &egui::Context) {
        let sheet = self.solve.phone_layout() && self.solve.agent_chat.open;
        if self.assistant_sheet_open && !sheet {
            // Assistant closed while the IME may still be up: drop focus, hide the keyboard, and
            // put the phone tool bar back before the next insets event arrives.
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
            self.keyboard.closed();
            java::show_keyboard(false);
            let window = ctx.viewport_rect().size() * ctx.zoom_factor();
            let phone = solidcraft_ui_egui::phone::phone_sized(window.x, window.y);
            self.solve.set_phone_layout(phone, false);
        }
        self.assistant_sheet_open = sheet;
        let host = solidcraft_ui_egui::host_keyboard(ctx);
        let field = host
            .field
            .or_else(|| ctx.output(|o| o.ime.as_ref().map(|ime| ime.rect)));
        let (taps, now) = ctx.input(|i| (keyboard::taps(&i.events), i.time));
        if let Some(show) = self.keyboard.frame(field, &taps, now) {
            java::show_keyboard(show);
        }
        self.want_keyboard = host.wants_system || self.keyboard.shown();
        if self.keyboard.going(field) {
            ctx.request_repaint_after(Duration::from_secs_f64(keyboard::GAP));
        }
        let copied: Vec<String> = ctx.output(|o| {
            o.commands.iter().filter_map(|c| if let egui::OutputCommand::CopyText(text) = c { Some(text.clone()) } else { None }).collect()
        });
        if let Some(text) = copied.last().filter(|t| !t.is_empty()) {
            java::set_clipboard(text);
        }
    }
}

/// The host services: the system's document pickers ([`Documents`]) and the graphics settings.
fn services(docs: &Rc<RefCell<Documents>>, settings: &Path) -> Services {
    let (open, save, folder) = (docs.clone(), docs.clone(), docs.clone());
    let secrets = std::sync::Arc::new(crate::agent_net::FileSecrets::new(settings.join("agent-keys.json")));
    // Persists under files/.config/solidcraft/agent-failed-tools.json (same folder as agent-keys.json).
    let failed_tool_log = std::sync::Arc::new(crate::agent_net::FileFailedTools::new(settings.join("agent-failed-tools.json")));
    Services {
        pick_open: Some(Box::new(move |filters: &[OpenFilter]| open.borrow_mut().pick_open(filters))),
        pick_save: Some(Box::new(move |name: &str, exts: &[&str]| save.borrow_mut().pick_save(name, exts))),
        pick_folder: Some(Box::new(move |_current: &str| folder.borrow_mut().pick_folder())),
        graphics_path: Some(settings.join("graphics.json").to_string_lossy().into_owned()),
        agent_http: Some(std::sync::Arc::new(crate::agent_net::agent_http)),
        agent_http_stream: Some(std::sync::Arc::new(crate::agent_net::agent_http_stream)),
        secrets: Some(secrets),
        failed_tool_log: Some(failed_tool_log),
        ..Default::default()
    }
}

/// The window device's setup for the 3D view: the API for Preferences, the depth format and the
/// scene's sample count.
fn gpu_setup(app: &mut SolveApp, rs: &eframe::egui_wgpu::RenderState, saved: Option<u32>) -> GpuSetup {
    solidcraft_ui_egui::gpu::log_window_errors(rs);
    solidcraft_ui_egui::gpu::watch_window(rs, 1);
    let info = rs.adapter.get_info();
    log::info!("graphics: {:?} on {} ({:?}, driver {} {})", info.backend, info.name, info.device_type, info.driver, info.driver_info);
    app.services.graphics_backend = match info.backend {
        wgpu::Backend::Vulkan => Some("vulkan"),
        wgpu::Backend::Gl => Some("gl"),
        _ => None,
    };
    app.services.graphics_adapters = vec![(info.name.clone(), format!("{} ({:?}, {:?})", info.name, info.device_type, info.backend))];
    let float_depth = rs.device.features().contains(solidcraft_viewport_gpu::FLOAT_DEPTH_STENCIL);
    let depth_bits = if float_depth { FLOAT_DEPTH_BITS } else { DEPTH_BITS };
    let depth = eframe::egui_wgpu::depth_format_from_bits(depth_bits, STENCIL_BITS);
    let supported = solidcraft_ui_egui::gpu::supported_msaa_samples(&rs.adapter, &rs.device, rs.target_format, depth);
    let chosen = saved.unwrap_or(app.preferences.msaa);
    let samples = solidcraft_ui_egui::gpu::scene_samples(info.backend, chosen, &supported);
    let supported = solidcraft_ui_egui::gpu::scene_sample_choices(info.backend, supported);
    GpuSetup { rs: rs.clone(), depth_bits, samples, supported, job: None }
}

impl eframe::App for Shell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // `away` clears in `ui` (only runs with a window). Background `RunLogicNow` must not
        // pretend the app is in the foreground for the crash journal.
        self.solve.session.crash_journal = solidcraft_engine::crash::enabled();
        // Start the viewport pipeline worker before reopen/restore so the first frames stay
        // responsive (avoids a long ANR on first tap while SwiftShader compiles shaders).
        self.gpu_step();
        self.startup_frames = self.startup_frames.saturating_add(1);
        // Frame 1: spawn the GPU worker and paint. Frame 2+: reopen/restore crashed designs.
        let worker_going = match &self.gpu {
            None => true,
            Some(gpu) => gpu.job.is_some(),
        };
        if self.startup_frames >= 2
            && worker_going
            && let Some(crashed) = self.pending_resume.take()
        {
            self.resume(&crashed);
        } else if self.pending_resume.is_some() {
            ctx.request_repaint();
        }
        // Notification Stop / Allow / Deny: apply even when raw_input_hook did not run yet.
        let stop_now = assistant::take_stop_requested();
        if stop_now {
            log::info!("Android: assistant stop (native flag)");
            solidcraft_ui_egui::agent_chat::cancel(&mut self.solve);
        }
        if let Some((id, allow)) = assistant::take_approval() {
            log::info!("Android: assistant approval id={id} allow={allow} (native)");
            solidcraft_ui_egui::agent_chat::approve(&mut self.solve, id, allow);
            assistant::clear_approval_notice();
        }
        self.sync_default_folder();
        self.solve.logic(ctx);
        if stop_now {
            // Tear down the FGS after logic so a still-Busy tick cannot re-promote it.
            assistant::finish_forced(false, "Assistant cancelled.");
            self.assistant_was_busy = false;
            self.assistant_idle_since = None;
        } else {
            self.assistant_fgs_tick();
        }
        if self.restoring && self.solve.file_load.idle() {
            self.restoring = false;
            if let Some(dir) = &self.solve.reopen_guard_dir {
                resume::end_restoring(dir);
            }
        }
        if self.solve.ready_to_quit() {
            java::quit();
        } else if self.solve.quit_requested {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if self.docs.borrow().busy() {
            ctx.request_repaint_after(CHECK_EVERY);
        }
    }

    fn repaint_on_window_event(&mut self, event: &winit::event::WindowEvent) -> Option<bool> {
        self.pointers.note(event, self.ctx.pixels_per_point());
        None
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let modifiers = ctx.input(|i| i.modifiers);
        self.platform_events(raw, modifiers);
        let ppp = ctx.pixels_per_point();
        let height = raw.screen_rect.map_or(0.0, |r| r.height() * ppp);
        raw.safe_area_insets = Some(self.insets.safe_area(ppp, height));
        for event in &mut raw.events {
            // The system's Back is Escape: it closes the menu, dialog or tool that is open, as
            // Escape does, and does nothing when nothing is (the app stays where it is).
            if let egui::Event::Key { key, .. } = event
                && *key == egui::Key::BrowserBack
            {
                *key = egui::Key::Escape;
            }
        }
        // Paste (Ctrl+V on a keyboard) reads the system clipboard; egui's own is the app's alone.
        let pasting =
            raw.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.command));
        if pasting && let Some(text) = java::clipboard() {
            raw.events.retain(|e| !matches!(e, egui::Event::Paste(_)));
            raw.events.push(egui::Event::Paste(text));
        }
        solidcraft_ui_egui::window_chrome::collapse_pointer_motion(ctx, raw);
        solidcraft_ui_egui::window_chrome::release_stale_input(ctx, raw);
        self.solve.raw_input_hook_with_input(ctx, raw, self.pointers.take());
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // A paint pass means the window is back: leave the background journal state.
        if std::mem::take(&mut self.away) {
            assistant::set_away(false);
            solidcraft_engine::crash::background(false);
        }
        self.on_first_start(&ctx);
        self.follow_window_size(&ctx);
        self.paint_outside_content(ui);
        let content = ctx.content_rect();
        ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| self.solve.ui(ui));
        self.solve.retain_view_pictures(frame.wgpu_render_state());
        self.after_frame(&ctx);
        if self.frames_after_gpu > 0 && ctx.current_pass_index() == 0 {
            self.frames_after_gpu += 1;
            if self.frames_after_gpu == 3 && !self.graphics.record.up {
                graphics::came_up(&self.settings, &mut self.graphics);
                log::info!("graphics: the view is up on {}", self.graphics.record.tried);
            }
        }
        if let Some(storage) = frame.storage_mut() {
            self.write_prefs(storage, false);
        }
    }

    /// Settings are written when they change ([`Shell::write_prefs`]): eframe's own save is the
    /// one when the app goes into the background, below, which waits for a save under way.
    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(24 * 60 * 60)
    }

    /// The app is going into the background (its window is gone): everything is written now,
    /// since Android may end it there without another word.
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let app = &mut self.solve;
        solidcraft_ui_egui::save_job::tick(app, true);
        if let Some(autosave) = app.autosave.as_mut()
            && let Err(e) = autosave.save(&app.session)
        {
            log::warn!("recovery: the open design was not kept: {e}");
        }
        solidcraft_ui_egui::documents::remember_open_designs(app);
        self.write_prefs(storage, true);
        // Android ends apps in the background without notice: that is no crash to report.
        solidcraft_engine::crash::background(true);
        self.away = true;
        assistant::set_away(true);
        // Headless captures must not need a visible surface while Suspended.
        solidcraft_ui_egui::gpu::install_cpu_picture_renderer();
        let busy = assistant_busy(&self.solve);
        if self.assistant_was_busy || busy {
            assistant::start_working(&assistant_step(&self.solve));
            assistant::wake_logic();
        }
        log::info!("Android: state saved for the background ({} thread-local keys in use)", tls_keys::in_use());
        log::logger().flush();
    }

    fn on_exit(&mut self) {
        if assistant::fgs_up() {
            assistant::finish(false, "SolidCraft closed while the assistant was working.");
        }
        let app = &mut self.solve;
        solidcraft_ui_egui::save_job::tick(app, true);
        if !solidcraft_engine::capture::close(Duration::from_secs(3)) {
            log::warn!("a picture was still being drawn as the app closed");
        }
        for design in solidcraft_ui_egui::recovery_ui::close(app) {
            log::error!("recovery: unsaved changes not kept: {design}");
        }
        solidcraft_ui_egui::render_workspace::close(app);
        solidcraft_ui_egui::open_elsewhere::close(app);
        solidcraft_engine::crash::end_session();
    }
}

fn assistant_busy(app: &SolveApp) -> bool {
    matches!(app.agent_chat.state(), solidcraft_ui_egui::agent_chat::State::Busy | solidcraft_ui_egui::agent_chat::State::Starting)
}

fn assistant_step(app: &SolveApp) -> String {
    use solidcraft_ui_egui::agent_chat::Item;
    for item in app.agent_chat.items.iter().rev() {
        if let Item::Tool { title, kind, status, .. } = item {
            let done = matches!(
                status,
                Some(solidcraft_ui_egui::agent_chat::backend::ToolStatus::Completed)
                    | Some(solidcraft_ui_egui::agent_chat::backend::ToolStatus::Failed)
            );
            if !done {
                let label = if title.is_empty() { kind.as_str() } else { title.as_str() };
                return format!("Running {label}…");
            }
        }
    }
    "Running tools…".into()
}

fn assistant_finish_summary(app: &SolveApp, ok: bool) -> String {
    use solidcraft_ui_egui::agent_chat::Item;
    if app.agent_chat.is_stopped() {
        return "Assistant cancelled.".into();
    }
    if !ok {
        for item in app.agent_chat.items.iter().rev() {
            if let Item::Agent { text, thought: false, .. } = item
                && !text.trim().is_empty()
            {
                return text.lines().next().unwrap_or(text).trim().to_string();
            }
        }
        return "The assistant run failed.".into();
    }
    for item in app.agent_chat.items.iter().rev() {
        if let Item::Agent { text, thought: false, .. } = item
            && !text.trim().is_empty()
        {
            return text.lines().next().unwrap_or(text).trim().to_string();
        }
    }
    "Tap to open the chat.".into()
}

fn pending_approval(app: &SolveApp) -> Option<(u64, String)> {
    use solidcraft_ui_egui::agent_chat::Item;
    for item in app.agent_chat.items.iter().rev() {
        if let Item::Approval { id, title, answer: None, .. } = item {
            return Some((*id, title.clone()));
        }
    }
    None
}

impl Shell {
    /// Promote / update / stop the assistant foreground service from the chat's busy state.
    fn assistant_fgs_tick(&mut self) {
        let busy = assistant_busy(&self.solve);
        let now = Instant::now();
        if let Some((id, title)) = pending_approval(&self.solve) {
            assistant::notify_approval(id, &title);
        } else {
            assistant::clear_approval_notice();
        }
        if busy {
            self.assistant_idle_since = None;
            if self.assistant_busy_since.is_none() {
                self.assistant_busy_since = Some(now);
            }
            let step = assistant_step(&self.solve);
            if !self.assistant_was_busy {
                assistant::start_working(&step);
            } else {
                assistant::update_progress(&step);
            }
            self.assistant_was_busy = true;
            return;
        }
        self.assistant_busy_since = None;
        // Debounce Ready flickers; Stop finishes immediately once the turn is idle.
        let stopped = self.solve.agent_chat.is_stopped();
        let idle_for = match self.assistant_idle_since {
            Some(since) => now.saturating_duration_since(since),
            None => {
                self.assistant_idle_since = Some(now);
                Duration::ZERO
            }
        };
        let ready_to_finish = self.assistant_was_busy && (stopped || idle_for >= Duration::from_millis(400));
        if ready_to_finish {
            let ok = !stopped && self.solve.agent_chat.state() != solidcraft_ui_egui::agent_chat::State::Failed;
            let summary = assistant_finish_summary(&self.solve, ok);
            assistant::finish(ok, &summary);
            self.assistant_was_busy = false;
            self.assistant_idle_since = None;
        }
    }
}
