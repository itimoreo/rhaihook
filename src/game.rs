//! What scripts cannot get through a native, read from the game's memory
//! (build 1.0.2.1 only, taken from larp's trainer): the player's health and
//! the list of weathers. Every address is checked before use (the game code
//! that reaches it, or whether the values make sense); otherwise nothing is
//! read or written.

use crate::memory::{peek, peek_u64, write};

/// The local player's `CPed*`.
const LOCAL_PLAYER: usize = 0x0ab5_6e38;
/// The ECS entity type table, 0x238 bytes per type, indexed by bits 17..22
/// of the handle (the game's lookup at image+0x6db7b80).
const ENTITY_TYPES: usize = 0x0abb_f3b0;

/// The game's weather list: how many, a pointer to the entries (0x38 bytes,
/// the name's hash first), the index of the current weather.
const WEATHER_COUNT: usize = 0x0ab4_5e80;
const WEATHER_LIST: usize = 0x0ab4_5eb8;
const WEATHER_NOW: usize = 0x0ab4_6190;
const WEATHER_ENTRY: u64 = 0x38;
const WEATHER_MOST: u32 = 1024;
/// The game code that reads or writes these globals: its RVA, its bytes
/// before a RIP-relative displacement, the global it reaches.
const WEATHER_CODE: [(usize, &[u8], usize); 4] = [
    (0x03eb_0cf0, &[0x8B, 0x05], 0x0ab4_6194),
    (0x03eb_0cf6, &[0x48, 0x8B, 0x0D], WEATHER_LIST),
    (0x0237_1fa0, &[0x39, 0x0D], WEATHER_COUNT),
    (0x0237_1e9b, &[0x89, 0x3D], WEATHER_NOW),
];

/// The image, if it is the known build.
pub fn known_base() -> Option<usize> {
    let base = crate::image::base();
    if base == 0 {
        return None;
    }
    // SAFETY: the image found at start-up, its headers loaded.
    let build = crate::image::build_of(unsafe { crate::image::bytes(base, 0x1000) });
    (build == Some(crate::image::KNOWN_BUILD)).then_some(base)
}

/// Whether the instruction at `at` (RVA) is `opcode` followed by a
/// RIP-relative displacement to `global`.
fn reaches(base: usize, at: usize, opcode: &[u8], global: usize) -> bool {
    let Some(code) = peek::<8>((base + at) as u64) else { return false };
    let len = opcode.len();
    if !code.starts_with(opcode) {
        return false;
    }
    let disp = i32::from_le_bytes([code[len], code[len + 1], code[len + 2], code[len + 3]]);
    (at + len + 4) as i64 + i64::from(disp) == global as i64
}

pub(crate) fn weather_ok(base: usize) -> bool {
    WEATHER_CODE.iter().all(|&(at, opcode, global)| reaches(base, at, opcode, global))
}

/// The hashes of the game's weathers, in its order (empty: list not found).
pub fn weathers() -> Vec<u32> {
    let Some(base) = known_base().filter(|&b| weather_ok(b)) else { return Vec::new() };
    let Some(count) = peek::<4>((base + WEATHER_COUNT) as u64).map(u32::from_le_bytes).filter(|c| (1..=WEATHER_MOST).contains(c))
    else {
        return Vec::new();
    };
    let Some(list) = peek_u64((base + WEATHER_LIST) as u64).filter(|&l| l != 0) else { return Vec::new() };
    let mut entries = vec![0u8; count as usize * WEATHER_ENTRY as usize];
    if !crate::memory::read(list, &mut entries) {
        return Vec::new();
    }
    entries.chunks_exact(WEATHER_ENTRY as usize).map(|e| u32::from_le_bytes([e[0], e[1], e[2], e[3]])).collect()
}

/// The index of the current weather in [`weathers`] (none if not found).
pub fn weather_now() -> Option<u32> {
    let base = known_base().filter(|&b| weather_ok(b))?;
    peek::<4>((base + WEATHER_NOW) as u64).map(u32::from_le_bytes)
}

/// The player's health block: the game's health getter (image+0x62de50)
/// looks the ped's handle up in the ECS, then reads `[[component+0x20]+0x68]`;
/// health is at +0x40, its maximum at +0x3c. Every read is checked.
fn health_block(base: usize) -> Option<u64> {
    let ped = peek_u64((base + LOCAL_PLAYER) as u64).filter(|p| *p > 0x10000)?;
    let handle = u32::from_le_bytes(peek::<4>(ped + 0x9c)?);
    let entry = (base + ENTITY_TYPES) as u64 + u64::from((handle >> 17) & 0x1f) * 0x238;
    let stride = u64::from(u32::from_le_bytes(peek::<4>(entry + 0x14)?));
    let comp_id = u64::from(peek::<1>(entry + 0x4d)?[0]);
    if stride == 0 || comp_id == 0xff {
        return None;
    }
    let map = peek_u64(entry + 0x20)?;
    let slot = u16::from_le_bytes(peek::<2>(map + (u64::from(handle & 0x1_ffff) * stride + comp_id) * 2)?);
    if slot == 0xffff {
        return None;
    }
    let pools = peek_u64(entry + 0x30)?;
    let pool = peek_u64(pools + comp_id * 16)?;
    let size = peek_u64(pools + comp_id * 16 + 8)?;
    let comp = pool + u64::from(slot) * size;
    let first = peek_u64(comp + 0x20).filter(|p| *p > 0x10000)?;
    peek_u64(first + 0x68).filter(|p| *p > 0x10000)
}

/// The player's health and its maximum, if the block makes sense.
pub fn health() -> Option<(f32, f32)> {
    let block = health_block(known_base()?)?;
    let now = f32::from_le_bytes(peek::<4>(block + 0x40)?);
    let max = f32::from_le_bytes(peek::<4>(block + 0x3c)?);
    (max.is_finite() && (50.0..=100_000.0).contains(&max) && now.is_finite()).then_some((now, max))
}

/// Puts the player's health back to its maximum (not when dead: the
/// game's death runs its course); whether it was done.
pub fn heal() -> bool {
    let Some(base) = known_base() else { return false };
    let Some(block) = health_block(base) else { return false };
    match health() {
        Some((now, max)) if now > 0.0 => now >= max || write(block + 0x40, &max.to_le_bytes()),
        _ => false,
    }
}
