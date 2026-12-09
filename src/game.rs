//! Ce que les scripts ne peuvent pas lire par une native, lu dans la
//! mémoire du jeu (build 1.0.2.1 seulement, relevé dans le trainer de larp) :
//! la santé du joueur et la liste des météos. Chaque adresse est vérifiée
//! avant usage (le code du jeu qui y accède, ou la vraisemblance des
//! valeurs) ; ailleurs, rien n'est lu ni écrit.

use crate::memory::{peek, peek_u64, write};

/// Le `CPed*` du joueur local.
const LOCAL_PLAYER: usize = 0x0ab5_6e38;
/// La table des types d'entités de l'ECS, 0x238 octets par type, indexée
/// par les bits 17..22 du handle (la recherche du jeu à image+0x6db7b80).
const ENTITY_TYPES: usize = 0x0abb_f3b0;

/// La liste des météos du jeu : combien, un pointeur vers les entrées
/// (0x38 octets, le hash du nom d'abord), l'index de la météo actuelle.
const WEATHER_COUNT: usize = 0x0ab4_5e80;
const WEATHER_LIST: usize = 0x0ab4_5eb8;
const WEATHER_NOW: usize = 0x0ab4_6190;
const WEATHER_ENTRY: u64 = 0x38;
const WEATHER_MOST: u32 = 1024;
/// Le code du jeu qui lit ou écrit ces globales : son RVA, ses octets
/// avant un déplacement relatif à RIP, la globale visée.
const WEATHER_CODE: [(usize, &[u8], usize); 4] = [
    (0x03eb_0cf0, &[0x8B, 0x05], 0x0ab4_6194),
    (0x03eb_0cf6, &[0x48, 0x8B, 0x0D], WEATHER_LIST),
    (0x0237_1fa0, &[0x39, 0x0D], WEATHER_COUNT),
    (0x0237_1e9b, &[0x89, 0x3D], WEATHER_NOW),
];

/// L'image, si c'est la build connue.
pub fn known_base() -> Option<usize> {
    let base = crate::image::base();
    if base == 0 {
        return None;
    }
    // SAFETY: l'image trouvée au démarrage, ses en-têtes chargés.
    let build = crate::image::build_of(unsafe { crate::image::bytes(base, 0x1000) });
    (build == Some(crate::image::KNOWN_BUILD)).then_some(base)
}

/// Si l'instruction à `at` (RVA) est `opcode` suivi d'un déplacement
/// relatif à RIP vers `global`.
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

/// Les hashes des météos du jeu, dans son ordre (vide : liste introuvable).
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

/// L'index de la météo actuelle dans [`weathers`] (aucun si introuvable).
pub fn weather_now() -> Option<u32> {
    let base = known_base().filter(|&b| weather_ok(b))?;
    peek::<4>((base + WEATHER_NOW) as u64).map(u32::from_le_bytes)
}

/// Le bloc de santé du joueur : le getter de santé du jeu (image+0x62de50)
/// cherche le handle du ped dans l'ECS puis lit `[[composant+0x20]+0x68]` ;
/// la santé est à +0x40, son maximum à +0x3c. Chaque lecture est vérifiée.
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

/// La santé du joueur et son maximum, si le bloc est vraisemblable.
pub fn health() -> Option<(f32, f32)> {
    let block = health_block(known_base()?)?;
    let now = f32::from_le_bytes(peek::<4>(block + 0x40)?);
    let max = f32::from_le_bytes(peek::<4>(block + 0x3c)?);
    (max.is_finite() && (50.0..=100_000.0).contains(&max) && now.is_finite()).then_some((now, max))
}

/// La santé du joueur remise au maximum (pas s'il est mort : la mort du
/// jeu suit son cours) ; si c'est fait.
pub fn heal() -> bool {
    let Some(base) = known_base() else { return false };
    let Some(block) = health_block(base) else { return false };
    match health() {
        Some((now, max)) if now > 0.0 => now >= max || write(block + 0x40, &max.to_le_bytes()),
        _ => false,
    }
}
