//! The game's natives: found in its code, called without crashing it.
//!
//! The game has no name table: every native's function (handler) starts
//! with `cmp dword [rcx+10h], 0` (the argument count) followed by a `js`
//! to a cold block that, for a negative count, writes the native's 64-bit
//! id with `mov r64, imm64`. Reading that id back from every function in
//! the exception table binds each native with no hard-coded address
//! (ViceHook's method; larp did the same). An id found twice is never
//! called.
//!
//! A call goes through `rh_call_guarded` (`guard.c`): a fault in the game
//! is caught, logged once per native, and the call returns an error
//! instead of killing the game.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::image;

/// The context a handler receives in rcx.
#[repr(C)]
pub struct Context {
    pub args: *mut u64,
    pub ret: *mut u64,
    /// The number of argument slots; when negative, the handler writes its id.
    pub argc: i32,
    pub retc: i32,
    /// What some handlers might read past the end: zeros.
    pub rest: [u64; 13],
}

pub type Handler = unsafe extern "C" fn(*mut Context);

unsafe extern "C" {
    fn rh_call_guarded(handler: Handler, context: *mut Context) -> u32;
}

/// The most argument slots.
pub const MAX_ARGS: usize = 32;

/// The handlers found: id -> address.
static HANDLERS: OnceLock<HashMap<u64, usize>> = OnceLock::new();
/// The ids found twice (never called).
static TWICE: OnceLock<HashSet<u64>> = OnceLock::new();
/// The natives a RhaiHook hook redirects: what our own calls use instead
/// (the original function).
static OVERRIDES: Mutex<Vec<(u64, usize)>> = Mutex::new(Vec::new());
/// The natives already logged as faulting.
static WARNED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// The last fault (0: the last call returned).
static LAST_FAULT: AtomicUsize = AtomicUsize::new(0);

/// What a call could not do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallError {
    /// No native with this id in this game.
    Missing,
    /// The id is carried by two functions.
    Ambiguous,
    /// Too many arguments.
    TooMany,
    /// The game faulted (its exception code).
    Fault(u32),
}

/// Reads the handlers of `image` (loaded at `base`): id -> relative
/// address, and the ids seen twice.
pub fn scan(image: &[u8]) -> (HashMap<u64, usize>, HashSet<u64>) {
    const EXCEPTION: usize = 3;
    let mut found: HashMap<u64, usize> = HashMap::new();
    let mut twice: HashSet<u64> = HashSet::new();
    let Some((dir, len)) = image::data_directory(image, EXCEPTION) else { return (found, twice) };
    let Some((_, t0, tlen)) = image::sections(image).into_iter().find(|s| s.0.starts_with(b".text\0")) else {
        return (found, twice);
    };
    let t1 = (t0 + tlen).min(image.len());
    for f in (dir..dir + len).step_by(12).take(len / 12) {
        let (Some(begin), Some(end)) = (image::u32_at(image, f), image::u32_at(image, f + 4)) else { break };
        let (begin, end) = (begin as usize, end as usize);
        if begin < t0 || end > t1 || end < begin + 0x10 {
            continue;
        }
        if let Some(id) = handler_id(image, begin, end, t0, t1) {
            if twice.contains(&id) {
                continue;
            }
            if found.insert(id, begin).is_some() {
                found.remove(&id);
                twice.insert(id);
            }
        }
    }
    (found, twice)
}

/// The id of the native whose handler spans `begin..end`, if it is one.
fn handler_id(image: &[u8], begin: usize, end: usize, t0: usize, t1: usize) -> Option<u64> {
    let f = &image[begin..end];
    let len = f.len().min(0x50);
    let o = (0..len.saturating_sub(3)).find(|&o| f[o..o + 4] == [0x83, 0x79, 0x10, 0x00])?;
    // The `js` that follows: short (78 rel8) or long (0F 88 rel32).
    let mut target = None;
    for k in o + 4..(o + 16).min(f.len().saturating_sub(5)) {
        if f[k] == 0x78 {
            target = Some((begin + k + 2) as isize + f[k + 1] as i8 as isize);
            break;
        }
        if f[k] == 0x0f && f[k + 1] == 0x88 {
            let rel = i32::from_le_bytes(f[k + 2..k + 6].try_into().ok()?);
            target = Some((begin + k + 6) as isize + rel as isize);
            break;
        }
    }
    let target = usize::try_from(target?).ok()?;
    if target < t0 || target + 24 > t1 {
        return None;
    }
    let cold = &image[target..target + 24];
    (0..14).find_map(|k| {
        ((cold[k] == 0x48 || cold[k] == 0x49) && (0xb8..=0xbf).contains(&cold[k + 1]))
            .then(|| u64::from_le_bytes(cold[k + 2..k + 10].try_into().unwrap_or_default()))
    })
}

/// Binds the natives of the image loaded at `base`; how many.
///
/// # Safety
/// `base` is the game's image, loaded, of `size` bytes.
pub unsafe fn bind(base: usize, size: usize) -> usize {
    // SAFETY: the caller's promise.
    let (found, twice) = scan(unsafe { image::bytes(base, size) });
    let count = found.len();
    let _ = HANDLERS.set(found.into_iter().map(|(id, rva)| (id, base + rva)).collect());
    let _ = TWICE.set(twice);
    count
}

/// How many ids are carried by two functions.
pub fn twice_count() -> usize {
    TWICE.get().map_or(0, HashSet::len)
}

/// The address of `id`'s handler in the game (before any hook).
pub fn handler(id: u64) -> Option<usize> {
    HANDLERS.get()?.get(&id).copied()
}

/// Whether the native `id` exists in this game.
pub fn exists(id: u64) -> bool {
    handler(id).is_some()
}

/// Our calls of `id` use `original` (the original function of a native
/// we hook).
pub fn set_override(id: u64, original: usize) {
    let mut o = OVERRIDES.lock().unwrap_or_else(|e| e.into_inner());
    o.retain(|e| e.0 != id);
    o.push((id, original));
}

/// What a call of `id` calls.
fn target(id: u64) -> Result<usize, CallError> {
    if let Some(&(_, a)) = OVERRIDES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|e| e.0 == id) {
        return Ok(a);
    }
    if TWICE.get().is_some_and(|t| t.contains(&id)) {
        return Err(CallError::Ambiguous);
    }
    handler(id).ok_or(CallError::Missing)
}

/// The last fault of a call (0: returned normally).
pub fn last_fault() -> u32 {
    LAST_FAULT.load(Ordering::Relaxed) as u32
}

/// Calls the handler `h` with `args`, guarded: the first four slots of
/// the result, or the fault's code.
///
/// # Safety
/// `h` is a native's handler (or a function with the same convention);
/// the thread is in a game script's context; the pointers passed in
/// `args` live until it returns.
pub unsafe fn call_handler(h: usize, args: &[u64]) -> Result<[u64; 4], u32> {
    let mut slots = [0u64; MAX_ARGS];
    let n = args.len().min(MAX_ARGS);
    slots[..n].copy_from_slice(&args[..n]);
    let mut ret = [0u64; 16];
    let mut ctx = Context { args: slots.as_mut_ptr(), ret: ret.as_mut_ptr(), argc: n as i32, retc: 4, rest: [0; 13] };
    // SAFETY: the caller's promise; `ctx` and its buffers live until it returns.
    let code = unsafe { rh_call_guarded(std::mem::transmute::<usize, Handler>(h), &mut ctx) };
    if code != 0 {
        return Err(code);
    }
    Ok([ret[0], ret[1], ret[2], ret[3]])
}

/// Calls the native `id`.
///
/// # Safety
/// Like [`call_handler`]: in a game script's context, the arguments'
/// pointers alive until it returns.
pub unsafe fn call(id: u64, args: &[u64]) -> Result<[u64; 4], CallError> {
    if args.len() > MAX_ARGS {
        return Err(CallError::TooMany);
    }
    let h = target(id)?;
    // SAFETY: the caller's promise.
    match unsafe { call_handler(h, args) } {
        Ok(r) => {
            LAST_FAULT.store(0, Ordering::Relaxed);
            Ok(r)
        }
        Err(code) => {
            LAST_FAULT.store(code as usize, Ordering::Relaxed);
            let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
            if !warned.contains(&id) {
                warned.push(id);
                drop(warned);
                crate::log!("native {id:#018x}: fault {code:#010x} in the game, call cancelled");
            }
            Err(CallError::Fault(code))
        }
    }
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

/// The natives RhaiHook names itself (checked on 1.0.2.1), on top of
/// `natives.tsv`.
pub const BUILT_IN: &[(&str, u64)] = &[
    ("PLAYER_PED_ID", 0x6471_F11F_F69D_8A77),
    ("GET_FRAME_COUNT", 0x030E_FF3E_8820_56A7),
    ("GET_ID_OF_THIS_THREAD", 0x9410_969F_AAAD_A3CB),
    ("SET_ENTITY_INVINCIBLE", 0x3BD9_0347_5A3C_78C9),
    ("CLEAR_PLAYER_WANTED_LEVEL", 0x6D73_8559_B1B4_6693),
    ("GET_PLAYER_WANTED_LEVEL", 0xF674_0262_543A_CD06),
    ("SET_MAX_WANTED_LEVEL", 0x11DC_91E6_D75B_42D3),
    ("GET_MAX_WANTED_LEVEL", 0x1D48_67B5_2FB3_052E),
    ("SET_PED_INFINITE_AMMO_CLIP", 0x4943_58BE_0455_E1F9),
    ("GET_VEHICLE_PED_IS_IN", 0xE5D1_5782_9F6B_52FE),
    ("SET_VEHICLE_FIXED", 0x562E_51A9_867E_ED7D),
    ("SET_VEHICLE_CAN_BE_VISIBLY_DAMAGED", 0x17EE_ABE3_B407_ECE5),
    ("SET_VEHICLE_TYRES_CAN_BURST", 0xCAEF_901A_142F_5B16),
    ("ADD_TO_CLOCK_TIME", 0x88FE_2CC9_5483_DAE3),
    ("GET_CLOCK_HOURS", 0x3D4E_6E66_37D3_0DF7),
    ("PAUSE_CLOCK", 0x6D40_C881_B2E5_A6F3),
    ("_RESTORE_PED_STAMINA", 0x7640_5DE0_98A9_7F2F),
    ("SET_PED_ARMOUR", 0x3447_39AA_F8F2_9535),
    ("SET_ENTITY_VISIBLE", 0x37B2_7ED0_E86B_4B03),
    ("SET_POLICE_IGNORE_PLAYER", 0x3CDC_5451_252F_7504),
    ("SET_EVERYONE_IGNORE_PLAYER", 0x76DA_47AD_CB9C_F589),
    ("SET_VEHICLE_ON_GROUND_PROPERLY", 0xFE1F_80AD_8D9C_CCDA),
    ("SET_VEHICLE_FORWARD_SPEED", 0x60ED_0918_0606_D50B),
    ("MODIFY_VEHICLE_TOP_SPEED", 0x8B35_3295_CA52_6C73),
    ("GET_ENTITY_SPEED", 0x5ACC_207E_0494_5AEF),
    ("GET_ENTITY_COORDS", 0x6C66_0BB2_5792_A0F9),
    ("SET_ENTITY_COORDS_NO_OFFSET", 0x53E2_5C7A_DC65_CCAE),
    ("FREEZE_ENTITY_POSITION", 0x2142_081B_5B71_B7FE),
    ("IS_WAYPOINT_ACTIVE", 0x3954_A11B_DFD4_E440),
    ("_GET_ACTIVE_WAYPOINT_COORDS", 0x3C08_78C4_D64C_F2F8),
    ("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", 0x9CE6_1954_D5D6_3565),
    ("SET_TIME_SCALE", 0xAF7A_B7A9_697D_509F),
    ("SET_WEATHER_TYPE", 0x01F6_A4A5_A6E8_B0E5),
    // Checked in the 1.0.2.1 handler dump (their names are carried by two
    // functions in natives.tsv).
    ("HAS_MODEL_LOADED", 0x622A_2E49_ED7C_4747),
    ("REQUEST_MODEL", 0x9DB9_03CF_05D7_01C5),
    ("SET_MODEL_AS_NO_LONGER_NEEDED", 0xD742_B065_B526_9106),
    ("CREATE_PED", 0x0565_F19B_4871_29C6),
    ("DELETE_PED", 0x066C_9A3A_33F1_0EBF),
    ("DOES_ENTITY_EXIST", 0xD1F0_E988_2BD4_2914),
    ("BLIP_ADD_FOR_RADIUS", 0x15C3_45EF_BC2E_D6F4),
    ("BLIP_ADD_FOR_COORDS", 0x0969_2FFD_AAB2_62AC),
    ("REMOVE_BLIP", 0xB855_5AB5_0D3C_3625),
    ("BLIP_ADD_MODIFIER", 0x40E9_21D0_99D2_C9B5),
    ("SET_BLIP_SCALE", 0x84D0_5DA8_2C78_BBE9),
];

/// Native names: each one's hash, and the names two hashes carry.
#[derive(Default)]
pub struct Names {
    by_name: HashMap<String, u64>,
    shared: HashSet<String>,
}

impl Names {
    fn add(&mut self, name: &str, hash: u64) {
        let name = name.trim().to_ascii_uppercase();
        if name.is_empty() {
            return;
        }
        match self.by_name.get(&name) {
            Some(&had) if had != hash => {
                self.shared.insert(name);
            }
            Some(_) => {}
            None => {
                self.by_name.insert(name, hash);
            }
        }
    }

    /// The names of a `natives.tsv` (columns: the hash, the namespace, the
    /// names separated by `|`...), then RhaiHook's own, which win.
    pub fn from_tsv(text: &str) -> Names {
        let mut names = Names::default();
        for line in text.lines().skip(1) {
            let mut cols = line.split('\t');
            let (Some(hash), _, Some(list)) = (cols.next(), cols.next(), cols.next()) else { continue };
            let Some(hash) = hash.trim().strip_prefix("0x").and_then(|h| u64::from_str_radix(h, 16).ok()) else { continue };
            for name in list.split('|') {
                names.add(name, hash);
            }
        }
        // RhaiHook's names, checked on the game, settle any ambiguity.
        for &(name, hash) in BUILT_IN {
            let upper = name.to_ascii_uppercase();
            names.shared.remove(&upper);
            names.shared.remove(upper.trim_start_matches('_'));
            names.by_name.insert(upper.trim_start_matches('_').to_owned(), hash);
            names.by_name.insert(upper, hash);
        }
        names
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    /// The hash of `name` (or of a `0x...`).
    pub fn resolve(&self, name: &str) -> Result<u64, String> {
        let t = name.trim();
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            return u64::from_str_radix(hex, 16).map_err(|_| format!("unreadable hash \"{t}\""));
        }
        let upper = t.to_ascii_uppercase();
        let alt = match upper.strip_prefix('_') {
            Some(rest) => rest.to_owned(),
            None => format!("_{upper}"),
        };
        for n in [&upper, &alt] {
            if self.shared.contains(n) {
                return Err(format!("the name \"{t}\" is carried by several functions: give its hash (0x...)"));
            }
            if let Some(&hash) = self.by_name.get(n) {
                return Ok(hash);
            }
        }
        Err(format!("unknown game function \"{t}\" (look its name up in natives.tsv)"))
    }
}

static NAMES: OnceLock<Names> = OnceLock::new();

/// Reads `natives.tsv` from `dir` (if it is there); how many names.
pub fn load_names(dir: &Path) -> usize {
    let file = dir.join("natives.tsv");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| {
        crate::log!("no {} ({e}): only RhaiHook's own names are known", file.display());
        String::new()
    });
    let names = Names::from_tsv(&text);
    let n = names.len();
    let _ = NAMES.set(names);
    n
}

/// The hash of the native `name` (a name, or `0x...`).
pub fn resolve(name: &str) -> Result<u64, String> {
    match NAMES.get() {
        Some(n) => n.resolve(name),
        None => Names::from_tsv("").resolve(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::tests::fake_image;

    /// Writes a handler at `at`: `cmp dword [rcx+10h],0 ; js cold`, and the
    /// cold block at `cold`: `mov rcx, id`.
    fn put_handler(img: &mut [u8], at: usize, cold: usize, id: u64, long_js: bool) {
        img[at..at + 4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
        if long_js {
            img[at + 4..at + 6].copy_from_slice(&[0x0f, 0x88]);
            let rel = cold as i64 - (at + 10) as i64;
            img[at + 6..at + 10].copy_from_slice(&(rel as i32).to_le_bytes());
        } else {
            img[at + 4] = 0x78;
            img[at + 5] = (cold as i64 - (at + 6) as i64) as i8 as u8;
        }
        img[cold..cold + 2].copy_from_slice(&[0x48, 0xb9]);
        img[cold + 2..cold + 10].copy_from_slice(&id.to_le_bytes());
    }

    /// Adds an exception table listing `funcs` (start, end).
    fn put_exceptions(img: &mut [u8], funcs: &[(u32, u32)]) {
        let dir = 0x600;
        for (i, &(b, e)) in funcs.iter().enumerate() {
            let at = dir + i * 12;
            img[at..at + 4].copy_from_slice(&b.to_le_bytes());
            img[at + 4..at + 8].copy_from_slice(&e.to_le_bytes());
        }
        let opt = 0x80 + 24;
        img[opt + 112 + 3 * 8..opt + 112 + 3 * 8 + 4].copy_from_slice(&(dir as u32).to_le_bytes());
        img[opt + 112 + 3 * 8 + 4..opt + 112 + 3 * 8 + 8].copy_from_slice(&((funcs.len() * 12) as u32).to_le_bytes());
    }

    #[test]
    fn handlers_are_bound_by_the_id_they_write() {
        let mut img = fake_image(0x3000, b"game_scarlett_master.pdb");
        put_handler(&mut img, 0x1000, 0x1020, 0x6471_F11F_F69D_8A77, false);
        put_handler(&mut img, 0x1100, 0x2000, 0x1111, true);
        // a function that is not a handler
        img[0x1200..0x1210].copy_from_slice(&[0x90; 16]);
        put_exceptions(&mut img, &[(0x1000, 0x1040), (0x1100, 0x1140), (0x1200, 0x1240)]);
        let (found, twice) = scan(&img);
        assert_eq!(found.get(&0x6471_F11F_F69D_8A77), Some(&0x1000));
        assert_eq!(found.get(&0x1111), Some(&0x1100));
        assert_eq!(found.len(), 2);
        assert!(twice.is_empty());
    }

    #[test]
    fn an_id_written_twice_is_never_bound() {
        let mut img = fake_image(0x3000, b"game_scarlett_master.pdb");
        put_handler(&mut img, 0x1000, 0x1020, 0x2222, false);
        put_handler(&mut img, 0x1100, 0x1120, 0x2222, false);
        put_handler(&mut img, 0x1200, 0x1220, 0x2222, false);
        put_exceptions(&mut img, &[(0x1000, 0x1040), (0x1100, 0x1140), (0x1200, 0x1240)]);
        let (found, twice) = scan(&img);
        assert!(found.is_empty());
        assert!(twice.contains(&0x2222));
    }

    #[test]
    fn names_resolve_and_shared_ones_are_refused() {
        let tsv = "hash\tns\tnames\n\
                   0x1\tPED\tCREATE_PED\n\
                   0x2\tPED\tCREATE_PED\n\
                   0x3\tMISC\tFOO | _BAR\n\
                   0x4\tMISC\tTWIN\n\
                   0x5\tMISC\tTWIN\n";
        let n = Names::from_tsv(tsv);
        assert_eq!(n.resolve("foo"), Ok(3));
        assert_eq!(n.resolve("BAR"), Ok(3));
        assert_eq!(n.resolve("_FOO"), Ok(3));
        assert!(n.resolve("TWIN").unwrap_err().contains("several"));
        // A name ambiguous in the file but checked by RhaiHook goes through.
        assert_eq!(n.resolve("CREATE_PED"), Ok(0x0565_F19B_4871_29C6));
        assert_eq!(n.resolve("0x10"), Ok(0x10));
        assert!(n.resolve("NOPE").is_err());
    }

    #[test]
    fn a_fault_in_the_game_is_caught() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        // mov rax, [0] ; ret
        let code: [u8; 9] = [0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0, 0xc3];
        // SAFETY: a page of ours, written then run.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            assert_eq!(call_handler(page as usize, &[]), Err(0xC000_0005));
            // a lone ret: returns.
            *page = 0xc3;
            assert_eq!(call_handler(page as usize, &[1, 2]), Ok([0; 4]));
        }
    }
}

/// On the real image (`RHAIHOOK_IMAGE`: the path of one of the game's
/// `larp-image-*.dll`): `cargo test -- --ignored`.
#[cfg(test)]
mod on_the_game {
    use super::*;

    #[test]
    #[ignore = "demande RHAIHOOK_IMAGE"]
    fn the_real_game_binds_the_built_in_natives() {
        use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW};
        let Ok(path) = std::env::var("RHAIHOOK_IMAGE") else { return };
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        // SAFETY: the image mapped read-only, no code run.
        let m = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_AS_IMAGE_RESOURCE) } as usize;
        assert_ne!(m, 0, "image not mapped");
        // The low bits mark a resource mapping.
        let base = m & !3;
        // SAFETY: the mapped headers.
        let size = crate::image::size_of_image(unsafe { crate::image::bytes(base, 0x1000) }).unwrap();
        // SAFETY: the mapped image of `size` bytes.
        let img = unsafe { crate::image::bytes(base, size) };
        assert!(crate::image::names_game_pdb(img));
        println!("build {:?}", crate::image::build_of(img));
        let (found, twice) = scan(img);
        println!("{} handlers, {} ids en double", found.len(), twice.len());
        let mut missing = Vec::new();
        for &(name, id) in BUILT_IN {
            match found.get(&id) {
                Some(rva) => println!("{name:40} {id:#018x} jeu+{rva:#x}"),
                None => missing.push((name, twice.contains(&id))),
            }
        }
        assert!(missing.is_empty(), "absentes (nom, en double) : {missing:?}");
        // The start of PLAYER_PED_ID can be relocated (the tick's hook).
        let rva = found[&crate::tick::PLAYER_PED_ID];
        let n = crate::hook::copy_len(&img[rva..rva + 32], base + rva).expect("recopie");
        println!("PLAYER_PED_ID: {n} bytes relocated, {:02x?}", &img[rva..rva + n]);
        // The game code that reads the weathers is where the trainer found it.
        assert!(crate::game::weather_ok(base), "weathers: different game code");
    }
}
