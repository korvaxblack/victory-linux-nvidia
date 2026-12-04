//! The three ledgers (memory, processor, GPU), the candidate steps and the end-state gap they add up to.
//! Arithmetic only: the sections that show them are made in `sections.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::data::{AreaKey, Data, Held};
use crate::classify::Class;
use crate::{CommandKind, ContextKey, CopyPlace, Origin, OwnWorkKind, Record, ThreadGroup};

/// What the larger console gives a title: about 13.5 GB of its 16 (10 "GPU optimal" plus 3.5 standard).
/// A public figure, as Microsoft's specifications were reported (Digital Foundry's reading, via
/// videogameschronicle.com "xbox-series-x-full-hardware-specs"; anandtech.com/show/16217). An approximate
/// budget line, not a limit the layer enforces.
pub const BUDGET_SERIES_X: u64 = 27 << 29;
/// What the smaller console gives a title: about 8 GB of its 10 (anandtech.com/show/16217; windowscentral.com
/// on the development kit's memory update). Approximate, as above.
pub const BUDGET_SERIES_S: u64 = 8 << 30;
/// The two card views' nominal sizes; a session's framelog (`vram_budget_mb`) replaces the nearer one with what
/// the driver reported.
pub const CARD_VIEWS: [(&str, u64); 2] = [("32 GB card", 32 << 30), ("16 GB card", 16 << 30)];

/// The mechanisms the Access record times, in its order.
pub const MECHANISMS: [&str; 6] = [
    "asking",
    "guarding",
    "refresh copies",
    "sends",
    "snapshots and compares",
    "fetches and landing",
];

/// Which mechanisms stop existing for an area once it is placed by its class: a card-only area needs none of
/// them; an area the processor writes straight into card memory, one shaders write, and one that leaves the
/// card altogether keep only fetching and landing; a mixed or unknown area keeps everything.
pub fn removed_by(class: Class) -> [bool; 6] {
    match class {
        Class::CardOnly => [true; 6],
        Class::CpuWritesCardReads
        | Class::CpuWritesCardReadsRemapped
        | Class::ShaderWritesCpuReads
        | Class::NotReadByCard => [true, true, true, true, true, false],
        Class::Mixed | Class::Unknown => [false; 6],
    }
}

/// Of an area's nanoseconds by mechanism (`spent`), those that stop existing for an area of `class` under the
/// recommended step: [`removed_by`], and fetching and landing too where nothing was seen to consume what is
/// handed back (`consumed`: the processor was seen to read the area; for a mixed area that alone: its read-back
/// is deferred).
pub fn removed_nanos(class: Class, consumed: bool, spent: &[u64; 6]) -> [u64; 6] {
    let removed = removed_by(class);
    let mut nanos = [0; 6];
    for i in 0..6 {
        nanos[i] = if removed[i] { spent[i] } else { 0 };
    }
    if class != Class::Unknown && !consumed {
        nanos[5] = spent[5];
    }
    nanos
}

/// One area's row of the memory ledger.
#[derive(Clone, Debug, PartialEq)]
pub struct MemRow {
    pub area: AreaKey,
    pub class: Class,
    pub held: Held,
    pub pc_today: u64,
    pub card_today: u64,
    pub pc_target: u64,
    pub card_target: u64,
    /// The card uses it through other areas ([`Data::through`]), and its class is 5 only because nothing
    /// touched it directly: no placement, everything as today.
    pub through: bool,
}

impl MemRow {
    /// Every byte held for the area over the bytes it holds itself (none where it holds none: its bytes are
    /// another row's).
    pub fn copies(&self) -> Option<f64> {
        let all = self.held.own + self.held.pc_copies() + self.held.card();
        (self.held.own > 0).then(|| all as f64 / self.held.own as f64)
    }
    /// Where the one copy should be.
    pub fn target_place(&self) -> &'static str {
        if self.through {
            return "as today (the card uses it through the areas inside it or the ranges that show it)";
        }
        match self.class {
            Class::CardOnly | Class::CpuWritesCardReads | Class::CpuWritesCardReadsRemapped => {
                "card"
            }
            Class::NotReadByCard if self.held.own == 0 => {
                "nowhere of its own (it holds no bytes itself): its copies go"
            }
            Class::NotReadByCard => "PC memory",
            Class::ShaderWritesCpuReads => "card, and a read-back window in PC memory",
            Class::Mixed | Class::Unknown => "as today (no class)",
        }
    }
}

/// The memory ledger.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    pub rows: Vec<MemRow>,
    pub pc_today: u64,
    pub card_today: u64,
    pub pc_target: u64,
    pub card_target: u64,
    /// The card's memory the placements are judged against, and where the figure is from ([`card_size`]).
    pub card_size: u64,
    pub card_size_from: &'static str,
    /// Areas whose placement is not a candidate on that card, and why: it alone would grow card memory past
    /// the card's size. No step, no removable time and no link saving is counted for them.
    pub refused: BTreeMap<ContextKey, String>,
}

/// The card's memory in bytes, and where the figure is from: the size given (`--card-gb`), else the driver's
/// budget in the framelog (`vram_budget_mb`), else the larger nominal card.
pub fn card_size(data: &Data) -> (u64, &'static str) {
    let reported = data
        .inputs
        .framelog
        .as_ref()
        .and_then(|f| f.mean("vram_budget_mb"))
        .filter(|mb| *mb > 0.0);
    match (data.inputs.card, reported) {
        (Some(bytes), _) => (bytes, "the size given with --card-gb"),
        (None, Some(mb)) => (
            (mb as u64) << 20,
            "the framelog's vram_budget_mb, the driver's budget",
        ),
        (None, None) => (
            CARD_VIEWS[0].1,
            "the larger nominal card: no --card-gb and no framelog was given",
        ),
    }
}

/// The memory ledger of the reference frame.
///
/// **Stored-once targets.** An area of classes 1 to 3 is held once, on the card; of class 5 once, in PC memory;
/// of class 4 on the card with a read-back window in PC memory (the largest span handed back to it in one frame).
/// A mixed or unknown area, the key 0, host-only objects and an area the card uses only through others
/// ([`Data::through`]) stay as today.
///
/// **What is counted.** PC memory today is the bytes the title's chunks hold themselves
/// (`data::own_bytes`: physical pages, committed private memory, heaps and resources that lie in no other
/// chunk) plus the host copies in PC memory. An area whose instances hold no bytes of their own (they lie in
/// another chunk, or their range shows pages mapped into it) adds only its copies: its bytes are in the row
/// of the chunk that holds them, and that row's class places them. So the target of a class 1 to 3 area that
/// holds none keeps its card copies (at most its range) and drops its PC copies; the pages it shows stay
/// where their own row puts them. The records do not say which pages a range shows at a moment, so the
/// target cannot move them to the card with the range: it is an upper bound of the stored-once state.
pub fn memory(data: &Data) -> Memory {
    // The largest span handed back to an area in one frame: from its copies in the card's memory (Access
    // `fetched_bytes`) and from those in PC memory (`landed_bytes`); a copy is in one or the other.
    let mut landed: HashMap<(usize, u32, ContextKey), u64> = HashMap::new();
    for (s, record) in data.records() {
        if let Record::Access(a) = record
            && let Some(key) = data.key_of(s, a.chunk.0)
        {
            *landed.entry((s, a.frame, key)).or_default() +=
                u64::from(a.landed_bytes) + u64::from(a.fetched_bytes);
        }
    }
    let mut window: BTreeMap<ContextKey, u64> = BTreeMap::new();
    for ((_, _, key), bytes) in landed {
        let w = window.entry(key).or_default();
        *w = (*w).max(bytes);
    }
    let mut memory = Memory::default();
    for (&area, held) in &data.snapshot.held {
        let class = match area {
            Some(key) if key.0 != 0 => data.verdicts.class(key),
            _ => Class::Unknown,
        };
        let placement = area.map_or(Class::Unknown, |key| data.placement(key));
        let (pc_today, card_today) = (held.own + held.pc_copies(), held.card());
        let root = held.own;
        // The length of the ranges whose bytes are another row's.
        let inside = held.span - held.own;
        let window = area.and_then(|k| window.get(&k).copied()).unwrap_or(0);
        let (pc_target, card_target) = match placement {
            Class::CardOnly | Class::CpuWritesCardReads | Class::CpuWritesCardReadsRemapped => {
                (0, root + card_today.min(inside))
            }
            Class::ShaderWritesCpuReads => (
                window.min(root + held.pc_copies().min(inside)),
                root + card_today.min(inside),
            ),
            Class::NotReadByCard => (root, 0),
            Class::Mixed | Class::Unknown => (pc_today, card_today),
        };
        memory.pc_today += pc_today;
        memory.card_today += card_today;
        memory.pc_target += pc_target;
        memory.card_target += card_target;
        memory.rows.push(MemRow {
            area,
            class,
            held: held.clone(),
            pc_today,
            card_today,
            pc_target,
            card_target,
            through: placement != class,
        });
    }
    memory
        .rows
        .sort_by_key(|r| (std::cmp::Reverse(r.pc_today + r.card_today), r.area));
    (memory.card_size, memory.card_size_from) = card_size(data);
    for row in &memory.rows {
        let grows = row.card_target.saturating_sub(row.card_today);
        if let Some(key) = row.area
            && grows > 0
            && memory.card_today + grows > memory.card_size
        {
            memory.refused.insert(
                key,
                format!(
                    "it puts {} more on the card, which with the {} held today is past the card's {} ({})",
                    super::doc::bytes(grows.into()),
                    super::doc::bytes(memory.card_today.into()),
                    super::doc::bytes(memory.card_size.into()),
                    memory.card_size_from
                ),
            );
        }
    }
    memory
}

/// An area that holds card memory, in a card view.
#[derive(Clone, Debug, PartialEq)]
pub struct Holder {
    pub area: AreaKey,
    pub class: Class,
    pub card: u64,
    /// Whether the card was seen to use it (host-only objects are taken as used).
    pub used: bool,
    /// Whether it fits the view's budget when what the card uses is given room first, largest first.
    pub fits: bool,
}

/// One card's view of the ledger.
#[derive(Clone, Debug, PartialEq)]
pub struct CardView {
    pub name: &'static str,
    pub budget: u64,
    /// Whether the budget is the driver's, from the framelog.
    pub measured: bool,
    pub today: u64,
    pub target: u64,
    pub holders: Vec<Holder>,
}

impl CardView {
    pub fn fits_today(&self) -> bool {
        self.today <= self.budget
    }
    pub fn fits_target(&self) -> bool {
        self.target <= self.budget
    }
    /// Card memory held by areas the card was not seen to use.
    pub fn unused(&self) -> u64 {
        self.holders
            .iter()
            .filter(|h| !h.used)
            .map(|h| h.card)
            .sum()
    }
}

/// The 32 GB and 16 GB views. The smaller lists first what holds card memory without the card using it.
pub fn card_views(data: &Data, memory: &Memory) -> [CardView; 2] {
    let reported = data
        .inputs
        .framelog
        .as_ref()
        .and_then(|f| f.mean("vram_budget_mb"))
        .map(|mb| (mb as u64) << 20);
    let nearer =
        reported.map(|r| usize::from(r.abs_diff(CARD_VIEWS[1].1) < r.abs_diff(CARD_VIEWS[0].1)));
    [0, 1].map(|i| {
        let (name, nominal) = CARD_VIEWS[i];
        let measured = nearer == Some(i);
        let budget = if measured {
            reported.unwrap_or(nominal)
        } else {
            nominal
        };
        let mut holders: Vec<Holder> = memory
            .rows
            .iter()
            .filter(|r| r.card_today > 0)
            .map(|r| {
                let used = r.through
                    || data
                        .verdict(r.area)
                        .is_none_or(|v| v.evidence.card_reads() || v.evidence.shader_writes());
                Holder {
                    area: r.area,
                    class: r.class,
                    card: r.card_today,
                    used,
                    fits: false,
                }
            })
            .collect();
        holders.sort_by_key(|h| (!h.used, std::cmp::Reverse(h.card), h.area));
        let mut room = budget;
        for holder in &mut holders {
            holder.fits = holder.card <= room;
            if holder.fits {
                room -= holder.card;
            }
        }
        if i == 1 {
            holders.sort_by_key(|h| (h.used, std::cmp::Reverse(h.card), h.area));
        } else {
            holders.sort_by_key(|h| (std::cmp::Reverse(h.card), h.area));
        }
        CardView {
            name,
            budget,
            measured,
            today: memory.card_today,
            target: memory.card_target,
            holders,
        }
    })
}

/// The console's budget line for the report's profile.
pub fn console_budget(data: &Data) -> (&'static str, u64) {
    let profile = data
        .inputs
        .console
        .or_else(|| data.inputs.sessions.first().map(|s| s.file.header.profile))
        .unwrap_or(0);
    if profile == crate::format::PROFILE_SERIES_S {
        (
            "the smaller console's profile, about 8 GB for a title",
            BUDGET_SERIES_S,
        )
    } else {
        (
            "the larger console's profile, about 13.5 GB for a title",
            BUDGET_SERIES_X,
        )
    }
}

/// The processor ledger.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Processor {
    /// Nanoseconds by mechanism, over the frames the per-frame figures are over ([`Data::amount`]): all of
    /// it, and what the recommended placements remove.
    pub mechanisms: [u64; 6],
    pub removable: [u64; 6],
    /// Per thread group: processor nanoseconds, run-queue wait nanoseconds, frames spanned.
    pub threads: BTreeMap<u8, (u64, u64, u64)>,
}

impl Processor {
    pub fn total(&self) -> u64 {
        self.mechanisms.iter().sum()
    }
    pub fn removable_total(&self) -> u64 {
        self.removable.iter().sum()
    }
    /// Every thread group's processor time a frame, where Thread records exist.
    pub fn thread_ns_a_frame(&self) -> Option<f64> {
        (!self.threads.is_empty()).then(|| {
            self.threads
                .values()
                .map(|&(cpu, _, frames)| cpu as f64 / frames.max(1) as f64)
                .sum()
        })
    }
}

/// The processor ledger. `memory`: the memory ledger, for the placements it refuses (nothing is removable by
/// a placement that is not a candidate).
pub fn processor(data: &Data, memory: &Memory) -> Processor {
    let mut p = Processor::default();
    for (key, verdict) in &data.verdicts.keys {
        let class = if memory.refused.contains_key(key) {
            Class::Unknown
        } else {
            data.placement(*key)
        };
        let spent = &data.amount(*key).nanos;
        let removed = removed_nanos(class, verdict.evidence.cpu_reads(), spent);
        for i in 0..6 {
            p.mechanisms[i] += spent[i];
            p.removable[i] += removed[i];
        }
    }
    let side = data.inputs.side.iter();
    for record in data.records().map(|(_, r)| r).chain(side) {
        if let Record::Thread {
            first_frame,
            last_frame,
            group,
            cpu_ns,
            wait_ns,
        } = *record
        {
            let t = p.threads.entry(group as u8).or_default();
            *t = (
                t.0 + cpu_ns,
                t.1 + wait_ns,
                t.2 + u64::from(last_frame.saturating_sub(first_frame)) + 1,
            );
        }
    }
    p
}

/// A thread group's name.
pub fn group_name(group: u8) -> &'static str {
    match ThreadGroup::from_raw(group) {
        Some(ThreadGroup::TitleMainWorkers) => "title: main and workers",
        Some(ThreadGroup::TitleOther) => "title: other",
        Some(ThreadGroup::List) => "ours: list",
        Some(ThreadGroup::Submit) => "ours: submit",
        Some(ThreadGroup::Wide) => "ours: wide",
        Some(ThreadGroup::RelayAndLand) => "ours: relay and land",
        Some(ThreadGroup::HeapSyncAndRecords) => "ours: heap-sync and records",
        Some(ThreadGroup::StorageWorkers) => "ours: storage workers",
        Some(ThreadGroup::Pipelines) => "ours: pipelines",
        Some(ThreadGroup::OtherOurs) => "ours: other",
        None => "?",
    }
}

/// One candidate change, with what it moves in each ledger (times and link bytes: totals over the frames the
/// per-frame figures are over, [`Data::amount`]; the sections show them a frame).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub what: String,
    /// Bytes freed on the card and in PC memory at the reference frame (negative: more is held).
    pub card: i128,
    pub pc: i128,
    /// Nanoseconds that stop existing, by mechanism.
    pub nanos: [u64; 6],
    /// Card work of ours that goes, in words, and how many pieces of it were counted.
    pub own_work: String,
    pub own_count: u64,
    /// Link bytes that stop moving to the card.
    pub link_up: u64,
    /// The span that is no longer handed back from copies in the card's memory ([`Link::span_back`]): what the
    /// card stops comparing. Not link bytes, and not in the score.
    pub span_back: u64,
    /// Link bytes that stop coming back ([`Link::back`]): 0 where no session's recorder counted them.
    pub link_back: u64,
    pub evidence: String,
    pub unproved: String,
    /// What it makes worse, in words (empty: nothing): a resource it grows. A step that makes something worse
    /// is ranked after every step that does not, whatever it frees elsewhere.
    pub worse: String,
    /// Why it is not a candidate (empty: it is one): the card cannot hold what it puts there
    /// ([`Memory::refused`]). Such a step is ranked nowhere, closes no gap and has no score.
    pub refused: String,
    /// How much it frees: the sum, over the four resources (card memory, PC memory, processor time, link
    /// bytes to the card), of its share of what all candidate steps free of that resource. A resource it
    /// grows adds nothing here and is said in `worse`: a gain in one resource never offsets a loss in another.
    pub score: f64,
}

impl Step {
    pub fn candidate(&self) -> bool {
        self.refused.is_empty()
    }
}

/// The link, over the frames the per-frame figures are over: bytes sent to the card, today and under the
/// target; and the span handed back from copies in the card's memory (Access `fetched_bytes`), today and what
/// of it the title was seen to consume.
///
/// **The span is not link bytes.** A relay landing records the ranges the flights declared
/// (`victory_gpu::re_mem::relay_landed`); the card compares them, and only the pieces its compare flags are
/// fetched (`Host::relay_card_back`). The span is what is compared, so it is shown as a span and is in no
/// link figure and no score.
///
/// **Bytes back over the link** are the ReadBack records of the kind link back
/// (`victory_gpu::re_mem::link_back`): [`Link::back`], over the sessions whose recorder counted them (`None`:
/// none did, and the reports say "not recorded").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub up: u64,
    pub up_target: u64,
    pub span_back: u64,
    pub span_back_target: u64,
    pub back: Option<Back>,
}

/// Link bytes back: today, and what of them stays under the target (those of areas the title was seen to
/// consume, of areas with no placement, and those that lie in no chunk); the frames they are over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Back {
    pub bytes: u64,
    pub target: u64,
    pub frames: u64,
    /// The sessions whose recorder counted them.
    pub sessions: usize,
}

/// One producer program of indirect arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Producer {
    pub executions: u64,
    pub hosted: u64,
    /// Executions whose clamp result is known, and those in which it changed a value.
    pub known: u64,
    pub changed: u64,
    pub unknown_producer: u64,
}

pub fn producers(data: &Data) -> BTreeMap<u64, Producer> {
    let mut out: BTreeMap<u64, Producer> = BTreeMap::new();
    for (_, record) in data.records() {
        if let Record::IndirectArgs {
            producer,
            producer_program,
            producer_hosted,
            clamp_changed,
            ..
        } = *record
        {
            let p = out.entry(producer_program).or_default();
            p.executions += 1;
            p.hosted += u64::from(producer_hosted);
            p.unknown_producer += u64::from(producer == u32::MAX);
            if clamp_changed != u32::MAX {
                p.known += 1;
                p.changed += u64::from(clamp_changed > 0);
            }
        }
    }
    out
}

/// The steps, ranked, and the link bytes they are measured against. First the candidates that make no
/// resource worse, by their score; then the candidates that grow a resource (it is said in [`Step::worse`]);
/// last, with no score, the placements the card cannot hold ([`Step::refused`]).
pub fn steps(data: &Data, memory: &Memory, processor: &Processor) -> (Vec<Step>, Link) {
    let sessions = data.inputs.sessions.len();
    let read_watch =
        data.any(|r| matches!(r, Record::ReadFault { .. } | Record::AccessSample { .. }));
    let checked = data.inputs.table.is_some();
    let rows: BTreeMap<AreaKey, &MemRow> = memory.rows.iter().map(|r| (r.area, r)).collect();
    let mut link = Link::default();
    let counted = data.link_back.as_ref();
    // (Bytes that lie in no chunk, or in a chunk whose key has no verdict, stay.)
    link.back = counted.map(|l| {
        let unkeyed: u64 = l
            .bytes
            .iter()
            .filter(|(area, _)| area.is_none_or(|k| !data.verdicts.keys.contains_key(&k)))
            .map(|(_, bytes)| *bytes)
            .sum();
        Back {
            bytes: unkeyed,
            target: unkeyed,
            frames: l.frames.max(1),
            sessions: l.sessions,
        }
    });
    let mut steps = Vec::new();
    for (&key, verdict) in &data.verdicts.keys {
        // The class and what was seen: every record. The amounts: the frames the per-frame figures are over.
        let (e, a) = (&verdict.evidence, data.amount(key));
        // A placement the card cannot hold is not made: the area stays as today.
        let refused = memory.refused.get(&key);
        let class = if refused.is_some() {
            Class::Unknown
        } else {
            data.placement(key)
        };
        link.up += a.sent;
        link.span_back += a.fetched;
        // To the card: what the processor newly wrote and the card read, once. Back: what the title consumed.
        let written = a.cpu_written_at_creation + a.cpu_written_after + a.storage_written;
        let up_target = match class {
            Class::Mixed | Class::Unknown => a.sent,
            Class::NotReadByCard => 0,
            _ => a.sent.min(written),
        };
        let consumed = e.cpu_reads();
        let back_target = if class == Class::CardOnly || (class != Class::Unknown && !consumed) {
            0
        } else {
            a.fetched
        };
        link.up_target += up_target;
        link.span_back_target += back_target;
        // The link bytes back follow the span's rule: they stop where the read-back does.
        let came_back = counted.map_or(0, |l| l.of(key));
        let stays = if class == Class::CardOnly || (class != Class::Unknown && !consumed) {
            0
        } else {
            came_back
        };
        if let Some(back) = link.back.as_mut() {
            back.bytes += came_back;
            back.target += stays;
        }
        let mut missing = Vec::new();
        if !read_watch {
            missing.push("a read-watch or perf mem session (none in these inputs)".to_owned());
        } else if !consumed && e.write_faults == 0 && e.stores == 0 {
            missing.push("a read-watch on this key (no fault or sample names it)".to_owned());
        }
        if e.sessions < 4 {
            missing.push(format!(
                "seen in {} of the 4 sessions a trusted key asks for",
                e.sessions
            ));
        }
        if !verdict.agree() {
            missing.push("sessions do not give it the same class alone".to_owned());
        }
        if !checked {
            missing.push("a check-mode run with the table".to_owned());
        }
        let evidence = format!(
            "{} instances, {} chunk-frames, {} of {sessions} sessions",
            e.instances, e.frames, e.sessions
        );
        if let Some(why) = refused {
            let row = rows.get(&Some(key));
            steps.push(Step {
                what: format!(
                    "place area {} as class {} ({})",
                    data.name(Some(key)),
                    verdict.class as u8,
                    verdict.class.name()
                ),
                card: row.map_or(0, |r| i128::from(r.card_today) - i128::from(r.card_target)),
                pc: row.map_or(0, |r| i128::from(r.pc_today) - i128::from(r.pc_target)),
                evidence,
                unproved: missing.join("; "),
                refused: why.clone(),
                ..Step::default()
            });
            continue;
        }
        if matches!(class, Class::Mixed | Class::Unknown) {
            // A read-back nothing was seen to consume can still be deferred.
            let nanos = removed_nanos(class, consumed, &a.nanos);
            if class == Class::Mixed && (a.fetched > 0 || nanos[5] > 0 || came_back > 0) && !consumed {
                steps.push(Step {
                    what: format!("defer the read-back of area {}", data.name(Some(key))),
                    nanos,
                    span_back: a.fetched,
                    link_back: came_back,
                    evidence,
                    unproved: missing.join("; "),
                    ..Step::default()
                });
            }
            continue;
        }
        // (For classes 2 to 5 fetching stays, unless nothing was seen to consume it.)
        let nanos = removed_nanos(class, consumed, &a.nanos);
        let row = rows.get(&Some(key));
        let step = Step {
            what: format!(
                "place area {} as class {} ({})",
                data.name(Some(key)),
                class as u8,
                class.name()
            ),
            card: row.map_or(0, |r| i128::from(r.card_today) - i128::from(r.card_target)),
            pc: row.map_or(0, |r| i128::from(r.pc_today) - i128::from(r.pc_target)),
            nanos,
            own_work: match class {
                Class::NotReadByCard => "its card copy and the sends that fill it".into(),
                Class::ShaderWritesCpuReads => "its sends and compares".into(),
                _ => "its sends, compares and alias copies".into(),
            },
            own_count: 0,
            link_up: a.sent - up_target,
            span_back: a.fetched - back_target,
            link_back: came_back - stays,
            evidence,
            unproved: missing.join("; "),
            ..Step::default()
        };
        if step.card != 0
            || step.pc != 0
            || step.nanos != [0; 6]
            || step.link_up + step.span_back + step.link_back != 0
        {
            steps.push(step);
        }
    }
    for (program, p) in producers(data) {
        if p.known > 0 && p.changed == 0 {
            let mut missing = Vec::new();
            if p.known < p.executions {
                missing.push(format!(
                    "the clamp's result is unknown in {} executions",
                    p.executions - p.known
                ));
            }
            if p.hosted < p.executions {
                missing.push(format!(
                    "the producer ran without a host pipeline in {}",
                    p.executions - p.hosted
                ));
            }
            missing.push("that the producer's values are bounded in every scene".to_owned());
            steps.push(Step {
                what: format!("drop the clamps for producer program {program:016x}"),
                own_work: "clamp passes".into(),
                own_count: p.executions,
                evidence: format!(
                    "{} executions, the clamp changed no value in {}",
                    p.executions, p.known
                ),
                unproved: missing.join("; "),
                ..Step::default()
            });
        }
    }
    if let Some(hazards) = &data.inputs.hazards {
        for pass in hazards.passes.iter().filter(|p| p.ours_redundant > 0) {
            steps.push(Step {
                what: format!(
                    "drop our redundant waits and transitions in pass {:016x}",
                    pass.pass
                ),
                own_work: "waits and transitions of ours".into(),
                own_count: u64::from(pass.ours_redundant),
                evidence: format!(
                    "the hazard interpreter over {} recorded frames",
                    hazards.frames
                ),
                unproved: "the replay proof (--prune-check) on a captured frame".into(),
                ..Step::default()
            });
        }
    }
    let share = |part: f64, gap: f64| {
        if gap > 0.0 && part > 0.0 {
            part / gap
        } else {
            0.0
        }
    };
    // What the candidate steps free of each resource, all together: each step's share is of that.
    let freed = |amount: &dyn Fn(&Step) -> i128| -> f64 {
        steps
            .iter()
            .filter(|s| s.candidate())
            .map(|s| amount(s).max(0) as f64)
            .sum()
    };
    let (card_freed, pc_freed) = (freed(&|s| s.card), freed(&|s| s.pc));
    // The link's share is of bytes a frame, both ways: the two are over different frames where only some
    // sessions counted the bytes back.
    let per_frame = data.per_frame();
    let back_frames = link.back.map_or(1.0, |b| b.frames as f64);
    let a_frame = move |up: u64, back: u64| up as f64 / per_frame + back as f64 / back_frames;
    let link_gap = a_frame(
        link.up - link.up_target,
        link.back.map_or(0, |b| b.bytes - b.target),
    );
    for step in &mut steps {
        let mut worse = Vec::new();
        if step.card < 0 {
            worse.push(format!(
                "card memory grows by {}",
                super::doc::bytes(-step.card)
            ));
        }
        if step.pc < 0 {
            worse.push(format!("PC memory grows by {}", super::doc::bytes(-step.pc)));
        }
        step.worse = worse.join("; ");
        if !step.candidate() {
            continue;
        }
        step.score = share(step.card as f64, card_freed)
            + share(step.pc as f64, pc_freed)
            + share(
                step.nanos.iter().sum::<u64>() as f64,
                processor.removable_total() as f64,
            )
            + share(a_frame(step.link_up, step.link_back), link_gap);
    }
    // Candidates first; among them those that make nothing worse first; then by what they free.
    steps.sort_by(|a, b| {
        b.candidate()
            .cmp(&a.candidate())
            .then(b.worse.is_empty().cmp(&a.worse.is_empty()))
            .then(b.score.total_cmp(&a.score))
            .then(b.own_count.cmp(&a.own_count))
            .then_with(|| a.what.cmp(&b.what))
    });
    (steps, link)
}

/// A pass of the GPU ledger, over the recorded frames it appears in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassSum {
    pub frames: u64,
    pub draws: u64,
    pub dispatches: u64,
    pub copies: u64,
    pub other: u64,
    pub ours: u64,
    pub programs: BTreeSet<u64>,
    pub title_barriers: u64,
    pub our_barriers: u64,
    pub card_nanos: u64,
    pub timed: u64,
}

/// The GPU ledger's sums.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gpu {
    /// Frames with Command records, over every session.
    pub frames: u64,
    /// Passes by name, in the order first seen. The name 0 with no Pass record: commands outside every pass.
    pub passes: Vec<(u64, PassSum)>,
    /// Our work by kind: records, pieces, bytes, card nanoseconds, records that were timed.
    pub own: BTreeMap<u8, (u64, u64, u64, u64, u64)>,
    /// Frames with OwnWork records.
    pub own_frames: u64,
    /// Our barriers by kind.
    pub our_barriers: BTreeMap<u8, u64>,
}

pub fn gpu(data: &Data) -> Gpu {
    let mut g = Gpu::default();
    // Each recorded frame's passes: (first command, commands, name).
    let mut ranges: HashMap<(usize, u32), Vec<(u32, u32, u64)>> = HashMap::new();
    let mut times: HashMap<(usize, u32, u32), u32> = HashMap::new();
    let mut frames = BTreeSet::new();
    let mut own_frames = BTreeSet::new();
    for (s, record) in data.records() {
        match *record {
            Record::Pass {
                frame,
                name,
                first_command,
                commands,
                ..
            } => {
                ranges.entry((s, frame)).or_default().push((
                    first_command,
                    u32::from(commands),
                    name,
                ));
            }
            Record::CommandTime {
                frame,
                command,
                nanos,
            } => {
                times.insert((s, frame, command), nanos);
            }
            _ => {}
        }
    }
    let mut index: HashMap<u64, usize> = HashMap::new();
    let mut seen: BTreeSet<(usize, u32, u64)> = BTreeSet::new();
    let mut pass_of = |g: &mut Gpu, s: usize, frame: u32, command: u32| -> usize {
        let name = ranges
            .get(&(s, frame))
            .and_then(|r| {
                r.iter()
                    .find(|(first, n, _)| command >= *first && command - first < *n)
            })
            .map_or(0, |r| r.2);
        let i = *index.entry(name).or_insert_with(|| {
            g.passes.push((name, PassSum::default()));
            g.passes.len() - 1
        });
        if seen.insert((s, frame, name)) {
            g.passes[i].1.frames += 1;
        }
        i
    };
    for (s, record) in data.records() {
        match *record {
            Record::Command {
                frame,
                index: command,
                kind,
                program,
                origin,
                ..
            } => {
                frames.insert((s, frame));
                let i = pass_of(&mut g, s, frame, command);
                let p = &mut g.passes[i].1;
                if origin == Origin::Ours {
                    p.ours += 1;
                } else {
                    match kind {
                        CommandKind::Draw | CommandKind::IndirectDraw => p.draws += 1,
                        CommandKind::Dispatch | CommandKind::IndirectDispatch => p.dispatches += 1,
                        CommandKind::Copy => p.copies += 1,
                        CommandKind::Clear | CommandKind::Resolve => p.other += 1,
                    }
                    if program != 0 {
                        p.programs.insert(program);
                    }
                }
                if let Some(&nanos) = times.get(&(s, frame, command)) {
                    p.card_nanos += u64::from(nanos);
                    p.timed += 1;
                }
            }
            Record::Barrier {
                frame,
                before_command,
                origin,
                kind,
                ..
            } => {
                let i = pass_of(&mut g, s, frame, before_command);
                if origin == Origin::Title {
                    g.passes[i].1.title_barriers += 1;
                } else {
                    g.passes[i].1.our_barriers += 1;
                    *g.our_barriers.entry(kind as u8).or_default() += 1;
                }
            }
            Record::OwnWork {
                frame,
                kind,
                count,
                bytes,
                nanos,
            } => {
                own_frames.insert((s, frame));
                let o = g.own.entry(kind as u8).or_default();
                o.0 += 1;
                o.1 += u64::from(count);
                o.2 += u64::from(bytes);
                if nanos != u32::MAX {
                    o.3 += u64::from(nanos);
                    o.4 += 1;
                }
            }
            _ => {}
        }
    }
    g.frames = frames.len() as u64;
    g.own_frames = own_frames.len() as u64;
    g
}

/// Our work's name, and how it can go.
pub fn own_work(kind: u8) -> (&'static str, &'static str) {
    match OwnWorkKind::from_raw(kind) {
        Some(OwnWorkKind::ClampPass) => (
            "clamp passes",
            "by producer evidence: producers whose values the clamp never changed",
        ),
        Some(OwnWorkKind::SendList) => (
            "send lists",
            "by a placement: areas of classes 1 to 3 are not sent",
        ),
        Some(OwnWorkKind::Compare) => (
            "compares",
            "by a placement: areas of classes 1 to 3 are not compared",
        ),
        Some(OwnWorkKind::PreludeUpload) => (
            "prelude uploads",
            "stays: the writes the title really makes (the floor)",
        ),
        Some(OwnWorkKind::AliasCopy) => (
            "alias copies",
            "by a placement: areas of classes 1 to 3 share pages on the card",
        ),
        Some(OwnWorkKind::PlaneOrTwinCopy) => (
            "plane and twin copies",
            "by a placement of the twin's area; these records do not say which area",
        ),
        Some(OwnWorkKind::StandIn) => (
            "stand-ins bound for textures not yet there",
            "by assets arriving on time (section 8)",
        ),
        Some(OwnWorkKind::FullWaitAdded) => (
            "full waits added",
            "by the hazard verdicts: the redundant ones (section 11)",
        ),
        Some(OwnWorkKind::TransitionAdded) => (
            "transitions added",
            "by the hazard verdicts: the redundant ones (section 11)",
        ),
        None => ("?", "?"),
    }
}

/// The end-state gap: today against the stored-once target, per resource.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gap {
    pub card: (u64, u64),
    pub pc: (u64, u64),
    /// Processor nanoseconds a frame, and whether today's figure is the Thread records' (every thread) or only
    /// the Access records' (our mechanisms).
    pub cpu: (f64, f64),
    pub cpu_from_threads: bool,
    /// Link bytes a frame to the card; and the span a frame handed back from copies in the card's memory
    /// (see [`Link`]: not link bytes).
    pub up: (f64, f64),
    pub span_back: (f64, f64),
    /// Link bytes a frame back, today and under the target, where a session's recorder counted them; and how
    /// many sessions' did.
    pub back: Option<(f64, f64)>,
    pub back_sessions: usize,
}

pub fn gap(data: &Data, memory: &Memory, processor: &Processor, link: &Link) -> Gap {
    let frames = data.per_frame();
    let removable = processor.removable_total() as f64 / frames;
    let threads = processor.thread_ns_a_frame();
    let today = threads.unwrap_or(processor.total() as f64 / frames);
    Gap {
        card: (memory.card_today, memory.card_target),
        pc: (memory.pc_today, memory.pc_target),
        cpu: (today, (today - removable).max(0.0)),
        cpu_from_threads: threads.is_some(),
        up: (link.up as f64 / frames, link.up_target as f64 / frames),
        span_back: (
            link.span_back as f64 / frames,
            link.span_back_target as f64 / frames,
        ),
        back: link.back.map(|b| {
            (
                b.bytes as f64 / b.frames as f64,
                b.target as f64 / b.frames as f64,
            )
        }),
        back_sessions: link.back.map_or(0, |b| b.sessions),
    }
}

/// The share of sent bytes that belongs to areas of classes 1 to 3.
pub fn placed_share_of_sends(data: &Data) -> Option<f64> {
    let (mut placed, mut all) = (0u64, 0u64);
    for (key, v) in &data.verdicts.keys {
        let sent = data.amount(*key).sent;
        all += sent;
        if key.0 != 0 && matches!(v.class as u8, 1..=3) {
            placed += sent;
        }
    }
    (all > 0).then(|| placed as f64 / all as f64)
}

/// The place's column in the memory ledger.
pub fn place_name(place: CopyPlace) -> &'static str {
    match place {
        CopyPlace::CpuSide => "CPU side",
        CopyPlace::CardCopy => "card copy",
        CopyPlace::BarWindow => "BAR window",
        CopyPlace::Staging => "staging",
        CopyPlace::HostTexture => "host texture",
        CopyPlace::PoolPiece => "pool piece",
        CopyPlace::TargetOwnMemory => "target, own memory",
        CopyPlace::TargetSharedPages => "target, shared pages",
        CopyPlace::Twin => "twin",
        CopyPlace::UploadScratch => "upload or scratch",
        CopyPlace::ReadBackBuffer => "read-back buffer",
        CopyPlace::Snapshot => "snapshot",
    }
}
