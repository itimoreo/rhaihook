//! L'argent liquide du joueur : les « porte-monnaie » du jeu (un par
//! protagoniste), trouvés en mémoire et modifiés en place.
//!
//! Un porte-monnaie est un enregistrement d'objet : une marque
//! (`RECORD_MARK`) alignée sur 8, sa classe (une adresse de l'image,
//! `RECORD_CLASS`) à +0x28, sa définition à +0x18 (dont la clé à +8 est
//! `CASH_DEF_KEY`) et le montant, un i32, à +0x40. Relevé sur 1.0.2.1.
//!
//! La recherche parcourt toute la mémoire inscriptible (quelques secondes) :
//! elle se fait dans un thread à part, au plus une fois toutes les 30 s, et
//! seulement quand un script demande l'argent.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::memory::{peek, peek_u64, read_span, writable_ranges, write};

const RECORD_MARK: u64 = 0x8000_0000_0000_0000;
const RECORD_CLASS: usize = 0x0639_68e0;
const CASH_DEF_KEY: u64 = 0x7bcd_5b6a_ed7f_9a66;
const RECORD_AMOUNT: u64 = 0x40;
const RESCAN_EVERY: Duration = Duration::from_secs(30);

/// Les adresses des montants trouvés, et quand la dernière recherche a commencé.
static WALLETS: Mutex<(Vec<u64>, Option<Instant>)> = Mutex::new((Vec::new(), None));
static SEARCHING: AtomicBool = AtomicBool::new(false);

fn is_cash_record(base: usize, record: u64) -> bool {
    peek_u64(record) == Some(RECORD_MARK)
        && peek_u64(record + 0x28) == Some((base + RECORD_CLASS) as u64)
        && peek_u64(record + 0x18).and_then(|def| peek_u64(def + 8)) == Some(CASH_DEF_KEY)
}

/// Chaque enregistrement (marque alignée, classe de l'image) que `keep` prend.
fn find_records(base: usize, keep: impl Fn(u64) -> bool) -> Vec<u64> {
    const CHUNK: usize = 4 << 20;
    let class = ((base + RECORD_CLASS) as u64).to_le_bytes();
    let mut buf = vec![0u8; CHUNK];
    // Le tampon de la recherche contient des copies : pas des enregistrements.
    let own = buf.as_ptr() as u64..buf.as_ptr() as u64 + CHUNK as u64;
    let mut found = Vec::new();
    for (start, size) in writable_ranges() {
        let mut at = start;
        while at < start + size {
            let len = ((start + size - at) as usize).min(CHUNK);
            if read_span(at, &mut buf[..len]) {
                let part = &buf[..len];
                for i in (0..len.saturating_sub(0x30)).step_by(8) {
                    if part[i..i + 8] == RECORD_MARK.to_le_bytes()
                        && part[i + 0x28..i + 0x30] == class
                        && !own.contains(&(at + i as u64))
                        && keep(at + i as u64)
                    {
                        found.push(at + i as u64);
                    }
                }
            }
            at += len as u64;
        }
    }
    found
}

/// Les porte-monnaie encore valides ; s'il n'y en a plus, une recherche
/// est lancée (au plus toutes les 30 s).
fn wallets(base: usize) -> Vec<u64> {
    let mut w = WALLETS.lock().unwrap_or_else(|e| e.into_inner());
    w.0.retain(|&at| is_cash_record(base, at - RECORD_AMOUNT));
    if w.0.is_empty() && w.1.is_none_or(|t| t.elapsed() >= RESCAN_EVERY) && !SEARCHING.swap(true, Ordering::AcqRel) {
        w.1 = Some(Instant::now());
        let _ = std::thread::Builder::new().name("rhaihook-argent".into()).spawn(move || {
            let started = Instant::now();
            let found: Vec<u64> =
                find_records(base, |r| is_cash_record(base, r)).into_iter().map(|r| r + RECORD_AMOUNT).collect();
            crate::log!("argent : {} porte-monnaie trouvés en {} ms", found.len(), started.elapsed().as_millis());
            WALLETS.lock().unwrap_or_else(|e| e.into_inner()).0 = found;
            SEARCHING.store(false, Ordering::Release);
        });
    }
    w.0.clone()
}

/// L'argent liquide (le plus rempli des porte-monnaie), s'ils sont trouvés.
pub fn cash(base: usize) -> Option<i64> {
    wallets(base).iter().filter_map(|&at| peek::<4>(at).map(|b| i64::from(i32::from_le_bytes(b)))).max()
}

/// Ajoute `amount` (ou retire, sous 0 ; jamais sous 0) à chaque
/// porte-monnaie ; faux s'ils ne sont pas encore trouvés.
pub fn give(base: usize, amount: i32) -> bool {
    let mut any = false;
    for at in wallets(base) {
        if !is_cash_record(base, at - RECORD_AMOUNT) {
            continue;
        }
        let Some(now) = peek::<4>(at).map(i32::from_le_bytes) else { continue };
        let next = now.max(0).saturating_add(amount).clamp(0, i32::MAX - 1);
        any |= write(at, &next.to_le_bytes());
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_records_are_known_by_their_definition() {
        let class = Box::new(0u64);
        let def = Box::new([0u64, CASH_DEF_KEY]);
        let base = (&*class as *const u64 as usize).wrapping_sub(RECORD_CLASS);
        let mut record = Box::new([0u64; 9]);
        record[0] = RECORD_MARK;
        record[3] = def.as_ptr() as u64;
        record[5] = base.wrapping_add(RECORD_CLASS) as u64;
        record[8] = 250;
        let at = record.as_ptr() as u64;
        assert!(is_cash_record(base, at));
        let found = find_records(base, |r| is_cash_record(base, r));
        assert!(found.contains(&at), "{found:x?}");
        // Une autre définition : pas de l'argent.
        let other = Box::new([0u64, 1]);
        record[3] = other.as_ptr() as u64;
        assert!(!is_cash_record(base, at));
    }
}
