//! RhaiHook's log: `RhaiHook.log` in its folder, one line per event, prefixed
//! with the local time. Readable while the game runs.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// Opens (and empties) the log in `dir`.
pub fn open(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    if let Ok(f) = File::create(dir.join("RhaiHook.log")) {
        *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }
}

/// The local time, `HH:MM:SS.mmm`.
fn stamp() -> String {
    // SAFETY: a call that keeps no pointer.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    format!("{:02}:{:02}:{:02}.{:03}", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// Writes a line (nothing if the log is not open, as in tests).
pub fn line(text: &str) {
    let mut file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = file.as_mut() {
        let _ = writeln!(f, "[{}] {text}", stamp());
        let _ = f.flush();
    }
}

/// `log!("...", args)`: a line of the log.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::line(&format!($($arg)*))
    };
}
