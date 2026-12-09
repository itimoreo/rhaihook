//! Les crochets : une fonction détournée vers une des nôtres, sa version
//! d'origine toujours appelable (le rôle de MinHook dans ViceHook).
//!
//! Les premières instructions de la fonction (au moins 5 octets) sont
//! recopiées dans un emplacement proche (à ±2 Go) par l'encodeur d'iced-x86,
//! qui corrige les sauts relatifs et les accès relatifs à RIP ; elles sont
//! suivies d'un saut vers la suite de la fonction : c'est l'« origine ». À la
//! place de ces instructions, un `jmp rel32` vers un relais (`jmp [rip+0]`
//! vers notre fonction) dans le même emplacement.
//!
//! Pendant l'écriture, les autres threads du processus sont gelés ; un
//! thread arrêté au milieu des octets remplacés est déplacé à l'instruction
//! correspondante de la copie. Rien n'est alloué pendant le gel (un thread
//! gelé peut tenir le verrou du tas).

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

/// Un emplacement : relais, copie, saut de retour.
const SLOT: usize = 128;
const PAGE: usize = 0x1000;
/// `jmp [rip+0]` suivi de l'adresse : 14 octets.
const ABS_JUMP: usize = 14;
/// La portée d'un `jmp rel32`, avec de la marge.
const REACH: usize = 0x7FF0_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    /// Une instruction illisible, ou la fonction finit avant 5 octets.
    Code(usize),
    /// L'encodeur n'a pas pu recopier les instructions.
    Encode(String),
    /// Pas de page libre à portée.
    NoRoom,
    /// La page de la fonction ne devient pas inscriptible.
    Protect,
}

impl std::fmt::Display for HookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HookError::Code(at) => write!(f, "code illisible ou trop court à {at:#x}"),
            HookError::Encode(e) => write!(f, "recopie impossible : {e}"),
            HookError::NoRoom => write!(f, "pas de page libre à portée"),
            HookError::Protect => write!(f, "page non inscriptible"),
        }
    }
}

/// Les pages d'emplacements : (adresse, octets pris).
static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn abs_jump(to: u64) -> [u8; ABS_JUMP] {
    let mut j = [0u8; ABS_JUMP];
    j[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
    j[6..].copy_from_slice(&to.to_le_bytes());
    j
}

/// Un emplacement libre à portée de `near`.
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
            // SAFETY: une réservation à une adresse donnée ; nulle si elle est prise.
            let page = unsafe { VirtualAlloc(at as *const _, PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
            if page != 0 {
                pages.push((page, SLOT));
                return Ok(page);
            }
        }
    }
    Err(HookError::NoRoom)
}

/// Les instructions à recopier : au moins 5 octets depuis `target`.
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

/// Combien d'octets un crochet à `target` (code : `code`) recopierait, la
/// recopie essayée à une adresse voisine.
pub fn copy_len(code: &[u8], target: usize) -> Result<usize, HookError> {
    let (instructions, len) = displaced(code, target)?;
    let block = InstructionBlock::new(&instructions, (target + 0x1000_0000) as u64);
    BlockEncoder::encode(64, block, BlockEncoderOptions::NONE).map_err(|e| HookError::Encode(e.to_string()))?;
    Ok(len)
}

/// Les autres threads du processus, gelés.
struct Frozen {
    threads: Vec<HANDLE>,
}

impl Frozen {
    fn all() -> Frozen {
        let me = unsafe { GetCurrentThreadId() };
        let pid = unsafe { GetCurrentProcessId() };
        let mut ids = Vec::with_capacity(256);
        // SAFETY: un instantané des threads, parcouru puis fermé.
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
        // Toute l'allocation est faite avant le premier gel.
        let mut threads = Vec::with_capacity(ids.len());
        for id in ids {
            let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_QUERY_INFORMATION;
            // SAFETY: un thread de notre processus ; nul s'il est fini.
            let h = unsafe { OpenThread(access, 0, id) };
            if h.is_null() {
                continue;
            }
            // SAFETY: un handle ouvert ci-dessus.
            if unsafe { SuspendThread(h) } == u32::MAX {
                unsafe { CloseHandle(h) };
                continue;
            }
            threads.push(h);
        }
        Frozen { threads }
    }

    /// Déplace un thread arrêté dans `[from, from + len)` à l'endroit
    /// correspondant de la copie (`map` : décalage d'origine -> adresse).
    fn move_out(&self, from: usize, len: usize, map: &[(usize, usize)]) {
        #[repr(C, align(16))]
        struct Aligned(CONTEXT);
        for &h in &self.threads {
            // SAFETY: un contexte aligné, rempli par Windows pour un thread gelé.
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
            // SAFETY: des handles gelés par `all`.
            unsafe {
                ResumeThread(h);
                CloseHandle(h);
            }
        }
    }
}

/// Détourne la fonction `target` vers `detour` ; l'adresse de sa version
/// d'origine.
///
/// # Safety
/// `target` est le début d'une fonction exécutable d'au moins 5 octets
/// qu'aucun saut ne vise dans ses 5 premiers octets ; `detour` a la même
/// signature et vit aussi longtemps que le processus.
pub unsafe fn install(target: usize, detour: usize) -> Result<usize, HookError> {
    // SAFETY: du code chargé, lu sur 32 octets au plus (dans la même fonction
    // ou du code voisin, sans effet).
    let code = unsafe { std::slice::from_raw_parts(target as *const u8, 32) };
    let (instructions, len) = displaced(code, target)?;
    let slot = slot_near(target)?;
    let copy = slot + ABS_JUMP;
    let block = InstructionBlock::new(&instructions, copy as u64);
    let encoded = BlockEncoder::encode(64, block, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS)
        .map_err(|e| HookError::Encode(e.to_string()))?;
    let moved = &encoded.code_buffer;
    if ABS_JUMP + moved.len() + ABS_JUMP > SLOT {
        return Err(HookError::Encode(format!("{} octets recopiés, trop", moved.len())));
    }
    let mut slot_bytes = Vec::with_capacity(SLOT);
    slot_bytes.extend_from_slice(&abs_jump(detour as u64));
    slot_bytes.extend_from_slice(moved);
    slot_bytes.extend_from_slice(&abs_jump((target + len) as u64));
    // Où va un thread arrêté au début de chaque instruction recopiée.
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

    // SAFETY: notre emplacement, exécutable et inscriptible.
    unsafe { std::ptr::copy_nonoverlapping(slot_bytes.as_ptr(), slot as *mut u8, slot_bytes.len()) };
    let frozen = Frozen::all();
    let mut old = 0u32;
    // SAFETY: les premiers octets de la fonction, rendus inscriptibles le
    // temps de l'écriture, les autres threads gelés.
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

    /// Une page exécutable à nous, avec `code` au début.
    fn page_with(code: &[u8]) -> usize {
        // SAFETY: une page à nous.
        unsafe {
            let p = VirtualAlloc(std::ptr::null(), PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
            std::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
            p
        }
    }

    type Add = unsafe extern "C" fn(u32, u32) -> u32;
    static ADD_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn add_detour(a: u32, b: u32) -> u32 {
        // SAFETY: l'origine rendue par `install`.
        let original: Add = unsafe { std::mem::transmute(ADD_ORIGINAL.load(Ordering::SeqCst)) };
        1000 + unsafe { original(a, b) }
    }

    #[test]
    fn a_hooked_function_reaches_the_detour_and_its_original_still_works() {
        // push rbx ; mov eax, ecx ; add eax, edx ; pop rbx ; ret
        let f = page_with(&[0x53, 0x89, 0xc8, 0x01, 0xd0, 0x5b, 0xc3]);
        // SAFETY: le code ci-dessus, de la convention `Add`.
        unsafe {
            let add: Add = std::mem::transmute(f);
            assert_eq!(add(2, 3), 5);
            let original = install(f, add_detour as *const () as usize).expect("crochet");
            ADD_ORIGINAL.store(original, Ordering::SeqCst);
            assert_eq!(add(2, 3), 1005);
            let original: Add = std::mem::transmute(original);
            assert_eq!(original(20, 3), 23);
        }
    }

    type Pick = unsafe extern "C" fn(u32) -> u32;
    static PICK_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn pick_detour(x: u32) -> u32 {
        // SAFETY: l'origine rendue par `install`.
        let original: Pick = unsafe { std::mem::transmute(PICK_ORIGINAL.load(Ordering::SeqCst)) };
        100 + unsafe { original(x) }
    }

    #[test]
    fn a_relative_branch_in_the_copied_code_still_lands_where_it_did() {
        // test ecx,ecx ; jz +6 ; mov eax,1 ; ret ; mov eax,2 ; ret
        let f = page_with(&[0x85, 0xc9, 0x74, 0x06, 0xb8, 1, 0, 0, 0, 0xc3, 0xb8, 2, 0, 0, 0, 0xc3]);
        // SAFETY: le code ci-dessus, de la convention `Pick`.
        unsafe {
            let pick: Pick = std::mem::transmute(f);
            assert_eq!((pick(0), pick(7)), (2, 1));
            let original = install(f, pick_detour as *const () as usize).expect("crochet");
            PICK_ORIGINAL.store(original, Ordering::SeqCst);
            assert_eq!((pick(0), pick(7)), (102, 101));
            let original: Pick = std::mem::transmute(original);
            assert_eq!((original(0), original(7)), (2, 1));
        }
    }

    #[test]
    fn a_function_too_short_is_refused() {
        // ret, puis du remplissage
        let f = page_with(&[0xc3, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
        // SAFETY: une page à nous ; le crochet est refusé avant toute écriture.
        assert!(matches!(unsafe { install(f, add_detour as *const () as usize) }, Err(HookError::Code(_))));
    }
}
