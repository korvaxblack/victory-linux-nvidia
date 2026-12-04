//! What the `victory re` subcommands do (§2.8), apart from reading the command line: files in, text or files
//! out. Kept here, not in the launcher, so it is tested wherever this crate is.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::classify::{Class, Verdicts, classify};
use crate::format::{self, FLAG_DIAGNOSTICS, FLAG_WINE, PROFILE_SERIES_S};
use crate::hazard::{self, BarrierVerdict, Hazard, Verdict};
use crate::report::{self, Framelog, Hazards, Inputs, PassVerdicts, Profile, Session};
use crate::{Origin, Record, attribution};
use crate::table::Table;

/// Why a subcommand could not do its work, in words for the terminal.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

fn with_path<T, E: std::fmt::Display>(result: Result<T, E>, path: &Path) -> Result<T, Error> {
    result.map_err(|e| format!("{}: {e}", path.display()).into())
}

/// A record type's name.
pub fn type_name(ty: u8) -> &'static str {
    match ty {
        1 => "Frame",
        2 => "Chunk",
        3 => "ChunkEnd",
        4 => "Map",
        5 => "ResourceDesc",
        6 => "View",
        7 => "HostCopy",
        10 => "Access",
        11 => "ReadFault",
        12 => "AccessSample",
        13 => "Storage",
        14 => "Texture",
        15 => "ReadBack",
        16 => "ReadUnconfirmed",
        20 => "Pass",
        21 => "Command",
        22 => "Touch",
        23 => "Barrier",
        24 => "IndirectArgs",
        25 => "QueueEvent",
        26 => "CommandTime",
        27 => "OwnWork",
        28 => "Thread",
        30 => "Contradiction",
        _ => "?",
    }
}

/// `victory re info`: the header, the counts by type, the records dropped.
pub fn info(path: &Path) -> Result<String, Error> {
    let file = with_path(format::read(path), path)?;
    let h = &file.header;
    let mut out = String::new();
    let _ = writeln!(out, "file            {}", path.display());
    let _ = writeln!(out, "format          {}", h.version);
    let build = if h.build == [0; 16] {
        "not recorded".to_owned()
    } else {
        h.build_hex()
    };
    let _ = writeln!(out, "build           {build}");
    let _ = writeln!(
        out,
        "image           base {:#x}, size {:#x}",
        h.image_base, h.image_size
    );
    let console = if h.profile == PROFILE_SERIES_S {
        "smaller console"
    } else {
        "larger console"
    };
    let _ = writeln!(out, "console profile {} ({console})", h.profile);
    let yes_no = |flag: u8| if h.flags & flag != 0 { "yes" } else { "no" };
    let _ = writeln!(
        out,
        "flags           diagnostics build: {}, Wine: {}",
        yes_no(FLAG_DIAGNOSTICS),
        yes_no(FLAG_WINE)
    );
    let _ = writeln!(out, "started         {} (Unix microseconds)", h.start_us);
    let _ = writeln!(out, "records         {}", file.records.len());
    for (ty, count) in file.counts() {
        let _ = writeln!(out, "  {ty:>2} {:<14} {count}", type_name(ty));
    }
    let _ = writeln!(
        out,
        "dropped         {} (records a full queue dropped, by the Frame records)",
        file.dropped()
    );
    let _ = writeln!(
        out,
        "skipped         {} (records of a type or value this reader does not know)",
        file.skipped
    );
    let _ = writeln!(out, "cut-short tail  {} bytes", file.truncated);
    Ok(out)
}

/// The files of a command line, told apart: sessions (record files with frames or chunks), and the records of
/// side files (binary files that hold only access samples and thread rows, and text side files).
pub struct Loaded {
    pub sessions: Vec<Session>,
    pub side: Vec<Record>,
    /// Lines of side files that could not be read.
    pub bad_lines: u64,
    /// Access samples that named a key the sessions' chunks no longer share, counted for every part of it
    /// ([`attribution::spread_samples`]).
    pub spread_samples: u64,
}

pub fn load(files: &[PathBuf]) -> Result<Loaded, Error> {
    let mut loaded = Loaded {
        sessions: Vec::new(),
        side: Vec::new(),
        bad_lines: 0,
        spread_samples: 0,
    };
    for path in files {
        let bytes = with_path(std::fs::read(path), path)?;
        if bytes.starts_with(&format::MAGIC) {
            let session = with_path(report::load_session(path), path)?;
            let only_side = !session.file.records.is_empty()
                && session
                    .file
                    .records
                    .iter()
                    .all(|r| matches!(r, Record::AccessSample { .. } | Record::Thread { .. }));
            if only_side {
                loaded.side.extend(session.file.records);
            } else {
                loaded.sessions.push(session);
            }
        } else {
            let text = String::from_utf8(bytes).map_err(|_| {
                format!(
                    "{}: neither a record file nor a text side file",
                    path.display()
                )
            })?;
            let (records, bad) = format::read_side_text(&text);
            if records.is_empty() && bad > 0 {
                return Err(format!("{}: no line is an access sample or a thread row (see the columns `victory re report --help` names)", path.display()).into());
            }
            loaded.side.extend(records);
            loaded.bad_lines += bad;
        }
    }
    let mut parts = std::collections::BTreeMap::new();
    for session in &loaded.sessions {
        for (key, part) in attribution::parts(&session.file.records) {
            parts.entry(key).or_insert(part);
        }
    }
    loaded.spread_samples = attribution::spread_samples(&mut loaded.side, &parts);
    Ok(loaded)
}

/// What a command says when samples were spread over the parts of a key ([`Loaded::spread_samples`]).
fn spread_note(loaded: &Loaded) -> String {
    if loaded.spread_samples == 0 {
        return String::new();
    }
    format!(
        "note: {} access samples name a key whose chunks are several areas now; each counts for every one of \
         them. Join the samples again against a file written by `victory re attribute` to give each its own.\n",
        loaded.spread_samples
    )
}

/// `victory re attribute`: the record file at `from` written to `to` with every chunk's key as the reports read
/// it ([`attribution::attribute`]), for tools that read a record file themselves (the `perf mem` join).
pub fn attribute_to(from: &Path, to: &Path) -> Result<String, Error> {
    if let Some(root) = crate::writer::checkout_above(to) {
        return Err(format!(
            "{} is inside the source tree at {}; record files stay outside it",
            to.display(),
            root.display()
        )
        .into());
    }
    let mut file = with_path(format::read(from), from)?;
    let changed = attribution::attribute(&mut file.records);
    let mut bytes = Vec::new();
    with_path(format::write(&mut bytes, &file.header, &file.records), to)?;
    with_path(std::fs::write(to, bytes), to)?;
    Ok(format!(
        "{} records written to {}; {changed} chunks got the key of what they are\n",
        file.records.len(),
        to.display()
    ))
}

fn verdicts_of(loaded: &Loaded) -> Verdicts {
    let mut sets: Vec<&[Record]> = loaded
        .sessions
        .iter()
        .map(|s| s.file.records.as_slice())
        .collect();
    sets.push(&loaded.side);
    classify(&sets)
}

/// `victory re classify`: the placement table of the sessions, written to `out`. The sessions must be of one
/// build: keys are offsets of one build's image.
pub fn classify_to(files: &[PathBuf], out: &Path) -> Result<String, Error> {
    let loaded = load(files)?;
    let Some(first) = loaded.sessions.first() else {
        return Err(
            "no session among the files (a session is a record file with frames or chunks)".into(),
        );
    };
    let build = first.file.header.build;
    if let Some(other) = loaded
        .sessions
        .iter()
        .find(|s| s.file.header.build != build)
    {
        return Err(format!(
            "{} is of build {} and {} of build {}: one table is for one build",
            first.name,
            first.file.header.build_hex(),
            other.name,
            other.file.header.build_hex()
        )
        .into());
    }
    let verdicts = verdicts_of(&loaded);
    let table = Table::from_verdicts(&build, &verdicts);
    with_path(std::fs::write(out, table.to_toml()), out)?;
    let mut summary = format!(
        "{} keys from {} sessions written to {}\n",
        table.keys.len(),
        verdicts.sessions,
        out.display()
    );
    for raw in 1..=6u8 {
        let class = Class::from_raw(raw).unwrap_or(Class::Unknown);
        let count = table.keys.iter().filter(|row| row.class == raw).count();
        let _ = writeln!(summary, "  class {raw} ({}): {count}", class.name());
    }
    if build == [0; 16] {
        summary.push_str(
            "note: the sessions' headers carry no build hash; the table's build is all zeros\n",
        );
    }
    summary.push_str(&spread_note(&loaded));
    Ok(summary)
}

/// What `victory re report` is given besides the record files.
#[derive(Default)]
pub struct ReportFiles {
    pub table: Option<PathBuf>,
    pub profile: Option<PathBuf>,
    pub threads: Option<PathBuf>,
    pub framelog: Option<PathBuf>,
    pub roles: Option<PathBuf>,
    /// The console profile to budget against, where the header's is not wanted.
    pub console: Option<u8>,
    /// The card's memory in GiB (`--card-gb`), where the framelog's budget or the nominal 32 is not wanted.
    pub card_gb: Option<f64>,
    /// The hazard interpreter's verdicts, where the caller has them already; `None`: the interpreter is run
    /// over the sessions that hold Command and Barrier records ([`hazards_of`]).
    pub hazards: Option<Hazards>,
}

/// `victory re report`: `report.md` and `report.html` in `out`.
pub fn report_to(files: &[PathBuf], extra: ReportFiles, out: &Path) -> Result<String, Error> {
    let mut loaded = load(files)?;
    let read = |path: &PathBuf| with_path(std::fs::read_to_string(path), path);
    if let Some(path) = &extra.threads {
        let (records, bad) = format::read_side_text(&read(path)?);
        if !records.iter().any(|r| matches!(r, Record::Thread { .. })) {
            return Err(format!(
                "{}: no thread row (columns first_frame, last_frame, group, cpu_ns, wait_ns)",
                path.display()
            )
            .into());
        }
        loaded.side.extend(records);
        loaded.bad_lines += bad;
    }
    let table = match &extra.table {
        Some(path) => Some(with_path(Table::parse(&read(path)?), path)?),
        None => None,
    };
    let spread = spread_note(&loaded);
    let inputs = Inputs {
        sessions: loaded.sessions,
        side: loaded.side,
        table,
        console: extra.console,
        card: extra
            .card_gb
            .filter(|gb| gb.is_finite() && *gb > 0.0)
            .map(|gb| (gb * (1u64 << 30) as f64) as u64),
        framelog: extra
            .framelog
            .as_ref()
            .map(|p| read(p).map(|t| Framelog::parse(&t)))
            .transpose()?,
        profile: extra
            .profile
            .as_ref()
            .map(|p| read(p).map(|t| Profile::parse(&t)))
            .transpose()?,
        roles: extra
            .roles
            .as_ref()
            .map(|p| read(p).map(|t| report::parse_roles(&t)))
            .transpose()?
            .unwrap_or_default(),
        hazards: None,
    };
    // The hazard interpreter's verdicts, wherever the sessions hold commands and barriers to judge.
    let inputs = Inputs {
        hazards: extra.hazards.or_else(|| hazards_of(&inputs.sessions)),
        ..inputs
    };
    if inputs.sessions.is_empty() {
        return Err(
            "no session among the files (a session is a record file with frames or chunks)".into(),
        );
    }
    let doc = report::build(&inputs);
    with_path(report::write(out, &doc), out)?;
    let mut summary = format!(
        "report of {} sessions and {} side records written to {} and {}\n",
        inputs.sessions.len(),
        inputs.side.len(),
        out.join("report.md").display(),
        out.join("report.html").display()
    );
    if loaded.bad_lines > 0 {
        let _ = writeln!(
            summary,
            "note: {} lines of side files could not be read and were left out",
            loaded.bad_lines
        );
    }
    summary.push_str(&spread);
    Ok(summary)
}

/// A needed sync point's hazard in words: the pair of commands and what the later does.
fn hazard_words(verdict: &BarrierVerdict) -> Option<String> {
    let ((earlier, later), hazard) = (verdict.pair?, verdict.hazard?);
    let what = match hazard {
        Hazard::ReadAfterWrite => "reads what",
        Hazard::WriteAfterRead => "writes what",
        Hazard::WriteAfterWrite => "writes over what",
    };
    let did = if hazard == Hazard::WriteAfterRead {
        "read"
    } else {
        "wrote"
    };
    let resource = if verdict.pair_resource & (1 << 31) != 0 {
        format!("host resource {}", verdict.pair_resource & !(1 << 31))
    } else {
        format!("chunk {}", verdict.pair_resource)
    };
    Some(format!(
        "command {later} {what} command {earlier} {did} ({resource}, frame {})",
        verdict.frame
    ))
}

/// The frames of `records` that hold a Command.
fn command_frames(records: &[Record]) -> BTreeSet<u32> {
    records
        .iter()
        .filter_map(|r| match r {
            Record::Command { frame, .. } => Some(*frame),
            _ => None,
        })
        .collect()
}

/// The hazard interpreter's verdicts over `sessions` in the shape the reports show ([`Hazards`]): per pass, the
/// title's and our barriers and waits found needed and redundant with a hazard that makes one needed; the
/// overlap runs; the dead work. `None` unless a session holds both Command and Barrier records.
pub fn hazards_of(sessions: &[Session]) -> Option<Hazards> {
    let mut out = Hazards::default();
    let mut passes: BTreeMap<u64, PassVerdicts> = BTreeMap::new();
    let mut any = false;
    for session in sessions {
        let records = &session.file.records;
        let has = |is: fn(&Record) -> bool| records.iter().any(is);
        if !has(|r| matches!(r, Record::Command { .. }))
            || !has(|r| matches!(r, Record::Barrier { .. }))
        {
            continue;
        }
        any = true;
        let analysis = hazard::analyse(records);
        let unjudged = analysis.unjudged_frames.len() as u32;
        out.unjudged += unjudged;
        out.frames += (command_frames(records).len() as u32).saturating_sub(unjudged);
        for verdict in &analysis.barriers {
            let needed = match verdict.verdict {
                Verdict::Needed => true,
                Verdict::Redundant => false,
                Verdict::Unknown => continue,
            };
            let pass = passes
                .entry(verdict.pass)
                .or_insert_with(|| PassVerdicts {
                    pass: verdict.pass,
                    ..PassVerdicts::default()
                });
            let count = match (verdict.origin, needed) {
                (Origin::Title, true) => &mut pass.title_needed,
                (Origin::Title, false) => &mut pass.title_redundant,
                (Origin::Ours, true) => &mut pass.ours_needed,
                (Origin::Ours, false) => &mut pass.ours_redundant,
            };
            *count += 1;
            if pass.example.is_empty()
                && let Some(words) = hazard_words(verdict)
            {
                pass.example = words;
            }
        }
        out.overlap
            .extend(analysis.overlaps.iter().map(|run| report::OverlapRun {
                pass: run.pass,
                first_command: run.first_command,
                dispatches: run.commands,
            }));
        out.dead
            .extend(analysis.dead_commands.iter().map(|dead| report::DeadWork {
                pass: dead.pass,
                command: dead.command,
                program: dead.program,
                why: if dead.overwritten {
                    "everything it wrote was overwritten unread within the frame".to_owned()
                } else {
                    "what it wrote was unread at the frame's end (a later frame or the screen may read it)"
                        .to_owned()
                },
            }));
    }
    for pass in passes.values_mut().filter(|p| p.example.is_empty()) {
        pass.example = "none: no barrier or wait of this pass guards a hazard".into();
    }
    out.passes = passes.into_values().collect();
    any.then_some(out)
}

/// `victory re hazards`: each recorded barrier and queue wait judged needed or redundant, by pass (§2.9), over
/// every recorded frame of the file or over `frame` alone; then the overlap candidates and the dead work.
pub fn hazards(path: &Path, frame: Option<u32>) -> Result<String, Error> {
    let session = with_path(report::load_session(path), path)?;
    // One frame: its records only. A Touch belongs to the frame of the last Command before it.
    let mut inside = frame.is_none();
    let records: Vec<Record> = session
        .file
        .records
        .iter()
        .filter(|record| {
            match **record {
                Record::Command { frame: f, .. }
                | Record::Barrier { frame: f, .. }
                | Record::QueueEvent { frame: f, .. }
                | Record::Pass { frame: f, .. } => inside = frame.is_none_or(|only| only == f),
                Record::Touch { .. } => {}
                _ => return false,
            }
            inside
        })
        .copied()
        .collect();
    let frames = command_frames(&records);
    if frames.is_empty() {
        return Err(match frame {
            Some(frame) => format!("{}: no Command record of frame {frame}", path.display()),
            None => format!(
                "{}: no Command record (a session recorded with VICTORY_RE_FRAME=1 gives them)",
                path.display()
            ),
        }
        .into());
    }
    let analysis = hazard::analyse(&records);
    let (needed, redundant) = analysis.counts();
    let unknown = analysis.barriers.len() - needed - redundant;
    let mut out = format!(
        "{} recorded frames, {} barriers and queue waits: {needed} needed, {redundant} redundant, {unknown} not judged\n",
        frames.len(),
        analysis.barriers.len()
    );
    if !analysis.unjudged_frames.is_empty() {
        let _ = writeln!(
            out,
            "not judged: {} frames hold commands but no Touch record (a run's own records do not say what draws \
             touch; `victory replay <capture> --prune-check` judges a capture)",
            analysis.unjudged_frames.len()
        );
    }
    let mut judged = session;
    judged.file.records = records;
    let shaped = hazards_of(std::slice::from_ref(&judged)).unwrap_or_default();
    if !shaped.passes.is_empty() {
        out.push_str(
            "pass\ttitle needed\ttitle redundant\tours needed\tours redundant\ta hazard that makes one needed\n",
        );
    }
    for pass in &shaped.passes {
        let _ = writeln!(
            out,
            "{:016x}\t{}\t{}\t{}\t{}\t{}",
            pass.pass,
            pass.title_needed,
            pass.title_redundant,
            pass.ours_needed,
            pass.ours_redundant,
            pass.example
        );
    }
    let _ = writeln!(
        out,
        "overlap candidates: {} runs of dispatches",
        shaped.overlap.len()
    );
    for run in &shaped.overlap {
        let _ = writeln!(
            out,
            "  pass {:016x}: {} dispatches from command {}",
            run.pass, run.dispatches, run.first_command
        );
    }
    let _ = writeln!(out, "dead work: {} commands", shaped.dead.len());
    for dead in &shaped.dead {
        let _ = writeln!(
            out,
            "  pass {:016x} command {} program {:016x}: {}",
            dead.pass, dead.command, dead.program, dead.why
        );
    }
    Ok(out)
}

/// `victory re diff`: the keys whose class or access differs between two sessions, one a line.
pub fn diff(a: &Path, b: &Path) -> Result<String, Error> {
    let one =
        |path: &Path| -> Result<Verdicts, Error> { Ok(verdicts_of(&load(&[path.to_path_buf()])?)) };
    let (va, vb) = (one(a)?, one(b)?);
    let differences = crate::classify::diff(&va, &vb);
    let mut out = format!(
        "{} keys in a, {} in b, {} differ\n",
        va.keys.len(),
        vb.keys.len(),
        differences.len()
    );
    if !differences.is_empty() {
        out.push_str("key\tclass in a\tclass in b\taccess that differs (a, b)\n");
    }
    for d in differences {
        let access = if d.access.is_empty() {
            "-".to_owned()
        } else {
            d.access.join("; ")
        };
        let _ = writeln!(
            out,
            "{:016x}\t{} ({})\t{} ({})\t{access}",
            d.key.0,
            d.a as u8,
            d.a.name(),
            d.b as u8,
            d.b.name()
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::tests::chunk;
    use crate::format::Header;
    use crate::{Access, ChunkId, Phase, ThreadGroup, ViewAs};

    fn session(build: u8, written: bool) -> Vec<u8> {
        let mut records = vec![
            Record::Frame {
                frame: 0,
                time_us: 0,
                draws: 1,
                submissions: 1,
                phase: Phase::Play,
                dropped: 2,
            },
            chunk(1, 0x11, 0, 1 << 20),
            chunk(2, 0x22, 0, 1 << 21),
            Record::View {
                chunk: ChunkId(1),
                frame: 0,
                view: ViewAs::Srv,
            },
        ];
        if written {
            records.push(Record::Access(Access {
                chunk: ChunkId(1),
                frame: 3,
                cpu_written_bytes: 64,
                sent_bytes: 64,
                ..Access::default()
            }));
        }
        let header = Header {
            version: 1,
            build: [build; 16],
            flags: FLAG_DIAGNOSTICS,
            ..Header::default()
        };
        let mut bytes = Vec::new();
        format::write(&mut bytes, &header, &records).unwrap();
        bytes
    }

    /// The subcommands on files a test wrote: info's text, a table that reads back, a report in the folder
    /// asked, the difference of two sessions, and the refusals.
    #[test]
    fn the_subcommands_read_and_write_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b, other) = (
            tmp.path().join("a.vre"),
            tmp.path().join("b.vre"),
            tmp.path().join("other.vre"),
        );
        std::fs::write(&a, session(7, false)).unwrap();
        std::fs::write(&b, session(7, true)).unwrap();
        std::fs::write(&other, session(8, false)).unwrap();
        // A cut-short file is still read.
        let cut = tmp.path().join("cut.vre");
        let whole = session(7, true);
        std::fs::write(&cut, &whole[..whole.len() - 5]).unwrap();

        let text = info(&b).unwrap();
        for line in [
            "format          1",
            "build           07070707070707070707070707070707",
            "records         5",
            "   1 Frame          1",
            "   2 Chunk          2",
            "  10 Access         1",
            "dropped         2 ",
            "diagnostics build: yes, Wine: no",
            "cut-short tail  0 bytes",
        ] {
            assert!(text.contains(line), "{line:?} is not in:\n{text}");
        }
        assert!(info(&cut).unwrap().contains("records         4"));
        assert!(info(&tmp.path().join("none.vre")).is_err());

        let table_path = tmp.path().join("table.toml");
        let summary = classify_to(&[a.clone(), b.clone()], &table_path).unwrap();
        assert!(summary.starts_with("2 keys from 2 sessions"), "{summary}");
        assert!(
            summary.contains("class 2 (CPU writes, card reads): 1")
                && summary.contains("class 5 (not read by the card): 1")
        );
        let table = Table::parse(&std::fs::read_to_string(&table_path).unwrap()).unwrap();
        assert_eq!(
            (table.build.as_str(), table.sessions, table.keys.len()),
            ("07070707070707070707070707070707", 2, 2)
        );
        assert_eq!(
            table.class(crate::ContextKey(0x11)),
            Class::CpuWritesCardReads
        );
        let mixed = classify_to(&[a.clone(), other], &table_path)
            .unwrap_err()
            .to_string();
        assert!(mixed.contains("one table is for one build"), "{mixed}");

        // A report, with a thread side file, the table and a side file among the record files.
        let threads = tmp.path().join("threads.csv");
        std::fs::write(
            &threads,
            "first_frame,last_frame,group,cpu_ns,wait_ns\n0,0,0,5000000,100\nbad\n",
        )
        .unwrap();
        let samples = tmp.path().join("samples.tsv");
        std::fs::write(
            &samples,
            "site\tkey\tloads\tstores\n0x40\t0000000000000022\t3\t0\n",
        )
        .unwrap();
        let out = tmp.path().join("report");
        let extra = ReportFiles {
            table: Some(table_path.clone()),
            threads: Some(threads.clone()),
            ..ReportFiles::default()
        };
        let summary = report_to(&[a.clone(), b.clone(), samples.clone()], extra, &out).unwrap();
        assert!(
            summary.contains("2 sessions and 2 side records")
                && summary.contains("1 lines of side files"),
            "{summary}"
        );
        let markdown = std::fs::read_to_string(out.join("report.md")).unwrap();
        assert!(markdown.contains("| title: main and workers | 5.000 ms |"));
        assert!(markdown.contains("| +0x40 | 0000000000000022 | 3 |"));
        assert!(
            std::fs::read_to_string(out.join("report.html"))
                .unwrap()
                .contains(">5.000 ms</td>")
        );
        // Refusals: a threads file with no thread row, no session, a folder inside the tree.
        let wrong = ReportFiles {
            threads: Some(samples.clone()),
            ..ReportFiles::default()
        };
        assert!(
            report_to(std::slice::from_ref(&a), wrong, &out)
                .unwrap_err()
                .to_string()
                .contains("no thread row")
        );
        assert!(
            report_to(&[samples], ReportFiles::default(), &out)
                .unwrap_err()
                .to_string()
                .contains("no session")
        );
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("report-out");
        assert!(
            report_to(std::slice::from_ref(&a), ReportFiles::default(), &inside)
                .unwrap_err()
                .to_string()
                .contains("inside the source tree")
        );
        assert!(!inside.exists());

        let text = diff(&a, &b).unwrap();
        assert_eq!(
            text,
            "2 keys in a, 2 in b, 1 differ\nkey\tclass in a\tclass in b\taccess that differs (a, b)\n\
             0000000000000011\t1 (card-only)\t2 (CPU writes, card reads)\tprocessor writes: no, yes\n"
        );
        assert_eq!(diff(&a, &a).unwrap(), "2 keys in a, 2 in b, 0 differ\n");
    }

    /// Binary side files (only samples and thread rows) are told from sessions.
    /// A session with frame-structure records: frame 5 has touches (a write, then a read of chunk 9, with a
    /// barrier of ours on it between them, a title barrier on another resource, and a title barrier that
    /// stands before the write), frame 6 has none.
    fn frame_session() -> Vec<u8> {
        use crate::{BarrierKind, CommandKind, TouchHow};
        let command = |frame, index| Record::Command {
            frame,
            index,
            list: 0,
            kind: CommandKind::Draw,
            program: 0xD0 + u64::from(index),
            origin: Origin::Title,
        };
        let touch = |command, how| Record::Touch {
            command,
            resource: 9,
            subresource: 0,
            how,
            first: 0,
            length: 0,
        };
        let barrier = |frame, before_command, origin, resource| Record::Barrier {
            frame,
            before_command,
            list: 0,
            origin,
            kind: BarrierKind::Transition,
            resource,
            subresource: 0,
            from: 1,
            to: 2,
        };
        let records = vec![
            Record::Pass {
                frame: 5,
                index: 0,
                queue: 0,
                name: 0xAA55,
                first_command: 0,
                commands: 2,
                targets: 0,
            },
            barrier(5, 0, Origin::Title, 9),
            command(5, 0),
            touch(0, TouchHow::Write),
            barrier(5, 1, Origin::Ours, 9),
            barrier(5, 1, Origin::Title, 77),
            command(5, 1),
            touch(1, TouchHow::Read),
            command(6, 0),
            barrier(6, 1, Origin::Ours, 9),
            command(6, 1),
        ];
        let mut bytes = Vec::new();
        format::write(&mut bytes, &Header::default(), &records).unwrap();
        bytes
    }

    /// `victory re hazards` judges a file's barriers by pass, one frame or all; and `victory re report` holds
    /// the same verdicts whenever the files hold Command and Barrier records, and says so when they do not.
    #[test]
    fn the_hazard_verdicts_reach_the_command_line_and_the_report() {
        let tmp = tempfile::tempdir().unwrap();
        let (frames, memory) = (tmp.path().join("frames.vre"), tmp.path().join("memory.vre"));
        std::fs::write(&frames, frame_session()).unwrap();
        std::fs::write(&memory, session(7, false)).unwrap();

        let text = hazards(&frames, None).unwrap();
        assert!(
            text.starts_with(
                "2 recorded frames, 4 barriers and queue waits: 1 needed, 2 redundant, 1 not judged\n"
            ),
            "{text}"
        );
        assert!(text.contains("not judged: 1 frames hold commands but no Touch record"), "{text}");
        assert!(
            text.contains(
                "000000000000aa55\t0\t2\t1\t0\tcommand 1 reads what command 0 wrote (chunk 9, frame 5)\n"
            ),
            "{text}"
        );
        assert!(text.contains("overlap candidates: 0 runs") && text.contains("dead work: 0 commands"), "{text}");
        // One frame alone.
        let five = hazards(&frames, Some(5)).unwrap();
        assert!(five.starts_with("1 recorded frames, 3 barriers and queue waits: 1 needed, 2 redundant, 0 not judged\n"), "{five}");
        let six = hazards(&frames, Some(6)).unwrap();
        assert!(six.starts_with("1 recorded frames, 1 barriers and queue waits: 0 needed, 0 redundant, 1 not judged\n"), "{six}");
        assert!(hazards(&frames, Some(7)).unwrap_err().to_string().contains("no Command record of frame 7"));
        assert!(hazards(&memory, None).unwrap_err().to_string().contains("VICTORY_RE_FRAME=1"));

        // The shape the reports show.
        let loaded = load(&[frames.clone(), memory.clone()]).unwrap();
        let shaped = hazards_of(&loaded.sessions).unwrap();
        assert_eq!((shaped.frames, shaped.unjudged), (1, 1));
        assert_eq!(
            shaped.passes,
            [PassVerdicts {
                pass: 0xAA55,
                title_needed: 0,
                title_redundant: 2,
                ours_needed: 1,
                ours_redundant: 0,
                example: "command 1 reads what command 0 wrote (chunk 9, frame 5)".into(),
            }]
        );
        // A session without commands and barriers gives none.
        assert!(hazards_of(&load(std::slice::from_ref(&memory)).unwrap().sessions).is_none());

        // The report: with the frame session the verdicts are in it; without, it says they are not.
        let with = tmp.path().join("with");
        report_to(&[memory.clone(), frames], ReportFiles::default(), &with).unwrap();
        let markdown = std::fs::read_to_string(with.join("report.md")).unwrap();
        assert!(markdown.contains("0 / 2") && markdown.contains("1 / 0"), "the verdicts by pass");
        assert!(markdown.contains("command 1 reads what command 0 wrote (chunk 9, frame 5)"));
        assert!(markdown.contains("1 recorded frames hold commands but no Touch record"));
        assert!(!markdown.contains("The hazard interpreter's verdicts are not in this report"));
        let without = tmp.path().join("without");
        report_to(&[memory], ReportFiles::default(), &without).unwrap();
        let markdown = std::fs::read_to_string(without.join("report.md")).unwrap();
        assert!(markdown.contains("The hazard interpreter's verdicts are not in this report"));
    }

    #[test]
    fn a_binary_side_file_is_not_a_session() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, side) = (tmp.path().join("a.vre"), tmp.path().join("threads.vre"));
        std::fs::write(&a, session(7, false)).unwrap();
        let rows = [Record::Thread {
            first_frame: 0,
            last_frame: 9,
            group: ThreadGroup::List,
            cpu_ns: 1,
            wait_ns: 2,
        }];
        let mut bytes = Vec::new();
        format::write(&mut bytes, &Header::default(), &rows).unwrap();
        std::fs::write(&side, bytes).unwrap();
        let loaded = load(&[a, side]).unwrap();
        assert_eq!(
            (loaded.sessions.len(), loaded.side.as_slice()),
            (1, &rows[..])
        );
        let junk = tmp.path().join("junk.txt");
        std::fs::write(&junk, "hello\nworld\n").unwrap();
        assert!(load(&[junk]).is_err());
    }

    /// A file of a recorder that keyed chunks by their chain alone, through the command line: two textures the
    /// layer made (no title frame) in a range the title reserved. The subcommands read them as an area each,
    /// `attribute` writes a file that holds those keys, and a sample that names the key they shared is said to
    /// count for both.
    #[test]
    fn a_file_keyed_by_chains_alone_reads_as_areas_by_what_they_are() {
        use crate::{ContextKey, Entry, attribution, context};
        let bare = |id: u32, entry: Entry, parent: u32, chain: &[u32], kind: u32| {
            let mut offsets = [0u32; 6];
            offsets[..chain.len()].copy_from_slice(chain);
            Record::Chunk {
                id: ChunkId(id),
                frame: 0,
                key: context::key_of(entry, chain),
                entry,
                kind,
                flags: 0,
                address: 0x1000_0000 * u64::from(id),
                size: 1 << 20,
                parent: ChunkId(parent),
                chain_len: chain.len() as u8,
                chain: offsets,
                protection: 4,
            }
        };
        let described = |id: u32, format: u16| Record::ResourceDesc {
            chunk: ChunkId(id),
            dimension: 3,
            format,
            flags: 0,
            width: 64,
            height: 64,
            depth: 1,
            levels: 1,
            heap_type: 1,
            initial_state: 0,
        };
        let records = vec![
            Record::Frame { frame: 0, time_us: 0, draws: 1, submissions: 1, phase: Phase::Play, dropped: 0 },
            bare(1, Entry::VirtualAlloc, 0, &[0x100], 0x2000),
            bare(2, Entry::Placed, 1, &[], 3),
            described(2, 71),
            bare(3, Entry::Placed, 1, &[], 3),
            described(3, 10),
            Record::View { chunk: ChunkId(2), frame: 0, view: ViewAs::Srv },
        ];
        let header = Header { version: 1, build: [7; 16], flags: FLAG_DIAGNOSTICS, ..Header::default() };
        let mut bytes = Vec::new();
        format::write(&mut bytes, &header, &records).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old.vre");
        std::fs::write(&old, bytes).unwrap();

        let range = attribution::shaped_key(context::key_of(Entry::VirtualAlloc, &[0x100]), 0x2000, 0, 4);
        let shown = attribution::described_key(Entry::Placed, range, 3, 71, 0);
        let other = attribution::described_key(Entry::Placed, range, 3, 10, 0);
        // The table: three keys, none of them 0; the texture a view shows is card-only, the other is not read.
        let table_path = tmp.path().join("table.toml");
        let summary = classify_to(std::slice::from_ref(&old), &table_path).unwrap();
        assert!(summary.starts_with("3 keys from 1 sessions"), "{summary}");
        let table = Table::parse(&std::fs::read_to_string(&table_path).unwrap()).unwrap();
        assert_eq!(
            (table.class(shown), table.class(other), table.class(range), table.class(ContextKey(0))),
            (Class::CardOnly, Class::NotReadByCard, Class::NotReadByCard, Class::Unknown)
        );
        // The file written again holds those keys, reads the same through the subcommands, and is not
        // changed by being written once more.
        let new = tmp.path().join("new.vre");
        let said = attribute_to(&old, &new).unwrap();
        assert!(said.contains("3 chunks got the key of what they are"), "{said}");
        let keys = |path: &Path| -> Vec<u64> {
            format::read(path)
                .unwrap()
                .records
                .iter()
                .filter_map(|r| match r {
                    Record::Chunk { key, .. } => Some(key.0),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(keys(&old), [context::key_of(Entry::VirtualAlloc, &[0x100]).0, 0, 0]);
        assert_eq!(keys(&new), [range.0, shown.0, other.0]);
        assert!(diff(&old, &new).unwrap().starts_with("3 keys in a, 3 in b, 0 differ"));
        let again = tmp.path().join("again.vre");
        assert!(attribute_to(&new, &again).unwrap().contains("0 chunks got"));
        assert_eq!(std::fs::read(&new).unwrap(), std::fs::read(&again).unwrap());
        // Not written into the source tree.
        let tree = tmp.path().join("tree");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join(".victory-root"), "").unwrap();
        assert!(attribute_to(&old, &tree.join("x.vre")).unwrap_err().to_string().contains("inside the source tree"));
        // A sample joined against the old keys names key 0: it counts for both textures, and the command says so.
        let samples = tmp.path().join("samples.tsv");
        std::fs::write(&samples, "site\tkey\tloads\tstores\n0x40\t0000000000000000\t3\t0\n").unwrap();
        let loaded = load(&[old.clone(), samples.clone()]).unwrap();
        assert_eq!((loaded.spread_samples, loaded.side.len()), (1, 2));
        let out = tmp.path().join("report");
        let summary = report_to(&[old, samples], ReportFiles::default(), &out).unwrap();
        assert!(summary.contains("1 access samples name a key whose chunks are several areas now"), "{summary}");
        let markdown = std::fs::read_to_string(out.join("report.md")).unwrap();
        assert!(markdown.contains(&format!("| {:016x} (the layer's, for a placed view: 2D texture, format 71", shown.0)));
        assert!(!markdown.contains("(no title frame) | placed"));
    }
}
