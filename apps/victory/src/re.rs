//! `victory re`: the reverse-engineering harness's command line (`study/re-build-spec.md` §2.8, component A):
//! records read, classified and reported on the owner's machine. The work itself is `victory_re::commands`
//! (tested with that crate); this file reads the command line.

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand, ValueEnum};
use victory_re::commands::{self, ReportFiles};

/// The harness's subcommands.
#[derive(Args)]
pub(crate) struct Options {
    #[command(subcommand)]
    command: Command,
}

/// The console profile a report budgets against.
#[derive(Clone, Copy, ValueEnum)]
enum ConsoleProfile {
    /// The larger console: about 13.5 GB for a title.
    X,
    /// The smaller console: about 8 GB for a title.
    S,
}

#[derive(Subcommand)]
enum Command {
    /// A record file's header, its counts by record type, and the records dropped.
    Info {
        /// A record file (`re-<stamp>.vre`).
        file: PathBuf,
    },
    /// Classify every memory area of one or more sessions of one build and write the placement table.
    Classify {
        /// Record files, and side files of access samples (binary, or text with the columns site, key, loads,
        /// stores).
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// The table to write (TOML).
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Write `report.md` and `report.html` for one or more sessions into a folder outside the source tree.
    Report {
        /// Record files, and side files (binary, or text: access samples with the columns site, key, loads,
        /// stores; thread rows with first_frame, last_frame, group, cpu_ns, wait_ns).
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// The placement table a check-mode session ran with (for the contradictions).
        #[arg(long)]
        table: Option<PathBuf>,
        /// The sampling profiler's output (a `VICTORY_PROFILE` run).
        #[arg(long)]
        profile: Option<PathBuf>,
        /// The thread sampler's rows (first_frame, last_frame, group, cpu_ns, wait_ns).
        #[arg(long)]
        threads: Option<PathBuf>,
        /// The session's framelog (CSV).
        #[arg(long)]
        framelog: Option<PathBuf>,
        /// Our own role words by key: a local `roles.tsv` (key, tab, role).
        #[arg(long)]
        roles: Option<PathBuf>,
        /// The console profile to budget against (default: what the first session's header says).
        #[arg(long, value_enum)]
        console: Option<ConsoleProfile>,
        /// The folder to write into.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Judge each recorded barrier needed or redundant, by pass.
    Hazards {
        /// A record file of a session with `VICTORY_RE_FRAME=1`.
        file: PathBuf,
        /// One frame only.
        #[arg(long)]
        frame: Option<u32>,
    },
    /// The keys whose class or access differs between two sessions.
    Diff { a: PathBuf, b: PathBuf },
    /// Function fingerprints of an executable's exception table: offset, length, masked hash. Local output only.
    Fingerprint {
        executable: PathBuf,
        /// The file to write (TSV), outside the source tree.
        #[arg(short, long)]
        output: PathBuf,
    },
}

pub(crate) fn run(options: Options) -> Result<()> {
    let said = |result: Result<String, commands::Error>| -> Result<()> {
        print!("{}", result.map_err(|e| anyhow!("{e}"))?);
        Ok(())
    };
    match options.command {
        Command::Info { file } => said(commands::info(&file)),
        Command::Classify { files, output } => said(commands::classify_to(&files, &output)),
        Command::Report {
            files,
            table,
            profile,
            threads,
            framelog,
            roles,
            console,
            output,
        } => {
            let console = console.map(|c| match c {
                ConsoleProfile::X => victory_re::format::PROFILE_SERIES_X,
                ConsoleProfile::S => victory_re::format::PROFILE_SERIES_S,
            });
            // (The hazard interpreter's verdicts join the report where `hazards` below is wired.)
            let extra = ReportFiles {
                table,
                profile,
                threads,
                framelog,
                roles,
                console,
                hazards: None,
            };
            said(commands::report_to(&files, extra, &output))
        }
        Command::Hazards { file, frame } => {
            let _ = (file, frame);
            bail!(
                "victory re hazards: the hazard interpreter (victory_re::hazard, component D) is wired to this \
                 command when the harness's branches are merged"
            )
        }
        Command::Diff { a, b } => said(commands::diff(&a, &b)),
        Command::Fingerprint { executable, output } => fingerprint(&executable, &output),
    }
}

/// `victory re fingerprint`: one row a function of the image's exception table.
fn fingerprint(executable: &std::path::Path, output: &std::path::Path) -> Result<()> {
    if let Some(root) = victory_re::writer::checkout_above(output) {
        bail!(
            "{} is inside the source tree at {}; fingerprints stay outside it",
            output.display(),
            root.display()
        );
    }
    let image =
        std::fs::read(executable).with_context(|| format!("reading {}", executable.display()))?;
    let prints = victory_pe::fingerprint::fingerprints(&image)
        .map_err(|e| anyhow!("{}: {e}", executable.display()))?;
    std::fs::write(output, fingerprint_rows(&prints))
        .with_context(|| format!("writing {}", output.display()))?;
    println!("{} functions written to {}", prints.len(), output.display());
    Ok(())
}

/// The fingerprint file's text: a header line, then offset (hex), length and masked hash (32 hex characters),
/// tab-separated.
fn fingerprint_rows(prints: &[victory_pe::fingerprint::FunctionPrint]) -> String {
    let mut rows = String::from("offset\tlength\tmasked_hash\n");
    for print in prints {
        rows.push_str(&format!(
            "{:x}\t{}\t{}\n",
            print.offset,
            print.length,
            victory_re::format::hex(&print.hash)
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Line {
        #[command(flatten)]
        options: Options,
    }

    fn parse(line: &[&str]) -> Result<Command, clap::Error> {
        Line::try_parse_from(std::iter::once("re").chain(line.iter().copied()))
            .map(|l| l.options.command)
    }

    /// Every subcommand of §2.8 reads its command line as the spec writes it.
    #[test]
    fn the_command_lines_of_the_spec_are_read() {
        assert!(matches!(
            parse(&["info", "a.vre"]),
            Ok(Command::Info { .. })
        ));
        let Ok(Command::Classify { files, output }) =
            parse(&["classify", "a.vre", "b.vre", "-o", "table.toml"])
        else {
            panic!("classify")
        };
        assert_eq!((files.len(), output), (2, PathBuf::from("table.toml")));
        let line = [
            "report",
            "a.vre",
            "--table",
            "t.toml",
            "--profile",
            "p",
            "--threads",
            "t.csv",
            "--framelog",
            "f.csv",
            "-o",
            "out",
        ];
        let Ok(Command::Report {
            files,
            table,
            profile,
            threads,
            framelog,
            roles,
            console,
            output,
        }) = parse(&line)
        else {
            panic!("report")
        };
        assert_eq!(
            (files.len(), table, profile),
            (1, Some("t.toml".into()), Some("p".into()))
        );
        assert_eq!(
            (threads, framelog, roles, output),
            (
                Some("t.csv".into()),
                Some("f.csv".into()),
                None,
                PathBuf::from("out")
            )
        );
        assert!(console.is_none());
        assert!(matches!(
            parse(&["report", "a.vre", "--console", "s", "-o", "out"]),
            Ok(Command::Report {
                console: Some(ConsoleProfile::S),
                ..
            })
        ));
        assert!(matches!(
            parse(&["hazards", "a.vre", "--frame", "300"]),
            Ok(Command::Hazards {
                frame: Some(300),
                ..
            })
        ));
        assert!(matches!(
            parse(&["diff", "a.vre", "b.vre"]),
            Ok(Command::Diff { .. })
        ));
        assert!(matches!(
            parse(&["fingerprint", "title.bin", "-o", "functions.tsv"]),
            Ok(Command::Fingerprint { .. })
        ));
        // What the spec requires is required.
        assert!(parse(&["classify", "a.vre"]).is_err());
        assert!(parse(&["report", "-o", "out"]).is_err());
        assert!(parse(&["diff", "a.vre"]).is_err());
    }

    /// The commands run on files: info on a record file this test wrote, hazards saying it is not wired yet,
    /// and fingerprint refusing to write inside the source tree.
    #[test]
    fn the_commands_run() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.vre");
        let mut bytes = Vec::new();
        victory_re::format::write(
            &mut bytes,
            &victory_re::format::Header::default(),
            &victory_re::format::one_of_each(),
        )
        .unwrap();
        std::fs::write(&file, bytes).unwrap();
        run(Options {
            command: Command::Info { file: file.clone() },
        })
        .unwrap();
        let said = run(Options {
            command: Command::Hazards {
                file: file.clone(),
                frame: None,
            },
        })
        .unwrap_err()
        .to_string();
        assert!(said.contains("wired"), "{said}");
        let inside = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("functions.tsv");
        let refused = run(Options {
            command: Command::Fingerprint {
                executable: file,
                output: inside.clone(),
            },
        });
        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("inside the source tree")
                && !inside.exists()
        );
        let print = victory_pe::fingerprint::FunctionPrint {
            offset: 0x1A00,
            length: 96,
            hash: [0xAB; 16],
        };
        assert_eq!(
            fingerprint_rows(&[print]),
            format!(
                "offset\tlength\tmasked_hash\n1a00\t96\t{}\n",
                "ab".repeat(16)
            )
        );
    }
}
