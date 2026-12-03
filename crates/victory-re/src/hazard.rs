//! The hazard interpreter (`study/re-build-spec.md` §2.9; component D): over one recorded frame's commands,
//! touches, barriers and queue events, which barriers guard a real hazard and which are redundant, plus overlap
//! candidates and dead work. Pure, so it is tested without a device.
//!
//! # The model
//! - A **cell** is a buffer range or a whole subresource of one resource. A [`Record::Touch`] with `length` 0
//!   touches the whole subresource; `subresource` [`ALL_SUBRESOURCES`] touches every subresource.
//! - Commands run in the order of their indices, over every list and queue of the frame. A barrier stands before
//!   the command it names; a queue wait stands after the last command recorded before it.
//! - A **sync point** covers cells: a transition or UAV barrier covers its resource's subresource (resource 0:
//!   everything); an aliasing barrier covers its resource and the one whose id it carries in `from` (either 0:
//!   everything); a full wait and a queue wait cover everything. Signals and presents are not sync points.
//! - Two touches of one cell by different commands **conflict** when at least one writes. A sync point is
//!   **needed** when it is the only thing left standing between a conflicting pair.
//!
//! Sync points are judged in order, each against the earlier ones already kept and the later ones all still
//! standing. So of two barriers in a row guarding one hazard the later is needed and the earlier redundant, and
//! the needed set has two properties the model test proves against a reference executor: with every redundant
//! sync point removed, every conflicting pair that was separated still is; and no needed one can be removed after
//! that without leaving a pair unseparated.
//!
//! What it cannot know it takes the careful way: a resource may have subresources no record names (so a barrier
//! over all of them is not made redundant by barriers over each named one), and a `Write` is taken to replace
//! what it covers only for dead work, never to hide a hazard.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{BarrierKind, CommandKind, Origin, QueueEventKind, Record, TouchHow};

/// The `subresource` value that means every subresource of the resource.
pub const ALL_SUBRESOURCES: u16 = u16::MAX;

/// A pass's name (§2.5): the first 8 bytes of BLAKE3 over `"victory-re pass 1"` and the sorted, de-duplicated
/// program hashes it runs. The order programs ran in, and how often, do not change it.
pub fn pass_name(programs: &[u64]) -> u64 {
    let mut sorted = programs.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"victory-re pass 1");
    for program in &sorted {
        hasher.update(&program.to_le_bytes());
    }
    let mut first = [0u8; 8];
    first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
    u64::from_le_bytes(first)
}

/// Whether a sync point guards a hazard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Needed,
    Redundant,
    /// Not judged: its frame's records hold commands but no Touch at all (a run's own records, which cannot
    /// say what draws touch; a capture's can, `victory replay --prune-check`). Nothing can be said of it.
    Unknown,
}

/// What was judged: a recorded barrier, or a wait on a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncKind {
    Barrier(BarrierKind),
    QueueWait,
}

/// The hazard a needed sync point guards, named by what the later command of the pair does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hazard {
    /// The later command reads what the earlier wrote.
    ReadAfterWrite,
    /// The later command writes what the earlier read.
    WriteAfterRead,
    /// Both write, and the later does not read.
    WriteAfterWrite,
}

/// One barrier's (or queue wait's) verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarrierVerdict {
    pub frame: u32,
    /// The record's place in the slice given to [`analyse`].
    pub record: usize,
    /// The command it stands before.
    pub before_command: u32,
    /// The list it was recorded on (`u16::MAX` for a queue wait).
    pub list: u16,
    /// The queue, for a queue wait (0 for barriers).
    pub queue: u8,
    pub origin: Origin,
    pub kind: SyncKind,
    pub resource: u32,
    pub subresource: u16,
    pub verdict: Verdict,
    /// The pair of commands that makes it needed, earlier first, and the resource they meet on.
    pub pair: Option<(u32, u32)>,
    pub pair_resource: u32,
    pub hazard: Option<Hazard>,
    /// The name (§2.5) of the pass holding `before_command`; 0 when no Pass record covers it.
    pub pass: u64,
}

/// A maximal run of dispatches that conflicts with none of the draws around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlapRun {
    pub frame: u32,
    pub first_command: u32,
    pub commands: u32,
    /// The pass of its first command.
    pub pass: u64,
    /// The draws around it that it was held against.
    pub draws_around: u32,
    /// Whether it and those draws read something in common (reads alone do not stop an overlap).
    pub shares_reads: bool,
}

/// A command none of whose writes anything alive reads within the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeadCommand {
    pub frame: u32,
    pub command: u32,
    pub program: u64,
    pub pass: u64,
    /// True: every range it wrote was replaced within the frame. False: some of it was still there, unread, at
    /// the frame's end; a later frame or the screen may read it, so this is the weaker finding.
    pub overwritten: bool,
}

/// Why a pass is dead work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadWhy {
    /// Every program it runs is in the leave-out list.
    LeftOut,
    /// What it writes is read only by passes that are themselves dead.
    FeedsOnlyLeftOut,
}

/// A pass that is dead work given the launcher's leave-out list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeadPass {
    pub frame: u32,
    pub index: u16,
    pub name: u64,
    pub why: DeadWhy,
}

/// What [`analyse`] found, over every frame in the records, in frame order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Analysis {
    /// One per Barrier record and per queue wait, in the order the records came.
    pub barriers: Vec<BarrierVerdict>,
    pub overlaps: Vec<OverlapRun>,
    pub dead_commands: Vec<DeadCommand>,
    /// Empty unless [`Options::leave_out`] names programs.
    pub dead_passes: Vec<DeadPass>,
    /// Frames that hold commands but no Touch: their sync points are [`Verdict::Unknown`], and no overlap or
    /// dead work is reported for them.
    pub unjudged_frames: Vec<u32>,
}

impl Analysis {
    /// How many sync points were found needed and redundant.
    pub fn counts(&self) -> (usize, usize) {
        let count = |verdict| self.barriers.iter().filter(|b| b.verdict == verdict).count();
        (count(Verdict::Needed), count(Verdict::Redundant))
    }
}

/// What [`analyse_with`] takes besides the records.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options<'a> {
    /// Program hashes the launcher leaves out, for dead passes.
    pub leave_out: &'a [u64],
}

/// Analyses recorded frames: Command, Touch, Barrier, QueueEvent and Pass records in the order they were written
/// (other records are skipped). Frames are told apart by the records' frame numbers; a Touch belongs to the frame
/// of the last Command before it.
pub fn analyse(records: &[Record]) -> Analysis {
    analyse_with(records, &Options::default())
}

/// [`analyse`], with a leave-out list.
pub fn analyse_with(records: &[Record], options: &Options) -> Analysis {
    run(records, options, Model::Sound)
}

/// `records` without the Barrier records and queue waits `analysis` (of these same records) found redundant.
pub fn pruned(records: &[Record], analysis: &Analysis) -> Vec<Record> {
    let drop: HashSet<usize> =
        analysis.barriers.iter().filter(|b| b.verdict == Verdict::Redundant).map(|b| b.record).collect();
    records.iter().enumerate().filter(|(at, _)| !drop.contains(at)).map(|(_, record)| *record).collect()
}

/// How conflicts are found. `SameListOnly` is the deliberately broken interpreter the model test must catch: it
/// does not see a hazard between commands of different lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Model {
    Sound,
    #[cfg_attr(not(test), allow(dead_code))]
    SameListOnly,
}

/// One touch, as the interpreter holds it.
#[derive(Clone, Copy, Debug)]
struct Op {
    command: u32,
    list: u16,
    sub: u16,
    how: TouchHow,
    lo: u64,
    hi: u64,
}

impl Op {
    fn reads(&self) -> bool {
        self.how != TouchHow::Write
    }
    fn writes(&self) -> bool {
        self.how != TouchHow::Read
    }
    fn overlaps(&self, other: &Op) -> bool {
        self.lo < other.hi && other.lo < self.hi
    }
    fn same_subresource(&self, other: &Op) -> bool {
        self.sub == other.sub || self.sub == ALL_SUBRESOURCES || other.sub == ALL_SUBRESOURCES
    }
    /// Whether it touches subresource `atom` (`None`: the subresources no record names).
    fn on(&self, atom: Option<u16>) -> bool {
        self.sub == ALL_SUBRESOURCES || Some(self.sub) == atom
    }
}

/// What a sync point covers.
#[derive(Clone, Copy, Debug)]
enum Cover {
    All,
    /// A resource's subresource ([`ALL_SUBRESOURCES`]: all of them).
    Sub(u32, u16),
    /// Two whole resources (an aliasing barrier).
    Two(u32, u32),
}

/// A sync point's place in the frame: the command it stands before, then its order among those.
type At = (u32, u32);

struct Sync {
    at: At,
    cover: Cover,
    verdict: BarrierVerdict,
}

#[derive(Clone, Copy)]
struct Command {
    list: u16,
    kind: CommandKind,
    program: u64,
}

#[derive(Clone, Copy)]
struct Pass {
    index: u16,
    name: u64,
    first: u32,
    commands: u16,
}

#[derive(Default)]
struct Resource {
    /// Its touches, in command order.
    ops: Vec<Op>,
    /// The subresources its touches name one by one.
    atoms: Vec<u16>,
    /// Where sync points over the whole resource stand, and over each subresource.
    syncs_whole: Vec<At>,
    syncs_sub: HashMap<u16, Vec<At>>,
    /// The last kept sync point over the whole resource, and over each subresource.
    kept_whole: Option<At>,
    kept_sub: HashMap<u16, At>,
}

#[derive(Default)]
struct Frame {
    commands: BTreeMap<u32, Command>,
    resources: BTreeMap<u32, Resource>,
    syncs: Vec<Sync>,
    passes: Vec<Pass>,
    /// The command a queue wait recorded now would stand before.
    next_command: u32,
}

fn run(records: &[Record], options: &Options, model: Model) -> Analysis {
    let mut frames: BTreeMap<u32, Frame> = BTreeMap::new();
    let mut touches: BTreeMap<u32, Vec<(u32, Record)>> = BTreeMap::new();
    let mut touch_frame = 0u32;
    for (at, record) in records.iter().enumerate() {
        match *record {
            Record::Command { frame, index, list, kind, program, .. } => {
                let f = frames.entry(frame).or_default();
                f.commands.insert(index, Command { list, kind, program });
                f.next_command = f.next_command.max(index.saturating_add(1));
                touch_frame = frame;
            }
            Record::Touch { .. } => touches.entry(touch_frame).or_default().push((touch_frame, *record)),
            Record::Barrier { frame, before_command, list, origin, kind, resource, subresource, from, .. } => {
                let f = frames.entry(frame).or_default();
                let cover = match kind {
                    BarrierKind::FullWait => Cover::All,
                    BarrierKind::Aliasing if resource == 0 || from == 0 => Cover::All,
                    BarrierKind::Aliasing => Cover::Two(resource, from),
                    _ if resource == 0 => Cover::All,
                    _ => Cover::Sub(resource, subresource),
                };
                let seq = f.syncs.len() as u32;
                f.syncs.push(Sync {
                    at: (before_command, seq),
                    cover,
                    verdict: BarrierVerdict {
                        frame,
                        record: at,
                        before_command,
                        list,
                        queue: 0,
                        origin,
                        kind: SyncKind::Barrier(kind),
                        resource,
                        subresource,
                        verdict: Verdict::Redundant,
                        pair: None,
                        pair_resource: 0,
                        hazard: None,
                        pass: 0,
                    },
                });
            }
            Record::QueueEvent { frame, queue, kind: QueueEventKind::Wait, .. } => {
                let f = frames.entry(frame).or_default();
                let seq = f.syncs.len() as u32;
                let before_command = f.next_command;
                f.syncs.push(Sync {
                    at: (before_command, seq),
                    cover: Cover::All,
                    verdict: BarrierVerdict {
                        frame,
                        record: at,
                        before_command,
                        list: u16::MAX,
                        queue,
                        origin: Origin::Ours,
                        kind: SyncKind::QueueWait,
                        resource: 0,
                        subresource: ALL_SUBRESOURCES,
                        verdict: Verdict::Redundant,
                        pair: None,
                        pair_resource: 0,
                        hazard: None,
                        pass: 0,
                    },
                });
            }
            Record::Pass { frame, index, name, first_command, commands, .. } => {
                frames.entry(frame).or_default().passes.push(Pass { index, name, first: first_command, commands });
            }
            _ => {}
        }
    }
    for (frame, list) in touches {
        let f = frames.entry(frame).or_default();
        for (_, record) in list {
            let Record::Touch { command, resource, subresource, how, first, length } = record else { continue };
            let (lo, hi) =
                if length == 0 { (0, u64::MAX) } else { (u64::from(first), u64::from(first) + u64::from(length)) };
            let list = f.commands.get(&command).map_or(u16::MAX, |c| c.list);
            f.resources.entry(resource).or_default().ops.push(Op { command, list, sub: subresource, how, lo, hi });
        }
    }

    let mut analysis = Analysis::default();
    for (number, mut frame) in frames {
        frame.prepare();
        if frame.resources.is_empty() && !frame.commands.is_empty() {
            frame.syncs.iter_mut().for_each(|sync| sync.verdict.verdict = Verdict::Unknown);
            analysis.unjudged_frames.push(number);
        } else {
            frame.judge(model);
            frame.overlaps(number, &mut analysis.overlaps);
            frame.dead(number, options, &mut analysis);
        }
        analysis.barriers.extend(frame.syncs.iter().map(|sync| sync.verdict));
    }
    analysis.barriers.sort_by_key(|b| b.record);
    analysis
}

/// The first of `sorted` after `at`.
fn next_after(sorted: &[At], at: At) -> Option<At> {
    sorted.get(sorted.partition_point(|&other| other <= at)).copied()
}

fn earliest(a: Option<At>, b: Option<At>) -> Option<At> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Frame {
    fn pass_of(&self, command: u32) -> u64 {
        self.passes
            .iter()
            .find(|p| command >= p.first && command - p.first < u32::from(p.commands))
            // A barrier after a pass's last command still belongs to the frame's work around that pass.
            .or_else(|| self.passes.iter().filter(|p| p.first <= command).max_by_key(|p| p.first))
            .map_or(0, |p| p.name)
    }

    fn prepare(&mut self) {
        for resource in self.resources.values_mut() {
            resource.ops.sort_by_key(|op| op.command);
            let mut atoms: Vec<u16> = resource.ops.iter().map(|op| op.sub).filter(|&s| s != ALL_SUBRESOURCES).collect();
            atoms.sort_unstable();
            atoms.dedup();
            resource.atoms = atoms;
        }
        self.syncs.sort_by_key(|sync| sync.at);
        for sync in &self.syncs {
            let whole = |resources: &mut BTreeMap<u32, Resource>, id: u32| {
                if let Some(resource) = resources.get_mut(&id) {
                    resource.syncs_whole.push(sync.at);
                }
            };
            match sync.cover {
                Cover::All => {}
                Cover::Sub(id, ALL_SUBRESOURCES) => whole(&mut self.resources, id),
                Cover::Sub(id, sub) => {
                    if let Some(resource) = self.resources.get_mut(&id) {
                        resource.syncs_sub.entry(sub).or_default().push(sync.at);
                    }
                }
                Cover::Two(a, b) => {
                    whole(&mut self.resources, a);
                    if b != a {
                        whole(&mut self.resources, b);
                    }
                }
            }
        }
        let names: Vec<u64> = self.syncs.iter().map(|sync| self.pass_of(sync.verdict.before_command)).collect();
        for (sync, name) in self.syncs.iter_mut().zip(names) {
            sync.verdict.pass = name;
        }
    }

    /// Judges every sync point, in order.
    fn judge(&mut self, model: Model) {
        let everything: Vec<At> =
            self.syncs.iter().filter(|sync| matches!(sync.cover, Cover::All)).map(|sync| sync.at).collect();
        let mut kept_everything: Option<At> = None;
        for at in 0..self.syncs.len() {
            let (now, cover) = (self.syncs[at].at, self.syncs[at].cover);
            let next_everything = next_after(&everything, now);
            let mut found: Option<(u32, Op, Op)> = None;
            let mut look = |id: u32, resource: &Resource, sub: Option<u16>| {
                if found.is_some() {
                    return;
                }
                // `sub` None: every subresource, those named one by one and then the rest.
                let atoms: Vec<Option<u16>> = match sub {
                    Some(sub) => vec![Some(sub)],
                    None => resource.atoms.iter().map(|&s| Some(s)).chain([None]).collect(),
                };
                for atom in atoms {
                    let named = atom.and_then(|s| resource.kept_sub.get(&s).copied());
                    let since = kept_everything.max(resource.kept_whole).max(named);
                    let mut until = earliest(next_everything, next_after(&resource.syncs_whole, now));
                    if let Some(list) = atom.and_then(|sub| resource.syncs_sub.get(&sub)) {
                        until = earliest(until, next_after(list, now));
                    }
                    let from = since.map_or(0, |(before, _)| before);
                    let to = until.map_or(u32::MAX, |(before, _)| before);
                    let ops = &resource.ops;
                    let a = ops.partition_point(|op| op.command < from);
                    let b = ops.partition_point(|op| op.command < now.0);
                    // No sync point after this one: commands up to the last index count (`to` is not one of them
                    // only when a sync point stands there).
                    let c = if until.is_some() { ops.partition_point(|op| op.command < to) } else { ops.len() };
                    if a >= b || b >= c {
                        continue;
                    }
                    let earlier: Vec<Op> = ops[a..b].iter().filter(|op| op.on(atom)).copied().collect();
                    let later: Vec<Op> = ops[b..c].iter().filter(|op| op.on(atom)).copied().collect();
                    if let Some((x, y)) = conflict(&earlier, &later, model) {
                        found = Some((id, x, y));
                        return;
                    }
                }
            };
            match cover {
                Cover::All => {
                    for (&id, resource) in &self.resources {
                        look(id, resource, None);
                    }
                }
                Cover::Sub(id, sub) => {
                    if let Some(resource) = self.resources.get(&id) {
                        look(id, resource, (sub != ALL_SUBRESOURCES).then_some(sub));
                    }
                }
                Cover::Two(a, b) => {
                    for id in [a, b] {
                        if let Some(resource) = self.resources.get(&id) {
                            look(id, resource, None);
                        }
                    }
                }
            }
            let Some((id, x, y)) = found else { continue };
            let verdict = &mut self.syncs[at].verdict;
            verdict.verdict = Verdict::Needed;
            verdict.pair = Some((x.command, y.command));
            verdict.pair_resource = id;
            verdict.hazard = Some(if !x.writes() {
                Hazard::WriteAfterRead
            } else if y.reads() {
                Hazard::ReadAfterWrite
            } else {
                Hazard::WriteAfterWrite
            });
            match cover {
                Cover::All => kept_everything = Some(now),
                Cover::Sub(id, ALL_SUBRESOURCES) => self.keep_whole(id, now),
                Cover::Sub(id, sub) => {
                    if let Some(resource) = self.resources.get_mut(&id) {
                        resource.kept_sub.insert(sub, now);
                    }
                }
                Cover::Two(a, b) => {
                    self.keep_whole(a, now);
                    self.keep_whole(b, now);
                }
            }
        }
    }

    fn keep_whole(&mut self, id: u32, now: At) {
        if let Some(resource) = self.resources.get_mut(&id) {
            resource.kept_whole = Some(now);
        }
    }

    /// The touches of each command, by resource.
    fn by_command(&self) -> HashMap<u32, Vec<(u32, Op)>> {
        let mut map: HashMap<u32, Vec<(u32, Op)>> = HashMap::new();
        for (&id, resource) in &self.resources {
            for op in &resource.ops {
                map.entry(op.command).or_default().push((id, *op));
            }
        }
        map
    }

    fn overlaps(&self, number: u32, out: &mut Vec<OverlapRun>) {
        let is_dispatch = |c: &Command| matches!(c.kind, CommandKind::Dispatch | CommandKind::IndirectDispatch);
        let is_draw = |c: &Command| matches!(c.kind, CommandKind::Draw | CommandKind::IndirectDraw);
        let order: Vec<(u32, Command)> = self.commands.iter().map(|(&index, &c)| (index, c)).collect();
        // Runs of dispatches, as ranges of `order`.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        while at < order.len() {
            if is_dispatch(&order[at].1) {
                let start = at;
                while at < order.len() && is_dispatch(&order[at].1) {
                    at += 1;
                }
                runs.push((start, at));
            } else {
                at += 1;
            }
        }
        if runs.is_empty() {
            return;
        }
        let touches = self.by_command();
        let gather = |range: std::ops::Range<usize>, want: &dyn Fn(&Command) -> bool| {
            let mut by_resource: HashMap<u32, Vec<Op>> = HashMap::new();
            let mut commands = 0u32;
            for (index, command) in &order[range] {
                if !want(command) {
                    continue;
                }
                commands += 1;
                for (id, op) in touches.get(index).map_or(&[][..], Vec::as_slice) {
                    by_resource.entry(*id).or_default().push(*op);
                }
            }
            (by_resource, commands)
        };
        for (which, &(start, end)) in runs.iter().enumerate() {
            let before = if which == 0 { 0 } else { runs[which - 1].1 };
            let after = runs.get(which + 1).map_or(order.len(), |next| next.0);
            let (mine, _) = gather(start..end, &is_dispatch);
            let (mut around, mut draws) = gather(before..start, &is_draw);
            let (behind, more) = gather(end..after, &is_draw);
            draws += more;
            for (id, ops) in behind {
                around.entry(id).or_default().extend(ops);
            }
            if draws == 0 {
                continue;
            }
            let (mut conflicts, mut shares_reads) = (false, false);
            'resources: for (id, ops) in &mine {
                let Some(theirs) = around.get(id) else { continue };
                for x in ops {
                    for y in theirs {
                        if x.same_subresource(y) && x.overlaps(y) {
                            if x.writes() || y.writes() {
                                conflicts = true;
                                break 'resources;
                            }
                            shares_reads = true;
                        }
                    }
                }
            }
            if !conflicts {
                out.push(OverlapRun {
                    frame: number,
                    first_command: order[start].0,
                    commands: (end - start) as u32,
                    pass: self.pass_of(order[start].0),
                    draws_around: draws,
                    shares_reads,
                });
            }
        }
    }

    /// Who reads what the write `ops[at]` left, until it is replaced. `reader` is called for each reading
    /// command and returns true to stop. Returns whether every byte of it was replaced within the frame.
    fn readers_of(ops: &[Op], at: usize, mut reader: impl FnMut(u32) -> bool) -> bool {
        let write = ops[at];
        let mut live: Vec<(u64, u64)> = vec![(write.lo, write.hi)];
        for other in &ops[at + 1..] {
            if other.command == write.command || !other.same_subresource(&write) {
                continue;
            }
            if !live.iter().any(|&(lo, hi)| other.lo < hi && lo < other.hi) {
                continue;
            }
            if other.reads() && reader(other.command) {
                return false;
            }
            // Only a plain write replaces, and only over the write's own subresources.
            if other.how == TouchHow::Write && (other.sub == write.sub || other.sub == ALL_SUBRESOURCES) {
                let mut rest = Vec::with_capacity(live.len() + 1);
                for (lo, hi) in live {
                    if other.lo > lo {
                        rest.push((lo, hi.min(other.lo)));
                    }
                    if other.hi < hi {
                        rest.push((lo.max(other.hi), hi));
                    }
                }
                rest.retain(|&(lo, hi)| lo < hi);
                live = rest;
                if live.is_empty() {
                    return true;
                }
            }
        }
        false
    }

    fn dead(&self, number: u32, options: &Options, analysis: &mut Analysis) {
        // Where each command's writes are: (resource, place in its ops).
        let mut writes: BTreeMap<u32, Vec<(u32, usize)>> = BTreeMap::new();
        for (&id, resource) in &self.resources {
            for (at, op) in resource.ops.iter().enumerate() {
                if op.writes() {
                    writes.entry(op.command).or_default().push((id, at));
                }
            }
        }
        // Readers are later commands, so one pass from the frame's end settles each command.
        let mut dead: HashSet<u32> = HashSet::new();
        let mut found: Vec<DeadCommand> = Vec::new();
        for (&command, places) in writes.iter().rev() {
            let mut alive = false;
            let mut overwritten = true;
            for &(id, at) in places {
                let replaced = Self::readers_of(&self.resources[&id].ops, at, |reader| {
                    alive |= !dead.contains(&reader);
                    alive
                });
                if alive {
                    break;
                }
                overwritten &= replaced;
            }
            if !alive {
                dead.insert(command);
                found.push(DeadCommand {
                    frame: number,
                    command,
                    program: self.commands.get(&command).map_or(0, |c| c.program),
                    pass: self.pass_of(command),
                    overwritten,
                });
            }
        }
        found.reverse();
        analysis.dead_commands.extend(found);

        if options.leave_out.is_empty() || self.passes.is_empty() {
            return;
        }
        let left: HashSet<u64> = options.leave_out.iter().copied().collect();
        let pass_at = |command: u32| {
            self.passes.iter().position(|p| command >= p.first && command - p.first < u32::from(p.commands))
        };
        let mut why: Vec<Option<DeadWhy>> = self
            .passes
            .iter()
            .map(|p| {
                let mut programs = (p.first..p.first.saturating_add(u32::from(p.commands)))
                    .filter_map(|c| self.commands.get(&c))
                    .map(|c| c.program)
                    .peekable();
                (programs.peek().is_some() && programs.all(|program| left.contains(&program)))
                    .then_some(DeadWhy::LeftOut)
            })
            .collect();
        // For each pass: the passes that read what it writes, and whether any write of it reaches the frame's
        // end with no reader at all (then nothing can be said of it).
        let mut feeds: Vec<HashSet<usize>> = vec![HashSet::new(); self.passes.len()];
        let mut unknown = vec![false; self.passes.len()];
        for (&command, places) in &writes {
            let Some(pass) = pass_at(command) else { continue };
            for &(id, at) in places {
                let mut any = false;
                let replaced = Self::readers_of(&self.resources[&id].ops, at, |reader| {
                    any = true;
                    match pass_at(reader) {
                        Some(other) if other != pass => {
                            feeds[pass].insert(other);
                        }
                        Some(_) => {}
                        None => unknown[pass] = true,
                    }
                    false
                });
                unknown[pass] |= !replaced && !any;
            }
        }
        loop {
            let mut changed = false;
            for pass in 0..self.passes.len() {
                if why[pass].is_none()
                    && !unknown[pass]
                    && !feeds[pass].is_empty()
                    && feeds[pass].iter().all(|&other| why[other].is_some())
                {
                    why[pass] = Some(DeadWhy::FeedsOnlyLeftOut);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (pass, why) in self.passes.iter().zip(why) {
            if let Some(why) = why {
                analysis.dead_passes.push(DeadPass { frame: number, index: pass.index, name: pass.name, why });
            }
        }
    }
}

/// A conflicting pair between the touches before a sync point and those after it: the first later touch that
/// has one, with an earlier touch it meets.
fn conflict(earlier: &[Op], later: &[Op], model: Model) -> Option<(Op, Op)> {
    if earlier.is_empty() || later.is_empty() {
        return None;
    }
    if model == Model::SameListOnly || earlier.len() <= 8 {
        return later.iter().find_map(|y| {
            earlier
                .iter()
                .find(|x| {
                    x.overlaps(y) && (x.writes() || y.writes()) && (model == Model::Sound || x.list == y.list)
                })
                .map(|x| (*x, *y))
        });
    }
    // Sorted by start, with the furthest end so far: the touch that reaches furthest among those starting
    // before a range's end overlaps it if any does.
    let reach = |ops: Vec<Op>| {
        let mut ops = ops;
        ops.sort_by_key(|op| op.lo);
        let mut best: Vec<Op> = Vec::with_capacity(ops.len());
        for op in &ops {
            best.push(match best.last() {
                Some(last) if last.hi >= op.hi => *last,
                _ => *op,
            });
        }
        (ops, best)
    };
    let all = reach(earlier.to_vec());
    let writers = reach(earlier.iter().filter(|op| op.writes()).copied().collect());
    later.iter().find_map(|y| {
        let (ops, best) = if y.writes() { &all } else { &writers };
        let before = ops.partition_point(|op| op.lo < y.hi);
        let x = best.get(before.checked_sub(1)?)?;
        (x.hi > y.lo).then_some((*x, *y))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator (xorshift64*), so the model tests need no crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn mix(a: u64, b: u64) -> u64 {
        let mut x = a ^ b.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 31;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 29;
        x.wrapping_mul(0x94D0_49BB_1331_11EB) ^ (x >> 32)
    }

    /// The reference's world: a few resources, each with the subresources records name and one more that no
    /// record names, each subresource a few units long.
    const RESOURCES: u32 = 3;
    const NAMED_SUBS: u16 = 2;
    const UNITS: u32 = 6;

    /// What every read saw and what every cell held at the end, keyed so two runs compare.
    type Seen = BTreeMap<(u32, u32, u16, u32), u64>;

    /// The reference serial executor. It knows nothing of the interpreter: it walks the records in order and
    /// keeps, per unit of every subresource, a value and the touches since the last sync point over that unit.
    /// Work between two sync points is not ordered against itself, so a read sees a value made of the unit's
    /// value at the last sync point and every other command that wrote it since or will before the next; a sync
    /// point folds the writers into the unit's value. Two runs agree exactly when the same conflicting pairs
    /// are separated in both.
    fn execute(records: &[Record]) -> Seen {
        #[derive(Clone, Default)]
        struct Cell {
            value: u64,
            /// (command, reads, writes) since the last sync point.
            open: Vec<(u32, bool, bool)>,
        }
        fn close(key: (u32, u16, u32), cell: &mut Cell, seen: &mut Seen) {
            let mut writers: Vec<u32> = cell.open.iter().filter(|t| t.2).map(|t| t.0).collect();
            writers.sort_unstable();
            writers.dedup();
            for &(command, reads, _) in &cell.open {
                if reads {
                    let others = writers.iter().filter(|&&w| w != command);
                    let value = others.fold(cell.value, |v, &w| mix(v, u64::from(w) + 1));
                    seen.insert((command, key.0, key.1, key.2), value);
                }
            }
            if !writers.is_empty() {
                cell.value = writers.iter().fold(mix(cell.value, 0), |v, &w| mix(v, u64::from(w) + 1));
            }
            cell.open.clear();
        }
        let mut cells: BTreeMap<(u32, u16, u32), Cell> = BTreeMap::new();
        for resource in 1..=RESOURCES {
            for sub in 0..=NAMED_SUBS {
                for unit in 0..UNITS {
                    let value = mix(u64::from(resource) << 32 | u64::from(sub) << 16 | u64::from(unit), 7);
                    cells.insert((resource, sub, unit), Cell { value, open: Vec::new() });
                }
            }
        }
        let mut seen = Seen::new();
        // The frame as a sequence: sync points stand before the command they name, in record order.
        let mut steps: Vec<((u32, u8, usize), Record)> = Vec::new();
        let mut next_command = 0u32;
        for (at, record) in records.iter().enumerate() {
            match *record {
                Record::Command { index, .. } => next_command = next_command.max(index + 1),
                Record::Touch { command, .. } => steps.push(((command, 1, at), *record)),
                Record::Barrier { before_command, .. } => steps.push(((before_command, 0, at), *record)),
                Record::QueueEvent { kind: QueueEventKind::Wait, .. } => steps.push(((next_command, 0, at), *record)),
                _ => {}
            }
        }
        steps.sort_by_key(|step| step.0);
        for (_, record) in steps {
            match record {
                Record::Touch { command, resource, subresource, how, first, length } => {
                    for (key, cell) in cells.iter_mut() {
                        let on_sub = subresource == ALL_SUBRESOURCES || subresource == key.1;
                        let on_unit = length == 0 || (key.2 >= first && key.2 < first + length);
                        if key.0 == resource && on_sub && on_unit {
                            cell.open.push((command, how != TouchHow::Write, how != TouchHow::Read));
                        }
                    }
                }
                Record::Barrier { kind, resource, subresource, from, .. } => {
                    for (key, cell) in cells.iter_mut() {
                        let covered = match kind {
                            BarrierKind::FullWait => true,
                            BarrierKind::Aliasing => resource == 0 || from == 0 || key.0 == resource || key.0 == from,
                            _ => {
                                resource == 0
                                    || (key.0 == resource
                                        && (subresource == ALL_SUBRESOURCES || subresource == key.1))
                            }
                        };
                        if covered {
                            close(*key, cell, &mut seen);
                        }
                    }
                }
                _ => {
                    for (key, cell) in cells.iter_mut() {
                        close(*key, cell, &mut seen);
                    }
                }
            }
        }
        // The frame's end reads everything: what the cells hold is what the frame made.
        for (key, cell) in cells.iter_mut() {
            close(*key, cell, &mut seen);
            seen.insert((u32::MAX, key.0, key.1, key.2), cell.value);
        }
        seen
    }

    /// One seeded frame: commands over a few lists, each with touches, and sync points of every kind between.
    fn random_frame(seed: u64) -> Vec<Record> {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut records = Vec::new();
        let commands = 4 + rng.below(14) as u32;
        let lists = 1 + rng.below(3) as u16;
        let sub = |rng: &mut Rng| match rng.below(4) {
            0 => ALL_SUBRESOURCES,
            _ => rng.below(u64::from(NAMED_SUBS)) as u16,
        };
        for index in 0..commands {
            let list = rng.below(u64::from(lists)) as u16;
            for _ in 0..rng.below(3) {
                let resource = 1 + rng.below(u64::from(RESOURCES)) as u32;
                let (kind, resource, from) = match rng.below(12) {
                    0 => (BarrierKind::FullWait, 0, 0),
                    1 => (BarrierKind::Aliasing, resource, 1 + rng.below(u64::from(RESOURCES)) as u32),
                    2 => (BarrierKind::Aliasing, 0, 0),
                    3 => (BarrierKind::Uav, 0, 0),
                    4 | 5 => (BarrierKind::Uav, resource, 0),
                    _ => (BarrierKind::Transition, resource, 4),
                };
                records.push(Record::Barrier {
                    frame: 3,
                    before_command: index,
                    list,
                    origin: if rng.below(2) == 0 { Origin::Title } else { Origin::Ours },
                    kind,
                    resource,
                    subresource: sub(&mut rng),
                    from,
                    to: 8,
                });
            }
            if rng.below(9) == 0 {
                let kind = [QueueEventKind::Wait, QueueEventKind::Signal, QueueEventKind::Present][rng.below(3) as usize];
                records.push(Record::QueueEvent { frame: 3, queue: 0, kind, value: u64::from(index) });
            }
            let kind = [CommandKind::Draw, CommandKind::Dispatch, CommandKind::Copy][rng.below(3) as usize];
            records.push(Record::Command { frame: 3, index, list, kind, program: rng.below(5), origin: Origin::Title });
            for _ in 0..1 + rng.below(3) {
                let (first, length) = match rng.below(3) {
                    0 => (0, 0),
                    _ => {
                        let first = rng.below(u64::from(UNITS)) as u32;
                        (first, 1 + rng.below(u64::from(UNITS - first)) as u32)
                    }
                };
                records.push(Record::Touch {
                    command: index,
                    resource: 1 + rng.below(u64::from(RESOURCES)) as u32,
                    subresource: sub(&mut rng),
                    how: [TouchHow::Read, TouchHow::Write, TouchHow::ReadWrite][rng.below(3) as usize],
                    first,
                    length,
                });
            }
        }
        records
    }

    const SEEDS: u64 = 4000;

    /// The model test's first half: with every sync point the interpreter calls redundant removed, every read
    /// (and the frame's end) sees what it saw with all of them in place.
    #[test]
    fn removing_every_redundant_sync_point_changes_no_read() {
        let mut removed = 0;
        for seed in 0..SEEDS {
            let frame = random_frame(seed);
            let analysis = analyse(&frame);
            let pruned = pruned(&frame, &analysis);
            removed += frame.len() - pruned.len();
            assert_eq!(execute(&frame), execute(&pruned), "seed {seed}");
        }
        assert!(removed > SEEDS as usize, "the frames must hold redundant sync points to remove: {removed}");
    }

    /// The second half: after that, removing any one sync point it calls needed changes at least one read. Each
    /// needed one, in every seed, not just somewhere.
    #[test]
    fn removing_any_needed_sync_point_changes_a_read() {
        let mut needed = 0;
        for seed in 0..SEEDS {
            let frame = random_frame(seed);
            let analysis = analyse(&frame);
            let kept = pruned(&frame, &analysis);
            let reference = execute(&kept);
            for verdict in analysis.barriers.iter().filter(|b| b.verdict == Verdict::Needed) {
                needed += 1;
                let gone = frame[verdict.record];
                let mut one = false;
                let without: Vec<Record> = kept
                    .iter()
                    .filter(|&&r| !(r == gone && !std::mem::replace(&mut one, true)))
                    .copied()
                    .collect();
                assert_eq!(without.len() + 1, kept.len());
                assert_ne!(execute(&without), reference, "seed {seed}, record {}", verdict.record);
            }
        }
        assert!(needed > SEEDS as usize, "the frames must hold needed sync points: {needed}");
    }

    /// Records equal to one another (two barriers alike before one command) are judged one by one: the test above
    /// drops "the first equal record", which is only right if a kept twin is never the earlier of two.
    #[test]
    fn of_two_barriers_alike_the_later_is_the_needed_one() {
        let barrier = Record::Barrier {
            frame: 0,
            before_command: 1,
            list: 0,
            origin: Origin::Ours,
            kind: BarrierKind::Uav,
            resource: 5,
            subresource: ALL_SUBRESOURCES,
            from: 0,
            to: 0,
        };
        let frame = [command(0, 0), touch(0, 5, TouchHow::Write), barrier, barrier, command(1, 0), touch(1, 5, TouchHow::Read)];
        let analysis = analyse(&frame);
        assert_eq!(analysis.barriers[0].verdict, Verdict::Redundant);
        assert_eq!(analysis.barriers[1].verdict, Verdict::Needed);
        assert_eq!(analysis.barriers[1].pair, Some((0, 1)));
        assert_eq!(analysis.barriers[1].hazard, Some(Hazard::ReadAfterWrite));
        assert_eq!(analysis.barriers[1].pair_resource, 5);
    }

    /// The negative control: an interpreter that does not see a read after a write on another list calls needed
    /// barriers redundant, and the model test's first half catches it.
    #[test]
    fn an_interpreter_blind_across_lists_is_caught() {
        let caught = (0..SEEDS).any(|seed| {
            let frame = random_frame(seed);
            let broken = run(&frame, &Options::default(), Model::SameListOnly);
            execute(&frame) != execute(&pruned(&frame, &broken))
        });
        assert!(caught);
        // And on the plainest case: written on list 0, barrier and read on list 1.
        let frame = [
            command(0, 0),
            touch(0, 2, TouchHow::Write),
            transition(1, 1, 2),
            command(1, 1),
            touch(1, 2, TouchHow::Read),
        ];
        assert_eq!(analyse(&frame).barriers[0].verdict, Verdict::Needed);
        let broken = run(&frame, &Options::default(), Model::SameListOnly);
        assert_eq!(broken.barriers[0].verdict, Verdict::Redundant);
        assert_ne!(execute(&frame), execute(&pruned(&frame, &broken)));
    }

    /// The sorted search finds a conflict exactly when the plain pairwise one does.
    #[test]
    fn the_sorted_search_agrees_with_the_pairwise_one() {
        let mut rng = Rng(77);
        for _ in 0..3000 {
            let ops = |n: u64, rng: &mut Rng| -> Vec<Op> {
                (0..n)
                    .map(|command| {
                        let lo = rng.below(60);
                        Op {
                            command: command as u32,
                            list: 0,
                            sub: 0,
                            how: [TouchHow::Read, TouchHow::Read, TouchHow::Write, TouchHow::ReadWrite]
                                [rng.below(4) as usize],
                            lo,
                            hi: lo + 1 + rng.below(4),
                        }
                    })
                    .collect()
            };
            let earlier = ops(9 + rng.below(12), &mut rng);
            let later = ops(1 + rng.below(6), &mut rng);
            let plain = later
                .iter()
                .any(|y| earlier.iter().any(|x| x.overlaps(y) && (x.writes() || y.writes())));
            let found = conflict(&earlier, &later, Model::Sound);
            assert_eq!(found.is_some(), plain);
            if let Some((x, y)) = found {
                assert!(x.overlaps(&y) && (x.writes() || y.writes()));
            }
        }
    }

    fn command(index: u32, list: u16) -> Record {
        Record::Command { frame: 0, index, list, kind: CommandKind::Draw, program: 0, origin: Origin::Title }
    }
    fn kinded(index: u32, kind: CommandKind, program: u64) -> Record {
        Record::Command { frame: 0, index, list: 0, kind, program, origin: Origin::Title }
    }
    fn touch(command: u32, resource: u32, how: TouchHow) -> Record {
        Record::Touch { command, resource, subresource: 0, how, first: 0, length: 0 }
    }
    fn ranged(command: u32, resource: u32, how: TouchHow, first: u32, length: u32) -> Record {
        Record::Touch { command, resource, subresource: 0, how, first, length }
    }
    fn transition(before_command: u32, list: u16, resource: u32) -> Record {
        Record::Barrier {
            frame: 0,
            before_command,
            list,
            origin: Origin::Title,
            kind: BarrierKind::Transition,
            resource,
            subresource: 0,
            from: 4,
            to: 128,
        }
    }

    #[test]
    fn a_barrier_on_another_resource_or_range_is_redundant() {
        let frame = [
            command(0, 0),
            touch(0, 1, TouchHow::Write),
            ranged(0, 3, TouchHow::Write, 0, 16),
            transition(1, 0, 2),
            transition(1, 0, 3),
            command(1, 0),
            touch(1, 1, TouchHow::Read),
            ranged(1, 3, TouchHow::Read, 16, 16),
        ];
        let analysis = analyse(&frame);
        // Resource 2 is not touched; resource 3 is written and read in ranges that do not meet.
        assert_eq!(analysis.counts(), (0, 2));
        assert!(analysis.barriers.iter().all(|b| b.pair.is_none() && b.origin == Origin::Title));
    }

    #[test]
    fn reads_on_both_sides_need_no_barrier_but_a_write_after_a_read_does() {
        let reads = [command(0, 0), touch(0, 1, TouchHow::Read), transition(1, 0, 1), command(1, 0), touch(1, 1, TouchHow::Read)];
        assert_eq!(analyse(&reads).counts(), (0, 1));
        let write = [command(0, 0), touch(0, 1, TouchHow::Read), transition(1, 0, 1), command(1, 0), touch(1, 1, TouchHow::Write)];
        let analysis = analyse(&write);
        assert_eq!(analysis.barriers[0].hazard, Some(Hazard::WriteAfterRead));
        let both = [command(0, 0), touch(0, 1, TouchHow::Write), transition(1, 0, 1), command(1, 0), touch(1, 1, TouchHow::Write)];
        assert_eq!(analyse(&both).barriers[0].hazard, Some(Hazard::WriteAfterWrite));
    }

    #[test]
    fn a_queue_wait_is_judged_like_a_full_wait() {
        let wait = Record::QueueEvent { frame: 0, queue: 2, kind: QueueEventKind::Wait, value: 9 };
        let signal = Record::QueueEvent { frame: 0, queue: 2, kind: QueueEventKind::Signal, value: 9 };
        let frame = [command(0, 0), touch(0, 1, TouchHow::Write), signal, wait, wait, command(1, 1), touch(1, 1, TouchHow::Read)];
        let analysis = analyse(&frame);
        assert_eq!(analysis.barriers.len(), 2, "a signal is not a sync point");
        assert_eq!(analysis.barriers[0].verdict, Verdict::Redundant);
        assert_eq!(analysis.barriers[1].verdict, Verdict::Needed);
        assert_eq!(analysis.barriers[1].kind, SyncKind::QueueWait);
        assert_eq!((analysis.barriers[1].queue, analysis.barriers[1].before_command), (2, 1));
    }

    /// Frames in one slice are judged apart: a write in one frame makes no barrier of the next needed.
    #[test]
    fn frames_are_judged_apart() {
        let mut frame = vec![command(0, 0), touch(0, 1, TouchHow::Write)];
        frame.push(Record::Command { frame: 1, index: 0, list: 0, kind: CommandKind::Draw, program: 0, origin: Origin::Title });
        frame.push(Record::Barrier {
            frame: 1,
            before_command: 1,
            list: 0,
            origin: Origin::Ours,
            kind: BarrierKind::Transition,
            resource: 1,
            subresource: 0,
            from: 0,
            to: 0,
        });
        frame.push(Record::Command { frame: 1, index: 1, list: 0, kind: CommandKind::Draw, program: 0, origin: Origin::Title });
        frame.push(touch(1, 1, TouchHow::Read));
        let analysis = analyse(&frame);
        assert_eq!(analysis.barriers[0].frame, 1);
        assert_eq!(analysis.barriers[0].verdict, Verdict::Redundant);
    }

    /// A frame whose records hold no Touch (a run's own records) is not judged: no barrier of it is called
    /// redundant for want of knowing what its commands touch.
    #[test]
    fn a_frame_without_touches_is_not_judged() {
        let frame = [command(0, 0), transition(1, 0, 1), command(1, 0)];
        let analysis = analyse(&frame);
        assert_eq!(analysis.barriers[0].verdict, Verdict::Unknown);
        assert_eq!(analysis.unjudged_frames, [0]);
        assert_eq!(analysis.counts(), (0, 0));
        assert_eq!(pruned(&frame, &analysis).len(), frame.len(), "nothing is pruned on no evidence");
        assert!(analysis.overlaps.is_empty() && analysis.dead_commands.is_empty());
    }

    #[test]
    fn a_pass_name_does_not_depend_on_order_or_repeats() {
        let name = pass_name(&[3, 1, 2]);
        assert_eq!(name, pass_name(&[1, 2, 3]));
        assert_eq!(name, pass_name(&[2, 2, 3, 1, 1, 3]));
        assert_ne!(name, pass_name(&[1, 2]));
        assert_ne!(name, pass_name(&[1, 2, 4]));
        assert_ne!(pass_name(&[]), pass_name(&[0]));
        // Over seeded sets: any shuffle with repeats names the same pass.
        let mut rng = Rng(5);
        for _ in 0..2000 {
            let programs: Vec<u64> = (0..1 + rng.below(8)).map(|_| rng.next()).collect();
            let mut shuffled = programs.clone();
            for at in (1..shuffled.len()).rev() {
                shuffled.swap(at, rng.below(at as u64 + 1) as usize);
            }
            shuffled.push(programs[rng.below(programs.len() as u64) as usize]);
            assert_eq!(pass_name(&programs), pass_name(&shuffled));
        }
        // The name is the spec's: the hash's first 8 bytes over the prefix and the sorted hashes.
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"victory-re pass 1");
        hasher.update(&1u64.to_le_bytes());
        hasher.update(&2u64.to_le_bytes());
        assert_eq!(pass_name(&[2, 1]).to_le_bytes(), hasher.finalize().as_bytes()[..8]);
    }

    #[test]
    fn a_barrier_carries_its_pass() {
        let name = pass_name(&[7]);
        let frame = [
            Record::Pass { frame: 0, index: 0, queue: 0, name: 1, first_command: 0, commands: 1, targets: 0 },
            Record::Pass { frame: 0, index: 1, queue: 0, name, first_command: 1, commands: 1, targets: 0 },
            command(0, 0),
            transition(1, 0, 1),
            command(1, 0),
        ];
        assert_eq!(analyse(&frame).barriers[0].pass, name);
    }

    #[test]
    fn dispatches_that_share_nothing_written_with_the_draws_around_them_may_overlap() {
        let frame = [
            kinded(0, CommandKind::Draw, 1),
            touch(0, 1, TouchHow::ReadWrite),
            touch(0, 9, TouchHow::Read),
            kinded(1, CommandKind::Dispatch, 2),
            touch(1, 2, TouchHow::Write),
            touch(1, 9, TouchHow::Read),
            kinded(2, CommandKind::IndirectDispatch, 2),
            touch(2, 2, TouchHow::ReadWrite),
            kinded(3, CommandKind::Draw, 1),
            touch(3, 1, TouchHow::ReadWrite),
            // A second run, which the draw after it reads: no candidate.
            kinded(4, CommandKind::Dispatch, 3),
            touch(4, 4, TouchHow::Write),
            kinded(5, CommandKind::Draw, 1),
            touch(5, 4, TouchHow::Read),
        ];
        let analysis = analyse(&frame);
        assert_eq!(analysis.overlaps.len(), 1);
        let run = analysis.overlaps[0];
        assert_eq!((run.first_command, run.commands, run.draws_around, run.shares_reads), (1, 2, 2, true));
    }

    #[test]
    fn work_nothing_reads_is_dead_and_work_something_reads_is_not() {
        let frame = [
            // 0 writes resource 1; 1 replaces it unread: 0 is dead, replaced.
            kinded(0, CommandKind::Copy, 0),
            touch(0, 1, TouchHow::Write),
            kinded(1, CommandKind::Clear, 0),
            touch(1, 1, TouchHow::Write),
            // 2 draws over it (keeps what it does not cover) and 3 reads it, but 3 turns out dead (below), and
            // nothing else reads resource 1: 1 and 2 are dead too, through the chain.
            kinded(2, CommandKind::Draw, 5),
            touch(2, 1, TouchHow::ReadWrite),
            kinded(3, CommandKind::Draw, 6),
            touch(3, 1, TouchHow::Read),
            touch(3, 2, TouchHow::ReadWrite),
            // 4 reads resource 2 and writes resource 3, which nothing reads: 4 is dead, and so 3 is, whose only
            // reader it was; neither was replaced.
            kinded(4, CommandKind::Dispatch, 7),
            touch(4, 2, TouchHow::Read),
            touch(4, 3, TouchHow::Write),
            // 5 writes half of resource 4, 6 reads the other half, 7 replaces 5's half: 5 is dead.
            kinded(5, CommandKind::Copy, 0),
            ranged(5, 4, TouchHow::Write, 0, 8),
            kinded(6, CommandKind::Draw, 8),
            ranged(6, 4, TouchHow::Read, 8, 8),
            kinded(7, CommandKind::Copy, 0),
            ranged(7, 4, TouchHow::Write, 0, 4),
            kinded(8, CommandKind::Copy, 0),
            ranged(8, 4, TouchHow::Write, 4, 4),
        ];
        let dead: Vec<(u32, bool)> = analyse(&frame).dead_commands.iter().map(|d| (d.command, d.overwritten)).collect();
        assert_eq!(
            dead,
            [(0, true), (1, false), (2, false), (3, false), (4, false), (5, true), (7, false), (8, false)]
        );
    }

    #[test]
    fn a_read_by_live_work_keeps_its_writers_alive() {
        let frame = [
            kinded(0, CommandKind::Clear, 0),
            touch(0, 1, TouchHow::Write),
            kinded(1, CommandKind::Draw, 5),
            touch(1, 1, TouchHow::ReadWrite),
            // A command that writes nothing recorded is taken as alive: what it does with what it reads is not known.
            kinded(2, CommandKind::Draw, 6),
            touch(2, 1, TouchHow::Read),
        ];
        assert!(analyse(&frame).dead_commands.is_empty());
    }

    #[test]
    fn passes_left_out_and_passes_that_feed_only_them() {
        let pass = |index: u16, first_command: u32| Record::Pass {
            frame: 0,
            index,
            queue: 0,
            name: u64::from(index) + 100,
            first_command,
            commands: 1,
            targets: 0,
        };
        let frame = [
            pass(0, 0),
            pass(1, 1),
            pass(2, 2),
            pass(3, 3),
            // Pass 0 writes resource 1, read only by pass 1; pass 1 writes resource 2, read only by pass 2, whose
            // program is left out. Pass 3 writes resource 3, which nothing reads within the frame.
            kinded(0, CommandKind::Dispatch, 10),
            touch(0, 1, TouchHow::Write),
            kinded(1, CommandKind::Dispatch, 11),
            touch(1, 1, TouchHow::Read),
            touch(1, 2, TouchHow::Write),
            kinded(2, CommandKind::Draw, 12),
            touch(2, 2, TouchHow::Read),
            touch(2, 5, TouchHow::ReadWrite),
            kinded(3, CommandKind::Draw, 13),
            touch(3, 3, TouchHow::ReadWrite),
        ];
        assert!(analyse(&frame).dead_passes.is_empty(), "nothing without a leave-out list");
        let found = analyse_with(&frame, &Options { leave_out: &[12] }).dead_passes;
        let found: Vec<(u16, DeadWhy)> = found.iter().map(|p| (p.index, p.why)).collect();
        assert_eq!(found, [(0, DeadWhy::FeedsOnlyLeftOut), (1, DeadWhy::FeedsOnlyLeftOut), (2, DeadWhy::LeftOut)]);
    }
}
