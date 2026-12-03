//! What the `victory re` subcommands do (§2.8), apart from reading the command line: files in, text or files
//! out. Kept here, not in the launcher, so it is tested wherever this crate is.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::Record;
use crate::classify::{Class, Verdicts, classify};
use crate::format::{self, FLAG_DIAGNOSTICS, FLAG_WINE, PROFILE_SERIES_S};
use crate::report::{self, Framelog, Hazards, Inputs, Profile, Session};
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
}

pub fn load(files: &[PathBuf]) -> Result<Loaded, Error> {
    let mut loaded = Loaded {
        sessions: Vec::new(),
        side: Vec::new(),
        bad_lines: 0,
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
    Ok(loaded)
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
    /// The hazard interpreter's verdicts, where the caller ran it.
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
    let inputs = Inputs {
        sessions: loaded.sessions,
        side: loaded.side,
        table,
        console: extra.console,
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
        hazards: extra.hazards,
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
    Ok(summary)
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
}
