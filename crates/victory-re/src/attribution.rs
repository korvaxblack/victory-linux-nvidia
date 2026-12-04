//! Keys from what an area is, where the chain of title offsets (§2.4, [`crate::context`]) cannot tell uses apart.
//!
//! A context key is a hash of the title's return offsets at an entry point. Three kinds of chunk get nothing
//! useful from that, and each was one area (one row, one class) whatever it was used for:
//!
//! - **A resource the layer makes itself** for a view the title placed at an address: it is made at the view's
//!   first use, on a thread of ours or deep inside a draw, so no frame of the title is an allocation site. Every
//!   one had key 0. Its key is now a hash of the entry, of the key of the outermost chunk its address lies in
//!   (the title's own allocation of that address range) and of what the title says it is: dimension, format and
//!   resource flags ([`described_key`]).
//! - **A virtual allocation**: where one short chain (a wrapper the title calls for everything) asks for
//!   reservations, committed blocks and write-combined blocks alike, they shared a key. The key now folds in
//!   what the title asked for: the allocation type, the console's flags and the page protection
//!   ([`shaped_key`]).
//! - **A mapping that is a chunk of its own** (`VICTORY_RE_CHAIN_MAPS=1`) made without a title frame: its key is
//!   a hash of the entry, of the outermost chunk it maps into and of the outermost chunk its pages come from
//!   ([`mapped_key`]).
//!
//! Every input is the title's own argument or the key of another chunk, so a key is the same in every session
//! of one build for the same use; none is an address, a size or a time. The outermost chunk is used, not the
//! nearest: what lies between (an older resource at the same address, a mapping) differs from run to run.
//!
//! **One rule, two callers.** [`Keyer::key`] is the rule. The memory recorder calls it when it makes a chunk;
//! [`attribute`] calls it for the Chunk records of a file recorded before the recorder did, which hold all it
//! needs (the chain, the description in the chunk's ResourceDesc record, the parent). A record whose key is no
//! longer the bare hash of its chain is left alone, so reading a file twice, or a file of the newer recorder,
//! changes nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::{ContextKey, Entry, Record, context};

const DESCRIBED: &[u8] = b"victory-re ctx 2 described";
const SHAPED: &[u8] = b"victory-re ctx 2 shaped";
const MAPPED: &[u8] = b"victory-re ctx 2 mapped";

/// The first 8 bytes of BLAKE3 over `domain` and `fields`; never 0 (0 says "no key").
fn hashed(domain: &[u8], fields: &[&[u8]]) -> ContextKey {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    for field in fields {
        hasher.update(field);
    }
    let key = u64::from_le_bytes(
        hasher.finalize().as_bytes()[..8]
            .try_into()
            .expect("8 bytes"),
    );
    ContextKey(key.max(1))
}

/// The key of a resource made without an allocation site of the title's: the entry as `u16`, the key of the
/// outermost chunk it lies in (`within`, 0: none) as `u64`, then dimension `u8`, format `u16` and resource
/// flags `u32`, little-endian, hashed under a domain of their own.
pub fn described_key(
    entry: Entry,
    within: ContextKey,
    dimension: u8,
    format: u16,
    flags: u32,
) -> ContextKey {
    hashed(
        DESCRIBED,
        &[
            &(entry as u16).to_le_bytes(),
            &within.0.to_le_bytes(),
            &[dimension],
            &format.to_le_bytes(),
            &flags.to_le_bytes(),
        ],
    )
}

/// The key of a virtual allocation: the chain's key (`chain`, 0: no title frame) as `u64`, then the allocation
/// type `u32`, the console's flags `u64` and the page protection `u32`, little-endian.
pub fn shaped_key(chain: ContextKey, kind: u32, flags: u64, protection: u32) -> ContextKey {
    hashed(
        SHAPED,
        &[
            &chain.0.to_le_bytes(),
            &kind.to_le_bytes(),
            &flags.to_le_bytes(),
            &protection.to_le_bytes(),
        ],
    )
}

/// The key of a mapping made without a title frame: the entry as `u16`, the key of the outermost chunk it maps
/// into and of the outermost chunk its pages come from, each `u64`, little-endian.
pub fn mapped_key(entry: Entry, within: ContextKey, source: ContextKey) -> ContextKey {
    hashed(
        MAPPED,
        &[
            &(entry as u16).to_le_bytes(),
            &within.0.to_le_bytes(),
            &source.0.to_le_bytes(),
        ],
    )
}

/// What a chunk is, beyond its entry: what its key may fold in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    /// A virtual allocation: the allocation type, the console's flags, the page protection.
    Allocation {
        kind: u32,
        flags: u64,
        protection: u32,
    },
    /// A committed or placed resource. `ours`: the layer made it for a view the title placed (whatever frames
    /// the stack held then are no allocation site).
    Resource {
        dimension: u8,
        format: u16,
        flags: u32,
        ours: bool,
    },
    /// A mapping that is a chunk: the key of the outermost chunk its pages come from.
    Mapping { source: ContextKey },
    /// Anything else, or nothing known: the chain's key stands.
    Other,
}

/// Whether chunks of `entry` are mappings.
pub fn is_mapping(entry: Entry) -> bool {
    matches!(
        entry,
        Entry::Map | Entry::ScatterMap | Entry::Alias | Entry::PageMappingCopy
    )
}

/// The keys of a run's chunks, in the order they are made: it remembers, for every chunk, the key of the
/// outermost chunk it lies in.
#[derive(Clone, Debug, Default)]
pub struct Keyer {
    roots: HashMap<u32, ContextKey>,
    /// The model test's broken variant: a chunk's "outermost" is the chunk it lies in directly.
    #[cfg(test)]
    nearest: bool,
}

impl Keyer {
    /// The key of the outermost chunk that chunk `parent` lies in, or `parent`'s own if it lies in none; 0 for
    /// no chunk and for a chunk never [`made`](Keyer::made).
    pub fn root(&self, parent: u32) -> ContextKey {
        self.roots.get(&parent).copied().unwrap_or(ContextKey(0))
    }

    /// The key of a chunk made at `entry` inside chunk `parent` (0: none) whose chain hashes to `chain`
    /// ([`context::key_of`]; 0: no title frame).
    pub fn key(&self, entry: Entry, chain: ContextKey, parent: u32, of: Of) -> ContextKey {
        match of {
            Of::Allocation {
                kind,
                flags,
                protection,
            } if entry == Entry::VirtualAlloc => shaped_key(chain, kind, flags, protection),
            Of::Resource {
                dimension,
                format,
                flags,
                ours,
            } if matches!(entry, Entry::Committed | Entry::Placed) && (ours || chain.0 == 0) => {
                described_key(entry, self.root(parent), dimension, format, flags)
            }
            Of::Mapping { source } if is_mapping(entry) && chain.0 == 0 => {
                mapped_key(entry, self.root(parent), source)
            }
            _ => chain,
        }
    }

    /// Chunk `id` was made with `key` inside chunk `parent`.
    pub fn made(&mut self, id: u32, parent: u32, key: ContextKey) {
        let root = match self.roots.get(&parent) {
            Some(&root) if parent != 0 => {
                #[cfg(test)]
                if self.nearest {
                    self.roots.insert(id, key);
                    return;
                }
                root
            }
            _ => key,
        };
        self.roots.insert(id, root);
    }
}

/// What a key made here stands for: what the reports say beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// [`described_key`]'s inputs.
    Described {
        entry: Entry,
        within: ContextKey,
        dimension: u8,
        format: u16,
        flags: u32,
    },
    /// [`shaped_key`]'s inputs.
    Shaped {
        chain: ContextKey,
        kind: u32,
        flags: u64,
        protection: u32,
    },
    /// A mapping without a title frame, inside `within` ([`mapped_key`]; the source is in no Chunk record).
    Mapped { entry: Entry, within: ContextKey },
}

impl Part {
    /// The key such chunks had before keys were made from what an area is: what a side file of samples joined
    /// against an older reading of the records names them by.
    pub fn before(&self) -> ContextKey {
        match *self {
            Part::Shaped { chain, .. } => chain,
            Part::Described { .. } | Part::Mapped { .. } => ContextKey(0),
        }
    }
}

/// Each chunk's description (dimension, format, flags), from its first ResourceDesc record.
fn descriptions(records: &[Record]) -> HashMap<u32, (u8, u16, u32)> {
    let mut out = HashMap::new();
    for record in records {
        if let Record::ResourceDesc {
            chunk,
            dimension,
            format,
            flags,
            ..
        } = *record
        {
            out.entry(chunk.0).or_insert((dimension, format, flags));
        }
    }
    out
}

/// What [`attribute`] leaves out (the tests' deliberately broken variants).
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    /// A resource's key is made from the chunk it lies in directly, not the outermost.
    pub nearest: bool,
}

/// Gives every Chunk record of one session's `records` the key [`Keyer::key`] gives it, where its key is still
/// the bare hash of its chain: virtual allocations, and resources without a title frame (described by their
/// ResourceDesc record; one whose description was dropped is described by zeros). Returns how many keys
/// changed. A mapping without a title frame keeps key 0: no Chunk record holds its source.
pub fn attribute(records: &mut [Record]) -> u64 {
    attribute_with(records, Faults::default())
}

/// [`attribute`] under `faults`.
pub fn attribute_with(records: &mut [Record], faults: Faults) -> u64 {
    let _ = faults;
    let descriptions = descriptions(records);
    let mut keyer = Keyer::default();
    #[cfg(test)]
    {
        keyer.nearest = faults.nearest;
    }
    let mut changed = 0;
    for record in records.iter_mut() {
        let Record::Chunk {
            id,
            key,
            entry,
            kind,
            flags,
            parent,
            chain_len,
            chain,
            protection,
            ..
        } = record
        else {
            continue;
        };
        let hashed = context::key_of(
            *entry,
            &chain[..usize::from(*chain_len).min(context::MAX_DEPTH)],
        );
        let of = match *entry {
            Entry::VirtualAlloc => Of::Allocation {
                kind: *kind,
                flags: *flags,
                protection: *protection,
            },
            Entry::Committed | Entry::Placed => {
                let (dimension, format, flags) =
                    descriptions.get(&id.0).copied().unwrap_or_default();
                Of::Resource {
                    dimension,
                    format,
                    flags,
                    ours: false,
                }
            }
            _ => Of::Other,
        };
        if *key == hashed {
            let made = keyer.key(*entry, hashed, parent.0, of);
            changed += u64::from(made != *key);
            *key = made;
        }
        keyer.made(id.0, parent.0, *key);
    }
    changed
}

/// The keys of `records` (one session's, attributed by the recorder or by [`attribute`]) that were made here,
/// and what each stands for: every Chunk record whose key is what [`Keyer::key`] gives its fields, and every
/// mapping with a key but no chain.
pub fn parts(records: &[Record]) -> BTreeMap<ContextKey, Part> {
    let descriptions = descriptions(records);
    let mut keyer = Keyer::default();
    let mut out = BTreeMap::new();
    for record in records {
        let Record::Chunk {
            id,
            key,
            entry,
            kind,
            flags,
            parent,
            chain_len,
            chain,
            protection,
            ..
        } = *record
        else {
            continue;
        };
        let hashed = context::key_of(
            entry,
            &chain[..usize::from(chain_len).min(context::MAX_DEPTH)],
        );
        let within = keyer.root(parent.0);
        let part = match entry {
            Entry::VirtualAlloc if key == shaped_key(hashed, kind, flags, protection) => {
                Some(Part::Shaped {
                    chain: hashed,
                    kind,
                    flags,
                    protection,
                })
            }
            Entry::Committed | Entry::Placed if chain_len == 0 => {
                let (dimension, format, flags) =
                    descriptions.get(&id.0).copied().unwrap_or_default();
                (key == described_key(entry, within, dimension, format, flags)).then_some(
                    Part::Described {
                        entry,
                        within,
                        dimension,
                        format,
                        flags,
                    },
                )
            }
            _ if is_mapping(entry) && chain_len == 0 && key.0 != 0 => {
                Some(Part::Mapped { entry, within })
            }
            _ => None,
        };
        if let Some(part) = part {
            out.entry(key).or_insert(part);
        }
        keyer.made(id.0, parent.0, key);
    }
    out
}

/// Access samples name an area by key alone (the `perf mem` join's side files), so a side file joined before
/// keys were made from what an area is names the key the parts shared. Such a sample cannot be given to one
/// part: it is counted for every part of that key (`parts`: every session's, merged), which can only weaken
/// their classes. Returns how many sample records were so spread. Joining the samples again, against a record
/// file written by `victory re attribute`, gives each sample its own part.
pub fn spread_samples(side: &mut Vec<Record>, parts: &BTreeMap<ContextKey, Part>) -> u64 {
    let mut by_before: BTreeMap<ContextKey, BTreeSet<ContextKey>> = BTreeMap::new();
    for (key, part) in parts {
        by_before.entry(part.before()).or_default().insert(*key);
    }
    let mut spread = 0;
    let mut out = Vec::with_capacity(side.len());
    for record in side.drain(..) {
        match record {
            Record::AccessSample {
                site,
                key,
                loads,
                stores,
            } if by_before.contains_key(&key) => {
                spread += 1;
                out.extend(by_before[&key].iter().map(|&key| Record::AccessSample {
                    site,
                    key,
                    loads,
                    stores,
                }));
            }
            other => out.push(other),
        }
    }
    *side = out;
    spread
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::tests::Rng;
    use crate::classify::{Class, classify};
    use crate::{Access, ChunkId, ViewAs};

    const TEXTURE_2D: u8 = 3;

    /// A Chunk record as the recorder before this module wrote it: its key the bare hash of its chain.
    fn bare(id: u32, entry: Entry, parent: u32, chain: &[u32], shape: (u32, u64, u32)) -> Record {
        let mut offsets = [0u32; 6];
        offsets[..chain.len()].copy_from_slice(chain);
        Record::Chunk {
            id: ChunkId(id),
            frame: 0,
            key: context::key_of(entry, chain),
            entry,
            kind: shape.0,
            flags: shape.1,
            address: 0x1_0000_0000 * u64::from(id),
            size: 0x1_0000,
            parent: ChunkId(parent),
            chain_len: chain.len() as u8,
            chain: offsets,
            protection: shape.2,
        }
    }

    fn description(id: u32, dimension: u8, format: u16, flags: u32) -> Record {
        Record::ResourceDesc {
            chunk: ChunkId(id),
            dimension,
            format,
            flags,
            width: 64,
            height: 64,
            depth: 1,
            levels: 1,
            heap_type: 1,
            initial_state: 0,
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

    fn key_of_chunk(records: &[Record], wanted: u32) -> ContextKey {
        records
            .iter()
            .find_map(|r| match r {
                Record::Chunk { id, key, .. } if id.0 == wanted => Some(*key),
                _ => None,
            })
            .expect("the chunk")
    }

    /// The definitions, worked by hand (domain, then the fields little-endian), and one key of each pinned as
    /// a number, so a change to the hashing shows.
    #[test]
    fn fixed_inputs_give_fixed_keys() {
        let by_hand = |domain: &[u8], fields: &[&[u8]]| {
            let mut bytes = domain.to_vec();
            for field in fields {
                bytes.extend_from_slice(field);
            }
            u64::from_le_bytes(blake3::hash(&bytes).as_bytes()[..8].try_into().unwrap())
        };
        let described = described_key(Entry::Placed, ContextKey(0x1122), TEXTURE_2D, 71, 0x4);
        assert_eq!(
            described.0,
            by_hand(
                b"victory-re ctx 2 described",
                &[
                    &9u16.to_le_bytes(),
                    &0x1122u64.to_le_bytes(),
                    &[3],
                    &71u16.to_le_bytes(),
                    &4u32.to_le_bytes()
                ]
            )
        );
        let shaped = shaped_key(ContextKey(0x3344), 0x2000, 0x10, 0x404);
        assert_eq!(
            shaped.0,
            by_hand(
                b"victory-re ctx 2 shaped",
                &[
                    &0x3344u64.to_le_bytes(),
                    &0x2000u32.to_le_bytes(),
                    &0x10u64.to_le_bytes(),
                    &0x404u32.to_le_bytes()
                ]
            )
        );
        let mapped = mapped_key(Entry::Map, ContextKey(5), ContextKey(6));
        assert_eq!(
            mapped.0,
            by_hand(
                b"victory-re ctx 2 mapped",
                &[
                    &3u16.to_le_bytes(),
                    &5u64.to_le_bytes(),
                    &6u64.to_le_bytes()
                ]
            )
        );
        assert_eq!(
            (described.0, shaped.0, mapped.0),
            (VECTOR_DESCRIBED, VECTOR_SHAPED, VECTOR_MAPPED),
            "{:#x} {:#x} {:#x}",
            described.0,
            shaped.0,
            mapped.0
        );
        // Every input tells: one changed, another key.
        assert_ne!(
            described,
            described_key(Entry::Committed, ContextKey(0x1122), TEXTURE_2D, 71, 0x4)
        );
        assert_ne!(
            described,
            described_key(Entry::Placed, ContextKey(0x1123), TEXTURE_2D, 71, 0x4)
        );
        assert_ne!(
            described,
            described_key(Entry::Placed, ContextKey(0x1122), 4, 71, 0x4)
        );
        assert_ne!(
            described,
            described_key(Entry::Placed, ContextKey(0x1122), TEXTURE_2D, 72, 0x4)
        );
        assert_ne!(
            described,
            described_key(Entry::Placed, ContextKey(0x1122), TEXTURE_2D, 71, 0x5)
        );
        assert_ne!(shaped, shaped_key(ContextKey(0x3345), 0x2000, 0x10, 0x404));
        assert_ne!(shaped, shaped_key(ContextKey(0x3344), 0x3000, 0x10, 0x404));
        assert_ne!(shaped, shaped_key(ContextKey(0x3344), 0x2000, 0x11, 0x404));
        assert_ne!(shaped, shaped_key(ContextKey(0x3344), 0x2000, 0x10, 0x4));
        assert_ne!(
            mapped,
            mapped_key(Entry::Alias, ContextKey(5), ContextKey(6))
        );
        assert_ne!(mapped, mapped_key(Entry::Map, ContextKey(6), ContextKey(5)));
    }

    const VECTOR_DESCRIBED: u64 = 0x047f_8d55_8a7e_51a3;
    const VECTOR_SHAPED: u64 = 0x7287_031a_a31c_46ab;
    const VECTOR_MAPPED: u64 = 0xef70_24d6_3848_b571;

    /// The first lump, as the recorder before this module wrote it: two textures the layer made for placed
    /// views (no title frame: key 0), one the card only reads, one the processor writes every frame and shaders
    /// write too.
    fn layer_made() -> Vec<Record> {
        vec![
            bare(1, Entry::VirtualAlloc, 0, &[0x100], (0x2000, 0, 4)),
            bare(2, Entry::Placed, 1, &[], (3, 0, 0)),
            description(2, TEXTURE_2D, 71, 0),
            bare(3, Entry::Placed, 1, &[], (3, 0, 0)),
            description(3, TEXTURE_2D, 10, 0x4),
            Record::View {
                chunk: ChunkId(2),
                frame: 1,
                view: ViewAs::Srv,
            },
            access(3, 2, |a| {
                a.cpu_written_bytes = 4096;
                a.gpu_read_asked_bytes = 4096;
                a.shader_write_declared_bytes = 64;
            }),
        ]
    }

    /// Read as recorded, the two are one area that is mixed. Attributed, each is an area with its own class.
    #[test]
    fn resources_the_layer_made_are_areas_by_what_they_are() {
        let mut records = layer_made();
        let lump = classify(&[&records]);
        assert_eq!(lump.class(ContextKey(0)), Class::Mixed);
        assert_eq!(lump.keys[&ContextKey(0)].evidence.instances, 2);

        assert_eq!(attribute(&mut records), 3);
        let (range, read, written) = (
            key_of_chunk(&records, 1),
            key_of_chunk(&records, 2),
            key_of_chunk(&records, 3),
        );
        assert_eq!(
            range,
            shaped_key(context::key_of(Entry::VirtualAlloc, &[0x100]), 0x2000, 0, 4)
        );
        assert_eq!(read, described_key(Entry::Placed, range, TEXTURE_2D, 71, 0));
        assert_eq!(
            written,
            described_key(Entry::Placed, range, TEXTURE_2D, 10, 0x4)
        );
        let split = classify(&[&records]);
        assert_eq!(split.class(ContextKey(0)), Class::Unknown);
        assert_eq!(split.class(read), Class::CardOnly);
        assert_eq!(split.class(written), Class::Mixed);
        // The report is told what each key stands for.
        let parts = parts(&records);
        assert_eq!(
            parts[&read],
            Part::Described {
                entry: Entry::Placed,
                within: range,
                dimension: TEXTURE_2D,
                format: 71,
                flags: 0
            }
        );
        assert_eq!(parts[&read].before(), ContextKey(0));
        assert_eq!(
            parts[&range],
            Part::Shaped {
                chain: context::key_of(Entry::VirtualAlloc, &[0x100]),
                kind: 0x2000,
                flags: 0,
                protection: 4
            }
        );
        assert_eq!(parts.len(), 3);
    }

    /// The second lump: one call site of the title's reserves a range pages are mapped into and commits a
    /// write-combined block. As recorded they are one area; attributed, two, each by what the title asked for.
    #[test]
    fn allocations_of_one_site_are_areas_by_what_was_asked() {
        let site = [0x500, 0x600];
        let mut records = vec![
            bare(1, Entry::VirtualAlloc, 0, &site, (0x2000, 0, 0x04)),
            bare(2, Entry::VirtualAlloc, 0, &site, (0x3000, 0, 0x404)),
            // The same again later in the run.
            bare(3, Entry::VirtualAlloc, 0, &site, (0x3000, 0, 0x404)),
            Record::Map {
                chunk: ChunkId(1),
                frame: 3,
                kind: crate::MapKind::Map,
                address: 0x1_0000_0000,
                length: 0x1_0000,
                source: ChunkId(0),
                count: 1,
            },
            access(1, 3, |a| {
                a.cpu_written_bytes = 64;
                a.gpu_read_asked_bytes = 64;
                a.shader_write_declared_bytes = 64;
            }),
            access(2, 3, |a| {
                a.cpu_written_bytes = 64;
                a.gpu_read_asked_bytes = 64;
            }),
        ];
        let chain = context::key_of(Entry::VirtualAlloc, &site);
        let lump = classify(&[&records]);
        assert_eq!(lump.keys[&chain].evidence.instances, 3);
        assert_eq!(lump.class(chain), Class::Mixed);

        assert_eq!(attribute(&mut records), 3);
        let (range, block) = (key_of_chunk(&records, 1), key_of_chunk(&records, 2));
        assert_ne!(range, block);
        assert_eq!(key_of_chunk(&records, 3), block);
        let split = classify(&[&records]);
        assert_eq!(split.class(range), Class::Mixed);
        assert_eq!(split.class(block), Class::CpuWritesCardReads);
        assert_eq!(split.class(chain), Class::Unknown);
        assert_eq!(parts(&records)[&block].before(), chain);
    }

    /// Reading a file twice changes nothing more, and keys that are not the bare hash of their chain (a file
    /// of the newer recorder; a test's own numbers) are never touched.
    #[test]
    fn attributing_twice_is_attributing_once() {
        let mut records = layer_made();
        records.push(crate::classify::tests::chunk(9, 0xABCD, 0, 64));
        records.push(Record::Chunk {
            id: ChunkId(10),
            frame: 0,
            key: ContextKey(0x33),
            entry: Entry::VirtualAlloc,
            kind: 0x3000,
            flags: 0,
            address: 0,
            size: 64,
            parent: ChunkId(0),
            chain_len: 1,
            chain: [0x3000, 0, 0, 0, 0, 0],
            protection: 4,
        });
        // A heap and physical pages keep the hash of their chain; a mapping without a frame keeps 0.
        records.push(bare(11, Entry::Heap, 0, &[0x700], (1, 0, 0)));
        records.push(bare(12, Entry::PhysicalPages, 0, &[], (0, 0, 0)));
        records.push(bare(13, Entry::Map, 1, &[], (0, 0, 0)));
        // A resource with a title frame keeps its chain's key.
        records.push(bare(14, Entry::Placed, 1, &[0x800], (1, 0, 0)));
        records.push(description(14, 1, 0, 0));
        assert_eq!(attribute(&mut records), 3);
        let once = records.clone();
        assert_eq!(attribute(&mut records), 0);
        assert_eq!(records, once);
        assert_eq!(key_of_chunk(&records, 9), ContextKey(0xABCD));
        assert_eq!(key_of_chunk(&records, 10), ContextKey(0x33));
        assert_eq!(
            key_of_chunk(&records, 11),
            context::key_of(Entry::Heap, &[0x700])
        );
        assert_eq!(key_of_chunk(&records, 12), ContextKey(0));
        assert_eq!(key_of_chunk(&records, 13), ContextKey(0));
        assert_eq!(
            key_of_chunk(&records, 14),
            context::key_of(Entry::Placed, &[0x800])
        );
        // A resource whose description was dropped is described by zeros.
        let mut alone = vec![bare(1, Entry::Committed, 0, &[], (3, 0, 0))];
        attribute(&mut alone);
        assert_eq!(
            key_of_chunk(&alone, 1),
            described_key(Entry::Committed, ContextKey(0), 0, 0, 0)
        );
    }

    /// One use, seen in a seeded run: allocations (two shapes at one site), and resources the layer makes in
    /// them (three descriptions), each at an address where older resources of the layer's may still lie. What
    /// lies under a new resource is `stale` deep: the recorder names the newest chunk at the address as its
    /// parent. Returns the records and, for every resource, the use it stands for (which allocation, which
    /// description).
    fn run(seed: u64, stale: u64) -> (Vec<Record>, Vec<(u32, (u64, u64))>) {
        let mut rng = Rng(seed | 1);
        let mut records = Vec::new();
        let mut uses = Vec::new();
        let mut id = 0u32;
        let shapes = [(0x2000u32, 0u64, 4u32), (0x3000, 0, 0x404)];
        // (Allocation chunk, the newest chunk at each of its four slots.)
        let mut ranges: Vec<(u64, [u32; 4])> = Vec::new();
        for shape in 0..2u64 {
            id += 1;
            records.push(bare(
                id,
                Entry::VirtualAlloc,
                0,
                &[0x100],
                shapes[shape as usize],
            ));
            ranges.push((shape, [id; 4]));
        }
        for _ in 0..40 {
            let (range, slot) = (rng.below(2) as usize, rng.below(4) as usize);
            // Older resources at the slot, which the title has since reused: they differ between runs.
            for _ in 0..rng.below(stale + 1) {
                id += 1;
                records.push(bare(
                    id,
                    Entry::Placed,
                    ranges[range].1[slot],
                    &[],
                    (3, 0, 0),
                ));
                records.push(description(id, TEXTURE_2D, 90 + rng.below(3) as u16, 0));
                ranges[range].1[slot] = id;
            }
            let what = rng.below(3);
            id += 1;
            records.push(bare(
                id,
                Entry::Placed,
                ranges[range].1[slot],
                &[],
                (3, 0, 0),
            ));
            records.push(description(id, TEXTURE_2D, 70 + what as u16, 0));
            ranges[range].1[slot] = id;
            uses.push((id, (ranges[range].0, what)));
        }
        (records, uses)
    }

    /// Whether, over seeded runs, a use has one key however much stale memory lay under it, and two uses have
    /// two keys.
    fn one_key_a_use(seed: u64, faults: Faults) -> Result<(), String> {
        let mut by_use: BTreeMap<(u64, u64), ContextKey> = BTreeMap::new();
        for stale in [0, 1, 3] {
            let (mut records, uses) = run(seed.wrapping_add(stale), stale);
            attribute_with(&mut records, faults);
            for (id, what) in uses {
                let key = key_of_chunk(&records, id);
                if key.0 == 0 {
                    return Err(format!("seed {seed}: chunk {id} has no key"));
                }
                let known = *by_use.entry(what).or_insert(key);
                if known != key {
                    return Err(format!(
                        "seed {seed}, {stale} stale: use {what:?} has keys {:016x} and {:016x}",
                        known.0, key.0
                    ));
                }
            }
        }
        let distinct: BTreeSet<ContextKey> = by_use.values().copied().collect();
        if distinct.len() != by_use.len() {
            return Err(format!(
                "seed {seed}: {} uses share {} keys",
                by_use.len(),
                distinct.len()
            ));
        }
        Ok(())
    }

    #[test]
    fn a_use_has_one_key_whatever_lies_under_it() {
        for seed in 1..=50 {
            one_key_a_use(seed, Faults::default()).unwrap();
        }
    }

    /// The negative control: a key made from the chunk a resource lies in directly gives one use as many keys
    /// as there are things that lay under it, and the model says so.
    #[test]
    fn a_key_made_from_the_nearest_chunk_fails_the_model() {
        let failed = (1..=50)
            .filter(|&seed| one_key_a_use(seed, Faults { nearest: true }).is_err())
            .count();
        assert!(
            failed >= 45,
            "the broken variant failed only {failed} of 50 seeds"
        );
    }

    /// The recorder's path and the reader's give the same key: [`Keyer::key`] with the fields the recorder has
    /// at creation, and [`attribute`] over the record an older recorder wrote of the same chunk.
    #[test]
    fn the_recorder_and_the_reader_make_the_same_key() {
        let (mut records, _) = run(7, 2);
        let old = records.clone();
        attribute(&mut records);
        let mut keyer = Keyer::default();
        let descriptions = descriptions(&old);
        for record in &old {
            let Record::Chunk {
                id,
                entry,
                kind,
                flags,
                parent,
                chain_len,
                chain,
                protection,
                ..
            } = *record
            else {
                continue;
            };
            let hashed = context::key_of(entry, &chain[..usize::from(chain_len)]);
            let of = match entry {
                Entry::VirtualAlloc => Of::Allocation {
                    kind,
                    flags,
                    protection,
                },
                _ => {
                    let (dimension, format, flags) = descriptions[&id.0];
                    // (The recorder knows the layer made it; the reader sees only that no frame was found.)
                    Of::Resource {
                        dimension,
                        format,
                        flags,
                        ours: true,
                    }
                }
            };
            let key = keyer.key(entry, hashed, parent.0, of);
            keyer.made(id.0, parent.0, key);
            assert_eq!(key, key_of_chunk(&records, id.0));
        }
        // A resource the layer made while a title frame was on the stack is described all the same; one the
        // title made keeps its site's key.
        let site = context::key_of(Entry::Placed, &[0x900]);
        let of = |ours| Of::Resource {
            dimension: TEXTURE_2D,
            format: 71,
            flags: 0,
            ours,
        };
        assert_eq!(keyer.key(Entry::Placed, site, 1, of(false)), site);
        assert_eq!(
            keyer.key(Entry::Placed, site, 1, of(true)),
            described_key(Entry::Placed, keyer.root(1), TEXTURE_2D, 71, 0)
        );
        // A mapping without a frame is keyed by where it maps and what; with one, by its site.
        let source = ContextKey(0x50);
        assert_eq!(
            keyer.key(Entry::Map, ContextKey(0), 1, Of::Mapping { source }),
            mapped_key(Entry::Map, keyer.root(1), source)
        );
        assert_eq!(keyer.key(Entry::Map, site, 1, Of::Mapping { source }), site);
        // Anything else keeps the chain's key.
        assert_eq!(keyer.key(Entry::Heap, site, 0, Of::Other), site);
        assert_eq!(
            keyer.key(Entry::PhysicalPages, ContextKey(0), 0, Of::Other),
            ContextKey(0)
        );
    }

    /// A sample that names the key parts shared counts for each of them; others are left as they are.
    #[test]
    fn samples_of_a_shared_key_count_for_every_part() {
        let mut records = layer_made();
        attribute(&mut records);
        let parts = parts(&records);
        let (read, written) = (key_of_chunk(&records, 2), key_of_chunk(&records, 3));
        let chain = context::key_of(Entry::VirtualAlloc, &[0x100]);
        let sample = |key: ContextKey, site: u32| Record::AccessSample {
            site,
            key,
            loads: 2,
            stores: 0,
        };
        let mut side = vec![
            sample(ContextKey(0), 0x10),
            sample(chain, 0x20),
            sample(ContextKey(0x77), 0x30),
        ];
        assert_eq!(spread_samples(&mut side, &parts), 2);
        let mut expected = vec![sample(read, 0x10), sample(written, 0x10)];
        expected.sort_by_key(|r| match r {
            Record::AccessSample { key, .. } => key.0,
            _ => 0,
        });
        expected.extend([
            sample(key_of_chunk(&records, 1), 0x20),
            sample(ContextKey(0x77), 0x30),
        ]);
        assert_eq!(side, expected);
        // The part the card only read is no longer card-only once a sample says the processor reads the
        // lump: the weaker class, never a stronger one.
        let split = classify(&[&records, &side]);
        assert_eq!(split.class(read), Class::ShaderWritesCpuReads);
    }
}
