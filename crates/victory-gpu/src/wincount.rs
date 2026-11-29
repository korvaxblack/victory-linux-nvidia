//! Counts of the kernel calls that Wine makes expensive, in every build
//! (`VICTORY_WINE_COUNT=1`; phase 0.4 of `notes/MERGE-PLAN.md`): changes of
//! protection, questions about the address space, write-watch asks, views
//! mapped and unmapped, memory reserved and let go, and the access faults
//! our handler looks at (the guards', `crate::watch`). Each group's calls
//! and their time go into the frame log (`VICTORY_FRAMELOG`, `crate::framelog`)
//! and into a log line a second.
//!
//! Beside them, for the same log (P5 of `notes/CPU-WINE-REVIEW.md`;
//! [`take_counted`]):
//! - what threads wake and wait for each other with through the kernel:
//!   `SetEvent` and `ReleaseSemaphore` (calls and time), `ResetEvent` (calls
//!   and time) and the `WaitFor…` calls (calls only: a wait's time is the
//!   wait's, not what Wine takes for the call). Without Wine's fast waits
//!   each of them is a round trip to wineserver;
//! - the calls of the process's allocator ([`heap_alloc`], [`heap_free`]);
//! - the waits for the write trackers' own locks ([`LOCKS`], `crate::watch`);
//! - the bytes the submissions' refreshes were asked to bring up to date
//!   ([`refresh_asked`]).
//!
//! How: the entries of our own import table for the functions in [`TABLE`]
//! point at wrappers, and the title's imports of them are bound to the
//! wrappers ([`import`]), as the diagnostics timeline does for waits
//! (`timeline/hooks.rs`). A wrapper reads the clock twice around the real
//! call (tens of nanoseconds; the calls take microseconds under Wine), or
//! adds one to a count before a wait. A call through `GetProcAddress`, and
//! one another module makes (the graphics runtime setting a fence's event),
//! is not counted.
//!
//! Off without the variable: nothing is wrapped, and what is counted beside
//! the wrappers costs one relaxed load where it would count ([`on`]). Off
//! with a timeline (`VICTORY_TIMELINE`, diagnostics builds), which wraps some
//! of the same functions.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Once, OnceLock};

type Handle = *mut c_void;

/// The groups counted, as the frame log names them.
pub(crate) const GROUPS: [&str; 6] = ["protect", "query", "watch", "map", "alloc", "faults"];
const PROTECT: usize = 0;
const QUERY: usize = 1;
const WATCH: usize = 2;
const MAP: usize = 3;
const ALLOC: usize = 4;
const FAULTS: usize = 5;
/// Kernel objects, counted beside the groups ([`take_counted`]): `SetEvent`
/// and `ReleaseSemaphore`, `ResetEvent`, and the `WaitFor…` calls. The
/// first two are timed (they cannot block); a wait is only counted.
const WAKE: usize = GROUPS.len();
const RESET: usize = GROUPS.len() + 1;
const WAIT: usize = GROUPS.len() + 2;

/// The write trackers' own locks whose waits are counted, as the frame log
/// names them and as `watch::waited` numbers them: the page ranges held for
/// an asking, the journal to read it, the journal to note in it, the guards.
pub(crate) const LOCKS: [&str; 4] = ["ranges", "journal_read", "journal_note", "guards"];

/// A value on a cache line of its own.
#[repr(align(64))]
struct Apart<T>(T);

/// Whether the wrappers are in. Apart from the counts: every call of the
/// allocator reads it, and the counts are written all the time while on.
static ON: Apart<AtomicBool> = Apart(AtomicBool::new(false));

/// Per group, then for [`WAKE`], [`RESET`] and [`WAIT`]: calls, and their
/// time in clock ticks.
static CALLS: [[AtomicU64; 2]; GROUPS.len() + 3] = [const { [const { AtomicU64::new(0) }; 2] }; GROUPS.len() + 3];

/// Calls of the process's allocator: allocations, releases.
static HEAP: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Per lock of [`LOCKS`]: waits, and their nanoseconds.
static LOCK_WAITS: [[AtomicU64; 2]; LOCKS.len()] = [const { [const { AtomicU64::new(0) }; 2] }; LOCKS.len()];

/// Bytes the submissions' refreshes were asked to bring up to date.
static REFRESH_ASKED: AtomicU64 = AtomicU64::new(0);

fn ticks() -> u64 {
    let mut ticks = 0;
    // SAFETY: a valid out pointer.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut ticks) };
    ticks as u64
}

fn frequency() -> u64 {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut f = 0;
        // SAFETY: a valid out pointer.
        unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut f) };
        (f as u64).max(1)
    })
}

/// Runs `call`, counted into `group`; what the caller may ask
/// `GetLastError` about afterwards stays as `call` left it.
#[inline]
fn counted<T>(group: usize, call: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
    if group == WAIT {
        // Counted, not timed: how long it takes is how long the thread had
        // to wait. (Nothing here asks the system anything, so the thread's
        // last error is the call's.)
        CALLS[WAIT][0].fetch_add(1, Ordering::Relaxed);
        return call();
    }
    let t0 = ticks();
    let result = call();
    // SAFETY: plain queries of this thread's own.
    unsafe {
        let error = GetLastError();
        let t1 = ticks();
        CALLS[group][0].fetch_add(1, Ordering::Relaxed);
        CALLS[group][1].fetch_add(t1.wrapping_sub(t0), Ordering::Relaxed);
        SetLastError(error);
    }
    result
}

macro_rules! wrapped {
    ($($index:literal $name:ident [$group:expr] ($($arg:ident: $type:ty),*) -> $result:ty;)*) => {
        /// The functions wrapped: name, the function as it was bound before
        /// (set before a wrapper can be reached), group.
        static TABLE: [(&str, AtomicUsize, usize); [$($index),*].len()] = [
            $((stringify!($name), AtomicUsize::new(0), $group)),*
        ];

        /// The wrapper of [`TABLE`]'s entry `index`.
        fn wrapper(index: usize) -> usize {
            match index {
                $($index => wrappers::$name as *const () as usize,)*
                _ => 0,
            }
        }

        /// The name of the wrapper `index` (tests: the table is in order).
        #[cfg(test)]
        fn wrapper_name(index: usize) -> &'static str {
            match index {
                $($index => stringify!($name),)*
                _ => "",
            }
        }

        #[allow(non_snake_case)]
        mod wrappers {
            use super::*;
            $(
                pub(super) unsafe extern "system" fn $name($($arg: $type),*) -> $result {
                    // SAFETY: the function of that name as it was bound,
                    // with the same signature.
                    let real: unsafe extern "system" fn($($type),*) -> $result =
                        unsafe { std::mem::transmute(TABLE[$index].1.load(Ordering::Acquire)) };
                    // SAFETY: the caller's own call.
                    counted(TABLE[$index].2, || unsafe { real($($arg),*) })
                }
            )*
        }
    };
}

wrapped! {
    0 VirtualProtect [PROTECT] (at: Handle, size: usize, new: u32, old: *mut u32) -> i32;
    1 VirtualQuery [QUERY] (at: Handle, info: Handle, size: usize) -> usize;
    2 VirtualQueryEx [QUERY] (process: Handle, at: Handle, info: Handle, size: usize) -> usize;
    3 NtQueryVirtualMemory [QUERY] (process: Handle, at: Handle, class: u32, info: Handle, size: usize, returned: *mut usize) -> i32;
    4 GetWriteWatch [WATCH] (flags: u32, at: Handle, size: usize, found: Handle, count: *mut usize, granularity: *mut u32) -> u32;
    5 ResetWriteWatch [WATCH] (at: Handle, size: usize) -> u32;
    6 MapViewOfFile [MAP] (mapping: Handle, access: u32, high: u32, low: u32, size: usize) -> Handle;
    7 MapViewOfFileEx [MAP] (mapping: Handle, access: u32, high: u32, low: u32, size: usize, at: Handle) -> Handle;
    8 MapViewOfFile3 [MAP] (mapping: Handle, process: Handle, at: Handle, offset: u64, size: usize, kind: u32, protect: u32, extended: Handle, count: u32) -> Handle;
    9 UnmapViewOfFile [MAP] (at: Handle) -> i32;
    10 UnmapViewOfFileEx [MAP] (at: Handle, flags: u32) -> i32;
    11 UnmapViewOfFile2 [MAP] (process: Handle, at: Handle, flags: u32) -> i32;
    12 VirtualAlloc [ALLOC] (at: Handle, size: usize, kind: u32, protect: u32) -> Handle;
    13 VirtualAlloc2 [ALLOC] (process: Handle, at: Handle, size: usize, kind: u32, protect: u32, extended: Handle, count: u32) -> Handle;
    14 VirtualFree [ALLOC] (at: Handle, size: usize, kind: u32) -> i32;
    15 SetEvent [WAKE] (event: Handle) -> i32;
    16 ReleaseSemaphore [WAKE] (semaphore: Handle, count: i32, before: *mut i32) -> i32;
    17 ResetEvent [RESET] (event: Handle) -> i32;
    18 WaitForSingleObject [WAIT] (object: Handle, ms: u32) -> u32;
    19 WaitForSingleObjectEx [WAIT] (object: Handle, ms: u32, alertable: i32) -> u32;
    20 WaitForMultipleObjects [WAIT] (count: u32, objects: *const Handle, all: i32, ms: u32) -> u32;
    21 WaitForMultipleObjectsEx [WAIT] (count: u32, objects: *const Handle, all: i32, ms: u32, alertable: i32) -> u32;
}

/// Whether the counts were asked for (`VICTORY_WINE_COUNT=1`) and may be
/// taken: not with a timeline, which wraps some of the same functions.
fn asked() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let on = std::env::var_os("VICTORY_WINE_COUNT").is_some_and(|v| v == "1");
        if on && cfg!(feature = "diagnostics") && std::env::var_os("VICTORY_TIMELINE").is_some_and(|v| !v.is_empty()) {
            tracing::warn!("VICTORY_WINE_COUNT=1 is left off: VICTORY_TIMELINE wraps some of the same functions");
            return false;
        }
        on
    })
}

/// Puts the wrappers in, once, if the counts were asked for; whether they are in.
pub(crate) fn arm() -> bool {
    static ONCE: Once = Once::new();
    if !asked() {
        return false;
    }
    ONCE.call_once(|| {
        // SAFETY: our own module's mapped image, as the loader left it.
        let changed = unsafe { wrap_imports() };
        ON.0.store(true, Ordering::SeqCst);
        tracing::info!(changed, "VICTORY_WINE_COUNT=1: kernel calls on memory and on events and semaphores are counted");
    });
    true
}

/// Whether the counts are taken.
pub(crate) fn on() -> bool {
    ON.0.load(Ordering::Relaxed)
}

/// What the title's import `name`, found at `address`, is bound to: the
/// address itself, or our wrapper of it (the counts asked for).
pub fn import(name: &str, address: usize) -> usize {
    if !arm() {
        return address;
    }
    let Some(index) = TABLE.iter().position(|t| t.0 == name) else {
        return address;
    };
    let _ = TABLE[index].1.compare_exchange(0, address, Ordering::AcqRel, Ordering::Acquire);
    wrapper(index)
}

/// A mapping call made outside the import table (`victory-hle`'s
/// `wine_map`: the C library's `mmap` under Wine with
/// `VICTORY_WINE_MAP=1`), counted into the `map` group with the views it
/// stands for. The commit and decommit that go with it count under `alloc`
/// through the import table as ever.
pub fn host_map<T>(call: impl FnOnce() -> T) -> T {
    if !on() {
        return call();
    }
    counted(MAP, call)
}

/// A fault our handler looks at: `look` is the handler (`crate::watch`).
#[inline]
pub(crate) fn fault<T>(look: impl FnOnce() -> T) -> T {
    if !on() {
        return look();
    }
    counted(FAULTS, look)
}

/// An allocation by the process's allocator (`copystat::Counting` in
/// diagnostics builds, `bigalloc::Direct` in the others); a reallocation is
/// one, so this and [`heap_free`] together are the calls.
#[inline]
pub(crate) fn heap_alloc() {
    if on() {
        HEAP[0].fetch_add(1, Ordering::Relaxed);
    }
}

/// A release by the process's allocator.
#[inline]
pub(crate) fn heap_free() {
    if on() {
        HEAP[1].fetch_add(1, Ordering::Relaxed);
    }
}

/// A wait of `ns` nanoseconds for the lock `lock` of [`LOCKS`]
/// (`watch::waited`, which times every wait in diagnostics builds).
#[inline]
pub(crate) fn lock_waited(lock: usize, ns: u64) {
    if on() {
        LOCK_WAITS[lock][0].fetch_add(1, Ordering::Relaxed);
        LOCK_WAITS[lock][1].fetch_add(ns, Ordering::Relaxed);
    }
}

/// Runs `wait`, a wait for the lock `lock` of [`LOCKS`]: timed only while
/// the counts are taken (`watch::waited` in builds without diagnostics).
#[cfg_attr(feature = "diagnostics", allow(dead_code))]
#[inline]
pub(crate) fn lock_wait<T>(lock: usize, wait: impl FnOnce() -> T) -> T {
    if !on() {
        return wait();
    }
    let began = std::time::Instant::now();
    let got = wait();
    lock_waited(lock, began.elapsed().as_nanos() as u64);
    got
}

/// A submission's refresh was asked to bring `bytes` of a copy up to date
/// (`host::Batch::update`), whatever it then finds to copy.
#[inline]
pub(crate) fn refresh_asked(bytes: usize) {
    if on() {
        REFRESH_ASKED.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

/// Per group ([`GROUPS`]): calls and their milliseconds since the last
/// take (the frame meter's window).
pub(crate) fn take() -> [(u64, f64); GROUPS.len()] {
    let per_ms = frequency() as f64 / 1000.0;
    std::array::from_fn(|g| {
        let calls = CALLS[g][0].swap(0, Ordering::Relaxed);
        let ticks = CALLS[g][1].swap(0, Ordering::Relaxed);
        (calls, ticks as f64 / per_ms)
    })
}

/// What is counted beside the groups, since the last take (the frame
/// meter's window).
pub(crate) fn take_counted() -> crate::framelog::Counted {
    let per_ms = frequency() as f64 / 1000.0;
    let calls = |g: usize| {
        let calls = CALLS[g][0].swap(0, Ordering::Relaxed);
        let ticks = CALLS[g][1].swap(0, Ordering::Relaxed);
        (calls, ticks as f64 / per_ms)
    };
    crate::framelog::Counted {
        wake: calls(WAKE),
        reset: calls(RESET),
        waits: CALLS[WAIT][0].swap(0, Ordering::Relaxed),
        heap: [0, 1].map(|i| HEAP[i].swap(0, Ordering::Relaxed)),
        locks: std::array::from_fn(|l| {
            let [waits, ns] = [0, 1].map(|i| LOCK_WAITS[l][i].swap(0, Ordering::Relaxed));
            (waits, ns as f64 / 1e6)
        }),
        refresh_asked: REFRESH_ASKED.swap(0, Ordering::Relaxed),
    }
}

/// The log line of a window of `frames` frames, from [`take`]'s counts.
pub(crate) fn line(counts: &[(u64, f64); GROUPS.len()], frames: f64) {
    let parts: Vec<String> = GROUPS
        .iter()
        .zip(counts)
        .map(|(name, (calls, ms))| format!("{name} {:.0} ({:.2} ms)", *calls as f64 / frames, ms / frames))
        .collect();
    tracing::info!("kernel calls on memory per frame (VICTORY_WINE_COUNT=1): {}", parts.join(", "));
}

/// [`counted_line`]'s text.
fn counted_text(c: &crate::framelog::Counted, frames: f64) -> String {
    let per = |n: u64| n as f64 / frames;
    let locks: Vec<String> = LOCKS
        .iter()
        .zip(&c.locks)
        .map(|(name, (waits, ms))| format!("{name} {:.0} ({:.2} ms)", per(*waits), ms / frames))
        .collect();
    format!(
        "SetEvent and ReleaseSemaphore {:.0} ({:.2} ms), ResetEvent {:.0} ({:.2} ms), waits on kernel objects {:.0} (not \
         timed); our allocator: {:.0} allocations, {:.0} releases; waits for the write trackers' locks: {}; refreshes \
         asked for {:.1} MB",
        per(c.wake.0),
        c.wake.1 / frames,
        per(c.reset.0),
        c.reset.1 / frames,
        per(c.waits),
        per(c.heap[0]),
        per(c.heap[1]),
        locks.join(", "),
        c.refresh_asked as f64 / 1e6 / frames
    )
}

/// The log line of a window of `frames` frames, from [`take_counted`]'s counts.
pub(crate) fn counted_line(counted: &crate::framelog::Counted, frames: f64) {
    tracing::info!("counted beside them per frame (VICTORY_WINE_COUNT=1): {}", counted_text(counted, frames));
}

/// Points the entries of our own import table that are in [`TABLE`] at the
/// wrappers, each function's real one being what its first entry held:
/// how many entries.
///
/// # Safety
/// The process's module is mapped as the loader left it.
unsafe fn wrap_imports() -> usize {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    // SAFETY: a plain query.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let mut changed = 0;
    // SAFETY: the headers, the import directory and the tables it names lie
    // in the mapped image, as the loader read them; an entry is eight bytes,
    // aligned, and made writable for the store.
    unsafe {
        let at = |rva: u32| base + rva as usize;
        let read = |at: usize| (at as *const u32).read_unaligned();
        let headers = at(read(base + 0x3c));
        // The second data directory of the 64-bit optional header: imports.
        let imports = read(headers + 0x18 + 0x70 + 8);
        if imports == 0 {
            return 0;
        }
        let mut descriptor = at(imports);
        loop {
            let (names, first) = (read(descriptor), read(descriptor + 16));
            if first == 0 {
                break;
            }
            // Without the names' table the bound table holds addresses, not
            // names: nothing to match there.
            if names != 0 {
                for i in 0.. {
                    let entry = (at(names) as *const u64).add(i).read_unaligned();
                    if entry == 0 {
                        break;
                    }
                    if entry >> 63 != 0 {
                        continue; // by number
                    }
                    let name = CStr::from_ptr((at(entry as u32) + 2) as *const _);
                    let Some(index) = TABLE.iter().position(|t| t.0.as_bytes() == name.to_bytes()) else {
                        continue;
                    };
                    let slot = (at(first) as *mut usize).add(i);
                    let bound = (*slot.cast::<AtomicUsize>()).load(Ordering::SeqCst);
                    if bound == 0 || bound == wrapper(index) {
                        continue;
                    }
                    // The real function first, then the wrapper that reads it.
                    let _ = TABLE[index].1.compare_exchange(0, bound, Ordering::AcqRel, Ordering::Acquire);
                    let (mut old, mut ignored) = (0, 0);
                    if VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut old) != 0 {
                        (*slot.cast::<AtomicUsize>()).store(wrapper(index), Ordering::SeqCst);
                        VirtualProtect(slot.cast(), 8, old, &mut ignored);
                        changed += 1;
                    }
                }
            }
            descriptor += 20;
        }
    }
    changed
}

/// For tests, of this module and of those that feed its counts: the
/// wrappers in, as `VICTORY_WINE_COUNT=1` puts them (once for the test
/// binary; other tests' calls are counted too, which changes nothing they
/// see), and the tests that hold this one at a time: [`take`] and
/// [`take_counted`] empty the counts that the others look at, and one test
/// turns the counting off for a moment.
#[cfg(test)]
pub(crate) fn armed() -> std::sync::MutexGuard<'static, ()> {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: the test binary's own image.
        let changed = unsafe { wrap_imports() };
        assert!(changed > 0, "no entry of the import table was wrapped");
    });
    // (Again each time: a test that failed with the counting off left it so.)
    ON.0.store(true, Ordering::SeqCst);
    guard
}

/// For tests: the waits counted for the lock `lock` of [`LOCKS`] and their
/// nanoseconds, and the bytes of refreshes asked for, not yet taken.
#[cfg(test)]
pub(crate) fn counted_so_far(lock: usize) -> ([u64; 2], u64) {
    ([0, 1].map(|i| LOCK_WAITS[lock][i].load(Ordering::SeqCst)), REFRESH_ASKED.load(Ordering::SeqCst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_in_order_and_each_name_once() {
        for (i, (name, _, group)) in TABLE.iter().enumerate() {
            assert_eq!(*name, wrapper_name(i), "entry {i}");
            assert_ne!(wrapper(i), 0);
            assert!(*group < CALLS.len());
            assert_eq!(TABLE.iter().filter(|t| t.0 == *name).count(), 1, "{name}");
        }
        // The waits are the only calls not timed, and all of them are.
        for (name, _, group) in &TABLE {
            assert_eq!(name.starts_with("WaitFor"), *group == WAIT, "{name}");
        }
    }

    /// Calls counted into `group` while `f` runs (other threads' calls can
    /// only add to them).
    fn calls_in(group: usize, f: impl FnOnce()) -> u64 {
        let before = CALLS[group][0].load(Ordering::SeqCst);
        f();
        CALLS[group][0].load(Ordering::SeqCst).saturating_sub(before)
    }

    /// Every wrapped function our code calls goes through its wrapper with
    /// its arguments and result intact (a wrong signature would show here).
    #[test]
    fn wrapped_calls_do_what_they_did_and_are_counted() {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE, SetLastError};
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, GetWriteWatch, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            MEMORY_BASIC_INFORMATION, MapViewOfFile, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
            ResetWriteWatch, UnmapViewOfFile, VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery,
        };
        let _one = armed();
        const SIZE: usize = 1 << 16;
        // (Not in windows-sys's `VIRTUAL_ALLOCATION_TYPE` constants.)
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        // SAFETY: memory of this test's own, used as the calls describe.
        unsafe {
            let mut at = std::ptr::null_mut();
            assert!(calls_in(ALLOC, || at = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE)) >= 1);
            assert!(!at.is_null());
            at.cast::<u8>().add(4096).write(1);
            let mut found = [std::ptr::null_mut(); 16];
            let (mut count, mut granularity) = (found.len(), 0u32);
            assert!(calls_in(WATCH, || assert_eq!(GetWriteWatch(0, at, SIZE, found.as_mut_ptr(), &mut count, &mut granularity), 0)) >= 1);
            assert_eq!((count, granularity, found[0]), (1, 4096, at.cast::<u8>().add(4096).cast()));
            assert!(calls_in(WATCH, || assert_eq!(ResetWriteWatch(at, SIZE), 0)) >= 1);
            let mut old = 0;
            assert!(calls_in(PROTECT, || assert_ne!(VirtualProtect(at, SIZE, PAGE_READONLY, &mut old), 0)) >= 1);
            assert_eq!(old, PAGE_READWRITE);
            // A failure's error is the caller's to read.
            SetLastError(0);
            assert_eq!(VirtualProtect(std::ptr::null(), SIZE, PAGE_NOACCESS, &mut old), 0);
            assert_ne!(GetLastError(), 0);
            let mut info = MEMORY_BASIC_INFORMATION::default();
            assert!(calls_in(QUERY, || assert_eq!(VirtualQuery(at, &mut info, size_of_val(&info)), size_of_val(&info))) >= 1);
            assert_eq!((info.BaseAddress, info.RegionSize, info.Protect), (at, SIZE, PAGE_READONLY));
            assert!(calls_in(ALLOC, || assert_ne!(VirtualFree(at, 0, MEM_RELEASE), 0)) >= 1);

            let mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!mapping.is_null());
            let mut view = std::ptr::null_mut();
            assert!(calls_in(MAP, || view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, SIZE).Value) >= 1);
            assert!(!view.is_null());
            view.cast::<u32>().write(7);
            assert_eq!(view.cast::<u32>().read(), 7);
            let unmap = windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: view };
            assert!(calls_in(MAP, || assert_ne!(UnmapViewOfFile(unmap), 0)) >= 1);
            CloseHandle(mapping);
        }
    }

    /// The placeholder calls `xmem` and `watch` make: a reservation split
    /// and a section's view put into it, then taken out again.
    #[test]
    fn placeholder_calls_are_counted() {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE,
            MEM_RESERVE_PLACEHOLDER, MapViewOfFile3, PAGE_NOACCESS, PAGE_READWRITE, UnmapViewOfFile2, VirtualAlloc2,
            VirtualFree,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let _one = armed();
        const SIZE: usize = 1 << 16;
        // SAFETY: a reservation of this test's own, used as the calls describe.
        unsafe {
            let process = GetCurrentProcess();
            let mut at = std::ptr::null_mut();
            assert!(calls_in(ALLOC, || at = VirtualAlloc2(process, std::ptr::null(), SIZE, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0)) >= 1);
            assert!(!at.is_null());
            let mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
            assert!(!mapping.is_null());
            let mut view = std::ptr::null_mut();
            assert!(calls_in(MAP, || view = MapViewOfFile3(mapping, process, at, 0, SIZE, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, std::ptr::null_mut(), 0).Value) >= 1);
            assert_eq!(view, at);
            view.cast::<u64>().write(9);
            let unmap = windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: view };
            assert!(calls_in(MAP, || assert_ne!(UnmapViewOfFile2(process, unmap, MEM_PRESERVE_PLACEHOLDER), 0)) >= 1);
            assert_ne!(VirtualFree(at, 0, MEM_RELEASE), 0);
            CloseHandle(mapping);
        }
    }

    #[test]
    fn a_fault_is_counted_only_when_on() {
        let _one = armed();
        let before = CALLS[FAULTS][0].load(Ordering::SeqCst);
        assert_eq!(fault(|| 5), 5);
        assert!(CALLS[FAULTS][0].load(Ordering::SeqCst) > before);
    }

    #[test]
    fn take_gives_calls_and_milliseconds() {
        let _one = armed();
        // Ten milliseconds of ticks put in (other tests' faults can only add).
        CALLS[FAULTS][1].fetch_add(frequency() / 100, Ordering::SeqCst);
        let counts = take();
        assert!(counts[FAULTS].1 >= 9.9, "{:?}", counts[FAULTS]);
        assert!(CALLS[..GROUPS.len()].iter().all(|c| c[1].load(Ordering::SeqCst) < frequency()), "taken");
    }

    /// Events and semaphores through their wrappers: every call does what
    /// it did, the wakes and the resets are counted and timed, the waits
    /// counted.
    #[test]
    fn kernel_object_calls_do_what_they_did_and_are_counted() {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, SetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            CreateEventW, CreateSemaphoreW, ReleaseSemaphore, ResetEvent, SetEvent, WaitForMultipleObjects,
            WaitForMultipleObjectsEx, WaitForSingleObject, WaitForSingleObjectEx,
        };
        let _one = armed();
        let ticks_in = |group: usize| CALLS[group][1].load(Ordering::SeqCst);
        // SAFETY: an event and a semaphore of this test's own, used as the calls describe.
        unsafe {
            // Reset by hand, not set.
            let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            assert!(!event.is_null());
            assert!(calls_in(WAIT, || assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT)) >= 1);
            let woken = ticks_in(WAKE);
            assert!(calls_in(WAKE, || (0..100).for_each(|_| assert_ne!(SetEvent(event), 0))) >= 100);
            assert!(ticks_in(WAKE) > woken, "a wake is timed");
            assert!(calls_in(WAIT, || assert_eq!(WaitForSingleObjectEx(event, 0, 0), WAIT_OBJECT_0)) >= 1);
            let reset = ticks_in(RESET);
            assert!(calls_in(RESET, || (0..100).for_each(|_| assert_ne!(ResetEvent(event), 0))) >= 100);
            assert!(ticks_in(RESET) > reset, "a reset is timed");
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);

            // Of at most 5, none free.
            let semaphore = CreateSemaphoreW(std::ptr::null(), 0, 5, std::ptr::null());
            assert!(!semaphore.is_null());
            let mut before = -1;
            assert!(calls_in(WAKE, || assert_ne!(ReleaseSemaphore(semaphore, 2, &mut before), 0)) >= 1);
            assert_eq!(before, 0);
            assert_ne!(ReleaseSemaphore(semaphore, 1, &mut before), 0);
            assert_eq!(before, 2);
            let both = [event, semaphore];
            // Any of the two: the semaphore, the event not being set. Then both, which the event keeps from.
            assert!(calls_in(WAIT, || assert_eq!(WaitForMultipleObjects(2, both.as_ptr(), 0, 0), WAIT_OBJECT_0 + 1)) >= 1);
            assert!(calls_in(WAIT, || assert_eq!(WaitForMultipleObjectsEx(2, both.as_ptr(), 1, 0, 0), WAIT_TIMEOUT)) >= 1);
            assert_ne!(SetEvent(event), 0);
            assert_eq!(WaitForMultipleObjectsEx(2, both.as_ptr(), 1, 0, 0), WAIT_OBJECT_0);
            // Three were released and two taken.
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_TIMEOUT);

            // A failure's error is the caller's to read, of a timed call and of a wait.
            SetLastError(0);
            assert_eq!(SetEvent(std::ptr::null_mut()), 0);
            assert_ne!(GetLastError(), 0);
            SetLastError(0);
            assert_eq!(WaitForSingleObject(std::ptr::null_mut(), 0), u32::MAX);
            assert_ne!(GetLastError(), 0);
            CloseHandle(semaphore);
            CloseHandle(event);
        }
    }

    /// A wait's time is the wait's own: none of it is added up, however
    /// long the wait (and whatever other tests wait for meanwhile).
    #[test]
    fn a_wait_is_counted_and_not_timed() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        let _one = armed();
        // SAFETY: an event of this test's own that nothing sets.
        unsafe {
            let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            assert!(!event.is_null());
            assert!(calls_in(WAIT, || assert_eq!(WaitForSingleObject(event, 30), WAIT_TIMEOUT)) >= 1);
            CloseHandle(event);
        }
        assert_eq!(CALLS[WAIT][1].load(Ordering::SeqCst), 0);
        let counted = take_counted();
        assert!(counted.waits >= 1, "{counted:?}");
    }

    /// Every way into the process's allocator is counted: an allocation,
    /// one zeroed and a reallocation as allocations, a release as one.
    /// (Other threads' can only add, so the counts are at least these.)
    #[test]
    fn the_allocators_calls_are_counted() {
        use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, realloc};
        let _one = armed();
        const N: u64 = 20_000;
        let heap = |i: usize| HEAP[i].load(Ordering::SeqCst);
        let layout = Layout::from_size_align(48, 8).unwrap();
        let mut blocks = Vec::with_capacity(N as usize);
        // SAFETY: blocks of a layout of this test's own, each released once with the layout it has.
        unsafe {
            let (allocs, frees) = (heap(0), heap(1));
            for _ in 0..N {
                blocks.push(alloc(layout));
            }
            assert!(heap(0) - allocs >= N, "allocations");
            let allocs = heap(0);
            for block in &mut blocks {
                *block = realloc(*block, layout, 96);
            }
            assert!(heap(0) - allocs >= N, "reallocations");
            let layout = Layout::from_size_align(96, 8).unwrap();
            for block in blocks.drain(..) {
                assert!(!block.is_null());
                dealloc(block, layout);
            }
            assert!(heap(1) - frees >= N, "releases");
            let allocs = heap(0);
            for _ in 0..N {
                blocks.push(alloc_zeroed(layout));
            }
            assert!(heap(0) - allocs >= N, "zeroed allocations");
            blocks.drain(..).for_each(|block| dealloc(block, layout));
        }
        let counted = take_counted();
        assert!(counted.heap[0] >= 3 * N && counted.heap[1] >= 2 * N, "{counted:?}");
    }

    /// A wait for one of the write trackers' locks is counted with its
    /// time, under its own name.
    #[test]
    fn lock_waits_are_counted_with_their_time() {
        let _one = armed();
        let _ = take_counted();
        assert_eq!(lock_wait(3, || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            7
        }), 7);
        lock_waited(0, 5_000_000);
        lock_waited(0, 1_000_000);
        let counted = take_counted();
        assert_eq!(LOCKS[0], "ranges");
        assert!(counted.locks[0].0 >= 2 && counted.locks[0].1 >= 6.0, "{counted:?}");
        assert_eq!(LOCKS[3], "guards");
        assert!(counted.locks[3].0 >= 1 && counted.locks[3].1 >= 20.0, "{counted:?}");
        // Taken: what is left is what other tests' threads waited since (none of them a second).
        assert!(LOCK_WAITS.iter().all(|l| l[1].load(Ordering::SeqCst) < 1_000_000_000));
    }

    #[test]
    fn refreshes_asked_for_add_up() {
        let _one = armed();
        refresh_asked(3_000_000);
        refresh_asked(500_000);
        // (Other tests' refreshes can only add.)
        assert!(take_counted().refresh_asked >= 3_500_000);
    }

    /// With the counting off nothing is added, by any of what is counted
    /// outside the wrappers (they cost a load each); and what was taken is
    /// gone (seen here, where no other test's thread adds meanwhile).
    #[test]
    fn nothing_is_counted_while_off_and_a_take_empties() {
        let _one = armed();
        struct BackOn;
        impl Drop for BackOn {
            fn drop(&mut self) {
                ON.0.store(true, Ordering::SeqCst);
            }
        }
        let _back_on = BackOn;
        // Something of each to take, counted while still on.
        heap_alloc();
        heap_free();
        (0..LOCKS.len()).for_each(|lock| lock_waited(lock, 1_000));
        refresh_asked(4096);
        ON.0.store(false, Ordering::SeqCst);
        let all = || {
            let mut all: Vec<u64> = HEAP.iter().map(|c| c.load(Ordering::SeqCst)).collect();
            all.extend(LOCK_WAITS.iter().flatten().map(|c| c.load(Ordering::SeqCst)));
            all.push(REFRESH_ASKED.load(Ordering::SeqCst));
            all.push(CALLS[FAULTS][0].load(Ordering::SeqCst));
            all
        };
        // Another test's thread that saw the counting on a moment ago may
        // still add its one: so a look that finds a change is taken again.
        let mut same = false;
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let before = all();
            drop(std::hint::black_box(vec![0u8; 100]));
            heap_alloc();
            heap_free();
            assert_eq!(lock_wait(3, || 7), 7);
            lock_waited(0, 1_000);
            refresh_asked(4096);
            assert_eq!(fault(|| 5), 5);
            let unchanged = all() == before;
            let _ = take_counted();
            let left = take_counted();
            if unchanged && (left.heap, left.locks, left.refresh_asked) == ([0; 2], [(0, 0.0); 4], 0) {
                same = true;
                break;
            }
        }
        assert!(same, "counted while off, or left after a take");
    }

    #[test]
    fn the_counted_lines_text_is_per_frame() {
        let counted = crate::framelog::Counted {
            wake: (400, 2.0),
            reset: (20, 0.5),
            waits: 1000,
            heap: [50_000, 49_000],
            locks: [(10, 1.0), (4, 0.2), (2, 0.1), (900, 120.0)],
            refresh_asked: 7_870_000_000,
        };
        assert_eq!(
            counted_text(&counted, 2.0),
            "SetEvent and ReleaseSemaphore 200 (1.00 ms), ResetEvent 10 (0.25 ms), waits on kernel objects 500 (not timed); \
             our allocator: 25000 allocations, 24500 releases; waits for the write trackers' locks: ranges 5 (0.50 ms), \
             journal_read 2 (0.10 ms), journal_note 1 (0.05 ms), guards 450 (60.00 ms); refreshes asked for 3935.0 MB"
        );
    }

    /// A mapping made outside the import table (`victory-hle`'s `wine_map`:
    /// the C library's `mmap` under Wine, PR #20) is counted in the map group
    /// while counting is on, and gives its answer through either way.
    #[test]
    fn a_host_mapping_is_counted_with_the_maps() {
        let _one = armed();
        struct BackOn;
        impl Drop for BackOn {
            fn drop(&mut self) {
                ON.0.store(true, Ordering::SeqCst);
            }
        }
        let _back_on = BackOn;
        let mut answer = 0;
        let n = calls_in(MAP, || answer = host_map(|| 41) + 1);
        assert_eq!(answer, 42);
        assert!(n >= 1, "counted in the map group");
        ON.0.store(false, Ordering::SeqCst);
        // Off: given through and not counted. (Another test's thread that saw the
        // counting on a moment ago may still add its one: a look that finds a
        // change is taken again, as above.)
        let mut uncounted = false;
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            if calls_in(MAP, || assert_eq!(host_map(|| 5), 5)) == 0 {
                uncounted = true;
                break;
            }
        }
        assert!(uncounted, "counted while off");
    }
}
