//! The grey stand-in, counted: which title slots of a view heap show it and
//! why, as the texture queue knows it; how many of them draws read through
//! tables in a frame; and the longest a slot had shown it. For the frame log
//! (`crate::framelog`'s `standin_*` columns) and its line ([`line`]).
//!
//! The owner's tester judged the grey stand-ins by eye; this gives them a
//! number. After the ideas of ReVIctory 361624b0 ("The frame recording notes
//! the slots that show the stand-in, and why"), 3d2620c3 ("Slots gray for
//! long are named") and 03b746d2 (ReTerryDavis/ReVIctory, zeex64, GPL-3.0;
//! ReVIctory review 2026-12-02). There a map under a lock holds the slots
//! that show it and since when; here a word per slot, changed with atomics
//! where the slot is changed anyway, and counts that are atomics. Nothing
//! here changes what a slot shows.
//!
//! In a diagnostics build each slot also has its cause ([`Cause`]): the
//! reason told finer, by where in the code the slot was left with the
//! stand-in (which kind of view waits, why the pass over textures stopped
//! before it, whether its memory never came or went again, whether the card
//! was full or its copy was evicted). The slots that show the stand-in are
//! counted by cause, with the age of the oldest of each, by a walk over the
//! heaps' words once a window ([`scan`]); nothing is added to a draw's read
//! of a slot, and a build without the feature has none of it.

use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};

/// Why a slot shows the stand-in: what gave it, or what the pass over
/// textures picked by index found of it since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Written with a view whose texture has no host copy yet: it waits for
    /// the pass over textures picked by index, or for a draw.
    Waits = 1,
    /// Its memory is not there: not mapped yet, no more of it than at its
    /// last upload, or gone.
    Away,
    /// The card has no room: the pass held it back, or slot eviction let go
    /// of its copy.
    Room,
    /// Its upload has not run yet: shown once it has.
    Upload,
    /// Its texture was made while lists sent before it may still run: shown
    /// once they have.
    Lists,
    /// The host made no view of it (no host copy of its texture to be had).
    Refused,
    /// Its memory holds another texture's view now.
    Stale,
}

/// The reasons in the order of their columns ([`NAMES`]).
#[cfg(test)]
pub(crate) const WHYS: [Why; 7] = [
    Why::Waits,
    Why::Away,
    Why::Room,
    Why::Upload,
    Why::Lists,
    Why::Refused,
    Why::Stale,
];

/// Their names, in columns and in the line.
pub(crate) const NAMES: [&str; 7] = [
    "waits", "away", "room", "upload", "lists", "refused", "stale",
];

/// The cause a slot shows the stand-in by: its reason ([`Why`]) told finer,
/// by the place in the code that left it so. Each belongs to one reason
/// ([`CAUSE_REASON`]); a slot with no cause noted has its reason's first.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Cause {
    /// [`Why::Waits`]: a view of a placed texture (the title's memory),
    /// written into the slot and not looked at by the pass over textures
    /// picked by index since: new, or behind more slots than a pass takes.
    Queued = 1,
    /// [`Why::Waits`]: a view of a texture object that has no host copy
    /// yet: made when something first uses the texture.
    Object,
    /// [`Why::Waits`]: the pass took it and stopped before it, out of its
    /// time.
    PassTime,
    /// [`Why::Waits`]: the same, out of the bytes a frame uploads.
    PassBytes,
    /// [`Why::Waits`]: the same, after it had held back as many slots as a
    /// pass holds back for want of room on the card.
    PassRoom,
    /// [`Why::Waits`]: the same, memory refusing an upload (the PC's commit
    /// reserve, a staging buffer or a block of the pool not to be had).
    PassMemory,
    /// [`Why::Away`]: the pass found none of its memory mapped (not
    /// streamed in yet).
    Unmapped,
    /// [`Why::Away`]: it showed its texture, whose memory then went: the
    /// view was let go.
    Gone,
    /// [`Why::Room`]: the pass held it back, the card having no room.
    CardFull,
    /// [`Why::Room`]: slot eviction let go of its host copy.
    Evicted,
    /// [`Why::Upload`].
    Upload,
    /// [`Why::Lists`].
    Lists,
    /// [`Why::Refused`]: the host made no view of it (its format, kind or
    /// size is one no host copy is made of, or the copy could not be made).
    Refused,
    /// [`Why::Stale`].
    Stale,
}

/// The causes' names, in columns and in the line, in the order of [`Cause`].
pub(crate) const CAUSE_NAMES: [&str; 14] = [
    "queued",
    "object",
    "pass_time",
    "pass_bytes",
    "pass_room",
    "pass_memory",
    "unmapped",
    "gone",
    "card_full",
    "evicted",
    "upload",
    "lists",
    "refused",
    "stale",
];

/// The place in [`NAMES`] of each cause's reason.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
const CAUSE_REASON: [usize; 14] = [0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 4, 5, 6];

/// The place in [`CAUSE_NAMES`] of each reason's first cause: what a slot of
/// that reason has when no finer one was noted.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
const FIRST_CAUSE: [usize; 7] = [
    Cause::Queued as usize - 1,
    Cause::Unmapped as usize - 1,
    Cause::CardFull as usize - 1,
    Cause::Upload as usize - 1,
    Cause::Lists as usize - 1,
    Cause::Refused as usize - 1,
    Cause::Stale as usize - 1,
];

/// The place in [`CAUSE_NAMES`] of the cause of a slot whose word is `word`
/// (not 0) and whose noted cause is `noted` (a [`Cause`] as a number, or 0):
/// the noted one if it is one of the word's reason, else that reason's first
/// (a cause noted for a reason the slot has left says nothing of it).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
fn cause_of(word: u32, noted: u8) -> usize {
    let reason = place(word);
    match usize::from(noted).checked_sub(1) {
        Some(cause) if CAUSE_REASON.get(cause) == Some(&reason) => cause,
        _ => FIRST_CAUSE[reason],
    }
}

/// The slots that show the stand-in at one moment, by cause
/// ([`CAUSE_NAMES`]), and how long the oldest of each has shown it, ms
/// ([`scan`]). All zeros in a build without the diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Causes {
    pub(crate) slots: [u64; 14],
    pub(crate) oldest_ms: [u64; 14],
}

/// A slot's word: 0 if it does not show the stand-in; else its reason in
/// the top three bits and when it began to show it, in ms, in the low
/// [`SHIFT`] bits (wrapping after six days; ages are taken modulo that).
const SHIFT: u32 = 29;
const SINCE: u32 = (1 << SHIFT) - 1;

fn word(why: Why, since: u32) -> u32 {
    (why as u32) << SHIFT | (since & SINCE)
}

/// The place in [`NAMES`] of a word's reason (not of 0).
fn place(word: u32) -> usize {
    (word >> SHIFT) as usize - 1
}

/// How long the slot of `word` (not 0) has shown the stand-in at `now`, ms.
fn age(word: u32, now: u64) -> u64 {
    u64::from((now as u32).wrapping_sub(word) & SINCE)
}

/// What the slots of every view heap add up to.
pub(crate) struct Counts {
    /// Since the last take: slots read while they showed the stand-in, by
    /// reason.
    reads: [AtomicU64; 7],
    /// Since the last take: the longest a slot had shown it when it was
    /// read, looked at by the pass, or stopped showing it, ms.
    longest: AtomicU64,
    /// Now: slots that show it, by reason (signed: a count can be taken
    /// between a slot's change and its count's).
    showing: [AtomicI64; 7],
}

impl Counts {
    pub(crate) const fn new() -> Counts {
        Counts {
            reads: [const { AtomicU64::new(0) }; 7],
            longest: AtomicU64::new(0),
            showing: [const { AtomicI64::new(0) }; 7],
        }
    }

    /// The reads and the longest since the last take, which start again
    /// from 0, and the slots that show the stand-in now.
    pub(crate) fn take(&self) -> Taken {
        Taken {
            reads: self.reads.each_ref().map(|n| n.swap(0, Relaxed)),
            longest_ms: self.longest.swap(0, Relaxed),
            showing: self
                .showing
                .each_ref()
                .map(|n| n.load(Relaxed).max(0) as u64),
        }
    }

    /// Whether a slot shows the stand-in now (seven loads).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn any_showing(&self) -> bool {
        self.showing.iter().any(|n| n.load(Relaxed) > 0)
    }

    /// A slot of reason `from` now has `to` (`None`: not shown).
    fn moved(&self, from: Option<usize>, to: Option<usize>) {
        if from == to {
            return;
        }
        if let Some(from) = from {
            self.showing[from].fetch_sub(1, Relaxed);
        }
        if let Some(to) = to {
            self.showing[to].fetch_add(1, Relaxed);
        }
    }
}

/// Of all view heaps' title slots.
pub(crate) static COUNTS: Counts = Counts::new();

/// What [`Counts::take`] gives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Taken {
    /// Slots read while they showed the stand-in, by reason ([`NAMES`]).
    pub(crate) reads: [u64; 7],
    /// The longest a slot had shown it, as of a read, a look of the pass, or
    /// its end, ms.
    pub(crate) longest_ms: u64,
    /// Slots that show it at the take, by reason.
    pub(crate) showing: [u64; 7],
}

/// The words of a heap's title slots ([`word`]), counted in `counts`.
pub(crate) struct Slots {
    words: Box<[AtomicU32]>,
    counts: &'static Counts,
    /// Each slot's noted cause ([`Cause`] as a number; 0: none noted), read
    /// with its word by [`cause_of`].
    #[cfg(feature = "diagnostics")]
    causes: Box<[std::sync::atomic::AtomicU8]>,
}

/// The words and causes of a heap's slots, for [`scan`]: where the boxes of
/// a [`Slots`] lie (they stay there when it is moved), and its counts.
#[cfg(feature = "diagnostics")]
struct Listed {
    words: *const AtomicU32,
    causes: *const std::sync::atomic::AtomicU8,
    n: usize,
    counts: *const Counts,
}

// SAFETY: addresses of atomics, read under [`LISTED`]'s lock only, which a
// `Slots` takes to leave the list before its boxes are freed.
#[cfg(feature = "diagnostics")]
unsafe impl Send for Listed {}

/// Every heap's slots alive ([`Slots::new`] to its drop).
#[cfg(feature = "diagnostics")]
static LISTED: std::sync::Mutex<Vec<Listed>> = std::sync::Mutex::new(Vec::new());

/// The slots counted in `counts` that show the stand-in at `now` (ms), by
/// cause, and the age of the oldest of each: a walk over every heap's
/// words, for once a window of the frame log (a load a slot; a million
/// slots are 4 MB read).
#[cfg(feature = "diagnostics")]
pub(crate) fn scan(counts: &'static Counts, now: u64) -> Causes {
    let mut out = Causes::default();
    let listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    for heap in listed.iter().filter(|heap| std::ptr::eq(heap.counts, counts)) {
        // SAFETY: the boxes of a `Slots` that is alive: it leaves the list,
        // under the lock held here, before they are freed.
        let (words, causes) = unsafe {
            (std::slice::from_raw_parts(heap.words, heap.n), std::slice::from_raw_parts(heap.causes, heap.n))
        };
        for (word, noted) in words.iter().zip(causes) {
            let word = word.load(Relaxed);
            if word != 0 {
                let cause = cause_of(word, noted.load(Relaxed));
                out.slots[cause] += 1;
                out.oldest_ms[cause] = out.oldest_ms[cause].max(age(word, now));
            }
        }
    }
    out
}

/// [`scan`] of all view heaps' title slots, if `taken` says any shows the
/// stand-in (else, and without the diagnostics, zeros and no walk).
pub(crate) fn causes(taken: &Taken, now: impl FnOnce() -> u64) -> Causes {
    #[cfg(feature = "diagnostics")]
    if taken.showing.iter().any(|&n| n != 0) {
        return scan(&COUNTS, now());
    }
    let _ = (taken, now);
    Causes::default()
}

impl Slots {
    /// For `n` title slots (none of a sampler heap).
    pub(crate) fn new(n: usize, counts: &'static Counts) -> Slots {
        let slots = Slots {
            words: (0..n).map(|_| AtomicU32::new(0)).collect(),
            counts,
            #[cfg(feature = "diagnostics")]
            causes: (0..n).map(|_| std::sync::atomic::AtomicU8::new(0)).collect(),
        };
        #[cfg(feature = "diagnostics")]
        if n != 0 {
            LISTED.lock().unwrap_or_else(|e| e.into_inner()).push(Listed {
                words: slots.words.as_ptr(),
                causes: slots.causes.as_ptr(),
                n,
                counts,
            });
        }
        slots
    }

    /// A slot's reason was `old`'s (0: it did not show the stand-in) and is
    /// the one at `to` in [`NAMES`] now: a cause noted for another reason
    /// is forgotten; one of the same reason stays (a slot whose memory went
    /// is told "away" at every look after, and is still one that went).
    #[cfg(feature = "diagnostics")]
    fn reason_is(&self, index: u32, old: u32, to: usize) {
        if (old == 0 || place(old) != to)
            && let Some(noted) = self.causes.get(index as usize)
        {
            noted.store(0, Relaxed);
        }
    }

    /// Slot `index` shows the stand-in by `cause`, if it shows it by that
    /// cause's reason (else nothing: a cause is noted right after its
    /// reason was given or told, and the slot may have changed since).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn cause(&self, index: u32, cause: Cause) {
        let (Some(at), Some(noted)) = (self.words.get(index as usize), self.causes.get(index as usize)) else {
            return;
        };
        let word = at.load(Relaxed);
        if word != 0 && place(word) == CAUSE_REASON[cause as usize - 1] {
            noted.store(cause as u8, Relaxed);
        }
    }

    /// The pass over textures picked by index took slot `index` and stopped
    /// before it, by `cause` (one of the pass's): noted of a slot that waits
    /// ([`Why::Waits`]) with no cause but the queue's or a pass's (a texture
    /// object that waits for its first use is not the pass's to make).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn cut(&self, index: u32, cause: Cause) {
        let (Some(at), Some(noted)) = (self.words.get(index as usize), self.causes.get(index as usize)) else {
            return;
        };
        let word = at.load(Relaxed);
        if word != 0 && place(word) == 0 && noted.load(Relaxed) != Cause::Object as u8 {
            noted.store(cause as u8, Relaxed);
        }
    }

    /// Slot `index` shows the stand-in, given by `why`, from `now` (ms). One
    /// that showed it already goes on from when it began, by `why` now.
    pub(crate) fn given(&self, index: u32, why: Why, now: u64) {
        let Some(at) = self.words.get(index as usize) else {
            return;
        };
        let to = |old: u32| Some(word(why, if old == 0 { now as u32 } else { old }));
        let Ok(old) = at.fetch_update(Relaxed, Relaxed, to) else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        self.reason_is(index, old, why as usize - 1);
        self.counts
            .moved((old != 0).then(|| place(old)), Some(why as usize - 1));
    }

    /// Whether slot `index` shows the stand-in: a load.
    pub(crate) fn shows(&self, index: u32) -> bool {
        self.words
            .get(index as usize)
            .is_some_and(|at| at.load(Relaxed) != 0)
    }

    /// The pass over textures picked by index found slot `index` held back
    /// by `why`: if it shows the stand-in, that is why now (`now`: asked
    /// only then).
    pub(crate) fn told(&self, index: u32, why: Why, now: impl FnOnce() -> u64) {
        let Some(at) = self.words.get(index as usize) else {
            return;
        };
        let Ok(old) = at.fetch_update(Relaxed, Relaxed, |old| (old != 0).then(|| word(why, old)))
        else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        self.reason_is(index, old, why as usize - 1);
        self.counts.moved(Some(place(old)), Some(why as usize - 1));
        self.counts.longest.fetch_max(age(old, now()), Relaxed);
    }

    /// Slot `index` shows something else now (`now`: asked only of one that
    /// showed the stand-in).
    pub(crate) fn cleared(&self, index: u32, now: impl FnOnce() -> u64) {
        let Some(at) = self.words.get(index as usize) else {
            return;
        };
        // (Most slots made show no stand-in: a load, and nothing more.)
        if at.load(Relaxed) == 0 {
            return;
        }
        let old = at.swap(0, Relaxed);
        if old != 0 {
            self.counts.moved(Some(place(old)), None);
            #[cfg(not(feature = "diagnostics"))]
            self.counts.longest.fetch_max(age(old, now()), Relaxed);
            // And for the harness: by which cause it had shown it at its
            // end, and for how long.
            #[cfg(feature = "diagnostics")]
            {
                let shown = age(old, now());
                self.counts.longest.fetch_max(shown, Relaxed);
                if let Some(noted) = self.causes.get(index as usize) {
                    crate::re_mem::stood_in(cause_of(old, noted.load(Relaxed)), shown);
                }
            }
        }
    }

    /// A draw read slot `index` (once a frame): counted if it shows the
    /// stand-in.
    pub(crate) fn read(&self, index: u32, now: impl FnOnce() -> u64) {
        let Some(at) = self.words.get(index as usize) else {
            return;
        };
        let w = at.load(Relaxed);
        if w == 0 {
            return;
        }
        self.counts.reads[place(w)].fetch_add(1, Relaxed);
        self.counts.longest.fetch_max(age(w, now()), Relaxed);
    }

    /// Why slot `index` shows the stand-in, and since when (ms, modulo
    /// 2^29); `None`: it does not.
    #[cfg(test)]
    pub(crate) fn of(&self, index: u32) -> Option<(Why, u32)> {
        let w = self.words.get(index as usize)?.load(Relaxed);
        (w != 0).then(|| (WHYS[place(w)], w & SINCE))
    }
}

#[cfg(all(test, feature = "diagnostics"))]
impl Slots {
    /// The name of the cause slot `index` shows the stand-in by; `None`:
    /// it does not show it.
    pub(crate) fn cause_now(&self, index: u32) -> Option<&'static str> {
        let word = self.words.get(index as usize)?.load(Relaxed);
        (word != 0).then(|| CAUSE_NAMES[cause_of(word, self.causes[index as usize].load(Relaxed))])
    }
}

impl Drop for Slots {
    /// A heap that goes takes its slots out of the counts.
    fn drop(&mut self) {
        // (Out of the list before the boxes go: [`scan`] reads them under
        // this lock.)
        #[cfg(feature = "diagnostics")]
        LISTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|heap| !std::ptr::eq(heap.words, self.words.as_ptr()));
        for at in &self.words {
            let w = at.load(Relaxed);
            if w != 0 {
                self.counts.moved(Some(place(w)), None);
            }
        }
    }
}

/// The line of a window of `frames` frames, if anything showed the stand-in.
pub(crate) fn line(t: &Taken, frames: f64) {
    let read: u64 = t.reads.iter().sum();
    let showing: u64 = t.showing.iter().sum();
    if read == 0 && showing == 0 && t.longest_ms == 0 {
        return;
    }
    let frames = frames.max(1.0);
    let by = |of: &[u64; 7], say: &dyn Fn(u64) -> String| {
        NAMES
            .iter()
            .zip(of)
            .map(|(name, &n)| format!("{name} {}", say(n)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    tracing::info!(
        "the grey stand-in: {:.1} title slots a frame read through tables while they showed it ({}); the longest a slot \
         had shown it {} ms; {showing} slots show it now ({})",
        read as f64 / frames,
        by(&t.reads, &|n| format!("{:.1}", n as f64 / frames)),
        t.longest_ms,
        by(&t.showing, &|n| n.to_string()),
    );
}

/// The line of the slots that show the stand-in by cause, with the oldest
/// of each, if any does (a diagnostics build's: [`causes`]).
pub(crate) fn causes_line(c: &Causes) {
    if c.slots.iter().all(|&n| n == 0) {
        return;
    }
    let by = CAUSE_NAMES
        .iter()
        .zip(c.slots.iter().zip(&c.oldest_ms))
        .filter(|(_, (n, _))| **n != 0)
        .map(|(name, (n, ms))| format!("{name} {n} (the oldest {ms} ms)"))
        .collect::<Vec<_>>()
        .join(", ");
    tracing::info!("stand-ins by cause, the slots that show it now: {by}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny xorshift: the same sequence for a seed, on every machine.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn counts() -> &'static Counts {
        Box::leak(Box::new(Counts::new()))
    }

    /// What the slots should be: for each, why it shows the stand-in and
    /// since when (ms, exactly); the reads since the last take by reason;
    /// the longest seen since then.
    #[derive(Default)]
    struct Model {
        slots: Vec<Option<(usize, u64)>>,
        reads: [u64; 7],
        longest: u64,
    }

    impl Model {
        fn given(&mut self, index: usize, why: usize, now: u64) {
            let since = self.slots[index].map_or(now, |(_, since)| since);
            self.slots[index] = Some((why, since));
        }

        fn told(&mut self, index: usize, why: usize, now: u64) {
            if let Some((_, since)) = self.slots[index] {
                self.slots[index] = Some((why, since));
                self.longest = self.longest.max(now - since);
            }
        }

        fn cleared(&mut self, index: usize, now: u64) {
            if let Some((_, since)) = self.slots[index].take() {
                self.longest = self.longest.max(now - since);
            }
        }

        fn read(&mut self, index: usize, now: u64) {
            if let Some((why, since)) = self.slots[index] {
                self.reads[why] += 1;
                self.longest = self.longest.max(now - since);
            }
        }

        fn take(&mut self) -> Taken {
            let mut showing = [0u64; 7];
            for (why, _) in self.slots.iter().flatten() {
                showing[*why] += 1;
            }
            Taken {
                reads: std::mem::take(&mut self.reads),
                longest_ms: std::mem::take(&mut self.longest),
                showing,
            }
        }
    }

    type Given = dyn Fn(&Slots, u32, Why, u64);

    /// A seeded run of `steps` events on `n` slots, applied to [`Slots`]
    /// (with `given` for [`Slots::given`]) and to the model: after every
    /// step each slot's word and the counts of slots showing the stand-in
    /// are the model's, and so is every take. The clock starts near the
    /// wrap of the words' 29 bits of ms, and jumps now and then.
    /// Returns the reads taken and the longest age taken, for the caller to
    /// see that the run counted something.
    fn run(seed: u64, steps: usize, n: usize, given: &Given) -> Result<(u64, u64), String> {
        let counts = counts();
        let slots = Slots::new(n, counts);
        let mut model = Model {
            slots: vec![None; n],
            ..Model::default()
        };
        let mut rng = Rng(seed);
        let mut now = u64::from(SINCE) - 2_000 + rng.below(1_000);
        let (mut reads, mut longest) = (0, 0);
        for step in 0..steps {
            now += match rng.below(20) {
                0 => 5_000 + rng.below(100_000),
                1..=10 => 0,
                _ => rng.below(40),
            };
            let index = rng.below(n as u64 + 1) as usize;
            let why = rng.below(7) as usize;
            match rng.below(9) {
                0 | 1 => {
                    given(&slots, index as u32, WHYS[why], now);
                    if index < n {
                        model.given(index, why, now);
                    }
                }
                2 => {
                    slots.told(index as u32, WHYS[why], || now);
                    if index < n {
                        model.told(index, why, now);
                    }
                }
                3 | 4 => {
                    slots.cleared(index as u32, || now);
                    if index < n {
                        model.cleared(index, now);
                    }
                }
                5..=7 => {
                    slots.read(index as u32, || now);
                    if index < n {
                        model.read(index, now);
                    }
                }
                _ => {
                    let (got, want) = (counts.take(), model.take());
                    if got != want {
                        return Err(format!(
                            "seed {seed} step {step}: took {got:?}, the model {want:?}"
                        ));
                    }
                    reads += got.reads.iter().sum::<u64>();
                    longest = longest.max(got.longest_ms);
                }
            }
            for (i, want) in model.slots.iter().enumerate() {
                let want = want.map(|(why, since)| (WHYS[why], since as u32 & SINCE));
                if slots.of(i as u32) != want {
                    return Err(format!(
                        "seed {seed} step {step}: slot {i} is {:?}, the model {want:?}",
                        slots.of(i as u32)
                    ));
                }
            }
            let showing = counts.showing.each_ref().map(|c| c.load(Relaxed));
            let mut want = [0i64; 7];
            model
                .slots
                .iter()
                .flatten()
                .for_each(|(why, _)| want[*why] += 1);
            if showing != want {
                return Err(format!(
                    "seed {seed} step {step}: {showing:?} showing, the model {want:?}"
                ));
            }
        }
        drop(slots);
        if counts.take().showing != [0; 7] {
            return Err(format!("seed {seed}: a heap gone left slots counted"));
        }
        Ok((reads, longest))
    }

    /// The counts are what a seeded model of the slots' states says, at
    /// every step of thousands, over many seeds.
    #[test]
    fn the_counts_are_the_models() {
        for seed in 1..=40u64 {
            let (reads, longest) = run(
                seed.wrapping_mul(0x9e37_79b9_7f4a_7c15),
                5_000,
                12,
                &|s, i, w, now| s.given(i, w, now),
            )
            .unwrap();
            // Not an empty run: slots were read while they showed it, and
            // some had for seconds (the clock's jumps).
            assert!(
                reads > 100 && longest > 5_000,
                "seed {seed}: {reads} reads, the longest {longest} ms"
            );
        }
    }

    /// Negative control: a slot given the stand-in again that starts its
    /// time anew (as if it had shown something else between) fails the same
    /// comparison.
    #[test]
    fn a_slot_given_it_again_that_starts_anew_fails_the_model() {
        let anew: &Given = &|s, i, w, now| {
            s.cleared(i, || now);
            s.given(i, w, now);
        };
        let failed = (1..=10u64)
            .filter(|&seed| run(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15), 5_000, 12, anew).is_err())
            .count();
        assert_eq!(failed, 10);
    }

    /// The fixed cases: a reason told of a slot that does not show it is
    /// nothing; one given again keeps its start; ages wrap with the words.
    #[test]
    fn fixed_cases() {
        let counts = counts();
        let slots = Slots::new(4, counts);
        slots.told(0, Why::Room, || unreachable!("not showing it: no clock"));
        assert_eq!(slots.of(0), None);
        slots.given(0, Why::Waits, 100);
        slots.given(0, Why::Upload, 250);
        assert_eq!(slots.of(0), Some((Why::Upload, 100)));
        slots.read(0, || 400);
        slots.read(1, || unreachable!("not showing it: no clock"));
        slots.cleared(1, || unreachable!("not showing it: no clock"));
        // Out of the heap's slots: nothing.
        slots.given(9, Why::Away, 1);
        slots.read(9, || 2);
        let t = counts.take();
        assert_eq!(t.reads, [0, 0, 0, 1, 0, 0, 0]);
        assert_eq!((t.longest_ms, t.showing), (300, [0, 0, 0, 1, 0, 0, 0]));
        assert_eq!(counts.take().longest_ms, 0, "taken");
        // Across the wrap of 2^29 ms.
        let start = u64::from(SINCE) - 5;
        slots.given(2, Why::Stale, start);
        slots.told(2, Why::Room, || start + 20);
        assert_eq!(slots.of(2).map(|s| s.0), Some(Why::Room));
        slots.cleared(2, || start + 30);
        let t = counts.take();
        assert_eq!((t.longest_ms, t.showing), (30, [0, 0, 0, 1, 0, 0, 0]));
    }

    /// The slots as they were before causes were noted: `given`, `told`,
    /// `cleared` and `read` word for word as they stood, on words and
    /// counts of their own.
    #[cfg(feature = "diagnostics")]
    struct Before {
        words: Box<[AtomicU32]>,
        counts: &'static Counts,
    }

    #[cfg(feature = "diagnostics")]
    impl Before {
        fn given(&self, index: u32, why: Why, now: u64) {
            let Some(at) = self.words.get(index as usize) else {
                return;
            };
            let to = |old: u32| Some(word(why, if old == 0 { now as u32 } else { old }));
            let Ok(old) = at.fetch_update(Relaxed, Relaxed, to) else {
                return;
            };
            self.counts
                .moved((old != 0).then(|| place(old)), Some(why as usize - 1));
        }

        fn told(&self, index: u32, why: Why, now: impl FnOnce() -> u64) {
            let Some(at) = self.words.get(index as usize) else {
                return;
            };
            let Ok(old) = at.fetch_update(Relaxed, Relaxed, |old| (old != 0).then(|| word(why, old)))
            else {
                return;
            };
            self.counts.moved(Some(place(old)), Some(why as usize - 1));
            self.counts.longest.fetch_max(age(old, now()), Relaxed);
        }

        fn cleared(&self, index: u32, now: impl FnOnce() -> u64) {
            let Some(at) = self.words.get(index as usize) else {
                return;
            };
            if at.load(Relaxed) == 0 {
                return;
            }
            let old = at.swap(0, Relaxed);
            if old != 0 {
                self.counts.moved(Some(place(old)), None);
                self.counts.longest.fetch_max(age(old, now()), Relaxed);
            }
        }

        fn read(&self, index: u32, now: impl FnOnce() -> u64) {
            let Some(at) = self.words.get(index as usize) else {
                return;
            };
            let w = at.load(Relaxed);
            if w == 0 {
                return;
            }
            self.counts.reads[place(w)].fetch_add(1, Relaxed);
            self.counts.longest.fetch_max(age(w, now()), Relaxed);
        }
    }

    #[cfg(feature = "diagnostics")]
    const CAUSES: [Cause; 14] = [
        Cause::Queued,
        Cause::Object,
        Cause::PassTime,
        Cause::PassBytes,
        Cause::PassRoom,
        Cause::PassMemory,
        Cause::Unmapped,
        Cause::Gone,
        Cause::CardFull,
        Cause::Evicted,
        Cause::Upload,
        Cause::Lists,
        Cause::Refused,
        Cause::Stale,
    ];

    /// The tables of causes agree with each other and with the reasons:
    /// every cause is at its number's place, each reason's first cause is
    /// one of that reason, and every reason has one.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_causes_tables_agree() {
        for (i, cause) in CAUSES.iter().enumerate() {
            assert_eq!(*cause as usize, i + 1);
        }
        for (reason, &first) in FIRST_CAUSE.iter().enumerate() {
            assert_eq!(CAUSE_REASON[first], reason);
            assert_eq!(CAUSE_REASON.iter().position(|&r| r == reason), Some(first));
            // No cause noted, and one noted of another reason: the first.
            let w = word(WHYS[reason], 5);
            assert_eq!(cause_of(w, 0), first);
            assert_eq!(cause_of(w, 200), first);
            for (cause, &of) in CAUSE_REASON.iter().enumerate() {
                assert_eq!(cause_of(w, cause as u8 + 1), if of == reason { cause } else { first });
            }
        }
        // The names: the reasons' own where a reason has one cause.
        assert_eq!(CAUSE_NAMES[10..], NAMES[3..]);
    }

    /// With causes noted, the words and the counts are what they were
    /// before: the same seeded events on the slots and on a copy of the old
    /// code (which hears nothing of causes) leave every word and every take
    /// the same, at every step.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_words_and_counts_are_the_old_codes() {
        let mut takes = 0;
        for seed in 1..=20u64 {
            let n = 12;
            let slots = Slots::new(n, counts());
            let before = Before { words: (0..n).map(|_| AtomicU32::new(0)).collect(), counts: counts() };
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut now = u64::from(SINCE) - 2_000 + rng.below(1_000);
            for step in 0..5_000 {
                now += if rng.below(20) == 0 { 5_000 + rng.below(100_000) } else { rng.below(40) };
                let index = rng.below(n as u64 + 1) as u32;
                let why = WHYS[rng.below(7) as usize];
                let cause = CAUSES[rng.below(14) as usize];
                match rng.below(12) {
                    0 | 1 => {
                        slots.given(index, why, now);
                        before.given(index, why, now);
                    }
                    2 => {
                        slots.told(index, why, || now);
                        before.told(index, why, || now);
                    }
                    3 | 4 => {
                        slots.cleared(index, || now);
                        before.cleared(index, || now);
                    }
                    5..=7 => {
                        slots.read(index, || now);
                        before.read(index, || now);
                    }
                    8 | 9 => slots.cause(index, cause),
                    10 => slots.cut(index, cause),
                    _ => {
                        assert_eq!(slots.counts.take(), before.counts.take(), "seed {seed} step {step}");
                        takes += 1;
                    }
                }
                let words = |w: &[AtomicU32]| w.iter().map(|w| w.load(Relaxed)).collect::<Vec<_>>();
                assert_eq!(words(&slots.words), words(&before.words), "seed {seed} step {step}");
            }
            assert_eq!(slots.counts.take(), before.counts.take(), "seed {seed}");
        }
        assert!(takes > 1_000, "{takes} takes compared");
    }

    #[cfg(feature = "diagnostics")]
    type Cut = dyn Fn(&Slots, u32, Cause);

    /// A seeded run of events on two heaps' slots, with causes noted as the
    /// layer notes them, against a model that keeps for each slot its
    /// reason, since when, and the cause noted of that reason (none: the
    /// reason's first): after every step [`scan`] gives the model's slots by
    /// cause and the model's oldest of each. Returns how many causes had a
    /// slot at some step, and the oldest age seen.
    #[cfg(feature = "diagnostics")]
    fn run_causes(seed: u64, steps: usize, given: &Given, cut: &Cut) -> Result<(usize, u64), String> {
        let counts = counts();
        let n = 9usize;
        let heaps = [Slots::new(n, counts), Slots::new(n, counts)];
        // (reason, since, the cause noted)
        let mut model: Vec<Option<(usize, u64, Option<usize>)>> = vec![None; 2 * n];
        let mut rng = Rng(seed);
        let mut now = u64::from(SINCE) - 2_000 + rng.below(1_000);
        let (mut seen, mut oldest) = ([false; 14], 0);
        for step in 0..steps {
            now += match rng.below(20) {
                0 => 5_000 + rng.below(100_000),
                1..=10 => 0,
                _ => rng.below(40),
            };
            let heap = rng.below(2) as usize;
            let index = rng.below(n as u64 + 1) as usize;
            let why = rng.below(7) as usize;
            // Mostly a cause of the slot's own reason, as the layer notes
            // them; now and then any.
            let at = (index < n).then(|| heap * n + index);
            let own = at.and_then(|at| model[at]).map(|(reason, ..)| reason);
            let cause = match own {
                Some(reason) if rng.below(4) != 0 => {
                    let of: Vec<usize> = (0..14).filter(|&c| CAUSE_REASON[c] == reason).collect();
                    of[rng.below(of.len() as u64) as usize]
                }
                _ => rng.below(14) as usize,
            };
            let slots = &heaps[heap];
            match rng.below(10) {
                0 | 1 => {
                    given(slots, index as u32, WHYS[why], now);
                    if let Some(at) = at {
                        model[at] = Some(match model[at] {
                            Some((reason, since, noted)) => (why, since, noted.filter(|_| reason == why)),
                            None => (why, now, None),
                        });
                    }
                }
                2 => {
                    slots.told(index as u32, WHYS[why], || now);
                    if let Some((reason, since, noted)) = at.and_then(|at| model[at]) {
                        model[at.unwrap()] = Some((why, since, noted.filter(|_| reason == why)));
                    }
                }
                3 => {
                    slots.cleared(index as u32, || now);
                    if let Some(at) = at {
                        model[at] = None;
                    }
                }
                4..=6 => {
                    slots.cause(index as u32, CAUSES[cause]);
                    if let Some((reason, since, _)) = at.and_then(|at| model[at])
                        && CAUSE_REASON[cause] == reason
                    {
                        model[at.unwrap()] = Some((reason, since, Some(cause)));
                    }
                }
                _ => {
                    // (Of the pass's own causes: the slots it stopped before.)
                    let cause = 2 + rng.below(4) as usize;
                    cut(slots, index as u32, CAUSES[cause]);
                    if let Some((0, since, noted)) = at.and_then(|at| model[at])
                        && noted != Some(Cause::Object as usize - 1)
                    {
                        model[at.unwrap()] = Some((0, since, Some(cause)));
                    }
                }
            }
            let mut want = Causes::default();
            for (reason, since, noted) in model.iter().flatten() {
                let cause = noted.unwrap_or(FIRST_CAUSE[*reason]);
                want.slots[cause] += 1;
                want.oldest_ms[cause] = want.oldest_ms[cause].max(now - since);
            }
            let got = scan(counts, now);
            if got != want {
                return Err(format!("seed {seed} step {step}: scanned {got:?}, the model {want:?}"));
            }
            for (seen, &n) in seen.iter_mut().zip(&got.slots) {
                *seen |= n != 0;
            }
            oldest = oldest.max(got.oldest_ms.into_iter().max().unwrap_or(0));
        }
        // A heap gone is not walked any more.
        let [first, second] = heaps;
        drop(first);
        let left: u64 = model[n..].iter().flatten().count() as u64;
        if scan(counts, now).slots.iter().sum::<u64>() != left {
            return Err(format!("seed {seed}: a heap gone is still scanned"));
        }
        drop(second);
        if scan(counts, now) != Causes::default() {
            return Err(format!("seed {seed}: heaps gone are still scanned"));
        }
        Ok((seen.iter().filter(|s| **s).count(), oldest))
    }

    /// The slots by cause and the oldest of each are a seeded model's, at
    /// every step of thousands, over many seeds; every cause had its slots.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_causes_are_the_models() {
        for seed in 1..=30u64 {
            let (causes, oldest) = run_causes(
                seed.wrapping_mul(0x9e37_79b9_7f4a_7c15),
                4_000,
                &|s, i, w, now| s.given(i, w, now),
                &|s, i, c| s.cut(i, c),
            )
            .unwrap();
            assert!(causes == 14 && oldest > 5_000, "seed {seed}: {causes} causes, the oldest {oldest} ms");
        }
    }

    /// Negative controls: slots that keep a cause noted for a reason they
    /// have left (found again when they come back to it), and a pass that
    /// notes its cause of a texture object's slot, fail the same comparison.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn a_cause_kept_past_its_reason_and_a_cut_of_an_object_fail_the_model() {
        let seeds = || (1..=10u64).map(|seed| seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let keeps: &Given = &|s, i, w, now| {
            let noted = s.causes.get(i as usize).map(|c| c.load(Relaxed));
            s.given(i, w, now);
            if let (Some(at), Some(noted)) = (s.causes.get(i as usize), noted) {
                at.store(noted, Relaxed);
            }
        };
        let failed = seeds().filter(|&seed| run_causes(seed, 4_000, keeps, &|s, i, c| s.cut(i, c)).is_err()).count();
        assert_eq!(failed, 10);
        let any: &Cut = &|s, i, c| {
            if s.of(i).is_some_and(|(why, _)| why == Why::Waits) {
                s.causes[i as usize].store(c as u8, Relaxed);
            }
        };
        let failed =
            seeds().filter(|&seed| run_causes(seed, 4_000, &|s, i, w, now| s.given(i, w, now), any).is_err()).count();
        assert_eq!(failed, 10);
    }

    /// The fixed cases of causes: the reason's first with none noted; one
    /// noted stays while the reason does and goes with it; a cause of
    /// another reason is not noted; `causes` walks only when a slot shows
    /// the stand-in.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn fixed_cases_of_causes() {
        let counts = counts();
        let slots = Slots::new(4, counts);
        let by = |now: u64| {
            let c = scan(counts, now);
            CAUSE_NAMES
                .iter()
                .zip(c.slots.iter().zip(&c.oldest_ms))
                .filter(|(_, (n, _))| **n != 0)
                .map(|(name, (n, ms))| (*name, *n, *ms))
                .collect::<Vec<_>>()
        };
        assert_eq!(by(50), []);
        slots.given(0, Why::Waits, 100);
        slots.given(1, Why::Waits, 150);
        assert_eq!(by(200), [("queued", 2, 100)]);
        slots.cause(1, Cause::Object);
        slots.cause(0, Cause::Gone); // not its reason's
        slots.cut(0, Cause::PassTime);
        slots.cut(1, Cause::PassTime); // an object's: not the pass's
        slots.cut(2, Cause::PassTime); // shows no stand-in
        assert_eq!(by(200), [("object", 1, 50), ("pass_time", 1, 100)]);
        // Found away, let go, told away again: still one that went.
        slots.told(0, Why::Away, || 300);
        assert_eq!(by(300), [("object", 1, 150), ("unmapped", 1, 200)]);
        slots.cause(0, Cause::Gone);
        slots.told(0, Why::Away, || 400);
        assert_eq!(by(400), [("object", 1, 250), ("gone", 1, 300)]);
        // Given another reason and the first again: the cause is forgotten.
        slots.given(0, Why::Room, 500);
        slots.given(0, Why::Away, 600);
        assert_eq!(by(600), [("object", 1, 450), ("unmapped", 1, 500)]);
        slots.cleared(1, || 700);
        slots.given(1, Why::Waits, 700);
        assert_eq!(by(800), [("queued", 1, 100), ("unmapped", 1, 700)]);
        // `causes`: nothing showing it, nothing walked (the clock not asked).
        assert_eq!(causes(&Taken::default(), || unreachable!("no walk")), Causes::default());
    }
}
