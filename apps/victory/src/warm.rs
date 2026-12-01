//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

/// Most passes of one warm over the pipelines a pass left unanswered
/// (`VICTORY_WARM_ROUNDS`).
const ROUNDS: usize = 5;

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// This program's path, lowercased: the driver keeps what it makes by it.
fn program() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Whether the pipelines made are marked done by what is in them (their
/// names in the library, `known::names`), so that a change of the translator
/// or of its settings makes again only the pipelines whose translated code
/// or root signature it changed (upstream dc31a059: a switch that changed a
/// few programs made all 83,564 again, 33.7 minutes on an RTX 4090; here
/// 96,327 in 1,589 s on 32 threads). `VICTORY_WARM_BY_NAME=0`: by the
/// title's key under the translator's fingerprint, as before.
fn by_name() -> bool {
    std::env::var_os("VICTORY_WARM_BY_NAME").is_none_or(|v| v != "0")
}

/// What the done marks are made under, as 16 hex digits: `base`
/// (`known::made_for`, the driver and the samplers' order; with
/// `VICTORY_WARM_BY_NAME=0`, `known::fingerprint`, which also holds the
/// translator), this program's path and the card. The driver keeps what is
/// made here by program path and card: made by another copy of this
/// program, or on the other card of a PC with two, a pipeline is not made
/// for this one (v2026.11.27.8 made them all on an RTX 5060 Ti while the
/// runs played on the RTX 5070 beside it: black parts in the picture where
/// the 5070 had not made a pipeline yet).
fn mark_fingerprint(base: &str, program: &str, card: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(base.as_bytes());
    h.update(program.as_bytes());
    h.update(card.as_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

/// The names `warm-done.txt` (`text`) marks done under `marks`: lines
/// `<marks> <name>`. The marks of builds before this one (the title's keys
/// under a fingerprint that holds the translator) are under other
/// fingerprints and count for nothing.
fn done_names<'a>(text: &'a str, marks: &str) -> HashSet<&'a str> {
    text.lines()
        .filter_map(|line| {
            line.split_once(' ')
                .filter(|(of, _)| *of == marks)
                .map(|(_, name)| name)
        })
        .collect()
}

/// The pipelines of `candidates` (numbers in the file) to make: those whose
/// name (`names`, beside `candidates`) is not in `done` (unless `again`),
/// each name once, and those with no name (made as before: one that has no
/// host pipeline is not marked, so a warm with other switches still makes
/// it). Also how many were made before and how many share a name with an
/// earlier one.
fn to_make(
    candidates: &[usize],
    names: &[Option<String>],
    done: &HashSet<&str>,
    again: bool,
) -> (Vec<usize>, usize, usize) {
    let (mut seen, mut all, mut reused, mut twins) = (HashSet::new(), Vec::new(), 0, 0);
    for (&n, name) in candidates.iter().zip(names) {
        match name {
            Some(name) if !again && done.contains(name.as_str()) => reused += 1,
            Some(name) if !seen.insert(name.as_str()) => twins += 1,
            _ => all.push(n),
        }
    }
    (all, reused, twins)
}

/// The rounds `VICTORY_WARM_ROUNDS` (`asked`) asks for: [`ROUNDS`] unless it
/// is a number, and at least 1 (`=1`: one pass, as before).
fn rounds_asked(asked: Option<&str>) -> usize {
    asked
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(ROUNDS)
        .max(1)
}

/// Has `pass` make `todo`, then again those it left unanswered (`pass`
/// gives back those it answered: made, refused by the driver, or named in
/// warm-bad.txt), until every one is answered, a round answers none or
/// `rounds` have run: those left, and the rounds run. A pass leaves out the
/// pipelines of a process that ended before it answered for all of them (or
/// never started), and the preload after it made them (upstream c85cc7dd:
/// players ran the precompilation 2 to 3 times).
fn in_rounds(
    mut todo: Vec<usize>,
    rounds: usize,
    mut pass: impl FnMut(&[usize]) -> HashSet<usize>,
) -> (Vec<usize>, usize) {
    for round in 1..=rounds {
        let answered = pass(&todo);
        let before = todo.len();
        todo.retain(|n| !answered.contains(n));
        if todo.is_empty() || todo.len() == before || round == rounds {
            return (todo, round);
        }
        println!(
            "{} pipelines were not made (their processes ended early); making them again, round {} of {rounds}",
            todo.len(),
            round + 1
        );
    }
    (todo, 0)
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, these: Option<String>) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    let began = Instant::now();
    // (A first preload on a PC no run has written pipelines down on yet: none known.)
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    let card = victory_shader::emit::host::hardware_adapter()
        .map(|(_, name, _)| name)
        .unwrap_or_default();
    let by_name = by_name();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    // Those earlier runs drew with first, the others in no order (by key).
    let mut candidates: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !bad.contains(key) && (!used || early.contains(key))
        })
        .collect();
    candidates.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    // Each pipeline is named as the library names it (`by_name`): one whose
    // code a change of the translator left as it was keeps its name and is
    // not made again; one whose code changed has a new name and is made.
    // `VICTORY_WARM_BY_NAME=0`: its key is its name, under the translator's
    // fingerprint, as before.
    let naming = Instant::now();
    let names: Vec<Option<String>> = if by_name {
        known::names(&dir, &candidates, jobs)
    } else {
        candidates.iter().map(|&n| Some(keys[n].clone())).collect()
    };
    // Taken after the naming, which adds a static sampler it meets to the
    // cache's list as the processes would: they make the samplers in the
    // list's order.
    let base = if by_name {
        known::made_for()
    } else {
        known::fingerprint()
    };
    let marks = mark_fingerprint(&base, &program(), &card);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let done = done_names(&listed, &marks);
    let unnamed = names.iter().filter(|n| n.is_none()).count();
    let (mut all, reused, twins) = to_make(&candidates, &names, &done, again);
    all.truncate(limit.unwrap_or(usize::MAX));
    let names: HashMap<usize, String> = candidates
        .iter()
        .copied()
        .zip(names)
        .filter_map(|(n, name)| Some((n, name?)))
        .collect();
    let by = if by_name {
        "by what is in them"
    } else {
        "by key (VICTORY_WARM_BY_NAME=0)"
    };
    println!(
        "{} pipelines known, {} to warm, named in {:.1} s ({unnamed} have no host pipeline here); \
         {reused} made before {by} ({marks}, on {card}), {twins} the same as another, {} bad; {} to make, {jobs} processes",
        keys.len(),
        candidates.len(),
        naming.elapsed().as_secs_f64(),
        bad.len(),
        all.len()
    );
    if by_name && done.is_empty() && !listed.trim().is_empty() {
        // The first warm after the marks by key, or with another driver, program or card.
        println!(
            "no mark in warm-done.txt is by what is in a pipeline for this driver, program and card: this warm makes \
             each once (what the driver kept comes back quickly), the next ones only those a change of the translator changed"
        );
    }
    let total = all.len();
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    // `VICTORY_WARM_ROUNDS=1`: one pass, as before.
    let rounds = rounds_asked(std::env::var("VICTORY_WARM_ROUNDS").ok().as_deref());
    let (left, ran) = in_rounds(all, rounds, |todo| {
        let chunks: Vec<&[usize]> = todo.chunks(AT_ONCE).collect();
        let next = AtomicUsize::new(0);
        let answered = Mutex::new(HashSet::<usize>::new());
        std::thread::scope(|s| {
            for _ in 0..jobs.min(chunks.len()) {
                s.spawn(|| {
                    while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let mut rest = chunk;
                        while !rest.is_empty() {
                            let (made, ended) = child(rest, |n, ms, there| {
                                if ms >= SLOW_MS {
                                    let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
                                }
                                lock(&answered).insert(n);
                                let mut state = lock(&state);
                                state.0.push(ms);
                                state.1 += usize::from(!there);
                                let count = state.0.len();
                                if count.is_multiple_of(1000) {
                                    println!(
                                        "{count} of {total}, {:.0} s",
                                        began.elapsed().as_secs_f64()
                                    );
                                }
                                drop(state);
                                // One with no host pipeline was left out (a
                                // pipeline the run's switches leave out, such as
                                // `CS_RaytracingResolve` without the structure
                                // builder) or refused: not done, so that a warm
                                // with other switches still makes it.
                                if there && let Some(name) = names.get(&n) {
                                    let _ = writeln!(lock(&done_out), "{marks} {name}");
                                }
                            });
                            rest = &rest[made.min(rest.len())..];
                            match (ended, rest.split_first()) {
                                (Some(why), Some((&n, after))) => {
                                    // The one it was at.
                                    println!("pipeline {n} {}: {why}", keys[n]);
                                    let _ = writeln!(lock(&bad_out), "{} {why}", keys[n]);
                                    lock(&answered).insert(n);
                                    lock(&state).2 += 1;
                                    rest = after;
                                }
                                _ => break,
                            }
                        }
                    }
                });
            }
        });
        answered.into_inner().unwrap_or_else(|e| e.into_inner())
    });
    if left.is_empty() && ran > 1 {
        println!("every pipeline to make answered after {ran} rounds");
    } else if !left.is_empty() {
        println!(
            "{} pipelines were not made (their processes ended early); the next preload tries them again",
            left.len()
        );
    }
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process, {reused} made before {by}); \
         ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    Ok(())
}

/// `victory preload`'s last step: the pipelines a run makes while it loads
/// (the early list) and those that take a second or more, made again in this
/// process and stored in the host pipeline library the runs load at their
/// start. `run` made them in processes of their own first, so the driver has
/// them and they come quickly; those that ended a process are left out. Not
/// all the known ones: one process holding the compiler's memory for 88,000
/// pipelines is what `AT_ONCE` keeps `run` from.
pub fn into_library(jobs: Option<usize>) -> Result<()> {
    let dir = folder()?;
    let cfg = victory_core::Config::load()?;
    known::use_library(cfg.cache_subdir("shaders")?);
    let keys = known::keys(&dir);
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
    let (bad, early, slow) = (read("warm-bad.txt"), read("early-pipelines.txt"), read("slow-pipelines.txt"));
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early: HashSet<&str> = early.lines().collect();
    let slow: HashSet<&str> = slow.lines().filter_map(|l| l.split(' ').next()).filter(|k| !k.is_empty()).collect();
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !bad.contains(key) && (early.contains(key) || slow.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()) * 2 / 3).max(1);
    println!("into the pipeline library: {} pipelines (loading and slow ones), {threads} threads", all.len());
    let began = Instant::now();
    let (count, made) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for t in 0..threads {
            let these: Vec<usize> = all.iter().copied().skip(t).step_by(threads).collect();
            let (count, made, total, dir) = (&count, &made, all.len(), &dir);
            s.spawn(move || {
                known::make(dir, &these, |_, came| {
                    let Some((_, there)) = came else { return };
                    made.fetch_add(usize::from(there), Ordering::Relaxed);
                    let n = count.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(500) {
                        println!("{n} of {total} in the library, {:.0} s", began.elapsed().as_secs_f64());
                    }
                });
            });
        }
    });
    known::keep_library();
    println!(
        "{} of {} in the pipeline library in {:.0} s",
        made.load(Ordering::Relaxed),
        all.len(),
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Has a process make `these`; how many it made, and how it ended if not well.
fn child(these: &[usize], mut each: impl FnMut(usize, f64, bool)) -> (usize, Option<String>) {
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const IDLE_PRIORITY_CLASS: u32 = 0x40;
        Command::new(exe)
            .args(["warm", "--these", &list.join(",")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(IDLE_PRIORITY_CLASS)
            .spawn()
    });
    let Ok(mut process) = spawned else { return (these.len(), None) };
    let Some(out) = process.stdout.take() else { return (these.len(), None) };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
            {
                made += 1;
                each(n, ms, there == "1");
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        return (these.len(), None);
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    (made, Some(why))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(c: char) -> Option<String> {
        Some(c.to_string().repeat(32))
    }

    /// Done marks are read by name under this warm's fingerprint only: those
    /// of another driver, program or card do not count.
    #[test]
    fn done_marks_are_read_by_name_under_their_fingerprint() {
        let (a, b) = (name('a').unwrap(), name('b').unwrap());
        let text = format!("1111111111111111 {a}\n2222222222222222 {b}\n\nfffffffffffffff {b}\n");
        assert_eq!(
            done_names(&text, "1111111111111111"),
            HashSet::from([a.as_str()])
        );
        assert!(done_names(&text, "3333333333333333").is_empty());
    }

    /// A pipeline whose name (what is in it) was made before is not made
    /// again; one whose translated code changed has another name and is made;
    /// the same name twice is made once; one with no name is made, as before
    /// (upstream dc31a059's test).
    #[test]
    fn only_pipelines_whose_contents_changed_are_made_again() {
        let made_before = name('a').unwrap();
        let done = HashSet::from([made_before.as_str()]);
        // 10: unchanged; 11: its code changed (a new name); 12: the same as 11;
        // 13: no host pipeline here; 14: unchanged as 10.
        let candidates = [10, 11, 12, 13, 14];
        let names = [name('a'), name('c'), name('c'), None, name('a')];
        let (all, reused, twins) = to_make(&candidates, &names, &done, false);
        assert_eq!((all, reused, twins), (vec![11, 13], 2, 1));
        // `--again`: every name once, done or not.
        let (all, reused, twins) = to_make(&candidates, &names, &done, true);
        assert_eq!((all, reused, twins), (vec![10, 11, 13], 0, 2));
        // Nothing marked (another driver, program or card): all made, each name once.
        let (all, ..) = to_make(&candidates, &names, &HashSet::new(), false);
        assert_eq!(all, vec![10, 11, 13]);
    }

    /// A change of the translator after a warm by name and a warm of a build
    /// before (by key, under a fingerprint holding the translator): a pipeline
    /// whose code the change left keeps its name and is not made, one whose
    /// code it changed is made, and the marks by key count neither as done.
    #[test]
    fn a_change_of_the_translator_makes_only_the_pipelines_it_changed() {
        let (program, card) = ("c:\\victory\\victory.exe", "the card");
        let marks = mark_fingerprint("driver+samplers", program, card);
        let by_key = |translator: &str| {
            mark_fingerprint(&format!("{translator}+driver+samplers"), program, card)
        };
        // The title's pipelines 1 and 2: their keys stay; their names were
        // 'a' and 'b', and after the change are 'a' (its code as it was) and
        // 'c' (its code changed).
        let (key1, key2) = ("1".repeat(32), "2".repeat(32));
        let (a, b) = (name('a').unwrap(), name('b').unwrap());
        let old = by_key("before");
        let listed = format!("{old} {key1}\n{old} {key2}\n{marks} {a}\n{marks} {b}\n");
        let done = done_names(&listed, &marks);
        assert_eq!(
            done,
            HashSet::from([a.as_str(), b.as_str()]),
            "a mark by key was read"
        );
        let names = [name('a'), name('c')];
        let (all, reused, twins) = to_make(&[1, 2], &names, &done, false);
        assert_eq!((all, reused, twins), (vec![2], 1, 0));
        // Only marks by key (the first warm by name): both are made.
        let listed = format!("{old} {key1}\n{old} {key2}\n");
        let done = done_names(&listed, &marks);
        assert!(done.is_empty());
        assert_eq!(to_make(&[1, 2], &names, &done, false).0, vec![1, 2]);
        // `VICTORY_WARM_BY_NAME=0`: the keys under the translator's
        // fingerprint, as before: both made after the change, neither without it.
        let keys = [Some(key1), Some(key2)];
        let after = done_names(&listed, &by_key("after"));
        let unchanged = done_names(&listed, &old);
        assert_eq!(to_make(&[1, 2], &keys, &after, false).0, vec![1, 2]);
        assert!(to_make(&[1, 2], &keys, &unchanged, false).0.is_empty());
    }

    /// The marks follow `base` (by name the driver and the samplers' order;
    /// with `VICTORY_WARM_BY_NAME=0` the translator too), the program and the
    /// card, and are made as the builds before this one made them, so that
    /// their marks by key still count with `VICTORY_WARM_BY_NAME=0`.
    #[test]
    fn marks_follow_base_program_and_card() {
        let a = mark_fingerprint("driver+samplers", "p", "card");
        assert_eq!(a, mark_fingerprint("driver+samplers", "p", "card"));
        assert_ne!(a, mark_fingerprint("driver2+samplers", "p", "card"));
        assert_ne!(a, mark_fingerprint("driver+samplers", "p2", "card"));
        assert_ne!(a, mark_fingerprint("driver+samplers", "p", "card2"));
        let mut h = blake3::Hasher::new();
        h.update(b"driver+samplers");
        h.update(b"p");
        h.update(b"card");
        assert_eq!(a, h.finalize().to_hex()[..16]);
    }

    /// Pipelines a pass left unanswered (their process ended early) go round
    /// again, until all are answered, a round answers none, or the rounds
    /// asked for have run (upstream c85cc7dd).
    #[test]
    fn unanswered_pipelines_go_round_again() {
        // Each pass answers the first two it is given.
        let mut given = Vec::new();
        let (left, ran) = in_rounds(vec![1, 2, 3, 4, 5], ROUNDS, |todo| {
            given.push(todo.to_vec());
            todo.iter().copied().take(2).collect()
        });
        assert_eq!((left, ran), (vec![], 3));
        assert_eq!(given, [vec![1, 2, 3, 4, 5], vec![3, 4, 5], vec![5]]);
        // No more rounds than asked; one round is one pass, as before.
        let (left, ran) = in_rounds(vec![1, 2, 3, 4, 5], 2, |todo| {
            todo.iter().copied().take(2).collect()
        });
        assert_eq!((left, ran), (vec![5], 2));
        let (left, ran) = in_rounds(vec![1, 2, 3], 1, |todo| {
            todo.iter().copied().take(1).collect()
        });
        assert_eq!((left, ran), (vec![2, 3], 1));
        // A round that answers none ends them.
        let mut passes = 0;
        let (left, ran) = in_rounds(vec![1, 2, 3], ROUNDS, |todo| {
            passes += 1;
            todo.iter().copied().filter(|&n| n == 1).collect()
        });
        assert_eq!((left, ran, passes), (vec![2, 3], 2, 2));
        // Nothing to make: one pass over nothing.
        assert_eq!(
            in_rounds(Vec::new(), ROUNDS, |_| HashSet::new()),
            (vec![], 1)
        );
    }

    /// `VICTORY_WARM_ROUNDS`: five rounds unless it is a number, one at least.
    #[test]
    fn rounds_follow_the_switch() {
        assert_eq!(rounds_asked(None), 5);
        assert_eq!(rounds_asked(Some("1")), 1);
        assert_eq!(rounds_asked(Some(" 3 ")), 3);
        assert_eq!(rounds_asked(Some("0")), 1);
        assert_eq!(rounds_asked(Some("many")), 5);
    }
}
