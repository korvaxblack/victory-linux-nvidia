//! Tests that lower a small program and look at the DXIL calls it makes
//! (`tests::INSPECT_OFFSETS`), in a file of their own: `lower.rs` is near the
//! asset policy's size limit for one file (`xtask`).

use super::Lowered;
use super::tests::{INSPECT_OFFSETS, S_ENDPGM, lower_valu, lower_with, root};
use crate::emit::bitcode::Module;
use crate::native::{ResourceType, RootType, UsedResource};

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
