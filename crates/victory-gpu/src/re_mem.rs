//! Memory hooks of the reverse-engineering harness (component B; `study/re-build-spec.md` §1 B, §2.2): what the
//! title allocates, maps and frees, the heaps, resources and views it makes, and per chunk and frame what it and
//! the card did with that memory and what it cost our layer. Records go to `victory_re::put` with
//! `VICTORY_RE=<dir>` and `VICTORY_RE_MEM=1`, in diagnostics builds only.
//!
//! Every hook asks [`on`] first, inline: with `VICTORY_RE` unset that is one relaxed load and a branch at the
//! hooked site; what a hook does when it records is out of line ([`cold`]). Hooks whose arguments cost anything
//! are written at their call sites as `if re_mem::on() { .. }`. Nothing here changes what the hooked code does:
//! hooks read their arguments and our own tables, never title memory (but for the page numbers the title hands
//! its mapping and storage calls, read to name a chunk), and hold no lock of anyone else's.
//!
//! **Chunks.** A chunk is one allocation, heap, resource or (with `VICTORY_RE_CHAIN_MAPS=1`) mapping the title
//! makes, numbered in the order seen. Chunks may overlap: a commit lies in its reservation, a resource in a heap
//! or in memory the title reserved, resources alias. An address belongs to the newest live chunk that covers it
//! ([`Intervals`]): the most specific one where chunks nest, the current one where they alias. Physical pages
//! have no address: their chunk is found by page number. An address no chunk covers counts for chunk 0.
//!
//! **Keys.** A chunk's context key is the hash of the title's call chain at the hook (§2.4), or, where that
//! cannot tell uses apart, a key made from what the chunk is (`victory_re::attribution`, the one rule the
//! reports apply to older recordings too): a virtual allocation's folds in what the title asked for; a texture
//! the layer makes itself for a view the title placed at an address ([`layer_made`]) is keyed by what the view
//! says it is and by the outermost chunk it lies in. Such a texture has no end of its own (the layer keeps
//! it), so its chunk ends when pages are mapped into its range or the range is freed: what it named is gone.
//!
//! **Mappings as chunks** (`VICTORY_RE_CHAIN_MAPS=1`) lie under the title's resources and heaps and over its
//! allocations ([`State::lookup`]): an access inside a range the title maps pages into goes to the resource
//! there, else to the mapping that shows at that address (keyed by the title's mapping call, or without one
//! by the range and by whose pages they are), else to the range.
//!
//! **Per frame**, at the present ([`presented`]): one Access record per chunk touched (written, asked, copied,
//! sent, declared, landed, fetched, storage-written; askings, guards, and the nanoseconds of each mechanism), the
//! mappings merged per chunk, kind and source (Map), the read-backs per chunk (ReadBack); then the harness's
//! frame boundary (`victory_re::frame`), which writes the frame's one Frame record. Every record's frame is
//! `victory_re::current_frame()`, the one frame number of the harness.
//!
//! **The read watch** (`crate::re_read`) is told of every chunk with a CPU address of the title's (allocations,
//! mapped views, resources) when it is made, and before its memory goes.
//!
//! **Not seen here** (no hook at those places): the time of snapshots and compares, and host copies other than
//! those of title buffers and windows (host textures, twins, pool pieces, targets: no single place makes and
//! lets go of each). Host copies are recorded made when first refreshed.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Instant;

use victory_re::attribution::{Keyer, Of, is_mapping};
use victory_re::{
    Access, ChunkId, ContextKey, CopyEvent, CopyPlace, EndHow, Entry, MapKind, Phase, ReadBackWhy,
    Record, StorageEvent, TextureEvent, ViewAs,
};

use crate::shadow::Shadow;

/// Whether the memory hooks record: `VICTORY_RE` (the writer runs) and `VICTORY_RE_MEM=1`. With `VICTORY_RE`
/// unset, one relaxed load.
#[inline]
pub fn on() -> bool {
    #[cfg(test)]
    if tests::capturing() {
        return true;
    }
    victory_re::recording() && mem_switch()
}

/// Whether the run records at all (the Frame records go with any recorder).
#[inline]
fn recording() -> bool {
    #[cfg(test)]
    if tests::capturing() {
        return true;
    }
    victory_re::recording()
}

fn mem_switch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RE_MEM").is_some_and(|v| v == "1"))
}

/// `VICTORY_RE_CHAIN_MAPS=1`: every mapping is a chunk of its own, with a context key (§2.4); else a Map record
/// carries the chunk it lies in, and mappings are merged per frame.
fn chain_maps() -> bool {
    #[cfg(test)]
    if let Some(on) = tests::chain_maps() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RE_CHAIN_MAPS").is_some_and(|v| v == "1"))
}

/// Frames skipped before the walk: none. The walk passes over our own frames by address (`chain_of`), and how many
/// of them sit above the title's call depends on inlining, which differs between this hook and the other
/// (`crate::re_mem`, `crate::re_place`). A fixed count of 2 swallowed the title's innermost frame in one of the
/// two and not the other, so the placer's keys never met the table's. Both must stay at 0 to agree.
const SKIP: u32 = 0;

/// The watch's page and the kernel's (`crate::watch`).
const PAGE: u64 = crate::watch::PAGE as u64;
const KERNEL_PAGE: u64 = 4096;
/// Physical page numbers count 4 KiB frames (`victory_hle`'s xmem: `FRAMES`).
const FRAMES: usize = (PAGE / KERNEL_PAGE) as usize;

/// Microseconds since the Unix epoch, on a monotonic clock anchored once.
fn now_us() -> u64 {
    static ANCHOR: LazyLock<(Instant, u64)> = LazyLock::new(|| {
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros() as u64);
        (Instant::now(), unix)
    });
    ANCHOR.1 + ANCHOR.0.elapsed().as_micros() as u64
}

fn nanos(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_nanos() as u64
}

/// For "two clock reads around a step": now, if recording.
#[inline]
pub(crate) fn started() -> Option<Instant> {
    on().then(Instant::now)
}

thread_local! {
    /// Where this thread's refresh stood: when its asking began (the refresh's start, or the end of its last
    /// copy), and whether the last asking guarded.
    static REFRESH: Cell<(Option<Instant>, bool)> = const { Cell::new((None, false)) };
    /// A scatter call is being recorded: its single-page maps are part of it.
    static IN_SCATTER: Cell<bool> = const { Cell::new(false) };
    /// The layer is making a resource of its own on this thread ([`layer_made`]).
    static LAYER_MADE: Cell<bool> = const { Cell::new(false) };
}

// ---------------------------------------------------------------------------------------------------------------
// The address-to-chunk lookup.

/// Live chunks by address, and for every address the newest live chunk that covers it.
///
/// `painted` holds disjoint segments, each named by the newest live chunk over all of it. A new chunk is the
/// newest of all (ids only grow), so it paints its range over whatever was there. A chunk that ends gives its
/// segments back to the newest live chunks under them, found among `live`.
#[derive(Default)]
pub(crate) struct Intervals {
    /// Live chunks by length class (the bit length of their length: a chunk of class k is shorter than
    /// 2^k bytes, so one that reaches `at` starts after `at - 2^k`), each by (start, id): their end.
    live: Vec<BTreeMap<(u64, u32), u64>>,
    /// Segments by start: end and the chunk that shows there.
    painted: BTreeMap<u64, (u64, u32)>,
    /// The model test's broken variant: an end does not give the range back to the chunks under it.
    #[cfg(test)]
    broken: bool,
}

/// [`Intervals::live`]'s class of a chunk `len` bytes long.
fn class(len: u64) -> usize {
    (u64::BITS - len.leading_zeros()) as usize
}

impl Intervals {
    /// Chunk `id`, newer than every live one, over `[start, end)`.
    pub(crate) fn insert(&mut self, id: u32, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let k = class(end - start);
        if self.live.len() <= k {
            self.live.resize_with(k + 1, BTreeMap::new);
        }
        self.live[k].insert((start, id), end);
        self.cut(start, end);
        self.painted.insert(start, (end, id));
    }

    /// Chunk `id` over `[start, end)` ended.
    pub(crate) fn remove(&mut self, id: u32, start: u64, end: u64) {
        let k = class(end.saturating_sub(start));
        if self
            .live
            .get_mut(k)
            .and_then(|live| live.remove(&(start, id)))
            .is_none()
        {
            return;
        }
        // Its segments start inside its range (a newer chunk only cut them).
        let mine: Vec<(u64, u64)> = self
            .painted
            .range(start..end)
            .filter(|(_, (_, at))| *at == id)
            .map(|(&s, &(e, _))| (s, e))
            .collect();
        for (s, e) in mine {
            self.painted.remove(&s);
            #[cfg(test)]
            if self.broken {
                continue;
            }
            let under = self.overlapping(s, e);
            let mut cuts: Vec<u64> = vec![s, e];
            for &(_, cs, ce) in &under {
                cuts.extend([cs.max(s), ce.min(e)]);
            }
            cuts.sort_unstable();
            cuts.dedup();
            for w in cuts.windows(2) {
                let (a, b) = (w[0], w[1]);
                if let Some(top) = under
                    .iter()
                    .filter(|&&(_, cs, ce)| cs <= a && ce >= b)
                    .map(|c| c.0)
                    .max()
                {
                    self.painted.insert(a, (b, top));
                }
            }
        }
    }

    /// Live chunks over any of `[start, end)`: id, start, end.
    pub(crate) fn overlapping(&self, start: u64, end: u64) -> Vec<(u32, u64, u64)> {
        let mut out = Vec::new();
        for (k, live) in self
            .live
            .iter()
            .enumerate()
            .filter(|(_, live)| !live.is_empty())
        {
            let lo = start.saturating_sub(1u64.checked_shl(k as u32).unwrap_or(u64::MAX));
            out.extend(
                live.range((lo, 0)..(end, 0))
                    .filter(|&(_, &ce)| ce > start)
                    .map(|(&(cs, id), &ce)| (id, cs, ce)),
            );
        }
        out
    }

    /// The chunk that shows at `at`.
    pub(crate) fn lookup(&self, at: u64) -> Option<u32> {
        self.painted
            .range(..=at)
            .next_back()
            .filter(|(_, (e, _))| *e > at)
            .map(|(_, &(_, id))| id)
    }

    /// `[start, end)` in pieces, each with the chunk that shows there (0: none), in address order.
    pub(crate) fn pieces(&self, start: u64, end: u64) -> Vec<(u64, u64, u32)> {
        let mut out = Vec::new();
        if start >= end {
            return out;
        }
        let first = self
            .painted
            .range(..start)
            .next_back()
            .filter(|(_, (e, _))| *e > start)
            .map(|(&s, &v)| (s, v));
        let mut at = start;
        for (s, (e, id)) in first
            .into_iter()
            .chain(self.painted.range(start..end).map(|(&s, &v)| (s, v)))
        {
            let (a, b) = (s.max(start), e.min(end));
            if a > at {
                out.push((at, a, 0));
            }
            out.push((a, b, id));
            at = b;
        }
        if at < end {
            out.push((at, end, 0));
        }
        out
    }

    /// Takes `[start, end)` out of the painted segments (the parts of them outside it stay).
    fn cut(&mut self, start: u64, end: u64) {
        if let Some((&s, &(e, id))) = self.painted.range(..start).next_back()
            && e > start
        {
            self.painted.insert(s, (start, id));
            if e > end {
                self.painted.insert(end, (e, id));
            }
        }
        let inside: Vec<u64> = self.painted.range(start..end).map(|(&s, _)| s).collect();
        for s in inside {
            if let Some((e, id)) = self.painted.remove(&s)
                && e > end
            {
                self.painted.insert(end, (e, id));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The recorder's state.

/// What we know of a live chunk.
#[derive(Clone, Copy)]
struct Chunk {
    start: u64,
    end: u64,
    entry: Entry,
    /// The chunk it lies in, as its record says (read by the attribution test's negative control).
    #[cfg_attr(not(test), allow(dead_code))]
    parent: u32,
    /// A virtual allocation at an address the title chose (a commit in its reservation): a decommit ends it.
    commit: bool,
    /// In the address map (physical pages are not).
    addressed: bool,
    /// The view kinds seen, a bit each ([`ViewAs`]).
    viewed: u8,
    /// A resource the layer made itself ([`layer_made`]): it ends when its range is mapped into or freed.
    ours: bool,
}

/// Physical pages of one allocation: the first page number, how many, and which were freed.
struct Physical {
    first: usize,
    n: usize,
    freed: Vec<u64>,
    left: usize,
}

/// Merged mappings of a frame: lowest address, bytes, calls.
type Merged = (u64, u64, u32);

/// What the read watch (`crate::re_read`) is told of a chunk with a CPU address of the title's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Note {
    Made { id: u32, key: ContextKey, address: u64, size: u64 },
    Ended(u32),
}

/// Whether chunks of `entry` are memory the title's processor addresses (the read watch is told of them): its
/// allocations, the views it maps, its resources. Not physical pages (mapped nowhere yet), nor heaps (the
/// resources placed in them are chunks of their own).
fn title_addressed(entry: Entry) -> bool {
    matches!(
        entry,
        Entry::VirtualAlloc
            | Entry::Map
            | Entry::ScatterMap
            | Entry::Alias
            | Entry::PageMappingCopy
            | Entry::Committed
            | Entry::Placed
    )
}

pub(crate) struct State {
    next: u32,
    frame: u32,
    map: Intervals,
    /// Mappings that are chunks (`VICTORY_RE_CHAIN_MAPS=1`): they show where no resource or heap does.
    shown: Intervals,
    /// The keys of chunks, as the reports make them for older recordings (`victory_re::attribution`).
    keyer: Keyer,
    chunks: HashMap<u32, Chunk>,
    /// Physical page allocations by first page number: chunk.
    pages: BTreeMap<usize, u32>,
    physical: HashMap<u32, Physical>,
    /// Heaps and resources by object address; heaps by their memory's address.
    objects: HashMap<usize, u32>,
    heap_memory: HashMap<u64, u32>,
    /// Host copies of title memory by copy number: the chunk and what each place holds.
    copies: HashMap<u64, (u32, Vec<(CopyPlace, u64)>)>,
    /// This frame's.
    access: BTreeMap<u32, Access>,
    maps: BTreeMap<(u32, u8, u32), Merged>,
    backs: BTreeMap<(u32, u8), (u64, u64, u32)>,
    /// Bytes copied from the card's memory into PC memory, and the copies, by chunk (0: in no chunk).
    links: BTreeMap<u32, (u64, u64)>,
    last_draws: u64,
    last_submissions: u64,
    /// Chunks made and ended since the read watch was last told ([`tell`]).
    notes: Vec<Note>,
    /// Records go here (tests) instead of to the writer.
    #[cfg(test)]
    records: Vec<Record>,
    /// The attribution test's negative control: every piece counts for the chunk its chunk lies in.
    #[cfg(test)]
    wrong: bool,
    /// The mapping model's negative control: mappings go into the one map, the newest chunk showing.
    #[cfg(test)]
    newest_shows: bool,
    /// A test's own state whose hooks record ([`tests::recorded`]): its frames count the link back, as a
    /// run's do with the switch.
    #[cfg(test)]
    counting: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::new()));

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    #[cfg(test)]
    let f = match tests::run(f) {
        Ok(r) => return r,
        Err(f) => f,
    };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut state)
}

/// Runs `f` on the recorder's state; then, with the state's lock let go, tells the read watch of the chunks
/// `f` made and ended, in their order ([`tell`]). A hook that runs before the title's call does (a free, an
/// unmapping, a resource let go) so tells the watch before the memory goes.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let (r, notes) = with_state(|s| {
        let r = f(s);
        (r, std::mem::take(&mut s.notes))
    });
    if !notes.is_empty() {
        tell(&notes);
    }
    r
}

/// The read watch is told (out of line: only chunks made and ended come here).
#[cold]
#[inline(never)]
fn tell(notes: &[Note]) {
    // (A test's own state tells the process's watch only where the test asks: the watch's tests run beside.)
    #[cfg(test)]
    if !tests::telling() {
        return;
    }
    for note in notes {
        match *note {
            Note::Made { id, key, address, size } => crate::re_read::chunk_created(ChunkId(id), key, address, size),
            Note::Ended(id) => crate::re_read::chunk_ended(ChunkId(id)),
        }
    }
}

fn sat32(n: u64) -> u32 {
    n.min(u64::from(u32::MAX)) as u32
}

fn add32(field: &mut u32, n: u64) {
    *field = field.saturating_add(sat32(n));
}

fn add16(field: &mut u16, n: u64) {
    *field = field.saturating_add(n.min(u64::from(u16::MAX)) as u16);
}

impl State {
    pub(crate) fn new() -> State {
        State {
            next: 1,
            frame: 0,
            map: Intervals::default(),
            shown: Intervals::default(),
            keyer: Keyer::default(),
            chunks: HashMap::new(),
            pages: BTreeMap::new(),
            physical: HashMap::new(),
            objects: HashMap::new(),
            heap_memory: HashMap::new(),
            copies: HashMap::new(),
            access: BTreeMap::new(),
            maps: BTreeMap::new(),
            backs: BTreeMap::new(),
            links: BTreeMap::new(),
            last_draws: 0,
            last_submissions: 0,
            notes: Vec::new(),
            #[cfg(test)]
            records: Vec::new(),
            #[cfg(test)]
            wrong: false,
            #[cfg(test)]
            newest_shows: false,
            #[cfg(test)]
            counting: false,
        }
    }

    fn emit(&mut self, record: Record) {
        #[cfg(test)]
        {
            self.records.push(record);
        }
        #[cfg(not(test))]
        victory_re::put(&record);
    }

    /// A new chunk: its record, and its place in the address map if `addressed`.
    #[allow(clippy::too_many_arguments)] // the record's own fields
    fn chunk(
        &mut self,
        entry: Entry,
        key: (ContextKey, [u32; 6], u8),
        kind: u32,
        flags: u64,
        start: u64,
        size: u64,
        parent: u32,
        addressed: bool,
        protection: u32,
        of: Of,
    ) -> u32 {
        let id = self.next;
        self.next += 1;
        let end = start.saturating_add(size);
        let ours = matches!(of, Of::Resource { ours: true, .. });
        self.chunks.insert(
            id,
            Chunk {
                start,
                end,
                entry,
                parent,
                commit: false,
                addressed,
                viewed: 0,
                ours,
            },
        );
        if addressed {
            if self.under(entry) {
                self.shown.insert(id, start, end);
            } else {
                self.map.insert(id, start, end);
            }
        }
        let (hashed, mut chain, mut chain_len) = key;
        // The key of what the chunk is, where the hook's key is the bare hash of its chain: the rule the
        // reports apply to a recording made before this (`victory_re::attribution::attribute`). (A key that
        // is not such a hash is a test's own number, and stands.)
        let bare = hashed
            == victory_re::context::key_of(
                entry,
                &chain[..usize::from(chain_len).min(victory_re::context::MAX_DEPTH)],
            );
        let key = if bare || ours {
            self.keyer.key(entry, hashed, parent, of)
        } else {
            hashed
        };
        if ours {
            // Whatever frames the stack held when the layer made it are no allocation site.
            (chain, chain_len) = ([0; 6], 0);
        }
        self.keyer.made(id, parent, key);
        if addressed && title_addressed(entry) {
            self.notes.push(Note::Made { id, key, address: start, size });
        }
        let frame = self.frame;
        self.emit(Record::Chunk {
            id: ChunkId(id),
            frame,
            key,
            entry,
            kind,
            flags,
            address: start,
            size,
            parent: ChunkId(parent),
            chain_len,
            chain,
            protection,
        });
        id
    }

    fn end(&mut self, id: u32, how: EndHow) {
        let Some(c) = self.chunks.remove(&id) else {
            return;
        };
        if c.addressed {
            if self.under(c.entry) {
                self.shown.remove(id, c.start, c.end);
            } else {
                self.map.remove(id, c.start, c.end);
            }
            if title_addressed(c.entry) {
                self.notes.push(Note::Ended(id));
            }
        }
        let frame = self.frame;
        self.emit(Record::ChunkEnd {
            id: ChunkId(id),
            frame,
            how,
        });
    }

    /// Whether chunks of `entry` are kept under the title's resources and heaps ([`State::shown`]).
    fn under(&self, entry: Entry) -> bool {
        #[cfg(test)]
        if self.newest_shows {
            return false;
        }
        is_mapping(entry)
    }

    /// Whether a mapping there shows instead of chunk `id`: over no chunk, and over an allocation.
    fn bare(&self, id: u32) -> bool {
        id == 0 || self.chunks.get(&id).is_some_and(|c| c.entry == Entry::VirtualAlloc)
    }

    /// The chunk an address belongs to: the newest live allocation, heap or resource over it; where that is
    /// an allocation (or nothing), the newest mapping that is a chunk there, if any.
    fn lookup(&self, at: u64) -> u32 {
        let top = self.map.lookup(at).unwrap_or(0);
        if self.bare(top)
            && let Some(mapping) = self.shown.lookup(at)
        {
            return mapping;
        }
        top
    }

    /// `[start, end)` in pieces, each with the chunk it belongs to ([`State::lookup`]; 0: none), in address
    /// order.
    fn pieces(&self, start: u64, end: u64) -> Vec<(u64, u64, u32)> {
        let top = self.map.pieces(start, end);
        if self.shown.painted.is_empty() {
            return top;
        }
        let mut out = Vec::with_capacity(top.len());
        for (a, b, id) in top {
            if self.bare(id) {
                out.extend(
                    self.shown.pieces(a, b).into_iter().map(|(c, d, m)| (c, d, if m == 0 { id } else { m })),
                );
            } else {
                out.push((a, b, id));
            }
        }
        out
    }

    /// The chunk of physical page number `page`, and the page's index in it.
    fn page(&self, page: usize) -> Option<(u32, usize)> {
        let (_, &id) = self.pages.range(..=page).next_back()?;
        let p = self.physical.get(&id)?;
        let index = (page - p.first) / FRAMES;
        (index < p.n && (page - p.first).is_multiple_of(FRAMES)).then_some((id, index))
    }

    fn acc(&mut self, chunk: u32) -> &mut Access {
        let frame = self.frame;
        self.access.entry(chunk).or_insert_with(|| Access {
            chunk: ChunkId(chunk),
            frame,
            ..Access::default()
        })
    }

    /// `[start, end)` by chunk: bytes each, in address order of first appearance.
    fn split(&self, start: u64, end: u64) -> Vec<(u32, u64)> {
        let mut out: Vec<(u32, u64)> = Vec::new();
        for (a, b, id) in self.pieces(start, end) {
            #[cfg(test)]
            let id = if self.wrong {
                self.chunks.get(&id).map_or(id, |c| c.parent)
            } else {
                id
            };
            match out.iter_mut().find(|(c, _)| *c == id) {
                Some((_, n)) => *n += b - a,
                None => out.push((id, b - a)),
            }
        }
        out
    }

    /// Adds each chunk's bytes of `[start, end)` with `f`.
    fn spread(&mut self, start: u64, end: u64, f: impl Fn(&mut Access, u64)) {
        for (id, n) in self.split(start, end) {
            f(self.acc(id), n);
        }
    }

    /// Shares `ns` among the chunks of `ranges` by their bytes, with `f`.
    fn share(&mut self, ranges: &[(u64, u64)], ns: u64, f: impl Fn(&mut Access, u64)) {
        let total: u64 = ranges.iter().map(|&(a, b)| b.saturating_sub(a)).sum();
        if total == 0 || ns == 0 {
            return;
        }
        let mut by: Vec<(u32, u64)> = Vec::new();
        for &(a, b) in ranges {
            for (id, n) in self.split(a, b) {
                match by.iter_mut().find(|(c, _)| *c == id) {
                    Some((_, m)) => *m += n,
                    None => by.push((id, n)),
                }
            }
        }
        for (id, n) in by {
            f(
                self.acc(id),
                (u128::from(ns) * u128::from(n) / u128::from(total)) as u64,
            );
        }
    }

    // --- Allocations, maps, frees (the title's memory calls) ---

    #[allow(clippy::too_many_arguments)] // the record's own fields
    pub(crate) fn virtual_allocated(
        &mut self,
        key: (ContextKey, [u32; 6], u8),
        at: u64,
        size: u64,
        kind: u32,
        flags: u64,
        protection: u32,
        chosen: bool,
    ) -> u32 {
        let parent = self.lookup(at);
        let id = self.chunk(
            Entry::VirtualAlloc,
            key,
            kind,
            flags,
            at,
            size,
            parent,
            true,
            protection,
            Of::Allocation { kind, flags, protection },
        );
        if let Some(c) = self.chunks.get_mut(&id) {
            c.commit = chosen;
        }
        id
    }

    pub(crate) fn virtual_freed(&mut self, at: u64, size: u64, kind: u32) {
        const COALESCE: u32 = 0x1;
        const PRESERVE: u32 = 0x2;
        const DECOMMIT: u32 = 0x4000;
        const RELEASE: u32 = 0x8000;
        // Placeholders split or joined: nothing they show changes.
        if kind & (COALESCE | PRESERVE) != 0 || kind & (DECOMMIT | RELEASE) == 0 {
            return;
        }
        let release = kind & RELEASE != 0;
        let end = if size == 0 {
            // The whole reservation that starts there.
            let found = self
                .map
                .overlapping(at, at + 1)
                .into_iter()
                .find(|&(id, s, _)| {
                    s == at
                        && self
                            .chunks
                            .get(&id)
                            .is_some_and(|c| c.entry == Entry::VirtualAlloc && !c.commit)
                });
            match found {
                Some((_, _, e)) => e,
                None => return,
            }
        } else {
            at.saturating_add(size)
        };
        let mut gone: Vec<u32> = self
            .map
            .overlapping(at, end)
            .into_iter()
            .chain(self.shown.overlapping(at, end))
            .filter(|&(_, s, e)| s >= at && e <= end)
            .filter(|(id, ..)| {
                self.chunks.get(id).is_some_and(|c| match c.entry {
                    Entry::VirtualAlloc => release || c.commit,
                    Entry::Map | Entry::ScatterMap | Entry::Alias | Entry::PageMappingCopy => true,
                    // A resource of the layer's in memory that goes names nothing any more.
                    _ => c.ours,
                })
            })
            .map(|(id, ..)| id)
            .collect();
        gone.sort_unstable();
        for id in gone {
            self.end(id, EndHow::Freed);
        }
    }

    pub(crate) fn physical_allocated(
        &mut self,
        key: (ContextKey, [u32; 6], u8),
        first: usize,
        n: usize,
        flags: u64,
    ) -> u32 {
        let id = self.chunk(
            Entry::PhysicalPages,
            key,
            0,
            flags,
            first as u64,
            (n as u64) * PAGE,
            0,
            false,
            0,
            Of::Other,
        );
        self.pages.insert(first, id);
        self.physical.insert(
            id,
            Physical {
                first,
                n,
                freed: vec![0; n.div_ceil(64)],
                left: n,
            },
        );
        id
    }

    pub(crate) fn physical_freed(&mut self, numbers: &[usize]) {
        for &number in numbers {
            let Some((id, index)) = self.page(number) else {
                continue;
            };
            let Some(p) = self.physical.get_mut(&id) else {
                continue;
            };
            let (word, bit) = (index / 64, 1u64 << (index % 64));
            if p.freed[word] & bit != 0 {
                continue;
            }
            p.freed[word] |= bit;
            p.left -= 1;
            if p.left == 0 {
                let first = p.first;
                self.physical.remove(&id);
                self.pages.remove(&first);
                self.end(id, EndHow::Freed);
            }
        }
    }

    /// Pages shown at `[at, at + len)` (`source`: the chunk they come from; 0 unmaps). With
    /// [`chain_maps`], `key` makes the mapping a chunk of its own.
    pub(crate) fn mapped(
        &mut self,
        kind: MapKind,
        at: u64,
        len: u64,
        source: u32,
        key: Option<(ContextKey, [u32; 6], u8)>,
    ) {
        if len == 0 {
            return;
        }
        let end = at.saturating_add(len);
        // What was mapped there before is mapped away; and a resource the layer made for a view of what was
        // there names it no longer (the layer never lets such a resource go: this is its only end).
        let mut away: Vec<u32> = self
            .map
            .overlapping(at, end)
            .into_iter()
            .chain(self.shown.overlapping(at, end))
            .filter(|(id, ..)| self.chunks.get(id).is_some_and(|c| is_mapping(c.entry) || c.ours))
            .map(|(id, ..)| id)
            .collect();
        away.sort_unstable();
        for id in away {
            self.end(id, EndHow::RemappedAway);
        }
        let chunk = self.lookup(at);
        let merged = self
            .maps
            .entry((chunk, kind as u8, source))
            .or_insert((at, 0, 0));
        merged.0 = merged.0.min(at);
        merged.1 += len;
        merged.2 += 1;
        if let Some(key) = key
            && source != 0
        {
            let entry = match kind {
                MapKind::Map => Entry::Map,
                MapKind::Scatter => Entry::ScatterMap,
                MapKind::Alias => Entry::Alias,
                MapKind::PageMappingCopy => Entry::PageMappingCopy,
            };
            let of = Of::Mapping { source: self.keyer.root(source) };
            self.chunk(entry, key, kind as u32, 0, at, len, chunk, true, 0, of);
        }
    }

    // --- Heaps, resources, views ---

    pub(crate) fn heap_made(
        &mut self,
        key: (ContextKey, [u32; 6], u8),
        object: usize,
        memory: u64,
        size: u64,
        kind: u32,
        flags: u32,
    ) -> u32 {
        let parent = self.lookup(memory);
        let id = self.chunk(
            Entry::Heap,
            key,
            kind,
            u64::from(flags),
            memory,
            size,
            parent,
            true,
            0,
            Of::Other,
        );
        self.objects.insert(object, id);
        self.heap_memory.insert(memory, id);
        id
    }

    /// Memory of a heap or committed resource went: a heap's ends its chunk.
    pub(crate) fn memory_freed(&mut self, memory: u64) {
        if let Some(id) = self.heap_memory.remove(&memory) {
            self.objects.retain(|_, c| *c != id);
            self.end(id, EndHow::Released);
        }
    }

    /// A resource: `heap` its heap's object (0: committed or at an address), `desc`: dimension, format, flags,
    /// width, height, depth or array size, levels, heap type, initial state. (The tests' short form of
    /// [`State::resource_made_by`]: a resource the title made.)
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // the record's own fields
    pub(crate) fn resource_made(
        &mut self,
        key: (ContextKey, [u32; 6], u8),
        object: usize,
        address: u64,
        heap: usize,
        committed: bool,
        size: u64,
        desc: [u32; 9],
    ) -> u32 {
        self.resource_made_by(key, object, address, heap, committed, size, desc, false)
    }

    /// [`State::resource_made`]; `ours`: the layer made it itself, for a view the title placed at `address`.
    #[allow(clippy::too_many_arguments)] // the record's own fields
    pub(crate) fn resource_made_by(
        &mut self,
        key: (ContextKey, [u32; 6], u8),
        object: usize,
        address: u64,
        heap: usize,
        committed: bool,
        size: u64,
        desc: [u32; 9],
        ours: bool,
    ) -> u32 {
        let parent = match self.objects.get(&heap) {
            Some(&heap) if heap != 0 => heap,
            _ => self.lookup(address),
        };
        let entry = if committed {
            Entry::Committed
        } else {
            Entry::Placed
        };
        let id = self.chunk(
            entry,
            key,
            desc[0],
            u64::from(desc[2]),
            address,
            size,
            parent,
            size > 0,
            0,
            Of::Resource {
                dimension: desc[0] as u8,
                format: desc[1] as u16,
                flags: desc[2],
                ours,
            },
        );
        let [
            dimension,
            format,
            flags,
            width,
            height,
            depth,
            levels,
            heap_type,
            initial_state,
        ] = desc;
        self.emit(Record::ResourceDesc {
            chunk: ChunkId(id),
            dimension: dimension as u8,
            format: format as u16,
            flags,
            width,
            height,
            depth: depth as u16,
            levels: levels as u8,
            heap_type: heap_type as u8,
            initial_state,
        });
        self.objects.insert(object, id);
        id
    }

    pub(crate) fn resource_gone(&mut self, object: usize) {
        if let Some(id) = self.objects.remove(&object) {
            self.end(id, EndHow::Released);
        }
    }

    /// A view of `chunk` as `view`: recorded the first time only.
    fn viewed(&mut self, chunk: u32, view: ViewAs) {
        let Some(c) = self.chunks.get_mut(&chunk) else {
            return;
        };
        let bit = 1u8 << (view as u8);
        if c.viewed & bit != 0 {
            return;
        }
        c.viewed |= bit;
        let frame = self.frame;
        self.emit(Record::View {
            chunk: ChunkId(chunk),
            frame,
            view,
        });
    }

    // --- What the title and the card did, and what it cost ---

    /// The watch found `pages` written (`(64 KiB page, its 4 KiB parts)`) in `[first, last)`; `guarded`: by
    /// the guards, which made those blocks read-only.
    pub(crate) fn writes_found(
        &mut self,
        first: usize,
        last: usize,
        pages: &[(usize, u16)],
        guarded: bool,
    ) {
        for &(page, parts) in pages {
            let base = page as u64 * PAGE;
            let mut on_page: Vec<u32> = Vec::new();
            let mut parts = u32::from(parts);
            while parts != 0 {
                let lo = u64::from(parts.trailing_zeros());
                let hi = lo + u64::from((!(parts >> lo)).trailing_zeros());
                parts &= if hi >= 32 { 0 } else { u32::MAX << hi };
                for (id, n) in self.split(
                    base + lo * KERNEL_PAGE,
                    base + hi.min(PAGE / KERNEL_PAGE) * KERNEL_PAGE,
                ) {
                    add32(&mut self.acc(id).cpu_written_bytes, n);
                    if !on_page.contains(&id) {
                        on_page.push(id);
                    }
                }
            }
            for id in on_page {
                add32(&mut self.acc(id).cpu_written_pages, 1);
            }
        }
        if guarded {
            for (a, b, id) in self.pieces(first as u64 * PAGE, last as u64 * PAGE) {
                #[cfg(test)]
                let id = if self.wrong {
                    self.chunks.get(&id).map_or(id, |c| c.parent)
                } else {
                    id
                };
                add16(
                    &mut self.acc(id).guard_blocks,
                    (b - 1) / PAGE - a / PAGE + 1,
                );
            }
        }
    }

    /// A refresh asked for `[from, to)` of title memory (the part a copy holds).
    pub(crate) fn refresh_asked(&mut self, from: u64, to: u64) {
        for (id, n) in self.split(from, to) {
            let a = self.acc(id);
            a.gpu_read_asked_bytes = a.gpu_read_asked_bytes.saturating_add(n);
            add16(&mut a.askings, 1);
        }
    }

    /// A refresh of `[from, to)` copied `runs`: `copy_ns` copying, and `ask_ns` before it asking (by the guards
    /// if `guarded`).
    pub(crate) fn refresh_copied(
        &mut self,
        from: u64,
        to: u64,
        runs: &[(u64, u64)],
        copy_ns: u64,
        ask_ns: u64,
        guarded: bool,
    ) {
        for &(a, b) in runs {
            self.spread(a, b, |acc, n| add32(&mut acc.gpu_read_copied_bytes, n));
        }
        self.share(runs, copy_ns, |acc, ns| add32(&mut acc.refresh_copy_ns, ns));
        if guarded {
            self.share(&[(from, to)], ask_ns, |acc, ns| {
                add32(&mut acc.guarding_ns, ns)
            });
        } else {
            self.share(&[(from, to)], ask_ns, |acc, ns| {
                add32(&mut acc.asking_ns, ns)
            });
        }
    }

    pub(crate) fn sent(&mut self, ranges: &[(u64, u64)], ns: u64) {
        for &(a, b) in ranges {
            self.spread(a, b, |acc, n| add32(&mut acc.sent_bytes, n));
        }
        self.share(ranges, ns, |acc, ns| add32(&mut acc.send_ns, ns));
    }

    pub(crate) fn declared(&mut self, ranges: &[(u64, u64)]) {
        for &(a, b) in ranges {
            self.spread(a, b, |acc, n| {
                acc.shader_write_declared_bytes = acc.shader_write_declared_bytes.saturating_add(n)
            });
        }
    }

    /// What shaders wrote came back: `written` bytes of `[from, to)` put into title memory (`fetched`: of copies
    /// in the card's memory, fetched), in `ns`.
    pub(crate) fn landed(
        &mut self,
        from: u64,
        to: u64,
        written: u64,
        fetched: bool,
        ns: u64,
        why: ReadBackWhy,
    ) {
        let span = to.saturating_sub(from);
        if span == 0 {
            return;
        }
        let now = now_us();
        for (id, n) in self.split(from, to) {
            let bytes = (u128::from(written) * u128::from(n) / u128::from(span)) as u64;
            let a = self.acc(id);
            if fetched {
                add32(&mut a.fetched_bytes, bytes);
            } else {
                add32(&mut a.landed_bytes, bytes);
            }
            let back = self.backs.entry((id, why as u8)).or_insert((now, 0, 0));
            back.1 += bytes;
            back.2 += 1;
        }
        self.share(&[(from, to)], ns, |acc, ns| {
            add32(&mut acc.fetch_land_ns, ns)
        });
    }

    /// The layer copied `bytes` from the card's memory into PC memory for `[from, to)` of title memory: what
    /// crossed the link back. Counted for the chunks there (0: none) by their share of the range; where the
    /// copy is of the range itself (`bytes` its length) that is each chunk's own bytes.
    pub(crate) fn linked(&mut self, from: u64, to: u64, bytes: u64) {
        let span = to.saturating_sub(from);
        if span == 0 || bytes == 0 {
            return;
        }
        let parts = self.split(from, to);
        let mut left = bytes;
        for (i, &(id, n)) in parts.iter().enumerate() {
            // (The last takes what rounding left, so the parts add up to `bytes`.)
            let part = if i + 1 == parts.len() {
                left
            } else {
                ((u128::from(bytes) * u128::from(n) / u128::from(span)) as u64).min(left)
            };
            left -= part;
            let link = self.links.entry(id).or_insert((0, 0));
            link.0 += part;
            link.1 += 1;
        }
    }

    /// A storage request: `chunk` the destination's (0: not known), `offset` in it.
    #[allow(clippy::too_many_arguments)] // the record's own fields
    pub(crate) fn storage(
        &mut self,
        request: u64,
        finished: bool,
        ok: bool,
        chunk: u32,
        offset: u64,
        bytes: u32,
        packed: u32,
        codec: u8,
    ) {
        let frame = self.frame;
        if finished && ok && chunk != 0 {
            add32(&mut self.acc(chunk).storage_written_bytes, u64::from(bytes));
        }
        self.emit(Record::Storage {
            request: request as u32,
            frame,
            time_us: now_us(),
            event: if finished {
                StorageEvent::Finished
            } else {
                StorageEvent::Submitted
            },
            chunk: ChunkId(chunk),
            offset,
            bytes,
            packed_bytes: packed,
            codec,
        });
    }

    fn texture(&mut self, chunk: u32, event: TextureEvent) {
        let bytes = self
            .chunks
            .get(&chunk)
            .map_or(0, |c| sat32(c.end - c.start));
        let frame = self.frame;
        self.emit(Record::Texture {
            chunk: ChunkId(chunk),
            frame,
            time_us: now_us(),
            event,
            bytes,
        });
    }

    /// A host copy of title memory at `start`, numbered `copy`, holds `places`; made now.
    pub(crate) fn copy_made(&mut self, copy: u64, start: u64, places: Vec<(CopyPlace, u64)>) {
        let chunk = self.lookup(start);
        for &(place, bytes) in &places {
            self.host_copy(chunk, CopyEvent::Made, place, bytes);
        }
        self.copies.insert(copy, (chunk, places));
    }

    pub(crate) fn copy_dropped(&mut self, copy: u64) {
        if let Some((chunk, places)) = self.copies.remove(&copy) {
            for (place, bytes) in places {
                self.host_copy(chunk, CopyEvent::Dropped, place, bytes);
            }
        }
    }

    fn host_copy(&mut self, chunk: u32, event: CopyEvent, place: CopyPlace, bytes: u64) {
        let frame = self.frame;
        self.emit(Record::HostCopy {
            chunk: ChunkId(chunk),
            frame,
            event,
            place,
            bytes,
            title_format: 0,
            host_format: 0,
            title_bytes: bytes,
        });
    }

    /// The frame that ends with a present, at time `now`: its Access, Map and ReadBack records, then the
    /// harness's frame boundary ([`harness_frame`]), which gives the frame its one Frame record and the next
    /// frame its number. `draws` and `submissions`: the totals so far.
    pub(crate) fn frame_end(&mut self, now: u64, draws: u64, submissions: u64) {
        let (draws, submissions) = self.frame_flush(draws, submissions);
        #[cfg(test)]
        if !tests::real_boundary() {
            // A test's own state: the Frame record as the harness's writer writes it, and the next number.
            let frame = self.frame;
            self.records.push(Record::Frame {
                frame,
                time_us: now,
                draws,
                submissions,
                phase: Phase::Play,
                dropped: 0,
            });
            self.frame += 1;
            return;
        }
        self.frame = harness_frame(now, draws, submissions);
    }

    /// The frame's Access, Map and ReadBack records; what it drew and submitted, from the totals so far.
    fn frame_flush(&mut self, draws: u64, submissions: u64) -> (u32, u16) {
        let ended = self.frame;
        for (_, mut a) in std::mem::take(&mut self.access) {
            a.frame = ended;
            self.emit(Record::Access(a));
        }
        for ((chunk, kind, source), (address, length, count)) in std::mem::take(&mut self.maps) {
            let kind = match kind {
                0 => MapKind::Map,
                1 => MapKind::Scatter,
                2 => MapKind::Alias,
                _ => MapKind::PageMappingCopy,
            };
            self.emit(Record::Map {
                chunk: ChunkId(chunk),
                frame: ended,
                kind,
                address,
                length,
                source: ChunkId(source),
                count,
            });
        }
        for ((chunk, why), (time_us, bytes, pieces)) in std::mem::take(&mut self.backs) {
            let why = if why == ReadBackWhy::Relay as u8 {
                ReadBackWhy::Relay
            } else {
                ReadBackWhy::Sync
            };
            self.emit(Record::ReadBack {
                chunk: ChunkId(chunk),
                frame: ended,
                time_us,
                bytes: sat32(bytes),
                pieces: pieces.min(u32::from(u16::MAX)) as u16,
                why,
            });
        }
        // What crossed the link back, by chunk; and one for chunk 0 (the bytes in no chunk) in every frame,
        // so that a session's records say the recorder counted them even where nothing came back.
        let mut links = std::mem::take(&mut self.links);
        let counting = on();
        #[cfg(test)]
        let counting = counting || self.counting;
        if counting {
            links.entry(0).or_insert((0, 0));
        }
        if !links.is_empty() {
            let time_us = now_us();
            for (chunk, (bytes, pieces)) in links {
                self.emit(Record::ReadBack {
                    chunk: ChunkId(chunk),
                    frame: ended,
                    time_us,
                    bytes: sat32(bytes),
                    pieces: pieces.min(u64::from(u16::MAX)) as u16,
                    why: ReadBackWhy::LinkBack,
                });
            }
        }
        let frame = (
            sat32(draws.saturating_sub(self.last_draws)),
            submissions
                .saturating_sub(self.last_submissions)
                .min(u64::from(u16::MAX)) as u16,
        );
        self.last_draws = draws;
        self.last_submissions = submissions;
        frame
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The hooks (one call each at the sites of §1 B).

fn key(entry: Entry) -> (ContextKey, [u32; 6], u8) {
    victory_re::context_key(entry, SKIP)
}

/// What a hook does when it records, out of line: at the hooked site, all a hook adds when off is the switch's
/// load and a branch.
#[cold]
#[inline(never)]
fn cold<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// `XMemVirtualAlloc` returned `at` (null: refused) for `size` bytes of `kind`, `flags` and `protection` as the
/// title asked; `chosen`: at an address the title chose (a commit in its reservation).
#[inline]
pub fn virtual_allocated(at: usize, size: usize, kind: u32, flags: u64, protection: u32, chosen: bool) {
    if !on() || at == 0 {
        return;
    }
    cold(|| {
        let key = key(Entry::VirtualAlloc);
        with(|s| s.virtual_allocated(key, at as u64, size as u64, kind, flags, protection, chosen));
    })
}

/// The title's `VirtualFree(at, size, kind)`, before it runs.
#[inline]
pub fn virtual_freed(at: usize, size: usize, kind: u32) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| s.virtual_freed(at as u64, size as u64, kind));
    })
}

/// `XMemAllocatePhysicalPages` gave `n` pages numbered `first`, `first + 16`, ...
#[inline]
pub fn physical_allocated(first: usize, n: usize, flags: u64) {
    if !on() {
        return;
    }
    cold(|| {
        let key = key(Entry::PhysicalPages);
        with(|s| s.physical_allocated(key, first, n, flags));
    })
}

/// `XMemFreePhysicalPages` of `numbers`.
#[inline]
pub fn physical_freed(numbers: &[usize]) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| s.physical_freed(numbers));
    })
}

/// `XMemMapPhysicalPages(address, n, pages)`, before it runs (`pages` null unmaps).
#[inline]
pub fn pages_mapped(address: usize, n: usize, pages: usize) {
    if !on() || IN_SCATTER.get() {
        return;
    }
    cold(|| {
        // SAFETY: the title passes `n` page numbers, or null; read before any lock is taken, as the call reads them.
        let first =
            (pages != 0 && n > 0).then(|| unsafe { (pages as *const usize).read_unaligned() });
        let key = chain_maps().then(|| key(Entry::Map));
        with(|s| {
            let source = first.and_then(|p| s.page(p)).map_or(0, |(id, _)| id);
            s.mapped(MapKind::Map, address as u64, (n as u64) * PAGE, source, key);
        });
    })
}

/// While it lives, the single-page maps a scatter call makes are its own.
pub struct ScatterGuard(());

impl Drop for ScatterGuard {
    fn drop(&mut self) {
        IN_SCATTER.set(false);
    }
}

/// `XMemMapPhysicalPagesScatter(addresses, n, pages)`, before it runs: one page at each address (`pages` null
/// or a page number 0 unmaps).
#[inline]
pub fn scatter_mapped(addresses: usize, n: usize, pages: usize) -> Option<ScatterGuard> {
    if !on() || addresses == 0 {
        return None;
    }
    cold(|| {
        // SAFETY: the title passes `n` addresses and, unless null, `n` page numbers; read before any lock is taken.
        let wanted: Vec<(usize, usize)> = (0..n)
            .map(|i| unsafe {
                (
                    (addresses as *const usize).add(i).read_unaligned(),
                    if pages == 0 {
                        0
                    } else {
                        (pages as *const usize).add(i).read_unaligned()
                    },
                )
            })
            .collect();
        let key = chain_maps().then(|| key(Entry::ScatterMap));
        with(|s| {
            for (at, page) in wanted {
                let source = (page != 0)
                    .then(|| s.page(page))
                    .flatten()
                    .map_or(0, |(id, _)| id);
                s.mapped(MapKind::Scatter, at as u64, PAGE, source, key);
            }
        });
        IN_SCATTER.set(true);
        Some(ScatterGuard(()))
    })
}

/// A page-mapping copy (`map_alias`): the pages shown at `[from, from + len)` shown at `to` too (`from` 0 unmaps).
#[inline]
pub fn pages_aliased(to: u64, from: u64, len: u64) {
    if !on() {
        return;
    }
    cold(|| {
        let key = chain_maps().then(|| key(Entry::PageMappingCopy));
        with(|s| {
            let source = if from == 0 { 0 } else { s.lookup(from) };
            s.mapped(MapKind::PageMappingCopy, to, len, source, key);
        });
    })
}

/// [`pages_aliased`] of many ranges (`map_aliases`).
#[inline]
pub fn pages_aliased_many(ranges: &[(u64, u64, u64)]) {
    if !on() {
        return;
    }
    cold(|| {
        let key = chain_maps().then(|| key(Entry::PageMappingCopy));
        with(|s| {
            for &(to, from, len) in ranges {
                let source = if from == 0 { 0 } else { s.lookup(from) };
                s.mapped(MapKind::PageMappingCopy, to, len, source, key);
            }
        });
    })
}

/// A heap (`create_heap`): its object, its memory, size, heap type and flags.
#[inline]
pub(crate) fn heap_made(object: usize, memory: u64, size: u64, kind: u32, flags: u32) {
    if !on() {
        return;
    }
    cold(|| {
        let key = key(Entry::Heap);
        with(|s| s.heap_made(key, object, memory, size, kind, flags));
    })
}

/// Memory of a heap or a committed resource is let go.
#[inline]
pub(crate) fn memory_freed(memory: u64) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| s.memory_freed(memory));
    })
}

/// A resource is handed out (committed, placed in a heap, or at a title address); see [`State::resource_made`].
/// Called as `if on() { .. }`.
pub(crate) fn resource_made(
    object: usize,
    address: u64,
    heap: usize,
    committed: bool,
    size: u64,
    desc: [u32; 9],
) {
    let key = key(if committed {
        Entry::Committed
    } else {
        Entry::Placed
    });
    let ours = LAYER_MADE.get();
    with(|s| s.resource_made_by(key, object, address, heap, committed, size, desc, ours));
}

/// While it lives, the resources this thread hands out are the layer's own.
pub(crate) struct LayerMade(());

impl Drop for LayerMade {
    fn drop(&mut self) {
        LAYER_MADE.set(false);
    }
}

/// The layer is about to make a resource itself, for a view the title placed at an address
/// (`resource::texture_at`, at the view's first use): no call of the title's allocates it, so its chunk is
/// keyed by what it is, not by whatever frames the stack holds. `None` when the hooks do not record.
#[inline]
pub(crate) fn layer_made() -> Option<LayerMade> {
    if !on() {
        return None;
    }
    LAYER_MADE.set(true);
    Some(LayerMade(()))
}

/// The resource at `object` is let go.
#[inline]
pub(crate) fn resource_gone(object: usize) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| s.resource_gone(object));
    })
}

/// A view of placed memory (`create_placed_srv`, `create_placed_uav`): `desc`, the view's words.
#[inline]
pub(crate) fn placed_view(unordered: bool, desc: &[u32; 16]) {
    if !on() {
        return;
    }
    cold(|| {
        let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
        with(|s| {
            let chunk = s.lookup(address);
            s.viewed(chunk, if unordered { ViewAs::Uav } else { ViewAs::Srv });
        });
    })
}

/// The watch found `pages` written in pages `[first, last)` (`crate::watch::writes`); `guarded`: by the guards.
#[inline]
pub(crate) fn writes_found(first: usize, last: usize, pages: &[(usize, u16)], guarded: bool) {
    if !on() {
        return;
    }
    cold(|| {
        REFRESH.with(|r| r.set((r.get().0, guarded)));
        with(|s| s.writes_found(first, last, pages, guarded));
    })
}

/// A submission's one asking found `pages` written (`crate::watch::ask_ahead`, `ask_once`: the kernel asked
/// about many ranges at once, before the `writes` of each, which then answers from the journal and finds
/// nothing new to count).
#[inline]
pub(crate) fn writes_found_ahead(pages: &[(usize, u16)]) {
    if !on() || pages.is_empty() {
        return;
    }
    cold(|| {
        with(|s| s.writes_found(0, 0, pages, false));
    })
}

/// A refresh copied `[from, to)` whole (`Shadow::update_free`: memory that is not write-watched); it began at
/// `started` ([`started`]).
#[inline]
pub(crate) fn refresh_copied_whole(from: usize, to: usize, started: Option<Instant>) {
    let Some(started) = started else {
        return;
    };
    cold(|| {
        let now = Instant::now();
        let asked = REFRESH.get().0;
        REFRESH.set((Some(now), false));
        // (Nothing was asked of the watch: the time before the copy is the refresh's own.)
        let ask_ns = asked.map_or(0, |asked| nanos(asked, started));
        with(|s| s.refresh_copied(from as u64, to as u64, &[(from as u64, to as u64)], nanos(started, now), ask_ns, false));
    })
}

/// The chunk that shows at `address` now (0: none, or the memory hooks do not record): for the frame
/// recorder's indirect arguments (`crate::re_frame`).
#[inline]
pub(crate) fn chunk_at(address: u64) -> u32 {
    if !on() {
        return 0;
    }
    cold(|| with_state(|s| s.lookup(address)))
}

/// `Shadow::update(address, len)` of `copy` begins (`mapped`: the copy is card memory the CPU maps).
#[inline]
pub(crate) fn refresh_asked(copy: &Shadow, mapped: bool, address: usize, len: usize) {
    if !on() {
        return;
    }
    cold(|| {
        let (start, length) = copy.span();
        let (from, to) = (
            (address as u64).max(start),
            (address as u64)
                .saturating_add(len as u64)
                .min(start + length),
        );
        let asks = !copy.in_place()
            && !copy.gpu_only()
            && !crate::watch::gpu_only(address, address + len)
            && from < to;
        let id = copy.id();
        // What it holds, the first time it is seen (a copy is made for a refresh).
        let places: Option<Vec<(CopyPlace, u64)>> = (!copy.in_place()).then(|| {
            let mut places = Vec::new();
            if mapped {
                places.push((CopyPlace::BarWindow, length));
            } else {
                places.push((CopyPlace::CpuSide, length));
            }
            if let Some((_, _, size)) = copy.card_sides() {
                places.push((CopyPlace::CardCopy, size));
            }
            places
        });
        if asks {
            REFRESH.with(|r| r.set((Some(Instant::now()), false)));
        }
        with(|s| {
            if let Some(places) = places
                && !s.copies.contains_key(&id)
            {
                s.copy_made(id, start, places);
            }
            if asks {
                s.refresh_asked(from, to);
            }
        });
    })
}

/// `Shadow::copy_stale` of `[from, to)` copied `runs`; it began at `started` ([`started`]).
#[inline]
pub(crate) fn refresh_copied(
    from: usize,
    to: usize,
    runs: &[(usize, usize, bool)],
    started: Option<Instant>,
) {
    let Some(started) = started else {
        return;
    };
    cold(|| {
        let now = Instant::now();
        let (asked, guarded) = REFRESH.get();
        REFRESH.set((Some(now), false));
        let ask_ns = asked.map_or(0, |asked| nanos(asked, started));
        let runs: Vec<(u64, u64)> = runs.iter().map(|&(a, b, _)| (a as u64, b as u64)).collect();
        with(|s| {
            s.refresh_copied(
                from as u64,
                to as u64,
                &runs,
                nanos(started, now),
                ask_ns,
                guarded,
            )
        });
    })
}

/// A host copy is let go (`Drop for Shadow`).
#[inline]
pub(crate) fn copy_dropped(copy: u64) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| s.copy_dropped(copy));
    })
}

/// A submission's sends were taken out of the copies' CPU sides (`host::send::take`), beginning at `began`.
#[inline]
pub(crate) fn sent(dirty: &[(Arc<Shadow>, Vec<(usize, usize)>)], began: Instant) {
    if !on() {
        return;
    }
    cold(|| {
        let ns = began.elapsed().as_nanos() as u64;
        let ranges: Vec<(u64, u64)> = dirty
            .iter()
            .flat_map(|(copy, ranges)| {
                let start = copy.span().0;
                ranges
                    .iter()
                    .map(move |&(a, b)| (start + a as u64, start + b as u64))
            })
            .collect();
        with(|s| s.sent(&ranges, ns));
    })
}

/// Joined: each byte once.
fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// The ranges a submission's shaders may write (`host::declared_writes`), per copy.
#[inline]
pub(crate) fn declared(back: &[(Arc<Shadow>, Vec<(usize, usize)>)]) {
    if !on() {
        return;
    }
    cold(|| {
        let ranges: Vec<(u64, u64)> = back
            .iter()
            .flat_map(|(_, ranges)| {
                joined(ranges.iter().map(|&(a, b)| (a as u64, b as u64)).collect())
            })
            .collect();
        with(|s| s.declared(&ranges));
    })
}

/// `host::hand_back` put `written` bytes of `[from, from + len)` into title memory; began at `started`.
#[inline]
pub(crate) fn landed(from: usize, len: usize, written: usize, started: Option<Instant>) {
    let Some(started) = started else {
        return;
    };
    cold(|| {
        let ns = started.elapsed().as_nanos() as u64;
        with(|s| {
            s.landed(
                from as u64,
                (from + len) as u64,
                written as u64,
                false,
                ns,
                ReadBackWhy::Sync,
            )
        });
    })
}

/// `host::relay_land`: the flights' declared ranges came back (copies in the card's memory fetched, the others
/// merged), in the time since `landing`. Bytes are the declared ranges, each once: the merge does not say how
/// many of them changed.
#[inline]
pub(crate) fn relay_landed<'a>(
    back: impl Iterator<Item = &'a (Arc<Shadow>, Vec<(usize, usize)>)>,
    landing: Instant,
) {
    if !on() {
        return;
    }
    cold(move || {
        let ns = landing.elapsed().as_nanos() as u64;
        let mut ranges: Vec<(u64, u64, bool)> = Vec::new();
        for (copy, declared) in back {
            let carded = copy.carded();
            ranges.extend(
                joined(
                    declared
                        .iter()
                        .map(|&(a, b)| (a as u64, b as u64))
                        .collect(),
                )
                .into_iter()
                .map(|(a, b)| (a, b, carded)),
            );
        }
        let total: u64 = ranges.iter().map(|r| r.1 - r.0).sum();
        with(|s| {
            for (a, b, carded) in ranges {
                let share = if total == 0 {
                    0
                } else {
                    (u128::from(ns) * u128::from(b - a) / u128::from(total)) as u64
                };
                s.landed(a, b, b - a, carded, share, ReadBackWhy::Relay);
            }
        });
    })
}

/// The layer copied `pieces` (a title address and a length each) from the card's memory into PC memory: the
/// bytes that crossed the link back, each piece as it was copied (`Host::relay_card_back` and
/// `Host::card_back`: the pieces fetched of copies in the card's memory; `host::read_backs`: the rows of a
/// target read back; `Shadow`: a range of a copy in a BAR window that a compare read). The hook only counts:
/// it takes nothing but addresses and lengths, and what is fetched, merged or handed to the title is the same
/// with it and without.
#[inline]
pub(crate) fn link_back(pieces: impl Iterator<Item = (u64, u64)>) {
    if !on() {
        return;
    }
    cold(move || {
        let pieces: Vec<(u64, u64)> = pieces.collect();
        with(|s| {
            for (at, n) in pieces {
                s.linked(at, at.saturating_add(n), n);
            }
        });
    })
}

/// [`link_back`] of `bytes` copied for the range `[from, to)` of title memory, where they are not the range's
/// own length (a texture read back comes down in the host's layout and is tiled into the title's). `of` is
/// called only when recording.
#[inline]
pub(crate) fn link_back_of(of: impl FnOnce() -> (u64, u64, u64)) {
    if !on() {
        return;
    }
    cold(move || {
        let (from, to, bytes) = of();
        with(|s| s.linked(from, to, bytes));
    })
}

/// Where a storage request writes: its chunk and the offset in it (pages: the first page's chunk).
fn storage_destination(
    s: &State,
    options: u64,
    destination: usize,
    page_offset: u64,
    read_pages: bool,
) -> (u32, u64) {
    const PAGE_DESTINATION: u64 = 1 << 21;
    if destination == 0 {
        return (0, 0);
    }
    if options & PAGE_DESTINATION == 0 {
        let at = destination as u64;
        let chunk = s.lookup(at);
        let start = s.chunks.get(&chunk).map_or(at, |c| c.start);
        return (chunk, at - start);
    }
    if !read_pages {
        return (0, 0);
    }
    // SAFETY: the request's page list, which the title keeps until it is told the request is done.
    let page = unsafe { (destination as *const usize).read_unaligned() };
    s.page(page).map_or((0, 0), |(id, index)| {
        (id, index as u64 * PAGE + (page_offset & 0xffff))
    })
}

fn codec(options: u64) -> u8 {
    const ZLIB: u64 = 1;
    const BCPACK: u64 = 0xf << 1;
    if options & ZLIB != 0 {
        1
    } else if options & BCPACK != 0 {
        2
    } else {
        0
    }
}

/// A storage read is submitted to the workers (`dstorage`'s `submit`): request number, the request's options,
/// destination, page offset, destination and source sizes. A page list may not be filled yet: its chunk is
/// named when the request finishes.
#[inline]
pub fn storage_submitted(
    request: u64,
    options: u64,
    destination: usize,
    page_offset: u64,
    bytes: u32,
    packed: u32,
) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| {
            let (chunk, offset) = storage_destination(s, options, destination, page_offset, false);
            s.storage(
                request,
                false,
                true,
                chunk,
                offset,
                bytes,
                packed,
                codec(options),
            );
        });
    })
}

/// The storage read finished (`dstorage`'s `finish`), `ok` or not.
#[allow(clippy::too_many_arguments)] // the request's own fields
#[inline]
pub fn storage_finished(
    request: u64,
    options: u64,
    destination: usize,
    page_offset: u64,
    bytes: u32,
    packed: u32,
    ok: bool,
) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| {
            let (chunk, offset) = storage_destination(s, options, destination, page_offset, true);
            s.storage(
                request,
                true,
                ok,
                chunk,
                offset,
                bytes,
                packed,
                codec(options),
            );
        });
    })
}

/// A texture's upload is recorded (`texture::upload`).
#[inline]
pub(crate) fn texture_uploaded(resource: usize) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| {
            let chunk = s.objects.get(&resource).copied().unwrap_or(0);
            s.texture(chunk, TextureEvent::Uploaded);
        });
    })
}

/// A texture slot shows `view` now (`descriptor::host`'s flip).
#[inline]
pub(crate) fn texture_shown(view: &crate::descriptor::View) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| {
            let chunk = match view {
                crate::descriptor::View::Placed(_, _, desc) => {
                    s.lookup(u64::from(desc[10]) | u64::from(desc[11]) << 32)
                }
                crate::descriptor::View::Shader(resource, _) => {
                    s.objects.get(resource).copied().unwrap_or(0)
                }
                _ => 0,
            };
            s.texture(chunk, TextureEvent::Shown);
        });
    })
}

/// A title slot stopped showing the grey stand-in (`crate::standin`): by the cause at `cause` in
/// `crate::standin::CAUSE_NAMES` as it stood at the end, after `shown_ms`.
#[inline]
pub(crate) fn stood_in(cause: usize, shown_ms: u64) {
    if !on() {
        return;
    }
    cold(|| {
        with(|s| {
            let frame = s.frame;
            s.emit(Record::StandIn {
                frame,
                time_us: now_us(),
                cause: cause as u8 + 1,
                shown_ms: sat32(shown_ms),
            });
        });
    })
}

/// The harness's frame boundary at time `now`: the frame that ends gets its one Frame record, written by
/// `victory_re` (its draws and submissions as given; the records its writer dropped), and the next begins.
/// Returns the number of the frame that begins: `victory_re::current_frame()`, the only frame counter in
/// records.
fn harness_frame(now: u64, draws: u32, submissions: u16) -> u32 {
    // The layer has no signal of loading or cutscenes: the session's label carries it.
    victory_re::frame_stats(draws, submissions, Phase::Play);
    victory_re::frame(now);
    victory_re::current_frame()
}

/// The title presented (`queue`'s present): the frame's records, then the harness's frame boundary.
#[inline]
pub(crate) fn presented() {
    if !recording() {
        return;
    }
    cold(|| {
        let now = now_us();
        let (draws, submissions) = (crate::draw::drawn(), crate::host::submissions().0);
        with(|s| s.frame_end(now, draws, submissions));
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use super::*;

    thread_local! {
        /// This thread's hooks record into this state, not the run's.
        static CAPTURE: RefCell<Option<State>> = const { RefCell::new(None) };
        static CHAIN: Cell<Option<bool>> = const { Cell::new(None) };
        /// This thread's hooks tell the process's read watch of their chunks ([`tell`]).
        static TELLING: Cell<bool> = const { Cell::new(false) };
        /// This thread's frames end at the harness's own boundary ([`harness_frame`]), not a stand-in.
        static REAL_BOUNDARY: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn telling() -> bool {
        TELLING.get()
    }

    pub(super) fn real_boundary() -> bool {
        REAL_BOUNDARY.get()
    }

    /// For the read watch's tests (`crate::re_read`): `f` with this thread's hooks recording into a state of
    /// its own and telling the process's read watch of its chunks; what they recorded.
    pub(crate) fn telling_the_read_watch<R>(f: impl FnOnce() -> R) -> (R, Vec<Record>) {
        TELLING.set(true);
        let out = recorded(f);
        TELLING.set(false);
        out
    }

    /// For those tests: a virtual allocation of the title's with context key `key`, as the hook records it.
    pub(crate) fn allocated_with_key(key: u64, at: usize, size: usize) -> u32 {
        with(|s| s.virtual_allocated((ContextKey(key), [0; 6], 0), at as u64, size as u64, 0x3000, 0, 4, false))
    }

    /// For placement's tests (`crate::re_place`): the key the recorder gives a virtual allocation (of `kind`,
    /// `flags` and `protection`) or a heap made where the title's chain is `offsets`.
    pub(crate) fn key_recorded(entry: Entry, offsets: &[u32], kind: u32, flags: u64, protection: u32) -> ContextKey {
        let mut chain = [0u32; 6];
        chain[..offsets.len()].copy_from_slice(offsets);
        let key = (victory_re::context::key_of(entry, offsets), chain, offsets.len() as u8);
        let ((), records) = recorded(|| {
            with(|s| match entry {
                Entry::VirtualAlloc => s.virtual_allocated(key, 0x1_0000_0000, 0x1_0000, kind, flags, protection, false),
                Entry::Heap => s.heap_made(key, 1, 0x1_0000_0000, 0x1_0000, kind, flags as u32),
                _ => unreachable!("the two entries placement's hooks are at"),
            });
        });
        records
            .iter()
            .find_map(|r| match r {
                Record::Chunk { key, .. } => Some(*key),
                _ => None,
            })
            .expect("a Chunk record")
    }

    pub(super) fn capturing() -> bool {
        // (Borrowed: a hook is recording into it now.)
        CAPTURE.with(|c| c.try_borrow().map_or(true, |c| c.is_some()))
    }

    pub(super) fn chain_maps() -> Option<bool> {
        CHAIN.get()
    }

    pub(super) fn run<R, F: FnOnce(&mut State) -> R>(f: F) -> Result<R, F> {
        CAPTURE.with(|c| match c.borrow_mut().as_mut() {
            Some(s) => Ok(f(s)),
            None => Err(f),
        })
    }

    /// What this thread's hooks record while `f` runs, the frame ended after it; and what `f` returned.
    pub(crate) fn recorded<R>(f: impl FnOnce() -> R) -> (R, Vec<Record>) {
        CAPTURE.with(|c| {
            *c.borrow_mut() = Some(State {
                counting: true,
                ..State::new()
            })
        });
        let r = f();
        let state = CAPTURE.with(|c| c.borrow_mut().take());
        let mut state = state.expect("capturing");
        state.frame_end(0, 0, 0);
        (r, state.records)
    }

    /// The chunks' Access rows.
    fn rows(records: &[Record]) -> Vec<Access> {
        records
            .iter()
            .filter_map(|r| {
                if let Record::Access(a) = r {
                    Some(*a)
                } else {
                    None
                }
            })
            .collect()
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    const NO_KEY: (ContextKey, [u32; 6], u8) = (ContextKey(0), [0; 6], 0);

    /// The lookup as defined: the newest live chunk that covers the address.
    fn old_lookup(live: &[(u32, u64, u64)], at: u64) -> Option<u32> {
        live.iter()
            .filter(|&&(_, s, e)| s <= at && at < e)
            .map(|c| c.0)
            .max()
    }

    /// A seeded sequence of allocations, frees and remaps (a range's chunks mapped away and a new chunk over it):
    /// after each step, lookups at random addresses and at every chunk's ends, and the pieces of a random range,
    /// against [`old_lookup`]. The first difference, if any.
    fn model(seed: u64, broken: bool) -> Option<String> {
        const SPACE: u64 = 1 << 12;
        let mut map = Intervals {
            broken,
            ..Intervals::default()
        };
        let mut live: Vec<(u32, u64, u64)> = Vec::new();
        let mut next = 1;
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for step in 0..300 {
            match rng.below(10) {
                0..=4 => {
                    let start = rng.below(SPACE);
                    let len = 1 + if rng.below(4) == 0 {
                        rng.below(SPACE)
                    } else {
                        rng.below(64)
                    };
                    map.insert(next, start, start + len);
                    live.push((next, start, start + len));
                    next += 1;
                }
                5..=7 if !live.is_empty() => {
                    let (id, s, e) = live.swap_remove(rng.below(live.len() as u64) as usize);
                    map.remove(id, s, e);
                }
                8..=9 if !live.is_empty() => {
                    let (_, s, e) = live[rng.below(live.len() as u64) as usize];
                    let a = s + rng.below(e - s);
                    let b = (a + 1 + rng.below(e - a + 32)).min(SPACE + 64).max(a + 1);
                    let away: Vec<(u32, u64, u64)> = live
                        .iter()
                        .copied()
                        .filter(|c| c.1 >= a && c.2 <= b)
                        .collect();
                    for c in away {
                        map.remove(c.0, c.1, c.2);
                        live.retain(|x| x.0 != c.0);
                    }
                    map.insert(next, a, b);
                    live.push((next, a, b));
                    next += 1;
                }
                _ => {}
            }
            let ends: Vec<u64> = live.iter().flat_map(|&(_, s, e)| [s, e - 1, e]).collect();
            let random: Vec<u64> = (0..64).map(|_| rng.below(SPACE + 128)).collect();
            for at in ends.into_iter().chain(random) {
                if map.lookup(at) != old_lookup(&live, at) {
                    return Some(format!(
                        "seed {seed} step {step}: at {at:#x} {:?}, not {:?}",
                        map.lookup(at),
                        old_lookup(&live, at)
                    ));
                }
            }
            let a = rng.below(SPACE);
            let b = a + 1 + rng.below(SPACE / 4);
            let mut at = a;
            for (s, e, id) in map.pieces(a, b) {
                let want = |x: u64| old_lookup(&live, x).unwrap_or(0);
                if s != at || e <= s || want(s) != id || want(e - 1) != id {
                    return Some(format!(
                        "seed {seed} step {step}: piece {s:#x}..{e:#x} of {id} in {a:#x}..{b:#x}"
                    ));
                }
                at = e;
            }
            if at != b {
                return Some(format!(
                    "seed {seed} step {step}: pieces end at {at:#x}, not {b:#x}"
                ));
            }
        }
        None
    }

    #[test]
    fn the_address_map_answers_as_the_newest_chunk_over_each_address() {
        for seed in 1..=300 {
            assert_eq!(model(seed, false), None);
        }
    }

    /// The model test's broken variant: a map that does not give an ended chunk's range back to the chunks
    /// under it is caught.
    #[test]
    fn a_map_that_forgets_the_chunks_under_an_ended_one_fails_the_model() {
        assert!((1..=300).any(|seed| model(seed, true).is_some()));
    }

    const K: u64 = 1 << 10;

    /// Chunk 1 (a reservation, 4 MiB at 1 MiB) and chunk 2 (a resource at 2 MiB, 1 MiB long, inside it); then
    /// writes, a refresh, a send, declared writes, a landing and a storage read that each touch both or one.
    /// The frame's Access rows; `wrong`: every piece counted for its chunk's parent.
    fn two_chunks(wrong: bool) -> Vec<Access> {
        let mut s = State::new();
        s.wrong = wrong;
        let outer = s.virtual_allocated(NO_KEY, 0x10_0000, 0x40_0000, 0x2000, 0, 4, false);
        let inner = s.resource_made(
            NO_KEY,
            0xabc0,
            0x20_0000,
            0,
            false,
            0x10_0000,
            [1, 0, 0, 0x10_0000, 1, 1, 1, 1, 0],
        );
        assert_eq!((outer, inner), (1, 2));
        assert_eq!(s.chunks[&inner].parent, outer);
        // Watch pages 16 (outer, whole), 32 (inner, 8 KiB), 47 (inner, whole), 48 (outer, 4 KiB); found by the
        // guards over pages 16..49.
        s.writes_found(
            16,
            49,
            &[(16, u16::MAX), (32, 0b11), (47, u16::MAX), (48, 0b1000)],
            true,
        );
        // A refresh of 1,152 KiB over both, of which 64 KiB are copied across their border.
        s.refresh_asked(0x1f_0000, 0x31_0000);
        s.refresh_copied(
            0x1f_0000,
            0x31_0000,
            &[(0x1f_8000, 0x20_8000)],
            1000,
            1152,
            false,
        );
        s.sent(&[(0x28_0000, 0x29_0000)], 640);
        s.declared(&[(0x40_0000, 0x40_1000)]);
        s.landed(0x2f_f000, 0x30_1000, 0x2000, false, 100, ReadBackWhy::Sync);
        s.storage(7, true, true, outer, 0x25_0000, 0x1000, 0x800, 1);
        s.frame_end(0, 0, 0);
        rows(&s.records)
    }

    fn expected() -> Vec<Access> {
        let outer = Access {
            chunk: ChunkId(1),
            frame: 0,
            cpu_written_pages: 2,
            cpu_written_bytes: (64 * K + 4 * K) as u32,
            gpu_read_asked_bytes: 128 * K,
            gpu_read_copied_bytes: (32 * K) as u32,
            sent_bytes: 0,
            shader_write_declared_bytes: 4 * K,
            fetched_bytes: 0,
            landed_bytes: (4 * K) as u32,
            storage_written_bytes: (4 * K) as u32,
            askings: 1,
            // Pages 16..32 and 48.
            guard_blocks: 17,
            // 128 KiB of the 1,152 KiB asked.
            asking_ns: 128,
            guarding_ns: 0,
            refresh_copy_ns: 500,
            send_ns: 0,
            snapshot_compare_ns: 0,
            fetch_land_ns: 50,
        };
        let inner = Access {
            chunk: ChunkId(2),
            frame: 0,
            cpu_written_pages: 2,
            cpu_written_bytes: (8 * K + 64 * K) as u32,
            gpu_read_asked_bytes: 1024 * K,
            gpu_read_copied_bytes: (32 * K) as u32,
            sent_bytes: (64 * K) as u32,
            shader_write_declared_bytes: 0,
            fetched_bytes: 0,
            landed_bytes: (4 * K) as u32,
            storage_written_bytes: 0,
            askings: 1,
            guard_blocks: 16,
            asking_ns: 1024,
            guarding_ns: 0,
            refresh_copy_ns: 500,
            send_ns: 640,
            snapshot_compare_ns: 0,
            fetch_land_ns: 50,
        };
        vec![outer, inner]
    }

    #[test]
    fn accesses_go_to_the_newest_chunk_over_each_byte() {
        assert_eq!(two_chunks(false), expected());
    }

    /// Negative control: a hook that counts for the wrong chunk (here: the one the right chunk lies in) fails
    /// the attribution test.
    #[test]
    fn accesses_counted_for_the_wrong_chunk_fail_the_attribution_test() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        assert_ne!(two_chunks(true), expected());
    }

    /// Memory the kernel watches for writes, as the title's is.
    fn watched(len: usize) -> usize {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
        };
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        // SAFETY: a plain allocation, never freed (the copies of the tests below would outlive it).
        let at = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                len,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        } as usize;
        assert_ne!(at, 0);
        // Every 4 KiB page written once now, so the watch's answers are the test's writes alone. Windows
        // (CI, 2026-12-03) answered a range of fresh pages as all written after a refresh had only read them,
        // where Wine answered none: a refresh's first reading of the memory then counted as writes.
        for piece in (at..at + len).step_by(4096) {
            // SAFETY: inside the allocation just made.
            unsafe { (piece as *mut u8).write_volatile(0) };
        }
        at
    }

    /// One to five writes at random places of `pages` pages from `at`.
    fn some_writes(rng: &mut Rng, at: usize, pages: usize) -> Vec<usize> {
        (0..1 + rng.below(5))
            .map(|_| at + rng.below((pages * crate::watch::PAGE) as u64) as usize)
            .collect()
    }

    fn write(places: &[usize], value: u8) {
        for &p in places {
            // SAFETY: inside the test's own memory.
            unsafe { (p as *mut u8).write_volatile(value) };
        }
    }

    /// Off-switch proof for `crate::watch::writes`: with the hooks recording, the pages it answers are the
    /// pages it answers without them, over seeded writes; and what the hook recorded is those pages.
    #[test]
    fn the_watch_answers_the_same_with_the_hooks_recording() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        const PAGES: usize = 16;
        let page = crate::watch::PAGE;
        let at = watched(PAGES * page);
        let end = at + PAGES * page;
        let mut rng = Rng(0x5eed_0001);
        let found = |answer: Option<(u64, Vec<(usize, u64)>)>| {
            let (now, pages) = answer.expect("watched");
            pages
                .into_iter()
                .filter(|p| p.1 == now)
                .map(|p| p.0)
                .collect::<Vec<usize>>()
        };
        let _ = crate::watch::writes(at, end, false);
        for round in 0..1000u32 {
            let places = some_writes(&mut rng, at, PAGES);
            write(&places, round as u8);
            let off = found(crate::watch::writes(at, end, false));
            write(&places, round as u8 ^ 0x55);
            let (on, records) = recorded(|| found(crate::watch::writes(at, end, false)));
            assert_eq!(on, off, "round {round}");
            let mut pages: Vec<usize> = places.iter().map(|p| p / page).collect();
            pages.sort_unstable();
            pages.dedup();
            assert_eq!(off, pages, "round {round}");
            let rows = rows(&records);
            assert_eq!(
                rows.iter()
                    .map(|a| a.cpu_written_pages as usize)
                    .sum::<usize>(),
                pages.len(),
                "round {round}"
            );
        }
    }

    /// Off-switch proof for `Shadow::update` and `Shadow::copy_stale`: with the hooks recording, a refresh
    /// copies the bytes it copies without them, over seeded writes and asked ranges, and the copy holds the
    /// title's bytes either way; what the hooks recorded is those bytes and that range.
    #[test]
    fn refreshes_copy_the_same_with_the_hooks_recording() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        const PAGES: usize = 16;
        let page = crate::watch::PAGE;
        let len = PAGES * page;
        let title = watched(len);
        let mut side = vec![0u8; len];
        let copy = Shadow::unbacked(title as u64, side.as_mut_ptr(), len as u64, false);
        let side = side.as_ptr() as usize;
        let same = |from: usize, to: usize| {
            // SAFETY: the test's own memory, and the copy's.
            let (t, c) = unsafe {
                (
                    std::slice::from_raw_parts((title + from) as *const u8, to - from),
                    std::slice::from_raw_parts((side + from) as *const u8, to - from),
                )
            };
            t == c
        };
        let mut rng = Rng(0x5eed_0002);
        for round in 0..1000u32 {
            // Whatever is left over is taken first.
            copy.update(title, len);
            let from = rng.below(len as u64 / 2) as usize;
            let to = from + 1 + rng.below((len - from - 1) as u64) as usize;
            let places = some_writes(&mut rng, title, PAGES);
            write(&places, round as u8);
            let off = copy.update(title + from, to - from);
            assert!(same(from, to), "round {round}: without the hooks");
            write(&places, round as u8 ^ 0x55);
            let (on, records) = recorded(|| copy.update(title + from, to - from));
            assert_eq!(on, off, "round {round}: bytes copied");
            assert!(same(from, to), "round {round}: with the hooks");
            let rows = rows(&records);
            assert_eq!(
                rows.iter()
                    .map(|a| a.gpu_read_copied_bytes as usize)
                    .sum::<usize>(),
                on,
                "round {round}"
            );
            assert_eq!(
                rows.iter()
                    .map(|a| a.gpu_read_asked_bytes as usize)
                    .sum::<usize>(),
                to - from,
                "round {round}"
            );
            assert_eq!(
                rows.iter().map(|a| usize::from(a.askings)).sum::<usize>(),
                1,
                "round {round}"
            );
        }
    }

    /// Off-switch proof for the whole copy of `Shadow::update_free` (memory that is not write-watched, nor a
    /// view the guards could watch): with the hooks recording, a refresh copies what it copies without them,
    /// all of the range asked, and the copy holds the title's bytes either way; what the hook recorded is that
    /// range, asked and copied.
    #[test]
    fn whole_copies_copy_the_same_with_the_hooks_recording() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const PAGES: usize = 4;
        let page = crate::watch::PAGE;
        let len = PAGES * page;
        // SAFETY: a plain allocation, never freed (the copy would outlive it).
        let title = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(title, 0);
        let mut side = vec![0u8; len];
        let copy = Shadow::unbacked(title as u64, side.as_mut_ptr(), len as u64, false);
        let side = side.as_ptr() as usize;
        let same = |from: usize, to: usize| {
            // SAFETY: the test's own memory, and the copy's.
            let (t, c) = unsafe {
                (
                    std::slice::from_raw_parts((title + from) as *const u8, to - from),
                    std::slice::from_raw_parts((side + from) as *const u8, to - from),
                )
            };
            t == c
        };
        let mut rng = Rng(0x5eed_0003);
        for round in 0..500u32 {
            let from = rng.below(len as u64 / 2) as usize;
            let to = from + 1 + rng.below((len - from - 1) as u64) as usize;
            let places = some_writes(&mut rng, title, PAGES);
            write(&places, round as u8);
            let off = copy.update(title + from, to - from);
            assert!(same(from, to), "round {round}: without the hooks");
            assert_eq!(off, to - from, "round {round}: memory that is not watched is copied whole");
            write(&places, round as u8 ^ 0x55);
            let (on, records) = recorded(|| copy.update(title + from, to - from));
            assert_eq!(on, off, "round {round}: bytes copied");
            assert!(same(from, to), "round {round}: with the hooks");
            let rows = rows(&records);
            let sum = |f: fn(&Access) -> u64| rows.iter().map(f).sum::<u64>() as usize;
            assert_eq!(sum(|a| u64::from(a.gpu_read_copied_bytes)), to - from, "round {round}");
            assert_eq!(sum(|a| a.gpu_read_asked_bytes), to - from, "round {round}");
            assert_eq!(sum(|a| u64::from(a.askings)), 1, "round {round}");
            assert_eq!(sum(|a| u64::from(a.cpu_written_pages)), 0, "round {round}: no watch found a write");
        }
    }

    /// The pages a submission's one asking finds written count for the chunks they lie in, as those `writes`
    /// finds do: by 4 KiB parts for the bytes, once a page and chunk for the pages.
    #[test]
    fn writes_found_ahead_are_counted_for_their_chunks() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        let page = crate::watch::PAGE;
        let ((), records) = recorded(|| {
            virtual_allocated(16 * page, 2 * page, 0x3000, 0, 4, false);
            virtual_allocated(18 * page, page, 0x3000, 0, 4, false);
            // Page 16 whole; two parts of page 17; one part of page 18; a page no chunk covers.
            writes_found_ahead(&[(16, u16::MAX), (17, 0b101), (18, 0b1000), (40, 1)]);
            writes_found_ahead(&[]);
        });
        let found: Vec<(u32, u32, u32)> =
            rows(&records).iter().map(|a| (a.chunk.0, a.cpu_written_pages, a.cpu_written_bytes)).collect();
        assert_eq!(found, [(0, 1, 4096), (1, 2, page as u32 + 2 * 4096), (2, 1, 4096)]);
        // No guard was asked, and nothing else was touched.
        assert!(rows(&records).iter().all(|a| a.guard_blocks == 0 && a.askings == 0 && a.gpu_read_asked_bytes == 0));
    }

    /// The frame recorder asks which chunk shows at an indirect execution's arguments.
    #[test]
    fn the_chunk_at_an_address_is_the_lookups() {
        let ((), _) = recorded(|| {
            virtual_allocated(0x6000_0000, 0x10_0000, 0x3000, 0, 4, false);
            virtual_allocated(0x6001_0000, 0x1_0000, 0x1000, 0, 4, true);
            assert_eq!(
                [chunk_at(0x6000_0000), chunk_at(0x6001_8000), chunk_at(0x600f_ffff), chunk_at(0x6010_0000)],
                [1, 2, 1, 0]
            );
        });
    }

    /// The title's protection reaches the chunk's record (its write-combined bit among them); entry points that
    /// take none say 0.
    #[test]
    fn a_chunk_carries_the_protection_asked() {
        let ((), records) = recorded(|| {
            virtual_allocated(0x6800_0000, 0x1_0000, 0x3000, 0, 0x404, false);
            physical_allocated(0x900, 1, 0);
        });
        let protections: Vec<u32> = records
            .iter()
            .filter_map(|r| if let Record::Chunk { protection, .. } = *r { Some(protection) } else { None })
            .collect();
        assert_eq!(protections, [0x404, 0]);
    }

    /// What the read watch is told: every chunk with a CPU address of the title's when it is made, and when it
    /// ends (the hooks that end one run before the title's call does); never physical pages or heaps.
    #[test]
    fn the_read_watch_is_told_of_chunks_with_an_address() {
        CHAIN.set(Some(true));
        CAPTURE.with(|c| *c.borrow_mut() = Some(State::new()));
        let notes = |f: &dyn Fn(&mut State)| {
            with_state(|s| {
                f(s);
                std::mem::take(&mut s.notes)
            })
        };
        let key = |n: u64| (ContextKey(n), [0; 6], 0);
        let made = |id, k: u64, address, size| Note::Made { id, key: ContextKey(k), address, size };
        assert_eq!(
            notes(&|s| {
                s.virtual_allocated(key(7), 0x7000_0000, 0x10_0000, 0x2000, 0, 4, false);
            }),
            [made(1, 7, 0x7000_0000, 0x10_0000)]
        );
        // Physical pages have no address; a mapping of them is a view with one.
        assert_eq!(notes(&|s| { s.physical_allocated(key(8), 0x400, 2, 0); }), []);
        assert_eq!(
            notes(&|s| s.mapped(MapKind::Map, 0x7000_0000, 0x1_0000, 2, Some(key(9)))),
            [made(3, 9, 0x7000_0000, 0x1_0000)]
        );
        // Mapped over: the old view ends first, then the new one is made.
        assert_eq!(
            notes(&|s| s.mapped(MapKind::Map, 0x7000_0000, 0x1_0000, 2, Some(key(9)))),
            [Note::Ended(3), made(4, 9, 0x7000_0000, 0x1_0000)]
        );
        // A heap is not the title's to address; a resource in it is.
        assert_eq!(notes(&|s| { s.heap_made(key(10), 0xaa0, 0x7100_0000, 0x10_0000, 1, 0); }), []);
        assert_eq!(
            notes(&|s| {
                s.resource_made(key(11), 0xbb0, 0x7100_1000, 0xaa0, false, 0x1000, [1, 0, 0, 0x1000, 1, 1, 1, 1, 0]);
            }),
            [made(6, 11, 0x7100_1000, 0x1000)]
        );
        assert_eq!(notes(&|s| s.resource_gone(0xbb0)), [Note::Ended(6)]);
        assert_eq!(notes(&|s| s.memory_freed(0x7100_0000)), []);
        // A release ends the view and the reservation it lies in.
        let mut ended = notes(&|s| s.virtual_freed(0x7000_0000, 0, 0x8000));
        ended.sort_by_key(|n| if let Note::Ended(id) = n { *id } else { 0 });
        assert_eq!(ended, [Note::Ended(1), Note::Ended(4)]);
        CAPTURE.with(|c| c.borrow_mut().take());
        CHAIN.set(None);
    }

    /// One frame number for everything, through the harness's own boundary: each present gives exactly one
    /// Frame record, written by `victory_re` and not by these hooks; the numbers rise by one; and every record
    /// the hooks make carries the number of the Frame record that follows it.
    #[test]
    fn each_present_gives_one_frame_record_and_every_record_carries_its_number() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        struct Frames(Mutex<Vec<Record>>);
        impl victory_re::Sink for Frames {
            fn on(&self, record: &Record) {
                if matches!(record, Record::Frame { .. }) {
                    self.0.lock().unwrap().push(*record);
                }
            }
        }
        static FRAMES: Frames = Frames(Mutex::new(Vec::new()));
        // (This test alone moves the process's frame number.)
        let first = victory_re::current_frame();
        assert_eq!(first, 0, "another test moved the harness's frame number");
        victory_re::subscribe(&FRAMES);
        const PRESENTS: u32 = 5;
        let page = crate::watch::PAGE;
        REAL_BOUNDARY.set(true);
        let ((), records) = recorded(|| {
            for present in 0..PRESENTS {
                let at = (0x100 + 4 * present as usize) * page;
                virtual_allocated(at, 2 * page, 0x3000, 0, 4, false);
                writes_found_ahead(&[(at / page, u16::MAX)]);
                with(|s| s.refresh_asked(at as u64, (at + page) as u64));
                pages_aliased(at as u64 + page as u64, at as u64, page as u64);
                assert_eq!(victory_re::current_frame(), present);
                presented();
                assert_eq!(victory_re::current_frame(), present + 1);
            }
        });
        REAL_BOUNDARY.set(false);
        // (`recorded` ends one more frame after the presents.)
        let frames: Vec<u32> = FRAMES
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|r| if let Record::Frame { frame, .. } = *r { frame } else { unreachable!() })
            .collect();
        assert_eq!(frames, (0..=PRESENTS).collect::<Vec<u32>>(), "one Frame record a present, numbered in a row");
        assert!(!records.iter().any(|r| matches!(r, Record::Frame { .. })), "the hooks write no Frame record");
        // Each present's chunk, its accesses and its mapping carry that present's frame.
        let mut by_frame = vec![[0u32; 3]; PRESENTS as usize];
        for record in &records {
            match *record {
                Record::Chunk { id, frame, .. } => {
                    assert_eq!(frame + 1, id.0);
                    by_frame[frame as usize][0] += 1;
                }
                Record::Access(a) => {
                    assert_eq!(a.frame + 1, a.chunk.0);
                    by_frame[a.frame as usize][1] += 1;
                }
                Record::Map { chunk, frame, .. } => {
                    assert_eq!(frame + 1, chunk.0);
                    by_frame[frame as usize][2] += 1;
                }
                // The frame's count of the link back: nothing came back, and chunk 0's row says so.
                Record::ReadBack {
                    chunk: ChunkId(0),
                    bytes: 0,
                    why: ReadBackWhy::LinkBack,
                    ..
                } => {}
                ref other => panic!("{other:?}"),
            }
        }
        assert_eq!(by_frame, vec![[1, 1, 1]; PRESENTS as usize]);
    }

    /// The link-back rows of `records`: chunk, bytes, copies.
    fn link_rows(records: &[Record]) -> Vec<(u32, u32, u16)> {
        records
            .iter()
            .filter_map(|r| match *r {
                Record::ReadBack {
                    chunk,
                    bytes,
                    pieces,
                    why: ReadBackWhy::LinkBack,
                    ..
                } => Some((chunk.0, bytes, pieces)),
                _ => None,
            })
            .collect()
    }

    /// [`two_chunks`]' layout (chunk 2 at 0x20_0000..0x30_0000 inside chunk 1 at 0x10_0000..0x50_0000), and
    /// four copies from the card's memory: a piece across the border of the two, a piece inside chunk 2, a
    /// piece that begins below every chunk, and a texture read back (3,000 bytes for a range that is a quarter
    /// chunk 2's and three quarters chunk 1's). The frame's link-back rows; `wrong`: every piece counted for
    /// its chunk's parent.
    fn linked_two_chunks(wrong: bool) -> Vec<(u32, u32, u16)> {
        let mut s = State::new();
        s.wrong = wrong;
        let outer = s.virtual_allocated(NO_KEY, 0x10_0000, 0x40_0000, 0x2000, 0, 4, false);
        let inner = s.resource_made(
            NO_KEY,
            0xabc0,
            0x20_0000,
            0,
            false,
            0x10_0000,
            [1, 0, 0, 0x10_0000, 1, 1, 1, 1, 0],
        );
        assert_eq!((outer, inner), (1, 2));
        s.linked(0x2f_f000, 0x30_1000, 0x2000);
        s.linked(0x21_0000, 0x22_0000, 0x1_0000);
        s.linked(0x0f_f000, 0x10_1000, 0x2000);
        s.linked(0x2f_0000, 0x33_0000, 3000);
        // Nothing for an empty range or no bytes.
        s.linked(0x21_0000, 0x21_0000, 16);
        s.linked(0x21_0000, 0x22_0000, 0);
        s.frame_end(0, 0, 0);
        link_rows(&s.records)
    }

    /// Bytes that cross the link back are counted for the chunk each byte lies in: a piece across two chunks
    /// is split at their border, a piece outside every chunk goes to chunk 0, and bytes that are not the
    /// range's own length are shared by the chunks' parts of the range and add up to what came down.
    #[test]
    fn link_bytes_go_to_the_newest_chunk_over_each_byte() {
        let k = K as u32;
        assert_eq!(
            linked_two_chunks(false),
            [
                (0, 4 * k, 1),
                (1, 4 * k + 4 * k + 2250, 3),
                (2, 4 * k + 64 * k + 750, 3),
            ]
        );
        // Negative control: counted for the wrong chunk (the one the right chunk lies in), the rows differ.
        assert_ne!(linked_two_chunks(true), linked_two_chunks(false));
    }

    /// The hooks at the fetch lists (`Host::relay_card_back`, `Host::card_back`) are given each piece's title
    /// address and length (`crate::host::fetched_range`) and only count: over seeded lists of pieces of three
    /// copies, the list after the hook has recorded is the list before (the same copies, offsets and places
    /// in the fetch buffer, in the same order: what is fetched and merged is decided by that list alone), and
    /// what was recorded is every piece's bytes, in the chunk of its copy, with one row for chunk 0 a frame.
    #[test]
    fn the_fetch_list_is_the_same_with_the_hook_recording() {
        const LEN: usize = 1 << 20;
        let mut rng = Rng(0x5eed_0007);
        for round in 0..200u32 {
            let mut sides: Vec<Vec<u8>> = (0..3).map(|_| vec![0u8; LEN]).collect();
            // Three copies of title memory 4 MiB apart, the middle one in no chunk.
            let starts = [0x7000_0000u64, 0x7040_0000, 0x7080_0000];
            let copies: Vec<Arc<Shadow>> = sides
                .iter_mut()
                .zip(starts)
                .map(|(side, start)| Shadow::unbacked(start, side.as_mut_ptr(), LEN as u64, true))
                .collect();
            let mut pieces: Vec<(Arc<Shadow>, usize, usize, u64)> = Vec::new();
            let mut total = 0u64;
            for _ in 0..rng.below(40) {
                let copy = rng.below(3) as usize;
                let lo = rng.below(LEN as u64 - 1) as usize;
                let hi = lo + 1 + rng.below((LEN - lo - 1).min(0x1_0000) as u64) as usize;
                pieces.push((copies[copy].clone(), lo, hi, total));
                total += (hi - lo) as u64;
            }
            let before: Vec<(usize, usize, usize, u64)> =
                pieces.iter().map(|(c, lo, hi, at)| (Arc::as_ptr(c) as usize, *lo, *hi, *at)).collect();
            let by_copy = |copy: usize| -> u64 {
                pieces.iter().filter(|p| Arc::ptr_eq(&p.0, &copies[copy])).map(|p| (p.2 - p.1) as u64).sum()
            };
            let ((), records) = recorded(|| {
                allocated_with_key(1, starts[0] as usize, LEN);
                allocated_with_key(2, starts[2] as usize, LEN);
                link_back(pieces.iter().map(|(copy, lo, hi, _)| crate::host::fetched_range(copy, *lo, *hi)));
            });
            let after: Vec<(usize, usize, usize, u64)> =
                pieces.iter().map(|(c, lo, hi, at)| (Arc::as_ptr(c) as usize, *lo, *hi, *at)).collect();
            assert_eq!(after, before, "round {round}: the pieces to fetch");
            let rows = link_rows(&records);
            let of = |chunk: u32| rows.iter().find(|r| r.0 == chunk).map_or(0, |r| u64::from(r.1));
            assert_eq!((of(1), of(0), of(2)), (by_copy(0), by_copy(1), by_copy(2)), "round {round}");
            assert_eq!(rows.iter().map(|r| u64::from(r.1)).sum::<u64>(), total, "round {round}: every byte fetched");
            assert_eq!(rows.iter().filter(|r| r.0 == 0).count(), 1, "round {round}: chunk 0's row");
        }
    }

    /// Off-switch proof for the compare of a copy in a window of card memory the CPU maps
    /// (`Shadow::copy_back`), where the hook is inside the path: over seeded shader writes, what goes into
    /// title memory and how much is the same with the hooks recording and without; and what the hook recorded
    /// is the range the compare read through the window. A copy in PC memory records nothing.
    #[test]
    fn a_window_copy_lands_the_same_with_the_hooks_recording() {
        // (The write watch, its journal and the fault handler are the process's: alone, as watch.rs's
        // memory tests are, so no other test's asking or guard answers for this one's memory.)
        let _memory = crate::watch::memory_alone();
        const PAGES: usize = 8;
        let len = PAGES * crate::watch::PAGE;
        let mut rng = Rng(0x5eed_0008);
        for round in 0..100u32 {
            // The same writes into two copies of two ranges of title memory: one landed without the
            // hooks, one with.
            let from = rng.below(len as u64 / 2) as usize & !3;
            let to = (from + 4 + rng.below((len - from - 4) as u64) as usize) & !3;
            let writes: Vec<(usize, u8)> =
                (0..rng.below(6)).map(|_| (from + rng.below((to - from) as u64) as usize, 1 + rng.below(255) as u8)).collect();
            let land = |window: bool, record: bool| -> (usize, Vec<u8>, Vec<Record>) {
                let title = watched(len);
                let mut side = vec![0u8; len];
                let copy = if window {
                    Shadow::unbacked_window(title as u64, side.as_mut_ptr(), len as u64)
                } else {
                    Shadow::unbacked(title as u64, side.as_mut_ptr(), len as u64, false)
                };
                copy.writing(title + from, to - from);
                for &(at, value) in &writes {
                    side[at] = value;
                }
                let (written, records) = if record {
                    recorded(|| copy.copy_back(title + from, to - from))
                } else {
                    (copy.copy_back(title + from, to - from), Vec::new())
                };
                copy.copy_back_done(&[(title + from, title + to)]);
                // SAFETY: the test's own memory.
                let now = unsafe { std::slice::from_raw_parts(title as *const u8, len) }.to_vec();
                (written, now, records)
            };
            let (off, title_off, _) = land(true, false);
            let (on, title_on, records) = land(true, true);
            assert_eq!(on, off, "round {round}: bytes put into title memory");
            assert_eq!(title_on, title_off, "round {round}: title memory");
            assert_eq!(
                link_rows(&records).iter().map(|r| r.1 as usize).sum::<usize>(),
                to - from,
                "round {round}: the range read through the window"
            );
            let (plain, title_plain, records) = land(false, true);
            assert_eq!((plain, &title_plain), (off, &title_off), "round {round}: a copy in PC memory lands the same");
            assert_eq!(link_rows(&records), [(0, 0, 0)], "round {round}: and nothing crosses the link for it");
        }
    }

    /// Off: the hooks return at once and the run's state is not touched.
    #[test]
    fn hooks_do_nothing_without_the_switch() {
        assert!(!on() && !recording());
        link_back(std::iter::once((0x1000_0000, 0x1000)));
        link_back_of(|| unreachable!("asked only when recording"));
        virtual_allocated(0x1000_0000, 0x1000, 0, 0, 4, false);
        virtual_freed(0x1000_0000, 0, 0x8000);
        physical_allocated(0x40, 4, 0);
        physical_freed(&[0x40]);
        pages_mapped(0x1000_0000, 1, 0);
        assert!(scatter_mapped(0x1000, 0, 0).is_none());
        pages_aliased(0x1000_0000, 0, 0x1_0000);
        pages_aliased_many(&[(0x1000_0000, 0, 0x1_0000)]);
        heap_made(1, 0x2000_0000, 0x1000, 1, 0);
        memory_freed(0x2000_0000);
        resource_gone(1);
        assert!(layer_made().is_none() && !LAYER_MADE.get());
        placed_view(false, &[0; 16]);
        writes_found(0, 1, &[(0, u16::MAX)], false);
        writes_found_ahead(&[(0, u16::MAX)]);
        refresh_copied_whole(0, 1, None);
        assert_eq!(chunk_at(0x1000_0000), 0);
        storage_submitted(1, 0, 0x1000_0000, 0, 16, 16);
        storage_finished(1, 0, 0x1000_0000, 0, 16, 16, true);
        texture_uploaded(1);
        texture_shown(&crate::descriptor::View::Constant(0, 0));
        copy_dropped(1);
        sent(&[], Instant::now());
        declared(&[]);
        relay_landed(std::iter::empty(), Instant::now());
        assert!(started().is_none());
        refresh_copied(0, 1, &[(0, 1, false)], None);
        landed(0, 1, 1, None);
        presented();
        let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            state.chunks.is_empty()
                && state.access.is_empty()
                && state.maps.is_empty()
                && state.next == 1
                && state.frame == 0
        );
    }

    type Made = (u32, Entry, u64, u64, u32);

    fn chunks(records: &[Record]) -> Vec<Made> {
        records
            .iter()
            .filter_map(|r| match *r {
                Record::Chunk {
                    id,
                    entry,
                    address,
                    size,
                    parent,
                    ..
                } => Some((id.0, entry, address, size, parent.0)),
                _ => None,
            })
            .collect()
    }

    fn ends(records: &[Record]) -> Vec<(u32, EndHow)> {
        records
            .iter()
            .filter_map(|r| {
                if let Record::ChunkEnd { id, how, .. } = *r {
                    Some((id.0, how))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Reservations, commits in them, decommits and releases, through the hooks.
    #[test]
    fn allocations_are_chunks_until_freed() {
        const DECOMMIT: u32 = 0x4000;
        const RELEASE: u32 = 0x8000;
        const PRESERVE: u32 = 0x2;
        let ((), records) = recorded(|| {
            virtual_allocated(0x1000_0000, 0x10_0000, 0x2000, 0x23, 4, false);
            virtual_allocated(0x1001_0000, 0x2_0000, 0x1000, 0x23, 4, true);
            // Refused: nothing.
            virtual_allocated(0, 0x1000, 0x1000, 0, 4, false);
            // Split placeholders: nothing changes.
            virtual_freed(0x1000_0000, 0x1_0000, RELEASE | PRESERVE);
            with(|s| assert_eq!(s.lookup(0x1001_8000), 2));
            virtual_freed(0x1001_0000, 0x2_0000, DECOMMIT);
            with(|s| assert_eq!(s.lookup(0x1001_8000), 1));
            // A decommit of all of a reservation leaves it.
            virtual_freed(0x1000_0000, 0x10_0000, DECOMMIT);
            virtual_freed(0x1000_0000, 0, RELEASE);
            with(|s| assert_eq!(s.lookup(0x1001_8000), 0));
        });
        assert_eq!(
            chunks(&records),
            [
                (1, Entry::VirtualAlloc, 0x1000_0000, 0x10_0000, 0),
                (2, Entry::VirtualAlloc, 0x1001_0000, 0x2_0000, 1)
            ]
        );
        assert_eq!(ends(&records), [(2, EndHow::Freed), (1, EndHow::Freed)]);
    }

    /// Physical pages are a chunk by page number until every page is freed; maps of them are merged per chunk,
    /// kind and source within a frame, and name the pages' chunk as their source.
    #[test]
    fn pages_and_their_maps() {
        let page = PAGE as usize;
        let numbers: Vec<usize> = (0..4).map(|i| 0x100 + i * FRAMES).collect();
        let ((), records) = recorded(|| {
            virtual_allocated(0x2000_0000, 16 * page, 0x2040_2000, 0, 4, false);
            physical_allocated(0x100, 4, 0x3);
            pages_mapped(0x2000_0000, 2, numbers.as_ptr() as usize);
            pages_mapped(0x2002_0000, 2, numbers[2..].as_ptr() as usize);
            pages_mapped(0x2004_0000, 1, 0);
            {
                let addresses = [0x2005_0000usize, 0x2006_0000];
                let _scatter =
                    scatter_mapped(addresses.as_ptr() as usize, 2, numbers.as_ptr() as usize);
                // Its own single maps (as the call makes them): not counted again.
                pages_mapped(0x2005_0000, 1, numbers.as_ptr() as usize);
            }
            physical_freed(&numbers[..3]);
            physical_freed(&numbers[..1]);
            with(|s| assert!(s.physical.contains_key(&2)));
            physical_freed(&numbers[3..]);
        });
        assert_eq!(
            chunks(&records)[1],
            (2, Entry::PhysicalPages, 0x100, 4 * PAGE, 0)
        );
        assert_eq!(ends(&records), [(2, EndHow::Freed)]);
        let maps: Vec<(u32, MapKind, u64, u64, u32, u32)> = records
            .iter()
            .filter_map(|r| match *r {
                Record::Map {
                    chunk,
                    kind,
                    address,
                    length,
                    source,
                    count,
                    ..
                } => Some((chunk.0, kind, address, length, source.0, count)),
                _ => None,
            })
            .collect();
        assert_eq!(
            maps,
            [
                (1, MapKind::Map, 0x2004_0000, PAGE, 0, 1),
                (1, MapKind::Map, 0x2000_0000, 4 * PAGE, 2, 2),
                (1, MapKind::Scatter, 0x2005_0000, 2 * PAGE, 2, 2),
            ]
        );
    }

    /// With `VICTORY_RE_CHAIN_MAPS=1` a mapping is a chunk of its own in the address map, mapped away by the next
    /// mapping or unmapping over it; page-mapping copies name the chunk they copy from.
    #[test]
    fn mappings_as_chunks_are_mapped_away() {
        CHAIN.set(Some(true));
        let numbers = [0x200usize, 0x200 + FRAMES];
        let ((), records) = recorded(|| {
            virtual_allocated(0x3000_0000, 0x10_0000, 0, 0, 4, false);
            physical_allocated(0x200, 2, 0);
            pages_mapped(0x3000_0000, 2, numbers.as_ptr() as usize);
            with(|s| assert_eq!(s.lookup(0x3001_0000), 3));
            pages_aliased(0x3008_0000, 0x3000_0000, 2 * PAGE);
            with(|s| assert_eq!(s.lookup(0x3008_0000), 4));
            pages_mapped(0x3001_0000, 1, 0);
            with(|s| assert_eq!(s.lookup(0x3000_0000), 1));
            pages_aliased_many(&[(0x3008_0000, 0, PAGE)]);
            with(|s| assert_eq!(s.lookup(0x3009_0000), 1));
        });
        CHAIN.set(None);
        assert_eq!(
            chunks(&records)[2..],
            [
                (3, Entry::Map, 0x3000_0000, 2 * PAGE, 1),
                (4, Entry::PageMappingCopy, 0x3008_0000, 2 * PAGE, 1)
            ]
        );
        assert_eq!(
            ends(&records),
            [(3, EndHow::RemappedAway), (4, EndHow::RemappedAway)]
        );
        let copy_source = records.iter().find_map(|r| match *r {
            Record::Map {
                kind: MapKind::PageMappingCopy,
                source,
                ..
            } if source.0 != 0 => Some(source.0),
            _ => None,
        });
        assert_eq!(copy_source, Some(3));
    }

    /// A slot that stops showing the grey stand-in gives one StandIn record, with the cause it had at its end
    /// (numbered from 1, in the order of the harness's names) and for how long it had shown it; a slot given
    /// the stand-in, told of, or cleared when it showed none gives no record.
    #[test]
    fn a_stand_in_that_ends_is_recorded_with_its_cause() {
        use crate::standin::{Cause, Counts, Slots, Why};
        // The names here and in the harness are the same, in the same order.
        let names: Vec<&str> = victory_re::STAND_IN_CAUSES.iter().map(|c| c.0).collect();
        assert_eq!(names, crate::standin::CAUSE_NAMES);
        let ((), records) = recorded(|| {
            let slots = Slots::new(4, Box::leak(Box::new(Counts::new())));
            slots.cleared(0, || 5);
            slots.given(0, Why::Waits, 100);
            slots.cut(0, Cause::PassBytes);
            slots.given(1, Why::Away, 200);
            slots.told(1, Why::Room, || 300);
            slots.cause(1, Cause::Evicted);
            slots.given(2, Why::Refused, 400);
            slots.cleared(0, || 1_350);
            slots.cleared(1, || 9_200);
            slots.cleared(1, || 9_300);
            slots.cleared(2, || 420);
        });
        let stood: Vec<(u8, u32)> = records
            .iter()
            .filter_map(|r| match *r {
                Record::StandIn { cause, shown_ms, .. } => Some((cause, shown_ms)),
                _ => None,
            })
            .collect();
        assert_eq!(stood, [(4, 1_250), (10, 9_000), (13, 20)]);
        assert_eq!([names[3], names[9], names[12]], ["pass_bytes", "evicted", "refused"]);
    }

    /// Heaps, resources placed in them, views (first use only), textures, storage and host copies, through the
    /// hooks; then a frame's records in order.
    #[test]
    fn resources_views_textures_storage_and_copies() {
        let ((), records) = recorded(|| {
            virtual_allocated(0x4000_0000, 0x40_0000, 0, 0, 4, false);
            heap_made(0xaa0, 0x4010_0000, 0x10_0000, 1, 0);
            resource_made(
                0xbb0,
                0x4011_0000,
                0xaa0,
                false,
                0x1_0000,
                [3, 28, 0, 256, 64, 1, 1, 1, 0],
            );
            let mut desc = [0u32; 16];
            desc[10] = 0x4011_0100;
            placed_view(false, &desc);
            placed_view(false, &desc);
            placed_view(true, &desc);
            texture_uploaded(0xbb0);
            texture_shown(&crate::descriptor::View::Placed(false, [0; 14], desc));
            storage_submitted(9, 1, 0x4012_0000, 0, 0x1000, 0x400);
            storage_finished(9, 1, 0x4012_0000, 0, 0x1000, 0x400, true);
            with(|s| {
                s.copy_made(
                    5,
                    0x4011_0000,
                    vec![
                        (CopyPlace::CpuSide, 0x1_0000),
                        (CopyPlace::CardCopy, 0x1_0000),
                    ],
                )
            });
            copy_dropped(5);
            copy_dropped(5);
            resource_gone(0xbb0);
            memory_freed(0x4010_0000);
            presented();
        });
        assert_eq!(
            chunks(&records)[1..],
            [
                (2, Entry::Heap, 0x4010_0000, 0x10_0000, 1),
                (3, Entry::Placed, 0x4011_0000, 0x1_0000, 2)
            ]
        );
        assert_eq!(
            ends(&records),
            [(3, EndHow::Released), (2, EndHow::Released)]
        );
        let views: Vec<(u32, ViewAs)> = records
            .iter()
            .filter_map(|r| {
                if let Record::View { chunk, view, .. } = *r {
                    Some((chunk.0, view))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(views, [(3, ViewAs::Srv), (3, ViewAs::Uav)]);
        let textures: Vec<(u32, TextureEvent, u32)> = records
            .iter()
            .filter_map(|r| {
                if let Record::Texture {
                    chunk,
                    event,
                    bytes,
                    ..
                } = *r
                {
                    Some((chunk.0, event, bytes))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            textures,
            [
                (3, TextureEvent::Uploaded, 0x1_0000),
                (3, TextureEvent::Shown, 0x1_0000)
            ]
        );
        let storage: Vec<(StorageEvent, u32, u64, u32, u32, u8)> = records
            .iter()
            .filter_map(|r| match *r {
                Record::Storage {
                    event,
                    chunk,
                    offset,
                    bytes,
                    packed_bytes,
                    codec,
                    ..
                } => Some((event, chunk.0, offset, bytes, packed_bytes, codec)),
                _ => None,
            })
            .collect();
        assert_eq!(
            storage,
            [
                (StorageEvent::Submitted, 2, 0x2_0000, 0x1000, 0x400, 1),
                (StorageEvent::Finished, 2, 0x2_0000, 0x1000, 0x400, 1)
            ]
        );
        let copies: Vec<(u32, CopyEvent, CopyPlace, u64)> = records
            .iter()
            .filter_map(|r| {
                if let Record::HostCopy {
                    chunk,
                    event,
                    place,
                    bytes,
                    ..
                } = *r
                {
                    Some((chunk.0, event, place, bytes))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            copies,
            [
                (3, CopyEvent::Made, CopyPlace::CpuSide, 0x1_0000),
                (3, CopyEvent::Made, CopyPlace::CardCopy, 0x1_0000),
                (3, CopyEvent::Dropped, CopyPlace::CpuSide, 0x1_0000),
                (3, CopyEvent::Dropped, CopyPlace::CardCopy, 0x1_0000),
            ]
        );
        // The frame's Access row and its count of the link back, then its Frame record, then (the helper's)
        // the next frame's count and Frame record.
        let tail: Vec<u8> = records.iter().rev().take(5).map(Record::type_id).collect();
        assert_eq!(tail, [1, 15, 1, 15, 10]);
        assert_eq!(link_rows(&records), [(0, 0, 0), (0, 0, 0)]);
        let a = rows(&records);
        assert_eq!(
            (a.len(), a[0].chunk, a[0].storage_written_bytes),
            (1, ChunkId(2), 0x1000)
        );
    }

    /// The present ends a frame: records carry the frame they happened in, the Frame record what the frame
    /// drew and submitted.
    #[test]
    fn the_present_ends_the_frame() {
        let ((), records) = recorded(|| {
            presented();
            virtual_allocated(0x5000_0000, 0x1000, 0, 0, 4, false);
            // (The totals so far were the process's: other tests draw too.)
            with(|s| (s.last_draws, s.last_submissions) = (0, 0));
            with(|s| s.frame_end(0, 10, 3));
            with(|s| s.frame_end(0, 25, 4));
        });
        let frames: Vec<(u32, u32, u16)> = records
            .iter()
            .filter_map(|r| {
                if let Record::Frame {
                    frame,
                    draws,
                    submissions,
                    ..
                } = *r
                {
                    Some((frame, draws, submissions))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            frames.iter().map(|f| f.0).collect::<Vec<u32>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(&frames[1..3], [(1, 10, 3), (2, 15, 1)]);
        let chunk = records.iter().find_map(|r| {
            if let Record::Chunk { frame, .. } = *r {
                Some(frame)
            } else {
                None
            }
        });
        assert_eq!(chunk, Some(1));
    }

    fn key_of_chunk(records: &[Record], wanted: u32) -> ContextKey {
        records
            .iter()
            .find_map(|r| match r {
                Record::Chunk { id, key, .. } if id.0 == wanted => Some(*key),
                _ => None,
            })
            .expect("the chunk")
    }

    /// A 2D texture's description words (dimension, format, flags, width, height, depth, levels, heap, state).
    fn texture(format: u32, flags: u32) -> [u32; 9] {
        [3, format, flags, 64, 64, 1, 1, 1, 0]
    }

    /// A texture the layer makes itself for a placed view ([`layer_made`]) is keyed by what it is and by the
    /// outermost chunk it lies in, whatever lies between and whatever chain the hook captured; a virtual
    /// allocation by its chain and what was asked. They are the keys the reports give the same chunks of a
    /// recording made before the recorder did this: the records, with every key put back to the bare hash of
    /// its chain, read back the same through `victory_re::attribution::attribute`.
    #[test]
    fn chunks_are_keyed_by_what_they_are_as_the_reports_key_older_recordings() {
        use victory_re::attribution::{attribute, described_key, mapped_key, shaped_key};
        let site = (victory_re::context::key_of(Entry::Placed, &[0x40, 0x50]), [0x40, 0x50, 0, 0, 0, 0], 2);
        let ((), records) = recorded(|| {
            // 1 and 2: one call site (none here: no image is set) asks for a range and for a block.
            virtual_allocated(0x1_0000_0000, 0x100_0000, 0x2000, 0, 4, false);
            virtual_allocated(0x2_0000_0000, 0x10_0000, 0x3000, 0, 0x404, false);
            // 3 and 4: two textures of the layer's in the range, the second at the first's address.
            {
                let _layer = layer_made();
                resource_made(0xA0, 0x1_0000_0000, 0, false, 0x1_0000, texture(71, 0));
                resource_made(0xA1, 0x1_0000_0000, 0, false, 0x1_0000, texture(10, 4));
            }
            assert!(!LAYER_MADE.get());
            // 5: a texture of the layer's made while a call of the title's was on the stack.
            with(|s| s.resource_made_by(site, 0xA2, 0x1_0002_0000, 0, false, 0x1_0000, texture(71, 0), true));
            // 6: a resource the title made at that site keeps the site's key.
            with(|s| s.resource_made(site, 0xA3, 0x1_0004_0000, 0, false, 0x1_0000, texture(71, 0)));
            // 7: a resource the title made with no frame found is keyed as the layer's are.
            resource_made(0xA4, 0x1_0006_0000, 0, false, 0x1_0000, texture(28, 0));
        });
        let key = |id| key_of_chunk(&records, id);
        let range = shaped_key(ContextKey(0), 0x2000, 0, 4);
        assert_eq!(key(1), range);
        assert_eq!(key(2), shaped_key(ContextKey(0), 0x3000, 0, 0x404));
        assert_eq!(key(3), described_key(Entry::Placed, range, 3, 71, 0));
        assert_eq!(key(4), described_key(Entry::Placed, range, 3, 10, 4));
        assert_eq!(key(5), key(3));
        assert_eq!(key(6), site.0);
        assert_eq!(key(7), described_key(Entry::Placed, range, 3, 28, 0));
        // The layer's texture carries no chain: the frames on the stack were no allocation site.
        assert!(records.iter().any(
            |r| matches!(r, Record::Chunk { id: ChunkId(5), chain_len: 0, chain: [0, 0, 0, 0, 0, 0], .. })
        ));
        // As an older recorder wrote them (chunk 5 with no frame found, as its thread had none), read by the
        // reports' rule: the same records.
        let mut older = records.clone();
        for record in &mut older {
            if let Record::Chunk { key, entry, chain, chain_len, .. } = record {
                *key = victory_re::context::key_of(*entry, &chain[..usize::from(*chain_len)]);
            }
        }
        assert_ne!(older, records);
        assert_eq!(attribute(&mut older), 6);
        assert_eq!(older, records);
        // And reading the recorder's own records changes nothing.
        let mut again = records.clone();
        assert_eq!(attribute(&mut again), 0);

        // A mapping that is a chunk, made with no title frame: keyed by the range and by whose pages they are.
        CHAIN.set(Some(true));
        let numbers = [0x300usize];
        let ((), records) = recorded(|| {
            virtual_allocated(0x1_0000_0000, 0x100_0000, 0x2000, 0, 4, false);
            physical_allocated(0x300, 1, 0);
            pages_mapped(0x1_0000_0000, 1, numbers.as_ptr() as usize);
            with(|s| s.mapped(MapKind::Map, 0x1_0001_0000, PAGE, 2, Some(site)));
        });
        CHAIN.set(None);
        assert_eq!(key_of_chunk(&records, 3), mapped_key(Entry::Map, range, ContextKey(0)));
        assert_eq!(key_of_chunk(&records, 4), site.0);
    }

    /// A texture of the layer's has no end of its own (the layer keeps it): its chunk ends when pages are
    /// mapped into its range or the range is freed, and no longer takes what is done at that address. A
    /// resource the title made stays until the title lets it go.
    #[test]
    fn a_texture_of_the_layers_ends_when_its_range_is_mapped_into_or_freed() {
        let numbers = [0x300usize];
        let (rows, records) = recorded(|| {
            virtual_allocated(0x1_0000_0000, 0x100_0000, 0x2000, 0, 4, false);
            physical_allocated(0x300, 1, 0);
            {
                let _layer = layer_made();
                resource_made(0xA0, 0x1_0000_0000, 0, false, 4 * PAGE, texture(71, 0));
                resource_made(0xA1, 0x1_0010_0000, 0, false, 4 * PAGE, texture(71, 0));
                resource_made(0xA2, 0x1_0020_0000, 0, false, 4 * PAGE, texture(71, 0));
            }
            resource_made(0xB0, 0x1_0000_0000 + 2 * PAGE, 0, false, PAGE, [1, 0, 0, PAGE as u32, 1, 1, 1, 1, 0]);
            with(|s| s.refresh_asked(0x1_0000_0000, 0x1_0000_0000 + PAGE));
            // A page mapped into the first texture's range: it ends; the title's buffer in it does not.
            pages_mapped(0x1_0000_0000 + PAGE as usize, 1, numbers.as_ptr() as usize);
            with(|s| {
                assert_eq!(s.lookup(0x1_0000_0000), 1);
                assert_eq!(s.lookup(0x1_0000_0000 + 2 * PAGE), 6);
                assert_eq!(s.lookup(0x1_0010_0000), 4);
                s.refresh_asked(0x1_0000_0000, 0x1_0000_0000 + PAGE);
            });
            // The texture's later events still name its chunk.
            texture_uploaded(0xA0);
            // A decommit over the second; the third stays.
            virtual_freed(0x1_0010_0000, 0x10_0000, 0x4000);
            with(|s| assert_eq!((s.lookup(0x1_0010_0000), s.lookup(0x1_0020_0000)), (1, 5)));
            with(|s| std::mem::take(&mut s.access).into_values().collect::<Vec<Access>>())
        });
        assert_eq!(ends(&records), [(3, EndHow::RemappedAway), (4, EndHow::Freed)]);
        // The asking before the mapping counts for the texture, the one after for the range.
        let asked: Vec<(u32, u64)> = rows.iter().map(|a| (a.chunk.0, a.gpu_read_asked_bytes)).collect();
        assert_eq!(asked, [(1, PAGE), (3, PAGE)]);
        assert!(records.iter().any(|r| matches!(r, Record::Texture { chunk: ChunkId(3), .. })));
    }

    /// The chunk an address belongs to, as defined: the newest live allocation or resource over it; where that
    /// is an allocation or nothing, the newest live mapping over it, if any. `live`: id, start, end and kind
    /// (0 an allocation, 1 a resource, 2 a mapping).
    fn belongs(live: &[(u32, u64, u64, u8)], at: u64) -> u32 {
        let newest = |mapping: bool| {
            live.iter()
                .filter(|c| c.1 <= at && at < c.2 && (c.3 == 2) == mapping)
                .max_by_key(|c| c.0)
        };
        match (newest(false), newest(true)) {
            (Some(top), _) if top.3 == 1 => top.0,
            (_, Some(mapping)) => mapping.0,
            (top, None) => top.map_or(0, |c| c.0),
        }
    }

    /// A seeded sequence of allocations, resources of the title's (made and let go) and mappings that are
    /// chunks (each mapping away the mappings under it): after each step, [`State::lookup`] at every chunk's
    /// ends and at random addresses, and [`State::pieces`] of a random range, against [`belongs`].
    fn mapping_model(seed: u64, newest_shows: bool) -> Option<String> {
        const SPACE: u64 = 64;
        let at = |page: u64| 0x10_0000_0000 + page * PAGE;
        let site = |n: u32| (ContextKey(0x1000 + u64::from(n)), [n, 0, 0, 0, 0, 0], 1);
        let mut s = State { newest_shows, ..State::new() };
        let pages = s.physical_allocated(NO_KEY, 0x4000, 4, 0);
        let mut live: Vec<(u32, u64, u64, u8)> = Vec::new();
        let mut objects: Vec<(usize, u32)> = Vec::new();
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for step in 0..200 {
            let start = rng.below(SPACE);
            let most = if rng.below(4) == 0 { SPACE } else { 6 };
            let len = 1 + rng.below(most);
            let (a, b) = (at(start), at(start + len));
            match rng.below(10) {
                0 => {
                    let id = s.virtual_allocated(NO_KEY, a, b - a, 0x2000, 0, 4, false);
                    live.push((id, a, b, 0));
                }
                1..=3 => {
                    let object = 0x9000 + step;
                    let id = s.resource_made(site(1), object, a, 0, false, b - a, texture(71, 0));
                    live.push((id, a, b, 1));
                    objects.push((object, id));
                }
                4..=5 if !objects.is_empty() => {
                    let (object, id) = objects.swap_remove(rng.below(objects.len() as u64) as usize);
                    s.resource_gone(object);
                    live.retain(|c| c.0 != id);
                }
                6..=8 => {
                    let id = s.next;
                    s.mapped(MapKind::Map, a, b - a, pages, Some(site(2)));
                    live.retain(|c| !(c.3 == 2 && c.1 < b && a < c.2));
                    live.push((id, a, b, 2));
                }
                _ => {
                    // An unmapping: the mappings there go, and nothing comes.
                    s.mapped(MapKind::Map, a, b - a, 0, Some(site(2)));
                    live.retain(|c| !(c.3 == 2 && c.1 < b && a < c.2));
                }
            }
            let ends: Vec<u64> = live.iter().flat_map(|c| [c.1, c.2 - 1, c.2]).collect();
            let random: Vec<u64> = (0..32).map(|_| at(rng.below(SPACE + 8)) + rng.below(PAGE)).collect();
            for x in ends.into_iter().chain(random) {
                if s.lookup(x) != belongs(&live, x) {
                    return Some(format!(
                        "seed {seed} step {step}: {x:#x} belongs to {}, not {}",
                        belongs(&live, x),
                        s.lookup(x)
                    ));
                }
            }
            let (from, to) = (at(rng.below(SPACE)), at(SPACE + 4));
            let mut next = from;
            for (c, d, id) in s.pieces(from, to) {
                if c != next || d <= c || belongs(&live, c) != id || belongs(&live, d - 1) != id {
                    return Some(format!("seed {seed} step {step}: piece {c:#x}..{d:#x} of {id}"));
                }
                next = d;
            }
            if next != to {
                return Some(format!("seed {seed} step {step}: pieces end at {next:#x}, not {to:#x}"));
            }
        }
        None
    }

    #[test]
    fn a_mapping_shows_under_resources_and_over_allocations() {
        for seed in 1..=60 {
            assert_eq!(mapping_model(seed, false), None);
        }
    }

    /// The negative control: with mappings in the one map (the newest chunk showing, as before), a mapping
    /// made after a resource takes what is done to the resource, and the model says so.
    #[test]
    fn a_mapping_that_hides_the_resource_over_it_fails_the_model() {
        let failed = (1..=60).filter(|&seed| mapping_model(seed, true).is_some()).count();
        assert!(failed >= 55, "the broken variant failed only {failed} of 60 seeds");
    }

    /// Without mappings as chunks (the default), every lookup and every piece is the one address map's, as
    /// before mappings had a map of their own: over a seeded run of allocations, resources and mappings.
    #[test]
    fn without_mappings_as_chunks_the_address_map_alone_answers() {
        let at = |page: u64| 0x10_0000_0000 + page * PAGE;
        let mut s = State::new();
        let pages = s.physical_allocated(NO_KEY, 0x4000, 4, 0);
        let mut rng = Rng(0x5eed_0101);
        for step in 0..400usize {
            let start = rng.below(64);
            let (a, b) = (at(start), at(start + 1 + rng.below(8)));
            match rng.below(4) {
                0 => {
                    s.virtual_allocated(NO_KEY, a, b - a, 0x2000, 0, 4, false);
                }
                1 => {
                    s.resource_made((ContextKey(9), [9, 0, 0, 0, 0, 0], 1), step, a, 0, false, b - a, texture(71, 0));
                }
                2 => s.resource_gone(step.saturating_sub(rng.below(8) as usize)),
                _ => s.mapped(MapKind::Map, a, b - a, pages, None),
            }
            assert!(s.shown.painted.is_empty());
            for _ in 0..16 {
                let x = at(rng.below(72)) + rng.below(PAGE);
                assert_eq!(s.lookup(x), s.map.lookup(x).unwrap_or(0), "step {step}");
            }
            assert_eq!(s.pieces(at(0), at(72)), s.map.pieces(at(0), at(72)), "step {step}");
        }
    }
}
