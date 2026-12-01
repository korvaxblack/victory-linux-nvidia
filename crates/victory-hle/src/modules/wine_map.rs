//! Under Wine with `VICTORY_WINE_MAP=1` (off by default; unset or any other
//! value: views in placeholders, as on Windows): the title's physical pages
//! shown by the host kernel's own `mmap`, not as views. Read by `xmem`.
//! From anoyarou/VIctory-RDNA4-linux `94530f03` (where it is on by default);
//! the port's plan is `notes/WINE-MAP-PORT-PLAN.md`.
//!
//! The title shows its pages one 64 KiB view at a time, 3,000 to 5,500
//! mapping calls a second in the world, with 50,000 and more views there.
//! Wine's server keeps a process's views in a list and walks all of it for
//! every view mapped (`is_valid_view_addr`) and most of it for every view
//! unmapped (`find_mapped_view`), while the calling thread holds the one lock
//! of the address space that every fault, protection change, query and
//! write-watch asking of the process takes too (ntdll's `virtual_mutex`). A
//! map and unmap of one view took 7 microseconds with no other view there,
//! 253 with 60,000 and 498 with 120,000 (RDNA4's `tests/fixtures/wine-bench`);
//! in the title's first scene the calls took 800 to 1,000 ms of every second
//! there (768 -> 13 ms with this, RDNA4 runs 10 and 11).
//!
//! Here the server is not asked. Where the host would have a placeholder the
//! reservation is a plain one ([`Spaces`]); a page is shown by mapping the
//! section's file there with `mmap` (the descriptor is the server's own, from
//! `wine_server_handle_to_fd`: the same pages as any view of the section)
//! and then committing the range, which under Wine changes its books and the
//! protection and nothing else; it is taken away by decommitting, which maps
//! fresh inaccessible memory there. Protection changes, queries and faults
//! go through Wine as before; a query says such a page is private memory,
//! not a view, so the GPU side is told where these reservations are
//! (`victory_gpu::title_view_space`).
//!
//! `mmap` is the C library's, found in this process: Wine lets system calls
//! through only from there (syscall user dispatch; one made from our own code
//! would be taken for a Windows one).
//!
//! With `VICTORY_WRITE_TRACK=scan` as well (off by default; the plan is
//! `notes/WRITE-TRACKING-PLAN.md`): the host's kernel notes the writes to the
//! pages shown this way ([`Tracker`], through the C library's `syscall`), and
//! the GPU side asks it which were written in place of guarding them
//! (`victory_gpu::WriteTrack`). If the kernel refuses, at the start or at any
//! call after, the guards answer as before.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

use victory_core::linux_abi::{Errno, Sys, Syscall, Tracker};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_WRITE, MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE,
    MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_NOACCESS,
    PAGE_READONLY, PAGE_READWRITE, SEC_COMMIT, UnmapViewOfFile, VirtualAlloc, VirtualFree,
    VirtualProtect, VirtualQuery,
};

type Mmap = unsafe extern "sysv64" fn(*mut c_void, usize, i32, i32, i32, i64) -> *mut c_void;
type Close = unsafe extern "sysv64" fn(i32) -> i32;
type HandleToFd = unsafe extern "C" fn(HANDLE, u32, *mut i32, *mut u32) -> i32;

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;
const MAP_FIXED: i32 = 0x10;

struct Direct {
    mmap: Mmap,
    close: Close,
    handle_to_fd: HandleToFd,
    sys: Sys,
    /// The kernel's note of the writes to what is shown ([`track`]).
    track: Option<Tracker>,
}

/// What is needed, if all of it is there and a page shown this way reads and
/// writes the section's bytes ([`probe`]).
static DIRECT: LazyLock<Option<Direct>> = LazyLock::new(|| {
    // Read here: only `VICTORY_WINE_MAP=1` shows pages this way. Asked first,
    // so that without it nothing below runs (no look at the host's processes).
    if !asked(std::env::var_os("VICTORY_WINE_MAP").as_deref()) {
        return None;
    }
    if !super::xmem::on_wine() {
        tracing::warn!("VICTORY_WINE_MAP=1 is for Wine: title pages are shown as views");
        return None;
    }
    let began = std::time::Instant::now();
    let found = find().and_then(|direct| probe(&direct).map(|()| direct));
    let ms = began.elapsed().as_millis() as u64;
    match found {
        Ok(mut direct) => {
            tracing::info!(ms, "title pages are shown with the host's mmap, beside Wine's server (VICTORY_WINE_MAP=1)");
            direct.track = track(direct.sys);
            Some(direct)
        }
        Err(why) => {
            tracing::warn!(ms, why, "VICTORY_WINE_MAP=1: the host's mmap cannot be used; title pages are shown as views");
            None
        }
    }
});

/// Whether the switch's value asks for pages shown this way: `1` only.
fn asked(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// Whether pages are shown this way.
pub(crate) fn on() -> bool {
    DIRECT.is_some()
}

/// The kernel's tracking of writes to the pages shown, if
/// `VICTORY_WRITE_TRACK=scan` asks for it and this kernel has it (Linux 6.7
/// or later, and a C library whose `syscall` Wine lets through); the GPU side
/// is told to ask it. Otherwise the pages are guarded, as before.
fn track(sys: Sys) -> Option<Tracker> {
    if std::env::var_os("VICTORY_WRITE_TRACK").is_none_or(|v| v != "scan") {
        return None;
    }
    match Tracker::new(sys) {
        Ok(tracker) => {
            let exact = tracker.exact();
            tracing::info!(exact, "writes to title pages are noted by the host's kernel, not by guards (VICTORY_WRITE_TRACK=scan)");
            victory_gpu::use_write_track(victory_gpu::WriteTrack { written, told });
            Some(tracker)
        }
        Err((step, errno)) => {
            tracing::warn!(step, errno, "VICTORY_WRITE_TRACK=scan: the host's kernel cannot note writes to title pages; they are guarded");
            None
        }
    }
}

fn tracker() -> Option<&'static Tracker> {
    DIRECT.as_ref()?.track.as_ref()
}

/// For `victory_gpu::WriteTrack`: what the kernel says was written of
/// `[start, end)`. Only of a range in which there is nothing but pages shown
/// here ([`Spaces::only_views`]); `None` else, and when the kernel refused.
fn written(start: usize, end: usize) -> Option<Vec<(usize, u16)>> {
    let tracker = tracker()?;
    if !spaces().only_views(start, end) {
        return None;
    }
    let written = tracker.written(start, end);
    if let (None, Some((step, errno))) = (&written, tracker.failure()) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(step, errno, "the host's kernel notes writes to title pages no more; they are guarded from here on (VICTORY_WRITE_TRACK=scan)")
        });
    }
    written
}

/// For `victory_gpu::WriteTrack`: written by a way the kernel does not see.
fn told(at: usize, len: usize) {
    if let Some(tracker) = tracker() {
        tracker.told(at, len);
    }
}

/// A file of the host's, by its path there.
fn host_file(path: &str) -> std::io::Result<Vec<u8>> {
    // (Wine's name for a host path whatever the prefix's drives; then the usual drive.)
    std::fs::read(format!(r"\\?\unix{}", path.replace('/', "\\")))
        .or_else(|_| std::fs::read(format!("Z:{}", path.replace('/', "\\"))))
}

/// A folder of the host's, by its path there: its entries' names.
fn host_folder(path: &str) -> Vec<String> {
    let names = |folder: String| -> Option<Vec<String>> {
        Some(
            std::fs::read_dir(folder)
                .ok()?
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect(),
        )
    };
    names(format!(r"\\?\unix{}", path.replace('/', "\\")))
        .or_else(|| names(format!("Z:{}", path.replace('/', "\\"))))
        .unwrap_or_default()
}

/// This process's memory map as the host has it (`/proc/<pid>/maps`).
///
/// Wine's server opens the files, so `/proc/self` is the server; and nothing
/// tells a Windows program its host process. A file of our own is mapped,
/// and the process that has it in its map is this one.
fn own_maps() -> Result<String, &'static str> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Memory::FILE_MAP_READ;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.subsec_nanos());
    let name = format!("victory-wine-map-{}-{nanos:08x}.tmp", std::process::id());
    let path = std::env::temp_dir().join(&name);
    std::fs::write(&path, [0u8; 4096]).map_err(|_| "the marker file was not written")?;
    let found = (|| {
        let file = std::fs::File::open(&path).map_err(|_| "the marker file was not opened")?;
        // SAFETY: a read-only mapping of a file of ours, and a view of it, both let go below.
        let (section, view) = unsafe {
            let section = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            );
            (
                section,
                if section.is_null() {
                    std::ptr::null_mut()
                } else {
                    MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0).Value
                },
            )
        };
        let own = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let processes: Vec<String> = host_folder("/proc")
            .into_iter()
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            .collect();
        let maps_of = |pid: &String| {
            host_file(&format!("/proc/{pid}/maps"))
                .ok()
                .map(|m| String::from_utf8_lossy(&m).into_owned())
        };
        let ours = |pid: &String| maps_of(pid).filter(|maps| maps.contains(&name));
        // Those that run our program first; then any.
        let named = |pid: &&String| {
            host_file(&format!("/proc/{pid}/cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&own))
        };
        let found = if view.is_null() {
            Err("the marker file was not mapped")
        } else {
            processes
                .iter()
                .filter(named)
                .find_map(ours)
                .or_else(|| processes.iter().find_map(ours))
                .ok_or("this process was not found in the host's /proc")
        };
        // SAFETY: ours, from above.
        unsafe {
            if !view.is_null() {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view });
            }
            if !section.is_null() {
                CloseHandle(section);
            }
        }
        found
    })();
    let _ = std::fs::remove_file(&path);
    found
}

/// One line of `/proc/<pid>/maps`: start, end, executable, file offset, path.
fn mapping(line: &str) -> Option<(usize, usize, bool, usize, &str)> {
    let mut parts = line.splitn(6, ' ');
    let (range, perms, offset) = (parts.next()?, parts.next()?, parts.next()?);
    let path = parts.nth(2)?.trim();
    let (start, end) = range.split_once('-')?;
    Some((
        usize::from_str_radix(start, 16).ok()?,
        usize::from_str_radix(end, 16).ok()?,
        perms.contains('x'),
        usize::from_str_radix(offset, 16).ok()?,
        path,
    ))
}

/// The values of the functions `names` in the dynamic symbols of `elf` (a
/// 64-bit little-endian shared object), in order.
fn symbols(elf: &[u8], names: &[&str]) -> Option<Vec<usize>> {
    let u16_at =
        |at: usize| Some(u16::from_le_bytes(elf.get(at..at + 2)?.try_into().ok()?) as usize);
    let u32_at =
        |at: usize| Some(u32::from_le_bytes(elf.get(at..at + 4)?.try_into().ok()?) as usize);
    let u64_at =
        |at: usize| Some(u64::from_le_bytes(elf.get(at..at + 8)?.try_into().ok()?) as usize);
    if elf.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let (sections, each, count) = (u64_at(0x28)?, u16_at(0x3a)?, u16_at(0x3c)?);
    const DYNSYM: usize = 11;
    let table = (0..count)
        .map(|i| sections + i * each)
        .find(|&s| u32_at(s + 4) == Some(DYNSYM))?;
    let (at, bytes, link, entry) = (
        u64_at(table + 0x18)?,
        u64_at(table + 0x20)?,
        u32_at(table + 0x28)?,
        u64_at(table + 0x38)?,
    );
    let strings = u64_at(sections + link * each + 0x18)?;
    let mut found = vec![0usize; names.len()];
    for symbol in (at..at + bytes).step_by(entry.max(24)) {
        let (name, info, section, value) = (
            u32_at(symbol)?,
            *elf.get(symbol + 4)?,
            u16_at(symbol + 6)?,
            u64_at(symbol + 8)?,
        );
        // A function defined here, global or weak.
        if section == 0 || info & 0xf != 2 || !matches!(info >> 4, 1 | 2) {
            continue;
        }
        let text = elf.get(strings + name..)?;
        let text = &text[..text.iter().position(|&b| b == 0)?];
        if let Some(i) = names.iter().position(|n| n.as_bytes() == text)
            && found[i] == 0
        {
            found[i] = value;
        }
    }
    found.iter().all(|&v| v != 0).then_some(found)
}

/// The C library's `mmap` and `close` in this process, and Wine's way to a
/// handle's file descriptor.
fn find() -> Result<Direct, &'static str> {
    // SAFETY: plain lookups in ntdll, always loaded.
    let handle_to_fd = unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        GetProcAddress(ntdll, c"wine_server_handle_to_fd".as_ptr().cast())
    }
    .ok_or("ntdll has no wine_server_handle_to_fd")?;
    let maps = own_maps()?;
    let of_libc = |path: &str| {
        path.rsplit('/')
            .next()
            .is_some_and(|name| name == "libc.so.6")
    };
    let all: Vec<_> = maps
        .lines()
        .filter_map(mapping)
        .filter(|m| of_libc(m.4))
        .collect();
    let &(base, _, _, _, path) = all
        .iter()
        .find(|m| m.3 == 0)
        .ok_or("no libc.so.6 is mapped in this process")?;
    if all.iter().any(|m| m.4 != path) {
        return Err("more than one libc.so.6 is mapped in this process");
    }
    let file = host_file(path).map_err(|_| "the C library's file cannot be read")?;
    let values = symbols(&file, &["mmap", "close", "syscall", "__errno_location"]).ok_or("the C library's symbols were not found")?;
    let at = |value: usize| {
        let at = base + value;
        all.iter()
            .any(|m| m.2 && (m.0..m.1).contains(&at))
            .then_some(at)
    };
    let [Some(mmap), Some(close), Some(syscall), Some(errno)] = [0, 1, 2, 3].map(|i| at(values[i])) else {
        return Err("the C library's functions are not where its file says");
    };
    // SAFETY: the addresses of the C library's `mmap`, `close`, `syscall` and `__errno_location`,
    // in its executable mappings, called as the host's calling convention has them; and ntdll's
    // export, of this signature.
    unsafe {
        Ok(Direct {
            sys: Sys { syscall: std::mem::transmute::<usize, Syscall>(syscall), errno: std::mem::transmute::<usize, Errno>(errno) },
            track: None,
            mmap: std::mem::transmute::<usize, Mmap>(mmap),
            close: std::mem::transmute::<usize, Close>(close),
            handle_to_fd: std::mem::transmute::<unsafe extern "system" fn() -> isize, HandleToFd>(
                handle_to_fd,
            ),
        })
    }
}

/// A page of a section of our own shown this way, at the start: read and
/// written through it and through a view, made read-only, taken away.
fn probe(direct: &Direct) -> Result<(), &'static str> {
    const K64: usize = 64 << 10;
    // SAFETY: a section, a view and a reservation of our own, used as the title's are.
    unsafe {
        let section = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE | SEC_COMMIT,
            0,
            (2 * K64) as u32,
            std::ptr::null(),
        );
        if section.is_null() {
            return Err("the probe's section was not made");
        }
        let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * K64).Value as *mut u8;
        let space = VirtualAlloc(std::ptr::null(), 2 * K64, MEM_RESERVE, PAGE_NOACCESS) as *mut u8;
        let fd = direct.fd_of(section);
        let result = (|| {
            if view.is_null() || space.is_null() {
                return Err("the probe's view or reservation was not made");
            }
            let fd = fd.ok_or("the section's file descriptor was not given")?;
            view.add(K64 + 5).write(0x5a);
            let at = space.add(K64);
            if !direct.show(at as usize, K64, fd, K64 as u64) {
                return Err("the probe's page was not shown");
            }
            if at.add(5).read() != 0x5a {
                return Err("the probe's page does not show the section's bytes");
            }
            at.add(6).write(0xa5);
            if view.add(K64 + 6).read() != 0xa5 {
                return Err("a write through the probe's page did not reach the section");
            }
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let mut old = 0;
            if VirtualQuery(at.cast(), &mut info, size_of_val(&info)) == 0
                || info.State != MEM_COMMIT
                || info.Protect != PAGE_READWRITE
                || info.RegionSize != K64
                || VirtualProtect(at.cast(), K64, PAGE_READONLY, &mut old) == 0
                || old != PAGE_READWRITE
                || VirtualProtect(at.cast(), K64, PAGE_READWRITE, &mut old) == 0
            {
                return Err(
                    "the probe's page is not committed read-write memory to the host, or its protection cannot be changed",
                );
            }
            if !direct.hide(at as usize, K64)
                || VirtualQuery(at.cast(), &mut info, size_of_val(&info)) == 0
                || info.State != MEM_RESERVE
            {
                return Err("the probe's page was not taken away");
            }
            // The page's bytes stay the section's: a decommit that let the
            // file's pages go would zero them for every alias.
            if view.add(K64 + 5).read() != 0x5a || view.add(K64 + 6).read() != 0xa5 {
                return Err("the probe's bytes did not survive their page being taken away");
            }
            // The page beside it was never shown, and is still nothing.
            if VirtualQuery(space.cast(), &mut info, size_of_val(&info)) == 0 || info.State != MEM_RESERVE {
                return Err("the page beside the probe's is not reserved any more");
            }
            // Shown again, the same bytes.
            if !direct.show(at as usize, K64, fd, K64 as u64) || at.add(6).read() != 0xa5 || !direct.hide(at as usize, K64) {
                return Err("the probe's page was not shown again with its bytes");
            }
            Ok(())
        })();
        if let Some(fd) = fd {
            (direct.close)(fd);
        }
        if !space.is_null() {
            VirtualFree(space.cast(), 0, MEM_RELEASE);
        }
        if !view.is_null() {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.cast() });
        }
        CloseHandle(section);
        result
    }
}

impl Direct {
    fn fd_of(&self, section: HANDLE) -> Option<i32> {
        let (mut fd, mut options) = (-1, 0);
        // SAFETY: Wine's own call; the descriptor it gives is ours to close.
        let status = unsafe { (self.handle_to_fd)(section, 0, &mut fd, &mut options) };
        (status >= 0 && fd >= 0).then_some(fd)
    }

    fn show(&self, base: usize, len: usize, fd: i32, offset: u64) -> bool {
        // SAFETY: over a range of a reservation of the title's that shows nothing (the caller
        // unmapped it): the file's pages first, then the host's books; nothing but the address
        // the title asked for is touched.
        unsafe {
            let map = || (self.mmap)(base as *mut c_void, len, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, fd, offset as i64) as usize == base;
            // (Counted with the views it stands for: `VICTORY_WINE_COUNT=1`'s map group. So are
            // the two calls that have the kernel note its writes. The descriptor stands for the
            // file: a section has one, [`fd_of`].)
            let mapped = victory_gpu::wincount::host_map(|| match &self.track {
                Some(tracker) => tracker.show(base, len, fd as u64, offset, map),
                None => map(),
            });
            if !mapped {
                return false;
            }
            if VirtualAlloc(base as *const c_void, len, MEM_COMMIT, PAGE_READWRITE).is_null() {
                self.hide(base, len);
                return false;
            }
        }
        true
    }

    fn hide(&self, base: usize, len: usize) -> bool {
        // SAFETY: a range of a reservation of the title's; under Wine a decommit maps fresh
        // inaccessible memory over it, whatever was there.
        let unmap = || unsafe { VirtualFree(base as *mut c_void, len, MEM_DECOMMIT) != 0 };
        match &self.track {
            Some(tracker) => tracker.hide(base, len, unmap),
            None => unmap(),
        }
    }
}

/// The file descriptor behind `section`, to show its pages with; `None` if
/// pages are shown as views ([`on`]) or the host gives none.
pub(crate) fn fd_of(section: HANDLE) -> Option<i32> {
    DIRECT.as_ref()?.fd_of(section)
}

/// Closes a descriptor [`fd_of`] gave.
pub(crate) fn close(fd: i32) {
    if let Some(direct) = DIRECT.as_ref() {
        // SAFETY: a descriptor of ours, used by no mapping call any more (those that were made
        // with it keep the file on their own).
        unsafe { (direct.close)(fd) };
    }
}

/// Shows `len` bytes of the file `fd` from `offset` on at `base`, read-write,
/// in a reservation of [`Spaces`] that shows nothing there.
pub(crate) fn show(base: usize, len: usize, fd: i32, offset: u64) -> bool {
    DIRECT
        .as_ref()
        .is_some_and(|direct| direct.show(base, len, fd, offset))
}

/// Takes away what [`show`] put at `[base, base + len)`: reserved, as before.
pub(crate) fn hide(base: usize, len: usize) -> bool {
    DIRECT.as_ref().is_some_and(|direct| direct.hide(base, len))
}

/// The reservations that stand for placeholders, in the pieces the title cut
/// them into (it splits, joins and releases placeholders as the host has
/// them): start and bytes.
///
/// And the ranges of them in which the title committed memory of its own:
/// start and bytes, kept until the piece is released.
#[derive(Default)]
pub(crate) struct Spaces(BTreeMap<usize, usize>, Vec<(usize, usize)>);

static SPACES: LazyLock<Mutex<Spaces>> = LazyLock::new(Default::default);
/// Whether there is any, for those who ask at every call.
static ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn spaces() -> std::sync::MutexGuard<'static, Spaces> {
    SPACES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether `at` lies in a reservation that stands for a placeholder.
pub(crate) fn holds(at: usize) -> bool {
    piece(at).is_some()
}

/// The piece of a reservation that stands for a placeholder holding `at`:
/// its start and bytes (one flag load while there is none).
pub(crate) fn piece(at: usize) -> Option<(usize, usize)> {
    if !ANY.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    spaces().piece(at)
}

impl Spaces {
    /// A reservation made in a placeholder's stead.
    pub(crate) fn made(&mut self, at: usize, len: usize) {
        self.0.insert(at, len);
        ANY.store(true, std::sync::atomic::Ordering::Relaxed);
        victory_gpu::title_view_space(at, len, true);
    }

    /// The piece that holds `at`: its start and bytes.
    pub(crate) fn piece(&self, at: usize) -> Option<(usize, usize)> {
        self.0
            .range(..=at)
            .next_back()
            .map(|(&start, &len)| (start, len))
            .filter(|&(start, len)| at < start + len)
    }

    /// `[at, at + len)` becomes a piece of its own, if it lies in one.
    pub(crate) fn split(&mut self, at: usize, len: usize) -> bool {
        let Some((start, bytes)) = self
            .piece(at)
            .filter(|&(start, bytes)| len != 0 && at + len <= start + bytes)
        else {
            return false;
        };
        if start < at {
            self.0.insert(start, at - start);
        }
        self.0.insert(at, len);
        if at + len < start + bytes {
            self.0.insert(at + len, start + bytes - at - len);
        }
        true
    }

    /// The pieces that make up `[at, at + len)` exactly become one.
    pub(crate) fn join(&mut self, at: usize, len: usize) -> bool {
        let inside: Vec<(usize, usize)> = self
            .0
            .range(at..at + len)
            .map(|(&start, &bytes)| (start, bytes))
            .collect();
        let whole = inside.first().is_some_and(|p| p.0 == at)
            && inside.windows(2).all(|w| w[0].0 + w[0].1 == w[1].0)
            && inside.last().is_some_and(|p| p.0 + p.1 == at + len);
        if whole {
            for (start, _) in inside {
                self.0.remove(&start);
            }
            self.0.insert(at, len);
        }
        whole
    }

    /// The piece that starts at `at` is the title's no more: its bytes.
    pub(crate) fn released(&mut self, at: usize) -> Option<usize> {
        let len = self.0.remove(&at)?;
        self.1.retain(|&(start, _)| !(at..at + len).contains(&start));
        if let Some(tracker) = tracker() {
            tracker.gone(at, len);
        }
        victory_gpu::title_view_space(at, len, false);
        Some(len)
    }

    /// The title committed memory of its own at `[at, at + len)` of a piece
    /// (where the host would have it replace part of a placeholder).
    pub(crate) fn committed(&mut self, at: usize, len: usize) {
        self.1.push((at, len));
    }

    /// Whether `[start, end)` lies in pieces, with none of it memory the
    /// title [`committed`](Spaces::committed) there: what is in it is pages
    /// shown with [`show`], and nothing else can be written.
    ///
    /// One look down the tree, for the piece that holds `start`, then the
    /// pieces after it in order: it looked down the tree for every piece of
    /// the range ([`Spaces::piece`]), under the lock of all of them, at each
    /// range the GPU side asks about (per-frame review 2026-12-01). The
    /// pieces are the same: the piece that holds an address is the last that
    /// starts at or before it, if it reaches past it, and the pieces passed
    /// over for an address are those that start after the one before and at
    /// or before it.
    pub(crate) fn only_views(&self, start: usize, end: usize) -> bool {
        use std::ops::Bound::{Excluded, Unbounded};
        if start < end {
            let Some((piece, len)) = self.piece(start) else {
                return false;
            };
            let mut at = piece + len;
            let mut after = self.0.range((Excluded(start), Unbounded)).peekable();
            while at < end {
                // What `self.piece(at)` finds. With no piece passed over, the
                // last that starts at or before `at` is the one before, which
                // ends at `at`.
                let mut last = None;
                while let Some((&piece, &len)) = after.next_if(|&(&piece, _)| piece <= at) {
                    last = Some((piece, len));
                }
                match last.filter(|&(piece, len)| at < piece + len) {
                    Some((piece, len)) => at = piece + len,
                    None => return false,
                }
            }
        }
        !self.1.iter().any(|&(memory, len)| memory < end && start < memory + len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_asks_for_it() {
        use std::ffi::OsStr;
        assert!(asked(Some(OsStr::new("1"))));
        for no in ["0", "", "true", "on", " 1", "2"] {
            assert!(!asked(Some(OsStr::new(no))), "{no:?}");
        }
        assert!(!asked(None));
    }

    /// Never on outside Wine, whatever the switch says.
    #[test]
    fn not_on_windows() {
        if !crate::modules::xmem::on_wine() {
            assert!(!on());
            assert!(!holds(0x1_0000_0000));
            assert_eq!(fd_of(std::ptr::null_mut()), None);
            assert!(tracker().is_none() && written(0x1_0000_0000, 0x1_0001_0000).is_none());
        }
    }

    #[test]
    fn a_mapping_line_is_read() {
        let line = "7f08d7a00000-7f08d7b70000 r-xp 00024000 103:02 1234567                    /usr/lib/libc.so.6";
        assert_eq!(
            mapping(line),
            Some((
                0x7f08_d7a0_0000,
                0x7f08_d7b7_0000,
                true,
                0x24000,
                "/usr/lib/libc.so.6"
            ))
        );
        assert_eq!(
            mapping("7f08d7a00000-7f08d7b70000 rw-p 00000000 00:00 0"),
            None
        );
    }

    #[test]
    fn pieces_are_cut_joined_and_released() {
        let mut spaces = Spaces::default();
        spaces.0.insert(0x10_0000, 0x10_0000);
        assert!(spaces.split(0x14_0000, 0x2_0000));
        assert_eq!(spaces.piece(0x13_ffff), Some((0x10_0000, 0x4_0000)));
        assert_eq!(spaces.piece(0x15_0000), Some((0x14_0000, 0x2_0000)));
        assert_eq!(spaces.piece(0x1f_ffff), Some((0x16_0000, 0xa_0000)));
        assert_eq!(spaces.piece(0x20_0000), None);
        // Not across pieces, and not what is no piece.
        assert!(!spaces.split(0x13_0000, 0x2_0000));
        assert!(!spaces.join(0x10_0000, 0x5_0000));
        assert!(spaces.join(0x10_0000, 0x6_0000));
        assert_eq!(spaces.piece(0x15_0000), Some((0x10_0000, 0x6_0000)));
    }

    /// Where the kernel's note of writes answers: in pieces only, across
    /// pieces that touch, and nowhere near memory the title committed there.
    #[test]
    fn only_views_are_in_pieces_without_memory_of_the_titles() {
        let mut spaces = Spaces::default();
        spaces.0.insert(0x10_0000, 0x4_0000);
        spaces.0.insert(0x14_0000, 0x4_0000);
        spaces.0.insert(0x20_0000, 0x4_0000);
        assert!(spaces.only_views(0x10_0000, 0x18_0000), "two pieces that touch");
        assert!(spaces.only_views(0x11_0000, 0x12_0000));
        assert!(!spaces.only_views(0x17_0000, 0x21_0000), "a gap between pieces");
        assert!(!spaces.only_views(0xf_0000, 0x11_0000) && !spaces.only_views(0x30_0000, 0x31_0000));
        spaces.committed(0x15_0000, 0x1_0000);
        assert!(!spaces.only_views(0x10_0000, 0x18_0000) && !spaces.only_views(0x15_8000, 0x15_9000));
        assert!(spaces.only_views(0x10_0000, 0x15_0000) && spaces.only_views(0x16_0000, 0x18_0000), "beside it");
        // (Released with its piece. `released` tells the GPU side: not here.)
        spaces.1.retain(|&(start, _)| !(0x14_0000..0x18_0000).contains(&start));
        assert!(spaces.only_views(0x10_0000, 0x18_0000));
    }

    impl Spaces {
        /// [`Spaces::only_views`] as it was before the per-frame review of
        /// 2026-12-01 (a look down the tree for each piece): the reference.
        fn old_only_views(&self, start: usize, end: usize) -> bool {
            let mut at = start;
            while at < end {
                match self.piece(at) {
                    Some((piece, len)) => at = piece + len,
                    None => return false,
                }
            }
            !self.1.iter().any(|&(memory, len)| memory < end && start < memory + len)
        }
    }

    /// `only_views` answers as before ([`Spaces::old_only_views`]) on
    /// seeded pseudo-random pieces and ranges: reservations cut into pieces
    /// (as the title has them), with gaps or none between them and memory of
    /// the title's in some; and pieces at random, which may overlap or be
    /// empty (the title's never are); ranges in, across, around and past
    /// them, by the byte and by the page, and empty ones.
    #[test]
    fn only_views_answers_as_before() {
        const K64: usize = 64 << 10;
        let mut seed = 0x853c_49e6_748f_ea9b_u64;
        // A number below `n`.
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut answers = [0; 2];
        for case in 0..400 {
            let mut spaces = Spaces::default();
            if case % 4 != 3 {
                let mut at = K64 * (1 + below(4));
                for _ in 0..1 + below(6) {
                    let len = K64 * (1 + below(24));
                    spaces.0.insert(at, len);
                    for _ in 0..below(10) {
                        // (Refused where the cut would cross a piece.)
                        spaces.split(at + K64 * below(len / K64), K64 * (1 + below(4)));
                    }
                    at += len + K64 * below(3);
                }
                for _ in 0..below(3) {
                    spaces.committed(
                        K64 * below(at / K64) + 4096 * below(16),
                        4096 * (1 + below(32)),
                    );
                }
            } else {
                for _ in 0..below(12) {
                    spaces.0.insert(4096 * below(256), 4096 * below(48));
                }
                for _ in 0..below(3) {
                    spaces.committed(4096 * below(256), 4096 * below(16));
                }
            }
            let top = spaces
                .0
                .iter()
                .map(|(&start, &len)| start + len)
                .max()
                .unwrap_or(0)
                + K64;
            for _ in 0..40 {
                let unit = if below(2) == 0 { 1 } else { 4096 };
                let start = unit * below(top / unit + 1);
                let end = if below(8) == 0 {
                    unit * below(top / unit + 1)
                } else {
                    start + unit * below((top - start) / unit + 2)
                };
                let answer = spaces.only_views(start, end);
                assert_eq!(
                    answer,
                    spaces.old_only_views(start, end),
                    "{start:#x}..{end:#x} in {:x?}, memory {:x?}",
                    spaces.0,
                    spaces.1
                );
                if start < end {
                    answers[usize::from(answer)] += 1;
                }
            }
        }
        // Both answers, many times, for ranges that are not empty.
        assert!(answers.iter().all(|&n| n > 1000), "{answers:?}");
    }

    /// Under Wine with `VICTORY_WINE_MAP=1 VICTORY_WRITE_TRACK=scan`
    /// (`scripts/linux/wine-tests.sh`): the kernel notes writes to pages
    /// shown here, of a section of Wine's, through Wine's commit and its
    /// protection calls, and the answer the GPU side gets ([`written`]) tells
    /// a write at every address of the page. With the switch and no tracker
    /// the test fails, and says which step the host refused.
    #[test]
    fn the_kernel_notes_writes_to_shown_pages() {
        use victory_core::linux_abi::WHOLE;
        const K64: usize = 64 << 10;
        let Some(direct) = DIRECT.as_ref() else {
            return;
        };
        let Some(tracker) = direct.track.as_ref() else {
            if std::env::var_os("VICTORY_WRITE_TRACK").is_some_and(|v| v == "scan") {
                panic!("VICTORY_WRITE_TRACK=scan, and the host refused (step, error number): {:?}", Tracker::new(direct.sys).err());
            }
            return;
        };
        println!("the kernel's write tracking is on; its own \"written\" is enough: {}", tracker.exact());
        // SAFETY (all): a section, a view and a reservation of our own, used as the title's are.
        unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE | SEC_COMMIT, 0, (2 * K64) as u32, std::ptr::null());
            let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * K64).Value as *mut u8;
            let space = VirtualAlloc(std::ptr::null(), 4 * K64, MEM_RESERVE, PAGE_NOACCESS) as usize;
            let fd = fd_of(section).expect("the section's descriptor");
            assert!(!view.is_null() && space != 0);
            spaces().made(space, 4 * K64);
            // The section's second block at two addresses.
            let (a, b) = (space, space + 2 * K64);
            assert!(show(a, K64, fd, K64 as u64) && show(b, K64, fd, K64 as u64));
            assert_eq!(tracker.failure(), None, "a page of a section of Wine's cannot be tracked (a file on disk, not a memfd?)");
            let block = |at: usize, parts: u16| Some(vec![(at / K64, parts)]);
            let write = |at: usize| (at as *mut u8).write_volatile(1);
            assert_eq!(written(space, space + 4 * K64), Some(vec![(a / K64, WHOLE), (b / K64, WHOLE)]), "shown anew");
            assert_eq!(written(space, space + 4 * K64), Some(vec![]), "nothing written, and holes between");
            write(b + 3 * 4096);
            assert_eq!((written(a, a + K64), written(b, b + K64)), (block(a, 1 << 3), block(b, 1 << 3)), "through the other address");
            assert_eq!((written(a, a + K64), written(b, b + K64)), (Some(vec![]), Some(vec![])), "once");
            // Wine's protection calls change nothing of it.
            let mut old = 0;
            assert!(VirtualProtect(a as _, K64, PAGE_READONLY, &mut old) != 0 && VirtualProtect(a as _, K64, PAGE_READWRITE, &mut old) != 0);
            assert_eq!(written(a, a + K64), Some(vec![]));
            // A file read into the page is a write, whoever of the host does it.
            let path = std::env::temp_dir().join(format!("victory-write-track-{}.tmp", std::process::id()));
            std::fs::write(&path, [7u8; 100]).expect("a file");
            let into = std::slice::from_raw_parts_mut((a + 11 * 4096) as *mut u8, 100);
            let read = std::io::Read::read(&mut std::fs::File::open(&path).expect("the file"), into);
            let _ = std::fs::remove_file(&path);
            assert_eq!((read.ok(), written(a, a + K64), written(b, b + K64)), (Some(100), block(a, 1 << 11), block(b, 1 << 11)));
            write(a + 5 * 4096);
            assert_eq!(written(b, b + K64), block(b, 1 << 5));
            // Through a view of Wine's own the kernel sees nothing here; the GPU side tells it.
            write(view as usize + K64 + 7 * 4096);
            assert_eq!((a as *const u8).add(7 * 4096).read_volatile(), 1);
            assert_eq!(written(a, a + K64), block(a, 1 << 5), "only what was pending there");
            told(b + 7 * 4096, 1);
            assert_eq!((written(a, a + K64), written(b, b + K64)), (block(a, 1 << 7), block(b, 1 << 7)));
            // A view that goes leaves its writes with the other.
            write(b + 9 * 4096);
            assert!(hide(b, K64));
            assert_eq!(written(space, space + 4 * K64), block(a, 1 << 9));
            // Not answered: past the space, and where the title has memory of its own.
            assert_eq!(written(space, space + 5 * K64), None);
            spaces().committed(space + 3 * K64, K64);
            assert_eq!(written(space, space + 4 * K64), None);
            assert_eq!(written(a, a + K64), Some(vec![]));
            assert_eq!(tracker.failure(), None);
            assert!(hide(a, K64));
            spaces().released(space);
            VirtualFree(space as _, 0, MEM_RELEASE);
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.cast() });
            close(fd);
            CloseHandle(section);
        }
    }

    /// What showing and hiding one block costs on this host, printed
    /// (`scripts/linux/wine-tests.sh` shows it for each pass): with
    /// `VICTORY_WRITE_TRACK=scan` a show is two more calls of the kernel's.
    /// The title makes 3,000 to 5,500 a second.
    #[test]
    fn what_showing_a_block_costs() {
        const K64: usize = 64 << 10;
        const TIMES: u32 = 2000;
        let Some(direct) = DIRECT.as_ref() else {
            return;
        };
        // SAFETY (all): a section and a reservation of our own.
        unsafe {
            let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE | SEC_COMMIT, 0, K64 as u32, std::ptr::null());
            let space = VirtualAlloc(std::ptr::null(), K64, MEM_RESERVE, PAGE_NOACCESS) as usize;
            let fd = fd_of(section).expect("the section's descriptor");
            let began = std::time::Instant::now();
            for _ in 0..TIMES {
                assert!(show(space, K64, fd, 0) && hide(space, K64));
            }
            let each = began.elapsed().as_secs_f64() * 1e6 / f64::from(TIMES);
            let tracked = if direct.track.is_some() { "on" } else { "off" };
            println!("showing and hiding one block: {each:.1} microseconds, with the kernel's write tracking {tracked}");
            VirtualFree(space as _, 0, MEM_RELEASE);
            close(fd);
            CloseHandle(section);
        }
    }

    #[test]
    fn functions_are_found_in_dynamic_symbols() {
        // Two sections: the dynamic symbols (two of them) and their strings.
        let mut elf = vec![0u8; 0x40];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        let strings = b"\0mmap\0close\0";
        let (symbols_at, strings_at) = (0x40usize, 0x40 + 3 * 24);
        let sections_at = strings_at + strings.len();
        let mut symbol = |name: u32, info: u8, section: u16, value: u64| {
            elf.extend(name.to_le_bytes());
            elf.extend([info, 0]);
            elf.extend(section.to_le_bytes());
            elf.extend(value.to_le_bytes());
            elf.extend(0u64.to_le_bytes());
        };
        symbol(0, 0, 0, 0);
        symbol(6, 0x12, 1, 0x2000);
        symbol(1, 0x22, 1, 0x1000);
        elf.extend(strings);
        let mut section = |kind: u32, at: usize, bytes: usize, link: u32, entry: u64| {
            let mut s = [0u8; 0x40];
            s[4..8].copy_from_slice(&kind.to_le_bytes());
            s[0x18..0x20].copy_from_slice(&(at as u64).to_le_bytes());
            s[0x20..0x28].copy_from_slice(&(bytes as u64).to_le_bytes());
            s[0x28..0x2c].copy_from_slice(&link.to_le_bytes());
            s[0x38..0x40].copy_from_slice(&entry.to_le_bytes());
            elf.extend(s);
        };
        section(11, symbols_at, 3 * 24, 1, 24);
        section(3, strings_at, strings.len(), 0, 0);
        elf[0x28..0x30].copy_from_slice(&(sections_at as u64).to_le_bytes());
        elf[0x3a..0x3c].copy_from_slice(&0x40u16.to_le_bytes());
        elf[0x3c..0x3e].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(
            super::symbols(&elf, &["mmap", "close"]),
            Some(vec![0x1000, 0x2000])
        );
        assert_eq!(super::symbols(&elf, &["mmap", "munmap"]), None);
    }
}
