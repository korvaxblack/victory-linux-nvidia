//! Frame structure for the reverse-engineering harness (component D): for the frames `VICTORY_RE_FRAME` picks,
//! the title's commands, every barrier host lists receive (the title's or ours), queue signals, waits and
//! presents, indirect executions, and the work our layer added.
//!
//! Lists are recorded on many threads and run in the order they are submitted, so what a list gathers is held
//! by list and written when the list is sent ([`sent`]): command indices are the order of the frame's run.
//!
//! What these records do not hold: what draws and dispatches touch, and the programs they run. Neither is
//! known at the places this module is called from; `victory_re::hazard` leaves the barriers of a frame without
//! touches unjudged, and the replay's prune check (`crate::replay::prune`) judges a captured frame, which holds
//! both.
//!
//! Off (no `VICTORY_RE`, or no `VICTORY_RE_FRAME`): every call below is one load and a branch.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use victory_re::{BarrierKind, CommandKind, Origin, OwnWorkKind, QueueEventKind, Record};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::host::HostList;

/// Host resources are host-only ids in the records (§2.2, type 22): the top bit is set.
const HOST: u32 = 1 << 31;
/// What a list may gather before it is sent or reset.
const MOST: usize = 1 << 20;

/// The frames recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Frames {
    None,
    Every(u64),
    These(Vec<u64>),
}

impl Frames {
    /// From `VICTORY_RE_FRAMES` (`every:<k>`, or `n,m,…`) and `VICTORY_RE_FRAME` (`1`: every 300th frame).
    fn parse(frame: Option<&str>, frames: Option<&str>) -> Frames {
        if let Some(text) = frames.map(str::trim).filter(|t| !t.is_empty()) {
            if let Some(k) = text.strip_prefix("every:") {
                return k.trim().parse().ok().filter(|&k| k > 0).map_or(Frames::None, Frames::Every);
            }
            let these: Vec<u64> = text.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            return if these.is_empty() { Frames::None } else { Frames::These(these) };
        }
        if frame.map(str::trim) == Some("1") { Frames::Every(300) } else { Frames::None }
    }

    fn has(&self, frame: u64) -> bool {
        match self {
            Frames::None => false,
            Frames::Every(k) => frame > 0 && frame.is_multiple_of(*k),
            Frames::These(these) => these.contains(&frame),
        }
    }

    /// Whether lists recorded during `frame` are gathered: those of a picked frame, and of the one before
    /// (the title records a frame's lists ahead of their run).
    fn gathers(&self, frame: u64) -> bool {
        self.has(frame) || self.has(frame + 1)
    }
}

fn frames() -> &'static Frames {
    static FRAMES: OnceLock<Frames> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let var = |name: &str| std::env::var(name).ok();
        Frames::parse(var("VICTORY_RE_FRAME").as_deref(), var("VICTORY_RE_FRAMES").as_deref())
    })
}

/// The frame being recorded: `victory_re::current_frame()`, the harness's one frame number (it rises at each
/// present, with the Frame record the present gives).
#[inline]
fn frame_now() -> u64 {
    u64::from(victory_re::current_frame())
}

/// Whether anything is gathered now. The only thing an off run executes here is the first load.
#[inline]
fn on() -> bool {
    victory_re::recording() && frames().gathers(frame_now())
}

/// What a list gathered, in the order it was recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// A command; for an indirect execution its arguments' first byte and length in their buffer, whether it
    /// ran with a host pipeline, and the chunk of title memory the arguments lie in (0: not known).
    Command { kind: CommandKind, indirect: Option<(u32, u32, bool, u32)> },
    /// A barrier: `resource` and `other` are host resource pointers (0: none).
    Barrier { origin: Origin, kind: BarrierKind, resource: usize, other: usize, sub: u16, from: u32, to: u32 },
    Own { kind: OwnWorkKind, count: u16, bytes: u32 },
}

/// The gathering and the writing, apart from the process's switches so that it is tested as it is.
#[derive(Default)]
struct Gatherer {
    lists: HashMap<usize, Vec<Item>>,
    /// The frame being written, its next command index, and the numbers given to its lists and resources.
    frame: u64,
    next: u32,
    list_ids: HashMap<usize, u16>,
    resource_ids: HashMap<usize, u32>,
    /// The deliberately broken gatherer of the ordering test: commands are numbered when they are recorded.
    #[cfg(test)]
    numbered_when_recorded: Option<u32>,
}

impl Gatherer {
    fn gather(&mut self, list: usize, item: Item) {
        let items = self.lists.entry(list).or_default();
        if items.len() < MOST {
            items.push(item);
        }
        #[cfg(test)]
        if let (Some(n), Item::Command { .. }) = (&mut self.numbered_when_recorded, item) {
            *n += 1;
        }
    }

    fn reset(&mut self, list: usize) {
        self.lists.remove(&list);
    }

    fn begin(&mut self, frame: u64) {
        if self.frame != frame {
            self.frame = frame;
            self.next = 0;
            self.list_ids.clear();
            self.resource_ids.clear();
        }
    }

    /// `lists` go to the card during `frame`, in this order: what they gathered is written if the frame is
    /// picked, and dropped if not.
    fn sent(&mut self, picked: bool, frame: u64, lists: &[usize], put: &mut dyn FnMut(Record)) {
        self.begin(frame);
        let frame = frame as u32;
        for list in lists {
            let Some(items) = self.lists.remove(list) else { continue };
            if !picked {
                continue;
            }
            let ids = self.list_ids.len() as u16;
            let id = *self.list_ids.entry(*list).or_insert(ids);
            #[cfg(test)]
            let mut early = self.numbered_when_recorded.map(|n| n.saturating_sub(items.len() as u32));
            for item in items {
                match item {
                    Item::Command { kind, indirect } => {
                        #[allow(unused_mut)]
                        let mut index = self.next;
                        #[cfg(test)]
                        if let Some(early) = &mut early {
                            index = *early;
                            *early += 1;
                        }
                        put(Record::Command { frame, index, list: id, kind, program: 0, origin: Origin::Title });
                        if let Some((first, length, hosted, chunk)) = indirect {
                            put(Record::IndirectArgs {
                                command: index,
                                resource: chunk,
                                first,
                                length,
                                producer: u32::MAX,
                                producer_program: 0,
                                producer_hosted: hosted,
                                clamp_changed: u32::MAX,
                            });
                        }
                        self.next += 1;
                    }
                    Item::Barrier { origin, kind, resource, other, sub, from, to } => {
                        let mut id_of = |pointer: usize| {
                            let n = self.resource_ids.len() as u32;
                            if pointer == 0 { 0 } else { *self.resource_ids.entry(pointer).or_insert(HOST | (n + 1)) }
                        };
                        let (resource, other) = (id_of(resource), id_of(other));
                        put(Record::Barrier {
                            frame,
                            before_command: self.next,
                            list: id,
                            origin,
                            kind,
                            resource,
                            subresource: sub,
                            // An aliasing barrier carries the other resource here (`victory_re::hazard`).
                            from: if kind == BarrierKind::Aliasing { other } else { from },
                            to,
                        });
                    }
                    Item::Own { kind, count, bytes } => {
                        put(Record::OwnWork { frame, kind, count, bytes, nanos: u32::MAX });
                    }
                }
            }
        }
    }
}

static GATHERER: Mutex<Option<Gatherer>> = Mutex::new(None);

fn with(f: impl FnOnce(&mut Gatherer)) {
    f(GATHERER.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Gatherer::default));
}

thread_local! {
    /// Above 0 while this thread is in one of the title's barrier calls.
    static TITLE: Cell<u32> = const { Cell::new(0) };
}

/// While it lives, the barriers this thread records into host lists are the title's.
pub(crate) struct TitleBarriers;

impl Drop for TitleBarriers {
    fn drop(&mut self) {
        TITLE.with(|t| t.set(t.get().saturating_sub(1)));
    }
}

fn tapped(list: &ID3D12GraphicsCommandList) -> usize {
    // SAFETY: a live list of ours, recorded into by this thread alone.
    unsafe { crate::replay::prune_tap::tap(list.as_raw()) };
    list.as_raw() as usize
}

/// The title's barrier call on `list` begins: until what this returns is dropped, barriers recorded by this
/// thread are tagged the title's; all others are ours.
#[inline]
pub(crate) fn title_barriers(list: &HostList) -> Option<TitleBarriers> {
    if !on() {
        return None;
    }
    tapped(&list.list);
    TITLE.with(|t| t.set(t.get() + 1));
    Some(TitleBarriers)
}

/// The title recorded a command into `list`.
#[inline]
pub(crate) fn command(list: &HostList, kind: CommandKind) {
    if on() {
        let list = tapped(&list.list);
        with(|g| g.gather(list, Item::Command { kind, indirect: None }));
    }
}

/// The title recorded an indirect execution: its arguments are at `address` of title memory, `first` bytes into
/// their buffer, and are `length` long; `ran`: it ran with a host pipeline. The arguments' resource in the
/// record is the chunk that shows at `address` (`crate::re_mem`'s lookup; 0 where the memory hooks do not
/// record).
#[inline]
pub(crate) fn indirect(list: Option<&HostList>, dispatch: bool, address: u64, first: u64, length: u64, ran: bool) {
    if on()
        && let Some(list) = list
    {
        let list = tapped(&list.list);
        let kind = if dispatch { CommandKind::IndirectDispatch } else { CommandKind::IndirectDraw };
        let fit = |v: u64| v.min(u64::from(u32::MAX)) as u32;
        let chunk = crate::re_mem::chunk_at(address);
        with(|g| g.gather(list, Item::Command { kind, indirect: Some((fit(first), fit(length), ran, chunk)) }));
    }
}

/// Our clamp of `bytes` of indirect arguments was recorded into `list`.
#[inline]
pub(crate) fn clamp(list: &ID3D12GraphicsCommandList, bytes: u64) {
    if on() {
        let list = tapped(list);
        let bytes = bytes.min(u64::from(u32::MAX)) as u32;
        with(|g| g.gather(list, Item::Own { kind: OwnWorkKind::ClampPass, count: 1, bytes }));
    }
}

/// A submission's list got a prelude of ours, with `uploads` texture uploads in it.
#[inline]
pub(crate) fn prelude(list: Option<&ID3D12CommandList>, uploads: usize) {
    if on()
        && let Some(list) = list.and_then(|l| l.cast::<ID3D12GraphicsCommandList>().ok())
        && uploads > 0
    {
        let list = list.as_raw() as usize;
        let count = uploads.min(usize::from(u16::MAX)) as u16;
        with(|g| g.gather(list, Item::Own { kind: OwnWorkKind::PreludeUpload, count, bytes: 0 }));
    }
}

/// A submission has card work of ours: a send list (`Some`), and with `Some(true)` a compare behind it.
#[inline]
pub(crate) fn card(compare: Option<bool>) {
    if on()
        && let Some(compare) = compare
    {
        let frame = frame_now();
        if frames().has(frame) {
            let own = |kind| Record::OwnWork { frame: frame as u32, kind, count: 1, bytes: 0, nanos: u32::MAX };
            victory_re::put(&own(OwnWorkKind::SendList));
            if compare {
                victory_re::put(&own(OwnWorkKind::Compare));
            }
        }
    }
}

/// These lists go to the card now, in this order. Each is tapped for its next recording.
#[inline]
pub(crate) fn sent(lists: &[Option<ID3D12CommandList>]) {
    if on() {
        let lists: Vec<usize> = lists
            .iter()
            .flatten()
            .filter_map(|l| l.cast::<ID3D12GraphicsCommandList>().ok())
            .map(|l| tapped(&l))
            .collect();
        let frame = frame_now();
        with(|g| g.sent(frames().has(frame), frame, &lists, &mut |record| victory_re::put(&record)));
    }
}

/// A queue of kind `queue` signals, waits or presents.
#[inline]
pub(crate) fn queue_event(queue: u32, kind: QueueEventKind, value: u64) {
    if victory_re::recording() {
        let frame = frame_now();
        if frames().has(frame) {
            victory_re::put(&Record::QueueEvent { frame: frame as u32, queue: queue as u8, kind, value });
        }
    }
}

/// What one host barrier is, as gathered.
fn item_of(b: &D3D12_RESOURCE_BARRIER, origin: Origin) -> Item {
    let pointer = |resource: &std::mem::ManuallyDrop<Option<ID3D12Resource>>| -> usize {
        // SAFETY: an interface pointer or null, only looked at.
        unsafe { std::mem::transmute_copy(resource) }
    };
    // SAFETY: a barrier's type says which part of it holds.
    unsafe {
        match b.Type {
            D3D12_RESOURCE_BARRIER_TYPE_UAV => {
                let resource = pointer(&b.Anonymous.UAV.pResource);
                // On no resource it waits for every shader write: the host's full wait.
                let kind = if resource == 0 { BarrierKind::FullWait } else { BarrierKind::Uav };
                Item::Barrier { origin, kind, resource, other: 0, sub: u16::MAX, from: 0, to: 0 }
            }
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => {
                let a = &b.Anonymous.Aliasing;
                let (resource, other) = (pointer(&a.pResourceAfter), pointer(&a.pResourceBefore));
                Item::Barrier { origin, kind: BarrierKind::Aliasing, resource, other, sub: u16::MAX, from: 0, to: 0 }
            }
            _ => {
                let t = &b.Anonymous.Transition;
                Item::Barrier {
                    origin,
                    kind: BarrierKind::Transition,
                    resource: pointer(&t.pResource),
                    other: 0,
                    sub: t.Subresource.min(u32::from(u16::MAX)) as u16,
                    from: t.StateBefore.0 as u32,
                    to: t.StateAfter.0 as u32,
                }
            }
        }
    }
}

/// Host list `list` receives these barriers (from the tap, `crate::replay::prune_tap`).
#[inline]
pub(crate) fn host_barriers(list: usize, barriers: &[D3D12_RESOURCE_BARRIER]) {
    if on() {
        let origin = if TITLE.with(Cell::get) > 0 { Origin::Title } else { Origin::Ours };
        with(|g| barriers.iter().for_each(|b| g.gather(list, item_of(b, origin))));
    }
}

/// Host list `list` was reset: what it gathered and did not send is dropped.
#[inline]
pub(crate) fn list_reset(list: usize) {
    if victory_re::recording() {
        with(|g| g.reset(list));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switches_pick_the_frames() {
        assert_eq!(Frames::parse(None, None), Frames::None);
        assert_eq!(Frames::parse(Some("0"), None), Frames::None);
        assert_eq!(Frames::parse(Some("1"), None), Frames::Every(300));
        assert_eq!(Frames::parse(Some("1"), Some("every:7")), Frames::Every(7));
        assert_eq!(Frames::parse(None, Some(" 4, 9,x ")), Frames::These(vec![4, 9]));
        assert_eq!(Frames::parse(Some("1"), Some("every:0")), Frames::None);
        assert_eq!(Frames::parse(Some("1"), Some("nothing")), Frames::None);
        let every = Frames::Every(300);
        assert!(!every.has(0) && every.has(300) && !every.has(301) && every.has(600));
        assert!(every.gathers(299) && every.gathers(300) && !every.gathers(301) && !every.gathers(298));
        let these = Frames::These(vec![4, 9]);
        assert!(these.has(4) && these.has(9) && !these.has(5));
        assert!(these.gathers(3) && these.gathers(8) && !these.gathers(5));
        assert!(!Frames::None.gathers(0) && !Frames::None.has(1));
    }

    /// Without the master switch nothing is gathered and nothing is written, whatever is called. (In this
    /// process `victory_re::recording()` is false, as in every run without `VICTORY_RE`.)
    #[test]
    fn nothing_is_gathered_without_the_switch() {
        assert!(!on());
        queue_event(1, QueueEventKind::Present, 5);
        card(Some(true));
        sent(&[]);
        prelude(None, 3);
        indirect(None, true, 0, 0, 12, true);
        list_reset(64);
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        host_barriers(64, &[barrier]);
        assert!(GATHERER.lock().unwrap().is_none(), "the gatherer was never made");
        assert_eq!(TITLE.with(Cell::get), 0);
    }

    fn uav(resource: usize, origin: Origin) -> Item {
        Item::Barrier { origin, kind: BarrierKind::Uav, resource, other: 0, sub: u16::MAX, from: 0, to: 0 }
    }
    fn draw() -> Item {
        Item::Command { kind: CommandKind::Draw, indirect: None }
    }

    /// Two lists recorded turn by turn (as two threads do) and sent in the other order: the records come in
    /// the order of the run, each barrier before the command that follows it in its own list.
    fn scene(g: &mut Gatherer) -> Vec<Record> {
        const A: usize = 0x1000;
        const B: usize = 0x2000;
        g.gather(A, draw());
        g.gather(B, uav(0x50, Origin::Title));
        g.gather(B, Item::Command { kind: CommandKind::IndirectDispatch, indirect: Some((16, 24, true, 44)) });
        g.gather(A, uav(0x60, Origin::Ours));
        g.gather(A, Item::Own { kind: OwnWorkKind::ClampPass, count: 1, bytes: 48 });
        g.gather(A, draw());
        g.gather(B, Item::Barrier {
            origin: Origin::Ours,
            kind: BarrierKind::Aliasing,
            resource: 0x50,
            other: 0x70,
            sub: u16::MAX,
            from: 0,
            to: 0,
        });
        let mut out = Vec::new();
        g.sent(true, 9, &[B, 0x3000, A], &mut |r| out.push(r));
        out
    }

    fn expected() -> Vec<Record> {
        let command = |index, list, kind| Record::Command { frame: 9, index, list, kind, program: 0, origin: Origin::Title };
        let barrier = |before_command, list, origin, kind, resource, from| Record::Barrier {
            frame: 9,
            before_command,
            list,
            origin,
            kind,
            resource,
            subresource: u16::MAX,
            from,
            to: 0,
        };
        vec![
            barrier(0, 0, Origin::Title, BarrierKind::Uav, HOST | 1, 0),
            command(0, 0, CommandKind::IndirectDispatch),
            Record::IndirectArgs {
                command: 0,
                // The chunk the arguments lie in, as the memory hooks' lookup gave it.
                resource: 44,
                first: 16,
                length: 24,
                producer: u32::MAX,
                producer_program: 0,
                producer_hosted: true,
                clamp_changed: u32::MAX,
            },
            barrier(1, 0, Origin::Ours, BarrierKind::Aliasing, HOST | 1, HOST | 2),
            command(1, 1, CommandKind::Draw),
            barrier(2, 1, Origin::Ours, BarrierKind::Uav, HOST | 3, 0),
            Record::OwnWork { frame: 9, kind: OwnWorkKind::ClampPass, count: 1, bytes: 48, nanos: u32::MAX },
            command(2, 1, CommandKind::Draw),
        ]
    }

    #[test]
    fn records_come_in_the_order_of_the_run() {
        let mut g = Gatherer::default();
        assert_eq!(scene(&mut g), expected());
        assert!(g.lists.is_empty());
        // The next submission of the frame goes on from there; a new frame starts again at 0.
        g.gather(0x1000, draw());
        let mut out = Vec::new();
        g.sent(true, 9, &[0x1000], &mut |r| out.push(r));
        assert!(matches!(out[0], Record::Command { index: 3, list: 1, .. }));
        g.gather(0x1000, draw());
        out.clear();
        g.sent(true, 10, &[0x1000], &mut |r| out.push(r));
        assert!(matches!(out[0], Record::Command { frame: 10, index: 0, list: 0, .. }));
    }

    /// The negative control: a gatherer that numbers commands as they are recorded gives another order of the
    /// run, and the test above would fail on it.
    #[test]
    fn numbering_at_record_time_is_caught() {
        let mut broken = Gatherer { numbered_when_recorded: Some(0), ..Gatherer::default() };
        assert_ne!(scene(&mut broken), expected());
    }

    /// A list sent in a frame that is not picked writes nothing and is forgotten; so is a list reset before
    /// it is sent.
    #[test]
    fn lists_of_other_frames_and_reset_lists_write_nothing() {
        let mut g = Gatherer::default();
        g.gather(1, draw());
        g.gather(2, draw());
        g.reset(2);
        let mut out = Vec::new();
        g.sent(false, 8, &[1, 2], &mut |r| out.push(r));
        g.sent(true, 9, &[1, 2], &mut |r| out.push(r));
        assert!(out.is_empty() && g.lists.is_empty());
    }

    #[test]
    fn host_barriers_are_gathered_as_they_are() {
        let transition = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: a pointer-sized field that is never used as an object here.
                    pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(0x80usize) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATES(4),
                    StateAfter: D3D12_RESOURCE_STATES(128),
                }),
            },
        };
        assert_eq!(item_of(&transition, Origin::Title), Item::Barrier {
            origin: Origin::Title,
            kind: BarrierKind::Transition,
            resource: 0x80,
            other: 0,
            sub: u16::MAX,
            from: 4,
            to: 128,
        });
        let wait = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        assert!(matches!(item_of(&wait, Origin::Ours), Item::Barrier { kind: BarrierKind::FullWait, resource: 0, origin: Origin::Ours, .. }));
    }
}
