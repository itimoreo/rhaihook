//! The game's image: the module the layer (larp, VIctory, darner...) loaded
//! for `game_scarlett_master.exe`.
//!
//! From ViceHook: the layers load the game and its DLLs through the Windows
//! loader, each named `<layer>-image-<hash>.dll`; the game is by far the
//! largest. Since a layer may rename its images, the game is also recognised
//! by its content: its CodeView record names `game_scarlett_master.pdb`.
//! Only an image of 64 MB or more counts (before that, only the game's DLLs
//! are there).

use std::sync::atomic::{AtomicUsize, Ordering};

/// The known build: Xbox Series 1.0.2.1 (the timestamp of its PE header).
pub const KNOWN_BUILD: u32 = 1_794_606_036;
/// The names the layers give their images.
const PREFIXES: [&str; 3] = ["larp-image-", "victory-image-", "darner-image-"];
/// The name of the game's PDB.
const GAME_PDB: &[u8] = b"game_scarlett_master.pdb";
/// The size below which an image is not the game.
const MIN_SIZE: usize = 64 << 20;

static BASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);

/// The game found: its address, size, module name and build.
#[derive(Clone, Debug)]
pub struct Game {
    pub base: usize,
    pub size: usize,
    pub module: String,
    pub build: u32,
}

/// The address of the game's image (0: not found yet).
pub fn base() -> usize {
    BASE.load(Ordering::Acquire)
}

/// The size of the game's image (0: not found yet).
pub fn size() -> usize {
    SIZE.load(Ordering::Acquire)
}

/// Remembers the game found.
pub fn set(game: &Game) {
    SIZE.store(game.size, Ordering::Release);
    BASE.store(game.base, Ordering::Release);
}

/// The whole image, as bytes.
///
/// # Safety
/// `base` is a loaded image of `size` bytes, which stays loaded.
pub unsafe fn bytes(base: usize, size: usize) -> &'static [u8] {
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(base as *const u8, size) }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The NT header: its offset in the image.
fn nt_of(image: &[u8]) -> Option<usize> {
    if image.get(..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(image, 0x3c)? as usize;
    (image.get(nt..nt + 4)? == b"PE\0\0").then_some(nt)
}

/// The image's size from its header (`SizeOfImage`).
pub fn size_of_image(headers: &[u8]) -> Option<usize> {
    let nt = nt_of(headers)?;
    Some(u32_at(headers, nt + 24 + 56)? as usize)
}

/// The PE header's timestamp: the build.
pub fn build_of(image: &[u8]) -> Option<u32> {
    u32_at(image, nt_of(image)? + 8)
}

/// The image's data directory `index`: (relative address, size).
pub fn data_directory(image: &[u8], index: usize) -> Option<(usize, usize)> {
    let opt = nt_of(image)? + 24;
    if u16_at(image, opt)? != 0x20b {
        return None; // not a 64-bit image
    }
    let at = opt + 112 + index * 8;
    Some((u32_at(image, at)? as usize, u32_at(image, at + 4)? as usize))
}

/// The sections: (name, relative address, size in memory).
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

/// Whether the image's CodeView record (RSDS) names the game's PDB.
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

/// Whether a module of this name is a layer's image.
pub fn layer_named(module: &str) -> bool {
    let lower = module.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// Looks for the game among the loaded modules.
pub fn find() -> Option<Game> {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleBaseNameW};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut modules: Vec<HMODULE> = vec![std::ptr::null_mut(); 1024];
    let mut need = 0u32;
    // SAFETY: an array of the size given.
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
        // SAFETY: a buffer of the size given.
        let n = unsafe { K32GetModuleBaseNameW(GetCurrentProcess(), m, name.as_mut_ptr(), name.len() as u32) } as usize;
        if n == 0 {
            continue;
        }
        let name = String::from_utf16_lossy(&name[..n]);
        // SAFETY: a loaded module has at least its first page (its headers).
        let headers = unsafe { bytes(base, 0x1000) };
        let Some(size) = size_of_image(headers) else { continue };
        if size < MIN_SIZE || best.as_ref().is_some_and(|b| b.size >= size) {
            continue;
        }
        // SAFETY: a loaded module spans `SizeOfImage` bytes.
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

    /// A small 64-bit PE image: headers, a `.text` section, and a CodeView
    /// record naming `pdb`.
    pub(crate) fn fake_image(size: usize, pdb: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; size];
        b[..2].copy_from_slice(b"MZ");
        let nt = 0x80;
        b[0x3c..0x40].copy_from_slice(&(nt as u32).to_le_bytes());
        b[nt..nt + 4].copy_from_slice(b"PE\0\0");
        b[nt + 6..nt + 8].copy_from_slice(&1u16.to_le_bytes()); // one section
        b[nt + 8..nt + 12].copy_from_slice(&KNOWN_BUILD.to_le_bytes());
        let opt_size = 240u16;
        b[nt + 20..nt + 22].copy_from_slice(&opt_size.to_le_bytes());
        let opt = nt + 24;
        b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        b[opt + 56..opt + 60].copy_from_slice(&(size as u32).to_le_bytes());
        // the .text section: 0x1000..0x3000
        let s = opt + opt_size as usize;
        b[s..s + 5].copy_from_slice(b".text");
        b[s + 8..s + 12].copy_from_slice(&0x2000u32.to_le_bytes());
        b[s + 12..s + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        // the debug directory at 0x400, its RSDS record at 0x440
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
        game[0x3c] = 0xf0; // the NT header outside the image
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
