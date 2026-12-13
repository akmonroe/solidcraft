//! Calls into the Activity (`android/java/.../SolidCraftActivity.java`), and the one call it
//! makes into the app ([`wake`]).
//!
//! Every call is to a static method of the Activity's class, which is looked up once on the
//! `android_main` thread (whose class loader is the app's: android-activity sets it) and kept, so
//! worker threads can make the blocking calls (the document copies) too. A failed call is logged
//! and answered as nothing: the Activity may be gone (the app is closing).

use std::sync::OnceLock;

use jni::objects::{JClass, JObject, JString};
use jni::refs::{Global, LoaderContext};
use jni::{Env, JValue, JavaVM, jni_sig, jni_str};

struct Bridge {
    vm: JavaVM,
    class: Global<JClass<'static>>,
    activity_class: &'static str,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();
/// The app's context, which [`wake`] asks for a frame.
static WAKE: OnceLock<egui::Context> = OnceLock::new();

/// Find the Activity's class. Call on the `android_main` thread before anything else here.
/// `activity_class` is the fully-qualified Java class (see [`craft_android::HostConfig`]).
pub fn init(activity_class: &'static str) -> Result<(), String> {
    if BRIDGE.get().is_some() {
        return Ok(());
    }
    // android-activity set up the JavaVM before android_main, with this same jni version.
    let vm = JavaVM::singleton().map_err(|e| format!("no Java VM: {e}"))?;
    let class = vm
        .attach_current_thread(|env| -> jni::errors::Result<Global<JClass<'static>>> {
            let name = jni::strings::JNIString::from(activity_class);
            let class = LoaderContext::None.load_class(env, &name, true)?;
            env.new_global_ref(class)
        })
        .map_err(|e| format!("no {activity_class}: {e}"))?;
    let _ = BRIDGE.set(Bridge { vm, class, activity_class });
    Ok(())
}

/// The Activity class last passed to [`init`], when the bridge is up.
pub fn activity_class() -> Option<&'static str> {
    BRIDGE.get().map(|b| b.activity_class)
}

/// SolidCraft's Activity: call [`init`] with [`craft_android::HostConfig::SOLIDCRAFT`].
pub fn init_solidcraft() -> Result<(), String> {
    init(craft_android::HostConfig::SOLIDCRAFT.activity_class)
}

/// The context to wake when the Activity queues an event.
pub fn set_wake(ctx: &egui::Context) {
    let _ = WAKE.set(ctx.clone());
}

/// Run `f` with the Activity's class on this thread (attached to the VM for it).
fn call<T>(what: &str, f: impl FnOnce(&mut Env, &Global<JClass<'static>>) -> jni::errors::Result<T>) -> Option<T> {
    let bridge = BRIDGE.get()?;
    match bridge.vm.attach_current_thread(|env| f(env, &bridge.class)) {
        Ok(value) => Some(value),
        Err(e) => {
            log::warn!("Android: {what} failed: {e}");
            None
        }
    }
}

/// A Java string returned by a call: `None` for null.
fn string(env: &mut Env, object: JObject) -> jni::errors::Result<Option<String>> {
    if object.is_null() {
        return Ok(None);
    }
    let text = env.cast_local::<JString>(object)?;
    text.try_to_string(env).map(Some)
}

/// The events the Activity queued since the last call, as JSON values.
pub fn take_events() -> Vec<serde_json::Value> {
    let text = call("takeEvents", |env, class| {
        let events = env.call_static_method(class, jni_str!("takeEvents"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        string(env, events)
    })
    .flatten();
    let Some(text) = text else { return Vec::new() };
    match serde_json::from_str::<Vec<serde_json::Value>>(&text) {
        Ok(events) => events,
        Err(e) => {
            log::warn!("Android: events that don't read: {e}");
            Vec::new()
        }
    }
}

pub fn show_keyboard(show: bool) {
    call("showKeyboard", |env, class| env.call_static_method(class, jni_str!("showKeyboard"), jni_sig!("(Z)V"), &[JValue::Bool(show)]).map(drop));
}

/// Ask for a document to open, of `mime_types` (none: any).
pub fn pick_open(request: u32, mime_types: &[&str]) {
    call("pickOpen", |env, class| {
        let array = env.new_object_array(mime_types.len() as i32, jni_str!("java/lang/String"), JObject::null())?;
        for (i, mime) in mime_types.iter().enumerate() {
            let text = env.new_string(mime)?;
            array.set_element(env, i, &text)?;
        }
        env.call_static_method(
            class,
            jni_str!("pickOpen"),
            jni_sig!("(I[Ljava/lang/String;)V"),
            &[JValue::Int(request as i32), JValue::Object(&array)],
        )
        .map(drop)
    });
}

/// Ask where to save a new document named `name`, of type `mime`.
pub fn pick_save(request: u32, name: &str, mime: &str) {
    call("pickSave", |env, class| {
        let name = env.new_string(name)?;
        let mime = env.new_string(mime)?;
        env.call_static_method(
            class,
            jni_str!("pickSave"),
            jni_sig!("(ILjava/lang/String;Ljava/lang/String;)V"),
            &[JValue::Int(request as i32), JValue::Object(&name), JValue::Object(&mime)],
        )
        .map(drop)
    });
}

/// A blocking copy between a document and a file (`copyIn`, `copyOut`): `Ok` or what failed.
fn copy(method: &'static str, from: &str, to: &str) -> Result<(), String> {
    let failed = call(method, |env, class| {
        let from = env.new_string(from)?;
        let to = env.new_string(to)?;
        let name = jni::strings::JNIString::from(method);
        let failed = env
            .call_static_method(
                class,
                &name,
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&from), JValue::Object(&to)],
            )?
            .l()?;
        string(env, failed)
    });
    match failed {
        Some(None) => Ok(()),
        Some(Some(why)) => Err(why),
        None => Err("the Activity could not be reached".into()),
    }
}

/// Ask for a folder to remember. The answer arrives as a "folder" event.
pub fn pick_tree() {
    call("pickTree", |env, class| env.call_static_method(class, jni_str!("pickTree"), jni_sig!("(I)V"), &[JValue::Int(0)]).map(drop));
}

/// The remembered folder, or empty.
pub fn default_folder() -> String {
    call("defaultFolder", |env, class| {
        let text = env.call_static_method(class, jni_str!("defaultFolder"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        string(env, text)
    })
    .flatten()
    .unwrap_or_default()
}

/// Remember `uri` as the folder later saves of new files go to.
pub fn remember_default_folder(uri: &str) {
    call("rememberDefaultFolder", |env, class| {
        let uri = env.new_string(uri)?;
        env.call_static_method(class, jni_str!("rememberDefaultFolder"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&uri)]).map(drop)
    });
}

/// Forget the remembered folder, so the next save asks where to put the file.
pub fn clear_default_folder() {
    call("clearDefaultFolder", |env, class| env.call_static_method(class, jni_str!("clearDefaultFolder"), jni_sig!("()V"), &[]).map(drop));
}

/// Create `name` in the remembered folder. `None` when there is no folder or creation failed.
pub fn create_in_folder(name: &str, mime: &str) -> Option<String> {
    call("createInFolder", |env, class| {
        let name = env.new_string(name)?;
        let mime = env.new_string(mime)?;
        let created = env
            .call_static_method(
                class,
                jni_str!("createInFolder"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&name), JValue::Object(&mime)],
            )?
            .l()?;
        string(env, created)
    })
    .flatten()
    .filter(|uri| !uri.is_empty())
}

/// Copy document `uri` into the file at `path` (blocks: call on a worker thread).
pub fn copy_in(uri: &str, path: &std::path::Path) -> Result<(), String> {
    copy("copyIn", uri, &path.to_string_lossy())
}

/// Copy the file at `path` over document `uri` (blocks: call on a worker thread).
pub fn copy_out(path: &std::path::Path, uri: &str) -> Result<(), String> {
    copy("copyOut", &path.to_string_lossy(), uri)
}

/// Remove a document the app created but never wrote.
pub fn delete_document(uri: &str) {
    call("deleteDocument", |env, class| {
        let uri = env.new_string(uri)?;
        env.call_static_method(class, jni_str!("deleteDocument"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&uri)]).map(drop)
    });
}

pub fn set_clipboard(text: &str) {
    call("setClipboard", |env, class| {
        let text = env.new_string(text)?;
        env.call_static_method(class, jni_str!("setClipboard"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&text)]).map(drop)
    });
}

/// The clipboard's text, if it holds any.
pub fn clipboard() -> Option<String> {
    call("clipboard", |env, class| {
        let text = env.call_static_method(class, jni_str!("clipboard"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        string(env, text)
    })
    .flatten()
}

/// Close the Activity (and so the app).
pub fn quit() {
    call("quit", |env, class| env.call_static_method(class, jni_str!("quit"), jni_sig!("()V"), &[]).map(drop));
}

/// Ask for POST_NOTIFICATIONS once (Android 13+); denial does not block the agent loop.
pub fn ensure_notification_permission() {
    call("ensureNotificationPermission", |env, class| {
        env.call_static_method(class, jni_str!("ensureNotificationPermission"), jni_sig!("()V"), &[]).map(drop)
    });
}

/// Start or refresh the assistant foreground service with progress text `step`.
pub fn assistant_working(step: &str) {
    call("assistantWorking", |env, class| {
        let step = env.new_string(step)?;
        env.call_static_method(class, jni_str!("assistantWorking"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&step)]).map(drop)
    });
}

pub fn assistant_progress(step: &str) {
    call("assistantProgress", |env, class| {
        let step = env.new_string(step)?;
        env.call_static_method(class, jni_str!("assistantProgress"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&step)]).map(drop)
    });
}

pub fn assistant_finished(ok: bool, summary: &str) {
    call("assistantFinished", |env, class| {
        let summary = env.new_string(summary)?;
        env.call_static_method(
            class,
            jni_str!("assistantFinished"),
            jni_sig!("(ZLjava/lang/String;)V"),
            &[JValue::Bool(ok), JValue::Object(&summary)],
        )
        .map(drop)
    });
}

pub fn assistant_approval_needed(id: u64, title: &str) {
    call("assistantApprovalNeeded", |env, class| {
        let title = env.new_string(title)?;
        env.call_static_method(
            class,
            jni_str!("assistantApprovalNeeded"),
            jni_sig!("(JLjava/lang/String;)V"),
            &[JValue::Long(id as i64), JValue::Object(&title)],
        )
        .map(drop)
    });
}

pub fn assistant_clear_approval() {
    call("assistantClearApproval", |env, class| env.call_static_method(class, jni_str!("assistantClearApproval"), jni_sig!("()V"), &[]).map(drop));
}

pub fn assistant_clear_finished() {
    call("assistantClearFinished", |env, class| env.call_static_method(class, jni_str!("assistantClearFinished"), jni_sig!("()V"), &[]).map(drop));
}

/// `SolidCraftActivity.nativeWake()`: the Activity queued an event, so the app takes a frame to
/// read it. Called on the Java main thread; it only asks for a repaint, and never unwinds into
/// Java.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_tangencylabs_solidcraft_SolidCraftActivity_nativeWake(_env: *mut jni::sys::JNIEnv, _class: jni::sys::jclass) {
    let _ = std::panic::catch_unwind(|| {
        craft_android::assistant::wake_logic();
        if let Some(ctx) = WAKE.get() {
            ctx.request_repaint();
        }
    });
}

/// Notification Stop: set the cancel flag and wake a logic pass while the Activity is stopped.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_tangencylabs_solidcraft_SolidCraftActivity_nativeAssistantStop(_env: *mut jni::sys::JNIEnv, _class: jni::sys::jclass) {
    let _ = std::panic::catch_unwind(|| {
        craft_android::assistant::request_stop();
    });
}

/// Approval Allow/Deny from the shade.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_tangencylabs_solidcraft_SolidCraftActivity_nativeAssistantApproval(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
    id: jni::sys::jlong,
    allow: jni::sys::jboolean,
) {
    let _ = std::panic::catch_unwind(|| {
        craft_android::assistant::request_approval(id as u64, allow);
    });
}
