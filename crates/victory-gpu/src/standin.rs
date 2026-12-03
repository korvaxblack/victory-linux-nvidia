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
}

impl Slots {
    /// For `n` title slots (none of a sampler heap).
    pub(crate) fn new(n: usize, counts: &'static Counts) -> Slots {
        Slots {
            words: (0..n).map(|_| AtomicU32::new(0)).collect(),
            counts,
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
            self.counts.longest.fetch_max(age(old, now()), Relaxed);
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

impl Drop for Slots {
    /// A heap that goes takes its slots out of the counts.
    fn drop(&mut self) {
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
}
