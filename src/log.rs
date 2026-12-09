//! Le journal de RhaiHook : `RhaiHook.log` dans son dossier, une ligne par
//! événement, précédée de l'heure locale. Lisible pendant que le jeu tourne.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// Ouvre (et vide) le journal dans `dir`.
pub fn open(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    if let Ok(f) = File::create(dir.join("RhaiHook.log")) {
        *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }
}

/// L'heure locale, `HH:MM:SS.mmm`.
fn stamp() -> String {
    // SAFETY: un appel sans pointeur gardé.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    format!("{:02}:{:02}:{:02}.{:03}", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// Écrit une ligne (rien si le journal n'est pas ouvert, comme dans les tests).
pub fn line(text: &str) {
    let mut file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = file.as_mut() {
        let _ = writeln!(f, "[{}] {text}", stamp());
        let _ = f.flush();
    }
}

/// `log!("...", args)` : une ligne du journal.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::line(&format!($($arg)*))
    };
}
