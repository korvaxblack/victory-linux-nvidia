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
        /// The card's memory in GiB: a placement that would grow card memory past it is not a candidate
        /// (default: the framelog's vram_budget_mb, else 32).
        #[arg(long)]
        card_gb: Option<f64>,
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
    /// Write a record file again with every chunk's key as the reports read it (the key of what a chunk is,
    /// where its chain of title offsets cannot tell uses apart), for tools that read record files themselves:
    /// the `perf mem` join.
    Attribute {
        /// A record file (`re-<stamp>.vre`).
        file: PathBuf,
        /// The file to write, outside the source tree.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// The title offsets the records hold for the keys of a keys file, for the decompile pass
    /// (`scripts/linux/re/ghidra/pass.sh`): the return addresses of their allocations' call chains and the
    /// instructions seen to load or store in their memory. Local output only.
    Sites {
        /// Record files, and side files of access samples.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// The keys, one a line as the reports write them (16 hex characters; `#` starts a comment).
        #[arg(long)]
        keys: PathBuf,
        /// The offsets file to write, outside the source tree.
        #[arg(short, long)]
        output: PathBuf,
    },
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
            card_gb,
            output,
        } => {
            let console = console.map(|c| match c {
                ConsoleProfile::X => victory_re::format::PROFILE_SERIES_X,
                ConsoleProfile::S => victory_re::format::PROFILE_SERIES_S,
            });
            // (The hazard interpreter's verdicts join the report whenever the files hold Command and Barrier
            // records: `commands::report_to` runs it.)
            let extra = ReportFiles {
                table,
                profile,
                threads,
                framelog,
                roles,
                console,
                card_gb,
                hazards: None,
            };
            said(commands::report_to(&files, extra, &output))
        }
        Command::Hazards { file, frame } => said(commands::hazards(&file, frame)),
        Command::Diff { a, b } => said(commands::diff(&a, &b)),
        Command::Attribute { file, output } => said(commands::attribute_to(&file, &output)),
        Command::Sites {
            files,
            keys,
            output,
        } => said(commands::sites_to(&files, &keys, &output)),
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
    // The fact file as the static-analysis scripts read it (`victory_pe::fingerprint::tsv`).
    std::fs::write(output, victory_pe::fingerprint::tsv(&prints))
        .with_context(|| format!("writing {}", output.display()))?;
    println!("{} functions written to {}", prints.len(), output.display());
    Ok(())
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
            card_gb,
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
        assert!(console.is_none() && card_gb.is_none());
        assert!(matches!(
            parse(&["report", "a.vre", "--card-gb", "16", "-o", "out"]),
            Ok(Command::Report {
                card_gb: Some(gb),
                ..
            }) if gb == 16.0
        ));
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
        let line = [
            "sites",
            "a.vre",
            "s.vre",
            "--keys",
            "keys.txt",
            "-o",
            "offsets.txt",
        ];
        let Ok(Command::Sites {
            files,
            keys,
            output,
        }) = parse(&line)
        else {
            panic!("sites")
        };
        assert_eq!(
            (files.len(), keys, output),
            (2, PathBuf::from("keys.txt"), PathBuf::from("offsets.txt"))
        );
        // What the spec requires is required.
        assert!(parse(&["sites", "a.vre", "-o", "offsets.txt"]).is_err());
        assert!(parse(&["sites", "--keys", "keys.txt", "-o", "offsets.txt"]).is_err());
        assert!(parse(&["classify", "a.vre"]).is_err());
        assert!(parse(&["report", "-o", "out"]).is_err());
        assert!(parse(&["diff", "a.vre"]).is_err());
    }

    /// The commands run on files: info and hazards on a record file this test wrote, and fingerprint refusing
    /// to write inside the source tree and writing the scripts' fact file outside it.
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
        // The file holds one command (of frame 18) and its barrier: judged for that frame, refused for another.
        run(Options {
            command: Command::Hazards {
                file: file.clone(),
                frame: Some(18),
            },
        })
        .unwrap();
        let said = run(Options {
            command: Command::Hazards {
                file: file.clone(),
                frame: Some(3),
            },
        })
        .unwrap_err()
        .to_string();
        assert!(said.contains("no Command record of frame 3"), "{said}");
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
        // A file that is no image is refused before anything is written.
        let outside = tmp.path().join("functions.tsv");
        let refused = run(Options {
            command: Command::Fingerprint {
                executable: tmp.path().join("a.vre"),
                output: outside.clone(),
            },
        });
        assert!(refused.is_err() && !outside.exists());
    }
}
