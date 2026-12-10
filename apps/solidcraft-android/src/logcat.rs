//! The app's log in logcat, where Android's developer tools (`adb logcat`) read it, beside the log
//! file problem reports attach (`solidcraft_ui_egui::log_file`). Panics are written here too:
//! an Android app has no terminal for the standard error stream.

use std::ffi::CString;

/// The tag every line carries (`adb logcat -s SolidCraft`).
const TAG: &std::ffi::CStr = c"SolidCraft";

/// The longest line logcat is given; it cuts longer ones itself, less cleanly.
const MAX_LINE: usize = 3800;

pub struct Logcat;

impl log::Log for Logcat {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        let priority = match record.level() {
            log::Level::Error => ndk_sys::android_LogPriority::ANDROID_LOG_ERROR,
            log::Level::Warn => ndk_sys::android_LogPriority::ANDROID_LOG_WARN,
            log::Level::Info => ndk_sys::android_LogPriority::ANDROID_LOG_INFO,
            log::Level::Debug => ndk_sys::android_LogPriority::ANDROID_LOG_DEBUG,
            log::Level::Trace => ndk_sys::android_LogPriority::ANDROID_LOG_VERBOSE,
        };
        write(priority, &format!("[{}] {}", record.target(), record.args()));
    }

    fn flush(&self) {}
}

/// Write one line to logcat.
fn write(priority: ndk_sys::android_LogPriority, text: &str) {
    let mut end = text.len().min(MAX_LINE);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    // A NUL inside the text would end it early: those become spaces.
    let Ok(line) = CString::new(text[..end].replace('\0', " ")) else { return };
    // SAFETY: both pointers are to NUL-terminated strings that live through the call, which
    // copies them; `__android_log_write` may be called from any thread.
    #[allow(unsafe_code)]
    unsafe {
        ndk_sys::__android_log_write(priority.0 as std::ffi::c_int, TAG.as_ptr(), line.as_ptr());
    }
}

/// Write panics to logcat, then do what the hook installed before did (the crash report).
pub fn install_panic_hook() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        write(ndk_sys::android_LogPriority::ANDROID_LOG_FATAL, &format!("panic on thread '{name}': {info}"));
        before(info);
    }));
}
