//! The classifier (§2.6): from the records of one or more sessions, what each memory area (a context key) is
//! used for, the evidence, and why it is not a stronger class. Pure: records in, verdicts out.
//!
//! **Monotonic by construction.** A key's evidence is a set of sums, maxima and unions over every record of
//! every session, so adding a record can only add evidence; and the class is read off the evidence by rules in
//! which more evidence only ever moves a key down the order below, toward Mixed:
//!
//! ```text
//! Unknown > NotReadByCard > CardOnly > { CpuWritesCardReads > CpuWritesCardReadsRemapped, ShaderWritesCpuReads } > Mixed
//! ```
//!
//! Sessions are merged by merging their evidence, which does not depend on their order. Whether each session
//! alone gives the same class is reported beside the class ([`Verdict::agree`]); it does not decide the class
//! (a rule "sessions disagree means Mixed" is not monotonic: one more record can make two sessions agree).
//!
//! **Class 4 is wider than its name.** Read as "shader writes; CPU reads at few sites" alone, the rules are not
//! monotonic: an area the card reads and the processor reads (no shader write seen) would be Mixed, and one
//! more record, a shader write, would lift it to class 4. So class 4 here is every area the card uses, the
//! processor does not write after creation, and the processor reads from at most eight sites or shaders write:
//! with shader writes it is the spec's class; without, it is read-only data both sides read. Its placement is
//! the same either way (on the card, with a read-back window), and the evidence says which it is.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::{ContextKey, Record};

/// What an area is used for (the numbers are the placement table's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Class {
    /// The key was not seen.
    Unknown = 0,
    /// The card reads it; the processor neither writes it after the frame of creation nor reads it.
    CardOnly = 1,
    /// The processor writes it, the card reads it, the processor does not read it; never remapped.
    CpuWritesCardReads = 2,
    /// As 2, but pages are mapped into it after creation.
    CpuWritesCardReadsRemapped = 3,
    /// The card uses it, the processor does not write it after creation, and shaders write it or the processor
    /// reads it, from at most eight sites (see the module's doc).
    ShaderWritesCpuReads = 4,
    /// The card never reads it and no view of it is made: it need not be on the card at all.
    NotReadByCard = 5,
    /// Anything else.
    Mixed = 6,
}

/// The most distinct reading sites class 4 allows.
pub const FEW_SITES: usize = 8;

impl Class {
    /// The class with this number, if there is one.
    pub fn from_raw(raw: u8) -> Option<Class> {
        use Class::*;
        [
            Unknown,
            CardOnly,
            CpuWritesCardReads,
            CpuWritesCardReadsRemapped,
            ShaderWritesCpuReads,
            NotReadByCard,
            Mixed,
        ]
        .into_iter()
        .find(|c| *c as u8 == raw)
    }

    /// A short name for the reports.
    pub fn name(self) -> &'static str {
        match self {
            Class::Unknown => "unknown",
            Class::CardOnly => "card-only",
            Class::CpuWritesCardReads => "CPU writes, card reads",
            Class::CpuWritesCardReadsRemapped => "CPU writes, card reads, remapped",
            Class::ShaderWritesCpuReads => "shader writes or card reads, CPU reads at few sites",
            Class::NotReadByCard => "not read by the card",
            Class::Mixed => "mixed",
        }
    }

    /// How far up the order of the module's doc the class is (Mixed 0, Unknown 5).
    fn rank(self) -> u8 {
        match self {
            Class::Unknown => 5,
            Class::NotReadByCard => 4,
            Class::CardOnly => 3,
            Class::CpuWritesCardReads | Class::ShaderWritesCpuReads => 2,
            Class::CpuWritesCardReadsRemapped => 1,
            Class::Mixed => 0,
        }
    }

    /// Whether `self` is `other` or weaker: what more evidence may turn `other` into.
    pub fn weaker_or_equal(self, other: Class) -> bool {
        self == other
            || (self.rank() < other.rank()
                // The two branches below CardOnly do not lead into each other.
                && !(self == Class::CpuWritesCardReadsRemapped && other == Class::ShaderWritesCpuReads))
    }
}

/// Everything the records say of one key. Every field is a sum, a maximum, a minimum or a union, so evidence
/// only grows as records are added and merging is order-free.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    /// The entry point and the console's kind of its chunks (the smallest seen, where they differ).
    pub entry: u16,
    pub kind: u32,
    /// Chunk records with the key.
    pub instances: u32,
    /// Sessions that hold one.
    pub sessions: u32,
    /// Access records of its chunks: chunk-frames in which something touched it.
    pub frames: u32,
    /// Its instances' sizes summed, and the largest.
    pub bytes: u64,
    pub max_size: u64,
    /// Bytes the processor wrote in the frame of creation, and after it.
    pub cpu_written_at_creation: u64,
    pub cpu_written_after: u64,
    pub storage_written: u64,
    /// The read watch's faults, and the `perf mem` join's samples.
    pub write_faults: u32,
    pub read_faults: u32,
    pub stores: u64,
    pub loads: u64,
    /// The image offsets of the instructions that read it.
    pub read_sites: BTreeSet<u32>,
    /// And of those that wrote it.
    pub write_sites: BTreeSet<u32>,
    pub gpu_read_asked: u64,
    pub gpu_read_copied: u64,
    pub sent: u64,
    /// One bit a view kind ([`crate::ViewAs`]), and how many View records.
    pub view_kinds: u8,
    pub views: u32,
    pub shader_written: u64,
    /// The span handed back from copies in the card's memory, and the span or bytes landed from copies in PC
    /// memory ([`crate::Access::fetched_bytes`], `landed_bytes`): neither is what crossed the link.
    pub fetched: u64,
    pub landed: u64,
    /// Map records after the frame of creation (their merged calls summed).
    pub remaps: u64,
    pub askings: u64,
    pub guard_blocks: u64,
    /// Nanoseconds: asking, guarding, refresh copy, send, snapshot and compare, fetch and land.
    pub nanos: [u64; 6],
}

impl Evidence {
    /// Adds `other`'s evidence to this.
    pub fn merge(&mut self, other: &Evidence) {
        let first = self.instances == 0;
        if other.instances != 0 {
            self.entry = if first {
                other.entry
            } else {
                self.entry.min(other.entry)
            };
            self.kind = if first {
                other.kind
            } else {
                self.kind.min(other.kind)
            };
        }
        self.instances += other.instances;
        self.sessions += other.sessions;
        self.frames += other.frames;
        self.bytes += other.bytes;
        self.max_size = self.max_size.max(other.max_size);
        self.cpu_written_at_creation += other.cpu_written_at_creation;
        self.cpu_written_after += other.cpu_written_after;
        self.storage_written += other.storage_written;
        self.write_faults += other.write_faults;
        self.read_faults += other.read_faults;
        self.stores += other.stores;
        self.loads += other.loads;
        self.read_sites.extend(&other.read_sites);
        self.write_sites.extend(&other.write_sites);
        self.gpu_read_asked += other.gpu_read_asked;
        self.gpu_read_copied += other.gpu_read_copied;
        self.sent += other.sent;
        self.view_kinds |= other.view_kinds;
        self.views += other.views;
        self.shader_written += other.shader_written;
        self.fetched += other.fetched;
        self.landed += other.landed;
        self.remaps += other.remaps;
        self.askings += other.askings;
        self.guard_blocks += other.guard_blocks;
        for (mine, theirs) in self.nanos.iter_mut().zip(other.nanos) {
            *mine += theirs;
        }
    }

    /// The processor wrote it after the frame of creation.
    pub fn cpu_writes(&self) -> bool {
        self.cpu_written_after > 0 || self.write_faults > 0 || self.stores > 0
    }

    /// The processor read it.
    pub fn cpu_reads(&self) -> bool {
        self.read_faults > 0 || self.loads > 0
    }

    /// The card read it, or a view of it was made.
    pub fn card_reads(&self) -> bool {
        self.gpu_read_asked > 0 || self.gpu_read_copied > 0 || self.sent > 0 || self.views > 0
    }

    /// Shaders declared writes to it.
    pub fn shader_writes(&self) -> bool {
        self.shader_written > 0
    }

    /// `ceil(log2(bytes))` of its largest instance: the placement table's size class.
    pub fn size_class(&self) -> u8 {
        size_class(self.max_size)
    }

    /// The class the evidence gives (§2.6).
    pub fn class(&self) -> Class {
        let read_or_shader_written = self.cpu_reads() || self.shader_writes();
        if self.instances == 0 {
            Class::Unknown
        } else if !self.card_reads() && !self.shader_writes() {
            Class::NotReadByCard
        } else if self.cpu_writes() {
            if read_or_shader_written {
                Class::Mixed
            } else if self.remaps > 0 {
                Class::CpuWritesCardReadsRemapped
            } else {
                Class::CpuWritesCardReads
            }
        } else if !read_or_shader_written {
            Class::CardOnly
        } else if self.read_sites.len() <= FEW_SITES {
            Class::ShaderWritesCpuReads
        } else {
            Class::Mixed
        }
    }

    /// Why the class is not a stronger one: the evidence that rules the stronger classes out.
    pub fn reason(&self) -> String {
        let mut why = Vec::new();
        if self.instances == 0 {
            return "the key was not seen".into();
        }
        if self.card_reads() {
            why.push(format!(
                "the card reads it ({} bytes asked, {} sent, {} views)",
                self.gpu_read_asked, self.sent, self.views
            ));
        }
        if self.shader_writes() {
            why.push(format!(
                "shaders declared {} bytes of writes",
                self.shader_written
            ));
        }
        if self.cpu_writes() {
            why.push(format!(
                "the processor wrote it after creation ({} bytes, {} write faults, {} store samples)",
                self.cpu_written_after, self.write_faults, self.stores
            ));
        }
        if self.remaps > 0 {
            why.push(format!(
                "pages were mapped into it after creation ({} calls)",
                self.remaps
            ));
        }
        if self.cpu_reads() {
            why.push(format!(
                "the processor read it ({} read faults, {} load samples, {} sites)",
                self.read_faults,
                self.loads,
                self.read_sites.len()
            ));
        }
        if why.is_empty() {
            "nothing rules it out: the card was not seen to read it".into()
        } else {
            why.join("; ")
        }
    }

    /// What would have to be true for a stronger class.
    pub fn stronger_if(&self) -> &'static str {
        match self.class() {
            Class::Unknown => "the key seen in a session",
            Class::NotReadByCard => "nothing stronger: it need not be on the card",
            Class::CardOnly => "no card read and no view of it (then: not read by the card)",
            Class::CpuWritesCardReads => {
                "no processor write after the frame of creation (then: card-only)"
            }
            Class::CpuWritesCardReadsRemapped => {
                "no mapping after creation (then: CPU writes, card reads)"
            }
            Class::ShaderWritesCpuReads => {
                "no shader write and no processor read (then: card-only)"
            }
            Class::Mixed => {
                if !self.cpu_writes() {
                    "the processor reading it from at most eight sites (then: class 4)"
                } else if self.shader_writes() {
                    "no processor write after creation (then: class 4)"
                } else {
                    "no processor read (then: CPU writes, card reads), or no processor write (then: class 4)"
                }
            }
        }
    }
}

/// `ceil(log2(bytes))`; 0 for 0 and 1.
pub fn size_class(bytes: u64) -> u8 {
    if bytes <= 1 {
        0
    } else {
        (64 - (bytes - 1).leading_zeros()) as u8
    }
}

/// One key's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub class: Class,
    pub evidence: Evidence,
    /// The class each session alone gives the key (sessions that do not hold it are left out).
    pub per_session: Vec<Class>,
}

impl Verdict {
    /// Whether every session that holds the key gives it the same class alone.
    pub fn agree(&self) -> bool {
        self.per_session.windows(2).all(|w| w[0] == w[1])
    }
}

/// The verdicts of a set of sessions, by key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdicts {
    pub keys: BTreeMap<ContextKey, Verdict>,
    pub sessions: u32,
}

impl Verdicts {
    /// The key's class: Unknown when it was not seen.
    pub fn class(&self, key: ContextKey) -> Class {
        self.keys.get(&key).map_or(Class::Unknown, |v| v.class)
    }
}

/// What the classifier leaves out (the tests' deliberately broken variants).
#[derive(Clone, Copy, Debug, Default)]
pub struct Rules {
    /// The broken variant of the negative control: ReadFault records are not looked at.
    pub ignore_read_faults: bool,
}

/// One session's evidence by key. A record that names a chunk no Chunk record of the session describes is left
/// out. A chunk described twice keeps its first key and its earliest frame.
pub fn evidence_of(records: &[Record], rules: Rules) -> BTreeMap<ContextKey, Evidence> {
    evidence_in(records, rules, &|_| true)
}

/// [`evidence_of`], with only the Access records of the frames `keep` accepts: what the reports' per-frame
/// figures sum when they are over some of a session's frames (its in-world frames). Chunk, View, Map and fault
/// records are all read, whatever their frame.
pub fn evidence_in(
    records: &[Record],
    rules: Rules,
    keep: &dyn Fn(u32) -> bool,
) -> BTreeMap<ContextKey, Evidence> {
    let mut chunks: HashMap<u32, (ContextKey, u32)> = HashMap::new();
    let mut out: BTreeMap<ContextKey, Evidence> = BTreeMap::new();
    for record in records {
        if let Record::Chunk {
            id,
            frame,
            key,
            entry,
            kind,
            size,
            ..
        } = *record
        {
            chunks
                .entry(id.0)
                .and_modify(|c| c.1 = c.1.min(frame))
                .or_insert((key, frame));
            let e = out.entry(key).or_default();
            e.entry = if e.instances == 0 {
                entry as u16
            } else {
                e.entry.min(entry as u16)
            };
            e.kind = if e.instances == 0 {
                kind
            } else {
                e.kind.min(kind)
            };
            e.instances += 1;
            e.sessions = 1;
            e.bytes += size;
            e.max_size = e.max_size.max(size);
        }
    }
    for record in records {
        match *record {
            Record::Access(a) => {
                let Some(&(key, created)) = chunks.get(&a.chunk.0) else {
                    continue;
                };
                if !keep(a.frame) {
                    continue;
                }
                let e = out.entry(key).or_default();
                e.frames += 1;
                if a.frame > created {
                    e.cpu_written_after += u64::from(a.cpu_written_bytes);
                } else {
                    e.cpu_written_at_creation += u64::from(a.cpu_written_bytes);
                }
                e.storage_written += u64::from(a.storage_written_bytes);
                e.gpu_read_asked += a.gpu_read_asked_bytes;
                e.gpu_read_copied += u64::from(a.gpu_read_copied_bytes);
                e.sent += u64::from(a.sent_bytes);
                e.shader_written += a.shader_write_declared_bytes;
                e.fetched += u64::from(a.fetched_bytes);
                e.landed += u64::from(a.landed_bytes);
                e.askings += u64::from(a.askings);
                e.guard_blocks += u64::from(a.guard_blocks);
                let nanos = [
                    a.asking_ns,
                    a.guarding_ns,
                    a.refresh_copy_ns,
                    a.send_ns,
                    a.snapshot_compare_ns,
                    a.fetch_land_ns,
                ];
                for (sum, ns) in e.nanos.iter_mut().zip(nanos) {
                    *sum += u64::from(ns);
                }
            }
            Record::View { chunk, view, .. } => {
                let Some(&(key, _)) = chunks.get(&chunk.0) else {
                    continue;
                };
                let e = out.entry(key).or_default();
                e.views += 1;
                e.view_kinds |= 1 << (view as u8);
            }
            Record::Map {
                chunk,
                frame,
                count,
                ..
            } => {
                let Some(&(key, created)) = chunks.get(&chunk.0) else {
                    continue;
                };
                if frame > created {
                    out.entry(key).or_default().remaps += u64::from(count.max(1));
                }
            }
            Record::ReadFault {
                chunk, site, write, ..
            } if !rules.ignore_read_faults => {
                let Some(&(key, _)) = chunks.get(&chunk.0) else {
                    continue;
                };
                let e = out.entry(key).or_default();
                if write {
                    e.write_faults += 1;
                    e.write_sites.insert(site);
                } else {
                    e.read_faults += 1;
                    e.read_sites.insert(site);
                }
            }
            _ => {}
        }
    }
    out
}

/// Adds the `perf mem` join's samples (keyed by context key, from any session or side file) to `evidence`.
fn add_samples(evidence: &mut BTreeMap<ContextKey, Evidence>, records: &[Record]) {
    for record in records {
        if let Record::AccessSample {
            site,
            key,
            loads,
            stores,
        } = *record
        {
            let e = evidence.entry(key).or_default();
            e.loads += u64::from(loads);
            e.stores += u64::from(stores);
            if loads > 0 {
                e.read_sites.insert(site);
            }
            if stores > 0 {
                e.write_sites.insert(site);
            }
        }
    }
}

/// Classifies every key of `sessions` (each one session's records; side files of samples count as sessions of
/// their own that hold no chunk).
pub fn classify(sessions: &[&[Record]]) -> Verdicts {
    classify_with(sessions, Rules::default())
}

/// [`classify`] under `rules`.
pub fn classify_with(sessions: &[&[Record]], rules: Rules) -> Verdicts {
    let mut merged: BTreeMap<ContextKey, Evidence> = BTreeMap::new();
    let mut alone: BTreeMap<ContextKey, Vec<Class>> = BTreeMap::new();
    let mut samples: BTreeMap<ContextKey, Evidence> = BTreeMap::new();
    for records in sessions {
        add_samples(&mut samples, records);
    }
    let mut held = 0;
    for records in sessions {
        let one = evidence_of(records, rules);
        held += u32::from(!one.is_empty());
        for (key, mut evidence) in one {
            merged.entry(key).or_default().merge(&evidence);
            // A session alone is judged with every sample: samples are not a session's own.
            if let Some(sampled) = samples.get(&key) {
                evidence.merge(sampled);
            }
            alone.entry(key).or_default().push(evidence.class());
        }
    }
    for (key, sampled) in &samples {
        merged.entry(*key).or_default().merge(sampled);
    }
    let keys = merged
        .into_iter()
        .map(|(key, evidence)| {
            let mut per_session = alone.remove(&key).unwrap_or_default();
            per_session.sort();
            (
                key,
                Verdict {
                    class: evidence.class(),
                    evidence,
                    per_session,
                },
            )
        })
        .collect();
    Verdicts {
        keys,
        sessions: held,
    }
}

/// A key whose class or access differs between two sets of verdicts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub key: ContextKey,
    pub a: Class,
    pub b: Class,
    /// Each kind of access one side saw and the other did not: its name and "yes" or "no" for a, then b.
    pub access: Vec<String>,
}

/// The keys whose class or access differs between `a` and `b` (two sessions, or two sets of them), in key order.
pub fn diff(a: &Verdicts, b: &Verdicts) -> Vec<Difference> {
    let none = Evidence::default();
    let keys: BTreeSet<ContextKey> = a.keys.keys().chain(b.keys.keys()).copied().collect();
    let mut out = Vec::new();
    for key in keys {
        let (ea, eb) = (
            a.keys.get(&key).map_or(&none, |v| &v.evidence),
            b.keys.get(&key).map_or(&none, |v| &v.evidence),
        );
        let kinds: [(&str, fn(&Evidence) -> bool); 6] = [
            ("seen", |e| e.instances > 0),
            ("card reads", Evidence::card_reads),
            ("shader writes", Evidence::shader_writes),
            ("processor writes", Evidence::cpu_writes),
            ("processor reads", Evidence::cpu_reads),
            ("remapped", |e| e.remaps > 0),
        ];
        let word = |yes: bool| if yes { "yes" } else { "no" };
        let access: Vec<String> = kinds
            .iter()
            .filter(|(_, is)| is(ea) != is(eb))
            .map(|(name, is)| format!("{name}: {}, {}", word(is(ea)), word(is(eb))))
            .collect();
        let (ca, cb) = (a.class(key), b.class(key));
        if ca != cb || !access.is_empty() {
            out.push(Difference {
                key,
                a: ca,
                b: cb,
                access,
            });
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Access, ChunkId, Entry, MapKind, ViewAs};

    /// A tiny xorshift: the tests' only source of pseudo-random numbers.
    pub(crate) struct Rng(pub u64);

    impl Rng {
        pub(crate) fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        pub(crate) fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    pub(crate) fn chunk(id: u32, key: u64, frame: u32, size: u64) -> Record {
        Record::Chunk {
            id: ChunkId(id),
            frame,
            key: ContextKey(key),
            entry: Entry::Placed,
            kind: 0,
            flags: 0,
            address: 0x1000_0000 + u64::from(id) * 0x100_0000,
            size,
            parent: ChunkId(0),
            chain_len: 0,
            chain: [0; 6],
            protection: 0,
        }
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

    fn read_fault(id: u32, site: u32, write: bool) -> Record {
        Record::ReadFault {
            chunk: ChunkId(id),
            frame: 9,
            time_us: 0,
            site,
            reader: ContextKey(1),
            offset: 0,
            write,
        }
    }

    fn class_of(records: &[Record], key: u64) -> Class {
        classify(&[records]).class(ContextKey(key))
    }

    /// Each class from the smallest record set that gives it, and the step that takes it to the next.
    #[test]
    fn each_rule_gives_its_class() {
        let mut r = vec![chunk(1, 7, 10, 4096)];
        assert_eq!(class_of(&r, 7), Class::NotReadByCard);
        // Writes and reads by the processor alone do not make it the card's.
        r.push(access(1, 12, |a| a.cpu_written_bytes = 64));
        r.push(read_fault(1, 0x100, false));
        assert_eq!(class_of(&r, 7), Class::NotReadByCard);

        let mut r = vec![
            chunk(1, 7, 10, 4096),
            Record::View {
                chunk: ChunkId(1),
                frame: 10,
                view: ViewAs::Srv,
            },
        ];
        assert_eq!(class_of(&r, 7), Class::CardOnly);
        // Written in the frame of creation, and by storage later: still card-only.
        r.push(access(1, 10, |a| a.cpu_written_bytes = 4096));
        r.push(access(1, 30, |a| {
            (a.storage_written_bytes, a.gpu_read_asked_bytes) = (4096, 4096)
        }));
        assert_eq!(class_of(&r, 7), Class::CardOnly);
        // A mapping after creation alone does not change that; with a write it is class 3.
        let map = Record::Map {
            chunk: ChunkId(1),
            frame: 11,
            kind: MapKind::Map,
            address: 0,
            length: 4096,
            source: ChunkId(0),
            count: 2,
        };
        r.push(map);
        assert_eq!(class_of(&r, 7), Class::CardOnly);
        r.push(access(1, 11, |a| a.cpu_written_bytes = 1));
        assert_eq!(class_of(&r, 7), Class::CpuWritesCardReadsRemapped);
        r.retain(|x| *x != map);
        assert_eq!(class_of(&r, 7), Class::CpuWritesCardReads);
        // A mapping in the frame of creation is how it was made, not a remap.
        let Record::Map {
            chunk: id,
            kind,
            address,
            length,
            source,
            count,
            ..
        } = map
        else {
            unreachable!()
        };
        r.push(Record::Map {
            chunk: id,
            frame: 10,
            kind,
            address,
            length,
            source,
            count,
        });
        assert_eq!(class_of(&r, 7), Class::CpuWritesCardReads);
        // The processor reading what it writes and the card reads: mixed.
        r.push(read_fault(1, 0x100, false));
        assert_eq!(class_of(&r, 7), Class::Mixed);
        // The processor reading, from few sites, what the card reads and nobody writes: class 4, with or
        // without a shader write (the module's doc says why); from a ninth site: mixed.
        let mut r = vec![
            chunk(1, 7, 10, 4096),
            access(1, 12, |a| a.gpu_read_asked_bytes = 64),
            read_fault(1, 0, false),
        ];
        assert_eq!(class_of(&r, 7), Class::ShaderWritesCpuReads);
        r.push(access(1, 13, |a| a.shader_write_declared_bytes = 64));
        assert_eq!(class_of(&r, 7), Class::ShaderWritesCpuReads);
        r.extend((1..9).map(|site| read_fault(1, site, false)));
        assert_eq!(class_of(&r, 7), Class::Mixed);

        let mut r = vec![
            chunk(1, 7, 10, 4096),
            access(1, 11, |a| a.shader_write_declared_bytes = 256),
        ];
        assert_eq!(class_of(&r, 7), Class::ShaderWritesCpuReads);
        for site in 0..8 {
            r.push(read_fault(1, 0x100 + site, false));
        }
        assert_eq!(class_of(&r, 7), Class::ShaderWritesCpuReads);
        r.push(read_fault(1, 0x100, false));
        assert_eq!(class_of(&r, 7), Class::ShaderWritesCpuReads);
        r.push(Record::AccessSample {
            site: 0x999,
            key: ContextKey(7),
            loads: 1,
            stores: 0,
        });
        assert_eq!(class_of(&r, 7), Class::Mixed);
        let r = [
            chunk(1, 7, 10, 4096),
            access(1, 11, |a| a.shader_write_declared_bytes = 256),
            read_fault(1, 1, true),
        ];
        assert_eq!(class_of(&r, 7), Class::Mixed);

        // Samples: a store is a processor write, a load a processor read.
        let card = [chunk(1, 7, 10, 4096), access(1, 11, |a| a.sent_bytes = 8)];
        let stores = [Record::AccessSample {
            site: 5,
            key: ContextKey(7),
            loads: 0,
            stores: 3,
        }];
        let loads = [Record::AccessSample {
            site: 5,
            key: ContextKey(7),
            loads: 3,
            stores: 0,
        }];
        assert_eq!(
            classify(&[&card, &stores]).class(ContextKey(7)),
            Class::CpuWritesCardReads
        );
        assert_eq!(
            classify(&[&card, &loads]).class(ContextKey(7)),
            Class::ShaderWritesCpuReads
        );
        assert_eq!(
            classify(&[&card, &loads, &stores]).class(ContextKey(7)),
            Class::Mixed
        );
        assert_eq!(size_class(0), 0);
        assert_eq!(
            [1, 2, 3, 4096, 4097, 1 << 21, (1 << 21) + 1].map(size_class),
            [0, 1, 2, 12, 13, 21, 22]
        );
    }

    /// An absent key is Unknown, in an empty set and beside other keys; so is a key only samples name; a record
    /// of a chunk nothing describes makes no key.
    #[test]
    fn an_absent_key_is_unknown() {
        assert_eq!(classify(&[]).class(ContextKey(7)), Class::Unknown);
        assert_eq!(classify(&[&[]]).class(ContextKey(7)), Class::Unknown);
        let r = [
            chunk(1, 7, 10, 4096),
            access(2, 11, |a| a.sent_bytes = 8),
            read_fault(3, 1, false),
        ];
        let v = classify(&[&r]);
        assert_eq!(v.class(ContextKey(8)), Class::Unknown);
        assert_eq!(v.class(ContextKey(7)), Class::NotReadByCard);
        assert_eq!(v.keys.len(), 1);
        let samples = [Record::AccessSample {
            site: 5,
            key: ContextKey(9),
            loads: 3,
            stores: 0,
        }];
        assert_eq!(classify(&[&samples]).class(ContextKey(9)), Class::Unknown);
        assert_eq!(Class::from_raw(6), Some(Class::Mixed));
        assert_eq!(Class::from_raw(7), None);
    }

    /// The order "weaker or equal" is the module's: checked pair by pair.
    #[test]
    fn the_order_of_classes() {
        use Class::*;
        let down: &[(Class, &[Class])] = &[
            (
                Unknown,
                &[
                    NotReadByCard,
                    CardOnly,
                    CpuWritesCardReads,
                    CpuWritesCardReadsRemapped,
                    ShaderWritesCpuReads,
                    Mixed,
                ],
            ),
            (
                NotReadByCard,
                &[
                    CardOnly,
                    CpuWritesCardReads,
                    CpuWritesCardReadsRemapped,
                    ShaderWritesCpuReads,
                    Mixed,
                ],
            ),
            (
                CardOnly,
                &[
                    CpuWritesCardReads,
                    CpuWritesCardReadsRemapped,
                    ShaderWritesCpuReads,
                    Mixed,
                ],
            ),
            (CpuWritesCardReads, &[CpuWritesCardReadsRemapped, Mixed]),
            (CpuWritesCardReadsRemapped, &[Mixed]),
            (ShaderWritesCpuReads, &[Mixed]),
            (Mixed, &[]),
        ];
        for &(from, weaker) in down {
            for raw in 0..=6 {
                let to = Class::from_raw(raw).unwrap();
                assert_eq!(
                    to.weaker_or_equal(from),
                    to == from || weaker.contains(&to),
                    "{to:?} from {from:?}"
                );
            }
        }
    }

    /// A pseudo-random record of a small world: six keys, twelve chunks (two a key), frames 0 to 39. Chunk
    /// records are only made for a chunk the session does not hold yet, so a chunk's key and frame are fixed.
    fn any_record(rng: &mut Rng, session: &[Record]) -> Record {
        let id = 1 + rng.below(12) as u32;
        let frame = rng.below(40) as u32;
        let held = session
            .iter()
            .any(|r| matches!(r, Record::Chunk { id: c, .. } if c.0 == id));
        match rng.below(if held { 9 } else { 12 }) {
            0 => access(id, frame, |a| {
                a.cpu_written_bytes = 1 + rng.below(64) as u32
            }),
            1 => access(id, frame, |a| a.gpu_read_asked_bytes = 1 + rng.below(64)),
            2 => access(id, frame, |a| a.sent_bytes = 1 + rng.below(64) as u32),
            3 => access(id, frame, |a| {
                a.shader_write_declared_bytes = 1 + rng.below(64)
            }),
            4 => access(id, frame, |a| {
                (a.storage_written_bytes, a.fetched_bytes, a.askings) = (5, 6, 7)
            }),
            5 => Record::View {
                chunk: ChunkId(id),
                frame,
                view: ViewAs::from_raw(rng.below(7) as u8).unwrap(),
            },
            6 => Record::Map {
                chunk: ChunkId(id),
                frame,
                kind: MapKind::Alias,
                address: 0,
                length: 4096,
                source: ChunkId(0),
                count: rng.below(3) as u32,
            },
            7 => read_fault(id, 0x100 + rng.below(12) as u32, rng.below(4) == 0),
            8 => Record::AccessSample {
                site: 0x200 + rng.below(12) as u32,
                key: ContextKey(1 + rng.below(6)),
                loads: rng.below(3) as u32,
                stores: rng.below(2) as u32,
            },
            _ => chunk(id, 1 + u64::from(id % 6), frame, 4096 << (id % 3)),
        }
    }

    fn any_sessions(rng: &mut Rng) -> Vec<Vec<Record>> {
        (0..1 + rng.below(3))
            .map(|_| {
                let mut session = Vec::new();
                for _ in 0..rng.below(40) {
                    let record = any_record(rng, &session);
                    session.push(record);
                }
                session
            })
            .collect()
    }

    /// The rules of §2.6 read straight off the records, with no evidence sums: whether `class` may be the class
    /// of `key`, given one record `r` of a chunk with that key created at `created`. (A class must be allowed
    /// by every record.)
    fn allowed(class: Class, r: &Record, created: u32) -> bool {
        use Class::*;
        let none_of = |classes: &[Class]| !classes.contains(&class);
        match *r {
            Record::Access(a) => {
                (a.cpu_written_bytes == 0
                    || a.frame <= created
                    || none_of(&[CardOnly, ShaderWritesCpuReads]))
                    && (a.gpu_read_asked_bytes == 0
                        && a.sent_bytes == 0
                        && a.gpu_read_copied_bytes == 0
                        || none_of(&[NotReadByCard]))
                    && (a.shader_write_declared_bytes == 0
                        || none_of(&[
                            CardOnly,
                            CpuWritesCardReads,
                            CpuWritesCardReadsRemapped,
                            NotReadByCard,
                        ]))
            }
            Record::View { .. } => none_of(&[NotReadByCard]),
            Record::Map { frame, .. } => frame <= created || none_of(&[CpuWritesCardReads]),
            Record::ReadFault { write: false, .. } => {
                none_of(&[CardOnly, CpuWritesCardReads, CpuWritesCardReadsRemapped])
            }
            Record::ReadFault { write: true, .. } => none_of(&[CardOnly, ShaderWritesCpuReads]),
            _ => true,
        }
    }

    /// The first property, for one seed: a record added anywhere never moves any key to a stronger class, and
    /// never leaves the key it is about in a class that record rules out.
    fn adding_never_strengthens(seed: u64, rules: Rules) -> Result<(), String> {
        let mut rng = Rng(seed);
        let mut sessions = any_sessions(&mut rng);
        for _ in 0..30 {
            let refs: Vec<&[Record]> = sessions.iter().map(Vec::as_slice).collect();
            let before = classify_with(&refs, rules);
            let s = rng.below(sessions.len() as u64) as usize;
            let added = any_record(&mut rng, &sessions[s]);
            let at = rng.below(sessions[s].len() as u64 + 1) as usize;
            sessions[s].insert(at, added);
            let refs: Vec<&[Record]> = sessions.iter().map(Vec::as_slice).collect();
            let after = classify_with(&refs, rules);
            for key in 0..8 {
                let (was, is) = (before.class(ContextKey(key)), after.class(ContextKey(key)));
                if !is.weaker_or_equal(was) {
                    return Err(format!(
                        "seed {seed}: {added:?} moved key {key} from {was:?} up to {is:?}"
                    ));
                }
            }
            // The key the record is about, by the session's own Chunk record.
            let about = match added {
                Record::Access(a) => Some(a.chunk),
                Record::View { chunk, .. }
                | Record::Map { chunk, .. }
                | Record::ReadFault { chunk, .. } => Some(chunk),
                _ => None,
            };
            let described = about.and_then(|id| {
                sessions[s].iter().find_map(|r| match r {
                    Record::Chunk {
                        id: c, key, frame, ..
                    } if *c == id => Some((*key, *frame)),
                    _ => None,
                })
            });
            if let Some((key, created)) = described
                && !allowed(after.class(key), &added, created)
            {
                return Err(format!(
                    "seed {seed}: {added:?} leaves key {key:?} as {:?}",
                    after.class(key)
                ));
            }
        }
        Ok(())
    }

    /// Adding any record never moves a key to a stronger class, nor leaves a key in a class the record rules
    /// out; over a few thousand seeded worlds.
    #[test]
    fn adding_a_record_never_moves_a_key_to_a_stronger_class() {
        for seed in 1..=3000 {
            adding_never_strengthens(seed * 0x9E37_79B9, Rules::default()).unwrap();
        }
    }

    /// The negative control: a classifier that does not look at ReadFault records fails that same test.
    #[test]
    fn a_classifier_that_ignores_read_faults_fails_the_first_property() {
        let broken = Rules {
            ignore_read_faults: true,
        };
        let failed = (1..=3000)
            .filter(|seed| adding_never_strengthens(seed * 0x9E37_79B9, broken).is_err())
            .count();
        assert!(
            failed > 100,
            "only {failed} of 3000 worlds caught the broken variant"
        );
    }

    /// Merging sessions is order-free: every order of the same sessions gives the same verdicts, evidence and
    /// all; and where a side file of samples sits among them does not matter either.
    #[test]
    fn merging_sessions_is_order_free() {
        for seed in 1..=500 {
            let mut rng = Rng(seed * 0x2545_F491);
            let mut sessions = any_sessions(&mut rng);
            sessions.push(any_sessions(&mut rng).swap_remove(0));
            sessions.push(vec![Record::AccessSample {
                site: 1,
                key: ContextKey(1 + rng.below(6)),
                loads: 1,
                stores: 1,
            }]);
            let refs: Vec<&[Record]> = sessions.iter().map(Vec::as_slice).collect();
            let first = classify(&refs);
            for _ in 0..4 {
                let mut order = refs.clone();
                for i in (1..order.len()).rev() {
                    order.swap(i, rng.below(i as u64 + 1) as usize);
                }
                assert_eq!(classify(&order), first, "seed {seed}");
            }
        }
    }

    /// The difference of two sessions: keys whose class differs, keys only one holds, and keys of one class
    /// whose access differs; equal sessions differ in nothing.
    #[test]
    fn the_difference_of_two_sessions() {
        let a = [
            chunk(1, 7, 10, 4096),
            Record::View {
                chunk: ChunkId(1),
                frame: 10,
                view: ViewAs::Srv,
            },
            chunk(2, 8, 0, 64),
            chunk(3, 9, 0, 64),
            access(3, 5, |a| (a.cpu_written_bytes, a.sent_bytes) = (1, 1)),
            read_fault(3, 1, false),
        ];
        let b = [
            chunk(1, 7, 3, 4096),
            access(1, 5, |a| (a.cpu_written_bytes, a.sent_bytes) = (9, 9)),
            chunk(3, 9, 0, 64),
            access(3, 5, |a| a.sent_bytes = 1),
            read_fault(3, 1, false),
            read_fault(3, 2, true),
            access(3, 6, |a| a.shader_write_declared_bytes = 1),
        ];
        let (va, vb) = (classify(&[&a]), classify(&[&b]));
        assert_eq!(diff(&va, &va), []);
        let d = diff(&va, &vb);
        assert_eq!(d.len(), 3);
        assert_eq!(
            (d[0].key.0, d[0].a, d[0].b),
            (7, Class::CardOnly, Class::CpuWritesCardReads)
        );
        assert_eq!(d[0].access, ["processor writes: no, yes"]);
        assert_eq!(
            (d[1].key.0, d[1].a, d[1].b),
            (8, Class::NotReadByCard, Class::Unknown)
        );
        assert_eq!(d[1].access, ["seen: yes, no"]);
        // Mixed on both sides, for different reasons.
        assert_eq!(
            (d[2].key.0, d[2].a, d[2].b),
            (9, Class::Mixed, Class::Mixed)
        );
        assert_eq!(d[2].access, ["shader writes: no, yes"]);
    }

    /// Whether sessions agree alone is reported beside the class, which is the merged evidence's.
    #[test]
    fn sessions_that_disagree_are_said_to() {
        let quiet = [
            chunk(1, 7, 10, 4096),
            Record::View {
                chunk: ChunkId(1),
                frame: 10,
                view: ViewAs::Srv,
            },
        ];
        let written = [
            chunk(4, 7, 3, 8192),
            access(4, 5, |a| (a.cpu_written_bytes, a.sent_bytes) = (9, 9)),
        ];
        let v = classify(&[&quiet, &written]);
        let verdict = &v.keys[&ContextKey(7)];
        assert_eq!(verdict.class, Class::CpuWritesCardReads);
        assert_eq!(
            verdict.per_session,
            [Class::CardOnly, Class::CpuWritesCardReads]
        );
        assert!(!verdict.agree());
        assert_eq!(
            (
                verdict.evidence.instances,
                verdict.evidence.sessions,
                verdict.evidence.frames
            ),
            (2, 2, 1)
        );
        assert_eq!(
            (
                verdict.evidence.bytes,
                verdict.evidence.max_size,
                verdict.evidence.size_class()
            ),
            (12288, 8192, 13)
        );
        assert_eq!(v.sessions, 2);
        assert!(classify(&[&quiet, &quiet]).keys[&ContextKey(7)].agree());
    }
}
