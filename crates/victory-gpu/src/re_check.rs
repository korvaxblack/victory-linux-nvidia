//! Check mode's place in the layer (component E; `VICTORY_RE_TABLE=<file>` with `VICTORY_RE_CHECK=1`, diagnostics
//! builds): a run tested against a placement table before anything is placed by it.
//!
//! [`start`] loads the table and subscribes one sink to the harness's records (`victory_re::subscribe`). From
//! then on every record the memory hooks and the read watch put is tested against its key's class in the table
//! (`victory_re::check`, where the rules are and are tested); every access the class does not allow is written
//! as a Contradiction record beside the run's others, and a line a second says how many there are. This module
//! adds no call to any path of the layer and **places nothing**: with or without it, the title's memory and
//! every other record are the same (`victory-re`'s `tests/check.rs`).
//!
//! It needs the records it tests: `VICTORY_RE=<dir>` and `VICTORY_RE_MEM=1` (and, for reads, a read watch).

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use victory_re::check::{self, Session};
use victory_re::table::Table;
use victory_re::{Record, Sink};

/// How often the line is logged.
const LINE_EVERY: Duration = Duration::from_secs(1);

/// Why check mode is not on.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Off {
    /// `VICTORY_RE_CHECK=1` is not set.
    NotAsked,
    /// It is, without `VICTORY_RE_TABLE`.
    NoTable,
    /// The table cannot be read or is not a table.
    Unreadable(String),
    /// The table is of another build of the title: its keys are offsets of that build's image.
    OtherBuild { table: String, run: String },
}

/// The table check mode runs with, from the switches' values and the run's build (zeros: not known, as is a
/// table's build of zeros; then the table is taken as given).
fn load(check: Option<&str>, table: Option<&Path>, build: [u8; 16]) -> Result<Table, Off> {
    if check.map(str::trim) != Some("1") {
        return Err(Off::NotAsked);
    }
    let path = table.filter(|p| !p.as_os_str().is_empty()).ok_or(Off::NoTable)?;
    read_table(path, build)
}

/// The table in the file at `path`, for a run of `build`: [`Off::Unreadable`] or [`Off::OtherBuild`] if it is
/// not one this run can be held against (what check mode and placement, `crate::re_place`, both ask).
pub(crate) fn read_table(path: &Path, build: [u8; 16]) -> Result<Table, Off> {
    let text = std::fs::read_to_string(path).map_err(|e| Off::Unreadable(format!("{}: {e}", path.display())))?;
    let table = Table::parse(&text).map_err(|e| Off::Unreadable(format!("{}: {e}", path.display())))?;
    let run = victory_re::format::hex(&build);
    let unknown = "0".repeat(32);
    if table.build != run && table.build != unknown && run != unknown {
        return Err(Off::OtherBuild { table: table.build, run });
    }
    Ok(table)
}

/// The sink: the session that tests, and when the line was last logged with the counts it said.
struct Checked {
    session: Session,
    said: Mutex<(Instant, [u64; 8])>,
}

impl Checked {
    fn new(table: &Table, record: fn(&Record), now: Instant) -> Checked {
        Checked { session: Session::new(table, record), said: Mutex::new((now, [0; 8])) }
    }

    /// At a frame's end at `now`: the line, if a second has passed since the last.
    fn line(&self, now: Instant) -> Option<String> {
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if now.saturating_duration_since(said.0) < LINE_EVERY {
            return None;
        }
        let (counts, tested) = self.session.counts();
        let line = check::line(&counts, &said.1, tested);
        *said = (now, counts);
        Some(line)
    }
}

impl Sink for Checked {
    fn on(&self, record: &Record) {
        self.session.on(record);
        if matches!(record, Record::Frame { .. })
            && let Some(line) = self.line(Instant::now())
        {
            tracing::info!("{line}");
        }
    }
}

/// Starts check mode if the switches ask for it: called once by the launcher, after the harness's writer has
/// started and the title's build is known, before the title runs. Whether it is on.
pub fn start() -> bool {
    static ONCE: std::sync::Once = std::sync::Once::new();
    static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    ONCE.call_once(|| {
        let check = std::env::var("VICTORY_RE_CHECK").ok();
        let path = std::env::var_os("VICTORY_RE_TABLE").map(std::path::PathBuf::from);
        let table = match load(check.as_deref(), path.as_deref(), victory_re::build()) {
            Ok(table) => table,
            Err(Off::NotAsked) => {
                if path.is_some() {
                    tracing::info!("check mode: VICTORY_RE_TABLE is set without VICTORY_RE_CHECK=1; nothing is checked");
                }
                return;
            }
            Err(Off::NoTable) => {
                tracing::warn!("check mode: VICTORY_RE_CHECK=1 without VICTORY_RE_TABLE=<file>; nothing is checked");
                return;
            }
            Err(Off::Unreadable(why)) => {
                tracing::warn!(%why, "check mode: the table cannot be read; nothing is checked");
                return;
            }
            Err(Off::OtherBuild { table, run }) => {
                tracing::warn!(%table, %run, "check mode: the table is of another build of the title; nothing is checked");
                return;
            }
        };
        if !victory_re::recording() {
            tracing::warn!("check mode: VICTORY_RE=<dir> is not set (or was refused), so there are no records to test; nothing is checked");
            return;
        }
        if !crate::re_mem::on() {
            tracing::warn!("check mode: VICTORY_RE_MEM=1 is not set, so no memory record is made; only what other recorders put is tested");
        }
        tracing::info!(
            keys = table.keys.len(),
            build = %table.build,
            "check mode: on; every access is tested against its key's class, contradictions are recorded, nothing is placed"
        );
        let checked: &'static Checked = Box::leak(Box::new(Checked::new(&table, victory_re::put_quiet, Instant::now())));
        victory_re::subscribe(checked);
        ON.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    ON.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_re::classify::Class;
    use victory_re::{Access, ChunkId, ContextKey, Entry};

    const BUILD: [u8; 16] = [0xAB; 16];

    /// A table of `build` with one key of class `class`.
    fn table_text(build: &[u8; 16], key: u64, class: Class) -> String {
        format!(
            "format = 1\nbuild = \"{}\"\nsessions = 1\n\n[[key]]\nid = \"{key:016x}\"\nentry = 1\nkind = 0\n\
             size_class = 12\nclass = {}\nevidence = {{ instances = 1, frames = 1, sessions = 1 }}\n",
            victory_re::format::hex(build),
            class as u8
        )
    }

    /// The switches: nothing without `VICTORY_RE_CHECK=1`; then a table that can be read, of this build (or of
    /// no known build), is what the run is checked against, and every other case says why not.
    #[test]
    fn the_switches_load_the_table_or_say_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("table.toml");
        std::fs::write(&path, table_text(&BUILD, 0xA, Class::CardOnly)).unwrap();
        let some = Some(path.as_path());
        assert_eq!(load(None, some, BUILD).unwrap_err(), Off::NotAsked);
        assert_eq!(load(Some("0"), some, BUILD).unwrap_err(), Off::NotAsked);
        assert_eq!(load(Some("1"), None, BUILD).unwrap_err(), Off::NoTable);
        assert_eq!(load(Some("1"), Some(Path::new("")), BUILD).unwrap_err(), Off::NoTable);
        let table = load(Some(" 1 "), some, BUILD).unwrap();
        assert_eq!(table.class(ContextKey(0xA)), Class::CardOnly);
        // Another build's keys are another image's offsets.
        assert_eq!(
            load(Some("1"), some, [0xCD; 16]).unwrap_err(),
            Off::OtherBuild { table: "ab".repeat(16), run: "cd".repeat(16) }
        );
        // A build that is not known, on either side, is not another build.
        assert!(load(Some("1"), some, [0; 16]).is_ok());
        std::fs::write(&path, table_text(&[0; 16], 0xA, Class::CardOnly)).unwrap();
        assert!(load(Some("1"), some, BUILD).is_ok());
        // Not a table; not there.
        std::fs::write(&path, "format = 99\n").unwrap();
        assert!(matches!(load(Some("1"), some, BUILD), Err(Off::Unreadable(_))));
        let missing = dir.path().join("none.toml");
        assert!(matches!(load(Some("1"), Some(&missing), BUILD), Err(Off::Unreadable(_))));
    }

    static RECORDED: Mutex<Vec<Record>> = Mutex::new(Vec::new());

    /// The sink over a small run: what the table's class forbids is recorded as contradictions (and nothing
    /// else is recorded by it), the records it is shown are not changed, and the line comes once a second with
    /// what is new since the last.
    #[test]
    fn the_sink_records_contradictions_and_says_a_line_a_second() {
        let table = Table::parse(&table_text(&BUILD, 0xA, Class::CardOnly)).unwrap();
        let began = Instant::now();
        let checked = Checked::new(&table, |r| RECORDED.lock().unwrap().push(*r), began);
        let chunk = Record::Chunk {
            id: ChunkId(1),
            frame: 0,
            key: ContextKey(0xA),
            entry: Entry::VirtualAlloc,
            kind: 0,
            flags: 0,
            address: 0x1000,
            size: 0x1000,
            parent: ChunkId(0),
            chain_len: 0,
            chain: [0; 6],
            protection: 4,
        };
        let access = |frame, written| {
            Record::Access(Access { chunk: ChunkId(1), frame, cpu_written_bytes: written, gpu_read_asked_bytes: 64, ..Access::default() })
        };
        let frame = |frame| Record::Frame { frame, time_us: 0, draws: 0, submissions: 0, phase: victory_re::Phase::Play, dropped: 0 };
        // Written in its frame of creation and read by the card after: what card-only allows.
        let shown = [chunk, access(0, 4096), frame(0), access(1, 0), frame(1)];
        let before = shown;
        shown.iter().for_each(|r| checked.on(r));
        assert_eq!(shown, before);
        assert!(RECORDED.lock().unwrap().is_empty());
        assert_eq!(checked.line(began + Duration::from_millis(999)), None);
        let line = checked.line(began + Duration::from_secs(1)).unwrap();
        assert!(line.starts_with("check mode: 0 contradictions (0 new) in 5 records tested; nothing is placed"), "{line}");
        // Written after creation: not what card-only allows.
        checked.on(&access(2, 512));
        checked.on(&access(3, 512));
        assert_eq!(
            RECORDED.lock().unwrap().as_slice(),
            [2, 3].map(|frame| Record::Contradiction {
                chunk: ChunkId(1),
                key: ContextKey(0xA),
                class: Class::CardOnly as u8,
                rule: check::Rule::NoCpuWrite as u8,
                frame,
                detail: 512,
            })
        );
        assert_eq!(checked.line(began + Duration::from_millis(1500)), None, "a line a second, no more");
        let line = checked.line(began + Duration::from_secs(2)).unwrap();
        assert!(line.starts_with("check mode: 2 contradictions (2 new) in 7 records tested") && line.contains("rule 1 ("), "{line}");
        let line = checked.line(began + Duration::from_secs(3)).unwrap();
        assert!(line.starts_with("check mode: 2 contradictions (0 new)"), "{line}");
    }

    /// Without the switches the launcher's call does nothing: no sink, nothing checked.
    #[test]
    fn without_the_switch_check_mode_stays_off() {
        assert!(std::env::var_os("VICTORY_RE_CHECK").is_none(), "run the tests without VICTORY_RE_CHECK");
        assert!(!start());
    }
}
