//! The seam's entry points over one whole run, in a process of its own (the run's writer starts once a process):
//! off until `VICTORY_RE` names a folder; refused inside the source tree; then every record put and every frame
//! is in the file, behind a header with the image and the build, and every sink saw them.

use std::sync::Mutex;

use victory_re::format::{FLAG_DIAGNOSTICS, FLAG_WINE, PROFILE_SERIES_S};
use victory_re::{ChunkId, EndHow, Phase, Record, Sink};

struct Seen(Mutex<Vec<Record>>);

impl Sink for Seen {
    fn on(&self, record: &Record) {
        self.0.lock().unwrap().push(*record);
    }
}

static SEEN: Seen = Seen(Mutex::new(Vec::new()));

fn end(id: u32) -> Record {
    Record::ChunkEnd {
        id: ChunkId(id),
        frame: victory_re::current_frame(),
        how: EndHow::Freed,
    }
}

#[test]
fn a_run_from_the_switch_to_the_file() {
    // Off: nothing set, so setting the image starts nothing, and a put goes nowhere.
    assert!(
        std::env::var_os("VICTORY_RE").is_none(),
        "run this test without VICTORY_RE set"
    );
    victory_re::set_image(0x1_4000_0000, 0x700_0000);
    assert!(!victory_re::recording());
    assert_eq!(victory_re::start_from_env(), None);
    victory_re::put(&end(1));
    victory_re::frame(5);
    assert_eq!(victory_re::current_frame(), 1);

    // A sink sees what is put whether or not the run records.
    victory_re::subscribe(&SEEN);
    victory_re::put(&end(2));
    assert_eq!(SEEN.0.lock().unwrap().as_slice(), [end(2)]);

    // A folder inside the source tree is refused: nothing is created, and the run does not record.
    let inside = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("records-here");
    // SAFETY: this test is the process's only thread that reads or writes the environment.
    unsafe { std::env::set_var("VICTORY_RE", &inside) };
    assert_eq!(victory_re::start_from_env(), None);
    assert!(!victory_re::recording() && !inside.exists());

    // Outside it: the writer starts when the launcher sets the image, and the header takes what is set just after.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("run");
    // SAFETY: as above.
    unsafe { std::env::set_var("VICTORY_RE", &dir) };
    victory_re::set_image(0x1_4000_0000, 0x700_0000);
    assert!(victory_re::recording());
    victory_re::set_build([0x5A; 16], PROFILE_SERIES_S, true);
    static HOOKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    victory_re::on_writer_thread(|name| {
        HOOKED
            .lock()
            .unwrap()
            .push(format!("{name} on {:?}", std::thread::current().name()));
    });
    // A second start is refused and leaves no second file. In another folder, so its file's name differs and
    // only the refusal can stop it: it makes no file and no thread (the hook below is called once).
    assert!(victory_re::start(&dir).is_err());
    let other = tmp.path().join("other");
    assert!(victory_re::start(&other).is_err());
    assert!(!other.exists() || std::fs::read_dir(&other).unwrap().next().is_none());
    assert_eq!(victory_re::start_from_env(), None);

    victory_re::put(&end(3));
    victory_re::frame_stats(1200, 7, Phase::Play);
    victory_re::frame(16_000);
    victory_re::put(&end(4));
    victory_re::frame(32_000);
    assert_eq!(victory_re::current_frame(), 3);
    victory_re::finish().unwrap();
    assert!(!victory_re::recording());
    victory_re::put(&end(5));

    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.starts_with("re-") && name.ends_with(".vre"), "{name}");
    let file = victory_re::format::read(&files[0]).unwrap();
    assert_eq!(
        (file.header.image_base, file.header.image_size),
        (0x1_4000_0000, 0x700_0000)
    );
    // (Under Wine the header says so: the same test runs there.)
    let flags = FLAG_DIAGNOSTICS
        | if victory_re::context::under_wine() {
            FLAG_WINE
        } else {
            0
        };
    assert_eq!(
        (file.header.build, file.header.profile, file.header.flags),
        ([0x5A; 16], PROFILE_SERIES_S, flags)
    );
    assert!(file.header.start_us > 1_700_000_000_000_000);
    let frame = |frame, time_us, draws, submissions, phase| Record::Frame {
        frame,
        time_us,
        draws,
        submissions,
        phase,
        dropped: 0,
    };
    let chunk_end = |id, frame| Record::ChunkEnd {
        id: ChunkId(id),
        frame,
        how: EndHow::Freed,
    };
    // The stats given are the frame's; the next frame has none of its own and keeps the phase.
    assert_eq!(
        file.records,
        [
            chunk_end(3, 1),
            frame(1, 16_000, 1200, 7, Phase::Play),
            chunk_end(4, 2),
            frame(2, 32_000, 0, 0, Phase::Play)
        ]
    );
    assert_eq!((file.skipped, file.truncated), (0, 0));
    // The sink saw everything put after it subscribed, frames included, recorded or not.
    let seen = SEEN.0.lock().unwrap();
    assert_eq!(seen.len(), 6);
    assert_eq!(seen[1..5], file.records[..]);
    assert_eq!(seen[5], chunk_end(5, 3));
    // The writer thread called the launcher's hook once, from the thread named for it.
    assert_eq!(
        HOOKED.lock().unwrap().as_slice(),
        ["victory-re on Some(\"victory-re\")"]
    );
}
