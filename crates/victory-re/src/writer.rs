//! The writer (§2.3): a bounded queue feeding one thread named `victory-re`, buffered, flushed every second and
//! when it is finished. A full queue drops the record and counts it; the next Frame record carries the count.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::format::{self, Header};
use crate::{Phase, Record};

/// The records the queue holds at most.
pub const QUEUE_RECORDS: usize = 1_000_000;
/// How often the thread takes what is queued.
const TICK: Duration = Duration::from_millis(20);
/// How often it flushes its buffer to the file.
const FLUSH: Duration = Duration::from_secs(1);
/// The file that marks the root of the source tree: nothing is recorded inside a folder that holds it.
pub const ROOT_MARKER: &str = ".victory-root";

struct Shared {
    queue: Mutex<Vec<Record>>,
    capacity: usize,
    dropped: AtomicU32,
    stop: AtomicBool,
}

/// One record file being written.
pub struct Writer {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<io::Result<()>>>>,
}

/// What the writer thread calls once, with its name, when it starts: the launcher's way to keep it off the
/// frame's cores (`victory-gpu`'s `keep_off_the_frames_cores`).
static THREAD_HOOK: OnceLock<fn(&str)> = OnceLock::new();

/// Sets what the writer thread calls once (see [`crate::on_writer_thread`]).
pub fn set_thread_hook(hook: fn(&str)) {
    let _ = THREAD_HOOK.set(hook);
}

impl Writer {
    /// Starts the thread, which writes `header()` (asked when the thread first writes, so what the launcher sets
    /// just after starting is in it) and then every record pushed, to `out`.
    pub fn start(
        out: impl Write + Send + 'static,
        header: impl FnOnce() -> Header + Send + 'static,
        capacity: usize,
    ) -> io::Result<Writer> {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Vec::new()),
            capacity,
            dropped: AtomicU32::new(0),
            stop: AtomicBool::new(false),
        });
        let theirs = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("victory-re".into())
            .spawn(move || run(theirs, out, header))?;
        Ok(Writer {
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// Queues `record`; a full queue (or a finished writer) drops it and counts it. Never waits for room.
    /// Whether it was queued.
    pub fn push(&self, record: &Record) -> bool {
        let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= self.shared.capacity || self.shared.stop.load(Relaxed) {
            drop(queue);
            self.shared.dropped.fetch_add(1, Relaxed);
            return false;
        }
        queue.push(*record);
        true
    }

    /// Queues a Frame record carrying the records dropped since the last one that was queued. A Frame record
    /// that is itself dropped leaves the count for the next.
    pub fn push_frame(
        &self,
        frame: u32,
        time_us: u64,
        draws: u32,
        submissions: u16,
        phase: Phase,
    ) -> bool {
        let dropped = self.shared.dropped.swap(0, Relaxed);
        let queued = self.push(&Record::Frame {
            frame,
            time_us,
            draws,
            submissions,
            phase,
            dropped,
        });
        if !queued {
            self.shared.dropped.fetch_add(dropped, Relaxed);
        }
        queued
    }

    /// The records dropped since the last Frame record.
    pub fn dropped(&self) -> u32 {
        self.shared.dropped.load(Relaxed)
    }

    /// Writes what is queued, flushes and ends the thread. Records pushed afterwards are counted as dropped.
    pub fn finish(&self) -> io::Result<()> {
        // Under the queue's lock, so a push either is queued before the thread's last take or sees the stop.
        {
            let _queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.stop.store(true, Relaxed);
        }
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        match thread {
            Some(thread) => {
                thread.thread().unpark();
                thread
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("the writer thread panicked")))
            }
            None => Ok(()),
        }
    }
}

fn run(shared: Arc<Shared>, out: impl Write, header: impl FnOnce() -> Header) -> io::Result<()> {
    let mut hooked = false;
    let mut out = BufWriter::with_capacity(1 << 20, out);
    let mut header = Some(header);
    let mut taken = Vec::new();
    let mut bytes = Vec::new();
    let mut flushed = Instant::now();
    loop {
        let stop = shared.stop.load(Relaxed);
        if !stop {
            std::thread::park_timeout(TICK);
        }
        if !hooked && let Some(hook) = THREAD_HOOK.get() {
            hook("victory-re");
            hooked = true;
        }
        if let Some(header) = header.take() {
            out.write_all(&header().encode())?;
        }
        std::mem::swap(
            &mut taken,
            &mut *shared.queue.lock().unwrap_or_else(|e| e.into_inner()),
        );
        bytes.clear();
        for record in &taken {
            format::encode(record, &mut bytes);
        }
        taken.clear();
        out.write_all(&bytes)?;
        if stop {
            return out.flush();
        }
        if flushed.elapsed() >= FLUSH {
            out.flush()?;
            flushed = Instant::now();
        }
    }
}

/// The folder holding `.victory-root` that `path` is or lies in, if any. `path` need not exist yet: its deepest
/// existing part is resolved (links followed), and the rest is taken as written.
pub fn checkout_above(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    let resolved = loop {
        if let Ok(resolved) = std::fs::canonicalize(existing) {
            break resolved;
        }
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            // (`..` after a part that does not exist: taken as written below.)
            (None, Some(parent)) => existing = parent,
            _ => break absolute.clone(),
        }
    };
    let resolved = rest.iter().rev().fold(resolved, |p, part| p.join(part));
    // Both spellings are walked: a link into the tree and a path written through the tree are both refused.
    [resolved.as_path(), absolute.as_path()]
        .into_iter()
        .flat_map(Path::ancestors)
        .find(|a| a.join(ROOT_MARKER).is_file())
        .map(Path::to_path_buf)
}

/// `re-<stamp>.vre` for a run that began at `unix_us`: the stamp is the UTC date and time and the process's id.
pub fn file_name(unix_us: u64, pid: u32) -> String {
    let secs = unix_us / 1_000_000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (the proleptic Gregorian calendar).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "re-{year:04}{month:02}{day:02}-{:02}{:02}{:02}-{pid}.vre",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Creates `dir` and a new record file in it, refusing a folder inside the source tree.
pub fn create(dir: &Path, unix_us: u64) -> io::Result<(std::fs::File, PathBuf)> {
    if let Some(root) = checkout_above(dir) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is inside the source tree at {} (it holds {ROOT_MARKER}); records are written outside it",
                dir.display(),
                root.display()
            ),
        ));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(file_name(unix_us, std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok((file, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{FLAG_DIAGNOSTICS, read_bytes};
    use crate::{ChunkId, EndHow};

    /// A sink the test can read after the thread has finished.
    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<u8>>>);

    impl Write for Out {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn end(id: u32) -> Record {
        Record::ChunkEnd {
            id: ChunkId(id),
            frame: id,
            how: EndHow::Freed,
        }
    }

    /// What is pushed from several threads is in the file after `finish`, each thread's records in its order,
    /// behind the header the launcher gave; a push after `finish` is counted as dropped.
    #[test]
    fn records_pushed_are_written_in_order() {
        let out = Out::default();
        let header = Header {
            version: 1,
            flags: FLAG_DIAGNOSTICS,
            image_base: 0x1_4000_0000,
            ..Header::default()
        };
        let writer = Arc::new(Writer::start(out.clone(), move || header, 10_000).unwrap());
        let threads: Vec<_> = (0..4u32)
            .map(|t| {
                let writer = Arc::clone(&writer);
                std::thread::spawn(move || {
                    for i in 0..1000 {
                        assert!(writer.push(&end(t << 16 | i)));
                        if i % 250 == 0 {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert!(writer.push_frame(1, 5, 6, 7, Phase::Play));
        writer.finish().unwrap();
        assert!(!writer.push(&end(9)));
        assert_eq!(writer.dropped(), 1);
        let file = read_bytes(&out.0.lock().unwrap()).unwrap();
        assert_eq!(file.header, header);
        assert_eq!(file.records.len(), 4001);
        assert_eq!(
            file.records[4000],
            Record::Frame {
                frame: 1,
                time_us: 5,
                draws: 6,
                submissions: 7,
                phase: Phase::Play,
                dropped: 0
            }
        );
        for t in 0..4u32 {
            let ids: Vec<u32> = file
                .records
                .iter()
                .filter_map(|r| match r {
                    Record::ChunkEnd { id, .. } if id.0 >> 16 == t => Some(id.0 & 0xFFFF),
                    _ => None,
                })
                .collect();
            assert_eq!(ids, (0..1000).collect::<Vec<_>>());
        }
    }

    /// A full queue drops and counts without waiting; the next Frame record that is queued carries the count,
    /// and a Frame record that is itself dropped leaves it for the one after.
    #[test]
    fn a_full_queue_drops_and_the_next_frame_says_how_many() {
        let out = Out::default();
        // The thread is held in its header call, so the queue (room for three) fills.
        let gate = Arc::new(std::sync::Barrier::new(2));
        let held = Arc::clone(&gate);
        let writer = Writer::start(
            out.clone(),
            move || {
                held.wait();
                Header::default()
            },
            3,
        )
        .unwrap();
        let queued: Vec<bool> = (0..8).map(|i| writer.push(&end(i))).collect();
        assert_eq!(
            queued,
            [true, true, true, false, false, false, false, false]
        );
        assert_eq!(writer.dropped(), 5);
        // A frame record with no room: dropped itself, and the count (now six) is kept.
        assert!(!writer.push_frame(1, 0, 0, 0, Phase::Play));
        assert_eq!(writer.dropped(), 6);
        gate.wait();
        // The thread takes the queue; then there is room.
        let began = Instant::now();
        while !writer.push_frame(2, 0, 0, 0, Phase::Play) {
            assert!(
                began.elapsed() < Duration::from_secs(20),
                "the writer thread never took the queue"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        writer.finish().unwrap();
        let file = read_bytes(&out.0.lock().unwrap()).unwrap();
        assert_eq!(file.records[..3], [end(0), end(1), end(2)]);
        let Record::Frame {
            frame: 2, dropped, ..
        } = file.records[3]
        else {
            panic!("{:?}", file.records[3])
        };
        // The six before the gate opened, and each try of this frame record that found no room.
        assert!(dropped >= 6, "{dropped}");
        assert_eq!(u64::from(dropped), file.dropped());
        assert_eq!(writer.dropped(), 0);
    }

    /// The writer refuses a folder inside a tree that holds the root marker, however it is spelled, and writes
    /// beside such a tree.
    #[test]
    fn a_folder_inside_the_checkout_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        std::fs::create_dir_all(tree.join("a/b")).unwrap();
        std::fs::write(tree.join(ROOT_MARKER), "marker").unwrap();
        let outside = tmp.path().join("runs/one");
        for inside in [
            tree.clone(),
            tree.join("a/b"),
            tree.join("a/b/not/yet/there"),
            tree.join("a/../new"),
        ] {
            let refused = create(&inside, 0).unwrap_err();
            assert_eq!(
                refused.kind(),
                io::ErrorKind::PermissionDenied,
                "{}",
                inside.display()
            );
            assert!(!tree.join("a/b/not").exists() && !tree.join("new").exists());
        }
        #[cfg(unix)]
        {
            let link = tmp.path().join("link");
            std::os::unix::fs::symlink(tree.join("a"), &link).unwrap();
            assert!(create(&link.join("deeper"), 0).is_err());
        }
        // This crate's own folder is inside the real tree.
        assert!(checkout_above(Path::new(env!("CARGO_MANIFEST_DIR"))).is_some());
        let (_, path) = create(&outside, 1_800_000_000_000_000).unwrap();
        assert!(path.starts_with(&outside));
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with("re-20270115-080000-") && name.ends_with(".vre"),
            "{name}"
        );
        assert_eq!(file_name(0, 7), "re-19700101-000000-7.vre");
        assert_eq!(
            file_name(951_782_399_000_000, 1),
            "re-20000228-235959-1.vre"
        );
        assert_eq!(
            file_name(951_782_400_000_000, 1),
            "re-20000229-000000-1.vre"
        );
    }
}
