//! Logs for benchmarks, in CSV (phase 0.4 of `notes/MERGE-PLAN.md`):
//!
//! - `VICTORY_FRAMETIME=<file>`: a line for every presented frame after the
//!   first, `frame,at_us,frame_us` (microseconds since the first present and
//!   since the one before). Percentiles and 1 % / 0.1 % lows come from it.
//!   After ai2n-dev's `frametrace.rs` (`34ee6d0f`), with the file written by
//!   a thread of its own instead of the presenting one.
//! - `VICTORY_FRAMELOG=<file>`: a line for every window of the frame meter
//!   (about a second): the spread of the frame times, what the meter
//!   measured per frame over the window (the submitting thread's split, the
//!   card's clock, copies, draws), the process's memory and the card's,
//!   the kernel calls on memory (`crate::wincount`,
//!   `VICTORY_WINE_COUNT=1`; zeros without it), the card's memory by
//!   what the texture queue weighs (texture blocks, card copies, targets,
//!   texture copies), and what `VICTORY_WINE_COUNT=1` counts beside the
//!   calls on memory ([`Counted`]: kernel objects, the allocator's calls,
//!   waits for the write trackers' locks, refreshes asked for). The log's
//!   lines give these numbers once every five seconds and
//!   only in words; this has every window, in columns ([`COLUMNS`]). A new
//!   column goes at the end, so a reader of an older file's columns reads a
//!   newer one too.
//!
//! Off without the variables: a present costs one load of a `OnceLock`.
//! On, a line is formatted into a buffer and the buffer goes to the writing
//! thread at 32 KiB or after a second, so a crash loses the last second.
//! What the presenting thread pays is the formatting (about 100 ns a line).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Bytes after which the buffer goes to the file, and the longest it waits.
const FLUSH_BYTES: usize = 32 << 10;
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// A CSV file that a thread of its own writes: lines are put into `text`,
/// and `text` goes to that thread when it is big or old enough.
struct Csv {
    text: String,
    flushed: Instant,
    to_file: Option<Sender<String>>,
    /// Joined by tests ([`Csv::finish`]); a run's logs live as long as the process.
    #[cfg_attr(not(test), allow(dead_code))]
    writer: Option<std::thread::JoinHandle<()>>,
}

impl Csv {
    /// Makes the file and writes `header` as its first line.
    fn create(path: &Path, header: &str, now: Instant) -> std::io::Result<Csv> {
        let mut file = std::fs::File::create(path)?;
        file.write_all(header.as_bytes())?;
        file.write_all(b"\n")?;
        let (to_file, chunks) = std::sync::mpsc::channel::<String>();
        let writer = std::thread::Builder::new().name("victory framelog".into()).spawn(move || {
            for chunk in chunks {
                // A full disk or a removed file loses the log, not a frame.
                let _ = file.write_all(chunk.as_bytes());
            }
            let _ = file.flush();
        })?;
        Ok(Csv { text: String::with_capacity(FLUSH_BYTES + 1024), flushed: now, to_file: Some(to_file), writer: Some(writer) })
    }

    /// Adds the line `write` puts into the buffer (without its line end).
    fn line(&mut self, now: Instant, write: impl FnOnce(&mut String)) {
        write(&mut self.text);
        self.text.push('\n');
        if self.text.len() >= FLUSH_BYTES || now.duration_since(self.flushed) >= FLUSH_EVERY {
            self.flush(now);
        }
    }

    /// Hands what is buffered to the writing thread.
    fn flush(&mut self, now: Instant) {
        self.flushed = now;
        if self.text.is_empty() {
            return;
        }
        let chunk = std::mem::replace(&mut self.text, String::with_capacity(FLUSH_BYTES + 1024));
        if let Some(to_file) = &self.to_file {
            let _ = to_file.send(chunk);
        }
    }

    /// Writes what is left and waits for the file to be written (tests; the
    /// logs of a run live until the process ends).
    #[cfg(test)]
    fn finish(mut self) {
        self.flush(Instant::now());
        drop(self.to_file.take());
        if let Some(writer) = self.writer.take() {
            writer.join().unwrap();
        }
    }
}

/// Opens the log a variable names; `None` without the variable (or with it
/// empty), or when the file cannot be made (said once in the log).
fn open(var: &str, header: &str) -> Option<Csv> {
    let path = std::env::var_os(var).filter(|p| !p.is_empty())?;
    match Csv::create(Path::new(&path), header, Instant::now()) {
        Ok(csv) => {
            tracing::info!(file = ?path, "{var}: written");
            Some(csv)
        }
        Err(error) => {
            tracing::warn!(%error, file = ?path, "{var}: the file cannot be made; not written");
            None
        }
    }
}

/// The frame times (`VICTORY_FRAMETIME`).
struct Times {
    csv: Csv,
    first: Option<Instant>,
    last: Option<Instant>,
    frames: u64,
}

impl Times {
    const HEADER: &'static str = "frame,at_us,frame_us";

    fn new(csv: Csv) -> Times {
        Times { csv, first: None, last: None, frames: 0 }
    }

    /// A frame was presented at `now`.
    fn frame(&mut self, now: Instant) {
        self.frames += 1;
        let first = *self.first.get_or_insert(now);
        if let Some(last) = self.last.replace(now) {
            let at = now.duration_since(first).as_micros();
            let took = now.duration_since(last).as_micros();
            let frames = self.frames;
            self.csv.line(now, |s| {
                let _ = write!(s, "{frames},{at},{took}");
            });
        }
    }
}

fn times() -> Option<&'static Mutex<Times>> {
    static TIMES: OnceLock<Option<Mutex<Times>>> = OnceLock::new();
    TIMES.get_or_init(|| open("VICTORY_FRAMETIME", Times::HEADER).map(|csv| Mutex::new(Times::new(csv)))).as_ref()
}

/// A frame was presented at `now` (the frame meter, for every present).
pub(crate) fn present(now: Instant) {
    let Some(times) = times() else { return };
    times.lock().unwrap_or_else(PoisonError::into_inner).frame(now);
}

/// The spread of the intervals between presents over a window, in ms: the
/// median, the 95th and 99th percentile and the longest, and how many took
/// over 50 and over 100 ms.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spread {
    pub(crate) median: f32,
    pub(crate) p95: f32,
    pub(crate) p99: f32,
    pub(crate) longest: f32,
    pub(crate) over_50: usize,
    pub(crate) over_100: usize,
}

impl Spread {
    /// Of `intervals` (sorted here); `None` when there are none.
    pub(crate) fn of(intervals: &mut [f32]) -> Option<Spread> {
        if intervals.is_empty() {
            return None;
        }
        intervals.sort_unstable_by(f32::total_cmp);
        let at = |q: f32| intervals[((intervals.len() - 1) as f32 * q).round() as usize];
        let over = |ms: f32| intervals.iter().filter(|&&t| t > ms).count();
        Some(Spread {
            median: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            longest: intervals[intervals.len() - 1],
            over_50: over(50.0),
            over_100: over(100.0),
        })
    }
}

/// What `VICTORY_WINE_COUNT=1` counts beside the kernel calls on memory,
/// over a window (`crate::wincount::take_counted`; zeros without it).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Counted {
    /// `SetEvent` and `ReleaseSemaphore`: calls and their milliseconds.
    pub(crate) wake: (u64, f64),
    /// `ResetEvent`: calls and their milliseconds.
    pub(crate) reset: (u64, f64),
    /// The `WaitFor…` calls (not timed: a wait's time is the wait's).
    pub(crate) waits: u64,
    /// Calls of the process's allocator: allocations (a reallocation is
    /// one), releases.
    pub(crate) heap: [u64; 2],
    /// Waits for the write trackers' locks, and their milliseconds
    /// (`crate::wincount::LOCKS`): the ranges held for an asking, the
    /// journal to read it, the journal to note in it, the guards.
    pub(crate) locks: [(u64, f64); 4],
    /// Bytes the submissions' refreshes were asked to bring up to date
    /// (`copy_mb` is what they then copied).
    pub(crate) refresh_asked: u64,
}

/// The line of submissions and the thread that serves it
/// (`crate::queue::behind_line`), per frame: what tells whether that one
/// thread is the frame's limit, or waits for the list threads or the title
/// (the counters of the processor plan's first step, 2026-12-02). Zeros
/// without the line (`VICTORY_ASYNC_SUBMIT`, or the list threads).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Line {
    /// The thread worked on what the line held, ms; and, not in that,
    /// took translated lists out of it under its lock.
    pub(crate) busy_ms: f64,
    pub(crate) unfold_ms: f64,
    /// It stood, nothing free to run, while lists before it were still
    /// being translated, ms.
    pub(crate) wait_lists_ms: f64,
    /// Threads of the title waited for room in the line, and at presents
    /// for the present before to be sent, ms.
    pub(crate) title_room_ms: f64,
    pub(crate) title_present_ms: f64,
    /// The list threads (`crate::list::thin`): calls translated, and the
    /// ms that took, all threads.
    pub(crate) thin_calls: f64,
    pub(crate) thin_ms: f64,
    /// Of `busy_ms`, by the kind of queue the work was for: drawing (the
    /// presents with it), compute, copy, ms.
    pub(crate) busy_by_kind: [f64; 3],
}

/// What the frame meter measured over one window. Times are ms and sizes
/// MB per frame unless the name says otherwise.
#[derive(Clone, Debug, Default)]
pub(crate) struct Window {
    pub(crate) frames: u32,
    pub(crate) secs: f64,
    pub(crate) spread: Spread,
    /// Preparing submissions (title memory copies, texture refreshes) and
    /// waiting for the card, in submissions (`SUBMISSION_US`).
    pub(crate) preparing_ms: f64,
    pub(crate) gpu_wait_ms: f64,
    /// Of the preparing (`PREPARING`) and the copying back (`COPY_BACK`).
    pub(crate) copy_ms: f64,
    pub(crate) copy_mb: f64,
    pub(crate) texture_ms: f64,
    pub(crate) texture_mb: f64,
    pub(crate) back_ms: f64,
    pub(crate) back_mb: f64,
    /// The submitting thread's split (`submit_split_line`): `SPLIT` as it
    /// is indexed there, and its time after each sending.
    pub(crate) split: [f64; 16],
    pub(crate) after_send_ms: f64,
    /// The card's clock (`card_clock_line`): nothing of ours queued, of
    /// that while the submitting thread worked, and that thread waiting.
    pub(crate) card: [f64; 3],
    pub(crate) draws: f64,
    pub(crate) dropped: f64,
    pub(crate) indirect: f64,
    pub(crate) left_out: f64,
    /// Pipelines being made at the end of the window (not per frame).
    pub(crate) pipelines_making: u64,
    /// The process's memory in physical memory and committed, bytes.
    pub(crate) ram: (u64, u64),
    /// `Host::video_memory`: the card's budget and use, then the PC's
    /// memory shared with the card, budget and use, bytes.
    pub(crate) vram: [u64; 4],
    /// Kernel calls on memory over the window, by group (`crate::wincount`,
    /// `VICTORY_WINE_COUNT=1`; zeros without it): calls and milliseconds.
    pub(crate) wine: [(u64, f64); 6],
    /// What the texture queue's room weighs (`resource::room_terms`), MB: free
    /// in the texture blocks, kept for card copies of title buffers, kept for
    /// render targets, and the texture copies' own bytes (zeros without the
    /// system's numbers).
    pub(crate) vram_terms: [u64; 4],
    /// Counted beside the kernel calls on memory, over the window.
    pub(crate) counted: Counted,
    /// The line of submissions and its thread.
    pub(crate) line: Line,
    /// Of the submitting thread's lists' steps (`steps_ms`): the lists'
    /// preludes made (their barriers and uploads). And the time it walked
    /// every step of a submission's lists to learn what depends on the
    /// lists alone, inside other columns (`crate::host::walked`).
    pub(crate) prelude_ms: f64,
    pub(crate) walks_ms: f64,
    /// The grey stand-in (`crate::standin`): title slots draws read through
    /// tables while they showed it, by reason, over the window; the longest
    /// a slot had shown it; the slots that show it at the window's end, by
    /// reason.
    pub(crate) standin: crate::standin::Taken,
    /// The slots that show it at the window's end by cause, and the age of
    /// the oldest of each (`crate::standin::causes`; a diagnostics build's,
    /// zeros otherwise).
    pub(crate) standin_causes: crate::standin::Causes,
}

/// The columns of `VICTORY_FRAMELOG`, in order. `at_s` is the end of the
/// window, in seconds since the log's first window began. New ones are
/// added at the end only ([`RELEASED`] in the tests).
pub(crate) const COLUMNS: [&str; 136] = [
    "at_s",
    "frames",
    "fps",
    "frame_ms",
    "median_ms",
    "p95_ms",
    "p99_ms",
    "longest_ms",
    "over_50ms",
    "over_100ms",
    "preparing_ms",
    "gpu_wait_ms",
    "copy_ms",
    "copy_mb",
    "texture_ms",
    "texture_mb",
    "back_ms",
    "back_mb",
    "submit_ms",
    "ask_ms",
    "ask_finding_ms",
    "under_flights_ms",
    "steps_ms",
    "refresh_ms",
    "copies_fills_ms",
    "snapshots_ms",
    "card_copies_ms",
    "send_ms",
    "lock_wait_ms",
    "plan_ms",
    "flights_wait_ms",
    "heaps_ms",
    "after_send_ms",
    "card_idle_ms",
    "card_idle_behind_ms",
    "card_stood_ms",
    "card_busy_pct",
    "draws",
    "dropped",
    "indirect",
    "left_out",
    "pipelines_making",
    "ram_resident_mb",
    "ram_commit_mb",
    "vram_used_mb",
    "vram_budget_mb",
    "shared_used_mb",
    "protect_n",
    "protect_ms",
    "query_n",
    "query_ms",
    "watch_n",
    "watch_ms",
    "map_n",
    "map_ms",
    "alloc_n",
    "alloc_ms",
    "faults_n",
    "faults_ms",
    "vram_blocks_free_mb",
    "vram_card_copies_mb",
    "vram_targets_mb",
    "vram_textures_mb",
    // Kernel objects (`Counted`): calls a frame and, where timed, their ms.
    "sync_wake_n",
    "sync_wake_ms",
    "sync_reset_n",
    "sync_reset_ms",
    "sync_wait_n",
    // The process's allocator: calls a frame.
    "heap_alloc_n",
    "heap_free_n",
    // Waits for the write trackers' locks: waits a frame and their ms, all threads.
    "ranges_wait_n",
    "ranges_wait_ms",
    "journal_read_wait_n",
    "journal_read_wait_ms",
    "journal_note_wait_n",
    "journal_note_wait_ms",
    "guards_wait_n",
    "guards_wait_ms",
    // What the refreshes were asked to bring up to date (`copy_mb`: what they copied).
    "refresh_asked_mb",
    // The line of submissions ([`Line`]), then two parts inside the submitting thread's columns.
    "line_busy_ms",
    "line_unfold_ms",
    "line_wait_lists_ms",
    "title_room_ms",
    "title_present_ms",
    "thin_calls",
    "thin_ms",
    "prelude_ms",
    "walks_ms",
    "line_busy_direct_ms",
    "line_busy_compute_ms",
    "line_busy_copy_ms",
    // The grey stand-in ([`crate::standin`]): title slots a frame draws read
    // through tables while they showed it, all and by reason
    // ([`crate::standin::NAMES`]); the longest a slot had shown it (ms, as of
    // such a read, a look of the texture pass, or its end, within the
    // window); then the slots that show it at the window's end, all and by
    // reason (not per frame).
    "standin_read_n",
    "standin_read_waits_n",
    "standin_read_away_n",
    "standin_read_room_n",
    "standin_read_upload_n",
    "standin_read_lists_n",
    "standin_read_refused_n",
    "standin_read_stale_n",
    "standin_longest_ms",
    "standin_slots",
    "standin_slots_waits",
    "standin_slots_away",
    "standin_slots_room",
    "standin_slots_upload",
    "standin_slots_lists",
    "standin_slots_refused",
    "standin_slots_stale",
    // The same slots (those that show it at the window's end) by cause
    // ([`crate::standin::CAUSE_NAMES`]: the reasons told finer), then how
    // long the oldest slot of each cause has shown it (ms). A diagnostics
    // build's; zeros otherwise.
    "standin_cause_queued",
    "standin_cause_object",
    "standin_cause_pass_time",
    "standin_cause_pass_bytes",
    "standin_cause_pass_room",
    "standin_cause_pass_memory",
    "standin_cause_unmapped",
    "standin_cause_gone",
    "standin_cause_card_full",
    "standin_cause_evicted",
    "standin_cause_upload",
    "standin_cause_lists",
    "standin_cause_refused",
    "standin_cause_stale",
    "standin_cause_queued_ms",
    "standin_cause_object_ms",
    "standin_cause_pass_time_ms",
    "standin_cause_pass_bytes_ms",
    "standin_cause_pass_room_ms",
    "standin_cause_pass_memory_ms",
    "standin_cause_unmapped_ms",
    "standin_cause_gone_ms",
    "standin_cause_card_full_ms",
    "standin_cause_evicted_ms",
    "standin_cause_upload_ms",
    "standin_cause_lists_ms",
    "standin_cause_refused_ms",
    "standin_cause_stale_ms",
];

impl Window {
    /// The window's values, for [`COLUMNS`].
    fn values(&self, at_s: f64) -> [f64; COLUMNS.len()] {
        let frames = f64::from(self.frames.max(1));
        let frame_ms = self.secs * 1000.0 / frames;
        let s = &self.split;
        // As `submit_split_line` adds them up (its first number).
        let submit = [0, 1, 2, 3, 4, 5, 11, 12, 13, 14, 15].iter().map(|&i| s[i]).sum::<f64>();
        let busy = if frame_ms > 0.0 { (100.0 * (1.0 - self.card[0] / frame_ms)).clamp(0.0, 100.0) } else { 0.0 };
        let mb = |bytes: u64| (bytes >> 20) as f64;
        let p = &self.spread;
        let w = &self.wine;
        let n = |g: usize| w[g].0 as f64 / frames;
        let ms = |g: usize| w[g].1 / frames;
        let c = &self.counted;
        let per = |count: u64| count as f64 / frames;
        let g = &self.standin;
        let k = &self.standin_causes;
        [
            at_s,
            f64::from(self.frames),
            if self.secs > 0.0 { f64::from(self.frames) / self.secs } else { 0.0 },
            frame_ms,
            f64::from(p.median),
            f64::from(p.p95),
            f64::from(p.p99),
            f64::from(p.longest),
            p.over_50 as f64,
            p.over_100 as f64,
            self.preparing_ms,
            self.gpu_wait_ms,
            self.copy_ms,
            self.copy_mb,
            self.texture_ms,
            self.texture_mb,
            self.back_ms,
            self.back_mb,
            submit,
            s[0],
            s[8],
            s[1],
            s[2],
            s[6],
            s[7],
            s[3],
            s[4],
            s[5],
            s[11],
            s[12],
            s[13],
            s[14] + s[15],
            self.after_send_ms,
            self.card[0],
            self.card[1],
            self.card[2],
            busy,
            self.draws,
            self.dropped,
            self.indirect,
            self.left_out,
            self.pipelines_making as f64,
            mb(self.ram.0),
            mb(self.ram.1),
            mb(self.vram[1]),
            mb(self.vram[0]),
            mb(self.vram[3]),
            n(0),
            ms(0),
            n(1),
            ms(1),
            n(2),
            ms(2),
            n(3),
            ms(3),
            n(4),
            ms(4),
            n(5),
            ms(5),
            self.vram_terms[0] as f64,
            self.vram_terms[1] as f64,
            self.vram_terms[2] as f64,
            self.vram_terms[3] as f64,
            per(c.wake.0),
            c.wake.1 / frames,
            per(c.reset.0),
            c.reset.1 / frames,
            per(c.waits),
            per(c.heap[0]),
            per(c.heap[1]),
            per(c.locks[0].0),
            c.locks[0].1 / frames,
            per(c.locks[1].0),
            c.locks[1].1 / frames,
            per(c.locks[2].0),
            c.locks[2].1 / frames,
            per(c.locks[3].0),
            c.locks[3].1 / frames,
            // As `copy_mb`: millions of bytes.
            c.refresh_asked as f64 / 1e6 / frames,
            // Per frame already (`crate::queue::behind_line`, the frame line's split).
            self.line.busy_ms,
            self.line.unfold_ms,
            self.line.wait_lists_ms,
            self.line.title_room_ms,
            self.line.title_present_ms,
            self.line.thin_calls,
            self.line.thin_ms,
            self.prelude_ms,
            self.walks_ms,
            self.line.busy_by_kind[0],
            self.line.busy_by_kind[1],
            self.line.busy_by_kind[2],
            per(g.reads.iter().sum()),
            per(g.reads[0]),
            per(g.reads[1]),
            per(g.reads[2]),
            per(g.reads[3]),
            per(g.reads[4]),
            per(g.reads[5]),
            per(g.reads[6]),
            g.longest_ms as f64,
            g.showing.iter().sum::<u64>() as f64,
            g.showing[0] as f64,
            g.showing[1] as f64,
            g.showing[2] as f64,
            g.showing[3] as f64,
            g.showing[4] as f64,
            g.showing[5] as f64,
            g.showing[6] as f64,
            k.slots[0] as f64,
            k.slots[1] as f64,
            k.slots[2] as f64,
            k.slots[3] as f64,
            k.slots[4] as f64,
            k.slots[5] as f64,
            k.slots[6] as f64,
            k.slots[7] as f64,
            k.slots[8] as f64,
            k.slots[9] as f64,
            k.slots[10] as f64,
            k.slots[11] as f64,
            k.slots[12] as f64,
            k.slots[13] as f64,
            k.oldest_ms[0] as f64,
            k.oldest_ms[1] as f64,
            k.oldest_ms[2] as f64,
            k.oldest_ms[3] as f64,
            k.oldest_ms[4] as f64,
            k.oldest_ms[5] as f64,
            k.oldest_ms[6] as f64,
            k.oldest_ms[7] as f64,
            k.oldest_ms[8] as f64,
            k.oldest_ms[9] as f64,
            k.oldest_ms[10] as f64,
            k.oldest_ms[11] as f64,
            k.oldest_ms[12] as f64,
            k.oldest_ms[13] as f64,
        ]
    }

    /// The window as a line of `VICTORY_FRAMELOG` (no line end).
    fn line(&self, at_s: f64, out: &mut String) {
        for (i, v) in self.values(at_s).iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            // Whole numbers without decimals; the rest to the microsecond
            // (ms columns) or the kilobyte (MB columns).
            if v.fract() == 0.0 && v.abs() < 1e15 {
                let _ = write!(out, "{}", *v as i64);
            } else {
                let _ = write!(out, "{v:.3}");
            }
        }
    }
}

/// The header line of `VICTORY_FRAMELOG`.
fn windows_header() -> String {
    COLUMNS.join(",")
}

/// The windows (`VICTORY_FRAMELOG`).
struct Windows {
    csv: Csv,
    /// When the first window began.
    began: Option<Instant>,
}

impl Windows {
    fn window(&mut self, now: Instant, w: &Window) {
        let began = *self.began.get_or_insert_with(|| now.checked_sub(Duration::from_secs_f64(w.secs)).unwrap_or(now));
        let at_s = now.duration_since(began).as_secs_f64();
        self.csv.line(now, |s| w.line(at_s, s));
    }
}

fn windows() -> Option<&'static Mutex<Windows>> {
    static WINDOWS: OnceLock<Option<Mutex<Windows>>> = OnceLock::new();
    WINDOWS
        .get_or_init(|| open("VICTORY_FRAMELOG", &windows_header()).map(|csv| Mutex::new(Windows { csv, began: None })))
        .as_ref()
}

/// Whether `VICTORY_FRAMELOG` is written: the meter gathers the memory
/// numbers of a window only then.
pub(crate) fn windows_on() -> bool {
    windows().is_some()
}

/// The frame meter's window that ended at `now`.
pub(crate) fn window(now: Instant, w: &Window) {
    let Some(windows) = windows() else { return };
    windows.lock().unwrap_or_else(PoisonError::into_inner).window(now, w);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path).unwrap().lines().map(str::to_owned).collect()
    }

    #[test]
    fn frames_after_the_first_are_written_with_their_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("times.csv");
        let start = Instant::now();
        let mut times = Times::new(Csv::create(&path, Times::HEADER, start).unwrap());
        for ms in [0u64, 16, 33, 50, 100] {
            times.frame(start + Duration::from_millis(ms));
        }
        times.csv.finish();
        assert_eq!(
            read(&path),
            ["frame,at_us,frame_us", "2,16000,16000", "3,33000,17000", "4,50000,17000", "5,100000,50000"]
        );
    }

    #[test]
    fn a_full_buffer_goes_to_the_file_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.csv");
        let start = Instant::now();
        let mut csv = Csv::create(&path, "n", start).unwrap();
        // Several buffers' worth within the same instant: flushed by size.
        for n in 0..20_000 {
            csv.line(start, |s| {
                let _ = write!(s, "{n}");
            });
        }
        csv.finish();
        let lines = read(&path);
        assert_eq!(lines.len(), 20_001);
        assert!(lines[1..].iter().enumerate().all(|(i, l)| *l == i.to_string()));
    }

    #[test]
    fn an_old_buffer_goes_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.csv");
        let start = Instant::now();
        let mut csv = Csv::create(&path, "n", start).unwrap();
        csv.line(start, |s| s.push('1'));
        assert_eq!(csv.text, "1\n");
        csv.line(start + FLUSH_EVERY, |s| s.push('2'));
        assert!(csv.text.is_empty(), "flushed by age");
        csv.finish();
        assert_eq!(read(&path), ["n", "1", "2"]);
    }

    #[test]
    fn a_file_that_cannot_be_made_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Csv::create(&dir.path().join("no/such/folder.csv"), "n", Instant::now()).is_err());
    }

    #[test]
    fn the_spread_is_the_meters() {
        assert_eq!(Spread::of(&mut []), None);
        let mut intervals: Vec<f32> = (1..=100).rev().map(|i| i as f32).collect();
        let s = Spread::of(&mut intervals).unwrap();
        // Index round(99 q) of 1..=100.
        assert_eq!((s.median, s.p95, s.p99, s.longest), (51.0, 95.0, 99.0, 100.0));
        assert_eq!((s.over_50, s.over_100), (50, 0));
        let one = Spread::of(&mut [120.0]).unwrap();
        assert_eq!((one.median, one.longest, one.over_50, one.over_100), (120.0, 120.0, 1, 1));
    }

    #[test]
    fn the_header_names_every_value_once() {
        let header = windows_header();
        let names: Vec<&str> = header.split(',').collect();
        let w = Window { frames: 60, secs: 1.0, ..Window::default() };
        let mut line = String::new();
        w.line(1.0, &mut line);
        assert_eq!(line.split(',').count(), names.len());
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len(), "a column named twice");
        assert!(names.iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')));
    }

    #[test]
    fn a_window_is_written_in_its_columns() {
        let mut split = [0.0; 16];
        for (i, v) in split.iter_mut().enumerate() {
            *v = i as f64 + 1.0;
        }
        let w = Window {
            frames: 50,
            secs: 1.0,
            spread: Spread { median: 19.5, p95: 25.0, p99: 31.25, longest: 40.0, over_50: 0, over_100: 0 },
            preparing_ms: 7.5,
            gpu_wait_ms: 2.0,
            split,
            after_send_ms: 0.25,
            card: [5.0, 1.0, 2.0],
            draws: 4000.0,
            dropped: 3.0,
            ram: (6 << 30, 9 << 30),
            vram: [30 << 30, 12 << 30, 16 << 30, 1 << 30],
            pipelines_making: 4,
            wine: [(5000, 25.0), (100, 1.0), (50, 5.0), (10, 0.5), (0, 0.0), (250, 2.5)],
            vram_terms: [700, 1200, 2048, 6000],
            counted: Counted {
                wake: (21_000, 105.0),
                reset: (150, 0.5),
                waits: 40_000,
                heap: [2_600_000, 2_595_000],
                locks: [(1_000, 200.0), (150, 5.0), (50, 2.5), (22_500, 2_900.0)],
                refresh_asked: 196_750_000_000,
            },
            ..Window::default()
        };
        let mut line = String::new();
        w.line(12.5, &mut line);
        let header = windows_header();
        let by_name: std::collections::BTreeMap<&str, &str> = header.split(',').zip(line.split(',')).collect();
        let get = |name: &str| by_name[name];
        assert_eq!((get("at_s"), get("frames"), get("fps"), get("frame_ms")), ("12.500", "50", "50", "20"));
        assert_eq!((get("median_ms"), get("p95_ms"), get("p99_ms"), get("longest_ms")), ("19.500", "25", "31.250", "40"));
        // 1 + 2 + 3 + 4 + 5 + 6 + 12 + 13 + 14 + 15 + 16: the split's total.
        assert_eq!(get("submit_ms"), "91");
        assert_eq!((get("ask_ms"), get("ask_finding_ms"), get("steps_ms"), get("send_ms")), ("1", "9", "3", "6"));
        assert_eq!((get("lock_wait_ms"), get("flights_wait_ms"), get("heaps_ms"), get("after_send_ms")), ("12", "14", "31", "0.250"));
        // Idle 5 of 20 ms: 75 % busy.
        assert_eq!((get("card_idle_ms"), get("card_busy_pct")), ("5", "75"));
        assert_eq!((get("draws"), get("dropped"), get("pipelines_making")), ("4000", "3", "4"));
        assert_eq!((get("ram_resident_mb"), get("ram_commit_mb")), ("6144", "9216"));
        assert_eq!((get("vram_used_mb"), get("vram_budget_mb"), get("shared_used_mb")), ("12288", "30720", "1024"));
        // Per frame, of the window's 50.
        assert_eq!((get("protect_n"), get("protect_ms"), get("query_n"), get("watch_ms")), ("100", "0.500", "2", "0.100"));
        assert_eq!((get("map_n"), get("alloc_n"), get("faults_n"), get("faults_ms")), ("0.200", "0", "5", "0.050"));
        assert_eq!(
            (get("vram_blocks_free_mb"), get("vram_card_copies_mb"), get("vram_targets_mb"), get("vram_textures_mb")),
            ("700", "1200", "2048", "6000")
        );
        // Counted beside the calls on memory: per frame too.
        assert_eq!((get("sync_wake_n"), get("sync_wake_ms"), get("sync_reset_n"), get("sync_reset_ms")), ("420", "2.100", "3", "0.010"));
        assert_eq!((get("sync_wait_n"), get("heap_alloc_n"), get("heap_free_n")), ("800", "52000", "51900"));
        assert_eq!((get("ranges_wait_n"), get("ranges_wait_ms")), ("20", "4"));
        assert_eq!((get("journal_read_wait_n"), get("journal_read_wait_ms")), ("3", "0.100"));
        assert_eq!((get("journal_note_wait_n"), get("journal_note_wait_ms")), ("1", "0.050"));
        assert_eq!((get("guards_wait_n"), get("guards_wait_ms")), ("450", "58"));
        // 196,750 MB over 50 frames (`copy_mb`'s megabytes: millions of bytes).
        assert_eq!(get("refresh_asked_mb"), "3935");
    }

    /// The columns of the processor plan's counters: as they are given, per
    /// frame already, each in its own place; the columns before them as
    /// they were.
    #[test]
    fn the_line_and_the_finer_parts_are_written_in_their_columns() {
        let w = Window {
            frames: 30,
            secs: 1.0,
            line: Line {
                busy_ms: 31.5,
                unfold_ms: 0.25,
                wait_lists_ms: 2.0,
                title_room_ms: 0.5,
                title_present_ms: 12.0,
                thin_calls: 52_000.0,
                thin_ms: 180.0,
                busy_by_kind: [27.0, 4.5, 0.0],
            },
            prelude_ms: 1.75,
            walks_ms: 0.5,
            ..Window::default()
        };
        let mut line = String::new();
        w.line(3.0, &mut line);
        let header = windows_header();
        let by_name: std::collections::BTreeMap<&str, &str> = header.split(',').zip(line.split(',')).collect();
        let get = |name: &str| by_name[name];
        assert_eq!((get("line_busy_ms"), get("line_unfold_ms"), get("line_wait_lists_ms")), ("31.500", "0.250", "2"));
        assert_eq!((get("title_room_ms"), get("title_present_ms")), ("0.500", "12"));
        assert_eq!((get("thin_calls"), get("thin_ms")), ("52000", "180"));
        assert_eq!((get("prelude_ms"), get("walks_ms")), ("1.750", "0.500"));
        assert_eq!((get("line_busy_direct_ms"), get("line_busy_compute_ms"), get("line_busy_copy_ms")), ("27", "4.500", "0"));
        // Nothing of them leaks into a column before them.
        let before = Window { frames: 30, secs: 1.0, ..Window::default() };
        let mut plain = String::new();
        before.line(3.0, &mut plain);
        let n = COLUMNS.iter().position(|c| *c == "line_busy_ms").unwrap();
        assert_eq!(line.split(',').take(n).collect::<Vec<_>>(), plain.split(',').take(n).collect::<Vec<_>>());
    }

    /// The grey stand-in's columns (`crate::standin`): the reads per frame
    /// and the slots at the window's end, each reason in its own place, in
    /// the order of `crate::standin::NAMES`; every column before them as a
    /// window without them writes it.
    #[test]
    fn the_standin_columns_are_written_in_their_place() {
        let w = Window {
            frames: 20,
            secs: 1.0,
            standin: crate::standin::Taken {
                reads: [20, 40, 60, 80, 100, 120, 140],
                longest_ms: 7_250,
                showing: [1, 2, 3, 4, 5, 6, 7],
            },
            ..Window::default()
        };
        let mut line = String::new();
        w.line(3.0, &mut line);
        let header = windows_header();
        let by_name: std::collections::BTreeMap<&str, &str> =
            header.split(',').zip(line.split(',')).collect();
        let get = |name: &str| by_name[name];
        // 560 reads over 20 frames; each reason per frame.
        assert_eq!(get("standin_read_n"), "28");
        let reads: Vec<&str> =
            crate::standin::NAMES.iter().map(|n| get(&format!("standin_read_{n}_n"))).collect();
        assert_eq!(reads, ["1", "2", "3", "4", "5", "6", "7"]);
        assert_eq!((get("standin_longest_ms"), get("standin_slots")), ("7250", "28"));
        let slots: Vec<&str> =
            crate::standin::NAMES.iter().map(|n| get(&format!("standin_slots_{n}"))).collect();
        assert_eq!(slots, ["1", "2", "3", "4", "5", "6", "7"]);
        // The last columns, and nothing of them in a column before them.
        let n = COLUMNS.iter().position(|c| *c == "standin_read_n").unwrap();
        assert_eq!(n + 17 + 28, COLUMNS.len());
        let before = Window { frames: 20, secs: 1.0, ..Window::default() };
        let mut plain = String::new();
        before.line(3.0, &mut plain);
        let first = |l: &str| l.split(',').take(n).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(first(&line), first(&plain));
        assert!(plain.split(',').skip(n).all(|v| v == "0"), "{plain}");
    }

    /// The stand-in's columns by cause (`crate::standin::Causes`): the slots
    /// of each cause and then the oldest of each, in the order of
    /// `crate::standin::CAUSE_NAMES`, the last columns; every column before
    /// them as a window without them writes it, and zeros in theirs.
    #[test]
    fn the_standin_cause_columns_are_written_in_their_place() {
        let mut causes = crate::standin::Causes::default();
        for i in 0..14 {
            causes.slots[i] = 3 + i as u64;
            causes.oldest_ms[i] = 1_000 * (i as u64 + 1) + 7;
        }
        let w = Window { frames: 20, secs: 1.0, standin_causes: causes, ..Window::default() };
        let mut line = String::new();
        w.line(3.0, &mut line);
        let header = windows_header();
        let by_name: std::collections::BTreeMap<&str, &str> = header.split(',').zip(line.split(',')).collect();
        for (i, name) in crate::standin::CAUSE_NAMES.iter().enumerate() {
            // (Not per frame: slots at the window's end, and an age.)
            assert_eq!(by_name[format!("standin_cause_{name}").as_str()], (3 + i).to_string());
            assert_eq!(by_name[format!("standin_cause_{name}_ms").as_str()], (1_000 * (i + 1) + 7).to_string());
        }
        let n = COLUMNS.iter().position(|c| *c == "standin_cause_queued").unwrap();
        assert_eq!(n + 28, COLUMNS.len());
        assert_eq!(COLUMNS[n + 14], "standin_cause_queued_ms");
        let before = Window { frames: 20, secs: 1.0, ..Window::default() };
        let mut plain = String::new();
        before.line(3.0, &mut plain);
        let first = |l: &str| l.split(',').take(n).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(first(&line), first(&plain));
        assert!(plain.split(',').skip(n).all(|v| v == "0"), "{plain}");
    }

    /// The header as builds before these columns wrote it: a reader of
    /// such a file's columns, by place or by name, reads a newer file too.
    const RELEASED: &str = "at_s,frames,fps,frame_ms,median_ms,p95_ms,p99_ms,longest_ms,over_50ms,over_100ms,preparing_ms,\
        gpu_wait_ms,copy_ms,copy_mb,texture_ms,texture_mb,back_ms,back_mb,submit_ms,ask_ms,ask_finding_ms,under_flights_ms,\
        steps_ms,refresh_ms,copies_fills_ms,snapshots_ms,card_copies_ms,send_ms,lock_wait_ms,plan_ms,flights_wait_ms,heaps_ms,\
        after_send_ms,card_idle_ms,card_idle_behind_ms,card_stood_ms,card_busy_pct,draws,dropped,indirect,left_out,\
        pipelines_making,ram_resident_mb,ram_commit_mb,vram_used_mb,vram_budget_mb,shared_used_mb,protect_n,protect_ms,query_n,\
        query_ms,watch_n,watch_ms,map_n,map_ms,alloc_n,alloc_ms,faults_n,faults_ms,vram_blocks_free_mb,vram_card_copies_mb,\
        vram_targets_mb,vram_textures_mb";

    #[test]
    fn new_columns_come_after_the_released_ones() {
        let header = windows_header();
        assert_eq!(RELEASED.split(',').count(), 63);
        let new = header.strip_prefix(RELEASED).expect("the released columns first, as they were");
        assert_eq!(
            new,
            ",sync_wake_n,sync_wake_ms,sync_reset_n,sync_reset_ms,sync_wait_n,heap_alloc_n,heap_free_n,ranges_wait_n,\
             ranges_wait_ms,journal_read_wait_n,journal_read_wait_ms,journal_note_wait_n,journal_note_wait_ms,guards_wait_n,\
             guards_wait_ms,refresh_asked_mb,line_busy_ms,line_unfold_ms,line_wait_lists_ms,title_room_ms,title_present_ms,\
             thin_calls,thin_ms,prelude_ms,walks_ms,line_busy_direct_ms,line_busy_compute_ms,line_busy_copy_ms,\
             standin_read_n,standin_read_waits_n,standin_read_away_n,standin_read_room_n,standin_read_upload_n,\
             standin_read_lists_n,standin_read_refused_n,standin_read_stale_n,standin_longest_ms,standin_slots,\
             standin_slots_waits,standin_slots_away,standin_slots_room,standin_slots_upload,standin_slots_lists,\
             standin_slots_refused,standin_slots_stale,\
             standin_cause_queued,standin_cause_object,standin_cause_pass_time,standin_cause_pass_bytes,\
             standin_cause_pass_room,standin_cause_pass_memory,standin_cause_unmapped,standin_cause_gone,\
             standin_cause_card_full,standin_cause_evicted,standin_cause_upload,standin_cause_lists,\
             standin_cause_refused,standin_cause_stale,standin_cause_queued_ms,standin_cause_object_ms,\
             standin_cause_pass_time_ms,standin_cause_pass_bytes_ms,standin_cause_pass_room_ms,\
             standin_cause_pass_memory_ms,standin_cause_unmapped_ms,standin_cause_gone_ms,\
             standin_cause_card_full_ms,standin_cause_evicted_ms,standin_cause_upload_ms,standin_cause_lists_ms,\
             standin_cause_refused_ms,standin_cause_stale_ms"
        );
        // The values of a window keep their places too: a window with only the old numbers set.
        let w = Window { frames: 10, secs: 1.0, vram_terms: [1, 2, 3, 4], ..Window::default() };
        let mut line = String::new();
        w.line(1.0, &mut line);
        let values: Vec<&str> = line.split(',').collect();
        assert_eq!(values[59..63], ["1", "2", "3", "4"]);
        assert!(values[63..].iter().all(|v| *v == "0"), "{line}");
    }

    /// The lock columns are named as the counts are (`crate::wincount::LOCKS`), in their order.
    #[cfg(windows)]
    #[test]
    fn the_lock_columns_are_the_counted_locks() {
        let at = COLUMNS.iter().position(|c| *c == "ranges_wait_n").unwrap();
        for (i, lock) in crate::wincount::LOCKS.iter().enumerate() {
            assert_eq!(COLUMNS[at + 2 * i], format!("{lock}_wait_n"));
            assert_eq!(COLUMNS[at + 2 * i + 1], format!("{lock}_wait_ms"));
        }
    }

    #[test]
    fn windows_are_timed_from_the_first_windows_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("windows.csv");
        let start = Instant::now() + Duration::from_secs(10);
        let mut windows = Windows { csv: Csv::create(&path, &windows_header(), start).unwrap(), began: None };
        let w = Window { frames: 30, secs: 1.0, ..Window::default() };
        windows.window(start, &w);
        windows.window(start + Duration::from_millis(1500), &Window { secs: 1.5, ..w.clone() });
        windows.csv.finish();
        let lines = read(&path);
        assert_eq!(lines.len(), 3);
        let at: Vec<&str> = lines[1..].iter().map(|l| l.split(',').next().unwrap()).collect();
        assert_eq!(at, ["1", "2.500"]);
    }

    #[test]
    fn a_frame_costs_little_on_average() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cost.csv");
        let start = Instant::now();
        let mut times = Times::new(Csv::create(&path, Times::HEADER, start).unwrap());
        let n = 100_000u64;
        let began = Instant::now();
        for i in 0..n {
            times.frame(start + Duration::from_micros(i * 16_667));
        }
        let per = began.elapsed() / n as u32;
        times.csv.finish();
        // Generous for debug builds and loaded CI machines; release is about 100 ns.
        assert!(per < Duration::from_micros(20), "{per:?} a frame");
        assert_eq!(read(&path).len() as u64, n);
    }
}
