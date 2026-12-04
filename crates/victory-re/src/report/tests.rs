//! The reports' tests: the ledgers' arithmetic on a synthetic record set whose copies are known, the golden
//! Markdown of that set, the HTML holding the same numbers, and what a report says when records are absent.
//! Every record here is made by this file: nothing of any title.

use super::data::{
    Data, Framelog, Hazards, Inputs, PassVerdicts, Profile, Reading, Session,
};
use super::doc::{Block, bytes, escape};
use super::{build, ledger};
use crate::classify::Class;
use crate::format::{FLAG_DIAGNOSTICS, File, Header};
use crate::table::Table;
use crate::{
    Access, BarrierKind, ChunkId, CommandKind, ContextKey, CopyEvent, CopyPlace, EndHow, Entry,
    MapKind, Origin, OwnWorkKind, Phase, QueueEventKind, ReadBackWhy, Record, StorageEvent,
    TextureEvent, ThreadGroup, TouchHow, ViewAs,
};

mod accounting;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

fn chunk(
    id: u32,
    key: u64,
    frame: u32,
    size: u64,
    parent: u32,
    entry: Entry,
    chain: &[u32],
) -> Record {
    let mut offsets = [0u32; 6];
    offsets[..chain.len()].copy_from_slice(chain);
    Record::Chunk {
        id: ChunkId(id),
        frame,
        key: ContextKey(key),
        entry,
        // (A virtual allocation is asked for committed and reserved; the other entries' kind is their own.)
        kind: if entry == Entry::VirtualAlloc { 0x3000 } else { 3 },
        flags: 0,
        address: 0x10_0000_0000 + u64::from(id) * 0x10_0000_0000,
        size,
        parent: ChunkId(parent),
        chain_len: chain.len() as u8,
        chain: offsets,
        // (One area asks for write-combined pages.)
        protection: if key == 0x33 { 0x404 } else { 0x04 },
    }
}

fn copy(id: u32, frame: u32, event: CopyEvent, place: CopyPlace, size: u64) -> Record {
    Record::HostCopy {
        chunk: ChunkId(id),
        frame,
        event,
        place,
        bytes: size,
        title_format: 0,
        host_format: 0,
        title_bytes: size,
    }
}

fn made(id: u32, frame: u32, place: CopyPlace, size: u64) -> Record {
    copy(id, frame, CopyEvent::Made, place, size)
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

/// The memory session: seven areas whose copies are known (the figures are worked out in
/// `the_ledgers_add_up`), ten frames.
///
/// | Key | What | Own bytes | PC copies | Card copies | Class |
/// |---|---|---|---|---|---|
/// | 11 | a texture | 8 GiB | CPU side 8 | host texture 10 (a wider host format: 2 of it expansion) | 1 |
/// | 22 | a buffer the processor writes | 2 GiB | snapshot 2, staging 1 | card copy 2 | 2 |
/// | 33 | a 4 GiB range pages are mapped into, that the card never reads | none (address space) | none | card copy 4 | 5 |
/// | 44 | shader-written, read back | 1 GiB | read-back buffer 1 MiB | card copy 1 | 4 |
/// | 55 | written, read by both | 1 GiB | none | card copy 1 | 6 |
/// | 66 | a resource inside 22's chunk | none (1 GiB of 22's) | none | host texture 1 | 1 |
/// | none | host-only targets and twins | - | none | target 1, twin 0.5 | - |
///
/// Not held at the reference frame (5): 11's scratch chunk (made in frame 2, dropped in 4) and area 77 (ended
/// in frame 4).
fn memory_records() -> Vec<Record> {
    let mut r = Vec::new();
    for frame in 0..10u32 {
        let phase = if frame < 2 { Phase::Load } else { Phase::Play };
        r.push(Record::Frame {
            frame,
            time_us: u64::from(frame) * 16_000,
            draws: 1000,
            submissions: 4,
            phase,
            dropped: 0,
        });
    }
    r.extend([
        chunk(2, 0x22, 0, 2 * GIB, 0, Entry::Heap, &[0x2000, 0x2100]),
        chunk(3, 0x33, 0, 4 * GIB, 0, Entry::VirtualAlloc, &[0x3000]),
        chunk(
            4,
            0x44,
            0,
            GIB,
            0,
            Entry::Committed,
            &[0x4000, 0x4100, 0x4200],
        ),
        chunk(
            5,
            0x55,
            0,
            GIB,
            0,
            Entry::Committed,
            &[0x4000, 0x4100, 0x5200],
        ),
        chunk(7, 0x77, 0, 2 * GIB, 0, Entry::VirtualAlloc, &[0x7000]),
        chunk(1, 0x11, 1, 8 * GIB, 0, Entry::Committed, &[0x1000, 0x1100]),
        chunk(6, 0x66, 1, GIB, 2, Entry::Placed, &[0x6000]),
        Record::ChunkEnd {
            id: ChunkId(7),
            frame: 4,
            how: EndHow::Freed,
        },
        Record::ResourceDesc {
            chunk: ChunkId(1),
            dimension: 3,
            format: 67,
            flags: 0,
            width: 4096,
            height: 4096,
            depth: 1,
            levels: 13,
            heap_type: 1,
            initial_state: 0,
        },
        Record::View {
            chunk: ChunkId(1),
            frame: 1,
            view: ViewAs::Srv,
        },
        Record::View {
            chunk: ChunkId(6),
            frame: 1,
            view: ViewAs::Srv,
        },
        Record::View {
            chunk: ChunkId(4),
            frame: 1,
            view: ViewAs::Uav,
        },
        // The copies.
        made(1, 1, CopyPlace::CpuSide, 8 * GIB),
        made(1, 2, CopyPlace::UploadScratch, 3 * GIB),
        copy(1, 4, CopyEvent::Dropped, CopyPlace::UploadScratch, 3 * GIB),
        Record::HostCopy {
            chunk: ChunkId(1),
            frame: 5,
            event: CopyEvent::Made,
            place: CopyPlace::HostTexture,
            bytes: 10 * GIB,
            title_format: 67,
            host_format: 10,
            title_bytes: 8 * GIB,
        },
        made(2, 1, CopyPlace::CardCopy, 2 * GIB),
        made(2, 1, CopyPlace::Snapshot, 2 * GIB),
        made(2, 1, CopyPlace::Staging, GIB),
        made(3, 1, CopyPlace::CardCopy, 4 * GIB),
        made(4, 1, CopyPlace::CardCopy, GIB),
        made(4, 1, CopyPlace::ReadBackBuffer, MIB),
        made(5, 1, CopyPlace::CardCopy, GIB),
        made(6, 1, CopyPlace::HostTexture, GIB),
        made(0, 1, CopyPlace::TargetOwnMemory, GIB),
        made(0, 1, CopyPlace::Twin, GIB / 2),
        // What happened to them. Area 11: written as it is created, then only read by the card.
        access(1, 1, |a| a.cpu_written_bytes = 4096),
        access(1, 3, |a| {
            (
                a.gpu_read_asked_bytes,
                a.gpu_read_copied_bytes,
                a.sent_bytes,
                a.askings,
                a.guard_blocks,
            ) = (1_000_000, 600_000, 400_000, 2, 1);
            (
                a.asking_ns,
                a.guarding_ns,
                a.refresh_copy_ns,
                a.send_ns,
                a.snapshot_compare_ns,
            ) = (2_000_000, 1_000_000, 500_000, 250_000, 125_000);
        }),
    ]);
    // Area 22: written and sent in four frames.
    for frame in 2..6 {
        r.push(access(2, frame, |a| {
            (a.cpu_written_pages, a.cpu_written_bytes, a.sent_bytes) = (1, 100_000, 100_000);
            (a.gpu_read_asked_bytes, a.gpu_read_copied_bytes, a.askings) = (400_000, 100_000, 1);
            (a.asking_ns, a.send_ns) = (1_000_000, 500_000);
        }));
    }
    r.extend([
        // Area 44: shaders write it, the card hands it back, the processor reads it at one site.
        access(4, 4, |a| {
            (
                a.shader_write_declared_bytes,
                a.fetched_bytes,
                a.landed_bytes,
                a.fetch_land_ns,
            ) = (4096, 2048, 2048, 300_000)
        }),
        access(4, 5, |a| {
            (
                a.shader_write_declared_bytes,
                a.fetched_bytes,
                a.landed_bytes,
                a.fetch_land_ns,
            ) = (4096, 4096, 4096, 300_000)
        }),
        Record::ReadBack {
            chunk: ChunkId(4),
            frame: 4,
            time_us: 64_500,
            bytes: 2048,
            pieces: 1,
            why: ReadBackWhy::Relay,
        },
        Record::ReadBack {
            chunk: ChunkId(4),
            frame: 5,
            time_us: 80_500,
            bytes: 4096,
            pieces: 2,
            why: ReadBackWhy::Relay,
        },
        Record::ReadFault {
            chunk: ChunkId(4),
            frame: 4,
            time_us: 66_500,
            site: 0x5000,
            reader: ContextKey(0x99),
            offset: 16,
            write: false,
        },
        // Area 55: the processor writes and reads it, the card reads it.
        access(5, 3, |a| {
            (a.cpu_written_bytes, a.sent_bytes, a.send_ns) = (10_000, 10_000, 100_000)
        }),
        Record::ReadFault {
            chunk: ChunkId(5),
            frame: 3,
            time_us: 50_000,
            site: 0x5100,
            reader: ContextKey(0x99),
            offset: 0,
            write: false,
        },
        Record::Map {
            chunk: ChunkId(3),
            frame: 2,
            kind: MapKind::Map,
            address: 0x40_0000_0000,
            length: 0x1_0000,
            source: ChunkId(0),
            count: 3,
        },
    ]);
    r
}

fn header(build: u8) -> Header {
    Header {
        version: 1,
        build: [build; 16],
        image_base: 0x1_4000_0000,
        image_size: 0x800_0000,
        profile: 0,
        flags: FLAG_DIAGNOSTICS,
        start_us: 1_800_000_000_000_000,
    }
}

fn session(name: &str, records: Vec<Record>) -> Session {
    Session {
        name: name.into(),
        file: File {
            header: header(0xAB),
            records,
            skipped: 0,
            truncated: 0,
        },
        spot: "spot one".into(),
        scene: "day".into(),
    }
}

/// The frame session: two recorded frames of two passes each, our work in them, storage and texture events.
fn frame_records() -> Vec<Record> {
    let mut r = Vec::new();
    for frame in 0..4u32 {
        r.push(Record::Frame {
            frame,
            time_us: u64::from(frame) * 16_000,
            draws: 1900,
            submissions: 3,
            phase: Phase::Play,
            dropped: u32::from(frame == 3) * 5,
        });
    }
    r.push(chunk(
        1,
        0x11,
        0,
        64 * MIB,
        0,
        Entry::Committed,
        &[0x1000, 0x1100],
    ));
    for frame in [1u32, 3] {
        r.extend([
            Record::Pass {
                frame,
                index: 0,
                queue: 0,
                name: 0xA1A1,
                first_command: 0,
                commands: 3,
                targets: 1,
            },
            Record::Pass {
                frame,
                index: 1,
                queue: 0,
                name: 0xB2B2,
                first_command: 3,
                commands: 2,
                targets: 2,
            },
            Record::Command {
                frame,
                index: 0,
                list: 1,
                kind: CommandKind::Dispatch,
                program: 0xD15,
                origin: Origin::Title,
            },
            Record::Command {
                frame,
                index: 1,
                list: 1,
                kind: CommandKind::IndirectDraw,
                program: 0xD0A,
                origin: Origin::Title,
            },
            Record::Command {
                frame,
                index: 2,
                list: 1,
                kind: CommandKind::Copy,
                program: 0,
                origin: Origin::Ours,
            },
            Record::Command {
                frame,
                index: 3,
                list: 1,
                kind: CommandKind::Draw,
                program: 0xD0B,
                origin: Origin::Title,
            },
            Record::Command {
                frame,
                index: 4,
                list: 1,
                kind: CommandKind::Clear,
                program: 0,
                origin: Origin::Title,
            },
            Record::Touch {
                command: 0,
                resource: 1,
                subresource: 0,
                how: TouchHow::Write,
                first: 0,
                length: 64,
            },
            Record::Barrier {
                frame,
                before_command: 1,
                list: 1,
                origin: Origin::Title,
                kind: BarrierKind::Transition,
                resource: 1,
                subresource: 0,
                from: 8,
                to: 0x200,
            },
            Record::Barrier {
                frame,
                before_command: 3,
                list: 1,
                origin: Origin::Ours,
                kind: BarrierKind::FullWait,
                resource: 0x8000_0001,
                subresource: 0,
                from: 0,
                to: 0,
            },
            Record::IndirectArgs {
                command: 1,
                resource: 1,
                first: 0,
                length: 20,
                producer: 0,
                producer_program: 0xD15,
                producer_hosted: true,
                clamp_changed: 0,
            },
            Record::QueueEvent {
                frame,
                queue: 0,
                kind: QueueEventKind::Present,
                value: u64::from(frame),
            },
            Record::CommandTime {
                frame,
                command: 0,
                nanos: 400_000,
            },
            Record::CommandTime {
                frame,
                command: 3,
                nanos: 1_600_000,
            },
            Record::OwnWork {
                frame,
                kind: OwnWorkKind::ClampPass,
                count: 1,
                bytes: 20,
                nanos: 50_000,
            },
            Record::OwnWork {
                frame,
                kind: OwnWorkKind::SendList,
                count: 2,
                bytes: 200_000,
                nanos: u32::MAX,
            },
            Record::OwnWork {
                frame,
                kind: OwnWorkKind::FullWaitAdded,
                count: 1,
                bytes: 0,
                nanos: u32::MAX,
            },
        ]);
    }
    r.extend([
        Record::Storage {
            request: 1,
            frame: 0,
            time_us: 1_000,
            event: StorageEvent::Submitted,
            chunk: ChunkId(1),
            offset: 0,
            bytes: 65536,
            packed_bytes: 30000,
            codec: 1,
        },
        Record::Storage {
            request: 1,
            frame: 0,
            time_us: 9_000,
            event: StorageEvent::Finished,
            chunk: ChunkId(1),
            offset: 0,
            bytes: 65536,
            packed_bytes: 30000,
            codec: 1,
        },
        Record::Texture {
            chunk: ChunkId(1),
            frame: 0,
            time_us: 10_000,
            event: TextureEvent::Due,
            bytes: 65536,
        },
        Record::Texture {
            chunk: ChunkId(1),
            frame: 1,
            time_us: 22_000,
            event: TextureEvent::Detiled,
            bytes: 65536,
        },
        Record::Texture {
            chunk: ChunkId(1),
            frame: 1,
            time_us: 25_000,
            event: TextureEvent::Uploaded,
            bytes: 65536,
        },
        Record::Texture {
            chunk: ChunkId(1),
            frame: 2,
            time_us: 40_000,
            event: TextureEvent::Shown,
            bytes: 65536,
        },
        Record::View {
            chunk: ChunkId(1),
            frame: 0,
            view: ViewAs::Srv,
        },
        Record::Contradiction {
            chunk: ChunkId(1),
            key: ContextKey(0x11),
            class: 1,
            rule: 2,
            frame: 2,
            detail: 4096,
        },
        Record::ReadUnconfirmed {
            chunk: ChunkId(1),
            key: ContextKey(0x11),
            frame: 3,
            why: 1,
        },
        // Three slots that waited in the queue (40, 120 and 2000 ms), one whose memory was not mapped, and
        // one with a cause this version has no name for.
        Record::StandIn { frame: 1, time_us: 30_000, cause: 1, shown_ms: 120 },
        Record::StandIn { frame: 1, time_us: 31_000, cause: 1, shown_ms: 40 },
        Record::StandIn { frame: 2, time_us: 41_000, cause: 1, shown_ms: 2_000 },
        Record::StandIn { frame: 2, time_us: 42_000, cause: 7, shown_ms: 6_500 },
        Record::StandIn { frame: 3, time_us: 52_000, cause: 40, shown_ms: 16 },
    ]);
    r
}

/// A Chunk record as a recorder wrote it before keys were made from what an area is: its key the bare hash of
/// its chain (0 without one).
fn bare(id: u32, entry: Entry, parent: u32, chain: &[u32], kind: u32, protection: u32, size: u64) -> Record {
    let mut offsets = [0u32; 6];
    offsets[..chain.len()].copy_from_slice(chain);
    Record::Chunk {
        id: ChunkId(id),
        frame: 0,
        key: crate::context::key_of(entry, chain),
        entry,
        kind,
        flags: 0,
        address: 0x10_0000_0000 + u64::from(id) * 0x10_0000_0000,
        size,
        parent: ChunkId(parent),
        chain_len: chain.len() as u8,
        chain: offsets,
        protection,
    }
}

/// What an older recorder lumped: one call site that reserves a range pages are mapped into (20) and commits
/// a write-combined block (21); and two textures the layer made for placed views in the range, with no title
/// frame (22, which a view shows, and 23, placed later at the same address).
fn older_records() -> Vec<Record> {
    let site = [0x8000, 0x8100];
    let described = |id: u32, format: u16, flags: u32| Record::ResourceDesc {
        chunk: ChunkId(id),
        dimension: 3,
        format,
        flags,
        width: 256,
        height: 256,
        depth: 1,
        levels: 1,
        heap_type: 1,
        initial_state: 0,
    };
    vec![
        bare(20, Entry::VirtualAlloc, 0, &site, 0x2000, 0x04, GIB),
        bare(21, Entry::VirtualAlloc, 0, &site, 0x3000, 0x404, 16 * MIB),
        bare(22, Entry::Placed, 20, &[], 3, 0, MIB),
        described(22, 71, 0),
        bare(23, Entry::Placed, 22, &[], 3, 0, MIB),
        described(23, 10, 0x4),
        Record::Map {
            chunk: ChunkId(20),
            frame: 1,
            kind: MapKind::Map,
            address: 0x150_0000_0000,
            length: 65536,
            source: ChunkId(0),
            count: 1,
        },
        Record::View {
            chunk: ChunkId(22),
            frame: 1,
            view: ViewAs::Srv,
        },
    ]
}

/// Everything a report can be given, all of it synthetic.
fn full_inputs() -> Inputs {
    let mut memory = session("re-memory.vre", memory_records());
    // The memory session's recorder counted the link back: 1,024 and 2,048 bytes of area 44's span were
    // fetched in frames 4 and 5, and nothing that lies in no chunk. (The frame session's did not.)
    for frame in 0..10 {
        let link = |chunk: u32, bytes: u32| Record::ReadBack {
            chunk: ChunkId(chunk),
            frame,
            time_us: u64::from(frame) * 16_000 + 600,
            bytes,
            pieces: 1,
            why: ReadBackWhy::LinkBack,
        };
        memory.file.records.push(link(0, 0));
        if frame == 4 || frame == 5 {
            memory.file.records.push(link(4, 1024 * (frame - 3)));
        }
    }
    let mut frames = session("re-frames.vre", frame_records());
    frames.spot = "spot two".into();
    frames.scene = String::new();
    // The frame session also holds what an older recorder lumped, read as `load_session` reads a file.
    frames.file.records.extend(older_records());
    assert_eq!(crate::attribution::attribute(&mut frames.file.records), 4);
    let verdicts = crate::classify::classify(&[&memory.file.records]);
    Inputs {
        sessions: vec![memory, frames],
        side: vec![
            Record::Thread {
                first_frame: 0,
                last_frame: 9,
                group: ThreadGroup::TitleMainWorkers,
                cpu_ns: 80_000_000,
                wait_ns: 5_000_000,
            },
            Record::Thread {
                first_frame: 0,
                last_frame: 9,
                group: ThreadGroup::Submit,
                cpu_ns: 30_000_000,
                wait_ns: 1_000_000,
            },
            Record::AccessSample {
                site: 0x5200,
                key: ContextKey(0x22),
                loads: 0,
                stores: 40,
            },
        ],
        table: Some(Table::from_verdicts(&[0xAB; 16], &verdicts)),
        console: None,
        card: None,
        framelog: Some(Framelog::parse(
            "at_s,frames,draws,ask_ms,refresh_ms,texture_ms,vram_used_mb,vram_budget_mb\n\
             1,400,12,0.5,0.5,1,20992,30720\n2,60,2400,2.5,1.5,4,20992,30720\n3,60,2600,3.5,2.5,6,20992,30720\n",
        )),
        profile: Some(Profile::parse(
            "thread 7 0x1 900 1000 frame\nthread 8 0x2 100 200 ours\n\
             stack 7 1 600 app.exe+0x1234;app.exe+0x99;\nstack 7 1 300 ntdll+0x50;victory+0x2000;app.exe+0x1300;\n\
             stack 7 1 100 victory+0x3000;app.exe+0x1300;\nstack 8 1 200 victory+0x4000;\n",
        )),
        roles: [(0x11, "streamed textures".to_owned())].into(),
        hazards: Some(Hazards {
            frames: 2,
            unjudged: 0,
            passes: vec![PassVerdicts {
                pass: 0xB2B2,
                title_needed: 0,
                title_redundant: 0,
                ours_needed: 0,
                ours_redundant: 2,
                example: "none: nothing before it writes what the draw reads".into(),
            }],
            overlap: vec![],
            dead: vec![],
        }),
    }
}

/// The ledgers on the memory session: copies per byte, the stored-once target and the savings of every area,
/// the totals, both card views, and the gap's rows equal to the ledgers' totals.
#[test]
fn the_ledgers_add_up() {
    let inputs = Inputs {
        sessions: vec![session("re-memory.vre", memory_records())],
        ..Inputs::default()
    };
    let data = Data::new(&inputs);
    assert_eq!(
        (
            data.snapshot.session,
            data.snapshot.frame,
            data.frames,
            data.frames_measured
        ),
        (0, 5, 10, true)
    );
    let memory = ledger::memory(&data);
    let row = |key: Option<u64>| {
        memory
            .rows
            .iter()
            .find(|r| r.area == key.map(ContextKey))
            .unwrap()
    };
    // Area by area: class; own bytes, PC copies, card; copies per byte; today and target, PC and card.
    let expect: [(Option<u64>, Class, [u64; 3], Option<f64>, [u64; 4]); 7] = [
        (
            Some(0x11),
            Class::CardOnly,
            [8 * GIB, 8 * GIB, 10 * GIB],
            Some(3.25),
            [16 * GIB, 10 * GIB, 0, 8 * GIB],
        ),
        (
            Some(0x22),
            Class::CpuWritesCardReads,
            [2 * GIB, 3 * GIB, 2 * GIB],
            Some(3.5),
            [5 * GIB, 2 * GIB, 0, 2 * GIB],
        ),
        // A range pages are mapped into: 4 GiB of address space and no bytes of its own, so only its copy
        // counts, and that goes (the card never reads it).
        (
            Some(0x33),
            Class::NotReadByCard,
            [0, 0, 4 * GIB],
            None,
            [0, 4 * GIB, 0, 0],
        ),
        (
            Some(0x44),
            Class::ShaderWritesCpuReads,
            [GIB, MIB, GIB],
            Some((2 * GIB + MIB) as f64 / GIB as f64),
            // Its read-back window: the largest span handed back in one frame, 4,096 bytes from its copy in
            // the card's memory and 4,096 from the one in PC memory (frame 5).
            [GIB + MIB, GIB, 8192, GIB],
        ),
        (
            Some(0x55),
            Class::Mixed,
            [GIB, 0, GIB],
            Some(2.0),
            [GIB, GIB, GIB, GIB],
        ),
        // Inside 22's chunk: its bytes are in that row, so only its copy counts, today and at the target.
        (
            Some(0x66),
            Class::CardOnly,
            [0, 0, GIB],
            None,
            [0, GIB, 0, GIB],
        ),
        (
            None,
            Class::Unknown,
            [0, 0, GIB + GIB / 2],
            None,
            [0, GIB + GIB / 2, 0, GIB + GIB / 2],
        ),
    ];
    assert_eq!(memory.rows.len(), expect.len());
    for (
        key,
        class,
        [title, pc_copies, card],
        copies,
        [pc_today, card_today, pc_target, card_target],
    ) in expect
    {
        let r = row(key);
        assert_eq!(r.class, class, "{key:x?}");
        assert_eq!(
            (r.held.own, r.held.pc_copies(), r.held.card()),
            (title, pc_copies, card),
            "{key:x?}"
        );
        assert_eq!(r.copies(), copies, "{key:x?}");
        assert_eq!(
            (r.pc_today, r.card_today, r.pc_target, r.card_target),
            (pc_today, card_today, pc_target, card_target),
            "{key:x?}"
        );
    }
    // The wider host format: 10 GiB held for 8 GiB of content. The scratch chunk and area 77 are gone by frame 5.
    assert_eq!(row(Some(0x11)).held.expanded, 2 * GIB);
    assert_eq!(
        row(Some(0x11)).held.place[CopyPlace::UploadScratch as usize],
        0
    );
    // The address spans: 33's range and 66's resource are address space, in no total.
    assert_eq!(
        (row(Some(0x33)).held.span, row(Some(0x66)).held.span),
        (4 * GIB, GIB)
    );
    // The totals are the rows' sums, and the numbers worked by hand: 8 + 2 + 1 + 1 GiB of own bytes and
    // 8 + 3 GiB + 1 MiB of copies in PC memory.
    assert_eq!(memory.pc_today, 23 * GIB + MIB);
    assert_eq!(memory.card_today, 20 * GIB + GIB / 2);
    assert_eq!(memory.pc_target, GIB + 8192);
    assert_eq!(memory.card_target, 14 * GIB + GIB / 2);
    assert_eq!(
        memory.rows.iter().map(|r| r.pc_today).sum::<u64>(),
        memory.pc_today
    );
    assert_eq!(
        memory.rows.iter().map(|r| r.card_target).sum::<u64>(),
        memory.card_target
    );

    // Both card views: 20.5 GiB fits a 32 GB card and not a 16 GB one; the target's 14.5 GiB fits both.
    let views = ledger::card_views(&data, &memory);
    assert_eq!(
        (views[0].name, views[0].budget, views[0].measured),
        ("32 GB card", 32 * GIB, false)
    );
    assert_eq!((views[1].name, views[1].budget), ("16 GB card", 16 * GIB));
    assert_eq!(
        (views[0].fits_today(), views[0].fits_target()),
        (true, true)
    );
    assert_eq!(
        (views[1].fits_today(), views[1].fits_target()),
        (false, true)
    );
    assert_eq!(
        (views[1].today, views[1].target),
        (memory.card_today, memory.card_target)
    );
    assert!(views[0].holders.iter().all(|h| h.fits));
    // The 16 GB view leads with what holds card memory without the card using it: area 33's 4 GiB.
    let first = &views[1].holders[0];
    assert_eq!(
        (first.area, first.card, first.used, first.fits),
        (Some(ContextKey(0x33)), 4 * GIB, false, false)
    );
    assert_eq!(views[1].unused(), 4 * GIB);
    // Room goes to what the card uses, largest first: 10 + 2 + 1.5 + 1 + 1 fit in 16; the last GiB does not.
    let unfit: Vec<_> = views[1]
        .holders
        .iter()
        .filter(|h| !h.fits)
        .map(|h| h.area.unwrap().0)
        .collect();
    assert_eq!(unfit, [0x33, 0x66]);
    assert_eq!(views[0].holders[0].card, 10 * GIB);

    // The processor ledger: every Access time, and what the placements remove (all of 11's and 22's; 44 keeps
    // its fetching, which the processor was seen to read; 55, mixed, keeps everything).
    let processor = ledger::processor(&data, &memory);
    assert_eq!(
        processor.mechanisms,
        [6_000_000, 1_000_000, 500_000, 2_350_000, 125_000, 600_000]
    );
    assert_eq!(
        processor.removable,
        [6_000_000, 1_000_000, 500_000, 2_250_000, 125_000, 0]
    );

    // The steps: their memory savings are the ledger's gap, their times the removable time, exactly.
    let (steps, link) = ledger::steps(&data, &memory, &processor);
    assert_eq!(
        steps.iter().map(|s| s.card).sum::<i128>(),
        i128::from(memory.card_today - memory.card_target)
    );
    assert_eq!(
        steps.iter().map(|s| s.pc).sum::<i128>(),
        i128::from(memory.pc_today - memory.pc_target)
    );
    assert_eq!(
        steps
            .iter()
            .map(|s| s.nanos.iter().sum::<u64>())
            .sum::<u64>(),
        processor.removable_total()
    );
    // Link bytes, over the eight in-world frames (2 to 9; frames 0 and 1 are recorded as load): 400,000 +
    // 4 x 100,000 + 10,000 sent. The target: 11 wrote nothing in those frames (its 4,096 bytes were written
    // while loading), so it sends nothing; 22 sends what it wrote (all of it); 55, mixed, as today. Back: a
    // span of 6,144 bytes was handed back from 44's copy in the card's memory, and 44 is consumed; the span is
    // no link figure.
    assert_eq!((data.world_frames, data.world_only), (8, true));
    assert_eq!(
        link,
        ledger::Link {
            up: 810_000,
            up_target: 400_000 + 10_000,
            span_back: 6144,
            span_back_target: 6144,
            back: None,
        }
    );
    assert!(steps.iter().all(|s| s.span_back == 0));
    assert_eq!(
        steps.iter().map(|s| s.link_up).sum::<u64>(),
        link.up - link.up_target
    );
    // Ranked by the share of the gap closed: area 11 first (most PC memory, a third of the card gap, most time).
    assert!(
        steps[0].what.contains("0000000000000011") && steps[0].what.contains("class 1"),
        "{}",
        steps[0].what
    );
    assert!(steps.windows(2).all(|w| w[0].score >= w[1].score));
    assert!(steps.iter().all(|s| !s.what.contains("0000000000000055")));
    assert!(
        steps[0].unproved.contains("check-mode")
            && steps[0].unproved.contains("1 of the 4 sessions")
    );

    // The gap's rows are the ledgers' totals.
    let gap = ledger::gap(&data, &memory, &processor, &link);
    assert_eq!(gap.card, (memory.card_today, memory.card_target));
    assert_eq!(gap.pc, (memory.pc_today, memory.pc_target));
    // A frame: an eighth of the sums (10,575,000 ns spent, 700,000 of it staying).
    assert_eq!(gap.cpu, (1_321_875.0, 87_500.0));
    assert!(!gap.cpu_from_threads);
    assert_eq!(
        (gap.up, gap.span_back),
        ((101_250.0, 51_250.0), (768.0, 768.0))
    );
    // And the report shows them: the gap table's cells are those totals as the ledger's own tables print them.
    let doc = build(&inputs);
    let gap_cells = cells_of(&doc, "The end-state gap", 0);
    assert_eq!(
        gap_cells[0][1..4],
        ["20.50 GiB (m)", "14.50 GiB (d)", "6.00 GiB (d)"]
    );
    assert_eq!(
        gap_cells[1][1..4],
        [
            format!("{} (d)", bytes(memory.pc_today.into())),
            "1.00 GiB (d)".into(),
            "22.00 GiB (d)".into()
        ]
    );
    assert_eq!(
        gap_cells[2][1..4],
        ["1.322 ms (m)", "0.087 ms (d)", "1.234 ms (d)"]
    );
    assert_eq!(
        gap_cells[3][1..4],
        [
            "98.88 KiB to the card; back: not recorded (m)",
            "50.05 KiB to the card; back: not recorded (d)",
            "48.83 KiB to the card; back: not known (d)"
        ]
    );
    let totals = cells_of(&doc, "The memory ledger", 1);
    assert_eq!(totals[1][1..4], ["20.50 GiB (m)", "14.50 GiB", "6.00 GiB"]);
    assert_eq!(
        totals[0][1..4],
        [
            format!("{} (d)", bytes(memory.pc_today.into())),
            "1.00 GiB".into(),
            "22.00 GiB".into()
        ]
    );
    // Against the larger console's 13.5 GiB line: 43.5 GiB held today, 15.5 at the target.
    assert_eq!(
        totals[2][4..7],
        ["13.50 GiB", "30.00 GiB over", "2.00 GiB over"]
    );
    let cards = cells_of(&doc, "The memory ledger", 2);
    assert_eq!(cards[0][3], "yes: 11.50 GiB to spare");
    assert_eq!(cards[1][3], "no: 4.50 GiB over");
    assert_eq!(cards[1][5], "yes: 1.50 GiB to spare");
    assert_eq!(cards[1][6], "4.00 GiB");
}

/// The `n`-th table of a section, as shown.
fn cells_of(doc: &super::Doc, section: &str, n: usize) -> Vec<Vec<String>> {
    let section = doc.section(section).unwrap();
    let table = section
        .blocks
        .iter()
        .filter_map(|b| {
            if let Block::Table(t) = b {
                Some(t)
            } else {
                None
            }
        })
        .nth(n)
        .unwrap();
    table
        .rows
        .iter()
        .map(|row| row.iter().map(|c| c.shown()).collect())
        .collect()
}

/// The framelog's budget replaces the nearer card's nominal one, and is marked as the driver's.
#[test]
fn the_framelogs_budget_is_the_nearer_cards() {
    let mut inputs = Inputs {
        sessions: vec![session("re-memory.vre", memory_records())],
        ..Inputs::default()
    };
    inputs.framelog = Some(Framelog::parse("vram_budget_mb\n15360\n15360\n"));
    let data = Data::new(&inputs);
    let memory = ledger::memory(&data);
    let views = ledger::card_views(&data, &memory);
    assert_eq!((views[0].budget, views[0].measured), (32 * GIB, false));
    assert_eq!((views[1].budget, views[1].measured), (15 * GIB, true));
    // 14.5 GiB at the target still fits; with the smaller console's profile the budget line is 8 GiB.
    assert!(views[1].fits_target());
    inputs.console = Some(crate::format::PROFILE_SERIES_S);
    assert_eq!(ledger::console_budget(&Data::new(&inputs)).1, 8 * GIB);
}

/// The golden Markdown of the full synthetic set. To write it anew after a deliberate change:
/// `VICTORY_RE_BLESS=1 cargo test -p victory-re golden`, then read the difference.
#[test]
fn the_markdown_is_the_golden_one() {
    let markdown = build(&full_inputs()).markdown();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/report.md");
    if std::env::var_os("VICTORY_RE_BLESS").is_some() {
        std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, &markdown).unwrap();
    }
    let golden = std::fs::read_to_string(path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    for (n, (ours, theirs)) in markdown.lines().zip(golden.lines()).enumerate() {
        assert_eq!(
            ours,
            theirs,
            "line {} differs from the golden report",
            n + 1
        );
    }
    assert_eq!(
        markdown.lines().count(),
        golden.lines().count(),
        "the golden report has a different length"
    );
}

/// The HTML holds the same numbers: every cell, every paragraph and every absence of the report is in both
/// renderings; and the report has every section of §3, in order.
#[test]
fn the_html_holds_the_same_numbers() {
    let doc = build(&full_inputs());
    let (markdown, html) = (doc.markdown(), doc.html());
    let mut cells = 0;
    for section in &doc.sections {
        assert!(
            html.contains(&format!("<h2>{}</h2>", escape(&section.title))),
            "{}",
            section.title
        );
        assert!(markdown.contains(&format!("\n## {}\n", section.title)));
        for block in &section.blocks {
            match block {
                Block::Text(text) | Block::Absent(text) => {
                    assert!(
                        html.contains(&escape(text)) && markdown.contains(text.as_str()),
                        "{text}"
                    );
                }
                Block::Table(table) => {
                    assert!(
                        html.contains(&escape(&table.caption)) && markdown.contains(&table.caption)
                    );
                    assert!(html.contains(&escape(&table.source)), "{}", table.source);
                    assert!(
                        !table.source.is_empty(),
                        "{} names no source",
                        table.caption
                    );
                    for cell in table.rows.iter().flatten() {
                        cells += 1;
                        let shown = cell.shown();
                        assert!(
                            html.contains(&format!(">{}</td>", escape(&shown))),
                            "{shown} is not in the HTML"
                        );
                        assert!(
                            markdown.contains(&format!("| {} ", shown.replace('|', "\\|"))),
                            "{shown} is not in the Markdown"
                        );
                    }
                }
            }
        }
    }
    assert!(cells > 400, "{cells}");
    let titles: Vec<&str> = doc.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "The end-state gap",
            "The memory ledger",
            "The processor ledger",
            "The GPU ledger",
            "1. Sessions and coverage",
            "2. The memory map",
            "3. What should live on the card",
            "4. What the card could do that the processor does now",
            "5. Processor load by area",
            "6. The title's own frame thread",
            "7. Card memory: the bill for each placement",
            "8. Assets: storage to screen",
            "9. Read-backs",
            "10. The frame's structure",
            "11. Barriers and waits",
            "12. Indirect arguments",
            "13. Overlap and dead work",
            "14. Contradictions",
            "15. Totals and ranked recommendations",
            "16. Open questions for the static pass",
        ]
    );
    // The page fetches nothing, whatever the report holds.
    for fetched in ["http", "src=", "<link", "@import", "url("] {
        assert!(!html.contains(fetched), "{fetched}");
    }
}

/// Figures of the full set that the sections work out themselves (not the ledgers): spot checks by hand.
#[test]
fn the_sections_figures_are_the_records() {
    let doc = build(&full_inputs());
    // Threads: 80 ms and 30 ms of processor time over ten frames.
    let threads = cells_of(&doc, "The processor ledger", 0);
    assert_eq!(
        threads,
        [
            ["title: main and workers", "8.000 ms", "0.500 ms", "10"],
            ["ours: submit", "3.000 ms", "0.100 ms", "10"]
        ]
    );
    // With Thread records the gap's processor row is every thread: 11 ms a frame.
    let gap = cells_of(&doc, "The end-state gap", 0);
    assert!(gap[2][0].contains("every thread group"));
    assert_eq!(gap[2][1], "11.000 ms (m)");
    // The profile: 600 of 1200 samples innermost in the title's code, 300 in ours, 300 in the system's.
    let shares = cells_of(&doc, "The processor ledger", 1);
    assert_eq!(
        shares.iter().map(|r| r[1].as_str()).collect::<Vec<_>>(),
        ["600", "300", "300"]
    );
    // The GPU ledger: two recorded frames; the first pass has a dispatch and an indirect draw a frame.
    let asked = cells_of(&doc, "The GPU ledger", 0);
    assert_eq!(
        asked[0][..7],
        ["000000000000a1a1", "2", "1.0", "1.0", "0.0", "0.0", "1.0"]
    );
    assert_eq!(asked[0][7], "0.400 ms (m)");
    assert_eq!(
        asked[1][..7],
        ["000000000000b2b2", "2", "1.0", "0.0", "0.0", "1.0", "0.0"]
    );
    let added = cells_of(&doc, "The GPU ledger", 1);
    assert_eq!(
        added[0][..6],
        ["clamp passes", "2", "2", "1.0", "40 B", "0.100 ms (m)"]
    );
    assert!(added[0][6].contains("1 of 1 producer programs"));
    assert_eq!(
        added[1][..6],
        ["send lists", "2", "4", "2.0", "390.62 KiB", "not timed"]
    );
    assert!(added[2][6].contains("2 of ours judged redundant"));
    // Assets: 8 ms in storage, 1 ms to due, 12 to detiled, 3 to uploaded, 15 to shown; the worst hop is the last.
    let hops = cells_of(&doc, "8. Assets", 0);
    assert_eq!(
        hops.iter().map(|r| r[2].as_str()).collect::<Vec<_>>(),
        [
            "8.000 ms",
            "1.000 ms",
            "12.000 ms",
            "3.000 ms",
            "15.000 ms",
            "30.000 ms"
        ]
    );
    assert!(
        doc.markdown()
            .contains("The worst hop by its 95th percentile: uploaded to shown (15.000 ms).")
    );
    // Stand-ins: by cause in the order of their numbers, with how many ended, the median and the longest.
    let stand_ins = cells_of(&doc, "8. Assets", 1);
    assert_eq!(
        stand_ins
            .iter()
            .map(|r| [r[0].as_str(), r[2].as_str(), r[3].as_str(), r[5].as_str()])
            .collect::<Vec<_>>(),
        [
            ["queued", "3", "120.000 ms", "2000.000 ms"],
            ["unmapped", "1", "6500.000 ms", "6500.000 ms"],
            ["cause 40", "1", "16.000 ms", "16.000 ms"],
        ]
    );
    // Read-backs: area 44, two of them, read 2 ms after the first landed.
    let backs = cells_of(&doc, "9. Read-backs", 0);
    assert_eq!(backs[0][2], "2");
    assert_eq!(backs[0][11], "2.000 ms");
    assert_eq!(backs[0][12], "yes");
    // Indirect arguments, contradictions, coverage, the frame's structure, the steps.
    assert_eq!(
        cells_of(&doc, "12. Indirect", 0)[0][..3],
        ["0000000000000d15", "2", "2"]
    );
    assert_eq!(
        cells_of(&doc, "14. Contradictions", 0)[0][2..5],
        ["2: the processor read it", "1", "2"]
    );
    // The key the read watch gave back is listed with its class and what that leaves open.
    let unconfirmed = cells_of(&doc, "3. What should live", 1);
    assert_eq!(unconfirmed.len(), 1);
    assert_eq!(unconfirmed[0][0], "0000000000000011 (streamed textures)");
    assert_eq!(unconfirmed[0][2..5], ["1", "1", "3"]);
    assert!(unconfirmed[0][5].contains("VICTORY_RE_READ_FORCE=1"));
    // The write-combined bit the title asked for is counted per area.
    let map = cells_of(&doc, "2. The memory map", 0);
    let of = |key: &str, column: usize| map.iter().find(|r| r[0].starts_with(key)).unwrap()[column].clone();
    assert_eq!((of("0000000000000033", 12), of("0000000000000022", 12)), ("1".to_owned(), "0".to_owned()));
    // And the map tells address space from own bytes: 33 is a range pages are mapped into.
    assert_eq!(
        (of("0000000000000033", 5), of("0000000000000033", 6), of("0000000000000033", 11)),
        ("4.00 GiB".to_owned(), "0 B".to_owned(), "1".to_owned())
    );
    let coverage = cells_of(&doc, "1. Sessions", 0);
    assert_eq!(coverage[0][6..8], ["10", "2 / 8 / 0"]);
    assert_eq!(
        (
            coverage[1][4].as_str(),
            coverage[1][5].as_str(),
            coverage[1][9].as_str()
        ),
        ("spot two", "-", "5")
    );
    assert!(doc.markdown().contains(
        "2 recorded frames in 1 sessions. 2 of them have the first recorded frame's passes"
    ));
    let steps = cells_of(&doc, "15. Totals", 0);
    assert!(steps.iter().any(
        |r| r[1] == "drop the clamps for producer program 0000000000000d15"
            && r[5] == "2 clamp passes"
    ));
    assert!(steps.iter().any(
        |r| r[1].contains("pass 000000000000b2b2") && r[5] == "2 waits and transitions of ours"
    ));
    assert!(steps[0][1].contains("0000000000000011 (streamed textures)"));
    // The chain depths: 44 and 55 share their chain to depth 2 and part at depth 3.
    let depths = cells_of(&doc, "2. The memory map", 2);
    let of = |key: &str| {
        depths
            .iter()
            .find(|r| r[0].starts_with(key))
            .unwrap()
            .clone()
    };
    assert_eq!(
        of("0000000000000044")[1..],
        ["3", "2", "2", "1", "1", "1", "3"]
    );
    assert_eq!(
        of("0000000000000022")[1..],
        ["2", "1", "1", "1", "1", "1", "1"]
    );
    // The questions: the read site of 44, and the store site the samples gave for 22.
    let questions = cells_of(&doc, "16. Open questions", 0);
    assert!(
        questions
            .iter()
            .any(|r| r[0] == "+0x5000" && r[3].contains("deferred read-back"))
    );
    assert!(
        questions
            .iter()
            .any(|r| r[0] == "+0x5200" && r[1].starts_with("0000000000000022") && r[2] == "40")
    );
}

/// A report on a session with no records says what is absent, section by section, and shows no table of zeros;
/// so does a report on no session at all.
#[test]
fn absent_records_are_said_plainly() {
    for inputs in [
        Inputs {
            sessions: vec![session("re-empty.vre", Vec::new())],
            ..Inputs::default()
        },
        Inputs::default(),
    ] {
        let doc = build(&inputs);
        let markdown = doc.markdown();
        let rows: Vec<Vec<String>> = doc
            .sections
            .iter()
            .flat_map(|s| &s.blocks)
            .filter_map(|b| {
                if let Block::Table(t) = b {
                    Some(t)
                } else {
                    None
                }
            })
            .flat_map(|t| t.rows.iter().map(|r| r.iter().map(|c| c.shown()).collect()))
            .collect();
        if inputs.sessions.is_empty() {
            assert_eq!(rows, Vec::<Vec<String>>::new());
        } else {
            // Only the gap's four rows (each saying absent) and the session's own line.
            assert_eq!(rows.len(), 5, "{rows:?}");
            assert!(
                rows[..4]
                    .iter()
                    .all(|r| r[1].starts_with("absent: ") && r[2] == "absent" && r[3] == "absent"),
                "{rows:?}"
            );
            assert_eq!(rows[4][0], "re-empty.vre");
        }
        for section in &doc.sections[1..] {
            let said = section.blocks.iter().any(|b| match b {
                Block::Absent(_) => true,
                Block::Table(t) => t.rows.is_empty() && !t.empty.is_empty(),
                Block::Text(_) => false,
            });
            assert!(
                said || section.title.starts_with("1. "),
                "{} does not say what is absent",
                section.title
            );
        }
        for said in [
            "VICTORY_RE_MEM=1",
            "VICTORY_RE_FRAME=1",
            "--threads",
            "--profile",
            "--table",
            "victory re hazards",
        ] {
            assert!(markdown.contains(said), "{said}");
        }
        assert!(
            !markdown.contains("| 0 B ") && !markdown.contains("0.000 ms"),
            "a zero is shown"
        );
    }
}

/// A session is read with the labels of the `session.toml` beside it; reports are refused inside the tree.
#[test]
fn sessions_are_loaded_and_reports_stay_outside_the_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("re-1.vre");
    let mut bytes = Vec::new();
    crate::format::write(&mut bytes, &header(1), &frame_records()).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let alone = super::load_session(&path).unwrap();
    assert_eq!(
        (
            alone.name.as_str(),
            alone.spot.as_str(),
            alone.file.records.len()
        ),
        ("re-1.vre", "", frame_records().len())
    );
    std::fs::write(
        tmp.path().join("session.toml"),
        "[session]\nspot = \"harbour\"\nscene = \"night\"\n",
    )
    .unwrap();
    let labelled = super::load_session(&path).unwrap();
    assert_eq!(
        (labelled.spot.as_str(), labelled.scene.as_str()),
        ("harbour", "night")
    );
    assert_eq!(
        super::labels("spot = \"a\"\n"),
        ("a".to_owned(), String::new())
    );
    assert_eq!(super::labels("not toml ["), (String::new(), String::new()));

    let doc = build(&Inputs {
        sessions: vec![labelled],
        ..Inputs::default()
    });
    let out = tmp.path().join("out/deeper");
    super::write(&out, &doc).unwrap();
    assert_eq!(
        std::fs::read_to_string(out.join("report.md")).unwrap(),
        doc.markdown()
    );
    assert_eq!(
        std::fs::read_to_string(out.join("report.html")).unwrap(),
        doc.html()
    );
    let inside = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target-report");
    assert_eq!(
        super::write(&inside, &doc).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(!inside.exists());
}
