//! Work for a list that a thread of ours does while the title records on:
//! the pass over the heap's buffer views (`crate::draw`), which took 12 to 17
//! ms of one recording thread at the frame's first list that needs it, with
//! the submission of that list, and of those behind it, waiting.
//! `VICTORY_HEAP_PASS_ASIDE=0`: done where it is needed, as before.
//!
//! What it finds are refreshes of host copies, which are steps of the list
//! for its submission, and what it makes are descriptors, which the card
//! reads when the list runs: both are there when the list is closed
//! (`HostList::close` waits), and the refreshes stand at the place in the
//! list's steps where the pass was begun.
//!
//! Or rather, with `VICTORY_SWEEP_FIRST` (on), the refreshes stand in the
//! first list **submitted** of those that pick views of the heap in the
//! frame of the pass ([`Sweeps`]), at the place where it first picks. The
//! pass is begun by whichever list is translated first in a frame, and lists
//! are translated on many threads, in no order: a list submitted ahead of it
//! that reads the heap's buffers ran on what the last refresh had left, the
//! frame before's. `VICTORY_SWEEP_FIRST=0`: in the list that began it, as
//! before.

use std::sync::Arc;

use super::*;

/// A host copy, and the title memory of it (from, to).
pub(crate) type Refresh = (std::sync::Arc<crate::shadow::Shadow>, u64, u64);

/// What is being found, until it is. With `VICTORY_SWEEP_FIRST` what was
/// found is shared by the lists of a frame given it ([`given`]), and by the
/// next frame's first list if its own pass has not ended by then.
pub(crate) struct Coming(Mutex<Option<Arc<Vec<Refresh>>>>, std::sync::Condvar);

/// Since the last frame line: microseconds lists waited at their close.
pub(crate) static WAITED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Coming {
    fn new() -> Self {
        Coming(Mutex::new(None), std::sync::Condvar::new())
    }

    /// What was found, taken (the list that began the pass alone has it).
    pub(crate) fn wait(&self) -> Vec<Refresh> {
        let began = std::time::Instant::now();
        let _waiting = crate::timeline::span("a list's close waits for the heap's views");
        let mut found = self.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(found) = found.take() {
                WAITED.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
                return Arc::unwrap_or_clone(found);
            }
            found = self.1.wait(found).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// What was found, waited for (the microseconds added to `into`) and
    /// left for others too.
    fn shared(&self, into: &std::sync::atomic::AtomicU64) -> Arc<Vec<Refresh>> {
        let began = std::time::Instant::now();
        let mut found = self.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(found) = found.as_ref() {
                into.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
                return found.clone();
            }
            found = self.1.wait(found).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Waits until it is found, at the close of the list that began the
    /// pass (the descriptors the pass makes are there when it runs, as
    /// before), and leaves what was found for the lists given it
    /// (`VICTORY_SWEEP_FIRST`).
    pub(crate) fn ended(&self) {
        let _waiting = crate::timeline::span("a list's close waits for the heap's views");
        let _ = self.shared(&WAITED);
    }

    /// What was found, if it was by now.
    fn now(&self) -> Option<Arc<Vec<Refresh>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn found(&self, what: Vec<Refresh>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(what));
        self.1.notify_all();
    }
}

#[cfg(test)]
thread_local! {
    /// A test's choice for [`sweep_first`], for its thread only.
    static TEST_SWEEP_FIRST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the refreshes of the pass over the heap's buffer views go to the
/// first list submitted of those of its frame that pick views of the heap
/// (`VICTORY_SWEEP_FIRST`, on; `0`: to the list that began the pass, as
/// before). Nothing changes with `VICTORY_HEAP_PASS_ASIDE=0`.
///
/// The pass runs once a frame, begun by whichever list is translated first,
/// and its refreshes stood in that list. Lists are translated on many
/// threads, in no order: one submitted ahead of it that reads the heap's
/// buffers ran on what they held when the last refresh was submitted, a
/// frame or two before (ReVIctory found the title's scene data go up with a
/// later list than the first that reads it in four frames of ten, in a
/// recording of 1,148: the frame's culling ran on old data, what drew after
/// it on new, and objects vanished for a frame).
///
/// If the frame's pass has not ended when that list is submitted, it is
/// given the newest pass that has (a refresh reads title memory as the list
/// is submitted, and the ranges the pass finds change little from frame to
/// frame), and the list that began the frame's pass what is left of it
/// ([`Sweeps::turn`]): no submission waits for a pass. A range is brought up
/// to date once a frame, as before, now at the frame's first list submitted
/// that reads it: what the title writes into it between that list's
/// submission and a later one's is seen by the later lists a frame late (as
/// what it wrote between lists was before, by the lists ahead of the one
/// that began the pass).
///
/// Ported from ReTerryDavis/ReVIctory b2a3e09a (zeex64, GPL-3.0), adapted:
/// a list belongs to the frame of the pass as `crate::draw` reckons it, not
/// to the frame of the presents. ReVIctory review 2026-12-02.
pub(crate) fn sweep_first() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_SWEEP_FIRST.get() {
        return on;
    }
    crate::toggled!("VICTORY_SWEEP_FIRST")
}

/// Where a list picks views of a heap ([`sweep_first`]): the heap (its
/// address), the frame of the pass over it the list belongs to, the place
/// among its steps where it first picks, and the pass it began itself, if
/// it did.
pub(crate) struct Pick {
    pub(crate) heap: usize,
    pub(crate) frame: u64,
    pub(crate) at: usize,
    pub(crate) own: Option<Arc<Coming>>,
}

/// A refresh by its host copy and range.
type Key = (usize, u64, u64);

fn key(r: &Refresh) -> Key {
    (Arc::as_ptr(&r.0) as usize, r.1, r.2)
}

/// A pass over a heap's buffer views: the heap, its frame, the pass, and
/// what the lists of its frame were given so far (none before the first).
struct Sweep {
    heap: usize,
    frame: u64,
    pass: Arc<Coming>,
    placed: Option<std::collections::HashSet<Key>>,
}

/// The passes over heaps' buffer views begun lately ([`sweep_first`]).
pub(crate) struct Sweeps {
    passes: std::collections::VecDeque<Sweep>,
    /// How many are kept, of each heap.
    kept: usize,
}

impl Default for Sweeps {
    fn default() -> Self {
        Self::new()
    }
}

impl Sweeps {
    /// Passes kept of each heap: the lists of a frame are submitted within a
    /// frame or two of it, and a window of title memory a pass found is let
    /// go of four frames after nothing holds it.
    const KEPT: usize = 4;

    const fn new() -> Self {
        Sweeps {
            passes: std::collections::VecDeque::new(),
            kept: Self::KEPT,
        }
    }

    /// The pass over `heap` of `frame` begins.
    fn begun(&mut self, heap: usize, frame: u64, pass: &Arc<Coming>) {
        self.passes.retain(|s| (s.heap, s.frame) != (heap, frame));
        self.passes.push_back(Sweep {
            heap,
            frame,
            pass: pass.clone(),
            placed: None,
        });
        if self.passes.iter().filter(|s| s.heap == heap).count() > self.kept
            && let Some(oldest) = self.passes.iter().position(|s| s.heap == heap)
        {
            self.passes.remove(oldest);
        }
    }

    /// The pass whose refreshes a list that picks views at `pick` is given
    /// as it is submitted, and whether it is another frame's:
    /// - the first such list of the frame: the frame's pass if it has
    ///   ended; else the newest of the heap that has; else the frame's,
    ///   waited for (only before any has ended);
    /// - the list that began the frame's pass, after: that, of which it is
    ///   given what the first was not ([`Sweeps::rest`]);
    /// - any other: none;
    /// - a pass not kept any more: the list that began it, all of it, as
    ///   before.
    fn turn(&mut self, pick: &Pick) -> Option<(Arc<Coming>, bool)> {
        let own = || pick.own.clone().map(|own| (own, false));
        let Some(at) = self
            .passes
            .iter()
            .position(|s| (s.heap, s.frame) == (pick.heap, pick.frame))
        else {
            return own();
        };
        if self.passes[at].placed.is_some() {
            return own();
        }
        self.passes[at].placed = Some(std::collections::HashSet::new());
        let frames = self.passes[at].pass.clone();
        if frames.now().is_some() {
            return Some((frames, false));
        }
        let ended = self
            .passes
            .iter()
            .rev()
            .filter(|s| s.heap == pick.heap)
            .find(|s| s.pass.now().is_some());
        Some(ended.map_or((frames, false), |s| (s.pass.clone(), true)))
    }

    /// Of `found`, what the lists of `pick`'s frame were not given yet (all
    /// of it for a pass not kept any more); it is theirs now.
    fn rest(&mut self, pick: &Pick, found: &[Refresh]) -> Vec<Refresh> {
        let sweep = self
            .passes
            .iter_mut()
            .find(|s| (s.heap, s.frame) == (pick.heap, pick.frame));
        match sweep.and_then(|s| s.placed.as_mut()) {
            Some(placed) => found
                .iter()
                .filter(|r| placed.insert(key(r)))
                .cloned()
                .collect(),
            None => found.to_vec(),
        }
    }
}

static SWEEPS: Mutex<Sweeps> = Mutex::new(Sweeps::new());

/// Since the last frame line: lists given refreshes as they were submitted,
/// those of them that had not begun the pass, those given another frame's
/// pass, the refreshes, and the microseconds they waited for a pass
/// ([`sweep_first`]).
static GIVEN: [std::sync::atomic::AtomicU64; 5] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// As [`begin`], of the pass over the buffer views of the heap at `heap` of
/// `frame`, whose refreshes lists are given as they are submitted
/// ([`given`]).
pub(crate) fn sweep(
    heap: usize,
    frame: u64,
    work: impl FnOnce() -> Vec<Refresh> + Send + 'static,
) -> Arc<Coming> {
    let coming = begin(work);
    SWEEPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .begun(heap, frame, &coming);
    coming
}

/// What a list that picks views at `pick` is given as it is submitted
/// ([`Sweeps::turn`], [`Sweeps::rest`]).
pub(crate) fn given(pick: &Pick) -> Option<Vec<Refresh>> {
    let sweeps = || SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
    let (pass, other) = sweeps().turn(pick)?;
    // (Not under the lock: lists that begin passes take it.)
    let found = {
        let _waiting = crate::timeline::span("a submission waits for the heap's views");
        pass.shared(&GIVEN[4])
    };
    let out = sweeps().rest(pick, &found);
    if !out.is_empty() {
        GIVEN[0].fetch_add(1, Ordering::Relaxed);
        GIVEN[1].fetch_add(u64::from(pick.own.is_none()), Ordering::Relaxed);
        GIVEN[2].fetch_add(u64::from(other), Ordering::Relaxed);
        GIVEN[3].fetch_add(out.len() as u64, Ordering::Relaxed);
    }
    Some(out)
}

/// For the frame-rate line.
pub(super) fn log(frames: f64) {
    let [lists, moved, other, refreshes, waited] = GIVEN
        .each_ref()
        .map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames);
    if lists > 0.0 {
        tracing::info!(
            "the heap's buffers, per frame (VICTORY_SWEEP_FIRST): brought up to date by {lists:.2} lists as they were submitted, \
             {moved:.2} of them not the one that began the pass, {other:.2} with an earlier frame's pass that had ended; \
             {refreshes:.0} refreshes, {:.2} ms waited for a pass",
            waited / 1e3
        );
    }
}

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_PASS_ASIDE").is_none_or(|v| v != "0"))
}

type Job = Box<dyn FnOnce() + Send>;

/// `work` begins on the thread for it, one after another; here and now if
/// there is no such thread.
pub(crate) fn begin(work: impl FnOnce() -> Vec<Refresh> + Send + 'static) -> std::sync::Arc<Coming> {
    static THREAD: OnceLock<Option<Mutex<std::sync::mpsc::Sender<Job>>>> = OnceLock::new();
    let coming = std::sync::Arc::new(Coming::new());
    let told = coming.clone();
    let job: Job = Box::new(move || {
        // (However it ends, the list that waits goes on.)
        let _aside = crate::timeline::span("beside: the heap's views");
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default();
        told.found(found);
    });
    let thread = THREAD.get_or_init(|| {
        let (send, jobs) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("victory-aside".into())
            .spawn(move || {
                crate::cores::keep_on_fast_cores("victory-aside");
                // (The submitting thread waits for its pass at the lists' close.)
                let mut priority = crate::cores::Priority::new();
                jobs.into_iter().for_each(|job| {
                    priority.keep();
                    job()
                })
            })
            .ok()
            .map(|_| Mutex::new(send))
    });
    match thread {
        Some(send) => {
            if let Err(job) = send.lock().unwrap_or_else(|e| e.into_inner()).send(job) {
                (job.0)();
            }
        }
        None => job(),
    }
    coming
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{ConstantFills, Step, put_given, put_in};
    use crate::shadow::Shadow;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn what_is_found_is_waited_for_and_a_panic_lets_the_list_go_on() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let coming = begin(move || {
            let _ = wait.recv();
            Vec::new()
        });
        assert!(coming.now().is_none());
        go.send(()).unwrap();
        assert!(coming.wait().is_empty());
        assert!(begin(|| panic!("a panic of the work")).wait().is_empty());
        assert!(begin(Vec::new).wait().is_empty());
        // What was found, the very refreshes, taken as before: nothing is
        // left behind (`VICTORY_SWEEP_FIRST=0`).
        let shadow = copy();
        let found = vec![(shadow.clone(), COPY, COPY + 64), (shadow, COPY + 128, COPY + 192)];
        let keys: Vec<Key> = found.iter().map(key).collect();
        let sent = found;
        let coming = begin(move || sent);
        assert_eq!(coming.wait().iter().map(key).collect::<Vec<_>>(), keys);
        assert!(coming.now().is_none());
    }

    /// Where the tests' host copy lies, and its two heaps (addresses).
    const COPY: u64 = 0x9100_0000;
    const HEAPS: [usize; 2] = [0x7000, 0x8000];

    fn copy() -> Arc<Shadow> {
        let data = Box::leak(vec![0u8; 1 << 13].into_boxed_slice()).as_mut_ptr();
        Shadow::unbacked(COPY, data, 1 << 13, false)
    }

    /// `VICTORY_SWEEP_FIRST` (ReVIctory b2a3e09a; ReVIctory review
    /// 2026-12-02): the first list of a frame submitted that picks is given
    /// its frame's pass if it has ended, else the newest that has, else its
    /// frame's (waited for); the list that began the frame's pass is given
    /// then what the first was not; any other list nothing; a list of
    /// another heap or frame none of it; the list that began a pass no
    /// longer kept, all of it, as before. The close of the list that began
    /// a pass waits for it and leaves it to the others.
    #[test]
    fn the_first_list_of_a_frame_is_given_a_pass_that_has_ended() {
        let shadow = copy();
        let r = |k: u64| (shadow.clone(), COPY + k * 64, COPY + k * 64 + 64);
        let pass = |found: Option<Vec<Refresh>>| {
            let coming = Arc::new(Coming::new());
            if let Some(found) = found {
                coming.found(found);
            }
            coming
        };
        let pick = |heap, frame, own: Option<&Arc<Coming>>| Pick {
            heap,
            frame,
            at: 0,
            own: own.cloned(),
        };
        let same = |a: Option<(Arc<Coming>, bool)>, b: &Arc<Coming>, other: bool| {
            a.is_some_and(|(a, o)| Arc::ptr_eq(&a, b) && o == other)
        };
        let starts = |v: Vec<Refresh>| -> Vec<u64> { v.iter().map(|r| r.1 - COPY).collect() };
        let mut sweeps = Sweeps::default();
        assert!(sweeps.turn(&pick(7, 1, None)).is_none());
        // Frame 1, its pass ended: the first list submitted, which did not
        // begin it, all of it; the one that began it, after, nothing more;
        // another list nothing; another heap's or frame's none of it.
        let one = pass(Some(vec![r(0), r(1)]));
        sweeps.begun(7, 1, &one);
        assert!(sweeps.turn(&pick(8, 1, None)).is_none());
        assert!(sweeps.turn(&pick(7, 2, None)).is_none());
        let first = pick(7, 1, None);
        assert!(same(sweeps.turn(&first), &one, false));
        assert_eq!(starts(sweeps.rest(&first, &one.shared(&GIVEN[4]))), [0, 64]);
        assert!(sweeps.turn(&pick(7, 1, None)).is_none());
        let began = pick(7, 1, Some(&one));
        assert!(same(sweeps.turn(&began), &one, false));
        assert!(sweeps.rest(&began, &one.shared(&GIVEN[4])).is_empty());
        // Frame 2, its pass not ended: the first list is given frame 1's;
        // the one that began frame 2's what that did not hold.
        let two = pass(None);
        sweeps.begun(7, 2, &two);
        let first = pick(7, 2, None);
        assert!(same(sweeps.turn(&first), &one, true));
        assert_eq!(starts(sweeps.rest(&first, &one.shared(&GIVEN[4]))), [0, 64]);
        assert!(sweeps.turn(&pick(7, 2, None)).is_none());
        two.found(vec![r(1), r(2)]);
        let began = pick(7, 2, Some(&two));
        assert!(same(sweeps.turn(&began), &two, false));
        assert_eq!(starts(sweeps.rest(&began, &two.shared(&GIVEN[4]))), [128]);
        // The list that began it submitted first: all of it, as before.
        let three = pass(Some(vec![r(3)]));
        sweeps.begun(7, 3, &three);
        let began = pick(7, 3, Some(&three));
        assert!(same(sweeps.turn(&began), &three, false));
        assert_eq!(starts(sweeps.rest(&began, &three.shared(&GIVEN[4]))), [192]);
        assert!(sweeps.turn(&pick(7, 3, None)).is_none());
        // A heap's first pass, not ended: that one (waited for).
        let nine = pass(None);
        sweeps.begun(9, 0, &nine);
        assert!(same(sweeps.turn(&pick(9, 0, None)), &nine, false));
        // A pass begun again for a heap and frame stands for the first.
        let again = pass(Some(vec![r(4)]));
        sweeps.begun(9, 1, &pass(Some(vec![r(5)])));
        sweeps.begun(9, 1, &again);
        assert!(same(sweeps.turn(&pick(9, 1, None)), &again, false));
        // Past those kept of its heap (others' are not counted): only the
        // list that began it, all of it.
        let old = pass(Some(vec![r(6)]));
        sweeps.begun(5, 0, &old);
        for frame in 1..=Sweeps::KEPT as u64 {
            sweeps.begun(5, frame, &pass(None));
        }
        assert!(sweeps.turn(&pick(5, 0, None)).is_none());
        let began = pick(5, 0, Some(&old));
        assert!(same(sweeps.turn(&began), &old, false));
        assert_eq!(starts(sweeps.rest(&began, &old.shared(&GIVEN[4]))), [384]);
        assert!(sweeps.passes.iter().any(|s| (s.heap, s.frame) == (7, 1)));
        // The close of the list that began a pass waits for it, and leaves
        // what it found to the lists given it.
        let found = r(7);
        let four = begin(move || vec![found]);
        four.ended();
        assert_eq!(four.shared(&GIVEN[4]).len(), 1);
        assert_eq!(four.wait().len(), 1);
        // The switch, as a test chooses it.
        TEST_SWEEP_FIRST.set(Some(false));
        assert!(!sweep_first());
        TEST_SWEEP_FIRST.set(Some(true));
        assert!(sweep_first());
        TEST_SWEEP_FIRST.set(None);
    }

    // The model of `VICTORY_SWEEP_FIRST`: lists that pick views of the
    // heaps' buffers, translated in one random order and submitted in
    // another over a few frames, as `State::heap_buffers`, `HostList::close`
    // and `Host::submit` treat them before and now. Its pieces are the
    // code's (`Coming`, `Sweeps`, `put_in`, `put_given`); what it does
    // around them is what those functions do, step by step.

    /// A seeded xorshift.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// What the pass over heap `h` of `frame` finds: ranges of 64 bytes,
    /// the first the same in every frame (most of what a pass finds is),
    /// up to two more that change from frame to frame and heap to heap.
    fn finds(shadow: &Arc<Shadow>, h: usize, frame: u64) -> Vec<Refresh> {
        let base = COPY + h as u64 * 0x1000;
        let more = (0..(frame + h as u64) % 3).map(|k| 1 + (frame + 2 * k) % 4);
        std::iter::once(0)
            .chain(more)
            .map(|n| {
                let at = base + n * 64;
                (shadow.clone(), at, at + 64)
            })
            .collect()
    }

    #[derive(Clone, Copy, Debug)]
    enum Ev {
        /// A step of a list's recording that is no refresh.
        Rec(usize),
        /// A list's first shader that picks views of heap `.1`
        /// (`State::heap_buffers`).
        Pick(usize, usize),
        Close(usize),
        Submit(usize),
        /// A frame begins (`crate::frame::current`).
        Frame,
        /// The title writes the heaps' buffers.
        Write,
        /// The pass begun first of those not ended ends.
        End,
    }

    /// The code the model runs: before; now, with the switch off or on; and
    /// two that are broken on purpose (the negative controls): the frame's
    /// turn taken at the close of the list that began its pass, in the
    /// order lists are translated, and a pass given whole to every list of
    /// its frame that picks.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Way {
        Old,
        Now(bool),
        AtClose,
        EveryReader,
    }

    #[derive(Default)]
    struct List {
        steps: Vec<Step>,
        fills: ConstantFills<u32>,
        coming: Option<(usize, Arc<Coming>)>,
        picks: Vec<Pick>,
        /// `HostList::first_use` of each heap's stride table.
        used: [bool; 2],
        /// What its shaders read: the heap and the frame it picked in.
        reads: Vec<(usize, u64)>,
    }

    #[derive(Default, PartialEq, Debug)]
    struct Trace {
        /// After every event, every list's steps: a refresh as its range,
        /// any other as none.
        steps: Vec<Vec<Vec<Option<(usize, usize)>>>>,
        /// At every submission: the list, and for each range it reads (heap,
        /// frame, start) what the title had written when its host copy was
        /// last brought up to date.
        seen: Vec<(usize, Vec<(usize, u64, u64, u64)>)>,
    }

    struct Model<'a> {
        way: Way,
        shadow: &'a Arc<Shadow>,
        sweeps: Sweeps,
        lists: Vec<List>,
        frame: u64,
        /// `HostHeap::buffer_frame` of each heap.
        buffer_frame: [u64; 2],
        /// The passes begun: heap, frame, the pass, the list that began it.
        passes: Vec<(usize, u64, Arc<Coming>, usize)>,
        /// What the title wrote so far, and what each range's host copy
        /// holds of it.
        title: u64,
        host: HashMap<u64, u64>,
        /// By heap and frame: its first list submitted that read it, what
        /// the title had written then, whether the frame's pass had ended
        /// then, and the frame's ranges that list's steps refresh.
        first: HashMap<(usize, u64), (usize, u64, bool, Vec<u64>)>,
        trace: Trace,
    }

    impl Model<'_> {
        fn new(way: Way, n: usize, shadow: &Arc<Shadow>) -> Model<'_> {
            Model {
                way,
                shadow,
                // (Every pass of the model kept: those not kept any more are
                // the test above's.)
                sweeps: Sweeps {
                    passes: std::collections::VecDeque::new(),
                    kept: usize::MAX,
                },
                lists: (0..n).map(|_| List::default()).collect(),
                frame: 0,
                buffer_frame: [u64::MAX; 2],
                passes: Vec::new(),
                title: 0,
                host: HashMap::new(),
                first: HashMap::new(),
                trace: Trace::default(),
            }
        }

        fn pass_of(&self, h: usize, frame: u64) -> &Arc<Coming> {
            &self
                .passes
                .iter()
                .find(|p| (p.0, p.1) == (h, frame))
                .unwrap()
                .2
        }

        /// A pass waited for ends now if it has not (one thread here).
        fn end(&self, pass: &Arc<Coming>) {
            if pass.now().is_none() {
                let (h, frame, ..) = self
                    .passes
                    .iter()
                    .find(|p| Arc::ptr_eq(&p.2, pass))
                    .unwrap();
                pass.found(finds(self.shadow, *h, *frame));
            }
        }

        /// The pass over heap `h` of the frame begins (`aside::begin`).
        fn begin(&mut self, i: usize, h: usize) -> Arc<Coming> {
            let pass = Arc::new(Coming::new());
            self.passes.push((h, self.frame, pass.clone(), i));
            pass
        }

        /// `HostList::take_coming`.
        fn take_coming(&mut self, i: usize) {
            let Some((at, pass)) = self.lists[i].coming.take() else {
                return;
            };
            self.end(&pass);
            let found = pass.wait();
            let list = &mut self.lists[i];
            let steps = found
                .into_iter()
                .map(|(s, from, to)| Step::Refresh(s, from as usize, (to - from) as usize));
            put_in(&mut list.steps, &mut list.fills, at, steps);
        }

        /// `State::heap_buffers` before, from the list's first use of heap
        /// `h`'s table on (with `VICTORY_HEAP_PASS_ASIDE`).
        fn old_heap_buffers(&mut self, i: usize, h: usize) {
            if std::mem::replace(&mut self.lists[i].used[h], true) {
                return;
            }
            let frame = self.frame;
            self.lists[i].reads.push((h, frame));
            if std::mem::replace(&mut self.buffer_frame[h], frame) == frame {
                return;
            }
            let pass = self.begin(i, h);
            // `HostList::refreshes_coming`.
            self.take_coming(i);
            let at = self.lists[i].steps.len();
            self.lists[i].coming = Some((at, pass));
        }

        /// `State::heap_buffers` now, the same part.
        fn heap_buffers(&mut self, i: usize, h: usize) {
            if std::mem::replace(&mut self.lists[i].used[h], true) {
                return;
            }
            let frame = self.frame;
            self.lists[i].reads.push((h, frame));
            let first = matches!(self.way, Way::Now(true) | Way::AtClose | Way::EveryReader);
            let heap = HEAPS[h];
            if std::mem::replace(&mut self.buffer_frame[h], frame) == frame {
                if first {
                    // `HostList::picks_from`.
                    let at = self.lists[i].steps.len();
                    self.lists[i].picks.push(Pick {
                        heap,
                        frame,
                        at,
                        own: None,
                    });
                }
                return;
            }
            let pass = self.begin(i, h);
            self.take_coming(i);
            let at = self.lists[i].steps.len();
            if first {
                // `HostList::sweep_coming` (`sweep`).
                self.sweeps.begun(heap, frame, &pass);
                self.lists[i].picks.push(Pick {
                    heap,
                    frame,
                    at,
                    own: Some(pass),
                });
            } else {
                // `HostList::refreshes_coming`.
                self.lists[i].coming = Some((at, pass));
            }
        }

        /// `HostList::take_given`, of `picks` (`given`).
        fn take_given(&mut self, i: usize, picks: Vec<Pick>) {
            let mut given = Vec::new();
            for pick in &picks {
                let h = HEAPS.iter().position(|&heap| heap == pick.heap).unwrap();
                let found = if self.way == Way::EveryReader {
                    Some(finds(self.shadow, h, pick.frame))
                } else if let Some((pass, _)) = self.sweeps.turn(pick) {
                    self.end(&pass);
                    let found = pass.shared(&GIVEN[4]);
                    Some(self.sweeps.rest(pick, &found))
                } else {
                    None
                };
                if let Some(found) = found {
                    given.push((pick.at, found));
                }
            }
            let list = &mut self.lists[i];
            put_given(&mut list.steps, &mut list.fills, given);
        }

        /// `HostList::close` before, as far as the pass goes.
        fn old_close(&mut self, i: usize) {
            self.take_coming(i);
        }

        /// `HostList::close` now: `take_coming`, then `own_passes_ended`.
        fn close(&mut self, i: usize) {
            self.take_coming(i);
            if self.way == Way::AtClose {
                let (own, rest): (Vec<Pick>, Vec<Pick>) = std::mem::take(&mut self.lists[i].picks)
                    .into_iter()
                    .partition(|p| p.own.is_some());
                self.lists[i].picks = rest;
                self.take_given(i, own);
                return;
            }
            let own: Vec<_> = self.lists[i]
                .picks
                .iter()
                .filter_map(|p| p.own.clone())
                .collect();
            for pass in own {
                self.end(&pass);
                pass.ended();
            }
        }

        /// `Host::submit` now, of the list alone: what it is given
        /// (`take_given` of the lists submitted), then as before.
        fn submit(&mut self, i: usize) {
            let ended: Vec<bool> = self.lists[i]
                .reads
                .iter()
                .map(|&(h, f)| self.pass_of(h, f).now().is_some())
                .collect();
            let picks = std::mem::take(&mut self.lists[i].picks);
            self.take_given(i, picks);
            self.old_submit(i, &ended);
        }

        /// `Host::submit` before, of the list alone: its steps (a refresh
        /// brings its range up to what the title wrote so far); what it
        /// reads. (`ended`: whether each pass it reads had ended before it.)
        fn old_submit(&mut self, i: usize, ended: &[bool]) {
            let mut refreshed = HashSet::new();
            for step in &self.lists[i].steps {
                if let Step::Refresh(_, from, _) = step {
                    self.host.insert(*from as u64, self.title);
                    refreshed.insert(*from as u64);
                }
            }
            let mut seen = Vec::new();
            for (k, &(h, frame)) in self.lists[i].reads.iter().enumerate() {
                let ranges = finds(self.shadow, h, frame);
                let carried = ranges
                    .iter()
                    .map(|r| r.1)
                    .filter(|from| refreshed.contains(from))
                    .collect();
                let ended = ended.get(k).copied().unwrap_or(true);
                self.first
                    .entry((h, frame))
                    .or_insert((i, self.title, ended, carried));
                for (_, from, _) in ranges {
                    seen.push((h, frame, from, self.host.get(&from).copied().unwrap_or(0)));
                }
            }
            self.trace.seen.push((i, seen));
        }

        fn apply(&mut self, ev: Ev) {
            let old = self.way == Way::Old;
            match ev {
                Ev::Rec(i) => self.lists[i]
                    .steps
                    .push(Step::Host(Box::new(|| {}), (0, 0))),
                Ev::Pick(i, h) if old => self.old_heap_buffers(i, h),
                Ev::Pick(i, h) => self.heap_buffers(i, h),
                Ev::Close(i) if old => self.old_close(i),
                Ev::Close(i) => self.close(i),
                Ev::Submit(i) if old => {
                    let ended: Vec<bool> = self.lists[i]
                        .reads
                        .iter()
                        .map(|&(h, f)| self.pass_of(h, f).now().is_some())
                        .collect();
                    self.old_submit(i, &ended);
                }
                Ev::Submit(i) => self.submit(i),
                Ev::Frame => self.frame += 1,
                Ev::Write => self.title += 1,
                Ev::End => {
                    if let Some((h, frame, pass, _)) =
                        self.passes.iter().find(|p| p.2.now().is_none())
                    {
                        pass.found(finds(self.shadow, *h, *frame));
                    }
                }
            }
            let steps = self
                .lists
                .iter()
                .map(|l| {
                    l.steps
                        .iter()
                        .map(|s| match s {
                            Step::Refresh(_, from, len) => Some((*from, *len)),
                            _ => None,
                        })
                        .collect()
                })
                .collect();
            self.trace.steps.push(steps);
        }

        /// Ranges read at a submission from a host copy brought up to date
        /// before the frame's first list that reads them was submitted:
        /// of those that list refreshed (`all`: of every range).
        fn stale(&self, all: bool) -> usize {
            let seen = self.trace.seen.iter().flat_map(|(_, seen)| seen);
            seen.filter(|&&(h, frame, from, v)| {
                let (_, then, _, carried) = &self.first[&(h, frame)];
                v < *then && (all || carried.contains(&from))
            })
            .count()
        }

        /// Frames whose first list submitted that reads them refreshed none
        /// of their ranges.
        fn bare(&self) -> usize {
            self.first.values().filter(|f| f.3.is_empty()).count()
        }

        /// Frames whose pass had ended when their first list that reads them
        /// was submitted, and those of them that list did not refresh all
        /// the ranges of.
        fn ended_turns(&self) -> (usize, usize) {
            let ended = self.first.iter().filter(|(_, f)| f.2);
            let short = ended
                .clone()
                .filter(|(key, f)| f.3.len() < finds(self.shadow, key.0, key.1).len());
            (ended.count(), short.count())
        }

        /// Ranges of a frame no list of the frame refreshes.
        fn missed(&self) -> usize {
            let mut put: HashSet<(usize, u64, u64)> = HashSet::new();
            for list in &self.lists {
                let froms: HashSet<u64> = list
                    .steps
                    .iter()
                    .filter_map(|s| match s {
                        Step::Refresh(_, from, _) => Some(*from as u64),
                        _ => None,
                    })
                    .collect();
                for &(h, frame) in &list.reads {
                    put.extend(
                        finds(self.shadow, h, frame)
                            .iter()
                            .filter(|r| froms.contains(&r.1))
                            .map(|r| (h, frame, r.1)),
                    );
                }
            }
            let all = self.passes.iter().flat_map(|&(h, frame, ..)| {
                finds(self.shadow, h, frame)
                    .into_iter()
                    .map(move |r| (h, frame, r.1))
            });
            all.filter(|k| !put.contains(k)).count()
        }

        /// Refreshes among the lists' steps, all of them.
        fn refreshes(&self) -> usize {
            self.lists
                .iter()
                .flat_map(|l| &l.steps)
                .filter(|s| matches!(s, Step::Refresh(..)))
                .count()
        }

        /// Whether every pass's first list submitted that reads it was the
        /// one that began it.
        fn began_first(&self) -> bool {
            self.passes
                .iter()
                .all(|&(h, frame, _, i)| self.first.get(&(h, frame)).is_none_or(|f| f.0 == i))
        }
    }

    fn run<'a>(way: Way, n: usize, events: &[Ev], shadow: &'a Arc<Shadow>) -> Model<'a> {
        let mut model = Model::new(way, n, shadow);
        for &ev in events {
            model.apply(ev);
        }
        model
    }

    /// A random frame of lists: each list's recording (some steps, its
    /// first shader that picks views of one heap or both, more steps), its
    /// close and its submission, the lists' threads interleaved at random;
    /// frames begin, the title writes and passes end in between.
    fn events(seed: u64) -> (usize, Vec<Ev>) {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let n = 1 + rng.below(9) as usize;
        let mut own: Vec<Vec<Ev>> = (0..n)
            .map(|i| {
                let mut e = Vec::new();
                let recs = |e: &mut Vec<Ev>, rng: &mut Rng| {
                    (0..rng.below(3)).for_each(|_| e.push(Ev::Rec(i)))
                };
                recs(&mut e, &mut rng);
                // Seven lists in ten pick views, one in five of those of
                // both heaps.
                if rng.below(10) < 7 {
                    let h = usize::from(rng.below(5) == 0);
                    e.push(Ev::Pick(i, h));
                    recs(&mut e, &mut rng);
                    if rng.below(5) == 0 {
                        e.push(Ev::Pick(i, 1 - h));
                        recs(&mut e, &mut rng);
                    }
                }
                e.extend([Ev::Close(i), Ev::Submit(i)]);
                e.reverse();
                e
            })
            .collect();
        let mut out = Vec::new();
        while own.iter().any(|e| !e.is_empty()) {
            match rng.below(16) {
                0 => out.push(Ev::Frame),
                1 | 2 => out.push(Ev::Write),
                3..=5 => out.push(Ev::End),
                _ => {
                    let live: Vec<usize> = (0..n).filter(|&i| !own[i].is_empty()).collect();
                    let i = live[rng.below(live.len() as u64) as usize];
                    out.extend(own[i].pop());
                }
            }
        }
        (n, out)
    }

    /// `VICTORY_SWEEP_FIRST` (ReVIctory b2a3e09a; ReVIctory review
    /// 2026-12-02), over fixed frames of lists and 4,000 random ones,
    /// after every event:
    /// - off, every list's steps and what every submission reads are those
    ///   before, to the last;
    /// - on, the first list of a frame submitted that reads the heap's
    ///   buffers refreshes ranges of them, all of the frame's where its pass
    ///   had ended by then; no list of the frame reads any of those from a
    ///   host copy brought up to date before that submission; every range
    ///   of every pass is refreshed by a list of its frame; refreshes are as
    ///   many as before where every frame's first was given its own pass;
    ///   and where the list that began each pass was its frame's first
    ///   submitted, everything is as before;
    /// - before, a frame's first list refreshed none in some frames, and
    ///   lists read ranges brought up to date before it;
    /// - broken on purpose, a turn taken at the close of the list that
    ///   began the pass leaves first lists bare, and a pass given to every
    ///   list that picks puts in more refreshes than before.
    #[test]
    fn the_first_list_submitted_that_picks_from_the_heap_carries_the_refreshes() {
        use Ev::*;
        let shadow = copy();
        let fixed: Vec<(usize, Vec<Ev>)> = vec![
            // The list that began the pass is submitted after another that
            // reads it, and the title wrote in between.
            (
                2,
                vec![
                    Pick(0, 0),
                    End,
                    Close(0),
                    Pick(1, 0),
                    Close(1),
                    Write,
                    Submit(1),
                    Submit(0),
                ],
            ),
            // A list of the next frame is submitted before those of this
            // one, and before its frame's pass has ended: given this
            // frame's, and the list that began the next frame's pass what is
            // left of that.
            (
                3,
                vec![
                    Pick(0, 0),
                    End,
                    Close(0),
                    Frame,
                    Write,
                    Pick(2, 0),
                    Pick(1, 0),
                    Close(1),
                    Write,
                    Submit(1),
                    Close(2),
                    Submit(2),
                    Submit(0),
                ],
            ),
            // One list began the passes of both heaps; another, submitted
            // first, picks from the second; the first one's refreshes stand
            // where it began each.
            (
                3,
                vec![
                    Rec(0),
                    Pick(0, 0),
                    Rec(0),
                    Pick(0, 1),
                    Rec(0),
                    Rec(1),
                    Pick(1, 1),
                    Close(1),
                    Close(0),
                    Write,
                    Submit(1),
                    Rec(2),
                    Close(2),
                    Submit(2),
                    Submit(0),
                ],
            ),
            // The list that began it is submitted first: as before.
            (
                2,
                vec![
                    Pick(0, 0),
                    Pick(1, 0),
                    End,
                    Close(1),
                    Close(0),
                    Write,
                    Submit(0),
                    Submit(1),
                ],
            ),
        ];
        let (mut stale_before, mut bare_before, mut bare_at_close, mut more_for_every) =
            (0, 0, 0, 0);
        let (mut moved, mut same, mut ended, mut other) = (0, 0, 0, 0);
        for (case, (n, events)) in fixed.into_iter().chain((1..=4000).map(events)).enumerate() {
            let old = run(Way::Old, n, &events, &shadow);
            let off = run(Way::Now(false), n, &events, &shadow);
            assert!(off.trace == old.trace, "case {case}: off, as before");
            let on = run(Way::Now(true), n, &events, &shadow);
            assert_eq!(
                on.bare(),
                0,
                "case {case}: on, every frame's first list refreshes"
            );
            assert_eq!(
                on.stale(false),
                0,
                "case {case}: on, nothing it refreshed read from before it"
            );
            let (with_own, short) = on.ended_turns();
            assert_eq!(short, 0, "case {case}: on, all of a pass that had ended");
            assert_eq!(
                on.missed(),
                0,
                "case {case}: on, every range refreshed in its frame"
            );
            assert!(on.refreshes() >= old.refreshes(), "case {case}");
            if with_own == on.first.len() {
                assert_eq!(
                    on.refreshes(),
                    old.refreshes(),
                    "case {case}: on, as many refreshes"
                );
            }
            if old.began_first() {
                // (Its refreshes are put in at its submission, not its close.)
                assert!(
                    on.trace.seen == old.trace.seen
                        && on.trace.steps.last() == old.trace.steps.last(),
                    "case {case}: the list that began it first, as before"
                );
                same += 1;
            } else {
                moved += 1;
            }
            ended += with_own;
            other += on.first.len() - with_own;
            stale_before += old.stale(true);
            bare_before += old.bare();
            bare_at_close += run(Way::AtClose, n, &events, &shadow).bare();
            more_for_every += usize::from(
                run(Way::EveryReader, n, &events, &shadow).refreshes() > old.refreshes(),
            );
            if case == 0 {
                assert!(
                    old.stale(true) > 0 && old.bare() > 0 && on.stale(true) == 0,
                    "the first fixed case shows the fault"
                );
            }
        }
        assert!(stale_before > 0 && bare_before > 0, "before, the fault");
        assert!(
            bare_at_close > 0,
            "the negative control (at the close) fails"
        );
        assert!(
            more_for_every > 0,
            "the negative control (every list) fails"
        );
        assert!(
            moved > 100 && same > 100,
            "both kinds of frame are met: {moved} moved, {same} as before"
        );
        assert!(
            ended > 100 && other > 100,
            "both kinds of turn are met: {ended} own pass, {other} an earlier one"
        );
    }
}
