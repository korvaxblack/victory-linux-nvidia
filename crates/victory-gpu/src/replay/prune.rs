//! The replay proof of the hazard interpreter (`victory_re::hazard`, component D of the reverse-engineering
//! harness): a captured frame is turned into the harness's frame records, its barriers are judged, the ones
//! found redundant are taken out of a copy of the capture, and both are played and their results compared bit
//! for bit ([`check`]).
//!
//! A capture holds everything a frame's commands touch (what every descriptor slot holds, every root signature,
//! every address), so the touches here are whole; a run's own records (`crate::re_frame`) hold none, and their
//! barriers are left unjudged. Where the capture cannot say what a command touches (an address in no buffer it
//! knows, a list that was not recorded, an indirect signature that binds views), [`Derived::unknown`] counts it
//! and [`plan`] removes nothing.
//!
//! A root signature may let its shaders index the descriptor heaps directly (`ResourceDescriptorHeap[i]`, the
//! flag `CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED`); every shader our layer translates does. Which slots such a shader
//! reads is in its code and its constants, which the capture does not take apart, so a command run with such a
//! root signature is taken to touch every view of the heaps bound then: it reads what any view shows and
//! writes what any writing view shows ([`Reach`]). Before 2026-12-04 these commands were taken to touch only
//! what tables, root views and targets named, and the barriers between two dispatches that pass a texture from
//! one to the other through the heap were called redundant: the owner's replay proof of one frame found 145
//! written subresources different without them.
//!
//! A transition barrier is more than a wait: it sets the state the next use needs. So a transition the
//! interpreter calls redundant is only taken out when nothing uses its resource before the next transition of
//! the same subresources, which then starts from the state the removed one started from, and only when that
//! next one starts from the state the removed one set (where it does not, something the barriers do not show
//! changed the state between, as the decay at a submission's end does). The others stay, and are counted
//! ([`Plan::kept_for_state`]).
//!
//! An aliasing barrier stays whatever its verdict: it stands between the touches of two resources that share
//! memory, which the records hold as touches of two resources and the interpreter does not set against each
//! other.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use victory_re::hazard::{self, ALL_SUBRESOURCES, Analysis, SyncKind, Verdict};
use victory_re::{BarrierKind, CommandKind, Origin, Record, TouchHow};

use super::play::{self, Options, Player};
use super::wire::{self, ALL, Barrier, Cmd, Frame, Loc, MISSING, NONE, Slot, Va, Wire, slot};

/// Ids of a capture's resources are host-only ids in the records (§2.2, type 22): the top bit is set.
pub const HOST: u32 = 1 << 31;
/// More touches than this in one frame are not held in memory: the frame is not judged.
const MOST_TOUCHES: usize = 24 << 20;

/// Where a barrier lies in a capture: its list, the command in it, and its place in that command's barriers
/// (`u32::MAX`: the command is a global wait).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Site {
    pub list: u32,
    pub command: u32,
    pub barrier: u32,
}

/// A capture as frame records.
pub struct Derived {
    /// Command, Touch, Barrier, IndirectArgs and Pass records, in the order the frame runs.
    pub records: Vec<Record>,
    /// For each Barrier record (by its place in `records`), where it lies in the capture.
    pub sites: Vec<(usize, Site)>,
    /// What could not be said of the frame's touches; above 0 the verdicts are not to be acted on.
    pub unknown: u32,
    /// For each command that may index the descriptor heaps directly (by the place of its Command record in
    /// `records`): what the heaps bound then show. Its Touch records hold only a part of this (see
    /// [`Deriver::through_heaps`]); whether such a command uses a resource is asked here.
    pub reaches: Vec<(usize, Arc<Reach>)>,
}

/// What the views of descriptor heaps show, as one submission finds them.
#[derive(Debug, Default)]
pub struct Reach {
    /// Every resource (a capture's id) a view shows.
    ids: HashSet<u32>,
    /// Those of them that some command of the frame may write, each once, by id: read, or read and written
    /// where a writing view shows it. These are the touches that can meet a write.
    meets: Vec<(u32, TouchHow)>,
}

impl Reach {
    /// Whether a view shows the resource of this record id.
    fn shows(&self, record_id: u32) -> bool {
        self.ids.contains(&(record_id & !HOST))
    }
}

/// How a capture is read. `BlindToHeaps` is the deliberately broken deriver the tests must catch, which is the
/// deriver as it was: a shader that indexes the descriptor heaps directly touches nothing through them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Sound,
    #[cfg_attr(not(test), allow(dead_code))]
    BlindToHeaps,
    /// The plain reading the tests hold `Sound` against: every command gets a Touch record for every resource
    /// the heaps show.
    #[cfg(test)]
    EveryTouch,
}

/// The descriptor ranges of each root parameter that is a table: (first slot from the table's start, slots;
/// `u32::MAX` slots: to the heap's end).
type Tables = Vec<Vec<(u32, u32)>>;

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The root signature part of a serialized root signature.
fn root_body(blob: &[u8]) -> Option<&[u8]> {
    if blob.get(..4)? != b"DXBC" {
        return None;
    }
    let parts = u32_at(blob, 28)? as usize;
    let mut body = None;
    for part in 0..parts {
        let at = u32_at(blob, 32 + part * 4)? as usize;
        if blob.get(at..at + 4)? == b"RTS0" {
            let len = u32_at(blob, at + 4)? as usize;
            body = blob.get(at + 8..(at + 8).checked_add(len)?);
        }
    }
    body
}

/// `D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED`.
const DIRECTLY_INDEXED: u32 = 0x400;

/// Whether a serialized root signature lets its shaders index the view heap directly, or None if it is not
/// laid out as expected (then it is taken to).
pub(super) fn root_direct(blob: &[u8]) -> Option<bool> {
    let body = root_body(blob)?;
    matches!(u32_at(body, 0)?, 1..=3).then_some(())?;
    Some(u32_at(body, 20)? & DIRECTLY_INDEXED != 0)
}

/// The tables of a serialized root signature, or None if it is not laid out as expected (then a table is taken
/// to reach to its heap's end).
pub(super) fn root_tables(blob: &[u8]) -> Option<Tables> {
    let body = root_body(blob)?;
    let version = u32_at(body, 0)?;
    // 1: ranges of five fields; 2 and 3: six (flags before the offset).
    let (range_len, offset_at) = match version {
        1 => (20, 16),
        2 | 3 => (24, 20),
        _ => return None,
    };
    let (count, first) = (u32_at(body, 4)? as usize, u32_at(body, 8)? as usize);
    let mut tables = Vec::new();
    for param in 0..count {
        let at = first + param * 12;
        let (kind, payload) = (u32_at(body, at)?, u32_at(body, at + 8)? as usize);
        let mut ranges = Vec::new();
        if kind == 0 {
            let (n, at) = (u32_at(body, payload)? as usize, u32_at(body, payload + 4)? as usize);
            let mut next = 0u32;
            for range in 0..n {
                let at = at + range * range_len;
                let (slots, offset) = (u32_at(body, at + 4)?, u32_at(body, at + offset_at)?);
                // An offset of all ones: right after the range before.
                let from = if offset == u32::MAX { next } else { offset };
                ranges.push((from, slots));
                next = from.saturating_add(slots);
            }
        }
        tables.push(ranges);
    }
    Some(tables)
}

/// What one side (graphics or compute) of a list has bound.
#[derive(Clone, Default)]
struct Side {
    root: u32,
    tables: HashMap<u32, (u32, u32)>,
    views: HashMap<u32, (u8, Va)>,
}

#[derive(Default)]
struct Bound {
    pipeline: u32,
    /// Compute, graphics.
    sides: [Side; 2],
    index: Option<(Va, u32)>,
    vertex: HashMap<u32, (Va, u32)>,
    colors: Vec<u32>,
    depth: u32,
    /// The descriptor heaps set.
    heaps: Vec<u32>,
}

/// (resource, subresource, how, first byte, bytes; 0 bytes: all of it).
type Touched = (u32, u32, TouchHow, u64, u64);

struct Deriver<'a> {
    frame: &'a Frame,
    heaps: HashMap<u32, Vec<Slot>>,
    roots: HashMap<u32, Option<Tables>>,
    /// The root signatures (of those the capture holds) that do not let shaders index the heaps directly.
    tabled: HashSet<u32>,
    reading: Reading,
    /// The first pass's [`Deriver::written`]; None in the first pass, which writes no touch through heaps.
    contended: Option<&'a HashSet<u32>>,
    /// Every resource (a capture's id) some command of the frame may write.
    written: HashSet<u32>,
    /// What the heaps bound show, by the heaps, for the submission at hand.
    shown: HashMap<Vec<u32>, Arc<Reach>>,
    /// The touches through heaps written since the last barrier: the resource, and whether it is written.
    since_barrier: HashSet<(u32, bool)>,
    /// Per pipeline: its program's hash and whose it is.
    pipelines: HashMap<u32, (u64, Origin)>,
    /// What a table reaches, by (heap, slot, root, parameter), for the submission at hand.
    reach: HashMap<(u32, u32, u32, u32), Arc<Vec<(u32, TouchHow)>>>,
    last_writer: HashMap<u32, (u32, u64)>,
    out: Derived,
    touches: usize,
    index: u32,
    /// The pass being gathered: first command, programs, targets.
    pass: (u32, Vec<u64>, Vec<u32>),
    passes: u16,
    number: u32,
}

impl Deriver<'_> {
    fn table(&mut self, side: &Side, param: u32, heap: u32, first: u32) -> Arc<Vec<(u32, TouchHow)>> {
        let key = (heap, first, side.root, param);
        if let Some(known) = self.reach.get(&key) {
            return known.clone();
        }
        let slots = self.heaps.get(&heap).map_or(&[][..], Vec::as_slice);
        let whole = [(0, u32::MAX)];
        let ranges = match self.roots.get(&side.root) {
            Some(Some(tables)) => tables.get(param as usize).map_or(&whole[..], Vec::as_slice),
            _ => &whole[..],
        };
        let mut seen: HashMap<u32, TouchHow> = HashMap::new();
        for &(from, n) in ranges {
            let a = (first as usize).saturating_add(from as usize).min(slots.len());
            let b = a.saturating_add(n as usize).min(slots.len());
            for s in &slots[a..b] {
                match s.kind {
                    slot::CBV | slot::SRV if s.res != NONE => {
                        seen.entry(s.res).or_insert(TouchHow::Read);
                    }
                    slot::UAV => {
                        for res in [s.res, s.counter] {
                            if res != NONE {
                                seen.insert(res, TouchHow::ReadWrite);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut all: Vec<(u32, TouchHow)> = seen.into_iter().collect();
        all.sort_unstable_by_key(|t| t.0);
        let all = Arc::new(all);
        self.reach.insert(key, all.clone());
        all
    }

    /// What the views of these heaps show now. A heap the capture does not hold is counted unknown.
    fn shown(&mut self, heaps: &[u32]) -> Arc<Reach> {
        if let Some(known) = self.shown.get(heaps) {
            return known.clone();
        }
        let mut seen: HashMap<u32, TouchHow> = HashMap::new();
        for heap in heaps {
            let Some(slots) = self.heaps.get(heap) else {
                self.out.unknown += 1;
                continue;
            };
            for s in slots {
                match s.kind {
                    slot::CBV | slot::SRV if s.res != NONE => {
                        seen.entry(s.res).or_insert(TouchHow::Read);
                    }
                    slot::UAV => {
                        for res in [s.res, s.counter] {
                            if res != NONE {
                                seen.insert(res, TouchHow::ReadWrite);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut all: Vec<(u32, TouchHow)> = seen.into_iter().collect();
        all.sort_unstable_by_key(|t| t.0);
        self.written.extend(all.iter().filter(|t| t.1 != TouchHow::Read).map(|t| t.0));
        #[cfg(test)]
        let every = self.reading == Reading::EveryTouch;
        #[cfg(not(test))]
        let every = false;
        let meets = match self.contended {
            Some(contended) => all.iter().filter(|t| every || contended.contains(&t.0)).copied().collect(),
            None => Vec::new(),
        };
        let reach = Arc::new(Reach { ids: all.iter().map(|t| t.0).collect(), meets });
        self.shown.insert(heaps.to_vec(), reach.clone());
        reach
    }

    /// What a command run with this side's root signature may touch through the heaps bound, if the root
    /// signature lets its shaders index them directly (one the capture does not hold, or cannot be read, is
    /// taken to). With no heap set nothing can be indexed.
    fn through_heaps(&mut self, bound: &Bound, graphics: bool) -> Option<Arc<Reach>> {
        let root = bound.sides[usize::from(graphics)].root;
        if self.reading == Reading::BlindToHeaps || root == NONE || self.tabled.contains(&root) || bound.heaps.is_empty()
        {
            return None;
        }
        Some(self.shown(&bound.heaps))
    }

    fn va(&mut self, va: &Va, how: TouchHow, len: u64, to: &mut Vec<Touched>) {
        match *va {
            Va::Null {} => {}
            Va::At { res, offset } => to.push((res, ALL, how, offset, len)),
            Va::Unknown { .. } => self.out.unknown += 1,
        }
    }

    /// What the pipeline bound reads and writes through one side's bindings.
    fn side(&mut self, bound: &Bound, graphics: bool, to: &mut Vec<Touched>) {
        let side = bound.sides[usize::from(graphics)].clone();
        for (&param, &(heap, first)) in &side.tables {
            for &(res, how) in self.table(&side, param, heap, first).iter() {
                to.push((res, ALL, how, 0, 0));
            }
        }
        for (kind, va) in side.views.values() {
            let how = if *kind == slot::UAV { TouchHow::ReadWrite } else { TouchHow::Read };
            self.va(va, how, 0, to);
        }
        if graphics {
            for &res in bound.colors.iter().chain([&bound.depth]) {
                to.push((res, ALL, TouchHow::ReadWrite, 0, 0));
            }
            for (va, size) in bound.vertex.values().chain(&bound.index) {
                self.va(va, TouchHow::Read, u64::from(*size), to);
            }
        }
    }

    fn close_pass(&mut self) {
        let (first, programs, targets) = std::mem::take(&mut self.pass);
        if self.index > first {
            let mut hasher = blake3::Hasher::new();
            targets.iter().for_each(|t| {
                hasher.update(&t.to_le_bytes());
            });
            let mut hash = [0u8; 8];
            hash.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
            self.out.records.push(Record::Pass {
                frame: self.number,
                index: self.passes,
                queue: 0,
                name: hazard::pass_name(&programs),
                first_command: first,
                commands: (self.index - first).min(u32::from(u16::MAX)) as u16,
                targets: u64::from_le_bytes(hash),
            });
            self.passes = self.passes.saturating_add(1);
        }
        self.pass = (self.index, Vec::new(), targets);
    }

    fn barrier(&mut self, site: Site, kind: BarrierKind, resource: u32, sub: u32, from: u32, to: u32) {
        self.since_barrier.clear();
        self.out.sites.push((self.out.records.len(), site));
        self.out.records.push(Record::Barrier {
            frame: self.number,
            before_command: self.index,
            list: site.list.min(u32::from(u16::MAX)) as u16,
            // A capture does not say whose a barrier is.
            origin: Origin::Title,
            kind,
            resource,
            subresource: sub16(sub),
            from,
            to,
        });
    }

    fn command(&mut self, list: u32, bound: &Bound, cmd: &Cmd) {
        let mut touched: Vec<Touched> = Vec::new();
        let loc = |l: &Loc, how: TouchHow, to: &mut Vec<Touched>| match *l {
            Loc::Sub { res, sub } => to.push((res, sub, how, 0, 0)),
            Loc::Placed { res, .. } => to.push((res, ALL, how, 0, 0)),
        };
        use TouchHow::{Read, ReadWrite, Write};
        let mut shaded = false;
        // The side (graphics or compute) of a command that runs shaders.
        let mut ran: Option<bool> = None;
        let kind = match cmd {
            Cmd::Draw { .. } | Cmd::DrawIndexed { .. } | Cmd::DispatchMesh { .. } => {
                self.side(bound, true, &mut touched);
                shaded = true;
                ran = Some(true);
                CommandKind::Draw
            }
            Cmd::Dispatch { .. } => {
                self.side(bound, false, &mut touched);
                shaded = true;
                ran = Some(false);
                CommandKind::Dispatch
            }
            Cmd::Indirect { signature, most, args, at, count, count_at } => {
                shaded = true;
                let known = self.frame.signatures.iter().find(|s| s.id == *signature);
                let stride = known.map_or(0, |s| u64::from(s.stride));
                touched.push((*args, ALL, Read, *at, u64::from(*most) * stride));
                touched.push((*count, ALL, Read, *count_at, 4));
                // Draw 0, indexed draw 1, dispatch 2, rays 9, mesh 10; the others bind what the arguments say.
                let kinds: Vec<u32> = known.map_or(Vec::new(), |s| s.args.iter().map(|a| a[0]).collect());
                if kinds.is_empty() || kinds.iter().any(|k| !matches!(k, 0 | 1 | 2 | 9 | 10)) {
                    self.out.unknown += 1;
                }
                let compute = kinds.contains(&2);
                self.side(bound, !compute, &mut touched);
                ran = Some(!compute);
                let (producer, producer_program) =
                    self.last_writer.get(args).copied().unwrap_or((u32::MAX, 0));
                self.out.records.push(Record::IndirectArgs {
                    command: self.index,
                    resource: *args | HOST,
                    first: (*at).min(u64::from(u32::MAX)) as u32,
                    length: (u64::from(*most) * stride).min(u64::from(u32::MAX)) as u32,
                    producer,
                    producer_program,
                    producer_hosted: true,
                    clamp_changed: u32::MAX,
                });
                if compute { CommandKind::IndirectDispatch } else { CommandKind::IndirectDraw }
            }
            Cmd::CopyBuffer { dst, dst_at, src, src_at, len } => {
                touched.push((*dst, ALL, Write, *dst_at, *len));
                touched.push((*src, ALL, Read, *src_at, *len));
                CommandKind::Copy
            }
            Cmd::CopyTexture { dst, src, .. } => {
                loc(dst, ReadWrite, &mut touched);
                loc(src, Read, &mut touched);
                CommandKind::Copy
            }
            Cmd::CopyResource { dst, src } => {
                touched.push((*dst, ALL, Write, 0, 0));
                touched.push((*src, ALL, Read, 0, 0));
                CommandKind::Copy
            }
            Cmd::Resolve { dst, dst_sub, src, src_sub, .. } | Cmd::ResolveRegion { dst, dst_sub, src, src_sub, .. } => {
                touched.push((*dst, *dst_sub, ReadWrite, 0, 0));
                touched.push((*src, *src_sub, Read, 0, 0));
                CommandKind::Resolve
            }
            Cmd::ClearDepth { view, .. } | Cmd::ClearTarget { view, .. } | Cmd::ClearUavFloat { view, .. } => {
                touched.push((view.res, ALL, ReadWrite, 0, 0));
                CommandKind::Clear
            }
            Cmd::Discard { res, .. } => {
                touched.push((*res, ALL, ReadWrite, 0, 0));
                CommandKind::Clear
            }
            Cmd::ResolveQuery { dst, .. } => {
                touched.push((*dst, ALL, ReadWrite, 0, 0));
                CommandKind::Resolve
            }
            Cmd::WriteImmediate { all } => {
                for (va, _, _) in all {
                    self.va(va, ReadWrite, 8, &mut touched);
                }
                CommandKind::Copy
            }
            _ => return,
        };
        let (program, origin) = if shaded {
            self.pipelines.get(&bound.pipeline).copied().unwrap_or((0, Origin::Title))
        } else {
            (0, Origin::Title)
        };
        let reach = ran.and_then(|graphics| self.through_heaps(bound, graphics));
        if let Some(reach) = &reach {
            self.out.reaches.push((self.out.records.len(), reach.clone()));
        }
        self.out.records.push(Record::Command {
            frame: self.number,
            index: self.index,
            list: list.min(u32::from(u16::MAX)) as u16,
            kind,
            program,
            origin,
        });
        if shaded {
            self.pass.1.push(program);
        }
        // One touch a resource, subresource and range; the widest way of touching wins.
        let mut merged: HashMap<(u32, u32, u64, u64), TouchHow> = HashMap::new();
        for (res, sub, how, at, len) in touched {
            if res == NONE {
                continue;
            }
            // A range that does not fit the record's fields is the whole resource.
            let fits = len > 0 && at <= u64::from(u32::MAX) && len <= u64::from(u32::MAX);
            let key = if fits { (res, sub, at, len) } else { (res, sub, 0, 0) };
            merged.entry(key).and_modify(|h| *h = if *h == how { how } else { ReadWrite }).or_insert(how);
        }
        // Through the heaps: every resource a view shows. Two things keep these from being one touch for
        // every view and command (a heap may show every texture the title has loaded, to every one of the
        // frame's commands).
        // A resource no command of the frame may write is left out: reads alone are no hazard (whether a
        // command uses it is asked of `Derived::reaches`). And between two barriers a touch is written once,
        // with the first command that makes it: a barrier is judged by whether touches stand on both sides
        // of it, not by how many, and both sides of every barrier keep each of theirs. (So these records are
        // for judging barriers; overlaps and dead work are not to be read from them.)
        if let Some(reach) = &reach {
            #[cfg(test)]
            let every = self.reading == Reading::EveryTouch;
            #[cfg(not(test))]
            let every = false;
            for &(res, how) in &reach.meets {
                match merged.get_mut(&(res, ALL, 0, 0)) {
                    Some(h) => *h = if *h == how { how } else { ReadWrite },
                    None => {
                        if self.since_barrier.insert((res, how != Read)) || every {
                            merged.insert((res, ALL, 0, 0), how);
                        }
                    }
                }
            }
        }
        let mut merged: Vec<_> = merged.into_iter().collect();
        merged.sort_unstable_by_key(|t| t.0);
        for ((res, sub, at, len), how) in merged {
            if how != Read {
                self.last_writer.insert(res, (self.index, program));
                self.written.insert(res);
            }
            self.touches += 1;
            if self.touches <= MOST_TOUCHES {
                self.out.records.push(Record::Touch {
                    command: self.index,
                    resource: res | HOST,
                    subresource: sub16(sub),
                    how,
                    first: at as u32,
                    length: len as u32,
                });
            }
        }
        self.index += 1;
    }
}

/// A capture's subresource number as the records hold it.
fn sub16(sub: u32) -> u16 {
    if sub >= u32::from(ALL_SUBRESOURCES) { ALL_SUBRESOURCES } else { sub as u16 }
}

/// The frame records of a capture: every command that works, with all it touches, and every barrier.
pub fn derive(frame: &Frame) -> Result<Derived> {
    derive_as(frame, Reading::Sound)
}

fn derive_as(frame: &Frame, reading: Reading) -> Result<Derived> {
    let commands = commands_of(frame)?;
    // Once for what the frame may write at all, then with the touches through heaps that can meet a write.
    let (_, written) = derive_pass(frame, &commands, reading, None);
    Ok(derive_pass(frame, &commands, reading, Some(&written)).0)
}

fn derive_pass(
    frame: &Frame,
    commands: &[Vec<Cmd>],
    reading: Reading,
    contended: Option<&HashSet<u32>>,
) -> (Derived, HashSet<u32>) {
    let mut heaps = HashMap::new();
    for h in &frame.descriptor_heaps {
        let mut slots = vec![Slot::EMPTY; h.count as usize];
        for (first, count, slot) in &h.runs {
            let a = (*first as usize).min(slots.len());
            let b = a.saturating_add(*count as usize).min(slots.len());
            slots[a..b].fill(*slot);
        }
        heaps.insert(h.id, slots);
    }
    let pipelines = frame
        .pipelines
        .iter()
        .map(|p| {
            let mut hasher = blake3::Hasher::new();
            for part in &p.parts {
                if let wire::Part::Code { blob, .. } = part
                    && let Some(code) = frame.codes.get(*blob as usize)
                {
                    hasher.update(&code.hash);
                }
            }
            let mut first = [0u8; 8];
            first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
            let origin = if p.name.starts_with("victory:") { Origin::Ours } else { Origin::Title };
            (p.id, (u64::from_le_bytes(first), origin))
        })
        .collect();
    let mut d = Deriver {
        frame,
        heaps,
        roots: frame.roots.iter().map(|(id, blob)| (*id, root_tables(&blob.0))).collect(),
        tabled: frame.roots.iter().filter(|(_, blob)| root_direct(&blob.0) == Some(false)).map(|(id, _)| *id).collect(),
        reading,
        contended,
        written: HashSet::new(),
        shown: HashMap::new(),
        since_barrier: HashSet::new(),
        pipelines,
        reach: HashMap::new(),
        last_writer: HashMap::new(),
        out: Derived { records: Vec::new(), sites: Vec::new(), unknown: 0, reaches: Vec::new() },
        touches: 0,
        index: 0,
        pass: (0, Vec::new(), Vec::new()),
        passes: 0,
        number: frame.submits.first().map_or(0, |s| s.frame),
    };
    for submit in &frame.submits {
        for (heap, at, slot) in &submit.views {
            if let Some(s) = d.heaps.get_mut(heap).and_then(|h| h.get_mut(*at as usize)) {
                *s = *slot;
            }
        }
        d.reach.clear();
        d.shown.clear();
        for &list in &submit.lists {
            let Some(cmds) = (list != MISSING).then(|| commands.get(list as usize)).flatten() else {
                d.out.unknown += 1;
                continue;
            };
            let mut bound = Bound::default();
            for (at, cmd) in cmds.iter().enumerate() {
                let site = |barrier: u32| Site { list, command: at as u32, barrier };
                match cmd {
                    Cmd::Pipeline { pso } => bound.pipeline = *pso,
                    Cmd::Heaps { heaps } => bound.heaps = heaps.iter().copied().filter(|h| *h != NONE).collect(),
                    Cmd::RootSignature { graphics, root } => {
                        bound.sides[usize::from(*graphics)] = Side { root: *root, ..Side::default() };
                    }
                    Cmd::Table { graphics, param, heap, slot } => {
                        bound.sides[usize::from(*graphics)].tables.insert(*param, (*heap, *slot));
                    }
                    Cmd::RootView { graphics, kind, param, va } => {
                        bound.sides[usize::from(*graphics)].views.insert(*param, (*kind, va.clone()));
                    }
                    Cmd::IndexBuffer { view } => bound.index = view.as_ref().map(|(va, size, _)| (va.clone(), *size)),
                    Cmd::VertexBuffers { start, count, views } => {
                        for i in 0..*count {
                            match views.as_ref().and_then(|v| v.get(i as usize)) {
                                Some((va, size, _)) => bound.vertex.insert(start + i, (va.clone(), *size)),
                                None => bound.vertex.remove(&(start + i)),
                            };
                        }
                    }
                    Cmd::Targets { colors, depth } => {
                        let now: Vec<u32> = colors.iter().map(|s| s.res).collect();
                        let deep = depth.map_or(NONE, |s| s.res);
                        let mut key = now.clone();
                        key.push(deep);
                        if key != d.pass.2 {
                            d.close_pass();
                            d.pass.2 = key;
                        }
                        (bound.colors, bound.depth) = (now, deep);
                    }
                    Cmd::Barriers { all } => {
                        for (b, barrier) in all.iter().enumerate() {
                            let b = b as u32;
                            match *barrier {
                                Barrier::Transition { res, sub, before, after, .. } => {
                                    let (before, after) = (before as u32, after as u32);
                                    d.barrier(site(b), BarrierKind::Transition, res | HOST, sub, before, after);
                                }
                                Barrier::Uav { res, .. } => {
                                    let res = if res == NONE { 0 } else { res | HOST };
                                    d.barrier(site(b), BarrierKind::Uav, res, ALL, 0, 0);
                                }
                                Barrier::Alias { before, after, .. } => {
                                    let id = |res: u32| if res == NONE { 0 } else { res | HOST };
                                    d.barrier(site(b), BarrierKind::Aliasing, id(after), ALL, id(before), 0);
                                }
                            }
                        }
                    }
                    Cmd::GlobalSync {} => d.barrier(site(u32::MAX), BarrierKind::FullWait, 0, ALL, 0, 0),
                    cmd => d.command(list, &bound, cmd),
                }
            }
        }
    }
    d.close_pass();
    if d.touches > MOST_TOUCHES {
        d.out.unknown += 1;
    }
    (d.out, d.written)
}

fn commands_of(frame: &Frame) -> Result<Vec<Vec<Cmd>>> {
    frame.lists.iter().map(|l| Cmd::all(&l.commands.0).map_err(|e| anyhow!("a list's commands: {e:?}"))).collect()
}

/// A capture judged, and the same capture without what can go.
pub struct Plan {
    pub derived: Derived,
    pub analysis: Analysis,
    /// The capture's frame with the barriers in `removed` taken out.
    pub pruned: Frame,
    pub removed: Vec<Site>,
    /// Barriers found needed, and redundant.
    pub needed: usize,
    pub redundant: usize,
    /// Redundant as waits, kept: transitions whose state the next use needs, barriers of lists that run more
    /// than once and are needed in one of the runs, and aliasing barriers.
    pub kept_for_state: usize,
}

/// Judges a capture's barriers and takes out those that can go. With anything unknown about the frame's
/// touches nothing is taken out.
pub fn plan(frame: &Frame) -> Result<Plan> {
    plan_as(frame, Reading::Sound, Chains::Unbroken)
}

/// Which transitions may be joined. `Any` is the deliberately broken planner the tests must catch, which is
/// the planner as it was: a transition is joined to the next of its resource whatever state that one starts
/// from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chains {
    Unbroken,
    #[cfg_attr(not(test), allow(dead_code))]
    Any,
}

fn plan_as(frame: &Frame, reading: Reading, chains: Chains) -> Result<Plan> {
    let derived = derive_as(frame, reading)?;
    let analysis = hazard::analyse(&derived.records);
    let verdict: HashMap<usize, Verdict> = analysis.barriers.iter().map(|b| (b.record, b.verdict)).collect();
    let redundant_at = |at: usize| verdict.get(&at) == Some(&Verdict::Redundant);
    // A list that runs more than once has each of its barriers judged once a run.
    let mut runs: HashMap<Site, (u32, u32)> = HashMap::new();
    for &(at, site) in &derived.sites {
        let e = runs.entry(site).or_default();
        e.0 += 1;
        e.1 += u32::from(redundant_at(at));
    }
    let once = |site: &Site| runs[site].0 == 1;
    let always_redundant = |site: &Site| runs[site].0 == runs[site].1;
    let site_of: HashMap<usize, Site> = derived.sites.iter().copied().collect();

    let mut removed: HashSet<Site> = HashSet::new();
    let mut starts: HashMap<Site, u32> = HashMap::new();
    if derived.unknown == 0 {
        /// The last transition of a resource's subresources: where it is, the state it starts from, whether it
        /// may go, and whether anything used the resource since.
        struct Last {
            site: Site,
            from: u32,
            to: u32,
            may_go: bool,
            used: bool,
        }
        let mut last: HashMap<(u32, u16), Last> = HashMap::new();
        let mut subs_of: HashMap<u32, Vec<u16>> = HashMap::new();
        let mut reaches = derived.reaches.iter().peekable();
        for (at, record) in derived.records.iter().enumerate() {
            // A command that may index the heaps uses every resource a view shows.
            if let Some((_, reach)) = reaches.next_if(|(command, _)| *command == at) {
                for (key, l) in last.iter_mut() {
                    l.used = l.used || reach.shows(key.0);
                }
            }
            match *record {
                Record::Touch { resource, .. } => {
                    for sub in subs_of.get(&resource).map_or(&[][..], Vec::as_slice) {
                        if let Some(l) = last.get_mut(&(resource, *sub)) {
                            l.used = true;
                        }
                    }
                }
                Record::Barrier { kind: BarrierKind::Transition, resource, subresource, from, to, .. } => {
                    let site = site_of[&at];
                    let may_go = once(&site) && redundant_at(at);
                    // A transition of other subresources of it starts from what the open ones set.
                    for sub in subs_of.get(&resource).map_or(&[][..], Vec::as_slice) {
                        if *sub != subresource
                            && let Some(l) = last.get_mut(&(resource, *sub))
                        {
                            l.used = true;
                        }
                    }
                    let mut start = from;
                    if let Some(l) = last.get(&(resource, subresource))
                        && l.may_go
                        && !l.used
                        && once(&site)
                        && (l.to == from || chains == Chains::Any)
                    {
                        if l.from != to {
                            removed.insert(l.site);
                            start = l.from;
                            starts.insert(site, start);
                        } else if may_go {
                            // There and back with no use between: both go.
                            removed.insert(l.site);
                            removed.insert(site);
                            starts.remove(&l.site);
                            last.remove(&(resource, subresource));
                            continue;
                        }
                    }
                    let subs = subs_of.entry(resource).or_default();
                    if !subs.contains(&subresource) {
                        subs.push(subresource);
                    }
                    last.insert((resource, subresource), Last { site, from: start, to, may_go, used: false });
                }
                Record::Barrier { kind: BarrierKind::Aliasing, .. } => {}
                Record::Barrier { .. } => {
                    let site = site_of[&at];
                    if always_redundant(&site) {
                        removed.insert(site);
                    }
                }
                _ => {}
            }
        }
    }

    let mut pruned = frame.clone();
    for (list, cmds) in commands_of(frame)?.into_iter().enumerate() {
        let mut bytes = Vec::new();
        let mut changed = false;
        for (at, cmd) in cmds.into_iter().enumerate() {
            let site = |barrier: u32| Site { list: list as u32, command: at as u32, barrier };
            match cmd {
                Cmd::GlobalSync {} if removed.contains(&site(u32::MAX)) => changed = true,
                Cmd::Barriers { all } => {
                    let before = all.len();
                    let mut kept = Vec::with_capacity(before);
                    for (b, mut barrier) in all.into_iter().enumerate() {
                        let site = site(b as u32);
                        if removed.contains(&site) {
                            continue;
                        }
                        if let (Barrier::Transition { before, .. }, Some(start)) = (&mut barrier, starts.get(&site)) {
                            changed |= *before != *start as i32;
                            *before = *start as i32;
                        }
                        kept.push(barrier);
                    }
                    changed |= kept.len() != before;
                    if !kept.is_empty() {
                        Cmd::Barriers { all: kept }.put(&mut bytes);
                    }
                }
                cmd => cmd.put(&mut bytes),
            }
        }
        if changed {
            pruned.lists[list].commands = wire::Blob(bytes);
        }
    }
    let (needed, redundant) = analysis.counts();
    let waits_gone = derived.sites.iter().filter(|(_, site)| removed.contains(site)).count();
    let mut removed: Vec<Site> = removed.into_iter().collect();
    removed.sort_unstable_by_key(|s| (s.list, s.command, s.barrier));
    Ok(Plan { kept_for_state: redundant - waits_gone, derived, analysis, pruned, removed, needed, redundant })
}

/// What [`check`] found.
pub struct Outcome {
    pub plan: Plan,
    /// Where the pruned capture was written.
    pub folder: PathBuf,
    /// Resources and subresources the frame writes, compared after the runs.
    pub compared: usize,
    /// Those that already differ between two runs of the capture as it is (left out of the verdict).
    pub unstable: Vec<(u32, u32)>,
    /// Those that are the same in both runs of the capture as it is, and differ in the pruned run.
    pub differing: Vec<(u32, u32)>,
}

impl Outcome {
    /// Whether the pruned frame made what the frame makes, bit for bit.
    pub fn identical(&self) -> bool {
        self.differing.is_empty()
    }

    pub fn text(&self) -> String {
        let p = &self.plan;
        let mut text = format!(
            "barriers: {} needed, {} redundant; {} taken out, {} kept (for the state they set, or for what the records do not show)\n",
            p.needed,
            p.redundant,
            p.removed.len(),
            p.kept_for_state
        );
        if p.derived.unknown > 0 {
            text += &format!(
                "{} things the capture does not say about what the frame touches: nothing was taken out\n",
                p.derived.unknown
            );
        }
        text += &format!(
            "{} written resources compared, {} differ between plain runs, {} differ only without the barriers\n",
            self.compared,
            self.unstable.len(),
            self.differing.len()
        );
        for (res, sub) in &self.differing {
            text += &format!("  differs: resource {res} subresource {sub}\n");
        }
        text += &format!("pruned capture: {}\n", self.folder.display());
        text
    }
}

/// What the frame writes: every resource a command writes, with its subresources (one for a buffer).
fn written(frame: &Frame, records: &[Record]) -> Vec<(u32, u32)> {
    let mut ids: Vec<u32> = records
        .iter()
        .filter_map(|r| match *r {
            Record::Touch { resource, how, .. } if how != TouchHow::Read => Some(resource & !HOST),
            _ => None,
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let mut all = Vec::new();
    for id in ids {
        let Some(r) = frame.resources.iter().find(|r| r.id == id) else { continue };
        // Buffers 1; textures: mips, times the array's length unless it is a volume (4).
        let subs = match r.desc.dimension {
            1 => 1,
            4 => u32::from(r.desc.mips),
            _ => u32::from(r.desc.mips) * u32::from(r.desc.depth),
        };
        all.extend((0..subs.max(1)).map(|sub| (id, sub)));
    }
    all
}

/// One run of the capture in `folder`, and what it left in each of `parts`.
fn run(folder: &Path, options: &Options, parts: &[(u32, u32)]) -> Result<Vec<Option<Vec<u8>>>> {
    let mut player = Player::load(folder, options)?;
    player.run(options)?;
    parts.iter().map(|&(id, sub)| player.contents_of(id, sub)).collect()
}

/// The replay proof (`victory replay --prune-check`): plays the capture in `folder` twice as it is and once
/// with the barriers [`plan`] takes out, and compares everything the frame writes. The pruned capture is
/// written to `pruned` inside the capture's folder. Needs a D3D12 device.
pub fn check(folder: &Path, options: &Options) -> Result<Outcome> {
    let folder = play::find(folder)?;
    let frame = Frame::read(&folder.join("frame.bin"))?;
    let plan = plan(&frame)?;
    let pruned = folder.join("pruned");
    std::fs::create_dir_all(&pruned)?;
    plan.pruned.write(&pruned.join("frame.bin"))?;
    for name in ["contents.bin", "deltas.bin", "shaders.bin", "present.bin"] {
        let (from, to) = (folder.join(name), pruned.join(name));
        if !from.exists() {
            continue;
        }
        let _ = std::fs::remove_file(&to);
        if std::fs::hard_link(&from, &to).is_err() {
            std::fs::copy(&from, &to)?;
        }
    }
    let parts = written(&frame, &plan.derived.records);
    // One run each, from the capture's own start; no experiment of the replay's is on.
    let options = Options { loops: 1, restore: true, image: Some(pruned.join("replay.png")), ..options.clone() };
    let first = run(&folder, &options, &parts)?;
    let second = run(&folder, &options, &parts)?;
    let without = run(&pruned, &options, &parts)?;
    let (mut unstable, mut differing) = (Vec::new(), Vec::new());
    let mut compared = 0;
    for (at, part) in parts.iter().enumerate() {
        if first[at].is_none() {
            continue;
        }
        compared += 1;
        if first[at] != second[at] {
            unstable.push(*part);
        } else if first[at] != without[at] {
            differing.push(*part);
        }
    }
    Ok(Outcome { plan, folder: pruned, compared, unstable, differing })
}

/// The verdicts of a capture as lines, by pass: for `victory re hazards` on a capture.
pub fn verdict_lines(plan: &Plan) -> Vec<String> {
    let site_of: HashMap<usize, Site> = plan.derived.sites.iter().copied().collect();
    plan.analysis
        .barriers
        .iter()
        .map(|b| {
            let site = site_of.get(&b.record);
            let kind = match b.kind {
                SyncKind::Barrier(kind) => format!("{kind:?}"),
                SyncKind::QueueWait => "QueueWait".to_owned(),
            };
            let why = match (b.pair, b.hazard) {
                (Some((x, y)), Some(hazard)) => {
                    format!(" ({hazard:?}: commands {x} and {y} on resource {})", b.pair_resource & !HOST)
                }
                _ => String::new(),
            };
            format!(
                "pass {:016x} list {} command {} {kind} resource {} {:?}{why}",
                b.pass,
                site.map_or(0, |s| s.list),
                site.map_or(0, |s| s.command),
                b.resource & !HOST,
                b.verdict,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMON: i32 = 0;
    const TARGET: i32 = 4;
    const SHADER: i32 = 0x80;
    const DEST: i32 = 0x400;
    const SOURCE: i32 = 0x800;

    fn list(cmds: &[Cmd]) -> wire::List {
        let mut bytes = Vec::new();
        cmds.iter().for_each(|c| c.put(&mut bytes));
        wire::List { kind: 0, commands: wire::Blob(bytes) }
    }

    fn frame(lists: Vec<wire::List>, order: &[u32]) -> Frame {
        let buffer = |id: u32| wire::Resource {
            id,
            place: wire::Place::Committed { props: wire::HeapProps { kind: 1, cpu: 0, pool: 0 }, flags: 0 },
            desc: wire::Desc {
                dimension: 1,
                alignment: 0,
                width: 256,
                height: 1,
                depth: 1,
                mips: 1,
                format: 0,
                samples: [1, 0],
                layout: 1,
                flags: 0,
            },
            made_in: 0,
            clear: None,
            state: vec![0],
            idle: false,
            late: false,
            name: String::new(),
        };
        let mut texture = buffer(9);
        texture.desc.dimension = 3;
        texture.desc.depth = 2;
        texture.desc.mips = 3;
        Frame {
            adapter: String::new(),
            vendor: 0,
            device: 0,
            notes: Vec::new(),
            heaps: Vec::new(),
            resources: vec![buffer(1), buffer(2), buffer(3), texture],
            roots: Vec::new(),
            codes: Vec::new(),
            pipelines: Vec::new(),
            signatures: Vec::new(),
            descriptor_heaps: Vec::new(),
            query_heaps: Vec::new(),
            lists,
            submits: vec![wire::Submit { frame: 7, lists: order.to_vec(), deltas: Vec::new(), views: Vec::new() }],
            contents: Vec::new(),
            presents: Vec::new(),
        }
    }

    fn copy(dst: u32, src: u32) -> Cmd {
        Cmd::CopyBuffer { dst, dst_at: 0, src, src_at: 0, len: 64 }
    }
    fn uav(res: u32) -> Cmd {
        Cmd::Barriers { all: vec![Barrier::Uav { flags: 0, res }] }
    }
    fn moved(res: u32, before: i32, after: i32) -> Barrier {
        Barrier::Transition { flags: 0, res, sub: ALL, before, after }
    }

    /// The states a frame's transitions leave, with each checked to start from the state its resource is in.
    fn states(frame: &Frame) -> HashMap<(u32, u32), i32> {
        let commands = commands_of(frame).unwrap();
        let mut now: HashMap<(u32, u32), i32> = HashMap::new();
        for submit in &frame.submits {
            for &list in &submit.lists {
                for cmd in &commands[list as usize] {
                    let Cmd::Barriers { all } = cmd else { continue };
                    for b in all {
                        if let Barrier::Transition { res, sub, before, after, .. } = *b {
                            assert_ne!(before, after, "a transition to the state it starts from");
                            let was = now.insert((res, sub), after);
                            assert!(was.is_none_or(|was| was == before), "resource {res}: {was:?} then {before}");
                        }
                    }
                }
            }
        }
        now
    }

    /// The frame built for it: buffer 2 is written, then read. The barrier between is needed and stays; the
    /// ones on a buffer nothing wrote, twice over, and the global wait before anything ran, go.
    #[test]
    fn a_needed_barrier_stays_and_redundant_ones_go() {
        let cmds = [
            Cmd::GlobalSync {},
            copy(2, 1),
            uav(3),
            uav(2),
            Cmd::Barriers { all: vec![Barrier::Uav { flags: 0, res: 1 }, Barrier::Uav { flags: 0, res: 1 }] },
            copy(3, 2),
        ];
        let f = frame(vec![list(&cmds)], &[0]);
        let plan = plan(&f).unwrap();
        assert_eq!(plan.derived.unknown, 0);
        assert_eq!((plan.needed, plan.redundant, plan.kept_for_state), (1, 4, 0));
        let needed: Vec<_> = plan.analysis.barriers.iter().filter(|b| b.verdict == Verdict::Needed).collect();
        assert_eq!(needed[0].pair, Some((0, 1)));
        assert_eq!(needed[0].resource, 2 | HOST);
        let left = Cmd::all(&plan.pruned.lists[0].commands.0).unwrap();
        assert_eq!(left, [copy(2, 1), uav(2), copy(3, 2)]);
        // Taking the needed one out as well is what the records call a hazard: with it gone the read of
        // buffer 2 follows its write with nothing between.
        let bare = frame(vec![list(&[copy(2, 1), copy(3, 2)])], &[0]);
        let derived = derive(&bare).unwrap();
        assert!(hazard::analyse(&derived.records).barriers.is_empty());
        assert_eq!(derived.records.iter().filter(|r| matches!(r, Record::Command { .. })).count(), 2);
        // The frame's number is the capture's, and the written buffers are what a check compares.
        assert!(derived.records.iter().all(|r| !matches!(r, Record::Command { frame, .. } if *frame != 7)));
        assert_eq!(written(&f, &plan.derived.records), [(2, 0), (3, 0)]);
    }

    /// Transitions: one whose state the next command uses stays though it guards no hazard of the frame; one
    /// that nothing uses before the next goes, and the next starts from where it started; there and back with
    /// nothing between go together. The pruned frame's transitions still follow one another, and end alike.
    #[test]
    fn transitions_keep_the_states_right() {
        let cmds = [
            // Buffer 1: to a source, used. Nothing in the frame wrote it: redundant as a wait, kept.
            Cmd::Barriers { all: vec![moved(1, COMMON, SOURCE), moved(2, COMMON, DEST)] },
            copy(2, 1),
            // Buffer 2: needed (written, then read).
            Cmd::Barriers { all: vec![moved(2, DEST, SOURCE)] },
            copy(3, 2),
            // Buffer 1: to a shader's, unused, then to a target: the first goes, the second starts at SOURCE.
            Cmd::Barriers { all: vec![moved(1, SOURCE, SHADER)] },
            Cmd::Barriers { all: vec![moved(1, SHADER, TARGET)] },
            // Buffer 3: there and back, unused between; both go. (Its write before stays unsynchronised with
            // nothing after it.)
            Cmd::Barriers { all: vec![moved(3, COMMON, SHADER)] },
            Cmd::Barriers { all: vec![moved(3, SHADER, COMMON)] },
        ];
        let f = frame(vec![list(&cmds)], &[0]);
        let plan = plan(&f).unwrap();
        let left = Cmd::all(&plan.pruned.lists[0].commands.0).unwrap();
        assert_eq!(
            left,
            [
                Cmd::Barriers { all: vec![moved(1, COMMON, SOURCE), moved(2, COMMON, DEST)] },
                copy(2, 1),
                Cmd::Barriers { all: vec![moved(2, DEST, SOURCE)] },
                copy(3, 2),
                Cmd::Barriers { all: vec![moved(1, SOURCE, TARGET)] },
            ]
        );
        assert_eq!(plan.removed.len(), 3);
        assert_eq!((plan.needed, plan.redundant), (1, 6));
        // Kept though redundant: the two first transitions, and the one that now starts at SOURCE.
        assert_eq!(plan.kept_for_state, 3);
        let (before, after) = (states(&f), states(&plan.pruned));
        assert_eq!(before[&(1, ALL)], after[&(1, ALL)]);
        assert_eq!(before[&(2, ALL)], after[&(2, ALL)]);
        // Buffer 3 is in the common state at the end of both: no transition of it is left.
        assert_eq!(before[&(3, ALL)], COMMON);
        assert!(!after.contains_key(&(3, ALL)));
    }

    /// Seeded frames of copies and barriers of every kind over a few buffers, on up to three lists: the pruned
    /// frame keeps every command that works, in order, its transitions follow one another and end alike, and
    /// judged again nothing more can go that is a plain wait.
    #[test]
    fn seeded_frames_stay_right_when_pruned() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut gone = 0;
        for _ in 0..2000 {
            let mut state = [COMMON; 4];
            let mut lists = Vec::new();
            for _ in 0..1 + next(3) {
                let mut cmds = Vec::new();
                for _ in 0..next(12) {
                    let res = 1 + next(3) as u32;
                    cmds.push(match next(6) {
                        0 => Cmd::GlobalSync {},
                        1 => uav(if next(4) == 0 { NONE } else { res }),
                        2 | 3 => {
                            let to = [COMMON, SOURCE, DEST, SHADER][next(4) as usize];
                            let from = std::mem::replace(&mut state[res as usize], to);
                            if from == to {
                                continue;
                            }
                            Cmd::Barriers { all: vec![moved(res, from, to)] }
                        }
                        _ => copy(res, 1 + next(3) as u32),
                    });
                }
                lists.push(list(&cmds));
            }
            let order: Vec<u32> = (0..lists.len() as u32).collect();
            let f = frame(lists, &order);
            let plan = plan(&f).unwrap();
            gone += plan.removed.len();
            let work = |f: &Frame| -> Vec<Cmd> {
                commands_of(f).unwrap().into_iter().flatten().filter(Cmd::works).collect()
            };
            assert_eq!(work(&f), work(&plan.pruned));
            let (before, after) = (states(&f), states(&plan.pruned));
            for (key, state) in &before {
                assert_eq!(after.get(key).copied().unwrap_or(COMMON), *state);
            }
            // Every hazard the frame's barriers stood between still has one between.
            let again = super::plan(&plan.pruned).unwrap();
            assert_eq!(again.needed, plan.needed, "the needed barriers are those that were needed");
            assert!(again.removed.iter().all(|s| {
                let cmds = Cmd::all(&plan.pruned.lists[s.list as usize].commands.0).unwrap();
                matches!(&cmds[s.command as usize], Cmd::Barriers { all } if matches!(all[s.barrier as usize], Barrier::Transition { .. }))
            }), "only chains of transitions shorten further");
        }
        assert!(gone > 2000, "{gone}");
    }

    /// What the capture cannot say makes the plan take nothing out: a list that was not recorded, an address
    /// in no known buffer.
    #[test]
    fn nothing_goes_when_something_is_unknown() {
        let cmds = [Cmd::GlobalSync {}, copy(2, 1), uav(3)];
        let f = frame(vec![list(&cmds)], &[0, MISSING]);
        let p = plan(&f).unwrap();
        assert_eq!((p.derived.unknown, p.removed.len()), (1, 0));
        assert_eq!(p.pruned.lists[0].commands.0, f.lists[0].commands.0);
        let unknown = Cmd::WriteImmediate { all: vec![(Va::Unknown { address: 5 }, 1, 0)] };
        let f = frame(vec![list(&[Cmd::GlobalSync {}, unknown])], &[0]);
        let p = plan(&f).unwrap();
        assert_eq!((p.derived.unknown, p.removed.len()), (1, 0));
    }

    /// A list that runs twice: a barrier needed in one of the runs stays in the list.
    #[test]
    fn a_list_run_twice_keeps_what_one_run_needs() {
        // First run: nothing wrote buffer 2 yet, the barrier is redundant. Second run: the first run's copy
        // into buffer 2 is before it and its own read after.
        let cmds = [uav(2), copy(3, 2), copy(2, 1)];
        let f = frame(vec![list(&cmds)], &[0, 0]);
        let p = plan(&f).unwrap();
        assert_eq!((p.needed, p.redundant, p.removed.len(), p.kept_for_state), (1, 1, 0, 1));
    }

    /// A serialized root signature with no parameters and these flags.
    fn root_blob(flags: u32) -> wire::Blob {
        let mut blob = b"DXBC".to_vec();
        blob.extend_from_slice(&[0; 16]);
        let body = [2u32, 0, 24, 0, 0, flags];
        for v in [1u32, 0, 1, 36] {
            blob.extend_from_slice(&v.to_le_bytes());
        }
        blob.extend_from_slice(b"RTS0");
        blob.extend_from_slice(&(body.len() as u32 * 4).to_le_bytes());
        body.iter().for_each(|v| blob.extend_from_slice(&v.to_le_bytes()));
        wire::Blob(blob)
    }

    const DIRECT: u32 = 5;
    const TABLED: u32 = 6;
    const HEAP: u32 = 8;

    /// Gives the frame root signature 5, whose shaders index the heaps directly, root signature 6, whose do
    /// not, and descriptor heap 8 with these views (kind, resource), one a slot.
    fn with_heap(mut f: Frame, views: &[(u8, u32)]) -> Frame {
        f.roots = vec![(DIRECT, root_blob(DIRECTLY_INDEXED | 1)), (TABLED, root_blob(1))];
        f.descriptor_heaps = vec![wire::DescriptorHeap {
            id: HEAP,
            kind: 0,
            count: views.len() as u32,
            flags: 1,
            runs: views.iter().enumerate().map(|(at, &(kind, res))| (at as u32, 1, Slot { kind, res, ..Slot::EMPTY })).collect(),
        }];
        f
    }

    fn heaps() -> Cmd {
        Cmd::Heaps { heaps: vec![HEAP] }
    }
    fn compute_root(root: u32) -> Cmd {
        Cmd::RootSignature { graphics: false, root }
    }
    fn dispatch() -> Cmd {
        Cmd::Dispatch { groups: [1, 1, 1] }
    }

    fn touches_of(derived: &Derived, command: u32) -> Vec<(u32, TouchHow)> {
        derived
            .records
            .iter()
            .filter_map(|r| match *r {
                Record::Touch { command: c, resource, how, .. } if c == command => Some((resource & !HOST, how)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_root_signature_says_whether_heaps_are_indexed() {
        assert_eq!(root_direct(&root_blob(DIRECTLY_INDEXED | 1).0), Some(true));
        assert_eq!(root_direct(&root_blob(0x800 | 1).0), Some(false), "the sampler heap's flag alone");
        assert_eq!(root_direct(&root_blob(0).0), Some(false));
        assert_eq!(root_direct(&root_blob(DIRECTLY_INDEXED).0[..50]), None);
        assert_eq!(root_tables(&root_blob(DIRECTLY_INDEXED).0), Some(Vec::new()));
    }

    /// What the owner's frame showed (2026-12-04), built small: translated shaders reach their textures by
    /// indexing the heap, so two dispatches that pass a buffer from one to the other name it nowhere in the
    /// list. The barrier between them is needed and stays. The deriver as it was sees no touch of either
    /// dispatch, calls the barrier redundant and takes it out.
    #[test]
    fn a_shader_that_indexes_the_heap_touches_what_its_views_show() {
        use TouchHow::{Read, ReadWrite};
        let cmds = [heaps(), compute_root(DIRECT), dispatch(), uav(NONE), dispatch(), dispatch()];
        // Views: buffer 1 read, buffer 2 written, buffer 3 read; a copy writes buffer 3 elsewhere in the frame.
        let views = [(slot::SRV, 1), (slot::UAV, 2), (slot::CBV, 3)];
        let f = with_heap(frame(vec![list(&cmds), list(&[copy(3, 1)])], &[0, 1]), &views);
        let p = plan(&f).unwrap();
        assert_eq!(p.derived.unknown, 0);
        assert_eq!((p.needed, p.redundant, p.removed.len()), (1, 0, 0));
        let needed = p.analysis.barriers[0];
        assert_eq!((needed.verdict, needed.pair, needed.pair_resource), (Verdict::Needed, Some((0, 1)), 2 | HOST));
        // Each dispatch may touch all three; buffer 1 is written by nothing, so its reads are in no record;
        // and of the two dispatches behind the barrier the first carries the touches.
        assert_eq!(touches_of(&p.derived, 0), [(2, ReadWrite), (3, Read)]);
        assert_eq!(touches_of(&p.derived, 1), [(2, ReadWrite), (3, Read)]);
        assert_eq!(touches_of(&p.derived, 2), []);
        assert_eq!(p.derived.reaches.len(), 3);
        assert!(p.derived.reaches.iter().all(|(_, r)| r.shows(1 | HOST) && r.shows(2 | HOST) && !r.shows(9 | HOST)));
        // What a check compares: what the copy writes, and what a shader may write through the heap.
        assert_eq!(written(&f, &p.derived.records), [(2, 0), (3, 0)]);

        // The wrong verdict, reproduced.
        let blind = plan_as(&f, Reading::BlindToHeaps, Chains::Unbroken).unwrap();
        assert_eq!((blind.needed, blind.redundant, blind.removed.len()), (0, 1, 1));
        assert!(touches_of(&blind.derived, 0).is_empty() && blind.derived.reaches.is_empty());

        // A root signature without the flag reaches nothing through the heap, nor does one with it while no
        // heap is set; a root signature the capture does not hold is taken to index the heaps.
        for (cmds, reached) in [
            (vec![heaps(), compute_root(TABLED), dispatch()], false),
            (vec![compute_root(DIRECT), dispatch()], false),
            (vec![heaps(), compute_root(77), dispatch()], true),
            (vec![heaps(), Cmd::RootSignature { graphics: true, root: DIRECT }, dispatch()], false),
            (vec![heaps(), Cmd::RootSignature { graphics: true, root: DIRECT }, Cmd::Draw { vertices: 3, instances: 1, first: 0, first_instance: 0 }], true),
        ] {
            let d = derive(&with_heap(frame(vec![list(&cmds)], &[0]), &views)).unwrap();
            assert_eq!(d.unknown, 0);
            assert_eq!(!d.reaches.is_empty(), reached, "{cmds:?}");
            assert_eq!(touches_of(&d, 0), if reached { vec![(2, ReadWrite)] } else { Vec::new() });
        }
        // A heap the capture does not hold: unknown, and nothing goes.
        let cmds = [Cmd::Heaps { heaps: vec![77] }, compute_root(DIRECT), copy(2, 1), uav(3), dispatch()];
        let p = plan(&with_heap(frame(vec![list(&cmds)], &[0]), &views)).unwrap();
        assert_eq!((p.derived.unknown, p.redundant, p.removed.len()), (1, 1, 0));
    }

    /// One list of the owner's frame, built small: a chain of dispatches down a texture's mips, each reading the mip
    /// the one before wrote, with a wait for all and a transition of each mip between. Every one of them
    /// stays: the waits are needed, and the transitions set the state the next dispatch uses. The deriver as
    /// it was calls every one redundant and takes the waits out.
    #[test]
    fn a_chain_of_dispatches_through_the_heap_keeps_its_barriers() {
        const UAV: i32 = 8;
        let mip = |sub: u32, before: i32, after: i32| Barrier::Transition { flags: 0, res: 9, sub, before, after };
        let mut cmds = vec![heaps(), compute_root(DIRECT), Cmd::Barriers { all: vec![mip(1, SHADER, UAV)] }];
        for step in 1..4u32 {
            cmds.push(dispatch());
            cmds.push(uav(NONE));
            cmds.push(Cmd::Barriers { all: vec![mip(step, UAV, SHADER)] });
            cmds.push(Cmd::Barriers { all: vec![mip(step + 1, SHADER, UAV)] });
        }
        cmds.push(dispatch());
        let f = with_heap(frame(vec![list(&cmds)], &[0]), &[(slot::SRV, 9), (slot::UAV, 9), (slot::SRV, 1)]);
        let p = plan(&f).unwrap();
        assert_eq!(p.derived.unknown, 0);
        assert!(p.removed.is_empty(), "{:?}", p.removed);
        assert_eq!(p.pruned.lists[0].commands.0, f.lists[0].commands.0);
        // Each wait for all stands between a dispatch that writes the texture and one that reads it. The
        // transitions behind a wait are redundant as waits, and kept: the next dispatch uses the texture.
        assert_eq!((p.needed, p.redundant, p.kept_for_state), (3, 7, 7));
        let waits = |p: &Plan| -> Vec<Verdict> {
            p.analysis.barriers.iter().filter(|b| b.resource == 0).map(|b| b.verdict).collect()
        };
        assert_eq!(waits(&p), [Verdict::Needed; 3]);
        let blind = plan_as(&f, Reading::BlindToHeaps, Chains::Unbroken).unwrap();
        // With no touch in the frame's records the interpreter leaves the frame unjudged; with one write
        // somewhere (a copy between two buffers) it judges, and finds nothing between the dispatches.
        assert_eq!((blind.needed, blind.redundant, blind.removed.len()), (0, 0, 0));
        let mut with_copy = cmds.clone();
        with_copy.insert(0, copy(2, 3));
        let f = with_heap(frame(vec![list(&with_copy)], &[0]), &[(slot::SRV, 9), (slot::UAV, 9), (slot::SRV, 1)]);
        assert_eq!(waits(&plan(&f).unwrap()), [Verdict::Needed; 3]);
        let blind = plan_as(&f, Reading::BlindToHeaps, Chains::Unbroken).unwrap();
        assert_eq!(waits(&blind), [Verdict::Redundant; 3]);
        assert_eq!(blind.needed, 0);
        assert!(blind.removed.len() >= 3, "the waits for all go: {:?}", blind.removed);
    }

    /// A transition is used by a command that may read its resource through the heap, though no record of the
    /// frame's holds that read (nothing writes the resource): it stays. The deriver as it was takes it out and
    /// has the next start from the state before it, so the dispatch finds the buffer in the wrong state.
    #[test]
    fn a_transition_used_through_the_heap_stays() {
        let cmds = [
            heaps(),
            compute_root(DIRECT),
            Cmd::Barriers { all: vec![moved(1, COMMON, SHADER)] },
            dispatch(),
            Cmd::Barriers { all: vec![moved(1, SHADER, SOURCE)] },
            copy(2, 1),
        ];
        let f = with_heap(frame(vec![list(&cmds)], &[0]), &[(slot::SRV, 1)]);
        let p = plan(&f).unwrap();
        assert!(touches_of(&p.derived, 0).is_empty(), "buffer 1 is only read");
        assert_eq!((p.needed, p.redundant, p.removed.len(), p.kept_for_state), (0, 2, 0, 2));
        let blind = plan_as(&f, Reading::BlindToHeaps, Chains::Unbroken).unwrap();
        let left = Cmd::all(&blind.pruned.lists[0].commands.0).unwrap();
        assert_eq!(left[2..], [dispatch(), Cmd::Barriers { all: vec![moved(1, COMMON, SOURCE)] }, copy(2, 1)]);
    }

    /// A transition is joined to the next of its resource only if that one starts from the state it set. Here
    /// the second submission's transition starts from the common state, not from the one the first
    /// submission's last transition set (the buffer decayed between): both stay as they are. The planner as it
    /// was takes the unused one out and has the next start from a state the buffer is not in.
    #[test]
    fn transitions_are_joined_only_in_an_unbroken_chain() {
        let first = [
            Cmd::Barriers { all: vec![moved(1, COMMON, SOURCE)] },
            copy(2, 1),
            Cmd::Barriers { all: vec![moved(1, SOURCE, SHADER)] },
        ];
        let second = [Cmd::Barriers { all: vec![moved(1, COMMON, DEST)] }, copy(1, 3)];
        let mut f = frame(vec![list(&first), list(&second)], &[0]);
        f.submits.push(wire::Submit { frame: 7, lists: vec![1], deltas: Vec::new(), views: Vec::new() });
        let p = plan(&f).unwrap();
        assert!(p.removed.is_empty());
        assert_eq!(p.pruned.lists, f.lists);
        let broken = plan_as(&f, Reading::Sound, Chains::Any).unwrap();
        assert_eq!(broken.removed.len(), 1);
        let left = Cmd::all(&broken.pruned.lists[1].commands.0).unwrap();
        assert_eq!(left[0], Cmd::Barriers { all: vec![moved(1, SOURCE, DEST)] }, "from a state it is not in");
    }

    /// An aliasing barrier stays though the interpreter finds it redundant: the write of one resource before
    /// it and the write of the other after it meet in memory the two share, which no record says.
    #[test]
    fn an_aliasing_barrier_stays() {
        let alias = Cmd::Barriers { all: vec![Barrier::Alias { flags: 0, before: 1, after: 2 }] };
        let cmds = [copy(1, 3), alias.clone(), copy(2, 3), uav(3)];
        let f = frame(vec![list(&cmds)], &[0]);
        let p = plan(&f).unwrap();
        assert_eq!((p.needed, p.redundant, p.removed.len(), p.kept_for_state), (0, 2, 1, 1));
        assert_eq!(Cmd::all(&p.pruned.lists[0].commands.0).unwrap(), [copy(1, 3), alias, copy(2, 3)]);
    }

    /// Seeded frames of copies, dispatches that index a heap, and barriers of every kind, on up to three
    /// lists, held against a reference that knows nothing of the deriver or the interpreter: it lists what
    /// each command touches (a copy its two buffers; a dispatch what the heap's views show) and every pair of
    /// commands that meet on a buffer with a write among them. Every pair that had a barrier over its buffer
    /// between its commands still has one in the pruned frame. The deriver as it was is caught by it; and the
    /// records with one touch between two barriers give the same plan as the records with every touch.
    #[test]
    fn seeded_frames_with_heaps_keep_every_pair_apart() {
        /// Per working command: (buffer, writes). Per barrier: the command it stands before, the buffer it is
        /// over (`NONE`: all).
        fn reference(f: &Frame) -> (Vec<Vec<(u32, bool)>>, Vec<(usize, u32)>) {
            let shown: Vec<(u32, bool)> = f.descriptor_heaps[0]
                .runs
                .iter()
                .filter(|(_, _, s)| s.kind != slot::EMPTY)
                .map(|(_, _, s)| (s.res, s.kind == slot::UAV))
                .collect();
            let (mut commands, mut barriers) = (Vec::new(), Vec::new());
            for &l in &f.submits[0].lists {
                for cmd in Cmd::all(&f.lists[l as usize].commands.0).unwrap() {
                    match cmd {
                        Cmd::CopyBuffer { dst, src, .. } => commands.push(vec![(dst, true), (src, false)]),
                        Cmd::Dispatch { .. } => commands.push(shown.clone()),
                        Cmd::GlobalSync {} => barriers.push((commands.len(), NONE)),
                        Cmd::Barriers { all } => {
                            for b in all {
                                match b {
                                    Barrier::Uav { res, .. } | Barrier::Transition { res, .. } => {
                                        barriers.push((commands.len(), res));
                                    }
                                    Barrier::Alias { .. } => unreachable!(),
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            (commands, barriers)
        }
        /// The pairs of commands that meet on a buffer with a write among them and a barrier over it between.
        fn apart(f: &Frame) -> HashSet<(usize, usize, u32)> {
            let (commands, barriers) = reference(f);
            let mut all = HashSet::new();
            for (y, later) in commands.iter().enumerate() {
                for (x, earlier) in commands[..y].iter().enumerate() {
                    for &(res, writes) in later {
                        let meets = earlier.iter().any(|&(r, w)| r == res && (w || writes));
                        let between = barriers.iter().any(|&(at, over)| at > x && at <= y && (over == NONE || over == res));
                        if meets && between {
                            all.insert((x, y, res));
                        }
                    }
                }
            }
            all
        }
        let mut seed = 0x0bad_5eed_1234_5679u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let (mut gone, mut caught, mut fewer) = (0, 0, 0);
        for _ in 0..2000 {
            let mut state = [COMMON; 4];
            let mut lists = Vec::new();
            for _ in 0..1 + next(3) {
                let mut cmds = vec![heaps(), compute_root(DIRECT)];
                for _ in 0..next(12) {
                    let res = 1 + next(3) as u32;
                    cmds.push(match next(8) {
                        0 => Cmd::GlobalSync {},
                        1 => uav(if next(3) == 0 { NONE } else { res }),
                        2 | 3 => {
                            let to = [COMMON, SOURCE, DEST, SHADER][next(4) as usize];
                            let from = std::mem::replace(&mut state[res as usize], to);
                            if from == to {
                                continue;
                            }
                            Cmd::Barriers { all: vec![moved(res, from, to)] }
                        }
                        4 | 5 => dispatch(),
                        _ => copy(res, 1 + next(3) as u32),
                    });
                }
                lists.push(list(&cmds));
            }
            let order: Vec<u32> = (0..lists.len() as u32).collect();
            // Each buffer: no view, a reading one, or a writing one.
            let views: Vec<(u8, u32)> =
                (1..=3).map(|res| ([slot::EMPTY, slot::SRV, slot::UAV][next(3) as usize], res)).collect();
            let f = with_heap(frame(lists, &order), &views);
            let p = plan(&f).unwrap();
            assert_eq!(p.derived.unknown, 0);
            gone += p.removed.len();
            let before = apart(&f);
            assert!(before.is_subset(&apart(&p.pruned)), "a pair is no longer kept apart");
            let (was, now) = (states(&f), states(&p.pruned));
            for (key, state) in &was {
                assert_eq!(now.get(key).copied().unwrap_or(COMMON), *state);
            }
            let blind = plan_as(&f, Reading::BlindToHeaps, Chains::Unbroken).unwrap();
            caught += usize::from(!before.is_subset(&apart(&blind.pruned)));
            let touches = |d: &Derived| d.records.iter().filter(|r| matches!(r, Record::Touch { .. })).count();
            if touches(&p.derived) == 0 {
                // Nothing in the frame may write anything: its records hold no touch, and the interpreter
                // leaves a frame of commands without touches unjudged.
                continue;
            }
            let every = plan_as(&f, Reading::EveryTouch, Chains::Unbroken).unwrap();
            assert_eq!(every.removed, p.removed);
            assert_eq!(every.pruned, p.pruned);
            assert_eq!((every.needed, every.redundant), (p.needed, p.redundant));
            fewer += touches(&every.derived) - touches(&p.derived);
        }
        assert!(gone > 1000, "{gone}");
        assert!(caught > 100, "the deriver that is blind to heaps must be caught: {caught}");
        assert!(fewer > 1000, "{fewer}");
    }

    /// A draw touches what its tables reach (by the root signature's ranges), its targets and its buffers; a
    /// dispatch what the compute side has bound.
    #[test]
    fn draws_touch_what_they_bind() {
        // A root signature with one table of two ranges: 2 slots at 0, and 1 slot right after.
        let mut body = Vec::new();
        let put = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        for v in [2u32, 1, 24, 0, 0, 0] {
            put(&mut body, v);
        }
        for v in [0u32, 0, 36] {
            put(&mut body, v);
        }
        for v in [2u32, 44] {
            put(&mut body, v);
        }
        for v in [0u32, 2, 0, 0, 0, 0, 1, 1, 0, 0, 0, u32::MAX] {
            put(&mut body, v);
        }
        let mut blob = b"DXBC".to_vec();
        blob.extend_from_slice(&[0; 16]);
        for v in [1u32, 0, 1, 36] {
            put(&mut blob, v);
        }
        blob.extend_from_slice(b"RTS0");
        put(&mut blob, body.len() as u32);
        blob.extend_from_slice(&body);
        assert_eq!(root_tables(&blob), Some(vec![vec![(0, 2), (2, 1)]]));
        assert_eq!(root_tables(&blob[..40]), None);

        let view = |kind: u8, res: u32| Slot { kind, res, ..Slot::EMPTY };
        let cmds = [
            Cmd::RootSignature { graphics: true, root: 5 },
            Cmd::Table { graphics: true, param: 0, heap: 8, slot: 1 },
            Cmd::Targets { colors: vec![view(slot::RTV, 9)], depth: None },
            Cmd::VertexBuffers { start: 0, count: 1, views: Some(vec![(Va::At { res: 1, offset: 16 }, 32, 8)]) },
            Cmd::Draw { vertices: 3, instances: 1, first: 0, first_instance: 0 },
            Cmd::RootSignature { graphics: false, root: 6 },
            Cmd::Table { graphics: false, param: 0, heap: 8, slot: 0 },
            Cmd::Dispatch { groups: [1, 1, 1] },
        ];
        let mut f = frame(vec![list(&cmds)], &[0]);
        f.roots = vec![(5, wire::Blob(blob))];
        // Slots: 0 a view of 3, 1 of 2, 2 a writing view of 3, 3 of 1, 4 of 2 (past the table's three).
        f.descriptor_heaps = vec![wire::DescriptorHeap {
            id: 8,
            kind: 0,
            count: 5,
            flags: 1,
            runs: vec![
                (0, 1, view(slot::SRV, 3)),
                (1, 1, view(slot::SRV, 2)),
                (2, 1, view(slot::UAV, 3)),
                (3, 1, view(slot::CBV, 1)),
            ],
        }];
        f.submits[0].views = vec![(8, 4, view(slot::UAV, 2))];
        let derived = derive(&f).unwrap();
        let touches = |command: u32| -> Vec<(u32, TouchHow, u32, u32)> {
            derived
                .records
                .iter()
                .filter_map(|r| match *r {
                    Record::Touch { command: c, resource, how, first, length, .. } if c == command => {
                        Some((resource & !HOST, how, first, length))
                    }
                    _ => None,
                })
                .collect()
        };
        use TouchHow::{Read, ReadWrite};
        // The draw: slots 1 to 3 of the heap (the table starts at 1), the vertex range, the target.
        assert_eq!(touches(0), [(1, Read, 0, 0), (1, Read, 16, 32), (2, Read, 0, 0), (3, ReadWrite, 0, 0), (9, ReadWrite, 0, 0)]);
        // The dispatch: root signature 6 is not in the capture, so its table reaches the heap's end.
        assert_eq!(touches(1), [(1, Read, 0, 0), (2, ReadWrite, 0, 0), (3, ReadWrite, 0, 0)]);
        let passes: Vec<_> = derived.records.iter().filter(|r| matches!(r, Record::Pass { .. })).collect();
        assert_eq!(passes.len(), 1);
        assert!(matches!(passes[0], Record::Pass { first_command: 0, commands: 2, frame: 7, .. }));
        // The texture's subresources a check reads: three mips of two layers; buffers one each.
        assert_eq!(written(&f, &derived.records).len(), 6 + 2);
    }
}
