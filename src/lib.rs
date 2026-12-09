//! RhaiHook: a Rhai script hook for an Xbox Series game (1.0.2.1), loaded
//! as an `.asi` by larp (or another layer of the VIctory family) from its
//! `mods` folder.
//!
//! Copyright (C) 2026 the RhaiHook authors. Licensed under the GPL v3 or
//! later (see LICENSE). Borrows ideas from ViceHook (MIT, see NOTICE).
//!
//! Start-up happens outside the loader lock: `DllMain` starts a thread that
//! waits for the game's image, binds the natives, hooks the tick and the
//! input, then loads the scripts. If anything is missing, RhaiHook logs it
//! and stays off without getting in the game's way.

pub mod log;
pub mod image;
pub mod natives;
pub mod hook;
pub mod tick;
pub mod input;
pub mod memory;
pub mod money;
pub mod game;
pub mod overlay;
pub mod api;
pub mod scripts;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static MODULE: AtomicUsize = AtomicUsize::new(0);
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// RhaiHook's folder: `<folder of the asi>\RhaiHook`.
pub fn dir() -> PathBuf {
    DIR.get().cloned().unwrap_or_else(|| PathBuf::from("RhaiHook"))
}

/// The path of our DLL.
fn module_path() -> PathBuf {
    let mut buf = vec![0u16; 1024];
    // SAFETY: a buffer of the size given.
    let n = unsafe { GetModuleFileNameW(MODULE.load(Ordering::Relaxed) as HMODULE, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buf[..n]))
}

/// Waits for the game's image (10 minutes at most).
fn wait_for_game() -> Option<image::Game> {
    for _ in 0..(10 * 60 * 4) {
        if let Some(g) = image::find() {
            return Some(g);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    None
}

fn start() {
    let asi = module_path();
    let dir = asi.parent().map(|p| p.join("RhaiHook")).unwrap_or_else(|| PathBuf::from("RhaiHook"));
    let _ = DIR.set(dir.clone());
    log::open(&dir);
    log!("RhaiHook {VERSION} ({})", asi.display());
    let Some(game) = wait_for_game() else {
        log!("no game image after 10 minutes: RhaiHook stays off");
        return;
    };
    image::set(&game);
    log!("game: {} at {:#x}, {} MB, build {}", game.module, game.base, game.size >> 20, game.build);
    if game.build != image::KNOWN_BUILD {
        log!("warning: unknown build {} (known: {}); natives are bound by id, other features may be missing", game.build, image::KNOWN_BUILD);
    }
    // SAFETY: the image found, loaded.
    let bound = unsafe { natives::bind(game.base, game.size) };
    log!("{bound} natives bound ({} duplicate ids left out)", natives::twice_count());
    let names = natives::load_names(&dir);
    log!("{names} native names");
    input::install();
    overlay::install();
    scripts::install(dir.join("scripts"), dir.join("script-data"), dir.join("disabled-scripts.txt"));
    tick::on_each_frame(input::begin_tick);
    tick::on_each_frame(scripts::run);
    tick::on_each_frame(input::end_tick);
    if let Err(e) = tick::install() {
        log!("cannot hook the tick ({e}): RhaiHook stays off");
        return;
    }
    log!("ready");
    overlay::notify(format!("RhaiHook {VERSION} ready"));
}

/// The DLL's entry point.
///
/// # Safety
/// Called by the Windows loader.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut core::ffi::c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module as usize, Ordering::Relaxed);
        // SAFETY: our module.
        unsafe { DisableThreadLibraryCalls(module) };
        // No work under the loader lock: a thread.
        let _ = std::thread::Builder::new().name("rhaihook-start".into()).spawn(|| {
            if std::panic::catch_unwind(start).is_err() {
                log!("panic during start-up: RhaiHook stays off");
            }
        });
    }
    1
}
