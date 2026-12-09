//! The keyboard and controllers as RhaiHook sees them, and the game kept
//! from seeing them when a script asks (a menu is open).
//!
//! Keys are read once per tick: the ones a script asked for, and only while
//! the game's window is in front (so a press counts once, whatever thread
//! runs the tick). The buttons of an Xbox controller (XInput) count as the
//! `VK_GAMEPAD_*` keys.
//!
//! Blocking (from ViceHook): larp reads the keyboard through
//! `GetAsyncKeyState` and Xbox controllers through `XInputGetState`. Both
//! are hooked; while a script asks for a block, they answer "nothing
//! pressed" to everyone but RhaiHook, which calls the originals. A block
//! lapses by itself 500 ms after the last tick (pause menu, loading): the
//! player is never stuck.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT,
    XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB,
    XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START, XINPUT_GAMEPAD_TRIGGER_THRESHOLD,
    XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE,
};

/// Block the keyboard, or controller navigation (D-pad, A, B).
pub const BLOCK_KEYBOARD: u32 = 1;
pub const BLOCK_PAD: u32 = 2;
/// How long without a tick before a block lapses.
const BLOCK_LAPSE_MS: u64 = 500;

type KeyFn = unsafe extern "system" fn(i32) -> i16;
type PadFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

/// The originals (once hooked) or the functions themselves.
static KEY_FN: AtomicUsize = AtomicUsize::new(0);
static PAD_FN: AtomicUsize = AtomicUsize::new(0);
static BLOCK: AtomicU32 = AtomicU32::new(0);
static BLOCK_AT: AtomicU64 = AtomicU64::new(0);
static BLOCK_NEXT: AtomicU32 = AtomicU32::new(0);

/// The keys: at the previous frame, at this one, and the ones a script
/// asked for (only those are read).
struct Keys {
    before: [bool; 256],
    now: [bool; 256],
    watched: [bool; 256],
}

static KEYS: Mutex<Keys> = Mutex::new(Keys { before: [false; 256], now: [false; 256], watched: [false; 256] });

/// The controllers: their state, whether one is plugged in, when to retry.
struct Pads {
    state: [XINPUT_STATE; 4],
    on: [bool; 4],
    retry: [u64; 4],
}

static PADS: Mutex<Option<Pads>> = Mutex::new(None);

/// The controller buttons and their `VK_GAMEPAD_*` keys.
const PAD_KEYS: [(u16, u8); 14] = [
    (XINPUT_GAMEPAD_A, 0xc3),
    (XINPUT_GAMEPAD_B, 0xc4),
    (XINPUT_GAMEPAD_X, 0xc5),
    (XINPUT_GAMEPAD_Y, 0xc6),
    (XINPUT_GAMEPAD_RIGHT_SHOULDER, 0xc7),
    (XINPUT_GAMEPAD_LEFT_SHOULDER, 0xc8),
    (XINPUT_GAMEPAD_DPAD_UP, 0xcb),
    (XINPUT_GAMEPAD_DPAD_DOWN, 0xcc),
    (XINPUT_GAMEPAD_DPAD_LEFT, 0xcd),
    (XINPUT_GAMEPAD_DPAD_RIGHT, 0xce),
    (XINPUT_GAMEPAD_START, 0xcf),
    (XINPUT_GAMEPAD_BACK, 0xd0),
    (XINPUT_GAMEPAD_LEFT_THUMB, 0xd1),
    (XINPUT_GAMEPAD_RIGHT_THUMB, 0xd2),
];
const PAD_LEFT_TRIGGER: u8 = 0xc9;
const PAD_RIGHT_TRIGGER: u8 = 0xca;

fn now_ms() -> u64 {
    // SAFETY: a plain query.
    unsafe { GetTickCount64() }
}

fn blocked(what: u32) -> bool {
    BLOCK.load(Ordering::Relaxed) & what != 0 && now_ms().saturating_sub(BLOCK_AT.load(Ordering::Relaxed)) < BLOCK_LAPSE_MS
}

/// Whether `vk` is down, ignoring any block.
fn key_raw(vk: i32) -> bool {
    let f = KEY_FN.load(Ordering::Acquire);
    if f == 0 {
        return false;
    }
    // SAFETY: `GetAsyncKeyState` or its original.
    let k: KeyFn = unsafe { std::mem::transmute(f) };
    (unsafe { k(vk) }) < 0
}

unsafe extern "system" fn hooked_key(vk: i32) -> i16 {
    if blocked(BLOCK_KEYBOARD) {
        return 0;
    }
    // SAFETY: the original.
    let k: KeyFn = unsafe { std::mem::transmute(KEY_FN.load(Ordering::Acquire)) };
    unsafe { k(vk) }
}

unsafe extern "system" fn hooked_pad(slot: u32, state: *mut XINPUT_STATE) -> u32 {
    // SAFETY: the original, with the arguments received.
    let p: PadFn = unsafe { std::mem::transmute(PAD_FN.load(Ordering::Acquire)) };
    let r = unsafe { p(slot, state) };
    if r == 0 && !state.is_null() && blocked(BLOCK_PAD) {
        let nav = XINPUT_GAMEPAD_DPAD_UP
            | XINPUT_GAMEPAD_DPAD_DOWN
            | XINPUT_GAMEPAD_DPAD_LEFT
            | XINPUT_GAMEPAD_DPAD_RIGHT
            | XINPUT_GAMEPAD_A
            | XINPUT_GAMEPAD_B;
        // SAFETY: the state the caller gave us, filled by the original.
        unsafe { (*state).Gamepad.wButtons &= !nav };
    }
    r
}

/// The address of a function exported by `dll` (loaded if needed).
fn export(dll: &str, name: &str) -> usize {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    let wide: Vec<u16> = dll.encode_utf16().chain([0]).collect();
    let cname = std::ffi::CString::new(name).unwrap_or_default();
    // SAFETY: null-terminated strings.
    unsafe {
        let mut m = GetModuleHandleW(wide.as_ptr());
        if m.is_null() {
            m = LoadLibraryW(wide.as_ptr());
        }
        if m.is_null() {
            return 0;
        }
        GetProcAddress(m, cname.as_ptr().cast()).map_or(0, |f| f as usize)
    }
}

/// Finds the input functions and installs the blocking hooks.
pub fn install() {
    let key = export("user32.dll", "GetAsyncKeyState");
    KEY_FN.store(key, Ordering::Release);
    if key != 0 {
        // SAFETY: a Windows function, with the `KeyFn` convention.
        match unsafe { crate::hook::install(key, hooked_key as *const () as usize) } {
            Ok(original) => KEY_FN.store(original, Ordering::Release),
            Err(e) => crate::log!("input: GetAsyncKeyState not hooked ({e}), the keyboard cannot be blocked"),
        }
    }
    let pad = export("xinput1_4.dll", "XInputGetState");
    PAD_FN.store(pad, Ordering::Release);
    if pad == 0 {
        crate::log!("input: no XInput, no controller");
        return;
    }
    // SAFETY: a Windows function, with the `PadFn` convention.
    match unsafe { crate::hook::install(pad, hooked_pad as *const () as usize) } {
        Ok(original) => PAD_FN.store(original, Ordering::Release),
        Err(e) => crate::log!("input: XInputGetState not hooked ({e}), controllers cannot be blocked"),
    }
}

/// Whether the foreground window belongs to this process.
pub fn focused() -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0u32;
    // SAFETY: plain queries; a null window gives 0.
    unsafe {
        let w = GetForegroundWindow();
        GetWindowThreadProcessId(w, &mut pid);
        !w.is_null() && pid == GetCurrentProcessId()
    }
}

/// The buttons of every connected controller, and their triggers (bit 0
/// left, bit 1 right). An empty slot is only read again every 2 s (reading
/// an empty slot takes a millisecond).
fn pads() -> (u16, u8) {
    let f = PAD_FN.load(Ordering::Acquire);
    if f == 0 {
        return (0, 0);
    }
    // SAFETY: `XInputGetState` or its original.
    let read: PadFn = unsafe { std::mem::transmute(f) };
    let mut guard = PADS.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: all-zero controller states are valid.
    let p = guard.get_or_insert_with(|| Pads { state: unsafe { std::mem::zeroed() }, on: [false; 4], retry: [0; 4] });
    let now = now_ms();
    let (mut buttons, mut triggers) = (0u16, 0u8);
    for i in 0..4 {
        if !p.on[i] && now < p.retry[i] {
            continue;
        }
        // SAFETY: a state of ours.
        p.on[i] = unsafe { read(i as u32, &mut p.state[i]) } == 0;
        if !p.on[i] {
            p.retry[i] = now + 2000;
            continue;
        }
        let g = &p.state[i].Gamepad;
        buttons |= g.wButtons;
        if g.bLeftTrigger > XINPUT_GAMEPAD_TRIGGER_THRESHOLD as u8 {
            triggers |= 1;
        }
        if g.bRightTrigger > XINPUT_GAMEPAD_TRIGGER_THRESHOLD as u8 {
            triggers |= 2;
        }
    }
    (buttons, triggers)
}

/// The start of a tick: the watched keys are read.
pub fn begin_tick() {
    let focus = focused();
    let (buttons, triggers) = if focus { pads() } else { (0, 0) };
    let mut k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let Keys { before, now, watched } = &mut *k;
    *before = *now;
    for vk in 1..256usize {
        if !watched[vk] {
            now[vk] = false;
            continue;
        }
        let v = vk as u8;
        now[vk] = if let Some(&(bit, _)) = PAD_KEYS.iter().find(|p| p.1 == v) {
            buttons & bit != 0
        } else if v == PAD_LEFT_TRIGGER {
            triggers & 1 != 0
        } else if v == PAD_RIGHT_TRIGGER {
            triggers & 2 != 0
        } else {
            focus && key_raw(vk as i32)
        };
    }
}

/// The end of a tick: the block asked for during this tick applies.
pub fn end_tick() {
    BLOCK.store(BLOCK_NEXT.swap(0, Ordering::AcqRel), Ordering::Relaxed);
    BLOCK_AT.store(now_ms(), Ordering::Relaxed);
}

/// Asks, for this tick, that the game does not see `what` (`BLOCK_*`).
pub fn block(what: u32) {
    BLOCK_NEXT.fetch_or(what, Ordering::AcqRel);
}

/// Marks `vk` as watched (read from the next tick on).
pub fn watch(vk: u8) {
    KEYS.lock().unwrap_or_else(|e| e.into_inner()).watched[vk as usize] = true;
}

/// Whether `vk` is down at this tick.
pub fn down(vk: u8) -> bool {
    watch(vk);
    KEYS.lock().unwrap_or_else(|e| e.into_inner()).now[vk as usize]
}

/// Whether `vk` was just pressed (not down at the previous tick).
pub fn pressed(vk: u8) -> bool {
    watch(vk);
    let k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    k.now[vk as usize] && !k.before[vk as usize]
}

/// The key code of a name (`A`, `7`, `F11`, `NUM0`, `SHIFT`, `PAD_A`...).
/// A few French names are accepted too, for scripts written for larp.
pub fn vk(name: &str) -> Option<u8> {
    let n = name.trim().to_ascii_uppercase();
    let b = n.as_bytes();
    if b.len() == 1 && (b[0].is_ascii_uppercase() || b[0].is_ascii_digit()) {
        return Some(b[0]);
    }
    if let Some(f) = n.strip_prefix('F').and_then(|d| d.parse::<u8>().ok()).filter(|f| (1..=24).contains(f)) {
        return Some(0x6f + f);
    }
    for prefix in ["NUMPAD", "NUM"] {
        if let Some(d) = n.strip_prefix(prefix).and_then(|d| d.parse::<u8>().ok()).filter(|d| *d <= 9) {
            return Some(0x60 + d);
        }
    }
    Some(match n.as_str() {
        "SPACE" | "ESPACE" => 0x20,
        "ENTER" | "RETURN" | "ENTREE" | "ENTRÉE" => 0x0d,
        "ESC" | "ESCAPE" | "ECHAP" | "ÉCHAP" => 0x1b,
        "TAB" => 0x09,
        "BACKSPACE" => 0x08,
        "SHIFT" | "MAJ" => 0x10,
        "CTRL" | "CONTROL" => 0x11,
        "ALT" => 0x12,
        "LSHIFT" => 0xa0,
        "RSHIFT" => 0xa1,
        "LCTRL" => 0xa2,
        "RCTRL" => 0xa3,
        "LALT" => 0xa4,
        "RALT" | "ALTGR" => 0xa5,
        "LEFT" | "GAUCHE" => 0x25,
        "UP" | "HAUT" => 0x26,
        "RIGHT" | "DROITE" => 0x27,
        "DOWN" | "BAS" => 0x28,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "END" | "FIN" => 0x23,
        "HOME" => 0x24,
        "INSERT" | "INSER" => 0x2d,
        "DELETE" | "SUPPR" => 0x2e,
        "NUMMULTIPLY" | "MULTIPLY" => 0x6a,
        "NUMADD" | "ADD" => 0x6b,
        "NUMSUBTRACT" | "SUBTRACT" => 0x6d,
        "NUMDECIMAL" | "DECIMAL" => 0x6e,
        "NUMDIVIDE" | "DIVIDE" => 0x6f,
        "MOUSELEFT" | "LBUTTON" => 0x01,
        "MOUSERIGHT" | "RBUTTON" => 0x02,
        "MOUSEMIDDLE" | "MBUTTON" => 0x04,
        "MOUSE4" | "XBUTTON1" => 0x05,
        "MOUSE5" | "XBUTTON2" => 0x06,
        "PAD_A" => 0xc3,
        "PAD_B" => 0xc4,
        "PAD_X" => 0xc5,
        "PAD_Y" => 0xc6,
        "PAD_RB" => 0xc7,
        "PAD_LB" => 0xc8,
        "PAD_LT" => PAD_LEFT_TRIGGER,
        "PAD_RT" => PAD_RIGHT_TRIGGER,
        "PAD_UP" => 0xcb,
        "PAD_DOWN" => 0xcc,
        "PAD_LEFT" => 0xcd,
        "PAD_RIGHT" => 0xce,
        "PAD_MENU" | "PAD_START" => 0xcf,
        "PAD_VIEW" | "PAD_BACK" => 0xd0,
        "PAD_LS" => 0xd1,
        "PAD_RS" => 0xd2,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_known_by_their_names() {
        assert_eq!(vk("a"), Some(b'A'));
        assert_eq!(vk("F9"), Some(0x78));
        assert_eq!(vk("end"), Some(0x23));
        assert_eq!(vk("fin"), Some(0x23));
        assert_eq!(vk("NUM5"), Some(0x65));
        assert_eq!(vk("pad_a"), Some(0xc3));
        assert_eq!(vk("PAD_RT"), Some(0xca));
        assert_eq!(vk("F25"), None);
        assert_eq!(vk("NOPE"), None);
    }

    #[test]
    fn a_block_applies_from_the_end_of_the_tick_and_lapses() {
        block(BLOCK_KEYBOARD);
        assert!(!blocked(BLOCK_KEYBOARD) || BLOCK.load(Ordering::Relaxed) != 0);
        end_tick();
        assert!(blocked(BLOCK_KEYBOARD));
        assert!(!blocked(BLOCK_PAD));
        // No tick for more than 500 ms: lifted.
        BLOCK_AT.store(now_ms().saturating_sub(BLOCK_LAPSE_MS + 1), Ordering::Relaxed);
        assert!(!blocked(BLOCK_KEYBOARD));
        // A tick with no request: lifted.
        end_tick();
        assert!(!blocked(BLOCK_KEYBOARD));
    }
}
