//! Placement by table in the layer (`VICTORY_PLACE=<table file>`, diagnostics builds, off by default): the
//! switch, the table, the check, and the hooks at the two allocation calls whose address the system or the layer
//! chooses. The decision is `victory_re::place` (pure, model-tested); the study, the plan and what is blocked
//! are `notes/PLACE-PLAN.md`; the owner's steps are in `docs/reverse-engineering.md`.
//!
//! **What a run with the switch does today.** For every virtual allocation and every heap the title makes, the
//! hook makes the area's context key as the recorder would (`victory_re::place::key_at_allocation`; one stack
//! capture, no recorder needed), and the placer decides: class 2 at an address of the system's choice is to be
//! placed, everything else stays, each with its reason. A decision to place then asks the layer's [`Card`],
//! and **the layer's card gives no memory yet** ([`answer`]): no way of handing the title card memory could be
//! proven without the card ([`Why::NoWay`]). So every such area stays on today's path too, and the log says
//! which, how many bytes, and why. The hooks run after the allocation and change nothing they are given.
//!
//! **What it measures.** Once a run, at the first decision to place with a device there, the card makes one
//! small buffer in card memory the processor maps (`Host::mapped_card_buffer`, the windows' own), logs where
//! the driver mapped it and lets it go. A request whose bounds that address breaks then falls back as
//! [`Why::Address`]: whether the driver maps inside the range the title's calls allow is what decides which
//! way of giving memory is open at all.
//!
//! **The check.** With the harness recording (`VICTORY_RE`, `VICTORY_RE_MEM=1`; reads need a read watch), the
//! run's records are tested against the table as in check mode (`victory_re::check::Session`); a contradiction
//! of a class 2 or 3 key is logged and puts the key on today's path for the rest of the run. Without records
//! there is no check, and the log says so.
//!
//! Off, each hook is one relaxed load and a branch ([`on`]).

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use victory_re::attribution::Of;
use victory_re::check::{Rule, Session};
use victory_re::place::{Card, Placer, Request, Shape, Why, fits, key_at_allocation};
use victory_re::table::Table;
use victory_re::{ContextKey, Entry, Record};

use crate::re_check::Off;

/// Whether the run places by a table: `VICTORY_PLACE` named one that was read ([`start`]).
static ON: AtomicBool = AtomicBool::new(false);

/// Whether placement is on: one relaxed load.
#[inline]
pub fn on() -> bool {
    #[cfg(test)]
    if tests::on() {
        return true;
    }
    ON.load(Relaxed)
}

/// Frames skipped before the walk: none. The walk passes over our own frames by address (`chain_of`), and how many
/// of them sit above the title's call depends on inlining, which differs between this hook and the other
/// (`crate::re_mem`, `crate::re_place`). A fixed count of 2 swallowed the title's innermost frame in one of the
/// two and not the other, so the placer's keys never met the table's. Both must stay at 0 to agree.
const SKIP: u32 = 0;

/// The unit the system hands virtual memory out on, and the least alignment of a heap.
const K64: u64 = 64 << 10;

/// The run's placement: the placer and where card memory comes from.
struct Run {
    placer: Placer,
    card: Box<dyn Card + Send>,
    /// The lines said (the tests read them; a run logs them).
    #[cfg(test)]
    said: Vec<String>,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

fn with_run<R>(f: impl FnOnce(&mut Run) -> R) -> Option<R> {
    #[cfg(test)]
    if tests::on() {
        return tests::with_run(f);
    }
    RUN.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(f)
}

fn say(run: &mut Run, line: String, warn: bool) {
    if warn {
        tracing::warn!("{line}");
    } else {
        tracing::info!("{line}");
    }
    #[cfg(test)]
    run.said.push(line);
    #[cfg(not(test))]
    let _ = run;
}

/// What a hook does when placement is on, out of line.
#[cold]
#[inline(never)]
fn cold<R>(f: impl FnOnce() -> R) -> R {
    f()
}

// ---------------------------------------------------------------------------------------------------------------
// The table.

/// Where the file `VICTORY_PLACE` names may be: as given, and, for an absolute Linux path, through Wine's `Z:`
/// drive (`play.sh` hands this variable on as it is).
fn candidates(value: &OsStr) -> Vec<PathBuf> {
    let mut all = vec![PathBuf::from(value)];
    if let Some(text) = value.to_str()
        && text.starts_with('/')
    {
        all.push(PathBuf::from(format!("Z:{}", text.replace('/', "\\"))));
    }
    all
}

/// The table `VICTORY_PLACE=value` names, for a run of `build`: read as check mode reads its table (a table of
/// another build of the title is refused: its keys are that build's).
fn load(value: Option<&OsStr>, build: [u8; 16]) -> Result<Table, Off> {
    let value = value.filter(|v| !v.is_empty()).ok_or(Off::NotAsked)?;
    let mut first = None;
    for path in candidates(value) {
        match crate::re_check::read_table(&path, build) {
            Ok(table) => return Ok(table),
            // (A file that is there but of another build says more than one that is not there.)
            Err(other @ Off::OtherBuild { .. }) => return Err(other),
            Err(why) => first = first.or(Some(why)),
        }
    }
    Err(first.unwrap_or(Off::NoTable))
}

// ---------------------------------------------------------------------------------------------------------------
// The card.

/// What the card said when asked for memory the processor maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mapped {
    /// It gave none (no resizable BAR, no memory).
    Refused,
    /// The driver mapped it at this address.
    At(u64),
}

/// Why `request` gets no card memory from the layer today, given what the card said. An address outside the
/// request's bounds closes the way of handing the title the driver's mapping; inside them, the way is still
/// unproven (`notes/PLACE-PLAN.md`: the system does not know such memory), so nothing is given either.
fn answer(mapped: Mapped, request: &Request) -> Why {
    match mapped {
        Mapped::Refused => Why::Refused,
        Mapped::At(at) if !fits(at, request.size, request.shape) => Why::Address(at),
        Mapped::At(_) => Why::NoWay,
    }
}

/// The run's card: the host device's.
struct LayerCard {
    /// Where the driver mapped the one buffer asked for, once asked.
    mapped: Option<Mapped>,
}

impl Card for LayerCard {
    fn room(&mut self) -> Result<Option<(u64, u64)>, Why> {
        // (Not `host()`: that would make the device, and this is an allocation call of the title's.)
        let host = crate::host::made_host().ok_or(Why::NoDevice)?;
        Ok(host.video_memory().map(|[budget, used, ..]| (budget, used)))
    }

    fn give(&mut self, request: &Request) -> Result<u64, Why> {
        let host = crate::host::made_host().ok_or(Why::NoDevice)?;
        let mapped = *self.mapped.get_or_insert_with(|| match host.mapped_card_buffer(K64, true) {
            Some((buffer, data)) => {
                let at = data as u64;
                tracing::info!(
                    "placement: the driver maps card memory at {at:#x} (one 64 KiB buffer, let go again); a \
                     request is held against this address"
                );
                drop(buffer);
                Mapped::At(at)
            }
            None => {
                tracing::warn!("placement: the card gives no memory the processor maps (no resizable BAR, or the driver does not offer it)");
                Mapped::Refused
            }
        });
        Err(answer(mapped, request))
    }

    fn take_back(&mut self, _: u64, _: u64) {}
}

// ---------------------------------------------------------------------------------------------------------------
// The check.

/// A contradiction check mode's rules found in the run's records: its key, if of class 2 or 3, stays on
/// today's path from here on.
fn noted(record: &Record) {
    let Record::Contradiction { key, rule, .. } = *record else {
        return;
    };
    let Some(rule) = Rule::from_raw(rule) else {
        return;
    };
    with_run(|run| {
        if let Some(line) = run.placer.contradicted(key, rule) {
            say(run, line, true);
        }
    });
}

/// [`noted`], and the contradiction written beside the run's records (when check mode does not write it).
fn noted_and_recorded(record: &Record) {
    victory_re::put_quiet(record);
    noted(record);
}

/// Starts placement if `VICTORY_PLACE` names a table: called once by the launcher, after the harness's writer
/// and check mode have started and the title's build is known, before the title runs. Whether it is on.
pub fn start() -> bool {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let value = std::env::var_os("VICTORY_PLACE");
        let table = match load(value.as_deref(), victory_re::build()) {
            Ok(table) => table,
            Err(Off::NotAsked | Off::NoTable) => return,
            Err(Off::Unreadable(why)) => {
                tracing::warn!(%why, "placement: VICTORY_PLACE's table cannot be read; nothing is placed, everything as without the switch");
                return;
            }
            Err(Off::OtherBuild { table, run }) => {
                tracing::warn!(%table, %run, "placement: VICTORY_PLACE's table is of another build of the title; nothing is placed, everything as without the switch");
                return;
            }
        };
        tracing::info!(
            keys = table.keys.len(),
            build = %table.build,
            "placement: on (VICTORY_PLACE). The layer decides for every virtual allocation and heap; it has no proven way yet to hand the title card memory, so each area it would place stays on today's path and is logged with its bytes and the reason (notes/PLACE-PLAN.md)"
        );
        for line in victory_re::place::census(&table) {
            tracing::info!("{line}");
        }
        *RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Run {
            placer: Placer::new(&table),
            card: Box::new(LayerCard { mapped: None }),
            #[cfg(test)]
            said: Vec::new(),
        });
        if victory_re::recording() {
            // (Check mode on its own table writes the contradictions it finds; ours are then only noted.)
            let record: fn(&Record) = if crate::re_check::start() { noted } else { noted_and_recorded };
            let session: &'static Session = Box::leak(Box::new(Session::new(&table, record)));
            victory_re::subscribe(session);
            if crate::re_mem::on() {
                tracing::info!("placement: the run's records are tested against the table; a key that contradicts its class stays on today's path");
            } else {
                tracing::warn!("placement: VICTORY_RE_MEM=1 is not set, so no memory record is made: only what other recorders put is tested against the table");
            }
        } else {
            tracing::warn!("placement: VICTORY_RE=<dir> is not set (or was refused), so there are no records to test against the table: the run is not checked");
        }
        ON.store(true, Relaxed);
    });
    ON.load(Relaxed)
}

// ---------------------------------------------------------------------------------------------------------------
// The hooks.

/// The hash of the title's chain at this call ([`victory_re::context_key`]).
fn chain(entry: Entry) -> ContextKey {
    #[cfg(test)]
    if let Some(chain) = tests::chain() {
        return chain;
    }
    victory_re::context_key(entry, SKIP).0
}

/// Who chooses the address of an `XMemVirtualAlloc`: the title if it gave a base; else nobody yet if the call
/// commits nothing (a reservation); else the system, from `lowest` to `highest` (the range the call's flags
/// allow), on a multiple of `alignment` and of 64 KiB.
pub fn allocation_shape(base_given: bool, commits: bool, lowest: u64, highest: u64, alignment: u64) -> Shape {
    if base_given {
        Shape::TitleAddress
    } else if !commits {
        Shape::Reservation
    } else {
        Shape::Fresh { lowest, highest, alignment: alignment.max(K64) }
    }
}

/// The title made an area at `entry` that is `of`, `size` bytes, its address chosen as `shape` says: the
/// placer's decision, with its line logged if one is due.
fn asked(entry: Entry, of: Of, size: u64, shape: Shape) -> Option<Result<u64, Why>> {
    let chain = chain(entry);
    // (A key that needs another chunk is not one of these two entries'; 0 is in no table.)
    let key = key_at_allocation(entry, chain, of).unwrap_or(ContextKey(0));
    let request = Request { key, entry, size, shape };
    with_run(|run| {
        let (outcome, line) = run.placer.place(&request, run.card.as_mut());
        if let Some(line) = line {
            say(run, line, false);
        }
        outcome
    })
}

/// `XMemVirtualAlloc` returned `at` (null: refused) for `size` bytes of `kind`, `flags` and `protection` as the
/// title asked, its address chosen as `shape` says ([`allocation_shape`]). The hook observes: the allocation
/// is the system's, as without the switch.
#[inline]
pub fn virtual_allocated(at: usize, size: usize, kind: u32, flags: u64, protection: u32, shape: Shape) {
    if !on() || at == 0 {
        return;
    }
    cold(|| {
        asked(Entry::VirtualAlloc, Of::Allocation { kind, flags, protection }, size as u64, shape);
    })
}

/// The title made a heap of `size` bytes through the device (`resource::create_heap`), on a multiple of
/// `alignment`. The hook observes: the heap's memory is the layer's allocator's, as without the switch.
#[inline]
pub(crate) fn heap_made(size: u64, alignment: u64) {
    if !on() {
        return;
    }
    cold(|| {
        let shape = Shape::Fresh { lowest: 0, highest: u64::MAX, alignment: alignment.max(K64) };
        asked(Entry::Heap, Of::Other, size, shape);
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use victory_re::classify::Class;

    thread_local! {
        /// This thread's hooks ask this run, not the process's.
        static RUN_HERE: RefCell<Option<Run>> = const { RefCell::new(None) };
        /// The chain's hash this thread's hooks see.
        static CHAIN: Cell<Option<ContextKey>> = const { Cell::new(None) };
    }

    pub(super) fn on() -> bool {
        RUN_HERE.with(|r| r.try_borrow().map_or(true, |r| r.is_some()))
    }

    pub(super) fn with_run<R>(f: impl FnOnce(&mut Run) -> R) -> Option<R> {
        RUN_HERE.with(|r| r.borrow_mut().as_mut().map(f))
    }

    pub(super) fn chain() -> Option<ContextKey> {
        CHAIN.get()
    }

    const BUILD: [u8; 16] = [0xAB; 16];

    fn table_text(build: &[u8; 16], keys: &[(u64, Class)]) -> String {
        let mut text = format!("format = 1\nbuild = \"{}\"\nsessions = 1\n", victory_re::format::hex(build));
        for (key, class) in keys {
            text += &format!(
                "\n[[key]]\nid = \"{key:016x}\"\nentry = 1\nkind = 0\nsize_class = 12\nclass = {}\n\
                 evidence = {{ instances = 1, frames = 1, sessions = 1 }}\n",
                *class as u8
            );
        }
        text
    }

    /// A card of the tests' own: a budget with nothing used, and what the driver said when asked.
    struct TestCard(Mapped, u32);

    impl Card for TestCard {
        fn room(&mut self) -> Result<Option<(u64, u64)>, Why> {
            Ok(Some((1 << 30, 0)))
        }
        fn give(&mut self, request: &Request) -> Result<u64, Why> {
            self.1 += 1;
            Err(answer(self.0, request))
        }
        fn take_back(&mut self, _: u64, _: u64) {}
    }

    /// `f` with this thread's hooks on, asking a placer of `keys` and a card that maps at `mapped`; the lines
    /// said.
    fn placing<R>(keys: &[(u64, Class)], mapped: Mapped, f: impl FnOnce() -> R) -> (R, Vec<String>) {
        let table = Table::parse(&table_text(&BUILD, keys)).unwrap();
        let run = Run { placer: Placer::new(&table), card: Box::new(TestCard(mapped, 0)), said: Vec::new() };
        RUN_HERE.with(|r| *r.borrow_mut() = Some(run));
        let out = f();
        CHAIN.set(None);
        let run = RUN_HERE.with(|r| r.borrow_mut().take()).unwrap();
        (out, run.said)
    }

    /// For the heap's own test (`crate::resource`): `f` with this thread's hooks on, where the title's chain
    /// hashes to `chain` and the table puts a heap made there in class 2; the lines said.
    pub(crate) fn placing_heaps<R>(chain: ContextKey, f: impl FnOnce() -> R) -> (R, Vec<String>) {
        let key = key_at_allocation(Entry::Heap, chain, Of::Other).unwrap();
        placing(&[(key.0, Class::CpuWritesCardReads)], Mapped::At(0x7f00_0000_0000), || {
            CHAIN.set(Some(chain));
            f()
        })
    }

    const TITLE_RANGE: (u64, u64) = (1 << 32, (1 << 40) - 1);
    const COMMIT: u32 = 0x3000;

    fn fresh() -> Shape {
        allocation_shape(false, true, TITLE_RANGE.0, TITLE_RANGE.1, 0)
    }

    /// Off by default: without the switch the hooks ask nobody and say nothing, and the launcher's call does
    /// not turn placement on.
    #[test]
    fn without_the_switch_the_hooks_do_nothing() {
        assert!(std::env::var_os("VICTORY_PLACE").is_none(), "run the tests without VICTORY_PLACE");
        assert!(!on());
        assert!(!start());
        assert!(!on());
        // (A chain that would be asked for if a hook went on: it is not.)
        CHAIN.set(Some(ContextKey(7)));
        virtual_allocated(0x1_0000_0000, 1 << 20, COMMIT, 3, 0x404, fresh());
        heap_made(1 << 20, 0);
        assert_eq!(asked(Entry::Heap, Of::Other, 1, fresh()), None, "no run to ask");
        CHAIN.set(None);
        assert!(RUN.lock().unwrap().is_none());
    }

    /// The switch's value: nothing without it; a table of this build (or of no known build) is read, as given
    /// or, for a Linux path, through Wine's `Z:` drive; every other case says why not.
    #[test]
    fn the_switch_reads_the_table_or_says_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("table.toml");
        std::fs::write(&path, table_text(&BUILD, &[(0xA, Class::CpuWritesCardReads)])).unwrap();
        assert_eq!(load(None, BUILD).unwrap_err(), Off::NotAsked);
        assert_eq!(load(Some(OsStr::new("")), BUILD).unwrap_err(), Off::NotAsked);
        let table = load(Some(path.as_os_str()), BUILD).unwrap();
        assert_eq!(table.class(ContextKey(0xA)), Class::CpuWritesCardReads);
        assert!(load(Some(path.as_os_str()), [0; 16]).is_ok());
        assert_eq!(
            load(Some(path.as_os_str()), [0xCD; 16]).unwrap_err(),
            Off::OtherBuild { table: "ab".repeat(16), run: "cd".repeat(16) }
        );
        assert!(matches!(load(Some(dir.path().join("none.toml").as_os_str()), BUILD), Err(Off::Unreadable(_))));
        std::fs::write(&path, "format = 99\n").unwrap();
        assert!(matches!(load(Some(path.as_os_str()), BUILD), Err(Off::Unreadable(_))));
        // A Linux path is tried as given, then on Wine's drive of the host's files; any other path as given.
        assert_eq!(
            candidates(OsStr::new("/home/me/kb/table-1.toml")),
            [PathBuf::from("/home/me/kb/table-1.toml"), PathBuf::from("Z:\\home\\me\\kb\\table-1.toml")]
        );
        assert_eq!(candidates(OsStr::new("C:\\kb\\t.toml")), [PathBuf::from("C:\\kb\\t.toml")]);
        assert_eq!(candidates(OsStr::new("t.toml")), [PathBuf::from("t.toml")]);
    }

    /// Who chooses a virtual allocation's address, from the call's arguments.
    #[test]
    fn a_virtual_allocations_shape_is_read_off_the_call() {
        let (lo, hi) = TITLE_RANGE;
        assert_eq!(allocation_shape(true, true, lo, hi, 0), Shape::TitleAddress);
        assert_eq!(allocation_shape(true, false, lo, hi, 0), Shape::TitleAddress);
        assert_eq!(allocation_shape(false, false, lo, hi, 0), Shape::Reservation);
        assert_eq!(allocation_shape(false, true, lo, hi, 0), Shape::Fresh { lowest: lo, highest: hi, alignment: K64 });
        assert_eq!(
            allocation_shape(false, true, 0, u32::MAX as u64, 2 << 20),
            Shape::Fresh { lowest: 0, highest: u32::MAX as u64, alignment: 2 << 20 }
        );
    }

    /// What the layer's card answers today: never memory. The driver's address outside the call's bounds is
    /// the reason where it is; inside them, that no way of handing it over is proven; no mapping, that.
    #[test]
    fn the_layers_card_gives_no_memory_and_says_why() {
        let request = Request { key: ContextKey(1), entry: Entry::VirtualAlloc, size: 1 << 20, shape: fresh() };
        assert_eq!(answer(Mapped::Refused, &request), Why::Refused);
        assert_eq!(answer(Mapped::At(0x7f12_3456_0000), &request), Why::Address(0x7f12_3456_0000));
        assert_eq!(answer(Mapped::At(0x2_0000_0000), &request), Why::NoWay);
        assert_eq!(answer(Mapped::At(0x2_0000_1000), &request), Why::Address(0x2_0000_1000), "not on 64 KiB");
        let heap = Request { shape: Shape::Fresh { lowest: 0, highest: u64::MAX, alignment: K64 }, ..request };
        assert_eq!(answer(Mapped::At(0x7f12_3456_0000), &heap), Why::NoWay);
        // Before there is a device the run's card cannot be asked, and it does not make one.
        let mut card = LayerCard { mapped: None };
        if crate::host::made_host().is_none() {
            assert_eq!(card.room(), Err(Why::NoDevice));
            assert_eq!(card.give(&request), Err(Why::NoDevice));
            assert!(crate::host::made_host().is_none());
            assert_eq!(card.mapped, None);
        }
    }

    /// With a device (Windows CI; without one, as under Wine here, nothing is tested): the run's card knows
    /// its budget, asks the driver once for one small mapped buffer, and answers every request by where that
    /// was mapped. It still gives no memory.
    #[test]
    fn with_a_device_the_card_measures_once_and_gives_nothing() {
        if crate::host::host().is_none() {
            return;
        }
        let request = Request { key: ContextKey(1), entry: Entry::VirtualAlloc, size: 1 << 20, shape: fresh() };
        let mut card = LayerCard { mapped: None };
        assert!(card.room().is_ok());
        let first = card.give(&request);
        let mapped = card.mapped.expect("the driver was asked");
        assert_eq!(first, Err(answer(mapped, &request)));
        if let Mapped::At(at) = mapped {
            assert_ne!(at, 0);
        }
        // Asked again: the same answer from what was measured, for this request and for a heap.
        assert_eq!(card.give(&request), first);
        let heap = Request { shape: Shape::Fresh { lowest: 0, highest: u64::MAX, alignment: K64 }, ..request };
        assert_eq!(card.give(&heap), Err(answer(mapped, &heap)));
        assert_eq!(card.mapped, Some(mapped));
    }

    /// The hooks ask the placer with the key the recorder gives the same call: a virtual allocation's folds in
    /// what the title asked for, a heap's is its chain's. What the table puts in class 2 at an address of the
    /// system's reaches the card, and its answer is the reason logged; everything else stays without the card
    /// being asked.
    #[test]
    fn the_hooks_ask_with_the_recorders_key_and_log_what_stays() {
        let offsets = [0x1234u32, 0x5678];
        let chain_of = |entry| victory_re::context::key_of(entry, &offsets);
        let (kind, flags, protection) = (COMMIT, 3u64, 0x404u32);
        // The keys the recorder gives these calls (`re_mem`'s own state, on a chain of the test's).
        let alloc_key = crate::re_mem::tests::key_recorded(Entry::VirtualAlloc, &offsets, kind, flags, protection);
        let heap_key = crate::re_mem::tests::key_recorded(Entry::Heap, &offsets, 0, 0, 0);
        assert_ne!(alloc_key, chain_of(Entry::VirtualAlloc), "a virtual allocation's key is not its chain's alone");
        assert_eq!(heap_key, chain_of(Entry::Heap));
        let keys = [(alloc_key.0, Class::CpuWritesCardReads), (heap_key.0, Class::CpuWritesCardReads)];
        let high = Mapped::At(0x7f00_0000_0000);
        let ((), said) = placing(&keys, high, || {
            CHAIN.set(Some(chain_of(Entry::VirtualAlloc)));
            virtual_allocated(0x1_2000_0000, 3 << 20, kind, flags, protection, fresh());
            // The same call site asking for other memory is another area: not in the table, no line.
            virtual_allocated(0x1_3000_0000, 3 << 20, kind, flags, 4, fresh());
            // A refused call is no area.
            virtual_allocated(0, 3 << 20, kind, flags, protection, fresh());
            // At the title's base, and a reservation: each its own reason.
            virtual_allocated(0x1_4000_0000, 1 << 16, kind, flags, protection, allocation_shape(true, true, 0, 0, 0));
            virtual_allocated(0x1_5000_0000, 1 << 30, kind, flags, protection, allocation_shape(false, false, 0, 0, 0));
            CHAIN.set(Some(chain_of(Entry::Heap)));
            heap_made(64 << 20, 0);
        });
        let id = format!("{:016x}", alloc_key.0);
        assert_eq!(said.len(), 4, "{said:#?}");
        assert!(said[0].starts_with(&format!("placement: key {id} (entry 1, class 2): not placed, 3145728 bytes stay on today's path: card memory is mapped at 0x7f0000000000, outside")), "{}", said[0]);
        assert!(said[1].contains("65536 bytes stay on today's path: the title chose its address"), "{}", said[1]);
        assert!(said[2].contains("1073741824 bytes stay on today's path: a reservation"), "{}", said[2]);
        // A heap has no bounds: the driver's address would do, and the reason is that no way is proven.
        assert!(said[3].starts_with(&format!("placement: key {:016x} (entry 7, class 2): not placed, 67108864 bytes", heap_key.0)), "{}", said[3]);
        assert!(said[3].contains("no proven way yet"), "{}", said[3]);
        // Only the two candidates reached the card.
        let (asked, _) = placing(&keys, high, || {
            CHAIN.set(Some(chain_of(Entry::VirtualAlloc)));
            virtual_allocated(0x1_4000_0000, 1 << 16, kind, flags, protection, Shape::TitleAddress);
            with_run(|run| run.placer.place(&Request { key: alloc_key, entry: Entry::VirtualAlloc, size: 1, shape: fresh() }, run.card.as_mut()).0)
        });
        assert_eq!(asked, Some(Err(Why::Address(0x7f00_0000_0000))));
    }

    /// The check: a run's records tested against the table as in check mode; a processor read of a class 2
    /// area is a contradiction, logged once, and the key stays on today's path from then on.
    #[test]
    fn a_contradiction_in_the_runs_records_ends_a_keys_placing() {
        let key = ContextKey(0xA);
        let keys = [(key.0, Class::CpuWritesCardReads), (0xB, Class::Mixed)];
        let table = Table::parse(&table_text(&BUILD, &keys)).unwrap();
        let request = Request { key, entry: Entry::VirtualAlloc, size: 4096, shape: fresh() };
        let (outcomes, said) = placing(&keys, Mapped::At(0x2_0000_0000), || {
            let session = Session::new(&table, noted);
            let place = || with_run(|run| run.placer.place(&request, run.card.as_mut()).0).unwrap();
            let before = place();
            let chunk = |id, key| Record::Chunk {
                id: victory_re::ChunkId(id),
                frame: 0,
                key: ContextKey(key),
                entry: Entry::VirtualAlloc,
                kind: 0,
                flags: 0,
                address: 0x1000 * u64::from(id),
                size: 0x1000,
                parent: victory_re::ChunkId(0),
                chain_len: 0,
                chain: [0; 6],
                protection: 4,
            };
            let read = |id| Record::ReadFault {
                chunk: victory_re::ChunkId(id),
                frame: 3,
                time_us: 0,
                site: 0x40,
                reader: ContextKey(0),
                offset: 0,
                write: false,
            };
            use victory_re::Sink as _;
            // A read of a mixed area is nothing; of the class 2 area, a contradiction (twice: said once).
            for record in [chunk(1, 0xA), chunk(2, 0xB), read(2), read(1), read(1)] {
                session.on(&record);
            }
            (before, place())
        });
        assert_eq!(outcomes, (Err(Why::NoWay), Err(Why::Contradicted(Rule::NoCpuRead))));
        let contradictions: Vec<&String> = said.iter().filter(|l| l.contains("contradicts its class")).collect();
        assert_eq!(contradictions.len(), 1, "{said:#?}");
        assert!(contradictions[0].starts_with("placement: key 000000000000000a (class 2) contradicts its class: the processor read it; from here on it stays on today's path"));
        // A record that is no contradiction, and a rule this build does not know, are passed over.
        let ((), said) = placing(&keys, Mapped::Refused, || {
            noted(&Record::Frame { frame: 0, time_us: 0, draws: 0, submissions: 0, phase: victory_re::Phase::Play, dropped: 0 });
            noted(&Record::Contradiction { chunk: victory_re::ChunkId(1), key, class: 2, rule: 99, frame: 0, detail: 0 });
        });
        assert_eq!(said, Vec::<String>::new());
    }
}
