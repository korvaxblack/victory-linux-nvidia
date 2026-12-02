//! Cube arrays told from cubes ([`cube_arrays`]) and their samples decoded
//! ([`Lower::cube_array_direction`]), a child module of the lowering so it
//! shares its state.
//!
//! GFX10 MIMG has no array bit for cubes: a sample's third address is the
//! face operand, `8 × slice + face` for a `TextureCubeArray` and the face
//! alone for a `TextureCube`, and the descriptor is a cube either way. The
//! lowering took every cube for a `TextureCube`, so a cube array (the
//! reflection probes, the sky and light probes) was read from face
//! `operand` of slice 0 (face +x past 5) instead of face `operand % 8` of
//! slice `operand / 8`, through a view the host made as a cube array.
//!
//! Ported from giangero1's VIctory-RTX3070-8GB 39785ac (v3.2, GPL-3.0),
//! its cube-array part (fork review 2026-12-02, item 11).

use std::collections::{HashMap, HashSet};

use super::{Bin, Cast, Lower, V};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{Inst, Program, Reg, Value};
use crate::resource::{Address, Resources, Role, Site, Source};

// (in a file of its own: test-only files are not part of the shader cache key)
#[path = "cube_array_tests.rs"]
#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    /// A test's choice for [`cube_arrays_on`], for its thread only.
    pub(in crate::emit) static TEST_CUBE_ARRAYS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the cube sites [`cube_arrays`] finds are lowered as `TextureCubeArray` (DXIL
/// resource kind 9): the slice and face decoded from the face operand, and channel 2 of
/// `image_get_resinfo` given in faces as the console counts it (on; `VICTORY_CUBE_ARRAYS=0`:
/// every cube a `TextureCube`, as before). Part of the shader cache key.
pub(super) fn cube_arrays_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_CUBE_ARRAYS.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CUBE_ARRAYS").is_none_or(|v| v != "0"))
}

/// [`cube_arrays`] with the switch on ([`cube_arrays_on`]); no site with it off.
pub(super) fn cube_arrays_here(p: &Program, res: &Resources) -> HashSet<Site> {
    if cube_arrays_on() {
        cube_arrays(p, res)
    } else {
        HashSet::new()
    }
}

impl Lower<'_> {
    /// The DXIL resource kind of the cube read or size query at `site`: a
    /// `TextureCubeArray` (9) where [`cube_arrays`] found one, else a
    /// `TextureCube` (5), as before.
    pub(super) fn cube_kind(&self, site: Site) -> u32 {
        if self.cube_arrays.contains(&site) {
            9
        } else {
            5
        }
    }

    /// A cube's `image_get_resinfo` channel `ch` (in block `c`) from the
    /// host's `x`: for a cube array (`kind` 9), channel 2 is the face count
    /// on the console and the count of cubes on the host (Mesa's RADV
    /// divides the hardware's by 6 for the same reason); anything else as is.
    pub(super) fn cube_size(&mut self, kind: u32, ch: u32, c: usize, x: V) -> V {
        if kind != 9 || ch != 2 {
            return x;
        }
        let six = self.s.m.i32(6);
        self.s.m.bin(c, Bin::Mul, x, six)
    }

    /// A cube array's sample coordinates `cs` (s, t and the face operand
    /// `8 × slice + face`, as [`Lower::cube_direction`] takes a cube's) as
    /// the host's: the direction of face `operand % 8` in `cs[..3]`, the
    /// slice `operand / 8` in `cs[3]`.
    pub(super) fn cube_array_direction(&mut self, cs: &mut [V]) {
        let c = self.cur;
        let (i32t, f32t) = (self.s.t.i32, self.s.t.f32);
        let n = self.s.m.cast(c, Cast::FpToUi, cs[2], i32t);
        let (seven, three) = (self.s.m.i32(7), self.s.m.i32(3));
        let face = self.s.m.bin(c, Bin::And, n, seven);
        let face = self.s.m.cast(c, Cast::UiToFp, face, f32t);
        let slice = self.s.m.bin(c, Bin::LShr, n, three);
        cs[3] = self.s.m.cast(c, Cast::UiToFp, slice, f32t);
        let dir = self.cube_direction(cs[0], cs[1], face);
        cs[..3].copy_from_slice(&dir);
    }
}

/// Cube image sites (`dim` 3) that view a `TextureCubeArray` rather than a
/// `TextureCube`. GFX10 MIMG has no array bit for cubes: the compiler encodes
/// the face operand as `8 * slice + face`, and only `TextureCubeArray` reads
/// channel 2 (the face count) of `image_get_resinfo`. A site is one directly
/// when its face operand is such a sum (a constant of 8 or more, a product by
/// 8, a sum with one) or it reads that channel; any cube site sharing a
/// descriptor with such a site takes the array kind as well.
pub(super) fn cube_arrays(p: &Program, res: &Resources) -> HashSet<Site> {
    let mut defs = HashMap::new();
    let mut phis = HashMap::new();
    let mut live = HashSet::new();
    for b in &p.blocks {
        for phi in &b.phis {
            phis.insert(phi.value, phi.args.as_slice());
        }
        for inst in &b.insts {
            for &(_, r) in &inst.reads {
                live.insert(r);
            }
            for &(_, w) in &inst.writes {
                defs.insert(w, inst);
            }
        }
    }
    // What a live join takes is live. (The fork followed only joins of
    // joins: a face count read through a join was missed.)
    let mut work: Vec<Value> = live.iter().copied().collect();
    while let Some(v) = work.pop() {
        if let Some(args) = phis.get(&v) {
            for &a in *args {
                if live.insert(a) {
                    work.push(a);
                }
            }
        }
    }

    let ctx = Ctx { defs, phis };
    let scalar: HashMap<Site, Address> = res.scalar.iter().copied().collect();
    let descs: HashMap<Site, &Source> = res
        .descriptors
        .iter()
        .filter(|d| d.role == Role::Resource)
        .map(|d| (d.site, &d.source))
        .collect();
    let mut sites: Vec<(Site, Option<&Source>, bool)> = Vec::new();
    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            let Fields::Image {
                data,
                addr,
                dmask,
                dim: 3,
                a16,
                ..
            } = &inst.fields
            else {
                continue;
            };
            let site = (b, i);
            let name = inst.name();
            let mut direct = false;
            if name.starts_with("image_sample") || name.starts_with("image_gather") {
                let (mut whole, mut has_derivs) = (0usize, false);
                if let Some(rest) = name
                    .strip_prefix("image_sample")
                    .or_else(|| name.strip_prefix("image_gather4"))
                {
                    for token in rest.split('_') {
                        match token {
                            "o" | "b" | "c" => whole += 1,
                            "d" | "cd" => has_derivs = true,
                            _ => {}
                        }
                    }
                }
                let mut regs = Vec::new();
                for a in addr {
                    if let Operand::Vector { reg, dwords } = *a {
                        regs.extend((0..dwords).map(|k| reg + k));
                    }
                }
                let deriv_regs = if has_derivs {
                    if *a16 { 1 } else { 2 }
                } else {
                    0
                };
                let coord_base = whole + 2 * deriv_regs;
                let (idx, half) = if *a16 {
                    // `image` reads the face as `addr_packed(coord_base, 2)`.
                    (coord_base + 1, Some(false))
                } else {
                    (coord_base + 2, None)
                };
                if let Some(&r) = regs.get(idx)
                    && let Some(fv) = inst.read(Reg::V(r))
                {
                    direct = ctx.is_array_face(fv, half, &mut HashSet::new());
                }
            } else if name == "image_get_resinfo" {
                let m = if *dmask == 0 { 1 } else { *dmask };
                if m & 4 != 0
                    && let Operand::Vector { reg, .. } = *data
                {
                    let k = (m & 3).count_ones() as u8;
                    direct = inst
                        .write(Reg::V(reg + k))
                        .is_some_and(|v| live.contains(&v));
                }
            }
            sites.push((site, descs.get(&site).copied(), direct));
        }
    }

    let leaf_addr = |s: &Source| match s {
        Source::Loaded { load, first } => scalar.get(load).map(|a| {
            (
                false,
                Address {
                    offset: a.offset.wrapping_add(4 * u32::from(*first)),
                    ..*a
                },
            )
        }),
        Source::Fetched { load, first } => scalar.get(load).map(|a| {
            (
                true,
                Address {
                    offset: a.offset.wrapping_add(4 * u32::from(*first)),
                    ..*a
                },
            )
        }),
        _ => None,
    };
    let same = |a: &Source, b: &Source| {
        a.leaves().into_iter().any(|la| {
            b.leaves()
                .into_iter()
                .any(|lb| la == lb || leaf_addr(la).is_some() && leaf_addr(la) == leaf_addr(lb))
        })
    };
    let mut out = HashSet::new();
    for &(site, src, direct) in &sites {
        if direct
            || src.is_some_and(|s| {
                sites
                    .iter()
                    .any(|&(_, os, od)| od && os.is_some_and(|o| same(s, o)))
            })
        {
            out.insert(site);
        }
    }
    out
}

/// The program's definitions and joins, for [`cube_arrays`].
struct Ctx<'a> {
    defs: HashMap<Value, &'a Inst>,
    phis: HashMap<Value, &'a [Value]>,
}

impl Ctx<'_> {
    fn reg_val(inst: &Inst, op: &Operand) -> Option<Value> {
        match *op {
            Operand::Vector { reg, .. } => inst.read(Reg::V(reg)),
            Operand::Scalar { code, .. } if code != NULL => inst.read(Reg::S(code)),
            _ => None,
        }
    }

    fn op_bits(&self, inst: &Inst, op: &Operand, depth: u8) -> Option<u32> {
        match *op {
            Operand::Literal(x) => Some(x),
            Operand::Const(c) => crate::resource::inline(c),
            Operand::Scalar { code: NULL, .. } => Some(0),
            _ => self.val_bits(Self::reg_val(inst, op)?, depth),
        }
    }

    /// The bits of `v` where moves of a constant (through joins that all
    /// agree) make it.
    fn val_bits(&self, v: Value, depth: u8) -> Option<u32> {
        if depth >= 16 {
            return None;
        }
        if let Some(args) = self.phis.get(&v) {
            let mut it = args
                .iter()
                .copied()
                .filter(|&a| a != v)
                .map(|a| self.val_bits(a, depth + 1));
            let first = it.next()??;
            return it.all(|x| x == Some(first)).then_some(first);
        }
        let inst = *self.defs.get(&v)?;
        match (&inst.fields, inst.name()) {
            (Fields::Sop { imm: Some(imm), .. }, "s_movk_i32") => {
                Some(i32::from(*imm as i16) as u32)
            }
            (Fields::Sop { src, .. }, "s_mov_b32") => self.op_bits(inst, src.first()?, depth + 1),
            (Fields::Valu(vf), "v_mov_b32")
                if vf.sdwa.is_none() && vf.dpp.is_none() && !vf.clamp && vf.omod == 0 =>
            {
                let mut x = self.op_bits(inst, vf.src.first()?, depth + 1)?;
                if vf.abs & 1 != 0 {
                    x &= 0x7FFF_FFFF;
                }
                if vf.neg & 1 != 0 {
                    x ^= 0x8000_0000;
                }
                Some(x)
            }
            _ => None,
        }
    }

    /// Float source `k` of `inst` if it is a constant, its modifiers applied.
    fn fsrc_const(&self, inst: &Inst, k: usize) -> Option<f32> {
        let Fields::Valu(vf) = &inst.fields else {
            return None;
        };
        if vf.sdwa.is_some() || vf.dpp.is_some() {
            return None;
        }
        let mut x = self.op_bits(inst, vf.src.get(k)?, 0)?;
        if vf.abs >> k & 1 != 0 {
            x &= 0x7FFF_FFFF;
        }
        if vf.neg >> k & 1 != 0 {
            x ^= 0x8000_0000;
        }
        Some(f32::from_bits(x))
    }

    /// Half source `k` of `inst` if it is a constant, its modifiers applied.
    fn hsrc_const(&self, inst: &Inst, k: usize) -> Option<u32> {
        let Fields::Valu(vf) = &inst.fields else {
            return None;
        };
        if vf.sdwa.is_some() || vf.dpp.is_some() {
            return None;
        }
        let op = vf.src.get(k)?;
        let mut h = match *op {
            Operand::Const(c @ 240..=248) => [
                0x3800, 0xB800, 0x3C00, 0xBC00, 0x4000, 0xC000, 0x4400, 0xC400, 0x3118,
            ][usize::from(c - 240)],
            _ => {
                let x = self.op_bits(inst, op, 0)?;
                let sh = if vf.opsel >> k & 1 != 0 { 16 } else { 0 };
                (x >> sh) & 0xFFFF
            }
        };
        if vf.abs >> k & 1 != 0 {
            h &= 0x7FFF;
        }
        if vf.neg >> k & 1 != 0 {
            h ^= 0x8000;
        }
        Some(h)
    }

    /// Whether `v` (a float; with `half`, the f16 in its high or low half)
    /// is a cube array's face operand `8 × slice + face`.
    fn is_array_face(
        &self,
        v: Value,
        half: Option<bool>,
        seen: &mut HashSet<(Value, Option<bool>)>,
    ) -> bool {
        if !seen.insert((v, half)) {
            return false;
        }
        if let Some(w) = self.val_bits(v, 0) {
            return match half {
                None => {
                    let f = f32::from_bits(w);
                    f.is_finite() && f >= 8.0
                }
                Some(hi) => {
                    let h = (w >> if hi { 16 } else { 0 }) & 0xFFFF;
                    (0x4800..=0x7BFF).contains(&h)
                }
            };
        }
        if let Some(args) = self.phis.get(&v) {
            return args.iter().any(|&a| self.is_array_face(a, half, seen));
        }
        let Some(inst) = self.defs.get(&v) else {
            return false;
        };
        let Fields::Valu(vf) = &inst.fields else {
            return false;
        };
        if vf.sdwa.is_some() || vf.dpp.is_some() {
            return false;
        }
        let name = inst.name();
        let src_face = |k: usize, h: Option<bool>, seen: &mut HashSet<_>| {
            vf.src
                .get(k)
                .and_then(|o| Self::reg_val(inst, o))
                .is_some_and(|x| self.is_array_face(x, h, seen))
        };
        if name == "v_mov_b32" && !vf.clamp && vf.omod == 0 && vf.abs == 0 && vf.neg == 0 {
            return src_face(0, half, seen);
        }
        if name == "v_cndmask_b32" && vf.abs == 0 && vf.neg == 0 {
            return src_face(0, half, seen) || src_face(1, half, seen);
        }
        if let Some(hi) = half {
            let dst_hi = vf.opsel >> 3 & 1 != 0;
            return match name {
                "v_cvt_f16_f32" if dst_hi == hi => src_face(0, None, seen),
                "v_cvt_pkrtz_f16_f32" => src_face(usize::from(hi), None, seen),
                "v_pack_b32_f16" if vf.abs == 0 && vf.neg == 0 => {
                    let k = usize::from(hi);
                    src_face(k, Some(vf.opsel >> k & 1 != 0), seen)
                }
                "v_fma_f16" | "v_mad_f16" | "v_fmac_f16" | "v_mac_f16" | "v_fmamk_f16"
                | "v_fmaak_f16" | "v_mul_f16"
                    if dst_hi == hi && !vf.clamp =>
                {
                    [0, 1]
                        .into_iter()
                        .any(|k| self.hsrc_const(inst, k) == Some(0x4800))
                }
                "v_add_f16" if dst_hi == hi && !vf.clamp => [0, 1].into_iter().any(|k| {
                    self.hsrc_const(inst, k)
                        .is_some_and(|h| (0x4800..=0x7BFF).contains(&h))
                        || src_face(k, Some(vf.opsel >> k & 1 != 0), seen)
                }),
                _ => false,
            };
        }
        let scale = [1.0f32, 2.0, 4.0, 0.5][usize::from(vf.omod & 3)];
        match name {
            "v_cvt_f32_f16" if !vf.clamp && vf.omod == 0 && vf.abs == 0 && vf.neg == 0 => {
                src_face(0, Some(vf.opsel & 1 != 0), seen)
            }
            "v_mul_f32" | "v_mul_legacy_f32" if !vf.clamp => [0, 1]
                .into_iter()
                .any(|k| self.fsrc_const(inst, k).is_some_and(|x| x * scale == 8.0)),
            "v_add_f32" if !vf.clamp && vf.omod == 0 => [0, 1].into_iter().any(|k| {
                self.fsrc_const(inst, k)
                    .is_some_and(|f| f.is_finite() && f >= 8.0)
                    || (vf.abs >> k & 1 == 0 && vf.neg >> k & 1 == 0 && src_face(k, None, seen))
            }),
            "v_fma_f32" | "v_fmaak_f32" | "v_fmamk_f32" | "v_fmac_f32" | "v_mad_f32"
            | "v_madak_f32" | "v_madmk_f32" | "v_mac_f32" | "v_mad_legacy_f32"
            | "v_mac_legacy_f32"
                if !vf.clamp =>
            {
                let addend = if matches!(name, "v_fmac_f32" | "v_mac_f32" | "v_mac_legacy_f32") {
                    vf.dst.as_ref().and_then(|d| Self::reg_val(inst, d))
                } else if vf.abs & 4 == 0 && vf.neg & 4 == 0 {
                    vf.src.get(2).and_then(|o| Self::reg_val(inst, o))
                } else {
                    None
                };
                [0, 1]
                    .into_iter()
                    .any(|k| self.fsrc_const(inst, k).is_some_and(|x| x * scale == 8.0))
                    || (vf.omod == 0 && addend.is_some_and(|a| self.is_array_face(a, None, seen)))
            }
            "v_fma_mix_f32" if !vf.clamp && vf.omod == 0 => [0, 1].into_iter().any(|k| {
                let Some(op) = vf.src.get(k) else {
                    return false;
                };
                let Some(w) = self.op_bits(inst, op, 0) else {
                    return false;
                };
                let neg = vf.neg >> k & 1 != 0;
                let abs = vf.neg_hi >> k & 1 != 0;
                if vf.opsel_hi >> k & 1 != 0 {
                    let sh = if vf.opsel >> k & 1 != 0 { 16 } else { 0 };
                    let mut h = (w >> sh) & 0xFFFF;
                    if abs {
                        h &= 0x7FFF;
                    }
                    if neg {
                        h ^= 0x8000;
                    }
                    h == 0x4800
                } else {
                    let mut x = w;
                    if abs {
                        x &= 0x7FFF_FFFF;
                    }
                    if neg {
                        x ^= 0x8000_0000;
                    }
                    f32::from_bits(x) == 8.0
                }
            }),
            _ => false,
        }
    }
}
