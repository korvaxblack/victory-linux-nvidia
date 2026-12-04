//! The reverse-engineering harness's records (`VICTORY_RE=<dir>`, diagnostics builds): what the title does with
//! its memory and its GPU work, recorded by our own layer while it runs, then classified and reported on the
//! owner's machine. Nothing here places memory or changes a frame; placement comes later, after check mode is clean.
//!
//! This module is the seam every component codes against (`study/re-build-spec.md` §2.1-§2.2): the record types,
//! the entry points and the sink. B, C, D and E only construct [`Record`]s and call [`put`]. The rest is
//! component A's: the file ([`format`]), the writer thread ([`writer`]), the context key ([`context`]), the
//! classifier ([`classify`]), the placement table ([`table`]) and the reports ([`report`]).
//!
//! [`place`] is what comes after the reports: the decision of what a run with `VICTORY_PLACE=<table>` places.
//!
//! No record holds a byte of title memory, a string, or a title pointer other than a chunk's own address. Records
//! are written only under the run's folder, never inside the checkout.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};

pub mod attribution;
pub mod check;
pub mod classify;
pub mod commands;
pub mod context;
pub mod format;
pub mod hazard;
pub mod place;
pub mod report;
pub mod table;
pub mod writer;

/// A hash of a short chain of the title's return offsets at an entry point (§2.4): what identifies "the same
/// allocation" across runs. 0: no title frame was found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextKey(pub u64);

/// A chunk of title memory or a title resource, numbered in the order seen in one run (0: none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkId(pub u32);

/// The entry point a chunk or a reader was seen at (its number is part of the context key).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum Entry {
    VirtualAlloc = 1,
    PhysicalPages = 2,
    Map = 3,
    ScatterMap = 4,
    Alias = 5,
    PageMappingCopy = 6,
    Heap = 7,
    Committed = 8,
    Placed = 9,
    StorageDestination = 10,
    Reader = 11,
}

/// Where in the run a frame was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Load = 0,
    Play = 1,
    Cutscene = 2,
}

/// How a chunk ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EndHow {
    Freed = 0,
    RemappedAway = 1,
    Released = 2,
}

/// What kind of mapping a [`Record::Map`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MapKind {
    Map = 0,
    Scatter = 1,
    Alias = 2,
    PageMappingCopy = 3,
}

/// How a view first uses a chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ViewAs {
    Srv = 0,
    Uav = 1,
    Cbv = 2,
    Vertex = 3,
    Index = 4,
    IndirectArguments = 5,
    RawAddress = 6,
}

/// A host copy made or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CopyEvent {
    Made = 0,
    Dropped = 1,
}

/// Where a host copy lives (the memory ledger's columns).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CopyPlace {
    CpuSide = 1,
    CardCopy = 2,
    BarWindow = 3,
    Staging = 4,
    HostTexture = 5,
    PoolPiece = 6,
    TargetOwnMemory = 7,
    TargetSharedPages = 8,
    Twin = 9,
    UploadScratch = 10,
    ReadBackBuffer = 11,
    Snapshot = 12,
}

/// A storage request's event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StorageEvent {
    Submitted = 0,
    Finished = 1,
}

/// A texture's event, from its slot being due to its being shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TextureEvent {
    Due = 0,
    Detiled = 1,
    Uploaded = 2,
    Shown = 3,
}

/// The causes of a [`Record::StandIn`], in the order of their numbers from 1: what each says of the slot.
pub const STAND_IN_CAUSES: [(&str, &str); 14] = [
    ("queued", "a placed texture's view, written and not looked at by the texture pass since"),
    ("object", "a texture object with no host copy yet (made at its first use)"),
    ("pass_time", "the texture pass stopped before it, out of its time"),
    ("pass_bytes", "the texture pass stopped before it, out of the frame's bytes"),
    ("pass_room", "the texture pass stopped before it, the card having no room"),
    ("pass_memory", "the texture pass stopped before it, memory refusing an upload (the PC's commit reserve, a staging buffer or a pool block not to be had)"),
    ("unmapped", "none of its memory was mapped (not streamed in yet)"),
    ("gone", "its memory went after it was shown"),
    ("card_full", "held back: no room on the card"),
    ("evicted", "its host copy was evicted"),
    ("upload", "its upload had not run yet"),
    ("lists", "lists sent before its texture was made might still run"),
    ("refused", "the host made no view of it"),
    ("stale", "its memory held another texture's view"),
];

/// Why GPU results came back into title memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ReadBackWhy {
    Relay = 0,
    TextureBack = 1,
    Sync = 2,
    /// Not a landing: bytes the layer copied from the card's memory into PC memory for this chunk in this
    /// frame, whatever for (the pieces of a copy in the card's memory that a landing fetched, a texture or
    /// target read back, a compare read through a BAR window). What crossed the link back. A recorder that
    /// counts them writes one for chunk 0 in every frame (the bytes that lie in no chunk, 0 where there are
    /// none), so a session that holds any such record counted them in every frame.
    LinkBack = 3,
}

/// A recorded command's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CommandKind {
    Draw = 0,
    IndirectDraw = 1,
    Dispatch = 2,
    IndirectDispatch = 3,
    Copy = 4,
    Clear = 5,
    Resolve = 6,
}

/// Whose a command, a barrier or a piece of work is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Origin {
    Title = 0,
    Ours = 1,
}

/// How a command touches a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchHow {
    Read = 0,
    Write = 1,
    ReadWrite = 2,
}

/// A barrier's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BarrierKind {
    Transition = 0,
    Uav = 1,
    Aliasing = 2,
    FullWait = 3,
}

/// A queue event's kind (pass cuts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum QueueEventKind {
    Signal = 0,
    Wait = 1,
    Present = 2,
}

/// Work our layer added to the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OwnWorkKind {
    ClampPass = 1,
    SendList = 2,
    Compare = 3,
    PreludeUpload = 4,
    AliasCopy = 5,
    PlaneOrTwinCopy = 6,
    StandIn = 7,
    FullWaitAdded = 8,
    TransitionAdded = 9,
}

/// A group of threads in the processor ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ThreadGroup {
    TitleMainWorkers = 0,
    TitleOther = 1,
    List = 2,
    Submit = 3,
    Wide = 4,
    RelayAndLand = 5,
    HeapSyncAndRecords = 6,
    StorageWorkers = 7,
    Pipelines = 8,
    OtherOurs = 9,
}

/// Per chunk per frame, only for chunks touched: what the title and the card did with it, and what it cost us.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Access {
    pub chunk: ChunkId,
    pub frame: u32,
    pub cpu_written_pages: u32,
    pub cpu_written_bytes: u32,
    pub gpu_read_asked_bytes: u64,
    pub gpu_read_copied_bytes: u32,
    pub sent_bytes: u32,
    pub shader_write_declared_bytes: u64,
    /// Of copies in the card's memory: the span a relay landing handed back (the ranges the flights declared,
    /// each byte once). The card compares that span and only the pieces it flags are fetched over the link:
    /// this is NOT what crossed the link, which no field counts.
    pub fetched_bytes: u32,
    /// Of copies in PC memory: the declared span a relay landing looked through, or (a landing in step with
    /// the submission) the bytes that differed and were put into title memory.
    pub landed_bytes: u32,
    pub storage_written_bytes: u32,
    pub askings: u16,
    pub guard_blocks: u16,
    pub asking_ns: u32,
    pub guarding_ns: u32,
    pub refresh_copy_ns: u32,
    pub send_ns: u32,
    pub snapshot_compare_ns: u32,
    pub fetch_land_ns: u32,
}

/// One record of a run (§2.2). The numbers in each variant's doc are the record types on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    /// 1: a frame ended.
    Frame { frame: u32, time_us: u64, draws: u32, submissions: u16, phase: Phase, dropped: u32 },
    /// 2: a chunk began. `flags`: the console's bits as passed; `parent`: the chunk it lies in (0: none);
    /// `protection`: the page protection the title asked for (its write-combined bit among them; 0: the entry
    /// point takes none).
    Chunk {
        id: ChunkId,
        frame: u32,
        key: ContextKey,
        entry: Entry,
        kind: u32,
        flags: u64,
        address: u64,
        size: u64,
        parent: ChunkId,
        chain_len: u8,
        chain: [u32; 6],
        protection: u32,
    },
    /// 3: a chunk ended.
    ChunkEnd { id: ChunkId, frame: u32, how: EndHow },
    /// 4: pages mapped into a chunk (`count`: calls merged this frame; `source`: a page-mapping copy's source).
    Map { chunk: ChunkId, frame: u32, kind: MapKind, address: u64, length: u64, source: ChunkId, count: u32 },
    /// 5: a resource's description.
    ResourceDesc {
        chunk: ChunkId,
        dimension: u8,
        format: u16,
        flags: u32,
        width: u32,
        height: u32,
        depth: u16,
        levels: u8,
        heap_type: u8,
        initial_state: u32,
    },
    /// 6: a chunk's first use by a view of this kind.
    View { chunk: ChunkId, frame: u32, view: ViewAs },
    /// 7: a host copy made or dropped (`chunk` 0 for host-only objects). `title_bytes`: what the same content
    /// takes in the title's layout (they differ for stand-in formats).
    HostCopy {
        chunk: ChunkId,
        frame: u32,
        event: CopyEvent,
        place: CopyPlace,
        bytes: u64,
        title_format: u16,
        host_format: u16,
        title_bytes: u64,
    },
    /// 10: per chunk per frame.
    Access(Access),
    /// 11: the read watch saw the title touch a watched chunk (`site`: the faulting instruction's image offset).
    ReadFault { chunk: ChunkId, frame: u32, time_us: u64, site: u32, reader: ContextKey, offset: u32, write: bool },
    /// 12: from the `perf mem` join (a side file).
    AccessSample { site: u32, key: ContextKey, loads: u32, stores: u32 },
    /// 13: a storage request.
    Storage {
        request: u32,
        frame: u32,
        time_us: u64,
        event: StorageEvent,
        chunk: ChunkId,
        offset: u64,
        bytes: u32,
        packed_bytes: u32,
        codec: u8,
    },
    /// 14: a texture's life.
    Texture { chunk: ChunkId, frame: u32, time_us: u64, event: TextureEvent, bytes: u32 },
    /// 15: GPU results landed back in title memory, per chunk and frame. `bytes`: for `why` relay, the span
    /// the flights declared (compared, not fetched: see [`Access::fetched_bytes`]); for sync, the bytes that
    /// differed and were written. `pieces`: the ranges landed. For `why` link back the record is not a landing
    /// but a count ([`ReadBackWhy::LinkBack`]): `bytes` crossed the link, in `pieces` copies.
    ReadBack { chunk: ChunkId, frame: u32, time_us: u64, bytes: u32, pieces: u16, why: ReadBackWhy },
    /// 16: the read watch could not confirm who reads `key`'s memory: code outside the title's image (our own
    /// layer, the system) touched `chunk`, so the chunk was given back unwatched (`VICTORY_RE_READ_FORCE=1`
    /// watches it all the same). `why`: 1, a touch from outside the title's image.
    ReadUnconfirmed { chunk: ChunkId, key: ContextKey, frame: u32, why: u8 },
    /// 17: a slot of a view heap stopped showing the grey stand-in the layer puts where a texture's own view
    /// cannot be shown yet. `cause`: why it had shown it, as it stood at the end ([`STAND_IN_CAUSES`], counted
    /// from 1; a number past the names is a cause of a later recorder). `shown_ms`: for how long. A recorder
    /// from before writes none; a reader from before skips the type by its length.
    StandIn { frame: u32, time_us: u64, cause: u8, shown_ms: u32 },
    /// 20: a pass (§2.5).
    Pass { frame: u32, index: u16, queue: u8, name: u64, first_command: u32, commands: u16, targets: u64 },
    /// 21: a command.
    Command { frame: u32, index: u32, list: u16, kind: CommandKind, program: u64, origin: Origin },
    /// 22: what a command touches (`resource`: a chunk id, or a host-only id with the top bit set).
    Touch { command: u32, resource: u32, subresource: u16, how: TouchHow, first: u32, length: u32 },
    /// 23: a barrier before a command.
    Barrier {
        frame: u32,
        before_command: u32,
        list: u16,
        origin: Origin,
        kind: BarrierKind,
        resource: u32,
        subresource: u16,
        from: u32,
        to: u32,
    },
    /// 24: an indirect execution's arguments and who produced them (`producer` u32::MAX: unknown;
    /// `clamp_changed` u32::MAX: not known at record time).
    IndirectArgs {
        command: u32,
        resource: u32,
        first: u32,
        length: u32,
        producer: u32,
        producer_program: u64,
        producer_hosted: bool,
        clamp_changed: u32,
    },
    /// 25: a queue event.
    QueueEvent { frame: u32, queue: u8, kind: QueueEventKind, value: u64 },
    /// 26: a command's card time (runs with `VICTORY_GPU_TIMING=1` only).
    CommandTime { frame: u32, command: u32, nanos: u32 },
    /// 27: work our layer added (`nanos` u32::MAX: not timed).
    OwnWork { frame: u32, kind: OwnWorkKind, count: u16, bytes: u32, nanos: u32 },
    /// 28: a thread group's processor time and run-queue wait over a span (a side file from the sampler).
    Thread { first_frame: u32, last_frame: u32, group: ThreadGroup, cpu_ns: u64, wait_ns: u64 },
    /// 30: check mode found an access its table did not predict.
    Contradiction { chunk: ChunkId, key: ContextKey, class: u8, rule: u8, frame: u32, detail: u32 },
}

impl Record {
    /// The record's type on disk (§2.2).
    pub fn type_id(&self) -> u8 {
        match self {
            Record::Frame { .. } => 1,
            Record::Chunk { .. } => 2,
            Record::ChunkEnd { .. } => 3,
            Record::Map { .. } => 4,
            Record::ResourceDesc { .. } => 5,
            Record::View { .. } => 6,
            Record::HostCopy { .. } => 7,
            Record::Access(_) => 10,
            Record::ReadFault { .. } => 11,
            Record::AccessSample { .. } => 12,
            Record::Storage { .. } => 13,
            Record::Texture { .. } => 14,
            Record::ReadBack { .. } => 15,
            Record::ReadUnconfirmed { .. } => 16,
            Record::StandIn { .. } => 17,
            Record::Pass { .. } => 20,
            Record::Command { .. } => 21,
            Record::Touch { .. } => 22,
            Record::Barrier { .. } => 23,
            Record::IndirectArgs { .. } => 24,
            Record::QueueEvent { .. } => 25,
            Record::CommandTime { .. } => 26,
            Record::OwnWork { .. } => 27,
            Record::Thread { .. } => 28,
            Record::Contradiction { .. } => 30,
        }
    }
}

/// What a component subscribes with to see every record put (check mode, E).
pub trait Sink: Send + Sync {
    fn on(&self, record: &Record);
}

/// Whether a run records (`VICTORY_RE` set and the writer started). The only thing an off run executes at a hook:
/// one relaxed load.
static RECORDING: AtomicBool = AtomicBool::new(false);
/// The title's image, for the context key and the file header.
static IMAGE_BASE: AtomicU64 = AtomicU64::new(0);
static IMAGE_SIZE: AtomicU32 = AtomicU32::new(0);
/// The run's writer, once started.
static WRITER: OnceLock<writer::Writer> = OnceLock::new();
/// Held while [`start`] runs: one start at a time, so a start that would be refused is refused before it makes a
/// file or a thread.
static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// The sinks, and how many there are (so a put with none takes no lock).
static SINKS: RwLock<Vec<&'static dyn Sink>> = RwLock::new(Vec::new());
static SINK_COUNT: AtomicU32 = AtomicU32::new(0);
/// The frame being recorded (the number the next Frame record carries), and what it will say of itself.
static FRAME: AtomicU32 = AtomicU32::new(0);
static FRAME_DRAWS: AtomicU32 = AtomicU32::new(0);
static FRAME_SUBMISSIONS: AtomicU32 = AtomicU32::new(0);
static FRAME_PHASE: AtomicU32 = AtomicU32::new(Phase::Load as u32);
/// What the launcher knows for the header: the title's build, the console profile, the header's flags.
static BUILD: Mutex<([u8; 16], u8, u8)> = Mutex::new(([0; 16], 0, 0));

/// Whether this run records.
#[inline]
pub fn recording() -> bool {
    RECORDING.load(Relaxed)
}

/// The title's image base and size, set once by the launcher before the title runs. With `VICTORY_RE=<dir>` set
/// this is also where the run's writer starts ([`start_from_env`]): the first moment the header's image is known.
pub fn set_image(base: u64, size: u32) {
    IMAGE_BASE.store(base, Relaxed);
    IMAGE_SIZE.store(size, Relaxed);
    start_from_env();
}

/// The title's image base and size (0, 0 before [`set_image`]).
pub fn image() -> (u64, u32) {
    (IMAGE_BASE.load(Relaxed), IMAGE_SIZE.load(Relaxed))
}

/// What the launcher knows for the file's header: the first 16 bytes of the BLAKE3 hash of the title's
/// executable, the console profile ([`format::PROFILE_SERIES_X`] or `_S`), and whether this is a diagnostics
/// build. Read when the writer first writes, so a call just after [`set_image`] is still in the header.
pub fn set_build(build: [u8; 16], profile: u8, diagnostics: bool) {
    let flags = if diagnostics { format::FLAG_DIAGNOSTICS } else { 0 };
    *BUILD.lock().unwrap_or_else(|e| e.into_inner()) = (build, profile, flags);
}

/// What the writer thread calls once with its name (`victory-re`) as it starts or, if set later, at its next
/// turn: how the launcher keeps it off the frame's cores (`victory_gpu::keep_off_the_frames_cores`).
pub fn on_writer_thread(hook: fn(&str)) {
    writer::set_thread_hook(hook);
}

/// Starts the run's writer if `VICTORY_RE=<dir>` is set and it has not started: the file it writes, or `None`
/// (unset, already started, or refused; a refusal is said on standard error and the run does not record).
pub fn start_from_env() -> Option<PathBuf> {
    let dir = std::env::var_os("VICTORY_RE").filter(|d| !d.is_empty())?;
    if WRITER.get().is_some() {
        return None;
    }
    match start(Path::new(&dir)) {
        Ok(path) => {
            eprintln!("victory-re: recording to {}", path.display());
            Some(path)
        }
        Err(e) => {
            eprintln!("victory-re: VICTORY_RE is set but nothing is recorded: {e}");
            None
        }
    }
}

/// Starts the run's writer on a new `re-<stamp>.vre` in `dir`, and turns [`recording`] on. It refuses a folder
/// inside a directory that holds `.victory-root` (the source tree), and a second start.
pub fn start(dir: &Path) -> std::io::Result<PathBuf> {
    // Refused before anything is made: a second writer's thread, though finished at once, ran a turn and called
    // the launcher's thread hook (Windows CI, 2026-12-04: the hook twice, when the two starts fell in different
    // seconds and so their files' names differed).
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if WRITER.get().is_some() {
        return Err(std::io::Error::other("the run's writer has already started"));
    }
    let start_us =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
    let (file, path) = writer::create(dir, start_us)?;
    let header = move || {
        let (build, profile, flags) = *BUILD.lock().unwrap_or_else(|e| e.into_inner());
        let (image_base, image_size) = image();
        let wine = if context::under_wine() { format::FLAG_WINE } else { 0 };
        format::Header {
            version: format::FORMAT_VERSION,
            build,
            image_base,
            image_size,
            profile,
            flags: flags | wine,
            start_us,
        }
    };
    let started = writer::Writer::start(file, header, writer::QUEUE_RECORDS)?;
    if let Err(second) = WRITER.set(started) {
        let _ = second.finish();
        let _ = std::fs::remove_file(&path);
        return Err(std::io::Error::other("the run's writer has already started"));
    }
    RECORDING.store(true, Relaxed);
    Ok(path)
}

/// Writes what is queued and ends the run's writer (at exit; without it at most the last second is lost, and
/// the reader reads a file cut short up to its last whole record). [`recording`] is off afterwards.
pub fn finish() -> std::io::Result<()> {
    RECORDING.store(false, Relaxed);
    WRITER.get().map_or(Ok(()), writer::Writer::finish)
}

/// The context key of the current call at `entry` (§2.4), its chain of title offsets, innermost first, and the
/// chain's length. `skip`: frames of ours between the entry point and this call (0 when the entry point itself
/// calls). Off Windows nothing is captured: key 0, no chain.
#[inline(never)]
pub fn context_key(entry: Entry, skip: u32) -> (ContextKey, [u32; 6], u8) {
    context::capture(entry, skip + 1)
}

/// Hands `record` to every sink, then to the writer thread; never blocks (a full queue drops it and counts).
pub fn put(record: &Record) {
    if SINK_COUNT.load(Relaxed) != 0 {
        for sink in SINKS.read().unwrap_or_else(|e| e.into_inner()).iter() {
            sink.on(record);
        }
    }
    if recording() && let Some(writer) = WRITER.get() {
        writer.push(record);
    }
}

/// Hands `record` to the writer thread only, past the sinks: what a sink itself records of what it was shown
/// (check mode's contradictions), so that no sink is entered from inside a sink.
pub fn put_quiet(record: &Record) {
    if recording() && let Some(writer) = WRITER.get() {
        writer.push(record);
    }
}

/// The title's build as the launcher gave it ([`set_build`]): the first 16 bytes of the BLAKE3 hash of its
/// executable (zeros before).
pub fn build() -> [u8; 16] {
    BUILD.lock().unwrap_or_else(|e| e.into_inner()).0
}

/// The number of the frame being recorded: what a record made now carries as its `frame`. It starts at 0 and
/// rises by one at each [`frame`].
#[inline]
pub fn current_frame() -> u32 {
    FRAME.load(Relaxed)
}

/// What the next Frame record says of the frame that is ending: its draws, its submissions, and where in the
/// run it was. Called by the present path before [`frame`]; without it a Frame record says 0, 0 and the last
/// phase given (Load at first).
pub fn frame_stats(draws: u32, submissions: u16, phase: Phase) {
    FRAME_DRAWS.store(draws, Relaxed);
    FRAME_SUBMISSIONS.store(u32::from(submissions), Relaxed);
    FRAME_PHASE.store(phase as u32, Relaxed);
}

/// A frame boundary, from the present path: the frame that ends gets its Frame record (with the records
/// dropped since the last), and the next begins. `now`: the time in microseconds, on the clock the caller's
/// other records use for their `time_us`.
pub fn frame(now: u64) {
    let frame = FRAME.fetch_add(1, Relaxed);
    let draws = FRAME_DRAWS.swap(0, Relaxed);
    let submissions = FRAME_SUBMISSIONS.swap(0, Relaxed) as u16;
    let phase = Phase::from_raw(FRAME_PHASE.load(Relaxed) as u8).unwrap_or(Phase::Load);
    if SINK_COUNT.load(Relaxed) != 0 {
        let record = Record::Frame { frame, time_us: now, draws, submissions, phase, dropped: 0 };
        for sink in SINKS.read().unwrap_or_else(|e| e.into_inner()).iter() {
            sink.on(&record);
        }
    }
    if recording() && let Some(writer) = WRITER.get() {
        writer.push_frame(frame, now, draws, submissions, phase);
    }
}

/// Adds `sink` to those called for every record put (and for every Frame record), whether or not the run
/// records to a file.
pub fn subscribe(sink: &'static dyn Sink) {
    let mut sinks = SINKS.write().unwrap_or_else(|e| e.into_inner());
    sinks.push(sink);
    SINK_COUNT.store(sinks.len() as u32, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off by default: nothing set means no recording, and the seam's calls do nothing.
    #[test]
    fn a_run_without_the_switch_does_not_record() {
        assert!(!recording());
        put(&Record::Frame { frame: 1, time_us: 0, draws: 0, submissions: 0, phase: Phase::Play, dropped: 0 });
        assert!(!recording());
    }

    /// The on-disk type numbers are the spec's (§2.2), one each.
    #[test]
    fn each_record_has_its_type_number() {
        let c = ChunkId(1);
        let k = ContextKey(2);
        let ids = [
            Record::Frame { frame: 0, time_us: 0, draws: 0, submissions: 0, phase: Phase::Load, dropped: 0 }.type_id(),
            Record::ChunkEnd { id: c, frame: 0, how: EndHow::Freed }.type_id(),
            Record::View { chunk: c, frame: 0, view: ViewAs::Srv }.type_id(),
            Record::Access(Access::default()).type_id(),
            Record::AccessSample { site: 0, key: k, loads: 0, stores: 0 }.type_id(),
            Record::QueueEvent { frame: 0, queue: 0, kind: QueueEventKind::Present, value: 0 }.type_id(),
            Record::Contradiction { chunk: c, key: k, class: 0, rule: 0, frame: 0, detail: 0 }.type_id(),
        ];
        assert_eq!(ids, [1, 3, 6, 10, 12, 25, 30]);
    }
}
