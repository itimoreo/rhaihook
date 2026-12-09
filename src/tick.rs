//! Le tick : une fois par image du jeu, dans un script du jeu, les scripts
//! Rhai tournent.
//!
//! Repris de ViceHook : les scripts du jeu tournent sur les threads de son
//! système de tâches et presque tous appellent `PLAYER_PED_ID` à chaque image.
//! RhaiHook détourne ce handler et fait tourner les scripts là, une fois par
//! image (`GET_FRAME_COUNT` change), avec un script du jeu courant.
//!
//! Toujours dans le même script du jeu : beaucoup de réglages d'un ped ou
//! d'une entité (visible, invincible, ignoré par la police...) sont liés au
//! script qui les pose, et ne s'enlèvent que depuis lui. Le script élu est
//! celui qui appelle `PLAYER_PED_ID` sur le plus d'images ; s'il s'arrête,
//! un autre est élu. Pendant une élection (environ 2 s), rien ne tourne.
//!
//! Les scripts Rhai tournent dans une fibre à nous (pile de 8 Mo) : la pile
//! d'un thread du jeu n'est pas faite pour un interpréteur.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::System::Threading::{
    ConvertFiberToThread, ConvertThreadToFiber, CreateFiberEx, GetCurrentThreadId, IsThreadAFiber, SwitchToFiber,
};

use crate::natives::{self, Context, Handler};

pub const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
pub const GET_FRAME_COUNT: u64 = 0x030E_FF3E_8820_56A7;
pub const GET_ID_OF_THIS_THREAD: u64 = 0x9410_969F_AAAD_A3CB;

/// Les images d'une élection, et après combien d'images sans lui l'élu est
/// remplacé.
const ELECT_FRAMES: i64 = 60;
const LOST_FRAMES: i64 = 90;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FRAME_COUNT: AtomicUsize = AtomicUsize::new(0);
static THIS_THREAD: AtomicUsize = AtomicUsize::new(0);
/// Un tick est en cours (jamais deux à la fois).
static TICKING: AtomicBool = AtomicBool::new(false);
static LAST_FRAME: AtomicI64 = AtomicI64::new(-1);
static ELECTION: Mutex<Election> = Mutex::new(Election::new());
/// Le thread du système qui fait le tick en cours (0 : aucun).
static TICK_THREAD: AtomicU32 = AtomicU32::new(0);
/// Les ticks faits, pour le journal.
static TICKS: AtomicU32 = AtomicU32::new(0);

/// Ce que le tick fait tourner, une fois par image.
pub type Work = fn();
static WORK: Mutex<Vec<Work>> = Mutex::new(Vec::new());

/// Ajoute ce que chaque tick fait tourner (dans l'ordre d'ajout).
pub fn on_each_frame(work: Work) {
    WORK.lock().unwrap_or_else(|e| e.into_inner()).push(work);
}

/// Si le thread courant fait le tick (les natives peuvent être appelées).
pub fn in_tick() -> bool {
    let t = TICK_THREAD.load(Ordering::Acquire);
    // SAFETY: une simple question.
    t != 0 && t == unsafe { GetCurrentThreadId() }
}

/// Combien de ticks depuis le début.
pub fn ticks() -> u32 {
    TICKS.load(Ordering::Relaxed)
}

/// Un thread vu pendant une élection : son id, sur combien d'images, la
/// dernière.
#[derive(Clone, Copy, Debug)]
struct Seen {
    id: i64,
    frames: i64,
    last: i64,
}

/// Le choix du script du jeu où tourner.
#[derive(Debug)]
pub struct Election {
    chosen: i64,
    chosen_seen: i64,
    start: i64,
    seen: Vec<Seen>,
}

impl Election {
    pub const fn new() -> Election {
        Election { chosen: -1, chosen_seen: 0, start: -1, seen: Vec::new() }
    }

    /// Un appel à l'image `frame` depuis le script du jeu `thread` : s'il
    /// faut faire le tick, et ce qu'il y a à noter au journal.
    pub fn see(&mut self, frame: i64, thread: i64) -> (bool, Option<String>) {
        let mut note = None;
        if self.chosen >= 0 {
            if thread == self.chosen {
                self.chosen_seen = frame;
                return (true, None);
            }
            if frame - self.chosen_seen < LOST_FRAMES {
                return (false, None);
            }
            note = Some(format!("le script du jeu {} s'est arrêté : nouvelle élection", self.chosen));
            self.chosen = -1;
            self.start = -1;
        }
        if self.start < 0 {
            self.start = frame;
            self.seen.clear();
        }
        match self.seen.iter_mut().find(|s| s.id == thread) {
            Some(s) if s.last != frame => {
                s.frames += 1;
                s.last = frame;
            }
            Some(_) => {}
            None => self.seen.push(Seen { id: thread, frames: 1, last: frame }),
        }
        if frame - self.start < ELECT_FRAMES || self.seen.is_empty() {
            return (false, note);
        }
        let best = *self
            .seen
            .iter()
            .max_by(|a, b| a.frames.cmp(&b.frames).then(b.id.cmp(&a.id)))
            .expect("au moins un thread vu");
        self.chosen = best.id;
        self.chosen_seen = frame;
        let line = format!(
            "les scripts tournent dans le script du jeu {} (appels sur {} des {} images, {} scripts vus)",
            best.id,
            best.frames,
            frame - self.start,
            self.seen.len()
        );
        (best.id == thread, Some(note.map_or(line.clone(), |n| format!("{n} ; {line}"))))
    }
}

/// Appelle un handler sans argument, rend son résultat entier (protégé).
fn call_int(h: usize) -> Option<i64> {
    // SAFETY: un handler du jeu, appelé dans un script du jeu (celui qui
    // appelle `PLAYER_PED_ID`).
    unsafe { natives::call_handler(h, &[]) }.ok().map(|r| i64::from(r[0] as u32 as i32))
}

/// Notre `PLAYER_PED_ID`.
unsafe extern "C" fn hooked(ctx: *mut Context) {
    // SAFETY: le contexte que le jeu passe à un handler.
    if !ctx.is_null() && unsafe { (*ctx).argc } >= 0 && TICKING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        let _ = std::panic::catch_unwind(on_tick);
        TICKING.store(false, Ordering::Release);
    }
    // SAFETY: la fonction d'origine, rendue par le crochet.
    unsafe {
        let original: Handler = std::mem::transmute(ORIGINAL.load(Ordering::Acquire));
        original(ctx);
    }
}

fn on_tick() {
    let Some(frame) = call_int(FRAME_COUNT.load(Ordering::Relaxed)) else { return };
    if frame == LAST_FRAME.load(Ordering::Relaxed) {
        return;
    }
    let Some(thread) = call_int(THIS_THREAD.load(Ordering::Relaxed)).filter(|&t| t > 0) else { return };
    let (tick, note) = ELECTION.lock().unwrap_or_else(|e| e.into_inner()).see(frame, thread);
    if let Some(note) = note {
        crate::log!("{note}");
    }
    if !tick {
        return;
    }
    LAST_FRAME.store(frame, Ordering::Relaxed);
    TICKS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: une simple question.
    TICK_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    in_fiber();
    TICK_THREAD.store(0, Ordering::Release);
}

/// La fibre des scripts, et celle à qui elle rend la main.
static SCRIPT_FIBER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static BACK_TO: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// La fibre courante (`NtCurrentTeb()->NtTib.FiberData`).
fn current_fiber() -> *mut c_void {
    let f: *mut c_void;
    // SAFETY: une lecture du bloc du thread (gs:[0x30] est le TEB, +0x20 sa fibre).
    unsafe { std::arch::asm!("mov {}, gs:[0x20]", out(reg) f, options(nostack, readonly, preserves_flags)) };
    f
}

/// Le travail d'une image, dans la fibre des scripts.
fn in_fiber() {
    // SAFETY: des appels de fibres sur le thread courant.
    unsafe {
        // Un thread du jeu qui n'est pas une fibre est converti le temps du
        // tick, puis rendu tel quel.
        let converted = IsThreadAFiber() == 0;
        let me = if converted { ConvertThreadToFiber(std::ptr::null()) } else { current_fiber() };
        if me.is_null() {
            // Pas de fibre : sur la pile du jeu, faute de mieux.
            run_work();
            return;
        }
        BACK_TO.store(me, Ordering::Release);
        let mut fiber = SCRIPT_FIBER.load(Ordering::Acquire);
        if fiber.is_null() {
            const FIBER_FLAG_FLOAT_SWITCH: u32 = 1;
            fiber = CreateFiberEx(64 << 10, 8 << 20, FIBER_FLAG_FLOAT_SWITCH, Some(fiber_main), std::ptr::null());
            if fiber.is_null() {
                if converted {
                    ConvertFiberToThread();
                }
                run_work();
                return;
            }
            SCRIPT_FIBER.store(fiber, Ordering::Release);
        }
        SwitchToFiber(fiber);
        if converted {
            ConvertFiberToThread();
        }
    }
}

unsafe extern "system" fn fiber_main(_: *mut c_void) {
    loop {
        run_work();
        // SAFETY: la fibre qui nous a donné la main.
        unsafe { SwitchToFiber(BACK_TO.load(Ordering::Acquire)) };
    }
}

fn run_work() {
    let work: Vec<Work> = WORK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for w in work {
        if std::panic::catch_unwind(w).is_err() {
            crate::log!("une panique dans le tick (rattrapée)");
        }
    }
}

/// Branche le tick sur `PLAYER_PED_ID`.
pub fn install() -> Result<(), String> {
    let (Some(ped), Some(frames), Some(thread)) =
        (natives::handler(PLAYER_PED_ID), natives::handler(GET_FRAME_COUNT), natives::handler(GET_ID_OF_THIS_THREAD))
    else {
        return Err("PLAYER_PED_ID, GET_FRAME_COUNT ou GET_ID_OF_THIS_THREAD absente".into());
    };
    FRAME_COUNT.store(frames, Ordering::Release);
    THIS_THREAD.store(thread, Ordering::Release);
    // SAFETY: le début d'un handler du jeu, de la convention `Handler`.
    let original = unsafe { crate::hook::install(ped, hooked as *const () as usize) }.map_err(|e| e.to_string())?;
    ORIGINAL.store(original, Ordering::Release);
    // Nos propres appels de PLAYER_PED_ID ne repassent pas par le tick.
    natives::set_override(PLAYER_PED_ID, original);
    crate::log!("tick branché sur PLAYER_PED_ID (jeu+{:#x})", ped - crate::image::base());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thread_seen_on_most_frames_is_chosen() {
        let mut e = Election::new();
        let mut chosen = None;
        for frame in 0..=ELECT_FRAMES {
            // 7 appelle à chaque image, 9 une image sur deux.
            let (tick7, note) = e.see(frame, 7);
            if frame % 2 == 0 {
                let (tick9, _) = e.see(frame, 9);
                assert!(!tick9);
            }
            if let Some(n) = note {
                assert!(n.contains("script du jeu 7"), "{n}");
                chosen = Some(frame);
                assert!(tick7);
            }
        }
        assert_eq!(chosen, Some(ELECT_FRAMES));
        // Ensuite : 7 fait le tick, 9 jamais.
        assert!(e.see(ELECT_FRAMES + 1, 7).0);
        assert!(!e.see(ELECT_FRAMES + 1, 9).0);
    }

    #[test]
    fn a_new_thread_is_chosen_when_the_chosen_one_stops() {
        let mut e = Election::new();
        for frame in 0..=ELECT_FRAMES {
            e.see(frame, 7);
        }
        let mut frame = ELECT_FRAMES + 1;
        // 7 s'arrête ; 9 appelle.
        let mut renewed = false;
        while frame < ELECT_FRAMES + LOST_FRAMES + ELECT_FRAMES + 5 {
            let (tick, note) = e.see(frame, 9);
            if note.as_deref().is_some_and(|n| n.contains("nouvelle élection")) {
                renewed = true;
            }
            if tick {
                break;
            }
            frame += 1;
        }
        assert!(renewed);
        assert!(e.see(frame + 1, 9).0);
    }
}
