//! RhaiHook : un scripthook en Rhai pour GTA VI (Xbox Series 1.0.2.1),
//! chargé comme un `.asi` par larp (ou une autre couche de la famille
//! VIctory) depuis son dossier `mods`.
//!
//! Copyright (C) 2026 les auteurs de RhaiHook. Sous licence GPL v3 ou
//! ultérieure (voir LICENSE). Reprend des idées de ViceHook (MIT, voir
//! NOTICE).
//!
//! Le démarrage se fait hors du verrou du chargeur : `DllMain` lance un
//! thread qui attend l'image du jeu, lie les natives, branche le tick et les
//! entrées, puis charge les scripts. S'il manque quelque chose, RhaiHook le
//! note au journal et reste éteint, sans gêner le jeu.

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

/// Le dossier de RhaiHook : `<dossier de l'asi>\RhaiHook`.
pub fn dir() -> PathBuf {
    DIR.get().cloned().unwrap_or_else(|| PathBuf::from("RhaiHook"))
}

/// Le chemin de notre DLL.
fn module_path() -> PathBuf {
    let mut buf = vec![0u16; 1024];
    // SAFETY: un tampon de la taille annoncée.
    let n = unsafe { GetModuleFileNameW(MODULE.load(Ordering::Relaxed) as HMODULE, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buf[..n]))
}

/// Attend l'image du jeu (au plus 10 minutes).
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
        log!("pas d'image du jeu après 10 minutes : RhaiHook reste éteint");
        return;
    };
    image::set(&game);
    log!("jeu : {} à {:#x}, {} Mo, build {}", game.module, game.base, game.size >> 20, game.build);
    if game.build != image::KNOWN_BUILD {
        log!("attention : build {} inconnue (connue : {}) ; les natives sont liées par leur id, le reste peut manquer", game.build, image::KNOWN_BUILD);
    }
    // SAFETY: l'image trouvée, chargée.
    let bound = unsafe { natives::bind(game.base, game.size) };
    log!("{bound} natives liées ({} ids en double écartés)", natives::twice_count());
    let names = natives::load_names(&dir);
    log!("{names} noms de natives");
    input::install();
    overlay::install();
    scripts::install(dir.join("scripts"), dir.join("scripts-donnees"), dir.join("scripts-coupes.txt"));
    tick::on_each_frame(input::begin_tick);
    tick::on_each_frame(scripts::run);
    tick::on_each_frame(input::end_tick);
    if let Err(e) = tick::install() {
        log!("tick impossible ({e}) : RhaiHook reste éteint");
        return;
    }
    log!("prêt");
    overlay::notify(format!("RhaiHook {VERSION} prêt"));
}

/// Le point d'entrée de la DLL.
///
/// # Safety
/// Appelé par le chargeur de Windows.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut core::ffi::c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module as usize, Ordering::Relaxed);
        // SAFETY: notre module.
        unsafe { DisableThreadLibraryCalls(module) };
        // Aucun travail sous le verrou du chargeur : un thread.
        let _ = std::thread::Builder::new().name("rhaihook-start".into()).spawn(|| {
            if std::panic::catch_unwind(start).is_err() {
                log!("panique au démarrage : RhaiHook reste éteint");
            }
        });
    }
    1
}
