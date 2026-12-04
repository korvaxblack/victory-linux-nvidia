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
    Session { scene: scene.into(), ..session(name, records) }
}

fn of(sessions: Vec<Session>) -> Inputs {
    Inputs { sessions, ..Inputs::default() }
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
        table.rows.iter().map(|row| row.iter().map(|c| c.shown()).collect()).collect(),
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
        Record::Frame { frame: 0, time_us: 0, draws: 5000, submissions: 1, phase: Phase::Load, dropped: 0 },
        Record::Frame { frame: 1, time_us: 1, draws: 10, submissions: 1, phase: Phase::Cutscene, dropped: 0 },
    ];
    let doc = build(&of(vec![
        scene("cut.vre", "cutscene", cut),
        scene("play.vre", "play", play),
        scene("recorded.vre", "play", recorded),
    ]));
    let table = table_of(&doc, "1. Sessions and coverage", "The sessions");
    assert_eq!(cell(&table, "cut.vre", "Load / play / cutscene"), "3 / 0 / 5");
    assert_eq!(cell(&table, "play.vre", "Load / play / cutscene"), "2 / 4 / 0");
    assert_eq!(cell(&table, "recorded.vre", "Load / play / cutscene"), "1 / 0 / 1");
    // Derived from draws and the label, so not marked measured.
    assert!(table.0.iter().any(|c| c == "Load / play / cutscene (d)"), "{:?}", table.0);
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
        (ledger::processor(&data).mechanisms[0], data.world_frames),
        (4_000_000, 2)
    );
    let wrong = Data::read(&inputs, Reading { every_frame: true });
    assert_eq!(
        (ledger::processor(&wrong).mechanisms[0], wrong.world_frames),
        (54_000_000, 100)
    );
    let doc = build(&inputs);
    let mechanisms = table_of(&doc, "The processor ledger", "Our layer by mechanism");
    assert_eq!(cell(&mechanisms, "asking", "Time a frame"), "2.000 ms (m)");
    let areas = table_of(&doc, "The processor ledger", "Our layer by memory area");
    assert_eq!(cell(&areas, "0000000000000011", "Asking a frame"), "2.000 ms");
    let gap = table_of(&doc, "The end-state gap", "Today against");
    let link = cell(&gap, "Link bytes", "Today");
    assert!(link.starts_with("2.00 KiB to the card"), "{link}");
    assert_eq!(cell(&gap, "Processor time a frame", "Today"), "2.000 ms (m)");
}

/// Defect 5, the framelog: its columns are per frame over each one-second window (`victory_gpu::framelog`), so
/// the report says "a frame", and takes the in-world windows (1,000 draws a frame or more) weighted by their
/// frames: a menu window of 500 frames at 1 ms, and world windows of 50 frames at 20 ms and 150 at 40 ms,
/// give 35 ms a frame.
#[test]
fn the_framelogs_columns_are_per_frame_over_in_world_windows() {
    let mut inputs = of(vec![scene("a.vre", "play", frames(0, 4, 2000))]);
    inputs.framelog =
        Some(Framelog::parse("at_s,frames,draws,thin_ms\n1,500,12,1\n2,50,2400,20\n3,150,2400,40\n"));
    let doc = build(&inputs);
    let mechanisms = table_of(&doc, "The processor ledger", "Our layer by mechanism");
    assert_eq!(cell(&mechanisms, "list translation", "Time a frame"), "35.000 ms a frame (m)");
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
            (a.shader_write_declared_bytes, a.fetched_bytes, a.fetch_land_ns) = (1 << 20, 1 << 20, 100_000);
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
    assert_eq!(cell(&backs, "0000000000000044", "Span handed back a frame, relay"), "1.00 MiB");
    assert_eq!(cell(&backs, "0000000000000044", "Bytes over the link a frame"), "not recorded");
    assert_eq!(cell(&backs, "0000000000000044", "Fetch and landing time a frame"), "0.100 ms");
    // The step: mixed (written, shader-written), nothing seen to consume the read-back. It removes the fetch
    // and landing time; no column of the ranking counts the span as link bytes.
    let steps = table_of(&doc, "15. Totals and ranked recommendations", "Each candidate change");
    assert_eq!(cell(&steps, "defer the read-back", "Processor time removed"), "0.100 ms");
    assert!(!steps.0.iter().any(|c| c.starts_with("Link bytes a frame, back")), "{:?}", steps.0);
    assert_eq!(cell(&steps, "defer the read-back", "Span no longer handed back a frame"), "1.00 MiB");
    let (ranked, link) = {
        let data = Data::new(&inputs);
        let memory = ledger::memory(&data);
        let processor = ledger::processor(&data);
        ledger::steps(&data, &memory, &processor)
    };
    // 4,096 bytes a frame go up and stay (the area is mixed): no link gap, so the step's score is its share
    // of the removable time alone, and the megabyte a frame is its span, not link bytes.
    assert_eq!((link.up, link.up_target, link.span_back, link.span_back_target), (4 * 4096, 4 * 4096, 4 << 20, 0));
    assert_eq!(ranked.len(), 1);
    assert!(ranked[0].what.starts_with("defer the read-back"), "{ranked:?}");
    assert_eq!((ranked[0].link_up, ranked[0].span_back, ranked[0].score), (0, 4 << 20, 1.0));
}

