//! Check mode (component E; `VICTORY_RE_TABLE=<file>` with `VICTORY_RE_CHECK=1`): a run tested against a placement
//! table before anything is placed by it. Every chunk gets its key's class from the table when it is created;
//! every later record that says what the processor or the card did with it is tested against that class; an
//! access the class does not allow is a [`Record::Contradiction`]. Nothing is placed and no other record changes.
//!
//! **The rules follow the classifier's code** ([`crate::classify::Evidence::class`]), not a table of their own:
//! an access breaks a class exactly when, added to evidence that gives that class, it gives another. So a table
//! made from some sessions is clean against those sessions, and any record that would have changed a key's class
//! is found ([`Checker`]'s model test holds both against the classifier, with a broken checker that must fail).
//!
//! | The table's class | Broken by |
//! |---|---|
//! | 1 card-only | a processor write after the frame of creation, a processor read, a shader write |
//! | 2 CPU writes, card reads | a processor read, a shader write, a mapping after creation |
//! | 3 the same, remapped | a processor read, a shader write |
//! | 4 shader writes or card reads, CPU reads at few sites | a processor write after creation, a ninth reading site |
//! | 5 not read by the card | a card read or a view, a shader write |
//! | 6 mixed | nothing |
//! | 0 the key is not in the table | the chunk itself: said once a key ([`Rule::KeyNotInTable`]); never for key 0 |

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::classify::{Class, FEW_SITES, size_class};
use crate::table::Table;
use crate::{ChunkId, ContextKey, Record, Sink};

/// What a class does not allow (the numbers are a Contradiction record's `rule`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Rule {
    /// The processor wrote the area after its frame of creation (classes 1 and 4).
    NoCpuWrite = 1,
    /// The processor read the area (classes 1, 2 and 3).
    NoCpuRead = 2,
    /// Shaders declared writes to the area (classes 1, 2, 3 and 5).
    NoShaderWrite = 3,
    /// Pages were mapped into the area after creation (class 2).
    NoRemap = 4,
    /// The card read the area, or a view of it was made (class 5).
    NoCardRead = 5,
    /// The processor read the area from more sites than class 4 allows.
    FewReadSites = 6,
    /// The table does not hold the chunk's key: nothing is known of it.
    KeyNotInTable = 7,
}

/// Every rule, by number.
pub const RULES: [Rule; 7] = [
    Rule::NoCpuWrite,
    Rule::NoCpuRead,
    Rule::NoShaderWrite,
    Rule::NoRemap,
    Rule::NoCardRead,
    Rule::FewReadSites,
    Rule::KeyNotInTable,
];

impl Rule {
    /// The rule with this number, if there is one.
    pub fn from_raw(raw: u8) -> Option<Rule> {
        RULES.into_iter().find(|r| *r as u8 == raw)
    }

    /// What broke it, for the reports and the log.
    pub fn name(self) -> &'static str {
        match self {
            Rule::NoCpuWrite => "the processor wrote it after creation",
            Rule::NoCpuRead => "the processor read it",
            Rule::NoShaderWrite => "shaders declared writes to it",
            Rule::NoRemap => "pages were mapped into it after creation",
            Rule::NoCardRead => "the card read it, or a view of it was made",
            Rule::FewReadSites => "the processor read it from more than eight sites",
            Rule::KeyNotInTable => "the key is not in the table",
        }
    }
}

/// One thing a record says was done with an area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The processor wrote it after the frame of creation (a write in that frame is none: it fills the area).
    CpuWrite,
    /// The processor read it; `sites`: the distinct reading sites the key has now, this one counted.
    CpuRead { sites: usize },
    ShaderWrite,
    /// Pages mapped into it after the frame of creation.
    Remap,
    /// The card read it (a refresh asked or copied, bytes were sent), or a view of it was made.
    CardRead,
}

/// The rule `event` breaks for an area of `class`, if any (the module's table).
pub fn broken(class: Class, event: Event) -> Option<Rule> {
    use Class::*;
    match (class, event) {
        (Unknown | Mixed, _) => None,
        (CardOnly | ShaderWritesCpuReads, Event::CpuWrite) => Some(Rule::NoCpuWrite),
        (CardOnly | CpuWritesCardReads | CpuWritesCardReadsRemapped, Event::CpuRead { .. }) => {
            Some(Rule::NoCpuRead)
        }
        (ShaderWritesCpuReads, Event::CpuRead { sites }) if sites > FEW_SITES => {
            Some(Rule::FewReadSites)
        }
        (
            CardOnly | CpuWritesCardReads | CpuWritesCardReadsRemapped | NotReadByCard,
            Event::ShaderWrite,
        ) => Some(Rule::NoShaderWrite),
        (CpuWritesCardReads, Event::Remap) => Some(Rule::NoRemap),
        (NotReadByCard, Event::CardRead) => Some(Rule::NoCardRead),
        _ => None,
    }
}

/// What the checker leaves out (the tests' deliberately broken variants).
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    /// The broken variant of the model test: ReadFault records are not looked at.
    pub ignore_read_faults: bool,
}

/// A live chunk: its key, the frame it was created in, and whether it has ended (it is forgotten at the next
/// frame boundary: the frame's own records of it are written at the frame's end).
#[derive(Clone, Copy)]
struct Live {
    key: ContextKey,
    created: u32,
    ended: bool,
}

/// The records of a run, tested one by one against a table. Pure: records in, contradictions out.
pub struct Checker {
    classes: HashMap<u64, Class>,
    chunks: HashMap<u32, Live>,
    /// The distinct reading sites seen of each key.
    sites: HashMap<u64, BTreeSet<u32>>,
    /// Keys the table lacks, already said.
    absent: HashSet<u64>,
    faults: Faults,
}

impl Checker {
    pub fn new(table: &Table) -> Checker {
        Checker::with(table, Faults::default())
    }

    /// [`Checker::new`] with `faults`.
    pub fn with(table: &Table, faults: Faults) -> Checker {
        Checker {
            classes: table
                .keys
                .iter()
                .map(|row| (row.key().0, row.class()))
                .collect(),
            chunks: HashMap::new(),
            sites: HashMap::new(),
            absent: HashSet::new(),
            faults,
        }
    }

    /// The table's class of `key` (Unknown: not in it).
    pub fn class(&self, key: ContextKey) -> Class {
        self.classes.get(&key.0).copied().unwrap_or(Class::Unknown)
    }

    /// Tests `event` on `chunk` (0: a sample, known by its key alone) of `key`, and adds what it breaks.
    fn test(
        &self,
        chunk: u32,
        key: ContextKey,
        frame: u32,
        event: Event,
        detail: u64,
        out: &mut Vec<Record>,
    ) {
        let class = self.class(key);
        if let Some(rule) = broken(class, event) {
            out.push(Record::Contradiction {
                chunk: ChunkId(chunk),
                key,
                class: class as u8,
                rule: rule as u8,
                frame,
                detail: detail.min(u64::from(u32::MAX)) as u32,
            });
        }
    }

    /// A read of `key` from `site`: the key's distinct reading sites now.
    fn read_from(&mut self, key: ContextKey, site: u32) -> usize {
        let sites = self.sites.entry(key.0).or_default();
        sites.insert(site);
        sites.len()
    }

    /// Looks at one record of the run, in the order the run made it, and adds to `out` a Contradiction record
    /// for every rule it breaks. `detail`: bytes for writes and card reads, the view's kind for a view, the
    /// merged calls for a mapping, the site's image offset for a read, the size class for a key not in the table.
    pub fn on(&mut self, record: &Record, out: &mut Vec<Record>) {
        match *record {
            Record::Chunk {
                id,
                frame,
                key,
                size,
                ..
            } => {
                // (Described twice: its first key, its earliest frame, as the classifier keeps them.)
                self.chunks
                    .entry(id.0)
                    .and_modify(|c| c.created = c.created.min(frame))
                    .or_insert(Live {
                        key,
                        created: frame,
                        ended: false,
                    });
                // (Key 0, no title frame at the entry point, is in no table: nothing is placed by it.)
                if key.0 != 0 && self.class(key) == Class::Unknown && self.absent.insert(key.0) {
                    out.push(Record::Contradiction {
                        chunk: id,
                        key,
                        class: Class::Unknown as u8,
                        rule: Rule::KeyNotInTable as u8,
                        frame,
                        detail: u32::from(size_class(size)),
                    });
                }
            }
            Record::ChunkEnd { id, .. } => {
                if let Some(c) = self.chunks.get_mut(&id.0) {
                    c.ended = true;
                }
            }
            Record::Frame { .. } => self.chunks.retain(|_, c| !c.ended),
            Record::Access(a) => {
                let Some(&Live { key, created, .. }) = self.chunks.get(&a.chunk.0) else {
                    return;
                };
                let (chunk, frame) = (a.chunk.0, a.frame);
                if a.cpu_written_bytes > 0 && frame > created {
                    let bytes = u64::from(a.cpu_written_bytes);
                    self.test(chunk, key, frame, Event::CpuWrite, bytes, out);
                }
                let card = a
                    .gpu_read_asked_bytes
                    .saturating_add(u64::from(a.gpu_read_copied_bytes))
                    .saturating_add(u64::from(a.sent_bytes));
                if card > 0 {
                    self.test(chunk, key, frame, Event::CardRead, card, out);
                }
                if a.shader_write_declared_bytes > 0 {
                    let bytes = a.shader_write_declared_bytes;
                    self.test(chunk, key, frame, Event::ShaderWrite, bytes, out);
                }
            }
            Record::View { chunk, frame, view } => {
                if let Some(&Live { key, .. }) = self.chunks.get(&chunk.0) {
                    self.test(chunk.0, key, frame, Event::CardRead, view as u64, out);
                }
            }
            Record::Map {
                chunk,
                frame,
                count,
                ..
            } => {
                if let Some(&Live { key, created, .. }) = self.chunks.get(&chunk.0)
                    && frame > created
                {
                    let calls = u64::from(count.max(1));
                    self.test(chunk.0, key, frame, Event::Remap, calls, out);
                }
            }
            Record::ReadFault {
                chunk,
                frame,
                site,
                write,
                ..
            } if !self.faults.ignore_read_faults => {
                let Some(&Live { key, .. }) = self.chunks.get(&chunk.0) else {
                    return;
                };
                let event = if write {
                    Event::CpuWrite
                } else {
                    Event::CpuRead {
                        sites: self.read_from(key, site),
                    }
                };
                self.test(chunk.0, key, frame, event, u64::from(site), out);
            }
            Record::AccessSample {
                site,
                key,
                loads,
                stores,
            } => {
                let frame = crate::current_frame();
                if loads > 0 {
                    let sites = self.read_from(key, site);
                    self.test(0, key, frame, Event::CpuRead { sites }, u64::from(site), out);
                }
                if stores > 0 {
                    self.test(0, key, frame, Event::CpuWrite, u64::from(site), out);
                }
            }
            _ => {}
        }
    }

    /// Every contradiction of `records`, in order.
    pub fn run(&mut self, records: &[Record]) -> Vec<Record> {
        let mut out = Vec::new();
        for record in records {
            self.on(record, &mut out);
        }
        out
    }
}

/// A check-mode session: a [`Sink`] that tests every record put against the table and hands each contradiction
/// to `record` (in a run: [`crate::put_quiet`], the writer alone, so no sink is entered from inside a sink).
pub struct Session {
    checker: Mutex<Checker>,
    record: fn(&Record),
    /// Contradictions so far, by rule number.
    counts: [AtomicU64; 8],
    /// Records tested.
    tested: AtomicU64,
}

impl Session {
    pub fn new(table: &Table, record: fn(&Record)) -> Session {
        Session {
            checker: Mutex::new(Checker::new(table)),
            record,
            counts: [const { AtomicU64::new(0) }; 8],
            tested: AtomicU64::new(0),
        }
    }

    /// The contradictions so far by rule (index: the rule's number; 0 unused), and the records tested.
    pub fn counts(&self) -> ([u64; 8], u64) {
        (
            std::array::from_fn(|i| self.counts[i].load(Relaxed)),
            self.tested.load(Relaxed),
        )
    }
}

impl Sink for Session {
    fn on(&self, record: &Record) {
        if matches!(record, Record::Contradiction { .. }) {
            return;
        }
        let mut found = Vec::new();
        self.checker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on(record, &mut found);
        self.tested.fetch_add(1, Relaxed);
        // (The checker's lock is let go first: `record` is the writer's, or a test's.)
        for contradiction in &found {
            if let Record::Contradiction { rule, .. } = contradiction {
                self.counts[usize::from(*rule).min(7)].fetch_add(1, Relaxed);
            }
            (self.record)(contradiction);
        }
    }
}

/// The one line check mode logs a second: what was found so far and since the last line.
pub fn line(counts: &[u64; 8], last: &[u64; 8], tested: u64) -> String {
    let total: u64 = counts.iter().sum();
    let new = total - last.iter().sum::<u64>();
    let mut line = format!(
        "check mode: {total} contradictions ({new} new) in {tested} records tested; nothing is placed"
    );
    for rule in RULES {
        let n = counts[rule as usize];
        if n > 0 {
            line += &format!("; rule {} ({}): {n}", rule as u8, rule.name());
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::tests::{Rng, chunk};
    use crate::classify::{Verdicts, classify};
    use crate::{Access, MapKind, ViewAs};

    /// A table that gives each `(key, class)`.
    fn table(classes: &[(u64, Class)]) -> Table {
        let mut table = Table::from_verdicts(&[0; 16], &Verdicts::default());
        for &(key, class) in classes {
            table.keys.push(crate::table::Row {
                id: format!("{key:016x}"),
                entry: 9,
                kind: 0,
                size_class: 12,
                class: class as u8,
                evidence: crate::table::Counts::default(),
            });
        }
        table
    }

    fn access(id: u32, frame: u32, f: impl FnOnce(&mut Access)) -> Record {
        let mut a = Access {
            chunk: ChunkId(id),
            frame,
            ..Access::default()
        };
        f(&mut a);
        Record::Access(a)
    }

    fn fault(id: u32, site: u32, write: bool) -> Record {
        Record::ReadFault {
            chunk: ChunkId(id),
            frame: 3,
            time_us: 0,
            site,
            reader: ContextKey(0),
            offset: 0,
            write,
        }
    }

    /// The accesses a record can say, one each, on chunk 1 created in frame 1; and the rule each breaks.
    fn accesses() -> Vec<(&'static str, Vec<Record>, Rule)> {
        let map = |frame| Record::Map {
            chunk: ChunkId(1),
            frame,
            kind: MapKind::Map,
            address: 0,
            length: 0x1_0000,
            source: ChunkId(0),
            count: 2,
        };
        let view = Record::View {
            chunk: ChunkId(1),
            frame: 2,
            view: ViewAs::Srv,
        };
        let mut nine: Vec<Record> = (0..9).map(|site| fault(1, 0x100 + site, false)).collect();
        // (Eight sites are few: only the ninth is one too many.)
        let ninth = nine.split_off(8);
        vec![
            (
                "a write after creation",
                vec![access(1, 2, |a| a.cpu_written_bytes = 64)],
                Rule::NoCpuWrite,
            ),
            ("a write fault", vec![fault(1, 0x40, true)], Rule::NoCpuWrite),
            ("a read fault", vec![fault(1, 0x40, false)], Rule::NoCpuRead),
            (
                "a shader write",
                vec![access(1, 2, |a| a.shader_write_declared_bytes = 64)],
                Rule::NoShaderWrite,
            ),
            ("a mapping after creation", vec![map(2)], Rule::NoRemap),
            (
                "a refresh asked",
                vec![access(1, 2, |a| a.gpu_read_asked_bytes = 64)],
                Rule::NoCardRead,
            ),
            (
                "bytes sent",
                vec![access(1, 1, |a| a.sent_bytes = 64)],
                Rule::NoCardRead,
            ),
            ("a view", vec![view], Rule::NoCardRead),
            ("a ninth reading site", [nine, ninth].concat(), Rule::FewReadSites),
            (
                "a load sample",
                vec![Record::AccessSample {
                    site: 0x40,
                    key: ContextKey(0xA),
                    loads: 3,
                    stores: 0,
                }],
                Rule::NoCpuRead,
            ),
            (
                "a store sample",
                vec![Record::AccessSample {
                    site: 0x40,
                    key: ContextKey(0xA),
                    loads: 0,
                    stores: 3,
                }],
                Rule::NoCpuWrite,
            ),
        ]
    }

    /// What is no access a class forbids, whatever the class: writes in the frame of creation, a mapping in it,
    /// storage writes, fetches and landings, and records of chunks the run does not know.
    fn harmless() -> Vec<Record> {
        vec![
            access(1, 1, |a| a.cpu_written_bytes = 4096),
            access(1, 2, |a| a.storage_written_bytes = 4096),
            access(1, 2, |a| (a.fetched_bytes, a.landed_bytes) = (64, 64)),
            access(1, 2, |a| (a.askings, a.guard_blocks) = (0, 3)),
            Record::Map {
                chunk: ChunkId(1),
                frame: 1,
                kind: MapKind::Map,
                address: 0,
                length: 0x1_0000,
                source: ChunkId(0),
                count: 1,
            },
            access(99, 2, |a| a.cpu_written_bytes = 64),
            fault(99, 0x40, false),
            Record::ChunkEnd {
                id: ChunkId(1),
                frame: 5,
                how: crate::EndHow::Freed,
            },
        ]
    }

    /// The rules each class has (the module's table).
    fn rules_of(class: Class) -> &'static [Rule] {
        match class {
            Class::CardOnly => &[Rule::NoCpuWrite, Rule::NoCpuRead, Rule::NoShaderWrite],
            Class::CpuWritesCardReads => &[Rule::NoCpuRead, Rule::NoShaderWrite, Rule::NoRemap],
            Class::CpuWritesCardReadsRemapped => &[Rule::NoCpuRead, Rule::NoShaderWrite],
            Class::ShaderWritesCpuReads => &[Rule::NoCpuWrite, Rule::FewReadSites],
            Class::NotReadByCard => &[Rule::NoCardRead, Rule::NoShaderWrite],
            Class::Unknown | Class::Mixed => &[],
        }
    }

    /// Each rule fires on the access that breaks it and on nothing else: for every class and every kind of
    /// access, a contradiction is recorded exactly when the class has the access's rule, it names that rule, the
    /// chunk, the key and the class, and it comes at the record that breaks the rule (for the reading sites: at
    /// the ninth, not before). What no class forbids gives none.
    #[test]
    fn each_rule_fires_on_the_access_that_breaks_it_and_on_nothing_else() {
        let classes = [
            Class::CardOnly,
            Class::CpuWritesCardReads,
            Class::CpuWritesCardReadsRemapped,
            Class::ShaderWritesCpuReads,
            Class::NotReadByCard,
            Class::Mixed,
        ];
        let mut fired = HashSet::new();
        for class in classes {
            let table = table(&[(0xA, class)]);
            for (what, records, rule) in accesses() {
                let mut checker = Checker::new(&table);
                assert!(checker.run(&[chunk(1, 0xA, 1, 4096)]).is_empty());
                let (last, before) = records.split_last().unwrap();
                // A reading site is a read too: classes that allow no read at all say so at each.
                let reads = before.len();
                let early = checker.run(before);
                let found = checker.run(std::slice::from_ref(last));
                let expected: Vec<Rule> = if rule == Rule::FewReadSites {
                    rules_of(class)
                        .iter()
                        .copied()
                        .filter(|r| matches!(r, Rule::FewReadSites | Rule::NoCpuRead))
                        .collect()
                } else {
                    rules_of(class).iter().copied().filter(|r| *r == rule).collect()
                };
                let rules: Vec<Rule> = found
                    .iter()
                    .map(|c| match *c {
                        Record::Contradiction {
                            chunk,
                            key,
                            class: said,
                            rule,
                            ..
                        } => {
                            assert_eq!((key.0, said), (0xA, class as u8), "{what}");
                            assert!(chunk.0 == 1 || matches!(last, Record::AccessSample { .. }));
                            Rule::from_raw(rule).unwrap()
                        }
                        other => panic!("{other:?}"),
                    })
                    .collect();
                assert_eq!(rules, expected, "{} on class {class:?}", what);
                let early_expected = if rules_of(class).contains(&Rule::NoCpuRead) { reads } else { 0 };
                assert_eq!(early.len(), early_expected, "{what} on class {class:?}: before it");
                fired.extend(rules);
            }
            let mut checker = Checker::new(&table);
            checker.run(&[chunk(1, 0xA, 1, 4096)]);
            assert_eq!(checker.run(&harmless()), [], "class {class:?}");
        }
        // Every rule of an access was seen to fire.
        assert_eq!(fired.len(), 6);
    }

    /// A key the table lacks is said once, at its first chunk, and nothing done with it is a contradiction.
    #[test]
    fn a_key_the_table_lacks_is_said_once() {
        let mut checker = Checker::new(&table(&[(0xA, Class::CardOnly)]));
        let found = checker.run(&[
            chunk(1, 0xA, 1, 4096),
            chunk(2, 0xB, 1, 5000),
            chunk(3, 0xB, 2, 4096),
            access(2, 4, |a| (a.cpu_written_bytes, a.shader_write_declared_bytes) = (1, 1)),
            fault(3, 0x40, false),
        ]);
        assert_eq!(
            found,
            [Record::Contradiction {
                chunk: ChunkId(2),
                key: ContextKey(0xB),
                class: 0,
                rule: Rule::KeyNotInTable as u8,
                frame: 1,
                detail: 13,
            }]
        );
    }

    /// A chunk that ended is still known for the records of its last frame (they are written at the frame's
    /// end), and forgotten after it: its number may be another chunk's later.
    #[test]
    fn an_ended_chunk_is_known_until_its_frame_is_over() {
        let mut checker = Checker::new(&table(&[(0xA, Class::CardOnly), (0xB, Class::Mixed)]));
        let end = Record::ChunkEnd {
            id: ChunkId(1),
            frame: 4,
            how: crate::EndHow::Freed,
        };
        let frame = Record::Frame {
            frame: 4,
            time_us: 0,
            draws: 0,
            submissions: 0,
            phase: crate::Phase::Play,
            dropped: 0,
        };
        let write = access(1, 4, |a| a.cpu_written_bytes = 8);
        assert_eq!(checker.run(&[chunk(1, 0xA, 1, 4096), end, write]).len(), 1);
        assert_eq!(checker.run(&[frame, write]), []);
    }

    /// A stream of records over a few keys and chunks: chunks first met by their Chunk record, then anything.
    fn stream(rng: &mut Rng, n: usize) -> Vec<Record> {
        let mut records = Vec::new();
        let mut chunks: Vec<(u32, u32)> = Vec::new();
        for _ in 0..n {
            let frame = 1 + rng.below(4) as u32;
            if chunks.is_empty() || rng.below(5) == 0 {
                let id = chunks.len() as u32 + 1;
                chunks.push((id, frame));
                records.push(chunk(id, 1 + rng.below(4), frame, 4096));
                continue;
            }
            let (id, _) = chunks[rng.below(chunks.len() as u64) as usize];
            let amount = rng.below(3);
            records.push(match rng.below(9) {
                0 => access(id, frame, |a| a.cpu_written_bytes = amount as u32),
                1 => access(id, frame, |a| a.gpu_read_asked_bytes = amount),
                2 => access(id, frame, |a| a.shader_write_declared_bytes = amount),
                3 => access(id, frame, |a| a.sent_bytes = amount as u32),
                4 => fault(id, 0x100 + rng.below(12) as u32, rng.below(4) == 0),
                5 => Record::View {
                    chunk: ChunkId(id),
                    frame,
                    view: ViewAs::Cbv,
                },
                6 => Record::Map {
                    chunk: ChunkId(id),
                    frame,
                    kind: MapKind::Map,
                    address: 0,
                    length: 0x1_0000,
                    source: ChunkId(0),
                    count: 1,
                },
                7 => Record::AccessSample {
                    site: 0x200 + rng.below(12) as u32,
                    key: ContextKey(1 + rng.below(4)),
                    loads: rng.below(2) as u32,
                    stores: (rng.below(6) == 0) as u32,
                },
                _ => access(id, frame, |a| a.storage_written_bytes = 64),
            });
        }
        records
    }

    /// The model: over seeded streams, `faults` or none. (1) A table made from a stream is clean against that
    /// stream. (2) Whenever one more record changes the class the classifier gives a key the table holds, the
    /// checker, with the table of the records before, says a contradiction for that key at that record.
    /// Returns what failed.
    fn model(seed: u64, faults: Faults) -> Option<String> {
        let mut rng = Rng(seed);
        let records = stream(&mut rng, 60);
        let whole = Table::from_verdicts(&[0; 16], &classify(&[&records]));
        let found = Checker::with(&whole, faults).run(&records);
        if !found.is_empty() {
            return Some(format!("seed {seed}: a table is not clean against its own session: {found:?}"));
        }
        for at in 1..records.len() {
            let (before, after) = (classify(&[&records[..at]]), classify(&[&records[..=at]]));
            let table = Table::from_verdicts(&[0; 16], &before);
            let mut checker = Checker::with(&table, faults);
            assert_eq!(checker.run(&records[..at]), [], "seed {seed}: clean up to {at}");
            let said: HashSet<u64> = checker
                .run(&records[at..=at])
                .iter()
                .filter_map(|c| match c {
                    Record::Contradiction { key, .. } => Some(key.0),
                    _ => None,
                })
                .collect();
            for (key, verdict) in &before.keys {
                let changed = after.class(*key) != verdict.class;
                // (A key seen only in samples so far has no class to break.)
                if changed && verdict.class != Class::Unknown && !said.contains(&key.0) {
                    return Some(format!(
                        "seed {seed}: record {at} ({:?}) turns key {:x} from {:?} into {:?} unsaid",
                        records[at],
                        key.0,
                        verdict.class,
                        after.class(*key)
                    ));
                }
                if !changed && said.contains(&key.0) && verdict.class != Class::Unknown {
                    return Some(format!(
                        "seed {seed}: record {at} ({:?}) is said to contradict key {:x}, whose class it leaves {:?}",
                        records[at], key.0, verdict.class
                    ));
                }
            }
        }
        None
    }

    /// The checker agrees with the classifier: clean against the sessions a table was made from, and every
    /// record that changes a key's class is said, and no other.
    #[test]
    fn the_checker_says_exactly_what_changes_a_class() {
        for seed in 1..=400 {
            assert_eq!(model(seed, Faults::default()), None);
        }
    }

    /// Negative control: a checker that does not look at ReadFault records fails the model.
    #[test]
    fn a_checker_that_ignores_read_faults_fails_the_model() {
        let faults = Faults {
            ignore_read_faults: true,
        };
        assert!((1..=400).any(|seed| model(seed, faults).is_some()));
    }

    static SAID: Mutex<Vec<Record>> = Mutex::new(Vec::new());

    /// A session counts what its checker finds by rule, hands each contradiction on, and is not entered by the
    /// contradictions themselves; the log line names the rules broken.
    #[test]
    fn a_session_counts_and_hands_on() {
        let session = Session::new(&table(&[(0xA, Class::CardOnly)]), |r| {
            SAID.lock().unwrap().push(*r)
        });
        let none = session.counts();
        assert_eq!(none, ([0; 8], 0));
        for record in [
            chunk(1, 0xA, 1, 4096),
            access(1, 2, |a| (a.cpu_written_bytes, a.shader_write_declared_bytes) = (8, 8)),
            fault(1, 0x40, false),
        ] {
            session.on(&record);
        }
        let said = SAID.lock().unwrap().clone();
        assert_eq!(said.len(), 3);
        session.on(&said[0]);
        let (counts, tested) = session.counts();
        assert_eq!((counts, tested), ([0, 1, 1, 1, 0, 0, 0, 0], 3));
        let text = line(&counts, &[0, 1, 0, 0, 0, 0, 0, 0], tested);
        assert!(
            text.starts_with("check mode: 3 contradictions (2 new) in 3 records tested; nothing is placed")
                && text.contains("rule 2 (the processor read it): 1")
                && !text.contains("rule 4"),
            "{text}"
        );
    }
}
