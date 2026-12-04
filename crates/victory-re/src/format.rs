//! The record file (`<dir>/re-<stamp>.vre`): a 64-byte header, then framed records, little-endian, append-only.
//! A record's frame is its type `u8`, its version `u8` and its body's length `u16`; a reader skips a type it does
//! not know by that length, so a reader of this version reads later files, and reads a file that was cut short up
//! to its last whole record.
//!
//! Side files (the `perf mem` join's access samples, the thread sampler's rows) are either the same binary format
//! or small CSV/TSV text with a header line naming the columns ([`read_side_text`]).

use std::io::{self, Read, Write};

use crate::{
    Access, BarrierKind, ChunkId, CommandKind, ContextKey, CopyEvent, CopyPlace, EndHow, Entry,
    MapKind, Origin, OwnWorkKind, Phase, QueueEventKind, ReadBackWhy, Record, StorageEvent,
    TextureEvent, ThreadGroup, TouchHow, ViewAs,
};

/// The file's first four bytes.
pub const MAGIC: [u8; 4] = *b"VREC";
/// The format's version this code writes.
pub const FORMAT_VERSION: u16 = 1;
/// The header's length as this code writes it.
pub const HEADER_LEN: usize = 64;
/// Every record of format 1 is written with this version byte.
pub const RECORD_VERSION: u8 = 1;
/// Header flag: the recording build had the `diagnostics` feature.
pub const FLAG_DIAGNOSTICS: u8 = 1;
/// Header flag: the run was under Wine.
pub const FLAG_WINE: u8 = 2;
/// Header console profile: the larger console.
pub const PROFILE_SERIES_X: u8 = 0;
/// Header console profile: the smaller console.
pub const PROFILE_SERIES_S: u8 = 1;

/// A record file's header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// The format's version.
    pub version: u16,
    /// The first 16 bytes of the BLAKE3 hash of the title's executable (zeros: not recorded).
    pub build: [u8; 16],
    pub image_base: u64,
    pub image_size: u32,
    /// [`PROFILE_SERIES_X`] or [`PROFILE_SERIES_S`].
    pub profile: u8,
    /// [`FLAG_DIAGNOSTICS`], [`FLAG_WINE`].
    pub flags: u8,
    /// When the run began, Unix microseconds.
    pub start_us: u64,
}

impl Header {
    /// The header's bytes.
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0..4].copy_from_slice(&MAGIC);
        out[4..6].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        out[6..8].copy_from_slice(&(HEADER_LEN as u16).to_le_bytes());
        out[8..24].copy_from_slice(&self.build);
        out[24..32].copy_from_slice(&self.image_base.to_le_bytes());
        out[32..36].copy_from_slice(&self.image_size.to_le_bytes());
        out[36] = self.profile;
        out[37] = self.flags;
        out[38..46].copy_from_slice(&self.start_us.to_le_bytes());
        out
    }

    /// The header at the start of `bytes` and its length in the file, or why it is not one.
    pub fn decode(bytes: &[u8]) -> Result<(Header, usize), ReadError> {
        if bytes.len() < 8 || bytes[0..4] != MAGIC {
            return Err(ReadError::NotARecordFile);
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        let len = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        if len < 46 || bytes.len() < len {
            return Err(ReadError::ShortHeader);
        }
        let mut build = [0u8; 16];
        build.copy_from_slice(&bytes[8..24]);
        let header = Header {
            version,
            build,
            image_base: u64::from_le_bytes(bytes[24..32].try_into().expect("8 bytes")),
            image_size: u32::from_le_bytes(bytes[32..36].try_into().expect("4 bytes")),
            profile: bytes[36],
            flags: bytes[37],
            start_us: u64::from_le_bytes(bytes[38..46].try_into().expect("8 bytes")),
        };
        Ok((header, len))
    }

    /// The build hash as 32 hex characters.
    pub fn build_hex(&self) -> String {
        hex(&self.build)
    }
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Why a file could not be read as records.
#[derive(Debug)]
pub enum ReadError {
    Io(io::Error),
    /// It does not begin with the magic.
    NotARecordFile,
    /// It ends inside its header.
    ShortHeader,
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(e) => write!(f, "{e}"),
            ReadError::NotARecordFile => f.write_str("not a record file (no VREC magic)"),
            ReadError::ShortHeader => f.write_str("the file ends inside its header"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        ReadError::Io(e)
    }
}

struct Enc<'a>(&'a mut Vec<u8>);

impl Enc<'_> {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
}

struct Dec<'a>(&'a [u8]);

impl Dec<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn chunk(&mut self) -> Option<ChunkId> {
        self.u32().map(ChunkId)
    }
    fn key(&mut self) -> Option<ContextKey> {
        self.u64().map(ContextKey)
    }
}

/// The enums' numbers on disk, back to the enums.
macro_rules! raw {
    ($($ty:ident: $int:ty { $($name:ident),+ })+) => {$(
        impl $ty {
            /// The value with this number on disk, if there is one.
            pub fn from_raw(raw: $int) -> Option<Self> {
                $(if raw == $ty::$name as $int { return Some($ty::$name); })+
                None
            }
        }
    )+};
}

raw! {
    Entry: u16 { VirtualAlloc, PhysicalPages, Map, ScatterMap, Alias, PageMappingCopy, Heap, Committed, Placed,
        StorageDestination, Reader }
    Phase: u8 { Load, Play, Cutscene }
    EndHow: u8 { Freed, RemappedAway, Released }
    MapKind: u8 { Map, Scatter, Alias, PageMappingCopy }
    ViewAs: u8 { Srv, Uav, Cbv, Vertex, Index, IndirectArguments, RawAddress }
    CopyEvent: u8 { Made, Dropped }
    CopyPlace: u8 { CpuSide, CardCopy, BarWindow, Staging, HostTexture, PoolPiece, TargetOwnMemory,
        TargetSharedPages, Twin, UploadScratch, ReadBackBuffer, Snapshot }
    StorageEvent: u8 { Submitted, Finished }
    TextureEvent: u8 { Due, Detiled, Uploaded, Shown }
    ReadBackWhy: u8 { Relay, TextureBack, Sync, LinkBack }
    CommandKind: u8 { Draw, IndirectDraw, Dispatch, IndirectDispatch, Copy, Clear, Resolve }
    Origin: u8 { Title, Ours }
    TouchHow: u8 { Read, Write, ReadWrite }
    BarrierKind: u8 { Transition, Uav, Aliasing, FullWait }
    QueueEventKind: u8 { Signal, Wait, Present }
    OwnWorkKind: u8 { ClampPass, SendList, Compare, PreludeUpload, AliasCopy, PlaneOrTwinCopy, StandIn,
        FullWaitAdded, TransitionAdded }
    ThreadGroup: u8 { TitleMainWorkers, TitleOther, List, Submit, Wide, RelayAndLand, HeapSyncAndRecords,
        StorageWorkers, Pipelines, OtherOurs }
}

/// Appends `record`'s frame and body to `out`.
pub fn encode(record: &Record, out: &mut Vec<u8>) {
    out.push(record.type_id());
    out.push(RECORD_VERSION);
    let at = out.len();
    out.extend_from_slice(&[0, 0]);
    let mut e = Enc(out);
    match *record {
        Record::Frame {
            frame,
            time_us,
            draws,
            submissions,
            phase,
            dropped,
        } => {
            e.u32(frame)
                .u64(time_us)
                .u32(draws)
                .u16(submissions)
                .u8(phase as u8)
                .u32(dropped);
        }
        Record::Chunk {
            id,
            frame,
            key,
            entry,
            kind,
            flags,
            address,
            size,
            parent,
            chain_len,
            chain,
            protection,
        } => {
            e.u32(id.0)
                .u32(frame)
                .u64(key.0)
                .u16(entry as u16)
                .u32(kind)
                .u64(flags)
                .u64(address)
                .u64(size);
            e.u32(parent.0).u8(chain_len);
            for offset in chain {
                e.u32(offset);
            }
            e.u32(protection);
        }
        Record::ChunkEnd { id, frame, how } => {
            e.u32(id.0).u32(frame).u8(how as u8);
        }
        Record::Map {
            chunk,
            frame,
            kind,
            address,
            length,
            source,
            count,
        } => {
            e.u32(chunk.0)
                .u32(frame)
                .u8(kind as u8)
                .u64(address)
                .u64(length)
                .u32(source.0)
                .u32(count);
        }
        Record::ResourceDesc {
            chunk,
            dimension,
            format,
            flags,
            width,
            height,
            depth,
            levels,
            heap_type,
            initial_state,
        } => {
            e.u32(chunk.0)
                .u8(dimension)
                .u16(format)
                .u32(flags)
                .u32(width)
                .u32(height)
                .u16(depth);
            e.u8(levels).u8(heap_type).u32(initial_state);
        }
        Record::View { chunk, frame, view } => {
            e.u32(chunk.0).u32(frame).u8(view as u8);
        }
        Record::HostCopy {
            chunk,
            frame,
            event,
            place,
            bytes,
            title_format,
            host_format,
            title_bytes,
        } => {
            e.u32(chunk.0)
                .u32(frame)
                .u8(event as u8)
                .u8(place as u8)
                .u64(bytes)
                .u16(title_format);
            e.u16(host_format).u64(title_bytes);
        }
        Record::Access(a) => {
            e.u32(a.chunk.0)
                .u32(a.frame)
                .u32(a.cpu_written_pages)
                .u32(a.cpu_written_bytes);
            e.u64(a.gpu_read_asked_bytes)
                .u32(a.gpu_read_copied_bytes)
                .u32(a.sent_bytes);
            e.u64(a.shader_write_declared_bytes)
                .u32(a.fetched_bytes)
                .u32(a.landed_bytes);
            e.u32(a.storage_written_bytes)
                .u16(a.askings)
                .u16(a.guard_blocks);
            e.u32(a.asking_ns)
                .u32(a.guarding_ns)
                .u32(a.refresh_copy_ns)
                .u32(a.send_ns);
            e.u32(a.snapshot_compare_ns).u32(a.fetch_land_ns);
        }
        Record::ReadFault {
            chunk,
            frame,
            time_us,
            site,
            reader,
            offset,
            write,
        } => {
            e.u32(chunk.0)
                .u32(frame)
                .u64(time_us)
                .u32(site)
                .u64(reader.0)
                .u32(offset)
                .u8(u8::from(write));
        }
        Record::AccessSample {
            site,
            key,
            loads,
            stores,
        } => {
            e.u32(site).u64(key.0).u32(loads).u32(stores);
        }
        Record::Storage {
            request,
            frame,
            time_us,
            event,
            chunk,
            offset,
            bytes,
            packed_bytes,
            codec,
        } => {
            e.u32(request)
                .u32(frame)
                .u64(time_us)
                .u8(event as u8)
                .u32(chunk.0)
                .u64(offset)
                .u32(bytes);
            e.u32(packed_bytes).u8(codec);
        }
        Record::Texture {
            chunk,
            frame,
            time_us,
            event,
            bytes,
        } => {
            e.u32(chunk.0)
                .u32(frame)
                .u64(time_us)
                .u8(event as u8)
                .u32(bytes);
        }
        Record::ReadBack {
            chunk,
            frame,
            time_us,
            bytes,
            pieces,
            why,
        } => {
            e.u32(chunk.0)
                .u32(frame)
                .u64(time_us)
                .u32(bytes)
                .u16(pieces)
                .u8(why as u8);
        }
        Record::ReadUnconfirmed {
            chunk,
            key,
            frame,
            why,
        } => {
            e.u32(chunk.0).u64(key.0).u32(frame).u8(why);
        }
        Record::StandIn {
            frame,
            time_us,
            cause,
            shown_ms,
        } => {
            e.u32(frame).u64(time_us).u8(cause).u32(shown_ms);
        }
        Record::Pass {
            frame,
            index,
            queue,
            name,
            first_command,
            commands,
            targets,
        } => {
            e.u32(frame)
                .u16(index)
                .u8(queue)
                .u64(name)
                .u32(first_command)
                .u16(commands)
                .u64(targets);
        }
        Record::Command {
            frame,
            index,
            list,
            kind,
            program,
            origin,
        } => {
            e.u32(frame)
                .u32(index)
                .u16(list)
                .u8(kind as u8)
                .u64(program)
                .u8(origin as u8);
        }
        Record::Touch {
            command,
            resource,
            subresource,
            how,
            first,
            length,
        } => {
            e.u32(command)
                .u32(resource)
                .u16(subresource)
                .u8(how as u8)
                .u32(first)
                .u32(length);
        }
        Record::Barrier {
            frame,
            before_command,
            list,
            origin,
            kind,
            resource,
            subresource,
            from,
            to,
        } => {
            e.u32(frame)
                .u32(before_command)
                .u16(list)
                .u8(origin as u8)
                .u8(kind as u8)
                .u32(resource);
            e.u16(subresource).u32(from).u32(to);
        }
        Record::IndirectArgs {
            command,
            resource,
            first,
            length,
            producer,
            producer_program,
            producer_hosted,
            clamp_changed,
        } => {
            e.u32(command)
                .u32(resource)
                .u32(first)
                .u32(length)
                .u32(producer)
                .u64(producer_program);
            e.u8(u8::from(producer_hosted)).u32(clamp_changed);
        }
        Record::QueueEvent {
            frame,
            queue,
            kind,
            value,
        } => {
            e.u32(frame).u8(queue).u8(kind as u8).u64(value);
        }
        Record::CommandTime {
            frame,
            command,
            nanos,
        } => {
            e.u32(frame).u32(command).u32(nanos);
        }
        Record::OwnWork {
            frame,
            kind,
            count,
            bytes,
            nanos,
        } => {
            e.u32(frame).u8(kind as u8).u16(count).u32(bytes).u32(nanos);
        }
        Record::Thread {
            first_frame,
            last_frame,
            group,
            cpu_ns,
            wait_ns,
        } => {
            e.u32(first_frame)
                .u32(last_frame)
                .u8(group as u8)
                .u64(cpu_ns)
                .u64(wait_ns);
        }
        Record::Contradiction {
            chunk,
            key,
            class,
            rule,
            frame,
            detail,
        } => {
            e.u32(chunk.0)
                .u64(key.0)
                .u8(class)
                .u8(rule)
                .u32(frame)
                .u32(detail);
        }
    }
    let len = u16::try_from(out.len() - at - 2).expect("a record's body is under 64 KiB");
    out[at..at + 2].copy_from_slice(&len.to_le_bytes());
}

/// The record of type `ty` in `body`, or `None` where the type is not known, the body is too short for it, or a
/// field holds a value this version does not know. A body longer than this version's is read by its known fields.
pub fn decode(ty: u8, body: &[u8]) -> Option<Record> {
    let mut d = Dec(body);
    Some(match ty {
        1 => Record::Frame {
            frame: d.u32()?,
            time_us: d.u64()?,
            draws: d.u32()?,
            submissions: d.u16()?,
            phase: Phase::from_raw(d.u8()?)?,
            dropped: d.u32()?,
        },
        2 => Record::Chunk {
            id: d.chunk()?,
            frame: d.u32()?,
            key: d.key()?,
            entry: Entry::from_raw(d.u16()?)?,
            kind: d.u32()?,
            flags: d.u64()?,
            address: d.u64()?,
            size: d.u64()?,
            parent: d.chunk()?,
            chain_len: d.u8()?,
            chain: {
                let mut chain = [0u32; 6];
                for offset in &mut chain {
                    *offset = d.u32()?;
                }
                chain
            },
            protection: d.u32()?,
        },
        3 => Record::ChunkEnd {
            id: d.chunk()?,
            frame: d.u32()?,
            how: EndHow::from_raw(d.u8()?)?,
        },
        4 => Record::Map {
            chunk: d.chunk()?,
            frame: d.u32()?,
            kind: MapKind::from_raw(d.u8()?)?,
            address: d.u64()?,
            length: d.u64()?,
            source: d.chunk()?,
            count: d.u32()?,
        },
        5 => Record::ResourceDesc {
            chunk: d.chunk()?,
            dimension: d.u8()?,
            format: d.u16()?,
            flags: d.u32()?,
            width: d.u32()?,
            height: d.u32()?,
            depth: d.u16()?,
            levels: d.u8()?,
            heap_type: d.u8()?,
            initial_state: d.u32()?,
        },
        6 => Record::View {
            chunk: d.chunk()?,
            frame: d.u32()?,
            view: ViewAs::from_raw(d.u8()?)?,
        },
        7 => Record::HostCopy {
            chunk: d.chunk()?,
            frame: d.u32()?,
            event: CopyEvent::from_raw(d.u8()?)?,
            place: CopyPlace::from_raw(d.u8()?)?,
            bytes: d.u64()?,
            title_format: d.u16()?,
            host_format: d.u16()?,
            title_bytes: d.u64()?,
        },
        10 => Record::Access(Access {
            chunk: d.chunk()?,
            frame: d.u32()?,
            cpu_written_pages: d.u32()?,
            cpu_written_bytes: d.u32()?,
            gpu_read_asked_bytes: d.u64()?,
            gpu_read_copied_bytes: d.u32()?,
            sent_bytes: d.u32()?,
            shader_write_declared_bytes: d.u64()?,
            fetched_bytes: d.u32()?,
            landed_bytes: d.u32()?,
            storage_written_bytes: d.u32()?,
            askings: d.u16()?,
            guard_blocks: d.u16()?,
            asking_ns: d.u32()?,
            guarding_ns: d.u32()?,
            refresh_copy_ns: d.u32()?,
            send_ns: d.u32()?,
            snapshot_compare_ns: d.u32()?,
            fetch_land_ns: d.u32()?,
        }),
        11 => Record::ReadFault {
            chunk: d.chunk()?,
            frame: d.u32()?,
            time_us: d.u64()?,
            site: d.u32()?,
            reader: d.key()?,
            offset: d.u32()?,
            write: d.u8()? != 0,
        },
        12 => Record::AccessSample {
            site: d.u32()?,
            key: d.key()?,
            loads: d.u32()?,
            stores: d.u32()?,
        },
        13 => Record::Storage {
            request: d.u32()?,
            frame: d.u32()?,
            time_us: d.u64()?,
            event: StorageEvent::from_raw(d.u8()?)?,
            chunk: d.chunk()?,
            offset: d.u64()?,
            bytes: d.u32()?,
            packed_bytes: d.u32()?,
            codec: d.u8()?,
        },
        14 => Record::Texture {
            chunk: d.chunk()?,
            frame: d.u32()?,
            time_us: d.u64()?,
            event: TextureEvent::from_raw(d.u8()?)?,
            bytes: d.u32()?,
        },
        15 => Record::ReadBack {
            chunk: d.chunk()?,
            frame: d.u32()?,
            time_us: d.u64()?,
            bytes: d.u32()?,
            pieces: d.u16()?,
            why: ReadBackWhy::from_raw(d.u8()?)?,
        },
        16 => Record::ReadUnconfirmed {
            chunk: d.chunk()?,
            key: d.key()?,
            frame: d.u32()?,
            why: d.u8()?,
        },
        17 => Record::StandIn {
            frame: d.u32()?,
            time_us: d.u64()?,
            cause: d.u8()?,
            shown_ms: d.u32()?,
        },
        20 => Record::Pass {
            frame: d.u32()?,
            index: d.u16()?,
            queue: d.u8()?,
            name: d.u64()?,
            first_command: d.u32()?,
            commands: d.u16()?,
            targets: d.u64()?,
        },
        21 => Record::Command {
            frame: d.u32()?,
            index: d.u32()?,
            list: d.u16()?,
            kind: CommandKind::from_raw(d.u8()?)?,
            program: d.u64()?,
            origin: Origin::from_raw(d.u8()?)?,
        },
        22 => Record::Touch {
            command: d.u32()?,
            resource: d.u32()?,
            subresource: d.u16()?,
            how: TouchHow::from_raw(d.u8()?)?,
            first: d.u32()?,
            length: d.u32()?,
        },
        23 => Record::Barrier {
            frame: d.u32()?,
            before_command: d.u32()?,
            list: d.u16()?,
            origin: Origin::from_raw(d.u8()?)?,
            kind: BarrierKind::from_raw(d.u8()?)?,
            resource: d.u32()?,
            subresource: d.u16()?,
            from: d.u32()?,
            to: d.u32()?,
        },
        24 => Record::IndirectArgs {
            command: d.u32()?,
            resource: d.u32()?,
            first: d.u32()?,
            length: d.u32()?,
            producer: d.u32()?,
            producer_program: d.u64()?,
            producer_hosted: d.u8()? != 0,
            clamp_changed: d.u32()?,
        },
        25 => Record::QueueEvent {
            frame: d.u32()?,
            queue: d.u8()?,
            kind: QueueEventKind::from_raw(d.u8()?)?,
            value: d.u64()?,
        },
        26 => Record::CommandTime {
            frame: d.u32()?,
            command: d.u32()?,
            nanos: d.u32()?,
        },
        27 => Record::OwnWork {
            frame: d.u32()?,
            kind: OwnWorkKind::from_raw(d.u8()?)?,
            count: d.u16()?,
            bytes: d.u32()?,
            nanos: d.u32()?,
        },
        28 => Record::Thread {
            first_frame: d.u32()?,
            last_frame: d.u32()?,
            group: ThreadGroup::from_raw(d.u8()?)?,
            cpu_ns: d.u64()?,
            wait_ns: d.u64()?,
        },
        30 => Record::Contradiction {
            chunk: d.chunk()?,
            key: d.key()?,
            class: d.u8()?,
            rule: d.u8()?,
            frame: d.u32()?,
            detail: d.u32()?,
        },
        _ => return None,
    })
}

/// A record file read whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    pub header: Header,
    pub records: Vec<Record>,
    /// Records skipped by length: a type or a field's value this version does not know.
    pub skipped: u64,
    /// Bytes after the last whole record (a file cut short while it was written).
    pub truncated: u64,
}

impl File {
    /// How many records each type has, by type number, in rising order.
    pub fn counts(&self) -> Vec<(u8, u64)> {
        let mut counts = std::collections::BTreeMap::new();
        for record in &self.records {
            *counts.entry(record.type_id()).or_insert(0u64) += 1;
        }
        counts.into_iter().collect()
    }

    /// The records the Frame records say were dropped by a full queue.
    pub fn dropped(&self) -> u64 {
        self.records
            .iter()
            .map(|r| match r {
                Record::Frame { dropped, .. } => u64::from(*dropped),
                _ => 0,
            })
            .sum()
    }
}

/// Reads a record file's bytes: every whole record up to the end or to where the file was cut short.
pub fn read_bytes(bytes: &[u8]) -> Result<File, ReadError> {
    let (header, at) = Header::decode(bytes)?;
    let mut file = File {
        header,
        ..File::default()
    };
    let mut rest = &bytes[at..];
    while let Some((&[ty, _version, lo, hi], after)) = rest.split_first_chunk::<4>() {
        let len = usize::from(u16::from_le_bytes([lo, hi]));
        let Some(body) = after.get(..len) else { break };
        match decode(ty, body) {
            Some(record) => file.records.push(record),
            None => file.skipped += 1,
        }
        rest = &after[len..];
    }
    file.truncated = rest.len() as u64;
    Ok(file)
}

/// Reads the record file at `path`.
pub fn read(path: &std::path::Path) -> Result<File, ReadError> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.read_to_end(&mut bytes)?;
    read_bytes(&bytes)
}

/// Writes a whole record file: the header, then `records`. For side files and tests; a run's own file is written
/// by the writer thread.
pub fn write(out: &mut dyn Write, header: &Header, records: &[Record]) -> io::Result<()> {
    out.write_all(&header.encode())?;
    let mut buffer = Vec::with_capacity(records.len() * 32);
    for record in records {
        encode(record, &mut buffer);
    }
    out.write_all(&buffer)
}

/// A text side file's records, and the lines that could not be read (counted, not fatal).
///
/// The first line names the columns, separated by commas or tabs; lines starting with `#` are skipped.
/// - Access samples (type 12): `site`, `key`, `loads`, `stores`. `key` is hex (16 characters, as in the placement
///   table); the others are decimal, or hex with a `0x` prefix.
/// - Thread rows (type 28): `first_frame`, `last_frame`, `group` (its number, 0 to 9), `cpu_ns`, `wait_ns`.
pub fn read_side_text(text: &str) -> (Vec<Record>, u64) {
    let mut lines = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let Some(head) = lines.next() else {
        return (Vec::new(), 0);
    };
    let split = |line: &str| -> Vec<String> {
        line.split([',', '\t'])
            .map(|f| f.trim().to_ascii_lowercase())
            .collect()
    };
    let names = split(head);
    let column = |name: &str| names.iter().position(|n| n == name);
    let number = |field: &str| -> Option<u64> {
        match field.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => field.parse().ok(),
        }
    };
    let sample = (
        column("site"),
        column("key"),
        column("loads"),
        column("stores"),
    );
    let thread = (
        column("first_frame"),
        column("last_frame"),
        column("group"),
        column("cpu_ns"),
        column("wait_ns"),
    );
    let (mut records, mut bad) = (Vec::new(), 0u64);
    for line in lines {
        let fields = split(line);
        let at = |i: usize| fields.get(i).map(String::as_str);
        let record = if let (Some(site), Some(key), Some(loads), Some(stores)) = sample {
            (|| {
                Some(Record::AccessSample {
                    site: u32::try_from(number(at(site)?)?).ok()?,
                    key: ContextKey(
                        u64::from_str_radix(at(key)?.trim_start_matches("0x"), 16).ok()?,
                    ),
                    loads: u32::try_from(number(at(loads)?)?).ok()?,
                    stores: u32::try_from(number(at(stores)?)?).ok()?,
                })
            })()
        } else if let (Some(first), Some(last), Some(group), Some(cpu), Some(wait)) = thread {
            (|| {
                Some(Record::Thread {
                    first_frame: u32::try_from(number(at(first)?)?).ok()?,
                    last_frame: u32::try_from(number(at(last)?)?).ok()?,
                    group: ThreadGroup::from_raw(u8::try_from(number(at(group)?)?).ok()?)?,
                    cpu_ns: number(at(cpu)?)?,
                    wait_ns: number(at(wait)?)?,
                })
            })()
        } else {
            None
        };
        match record {
            Some(record) => records.push(record),
            None => bad += 1,
        }
    }
    (records, bad)
}

/// One of every record type, with every field a value of its own: what the round-trip tests and the other
/// components' tests feed the format.
pub fn one_of_each() -> Vec<Record> {
    let (c, k) = (ChunkId(0x0102_0304), ContextKey(0x1122_3344_5566_7788));
    vec![
        Record::Frame {
            frame: 7,
            time_us: 1_234_567_890_123,
            draws: 4321,
            submissions: 17,
            phase: Phase::Cutscene,
            dropped: 9,
        },
        Record::Chunk {
            id: c,
            frame: 8,
            key: k,
            entry: Entry::Placed,
            kind: 0xA1B2_C3D4,
            flags: 0xF1F2_F3F4_F5F6_F7F8,
            address: 0x0000_7FFF_1234_5000,
            size: 0x1_2345_6789,
            parent: ChunkId(3),
            chain_len: 6,
            chain: [0x10, 0x2000, 0x30_0000, 0x4000_0000, 5, 6],
            protection: 0x0000_0404,
        },
        Record::ChunkEnd {
            id: c,
            frame: 9,
            how: EndHow::Released,
        },
        Record::Map {
            chunk: c,
            frame: 10,
            kind: MapKind::PageMappingCopy,
            address: 0x7000_0000_1000,
            length: 0x20_0000,
            source: ChunkId(77),
            count: 12,
        },
        Record::ResourceDesc {
            chunk: c,
            dimension: 3,
            format: 0x1234,
            flags: 0x8000_0001,
            width: 3840,
            height: 2160,
            depth: 6,
            levels: 12,
            heap_type: 2,
            initial_state: 0x40,
        },
        Record::View {
            chunk: c,
            frame: 11,
            view: ViewAs::IndirectArguments,
        },
        Record::HostCopy {
            chunk: c,
            frame: 12,
            event: CopyEvent::Dropped,
            place: CopyPlace::Snapshot,
            bytes: 0x1_0000_0001,
            title_format: 67,
            host_format: 10,
            title_bytes: 0x8000_0000,
        },
        Record::Access(Access {
            chunk: c,
            frame: 13,
            cpu_written_pages: 1,
            cpu_written_bytes: 2,
            gpu_read_asked_bytes: 0x1_0000_0003,
            gpu_read_copied_bytes: 4,
            sent_bytes: 5,
            shader_write_declared_bytes: 0x2_0000_0006,
            fetched_bytes: 7,
            landed_bytes: 8,
            storage_written_bytes: 9,
            askings: 10,
            guard_blocks: 11,
            asking_ns: 12,
            guarding_ns: 13,
            refresh_copy_ns: 14,
            send_ns: 15,
            snapshot_compare_ns: 16,
            fetch_land_ns: 17,
        }),
        Record::ReadFault {
            chunk: c,
            frame: 14,
            time_us: 99_000_001,
            site: 0x00AB_CDEF,
            reader: ContextKey(0x99),
            offset: 0x1234,
            write: true,
        },
        Record::AccessSample {
            site: 0x0012_3456,
            key: k,
            loads: 1000,
            stores: 2000,
        },
        Record::Storage {
            request: 5,
            frame: 15,
            time_us: 99_000_002,
            event: StorageEvent::Finished,
            chunk: c,
            offset: 0x1_0000_0000,
            bytes: 65536,
            packed_bytes: 30000,
            codec: 2,
        },
        Record::Texture {
            chunk: c,
            frame: 16,
            time_us: 99_000_003,
            event: TextureEvent::Shown,
            bytes: 4_194_304,
        },
        Record::ReadBack {
            chunk: c,
            frame: 17,
            time_us: 99_000_004,
            bytes: 4096,
            pieces: 3,
            why: ReadBackWhy::Sync,
        },
        Record::ReadUnconfirmed {
            chunk: c,
            key: k,
            frame: 17,
            why: 1,
        },
        Record::StandIn {
            frame: 17,
            time_us: 99_000_005,
            cause: 7,
            shown_ms: 2_500,
        },
        Record::Pass {
            frame: 18,
            index: 4,
            queue: 1,
            name: 0xAAAA_BBBB_CCCC_DDDD,
            first_command: 100,
            commands: 250,
            targets: 0x1111_2222_3333_4444,
        },
        Record::Command {
            frame: 18,
            index: 101,
            list: 6,
            kind: CommandKind::IndirectDispatch,
            program: 0xDEAD_BEEF_0BAD_F00D,
            origin: Origin::Ours,
        },
        Record::Touch {
            command: 101,
            resource: 0x8000_0005,
            subresource: 3,
            how: TouchHow::ReadWrite,
            first: 64,
            length: 128,
        },
        Record::Barrier {
            frame: 18,
            before_command: 101,
            list: 6,
            origin: Origin::Ours,
            kind: BarrierKind::FullWait,
            resource: 0x8000_0005,
            subresource: 0xFFFF,
            from: 0x4,
            to: 0x80,
        },
        Record::IndirectArgs {
            command: 101,
            resource: 44,
            first: 16,
            length: 20,
            producer: u32::MAX,
            producer_program: 0x0123_4567_89AB_CDEF,
            producer_hosted: true,
            clamp_changed: u32::MAX,
        },
        Record::QueueEvent {
            frame: 18,
            queue: 2,
            kind: QueueEventKind::Present,
            value: 0x1_0000_0000,
        },
        Record::CommandTime {
            frame: 18,
            command: 101,
            nanos: 250_000,
        },
        Record::OwnWork {
            frame: 18,
            kind: OwnWorkKind::TransitionAdded,
            count: 40,
            bytes: 8192,
            nanos: u32::MAX,
        },
        Record::Thread {
            first_frame: 100,
            last_frame: 400,
            group: ThreadGroup::OtherOurs,
            cpu_ns: 5_000_000_000,
            wait_ns: 6_000_000_001,
        },
        Record::Contradiction {
            chunk: c,
            key: k,
            class: 2,
            rule: 3,
            frame: 19,
            detail: 0x55,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            version: FORMAT_VERSION,
            build: *b"0123456789abcdef",
            image_base: 0x1_4000_0000,
            image_size: 0x0700_0000,
            profile: PROFILE_SERIES_S,
            flags: FLAG_DIAGNOSTICS | FLAG_WINE,
            start_us: 1_800_000_000_000_000,
        }
    }

    /// Every record type comes back as it was written, each field in its place (the set gives every field a
    /// value of its own), and the set holds one of each type of §2.2.
    #[test]
    fn every_record_type_round_trips() {
        let records = one_of_each();
        let types: Vec<u8> = records.iter().map(Record::type_id).collect();
        assert_eq!(
            types,
            [
                1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 16, 17, 20, 21, 22, 23, 24, 25, 26, 27, 28,
                30
            ]
        );
        let mut bytes = Vec::new();
        write(&mut bytes, &header(), &records).unwrap();
        let file = read_bytes(&bytes).unwrap();
        assert_eq!(file.header, header());
        assert_eq!(file.records, records);
        assert_eq!((file.skipped, file.truncated), (0, 0));
        assert_eq!(file.dropped(), 9);
    }

    /// The bodies are the spec's fields, in order and little-endian: two records checked byte for byte.
    #[test]
    fn the_bytes_are_the_specs() {
        let mut out = Vec::new();
        encode(
            &Record::ChunkEnd {
                id: ChunkId(0x0A0B_0C0D),
                frame: 0x0102_0304,
                how: EndHow::Released,
            },
            &mut out,
        );
        assert_eq!(out, [3, 1, 9, 0, 0x0D, 0x0C, 0x0B, 0x0A, 4, 3, 2, 1, 2]);
        out.clear();
        encode(
            &Record::Frame {
                frame: 1,
                time_us: 2,
                draws: 3,
                submissions: 4,
                phase: Phase::Play,
                dropped: 5,
            },
            &mut out,
        );
        assert_eq!(
            out,
            [
                1, 1, 23, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 4, 0, 1, 5, 0, 0, 0
            ]
        );
        let h = header().encode();
        assert_eq!(&h[0..8], b"VREC\x01\x00\x40\x00");
        assert_eq!((h[36], h[37], &h[46..]), (1, 3, &[0u8; 18][..]));
    }

    /// A type this version does not know is skipped by its length, and so is a known type with a field value
    /// from a later version; the records around them are read. A later version's longer body and longer header
    /// are read by their known fields.
    #[test]
    fn an_unknown_type_is_skipped_by_length() {
        let records = one_of_each();
        let mut later = header().encode().to_vec();
        later[6] = 72;
        later.extend_from_slice(&[0xEE; 8]);
        encode(&records[0], &mut later);
        later.extend_from_slice(&[200, 1, 5, 0, 1, 2, 3, 4, 5]);
        encode(&records[2], &mut later);
        // A chunk end with a `how` this version has no name for.
        later.extend_from_slice(&[3, 2, 9, 0, 1, 0, 0, 0, 2, 0, 0, 0, 99]);
        // A view with two bytes more than version 1 writes.
        later.extend_from_slice(&[
            6,
            2,
            11,
            0,
            4,
            3,
            2,
            1,
            11,
            0,
            0,
            0,
            ViewAs::Cbv as u8,
            0xAA,
            0xBB,
        ]);
        encode(&records[4], &mut later);
        let file = read_bytes(&later).unwrap();
        assert_eq!(
            file.records,
            [
                records[0],
                records[2],
                Record::View {
                    chunk: ChunkId(0x0102_0304),
                    frame: 11,
                    view: ViewAs::Cbv
                },
                records[4]
            ]
        );
        assert_eq!((file.skipped, file.truncated), (2, 0));
    }

    /// The link-back count is a ReadBack with a new `why` (3), nothing else: a file written before it (its
    /// read-backs are relay, texture back or sync, here as the bytes such a file holds) reads as it did, and a
    /// file with the new records reads them. (A reader from before skips them by length, as it skips any
    /// field value it has no name for: `an_unknown_type_is_skipped_by_length`.) No version changes.
    #[test]
    fn a_file_from_before_the_link_back_count_reads_as_it_did() {
        // Type 15, record version 1, a body of 23 bytes: chunk, frame, time, bytes, pieces, why.
        let read_back = |why: u8| {
            let mut bytes = vec![15, 1, 23, 0];
            bytes.extend_from_slice(&7u32.to_le_bytes());
            bytes.extend_from_slice(&17u32.to_le_bytes());
            bytes.extend_from_slice(&99_000_004u64.to_le_bytes());
            bytes.extend_from_slice(&4096u32.to_le_bytes());
            bytes.extend_from_slice(&3u16.to_le_bytes());
            bytes.push(why);
            bytes
        };
        let as_record = |why| Record::ReadBack {
            chunk: ChunkId(7),
            frame: 17,
            time_us: 99_000_004,
            bytes: 4096,
            pieces: 3,
            why,
        };
        let mut before = header().encode().to_vec();
        for why in 0..3 {
            before.extend(read_back(why));
        }
        let file = read_bytes(&before).unwrap();
        assert_eq!(
            file.records,
            [ReadBackWhy::Relay, ReadBackWhy::TextureBack, ReadBackWhy::Sync].map(as_record)
        );
        assert_eq!((file.header.version, file.skipped, file.truncated), (1, 0, 0));
        // The new record: the same layout, why 3; written and read back as itself.
        let mut after = before.clone();
        after.extend(read_back(3));
        let file = read_bytes(&after).unwrap();
        assert_eq!(file.records.len(), 4);
        assert_eq!(file.records[3], as_record(ReadBackWhy::LinkBack));
        assert_eq!((file.skipped, file.truncated), (0, 0));
        let mut encoded = Vec::new();
        encode(&as_record(ReadBackWhy::LinkBack), &mut encoded);
        assert_eq!(encoded, read_back(3));
        assert_eq!((FORMAT_VERSION, RECORD_VERSION), (1, 1));
    }

    /// The stand-in record is a new type (17) and nothing else: its bytes are a header of type, record version
    /// and length and a body of 17 bytes, written and read back as itself, with a cause this version has no
    /// name for read as its number. A reader from before has no type 17 and skips it by that length, as this
    /// one skips the same bytes under a type it does not know, reading the records around them. No version
    /// changes.
    #[test]
    fn a_stand_in_record_is_a_new_type_a_reader_from_before_skips() {
        let stand_in = |kind: u8, cause: u8| {
            let mut bytes = vec![kind, 1, 17, 0];
            bytes.extend_from_slice(&21u32.to_le_bytes());
            bytes.extend_from_slice(&99_000_006u64.to_le_bytes());
            bytes.push(cause);
            bytes.extend_from_slice(&4_250u32.to_le_bytes());
            bytes
        };
        let as_record = |cause: u8| Record::StandIn {
            frame: 21,
            time_us: 99_000_006,
            cause,
            shown_ms: 4_250,
        };
        let records = one_of_each();
        for cause in [1, 14, 99] {
            let mut encoded = Vec::new();
            encode(&as_record(cause), &mut encoded);
            assert_eq!(encoded, stand_in(17, cause));
            let mut file = header().encode().to_vec();
            encode(&records[0], &mut file);
            file.extend(stand_in(17, cause));
            encode(&records[2], &mut file);
            let read = read_bytes(&file).unwrap();
            assert_eq!(read.records, [records[0], as_record(cause), records[2]]);
            assert_eq!((read.skipped, read.truncated), (0, 0));
        }
        // As a reader from before sees it: a type with no name.
        let mut file = header().encode().to_vec();
        encode(&records[0], &mut file);
        file.extend(stand_in(200, 7));
        encode(&records[2], &mut file);
        let read = read_bytes(&file).unwrap();
        assert_eq!(read.records, [records[0], records[2]]);
        assert_eq!((read.skipped, read.truncated), (1, 0));
        assert_eq!((FORMAT_VERSION, RECORD_VERSION), (1, 1));
        assert_eq!(crate::STAND_IN_CAUSES.len(), 14);
    }

    /// A file cut at any byte gives every record that was whole before the cut, and says how much was left over.
    #[test]
    fn a_truncated_file_is_read_up_to_its_last_whole_record() {
        let records = one_of_each();
        let mut bytes = Vec::new();
        write(&mut bytes, &header(), &records).unwrap();
        let mut ends = vec![HEADER_LEN];
        for record in &records {
            let mut one = Vec::new();
            encode(record, &mut one);
            ends.push(ends.last().unwrap() + one.len());
        }
        for cut in HEADER_LEN..=bytes.len() {
            let file = read_bytes(&bytes[..cut]).unwrap();
            let whole = ends.iter().rposition(|&end| end <= cut).unwrap();
            assert_eq!(file.records, records[..whole], "cut at {cut}");
            assert_eq!(file.truncated as usize, cut - ends[whole], "cut at {cut}");
        }
        assert!(matches!(
            read_bytes(&bytes[..40]),
            Err(ReadError::ShortHeader)
        ));
        assert!(matches!(
            read_bytes(b"MZ\x90\x00 and more"),
            Err(ReadError::NotARecordFile)
        ));
    }

    /// The shared golden fixture (`scripts/linux/re/fixtures/side_files.txt`): bytes as hex text, by section.
    /// `#` lines are comments, `[name]` begins a section.
    fn fixture(section: &str) -> Vec<u8> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/linux/re/fixtures/side_files.txt"
        );
        let text = std::fs::read_to_string(path).expect("the shared fixture");
        let mut bytes = Vec::new();
        let mut inside = false;
        for line in text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            if line.starts_with('[') {
                inside = line == format!("[{section}]");
            } else if inside {
                bytes.extend(
                    line.split_whitespace()
                        .map(|b| u8::from_str_radix(b, 16).expect("a hex byte")),
                );
            }
        }
        assert!(!bytes.is_empty(), "no section [{section}] in {path}");
        bytes
    }

    /// One format, proven on both sides of it with one fixture. The `[run]` section is a record file as this
    /// crate writes it (the Python tests read it with the join script's reader); the `[samples]` and `[threads]`
    /// sections are side files as the join script and the thread sampler write them (their tests compare what
    /// they write with the same hex), read here by the reader the reports use.
    #[test]
    fn the_shared_fixture_is_read_and_written_the_same_on_both_sides() {
        let run_header = Header {
            version: FORMAT_VERSION,
            build: std::array::from_fn(|i| i as u8),
            image_base: 0x1_4000_0000,
            image_size: 0x80_0000,
            profile: PROFILE_SERIES_S,
            flags: FLAG_DIAGNOSTICS | FLAG_WINE,
            start_us: 1_764_000_000_000_000,
        };
        let key = ContextKey(0x1122_3344_5566_7788);
        let frame = |frame, time_us| Record::Frame {
            frame,
            time_us,
            draws: 100,
            submissions: 2,
            phase: Phase::Play,
            dropped: 0,
        };
        let run = [
            Record::Chunk {
                id: ChunkId(1),
                frame: 0,
                key,
                entry: Entry::VirtualAlloc,
                kind: 0x3000,
                flags: 0x21,
                address: 0x2_0000_1000,
                size: 0x4000,
                parent: ChunkId(0),
                chain_len: 2,
                chain: [0x1234, 0x5678, 0, 0, 0, 0],
                protection: 0x404,
            },
            frame(0, 16_000),
            Record::ChunkEnd {
                id: ChunkId(1),
                frame: 1,
                how: EndHow::Freed,
            },
            frame(1, 32_000),
        ];
        let mut written = Vec::new();
        write(&mut written, &run_header, &run).unwrap();
        assert_eq!(
            hex_lines(&written),
            hex_lines(&fixture("run")),
            "what this crate writes is the fixture's record file"
        );
        let file = read_bytes(&fixture("run")).unwrap();
        assert_eq!(
            (file.header, file.records.as_slice()),
            (run_header, &run[..])
        );

        // The join script's side file: the run's header, then access samples by key and site.
        let samples = read_bytes(&fixture("samples")).unwrap();
        assert_eq!(samples.header, run_header);
        assert_eq!(
            samples.records,
            [
                Record::AccessSample {
                    site: 0x40,
                    key: ContextKey(0xA),
                    loads: 0,
                    stores: 7
                },
                Record::AccessSample {
                    site: 0x1234,
                    key,
                    loads: 3,
                    stores: 1
                },
            ]
        );
        assert_eq!((samples.skipped, samples.truncated), (0, 0));

        // The thread sampler's side file: a 64-byte header with the start time at byte 38, then thread rows.
        let bytes = fixture("threads");
        assert_eq!(bytes.len(), HEADER_LEN + 2 * (4 + 25));
        assert_eq!(
            u64::from_le_bytes(bytes[38..46].try_into().unwrap()),
            1_764_000_000_000_000
        );
        let threads = read_bytes(&bytes).unwrap();
        assert_eq!(
            threads.header,
            Header {
                version: FORMAT_VERSION,
                flags: FLAG_WINE,
                start_us: 1_764_000_000_000_000,
                ..Header::default()
            }
        );
        let row = |group, cpu_ns, wait_ns| Record::Thread {
            first_frame: 100,
            last_frame: 400,
            group,
            cpu_ns,
            wait_ns,
        };
        assert_eq!(
            threads.records,
            [
                row(ThreadGroup::TitleMainWorkers, 5_000_000_000, 6),
                row(ThreadGroup::OtherOurs, 7, 8)
            ]
        );
        assert_eq!((threads.skipped, threads.truncated), (0, 0));
    }

    /// Bytes as the fixture writes them: 16 a line, two hex digits each.
    fn hex_lines(bytes: &[u8]) -> String {
        bytes
            .chunks(16)
            .map(|line| {
                line.iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Text side files: both kinds, a malformed line counted and not fatal.
    #[test]
    fn text_side_files_are_read_and_bad_lines_counted() {
        let (records, bad) = read_side_text(
            "# from the join\nsite,key,loads,stores\n0x1234,00000000000000ff,10,2\n4660,1122334455667788,1,0\nx,y\n",
        );
        assert_eq!(
            records,
            [
                Record::AccessSample {
                    site: 0x1234,
                    key: ContextKey(0xFF),
                    loads: 10,
                    stores: 2
                },
                Record::AccessSample {
                    site: 4660,
                    key: ContextKey(0x1122_3344_5566_7788),
                    loads: 1,
                    stores: 0
                },
            ]
        );
        assert_eq!(bad, 1);
        let (records, bad) = read_side_text(
            "first_frame\tlast_frame\tgroup\tcpu_ns\twait_ns\n100\t400\t2\t5000\t70\n1\t2\t42\t0\t0\n",
        );
        assert_eq!(
            records,
            [Record::Thread {
                first_frame: 100,
                last_frame: 400,
                group: ThreadGroup::List,
                cpu_ns: 5000,
                wait_ns: 70
            }]
        );
        assert_eq!(bad, 1);
        assert_eq!(read_side_text("name,value\n1,2\n"), (Vec::new(), 1));
    }
}
