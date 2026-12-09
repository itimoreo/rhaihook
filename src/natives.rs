//! Les natives du jeu : trouvées dans son code, appelées sans faire planter.
//!
//! Le jeu n'a pas de table de noms : chaque fonction (handler) d'une native
//! commence par `cmp dword [rcx+10h], 0` (le nombre d'arguments) suivi d'un
//! `js` vers un bloc froid qui, pour un nombre négatif, écrit l'identifiant
//! 64 bits de la native avec `mov r64, imm64`. En relisant cet identifiant
//! dans chaque fonction listée par la table des exceptions, chaque native
//! est liée sans aucune adresse écrite en dur (méthode de ViceHook ; larp
//! faisait de même). Un identifiant trouvé deux fois n'est jamais appelé.
//!
//! Un appel passe par `rh_call_guarded` (`guard.c`) : une faute dans le jeu
//! est rattrapée, notée une fois par native, et l'appel rend une erreur au
//! lieu de tuer le jeu.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::image;

/// Le contexte qu'un handler reçoit dans rcx.
#[repr(C)]
pub struct Context {
    pub args: *mut u64,
    pub ret: *mut u64,
    /// Le nombre de cases d'arguments ; négatif, le handler écrit son id.
    pub argc: i32,
    pub retc: i32,
    /// Ce que certains handlers pourraient lire au-delà : des zéros.
    pub rest: [u64; 13],
}

pub type Handler = unsafe extern "C" fn(*mut Context);

unsafe extern "C" {
    fn rh_call_guarded(handler: Handler, context: *mut Context) -> u32;
}

/// Les cases d'arguments au plus.
pub const MAX_ARGS: usize = 32;

/// Les handlers trouvés : id -> adresse.
static HANDLERS: OnceLock<HashMap<u64, usize>> = OnceLock::new();
/// Les ids trouvés deux fois (jamais appelés).
static TWICE: OnceLock<HashSet<u64>> = OnceLock::new();
/// Les natives qu'un crochet de RhaiHook détourne : ce que nos propres
/// appels prennent à la place (la fonction d'origine).
static OVERRIDES: Mutex<Vec<(u64, usize)>> = Mutex::new(Vec::new());
/// Les natives déjà signalées comme fautives.
static WARNED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// La dernière faute (0 : le dernier appel est revenu).
static LAST_FAULT: AtomicUsize = AtomicUsize::new(0);

/// Ce qu'un appel n'a pas pu faire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallError {
    /// Pas de native de cet id dans ce jeu.
    Missing,
    /// L'id est porté par deux fonctions.
    Ambiguous,
    /// Trop d'arguments.
    TooMany,
    /// Le jeu a fait une faute (son code d'exception).
    Fault(u32),
}

/// Lit les handlers de l'image `image` (chargée à `base`) : id -> adresse
/// relative, et les ids vus deux fois.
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

/// L'id de la native dont le handler est à `begin..end`, si c'en est un.
fn handler_id(image: &[u8], begin: usize, end: usize, t0: usize, t1: usize) -> Option<u64> {
    let f = &image[begin..end];
    let len = f.len().min(0x50);
    let o = (0..len.saturating_sub(3)).find(|&o| f[o..o + 4] == [0x83, 0x79, 0x10, 0x00])?;
    // Le `js` qui suit : court (78 rel8) ou long (0F 88 rel32).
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

/// Lie les natives de l'image chargée à `base` ; combien.
///
/// # Safety
/// `base` est l'image du jeu, chargée, de `size` octets.
pub unsafe fn bind(base: usize, size: usize) -> usize {
    // SAFETY: la promesse de l'appelant.
    let (found, twice) = scan(unsafe { image::bytes(base, size) });
    let count = found.len();
    let _ = HANDLERS.set(found.into_iter().map(|(id, rva)| (id, base + rva)).collect());
    let _ = TWICE.set(twice);
    count
}

/// Combien d'ids sont portés par deux fonctions.
pub fn twice_count() -> usize {
    TWICE.get().map_or(0, HashSet::len)
}

/// L'adresse du handler de `id` dans le jeu (avant tout crochet).
pub fn handler(id: u64) -> Option<usize> {
    HANDLERS.get()?.get(&id).copied()
}

/// Si la native `id` existe dans ce jeu.
pub fn exists(id: u64) -> bool {
    handler(id).is_some()
}

/// Nos appels de `id` prennent `original` (la fonction d'origine d'une
/// native que nous détournons).
pub fn set_override(id: u64, original: usize) {
    let mut o = OVERRIDES.lock().unwrap_or_else(|e| e.into_inner());
    o.retain(|e| e.0 != id);
    o.push((id, original));
}

/// Ce qu'un appel de `id` appelle.
fn target(id: u64) -> Result<usize, CallError> {
    if let Some(&(_, a)) = OVERRIDES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|e| e.0 == id) {
        return Ok(a);
    }
    if TWICE.get().is_some_and(|t| t.contains(&id)) {
        return Err(CallError::Ambiguous);
    }
    handler(id).ok_or(CallError::Missing)
}

/// La dernière faute d'un appel (0 : revenu normalement).
pub fn last_fault() -> u32 {
    LAST_FAULT.load(Ordering::Relaxed) as u32
}

/// Appelle le handler `h` avec `args`, protégé : les quatre premières cases
/// du résultat, ou le code de la faute.
///
/// # Safety
/// `h` est un handler de native (ou une fonction de même convention) ; le
/// thread est dans le contexte d'un script du jeu ; les pointeurs passés
/// dans `args` vivent jusqu'au retour.
pub unsafe fn call_handler(h: usize, args: &[u64]) -> Result<[u64; 4], u32> {
    let mut slots = [0u64; MAX_ARGS];
    let n = args.len().min(MAX_ARGS);
    slots[..n].copy_from_slice(&args[..n]);
    let mut ret = [0u64; 16];
    let mut ctx = Context { args: slots.as_mut_ptr(), ret: ret.as_mut_ptr(), argc: n as i32, retc: 4, rest: [0; 13] };
    // SAFETY: la promesse de l'appelant ; `ctx` et ses tampons vivent jusqu'au retour.
    let code = unsafe { rh_call_guarded(std::mem::transmute::<usize, Handler>(h), &mut ctx) };
    if code != 0 {
        return Err(code);
    }
    Ok([ret[0], ret[1], ret[2], ret[3]])
}

/// Appelle la native `id`.
///
/// # Safety
/// Comme [`call_handler`] : dans le contexte d'un script du jeu, les
/// pointeurs des arguments vivants jusqu'au retour.
pub unsafe fn call(id: u64, args: &[u64]) -> Result<[u64; 4], CallError> {
    if args.len() > MAX_ARGS {
        return Err(CallError::TooMany);
    }
    let h = target(id)?;
    // SAFETY: la promesse de l'appelant.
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
                crate::log!("native {id:#018x} : faute {code:#010x} dans le jeu, appel annulé");
            }
            Err(CallError::Fault(code))
        }
    }
}

// ---------------------------------------------------------------------------
// Les noms
// ---------------------------------------------------------------------------

/// Les natives que RhaiHook nomme lui-même (vérifiées sur 1.0.2.1), en plus
/// de `natives.tsv`.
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
    // Vérifiées dans le dump des handlers de 1.0.2.1 (leurs noms sont
    // portés par deux fonctions dans natives.tsv).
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

/// Les noms des natives : le hash de chacun, et les noms que deux hashes
/// portent.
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

    /// Les noms d'un `natives.tsv` (colonnes : le hash, l'espace de noms,
    /// les noms séparés par `|`...), puis ceux de RhaiHook, qui priment.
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
        // Les noms de RhaiHook, vérifiés sur le jeu, lèvent toute ambiguïté.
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

    /// Le hash de `name` (ou d'un `0x...`).
    pub fn resolve(&self, name: &str) -> Result<u64, String> {
        let t = name.trim();
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            return u64::from_str_radix(hex, 16).map_err(|_| format!("hash « {t} » illisible"));
        }
        let upper = t.to_ascii_uppercase();
        let alt = match upper.strip_prefix('_') {
            Some(rest) => rest.to_owned(),
            None => format!("_{upper}"),
        };
        for n in [&upper, &alt] {
            if self.shared.contains(n) {
                return Err(format!("le nom « {t} » est porté par plusieurs fonctions : donnez son hash (0x...)"));
            }
            if let Some(&hash) = self.by_name.get(n) {
                return Ok(hash);
            }
        }
        Err(format!("fonction du jeu « {t} » inconnue (cherchez son nom dans natives.tsv)"))
    }
}

static NAMES: OnceLock<Names> = OnceLock::new();

/// Lit `natives.tsv` dans `dir` (s'il y est) ; combien de noms.
pub fn load_names(dir: &Path) -> usize {
    let file = dir.join("natives.tsv");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| {
        crate::log!("pas de {} ({e}) : seuls les noms de RhaiHook sont connus", file.display());
        String::new()
    });
    let names = Names::from_tsv(&text);
    let n = names.len();
    let _ = NAMES.set(names);
    n
}

/// Le hash de la native `name` (un nom, ou `0x...`).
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

    /// Écrit un handler à `at` : `cmp dword [rcx+10h],0 ; js froid`, et le
    /// bloc froid à `cold` : `mov rcx, id`.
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

    /// Ajoute une table des exceptions listant `funcs` (début, fin).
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
        // une fonction qui n'est pas un handler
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
        assert!(n.resolve("TWIN").unwrap_err().contains("plusieurs"));
        // Un nom ambigu dans le fichier mais vérifié par RhaiHook passe.
        assert_eq!(n.resolve("CREATE_PED"), Ok(0x0565_F19B_4871_29C6));
        assert_eq!(n.resolve("0x10"), Ok(0x10));
        assert!(n.resolve("NOPE").is_err());
    }

    #[test]
    fn a_fault_in_the_game_is_caught() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        // mov rax, [0] ; ret
        let code: [u8; 9] = [0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0, 0xc3];
        // SAFETY: une page à nous, écrite puis exécutée.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            assert_eq!(call_handler(page as usize, &[]), Err(0xC000_0005));
            // ret seul : revient.
            *page = 0xc3;
            assert_eq!(call_handler(page as usize, &[1, 2]), Ok([0; 4]));
        }
    }
}

/// Sur la vraie image (`RHAIHOOK_IMAGE` : le chemin d'une
/// `larp-image-*.dll` du jeu) : `cargo test -- --ignored`.
#[cfg(test)]
mod on_the_game {
    use super::*;

    #[test]
    #[ignore = "demande RHAIHOOK_IMAGE"]
    fn the_real_game_binds_the_built_in_natives() {
        use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW};
        let Ok(path) = std::env::var("RHAIHOOK_IMAGE") else { return };
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        // SAFETY: l'image projetée en lecture seule, sans code exécuté.
        let m = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_AS_IMAGE_RESOURCE) } as usize;
        assert_ne!(m, 0, "image non projetée");
        // Les bits bas marquent une projection en ressource.
        let base = m & !3;
        // SAFETY: les en-têtes projetés.
        let size = crate::image::size_of_image(unsafe { crate::image::bytes(base, 0x1000) }).unwrap();
        // SAFETY: l'image projetée de `size` octets.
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
        // Le début de PLAYER_PED_ID se recopie (le crochet du tick).
        let rva = found[&crate::tick::PLAYER_PED_ID];
        let n = crate::hook::copy_len(&img[rva..rva + 32], base + rva).expect("recopie");
        println!("PLAYER_PED_ID : {n} octets recopiés, {:02x?}", &img[rva..rva + n]);
        // Le code du jeu qui lit les météos est là où le trainer l'a relevé.
        assert!(crate::game::weather_ok(base), "météos : code du jeu différent");
    }
}
