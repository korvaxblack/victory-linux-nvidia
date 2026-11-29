//! Counts of the kernel calls that Wine makes expensive, in every build
//! (`VICTORY_WINE_COUNT=1`; phase 0.4 of `notes/MERGE-PLAN.md`): changes of
//! protection, questions about the address space, write-watch asks, views
//! mapped and unmapped, memory reserved and let go, and the access faults
//! our handler looks at (the guards', `crate::watch`). Each group's calls
//! and their time go into the frame log (`VICTORY_FRAMELOG`, `crate::framelog`)
//! and into a log line a second.
//!
//! How: the entries of our own import table for the functions in [`TABLE`]
//! point at wrappers, and the title's imports of them are bound to the
//! wrappers ([`import`]), as the diagnostics timeline does for waits
//! (`timeline/hooks.rs`). A wrapper reads the clock twice around the real
//! call (tens of nanoseconds; the calls take microseconds under Wine). A
//! call through `GetProcAddress` is not counted.
//!
//! Off without the variable: nothing is wrapped. Off with a timeline
//! (`VICTORY_TIMELINE`, diagnostics builds), which wraps some of the same
//! functions.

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

/// Whether the wrappers are in.
static ON: AtomicBool = AtomicBool::new(false);

/// Per group: calls, and their time in clock ticks.
static CALLS: [[AtomicU64; 2]; GROUPS.len()] = [const { [const { AtomicU64::new(0) }; 2] }; GROUPS.len()];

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
        ON.store(true, Ordering::SeqCst);
        tracing::info!(changed, "VICTORY_WINE_COUNT=1: kernel calls on memory are counted");
    });
    true
}

/// Whether the counts are taken.
pub(crate) fn on() -> bool {
    ON.load(Ordering::Relaxed)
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

/// The log line of a window of `frames` frames, from [`take`]'s counts.
pub(crate) fn line(counts: &[(u64, f64); GROUPS.len()], frames: f64) {
    let parts: Vec<String> = GROUPS
        .iter()
        .zip(counts)
        .map(|(name, (calls, ms))| format!("{name} {:.0} ({:.2} ms)", *calls as f64 / frames, ms / frames))
        .collect();
    tracing::info!("kernel calls on memory per frame (VICTORY_WINE_COUNT=1): {}", parts.join(", "));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_in_order_and_each_name_once() {
        for (i, (name, _, group)) in TABLE.iter().enumerate() {
            assert_eq!(*name, wrapper_name(i), "entry {i}");
            assert_ne!(wrapper(i), 0);
            assert!(*group < GROUPS.len());
            assert_eq!(TABLE.iter().filter(|t| t.0 == *name).count(), 1, "{name}");
        }
    }

    /// The wrappers in, as `VICTORY_WINE_COUNT=1` puts them (once for the
    /// test binary; other tests' calls are counted too, which changes
    /// nothing they see), and this module's tests one at a time: [`take`]
    /// empties the counts that the others look at.
    fn armed() -> std::sync::MutexGuard<'static, ()> {
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: the test binary's own image.
            let changed = unsafe { wrap_imports() };
            assert!(changed > 0, "no entry of the import table was wrapped");
            ON.store(true, Ordering::SeqCst);
        });
        guard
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
        assert!(CALLS.iter().all(|c| c[1].load(Ordering::SeqCst) < frequency()), "taken");
    }
}
