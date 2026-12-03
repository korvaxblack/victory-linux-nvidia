//! The read watch of the reverse-engineering harness (component C; `VICTORY_RE_READ=<file>`, diagnostics builds):
//! which code of the title touches the memory of chosen context keys. A proof tool, slow on purpose.
//!
//! When a chunk whose key the file lists is created ([`chunk_created`], from `crate::re_mem`), its pages are made
//! no-access. A touch of one faults into the vectored handler (`crate::watch::install`), which asks [`on_fault`]
//! first: the touch is recorded (a `ReadFault`: the faulting instruction's offset in the title's image, the reader's
//! context key, read or write) and the page gets its protection back for `VICTORY_RE_READ_OPEN_MS` (50 by
//! default), after which a thread of ours makes it no-access again. Every other fault goes on to the handler's own
//! logic as it came.
//!
//! Memory the layer reads itself is left alone (`VICTORY_RE_READ_FORCE=1`: watched all the same). A page whose
//! block the watch guards for a host copy (`crate::watch::guards_any`) is not closed, and a touch from code outside
//! the title's image (a copy of ours, the system) gives the chunk back whole, its key logged and recorded as not
//! confirmed (a `ReadUnconfirmed`, which the reports list). Forced, such touches fault too and are let through
//! unrecorded: they are not the title's.
//!
//! Without `VICTORY_RE`, each entry here is one relaxed load.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use victory_re::{ChunkId, ContextKey, Entry, Record};
use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, VirtualProtect, VirtualQuery,
};

/// The unit closed and opened: the system's page.
const PAGE: usize = 4096;
/// How long a page stays open after a touch, unless `VICTORY_RE_READ_OPEN_MS` says.
const OPEN_MS: u64 = 50;
/// How often the pages of the watched chunks are looked at again: those committed or mapped since the chunk came,
/// and those whose protection someone else changed, are closed (again).
const SWEEP: Duration = Duration::from_millis(500);
/// How long a write that does not fault into the handler keeps the pages it lands in open ([`kernel_writing`]).
const KERNEL_HOLD: Duration = Duration::from_secs(2);
/// A ReadUnconfirmed record's reason: code outside the title's image touched the chunk.
const NOT_THE_TITLES_TOUCH: u8 = 1;

/// The switches, read when the first chunk comes.
#[derive(Clone, Debug, PartialEq)]
struct Config {
    keys: HashSet<u64>,
    open: Duration,
    force: bool,
}

impl Config {
    /// From the environment; `None` (the watch is off) without `VICTORY_RE_READ`, or when its file cannot be read or
    /// names no key.
    fn from_env() -> Option<Config> {
        let path = std::env::var_os("VICTORY_RE_READ")?;
        let shown = std::path::Path::new(&path).display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(path = %shown, %error, "read watch: the key file cannot be read; the watch is off");
                return None;
            }
        };
        let open = std::env::var("VICTORY_RE_READ_OPEN_MS").ok();
        let force = std::env::var_os("VICTORY_RE_READ_FORCE").is_some_and(|v| v == "1");
        let (config, refused) = Config::parse(&text, open.as_deref(), force);
        if refused != 0 {
            tracing::warn!(path = %shown, lines = refused, "read watch: lines that are no key (16 hex digits) left out");
        }
        if config.keys.is_empty() {
            tracing::warn!(path = %shown, "read watch: the key file names no key; the watch is off");
            return None;
        }
        tracing::info!(
            keys = config.keys.len(),
            open_ms = config.open.as_millis() as u64,
            force,
            "read watch: on (pages of the listed keys are made no-access; slow on purpose)"
        );
        Some(config)
    }

    /// The keys of a key file and the number of lines refused. A key is the first word of a line, up to 16 hex
    /// digits (`0x` allowed); `#` starts a comment; key 0 ("no title frame") is refused. `open_ms`: the open time
    /// (default [`OPEN_MS`], at least 1).
    fn parse(text: &str, open_ms: Option<&str>, force: bool) -> (Config, usize) {
        let mut keys = HashSet::new();
        let mut refused = 0;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default();
            let Some(word) = line.split_whitespace().next() else {
                continue;
            };
            let hex = word
                .strip_prefix("0x")
                .or_else(|| word.strip_prefix("0X"))
                .unwrap_or(word);
            let ok =
                !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit());
            match u64::from_str_radix(hex, 16) {
                Ok(key) if ok && key != 0 => {
                    keys.insert(key);
                }
                _ => refused += 1,
            }
        }
        let open = open_ms
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(OPEN_MS)
            .max(1);
        (
            Config {
                keys,
                open: Duration::from_millis(open),
                force,
            },
            refused,
        )
    }
}

/// A watched chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chunk {
    key: u64,
    at: usize,
    end: usize,
    /// Code outside the title's image touched it (the layer reads it): given back, watched no more.
    held: bool,
}

impl Chunk {
    /// Its pages, `[first, last)`.
    fn pages(&self) -> (usize, usize) {
        (self.at / PAGE, self.end.div_ceil(PAGE))
    }
}

/// A page the watch closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Page {
    /// Its protection before: what an opening gives back.
    protection: u32,
    /// Its allocation when closed: another there means the memory went and came, and the page is nothing of ours.
    base: usize,
    /// Closed (`None`), or open and closed again at that time.
    open: Option<Instant>,
}

struct Watch {
    /// Whether [`Watch::config`] was read.
    loaded: bool,
    /// The switches (`None`: the watch is off).
    config: Option<Config>,
    /// Watched chunks by id.
    chunks: BTreeMap<u32, Chunk>,
    /// Pages closed or opened by the watch, by page number.
    pages: BTreeMap<usize, Page>,
    /// Open pages by the time they close again (entries of pages closed or forgotten since are passed over).
    closing: BTreeSet<(Instant, usize)>,
    /// Keys given back because the layer reads them, to be logged (by the closing thread, not in the handler).
    told: Vec<u64>,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch {
    loaded: false,
    config: None,
    chunks: BTreeMap::new(),
    pages: BTreeMap::new(),
    closing: BTreeSet::new(),
    told: Vec::new(),
});

/// Wakes the closing thread ([`timer`]) when a page opens.
static WAKE: Condvar = Condvar::new();

/// A page was closed since the start: only then can a fault be the watch's.
static ARMED: AtomicBool = AtomicBool::new(false);
/// The span of every page ever closed, `[LOW, HIGH)`: a fault outside it is not looked up.
static LOW: AtomicUsize = AtomicUsize::new(usize::MAX);
static HIGH: AtomicUsize = AtomicUsize::new(0);

/// Since the start: the title's touches recorded; touches of a closed page beside the watched chunks on it; touches
/// by code outside the title's image; chunks given back because of those.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const SEEN: usize = 0;
const BESIDE: usize = 1;
const NOT_THE_TITLES: usize = 2;
const GIVEN_BACK: usize = 3;

thread_local! {
    /// The last address this thread was let on at through a page opened before its fault, and how often in a row:
    /// an access that keeps faulting there is not the watch's.
    static AGAIN: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
}

fn watch() -> MutexGuard<'static, Watch> {
    WATCH.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether this run records (`VICTORY_RE`).
#[inline]
fn recording() -> bool {
    #[cfg(test)]
    {
        victory_re::recording() || tests::ON.load(Relaxed)
    }
    #[cfg(not(test))]
    {
        victory_re::recording()
    }
}

/// The title's image: base and size.
fn image() -> (u64, u32) {
    #[cfg(test)]
    if let Some(image) = tests::image() {
        return image;
    }
    victory_re::image()
}

fn emit(record: Record) {
    victory_re::put(&record);
    #[cfg(test)]
    tests::seen(record);
}

/// What the system says of the pages from `at` on.
fn query(at: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    // SAFETY: plain data filled in by the query.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size; any address may be asked about.
    let n = unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) };
    (n != 0).then_some(info)
}

/// Gives page `page` (a page number) protection `protection`; the one it had, if that was done.
fn protect(page: usize, protection: u32) -> Option<u32> {
    let mut old = 0;
    // SAFETY: one page that the watch closes or opens; a page that is not there is refused.
    let done = unsafe { VirtualProtect((page * PAGE) as *const _, PAGE, protection, &mut old) };
    (done != 0).then_some(old)
}

/// Whether a page of this protection is one to close: data that can be read, not code, not a guard page.
fn closable(protection: u32) -> bool {
    protection & PAGE_GUARD == 0
        && matches!(
            protection & 0xff,
            PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY
        )
}

/// Whether a read (or a write) goes through a page of this protection.
fn allows(protection: u32, write: bool) -> bool {
    let p = protection & 0xff;
    protection & PAGE_GUARD == 0
        && if write {
            matches!(
                p,
                PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
            )
        } else {
            matches!(
                p,
                PAGE_READONLY
                    | PAGE_READWRITE
                    | PAGE_WRITECOPY
                    | PAGE_EXECUTE_READ
                    | PAGE_EXECUTE_READWRITE
                    | PAGE_EXECUTE_WRITECOPY
            )
        }
}

/// Whether the layer guards the block of page `page` for a host copy of its own (`crate::watch`).
fn layer_guards(page: usize) -> bool {
    #[cfg(test)]
    if tests::guarded(page) {
        return true;
    }
    crate::watch::guards_any(page * PAGE, PAGE)
}

/// The innermost watched chunk (the smallest; of those alike, the latest) that holds `at`.
fn whose<'a>(chunks: impl Iterator<Item = (&'a u32, &'a Chunk)>, at: usize) -> Option<u32> {
    chunks
        .filter(|(_, c)| !c.held && c.at <= at && at < c.end)
        .min_by_key(|&(&id, c)| (c.end - c.at, std::cmp::Reverse(id)))
        .map(|(&id, _)| id)
}

/// Page `page` is about to be closed: faults in it are looked up from now on.
fn arm(page: usize) {
    LOW.fetch_min(page * PAGE, SeqCst);
    HIGH.fetch_max((page + 1) * PAGE, SeqCst);
    ARMED.store(true, SeqCst);
}

fn unix_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

impl Watch {
    /// The switches, read the first time.
    fn settings(&mut self) -> Option<&Config> {
        if !self.loaded {
            self.config = Config::from_env();
            self.loaded = true;
        }
        self.config.as_ref()
    }

    fn force(&self) -> bool {
        self.config.as_ref().is_some_and(|c| c.force)
    }

    /// Closes what can be closed of pages `[first, last)`: committed data pages, not open now, not guarded by the
    /// layer (unless `force`). A page closed before whose protection someone else changed since is taken as found.
    /// The number closed.
    fn close(&mut self, first: usize, last: usize, force: bool) -> usize {
        let mut closed = 0;
        let mut page = first;
        while page < last {
            let Some(info) = query(page * PAGE) else {
                break;
            };
            let after = ((info.BaseAddress as usize).saturating_add(info.RegionSize) / PAGE)
                .clamp(page + 1, last);
            if info.State == MEM_COMMIT {
                for p in page..after {
                    closed += usize::from(self.close_page(p, &info, force));
                }
            }
            page = after;
        }
        closed
    }

    /// Closes page `page`, of which `info` tells, if it is one to close.
    fn close_page(&mut self, page: usize, info: &MEMORY_BASIC_INFORMATION, force: bool) -> bool {
        match self.pages.get(&page) {
            // (Closed again when its time comes.)
            Some(p) if p.open.is_some() => return false,
            Some(_) if info.Protect == PAGE_NOACCESS => return false,
            Some(_) => {
                self.pages.remove(&page);
            }
            None => {}
        }
        if !closable(info.Protect) || (!force && layer_guards(page)) {
            return false;
        }
        arm(page);
        match protect(page, PAGE_NOACCESS) {
            Some(old) if closable(old) => {
                self.pages.insert(
                    page,
                    Page {
                        protection: old,
                        base: info.AllocationBase as usize,
                        open: None,
                    },
                );
                true
            }
            // Changed in between: as it was.
            Some(old) => {
                let _ = protect(page, old);
                false
            }
            None => false,
        }
    }

    /// Whether page `page` is one the watch closed and it is still so (no-access, the same allocation).
    fn still_closed(page: usize, p: &Page) -> bool {
        query(page * PAGE).is_some_and(|i| {
            i.State == MEM_COMMIT
                && i.Protect == PAGE_NOACCESS
                && i.AllocationBase as usize == p.base
        })
    }

    /// Opens closed page `page` until `until`; whether it was the watch's and is open now. One that is not the
    /// watch's any more is forgotten.
    fn open_page(&mut self, page: usize, until: Instant) -> bool {
        let Some(p) = self.pages.get(&page).copied() else {
            return false;
        };
        if p.open.is_some() {
            return false;
        }
        if !Watch::still_closed(page, &p) {
            self.pages.remove(&page);
            return false;
        }
        match protect(page, p.protection) {
            Some(PAGE_NOACCESS) => {
                self.pages.insert(
                    page,
                    Page {
                        open: Some(until),
                        ..p
                    },
                );
                self.closing.insert((until, page));
                true
            }
            // Someone else's protection since the look: theirs again.
            Some(other) => {
                let _ = protect(page, other);
                self.pages.remove(&page);
                false
            }
            None => {
                self.pages.remove(&page);
                false
            }
        }
    }

    /// Gives pages `[first, last)` back (their protection before, where the watch's no-access is still there) and
    /// forgets them, but those `keep` names.
    fn give_back(&mut self, first: usize, last: usize, keep: impl Fn(usize) -> bool) {
        let pages: Vec<usize> = self
            .pages
            .range(first..last)
            .map(|(&p, _)| p)
            .filter(|&p| !keep(p))
            .collect();
        for page in pages {
            let Some(p) = self.pages.remove(&page) else {
                continue;
            };
            if p.open.is_none() && Watch::still_closed(page, &p) {
                let _ = protect(page, p.protection);
            }
        }
    }

    /// Gives back the pages of `[at, end)` that no other watched chunk holds.
    fn give_back_chunk(&mut self, at: usize, end: usize) {
        let (first, last) = (at / PAGE, end.div_ceil(PAGE));
        let others: Vec<(usize, usize)> = self
            .chunks
            .values()
            .filter(|c| !c.held && c.at < end && at < c.end)
            .map(Chunk::pages)
            .filter(|&(a, b)| a < last && first < b)
            .collect();
        self.give_back(first, last, |p| {
            others.iter().any(|&(a, b)| a <= p && p < b)
        });
    }

    /// The layer reads chunk `id`: given back whole and watched no more. Its key, the first time.
    fn hold(&mut self, id: u32) -> Option<u64> {
        let c = self.chunks.get_mut(&id)?;
        if c.held {
            return None;
        }
        c.held = true;
        let c = *c;
        self.give_back_chunk(c.at, c.end);
        Some(c.key)
    }

    /// Closes again the pages whose open time is over at `now`.
    fn reclose(&mut self, now: Instant) {
        let force = self.force();
        while let Some(&(until, page)) = self.closing.first() {
            if until > now {
                break;
            }
            self.closing.pop_first();
            // (The negative control of the tests: no closing again.)
            #[cfg(test)]
            if tests::NO_RECLOSE.load(Relaxed) {
                continue;
            }
            let Some(p) = self.pages.get(&page).copied() else {
                continue;
            };
            if p.open != Some(until) {
                continue;
            }
            self.pages.remove(&page);
            // Still the memory that was closed, and still one to close: closed as it is now.
            if let Some(info) = query(page * PAGE)
                .filter(|i| i.State == MEM_COMMIT && i.AllocationBase as usize == p.base)
            {
                self.close_page(page, &info, force);
            }
        }
    }

    /// Closes what can be closed of every watched chunk ([`SWEEP`]).
    fn sweep(&mut self) {
        let force = self.force();
        let chunks: Vec<(usize, usize)> = self
            .chunks
            .values()
            .filter(|c| !c.held)
            .map(Chunk::pages)
            .collect();
        for (first, last) in chunks {
            self.close(first, last, force);
        }
    }
}

/// A chunk was created (`crate::re_mem`). Called for chunks whose `address` is a CPU address of the title's
/// (virtual allocations, mapped views, resources), not for physical pages that are mapped nowhere yet. If the read
/// watch is on and `key` is one it lists, the chunk's pages are made no-access (what is committed of them; what is
/// committed or mapped later, within [`SWEEP`]), and every touch of the title's is recorded.
pub(crate) fn chunk_created(id: ChunkId, key: ContextKey, address: u64, size: u64) {
    if !recording() {
        return;
    }
    let mut w = watch();
    let Some(config) = w.settings() else {
        return;
    };
    if size == 0 || !config.keys.contains(&key.0) {
        return;
    }
    let force = config.force;
    if image().1 == 0 {
        static TOLD: std::sync::Once = std::sync::Once::new();
        TOLD.call_once(|| {
            tracing::warn!("read watch: the title's image is not known; nothing is watched")
        });
        return;
    }
    let (at, end) = (address as usize, address.saturating_add(size) as usize);
    let chunk = Chunk {
        key: key.0,
        at,
        end,
        held: false,
    };
    w.chunks.insert(id.0, chunk);
    let (first, last) = chunk.pages();
    w.close(first, last, force);
    drop(w);
    start_timer();
}

/// A chunk ended (`crate::re_mem`; best before its memory is freed or unmapped): its pages are given back, but those
/// another watched chunk holds.
pub(crate) fn chunk_ended(id: ChunkId) {
    if !recording() || !ARMED.load(Relaxed) {
        return;
    }
    let mut w = watch();
    if let Some(c) = w.chunks.remove(&id.0)
        && !c.held
    {
        w.give_back_chunk(c.at, c.end);
    }
}

/// Before a write into title memory `[at, at + len)` that does not fault into the handler (the kernel's, for a file
/// read: `crate::watch::kernel_writing` and `crate::watch::writing`): the watched pages in it are opened for
/// [`KERNEL_HOLD`] at least, so that the write lands. Not recorded: it is not the title's touch.
pub(crate) fn kernel_writing(at: usize, len: usize) {
    if !recording() || !ARMED.load(Relaxed) || len == 0 {
        return;
    }
    let end = at.saturating_add(len);
    if end <= LOW.load(Relaxed) || at >= HIGH.load(Relaxed) {
        return;
    }
    let mut w = watch();
    let hold = w
        .config
        .as_ref()
        .map_or(KERNEL_HOLD, |c| c.open.max(KERNEL_HOLD));
    let until = Instant::now() + hold;
    let pages: Vec<(usize, Page)> = w
        .pages
        .range(at / PAGE..end.div_ceil(PAGE))
        .map(|(&n, &p)| (n, p))
        .collect();
    for (page, p) in pages {
        match p.open {
            None => {
                w.open_page(page, until);
            }
            Some(t) if t < until => {
                w.pages.insert(
                    page,
                    Page {
                        open: Some(until),
                        ..p
                    },
                );
                w.closing.insert((until, page));
            }
            Some(_) => {}
        }
    }
    drop(w);
    WAKE.notify_one();
}

/// The vectored handler's first look (`crate::watch::install`), before its own logic: whether the fault is the read
/// watch's and was handled (the access is to be made again), or is not the watch's and goes on as it came, nothing
/// of it changed.
///
/// # Safety
/// `info` is the exception being dispatched, as the system passes it to a vectored handler.
pub(crate) unsafe fn on_fault(info: *mut EXCEPTION_POINTERS) -> bool {
    if !recording() || !ARMED.load(Relaxed) {
        return false;
    }
    // SAFETY: the record of the exception being dispatched (the caller's word).
    let r = unsafe { &*(*info).ExceptionRecord };
    if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 {
        return false;
    }
    let write = match r.ExceptionInformation[0] {
        0 => false,
        1 => true,
        // (Execution: no page the watch closes holds code.)
        _ => return false,
    };
    let at = r.ExceptionInformation[1];
    if at < LOW.load(Relaxed) || at >= HIGH.load(Relaxed) {
        return false;
    }
    fault(at, r.ExceptionAddress as usize, write)
}

/// A read (or a write) at `at` by the instruction at `code` faulted in the span of the watched pages.
fn fault(at: usize, code: usize, write: bool) -> bool {
    let page = at / PAGE;
    let now = Instant::now();
    let (base, size) = image();
    let title = (base as usize..(base as usize).saturating_add(size as usize)).contains(&code);
    let mut w = watch();
    let Some(p) = w.pages.get(&page).copied() else {
        return false;
    };
    let Some(open) = w.config.as_ref().map(|c| c.open) else {
        return false;
    };
    if p.open.is_none() {
        if !w.open_page(page, now + open) {
            return false;
        }
        AGAIN.set((0, 0));
        WAKE.notify_one();
    } else {
        // Opened since this access faulted (another thread's touch, a kernel write): it goes on as the page is
        // now, if it can.
        let goes =
            query(page * PAGE).is_some_and(|i| i.State == MEM_COMMIT && allows(i.Protect, write));
        let again = AGAIN.with(|a| {
            let (last, n) = a.get();
            let n = if last == at { n + 1 } else { 1 };
            a.set((at, n));
            n > 2
        });
        if !goes || again {
            return false;
        }
    }
    let Some(id) = whose(w.chunks.iter(), at) else {
        COUNTS[BESIDE].fetch_add(1, Relaxed);
        return true;
    };
    let chunk = w.chunks[&id];
    if !title {
        COUNTS[NOT_THE_TITLES].fetch_add(1, Relaxed);
        if !w.force()
            && let Some(key) = w.hold(id)
        {
            COUNTS[GIVEN_BACK].fetch_add(1, Relaxed);
            w.told.push(key);
            drop(w);
            WAKE.notify_one();
            // For the reports: this key's readers are not confirmed, the layer itself reads its memory.
            emit(Record::ReadUnconfirmed {
                chunk: ChunkId(id),
                key: ContextKey(key),
                frame: victory_re::current_frame(),
                why: NOT_THE_TITLES_TOUCH,
            });
        }
        return true;
    }
    drop(w);
    COUNTS[SEEN].fetch_add(1, Relaxed);
    // (Frames of ours above the touch: this one and the handler's; the key keeps only the title's.)
    let (reader, ..) = victory_re::context_key(Entry::Reader, 2);
    emit(Record::ReadFault {
        chunk: ChunkId(id),
        frame: victory_re::current_frame(),
        time_us: unix_us(),
        site: (code - base as usize) as u32,
        reader,
        offset: u32::try_from(at - chunk.at).unwrap_or(u32::MAX),
        write,
    });
    true
}

fn start_timer() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Err(error) = std::thread::Builder::new().name("victory-re-read".into()).spawn(timer) {
            tracing::warn!(%error, "read watch: no thread to close pages again; a page opened stays open");
        }
    });
}

/// The closing thread: closes pages again when their open time is over, and the watched chunks' new pages every
/// [`SWEEP`].
fn timer() {
    crate::cores::keep_off_the_frames_cores("victory-re-read");
    let mut swept = Instant::now();
    let mut w = watch();
    loop {
        let now = Instant::now();
        w.reclose(now);
        if now.duration_since(swept) >= SWEEP {
            w.sweep();
            swept = now;
        }
        let told = std::mem::take(&mut w.told);
        if !told.is_empty() {
            drop(w);
            for key in told {
                tracing::info!(
                    key = %format!("{key:016x}"),
                    "read watch: code outside the title's image touches this key's memory (the layer reads it): \
                     not watched, not confirmed (VICTORY_RE_READ_FORCE=1 watches it all the same)"
                );
            }
            w = watch();
            continue;
        }
        let next = w
            .closing
            .first()
            .map_or(swept + SWEEP, |&(t, _)| t.min(swept + SWEEP));
        let wait = next
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        w = WAKE
            .wait_timeout(w, wait)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, CONTEXT, EXCEPTION_CONTINUE_EXECUTION,
        EXCEPTION_CONTINUE_SEARCH, EXCEPTION_RECORD, RemoveVectoredExceptionHandler,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, VirtualAlloc, VirtualFree};

    /// The tests' stand-in for `VICTORY_RE`.
    pub(super) static ON: AtomicBool = AtomicBool::new(false);
    /// The negative control: pages are not closed again.
    pub(super) static NO_RECLOSE: AtomicBool = AtomicBool::new(false);
    /// The title's image as the tests set it.
    static IMAGE: Mutex<Option<(u64, u32)>> = Mutex::new(None);
    /// Pages the layer is said to guard.
    static GUARDED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    /// Records put.
    static SEEN_RECORDS: Mutex<Vec<Record>> = Mutex::new(Vec::new());
    /// One test of the watch at a time (its state is the process's).
    static ALONE: Mutex<()> = Mutex::new(());
    static NEXT_ID: AtomicU32 = AtomicU32::new(1000);
    const KEY: u64 = 0x5eed_0123_4567_89ab;

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn image() -> Option<(u64, u32)> {
        *lock(&IMAGE)
    }

    pub(super) fn seen(record: Record) {
        lock(&SEEN_RECORDS).push(record);
    }

    pub(super) fn guarded(page: usize) -> bool {
        lock(&GUARDED).contains(&page)
    }

    /// The read faults recorded of chunk `id`: (site, offset, write).
    fn faults_of(id: u32) -> Vec<(u32, u32, bool)> {
        lock(&SEEN_RECORDS)
            .iter()
            .filter_map(|r| match *r {
                Record::ReadFault {
                    chunk,
                    site,
                    offset,
                    write,
                    ..
                } if chunk == ChunkId(id) => Some((site, offset, write)),
                _ => None,
            })
            .collect()
    }

    fn next_id() -> u32 {
        NEXT_ID.fetch_add(1, Relaxed)
    }

    /// The test program's own image: base and size (`SizeOfImage` of its headers).
    fn own_image() -> (u64, u32) {
        // SAFETY: the program's own module; its headers are mapped and read as the PE format lays them out.
        unsafe {
            let base = GetModuleHandleW(std::ptr::null()) as usize;
            assert_ne!(base, 0);
            let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
            let size = ((nt + 24 + 56) as *const u32).read_unaligned();
            (base as u64, size)
        }
    }

    /// Takes the watch for one test: on, with `keys`, `open_ms` and `force`; the title's image is the test
    /// program's. Everything given back after.
    struct Session {
        _alone: MutexGuard<'static, ()>,
    }

    impl Session {
        fn new(keys: &[u64], open_ms: u64, force: bool) -> Session {
            let alone = lock(&ALONE);
            crate::watch::install();
            reset();
            let text: String = keys.iter().map(|k| format!("{k:016x}\n")).collect();
            let (config, refused) = Config::parse(&text, Some(&open_ms.to_string()), force);
            assert_eq!(refused, 0);
            {
                let mut w = watch();
                w.loaded = true;
                w.config = Some(config);
            }
            *lock(&IMAGE) = Some(own_image());
            ON.store(true, SeqCst);
            Session { _alone: alone }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            reset();
        }
    }

    /// Everything given back and forgotten; off.
    fn reset() {
        ON.store(false, SeqCst);
        NO_RECLOSE.store(false, SeqCst);
        let mut w = watch();
        w.give_back(0, usize::MAX, |_| false);
        w.chunks.clear();
        w.closing.clear();
        w.told.clear();
        w.config = None;
        w.loaded = false;
        drop(w);
        ARMED.store(false, SeqCst);
        LOW.store(usize::MAX, SeqCst);
        HIGH.store(0, SeqCst);
        lock(&SEEN_RECORDS).clear();
        lock(&GUARDED).clear();
        *lock(&IMAGE) = None;
    }

    /// The byte at `i` of the test's pattern `seed`.
    fn pattern(seed: u64, i: usize) -> u8 {
        let x = (i as u64 ^ seed).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (x >> 56) as u8
    }

    /// Pages of the test's own, read-write, given back when dropped.
    struct Memory {
        at: usize,
        len: usize,
    }

    impl Memory {
        /// `pages` pages, committed (filled with pattern `seed`) or only reserved.
        fn new(pages: usize, committed: bool, seed: u64) -> Memory {
            let len = pages * PAGE;
            let kind = MEM_RESERVE | if committed { MEM_COMMIT } else { 0 };
            // SAFETY: a fresh allocation of ours.
            let at = unsafe { VirtualAlloc(std::ptr::null(), len, kind, PAGE_READWRITE) } as usize;
            assert_ne!(at, 0);
            let m = Memory { at, len };
            if committed {
                // SAFETY: our committed pages, read-write.
                unsafe { (0..len).for_each(|i| ((at + i) as *mut u8).write(pattern(seed, i))) };
            }
            m
        }

        fn commit(&self, page: usize) {
            // SAFETY: a page of our reservation.
            let at = unsafe {
                VirtualAlloc(
                    (self.at + page * PAGE) as _,
                    PAGE,
                    MEM_COMMIT,
                    PAGE_READWRITE,
                )
            };
            assert_eq!(at as usize, self.at + page * PAGE);
        }

        fn protection(&self, page: usize) -> u32 {
            query(self.at + page * PAGE).expect("asked").Protect
        }

        /// Its bytes, read with the watch's pages given back first (the caller's chunks ended).
        fn bytes(&self) -> Vec<u8> {
            // SAFETY: our committed pages, readable.
            unsafe { std::slice::from_raw_parts(self.at as *const u8, self.len).to_vec() }
        }

        fn watch(&self, offset: usize, len: usize) -> u32 {
            let id = next_id();
            chunk_created(
                ChunkId(id),
                ContextKey(KEY),
                (self.at + offset) as u64,
                len as u64,
            );
            id
        }
    }

    impl Drop for Memory {
        fn drop(&mut self) {
            // SAFETY: our allocation.
            unsafe { VirtualFree(self.at as *mut _, 0, MEM_RELEASE) };
        }
    }

    /// Reads the byte at `at`: it and the address of the instruction that does.
    #[inline(never)]
    fn read_at(at: usize) -> (u8, usize) {
        let (value, site): (u8, usize);
        // SAFETY: a byte of the test's own memory (a closed page faults into the handler, which opens it).
        unsafe {
            std::arch::asm!(
                "lea {site}, [rip + 2f]",
                "2:",
                "mov {value}, byte ptr [{at}]",
                at = in(reg) at,
                value = out(reg_byte) value,
                site = out(reg) site,
                options(nostack, readonly, preserves_flags),
            );
        }
        (value, site)
    }

    /// Writes `value` at `at`; the address of the instruction that does.
    #[inline(never)]
    fn write_at(at: usize, value: u8) -> usize {
        let site: usize;
        // SAFETY: a byte of the test's own memory, as in `read_at`.
        unsafe {
            std::arch::asm!(
                "lea {site}, [rip + 2f]",
                "2:",
                "mov byte ptr [{at}], {value}",
                at = in(reg) at,
                value = in(reg_byte) value,
                site = out(reg) site,
                options(nostack, preserves_flags),
            );
        }
        site
    }

    /// Waits up to `most` for `f`; when it held.
    fn wait_until(most: Duration, f: impl Fn() -> bool) -> Option<Instant> {
        let began = Instant::now();
        loop {
            if f() {
                return Some(Instant::now());
            }
            if began.elapsed() > most {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn site_offset(site: usize) -> u32 {
        (site - own_image().0 as usize) as u32
    }

    #[test]
    fn keys_are_read_from_the_file() {
        let text = "# keys to watch\n\
                    5eed0123456789ab\n\
                    0x00000000000000ff  the second, with a note\n\
                    \n\
                    \t0XABCDEF  # a comment\n\
                    0\n\
                    not-a-key\n\
                    1234567890abcdef0\n";
        let (config, refused) = Config::parse(text, None, false);
        assert_eq!(
            config.keys,
            HashSet::from([0x5eed_0123_4567_89ab, 0xff, 0xab_cdef])
        );
        assert_eq!(refused, 3);
        assert_eq!(config.open, Duration::from_millis(50));
        assert!(!config.force);
        assert_eq!(
            Config::parse("1\n", Some(" 7 "), true).0.open,
            Duration::from_millis(7)
        );
        assert_eq!(
            Config::parse("1\n", Some("0"), true).0.open,
            Duration::from_millis(1)
        );
        assert_eq!(
            Config::parse("1\n", Some("soon"), true).0.open,
            Duration::from_millis(50)
        );
        assert!(Config::parse("1\n", None, true).0.force);
    }

    #[test]
    fn a_read_from_a_known_site_is_recorded_with_its_offset() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(2, true, 1);
        let id = m.watch(0, m.len);
        assert_eq!(
            (m.protection(0), m.protection(1)),
            (PAGE_NOACCESS, PAGE_NOACCESS)
        );
        let (value, site) = read_at(m.at + PAGE + 7);
        assert_eq!(value, pattern(1, PAGE + 7));
        assert_eq!(
            faults_of(id),
            [(site_offset(site), (PAGE + 7) as u32, false)]
        );
        // The page touched is open, the other still closed.
        assert_eq!(
            (m.protection(0), m.protection(1)),
            (PAGE_NOACCESS, PAGE_READWRITE)
        );
        // A key the file does not list is not watched.
        let other = Memory::new(1, true, 2);
        chunk_created(
            ChunkId(next_id()),
            ContextKey(KEY + 1),
            other.at as u64,
            PAGE as u64,
        );
        assert_eq!(other.protection(0), PAGE_READWRITE);
    }

    #[test]
    fn a_write_is_flagged_as_a_write() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(2, true, 3);
        let id = m.watch(0, m.len);
        let site = write_at(m.at + 100, 0xa5);
        assert_eq!(faults_of(id), [(site_offset(site), 100, true)]);
        chunk_ended(ChunkId(id));
        // The write landed, once, and nothing else changed.
        let mut want: Vec<u8> = (0..m.len).map(|i| pattern(3, i)).collect();
        want[100] = 0xa5;
        assert!(m.bytes() == want);
    }

    #[test]
    fn the_page_is_closed_again_after_the_open_time() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 30, false);
        let m = Memory::new(1, true, 4);
        let id = m.watch(0, m.len);
        let began = Instant::now();
        read_at(m.at + 5);
        assert_eq!(m.protection(0), PAGE_READWRITE);
        let closed = wait_until(Duration::from_secs(5), || m.protection(0) == PAGE_NOACCESS)
            .expect("closed again");
        assert!(
            closed - began >= Duration::from_millis(30),
            "closed after {:?}",
            closed - began
        );
        assert_eq!(faults_of(id).len(), 1);
    }

    /// Reads a watched byte, waits past the open time for the page to be closed again, and reads it again: whether
    /// the second read was recorded too.
    fn second_read_is_seen(reclose: bool) -> bool {
        let _s = Session::new(&[KEY], 20, false);
        NO_RECLOSE.store(!reclose, SeqCst);
        let m = Memory::new(1, true, 5);
        let id = m.watch(0, m.len);
        let (_, site) = read_at(m.at + 9);
        assert_eq!(faults_of(id), [(site_offset(site), 9, false)]);
        let _ = wait_until(Duration::from_millis(500), || {
            m.protection(0) == PAGE_NOACCESS
        });
        read_at(m.at + 9);
        faults_of(id).len() == 2
    }

    #[test]
    fn a_second_read_after_the_open_time_is_seen() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        assert!(second_read_is_seen(true));
    }

    /// The negative control: with the closing again turned off, the test above fails.
    #[test]
    fn without_closing_again_the_second_read_is_not_seen() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        assert!(!second_read_is_seen(false));
    }

    #[test]
    fn the_watched_bytes_are_unchanged() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 5, false);
        let m = Memory::new(4, true, 6);
        let id = m.watch(0, m.len);
        let mut x = 0x2545_f491_4f6c_dd1d_u64;
        let mut reads = 0;
        for _ in 0..3 {
            for _ in 0..16 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let i = x as usize % m.len;
                assert_eq!(read_at(m.at + i).0, pattern(6, i));
                reads += 1;
            }
            let closed = || (0..4).all(|p| m.protection(p) == PAGE_NOACCESS);
            wait_until(Duration::from_secs(5), closed).expect("all closed again");
        }
        let seen = faults_of(id).len();
        assert!((4..=reads).contains(&seen), "{seen} of {reads}");
        chunk_ended(ChunkId(id));
        assert!((0..4).all(|p| m.protection(p) == PAGE_READWRITE));
        assert!(m.bytes() == (0..m.len).map(|i| pattern(6, i)).collect::<Vec<_>>());
    }

    #[test]
    fn a_chunk_that_ends_gives_back_the_pages_no_other_chunk_holds() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(3, true, 7);
        let a = m.watch(0, 2 * PAGE);
        let b = m.watch(PAGE, 2 * PAGE);
        assert!((0..3).all(|p| m.protection(p) == PAGE_NOACCESS));
        chunk_ended(ChunkId(a));
        assert_eq!(
            [m.protection(0), m.protection(1), m.protection(2)],
            [PAGE_READWRITE, PAGE_NOACCESS, PAGE_NOACCESS]
        );
        read_at(m.at + 3);
        read_at(m.at + PAGE + 3);
        assert!(faults_of(a).is_empty());
        assert_eq!(faults_of(b).iter().map(|f| f.1).collect::<Vec<_>>(), [3]);
        chunk_ended(ChunkId(b));
        assert!((0..3).all(|p| m.protection(p) == PAGE_READWRITE));
        assert!(watch().pages.is_empty());
    }

    /// Fixed cases of attribution: the innermost chunk, then the latest; held chunks and ranges' ends left out.
    fn attributes_as_it_should(f: fn(&BTreeMap<u32, Chunk>, usize) -> Option<u32>) -> bool {
        let c = |at, end, held| Chunk {
            key: 1,
            at,
            end,
            held,
        };
        let chunks = BTreeMap::from([
            (1, c(0x1000, 0x5000, false)),
            (2, c(0x2000, 0x3000, false)),
            (3, c(0x2100, 0x2200, false)),
            (4, c(0x2100, 0x2200, false)),
            (5, c(0x4000, 0x4800, true)),
        ]);
        let cases = [
            (0x0fff, None),
            (0x1000, Some(1)),
            (0x2000, Some(2)),
            (0x2150, Some(4)),
            (0x2200, Some(2)),
            (0x4100, Some(1)),
            (0x5000, None),
        ];
        cases.iter().all(|&(at, want)| f(&chunks, at) == want)
    }

    #[test]
    fn a_touch_goes_to_the_innermost_chunk() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        assert!(attributes_as_it_should(|chunks, at| whose(
            chunks.iter(),
            at
        )));
        // The deliberately broken variant (the outermost chunk) fails the same cases.
        let outermost = |chunks: &BTreeMap<u32, Chunk>, at: usize| {
            chunks
                .iter()
                .filter(|(_, c)| !c.held && c.at <= at && at < c.end)
                .max_by_key(|(_, c)| c.end - c.at)
                .map(|(&id, _)| id)
        };
        assert!(!attributes_as_it_should(outermost));
        // And so in the handler: the inner chunk on a page, the outer one beside it, nothing beside both.
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(3, true, 8);
        let outer = m.watch(PAGE, 2 * PAGE);
        let inner = m.watch(PAGE + 100, 100);
        let small = m.watch(10, 10);
        read_at(m.at + PAGE + 150);
        read_at(m.at + 2 * PAGE + 1);
        let beside = COUNTS[BESIDE].load(Relaxed);
        read_at(m.at + 30);
        assert_eq!(faults_of(inner), [(faults_of(inner)[0].0, 50, false)]);
        assert_eq!(
            faults_of(outer).iter().map(|f| f.1).collect::<Vec<_>>(),
            [PAGE as u32 + 1]
        );
        assert!(faults_of(small).is_empty());
        assert_eq!(COUNTS[BESIDE].load(Relaxed), beside + 1);
    }

    #[test]
    fn pages_the_layer_guards_are_left_alone_unless_forced() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        for force in [false, true] {
            let _s = Session::new(&[KEY], 50, force);
            let m = Memory::new(3, true, 9);
            lock(&GUARDED).push(m.at / PAGE + 1);
            let id = m.watch(0, m.len);
            let middle = if force { PAGE_NOACCESS } else { PAGE_READWRITE };
            assert_eq!(
                [m.protection(0), m.protection(1), m.protection(2)],
                [PAGE_NOACCESS, middle, PAGE_NOACCESS]
            );
            // Nor taken by a sweep.
            watch().sweep();
            assert_eq!(m.protection(1), middle);
            chunk_ended(ChunkId(id));
        }
    }

    #[test]
    fn a_touch_from_outside_the_title_gives_the_chunk_back_unless_forced() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        for force in [false, true] {
            let _s = Session::new(&[KEY], 20, force);
            // The title's image, as far as the watch knows, is a page with none of the test's code.
            *lock(&IMAGE) = Some((PAGE as u64, PAGE as u32));
            let m = Memory::new(2, true, 10);
            let id = m.watch(0, m.len);
            assert_eq!(read_at(m.at + 9).0, pattern(10, 9));
            assert!(
                faults_of(id).is_empty(),
                "not the title's touch: not recorded"
            );
            assert_eq!(watch().chunks[&id].held, !force);
            if force {
                assert_eq!(m.protection(1), PAGE_NOACCESS);
                wait_until(Duration::from_secs(5), || m.protection(0) == PAGE_NOACCESS)
                    .expect("closed again");
                assert_eq!(read_at(m.at + PAGE).0, pattern(10, PAGE));
                assert!(faults_of(id).is_empty());
            } else {
                assert_eq!(
                    (m.protection(0), m.protection(1)),
                    (PAGE_READWRITE, PAGE_READWRITE)
                );
                watch().sweep();
                std::thread::sleep(Duration::from_millis(60));
                assert_eq!(
                    (m.protection(0), m.protection(1)),
                    (PAGE_READWRITE, PAGE_READWRITE)
                );
                assert!(watch().told.is_empty() || watch().told == [KEY]);
            }
        }
    }

    #[test]
    fn pages_committed_after_the_chunk_are_closed_by_the_sweep() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(2, false, 0);
        let id = m.watch(0, m.len);
        assert!(watch().pages.is_empty());
        m.commit(1);
        watch().sweep();
        assert_eq!(m.protection(1), PAGE_NOACCESS);
        let (value, site) = read_at(m.at + PAGE + 2);
        assert_eq!(value, 0);
        assert_eq!(faults_of(id), [(site_offset(site), PAGE as u32 + 2, false)]);
    }

    #[test]
    fn a_kernel_write_into_watched_pages_lands_after_kernel_writing() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        use std::io::{Read, Seek, Write};
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(2, true, 11);
        let id = m.watch(0, m.len);
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"from the disk").unwrap();
        // `ReadFile` inside: the kernel writes the pages, with no fault the handler sees.
        let read = |file: &mut std::fs::File| {
            file.rewind().unwrap();
            // SAFETY: 13 bytes of our memory, nothing else refers to them.
            let into = unsafe { std::slice::from_raw_parts_mut((m.at + PAGE - 6) as *mut u8, 13) };
            file.read(into).is_ok_and(|n| n == 13)
        };
        assert!(!read(&mut file), "a kernel write into a closed page fails");
        kernel_writing(m.at + PAGE - 6, 13);
        assert!(read(&mut file));
        assert!(faults_of(id).is_empty());
        chunk_ended(ChunkId(id));
        assert_eq!(&m.bytes()[PAGE - 6..PAGE + 7], b"from the disk");
    }

    /// The runtime's two calls before a write that does not fault into the handler (`crate::watch::kernel_writing`
    /// and `crate::watch::writing`) open the watched pages of the range, and no others.
    #[test]
    fn the_watchs_calls_before_a_kernel_write_open_the_watched_pages() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(3, true, 12);
        let id = m.watch(0, m.len);
        assert_eq!(
            [m.protection(0), m.protection(1), m.protection(2)],
            [PAGE_NOACCESS; 3]
        );
        let held = crate::watch::kernel_writing(m.at, PAGE);
        assert_eq!(
            [m.protection(0), m.protection(1), m.protection(2)],
            [PAGE_READWRITE, PAGE_NOACCESS, PAGE_NOACCESS]
        );
        drop(held);
        crate::watch::writing(m.at + 2 * PAGE, 16);
        assert_eq!(
            [m.protection(0), m.protection(1), m.protection(2)],
            [PAGE_READWRITE, PAGE_NOACCESS, PAGE_READWRITE]
        );
        // Not the title's touches: nothing is recorded.
        assert!(faults_of(id).is_empty());
        chunk_ended(ChunkId(id));
    }

    /// A chunk the memory hooks make (`crate::re_mem`) with a listed key is watched from then on, under the
    /// hooks' own chunk number; one with another key is not; and when the hooks end it (the title's free, told
    /// before it runs) its pages are the title's again.
    #[test]
    fn chunks_of_the_memory_hooks_are_watched_and_given_back() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        use crate::re_mem::tests::{allocated_with_key, recorded, telling_the_read_watch};
        let _s = Session::new(&[KEY], 50, false);
        let (m, other) = (Memory::new(2, true, 21), Memory::new(1, true, 22));
        let ((id, site), records) = telling_the_read_watch(|| {
            let id = allocated_with_key(KEY, m.at, m.len);
            allocated_with_key(KEY + 1, other.at, other.len);
            assert_eq!(
                (m.protection(0), m.protection(1), other.protection(0)),
                (PAGE_NOACCESS, PAGE_NOACCESS, PAGE_READWRITE)
            );
            let (value, site) = read_at(m.at + 9);
            assert_eq!(value, pattern(21, 9));
            assert_eq!(m.protection(1), PAGE_NOACCESS);
            // The title frees it: the hook runs before the call does, and the pages are the title's again.
            crate::re_mem::virtual_freed(m.at, 0, 0x8000);
            assert_eq!(
                (m.protection(0), m.protection(1)),
                (PAGE_READWRITE, PAGE_READWRITE)
            );
            (id, site)
        });
        // The fault names the chunk by the number its Chunk record has.
        assert_eq!(faults_of(id), [(site_offset(site), 9, false)]);
        assert!(records.iter().any(|r| matches!(
            *r,
            Record::Chunk { id: chunk, key, address, .. }
                if chunk == ChunkId(id) && key == ContextKey(KEY) && address == m.at as u64
        )));
        assert_eq!(m.bytes(), (0..m.len).map(|i| pattern(21, i)).collect::<Vec<u8>>());
        // A test's hooks that do not ask for it tell the process's watch nothing.
        let again = Memory::new(1, true, 23);
        recorded(|| allocated_with_key(KEY, again.at, again.len));
        assert_eq!(again.protection(0), PAGE_READWRITE);
    }

    /// A touch from outside the title's image gives the chunk back, and its key is recorded as not confirmed,
    /// once a chunk: what the reports list.
    #[test]
    fn a_chunk_given_back_is_recorded_as_not_confirmed() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(2, true, 24);
        let id = m.watch(0, m.len);
        // The title's image is elsewhere: this test's reads are not the title's.
        *lock(&IMAGE) = Some((0x10, 0x10));
        let (value, _) = read_at(m.at + 3);
        assert_eq!(value, pattern(24, 3));
        let (value, _) = read_at(m.at + PAGE + 3);
        assert_eq!(value, pattern(24, PAGE + 3));
        let unconfirmed: Vec<Record> = lock(&SEEN_RECORDS)
            .iter()
            .filter(|r| matches!(r, Record::ReadUnconfirmed { .. }))
            .copied()
            .collect();
        assert_eq!(
            unconfirmed,
            [Record::ReadUnconfirmed {
                chunk: ChunkId(id),
                key: ContextKey(KEY),
                frame: victory_re::current_frame(),
                why: NOT_THE_TITLES_TOUCH,
            }]
        );
        assert!(faults_of(id).is_empty());
    }

    /// A fault for the seeded tests: an exception record and a context, every byte the test's.
    #[repr(C)]
    struct Fault {
        record: EXCEPTION_RECORD,
        context: CONTEXT,
    }

    impl Fault {
        fn bytes(&self) -> Vec<u8> {
            // SAFETY: plain data, every byte written by `Fault::seeded`.
            unsafe {
                std::slice::from_raw_parts((self as *const Fault).cast::<u8>(), size_of::<Fault>())
                    .to_vec()
            }
        }

        /// A fault from seed `x`, at an address `at` picks; `None` if it would be the watch's own (an access violation
        /// of a read or a write in a watched page).
        fn seeded(
            x: &mut u64,
            at: impl Fn(u64) -> usize,
            watched: impl Fn(usize) -> bool,
        ) -> Option<Box<Fault>> {
            let mut next = || {
                *x ^= *x << 13;
                *x ^= *x >> 7;
                *x ^= *x << 17;
                *x
            };
            // SAFETY: plain data; every byte is set below.
            let mut f: Box<Fault> = Box::new(unsafe { std::mem::zeroed() });
            // SAFETY: the bytes of our own box.
            let raw = unsafe {
                std::slice::from_raw_parts_mut(
                    (&mut *f as *mut Fault).cast::<u8>(),
                    size_of::<Fault>(),
                )
            };
            raw.iter_mut().for_each(|b| *b = next() as u8);
            const CODES: [u32; 6] = [
                0xc000_0005,
                0xc000_0005,
                0xc000_0005,
                0x8000_0001,
                0x8000_0003,
                0xc000_0094,
            ];
            let pick = next();
            f.record.ExceptionCode = if pick % 8 < 6 {
                CODES[pick as usize % 6]
            } else {
                next() as u32
            } as NTSTATUS;
            f.record.NumberParameters =
                [0, 1, 2, 2, 2, 3, 15, next() as u32 % 16][next() as usize % 8];
            f.record.ExceptionInformation[0] = [0, 1, 8, next() as usize][next() as usize % 4];
            f.record.ExceptionInformation[1] = at(next());
            let r = &f.record;
            let ours = r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
                && r.NumberParameters >= 2
                && r.ExceptionInformation[0] <= 1
                && watched(r.ExceptionInformation[1]);
            (!ours).then_some(f)
        }
    }

    /// `crate::watch::install`'s handler before the hook: its own logic (`look`) alone.
    fn old_on_write(
        info: *mut EXCEPTION_POINTERS,
        look: &mut dyn FnMut(*mut EXCEPTION_POINTERS) -> i32,
    ) -> i32 {
        look(info)
    }

    /// The same with the hook, as `crate::watch::install`'s handler has it.
    fn on_write(
        info: *mut EXCEPTION_POINTERS,
        look: &mut dyn FnMut(*mut EXCEPTION_POINTERS) -> i32,
    ) -> i32 {
        // SAFETY: the test's own record and context.
        if unsafe { on_fault(info) } {
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        look(info)
    }

    /// Runs `seeded` faults through the handler with and without the hook: the same answers, the old logic sees
    /// the same bytes, and nothing of the fault or the watch is changed.
    fn same_as_the_old_handler(faults: &[Box<Fault>], m: &Memory) {
        let pages_before = watch().pages.clone();
        let protections: Vec<u32> = (0..m.len / PAGE).map(|p| m.protection(p)).collect();
        for (n, f) in faults.iter().enumerate() {
            let before = f.bytes();
            let answer = |seen: &[u8]| {
                // (A hash of what the old logic was given decides its answer.)
                let h = seen.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
                });
                (
                    h,
                    if h & 1 == 0 {
                        EXCEPTION_CONTINUE_SEARCH
                    } else {
                        EXCEPTION_CONTINUE_EXECUTION
                    },
                )
            };
            let run = |handler: fn(
                *mut EXCEPTION_POINTERS,
                &mut dyn FnMut(*mut EXCEPTION_POINTERS) -> i32,
            ) -> i32| {
                let mut copy: Box<Fault> = Box::new(unsafe { std::mem::zeroed() });
                // SAFETY: plain data of the same type.
                unsafe {
                    std::ptr::copy_nonoverlapping(&**f as *const Fault, &mut *copy as *mut Fault, 1)
                };
                let mut info = EXCEPTION_POINTERS {
                    ExceptionRecord: &mut copy.record,
                    ContextRecord: &mut copy.context,
                };
                let mut seen = None;
                let mut look = |info: *mut EXCEPTION_POINTERS| {
                    // SAFETY: the pointers made above.
                    let f = unsafe { &*((*info).ExceptionRecord as *const Fault) };
                    let (h, a) = answer(&f.bytes());
                    seen = Some(h);
                    a
                };
                let a = handler(&mut info, &mut look);
                (a, seen, copy.bytes())
            };
            let (old, new) = (run(old_on_write), run(on_write));
            assert_eq!(old.0, new.0, "fault {n}: the answer");
            assert_eq!(old.1, new.1, "fault {n}: what the old logic saw");
            assert!(new.1.is_some(), "fault {n}: the old logic was asked");
            assert!(
                new.2 == before && old.2 == before,
                "fault {n}: the fault changed"
            );
        }
        assert!(lock(&SEEN_RECORDS).is_empty());
        assert_eq!(watch().pages, pages_before);
        assert_eq!(
            (0..m.len / PAGE)
                .map(|p| m.protection(p))
                .collect::<Vec<_>>(),
            protections
        );
    }

    #[test]
    fn faults_outside_the_watched_ranges_reach_the_old_handler_untouched() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(5, true, 12);
        m.watch(PAGE, PAGE);
        m.watch(3 * PAGE, PAGE);
        let watched = |at: usize| {
            [1, 3]
                .iter()
                .any(|p| (m.at + p * PAGE..m.at + (p + 1) * PAGE).contains(&at))
        };
        // Anywhere; the pages around the watched ones (page 2 lies between them, where faults are looked up); and
        // the watched ones with faults that are not the watch's.
        let at = |r: u64| match r % 4 {
            0 => r as usize,
            _ => m.at + (r >> 8) as usize % m.len,
        };
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let faults: Vec<Box<Fault>> =
            std::iter::from_fn(|| Some(Fault::seeded(&mut x, at, watched)))
                .flatten()
                .take(4000)
                .collect();
        let looked_up = faults
            .iter()
            .filter(|f| {
                let r = &f.record;
                r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
                    && r.NumberParameters >= 2
                    && r.ExceptionInformation[0] <= 1
                    && (m.at + 2 * PAGE..m.at + 3 * PAGE).contains(&r.ExceptionInformation[1])
            })
            .count();
        assert!(looked_up > 40, "{looked_up}");
        assert!(faults.iter().any(|f| f.record.ExceptionCode
            == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            && watched(f.record.ExceptionInformation[1])));
        same_as_the_old_handler(&faults, &m);
    }

    #[test]
    fn with_the_switch_off_the_handler_is_the_old_one() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let m = Memory::new(3, true, 13);
        m.watch(PAGE, PAGE);
        ON.store(false, SeqCst);
        // Every fault, the watch's own among them.
        let at = |r: u64| m.at + (r >> 8) as usize % (3 * PAGE);
        let mut x = 0x1234_5678_9abc_def1_u64;
        let faults: Vec<Box<Fault>> =
            std::iter::from_fn(|| Some(Fault::seeded(&mut x, at, |_| false)))
                .flatten()
                .take(4000)
                .collect();
        same_as_the_old_handler(&faults, &m);
    }

    static LAST_AT: AtomicUsize = AtomicUsize::new(0);
    static LAST_SEEN: AtomicUsize = AtomicUsize::new(0);

    /// A handler after the others: takes a read of the test's own no-access page.
    unsafe extern "system" fn last(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: as the system calls it.
        let r = unsafe { &*(*info).ExceptionRecord };
        let page = LAST_AT.load(SeqCst) / PAGE;
        if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            && r.NumberParameters >= 2
            && r.ExceptionInformation[0] == 0
            && r.ExceptionInformation[1] / PAGE == page
            && protect(page, PAGE_READWRITE).is_some()
        {
            LAST_SEEN.fetch_add(1, SeqCst);
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    #[test]
    fn a_real_fault_outside_the_watched_ranges_goes_on_to_the_handlers_after() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let _s = Session::new(&[KEY], 50, false);
        let watched = Memory::new(1, true, 14);
        let id = watched.watch(0, PAGE);
        let other = Memory::new(1, true, 15);
        assert!(protect(other.at / PAGE, PAGE_NOACCESS).is_some());
        LAST_AT.store(other.at, SeqCst);
        LAST_SEEN.store(0, SeqCst);
        // SAFETY: a handler of this test's, taken away below.
        let handler = unsafe { AddVectoredExceptionHandler(0, Some(last)) };
        assert!(!handler.is_null());
        let value = read_at(other.at + 3).0;
        // SAFETY: the handler added above.
        unsafe { RemoveVectoredExceptionHandler(handler) };
        assert_eq!(value, pattern(15, 3));
        assert_eq!(
            LAST_SEEN.load(SeqCst),
            1,
            "the fault went on past the watch's handler"
        );
        assert!(faults_of(id).is_empty());
        assert_eq!(watched.protection(0), PAGE_NOACCESS);
    }
}
