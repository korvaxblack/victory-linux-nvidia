//! The context key (§2.4): what identifies "the same allocation" across runs of one build. A short chain of the
//! title's return offsets at an entry point, hashed with the entry point's number.
//!
//! A chain names an allocation call. Where that cannot tell uses apart (a resource the layer makes itself, with
//! no call of the title's on the stack; one call site that asks for different kinds of memory), the key is made
//! from what the area is: [`crate::attribution`].
//!
//! The hashing is a pure function of the entry and the offsets ([`key_of`]), and so is the choice of which
//! return addresses make the chain ([`chain_of`]); only the capture itself is the system's
//! (`RtlCaptureStackBackTrace`, Windows only).

use crate::{ContextKey, Entry};

/// The longest chain kept.
pub const MAX_DEPTH: usize = 6;
/// The return addresses captured at most.
pub const CAPTURED: usize = 16;
/// What every key's hash begins with.
const DOMAIN: &[u8] = b"victory-re ctx 1";

/// The key of `offsets` (innermost first, at most [`MAX_DEPTH`]) at `entry`: the first 8 bytes, little-endian,
/// of BLAKE3 over the domain, the entry as `u16`, the count as `u8` and the offsets as `u32`, all little-endian.
/// No offsets (no title frame, a call from a system thread): key 0.
pub fn key_of(entry: Entry, offsets: &[u32]) -> ContextKey {
    let offsets = &offsets[..offsets.len().min(MAX_DEPTH)];
    if offsets.is_empty() {
        return ContextKey(0);
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN);
    hasher.update(&(entry as u16).to_le_bytes());
    hasher.update(&[offsets.len() as u8]);
    for offset in offsets {
        hasher.update(&offset.to_le_bytes());
    }
    let hash = hasher.finalize();
    ContextKey(u64::from_le_bytes(
        hash.as_bytes()[..8].try_into().expect("8 bytes"),
    ))
}

/// The chain of title offsets in `addresses` (return addresses, innermost first): those inside the title's image
/// (`title`: base and size), each minus the base. It stops at `depth` (1 to 6), or at the first address in
/// neither the title's image nor ours (`ours`: base and size) once a title frame was kept. Frames of ours and
/// of the system before the first title frame are passed over.
pub fn chain_of(
    addresses: &[u64],
    title: (u64, u32),
    ours: (u64, u64),
    depth: usize,
) -> ([u32; 6], u8) {
    let depth = depth.clamp(1, MAX_DEPTH);
    let within = |a: u64, base: u64, size: u64| size != 0 && a >= base && a - base < size;
    let (mut chain, mut n) = ([0u32; 6], 0usize);
    for &address in addresses {
        if within(address, title.0, u64::from(title.1)) {
            chain[n] = (address - title.0) as u32;
            n += 1;
            if n == depth {
                break;
            }
        } else if n > 0 && !within(address, ours.0, ours.1) {
            break;
        }
    }
    (chain, n as u8)
}

/// `VICTORY_RE_CHAIN_DEPTH`'s meaning: 1 to 6, 6 when unset or not a number in that range.
pub fn depth_of(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|d| (1..=MAX_DEPTH).contains(d))
        .unwrap_or(MAX_DEPTH)
}

/// The run's chain depth (`VICTORY_RE_CHAIN_DEPTH`), read once.
pub fn depth() -> usize {
    static DEPTH: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *DEPTH.get_or_init(|| depth_of(std::env::var("VICTORY_RE_CHAIN_DEPTH").ok().as_deref()))
}

/// A thread's last eight captures and their keys, so a repeated call site is not hashed again.
#[derive(Clone, Copy)]
pub struct Memo {
    entries: [(u16, u8, [u64; CAPTURED], (ContextKey, [u32; 6], u8)); 8],
    next: usize,
}

impl Default for Memo {
    fn default() -> Self {
        Memo {
            entries: [(0, 0, [0; CAPTURED], (ContextKey(0), [0; 6], 0)); 8],
            next: 0,
        }
    }
}

impl Memo {
    /// The key of `frames` at `entry`: remembered, or made by `make` and remembered in place of the oldest.
    pub fn get(
        &mut self,
        entry: Entry,
        frames: &[u64],
        make: impl FnOnce() -> (ContextKey, [u32; 6], u8),
    ) -> (ContextKey, [u32; 6], u8) {
        let n = frames.len().min(CAPTURED);
        let mut raw = [0u64; CAPTURED];
        raw[..n].copy_from_slice(&frames[..n]);
        // (An entry is never 0, so an empty slot matches nothing.)
        if let Some(hit) = self
            .entries
            .iter()
            .find(|e| e.0 == entry as u16 && usize::from(e.1) == n && e.2 == raw)
        {
            return hit.3;
        }
        let made = make();
        self.entries[self.next] = (entry as u16, n as u8, raw, made);
        self.next = (self.next + 1) % self.entries.len();
        made
    }
}

/// The key, chain and chain length of `frames` (return addresses, innermost first) at `entry`, through `memo`.
pub fn key_of_frames(
    memo: &mut Memo,
    entry: Entry,
    frames: &[u64],
    title: (u64, u32),
    ours: (u64, u64),
    depth: usize,
) -> (ContextKey, [u32; 6], u8) {
    memo.get(entry, frames, || {
        let (chain, n) = chain_of(frames, title, ours, depth);
        (key_of(entry, &chain[..usize::from(n)]), chain, n)
    })
}

#[cfg(windows)]
mod sys {
    use core::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn RtlCaptureStackBackTrace(
            skip: u32,
            count: u32,
            trace: *mut *mut c_void,
            hash: *mut u32,
        ) -> u16;
        pub fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
    }

    /// Our own image's base and size, from its headers.
    pub fn our_image() -> (u64, u64) {
        static OURS: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
        *OURS.get_or_init(|| {
            // SAFETY: a null name asks for the process's own image, which stays mapped; its DOS header's field
            // at 0x3C is the offset of the PE header, whose optional header (24 bytes in) has SizeOfImage at 56.
            unsafe {
                let base = GetModuleHandleW(core::ptr::null()) as *const u8;
                if base.is_null() {
                    return (0, 0);
                }
                let pe = base.add(0x3C).cast::<u32>().read_unaligned() as usize;
                let size = base.add(pe + 24 + 56).cast::<u32>().read_unaligned();
                (base as u64, u64::from(size))
            }
        })
    }

    /// Whether the process runs under Wine (its `ntdll` says which version).
    pub fn under_wine() -> bool {
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        // SAFETY: both names are NUL-terminated and outlive the calls; ntdll is always loaded.
        unsafe {
            let ntdll = GetModuleHandleW(name.as_ptr());
            !ntdll.is_null()
                && !GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_null()
        }
    }
}

/// Whether the process runs under Wine (never, off Windows).
pub fn under_wine() -> bool {
    #[cfg(windows)]
    {
        sys::under_wine()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The context key of the current call at `entry`: see [`crate::context_key`].
#[cfg(windows)]
#[inline(never)]
pub fn capture(entry: Entry, skip: u32) -> (ContextKey, [u32; 6], u8) {
    use std::cell::RefCell;
    thread_local! {
        static MEMO: RefCell<Memo> = RefCell::new(Memo::default());
    }
    let title = crate::image();
    if title.1 == 0 {
        return (ContextKey(0), [0; 6], 0);
    }
    let mut trace = [core::ptr::null_mut::<core::ffi::c_void>(); CAPTURED];
    // SAFETY: the system writes at most CAPTURED addresses into the array; a null hash is allowed.
    let n = unsafe {
        sys::RtlCaptureStackBackTrace(
            skip + 1,
            CAPTURED as u32,
            trace.as_mut_ptr(),
            core::ptr::null_mut(),
        )
    };
    let mut frames = [0u64; CAPTURED];
    for (frame, address) in frames.iter_mut().zip(&trace) {
        *frame = *address as u64;
    }
    let frames = &frames[..usize::from(n).min(CAPTURED)];
    let make =
        |memo: &mut Memo| key_of_frames(memo, entry, frames, title, sys::our_image(), depth());
    // (A thread that is ending has no memo left: the key is made without one.)
    MEMO.try_with(|memo| make(&mut memo.borrow_mut()))
        .unwrap_or_else(|_| make(&mut Memo::default()))
}

/// The context key of the current call: off Windows nothing is captured (key 0, no chain).
#[cfg(not(windows))]
pub fn capture(entry: Entry, skip: u32) -> (ContextKey, [u32; 6], u8) {
    let _ = (entry, skip);
    (ContextKey(0), [0; 6], 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed chains give fixed keys. The definition of §2.4 is worked by hand here (the domain, the entry, the
    /// count, the offsets), and two keys are pinned as numbers, so a change to the hashing shows.
    #[test]
    fn fixed_chains_give_fixed_keys() {
        let by_hand = |entry: u16, offsets: &[u32]| {
            let mut bytes = b"victory-re ctx 1".to_vec();
            bytes.extend_from_slice(&entry.to_le_bytes());
            bytes.push(offsets.len() as u8);
            for o in offsets {
                bytes.extend_from_slice(&o.to_le_bytes());
            }
            u64::from_le_bytes(blake3::hash(&bytes).as_bytes()[..8].try_into().unwrap())
        };
        let chain = [0x1000, 0x2_0000, 0x30_0000, 0x400_0000, 0x5000_0000, 0x66];
        assert_eq!(key_of(Entry::Placed, &chain).0, by_hand(9, &chain));
        assert_eq!(
            key_of(Entry::VirtualAlloc, &chain[..1]).0,
            by_hand(1, &[0x1000])
        );
        assert_eq!(key_of(Entry::Placed, &chain).0, VECTOR_PLACED_6);
        assert_eq!(key_of(Entry::VirtualAlloc, &[0x1000]).0, VECTOR_ALLOC_1);
        // More than six offsets: the first six.
        let seven = [
            0x1000,
            0x2_0000,
            0x30_0000,
            0x400_0000,
            0x5000_0000,
            0x66,
            7,
        ];
        assert_eq!(key_of(Entry::Placed, &seven).0, VECTOR_PLACED_6);
    }
    const VECTOR_PLACED_6: u64 = 0x993C_F83D_B234_7EAC;
    const VECTOR_ALLOC_1: u64 = 0x16F2_9C51_8A4A_E3E6;

    /// Depth and entry change the key; an empty chain gives 0 at every entry.
    #[test]
    fn depth_and_entry_change_the_key_and_no_chain_is_zero() {
        let chain = [0x1000u32, 0x2000, 0x3000, 0x4000, 0x5000, 0x6000];
        let mut keys = std::collections::HashSet::new();
        for depth in 1..=6 {
            for entry in [
                Entry::VirtualAlloc,
                Entry::Heap,
                Entry::Committed,
                Entry::Placed,
                Entry::Reader,
            ] {
                let key = key_of(entry, &chain[..depth]);
                assert_ne!(key.0, 0);
                assert!(keys.insert(key), "depth {depth} at {entry:?} repeats a key");
            }
        }
        // A changed offset and a changed order change it too.
        assert!(keys.insert(key_of(Entry::Placed, &[0x1001, 0x2000])));
        assert!(keys.insert(key_of(Entry::Placed, &[0x2000, 0x1000])));
        for entry in [Entry::VirtualAlloc, Entry::Map, Entry::Reader] {
            assert_eq!(key_of(entry, &[]), ContextKey(0));
        }
    }

    const TITLE: (u64, u32) = (0x1_4000_0000, 0x100_0000);
    const OURS: (u64, u64) = (0x7FF6_0000_0000, 0x200_0000);

    /// Which return addresses make the chain: title frames, innermost first, up to the depth; ours passed over;
    /// a system frame ends it once a title frame was kept, and is passed over before that.
    #[test]
    fn the_chain_is_the_titles_frames() {
        let (t, o, sys) = (TITLE.0, OURS.0, 0x7FFF_0000_1000u64);
        // Ours, system, then title frames with one of ours between, then a system frame, then a title frame.
        let frames = [o + 5, sys, t + 0x10, o + 9, t + 0x20, sys + 8, t + 0x30];
        assert_eq!(
            chain_of(&frames, TITLE, OURS, 6),
            ([0x10, 0x20, 0, 0, 0, 0], 2)
        );
        assert_eq!(
            chain_of(&frames, TITLE, OURS, 1),
            ([0x10, 0, 0, 0, 0, 0], 1)
        );
        // Eight title frames: six kept at depth 6, three at depth 3; depths outside 1..=6 are brought inside.
        let deep: Vec<u64> = (1..=8).map(|i| t + i * 0x100).collect();
        assert_eq!(
            chain_of(&deep, TITLE, OURS, 6),
            ([0x100, 0x200, 0x300, 0x400, 0x500, 0x600], 6)
        );
        assert_eq!(
            chain_of(&deep, TITLE, OURS, 3),
            ([0x100, 0x200, 0x300, 0, 0, 0], 3)
        );
        assert_eq!(chain_of(&deep, TITLE, OURS, 99).1, 6);
        assert_eq!(chain_of(&deep, TITLE, OURS, 0).1, 1);
        // The image's bounds: its first byte is inside, the byte after its last is not.
        assert_eq!(
            chain_of(&[t, t + 0xFF_FFFF, t + 0x100_0000], TITLE, OURS, 6),
            ([0, 0xFF_FFFF, 0, 0, 0, 0], 2)
        );
        // No title frame: no chain, key 0. No image known: the same.
        assert_eq!(chain_of(&[o + 1, sys, o + 2], TITLE, OURS, 6), ([0; 6], 0));
        assert_eq!(chain_of(&deep, (0, 0), OURS, 6), ([0; 6], 0));
        assert_eq!(depth_of(None), 6);
        assert_eq!(
            (
                depth_of(Some("3")),
                depth_of(Some("0")),
                depth_of(Some("7")),
                depth_of(Some("x"))
            ),
            (3, 6, 6, 6)
        );
    }

    /// The memo answers a repeated capture without making the key again, holds eight, and gives what making
    /// would have given.
    #[test]
    fn the_memo_answers_repeats_without_hashing() {
        let mut memo = Memo::default();
        let made = std::cell::Cell::new(0u32);
        let key = |memo: &mut Memo, entry: Entry, frames: &[u64]| {
            memo.get(entry, frames, || {
                made.set(made.get() + 1);
                let (chain, n) = chain_of(frames, TITLE, OURS, 6);
                (key_of(entry, &chain[..usize::from(n)]), chain, n)
            })
        };
        let site = |i: u64| [OURS.0 + 1, TITLE.0 + 0x100 * i, TITLE.0 + 0x9000];
        let first = key(&mut memo, Entry::Placed, &site(1));
        assert_eq!(
            first,
            key_of_frames(
                &mut Memo::default(),
                Entry::Placed,
                &site(1),
                TITLE,
                OURS,
                6
            )
        );
        assert_eq!(first.1[..2], [0x100, 0x9000]);
        assert_eq!(key(&mut memo, Entry::Placed, &site(1)), first);
        assert_eq!(made.get(), 1);
        // The same frames at another entry are another key, made afresh; a prefix of the frames too.
        assert_ne!(key(&mut memo, Entry::Heap, &site(1)).0, first.0);
        assert_ne!(key(&mut memo, Entry::Placed, &site(1)[..2]).0, first.0);
        assert_eq!(made.get(), 3);
        // Five more sites fill the eight slots; the first is still remembered; a ninth pushes it out.
        for i in 2..=6 {
            key(&mut memo, Entry::Placed, &site(i));
        }
        assert_eq!(made.get(), 8);
        assert_eq!(key(&mut memo, Entry::Placed, &site(1)), first);
        assert_eq!(made.get(), 8);
        key(&mut memo, Entry::Placed, &site(7));
        assert_eq!(key(&mut memo, Entry::Placed, &site(1)), first);
        assert_eq!(made.get(), 10);
    }
}
