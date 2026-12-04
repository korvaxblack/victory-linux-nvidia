//! The one place host lists receive `ResourceBarrier`, for the reverse-engineering harness's frame records
//! (`crate::re_frame`, component D): the `ResourceBarrier` entry of the lists' own method table is replaced
//! in place, once per table, so every barrier recorded into a host list is seen, whoever of our layer issues
//! it. The tap hands the call on untouched, to the entry it took the place of.
//!
//! The list objects keep their table pointers. vkd3d-proton knows a list of its own by that pointer
//! (`d3d12_command_list_from_iface` answers null for any other table), and its `ExecuteCommandLists` reads
//! through that null: a list given a copied table (`super::hook`, as this tap did before) ended the title at
//! its first submission, a fault in d3d12core reading 0x2b28 (five runs of 2026-12-04; `record::execute` tells
//! of the same from the frame recorder). Our layer submits host lists at many places on many queues, so the
//! table pointer is never changed here, and nothing has to be undone where lists are submitted. Every list of
//! the class shares the table, so one patch taps them all.
//!
//! A list the frame recorder (`super::record`) has hooked points at a copy of its table; the copy's barrier
//! entry is the recorder's, which calls the entry of the list's own table: the tap. The tap is never put into
//! a copy, so each call is seen once, and the recorder records what it would without the tap.
//!
//! Nothing here runs unless `crate::re_frame` taps a list, which it does only while a run records frames
//! (`VICTORY_RE` with `VICTORY_RE_FRAME`): without them no table is touched.

use std::ffi::c_void;
use std::sync::RwLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::HRESULT;

use super::hook::{self, method};

type Ptr = *mut c_void;
type BarrierFn = unsafe extern "system" fn(Ptr, u32, *const D3D12_RESOURCE_BARRIER);
type ResetFn = unsafe extern "system" fn(Ptr, Ptr, Ptr) -> HRESULT;

const BARRIER: usize = method!(ID3D12GraphicsCommandList_Vtbl.ResourceBarrier);
const RESET: usize = method!(ID3D12GraphicsCommandList_Vtbl.Reset);

/// A method table the tap is in, and the entries it took the place of (0: that entry was left as it was).
#[derive(Clone, Copy)]
struct Tapped {
    table: usize,
    barrier: usize,
    reset: usize,
}

/// The tables seen. An entry is added before its table is changed, under the write lock: a call that comes
/// through a changed entry finds what to call.
static TABLES: RwLock<Vec<Tapped>> = RwLock::new(Vec::new());

/// The first table tapped (host lists have one), so that [`tap`] of a list is one load and a compare.
static FIRST: AtomicUsize = AtomicUsize::new(0);

/// Writes `value` at `at`, which may lie in a module's read-only data. False if the page cannot be made
/// writable (nothing is written then).
unsafe fn store(at: *mut usize, value: usize) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    let mut old = 0;
    // SAFETY: the caller's address of a live table entry; an aligned word is stored in one piece, so a thread
    // that calls through the table meanwhile reads the old entry or the new one.
    unsafe {
        if VirtualProtect(at.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
            return false;
        }
        (*at.cast::<AtomicUsize>()).store(value, Ordering::SeqCst);
        VirtualProtect(at.cast(), 8, old, &mut old);
    }
    true
}

/// Taps `ResourceBarrier` of the list's own method table, if it is not tapped yet. The list is not changed.
///
/// # Safety
/// `list` is a live `ID3D12GraphicsCommandList`.
pub(crate) unsafe fn tap(list: Ptr) {
    // SAFETY: a live COM object (the caller's word).
    unsafe {
        if hook::table(list) == FIRST.load(Ordering::Relaxed) {
            return;
        }
        // The list's own table, also where the frame recorder gave the list a copy.
        let table = hook::own_table(list);
        let known = |all: &[Tapped]| all.iter().any(|t| t.table == table);
        if known(&TABLES.read().unwrap_or_else(|e| e.into_inner())) {
            return;
        }
        let mut all = TABLES.write().unwrap_or_else(|e| e.into_inner());
        if known(&all) {
            return;
        }
        let entry = |slot: usize| (table as *mut usize).add(slot);
        let ours = |slot: usize, f: usize| *entry(slot) == f;
        let (barrier_fn, reset_fn) = (barrier as *const () as usize, reset as *const () as usize);
        // An entry that is the tap already (a table copied from a tapped one) stays: taking it for the entry
        // to call would have the tap call itself.
        all.push(Tapped {
            table,
            barrier: if ours(BARRIER, barrier_fn) { 0 } else { *entry(BARRIER) },
            reset: if ours(RESET, reset_fn) { 0 } else { *entry(RESET) },
        });
        let at = all.len() - 1;
        if all[at].barrier != 0 && !store(entry(BARRIER), barrier_fn) {
            all[at].barrier = 0;
            tracing::warn!("frame records: a host list's method table cannot be changed; its barriers are not recorded");
        }
        if all[at].reset != 0 && !store(entry(RESET), reset_fn) {
            all[at].reset = 0;
        }
        if all[at].barrier != 0 {
            let _ = FIRST.compare_exchange(0, table, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
}

/// The entry the tap took the place of in the list's own table. A table that is not known (a copy of a tapped
/// one that is none of `super::hook`'s) gets that of the first table: lists are of one class.
unsafe fn behind(this: Ptr, pick: fn(&Tapped) -> usize) -> usize {
    let all = TABLES.read().unwrap_or_else(|e| e.into_inner());
    let of = |table: usize| all.iter().find(|t| t.table == table).map(pick).filter(|&f| f != 0);
    // SAFETY: a live list, whose call came here.
    unsafe { of(hook::table(this)).or_else(|| of(hook::own_table(this))) }
        .or_else(|| all.iter().map(pick).find(|&f| f != 0))
        .unwrap_or(0)
}

/// The barriers of a call, as the harness is told them.
unsafe fn seen(this: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
    if n == 0 || all.is_null() {
        return;
    }
    // SAFETY: the caller of `ResourceBarrier` passes `n` barriers.
    let all = unsafe { std::slice::from_raw_parts(all, n as usize) };
    #[cfg(test)]
    tests::SEEN.with(|s| s.borrow_mut().push((this as usize, all.len())));
    crate::re_frame::host_barriers(this as usize, all);
}

/// `ResourceBarrier` of a tapped table: the harness is told, and the call goes on as it came.
unsafe extern "system" fn barrier(this: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
    // SAFETY: a list whose table's entry `tap` kept; it is a function of this type.
    unsafe {
        seen(this, n, all);
        let next = behind(this, |t| t.barrier);
        if next != 0 {
            std::mem::transmute::<usize, BarrierFn>(next)(this, n, all);
        }
    }
}

/// `Reset` of a tapped table: what the harness gathered of the list's last recording is dropped.
unsafe extern "system" fn reset(this: Ptr, allocator: Ptr, pso: Ptr) -> HRESULT {
    // SAFETY: as `barrier`.
    unsafe {
        let next = behind(this, |t| t.reset);
        let hr = if next != 0 {
            std::mem::transmute::<usize, ResetFn>(next)(this, allocator, pso)
        } else {
            windows::Win32::Foundation::E_FAIL
        };
        #[cfg(test)]
        tests::RESETS.with(|r| r.set(r.get() + 1));
        crate::re_frame::list_reset(this as usize);
        hr
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::super::hook::orig;
    use super::super::wire::{Barrier, Cmd, Wire};
    use super::*;

    thread_local! {
        pub(super) static SEEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
        /// Resets that came through the tap.
        pub(super) static RESETS: Cell<u32> = const { Cell::new(0) };
        /// What the stand-in list received, in the frame recorder's wire format.
        static GOT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        /// What a stand-in for the frame recorder's hook recorded.
        static RECORDED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    /// A stand-in for a host list: an object with a method table as long as `hook::install` reads.
    #[repr(C)]
    struct List {
        table: *const usize,
        own: *const usize,
    }

    /// The host's check of a list handed to its `ExecuteCommandLists`, as vkd3d-proton makes it: a list is
    /// its own only while it points at the class's table (`d3d12_command_list_from_iface`); for any other
    /// the host reads through null.
    fn host_knows(list: &List) -> bool {
        std::ptr::eq(list.table, list.own)
    }

    /// The deliberately broken tap of the identity test, which is the tap as it was: the list gets a copied
    /// table with the tap in it.
    unsafe fn tap_by_copy(list: Ptr) {
        static STATE: u8 = 0;
        // SAFETY: the test's list.
        unsafe {
            hook::install(list, (&raw const STATE).cast(), |t| t[BARRIER] = barrier as *const () as usize);
        }
    }

    /// The deliberately broken tap of the once-only test: on a list the frame recorder hooked, the tap also
    /// takes the barrier entry of the recorder's copy (as it did before), and calls the recorder's behind it.
    unsafe extern "system" fn tap_in_the_copy(this: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
        // SAFETY: a list of the test's with the recorder's stand-in hook.
        unsafe {
            seen(this, n, all);
            recorder_barrier(this, n, all);
        }
    }

    fn wire(n: u32, all: *const D3D12_RESOURCE_BARRIER) -> Vec<u8> {
        // SAFETY: the test passes `n` barriers.
        let all = unsafe { std::slice::from_raw_parts(all, n as usize) };
        let all = all
            .iter()
            .map(|b| {
                // SAFETY: the part of the union its type names; the pointers are only looked at.
                unsafe {
                    match b.Type {
                        D3D12_RESOURCE_BARRIER_TYPE_UAV => Barrier::Uav {
                            flags: b.Flags.0,
                            res: std::mem::transmute_copy::<_, usize>(&b.Anonymous.UAV.pResource) as u32,
                        },
                        _ => {
                            let t = &b.Anonymous.Transition;
                            Barrier::Transition {
                                flags: b.Flags.0,
                                res: std::mem::transmute_copy::<_, usize>(&t.pResource) as u32,
                                sub: t.Subresource,
                                before: t.StateBefore.0,
                                after: t.StateAfter.0,
                            }
                        }
                    }
                }
            })
            .collect();
        let mut bytes = Vec::new();
        Cmd::Barriers { all }.put(&mut bytes);
        bytes
    }

    unsafe extern "system" fn list_barrier(_: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
        GOT.with(|g| g.borrow_mut().extend(wire(n, all)));
    }

    /// A reset that sets the object's table pointer anew, as the system's lists do.
    unsafe extern "system" fn list_reset(this: Ptr, _: Ptr, _: Ptr) -> HRESULT {
        // SAFETY: one of the test's lists.
        unsafe {
            let list = this.cast::<List>();
            (*list).table = (*list).own;
        }
        HRESULT(7)
    }

    /// The frame recorder's barrier hook, as it works: the list's own first, then the call recorded.
    unsafe extern "system" fn recorder_barrier(this: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
        // SAFETY: a list with a shim.
        unsafe { (orig::<ID3D12GraphicsCommandList_Vtbl>(this).ResourceBarrier)(this, n, all) };
        RECORDED.with(|r| r.borrow_mut().extend(wire(n, all)));
    }

    /// The stand-in's method table: `hook::install` copies `PRE` words before a table and `SLOTS` from its
    /// start, which a host list's table in its DLL has behind it. All of them lie in this one allocation. (A
    /// table only a list long had the copy read the heap blocks beside it, and overlap the new shim where the
    /// allocator put it there: `copy_nonoverlapping`'s check ended the test on Windows CI, 2026-12-03.)
    fn table() -> &'static [usize] {
        let mut t = vec![0usize; hook::PRE + hook::SLOTS];
        t[hook::PRE + BARRIER] = list_barrier as *const () as usize;
        t[hook::PRE + RESET] = list_reset as *const () as usize;
        &Vec::leak(t)[hook::PRE..]
    }

    fn list_of(t: &'static [usize]) -> &'static mut List {
        Box::leak(Box::new(List { table: t.as_ptr(), own: t.as_ptr() }))
    }

    fn new_list() -> &'static mut List {
        list_of(table())
    }

    /// The whole allocation of a stand-in's table, as it is now.
    fn words(list: &List) -> Vec<usize> {
        // SAFETY: `table` made `PRE + SLOTS` words around `own`.
        unsafe { std::slice::from_raw_parts(list.own.sub(hook::PRE), hook::PRE + hook::SLOTS).to_vec() }
    }

    fn call_barrier(list: &mut List, all: &[D3D12_RESOURCE_BARRIER]) {
        // SAFETY: an entry of the method's type, in a table as long as a list's.
        unsafe {
            let f: BarrierFn = std::mem::transmute(*list.table.add(BARRIER));
            f((&raw mut *list).cast(), all.len() as u32, all.as_ptr());
        }
    }

    fn transition(res: usize, sub: u32, before: i32, after: i32) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: a pointer-sized field that is never used as an object here.
                    pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(res) },
                    Subresource: sub,
                    StateBefore: D3D12_RESOURCE_STATES(before),
                    StateAfter: D3D12_RESOURCE_STATES(after),
                }),
            },
        }
    }

    fn uav(res: usize) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    // SAFETY: as above.
                    pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(res) },
                }),
            },
        }
    }

    /// Seeded barrier calls, and a reset now and then, made on `list` through its table as a caller does.
    fn drive(list: &mut List, seed: u64) -> (Vec<u8>, u32) {
        GOT.with(|g| g.borrow_mut().clear());
        let this: Ptr = (&raw mut *list).cast();
        let mut state = seed | 1;
        let mut next = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let mut calls = 0;
        for _ in 0..3000 {
            // SAFETY: entries of the methods' types, in a table as long as a list's.
            unsafe {
                if next(40) == 0 {
                    let f: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> HRESULT =
                        std::mem::transmute(*list.table.add(RESET));
                    assert_eq!(f(this, std::ptr::null_mut(), std::ptr::null_mut()), HRESULT(7));
                    continue;
                }
                let all: Vec<D3D12_RESOURCE_BARRIER> = (0..next(4))
                    .map(|_| match next(3) {
                        0 => uav(next(5) as usize * 8),
                        _ => transition(8 + next(9) as usize * 8, next(4) as u32, next(64) as i32, next(64) as i32),
                    })
                    .collect();
                let f: BarrierFn = std::mem::transmute(*list.table.add(BARRIER));
                f(this, all.len() as u32, all.as_ptr());
                calls += u32::from(!all.is_empty());
            }
        }
        (GOT.with(|g| g.borrow().clone()), calls)
    }

    /// The off-switch proof at the list's boundary: what a list receives, written in the frame recorder's wire
    /// format, is byte for byte the same untapped and tapped, across resets; the tap saw every call once; and
    /// the list points at its own table throughout, which only the tap's two entries differ in.
    #[test]
    fn a_tapped_list_receives_what_an_untapped_one_does() {
        for seed in [1, 2, 3] {
            let (plain, calls) = drive(new_list(), seed);
            assert!(calls > 1000 && !plain.is_empty());
            let tapped = new_list();
            let this: Ptr = (&raw mut *tapped).cast();
            let before = words(tapped);
            // SAFETY: the test's list.
            unsafe {
                tap(this);
                assert!(host_knows(tapped) && !hook::ours(this), "the list keeps its own table");
                let after = words(tapped);
                tap(this);
                assert_eq!(words(tapped), after, "tapped once");
                let changed: Vec<usize> = (0..after.len()).filter(|&i| after[i] != before[i]).collect();
                assert_eq!(changed, [hook::PRE + RESET.min(BARRIER), hook::PRE + RESET.max(BARRIER)]);
                assert_eq!(after[hook::PRE + BARRIER], barrier as *const () as usize);
            }
            SEEN.with(|s| s.borrow_mut().clear());
            RESETS.with(|r| r.set(0));
            assert_eq!(drive(tapped, seed), (plain, calls));
            assert!(host_knows(tapped), "and keeps it across resets");
            assert!(RESETS.with(Cell::get) > 20, "resets come through the tap");
            let seen = SEEN.with(|s| s.borrow().clone());
            assert_eq!(seen.len() as u32, calls);
            assert!(seen.iter().all(|&(list, n)| list == this as usize && n > 0));
        }
    }

    /// The identity the host relies on: a tapped list is still one the host knows, and the test tells a tap
    /// that is not: with the tap as it was (a copied table), the host's check fails for the list.
    #[test]
    fn a_tapped_list_is_still_the_hosts_own() {
        let list = new_list();
        let this: Ptr = (&raw mut *list).cast();
        let own = list.table;
        // SAFETY: the test's lists.
        unsafe {
            tap(this);
            assert!(std::ptr::eq(list.table, own) && host_knows(list));
            SEEN.with(|s| s.borrow_mut().clear());
            call_barrier(list, &[uav(8)]);
            assert_eq!(SEEN.with(|s| s.borrow().clone()), [(this as usize, 1)], "and it is tapped");

            let broken = new_list();
            let this: Ptr = (&raw mut *broken).cast();
            tap_by_copy(this);
            SEEN.with(|s| s.borrow_mut().clear());
            call_barrier(broken, &[uav(8)]);
            assert_eq!(SEEN.with(|s| s.borrow().len()), 1, "the broken tap sees the call too");
            assert!(!host_knows(broken), "but the host no longer knows its list");
        }
    }

    /// Lists of a class share their table: one patch taps them all, also one never handed to `tap`, and each
    /// call is told with its own list.
    #[test]
    fn two_lists_of_one_table_are_tapped_by_one_patch() {
        let t = table();
        let (a, b) = (list_of(t), list_of(t));
        let (pa, pb): (Ptr, Ptr) = ((&raw mut *a).cast(), (&raw mut *b).cast());
        // SAFETY: the test's lists.
        unsafe { tap(pa) };
        let after = words(a);
        let tables = TABLES.read().unwrap().iter().filter(|x| x.table == t.as_ptr() as usize).count();
        assert_eq!(tables, 1);
        SEEN.with(|s| s.borrow_mut().clear());
        GOT.with(|g| g.borrow_mut().clear());
        call_barrier(b, &[uav(8), uav(16)]);
        call_barrier(a, &[uav(24)]);
        assert_eq!(SEEN.with(|s| s.borrow().clone()), [(pb as usize, 2), (pa as usize, 1)]);
        // SAFETY: as above.
        unsafe { tap(pb) };
        assert_eq!(words(b), after, "the second list's tap changes nothing");
        assert_eq!(TABLES.read().unwrap().iter().filter(|x| x.table == t.as_ptr() as usize).count(), 1);
        call_barrier(b, &[uav(32)]);
        assert_eq!(SEEN.with(|s| s.borrow().len()), 3, "and no call is told twice");
        let mut want = Vec::new();
        for all in [&[uav(8), uav(16)][..], &[uav(24)], &[uav(32)]] {
            want.extend(wire(all.len() as u32, all.as_ptr()));
        }
        assert_eq!(GOT.with(|g| g.borrow().clone()), want, "each list received its calls");
        assert!(host_knows(a) && host_knows(b));
    }

    /// A host list's table lies in its module's read-only data: such a table is tapped all the same, and is
    /// read-only again after.
    #[test]
    fn a_read_only_table_is_tapped_and_left_read_only() {
        use windows_sys::Win32::System::Memory::*;
        let bytes = (hook::PRE + hook::SLOTS) * 8;
        // SAFETY: fresh pages of the test's, long enough for the table; the queries are plain.
        unsafe {
            let pages = VirtualAlloc(std::ptr::null(), bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).cast::<usize>();
            assert!(!pages.is_null());
            let t = std::slice::from_raw_parts_mut(pages, hook::PRE + hook::SLOTS);
            t[hook::PRE + BARRIER] = list_barrier as *const () as usize;
            t[hook::PRE + RESET] = list_reset as *const () as usize;
            let mut old = 0;
            assert!(VirtualProtect(pages.cast(), bytes, PAGE_READONLY, &mut old) != 0);
            let protection = |at: *const usize| {
                let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                assert!(VirtualQuery(at.cast(), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) != 0);
                info.Protect
            };
            let list = list_of(&std::slice::from_raw_parts(pages, hook::PRE + hook::SLOTS)[hook::PRE..]);
            let (barrier_at, reset_at) = (list.own.add(BARRIER), list.own.add(RESET));
            assert_eq!(protection(barrier_at), PAGE_READONLY);
            tap((&raw mut *list).cast());
            assert_eq!(*barrier_at, barrier as *const () as usize);
            assert_eq!(*reset_at, reset as *const () as usize);
            assert_eq!((protection(barrier_at), protection(reset_at)), (PAGE_READONLY, PAGE_READONLY));
            SEEN.with(|s| s.borrow_mut().clear());
            GOT.with(|g| g.borrow_mut().clear());
            let all = [uav(8)];
            call_barrier(list, &all);
            assert_eq!(SEEN.with(|s| s.borrow().len()), 1);
            assert_eq!(GOT.with(|g| g.borrow().clone()), wire(1, all.as_ptr()));
            assert!(host_knows(list));
        }
    }

    /// Off means untouched: with the harness off (this process has no `VICTORY_RE`), every entry point of
    /// `crate::re_frame` that taps leaves the list and its table as they were, and the tap sees nothing.
    #[test]
    fn with_the_harness_off_no_table_is_touched() {
        use windows::core::Interface;
        let list = new_list();
        let this: Ptr = (&raw mut *list).cast();
        let before = words(list);
        // SAFETY: the object is only looked at by its address (the harness is off), and never released.
        let as_list = std::mem::ManuallyDrop::new(unsafe { ID3D12GraphicsCommandList::from_raw(this) });
        crate::re_frame::clamp(&as_list, 64);
        crate::re_frame::prelude(None, 1);
        crate::re_frame::sent(&[]);
        SEEN.with(|s| s.borrow_mut().clear());
        call_barrier(list, &[uav(8)]);
        assert_eq!(words(list), before);
        assert!(host_knows(list));
        assert_eq!(SEEN.with(|s| s.borrow().len()), 0);
        assert!(!TABLES.read().unwrap().iter().any(|t| t.table == list.own as usize));
    }

    /// With the frame recorder's hook on the list: the recorder records, in its wire format, exactly what it
    /// records without the tap, the list receives the same, and the tap saw every call once, whether the
    /// recorder hooked the list before the tap or after. The test tells a tap that sees calls twice: with the
    /// tap also in the recorder's copy, every call is seen two times.
    #[test]
    fn the_frame_recorder_records_the_same_with_the_tap_behind_it() {
        static STATE: u64 = 0;
        #[derive(Clone, Copy, PartialEq)]
        enum Tap {
            No,
            AfterTheRecorder,
            BeforeTheRecorder,
            AlsoInTheCopy,
        }
        let hooked = |how: Tap| {
            let list = new_list();
            let this: Ptr = (&raw mut *list).cast();
            // SAFETY: the test's list; entries of the methods' types.
            unsafe {
                if how == Tap::BeforeTheRecorder {
                    tap(this);
                }
                assert!(hook::install(this, (&raw const STATE).cast(), |t| {
                    t[BARRIER] = recorder_barrier as *const () as usize;
                }));
                let copy = words_of_copy(this);
                if how != Tap::No {
                    tap(this);
                    tap(this);
                }
                assert_eq!(words_of_copy(this), copy, "the recorder's copy is not changed");
                assert!(hook::ours(this), "and the list still points at it");
                if how == Tap::AlsoInTheCopy {
                    (hook::table(this) as *mut usize).add(BARRIER).write(tap_in_the_copy as *const () as usize);
                }
            }
            RECORDED.with(|r| r.borrow_mut().clear());
            SEEN.with(|s| s.borrow_mut().clear());
            // No resets: the recorder's own reset hook is what keeps its table, and is not part of this stand-in.
            GOT.with(|g| g.borrow_mut().clear());
            let mut calls = 0;
            for round in 0..500usize {
                let all = [transition(8 * (1 + round % 7), (round % 3) as u32, 4, 128), uav(8 * (round % 4))];
                call_barrier(list, &all[..1 + round % 2]);
                calls += 1;
            }
            let seen = SEEN.with(|s| s.borrow().len());
            (GOT.with(|g| g.borrow().clone()), RECORDED.with(|r| r.borrow().clone()), seen, calls)
        };
        let (got, recorded, seen, calls) = hooked(Tap::No);
        assert_eq!(seen, 0);
        assert!(!got.is_empty());
        assert_eq!(got, recorded);
        for how in [Tap::AfterTheRecorder, Tap::BeforeTheRecorder] {
            let (got_tapped, recorded_tapped, seen_tapped, _) = hooked(how);
            assert_eq!(got_tapped, got);
            assert_eq!(recorded_tapped, recorded);
            assert_eq!(seen_tapped, calls);
        }
        let (got_broken, recorded_broken, seen_broken, _) = hooked(Tap::AlsoInTheCopy);
        assert_eq!((got_broken, recorded_broken), (got, recorded));
        assert_eq!(seen_broken, 2 * calls, "the broken tap is told every call twice");
    }

    /// The copied table a hooked list points at, as it is now.
    unsafe fn words_of_copy(this: Ptr) -> Vec<usize> {
        // SAFETY: a list with a shim, whose table is `SLOTS` long.
        unsafe { std::slice::from_raw_parts(hook::table(this) as *const usize, hook::SLOTS).to_vec() }
    }
}
