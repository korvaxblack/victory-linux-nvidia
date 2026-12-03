//! The context key's capture on Windows (and under Wine): `RtlCaptureStackBackTrace` walks this test program's
//! own frames, which stand in for the title's (the program's image is given as the title's image).
#![cfg(windows)]

use victory_re::{ContextKey, Entry};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut core::ffi::c_void;
}

#[inline(never)]
fn site_a(entry: Entry) -> (ContextKey, [u32; 6], u8) {
    std::hint::black_box(victory_re::context_key(entry, 0))
}

#[inline(never)]
fn site_b(entry: Entry) -> (ContextKey, [u32; 6], u8) {
    std::hint::black_box(victory_re::context_key(entry, 0))
}

#[test]
fn a_call_site_has_a_key_of_its_own() {
    // Before the image is known nothing is captured.
    assert_eq!(site_a(Entry::Placed), (ContextKey(0), [0; 6], 0));
    // SAFETY: a null name asks for this program's own image; its headers are mapped and say its size.
    let (base, size) = unsafe {
        let base = GetModuleHandleW(core::ptr::null()) as *const u8;
        let pe = base.add(0x3C).cast::<u32>().read_unaligned() as usize;
        (
            base as u64,
            base.add(pe + 24 + 56).cast::<u32>().read_unaligned(),
        )
    };
    victory_re::set_image(base, size);
    // One call site, three times at one entry and once at another.
    let mut from_a = Vec::new();
    for entry in [Entry::Placed, Entry::Placed, Entry::Placed, Entry::Heap] {
        from_a.push(site_a(entry));
    }
    let (key, chain, len) = from_a[0];
    // Frames were found, inside the image, and the key is the hash of the chain at that entry.
    assert!(
        (1..=6).contains(&len),
        "no frame of the image was captured: {len}"
    );
    assert!(
        chain[..usize::from(len)]
            .iter()
            .all(|&offset| offset < size)
    );
    assert_ne!(key.0, 0);
    assert_eq!(
        key,
        victory_re::context::key_of(Entry::Placed, &chain[..usize::from(len)])
    );
    // The same site again: the same key (the second and third through the thread's memo).
    assert!(from_a[..3].iter().all(|k| *k == from_a[0]));
    // The same chain at another entry: another key.
    assert_eq!((from_a[3].1, from_a[3].2), (chain, len));
    assert_ne!(from_a[3].0, key);
    // Another site: another innermost frame, another key.
    let from_b = site_b(Entry::Placed);
    assert_ne!(from_b.0, key);
    assert_ne!(from_b.1[0], chain[0]);
    // More than one frame is walked (the test's own frame is above the site's), as §2.4 needs.
    assert!(len >= 2, "only {len} frame was walked");
}
