//! Hooks: a function redirected to one of ours, its original version still
//! callable (MinHook's job in ViceHook).
//!
//! The function's first instructions (at least 5 bytes) are copied to a
//! nearby slot (within ±2 GB) by iced-x86's encoder, which fixes relative
//! branches and RIP-relative accesses; they are followed by a jump to the
//! rest of the function: that is the "original". In place of those
//! instructions goes a `jmp rel32` to a relay (`jmp [rip+0]` to our
//! function) in the same slot.
//!
//! While patching, the process's other threads are frozen; a thread stopped
//! inside the replaced bytes is moved to the matching instruction of the
//! copy. Nothing is allocated while they are frozen (a frozen thread may
//! hold the heap lock).

use std::sync::Mutex;

use iced_x86::{BlockEncoder, BlockEncoderOptions, Decoder, DecoderOptions, FlowControl, Instruction, InstructionBlock};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_AMD64, FlushInstructionCache, GetThreadContext, SetThreadContext,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

/// A slot: relay, copy, jump back.
const SLOT: usize = 128;
const PAGE: usize = 0x1000;
/// `jmp [rip+0]` followed by the address: 14 bytes.
const ABS_JUMP: usize = 14;
/// The reach of a `jmp rel32`, with a margin.
const REACH: usize = 0x7FF0_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    /// An unreadable instruction, or the function ends before 5 bytes.
    Code(usize),
    /// The encoder could not relocate the instructions.
    Encode(String),
    /// No free page in reach.
    NoRoom,
    /// The function's page cannot be made writable.
    Protect,
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HookError::Code(at) => write!(f, "unreadable or too short code at {at:#x}"),
            HookError::Encode(e) => write!(f, "cannot relocate: {e}"),
            HookError::NoRoom => write!(f, "no free page in reach"),
            HookError::Protect => write!(f, "page not writable"),
        }
    }
}

/// The slot pages: (address, bytes used).
static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn abs_jump(to: u64) -> [u8; ABS_JUMP] {
    let mut j = [0u8; ABS_JUMP];
    j[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
    j[6..].copy_from_slice(&to.to_le_bytes());
    j
}

/// A free slot within reach of `near`.
fn slot_near(near: usize) -> Result<usize, HookError> {
    let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = pages.iter_mut().find(|(page, used)| page.abs_diff(near) < REACH && used + SLOT <= PAGE) {
        let at = p.0 + p.1;
        p.1 += SLOT;
        return Ok(at);
    }
    const GRANULE: usize = 0x1_0000;
    let start = near & !(GRANULE - 1);
    for step in 1..(REACH / GRANULE) {
        for at in [start.checked_sub(step * GRANULE), start.checked_add(step * GRANULE)].into_iter().flatten() {
            if at < GRANULE {
                continue;
            }
            // SAFETY: a reservation at a given address; null if it is taken.
            let page = unsafe { VirtualAlloc(at as *const _, PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
            if page != 0 {
                pages.push((page, SLOT));
                return Ok(page);
            }
        }
    }
    Err(HookError::NoRoom)
}

/// The instructions to copy: at least 5 bytes from `target`.
fn displaced(code: &[u8], target: usize) -> Result<(Vec<Instruction>, usize), HookError> {
    let mut decoder = Decoder::with_ip(64, code, target as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    let mut len = 0usize;
    while len < 5 {
        if !decoder.can_decode() {
            return Err(HookError::Code(target + len));
        }
        let i = decoder.decode();
        if i.is_invalid() {
            return Err(HookError::Code(target + len));
        }
        let ends = matches!(i.flow_control(), FlowControl::Return | FlowControl::Interrupt | FlowControl::Exception);
        len += i.len();
        out.push(i);
        if ends && len < 5 {
            return Err(HookError::Code(target));
        }
    }
    Ok((out, len))
}

/// How many bytes a hook at `target` (code: `code`) would copy, the
/// relocation tried at a nearby address.
pub fn copy_len(code: &[u8], target: usize) -> Result<usize, HookError> {
    let (instructions, len) = displaced(code, target)?;
    let block = InstructionBlock::new(&instructions, (target + 0x1000_0000) as u64);
    BlockEncoder::encode(64, block, BlockEncoderOptions::NONE).map_err(|e| HookError::Encode(e.to_string()))?;
    Ok(len)
}

/// The process's other threads, frozen.
struct Frozen {
    threads: Vec<HANDLE>,
}

impl Frozen {
    fn all() -> Frozen {
        let me = unsafe { GetCurrentThreadId() };
        let pid = unsafe { GetCurrentProcessId() };
        let mut ids = Vec::with_capacity(256);
        // SAFETY: a thread snapshot, walked then closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap != INVALID_HANDLE_VALUE {
                let mut e: THREADENTRY32 = std::mem::zeroed();
                e.dwSize = size_of::<THREADENTRY32>() as u32;
                if Thread32First(snap, &mut e) != 0 {
                    loop {
                        if e.th32OwnerProcessID == pid && e.th32ThreadID != me {
                            ids.push(e.th32ThreadID);
                        }
                        if Thread32Next(snap, &mut e) == 0 {
                            break;
                        }
                    }
                }
                CloseHandle(snap);
            }
        }
        // All allocation happens before the first thread is frozen.
        let mut threads = Vec::with_capacity(ids.len());
        for id in ids {
            let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_QUERY_INFORMATION;
            // SAFETY: a thread of our process; null if it has ended.
            let h = unsafe { OpenThread(access, 0, id) };
            if h.is_null() {
                continue;
            }
            // SAFETY: a handle opened above.
            if unsafe { SuspendThread(h) } == u32::MAX {
                unsafe { CloseHandle(h) };
                continue;
            }
            threads.push(h);
        }
        Frozen { threads }
    }

    /// Moves a thread stopped in `[from, from + len)` to the matching place
    /// in the copy (`map`: original offset -> address).
    fn move_out(&self, from: usize, len: usize, map: &[(usize, usize)]) {
        #[repr(C, align(16))]
        struct Aligned(CONTEXT);
        for &h in &self.threads {
            // SAFETY: an aligned context, filled by Windows for a frozen thread.
            unsafe {
                let mut c: Aligned = std::mem::zeroed();
                c.0.ContextFlags = CONTEXT_CONTROL_AMD64;
                if GetThreadContext(h, &mut c.0) == 0 {
                    continue;
                }
                let rip = c.0.Rip as usize;
                if rip >= from && rip < from + len {
                    if let Some(&(_, to)) = map.iter().find(|(off, _)| from + off == rip) {
                        c.0.Rip = to as u64;
                        SetThreadContext(h, &c.0);
                    }
                }
            }
        }
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        for &h in &self.threads {
            // SAFETY: handles frozen by `all`.
            unsafe {
                ResumeThread(h);
                CloseHandle(h);
            }
        }
    }
}

/// Redirects the function `target` to `detour`; returns the address of its
/// original version.
///
/// # Safety
/// `target` is the start of an executable function of at least 5 bytes
/// that no branch targets within its first 5 bytes; `detour` has the same
/// signature and lives as long as the process.
pub unsafe fn install(target: usize, detour: usize) -> Result<usize, HookError> {
    // SAFETY: loaded code, 32 bytes read at most (in the same function or
    // the code next to it, with no effect).
    let code = unsafe { std::slice::from_raw_parts(target as *const u8, 32) };
    let (instructions, len) = displaced(code, target)?;
    let slot = slot_near(target)?;
    let copy = slot + ABS_JUMP;
    let block = InstructionBlock::new(&instructions, copy as u64);
    let encoded = BlockEncoder::encode(64, block, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS)
        .map_err(|e| HookError::Encode(e.to_string()))?;
    let moved = &encoded.code_buffer;
    if ABS_JUMP + moved.len() + ABS_JUMP > SLOT {
        return Err(HookError::Encode(format!("{} bytes relocated, too many", moved.len())));
    }
    let mut slot_bytes = Vec::with_capacity(SLOT);
    slot_bytes.extend_from_slice(&abs_jump(detour as u64));
    slot_bytes.extend_from_slice(moved);
    slot_bytes.extend_from_slice(&abs_jump((target + len) as u64));
    // Where a thread stopped at the start of each copied instruction goes.
    let mut offset = 0usize;
    let map: Vec<(usize, usize)> = instructions
        .iter()
        .zip(&encoded.new_instruction_offsets)
        .map(|(i, &new)| {
            let entry = (offset, copy + new as usize);
            offset += i.len();
            entry
        })
        .collect();
    let mut patch = vec![0x90u8; len];
    patch[0] = 0xe9;
    let rel = slot as i64 - (target as i64 + 5);
    patch[1..5].copy_from_slice(&(rel as i32).to_le_bytes());

    // SAFETY: our slot, executable and writable.
    unsafe { std::ptr::copy_nonoverlapping(slot_bytes.as_ptr(), slot as *mut u8, slot_bytes.len()) };
    let frozen = Frozen::all();
    let mut old = 0u32;
    // SAFETY: the function's first bytes, made writable for the write,
    // the other threads frozen.
    unsafe {
        if VirtualProtect(target as *const _, len, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err(HookError::Protect);
        }
        frozen.move_out(target, len, &map);
        std::ptr::copy_nonoverlapping(patch.as_ptr(), target as *mut u8, len);
        VirtualProtect(target as *const _, len, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), target as *const _, len);
    }
    drop(frozen);
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// An executable page of ours, with `code` at its start.
    fn page_with(code: &[u8]) -> usize {
        // SAFETY: a page of ours.
        unsafe {
            let p = VirtualAlloc(std::ptr::null(), PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
            std::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
            p
        }
    }

    type Add = unsafe extern "C" fn(u32, u32) -> u32;
    static ADD_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn add_detour(a: u32, b: u32) -> u32 {
        // SAFETY: the original returned by `install`.
        let original: Add = unsafe { std::mem::transmute(ADD_ORIGINAL.load(Ordering::SeqCst)) };
        1000 + unsafe { original(a, b) }
    }

    #[test]
    fn a_hooked_function_reaches_the_detour_and_its_original_still_works() {
        // push rbx ; mov eax, ecx ; add eax, edx ; pop rbx ; ret
        let f = page_with(&[0x53, 0x89, 0xc8, 0x01, 0xd0, 0x5b, 0xc3]);
        // SAFETY: the code above, with the `Add` convention.
        unsafe {
            let add: Add = std::mem::transmute(f);
            assert_eq!(add(2, 3), 5);
            let original = install(f, add_detour as *const () as usize).expect("hook");
            ADD_ORIGINAL.store(original, Ordering::SeqCst);
            assert_eq!(add(2, 3), 1005);
            let original: Add = std::mem::transmute(original);
            assert_eq!(original(20, 3), 23);
        }
    }

    type Pick = unsafe extern "C" fn(u32) -> u32;
    static PICK_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn pick_detour(x: u32) -> u32 {
        // SAFETY: the original returned by `install`.
        let original: Pick = unsafe { std::mem::transmute(PICK_ORIGINAL.load(Ordering::SeqCst)) };
        100 + unsafe { original(x) }
    }

    #[test]
    fn a_relative_branch_in_the_copied_code_still_lands_where_it_did() {
        // test ecx,ecx ; jz +6 ; mov eax,1 ; ret ; mov eax,2 ; ret
        let f = page_with(&[0x85, 0xc9, 0x74, 0x06, 0xb8, 1, 0, 0, 0, 0xc3, 0xb8, 2, 0, 0, 0, 0xc3]);
        // SAFETY: the code above, with the `Pick` convention.
        unsafe {
            let pick: Pick = std::mem::transmute(f);
            assert_eq!((pick(0), pick(7)), (2, 1));
            let original = install(f, pick_detour as *const () as usize).expect("hook");
            PICK_ORIGINAL.store(original, Ordering::SeqCst);
            assert_eq!((pick(0), pick(7)), (102, 101));
            let original: Pick = std::mem::transmute(original);
            assert_eq!((original(0), original(7)), (2, 1));
        }
    }

    #[test]
    fn a_function_too_short_is_refused() {
        // ret, then padding
        let f = page_with(&[0xc3, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
        // SAFETY: a page of ours; the hook is refused before any write.
        assert!(matches!(unsafe { install(f, add_detour as *const () as usize) }, Err(HookError::Code(_))));
    }
}
