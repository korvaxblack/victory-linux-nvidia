//! Linux's own tracking of writes to shared mappings, for the layer under
//! Wine (`notes/WRITE-TRACKING-PLAN.md`): `userfaultfd` write protection that
//! the kernel takes off by itself at a write (`UFFD_FEATURE_WP_ASYNC`, Linux
//! 6.7) and `PAGEMAP_SCAN`, which names the pages written since and protects
//! them again in the same walk. No signal, no fault of ours, no protection
//! call at a write.
//!
//! The numbers and structs are x86-64's, from the kernel's `linux/fs.h` and
//! `linux/userfaultfd.h`. Every call goes through the C library's `syscall`
//! ([`Sys`]): under Wine only the C library may make system calls, and the
//! program that uses this is a Windows one (`victory-hle`'s `wine_map` finds
//! the function); the tests here use the one this crate is linked with.
//!
//! The kernel keeps "written" in each page-table entry, so a write through
//! one address of a file's page is not seen at another address of it. The
//! [`Tracker`] knows every address that shows each page and tells a write at
//! all of them.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

/// The C library's `syscall` and `__errno_location`, by the host's calling
/// convention.
pub type Syscall = unsafe extern "sysv64" fn(i64, ...) -> i64;
pub type Errno = unsafe extern "sysv64" fn() -> *mut i32;

#[derive(Clone, Copy)]
pub struct Sys {
    pub syscall: Syscall,
    pub errno: Errno,
}

const SYS_CLOSE: i64 = 3;
const SYS_MMAP: i64 = 9;
const SYS_MUNMAP: i64 = 11;
const SYS_IOCTL: i64 = 16;
const SYS_MADVISE: i64 = 28;
const SYS_FTRUNCATE: i64 = 77;
const SYS_OPENAT: i64 = 257;
const SYS_MEMFD_CREATE: i64 = 319;
const SYS_USERFAULTFD: i64 = 323;

const O_CLOEXEC: usize = 0x8_0000;
const O_NONBLOCK: usize = 0x800;
const AT_FDCWD: usize = -100isize as usize;
const PROT_READ_WRITE: usize = 3;
const MAP_SHARED: usize = 1;
const MADV_DONTNEED: usize = 4;

/// Works with `vm.unprivileged_userfaultfd=0`: faults of the kernel's own
/// are not handed to us, and none are asked for.
const UFFD_USER_MODE_ONLY: usize = 1;
const UFFD_API: u64 = 0xaa;
const UFFD_FEATURE_WP_HUGETLBFS_SHMEM: u64 = 1 << 12;
const UFFD_FEATURE_WP_UNPOPULATED: u64 = 1 << 13;
const UFFD_FEATURE_WP_ASYNC: u64 = 1 << 15;
const UFFDIO_REGISTER_MODE_WP: u64 = 1 << 1;
const UFFDIO_WRITEPROTECT_MODE_WP: u64 = 1 << 0;

const PAGE_IS_WRITTEN: u64 = 1 << 1;
const PAGE_IS_PRESENT: u64 = 1 << 3;
/// Also what the kernel says of a page that is protected and not there.
const PAGE_IS_SWAPPED: u64 = 1 << 4;
const PM_SCAN_WP_MATCHING: u64 = 1 << 0;
/// A mapping in the range that is not tracked fails the call. Without it
/// the kernel passes such a mapping over and says nothing was written.
const PM_SCAN_CHECK_WPASYNC: u64 = 1 << 1;

#[repr(C)]
#[derive(Default)]
struct UffdioApi {
    api: u64,
    features: u64,
    ioctls: u64,
}

#[repr(C)]
struct UffdioRegister {
    start: u64,
    len: u64,
    mode: u64,
    ioctls: u64,
}

#[repr(C)]
struct UffdioWriteprotect {
    start: u64,
    len: u64,
    mode: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PageRegion {
    start: u64,
    end: u64,
    categories: u64,
}

#[repr(C)]
struct PmScanArg {
    size: u64,
    flags: u64,
    start: u64,
    end: u64,
    walk_end: u64,
    vec: u64,
    vec_len: u64,
    max_pages: u64,
    category_inverted: u64,
    category_mask: u64,
    category_anyof_mask: u64,
    return_mask: u64,
}

/// `_IOWR(kind, number, T)`.
const fn iowr<T>(kind: u8, number: u8) -> usize {
    3 << 30 | size_of::<T>() << 16 | (kind as usize) << 8 | number as usize
}
const UFFDIO_API: usize = iowr::<UffdioApi>(0xaa, 0x3f);
const UFFDIO_REGISTER: usize = iowr::<UffdioRegister>(0xaa, 0);
const UFFDIO_WRITEPROTECT: usize = iowr::<UffdioWriteprotect>(0xaa, 6);
const PAGEMAP_SCAN: usize = iowr::<PmScanArg>(b'f', 16);

impl Sys {
    /// One system call; the C library's `errno` if it fails.
    fn call(&self, number: i64, args: [usize; 6]) -> Result<usize, i32> {
        let [a, b, c, d, e, f] = args;
        // SAFETY: the C library's `syscall`, which takes the call's number and its arguments as
        // words; what each call does with them is its caller's to answer for.
        let got = unsafe { (self.syscall)(number, a, b, c, d, e, f) };
        // SAFETY: the C library's `errno` of this thread.
        if got == -1 { Err(unsafe { *(self.errno)() }) } else { Ok(got as usize) }
    }
}

/// The kernel's page.
const PAGE: usize = 4096;
/// The unit of the books: the console's page, 64 KiB. The title's views
/// begin and end on it, here and in the file.
pub const BLOCK: usize = 64 << 10;
/// All the parts of a block: a bit for each of its kernel pages.
pub const WHOLE: u16 = u16::MAX;
/// Addresses of one page of a file past which a write through one is told
/// there alone, as the guards have it (`victory-gpu`'s `MANY_VIEWS`): what a
/// title shows in very many places is what it shows where it has nothing.
pub const MANY: usize = 64;

/// What failed, and the kernel's error number.
pub type Failure = (&'static str, i32);

struct Shown {
    file: u64,
    offset: u64,
    /// Shown at another address too.
    shared: bool,
}

#[derive(Default)]
struct Books {
    /// The blocks shown, by address.
    at: BTreeMap<usize, Shown>,
    /// The addresses that show each block of each file.
    shows: HashMap<(u64, u64), Vec<usize>>,
    /// Parts of blocks to tell as written at their next asking: found
    /// written through another address, new there, or told by [`Tracker::told`].
    pending: BTreeMap<usize, u16>,
    /// [`Tracker::written`]'s lists, kept with their room from one asking
    /// to the next (per-frame review 2026-12-01): the blocks asked about,
    /// and the runs a scan names.
    blocks: Vec<usize>,
    found: Vec<(usize, usize)>,
}

impl Books {
    fn add(&mut self, at: usize, file: u64, offset: u64) {
        let all = self.shows.entry((file, offset)).or_default();
        all.push(at);
        let shared = all.len() > 1;
        if all.len() == 2 {
            let first = all[0];
            self.at.get_mut(&first).expect("in both books").shared = true;
        }
        self.at.insert(at, Shown { file, offset, shared });
    }

    /// Nothing is shown at `[at, at + len)` any more.
    fn forget(&mut self, at: usize, len: usize) {
        let gone: Vec<usize> = self.at.range(at..at + len).map(|(&block, _)| block).collect();
        for block in gone {
            let shown = self.at.remove(&block).expect("just found");
            self.pending.remove(&block);
            let key = (shown.file, shown.offset);
            let all = self.shows.get_mut(&key).expect("in both books");
            all.retain(|&other| other != block);
            match all[..] {
                [] => drop(self.shows.remove(&key)),
                [last] => self.at.get_mut(&last).expect("in both books").shared = false,
                _ => {}
            }
        }
    }

    /// The other addresses of the page shown at `block`.
    fn others(&self, block: usize) -> impl Iterator<Item = usize> + '_ {
        let all = self.at.get(&block).filter(|shown| shown.shared).and_then(|shown| self.shows.get(&(shown.file, shown.offset)));
        all.filter(|all| all.len() <= MANY).into_iter().flatten().copied().filter(move |&other| other != block)
    }

    /// The blocks shown in `[first, last)` and every other address of their
    /// pages, in order, each once, into `blocks` (emptied first).
    fn addresses_of(&self, first: usize, last: usize, blocks: &mut Vec<usize>) {
        blocks.clear();
        let mut shared = false;
        for (&block, shown) in self.at.range(first..last) {
            blocks.push(block);
            if shown.shared {
                shared = true;
                blocks.extend(self.others(block));
            }
        }
        // The blocks shown come in order, each once: only other addresses
        // put among them need the sort (per-frame review 2026-12-01).
        if shared {
            blocks.sort_unstable();
            blocks.dedup();
        }
    }

    /// `parts` of the block shown at `block` were written: to be told there
    /// and at every other address of the same page.
    fn mark(&mut self, block: usize, parts: u16) {
        if parts == 0 || !self.at.contains_key(&block) {
            return;
        }
        let others: Vec<usize> = self.others(block).collect();
        for at in others.into_iter().chain([block]) {
            *self.pending.entry(at).or_default() |= parts;
        }
    }
}

/// The bits of `block`'s parts that lie in `[start, end)`.
fn parts(block: usize, start: usize, end: usize) -> u16 {
    let (from, to) = (start.max(block), end.min(block + BLOCK));
    if from >= to {
        return 0;
    }
    let (a, b) = ((from - block) / PAGE, (to - block).div_ceil(PAGE));
    (((1u32 << (b - a)) - 1) << a) as u16
}

/// Which pages a scan names.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Named {
    /// Those the kernel calls written.
    Written,
    /// Those too that are not there: for a kernel that forgets "written" when it drops a page
    /// from the page tables, and when a view goes ([`Tracker::hide`]).
    WrittenOrAway,
}

/// Write tracking for the file pages shown with `mmap` in this process.
pub struct Tracker {
    sys: Sys,
    uffd: usize,
    pagemap: usize,
    named: Named,
    books: Mutex<Books>,
    /// Set at the first call the kernel refuses: from then on nothing is
    /// answered ([`Tracker::written`] says `None`) and nothing tracked.
    failed: OnceLock<Failure>,
}

impl Drop for Tracker {
    fn drop(&mut self) {
        for fd in [self.uffd, self.pagemap] {
            if fd != usize::MAX {
                let _ = self.sys.call(SYS_CLOSE, [fd, 0, 0, 0, 0, 0]);
            }
        }
    }
}

impl Tracker {
    /// Asks the kernel for what is needed and tries it on a file of its own
    /// ([`Tracker::try_kernel`]). The error names the step that failed.
    pub fn new(sys: Sys) -> Result<Tracker, Failure> {
        let mut tracker =
            Tracker { sys, uffd: usize::MAX, pagemap: usize::MAX, named: Named::Written, books: Mutex::default(), failed: OnceLock::new() };
        let flags = O_CLOEXEC | O_NONBLOCK | UFFD_USER_MODE_ONLY;
        tracker.uffd = sys.call(SYS_USERFAULTFD, [flags, 0, 0, 0, 0, 0]).map_err(|e| ("userfaultfd", e))?;
        let wanted = UFFD_FEATURE_WP_ASYNC | UFFD_FEATURE_WP_HUGETLBFS_SHMEM | UFFD_FEATURE_WP_UNPOPULATED;
        let mut api = UffdioApi { api: UFFD_API, features: wanted, ioctls: 0 };
        tracker.ioctl(tracker.uffd, UFFDIO_API, &mut api).map_err(|e| ("UFFDIO_API with asynchronous write protection of shared memory", e))?;
        if api.features & wanted != wanted {
            return Err(("the kernel's userfaultfd features", 0));
        }
        let path = c"/proc/self/pagemap".as_ptr() as usize;
        tracker.pagemap = sys.call(SYS_OPENAT, [AT_FDCWD, path, O_CLOEXEC, 0, 0, 0]).map_err(|e| ("opening /proc/self/pagemap", e))?;
        tracker.named = tracker.try_kernel()?;
        Ok(tracker)
    }

    fn ioctl<T>(&self, fd: usize, request: usize, arg: &mut T) -> Result<usize, i32> {
        self.sys.call(SYS_IOCTL, [fd, request, arg as *mut T as usize, 0, 0, 0])
    }

    /// Four pages of a file of our own, tracked: nothing is told before a
    /// write, a write is told once, and a written page the kernel drops from
    /// the page tables (as it does when memory is short) is still told. If
    /// only by counting every page that is not there as written, that is how
    /// this kernel is asked from now on.
    fn try_kernel(&self) -> Result<Named, Failure> {
        let sys = &self.sys;
        let len = 4 * PAGE;
        let fd = sys.call(SYS_MEMFD_CREATE, [c"victory-write-track".as_ptr() as usize, 1, 0, 0, 0, 0]).map_err(|e| ("memfd_create", e))?;
        let at = sys
            .call(SYS_FTRUNCATE, [fd, len, 0, 0, 0, 0])
            .and_then(|_| sys.call(SYS_MMAP, [0, len, PROT_READ_WRITE, MAP_SHARED, fd, 0]))
            .map_err(|e| ("mapping the trial file", e));
        let _ = sys.call(SYS_CLOSE, [fd, 0, 0, 0, 0, 0]);
        let at = at?;
        let named = |named: Named| {
            let mut pages = Vec::new();
            self.scan(at, at + len, true, named, |start, end, _| pages.extend((start..end).step_by(PAGE).map(|page| (page - at) / PAGE)))
                .map(|()| pages)
                .map_err(|e| ("PAGEMAP_SCAN", e))
        };
        // SAFETY: a page of the mapping just made.
        let write = |page: usize| unsafe { ((at + page * PAGE) as *mut u8).write_volatile(1) };
        let tried = (|| {
            self.watch(at, len)?;
            if !named(Named::Written)?.is_empty() {
                return Err(("pages nothing wrote are told as written", 0));
            }
            write(0);
            if named(Named::Written)? != [0] || !named(Named::Written)?.is_empty() {
                return Err(("a write is not told once", 0));
            }
            write(1);
            sys.call(SYS_MADVISE, [at, len, MADV_DONTNEED, 0, 0, 0]).map_err(|e| ("madvise", e))?;
            if named(Named::Written)? == [1] {
                return Ok(Named::Written);
            }
            if named(Named::WrittenOrAway)?.contains(&1) { Ok(Named::WrittenOrAway) } else { Err(("a written page dropped from the page tables is not told", 0)) }
        })();
        let _ = sys.call(SYS_MUNMAP, [at, len, 0, 0, 0, 0]);
        tried
    }

    /// Whether the kernel's "written" is enough (false: every page that is
    /// not there counts as written too, which copies more).
    pub fn exact(&self) -> bool {
        self.named == Named::Written
    }

    /// What the kernel refused, if anything: nothing is tracked any more.
    pub fn failure(&self) -> Option<Failure> {
        self.failed.get().copied()
    }

    fn fail(&self, what: &'static str, error: i32) {
        let _ = self.failed.set((what, error));
    }

    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tracks the mapping at `[at, at + len)`, protected: no page of it counts as written.
    fn watch(&self, at: usize, len: usize) -> Result<(), Failure> {
        let mut register = UffdioRegister { start: at as u64, len: len as u64, mode: UFFDIO_REGISTER_MODE_WP, ioctls: 0 };
        self.ioctl(self.uffd, UFFDIO_REGISTER, &mut register).map_err(|e| ("UFFDIO_REGISTER", e))?;
        let mut protect = UffdioWriteprotect { start: at as u64, len: len as u64, mode: UFFDIO_WRITEPROTECT_MODE_WP };
        self.ioctl(self.uffd, UFFDIO_WRITEPROTECT, &mut protect).map_err(|e| ("UFFDIO_WRITEPROTECT", e))?;
        Ok(())
    }

    /// The runs of pages of `[start, end)`, all of it tracked mappings, that
    /// `named` names, with what the kernel says of each run; `clear`:
    /// protected again in the same walk, so that the next scan names only
    /// what is written from now on.
    fn scan(&self, start: usize, end: usize, clear: bool, named: Named, mut found: impl FnMut(usize, usize, u64)) -> Result<(), i32> {
        let mut regions = [PageRegion::default(); 32];
        let (inverted, any) = match named {
            Named::Written => (0, PAGE_IS_WRITTEN),
            Named::WrittenOrAway => (PAGE_IS_PRESENT, PAGE_IS_WRITTEN | PAGE_IS_PRESENT),
        };
        let mut from = start;
        while from < end {
            let mut arg = PmScanArg {
                size: size_of::<PmScanArg>() as u64,
                flags: PM_SCAN_CHECK_WPASYNC | if clear { PM_SCAN_WP_MATCHING } else { 0 },
                start: from as u64,
                end: end as u64,
                walk_end: 0,
                vec: regions.as_mut_ptr() as u64,
                vec_len: regions.len() as u64,
                max_pages: 0,
                category_inverted: inverted,
                category_mask: 0,
                category_anyof_mask: any,
                return_mask: PAGE_IS_WRITTEN | PAGE_IS_PRESENT | PAGE_IS_SWAPPED,
            };
            let n = self.ioctl(self.pagemap, PAGEMAP_SCAN, &mut arg)?;
            for region in &regions[..n] {
                found(region.start as usize, region.end as usize, region.categories);
            }
            // (Where the walk stopped: short of the end if there were more runs than room.)
            if arg.walk_end as usize <= from {
                return Err(0);
            }
            from = arg.walk_end as usize;
        }
        Ok(())
    }

    /// Maps blocks of `file` (any number that stands for it alone) from
    /// `offset` on at `[at, at + len)` with `map`, which says whether it
    /// did, and tracks them. What is shown there is new: told whole at the
    /// next asking. Whether it is mapped.
    pub fn show(&self, at: usize, len: usize, file: u64, offset: u64, map: impl FnOnce() -> bool) -> bool {
        let mut books = self.books();
        // (Nothing should be shown there. If something is, it goes as by `hide`.)
        self.leave(&mut books, at, len);
        if !map() {
            return false;
        }
        if self.failure().is_some() {
            return true;
        }
        if !(at | len | offset as usize).is_multiple_of(BLOCK) {
            self.fail("a mapping that is not of whole blocks", 0);
        } else if let Err((what, error)) = self.watch(at, len) {
            self.fail(what, error);
        } else {
            for k in (0..len).step_by(BLOCK) {
                books.add(at + k, file, offset + k as u64);
                books.pending.insert(at + k, WHOLE);
            }
        }
        true
    }

    /// Takes the mapping at `[at, at + len)` away with `unmap`.
    pub fn hide<R>(&self, at: usize, len: usize, unmap: impl FnOnce() -> R) -> R {
        // (Held until the mapping is gone: no scan runs while mappings change.)
        let mut books = self.books();
        self.leave(&mut books, at, len);
        unmap()
    }

    /// What is shown at `[at, at + len)` is about to go. What was written
    /// through it and not asked about since is told at the other addresses of
    /// its pages: the kernel's note of it goes with the mapping.
    ///
    /// The blocks shown elsewhere too are looked at a run of them side by side
    /// at a time, one walk of the kernel's for the run, each run it names
    /// split into its blocks' parts as [`Tracker::written`] does (per-frame
    /// review 2026-12-01: a walk for every 64 KiB block before, at every
    /// show and hide). The walk does not clear, and the kernel says the same
    /// of each page whatever the walk's ends, so each block is marked with
    /// the parts it was marked with before. Only once the kernel refuses can
    /// it differ (blocks of the run ahead of the one refused are not marked
    /// now); nothing is told after a refusal ([`Tracker::written`] says
    /// `None` for good), so that is never seen.
    fn leave(&self, books: &mut Books, at: usize, len: usize) {
        let shared: Vec<usize> = books.at.range(at..at + len).filter(|(_, shown)| shown.shared).map(|(&block, _)| block).collect();
        let mut written: Vec<u16> = Vec::new();
        for run in shared.chunk_by(|a, b| a + BLOCK == *b) {
            if self.failure().is_some() {
                break;
            }
            let (first, last) = (run[0], run[run.len() - 1] + BLOCK);
            written.clear();
            written.resize(run.len(), 0);
            // (Protected and not there is clean: the protection is kept for a page that is dropped.)
            let scanned = self.scan(first, last, false, Named::WrittenOrAway, |start, end, is| {
                if is & PAGE_IS_WRITTEN != 0 || is & (PAGE_IS_PRESENT | PAGE_IS_SWAPPED) == 0 {
                    for block in (start.max(first) / BLOCK * BLOCK..end.min(last)).step_by(BLOCK) {
                        written[(block - first) / BLOCK] |= parts(block, start, end);
                    }
                }
            });
            match scanned {
                Ok(()) => {
                    for (&block, &parts) in run.iter().zip(&written) {
                        books.mark(block, parts);
                    }
                }
                Err(error) => self.fail("PAGEMAP_SCAN of a view that goes", error),
            }
        }
        books.forget(at, len);
    }

    /// `[at, at + len)` was written in a way the kernel does not see there
    /// (through a mapping that is not tracked): told at the next asking, at
    /// every address of its pages.
    pub fn told(&self, at: usize, len: usize) {
        let mut books = self.books();
        let blocks: Vec<usize> = books.at.range(at / BLOCK * BLOCK..at.saturating_add(len)).map(|(&block, _)| block).collect();
        for block in blocks {
            books.mark(block, parts(block, at, at.saturating_add(len)));
        }
    }

    /// The blocks of `[start, end)` written since each was last asked about
    /// here, through any address of their pages, or new, or [`told`]: block
    /// number (address / [`BLOCK`]) and parts, in order. What is not shown
    /// is not written. `None` if the kernel refused, now or before
    /// ([`Tracker::failure`]): nothing is known then.
    ///
    /// [`told`]: Tracker::told
    pub fn written(&self, start: usize, end: usize) -> Option<Vec<(usize, u16)>> {
        if self.failure().is_some() {
            return None;
        }
        let (first, last) = (start / BLOCK * BLOCK, end.div_ceil(BLOCK) * BLOCK);
        let mut books = self.books();
        // Every address of the range's pages: the kernel has a write at the address it went through.
        let (mut blocks, mut found) = (std::mem::take(&mut books.blocks), std::mem::take(&mut books.found));
        books.addresses_of(first, last, &mut blocks);
        for run in blocks.chunk_by(|a, b| a + BLOCK == *b) {
            found.clear();
            if let Err(error) = self.scan(run[0], run[run.len() - 1] + BLOCK, true, self.named, |start, end, _| found.push((start, end))) {
                self.fail("PAGEMAP_SCAN", error);
                return None;
            }
            for &(start, end) in &found {
                for block in (start / BLOCK * BLOCK..end).step_by(BLOCK) {
                    books.mark(block, parts(block, start, end));
                }
            }
        }
        (books.blocks, books.found) = (blocks, found);
        let written: Vec<(usize, u16)> = books.pending.range(first..last).map(|(&block, &parts)| (block / BLOCK, parts)).collect();
        for &(block, _) in &written {
            books.pending.remove(&(block * BLOCK));
        }
        Some(written)
    }

    /// `[at, at + len)` is given up whole, mappings and all.
    pub fn gone(&self, at: usize, len: usize) {
        self.books().forget(at, len);
    }
}

#[cfg(test)]
mod abi_tests {
    use super::*;

    /// The numbers of the kernel's headers (6.8's `linux/fs.h` and
    /// `linux/userfaultfd.h`), which carry the structs' sizes.
    #[test]
    fn requests_are_the_kernels() {
        assert_eq!(UFFDIO_API, 0xc018_aa3f);
        assert_eq!(UFFDIO_REGISTER, 0xc020_aa00);
        assert_eq!(UFFDIO_WRITEPROTECT, 0xc018_aa06);
        assert_eq!(PAGEMAP_SCAN, 0xc060_6610);
        assert_eq!(size_of::<PageRegion>(), 24);
    }

    #[test]
    fn parts_are_the_kernel_pages_of_a_block_in_a_range() {
        let block = 3 * BLOCK;
        assert_eq!(parts(block, block, block + BLOCK), WHOLE);
        assert_eq!(parts(block, 0, usize::MAX), WHOLE);
        assert_eq!(parts(block, block + PAGE, block + 2 * PAGE), 0b10);
        assert_eq!(parts(block, block + PAGE + 1, block + 2 * PAGE + 1), 0b110, "pages a range holds in part");
        assert_eq!(parts(block, block + BLOCK, block + 2 * BLOCK), 0);
        assert_eq!(parts(block, 0, block), 0);
    }

    /// `Tracker::written`'s blocks before the per-frame review of 2026-12-01:
    /// a list made anew, always sorted.
    fn old_addresses_of(books: &Books, first: usize, last: usize) -> Vec<usize> {
        let mut blocks: Vec<usize> = Vec::new();
        for (&block, shown) in books.at.range(first..last) {
            blocks.push(block);
            if shown.shared {
                blocks.extend(books.others(block));
            }
        }
        blocks.sort_unstable();
        blocks.dedup();
        blocks
    }

    /// Random books (blocks of a few files shown at random addresses, some
    /// at several, one at more than [`MANY`], some forgotten): the blocks
    /// asked about are those of before, into one list kept throughout.
    #[test]
    fn the_blocks_asked_about_are_as_before() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut rng = move |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut blocks = vec![5, 3, 3];
        let (mut alone, mut shared) = (0, 0);
        for _ in 0..40 {
            let mut books = Books::default();
            // One block of a file at more than MANY addresses, far up.
            for k in 0..=MANY {
                books.add((1000 + 2 * k) * BLOCK, 9, 0);
            }
            for _ in 0..rng(120) {
                let at = rng(200) * BLOCK;
                // (Few offsets now and then: many blocks shown at several addresses.)
                let offsets = if rng(3) == 0 { 4 } else { 40 };
                if !books.at.contains_key(&at) {
                    books.add(at, rng(3) as u64, (rng(offsets) * BLOCK) as u64);
                }
            }
            for _ in 0..rng(10) {
                let (at, blocks) = (rng(200) * BLOCK, 1 + rng(4));
                books.forget(at, blocks * BLOCK);
            }
            for _ in 0..100 {
                let (a, b) = (rng(1200), rng(1200));
                let (first, last) = (a.min(b) * BLOCK, a.max(b) * BLOCK);
                books.addresses_of(first, last, &mut blocks);
                assert_eq!(blocks, old_addresses_of(&books, first, last), "{first:#x}..{last:#x}");
                if books.at.range(first..last).any(|(_, shown)| shown.shared) {
                    shared += 1;
                } else {
                    alone += 1;
                }
            }
        }
        assert!(alone > 100 && shared > 100, "both ways looked at: {alone} alone, {shared} shared");
    }

    /// A kernel without it (too old, or a container that filters the call):
    /// no tracker, and the step that failed with the kernel's error.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_kernel_that_refuses_gives_no_tracker() {
        const ENOSYS: i32 = 38;
        extern "sysv64" fn refuse(_: i64) -> i64 {
            -1
        }
        extern "sysv64" fn errno() -> *mut i32 {
            static mut ERRNO: i32 = ENOSYS;
            &raw mut ERRNO
        }
        // SAFETY: called with more arguments than it reads, all in registers it leaves alone.
        let sys = Sys { syscall: unsafe { std::mem::transmute::<extern "sysv64" fn(i64) -> i64, Syscall>(refuse) }, errno };
        assert_eq!(Tracker::new(sys).err(), Some(("userfaultfd", ENOSYS)));
    }
}

/// Against the kernel this runs on (Linux 6.7 or later).
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn syscall(number: i64, ...) -> i64;
        fn __errno_location() -> *mut i32;
    }

    fn sys() -> Sys {
        // SAFETY: on x86-64 Linux the C calling convention is this one.
        unsafe {
            Sys {
                syscall: std::mem::transmute::<unsafe extern "C" fn(i64, ...) -> i64, Syscall>(syscall),
                errno: std::mem::transmute::<unsafe extern "C" fn() -> *mut i32, Errno>(__errno_location),
            }
        }
    }

    const MAP_PRIVATE_ANONYMOUS_FIXED: usize = 2 | 0x20 | 0x10;
    const MAP_FIXED: usize = 0x10;

    /// A tracker, files of sixteen blocks and room for 256 blocks of views of
    /// them: a reservation, as the title's spaces are under Wine.
    struct Rig {
        tracker: Tracker,
        files: Vec<usize>,
        space: usize,
    }

    impl Rig {
        fn new(files: usize) -> Rig {
            let sys = sys();
            let tracker = Tracker::new(sys).expect("write tracking on this kernel");
            let files = (0..files)
                .map(|_| {
                    let fd = sys.call(SYS_MEMFD_CREATE, [c"victory-test".as_ptr() as usize, 1, 0, 0, 0, 0]).unwrap();
                    sys.call(SYS_FTRUNCATE, [fd, 16 * BLOCK, 0, 0, 0, 0]).unwrap();
                    fd
                })
                .collect();
            let space = sys.call(SYS_MMAP, [0, 257 * BLOCK, 0, 2 | 0x20, usize::MAX, 0]).unwrap().next_multiple_of(BLOCK);
            Rig { tracker, files, space }
        }

        /// Shows `blocks` blocks of file `file` from block `from` on at
        /// block `slot` of the space: the address.
        fn show(&self, slot: usize, file: usize, from: usize, blocks: usize) -> usize {
            let (at, len, fd) = (self.space + slot * BLOCK, blocks * BLOCK, self.files[file]);
            let map = || sys().call(SYS_MMAP, [at, len, PROT_READ_WRITE, MAP_SHARED | MAP_FIXED, fd, from * BLOCK]) == Ok(at);
            assert!(self.tracker.show(at, len, fd as u64, (from * BLOCK) as u64, map));
            at
        }

        /// As Wine's decommit: fresh memory nothing can touch.
        fn hide(&self, at: usize, blocks: usize) {
            let unmap = || sys().call(SYS_MMAP, [at, blocks * BLOCK, 0, MAP_PRIVATE_ANONYMOUS_FIXED, usize::MAX, 0]);
            assert_eq!(self.tracker.hide(at, blocks * BLOCK, unmap), Ok(at));
        }

        /// What is told of `blocks` blocks at `at`: block (from `at`) and parts.
        fn written(&self, at: usize, blocks: usize) -> Vec<(usize, u16)> {
            let told = self.tracker.written(at, at + blocks * BLOCK).expect("tracked");
            told.into_iter().map(|(block, parts)| (block - at / BLOCK, parts)).collect()
        }
    }

    fn write(at: usize) {
        // SAFETY: a byte of a mapping a test made.
        unsafe { (at as *mut u8).write_volatile(1) };
    }

    #[test]
    fn what_is_shown_is_told_whole_once_and_then_what_is_written() {
        let rig = Rig::new(1);
        let at = rig.show(0, 0, 0, 3);
        assert_eq!(rig.written(at, 3), [(0, WHOLE), (1, WHOLE), (2, WHOLE)], "new there");
        assert_eq!(rig.written(at, 3), [], "pages never written are not told");
        // One byte: its 4 KiB page and no other.
        write(at + BLOCK + 5 * PAGE + 7);
        write(at + 2 * BLOCK + 15 * PAGE);
        assert_eq!(rig.written(at, 3), [(1, 1 << 5), (2, 1 << 15)]);
        assert_eq!(rig.written(at, 3), [], "asked and cleared");
        write(at + BLOCK + 5 * PAGE);
        // Read, not written.
        // SAFETY: a byte of the mapping.
        unsafe { ((at + PAGE) as *const u8).read_volatile() };
        assert_eq!(rig.written(at, 3), [(1, 1 << 5)], "written again after the clearing");
        // A range that begins and ends inside blocks is its blocks.
        write(at + 3 * PAGE);
        assert_eq!(rig.written(at + PAGE, 1), [(0, 1 << 3)]);
    }

    #[test]
    fn a_write_through_one_address_is_told_at_every_address() {
        let rig = Rig::new(1);
        // Block 2 of the file at three addresses, the third inside a longer view.
        let (a, b) = (rig.show(0, 0, 2, 1), rig.show(8, 0, 2, 1));
        let c = rig.show(20, 0, 1, 3) + BLOCK;
        assert_eq!(rig.written(rig.space, 32).len(), 5, "all new");
        write(a + 9 * PAGE);
        // SAFETY: the same byte through another view.
        assert_eq!(unsafe { ((c + 9 * PAGE) as *const u8).read_volatile() }, 1);
        // Asked at one of the others first: its asking clears the kernel's note, and the
        // address written through and the third are still told.
        assert_eq!(rig.written(b, 1), [(0, 1 << 9)]);
        assert_eq!(rig.written(c - BLOCK, 3), [(1, 1 << 9)]);
        assert_eq!(rig.written(a, 1), [(0, 1 << 9)]);
        for at in [a, b, c] {
            assert_eq!(rig.written(at, 1), [], "each once");
        }
        // A block beside it in the file is another page.
        write(c + BLOCK);
        assert_eq!((rig.written(a, 1), rig.written(b, 1), rig.written(c, 2)), (vec![], vec![], vec![(1, 1)]));
    }

    #[test]
    fn a_range_spans_mappings_of_several_files_and_what_is_not_shown() {
        let rig = Rig::new(2);
        // Blocks of two files side by side, a gap, and one more view; another view of the
        // second file's block far away.
        let at = rig.show(0, 0, 0, 2);
        rig.show(2, 1, 7, 1);
        rig.show(3, 0, 9, 2);
        rig.show(6, 0, 12, 1);
        let far = rig.show(100, 1, 7, 1);
        assert_eq!(rig.written(at, 8), [(0, WHOLE), (1, WHOLE), (2, WHOLE), (3, WHOLE), (4, WHOLE), (6, WHOLE)]);
        assert_eq!(rig.written(far, 1), [(0, WHOLE)]);
        write(at + BLOCK + PAGE);
        write(far + 2 * PAGE);
        write(at + 6 * BLOCK);
        assert_eq!(rig.written(at, 8), [(1, 1 << 1), (2, 1 << 2), (6, 1)], "one asking over all of it");
        assert_eq!(rig.written(far, 1), [(0, 1 << 2)]);
        // More runs of written pages (40) than one call of the kernel's has room for.
        for page in (0..80).step_by(2) {
            write(at + page / 16 * BLOCK + page % 16 * PAGE);
        }
        assert_eq!(rig.written(at, 8), (0..5).map(|block| (block, 0x5555)).collect::<Vec<_>>());
        assert_eq!(rig.written(at, 8), []);
    }

    #[test]
    fn a_view_that_goes_tells_its_writes_at_the_others() {
        let rig = Rig::new(1);
        let (a, b, alone) = (rig.show(0, 0, 4, 1), rig.show(8, 0, 4, 1), rig.show(16, 0, 5, 1));
        rig.written(rig.space, 32);
        write(b + 3 * PAGE);
        write(alone);
        rig.hide(b, 1);
        rig.hide(alone, 1);
        assert_eq!(rig.written(a, 1), [(0, 1 << 3)], "written through the view that went");
        assert_eq!(rig.written(rig.space, 32), [], "and nothing where nothing is shown");
        // One that was never written, never asked about, read or not: nothing to tell.
        let b = rig.show(8, 0, 4, 1);
        // SAFETY: a byte of the mapping.
        unsafe { (b as *const u8).read_volatile() };
        rig.hide(b, 1);
        let b = rig.show(8, 0, 4, 1);
        rig.hide(b, 1);
        assert_eq!(rig.written(a, 1), []);
        // Shown again there: new there, not at the other.
        let b = rig.show(8, 0, 4, 1);
        assert_eq!((rig.written(a, 1), rig.written(b, 1)), (vec![], vec![(0, WHOLE)]));
        // Another block shown over it with no word of its going: the same.
        write(b + 6 * PAGE);
        assert_eq!(rig.show(8, 0, 9, 1), b);
        assert_eq!((rig.written(a, 1), rig.written(b, 1)), (vec![(0, 1 << 6)], vec![(0, WHOLE)]));
    }

    #[test]
    fn what_is_told_counts_at_every_address() {
        let rig = Rig::new(1);
        let (a, b) = (rig.show(0, 0, 0, 2), rig.show(8, 0, 1, 1));
        rig.written(rig.space, 32);
        // Written through a mapping the tracker does not know (the runtime's own view).
        rig.tracker.told(a + BLOCK + 2 * PAGE + 9, PAGE);
        rig.tracker.told(rig.space + 40 * BLOCK, BLOCK);
        assert_eq!(rig.written(b, 1), [(0, 0b1100)]);
        assert_eq!(rig.written(rig.space, 64), [(1, 0b1100)]);
    }

    /// What the review could not read: a protection change (Wine's, at a
    /// commit or a `VirtualProtect`) keeps the kernel's notes, and so does a
    /// page dropped from the page tables, written or not.
    #[test]
    fn notes_outlive_protection_changes_and_dropped_pages() {
        const SYS_MPROTECT: i64 = 10;
        const MADV_PAGEOUT: usize = 21;
        let rig = Rig::new(1);
        let at = rig.show(0, 0, 0, 1);
        rig.written(at, 1);
        write(at + PAGE);
        for protection in [1, PROT_READ_WRITE] {
            sys().call(SYS_MPROTECT, [at, BLOCK, protection, 0, 0, 0]).unwrap();
        }
        assert_eq!(rig.written(at, 1), [(0, 1 << 1)]);
        write(at + 2 * PAGE);
        sys().call(SYS_MADVISE, [at, BLOCK, MADV_DONTNEED, 0, 0, 0]).unwrap();
        let told = rig.written(at, 1);
        assert!(told.len() == 1 && told[0].1 & 1 << 2 != 0, "{told:x?}");
        assert!(told[0].1 == 1 << 2 || !rig.tracker.exact(), "{told:x?}");
        // SAFETY: bytes of the mapping.
        (0..16).for_each(|page| unsafe { ((at + page * PAGE) as *const u8).read_volatile(); });
        rig.written(at, 1);
        write(at + 3 * PAGE);
        let _ = sys().call(SYS_MADVISE, [at, BLOCK, MADV_PAGEOUT, 0, 0, 0]);
        let told = rig.written(at, 1);
        assert!(told.len() == 1 && told[0].1 & 1 << 3 != 0, "{told:x?}");
    }

    /// The kernel's own writes (a file read into the memory) are writes.
    #[test]
    fn a_write_of_the_kernels_is_told() {
        let rig = Rig::new(1);
        let at = rig.show(0, 0, 0, 1);
        rig.written(at, 1);
        let zero = sys().call(SYS_OPENAT, [AT_FDCWD, c"/dev/zero".as_ptr() as usize, 0, 0, 0, 0]).unwrap();
        assert_eq!(sys().call(0, [zero, at + 6 * PAGE + 100, 2 * PAGE, 0, 0, 0]), Ok(2 * PAGE));
        assert_eq!(rig.written(at, 1), [(0, 0b111 << 6)]);
    }

    /// A mapping changed behind the tracker's back is not tracked any more,
    /// and the kernel would pass it over in silence: the tracker must say it
    /// knows nothing, for good, not that nothing was written.
    #[test]
    fn a_mapping_lost_behind_its_back_ends_the_tracking() {
        let rig = Rig::new(1);
        let at = rig.show(0, 0, 0, 2);
        rig.written(at, 2);
        let fd = rig.files[0];
        assert_eq!(sys().call(SYS_MMAP, [at + BLOCK, BLOCK, PROT_READ_WRITE, MAP_SHARED | MAP_FIXED, fd, 0]), Ok(at + BLOCK));
        write(at + BLOCK);
        assert_eq!(rig.tracker.written(at, at + 2 * BLOCK), None);
        assert_eq!(rig.tracker.failure(), Some(("PAGEMAP_SCAN", 1)));
        assert_eq!(rig.tracker.written(at, at + BLOCK), None, "for good");
        // Views still come and go.
        rig.hide(at, 2);
        rig.show(0, 0, 0, 1);
        // And a view that is not of whole blocks is refused the same way.
        let rig = Rig::new(1);
        let at = rig.space + 3 * BLOCK;
        assert!(rig.tracker.show(at, PAGE, 9, 0, || sys().call(SYS_MMAP, [at, PAGE, 3, MAP_SHARED | MAP_FIXED, rig.files[0], 0]).is_ok()));
        assert_eq!(rig.tracker.failure(), Some(("a mapping that is not of whole blocks", 0)));
    }

    /// A page shown at more than [`MANY`] addresses: each address for
    /// itself, as the guards have it.
    #[test]
    fn a_page_at_very_many_addresses_is_told_where_it_is_written() {
        let rig = Rig::new(1);
        let all: Vec<usize> = (0..=MANY).map(|slot| rig.show(2 * slot, 0, 0, 1)).collect();
        rig.written(rig.space, 256);
        write(all[3]);
        assert_eq!(rig.written(rig.space, 256), [(6, 1)]);
        // One fewer, and they are looked at together again.
        rig.hide(all[MANY], 1);
        write(all[3]);
        assert_eq!(rig.written(all[0], 1), [(0, 1)]);
        assert_eq!(rig.written(rig.space, 256).len(), MANY - 1);
    }

    /// The gate, against the kernel: threads that write a page through any
    /// of its addresses and then ask at their own are always told, whatever
    /// the others ask and clear meanwhile; a fifth view comes and goes.
    #[test]
    fn no_write_through_another_address_is_lost_between_askers() {
        const THREADS: usize = 4;
        const BLOCKS: usize = 4;
        let rig = Rig::new(1);
        let views: Vec<usize> = (0..THREADS).map(|t| rig.show(t * 8, 0, 0, BLOCKS)).collect();
        let (rig, views) = (&rig, &views);
        std::thread::scope(|s| {
            s.spawn(move || {
                for round in 0..2000 {
                    let block = round % BLOCKS;
                    let at = rig.show(64 + block, 0, block, 1);
                    write(at + 15 * PAGE);
                    rig.hide(at, 1);
                    // (Nothing else writes a block's last page, and no other thread asks here.)
                    let told = rig.written(views[0] + block * BLOCK, 1);
                    assert!(told.len() == 1 && told[0].1 & 1 << 15 != 0, "round {round}, through a view that went: {told:x?}");
                }
            });
            for t in 1..THREADS {
                s.spawn(move || {
                    let mut seed = t as u64 * 7919 + 1;
                    let mut next = |n: usize| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        (seed >> 33) as usize % n
                    };
                    for round in 0..20_000 {
                        let (through, block, page) = (views[next(THREADS)], next(BLOCKS), next(15));
                        let (from, blocks) = (next(block + 1), 1 + next(BLOCKS - block));
                        write(through + block * BLOCK + page * PAGE + t);
                        let told = rig.written(views[t] + from * BLOCK, block - from + blocks);
                        let parts = told.iter().find(|w| w.0 == block - from).map_or(0, |w| w.1);
                        assert!(parts & 1 << page != 0, "round {round}: block {block} page {page} through {through:x}: {told:x?}");
                    }
                });
            }
        });
        assert_eq!(rig.tracker.failure(), None);
    }

    /// `Tracker::written` before the per-frame review of 2026-12-01 (its
    /// lists made anew at each asking, the blocks always sorted).
    fn old_written(tracker: &Tracker, start: usize, end: usize) -> Option<Vec<(usize, u16)>> {
        if tracker.failure().is_some() {
            return None;
        }
        let (first, last) = (start / BLOCK * BLOCK, end.div_ceil(BLOCK) * BLOCK);
        let mut books = tracker.books();
        // Every address of the range's pages: the kernel has a write at the address it went through.
        let mut blocks: Vec<usize> = Vec::new();
        for (&block, shown) in books.at.range(first..last) {
            blocks.push(block);
            if shown.shared {
                blocks.extend(books.others(block));
            }
        }
        blocks.sort_unstable();
        blocks.dedup();
        for run in blocks.chunk_by(|a, b| a + BLOCK == *b) {
            let mut found: Vec<(usize, usize)> = Vec::new();
            if let Err(error) = tracker.scan(run[0], run[run.len() - 1] + BLOCK, true, tracker.named, |start, end, _| found.push((start, end))) {
                tracker.fail("PAGEMAP_SCAN", error);
                return None;
            }
            for (start, end) in found {
                for block in (start / BLOCK * BLOCK..end).step_by(BLOCK) {
                    books.mark(block, parts(block, start, end));
                }
            }
        }
        let written: Vec<(usize, u16)> = books.pending.range(first..last).map(|(&block, &parts)| (block / BLOCK, parts)).collect();
        for &(block, _) in &written {
            books.pending.remove(&(block * BLOCK));
        }
        Some(written)
    }

    /// Twin rigs, the same random shows (a block at several addresses
    /// among them), hides, writes and tellings on both: what `written`
    /// tells of the one, the old `written` told of the other, every time.
    #[test]
    fn what_is_told_is_as_before() {
        const SLOTS: usize = 28;
        for seed in [1_u64, 0x9e37_79b9_7f4a_7c15, 0xdead_beef] {
            let (old, new) = (Rig::new(2), Rig::new(2));
            let mut state = seed;
            let mut rng = move |n: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % n as u64) as usize
            };
            // Which slots show something (only those can be written).
            let mut shown = [false; SLOTS];
            let told = |rig: &Rig, answer: Option<Vec<(usize, u16)>>| {
                answer.map(|told| told.into_iter().map(|(block, parts)| (block - rig.space / BLOCK, parts)).collect::<Vec<_>>())
            };
            let mut shared = 0;
            for step in 0..600 {
                match rng(10) {
                    0..=2 => {
                        let (slot, file, from, blocks) = (rng(SLOTS - 4), rng(2), rng(12), 1 + rng(4));
                        for rig in [&old, &new] {
                            rig.show(slot, file, from, blocks);
                        }
                        shown[slot..slot + blocks].fill(true);
                    }
                    3 => {
                        let (slot, blocks) = (rng(SLOTS - 3), 1 + rng(3));
                        for rig in [&old, &new] {
                            rig.hide(rig.space + slot * BLOCK, blocks);
                        }
                        shown[slot..slot + blocks].fill(false);
                    }
                    4..=6 => {
                        let (slot, page, byte) = (rng(SLOTS), rng(16), rng(PAGE));
                        if shown[slot] {
                            for rig in [&old, &new] {
                                write(rig.space + slot * BLOCK + page * PAGE + byte);
                            }
                        }
                    }
                    7 => {
                        let (at, len) = (rng(SLOTS * BLOCK), rng(3 * BLOCK));
                        for rig in [&old, &new] {
                            rig.tracker.told(rig.space + at, len);
                        }
                    }
                    _ => {
                        let (at, len) = (rng(SLOTS * BLOCK), rng(6 * BLOCK));
                        let (first, last) = ((new.space + at) / BLOCK * BLOCK, (new.space + at + len).div_ceil(BLOCK) * BLOCK);
                        shared += usize::from(new.tracker.books().at.range(first..last).any(|(_, shown)| shown.shared));
                        let was = told(&old, old_written(&old.tracker, old.space + at, old.space + at + len));
                        let now = told(&new, new.tracker.written(new.space + at, new.space + at + len));
                        assert_eq!(was, now, "seed {seed:#x}, step {step}: {at:#x} {len:#x}");
                    }
                }
            }
            let was = told(&old, old_written(&old.tracker, old.space, old.space + SLOTS * BLOCK));
            assert_eq!(was, told(&new, new.tracker.written(new.space, new.space + SLOTS * BLOCK)), "seed {seed:#x}, all of it");
            assert!(shared > 10, "blocks shown at several addresses were asked about: {shared}");
            assert_eq!((old.tracker.failure(), new.tracker.failure()), (None, None));
        }
    }

    /// `Tracker::leave` before the per-frame review of 2026-12-01: a walk of
    /// the kernel's for each block shown at another address too.
    fn old_leave(tracker: &Tracker, books: &mut Books, at: usize, len: usize) {
        let shared: Vec<usize> = books.at.range(at..at + len).filter(|(_, shown)| shown.shared).map(|(&block, _)| block).collect();
        for block in shared {
            if tracker.failure().is_some() {
                break;
            }
            let mut written = 0;
            // (Protected and not there is clean: the protection is kept for a page that is dropped.)
            let scanned = tracker.scan(block, block + BLOCK, false, Named::WrittenOrAway, |start, end, is| {
                if is & PAGE_IS_WRITTEN != 0 || is & (PAGE_IS_PRESENT | PAGE_IS_SWAPPED) == 0 {
                    written |= parts(block, start, end);
                }
            });
            match scanned {
                Ok(()) => books.mark(block, written),
                Err(error) => tracker.fail("PAGEMAP_SCAN of a view that goes", error),
            }
        }
        books.forget(at, len);
    }

    /// `Tracker::show`, as it is, with [`old_leave`].
    fn old_show(tracker: &Tracker, at: usize, len: usize, file: u64, offset: u64, map: impl FnOnce() -> bool) -> bool {
        let mut books = tracker.books();
        old_leave(tracker, &mut books, at, len);
        if !map() {
            return false;
        }
        if tracker.failure().is_some() {
            return true;
        }
        if !(at | len | offset as usize).is_multiple_of(BLOCK) {
            tracker.fail("a mapping that is not of whole blocks", 0);
        } else if let Err((what, error)) = tracker.watch(at, len) {
            tracker.fail(what, error);
        } else {
            for k in (0..len).step_by(BLOCK) {
                books.add(at + k, file, offset + k as u64);
                books.pending.insert(at + k, WHOLE);
            }
        }
        true
    }

    /// `Tracker::hide`, as it is, with [`old_leave`].
    fn old_hide<R>(tracker: &Tracker, at: usize, len: usize, unmap: impl FnOnce() -> R) -> R {
        let mut books = tracker.books();
        old_leave(tracker, &mut books, at, len);
        unmap()
    }

    /// What a rig's books hold to be told, by address in its space, and what
    /// its tracker refused.
    fn left(rig: &Rig) -> (Vec<(usize, u16)>, Option<Failure>) {
        let pending = rig.tracker.books().pending.iter().map(|(&at, &parts)| (at - rig.space, parts)).collect();
        (pending, rig.tracker.failure())
    }

    /// The runs of two or more blocks side by side, shown at another address
    /// too, in `[at, at + len)` of a rig's books.
    fn shared_runs(rig: &Rig, at: usize, len: usize) -> usize {
        let books = rig.tracker.books();
        let shared: Vec<usize> = books.at.range(at..at + len).filter(|(_, shown)| shown.shared).map(|(&block, _)| block).collect();
        shared.chunk_by(|a, b| a + BLOCK == *b).filter(|run| run.len() > 1).count()
    }

    /// Twin rigs, one with the old `leave`: the same random shows (over
    /// what is shown too), hides, writes (a page's last byte and the next
    /// page's first among them: one run of the kernel's over two blocks),
    /// pages dropped, tellings and askings on both. After every show and
    /// hide both books hold the same to tell, and every asking tells the
    /// same. Then a view whose mapping was lost behind the tracker's back
    /// goes in a run of blocks shown elsewhere: both refuse the same way and
    /// tell nothing from then on.
    #[test]
    fn a_view_that_goes_leaves_what_it_left_before() {
        const SLOTS: usize = 40;
        let mut runs = 0;
        for seed in [7_u64, 0x2545_f491_4f6c_dd1d, 0x9e37_79b9_7f4a_7c15, 0xdead_beef] {
            let (old, new) = (Rig::new(2), Rig::new(2));
            let mut state = seed;
            let mut rng = move |n: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % n as u64) as usize
            };
            let mut shown = [false; SLOTS];
            let show = |rig: &Rig, old: bool, slot: usize, file: usize, from: usize, blocks: usize| {
                let (at, len, fd) = (rig.space + slot * BLOCK, blocks * BLOCK, rig.files[file]);
                let map = || sys().call(SYS_MMAP, [at, len, PROT_READ_WRITE, MAP_SHARED | MAP_FIXED, fd, from * BLOCK]) == Ok(at);
                let (file, offset) = (fd as u64, (from * BLOCK) as u64);
                assert!(if old { old_show(&rig.tracker, at, len, file, offset, map) } else { rig.tracker.show(at, len, file, offset, map) });
            };
            let hide = |rig: &Rig, old: bool, slot: usize, blocks: usize| {
                let (at, len) = (rig.space + slot * BLOCK, blocks * BLOCK);
                let unmap = || sys().call(SYS_MMAP, [at, len, 0, MAP_PRIVATE_ANONYMOUS_FIXED, usize::MAX, 0]);
                let unmapped = if old { old_hide(&rig.tracker, at, len, unmap) } else { rig.tracker.hide(at, len, unmap) };
                assert_eq!(unmapped, Ok(at));
            };
            for step in 0..1500 {
                match rng(16) {
                    0..=3 => {
                        // Two files of sixteen blocks: views of the same blocks are many.
                        let (slot, file, from, blocks) = (rng(SLOTS - 6), rng(2), rng(10), 1 + rng(6));
                        runs += shared_runs(&new, new.space + slot * BLOCK, blocks * BLOCK);
                        show(&old, true, slot, file, from, blocks);
                        show(&new, false, slot, file, from, blocks);
                        shown[slot..slot + blocks].fill(true);
                        assert_eq!(left(&old), left(&new), "seed {seed:#x}, step {step}: show");
                    }
                    4..=5 => {
                        let (slot, blocks) = (rng(SLOTS - 5), 1 + rng(5));
                        runs += shared_runs(&new, new.space + slot * BLOCK, blocks * BLOCK);
                        hide(&old, true, slot, blocks);
                        hide(&new, false, slot, blocks);
                        shown[slot..slot + blocks].fill(false);
                        assert_eq!(left(&old), left(&new), "seed {seed:#x}, step {step}: hide");
                    }
                    6..=10 => {
                        let (slot, page, byte) = (rng(SLOTS), rng(16), rng(PAGE));
                        // Now and then the last byte of a block and the first of the next.
                        let across = rng(4) == 0 && slot + 1 < SLOTS && shown[slot + 1];
                        if shown[slot] {
                            for rig in [&old, &new] {
                                if across {
                                    write(rig.space + slot * BLOCK + BLOCK - 1);
                                    write(rig.space + (slot + 1) * BLOCK);
                                } else {
                                    write(rig.space + slot * BLOCK + page * PAGE + byte);
                                }
                            }
                        }
                    }
                    11 => {
                        // Pages dropped from the page tables (counted as written when a view goes).
                        let (slot, page, pages) = (rng(SLOTS), rng(16), 1 + rng(20));
                        if shown[slot..(slot + (page + pages).div_ceil(16)).min(SLOTS)].iter().all(|&s| s) {
                            for rig in [&old, &new] {
                                let at = rig.space + slot * BLOCK + page * PAGE;
                                sys().call(SYS_MADVISE, [at, pages * PAGE, MADV_DONTNEED, 0, 0, 0]).unwrap();
                            }
                        }
                    }
                    12 => {
                        let (at, len) = (rng(SLOTS * BLOCK), rng(3 * BLOCK));
                        for rig in [&old, &new] {
                            rig.tracker.told(rig.space + at, len);
                        }
                    }
                    _ => {
                        let (at, len) = (rng(SLOTS * BLOCK), rng(8 * BLOCK));
                        let answer = |rig: &Rig| {
                            let told = rig.tracker.written(rig.space + at, rig.space + at + len).expect("tracked");
                            told.into_iter().map(|(block, parts)| (block - rig.space / BLOCK, parts)).collect::<Vec<_>>()
                        };
                        assert_eq!(answer(&old), answer(&new), "seed {seed:#x}, step {step}: {at:#x} {len:#x}");
                    }
                }
            }
            assert_eq!(left(&old), left(&new), "seed {seed:#x}");
            assert_eq!((old.tracker.failure(), new.tracker.failure()), (None, None));
            // A run of three blocks shown elsewhere too, the middle one's mapping lost behind
            // the tracker's back: the kernel refuses the walk, the same way for both.
            for (rig, old) in [(&old, true), (&new, false)] {
                show(rig, old, 0, 0, 0, 3);
                show(rig, old, 10, 0, 0, 3);
                write(rig.space + 2 * BLOCK + 3 * PAGE);
                let at = rig.space + 11 * BLOCK;
                assert_eq!(sys().call(SYS_MMAP, [at, BLOCK, PROT_READ_WRITE, MAP_SHARED | MAP_FIXED, rig.files[1], 0]), Ok(at));
                hide(rig, old, 10, 3);
            }
            assert_eq!(old.tracker.failure(), Some(("PAGEMAP_SCAN of a view that goes", 1)));
            assert_eq!(old.tracker.failure(), new.tracker.failure());
            for rig in [&old, &new] {
                assert_eq!(rig.tracker.written(rig.space, rig.space + SLOTS * BLOCK), None);
            }
        }
        assert!(runs > 100, "views went where runs of blocks were shown elsewhere too: {runs}");
    }
}
