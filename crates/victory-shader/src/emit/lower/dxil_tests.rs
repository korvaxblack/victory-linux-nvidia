//! Tests that lower a small program and look at the DXIL calls it makes
//! (`tests::INSPECT_OFFSETS`), in a file of their own: `lower.rs` is near the
//! asset policy's size limit for one file (`xtask`).

use super::Lowered;
use super::tests::{INSPECT_OFFSETS, S_ENDPGM, lower_valu, lower_with, root};
use crate::emit::bitcode::Module;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

/// An image store of v[3:6] to texel (0, 0) of the image in the table at s0, after
/// `data` puts its four channels in v3..v6.
fn image_store(data: &[u32]) -> Result<Lowered, crate::ShaderError> {
    let mut words = vec![
        0xBE82_0300, // s_mov_b32 s2, s0
        0xBE83_0380, // s_mov_b32 s3, 0
        0xF40C_0201, // s_load_dwordx8 s[8:15], s[2:3], 0
        0xFA00_0000,
        0x7E00_0280, // v_mov_b32 v0, 0
        0x7E02_0280, // v_mov_b32 v1, 0
    ];
    words.extend_from_slice(data);
    words.extend_from_slice(&[
        0xF020_1F08, // image_store v[3:6], v[0:1], s[8:15] dmask:0xf 2D
        0x0002_0300,
        S_ENDPGM,
    ]);
    let image = UsedResource {
        kind: ResourceType::Uav,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 0,
        dwords: 8,
        user_data: 0,
        slot: 0,
    };
    lower_with(&words, vec![root(RootType::Table, 0, 0)], vec![image])
}

/// One word put together from bit fields and stored to all four channels (a packed
/// texel, as the TAA resolve packs R9G9B9E5 into R32_UINT) goes out as an integer
/// store, whose bits no card reads as a float: through the float store such words
/// whose bits read as a NaN came out 0 on NVIDIA (upstream 033c372c).
/// `VICTORY_PACKED_STORE=0` and words that differ by channel keep the float store.
#[test]
fn a_packed_word_is_stored_as_an_integer() {
    let packed = [
        0x7E0C_02FF, // v_mov_b32 v6, 0x7f800000
        0x7F80_0000,
        0x3806_0C81, // v_or_b32 v3, 1, v6
        0x7E08_0303, // v_mov_b32 v4, v3
        0x7E0A_0303, // v_mov_b32 v5, v3
        0x7E0C_0303, // v_mov_b32 v6, v3
    ];
    INSPECT_OFFSETS.set(Some(|m| {
        assert_eq!(m.call_args("dx.op.textureStore.i32").count(), 1);
        assert_eq!(m.call_args("dx.op.textureStore.f32").count(), 0);
    }));
    image_store(&packed).unwrap();
    assert!(INSPECT_OFFSETS.get().is_none());
    let float_store = |m: &Module| {
        assert_eq!(m.call_args("dx.op.textureStore.i32").count(), 0);
        assert_eq!(m.call_args("dx.op.textureStore.f32").count(), 1);
    };
    // (the switch off)
    super::PACKED_STORE_HERE.set(Some(false));
    INSPECT_OFFSETS.set(Some(float_store));
    image_store(&packed).unwrap();
    super::PACKED_STORE_HERE.set(None);
    // (a word assembled into the first channel alone)
    let mut first_only = packed.to_vec();
    first_only[4] = 0x7E0A_0280; // v_mov_b32 v5, 0
    INSPECT_OFFSETS.set(Some(float_store));
    image_store(&first_only).unwrap();
    // (a word moved in, not assembled)
    let mut moved = packed.to_vec();
    moved[2] = 0x7E06_0306; // v_mov_b32 v3, v6
    INSPECT_OFFSETS.set(Some(float_store));
    image_store(&moved).unwrap();
    assert!(INSPECT_OFFSETS.get().is_none());
}

/// Shadow-ray programs are told by name (upstream 8e53c2c5): the shadow
/// programs, not the other tracers (reflections, probes, the collision
/// rays); and only while their translation runs.
#[test]
fn shadow_ray_programs_are_told_by_name() {
    use super::intersect::{OCCLUSION, note_program, occlusion_program};
    assert!(occlusion_program(
        b"..CS_RaytraceShadows_Mixed_22f3acbc_Wrapped.."
    ));
    assert!(!occlusion_program(
        b"..CS_RaytraceVBuffer_0a1b2c3d_Wrapped.."
    ));
    assert!(!occlusion_program(b"..CS_ScreenProbes_TraceRays_BVH.."));
    assert!(!occlusion_program(b"..CS_CollisionRaytraced.."));
    assert!(!occlusion_program(b"..CS_RayMiss_de6b91a6_Wrapped.."));
    let rays = note_program(b"..CS_RaytraceShadows_Mixed..");
    assert!(OCCLUSION.get());
    drop(rays);
    assert!(!OCCLUSION.get());
}

thread_local! {
    /// The compare predicates of the last module [`INSPECT_OFFSETS`] was shown.
    static PREDS: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `v_cmp_<op>_f32_e64 s20, v1, v2` (VOPC opcode `op` in VOP3) and `v0` = whether it held: the
/// compare predicates of its lowering.
fn compare_preds(op: u32) -> Vec<u8> {
    INSPECT_OFFSETS.set(Some(|m| PREDS.set(m.cmp_preds().collect())));
    lower_valu(&[
        0xD400_0014 | op << 16,
        0x0202_0501, // s20, v1, v2 (src2 0, unused)
        0xD501_0000, // v_cndmask_b32_e64 v0, 0, 1, s20
        0x0051_0280,
    ])
    .unwrap();
    assert!(INSPECT_OFFSETS.get().is_none());
    PREDS.take()
}

/// With `VICTORY_NAN_EXACT` (on) every f32 compare but `f` and `tru` tells a NaN by its bits:
/// no unordered `fcmp`, and no `ord`, is left for the NVIDIA driver's fast math to fold (mandy
/// a4fcebbf1). Off, the unordered forms are as before.
#[test]
fn float_compares_tell_a_nan_by_its_bits() {
    use crate::emit::bitcode::pred;
    let float_unordered = |p: &u8| (pred::ORD..=pred::UNE).contains(p);
    // (VOPC opcodes 0x01-0x0e: lt eq le gt lg ge o u nge nlg ngt nle neq nlt)
    for op in 0x01..=0x0e {
        let preds = compare_preds(op);
        assert!(
            !preds.iter().any(float_unordered),
            "compare {op:#04x}: {preds:?}"
        );
        // (`o` and `u` are the NaN test alone; the others an ordered compare besides)
        assert!(preds.contains(&pred::IUGT), "compare {op:#04x}: {preds:?}");
    }
    super::TEST_NAN_EXACT.set(Some(false));
    for (op, want) in [
        (0x07, pred::ORD),
        (0x08, pred::UNO),
        (0x0d, pred::UNE),
        (0x09, pred::ULT),
    ] {
        assert!(
            compare_preds(op).contains(&want),
            "compare {op:#04x} as before"
        );
    }
    super::TEST_NAN_EXACT.set(None);
}

/// A console wave64 compute program of `threads` (thread ids x and y in v0 and v1) with the
/// root constants in s0..s3 and a raw UAV's descriptor in s[8:11]: each thread takes its lane
/// count (`v_mbcnt`, console lanes) and stores its x + 1 at dword x. Lowered for a host of
/// 32-lane waves.
fn lanes_program(threads: [u32; 3]) -> Lowered {
    let words = [
        0xBE85_0380, // s_mov_b32 s5, 0
        0xF408_0202, // s_load_dwordx4 s[8:11], s[4:5], 0
        0xFA00_0000,
        0xD765_0003, // v_mbcnt_lo_u32_b32 v3, exec_lo, 0
        0x0001_007E,
        0x4A0A_0081, // v_add_nc_u32 v5, 1, v0
        0x3408_0082, // v_lshlrev_b32 v4, 2, v0
        0xE070_1000, // buffer_store_dword v5, v4, s[8:11], 0 offen
        0x8002_0504,
        S_ENDPGM,
    ];
    let constants = RootParam {
        sgprs: 4,
        ..root(RootType::Constants, 0, 0)
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![constants, root(RootType::Table, 4, 1)],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            // 5 user SGPRs; thread ids x and y
            rsrc2: 5 << 1 | 1 << 11,
            threads,
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, true, 16).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let was = super::TEST_HOST_WAVE.replace(Some(32));
    let lowered = super::lower(&super::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    });
    super::TEST_HOST_WAVE.set(was);
    lowered.unwrap()
}

/// A console wave64 program in a group of one dimension on 32-lane host waves takes each
/// host wave's console threads from the flat id: no counter, so no entry group barrier for it
/// (mandy 903e3731e; the barriers left are the `v_mbcnt` exchange's). A 2-D group, whose host
/// waves may be tiles, keeps the counter; `VICTORY_WAVE_BASE_FLAT=0` keeps it everywhere.
#[test]
fn a_group_of_one_dimension_takes_its_console_threads_from_the_flat_id() {
    let flat = lanes_program([128, 1, 1]);
    let tiles = lanes_program([64, 2, 1]);
    assert_eq!(flat.wave_size, Some(32));
    super::TEST_FLAT_WAVE_BASE.set(Some(false));
    let counted = lanes_program([128, 1, 1]);
    let tiles_counted = lanes_program([64, 2, 1]);
    super::TEST_FLAT_WAVE_BASE.set(None);
    // (the two of the `v_mbcnt` exchange, and the counter's)
    assert_eq!(flat.group_barriers, 2);
    assert_eq!(counted.group_barriers, 3);
    assert_ne!(flat.dxil, counted.dxil);
    assert_eq!(tiles.group_barriers, 3);
    assert_eq!(tiles.dxil, tiles_counted.dxil);
}

/// The compare predicates of `body` lowered by [`lower_valu`].
fn valu_preds(body: &[u32]) -> Vec<u8> {
    INSPECT_OFFSETS.set(Some(|m| PREDS.set(m.cmp_preds().collect())));
    lower_valu(body).unwrap();
    assert!(INSPECT_OFFSETS.get().is_none());
    PREDS.take()
}

/// `v_cvt_u32_f32` and `v_cvt_i32_f32` clamp their operand into the range first, NaN to 0, and
/// give the top past it (`VICTORY_CVT_SATURATE`, on; mandy 1341d658b): the NaN test by the
/// bits and the compare with the top are there, and not with the switch off.
#[test]
fn float_to_integer_conversions_clamp_their_operand() {
    use crate::emit::bitcode::pred;
    // v_cvt_u32_f32 v0, v1; v_cvt_i32_f32 v0, v1
    for cvt in [0x7E00_0F01, 0x7E00_1101] {
        let preds = valu_preds(&[cvt]);
        assert!(
            preds.contains(&pred::OGT) && preds.contains(&pred::IUGT),
            "{cvt:#x}: {preds:?}"
        );
        super::TEST_CVT_SATURATE.set(Some(false));
        let preds = valu_preds(&[cvt]);
        super::TEST_CVT_SATURATE.set(None);
        assert!(!preds.contains(&pred::OGT), "{cvt:#x} as before: {preds:?}");
    }
}

/// `s_lshl2_add_u32`'s SCC, read by `s_cselect_b32`, is the carry of the 64-bit sum (bits
/// shifted out, or the add wrapping: `VICTORY_LSHL_ADD_SCC`, on; mandy 1341d658b), not whether
/// the result is 0 as before.
#[test]
fn scalar_shift_adds_set_scc_to_their_carry() {
    use crate::emit::bitcode::pred;
    let body = [
        0x9782_0100, // s_lshl2_add_u32 s2, s0, s1
        0x8503_8081, // s_cselect_b32 s3, 1, 0
        0x7E00_0203, // v_mov_b32 v0, s3
    ];
    let preds = valu_preds(&body);
    assert!(preds.contains(&pred::IULT), "the add wrapping: {preds:?}");
    super::TEST_LSHL_ADD_SCC.set(Some(false));
    let before = valu_preds(&body);
    super::TEST_LSHL_ADD_SCC.set(None);
    assert!(!before.contains(&pred::IULT), "as before: {before:?}");
}

/// A program that writes memory only through `global_store` fences UAVs at its group barriers
/// (barrier mode 1 | 2 | 8; VIctory-RDNA 7bc31e7), so what a wave stored before the barrier is
/// visible to the others after it. With `VICTORY_UAV_FENCE_GLOBAL=0`, the group sync and the
/// shared-memory fence alone (1 | 8), as before.
#[test]
fn a_global_store_fences_uavs_at_group_barriers() {
    // (to title memory at the address in s[0:1], a root constant)
    let words = [
        0x7E00_0200, // v_mov_b32 v0, s0
        0x7E02_0201, // v_mov_b32 v1, s1
        0x7E04_0285, // v_mov_b32 v2, 5
        0xDC70_8000, // global_store_dword v[0:1], v2, off
        0x007D_0200,
        0xBF8A_0000, // s_barrier
        S_ENDPGM,
    ];
    let lower = || {
        let constants = RootParam {
            sgprs: 2,
            ..root(RootType::Constants, 0, 0)
        };
        lower_with(&words, vec![constants], vec![]).unwrap();
        assert!(INSPECT_OFFSETS.get().is_none());
    };
    INSPECT_OFFSETS.set(Some(|m| {
        let modes: Vec<_> = m
            .call_args("dx.op.barrier")
            .map(|a| m.int_value(a[1]))
            .collect();
        assert_eq!(modes, [Some(1 | 2 | 8)]);
    }));
    lower();
    super::TEST_UAV_FENCE_GLOBAL.set(Some(false));
    INSPECT_OFFSETS.set(Some(|m| {
        let modes: Vec<_> = m
            .call_args("dx.op.barrier")
            .map(|a| m.int_value(a[1]))
            .collect();
        assert_eq!(modes, [Some(1 | 8)]);
    }));
    lower();
    super::TEST_UAV_FENCE_GLOBAL.set(None);
}

/// With `VICTORY_HOST_FLOAT` on an NVIDIA host (foxhound 9b11fac5) the legacy product keeps the
/// hardware's zero (`rdna::ZERO_SIGN`): by a constant that is not 0, the other factor is asked
/// whether it is 0 (one compare), where the RDNA form takes the plain product (none) and the
/// form spelled out for every host asks both factors (two).
#[test]
fn the_legacy_product_asks_its_factor_with_the_zero_sign_kept() {
    use crate::emit::bitcode::pred;
    use crate::emit::rdna::{LEGACY, ZERO_SIGN};
    let by_constant = [0xD507_0000, 0x0001_E701]; // v_mul_legacy_f32 v0, v1, -1.0
    let preds = |bits: u32| {
        super::TEST_RDNA.set(Some(bits));
        let preds = valu_preds(&by_constant);
        super::TEST_RDNA.set(None);
        preds
    };
    assert_eq!(preds(LEGACY), []);
    assert_eq!(preds(LEGACY | ZERO_SIGN), [pred::OEQ]);
    assert_eq!(preds(0), [pred::OEQ, pred::OEQ]);
}

/// The two exact float rewrites (mandy 52db6f8d4, off unless `VICTORY_MINMAX_NONZERO=1`,
/// `VICTORY_MED3_CLAMP=1`): a maximum or minimum with a constant that is not a zero, and a
/// median of a value and two normal constants, are smaller rewritten; a zero bound is left to
/// the general form, so that program is the same either way. (That they store the same bits:
/// `valu_tests`, on the card.)
#[test]
fn float_max_min_and_med3_with_constants_are_smaller_rewritten() {
    // VOP3 `op v0, src0, src1, src2`; inline constants 0 (128), 1.0 (242), -1.0 (243), 2.0 (244)
    let vop3 =
        |op: u32, s0: u32, s1: u32, s2: u32| [0xD400_0000 | op << 16, s0 | s1 << 9 | s2 << 18];
    let x = 0x101; // v1
    let programs = [
        ("v_max_f32 x, 1.0", vop3(0x110, x, 242, 0), true),
        ("v_min_f32 x, -1.0", vop3(0x10F, x, 243, 0), true),
        ("v_med3_f32 x, -1.0, 2.0", vop3(0x157, x, 243, 244), true),
        ("v_med3_f32 2.0, x, -1.0", vop3(0x157, 244, x, 243), true),
        ("v_med3_f32 x, 0, 1.0", vop3(0x157, x, 128, 242), false),
    ];
    for (name, body, smaller) in programs {
        let build = |on: Option<bool>| {
            super::TEST_FLOAT_REWRITES.set(on.map(|on| (on, on)));
            let dxil = lower_valu(&body).unwrap().dxil;
            super::TEST_FLOAT_REWRITES.set(None);
            dxil
        };
        let (rewritten, general, unset) = (build(Some(true)), build(Some(false)), build(None));
        assert_eq!(general, unset, "{name}: off unless the switch says so");
        if smaller {
            assert!(rewritten.len() < general.len(), "{name}: not rewritten");
        } else {
            assert_eq!(rewritten, general, "{name}: a zero bound was rewritten");
        }
    }
}
