//! The one place host lists receive `ResourceBarrier`, for the reverse-engineering harness's frame records
//! (`crate::re_frame`, component D): a list the harness has seen gets that method tapped through the hook table
//! (`super::hook`), so every barrier recorded into it is seen, whoever of our layer issues it. The tap hands the
//! call on untouched.
//!
//! A list the frame recorder (`super::record`) has hooked already keeps its table; the tap takes the barrier
//! entry of that table and calls the recorder's behind it, so both see the call and the recorder records what
//! it would without the tap.
//!
//! Nothing here runs unless `crate::re_frame` taps a list, which it does only while a run records frames
//! (`VICTORY_RE` with `VICTORY_RE_FRAME`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::RwLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::HRESULT;

use super::hook::{self, method, orig};

type Ptr = *mut c_void;
type BarrierFn = unsafe extern "system" fn(Ptr, u32, *const D3D12_RESOURCE_BARRIER);

const BARRIER: usize = method!(ID3D12GraphicsCommandList_Vtbl.ResourceBarrier);
const RESET: usize = method!(ID3D12GraphicsCommandList_Vtbl.Reset);

/// What a table of ours has for its state: by its address a tapped list of ours is told from one the frame
/// recorder hooked.
static MINE: u8 = 0;

/// For tables that are not ours (the frame recorder's): the barrier entry the tap took the place of.
static BEHIND: RwLock<Option<HashMap<usize, usize>>> = RwLock::new(None);

fn patch(t: &mut [usize; hook::SLOTS]) {
    t[BARRIER] = barrier as *const () as usize;
    t[RESET] = reset as *const () as usize;
}

/// Taps the list's `ResourceBarrier`, if it is not tapped yet.
///
/// # Safety
/// `list` is a live `ID3D12GraphicsCommandList` that no other thread records into now.
pub(crate) unsafe fn tap(list: Ptr) {
    // SAFETY: a live COM object (the caller's word); a shim's table is ours to change, and the entries put in
    // are of the methods' types.
    unsafe {
        if !hook::ours(list) {
            hook::install(list, (&raw const MINE).cast(), patch);
            return;
        }
        if std::ptr::eq(hook::state::<u8>(list), &raw const MINE) {
            return;
        }
        let table = hook::table(list);
        let entry = (table as *mut usize).add(BARRIER);
        if *entry == behind as *const () as usize {
            return;
        }
        let mut all = BEHIND.write().unwrap_or_else(|e| e.into_inner());
        all.get_or_insert_with(HashMap::new).insert(table, *entry);
        *entry = behind as *const () as usize;
    }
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

/// `ResourceBarrier` of a list with a table of ours.
unsafe extern "system" fn barrier(this: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
    // SAFETY: a list with a shim of ours; the call goes on as it came.
    unsafe {
        seen(this, n, all);
        (orig::<ID3D12GraphicsCommandList_Vtbl>(this).ResourceBarrier)(this, n, all);
    }
}

/// `ResourceBarrier` of a list whose table is the frame recorder's: on to the recorder's entry.
unsafe extern "system" fn behind(this: Ptr, n: u32, all: *const D3D12_RESOURCE_BARRIER) {
    // SAFETY: a list whose table's entry `tap` kept; it is a function of this type.
    unsafe {
        seen(this, n, all);
        let table = hook::table(this);
        let next = BEHIND.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|all| all.get(&table).copied());
        match next {
            Some(next) => std::mem::transmute::<usize, BarrierFn>(next)(this, n, all),
            None => (orig::<ID3D12GraphicsCommandList_Vtbl>(this).ResourceBarrier)(this, n, all),
        }
    }
}

/// `Reset` of a list with a table of ours: a reset sets the list's table pointer anew (as `record::list_reset`
/// finds), so the tap is put back; what the harness gathered of the list's last recording is dropped.
unsafe extern "system" fn reset(this: Ptr, allocator: Ptr, pso: Ptr) -> HRESULT {
    // SAFETY: a list with a shim of ours.
    unsafe {
        let table = hook::table(this);
        let hr = (orig::<ID3D12GraphicsCommandList_Vtbl>(this).Reset)(this, allocator, pso);
        hook::again(this, table, patch);
        crate::re_frame::list_reset(this as usize);
        hr
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::super::wire::{Barrier, Cmd, Wire};
    use super::*;

    thread_local! {
        pub(super) static SEEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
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

    fn new_list() -> &'static mut List {
        let t = table();
        Box::leak(Box::new(List { table: t.as_ptr(), own: t.as_ptr() }))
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
    /// format, is byte for byte the same untapped and tapped, across resets; and the tap saw every call.
    #[test]
    fn a_tapped_list_receives_what_an_untapped_one_does() {
        for seed in [1, 2, 3] {
            let (plain, calls) = drive(new_list(), seed);
            assert!(calls > 1000 && !plain.is_empty());
            let tapped = new_list();
            let this: Ptr = (&raw mut *tapped).cast();
            // SAFETY: the test's list.
            unsafe {
                tap(this);
                assert!(hook::ours(this));
                let table = hook::table(this);
                tap(this);
                assert_eq!(hook::table(this), table, "tapped once");
            }
            SEEN.with(|s| s.borrow_mut().clear());
            assert_eq!(drive(tapped, seed), (plain, calls));
            // SAFETY: as above.
            assert!(unsafe { hook::ours(this) }, "the tap is back after every reset");
            let seen = SEEN.with(|s| s.borrow().clone());
            assert_eq!(seen.len() as u32, calls);
            assert!(seen.iter().all(|&(list, n)| list == this as usize && n > 0));
        }
    }

    /// With the frame recorder's hook on the list: the recorder records, in its wire format, exactly what it
    /// records without the tap, the list receives the same, and the tap saw every call.
    #[test]
    fn the_frame_recorder_records_the_same_with_the_tap_behind_it() {
        static STATE: u64 = 0;
        let hooked = |tapped: bool| {
            let list = new_list();
            let this: Ptr = (&raw mut *list).cast();
            // SAFETY: the test's list; entries of the methods' types.
            unsafe {
                assert!(hook::install(this, (&raw const STATE).cast(), |t| {
                    t[BARRIER] = recorder_barrier as *const () as usize;
                }));
                if tapped {
                    tap(this);
                    tap(this);
                }
            }
            RECORDED.with(|r| r.borrow_mut().clear());
            SEEN.with(|s| s.borrow_mut().clear());
            // No resets: the recorder's own reset hook is what keeps its table, and is not part of this stand-in.
            let this_list = list;
            GOT.with(|g| g.borrow_mut().clear());
            let mut calls = 0;
            for round in 0..500usize {
                let all = [transition(8 * (1 + round % 7), (round % 3) as u32, 4, 128), uav(8 * (round % 4))];
                let n = 1 + round % 2;
                // SAFETY: as in `drive`.
                unsafe {
                    let f: BarrierFn = std::mem::transmute(*this_list.table.add(BARRIER));
                    f(this, n as u32, all.as_ptr());
                }
                calls += 1;
            }
            let seen = SEEN.with(|s| s.borrow().len());
            (GOT.with(|g| g.borrow().clone()), RECORDED.with(|r| r.borrow().clone()), seen, calls)
        };
        let (got, recorded, seen, calls) = hooked(false);
        assert_eq!(seen, 0);
        assert_eq!(got, recorded);
        let (got_tapped, recorded_tapped, seen_tapped, _) = hooked(true);
        assert_eq!(got_tapped, got);
        assert_eq!(recorded_tapped, recorded);
        assert_eq!(seen_tapped, calls);
    }
}
