//! The process's memory, read and written without ever faulting: a page
//! that went away meanwhile gives an error, not a crash.

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};

/// The pseudo-handle of our process.
fn own() -> HANDLE {
    usize::MAX as HANDLE
}

/// Reads `out.len()` bytes at `at`; whether all were read.
pub fn read(at: u64, out: &mut [u8]) -> bool {
    let mut got = 0usize;
    // SAFETY: our process; a failed read is reported.
    let ok = unsafe { ReadProcessMemory(own(), at as *const _, out.as_mut_ptr().cast(), out.len(), &mut got) };
    ok != 0 && got == out.len()
}

/// Writes `bytes` at `at`; whether all were written.
pub fn write(at: u64, bytes: &[u8]) -> bool {
    let mut put = 0usize;
    // SAFETY: our process; a failed write is reported.
    let ok = unsafe { WriteProcessMemory(own(), at as *const _, bytes.as_ptr().cast(), bytes.len(), &mut put) };
    ok != 0 && put == bytes.len()
}

pub fn peek<const N: usize>(at: u64) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    read(at, &mut b).then_some(b)
}

pub fn peek_u64(at: u64) -> Option<u64> {
    peek::<8>(at).map(u64::from_le_bytes)
}

/// Reads a range: whole if possible, otherwise page by page (an unreadable
/// page stays zero). Whether anything was read.
pub fn read_span(at: u64, out: &mut [u8]) -> bool {
    if read(at, out) {
        return true;
    }
    const PAGE: u64 = 4096;
    let mut any = false;
    let mut here = at;
    let end = at + out.len() as u64;
    while here < end {
        let next = ((here / PAGE) + 1) * PAGE;
        let piece = &mut out[(here - at) as usize..(next.min(end) - at) as usize];
        if read(here, piece) {
            any = true;
        } else {
            piece.fill(0);
        }
        here = next;
    }
    any
}

/// The process's committed, writable, cached page ranges.
pub fn writable_ranges() -> Vec<(u64, u64)> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOCACHE,
        PAGE_READWRITE, PAGE_WRITECOMBINE, PAGE_WRITECOPY, VirtualQuery,
    };
    let mut out = Vec::new();
    let mut cur = 0x1_0000u64;
    while cur < 0x7fff_ffff_0000 {
        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        // SAFETY: a query about our own address space.
        let got = unsafe { VirtualQuery(cur as *const _, info.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 {
            break;
        }
        // SAFETY: filled in by `VirtualQuery`.
        let info = unsafe { info.assume_init() };
        let (start, size) = (info.BaseAddress as u64, info.RegionSize as u64);
        let writable = info.Protect & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY) != 0;
        let odd = info.Protect & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE) != 0;
        if info.State == MEM_COMMIT && writable && !odd {
            out.push((start, size));
        }
        cur = start.saturating_add(size).max(cur + 0x1000);
    }
    out
}

/// The text at `at` (UTF-8, ending in a 0, at most `max` bytes), read
/// without faulting.
pub fn read_text(at: u64, max: usize) -> String {
    let mut out = Vec::new();
    if at == 0 {
        return String::new();
    }
    let mut here = at;
    while out.len() < max {
        // Up to the end of the page: a read never spills onto a missing
        // page.
        let room = (0x1000 - (here & 0xfff)) as usize;
        let mut chunk = vec![0u8; room.min(max - out.len())];
        if !read(here, &mut chunk) {
            break;
        }
        if let Some(end) = chunk.iter().position(|&b| b == 0) {
            out.extend_from_slice(&chunk[..end]);
            return String::from_utf8_lossy(&out).into_owned();
        }
        here += chunk.len() as u64;
        out.extend_from_slice(&chunk);
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_never_fault() {
        let mut b = [0u8; 8];
        assert!(!read(0x10, &mut b));
        assert!(!write(0x10, &b));
        let v = Box::new(0x1122_3344_5566_7788u64);
        let at = &*v as *const u64 as u64;
        assert_eq!(peek_u64(at), Some(0x1122_3344_5566_7788));
    }

    #[test]
    fn a_text_is_read_to_its_end() {
        let t = std::ffi::CString::new("Hello world").unwrap();
        assert_eq!(read_text(t.as_ptr() as u64, 1024), "Hello world");
        assert_eq!(read_text(t.as_ptr() as u64, 5), "Hello");
        assert_eq!(read_text(0, 1024), "");
    }
}
