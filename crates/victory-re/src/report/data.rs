//! What a report is built from (sessions, side files, the optional table, framelog, profile and roles), and the
//! per-area figures every section shares: the classifier's verdicts and the memory held at the reference frame.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::attribution::Part;
use crate::classify::{Class, Evidence, Rules, Verdict, Verdicts, classify, evidence_in};
use crate::format::File;
use crate::table::Table;
use crate::{ContextKey, CopyEvent, CopyPlace, Entry, Phase, Record};

/// A frame with fewer draws than this is not in the world (a loading screen, a menu, the title screen): the
/// threshold `scripts/bench/frames.py` compares runs with (`AB_WORLD_DRAWS`).
pub const WORLD_DRAWS: u32 = 1000;

/// One recorded session.
#[derive(Clone, Debug, Default)]
pub struct Session {
    /// The record file's name.
    pub name: String,
    pub file: File,
    /// The spot and scene labels of the session's `session.toml`, where it has one.
    pub spot: String,
    pub scene: String,
}

impl Session {
    /// Where in the run a frame was. The layer has no signal of loading or cutscenes and records every frame
    /// as play, so a frame recorded as play is read off what the records do say: under [`WORLD_DRAWS`] draws it
    /// is load; an in-world frame of a session whose `session.toml` scene is `cutscene` is cutscene. A phase a
    /// producer did record (anything but play) is kept.
    pub fn phase(&self, recorded: Phase, draws: u32) -> Phase {
        if recorded != Phase::Play {
            recorded
        } else if draws < WORLD_DRAWS {
            Phase::Load
        } else if self.scene.trim().eq_ignore_ascii_case("cutscene") {
            Phase::Cutscene
        } else {
            Phase::Play
        }
    }
}

/// A framelog (`play.sh`'s CSV, a row for every window of the frame meter, about a second): each column's mean
/// and largest value over its rows, and its per-frame mean. The log's columns are per frame over their window
/// (`victory_gpu::framelog`), so a mean a frame weighs each window by its `frames`, and is over the in-world
/// windows where the log says which they are (its `draws` column, [`WORLD_DRAWS`] a frame or more).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Framelog {
    pub rows: usize,
    pub columns: BTreeMap<String, (f64, f64)>,
    /// The rows a per-frame mean is over, and whether they are the in-world ones (else: every row, for want of
    /// a `draws` column or of a row in the world).
    pub frame_rows: usize,
    pub in_world: bool,
    /// Each column's mean over those rows, weighted by their frames (by 1 without a `frames` column).
    pub a_frame: BTreeMap<String, f64>,
}

impl Framelog {
    /// Reads a framelog's text: a header line naming the columns, then rows of numbers. Fields that are not
    /// numbers are passed over.
    pub fn parse(text: &str) -> Framelog {
        let mut lines = text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
        let names: Vec<&str> = lines
            .next()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .collect();
        let mut sums: Vec<(f64, f64, usize)> = vec![(0.0, f64::MIN, 0); names.len()];
        let mut table: Vec<Vec<Option<f64>>> = Vec::new();
        for line in lines {
            let mut row = vec![None; names.len()];
            for ((field, sum), value) in line.split(',').zip(&mut sums).zip(&mut row) {
                if let Ok(v) = field.trim().parse::<f64>() {
                    *sum = (sum.0 + v, sum.1.max(v), sum.2 + 1);
                    *value = Some(v);
                }
            }
            table.push(row);
        }
        let columns = names
            .iter()
            .zip(sums)
            .filter(|(_, s)| s.2 > 0)
            .map(|(name, s)| ((*name).to_owned(), (s.0 / s.2 as f64, s.1)))
            .collect();
        let at = |column: &str| names.iter().position(|n| *n == column);
        let (draws, frames) = (at("draws"), at("frames"));
        let world = |row: &Vec<Option<f64>>| {
            draws
                .and_then(|d| row[d])
                .is_some_and(|d| d >= f64::from(WORLD_DRAWS))
        };
        let in_world = table.iter().any(world);
        let over: Vec<&Vec<Option<f64>>> = table
            .iter()
            .filter(|row| !in_world || world(row))
            .collect();
        let weight = |row: &Vec<Option<f64>>| match frames {
            Some(f) => row[f].unwrap_or(0.0).max(0.0),
            None => 1.0,
        };
        let mut a_frame = BTreeMap::new();
        for (i, name) in names.iter().enumerate() {
            let (mut sum, mut weights) = (0.0, 0.0);
            for row in &over {
                if let Some(v) = row[i] {
                    sum += v * weight(row);
                    weights += weight(row);
                }
            }
            if weights > 0.0 {
                a_frame.insert((*name).to_owned(), sum / weights);
            }
        }
        Framelog {
            rows: table.len(),
            columns,
            frame_rows: over.len(),
            in_world,
            a_frame,
        }
    }

    /// A per-frame column's mean a frame (see the type's doc).
    pub fn a_frame(&self, column: &str) -> Option<f64> {
        self.a_frame.get(column).copied()
    }

    /// The rows [`Framelog::a_frame`] is over, in words.
    pub fn frame_rows_words(&self) -> String {
        if self.in_world {
            format!(
                "its {} in-world windows ({WORLD_DRAWS} draws a frame or more; of {} rows), each weighed by its frames",
                self.frame_rows, self.rows
            )
        } else {
            format!(
                "all its {} windows (the log does not say which are in the world), each weighed by its frames",
                self.rows
            )
        }
    }

    /// A column's mean over the rows that hold a number in it.
    pub fn mean(&self, column: &str) -> Option<f64> {
        self.columns.get(column).map(|c| c.0)
    }

    /// A column's largest value.
    pub fn max(&self, column: &str) -> Option<f64> {
        self.columns.get(column).map(|c| c.1)
    }
}

/// The sampling profiler's output (`VICTORY_PROFILE`): threads, and counted stacks of `module+offset` frames,
/// innermost first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    /// Thread id, processor milliseconds, samples.
    pub threads: Vec<(u64, u64, u64)>,
    /// Thread id, count, frames.
    pub stacks: Vec<(u64, u64, Vec<String>)>,
}

impl Profile {
    /// Reads the profiler's text: `thread <id> <start> <cpu ms> <samples> <name>` and
    /// `stack <thread> <phase> <count> <frame>;<frame>;...` lines; others are passed over.
    pub fn parse(text: &str) -> Profile {
        let mut profile = Profile::default();
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["thread", id, _start, cpu, samples, ..] => {
                    if let (Ok(id), Ok(cpu), Ok(samples)) =
                        (id.parse(), cpu.parse(), samples.parse())
                    {
                        profile.threads.push((id, cpu, samples));
                    }
                }
                ["stack", id, _phase, count, frames] => {
                    if let (Ok(id), Ok(count)) = (id.parse(), count.parse()) {
                        let frames = frames
                            .split(';')
                            .filter(|f| !f.is_empty())
                            .map(str::to_owned)
                            .collect();
                        profile.stacks.push((id, count, frames));
                    }
                }
                _ => {}
            }
        }
        profile
    }
}

/// The hazard interpreter's verdicts (component D's `victory_re::hazard`), in the shape the reports show them.
/// The command line fills it from the interpreter; without it the sections that need it say so.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hazards {
    /// The recorded frames the interpreter judged.
    pub frames: u32,
    /// Recorded frames it could not judge: they hold commands but no Touch record (a run's own records do
    /// not say what draws touch; a capture's do, `victory replay --prune-check`).
    pub unjudged: u32,
    pub passes: Vec<PassVerdicts>,
    pub overlap: Vec<OverlapRun>,
    pub dead: Vec<DeadWork>,
}

/// One pass's barriers and waits, judged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PassVerdicts {
    pub pass: u64,
    pub title_needed: u32,
    pub title_redundant: u32,
    pub ours_needed: u32,
    pub ours_redundant: u32,
    /// The hazard that makes one of them needed (a pair of commands), in words.
    pub example: String,
}

/// A run of dispatches that touches nothing the draws around it touch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlapRun {
    pub pass: u64,
    pub first_command: u32,
    pub dispatches: u32,
}

/// A command whose every written range is never read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeadWork {
    pub pass: u64,
    pub command: u32,
    pub program: u64,
    pub why: String,
}

/// A resource dimension, in words (the title's numbers: 1 a buffer, 2 to 4 textures).
pub fn dimension_name(dimension: u8) -> String {
    match dimension {
        1 => "buffer".into(),
        2 => "1D texture".into(),
        3 => "2D texture".into(),
        4 => "3D texture".into(),
        other => format!("dimension {other}"),
    }
}

/// What a key made from what an area is stands for, in the few words that go beside the key.
pub fn part_words(part: &Part) -> String {
    match *part {
        Part::Described { dimension, format, flags, .. } => format!(
            "the layer's, for a placed view: {}, format {format}, flags {flags:#x}",
            dimension_name(dimension)
        ),
        Part::Shaped { kind, flags, protection, .. } => {
            let console = if flags == 0 { String::new() } else { format!(", flags {flags:#x}") };
            format!("asked as type {kind:#x}{console}, protection {protection:#x}")
        }
        Part::Mapped { .. } => "a mapping without a title frame".into(),
    }
}

/// Everything `victory re report` is given.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub sessions: Vec<Session>,
    /// Records of side files (access samples, thread rows).
    pub side: Vec<Record>,
    /// The placement table a check-mode session ran with.
    pub table: Option<Table>,
    /// The console profile to budget against; `None`: the first session's header says.
    pub console: Option<u8>,
    /// The card's memory in bytes, where given (`--card-gb`): what a step may not grow card memory past.
    /// `None`: the framelog's `vram_budget_mb`, else the larger nominal card (`ledger::card_size`).
    pub card: Option<u64>,
    pub framelog: Option<Framelog>,
    pub profile: Option<Profile>,
    /// Our own role words by key (a local `roles.tsv`).
    pub roles: BTreeMap<u64, String>,
    pub hazards: Option<Hazards>,
}

/// `roles.tsv`: a key (16 hex characters), a tab, our word for the area.
pub fn parse_roles(text: &str) -> BTreeMap<u64, String> {
    text.lines()
        .filter_map(|line| {
            let (key, role) = line.split_once('\t')?;
            Some((
                u64::from_str_radix(key.trim(), 16).ok()?,
                role.trim().to_owned(),
            ))
        })
        .collect()
}

/// Whether a host copy of this kind is card memory (the others are PC memory).
pub fn on_card(place: CopyPlace) -> bool {
    match place {
        CopyPlace::CpuSide
        | CopyPlace::Staging
        | CopyPlace::UploadScratch
        | CopyPlace::ReadBackBuffer
        | CopyPlace::Snapshot => false,
        CopyPlace::CardCopy
        | CopyPlace::BarWindow
        | CopyPlace::HostTexture
        | CopyPlace::PoolPiece
        | CopyPlace::TargetOwnMemory
        | CopyPlace::TargetSharedPages
        | CopyPlace::Twin => true,
    }
}

/// The places, in the order of their numbers.
pub const PLACES: [CopyPlace; 12] = [
    CopyPlace::CpuSide,
    CopyPlace::CardCopy,
    CopyPlace::BarWindow,
    CopyPlace::Staging,
    CopyPlace::HostTexture,
    CopyPlace::PoolPiece,
    CopyPlace::TargetOwnMemory,
    CopyPlace::TargetSharedPages,
    CopyPlace::Twin,
    CopyPlace::UploadScratch,
    CopyPlace::ReadBackBuffer,
    CopyPlace::Snapshot,
];

/// The commit bit of an allocation's kind, as the title passes it (a virtual allocation without it reserves
/// address space and holds no memory).
pub const MEM_COMMIT: u32 = 0x1000;

/// One chunk of one session.
#[derive(Clone, Copy, Debug)]
pub struct ChunkInfo {
    pub key: ContextKey,
    pub entry: Entry,
    /// The console's kind: for a virtual allocation, the allocation type the title asked for.
    pub kind: u32,
    pub frame: u32,
    /// The length of its address range (or, for physical pages, of the pages).
    pub size: u64,
    /// Whether the title maps pages into it, or into a chunk inside it (a Map record names one of them): its
    /// range shows pages that are another chunk's.
    pub mapped: bool,
    /// The bytes it holds itself, once ([`own_bytes`]): `size` or nothing.
    pub own: u64,
    pub parent: u32,
    /// The frame it ended in.
    pub end: Option<u32>,
    pub chain: [u32; 6],
    pub chain_len: u8,
    /// The page protection the title asked for (0: the entry point takes none).
    pub protection: u32,
}

/// The write-combined bit of a page protection, as the title passes it.
pub const WRITE_COMBINED: u32 = 0x400;

/// The bytes chunk `id` holds itself: memory that is this chunk's and no other's, counted once.
///
/// - Physical pages hold their size: they are the memory the title maps into ranges.
/// - A virtual allocation holds its size if the title asked for it committed ([`MEM_COMMIT`]) and maps no
///   pages into it. Without the commit bit it is reserved address space. With pages mapped into it (or into a
///   chunk inside it) its range shows those pages: the bytes are the pages' own chunk's, and counting the
///   range too would count them twice, or count address space no memory stands behind.
/// - A heap, a committed or a placed resource that lies in no other chunk, and that no pages are mapped into,
///   holds its size.
/// - A mapping that is a chunk of its own (a view) holds nothing: its bytes are its source's.
///
/// And only where no chunk around it holds the same bytes already: every chunk it lies in must be a plain
/// reservation (a virtual allocation without the commit bit that no pages are mapped into). So a commit inside
/// a reservation counts, the same range committed again does not, and a heap or a resource in committed
/// memory or in a range of mapped pages does not.
///
/// These are bytes the title committed or allocated. Whether it touched them is in no record.
fn own_bytes(chunks: &HashMap<u32, ChunkInfo>, id: u32) -> u64 {
    let Some(chunk) = chunks.get(&id) else {
        return 0;
    };
    let reservation = |c: &ChunkInfo| {
        c.entry == Entry::VirtualAlloc && c.kind & MEM_COMMIT == 0 && !c.mapped
    };
    let holds = match chunk.entry {
        Entry::PhysicalPages => true,
        Entry::VirtualAlloc => chunk.kind & MEM_COMMIT != 0 && !chunk.mapped,
        Entry::Heap | Entry::Committed | Entry::Placed => !chunk.mapped,
        Entry::Map
        | Entry::ScatterMap
        | Entry::Alias
        | Entry::PageMappingCopy
        | Entry::StorageDestination
        | Entry::Reader => false,
    };
    if !holds {
        return 0;
    }
    let mut parent = chunk.parent;
    // (A chain of parents is as long as chunks nest; the bound only guards a record set that loops.)
    for _ in 0..64 {
        if parent == 0 {
            return chunk.size;
        }
        match chunks.get(&parent) {
            Some(around) if reservation(around) => parent = around.parent,
            // In a chunk that holds the bytes, in a range of mapped pages, or in a chunk no record describes.
            _ => return 0,
        }
    }
    0
}

/// A session's chunks by id.
pub fn chunks_of(records: &[Record], reading: Reading) -> HashMap<u32, ChunkInfo> {
    let mut chunks = HashMap::new();
    for record in records {
        match *record {
            Record::Chunk {
                id,
                frame,
                key,
                entry,
                kind,
                size,
                parent,
                chain,
                chain_len,
                protection,
                ..
            } => {
                chunks.entry(id.0).or_insert(ChunkInfo {
                    key,
                    entry,
                    kind,
                    frame,
                    size,
                    mapped: false,
                    own: 0,
                    parent: parent.0,
                    end: None,
                    chain,
                    chain_len,
                    protection,
                });
            }
            Record::ChunkEnd { id, frame, .. } => {
                if let Some(chunk) = chunks.get_mut(&id.0) {
                    chunk.end.get_or_insert(frame);
                }
            }
            _ => {}
        }
    }
    // Pages mapped (or unmapped: only a range of mapped pages is asked to) into a chunk make it, and every
    // chunk it lies in, a range that shows pages.
    for record in records {
        if let Record::Map { chunk, .. } = *record {
            let mut id = chunk.0;
            for _ in 0..64 {
                match chunks.get_mut(&id) {
                    Some(c) if !c.mapped => {
                        c.mapped = true;
                        id = c.parent;
                    }
                    _ => break,
                }
            }
        }
    }
    let ids: Vec<u32> = chunks.keys().copied().collect();
    for id in ids {
        let own = if reading.address_space {
            chunks.get(&id).map_or(0, |c| if c.parent == 0 { c.size } else { 0 })
        } else {
            own_bytes(&chunks, id)
        };
        if let Some(chunk) = chunks.get_mut(&id) {
            chunk.own = own;
        }
    }
    chunks
}

/// What one area holds at the reference frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// The lengths of its live instances' ranges, summed: address space. Instances can overlap, lie in other
    /// chunks or show pages that are another chunk's, so this is not memory.
    pub span: u64,
    /// The bytes its live instances hold themselves ([`own_bytes`]): what the totals count.
    pub own: u64,
    /// Host copies by place (index: the place's number).
    pub place: [u64; 13],
    /// Bytes by which host copies in a wider host format exceed the same content in the title's layout.
    pub expanded: u64,
}

impl Held {
    pub fn pc_copies(&self) -> u64 {
        PLACES
            .iter()
            .filter(|p| !on_card(**p))
            .map(|p| self.place[*p as usize])
            .sum()
    }
    pub fn card(&self) -> u64 {
        PLACES
            .iter()
            .filter(|p| on_card(**p))
            .map(|p| self.place[*p as usize])
            .sum()
    }
}

/// An area: a context key (`None`: host objects that belong to no title chunk).
pub type AreaKey = Option<ContextKey>;

/// The memory held at the reference frame of the reference session.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// The index of the session it is taken from, and the frame.
    pub session: usize,
    pub frame: u32,
    pub held: BTreeMap<AreaKey, Held>,
}

/// The frame at whose end a session holds the most bytes (the bytes its chunks hold themselves, and host
/// copies), and how many.
fn peak(records: &[Record], chunks: &HashMap<u32, ChunkInfo>) -> (u32, i128) {
    let mut events: Vec<(u32, i128)> = Vec::new();
    for chunk in chunks.values().filter(|c| c.own > 0) {
        events.push((chunk.frame, i128::from(chunk.own)));
        if let Some(end) = chunk.end {
            events.push((end, -i128::from(chunk.own)));
        }
    }
    for record in records {
        if let Record::HostCopy {
            frame,
            event,
            bytes,
            ..
        } = *record
        {
            events.push((
                frame,
                if event == CopyEvent::Made {
                    i128::from(bytes)
                } else {
                    -i128::from(bytes)
                },
            ));
        }
    }
    events.sort_by_key(|e| e.0);
    let (mut best, mut sum) = ((0, 0), 0i128);
    let mut i = 0;
    while i < events.len() {
        let frame = events[i].0;
        while i < events.len() && events[i].0 == frame {
            sum += events[i].1;
            i += 1;
        }
        if sum > best.1 {
            best = (frame, sum);
        }
    }
    best
}

/// What each area holds at the end of `frame` of a session.
fn held_at(
    records: &[Record],
    chunks: &HashMap<u32, ChunkInfo>,
    frame: u32,
) -> BTreeMap<AreaKey, Held> {
    let mut held: BTreeMap<AreaKey, Held> = BTreeMap::new();
    for chunk in chunks.values() {
        if chunk.frame <= frame && chunk.end.is_none_or(|end| end > frame) {
            let h = held.entry(Some(chunk.key)).or_default();
            h.span += chunk.size;
            h.own += chunk.own;
        }
    }
    // Made minus dropped, by area and place; what is dropped more than made counts as nothing.
    let mut copies: BTreeMap<(AreaKey, u8), (i128, i128)> = BTreeMap::new();
    for record in records {
        if let Record::HostCopy {
            chunk,
            frame: at,
            event,
            place,
            bytes,
            title_format,
            host_format,
            title_bytes,
        } = *record
            && at <= frame
        {
            let area = chunks.get(&chunk.0).map(|c| c.key);
            let sign = if event == CopyEvent::Made { 1 } else { -1 };
            let wider = if title_format != host_format && title_bytes > 0 && bytes > title_bytes {
                i128::from(bytes - title_bytes)
            } else {
                0
            };
            let sums = copies.entry((area, place as u8)).or_default();
            sums.0 += sign * i128::from(bytes);
            sums.1 += sign * wider;
        }
    }
    for ((area, place), (bytes, wider)) in copies {
        let h = held.entry(area).or_default();
        h.place[usize::from(place)] = bytes.max(0) as u64;
        h.expanded += wider.max(0) as u64;
    }
    held.retain(|_, h| *h != Held::default());
    held
}

/// How the records are read. The default is the report's reading; each switch is a deliberately wrong reading
/// the tests set to show that their figures tell the two apart.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reading {
    /// Wrong: a per-frame figure is over every Frame record and every frame's records, in the world or not.
    pub every_frame: bool,
    /// Wrong: a chunk that lies in no other holds its range's length, whatever it is (a reservation, a range
    /// pages are mapped into): address space counted as memory.
    pub address_space: bool,
    /// Wrong: an area nothing touched directly is taken as unused by the card, though the card uses areas
    /// inside it or ranges that show its pages.
    pub containers_alone: bool,
}

/// The bytes the layer copied from the card's memory into PC memory (ReadBack records of the kind link back),
/// over the frames the per-frame figures are over, of the sessions whose recorder counted them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkBack {
    /// The sessions that hold such records, and the frames of theirs the per-frame figures are over: what a
    /// link-back figure "a frame" divides by.
    pub sessions: usize,
    pub frames: u64,
    /// By area (`None`: bytes that lie in no chunk), and all of them.
    pub bytes: BTreeMap<AreaKey, u64>,
    pub total: u64,
}

impl LinkBack {
    pub fn of(&self, key: ContextKey) -> u64 {
        self.bytes.get(&Some(key)).copied().unwrap_or(0)
    }
}

/// The inputs with what every section shares worked out once.
pub struct Data<'a> {
    pub inputs: &'a Inputs,
    pub verdicts: Verdicts,
    pub snapshot: Snapshot,
    /// Frame records over every session, or (where there are none) the frame numbers the records span.
    pub frames: u64,
    /// Whether `frames` is a count of Frame records.
    pub frames_measured: bool,
    /// The frames every "a frame" figure is over: the in-world frames ([`Session::phase`] is not load), or
    /// every frame where no Frame record says which are in the world or none is.
    pub world_frames: u64,
    /// Whether `world_frames` are in-world frames (else: all of `frames`).
    pub world_only: bool,
    /// Per session, by frame number, whether the frame is in the world (`None`: every frame counts).
    world: Vec<Option<Vec<bool>>>,
    /// Each key's Access sums over the frames the per-frame figures are over ([`Data::amount`]).
    amounts: BTreeMap<ContextKey, Evidence>,
    nothing: Evidence,
    /// What crossed the link back, where a session's recorder counted it (`None`: no session's did; a
    /// recording made before the recorder counted it holds no such record).
    pub link_back: Option<LinkBack>,
    /// Every session's chunks by id.
    pub chunks: Vec<HashMap<u32, ChunkInfo>>,
    /// Keys the card uses through other areas: an area inside one of their chunks is read or shader-written
    /// by the card, or (physical pages) the title maps them into a range. No Access record can name such a
    /// chunk where a chunk inside it covers the bytes touched (the layer attributes an access to the innermost
    /// chunk at the address), and none ever names physical pages (they have no address). So "nothing read
    /// it" says nothing of them, and the ledgers recommend no placement for them ([`Data::placement`]).
    pub through: BTreeSet<ContextKey>,
    /// The keys made from what an area is, and what each stands for ([`crate::attribution::parts`], over
    /// every session).
    pub parts: BTreeMap<ContextKey, Part>,
}

impl<'a> Data<'a> {
    pub fn new(inputs: &'a Inputs) -> Data<'a> {
        Data::read(inputs, Reading::default())
    }

    /// [`Data::new`] under `reading`.
    pub fn read(inputs: &'a Inputs, reading: Reading) -> Data<'a> {
        let mut sets: Vec<&[Record]> = inputs
            .sessions
            .iter()
            .map(|s| s.file.records.as_slice())
            .collect();
        sets.push(&inputs.side);
        let verdicts = classify(&sets);
        let chunks: Vec<HashMap<u32, ChunkInfo>> = inputs
            .sessions
            .iter()
            .map(|s| chunks_of(&s.file.records, reading))
            .collect();
        let mut through = BTreeSet::new();
        let used = |key: ContextKey| {
            verdicts
                .keys
                .get(&key)
                .is_some_and(|v| v.evidence.card_reads() || v.evidence.shader_writes())
        };
        for (session, chunks) in inputs.sessions.iter().zip(&chunks) {
            if reading.containers_alone {
                break;
            }
            for chunk in chunks.values().filter(|c| c.parent != 0 && used(c.key)) {
                let mut parent = chunk.parent;
                for _ in 0..64 {
                    let Some(around) = chunks.get(&parent) else {
                        break;
                    };
                    if around.key != chunk.key {
                        through.insert(around.key);
                    }
                    parent = around.parent;
                }
            }
            for record in &session.file.records {
                if let Record::Map { source, .. } = *record
                    && let Some(pages) = chunks.get(&source.0)
                    && pages.entry == Entry::PhysicalPages
                {
                    through.insert(pages.key);
                }
            }
        }
        let mut snapshot = Snapshot::default();
        let mut most = -1;
        for (i, session) in inputs.sessions.iter().enumerate() {
            let (frame, bytes) = peak(&session.file.records, &chunks[i]);
            if bytes > most {
                most = bytes;
                snapshot = Snapshot {
                    session: i,
                    frame,
                    held: BTreeMap::new(),
                };
            }
        }
        if let Some(session) = inputs.sessions.get(snapshot.session) {
            snapshot.held = held_at(
                &session.file.records,
                &chunks[snapshot.session],
                snapshot.frame,
            );
        }
        let counted: u64 = inputs
            .sessions
            .iter()
            .map(|s| {
                s.file
                    .records
                    .iter()
                    .filter(|r| matches!(r, Record::Frame { .. }))
                    .count() as u64
            })
            .sum();
        let spanned: u64 = inputs.sessions.iter().map(|s| span(&s.file.records)).sum();
        // Which frames are in the world, by session; and whether any is.
        let mut world: Vec<Option<Vec<bool>>> = inputs
            .sessions
            .iter()
            .map(|session| {
                let mut frames: Vec<bool> = Vec::new();
                let mut any = false;
                for record in &session.file.records {
                    if let Record::Frame {
                        frame,
                        draws,
                        phase,
                        ..
                    } = *record
                    {
                        any = true;
                        let at = frame as usize;
                        if frames.len() <= at {
                            frames.resize(at + 1, false);
                        }
                        frames[at] = session.phase(phase, draws) != Phase::Load;
                    }
                }
                any.then_some(frames)
            })
            .collect();
        let in_world: u64 = world
            .iter()
            .flatten()
            .map(|frames| frames.iter().filter(|w| **w).count() as u64)
            .sum();
        let world_only = counted > 0 && in_world > 0 && !reading.every_frame;
        if !world_only {
            world.iter_mut().for_each(|w| *w = None);
        }
        let frames = if counted > 0 { counted } else { spanned.max(1) };
        let mut amounts: BTreeMap<ContextKey, Evidence> = BTreeMap::new();
        for (session, world) in inputs.sessions.iter().zip(&world) {
            let keep = |frame: u32| {
                world
                    .as_ref()
                    .is_none_or(|w| w.get(frame as usize) == Some(&true))
            };
            for (key, evidence) in evidence_in(&session.file.records, Rules::default(), &keep) {
                amounts.entry(key).or_default().merge(&evidence);
            }
        }
        // What crossed the link back, of the sessions that counted it.
        let mut link_back: Option<LinkBack> = None;
        for (s, session) in inputs.sessions.iter().enumerate() {
            let records = &session.file.records;
            let is = |r: &Record| {
                matches!(r, Record::ReadBack { why: crate::ReadBackWhy::LinkBack, .. })
            };
            if !records.iter().any(is) {
                continue;
            }
            let keep = |frame: u32| {
                world[s]
                    .as_ref()
                    .is_none_or(|w| w.get(frame as usize) == Some(&true))
            };
            let sum = link_back.get_or_insert_with(LinkBack::default);
            sum.sessions += 1;
            sum.frames += match &world[s] {
                Some(frames) => frames.iter().filter(|w| **w).count() as u64,
                None => {
                    let counted = records
                        .iter()
                        .filter(|r| matches!(r, Record::Frame { .. }))
                        .count() as u64;
                    if counted > 0 { counted } else { span(records).max(1) }
                }
            };
            for record in records {
                if let Record::ReadBack {
                    chunk,
                    frame,
                    bytes,
                    why: crate::ReadBackWhy::LinkBack,
                    ..
                } = *record
                    && keep(frame)
                {
                    let area = chunks[s].get(&chunk.0).map(|c| c.key);
                    *sum.bytes.entry(area).or_default() += u64::from(bytes);
                    sum.total += u64::from(bytes);
                }
            }
        }
        let mut parts = BTreeMap::new();
        for session in &inputs.sessions {
            for (key, part) in crate::attribution::parts(&session.file.records) {
                parts.entry(key).or_insert(part);
            }
        }
        Data {
            parts,
            inputs,
            verdicts,
            snapshot,
            link_back,
            frames,
            frames_measured: counted > 0,
            world_frames: if world_only { in_world } else { frames },
            world_only,
            world,
            amounts,
            nothing: Evidence::default(),
            chunks,
            through,
        }
    }

    /// The class the ledgers place a key by: its class, but unknown (no placement, everything as today) for
    /// the key 0 and for a key of class 5 that the card uses through other areas ([`Data::through`]).
    pub fn placement(&self, key: ContextKey) -> Class {
        let class = self.verdicts.class(key);
        if key.0 == 0 || (class == Class::NotReadByCard && self.through.contains(&key)) {
            Class::Unknown
        } else {
            class
        }
    }

    /// The number every "a frame" figure divides by.
    pub fn per_frame(&self) -> f64 {
        self.world_frames as f64
    }

    /// Whether a session's frame is one the per-frame figures are over.
    pub fn in_world(&self, session: usize, frame: u32) -> bool {
        match self.world.get(session) {
            Some(Some(world)) => world.get(frame as usize) == Some(&true),
            _ => true,
        }
    }

    /// A key's Access sums over the frames the per-frame figures are over: the amounts (bytes, counts, times)
    /// the reports show a frame. The class and what decided it come from every record ([`Data::verdict`]).
    pub fn amount(&self, key: ContextKey) -> &Evidence {
        self.amounts.get(&key).unwrap_or(&self.nothing)
    }

    /// The frames the per-frame figures are over, in words.
    pub fn per_words(&self) -> String {
        if self.world_only {
            format!(
                "{} in-world frames ({WORLD_DRAWS} draws or more; of {} Frame records)",
                self.world_frames, self.frames
            )
        } else if self.frames_measured {
            format!(
                "all {} Frame records (none has {WORLD_DRAWS} draws: no in-world frame)",
                self.frames
            )
        } else {
            format!(
                "the {} frames the records span (no Frame records)",
                self.frames
            )
        }
    }

    /// Every record of every session with its session's index.
    pub fn records(&self) -> impl Iterator<Item = (usize, &Record)> {
        self.inputs
            .sessions
            .iter()
            .enumerate()
            .flat_map(|(i, s)| s.file.records.iter().map(move |r| (i, r)))
    }

    /// The key of a session's chunk.
    pub fn key_of(&self, session: usize, chunk: u32) -> AreaKey {
        self.chunks.get(session)?.get(&chunk).map(|c| c.key)
    }

    pub fn class(&self, area: AreaKey) -> Class {
        area.map_or(Class::Unknown, |key| self.verdicts.class(key))
    }

    pub fn verdict(&self, area: AreaKey) -> Option<&Verdict> {
        self.verdicts.keys.get(&area?)
    }

    /// How the reports name an area: its key, and our role word where the knowledge base has one.
    pub fn name(&self, area: AreaKey) -> String {
        match area {
            None => "host-only objects".into(),
            Some(ContextKey(0)) => "0000000000000000 (no title frame)".into(),
            Some(key) => {
                let words: Vec<String> = self
                    .inputs
                    .roles
                    .get(&key.0)
                    .cloned()
                    .into_iter()
                    .chain(self.parts.get(&key).map(part_words))
                    .collect();
                if words.is_empty() {
                    format!("{:016x}", key.0)
                } else {
                    format!("{:016x} ({})", key.0, words.join("; "))
                }
            }
        }
    }

    /// "n sessions" for the tables' source lines.
    pub fn sessions(&self) -> String {
        let n = self.inputs.sessions.len();
        format!("{n} session{}", if n == 1 { "" } else { "s" })
    }

    /// Whether any session holds a record `is` accepts.
    pub fn any(&self, is: impl Fn(&Record) -> bool) -> bool {
        self.records().any(|(_, r)| is(r)) || self.inputs.side.iter().any(is)
    }
}

/// The frames a session's records span, where it has no Frame records: the largest frame number named, plus one.
fn span(records: &[Record]) -> u64 {
    records
        .iter()
        .filter_map(|r| match *r {
            Record::Access(a) => Some(a.frame),
            Record::Chunk { frame, .. }
            | Record::Command { frame, .. }
            | Record::OwnWork { frame, .. } => Some(frame),
            _ => None,
        })
        .max()
        .map_or(0, |last| u64::from(last) + 1)
}

/// The entry point's name for the reports.
pub fn entry_name(entry: u16) -> &'static str {
    match entry {
        1 => "virtual alloc",
        2 => "physical pages",
        3 => "map",
        4 => "scatter map",
        5 => "alias",
        6 => "page-mapping copy",
        7 => "heap",
        8 => "committed",
        9 => "placed",
        10 => "storage destination",
        11 => "reader",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_inputs_are_read() {
        let log = Framelog::parse(
            "at_s,frames,ask_ms,vram_budget_mb,note\n1.0,50,2,30720,x\n2.0,50,4,30720,\n",
        );
        assert_eq!(log.rows, 2);
        assert_eq!(
            (
                log.mean("ask_ms"),
                log.max("ask_ms"),
                log.mean("vram_budget_mb")
            ),
            (Some(3.0), Some(4.0), Some(30720.0))
        );
        assert_eq!(log.mean("note"), None);
        let profile = Profile::parse(
            "rounds 10\nthread 7 0x1 900 800 main\nstack 7 1 500 app+0x10;victory+0x20;\nstack 7 1 300 ntdll+0x5;victory+0x9;app+0x30;\n",
        );
        assert_eq!(profile.threads, [(7, 900, 800)]);
        assert_eq!(
            profile.stacks[1],
            (
                7,
                300,
                vec![
                    "ntdll+0x5".to_owned(),
                    "victory+0x9".into(),
                    "app+0x30".into()
                ]
            )
        );
        assert_eq!(
            parse_roles("00000000000000ff\tstreaming pool\nbad line\n"),
            BTreeMap::from([(0xFF, "streaming pool".to_owned())])
        );
        // Every place is on one side, and the sides are the ledger's columns.
        assert_eq!(PLACES.iter().filter(|p| on_card(**p)).count(), 7);
        assert!(PLACES.iter().enumerate().all(|(i, p)| *p as usize == i + 1));
    }
}
