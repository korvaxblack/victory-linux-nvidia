//! What the report's headline figures count: each test builds a small synthetic session in which the right
//! figure is known by construction and differs from what a wrong reading of the records gives (a frame's
//! phase, the frames an average is over, a compared span against link traffic, address space against stored
//! bytes, a step that makes a resource worse). Every record is made here: nothing of any title.

use super::*;

/// A chunk of `entry` and `kind` (an allocation's kind is the title's allocation type).
fn chunk_of(id: u32, key: u64, size: u64, parent: u32, entry: Entry, kind: u32) -> Record {
    Record::Chunk {
        id: ChunkId(id),
        frame: 0,
        key: ContextKey(key),
        entry,
        kind,
        flags: 0,
        address: 0x10_0000_0000 + u64::from(id) * 0x10_0000_0000,
        size,
        parent: ChunkId(parent),
        chain_len: 1,
        chain: [key as u32, 0, 0, 0, 0, 0],
        protection: 0x04,
    }
}

/// Frame records numbered from `first`, all recorded as play (as the layer records them): `draws` each.
fn frames(first: u32, n: u32, draws: u32) -> Vec<Record> {
    (first..first + n)
        .map(|frame| Record::Frame {
            frame,
            time_us: u64::from(frame) * 16_000,
            draws,
            submissions: 1,
            phase: Phase::Play,
            dropped: 0,
        })
        .collect()
}

fn scene(name: &str, scene: &str, records: Vec<Record>) -> Session {
    Session {
        scene: scene.into(),
        ..session(name, records)
    }
}

fn of(sessions: Vec<Session>) -> Inputs {
    Inputs {
        sessions,
        ..Inputs::default()
    }
}

/// A table's column names (with their mark) and its rows as shown.
type Shown = (Vec<String>, Vec<Vec<String>>);

/// The table of `section` whose caption starts with `caption`.
fn table_of(doc: &crate::report::Doc, section: &str, caption: &str) -> Shown {
    let section = doc.section(section).unwrap();
    let table = section
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Table(t) if t.caption.starts_with(caption) => Some(t),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no table {caption:?}"));
    (
        table
            .columns
            .iter()
            .map(|c| match c.basis {
                Some(basis) => format!("{} ({})", c.name, basis.mark()),
                None => c.name.clone(),
            })
            .collect(),
        table
            .rows
            .iter()
            .map(|row| row.iter().map(|c| c.shown()).collect())
            .collect(),
    )
}

/// The cell of the row that has a cell starting with `row`, in the column whose name starts with `column`.
fn cell(table: &Shown, row: &str, column: &str) -> String {
    let c = table
        .0
        .iter()
        .position(|name| name.starts_with(column))
        .unwrap_or_else(|| panic!("no column {column:?} in {:?}", table.0));
    let r = table
        .1
        .iter()
        .find(|r| r.iter().take(2).any(|c| c.starts_with(row)))
        .unwrap_or_else(|| panic!("no row {row:?} in {:?}", table.1));
    r[c].clone()
}

/// Defect 1. The layer records every frame as play (it has no signal of loading or cutscenes). The report
/// reads the phase off what the records do say: under 1,000 draws a frame is load; an in-world frame of a
/// session labelled `cutscene` is cutscene; a phase the producer did record (other than play) is kept.
#[test]
fn a_frames_phase_is_read_off_its_draws_and_the_sessions_scene() {
    let mut cut = frames(0, 3, 10);
    cut.extend(frames(3, 5, 2000));
    let mut play = frames(0, 2, 999);
    play.extend(frames(2, 4, 1000));
    // A producer that does record phases: they are kept whatever the draws say.
    let recorded = vec![
        Record::Frame {
            frame: 0,
            time_us: 0,
            draws: 5000,
            submissions: 1,
            phase: Phase::Load,
            dropped: 0,
        },
        Record::Frame {
            frame: 1,
            time_us: 1,
            draws: 10,
            submissions: 1,
            phase: Phase::Cutscene,
            dropped: 0,
        },
    ];
    let doc = build(&of(vec![
        scene("cut.vre", "cutscene", cut),
        scene("play.vre", "play", play),
        scene("recorded.vre", "play", recorded),
    ]));
    let table = table_of(&doc, "1. Sessions and coverage", "The sessions");
    assert_eq!(
        cell(&table, "cut.vre", "Load / play / cutscene"),
        "3 / 0 / 5"
    );
    assert_eq!(
        cell(&table, "play.vre", "Load / play / cutscene"),
        "2 / 4 / 0"
    );
    assert_eq!(
        cell(&table, "recorded.vre", "Load / play / cutscene"),
        "1 / 0 / 1"
    );
    // Derived from draws and the label, so not marked measured.
    assert!(
        table.0.iter().any(|c| c == "Load / play / cutscene (d)"),
        "{:?}",
        table.0
    );
}

/// Defect 5. A per-frame figure is over the in-world frames and the records of those frames: 98 menu frames
/// (10 draws, one of them with 50 ms of asking) and 2 in-world frames with 2 ms of asking each give 2 ms a
/// frame, not (50 + 4) / 100.
#[test]
fn a_per_frame_figure_is_over_the_in_world_frames() {
    let mut r = frames(0, 98, 10);
    r.extend(frames(98, 2, 2000));
    r.push(chunk_of(1, 0x11, MIB, 0, Entry::Committed, 0));
    r.push(access(1, 5, |a| {
        (a.asking_ns, a.gpu_read_asked_bytes, a.sent_bytes) = (50_000_000, 1 << 20, 1 << 20)
    }));
    for frame in [98, 99] {
        r.push(access(1, frame, |a| {
            (a.asking_ns, a.gpu_read_asked_bytes, a.sent_bytes) = (2_000_000, 4096, 2048)
        }));
    }
    let inputs = of(vec![scene("a.vre", "play", r)]);
    // The ledger's sums: 4 ms over 2 frames. Read over every frame (the wrong reading), 54 ms over 100.
    let data = Data::new(&inputs);
    assert_eq!(
        (
            ledger::processor(&data, &ledger::memory(&data)).mechanisms[0],
            data.world_frames
        ),
        (4_000_000, 2)
    );
    let wrong = Data::read(
        &inputs,
        Reading {
            every_frame: true,
            ..Reading::default()
        },
    );
    assert_eq!(
        (
            ledger::processor(&wrong, &ledger::memory(&wrong)).mechanisms[0],
            wrong.world_frames
        ),
        (54_000_000, 100)
    );
    let doc = build(&inputs);
    let mechanisms = table_of(&doc, "The processor ledger", "Our layer by mechanism");
    assert_eq!(cell(&mechanisms, "asking", "Time a frame"), "2.000 ms (m)");
    let areas = table_of(&doc, "The processor ledger", "Our layer by memory area");
    assert_eq!(
        cell(&areas, "0000000000000011", "Asking a frame"),
        "2.000 ms"
    );
    let gap = table_of(&doc, "The end-state gap", "Today against");
    let link = cell(&gap, "Link bytes", "Today");
    assert!(link.starts_with("2.00 KiB to the card"), "{link}");
    assert_eq!(
        cell(&gap, "Processor time a frame", "Today"),
        "2.000 ms (m)"
    );
}

/// Defect 5, the framelog: its columns are per frame over each one-second window (`victory_gpu::framelog`), so
/// the report says "a frame", and takes the in-world windows (1,000 draws a frame or more) weighted by their
/// frames: a menu window of 500 frames at 1 ms, and world windows of 50 frames at 20 ms and 150 at 40 ms,
/// give 35 ms a frame.
#[test]
fn the_framelogs_columns_are_per_frame_over_in_world_windows() {
    let mut inputs = of(vec![scene("a.vre", "play", frames(0, 4, 2000))]);
    inputs.framelog = Some(Framelog::parse(
        "at_s,frames,draws,thin_ms\n1,500,12,1\n2,50,2400,20\n3,150,2400,40\n",
    ));
    let doc = build(&inputs);
    let mechanisms = table_of(&doc, "The processor ledger", "Our layer by mechanism");
    assert_eq!(
        cell(&mechanisms, "list translation", "Time a frame"),
        "35.000 ms a frame (m)"
    );
}

/// Defect 2. What a relay landing records as a read-back's bytes is the span the flights declared (compared on
/// the card), not what crossed the link: the pieces the compare flagged are fetched, and no record counts
/// them. A megabyte of declared span a frame is shown as a span, never as link bytes, and deferring the
/// read-back is ranked by the time it removes, not by a megabyte of link traffic.
#[test]
fn a_declared_span_is_not_link_traffic() {
    let mut r = frames(0, 4, 2000);
    r.push(chunk_of(1, 0x44, 8 * MIB, 0, Entry::Committed, 0));
    for frame in 0..4 {
        r.push(access(1, frame, |a| {
            (a.cpu_written_bytes, a.sent_bytes) = (4096, 4096);
            (
                a.shader_write_declared_bytes,
                a.fetched_bytes,
                a.fetch_land_ns,
            ) = (1 << 20, 1 << 20, 100_000);
        }));
        r.push(Record::ReadBack {
            chunk: ChunkId(1),
            frame,
            time_us: 1,
            bytes: 1 << 20,
            pieces: 3,
            why: ReadBackWhy::Relay,
        });
    }
    let inputs = of(vec![scene("a.vre", "play", r)]);
    let doc = build(&inputs);
    let gap = table_of(&doc, "The end-state gap", "Today against");
    let today = cell(&gap, "Link bytes", "Today");
    assert!(today.contains("back: not recorded"), "{today}");
    assert!(!today.contains("1.00 MiB back"), "{today}");
    // Section 9 shows the megabyte as the span handed back, and says what the link carried is not recorded.
    let backs = table_of(&doc, "9. Read-backs", "Areas shaders write");
    assert_eq!(
        cell(
            &backs,
            "0000000000000044",
            "Span handed back a frame, relay"
        ),
        "1.00 MiB"
    );
    assert_eq!(
        cell(&backs, "0000000000000044", "Bytes over the link a frame"),
        "not recorded"
    );
    assert_eq!(
        cell(&backs, "0000000000000044", "Fetch and landing time a frame"),
        "0.100 ms"
    );
    // The step: mixed (written, shader-written), nothing seen to consume the read-back. It removes the fetch
    // and landing time; no column of the ranking counts the span as link bytes.
    let steps = table_of(
        &doc,
        "15. Totals and ranked recommendations",
        "Each candidate change",
    );
    assert_eq!(
        cell(&steps, "defer the read-back", "Processor time removed"),
        "0.100 ms"
    );
    assert_eq!(
        cell(&steps, "defer the read-back", "Link bytes a frame, back"),
        "not recorded"
    );
    assert_eq!(
        cell(
            &steps,
            "defer the read-back",
            "Span no longer handed back a frame"
        ),
        "1.00 MiB"
    );
    let (ranked, link) = {
        let data = Data::new(&inputs);
        let memory = ledger::memory(&data);
        let processor = ledger::processor(&data, &memory);
        ledger::steps(&data, &memory, &processor)
    };
    // 4,096 bytes a frame go up and stay (the area is mixed): no link gap, so the step's score is its share
    // of the removable time alone, and the megabyte a frame is its span, not link bytes.
    assert_eq!(
        (
            link.up,
            link.up_target,
            link.span_back,
            link.span_back_target
        ),
        (4 * 4096, 4 * 4096, 4 << 20, 0)
    );
    assert_eq!(ranked.len(), 1);
    assert!(
        ranked[0].what.starts_with("defer the read-back"),
        "{ranked:?}"
    );
    assert_eq!(
        (ranked[0].link_up, ranked[0].span_back, ranked[0].score),
        (0, 4 << 20, 1.0)
    );
}

/// Defect 3. The memory ledger counts bytes a chunk holds itself, once: physical pages and committed private
/// memory. A reservation, and a range physical pages are mapped into, hold none of their own (the range's
/// bytes are the pages'); a chunk inside another adds nothing. Here the title holds 4 GiB of physical pages
/// shown through a 16 GiB range (mapped as it is made, remapped later), a 2 GiB commit in an 8 GiB
/// reservation, and a heap with a placed buffer in the commit: 6 GiB, not 16 + 8 + 4 (or more).
#[test]
fn memory_is_the_bytes_a_chunk_holds_itself_not_address_space() {
    const COMMIT: u32 = 0x1000;
    const RESERVE: u32 = 0x2000;
    let mut r = frames(0, 4, 2000);
    let map = |frame, source| Record::Map {
        chunk: ChunkId(2),
        frame,
        kind: MapKind::Map,
        address: 0,
        length: 4 * GIB,
        source: ChunkId(source),
        count: 1,
    };
    r.extend([
        chunk_of(1, 0xA1, 4 * GIB, 0, Entry::PhysicalPages, 0),
        // The range the pages are shown in: the title asks for it committed, and maps the pages over it.
        chunk_of(2, 0xA2, 16 * GIB, 0, Entry::VirtualAlloc, COMMIT | RESERVE),
        map(0, 1),
        map(2, 1),
        chunk_of(3, 0xA3, 8 * GIB, 0, Entry::VirtualAlloc, RESERVE),
        chunk_of(4, 0xA4, 2 * GIB, 3, Entry::VirtualAlloc, COMMIT),
        chunk_of(5, 0xA5, GIB, 4, Entry::Heap, 0),
        chunk_of(6, 0xA6, GIB / 2, 5, Entry::Placed, 0),
        // The card reads the range and the placed buffer; each has a copy on the card.
        made(2, 0, CopyPlace::CardCopy, GIB),
        made(6, 0, CopyPlace::CardCopy, GIB / 2),
        access(2, 1, |a| (a.cpu_written_bytes, a.sent_bytes) = (4096, 4096)),
        access(6, 1, |a| (a.cpu_written_bytes, a.sent_bytes) = (4096, 4096)),
    ]);
    let inputs = of(vec![scene("a.vre", "play", r)]);
    let data = Data::new(&inputs);
    let memory = ledger::memory(&data);
    assert_eq!(
        memory.pc_today,
        6 * GIB,
        "PC memory today: the pages and the commit"
    );
    assert_eq!(memory.card_today, GIB + GIB / 2);
    // Area by area: the bytes it holds itself, and its address span.
    let held = |key: u64| {
        let row = memory
            .rows
            .iter()
            .find(|r| r.area == Some(ContextKey(key)))
            .unwrap();
        (row.held.own, row.held.span)
    };
    assert_eq!(held(0xA1), (4 * GIB, 4 * GIB), "the pages");
    assert_eq!(held(0xA2), (0, 16 * GIB), "the range that shows them");
    assert_eq!(held(0xA3), (0, 8 * GIB), "the reservation");
    assert_eq!(held(0xA4), (2 * GIB, 2 * GIB), "the commit in it");
    assert_eq!(held(0xA5), (0, GIB), "the heap in the commit");
    assert_eq!(held(0xA6), (0, GIB / 2), "the buffer in the heap");
    // The range is class 3 (written, read by the card, remapped). Its target keeps its card copy and moves no
    // address space onto the card; the pages stay in their own row. Nothing is stored that is not held today.
    let range = memory
        .rows
        .iter()
        .find(|r| r.area == Some(ContextKey(0xA2)))
        .unwrap();
    assert_eq!(range.class, Class::CpuWritesCardReadsRemapped);
    assert_eq!(
        (
            range.pc_today,
            range.pc_target,
            range.card_today,
            range.card_target
        ),
        (0, 0, GIB, GIB)
    );
    assert_eq!(
        (memory.pc_target, memory.card_target),
        (6 * GIB, GIB + GIB / 2)
    );
    // The wrong reading (every chunk that lies in no other holds its range): 4 + 16 + 8 GiB of "PC memory",
    // and a target that puts the range's 16 GiB of address space on the card.
    let wrong = Data::read(
        &inputs,
        Reading {
            address_space: true,
            ..Reading::default()
        },
    );
    let counted = ledger::memory(&wrong);
    assert_eq!(
        (counted.pc_today, counted.card_target),
        (28 * GIB, 16 * GIB + GIB / 2)
    );
    let doc = build(&inputs);
    let totals = table_of(&doc, "The memory ledger", "Totals");
    assert_eq!(cell(&totals, "PC memory", "Today"), "6.00 GiB (d)");
    assert_eq!(
        cell(&totals, "Card memory", "Stored-once target"),
        "1.50 GiB"
    );
    let rows = table_of(&doc, "The memory ledger", "Copies of each byte");
    assert_eq!(cell(&rows, "00000000000000a2", "Own bytes"), "0 B");
    assert_eq!(cell(&rows, "00000000000000a2", "Address span"), "16.00 GiB");
}

/// Defect 3, the model's controls: a chunk that holds bytes of its own is counted when its parent is a plain
/// reservation, and is not when its parent already holds them (the same range committed again).
#[test]
fn a_commit_counts_once() {
    const COMMIT: u32 = 0x1000;
    const RESERVE: u32 = 0x2000;
    let mut r = frames(0, 2, 2000);
    r.extend([
        chunk_of(1, 0xB1, 8 * GIB, 0, Entry::VirtualAlloc, RESERVE),
        chunk_of(2, 0xB2, GIB, 1, Entry::VirtualAlloc, COMMIT),
        // The same range committed again: nothing new is held.
        chunk_of(3, 0xB2, GIB, 2, Entry::VirtualAlloc, COMMIT),
        chunk_of(4, 0xB4, 3 * GIB, 0, Entry::VirtualAlloc, COMMIT | RESERVE),
    ]);
    let inputs = of(vec![scene("a.vre", "play", r)]);
    let memory = ledger::memory(&Data::new(&inputs));
    assert_eq!(memory.pc_today, 4 * GIB);
}

/// The audit's finding of the same kind. The layer attributes an access to the innermost chunk at the address,
/// and a host copy to the chunk at the copy's start: a heap whose buffers the card reads gets the copy's
/// bytes and no Access record, so its key is class 5, "not read by the card". The report must not take that
/// as "the card does not use it": no step frees its card copy, and it is not listed as held without use.
/// Physical pages likewise: no access can name them, and they are used through the ranges that show them. A
/// class 5 area with nothing inside it keeps its step.
#[test]
fn an_area_used_through_others_is_not_unused() {
    let mut r = frames(0, 4, 2000);
    r.extend([
        chunk_of(1, 0xD1, GIB, 0, Entry::Heap, 0),
        chunk_of(2, 0xD2, GIB / 2, 1, Entry::Placed, 0),
        made(1, 0, CopyPlace::CpuSide, GIB),
        made(1, 0, CopyPlace::CardCopy, GIB),
        access(2, 1, |a| (a.cpu_written_bytes, a.sent_bytes) = (4096, 4096)),
        // Pages shown in a range the card reads.
        chunk_of(3, 0xD3, GIB, 0, Entry::PhysicalPages, 0),
        chunk_of(4, 0xD4, 4 * GIB, 0, Entry::VirtualAlloc, 0x2000),
        Record::Map {
            chunk: ChunkId(4),
            frame: 0,
            kind: MapKind::Map,
            address: 0,
            length: GIB,
            source: ChunkId(3),
            count: 1,
        },
        access(4, 1, |a| a.sent_bytes = 4096),
        // Memory nothing uses, with a copy on the card.
        chunk_of(5, 0xD5, GIB, 0, Entry::Committed, 0),
        made(5, 0, CopyPlace::CardCopy, GIB),
    ]);
    let inputs = of(vec![scene("a.vre", "play", r)]);
    let data = Data::new(&inputs);
    assert_eq!(data.verdicts.class(ContextKey(0xD1)), Class::NotReadByCard);
    assert_eq!(data.verdicts.class(ContextKey(0xD3)), Class::NotReadByCard);
    assert_eq!(data.through, [ContextKey(0xD1), ContextKey(0xD3)].into());
    let memory = ledger::memory(&data);
    let row = |key: u64| {
        memory
            .rows
            .iter()
            .find(|r| r.area == Some(ContextKey(key)))
            .unwrap()
    };
    // The heap and the pages: as today. The unused area: its card copy goes.
    assert_eq!((row(0xD1).pc_target, row(0xD1).card_target), (2 * GIB, GIB));
    assert_eq!((row(0xD3).pc_target, row(0xD3).card_target), (GIB, 0));
    assert_eq!((row(0xD5).pc_target, row(0xD5).card_target), (GIB, 0));
    let steps = |data: &Data| -> Vec<String> {
        let memory = ledger::memory(data);
        let processor = ledger::processor(data, &memory);
        ledger::steps(data, &memory, &processor)
            .0
            .into_iter()
            .map(|s| s.what)
            .collect()
    };
    let listed = steps(&data);
    assert!(
        listed
            .iter()
            .any(|s| s.contains("00000000000000d5") && s.contains("class 5")),
        "{listed:?}"
    );
    assert!(
        listed.iter().all(|s| !s.contains("00000000000000d1")),
        "{listed:?}"
    );
    let views = ledger::card_views(&data, &memory);
    let unused: Vec<_> = views[1]
        .holders
        .iter()
        .filter(|h| !h.used)
        .map(|h| h.area)
        .collect();
    assert_eq!(unused, [Some(ContextKey(0xD5))]);
    // The wrong reading (a container judged alone) frees the heap's card copy.
    let wrong = Data::read(
        &inputs,
        Reading {
            containers_alone: true,
            ..Reading::default()
        },
    );
    let listed = steps(&wrong);
    assert!(
        listed
            .iter()
            .any(|s| s.contains("00000000000000d1") && s.contains("class 5")),
        "{listed:?}"
    );
}

/// Defect 4. A step is a candidate only if the card can hold what it puts there, and a step that makes one
/// resource worse is never ranked above one that makes none worse. Area C1 (40 GiB the processor writes and
/// the card reads, no card copy) would put 40 GiB on a 32 GiB card: not a candidate. Area C2 (2 GiB, the
/// same) grows card memory by 2 GiB to free 2 GiB of PC memory: listed, said to make card memory worse, and
/// ranked below C3, which frees copies and worsens nothing.
#[test]
fn a_step_that_makes_a_resource_worse_does_not_lead() {
    let mut r = frames(0, 4, 2000);
    r.extend([
        chunk_of(1, 0xC1, 40 * GIB, 0, Entry::Committed, 0),
        chunk_of(2, 0xC2, 2 * GIB, 0, Entry::Committed, 0),
        chunk_of(3, 0xC3, GIB, 0, Entry::Committed, 0),
        made(3, 0, CopyPlace::CpuSide, GIB / 4),
        made(3, 0, CopyPlace::CardCopy, GIB),
    ]);
    for id in 1..=3 {
        r.push(access(id, 1, |a| {
            (a.cpu_written_bytes, a.sent_bytes, a.send_ns) = (4096, 4096, 1000)
        }));
    }
    let inputs = of(vec![scene("a.vre", "play", r)]);
    let doc = build(&inputs);
    let steps = table_of(
        &doc,
        "15. Totals and ranked recommendations",
        "Each candidate change",
    );
    let change = steps.0.iter().position(|c| c == "Change").unwrap();
    let ranked: Vec<&str> = steps.1.iter().map(|r| r[change].as_str()).collect();
    assert!(
        ranked.iter().all(|what| !what.contains("00000000000000c1")),
        "a step past the card's size is ranked: {ranked:?}"
    );
    let at = |key: &str| {
        ranked
            .iter()
            .position(|what| what.contains(key))
            .unwrap_or_else(|| panic!("{key} is not ranked: {ranked:?}"))
    };
    assert!(
        at("00000000000000c3") < at("00000000000000c2"),
        "{ranked:?}"
    );
    // No step is listed as closing the card-memory gap unless it frees card memory, and the one that is not
    // a candidate closes no gap.
    let gap = table_of(&doc, "The end-state gap", "Today against");
    let closes = cell(&gap, "Card memory", "The ranked steps");
    assert!(
        !closes.contains("00000000000000c1") && !closes.contains("00000000000000c2"),
        "{closes}"
    );
    let closes = cell(&gap, "PC memory", "The ranked steps");
    assert!(!closes.contains("00000000000000c1"), "{closes}");
    // C2 does free PC memory: it is listed there, after C3, with what it costs.
    assert!(
        closes.starts_with("1. place area 00000000000000c3")
            && closes.contains("c2 as class 2")
            && closes.contains("(but card memory grows by 2.00 GiB)"),
        "{closes}"
    );
    assert_eq!(
        cell(&steps, "place area 00000000000000c2", "Makes worse"),
        "card memory grows by 2.00 GiB"
    );
    assert_eq!(
        cell(&steps, "place area 00000000000000c3", "Makes worse"),
        "nothing"
    );
    // The one the card cannot hold is shown apart, with the reason.
    let refused = table_of(
        &doc,
        "15. Totals and ranked recommendations",
        "Not candidates",
    );
    let why = cell(
        &refused,
        "place area 00000000000000c1",
        "Why it is not a candidate",
    );
    assert!(
        why.contains("40.00 GiB more on the card") && why.contains("32.00 GiB"),
        "{why}"
    );

    // The ledger: C2 frees more than C3 by its score, and is ranked after it all the same (ranking by the
    // score alone, the wrong order, would lead with C2); C1 has no score, removes no time and saves no link
    // bytes.
    let ranked = |inputs: &Inputs| {
        let data = Data::new(inputs);
        let memory = ledger::memory(&data);
        let processor = ledger::processor(&data, &memory);
        (ledger::steps(&data, &memory, &processor).0, processor)
    };
    let (listed, processor) = ranked(&inputs);
    let step = |key: &str| listed.iter().find(|s| s.what.contains(key)).unwrap();
    let order: Vec<bool> = listed.iter().map(|s| s.candidate()).collect();
    assert_eq!(order, [true, true, false]);
    assert!(
        step("c2").score > step("c3").score,
        "{} {}",
        step("c2").score,
        step("c3").score
    );
    assert!(listed[0].what.contains("c3") && listed[0].worse.is_empty());
    assert_eq!(
        (step("c1").score, step("c1").nanos, step("c1").link_up),
        (0.0, [0; 6], 0)
    );
    assert_eq!(
        (step("c1").card, step("c1").pc),
        (-40 * i128::from(GIB), 40 * i128::from(GIB))
    );
    // Only the candidates' time is removable: 1,000 ns of sends each for C2 and C3.
    assert_eq!(processor.removable_total(), 2000);

    // The card's size is an input: on a 64 GiB card C1 is a candidate, and still ranked after C3.
    let larger = Inputs {
        card: Some(64 * GIB),
        ..of(inputs.sessions.clone())
    };
    let (listed, processor) = ranked(&larger);
    assert!(listed.iter().all(|s| s.candidate()));
    assert!(
        listed[0].what.contains("c3"),
        "{:?}",
        listed.iter().map(|s| &s.what).collect::<Vec<_>>()
    );
    assert_eq!(processor.removable_total(), 3000);
    // And with the driver's budget in a framelog (16 GiB) and no size given, C1 is refused against that.
    let mut logged = of(inputs.sessions.clone());
    logged.framelog = Some(Framelog::parse("vram_budget_mb\n16384\n"));
    let memory = ledger::memory(&Data::new(&logged));
    assert_eq!(memory.card_size, 16 * GIB);
    assert!(memory.refused.contains_key(&ContextKey(0xC1)) && memory.refused.len() == 1);
}

/// The audit's second finding. Card memory today is the HostCopy records' sum, and the hooks make one only for
/// a refresh copy (its CPU side or BAR window, and its card copy): the report names the places no record of
/// the sessions fills and says its card figures are a lower bound, with the driver's figure beside them where a
/// framelog gives it. With every place named it says nothing of the kind.
#[test]
fn the_report_says_which_places_its_card_memory_covers() {
    let mut r = frames(0, 2, 2000);
    r.extend([
        chunk_of(1, 0xE1, GIB, 0, Entry::Committed, 0),
        made(1, 0, CopyPlace::CpuSide, GIB),
        made(1, 0, CopyPlace::CardCopy, GIB),
    ]);
    let mut inputs = of(vec![scene("a.vre", "play", r.clone())]);
    inputs.framelog = Some(Framelog::parse("vram_used_mb\n20480\n10240\n"));
    let markdown = build(&inputs).markdown();
    assert!(
        markdown.contains(
            "No HostCopy record of these sessions names these places: BAR window; staging; host texture; pool \
             piece; target, own memory; target, shared pages; twin; upload or scratch; read-back buffer; snapshot."
        ),
        "{markdown}"
    );
    assert!(markdown.contains("are a lower bound"));
    assert!(markdown.contains("(the framelog's vram_used_mb) reaches 20.00 GiB; the copies recorded here are 1.00 GiB of it."));
    // Every place named: no such paragraph.
    r.extend(
        crate::report::data::PLACES
            .iter()
            .map(|place| made(1, 0, *place, MIB)),
    );
    let markdown = build(&of(vec![scene("a.vre", "play", r)])).markdown();
    assert!(!markdown.contains("No HostCopy record of these sessions names"));
}

/// The link back, measured. A recorder that counts what it copies from the card's memory into PC memory writes
/// ReadBack records of the kind link back, by chunk and frame. The report's link-back figures are those bytes
/// (not the declared span, a megabyte a frame here), over the in-world frames of the sessions that hold such
/// records; a session recorded before the recorder counted them is "not recorded" and in no link-back figure.
#[test]
fn link_bytes_back_are_the_link_back_records() {
    let link = |chunk: u32, frame: u32, bytes: u32| Record::ReadBack {
        chunk: ChunkId(chunk),
        frame,
        time_us: 1,
        bytes,
        pieces: 1,
        why: ReadBackWhy::LinkBack,
    };
    // Two menu frames, then four in the world. Area 44: written, sent, shader-written; a megabyte of
    // declared span a frame, of which the card's compare had 64 KiB fetched.
    let session = |counted: bool| {
        let mut r = frames(0, 2, 10);
        r.extend(frames(2, 4, 2000));
        r.push(chunk_of(1, 0x44, 8 * MIB, 0, Entry::Committed, 0));
        for frame in 0..6 {
            r.push(access(1, frame, |a| {
                (a.cpu_written_bytes, a.sent_bytes) = (4096, 4096);
                (a.shader_write_declared_bytes, a.fetched_bytes, a.fetch_land_ns) =
                    (1 << 20, 1 << 20, 100_000);
            }));
            r.push(Record::ReadBack {
                chunk: ChunkId(1),
                frame,
                time_us: 1,
                bytes: 1 << 20,
                pieces: 3,
                why: ReadBackWhy::Relay,
            });
            if counted {
                // In a menu frame a whole megabyte comes back: in no per-frame figure. In the world 64 KiB
                // a frame, and in one frame 4,096 bytes that lie in no chunk.
                r.push(link(1, frame, if frame < 2 { 1 << 20 } else { 65536 }));
                r.push(link(0, frame, if frame == 3 { 4096 } else { 0 }));
            }
        }
        r
    };
    let inputs = of(vec![scene("new.vre", "play", session(true))]);
    let data = Data::new(&inputs);
    let counted = data.link_back.clone().unwrap();
    assert_eq!((counted.sessions, counted.frames, counted.total), (1, 4, 4 * 65536 + 4096));
    assert_eq!((counted.of(ContextKey(0x44)), counted.bytes[&None]), (4 * 65536, 4096));
    let memory = ledger::memory(&data);
    let processor = ledger::processor(&data, &memory);
    let (steps, link) = ledger::steps(&data, &memory, &processor);
    // Today 4 x 64 KiB + 4,096; the target keeps what lies in no chunk (nothing says who reads it).
    assert_eq!(
        link.back,
        Some(ledger::Back { bytes: 4 * 65536 + 4096, target: 4096, frames: 4, sessions: 1 })
    );
    assert_eq!(link.span_back, 4 << 20);
    // The step is ranked by the bytes it stops and the time it removes: all of both.
    assert!(steps[0].what.starts_with("defer the read-back"));
    assert_eq!((steps[0].link_back, steps[0].span_back, steps[0].score), (4 * 65536, 4 << 20, 2.0));
    let doc = build(&inputs);
    let gap = table_of(&doc, "The end-state gap", "Today against");
    assert_eq!(cell(&gap, "Link bytes", "Today"), "4.00 KiB to the card; back: at least 65.00 KiB (m)");
    assert_eq!(cell(&gap, "Link bytes", "Stored-once"), "4.00 KiB to the card; back: 1.00 KiB (d)");
    assert_eq!(cell(&gap, "Link bytes", "Gap"), "0 B to the card; back: 64.00 KiB (d)");
    assert!(cell(&gap, "Link bytes", "The ranked steps").starts_with("1. defer the read-back"));
    let backs = table_of(&doc, "9. Read-backs", "Areas shaders write");
    assert_eq!(cell(&backs, "0000000000000044", "Bytes over the link a frame"), "64.00 KiB");
    assert_eq!(cell(&backs, "0000000000000044", "Span handed back a frame, relay"), "1.00 MiB");
    let ranked = table_of(&doc, "15. Totals and ranked recommendations", "Each candidate change");
    assert_eq!(cell(&ranked, "defer the read-back", "Link bytes a frame, back"), "64.00 KiB");
    assert_eq!(cell(&ranked, "defer the read-back", "Span no longer handed back a frame"), "1.00 MiB");

    // A session from before the count, alone: not recorded, and the step's score is its time alone.
    let before = of(vec![scene("old.vre", "play", session(false))]);
    let data = Data::new(&before);
    assert_eq!(data.link_back, None);
    let doc = build(&before);
    let gap = table_of(&doc, "The end-state gap", "Today against");
    assert_eq!(cell(&gap, "Link bytes", "Today"), "4.00 KiB to the card; back: not recorded (m)");
    let backs = table_of(&doc, "9. Read-backs", "Areas shaders write");
    assert_eq!(cell(&backs, "0000000000000044", "Bytes over the link a frame"), "not recorded");

    // Both: the figure is the counting session's, over its four frames, not diluted by the other's.
    let both = of(vec![
        scene("old.vre", "play", session(false)),
        scene("new.vre", "play", session(true)),
    ]);
    let data = Data::new(&both);
    let counted = data.link_back.clone().unwrap();
    assert_eq!((data.world_frames, counted.sessions, counted.frames), (8, 1, 4));
    let doc = build(&both);
    let gap = table_of(&doc, "The end-state gap", "Today against");
    assert_eq!(cell(&gap, "Link bytes", "Today"), "4.00 KiB to the card; back: at least 65.00 KiB (m)");
    assert!(doc.markdown().contains("over the 4 frames of the 1 of 2 sessions whose recorder counted them"));
}
