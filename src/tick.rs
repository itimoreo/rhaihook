//! The tick: once per game frame, inside a game script, the Rhai scripts
//! run.
//!
//! From ViceHook: the game's scripts run on the threads of its job system
//! and nearly all of them call `PLAYER_PED_ID` every frame. RhaiHook hooks
//! that handler and runs the scripts there, once per frame (when
//! `GET_FRAME_COUNT` changes), with a game script current.
//!
//! Always in the same game script: many settings of a ped or entity
//! (visible, invincible, ignored by the police...) belong to the script that
//! sets them, and can only be undone from it. The elected script is the one
//! calling `PLAYER_PED_ID` on the most frames; if it stops, another one is
//! elected. During an election (about 2 s), nothing runs.
//!
//! The Rhai scripts run on a fiber of ours (8 MB stack): a game thread's
//! stack is not made for an interpreter.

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

/// The frames of an election, and after how many frames without it the
/// elected script is replaced.
const ELECT_FRAMES: i64 = 60;
const LOST_FRAMES: i64 = 90;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FRAME_COUNT: AtomicUsize = AtomicUsize::new(0);
static THIS_THREAD: AtomicUsize = AtomicUsize::new(0);
/// A tick is running (never two at once).
static TICKING: AtomicBool = AtomicBool::new(false);
static LAST_FRAME: AtomicI64 = AtomicI64::new(-1);
static ELECTION: Mutex<Election> = Mutex::new(Election::new());
/// The OS thread running the current tick (0: none).
static TICK_THREAD: AtomicU32 = AtomicU32::new(0);
/// The ticks done, for the log.
static TICKS: AtomicU32 = AtomicU32::new(0);

/// What the tick runs, once per frame.
pub type Work = fn();
static WORK: Mutex<Vec<Work>> = Mutex::new(Vec::new());

/// Adds work for every tick (run in the order added).
pub fn on_each_frame(work: Work) {
    WORK.lock().unwrap_or_else(|e| e.into_inner()).push(work);
}

/// Whether the current thread is running the tick (natives may be called).
pub fn in_tick() -> bool {
    let t = TICK_THREAD.load(Ordering::Acquire);
    // SAFETY: a plain query.
    t != 0 && t == unsafe { GetCurrentThreadId() }
}

/// How many ticks since the start.
pub fn ticks() -> u32 {
    TICKS.load(Ordering::Relaxed)
}

/// A thread seen during an election: its id, on how many frames, the last
/// one.
#[derive(Clone, Copy, Debug)]
struct Seen {
    id: i64,
    frames: i64,
    last: i64,
}

/// The choice of the game script to run in.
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

    /// A call at frame `frame` from the game script `thread`: whether to run
    /// the tick, and what to write to the log.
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
            note = Some(format!("game script {} stopped: new election", self.chosen));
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
            .expect("at least one thread seen");
        self.chosen = best.id;
        self.chosen_seen = frame;
        let line = format!(
            "scripts run in game script {} (calls on {} of {} frames, {} scripts seen)",
            best.id,
            best.frames,
            frame - self.start,
            self.seen.len()
        );
        (best.id == thread, Some(note.map_or(line.clone(), |n| format!("{n}; {line}"))))
    }
}

/// Calls a handler with no argument, returns its integer result (guarded).
fn call_int(h: usize) -> Option<i64> {
    // SAFETY: a game handler, called inside a game script (the one calling
    // `PLAYER_PED_ID`).
    unsafe { natives::call_handler(h, &[]) }.ok().map(|r| i64::from(r[0] as u32 as i32))
}

/// Our `PLAYER_PED_ID`.
unsafe extern "C" fn hooked(ctx: *mut Context) {
    // SAFETY: the context the game passes to a handler.
    if !ctx.is_null() && unsafe { (*ctx).argc } >= 0 && TICKING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
        let _ = std::panic::catch_unwind(on_tick);
        TICKING.store(false, Ordering::Release);
    }
    // SAFETY: the original function, returned by the hook.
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
    // SAFETY: a plain query.
    TICK_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    in_fiber();
    TICK_THREAD.store(0, Ordering::Release);
}

/// The scripts' fiber, and the one it switches back to.
static SCRIPT_FIBER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static BACK_TO: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The current fiber (`NtCurrentTeb()->NtTib.FiberData`).
fn current_fiber() -> *mut c_void {
    let f: *mut c_void;
    // SAFETY: a read of the thread block (gs:[0x30] is the TEB, +0x20 its fiber).
    unsafe { std::arch::asm!("mov {}, gs:[0x20]", out(reg) f, options(nostack, readonly, preserves_flags)) };
    f
}

/// A frame's work, on the scripts' fiber.
fn in_fiber() {
    // SAFETY: fiber calls on the current thread.
    unsafe {
        // A game thread that is not a fiber is converted for the tick, then
        // given back as it was.
        let converted = IsThreadAFiber() == 0;
        let me = if converted { ConvertThreadToFiber(std::ptr::null()) } else { current_fiber() };
        if me.is_null() {
            // No fiber: on the game's stack, for lack of anything better.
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
        // SAFETY: the fiber that switched to us.
        unsafe { SwitchToFiber(BACK_TO.load(Ordering::Acquire)) };
    }
}

fn run_work() {
    let work: Vec<Work> = WORK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for w in work {
        if std::panic::catch_unwind(w).is_err() {
            crate::log!("a panic in the tick (caught)");
        }
    }
}

/// Hooks the tick onto `PLAYER_PED_ID`.
pub fn install() -> Result<(), String> {
    let (Some(ped), Some(frames), Some(thread)) =
        (natives::handler(PLAYER_PED_ID), natives::handler(GET_FRAME_COUNT), natives::handler(GET_ID_OF_THIS_THREAD))
    else {
        return Err("PLAYER_PED_ID, GET_FRAME_COUNT or GET_ID_OF_THIS_THREAD missing".into());
    };
    FRAME_COUNT.store(frames, Ordering::Release);
    THIS_THREAD.store(thread, Ordering::Release);
    // SAFETY: the start of a game handler, with the `Handler` convention.
    let original = unsafe { crate::hook::install(ped, hooked as *const () as usize) }.map_err(|e| e.to_string())?;
    ORIGINAL.store(original, Ordering::Release);
    // Our own PLAYER_PED_ID calls do not go through the tick again.
    natives::set_override(PLAYER_PED_ID, original);
    crate::log!("tick hooked on PLAYER_PED_ID (game+{:#x})", ped - crate::image::base());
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
            // 7 calls every frame, 9 every other frame.
            let (tick7, note) = e.see(frame, 7);
            if frame % 2 == 0 {
                let (tick9, _) = e.see(frame, 9);
                assert!(!tick9);
            }
            if let Some(n) = note {
                assert!(n.contains("game script 7"), "{n}");
                chosen = Some(frame);
                assert!(tick7);
            }
        }
        assert_eq!(chosen, Some(ELECT_FRAMES));
        // Then: 7 runs the tick, 9 never.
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
        // 7 stops; 9 calls.
        let mut renewed = false;
        while frame < ELECT_FRAMES + LOST_FRAMES + ELECT_FRAMES + 5 {
            let (tick, note) = e.see(frame, 9);
            if note.as_deref().is_some_and(|n| n.contains("new election")) {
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
