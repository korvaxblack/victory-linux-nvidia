//! The heap under the process's allocator, chosen when the process starts:
//! the system's, or mimalloc with `VICTORY_HEAP=mi` in a build that has the
//! `mimalloc` feature (P7 of `notes/CPU-WINE-REVIEW.md`). Off by default:
//! unset, every block comes from the system's heap as before.
//!
//! Why: other forks measured the system's heap as a large part of the
//! submitting thread's time on Windows (mandy `b7a58349f`: a quarter of it;
//! foxhound's profile: a tenth, and no change in frame time once gone).
//! Under Wine the heap is Wine's own, with one lock for all threads as well;
//! what it costs there is not measured. mimalloc keeps a heap per thread and
//! asks the system for memory in large pieces. One build compares the two in
//! two runs (`scripts/linux/playtest.sh heapmi`).
//!
//! Both of the process's allocators stand in front of the heap chosen here:
//! the counting one of diagnostics builds (`crate::copystat`) and the other
//! builds' (`crate::bigalloc`), so their counts, the frame log's heap calls
//! (`crate::wincount`) and `VICTORY_BIG_DIRECT` work with either.
//!
//! A block is released to the heap that made it, because the choice is made
//! once and never changes: at the first allocation of the process, which the
//! main thread makes before any other thread of ours exists (starting one
//! allocates). Were two threads to decide at once, both read the same
//! environment, and the second takes what the first wrote ([`decide`]).
//! Deciding must not allocate, since it runs inside the allocator: the
//! variable is read with `GetEnvironmentVariableW` into a buffer on the
//! stack ([`env_is`]), not through `std::env`, and the choice is an atomic
//! byte, not a `OnceLock` (whose initialisation an allocation inside it
//! would enter again).
//!
//! Only our own Rust code's blocks go to mimalloc (its `override` is not
//! built): the title's code, its C runtime, the graphics runtime and the
//! driver keep the system's heap. No code of ours hands a block of the Rust
//! allocator to any of them to release, or releases one of theirs.
//!
//! Linked but not chosen, mimalloc (version 3) still does this in the
//! process: a callback at process start and at each thread's end (for a
//! thread without a heap of its own, a check and a return), a read of its
//! own `MIMALLOC_*` variables, and a reservation of about 2 MiB of address
//! space for its map of pages. It reserves and commits nothing else until
//! the first block is asked of it.
//!
//! The form is Kemerd/VIctory-NVIDIA-RT's `heap.rs` (the switch at run time
//! in one build, diagnostics allocator included); foxhound's `heap.rs`
//! (readmet3xt-lab, v0.8.1) is the other reading of it. Both GPL-3.0.

use std::alloc::{GlobalAlloc, Layout, System};

/// The variable that chooses the heap, and the value that chooses mimalloc.
pub(crate) const SWITCH: &str = "VICTORY_HEAP";
#[cfg_attr(not(feature = "mimalloc"), allow(dead_code))]
const MI: &str = "mi";

/// A heap the process's allocator can stand in front of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Heap {
    /// The system's (`std::alloc::System`: the process heap; under Wine, Wine's).
    System,
    /// mimalloc, linked statically.
    #[cfg(feature = "mimalloc")]
    Mi,
}

impl Heap {
    /// # Safety
    /// As for [`GlobalAlloc::alloc`].
    #[inline]
    pub(crate) unsafe fn alloc(self, layout: Layout) -> *mut u8 {
        match self {
            // SAFETY: the caller's contract, passed on.
            Heap::System => unsafe { System.alloc(layout) },
            // SAFETY: the caller's contract, passed on.
            #[cfg(feature = "mimalloc")]
            Heap::Mi => unsafe { mimalloc::MiMalloc.alloc(layout) },
        }
    }

    /// # Safety
    /// As for [`GlobalAlloc::alloc_zeroed`].
    #[inline]
    pub(crate) unsafe fn alloc_zeroed(self, layout: Layout) -> *mut u8 {
        match self {
            // SAFETY: the caller's contract, passed on.
            Heap::System => unsafe { System.alloc_zeroed(layout) },
            // SAFETY: the caller's contract, passed on.
            #[cfg(feature = "mimalloc")]
            Heap::Mi => unsafe { mimalloc::MiMalloc.alloc_zeroed(layout) },
        }
    }

    /// # Safety
    /// As for [`GlobalAlloc::dealloc`], with the block made by this heap.
    #[inline]
    pub(crate) unsafe fn dealloc(self, at: *mut u8, layout: Layout) {
        match self {
            // SAFETY: the caller's contract, passed on.
            Heap::System => unsafe { System.dealloc(at, layout) },
            // SAFETY: the caller's contract, passed on.
            #[cfg(feature = "mimalloc")]
            Heap::Mi => unsafe { mimalloc::MiMalloc.dealloc(at, layout) },
        }
    }

    /// # Safety
    /// As for [`GlobalAlloc::realloc`], with the block made by this heap.
    #[inline]
    pub(crate) unsafe fn realloc(self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        match self {
            // SAFETY: the caller's contract, passed on.
            Heap::System => unsafe { System.realloc(at, layout, size) },
            // SAFETY: the caller's contract, passed on.
            #[cfg(feature = "mimalloc")]
            Heap::Mi => unsafe { mimalloc::MiMalloc.realloc(at, layout, size) },
        }
    }

    /// For the log.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Heap::System => "the system's heap",
            #[cfg(feature = "mimalloc")]
            Heap::Mi => "mimalloc",
        }
    }
}

/// [`CHOICE`]: not made yet; the system's heap; mimalloc.
#[cfg(feature = "mimalloc")]
const UNDECIDED: u8 = 0;
#[cfg(feature = "mimalloc")]
const SYSTEM: u8 = 1;
#[cfg(feature = "mimalloc")]
const MIMALLOC: u8 = 2;

/// The heap of this process, once decided.
#[cfg(feature = "mimalloc")]
static CHOICE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(UNDECIDED);

/// The heap of this process: decided at the first call, the same ever after.
/// Without the `mimalloc` feature nothing is read and nothing decided.
#[inline]
pub(crate) fn chosen() -> Heap {
    #[cfg(feature = "mimalloc")]
    {
        decide(&CHOICE, || env_is(SWITCH, MI))
    }
    #[cfg(not(feature = "mimalloc"))]
    {
        Heap::System
    }
}

/// The heap `choice` holds; if none yet, mimalloc when `asked` says so, else
/// the system's, unless another thread decided meanwhile: then what that one
/// wrote. So no two callers are ever told different heaps.
#[cfg(feature = "mimalloc")]
#[inline]
fn decide(choice: &std::sync::atomic::AtomicU8, asked: impl FnOnce() -> bool) -> Heap {
    use std::sync::atomic::Ordering::Relaxed;
    let mut made = choice.load(Relaxed);
    if made == UNDECIDED {
        let mine = if asked() { MIMALLOC } else { SYSTEM };
        made = match choice.compare_exchange(UNDECIDED, mine, Relaxed, Relaxed) {
            Ok(_) => mine,
            Err(first) => first,
        };
    }
    if made == MIMALLOC { Heap::Mi } else { Heap::System }
}

/// The longest name [`env_is`] reads, and the longest value it tells apart,
/// each with the zero that ends it.
const NAME_UNITS: usize = 64;
const VALUE_UNITS: usize = 8;

/// Whether the environment holds `name` with exactly `value`, read without
/// allocating: the allocator itself asks, before its first block.
#[cfg(windows)]
pub(crate) fn env_is(name: &str, value: &str) -> bool {
    use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
    let Some(name) = wide::<NAME_UNITS>(name) else {
        return false;
    };
    let mut got = [0u16; VALUE_UNITS];
    // SAFETY: a terminated name and a buffer of the size given.
    let n = unsafe { GetEnvironmentVariableW(name.as_ptr(), got.as_mut_ptr(), got.len() as u32) };
    holds(n as usize, &got, value)
}

#[cfg(not(windows))]
pub(crate) fn env_is(_: &str, _: &str) -> bool {
    false
}

/// `text` in UTF-16 with a zero after it, if it fits `N` units.
#[cfg_attr(not(windows), allow(dead_code))]
fn wide<const N: usize>(text: &str) -> Option<[u16; N]> {
    let mut units = [0u16; N];
    for (n, unit) in text.encode_utf16().enumerate() {
        // (One place stays zero.)
        if n + 1 >= N {
            return None;
        }
        units[n] = unit;
    }
    Some(units)
}

/// Whether `GetEnvironmentVariableW`'s answer is exactly `value`: `n` is the
/// units it put into `got`, or, for a value that did not fit, the size that
/// one needs (as large as `got` or larger); 0 without the variable.
#[cfg_attr(not(windows), allow(dead_code))]
fn holds(n: usize, got: &[u16], value: &str) -> bool {
    n > 0 && n < got.len() && got[..n].iter().copied().eq(value.encode_utf16())
}

/// Says once which heap the process runs on (the run's report reads the
/// line: `scripts/bench/frames.py`), and warns of a `VICTORY_HEAP` that did
/// not do what it reads like.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn say() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let asked = std::env::var(SWITCH).ok();
        let (warn, text) = line(chosen(), asked.as_deref(), cfg!(feature = "mimalloc"));
        if warn {
            tracing::warn!("{text}");
        } else {
            tracing::info!("{text}");
        }
    });
}

/// The line [`say`] logs, and whether it is a warning: the process runs on
/// `heap`, its environment holds `asked` for the switch, and the build has
/// mimalloc or not (`built`).
fn line(heap: Heap, asked: Option<&str>, built: bool) -> (bool, String) {
    let on = format!("the process's allocator: {}", heap.name());
    if heap != Heap::System {
        return (false, format!("{on} ({SWITCH}={MI})"));
    }
    match asked {
        Some(value) if value == MI && !built => (
            true,
            format!("{on}; {SWITCH}={MI} is left off: this build has no mimalloc (build-xwin.sh --mimalloc)"),
        ),
        Some(value) if value == MI => (true, format!("{on}; {SWITCH}={MI} is left off: it was not set when the process started")),
        Some(value) if !value.is_empty() => (true, format!("{on}; {SWITCH} is set, but not to {MI}, the one other heap")),
        _ if built => (false, format!("{on} ({SWITCH}={MI}: mimalloc)")),
        _ => (false, on),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Whether mimalloc made the block at `at` (its own question; the
    /// library has it whether or not the bindings name it).
    #[cfg(feature = "mimalloc")]
    pub(crate) fn in_mimalloc(at: *const u8) -> bool {
        unsafe extern "C" {
            fn mi_is_in_heap_region(at: *const std::ffi::c_void) -> bool;
        }
        // SAFETY: the library looks the address up in its map; it reads nothing at it.
        unsafe { mi_is_in_heap_region(at.cast()) }
    }

    /// The heaps this build has.
    pub(crate) fn heaps() -> Vec<Heap> {
        vec![
            Heap::System,
            #[cfg(feature = "mimalloc")]
            Heap::Mi,
        ]
    }

    fn units(text: &str) -> [u16; VALUE_UNITS] {
        wide::<VALUE_UNITS>(text).unwrap()
    }

    /// Only the value itself is the value: not a longer one that begins
    /// with it, not one cut off by the buffer, not another case, not none.
    #[test]
    fn only_the_exact_value_holds() {
        assert!(holds(2, &units("mi"), "mi"));
        assert!(holds(1, &units("1"), "1"));
        assert!(!holds(3, &units("mim"), "mi"), "a longer value");
        assert!(!holds(1, &units("m"), "mi"), "a shorter value");
        assert!(!holds(2, &units("MI"), "mi"), "another case");
        assert!(!holds(0, &units(""), "mi"), "no variable, or an empty one");
        assert!(!holds(0, &units(""), ""), "nothing is never asked for");
        // A value that does not fit: the call answers the size it needs and
        // leaves the buffer as it likes, here beginning like the value.
        assert!(!holds(VALUE_UNITS, &units("mi"), "mi"));
        assert!(!holds(VALUE_UNITS + 1, &units("mi"), "mi"));
        // The longest value that fits is still compared whole.
        assert!(holds(VALUE_UNITS - 1, &units("mimimim"), "mimimim"));
        assert!(!holds(VALUE_UNITS - 1, &units("mimimim"), "mi"));
    }

    /// A name is ended by a zero or refused; the names read fit.
    #[test]
    fn names_are_ended_by_a_zero_or_refused() {
        let name = wide::<8>("VICTORY").unwrap();
        assert_eq!(name, [86, 73, 67, 84, 79, 82, 89, 0]);
        assert!(wide::<8>("VICTORY_").is_none(), "no place for the zero");
        assert!(wide::<1>("").is_some());
        for name in [SWITCH, "VICTORY_BIG_DIRECT", "VICTORY_BIG_KEEP"] {
            assert_eq!(wide::<NAME_UNITS>(name).unwrap()[name.len()], 0, "{name}");
        }
    }

    /// The real call: a variable of this test's own, set to values around
    /// the one asked for, and taken away.
    #[cfg(windows)]
    #[test]
    fn the_environment_is_read_for_the_exact_value() {
        const NAME: &str = "VICTORY_HEAP_TEST_OF_ENV_IS";
        // SAFETY: no other code reads or writes this variable.
        unsafe {
            for (value, is_mi) in [
                ("mi", true),
                ("m", false),
                ("mim", false),
                ("MI", false),
                ("", false),
                ("mi34567", false),
                // Eight units and more do not fit the buffer.
                ("mi345678", false),
                ("mi3456789abcdef", false),
            ] {
                std::env::set_var(NAME, value);
                assert_eq!(env_is(NAME, "mi"), is_mi, "{value:?}");
            }
            std::env::set_var(NAME, "mi34567");
            assert!(env_is(NAME, "mi34567"), "the longest value that fits");
            std::env::remove_var(NAME);
            assert!(!env_is(NAME, "mi"), "unset");
        }
        assert!(!env_is(&"N".repeat(NAME_UNITS), "mi"), "a name too long is no variable");
    }

    /// The first decision stands: a later asker is told it without asking,
    /// and one that asked while another decided is told the other's.
    #[cfg(feature = "mimalloc")]
    #[test]
    fn the_first_decision_stands() {
        use std::sync::atomic::AtomicU8;
        let choice = AtomicU8::new(UNDECIDED);
        assert_eq!(decide(&choice, || true), Heap::Mi);
        assert_eq!(decide(&choice, || panic!("decided already: not asked again")), Heap::Mi);

        let choice = AtomicU8::new(UNDECIDED);
        assert_eq!(decide(&choice, || false), Heap::System);
        assert_eq!(decide(&choice, || panic!("decided already: not asked again")), Heap::System);

        // Two at once: the second has seen no decision and reads its answer
        // while the first decides the other way.
        for (first, second) in [(true, false), (false, true)] {
            let choice = AtomicU8::new(UNDECIDED);
            let theirs = std::cell::Cell::new(None);
            let mine = decide(&choice, || {
                theirs.set(Some(decide(&choice, || first)));
                second
            });
            assert_eq!(Some(mine), theirs.get(), "one heap for both");
            assert_eq!(mine, if first { Heap::Mi } else { Heap::System });
        }
    }

    /// Every heap makes blocks at every alignment, zeroed when asked, keeps
    /// their bytes when they grow and shrink, and takes them back.
    #[test]
    fn every_heap_serves_blocks_at_every_alignment() {
        for heap in heaps() {
            for align in (0..=12).map(|shift| 1usize << shift) {
                // SAFETY: layouts of non-zero sizes; each block released once, to its heap, with the layout it has.
                unsafe {
                    let layout = Layout::from_size_align(100, align).unwrap();
                    let at = heap.alloc(layout);
                    assert!(!at.is_null() && (at as usize).is_multiple_of(align), "{heap:?} {align}");
                    for i in 0..100 {
                        at.add(i).write(i as u8 ^ 0x5a);
                    }
                    let grown = heap.realloc(at, layout, 70_000);
                    assert!(!grown.is_null() && (grown as usize).is_multiple_of(align), "{heap:?} {align}, grown");
                    assert!((0..100).all(|i| grown.add(i).read() == i as u8 ^ 0x5a), "{heap:?} {align}, grown");
                    let layout = Layout::from_size_align(70_000, align).unwrap();
                    let shrunk = heap.realloc(grown, layout, 40);
                    assert!(!shrunk.is_null() && (shrunk as usize).is_multiple_of(align), "{heap:?} {align}, shrunk");
                    assert!((0..40).all(|i| shrunk.add(i).read() == i as u8 ^ 0x5a), "{heap:?} {align}, shrunk");
                    heap.dealloc(shrunk, Layout::from_size_align(40, align).unwrap());

                    // Zeroed, where a block of the same size was dirtied and released just before.
                    let layout = Layout::from_size_align(8192, align).unwrap();
                    let dirty = heap.alloc(layout);
                    std::ptr::write_bytes(dirty, 0xcd, 8192);
                    heap.dealloc(dirty, layout);
                    let zeroed = heap.alloc_zeroed(layout);
                    assert!(!zeroed.is_null() && (zeroed as usize).is_multiple_of(align), "{heap:?} {align}, zeroed");
                    assert!((0..8192).all(|i| zeroed.add(i).read() == 0), "{heap:?} {align}, zeroed");
                    heap.dealloc(zeroed, layout);
                }
            }
        }
    }

    /// How many different addresses `rounds` blocks of `layout` had, each
    /// made by `make` and handed to `release` before the next is made. A
    /// release that reaches the block's heap makes room for the next block,
    /// so the addresses repeat; one that does not reach it (the other heap
    /// refuses a block it did not make, and the block stays) leaves every
    /// block at a new address.
    pub(crate) fn addresses(rounds: usize, mut make: impl FnMut() -> *mut u8, mut release: impl FnMut(*mut u8)) -> usize {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..rounds {
            let at = make();
            assert!(!at.is_null());
            seen.insert(at as usize);
            release(at);
        }
        seen.len()
    }

    /// A block released is room for the next one: each heap takes back the
    /// blocks it made, small and big.
    #[test]
    fn a_released_block_makes_room_for_the_next() {
        for heap in heaps() {
            for (size, rounds) in [(48, 20_000), (4096, 20_000), (3 << 20, 64)] {
                let layout = Layout::from_size_align(size, 16).unwrap();
                // SAFETY: a layout of a non-zero size; each block released once, to its heap.
                let different = unsafe { addresses(rounds, || heap.alloc(layout), |at| heap.dealloc(at, layout)) };
                assert!(different <= rounds / 2, "{heap:?} {size}: {different} addresses for {rounds} blocks");
            }
        }
    }

    /// A heap's blocks are its own: mimalloc knows the ones it made, at
    /// every size, and none of the system's.
    #[cfg(feature = "mimalloc")]
    #[test]
    fn each_heap_makes_its_own_blocks() {
        for size in [1, 48, 4096, 70_000, 3 << 20, 40 << 20] {
            let layout = Layout::from_size_align(size, 16).unwrap();
            for heap in heaps() {
                // SAFETY: a layout of a non-zero size; the block released once, to its heap.
                unsafe {
                    let at = heap.alloc(layout);
                    assert!(!at.is_null());
                    assert_eq!(in_mimalloc(at), heap == Heap::Mi, "{heap:?} {size}");
                    let grown = heap.realloc(at, layout, size * 2);
                    assert_eq!(in_mimalloc(grown), heap == Heap::Mi, "{heap:?} {size}, grown");
                    heap.dealloc(grown, Layout::from_size_align(size * 2, 16).unwrap());
                }
            }
        }
    }

    /// The log says the heap in use, and warns when the variable reads like
    /// something that did not happen.
    #[test]
    fn the_line_says_the_heap_and_warns_of_a_switch_left_off() {
        assert_eq!(line(Heap::System, None, false), (false, "the process's allocator: the system's heap".into()));
        assert_eq!(
            line(Heap::System, None, true),
            (false, "the process's allocator: the system's heap (VICTORY_HEAP=mi: mimalloc)".into())
        );
        assert_eq!(line(Heap::System, Some(""), true), line(Heap::System, None, true));
        let (warn, text) = line(Heap::System, Some("mi"), false);
        assert!(warn && text.starts_with("the process's allocator: the system's heap; ") && text.contains("this build has no mimalloc"));
        let (warn, text) = line(Heap::System, Some("mi"), true);
        assert!(warn && text.contains("not set when the process started"), "{text}");
        for built in [false, true] {
            let (warn, text) = line(Heap::System, Some("MI"), built);
            assert!(warn && text.contains("is set, but not to mi"), "{text}");
        }
        #[cfg(feature = "mimalloc")]
        assert_eq!(line(Heap::Mi, Some("mi"), true), (false, "the process's allocator: mimalloc (VICTORY_HEAP=mi)".into()));
    }

    /// The variable the next test hands its child processes: the heap each
    /// is to find itself on.
    #[cfg(windows)]
    const EXPECT: &str = "VICTORY_HEAP_TEST_EXPECTS";

    /// In a process of its own (the next test starts it; alone it looks at
    /// nothing): the process runs on the heap its parent expects, and the
    /// blocks the process's allocator hands out are that heap's.
    #[cfg(windows)]
    #[test]
    fn child_runs_on_the_heap_expected() {
        let Ok(expected) = std::env::var(EXPECT) else {
            return;
        };
        let heap = chosen();
        assert_eq!(heap.name(), expected);
        assert_eq!(chosen(), heap);
        let small = Box::new([7u8; 4096]);
        let mut grows: Vec<u64> = Vec::new();
        grows.extend(0..300_000);
        // Others' blocks released here, and ours by others.
        let made: Vec<Vec<u8>> = std::thread::spawn(|| (1..200).map(|n| vec![n as u8; n * 37]).collect()).join().unwrap();
        assert!(made.iter().enumerate().all(|(i, block)| block.iter().all(|&b| b == i as u8 + 1)));
        #[cfg(feature = "mimalloc")]
        for at in [small.as_ptr(), grows.as_ptr().cast(), made[100].as_ptr()] {
            assert_eq!(in_mimalloc(at), heap == Heap::Mi, "the process's allocator on {expected}");
        }
        std::thread::spawn(move || drop((small, grows, made))).join().unwrap();
        // And its releases reach that heap: the blocks come back.
        for (size, rounds) in [(4096, 20_000), (3 << 20, 64)] {
            let different = addresses(rounds, || Box::into_raw(vec![0u8; size].into_boxed_slice()).cast(), |at| {
                // SAFETY: the boxed slice just made, of `size` bytes, taken back once.
                drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(at, size)) });
            });
            assert!(different <= rounds / 2, "the process's allocator on {expected}, {size}: {different} addresses for {rounds} blocks");
        }
        println!("the child ran on {expected}");
    }

    /// Whole processes: one started with `VICTORY_HEAP=mi` runs on mimalloc
    /// (in a build without it, on the system's heap), one without the
    /// variable or with another value on the system's heap; and on either,
    /// the allocators' own tests pass: their blocks, the frame log's count
    /// of heap calls, and the counting allocator's sums.
    #[cfg(windows)]
    #[test]
    fn a_process_runs_on_the_heap_its_environment_names() {
        let with_mi = if cfg!(feature = "mimalloc") { "mimalloc" } else { "the system's heap" };
        for (value, expected) in [(Some("mi"), with_mi), (None, "the system's heap"), (Some("system"), "the system's heap")] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["heap::tests::child_runs_on", "bigalloc::tests::", "the_allocators_calls_are_counted", "copystat::own_tests::"]);
            child.args(["--test-threads=1", "--nocapture"]).env(EXPECT, expected).env_remove(SWITCH);
            if let Some(value) = value {
                child.env(SWITCH, value);
            }
            let done = child.output().unwrap();
            let said = String::from_utf8_lossy(&done.stdout);
            assert!(done.status.success(), "{value:?}: {said}\n{}", String::from_utf8_lossy(&done.stderr));
            assert!(said.contains(&format!("the child ran on {expected}")), "{value:?}: {said}");
            assert!(said.contains("the_allocators_calls_are_counted ... ok"), "{value:?}: {said}");
            assert!(said.contains("bigalloc::tests::big_blocks_keep_their_bytes_across_the_threshold ... ok"), "{value:?}: {said}");
            #[cfg(feature = "diagnostics")]
            assert!(said.contains("copystat::own_tests::a_block_is_counted_while_it_lives ... ok"), "{value:?}: {said}");
        }
    }
}
