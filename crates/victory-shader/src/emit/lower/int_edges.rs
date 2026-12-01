//! Integer results at the edges of their range as RDNA 2 gives them: float-to-integer
//! conversions that saturate ([`cvt_saturate`]) and the carry of the scalar shift-adds
//! ([`lshl_add_scc`]). A child module of the lowering so it shares its state.

use super::{Bin, Lower, V, pred};

#[cfg(test)]
thread_local! {
    /// A test's choice for [`cvt_saturate`], for its thread only.
    pub(in crate::emit) static TEST_CVT_SATURATE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// A test's choice for [`lshl_add_scc`], for its thread only.
    pub(in crate::emit) static TEST_LSHL_ADD_SCC: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `v_cvt_{i32,u32,flr_i32,rpi_i32}_f32` clamp their operand before the conversion (NaN to 0;
/// past the range its top: +inf and 2^31 give 0x7fffffff, as RDNA 2 does) instead of leaving it
/// to the host's conversion to saturate: in DXIL's own terms a conversion out of range is
/// undefined, and NVIDIA's compiler may fold it with what follows (the culling programs turn
/// `ceil(log2(x))` back into a float for the level of a depth pyramid they read, where a
/// negative level is a wrong read). Ported from mandy 1341d658b (after ReTerryDavis/ReVIctory
/// a892756). `VICTORY_CVT_SATURATE=0`: as before.
pub(super) fn cvt_saturate() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_CVT_SATURATE.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CVT_SATURATE").is_none_or(|v| v != "0"))
}

/// `s_lshl{1..4}_add_u32` set SCC to the carry out of the 64-bit sum `(a << n) + b`, as the
/// RDNA 2 ISA has it; before, the lowering set no SCC for them. Ported from mandy 1341d658b
/// (after ReTerryDavis/ReVIctory 9c99926). `VICTORY_LSHL_ADD_SCC=0`: as before.
pub(super) fn lshl_add_scc() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_LSHL_ADD_SCC.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LSHL_ADD_SCC").is_none_or(|v| v != "0"))
}

impl Lower<'_> {
    /// The operand `a` of a float-to-integer conversion clamped into its range ([`cvt_saturate`];
    /// `unsigned`: `v_cvt_u32_f32`), NaN to 0, and the result where `a` was past the top:
    /// (the clamped operand, whether it was past the top, the top).
    pub(super) fn saturating_operand(&mut self, a: V, unsigned: bool) -> (V, V, u32) {
        let c = self.cur;
        // The bounds are the largest floats inside the range; past the top the result is the
        // range's top after the cast.
        let (low, high, top) = if unsigned {
            (0.0f32, 4_294_967_040.0f32, u32::MAX)
        } else {
            (-2_147_483_648.0f32, 2_147_483_520.0f32, i32::MAX as u32)
        };
        let nan = self.is_nan_f32(a);
        let (low, high) = (self.s.m.f32(low.to_bits()), self.s.m.f32(high.to_bits()));
        let over = self.s.m.cmp(c, pred::OGT, a, high);
        let t = self.binary(35, a, low);
        let t = self.binary(36, t, high);
        let zero = self.s.m.f32(0);
        (self.s.m.select(c, nan, zero, t), over, top)
    }

    /// SCC of `s_lshl<n>_add_u32` ([`lshl_add_scc`]): whether `(a << n) + b` needs a 33rd bit,
    /// bits shifted out of `a` or the add wrapping (`shifted` is `a << n`, `sum` the result).
    pub(super) fn lshl_add_carry(&mut self, a: V, n: u32, shifted: V, sum: V) -> V {
        let c = self.cur;
        let (back, z) = (self.s.m.i32(32 - n), self.s.m.i32(0));
        let out = self.s.m.bin(c, Bin::LShr, a, back);
        let shifted_out = self.s.m.cmp(c, pred::NE, out, z);
        let wrapped = self.s.m.cmp(c, pred::IULT, sum, shifted);
        self.s.m.bin(c, Bin::Or, shifted_out, wrapped)
    }
}
