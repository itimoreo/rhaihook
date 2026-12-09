//! L'image du jeu : le module que la couche (larp, VIctory, darner...) a
//! chargé pour `game_scarlett_master.exe`.
//!
//! Repris de ViceHook : les couches chargent le jeu et ses DLL par le
//! chargeur de Windows, chacune sous un nom `<couche>-image-<hash>.dll` ; le
//! jeu est de loin la plus grande. Comme une couche peut renommer ses images,
//! le jeu est aussi reconnu à son contenu : sa fiche CodeView nomme
//! `game_scarlett_master.pdb`. Seule une image d'au moins 64 Mo compte (avant,
//! seules les DLL du jeu sont là).

use std::sync::atomic::{AtomicUsize, Ordering};

/// La build connue : Xbox Series 1.0.2.1 (horodatage de son en-tête PE).
pub const KNOWN_BUILD: u32 = 1_794_606_036;
/// Les noms que les couches donnent à leurs images.
const PREFIXES: [&str; 3] = ["larp-image-", "victory-image-", "darner-image-"];
/// Le nom du PDB du jeu.
const GAME_PDB: &[u8] = b"game_scarlett_master.pdb";
/// La taille sous laquelle une image n'est pas le jeu.
const MIN_SIZE: usize = 64 << 20;

static BASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);

/// Le jeu trouvé : son adresse, sa taille, son nom de module, sa build.
#[derive(Clone, Debug)]
pub struct Game {
    pub base: usize,
    pub size: usize,
    pub module: String,
    pub build: u32,
}

/// L'adresse de l'image du jeu (0 : pas encore trouvée).
pub fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

/// La taille de l'image du jeu (0 : pas encore trouvée).
pub fn size() -> usize {
    SIZE.load(Ordering::Acquire)
}

/// Retient le jeu trouvé.
pub fn set(game: &Game) {
    SIZE.store(game.size, Ordering::Release);
    BASE.store(game.base, Ordering::Release);
}

/// L'image entière, en octets.
///
/// # Safety
/// `base` est une image chargée de `size` octets, qui le reste.
pub unsafe fn bytes(base: usize, size: usize) -> &'static [u8] {
    // SAFETY: la promesse de l'appelant.
    unsafe { std::slice::from_raw_parts(base as *const u8, size) }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// L'en-tête NT : son décalage dans l'image.
fn nt_of(image: &[u8]) -> Option<usize> {
    if image.get(..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(image, 0x3c)? as usize;
    (image.get(nt..nt + 4)? == b"PE\0\0").then_some(nt)
}

/// La taille de l'image d'après son en-tête (`SizeOfImage`).
pub fn size_of_image(headers: &[u8]) -> Option<usize> {
    let nt = nt_of(headers)?;
    Some(u32_at(headers, nt + 24 + 56)? as usize)
}

/// L'horodatage de l'en-tête PE : la build.
pub fn build_of(image: &[u8]) -> Option<u32> {
    u32_at(image, nt_of(image)? + 8)
}

/// Le répertoire de données `index` de l'image : (adresse relative, taille).
pub fn data_directory(image: &[u8], index: usize) -> Option<(usize, usize)> {
    let opt = nt_of(image)? + 24;
    if u16_at(image, opt)? != 0x20b {
        return None; // pas une image 64 bits
    }
    let at = opt + 112 + index * 8;
    Some((u32_at(image, at)? as usize, u32_at(image, at + 4)? as usize))
}

/// Les sections : (nom, adresse relative, taille en mémoire).
pub fn sections(image: &[u8]) -> Vec<([u8; 8], usize, usize)> {
    let Some(nt) = nt_of(image) else { return Vec::new() };
    let count = u16_at(image, nt + 6).unwrap_or(0) as usize;
    let opt_size = u16_at(image, nt + 20).unwrap_or(0) as usize;
    let first = nt + 24 + opt_size;
    (0..count)
        .filter_map(|i| {
            let s = first + i * 40;
            let name: [u8; 8] = image.get(s..s + 8)?.try_into().ok()?;
            Some((name, u32_at(image, s + 12)? as usize, u32_at(image, s + 8)? as usize))
        })
        .collect()
}

/// Si la fiche CodeView (RSDS) de l'image nomme le PDB du jeu.
pub fn names_game_pdb(image: &[u8]) -> bool {
    const DEBUG: usize = 6;
    const CODEVIEW: u32 = 2;
    let Some((dir, len)) = data_directory(image, DEBUG) else { return false };
    if dir == 0 || dir + len > image.len() {
        return false;
    }
    for entry in (dir..dir + len).step_by(28).take(len / 28) {
        let (Some(kind), Some(size), Some(rva)) = (u32_at(image, entry + 12), u32_at(image, entry + 16), u32_at(image, entry + 20))
        else {
            continue;
        };
        let (size, rva) = (size as usize, rva as usize);
        if kind != CODEVIEW || rva == 0 || size <= 24 || rva + size > image.len() || &image[rva..rva + 4] != b"RSDS" {
            continue;
        }
        let path = &image[rva + 24..rva + size];
        let path = &path[..path.iter().position(|&b| b == 0).unwrap_or(path.len())];
        if path.len() >= GAME_PDB.len() && path[path.len() - GAME_PDB.len()..].eq_ignore_ascii_case(GAME_PDB) {
            return true;
        }
    }
    false
}

/// Si un module de ce nom est une image de couche.
pub fn layer_named(module: &str) -> bool {
    let lower = module.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Cherche le jeu parmi les modules chargés.
pub fn find() -> Option<Game> {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleBaseNameW};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut modules: Vec<HMODULE> = vec![std::ptr::null_mut(); 1024];
    let mut need = 0u32;
    // SAFETY: un tableau de la taille annoncée.
    let ok = unsafe {
        K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), (modules.len() * size_of::<HMODULE>()) as u32, &mut need)
    };
    if ok == 0 {
        return None;
    }
    modules.truncate((need as usize / size_of::<HMODULE>()).min(1024));
    let mut best: Option<Game> = None;
    for m in modules {
        let base = m as usize;
        let mut name = [0u16; 260];
        // SAFETY: un tampon de la taille annoncée.
        let n = unsafe { K32GetModuleBaseNameW(GetCurrentProcess(), m, name.as_mut_ptr(), name.len() as u32) } as usize;
        if n == 0 {
            continue;
        }
        let name = String::from_utf16_lossy(&name[..n]);
        // SAFETY: un module chargé a au moins sa première page (ses en-têtes).
        let headers = unsafe { bytes(base, 0x1000) };
        let Some(size) = size_of_image(headers) else { continue };
        if size < MIN_SIZE || best.as_ref().is_some_and(|b| b.size >= size) {
            continue;
        }
        // SAFETY: un module chargé couvre `SizeOfImage` octets.
        let image = unsafe { bytes(base, size) };
        if !layer_named(&name) && !names_game_pdb(image) {
            continue;
        }
        best = Some(Game { base, size, module: name, build: build_of(image).unwrap_or(0) });
    }
    best
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Une petite image PE 64 bits : en-têtes, une section `.text`, et une
    /// fiche CodeView nommant `pdb`.
    pub(crate) fn fake_image(size: usize, pdb: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; size];
        b[..2].copy_from_slice(b"MZ");
        let nt = 0x80;
        b[0x3c..0x40].copy_from_slice(&(nt as u32).to_le_bytes());
        b[nt..nt + 4].copy_from_slice(b"PE\0\0");
        b[nt + 6..nt + 8].copy_from_slice(&1u16.to_le_bytes()); // une section
        b[nt + 8..nt + 12].copy_from_slice(&KNOWN_BUILD.to_le_bytes());
        let opt_size = 240u16;
        b[nt + 20..nt + 22].copy_from_slice(&opt_size.to_le_bytes());
        let opt = nt + 24;
        b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        b[opt + 56..opt + 60].copy_from_slice(&(size as u32).to_le_bytes());
        // la section .text : 0x1000..0x3000
        let s = opt + opt_size as usize;
        b[s..s + 5].copy_from_slice(b".text");
        b[s + 8..s + 12].copy_from_slice(&0x2000u32.to_le_bytes());
        b[s + 12..s + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        // le répertoire de débogage à 0x400, sa fiche RSDS à 0x440
        let dir = 0x400;
        b[opt + 112 + 6 * 8..opt + 112 + 6 * 8 + 4].copy_from_slice(&(dir as u32).to_le_bytes());
        b[opt + 112 + 6 * 8 + 4..opt + 112 + 6 * 8 + 8].copy_from_slice(&28u32.to_le_bytes());
        let rsds = 0x440;
        let len = 24 + pdb.len() + 1;
        b[dir + 12..dir + 16].copy_from_slice(&2u32.to_le_bytes());
        b[dir + 16..dir + 20].copy_from_slice(&(len as u32).to_le_bytes());
        b[dir + 20..dir + 24].copy_from_slice(&(rsds as u32).to_le_bytes());
        b[rsds..rsds + 4].copy_from_slice(b"RSDS");
        b[rsds + 24..rsds + 24 + pdb.len()].copy_from_slice(pdb);
        b
    }

    #[test]
    fn the_game_is_known_by_its_pdb() {
        let game = fake_image(0x3000, b"X:/americas/src/sub_story/game/Build/master/game_scarlett_master.pdb");
        assert!(names_game_pdb(&game));
        assert_eq!(build_of(&game), Some(KNOWN_BUILD));
        assert_eq!(size_of_image(&game), Some(0x3000));
        let other = fake_image(0x3000, b"C:/build/bink2w64.pdb");
        assert!(!names_game_pdb(&other));
    }

    #[test]
    fn a_broken_image_is_not_the_game() {
        let mut game = fake_image(0x3000, b"game_scarlett_master.pdb");
        game[0x3c] = 0xf0; // l'en-tête NT hors de l'image
        assert!(!names_game_pdb(&game));
        assert!(!names_game_pdb(&[0u8; 16]));
    }

    #[test]
    fn the_layers_images_are_known_by_name() {
        assert!(layer_named("larp-image-b99f876b74d4a77f.dll"));
        assert!(layer_named("VIctory-Image-0123.dll"));
        assert!(layer_named("darner-image-aa.dll"));
        assert!(!layer_named("larp.exe"));
    }

    #[test]
    fn the_text_section_is_listed() {
        let game = fake_image(0x3000, b"game_scarlett_master.pdb");
        let s = sections(&game);
        assert_eq!(s.len(), 1);
        assert_eq!(&s[0].0[..5], b".text");
        assert_eq!((s[0].1, s[0].2), (0x1000, 0x2000));
    }
}
