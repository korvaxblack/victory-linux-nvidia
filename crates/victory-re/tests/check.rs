//! One synthetic run through the seam, in a process of its own (the run's writer starts once a process), played
//! three times: without a table, with check mode on a table made from the first playing, and with check mode on
//! a table that mislabels a written area as card-only.
//!
//! What it proves:
//! - **One frame number for everything.** Each present gives exactly one Frame record, its numbers rise by one,
//!   and every record made during a frame carries the number of the Frame record that follows it.
//! - **Check mode places nothing.** With a table and no contradiction, the record stream equals the run's
//!   without the table; with contradictions, it equals it apart from the Contradiction records (type 30).
//! - **The negative control.** The mislabelled table gives contradictions, for the mislabelled key and for the
//!   rule the write breaks, and for nothing else.

use victory_re::check::{Rule, Session};
use victory_re::classify::{Class, classify};
use victory_re::table::Table;
use victory_re::{Access, ChunkId, ContextKey, Entry, Phase, Record, ViewAs};

/// The keys of the run's three areas: written by the processor and read by the card; read by the card alone;
/// never read by the card.
const WRITTEN: u64 = 0x2222;
const CARD: u64 = 0x1111;
const PLAIN: u64 = 0x5555;
const PRESENTS: u32 = 6;

fn chunk(id: u32, key: u64) -> Record {
    Record::Chunk {
        id: ChunkId(id),
        frame: victory_re::current_frame(),
        key: ContextKey(key),
        entry: Entry::VirtualAlloc,
        kind: 0,
        flags: 0,
        address: 0x1_0000_0000 + u64::from(id) * 0x10_0000,
        size: 0x10_0000,
        parent: ChunkId(0),
        chain_len: 0,
        chain: [0; 6],
        protection: 4,
    }
}

fn access(id: u32, f: impl FnOnce(&mut Access)) -> Record {
    let mut a = Access {
        chunk: ChunkId(id),
        frame: victory_re::current_frame(),
        ..Access::default()
    };
    f(&mut a);
    Record::Access(a)
}

/// The run: three chunks made in its first frame, then every frame the first written and asked for, the second
/// asked for, the third written; a view of the first in the second frame. Each frame ends with a present. Chunk
/// numbers start at `ids`. Returns what was put, with the Frame record each present should give.
fn play(ids: u32) -> Vec<Record> {
    let mut all = Vec::new();
    fn put_in(all: &mut Vec<Record>, record: Record) {
        victory_re::put(&record);
        all.push(record);
    }
    for present in 0..PRESENTS {
        if present == 0 {
            for (id, key) in [(1, WRITTEN), (2, CARD), (3, PLAIN)] {
                put_in(&mut all, chunk(ids + id, key));
            }
        }
        if present == 1 {
            put_in(&mut all, Record::View {
                chunk: ChunkId(ids + 1),
                frame: victory_re::current_frame(),
                view: ViewAs::Vertex,
            });
        }
        put_in(&mut all, access(ids + 1, |a| {
            (a.cpu_written_bytes, a.gpu_read_asked_bytes, a.askings) = (4096, 0x10_0000, 1)
        }));
        put_in(&mut all, access(ids + 2, |a| a.gpu_read_asked_bytes = 0x10_0000));
        put_in(&mut all, access(ids + 3, |a| a.cpu_written_bytes = 64));
        let (frame, time_us) = (victory_re::current_frame(), u64::from(present) * 16_000);
        victory_re::frame_stats(100 + present, 3, Phase::Play);
        victory_re::frame(time_us);
        all.push(Record::Frame { frame, time_us, draws: 100 + present, submissions: 3, phase: Phase::Play, dropped: 0 });
    }
    all
}

/// A record's frame number, for those that carry one.
fn frame_of(record: &Record) -> Option<u32> {
    match *record {
        Record::Chunk { frame, .. } | Record::View { frame, .. } | Record::Contradiction { frame, .. } => {
            Some(frame)
        }
        Record::Access(a) => Some(a.frame),
        _ => None,
    }
}

/// `record` as the first playing would hold it: frames counted from the playing's first, chunks from its first.
fn rebased(record: &Record, frames: u32, ids: u32) -> Record {
    let id = |c: ChunkId| ChunkId(c.0 - ids);
    match *record {
        Record::Frame { frame, time_us, draws, submissions, phase, dropped } => {
            Record::Frame { frame: frame - frames, time_us, draws, submissions, phase, dropped }
        }
        Record::Chunk {
            id: chunk,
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
        } => Record::Chunk {
            id: id(chunk),
            frame: frame - frames,
            key,
            entry,
            kind,
            flags,
            address: address - u64::from(ids) * 0x10_0000,
            size,
            parent,
            chain_len,
            chain,
            protection,
        },
        Record::View { chunk, frame, view } => Record::View { chunk: id(chunk), frame: frame - frames, view },
        Record::Access(a) => Record::Access(Access { chunk: id(a.chunk), frame: a.frame - frames, ..a }),
        other => other,
    }
}

#[test]
fn check_mode_adds_contradictions_and_changes_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("run");
    victory_re::start(&dir).unwrap();

    // Without a table.
    let first = play(0);
    // With a table made from that playing.
    let verdicts = classify(&[&first]);
    assert_eq!(
        [WRITTEN, CARD, PLAIN].map(|key| verdicts.class(ContextKey(key))),
        [Class::CpuWritesCardReads, Class::CardOnly, Class::NotReadByCard]
    );
    let clean = Table::from_verdicts(&[0; 16], &verdicts);
    let clean: &'static Session = Box::leak(Box::new(Session::new(&clean, victory_re::put_quiet)));
    victory_re::subscribe(clean);
    let second = play(100);
    assert_eq!(clean.counts().0, [0; 8], "a table is clean against the run it was made from");

    // With a table that calls the written area card-only.
    let mut wrong = Table::from_verdicts(&[0; 16], &verdicts);
    let row = wrong.keys.iter_mut().find(|row| row.key().0 == WRITTEN).unwrap();
    row.class = Class::CardOnly as u8;
    let wrong: &'static Session = Box::leak(Box::new(Session::new(&wrong, victory_re::put_quiet)));
    victory_re::subscribe(wrong);
    let third = play(200);
    victory_re::finish().unwrap();

    let path = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    let file = victory_re::format::read(&path).unwrap();
    assert_eq!((file.skipped, file.truncated, file.dropped()), (0, 0, 0));

    // One frame number for everything: a Frame record a present, numbered in a row; and every record carries
    // the number of the Frame record that follows it.
    let frames: Vec<u32> = file
        .records
        .iter()
        .filter_map(|r| match r {
            Record::Frame { frame, .. } => Some(*frame),
            _ => None,
        })
        .collect();
    assert_eq!(frames, (0..3 * PRESENTS).collect::<Vec<_>>());
    let mut pending: Vec<u32> = Vec::new();
    let mut carried = 0;
    for record in &file.records {
        match record {
            Record::Frame { frame, .. } => {
                assert!(pending.iter().all(|f| f == frame), "frame {frame}: its records say {pending:?}");
                carried += pending.len();
                pending.clear();
            }
            other => pending.extend(frame_of(other)),
        }
    }
    assert!(pending.is_empty() && carried > 60, "{carried}");

    let is_contradiction = |r: &&Record| matches!(r, Record::Contradiction { .. });
    let rest_of = |records: &[Record]| -> Vec<Record> {
        records.iter().filter(|r| !is_contradiction(r)).copied().collect()
    };
    // The three playings, apart.
    let playing = |n: u32| -> Vec<Record> {
        let (from, to) = (n * PRESENTS, (n + 1) * PRESENTS);
        let mut at = 0;
        let mut out = Vec::new();
        for record in &file.records {
            if (from..to).contains(&at) {
                out.push(*record);
            }
            at += u32::from(matches!(record, Record::Frame { .. }));
        }
        out
    };
    let (none, with, mislabelled) = (playing(0), playing(1), playing(2));
    assert_eq!(none, first, "the file holds the run as it was put, a Frame record a present");
    assert_eq!(with, second);
    assert_eq!(rest_of(&mislabelled), third);

    // With a table and no contradiction: the same stream.
    let same: Vec<Record> = with.iter().map(|r| rebased(r, PRESENTS, 100)).collect();
    assert_eq!(same, none);

    // The mislabelled table: contradictions, and apart from them the same stream.
    let rest: Vec<Record> = rest_of(&mislabelled).iter().map(|r| rebased(r, 2 * PRESENTS, 200)).collect();
    assert_eq!(rest, none);
    let found: Vec<&Record> = mislabelled.iter().filter(is_contradiction).collect();
    // The area is written in every frame after its first: once a frame, each said before the access it is of.
    assert_eq!(found.len() as u32, PRESENTS - 1);
    for (n, contradiction) in found.iter().enumerate() {
        assert_eq!(
            **contradiction,
            Record::Contradiction {
                chunk: ChunkId(201),
                key: ContextKey(WRITTEN),
                class: Class::CardOnly as u8,
                rule: Rule::NoCpuWrite as u8,
                frame: 2 * PRESENTS + 1 + n as u32,
                detail: 4096,
            }
        );
    }
    let (counts, tested) = wrong.counts();
    assert_eq!(counts[Rule::NoCpuWrite as usize], u64::from(PRESENTS - 1));
    assert_eq!(counts.iter().sum::<u64>(), u64::from(PRESENTS - 1));
    assert!(tested > 0);
    assert_eq!(clean.counts().0, [0; 8], "the clean table stayed clean while the other was not");
}
