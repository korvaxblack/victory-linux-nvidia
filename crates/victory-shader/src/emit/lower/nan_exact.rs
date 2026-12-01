//! Float compares and the program's other NaN tests that tell a NaN by its bits
//! ([`nan_exact`]), a child module of the lowering so it shares its state.

use super::{Bin, Lower, V, pred};

#[cfg(test)]
thread_local! {
    /// A test's choice for [`nan_exact`], for its thread only.
    pub(in crate::emit) static TEST_NAN_EXACT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether a float compare and the program's other NaN tests tell a NaN by its bits (`|x| >` the
/// bits of infinity, [`Lower::is_nan_f32`]) instead of an unordered `fcmp` (on;
/// `VICTORY_NAN_EXACT=0`: as before). The NVIDIA driver compiles DXIL under fast math and may
/// fold a compare's NaN case away; the title's NaN guards are such compares (`v_cmp_u_f32 x, x`,
/// `v_cmp_neq_f32 x, x`), and a NaN that passes one reaches the temporal filters, where it
/// spreads as black blocks that grow frame by frame. Ported from mandy a4fcebbf1 (after
/// voidopcode/vilocity 598050b), with the 16-bit conversions' NaN and the scrub's test of NaN and
/// infinity (`VICTORY_NAN_SCRUB`). Part of the shader cache key.
pub(super) fn nan_exact() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_NAN_EXACT.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_NAN_EXACT").is_none_or(|v| v != "0"))
}

impl Lower<'_> {
    /// `v_cmp_<op>_f32` / `_f16` of `a` and `b` (halves come in as f32: `legacyF16ToF32` keeps
    /// a NaN one) with a NaN told by its bits ([`nan_exact`]): ordered compares are the ordered
    /// compare and no NaN, unordered ones the ordered compare of their sense or a NaN, `o` and
    /// `u` the NaN test itself, so that no fcmp is left whose NaN case fast math may fold away.
    /// `None` for `f`, `tru` (constants either way) and what is no compare.
    pub(super) fn exact_fcmp(&mut self, op: &str, a: V, b: V) -> Option<V> {
        let c = self.cur;
        let ordered = match op {
            "o" | "u" => None,
            "lt" | "nge" => Some(pred::OLT),
            "eq" | "nlg" => Some(pred::OEQ),
            "le" | "ngt" => Some(pred::OLE),
            "gt" | "nle" => Some(pred::OGT),
            "ge" | "nlt" => Some(pred::OGE),
            // (`olt | ogt`, as `v_cmp_lg` is lowered: `fcmp one` is unordered on AMD)
            "lg" | "neq" => Some(pred::ONE),
            _ => return None,
        };
        let nan_a = self.is_nan_f32(a);
        let nan_b = self.is_nan_f32(b);
        let nan = self.s.m.bin(c, Bin::Or, nan_a, nan_b);
        let yes = self.s.m.bool(true);
        let no_nan = self.s.m.bin(c, Bin::Xor, nan, yes);
        let Some(p) = ordered else {
            return Some(if op == "u" { nan } else { no_nan });
        };
        let r = if p == pred::ONE {
            let lt = self.s.m.cmp(c, pred::OLT, a, b);
            let gt = self.s.m.cmp(c, pred::OGT, a, b);
            self.s.m.bin(c, Bin::Or, lt, gt)
        } else {
            self.s.m.cmp(c, p, a, b)
        };
        // Not >= is < or unordered, not <> is == or unordered, and so on.
        Some(if op.starts_with('n') {
            self.s.m.bin(c, Bin::Or, r, nan)
        } else {
            self.s.m.bin(c, Bin::And, r, no_nan)
        })
    }

    /// Whether `f` is a NaN or an infinity, its magnitude's bits at or past those of infinity
    /// ([`nan_exact`]): the scrub's test (`scrub_nan`), which was an unordered compare.
    pub(super) fn nan_or_infinite(&mut self, f: V) -> V {
        let c = self.cur;
        let bits = self.as_int(f);
        let mask = self.s.m.i32(0x7FFF_FFFF);
        let abs = self.s.m.bin(c, Bin::And, bits, mask);
        let inf = self.s.m.i32(0x7F80_0000);
        self.s.m.cmp(c, pred::IUGE, abs, inf)
    }
}
