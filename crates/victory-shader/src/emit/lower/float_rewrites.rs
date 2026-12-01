//! Two exact rewrites of float maximums, minimums and medians with constants: the same bits
//! with fewer instructions ([`minmax_nonzero`], [`med3_clamp_on`]). A child module of the
//! lowering so it shares its state.

use super::{Lower, V};

#[cfg(test)]
thread_local! {
    /// Tests only: the two rewrites ([`minmax_nonzero`], [`med3_clamp_on`]) for this thread's
    /// translations, whatever the switches.
    pub(in crate::emit) static TEST_FLOAT_REWRITES: std::cell::Cell<Option<(bool, bool)>> = const { std::cell::Cell::new(None) };
}

/// Whether a float maximum or minimum with a constant whose magnitude bits are not all zero
/// leaves out the test for two zeros (`Lower::max_min`): the program stores the same bits either
/// way, with fewer instructions (`max(x, 1.0)`: 19 to 13). Ported from mandy 52db6f8d4 (after
/// trustno1-coder/VIctory-NVIDIA d08360e3, which checked every store bit for bit on the card and
/// on WARP over denormals, signed zeros, NaNs and infinities). Off; `VICTORY_MINMAX_NONZERO=1`:
/// on.
pub(super) fn minmax_nonzero() -> bool {
    #[cfg(test)]
    if let Some((on, _)) = TEST_FLOAT_REWRITES.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MINMAX_NONZERO").is_some_and(|v| v == "1"))
}

/// Whether the median of a value and two constants that are normal numbers or infinities is a
/// clamp ([`Lower::med3_clamp`]): the same bits, with fewer instructions (bounds -1 and 2: 20 to
/// 14). Ported from mandy 52db6f8d4, as [`minmax_nonzero`]. Off; `VICTORY_MED3_CLAMP=1`: on.
pub(super) fn med3_clamp_on() -> bool {
    #[cfg(test)]
    if let Some((_, on)) = TEST_FLOAT_REWRITES.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MED3_CLAMP").is_some_and(|v| v == "1"))
}

impl Lower<'_> {
    /// With [`minmax_nonzero`]: whether `a` or `b` is a constant whose magnitude bits are not all
    /// zero, so that the two are never both zeros, the test for two zeros (on the bits) is false
    /// whatever the other is, and the host's maximum or minimum is the result. A denormal or NaN
    /// constant counts: its bits are not zero.
    pub(super) fn never_two_zeros(&self, a: V, b: V) -> bool {
        let nonzero = |v: V| {
            self.s
                .m
                .float_k(v)
                .is_some_and(|k| k.to_bits() & 0x7FFF_FFFF != 0)
        };
        minmax_nonzero() && (nonzero(a) || nonzero(b))
    }

    /// The median of a value and two constants that are normal numbers or infinities, as the
    /// clamp `min(max(x, lo), hi)` with `lo` the lesser constant ([`med3_clamp_on`]); `None` for
    /// any other operands. For an `x` that is no NaN the median of three values in one order is
    /// the middle one, and the host's maximum and minimum each pick one of their operands; a NaN
    /// `x` gives `lo`, as the general form's least of the three does (the host's maximum skips
    /// the NaN, and `lo` is not above `hi`). A zero bound is left to the general form (a host's
    /// maximum of -0 and +0 is its own: WARP's depends on the operands' order), and so is a
    /// denormal one (what a host makes of it is its own too).
    pub(super) fn med3_clamp(&mut self, a: V, b: V, third: V) -> Option<V> {
        if !med3_clamp_on() {
            return None;
        }
        let k = [a, b, third].map(|v| self.s.m.float_k(v).map(f32::to_bits));
        let (x, c1, c2) = match k {
            [None, Some(p), Some(q)] => (a, p, q),
            [Some(p), None, Some(q)] => (b, p, q),
            [Some(p), Some(q), None] => (third, p, q),
            _ => return None,
        };
        // (A NaN, a zero or a denormal: exponent bits all ones with a payload, or all zeros.)
        let odd = |k: u32| k & 0x7FFF_FFFF > 0x7F80_0000 || k & 0x7F80_0000 == 0;
        if odd(c1) || odd(c2) {
            return None;
        }
        // Floats that are no NaN, in order as integers.
        let key = |k: u32| {
            if k & 0x8000_0000 != 0 {
                !k
            } else {
                k | 0x8000_0000
            }
        };
        let (lo, hi) = if key(c1) <= key(c2) {
            (c1, c2)
        } else {
            (c2, c1)
        };
        let (lo, hi) = (self.s.m.f32(lo), self.s.m.f32(hi));
        let t = self.binary(35, x, lo);
        Some(self.binary(36, t, hi))
    }
}
