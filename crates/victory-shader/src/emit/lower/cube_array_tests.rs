//! Tests of `VICTORY_CUBE_ARRAYS` (`cube_array.rs`): hand-built programs that
//! read cubes and cube arrays, lowered with the switch off (as before, byte
//! for byte) and on (each read's coordinates worked out from constants with
//! `Module::eval`), and the sites `cube_arrays` finds.

use std::cell::RefCell;
use std::collections::HashSet;

use super::super::tests::{INSPECT_OFFSETS, S_ENDPGM, lower_with, texture_and_uav_tables};
use super::{TEST_CUBE_ARRAYS, cube_arrays};
use crate::emit::bitcode::Module;
use crate::native::HwStage;
use crate::resource::Site;
use crate::{ir, resource, structure};

const SAMPLE_L: u32 = 0x24;
const SAMPLE_LZ: u32 = 0x27;
const SAMPLE_C_LZ: u32 = 0x2F;
const GATHER4_LZ: u32 = 0x47;
const RESINFO: u32 = 0x0E;
const SAMPLE_D: u32 = 0x22;

/// The fork's prologue: the cube view at s[8:15] (table s0, dword 0), its
/// sampler at s[16:19] (table s1), a raw UAV at s[20:23] (table s0, dword 16).
const HEAD: [u32; 10] = [
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xBE86_0301, // s_mov_b32 s6, s1
    0xBE87_0380, // s_mov_b32 s7, 0
    0xF40C_0202, // s_load_dwordx8 s[8:15], s[4:5], 0
    0xFA00_0000,
    0xF408_0403, // s_load_dwordx4 s[16:19], s[6:7], 0
    0xFA00_0000,
    0xF408_0502, // s_load_dwordx4 s[20:23], s[4:5], 64
    0xFA00_0040,
];

/// `s_load_dwordx8 s[28:35], s[4:5], at`: a view of the first table again.
fn load_view(at: u32) -> [u32; 2] {
    [0xF40C_0702, 0xFA00_0000 | at]
}

/// `v_mov_b32 v<v>, x`.
fn mov(v: u32, x: f32) -> [u32; 2] {
    [0x7E00_02FF | v << 17, x.to_bits()]
}

/// MIMG `op` of a cube with `dmask`: addresses from v`vaddr`, the result
/// to v`vdata`, the view at s`view`, the sampler at s16.
fn mimg(op: u32, dmask: u32, vdata: u32, vaddr: u32, view: u32) -> [u32; 2] {
    let sampler = if op == RESINFO { 0 } else { 16 / 4 };
    [
        0xF000_0018 | op << 18 | dmask << 8,
        vaddr | vdata << 8 | (view / 4) << 16 | sampler << 21,
    ]
}

/// `buffer_store_dword v<v>, off, s[20:23], 0 offset:at`.
fn store(v: u32, at: u32) -> [u32; 2] {
    [0xE070_0000 | at, 0x8005_0000 | v << 8]
}

/// A cube sample `op` of the view at s`view` at s, t and the face operand
/// `face` (the reference 0.5 before them for `SAMPLE_C_LZ`, the level 0
/// after them for `SAMPLE_L`), its first channel stored at byte `at`.
fn sample(op: u32, view: u32, s: f32, t: f32, face: f32, at: u32) -> Vec<u32> {
    let mut w = Vec::new();
    for (v, x) in [(1, s), (2, t), (3, face)] {
        w.extend(mov(v, x));
    }
    match op {
        SAMPLE_C_LZ => w.extend(mov(0, 0.5)),
        SAMPLE_L => w.extend(mov(4, 0.0)),
        _ => {}
    }
    w.extend(mimg(op, 1, 8, u32::from(op != SAMPLE_C_LZ), view));
    w.extend(store(8, at));
    w
}

/// `image_sample_d` of the view at s8 at s, t and face operand `face`, the
/// gradients of s and t (1/16, 0) along x and (0, 1/16) along y before them,
/// its first channel stored at byte 0.
fn gradients(s: f32, t: f32, face: f32) -> Vec<u32> {
    let mut w = Vec::new();
    for (v, x) in [1.0 / 16.0, 0.0, 0.0, 1.0 / 16.0, s, t, face]
        .into_iter()
        .enumerate()
    {
        w.extend(mov(v as u32, x));
    }
    w.extend(mimg(SAMPLE_D, 1, 8, 0, 8));
    w.extend(store(8, 0));
    w
}

/// `image_get_resinfo` of level 0 of the view at s`view`, the channels of
/// `dmask` stored from byte `at` on.
fn resinfo(dmask: u32, view: u32, at: u32) -> Vec<u32> {
    let mut w = Vec::new();
    w.extend(mov(0, 0.0));
    w.extend(mimg(RESINFO, dmask, 8, 0, view));
    for k in 0..dmask.count_ones() {
        w.extend(store(8 + k, at + 4 * k));
    }
    w
}

/// [`HEAD`], `parts`, `s_endpgm`.
fn program(parts: &[&[u32]]) -> Vec<u32> {
    let mut w = HEAD.to_vec();
    for p in parts {
        w.extend_from_slice(p);
    }
    w.push(S_ENDPGM);
    w
}

/// The image instructions of `words` (their sites and names) and the
/// sites [`cube_arrays`] finds.
fn marks(words: &[u32], stage: HwStage) -> (Vec<(Site, &'static str)>, HashSet<Site>) {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, false, 256).unwrap();
    let st = structure::structure(&p).unwrap();
    let (layout, _) = texture_and_uav_tables();
    let res = resource::track(&p, &layout, stage, Some(&st)).unwrap();
    let images = p
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(b, block)| {
            block
                .insts
                .iter()
                .enumerate()
                .map(move |(i, inst)| ((b, i), inst.name()))
        })
        .filter(|(_, name)| name.starts_with("image_"))
        .collect();
    (images, cube_arrays(&p, &res))
}

/// The fork's six programs (39785ac, `cube_array_encodings_and_linked_resinfo_lower`),
/// each a cube array's face operand made another way, after [`HEAD`] and
/// `v1 = v2 = 1.5`; v4 is stored.
fn fork_programs() -> Vec<Vec<u32>> {
    let cases: [&[u32]; 6] = [
        // A constant face of 8.0 or more (slice 1, face 2 = 10.0).
        &[
            0x7E06_02FF, // v_mov_b32 v3, 10.0
            0x4120_0000,
            0xF09C_0118, // image_sample_lz v4, v[1:3], s[8:15], s[16:19] dmask:1 dim:CUBE
            0x0082_0401,
        ],
        // An SGPR 8.0 multiplier in v_fma_f32, then image_get_resinfo of a
        // second load of the same table slot.
        &[
            0xBE98_03FF, // s_mov_b32 s24, 8.0
            0x4100_0000,
            0x7E06_0282, // v_mov_b32 v3, 2
            0xD54B_0003, // v_fma_f32 v3, v0, s24, v3
            0x04CE_3000,
            0xF09C_0118, // image_sample_lz v4, v[1:3], s[8:15], s[16:19] dmask:1 dim:CUBE
            0x0082_0401,
            0xF40C_0702, // s_load_dwordx8 s[28:35], s[4:5], 0
            0xFA00_0000,
            0x7E0A_0280, // v_mov_b32 v5, 0
            0xF038_0418, // image_get_resinfo v6, v5, s[28:35] dmask:4 dim:CUBE
            0x0007_0605,
            0x1008_0C04, // v_add_f32 v4, v4, v6
        ],
        // v_fmamk_f32 by 8.0, then image_sample_l with the level in v4.
        &[
            0x7E06_02F2, // v_mov_b32 v3, 1.0
            0x5806_0700, // v_fmamk_f32 v3, v0, 8.0, v3
            0x4100_0000,
            0x7E08_0280, // v_mov_b32 v4, 0
            0xF090_0118, // image_sample_l v4, v[1:4], s[8:15], s[16:19] dmask:1 dim:CUBE
            0x0082_0401,
        ],
        // v_fmac_f32 by 8.0, the reference before the coordinates
        // (image_sample_c_lz).
        &[
            0x7E08_02F2, // v_mov_b32 v4, 1.0
            0x5608_00FF, // v_fmac_f32 v4, 8.0, v0
            0x4100_0000,
            0x7E06_02FF, // v_mov_b32 v3, 1.5 (ref = v1, s = v2, t = v3, face = v4)
            0x3FC0_0000,
            0xF0BC_0118, // image_sample_c_lz v4, v[1:4], s[8:15], s[16:19] dmask:1 dim:CUBE
            0x0082_0401,
        ],
        // v_mul_f32 with omod ×2 (4.0 × 2 = 8.0), then v_add_f32.
        &[
            0xD508_0003, // v_mul_f32 v3, v0, 4.0 mul:2
            0x0801_EC00,
            0x0606_06F4, // v_add_f32 v3, 2.0, v3
            0xF09C_0118, // image_sample_lz v4, v[1:3], s[8:15], s[16:19] dmask:1 dim:CUBE
            0x0082_0401,
        ],
        // a16: v_cvt_pkrtz_f16_f32, then v_cvt_f16_f32 of 8.0 × slice + face.
        &[
            0x5E02_0501, // v_cvt_pkrtz_f16_f32 v1, v1, v2
            0x7E06_02F4, // v_mov_b32 v3, 2.0
            0x5606_00FF, // v_fmac_f32 v3, 8.0, v0
            0x4100_0000,
            0x7E04_1503, // v_cvt_f16_f32 v2, v3
            0xF09C_0118, // image_sample_lz v4, v[1:2], s[8:15], s[16:19] dmask:1 dim:CUBE a16
            0x4082_0401,
        ],
    ];
    let st = [mov(1, 1.5), mov(2, 1.5)].concat();
    cases
        .iter()
        .map(|body| program(&[&st, body, &store(4, 0)]))
        .collect()
}

/// The fork's pixel program: `image_sample_b` (the bias before the
/// coordinates) of face operand `v_madak_f32` 8.0 × 1.0 + 2.0 (slice 1,
/// face 2) at s = t = 1.5, its result exported.
const FORK_PIXEL: [u32; 23] = [
    0xBE84_0300, // s_mov_b32 s4, s0
    0xBE85_0380, // s_mov_b32 s5, 0
    0xBE86_0301, // s_mov_b32 s6, s1
    0xBE87_0380, // s_mov_b32 s7, 0
    0xF40C_0202, // s_load_dwordx8 s[8:15], s[4:5], 0
    0xFA00_0000,
    0xF408_0403, // s_load_dwordx4 s[16:19], s[6:7], 0
    0xFA00_0000,
    0xBE98_03FF, // s_mov_b32 s24, 8.0
    0x4100_0000,
    0x7E00_02F2, // v_mov_b32 v0, 1.0 (slice)
    0x7E02_0280, // v_mov_b32 v1, 0 (bias)
    0x7E04_02FF, // v_mov_b32 v2, 1.5 (s)
    0x3FC0_0000,
    0x7E06_02FF, // v_mov_b32 v3, 1.5 (t)
    0x3FC0_0000,
    0x4208_0018, // v_madak_f32 v4, s24, v0, 2.0
    0x4000_0000,
    0xF094_0118, // image_sample_b v4, v[1:4], s[8:15], s[16:19] dmask:1 dim:CUBE
    0x0082_0401,
    0xF800_1801, // exp mrt0 v4, off, off, off done vm
    0x0000_0004,
    S_ENDPGM,
];

/// What a lowering does, from constants (see [`inspect`]).
#[derive(Debug, Default, Clone, PartialEq)]
struct Seen {
    /// The DXIL resource kinds of its texture handles, in the order made.
    kinds: Vec<i64>,
    /// The coordinates of its texture reads.
    reads: Vec<[At; 4]>,
    /// What it stores at which byte (`None`: a texel read).
    stores: Vec<(u32, Option<u32>)>,
}

/// A coordinate of a texture read.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    /// `undef`: a cube's slice.
    Undef,
    /// A constant's bits.
    Bits(u32),
    /// Computed from what the program reads (its thread id, say).
    Computed,
}

thread_local! {
    static SEEN: RefCell<Seen> = RefCell::new(Seen::default());
}

/// The host's answers to calls of constants: the sizes of a cube array of
/// 3 cubes of 16 × 16 texels with 5 levels, and the float `mad`.
fn host(name: &str, args: &[Option<u32>], field: Option<u32>) -> Option<u32> {
    let f = |k: usize| args.get(k).copied().flatten().map(f32::from_bits);
    match name {
        "dx.op.getDimensions" => Some([16, 16, 3, 5][field? as usize]),
        "dx.op.tertiary.f32" if matches!(args[0], Some(46 | 47)) => {
            Some((f(1)? * f(2)? + f(3)?).to_bits())
        }
        _ => None,
    }
}

/// [`INSPECT_OFFSETS`]: what the module does, into [`SEEN`].
fn inspect(m: &Module) {
    let mut seen = Seen::default();
    for args in m.call_args("dx.op.annotateHandle") {
        if let Some(&[props, _]) = m.const_fields(args[2]).as_deref()
            && (1..=9).contains(&(props & 0xFF))
            && props & 0x1000 == 0
        {
            seen.kinds.push(props & 0xFF);
        }
    }
    let reads = [
        "dx.op.sampleLevel.f32",
        "dx.op.sampleBias.f32",
        "dx.op.sampleCmpLevelZero.f32",
        "dx.op.textureGather.f32",
    ];
    for name in reads {
        for args in m.call_args(name) {
            seen.reads
                .push(std::array::from_fn(|k| match m.eval(args[3 + k], &host) {
                    Some(bits) => At::Bits(bits),
                    None if m.is_undef(args[3 + k]) => At::Undef,
                    None => At::Computed,
                }));
        }
    }
    for args in m.call_args("dx.op.rawBufferStore.i32") {
        seen.stores.push((
            m.eval(args[2], &host).expect("a constant place"),
            m.eval(args[4], &host),
        ));
    }
    SEEN.set(seen);
}

/// `words` (a compute program on [`texture_and_uav_tables`]) lowered with
/// the switch `on`: its DXIL and what it does.
fn lowered(words: &[u32], on: bool) -> (Vec<u8>, Seen) {
    TEST_CUBE_ARRAYS.set(Some(on));
    INSPECT_OFFSETS.set(Some(inspect));
    let (layout, used) = texture_and_uav_tables();
    let l = lower_with(words, layout, used).unwrap();
    TEST_CUBE_ARRAYS.set(None);
    assert!(INSPECT_OFFSETS.get().is_none());
    (l.dxil, SEEN.take())
}

/// [`FORK_PIXEL`] lowered as a pixel program with the switch `on`: its DXIL
/// and what it does.
fn lowered_pixel(on: bool) -> (Vec<u8>, Seen) {
    use super::super::{Parts, SigElement, lower};
    use crate::io;
    use crate::native::{NativeProgram, StageIo};
    let (layout, used) = texture_and_uav_tables();
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 16,
        layout,
        used,
        io: StageIo::Ps {
            inputs: vec![],
            input_addr: 0,
            db_shader_control: 0,
            patches: vec![],
        },
        code: FORK_PIXEL.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, false, 16).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, HwStage::Ps, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let target = SigElement {
        name: "SV_Target".into(),
        index: 0,
        kind: 16,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    };
    TEST_CUBE_ARRAYS.set(Some(on));
    INSPECT_OFFSETS.set(Some(inspect));
    let parts = Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![target],
        prims: vec![],
        mesh_stride: 0,
    };
    let l = lower(&parts).unwrap();
    TEST_CUBE_ARRAYS.set(None);
    assert!(INSPECT_OFFSETS.get().is_none());
    (l.dxil, SEEN.take())
}

/// FNV-1a: a translation's fingerprint.
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// The direction face `face` of a cube shows at s, t: the console's s and
/// t are `v_cubesc` and `v_cubetc` over `|v_cubema|`, plus 1.5 (the RDNA 2
/// ISA's table, by hand). Past face 5: +x, what the old decoding read.
fn direction(s: f32, t: f32, face: u32) -> [f32; 3] {
    let (u, v) = (s * 2.0 - 3.0, t * 2.0 - 3.0);
    match face {
        1 => [-1.0, -v, u],
        2 => [u, 1.0, v],
        3 => [u, -1.0, -v],
        4 => [u, -v, 1.0],
        5 => [-u, -v, -1.0],
        _ => [1.0, -v, -u],
    }
}

/// A read's coordinates: the direction and the slice (`None`: a cube's,
/// undefined).
fn read(dir: [f32; 3], slice: Option<u32>) -> [At; 4] {
    [
        At::Bits(dir[0].to_bits()),
        At::Bits(dir[1].to_bits()),
        At::Bits(dir[2].to_bits()),
        slice.map_or(At::Undef, |n| At::Bits((n as f32).to_bits())),
    ]
}

/// A tiny xorshift, seeded: the same programs every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 32) % u64::from(n)) as u32
    }
}

/// A random program's cube read, and what it should decode to.
struct Case {
    words: Vec<u32>,
    s: f32,
    t: f32,
    face: u32,
    /// A cube array's slice (`None`: a cube).
    slice: Option<u32>,
    /// The channels of an `image_get_resinfo` of the same view, if any.
    sizes: Option<u32>,
}

impl Case {
    fn operand(&self) -> u32 {
        8 * self.slice.unwrap_or(0) + self.face
    }

    /// Whether the read is a cube array's as the program shows it: a face
    /// operand of 8 or more, or the face count of its view read. (A
    /// cube array's slice 0 alone is indistinguishable from a cube.)
    fn shows_array(&self) -> bool {
        self.operand() >= 8 || self.sizes.is_some_and(|m| m & 4 != 0)
    }

    /// What its lowering should do with the switch `on`.
    fn seen(&self, on: bool) -> Seen {
        let array = on && self.shows_array();
        let reading = if array {
            read(
                direction(self.s, self.t, self.face),
                Some(self.slice.unwrap_or(0)),
            )
        } else {
            read(direction(self.s, self.t, self.operand()), None)
        };
        let mut stores = vec![(0, None)];
        if let Some(m) = self.sizes {
            let faces = if array { 18 } else { 1 };
            let channels = (0..4).filter(|ch| m >> ch & 1 != 0);
            stores.extend(
                channels
                    .enumerate()
                    .map(|(k, ch)| (4 + 4 * k as u32, Some([16, 16, faces, 5][ch]))),
            );
        }
        Seen {
            // (one handle of the view for the read and its sizes)
            kinds: vec![if array { 9 } else { 5 }],
            reads: vec![reading],
            stores,
        }
    }
}

/// `n` random programs: one cube read (a level-zero, level, compare or
/// gather read) of a cube or of a cube array at any slice, at a random
/// face and place, and half of them the sizes of the same view.
fn random_cases(n: usize) -> Vec<Case> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    (0..n)
        .map(|_| {
            let op = [SAMPLE_LZ, SAMPLE_L, SAMPLE_C_LZ, GATHER4_LZ][rng.below(4) as usize];
            let face = rng.below(6);
            let slice = (rng.below(2) == 0).then(|| rng.below(32));
            let s = 1.0 + rng.below(9) as f32 / 8.0;
            let t = 1.0 + rng.below(9) as f32 / 8.0;
            let sizes = (rng.below(2) == 0).then(|| 1 + rng.below(15));
            let mut case = Case {
                words: Vec::new(),
                s,
                t,
                face,
                slice,
                sizes,
            };
            let read = sample(op, 8, s, t, case.operand() as f32, 0);
            let sizes = sizes.map(|m| resinfo(m, 8, 4)).unwrap_or_default();
            case.words = program(&[&read, &sizes]);
            case
        })
        .collect()
}

/// Hand-built programs of each kind, by name.
fn fixed() -> Vec<(&'static str, Vec<u32>)> {
    let (s, t) = (1.25, 1.75);
    let mut all = vec![
        ("a cube", program(&[&sample(SAMPLE_LZ, 8, s, t, 2.0, 0)])),
        (
            "a cube array",
            program(&[&sample(SAMPLE_LZ, 8, s, t, 28.0, 0)]),
        ),
        ("a cube's sizes", program(&[&resinfo(0xB, 8, 4)])),
        ("a cube array's sizes", program(&[&resinfo(0xF, 8, 4)])),
        (
            "a cube beside the face count of its view",
            program(&[
                &sample(SAMPLE_LZ, 8, s, t, 2.0, 0),
                &load_view(0),
                &resinfo(4, 28, 4),
            ]),
        ),
        (
            "a cube beside an array read of its view",
            program(&[
                &sample(SAMPLE_LZ, 8, s, t, 1.0, 0),
                &load_view(0),
                &sample(SAMPLE_LZ, 28, s, t, 13.0, 4),
            ]),
        ),
        (
            "a cube beside an array of another view",
            program(&[
                &load_view(32),
                &sample(SAMPLE_LZ, 28, s, t, 2.0, 0),
                &sample(SAMPLE_LZ, 8, s, t, 13.0, 4),
            ]),
        ),
        ("a cube's gradients", program(&[&gradients(s, t, 3.0)])),
        (
            "a cube array's gradients",
            program(&[&gradients(s, t, 8.0 * 5.0 + 3.0)]),
        ),
    ];
    let fork = ["fork 1", "fork 2", "fork 3", "fork 4", "fork 5", "fork 6"];
    all.extend(fork.into_iter().zip(fork_programs()));
    all
}

/// The translations of [`fixed`], of [`FORK_PIXEL`] and (folded into one) of
/// 300 [`random_cases`] before this change, as main at c01dd6df made them
/// (recorded there with these programs, the lowering unchanged but for this
/// module).
const BEFORE: [(&str, u64); 17] = [
    ("a cube", 3560080123176193207),
    ("a cube array", 6378470438926835573),
    ("a cube's sizes", 4542639518601024266),
    ("a cube array's sizes", 13350895284655542738),
    (
        "a cube beside the face count of its view",
        4788493087656826870,
    ),
    (
        "a cube beside an array read of its view",
        9993789090062447442,
    ),
    (
        "a cube beside an array of another view",
        2877544091127476419,
    ),
    ("a cube's gradients", 4512700705386432652),
    ("a cube array's gradients", 11702528133214807793),
    ("fork 1", 229102354393474146),
    ("fork 2", 11491140109113693232),
    ("fork 3", 15005313927713545762),
    ("fork 4", 10925247417495190980),
    ("fork 5", 16486192494061923989),
    ("fork 6", 13630312907158262405),
    ("fork pixel", 4160936995594821727),
    ("300 random", 6924923716501296071),
];

/// `VICTORY_CUBE_ARRAYS=0` translates exactly as before: the same DXIL,
/// byte for byte, as main gave before the change for a cube, a cube
/// array, the sizes of both, a cube sharing its view with an array read,
/// explicit gradients, the fork's programs (one a pixel program), and 300
/// random cube and cube-array reads. (The changed function, `Lower::image`,
/// is too large to keep a copy of in the tests: its translations before the
/// change stand for it.)
#[test]
fn undo_translates_exactly_as_before() {
    let mut got: Vec<(&str, u64)> = fixed()
        .iter()
        .map(|(name, words)| (*name, digest(&lowered(words, false).0)))
        .collect();
    got.push(("fork pixel", digest(&lowered_pixel(false).0)));
    let random = random_cases(300).iter().fold(0u64, |h, case| {
        h.rotate_left(5) ^ digest(&lowered(&case.words, false).0)
    });
    got.push(("300 random", random));
    assert_eq!(got, BEFORE);
}

/// The translation does not depend on the order hash maps hand things
/// out in: [`BEFORE`] can stand for main's.
#[test]
fn translations_repeat() {
    for (name, words) in fixed() {
        for on in [false, true] {
            assert_eq!(lowered(&words, on).0, lowered(&words, on).0, "{name}");
        }
    }
}

/// The fix changes exactly the cube arrays' reads. In 300 random
/// programs (level-zero, level, compare and gather reads, half with the
/// sizes of the same view) and with explicit gradients, a read of face
/// operand `8 × slice + face`
/// declares a `TextureCubeArray` and reads face `face` (the direction
/// worked out by hand) of slice `slice`, and the sizes give 6 × the cubes
/// as the face count; before (and with the switch off) it read face
/// `operand` of a cube, +x past face 5, and the face count was 1. A cube's
/// read is translated byte for byte as before.
#[test]
fn cube_array_reads_decode_slice_and_face() {
    let (mut arrays, mut cubes) = (0, 0);
    for (n, case) in random_cases(300).iter().enumerate() {
        let (on, seen_on) = lowered(&case.words, true);
        let (off, seen_off) = lowered(&case.words, false);
        assert_eq!(seen_on, case.seen(true), "case {n}, on");
        assert_eq!(seen_off, case.seen(false), "case {n}, off");
        if case.shows_array() {
            arrays += 1;
            assert_ne!(on, off, "case {n}");
        } else {
            cubes += 1;
            assert_eq!(on, off, "case {n}");
        }
    }
    assert!(arrays > 100 && cubes > 50, "{arrays} arrays, {cubes} cubes");
    // The old decoding is wrong for a cube array: face 4 of slice 3 read
    // as face 28, +x.
    let (s, t) = (1.25, 1.75);
    let array = program(&[&sample(SAMPLE_LZ, 8, s, t, 28.0, 0)]);
    assert_eq!(
        lowered(&array, true).1.reads,
        [read(direction(s, t, 4), Some(3))]
    );
    assert_eq!(
        lowered(&array, false).1.reads,
        [read([1.0, -0.5, 0.5], None)]
    );
    // Explicit gradients (read at the level they select): face 3 of slice 5;
    // a cube's face 3 as before.
    let all = fixed();
    let (on, seen) = lowered(&all[8].1, true);
    assert_eq!(seen.kinds, [9]);
    assert_eq!(seen.reads, [read(direction(s, t, 3), Some(5))]);
    let (off, seen) = lowered(&all[8].1, false);
    assert_eq!(seen.reads, [read(direction(s, t, 43), None)]);
    assert_ne!(on, off);
    let (on, seen) = lowered(&all[7].1, true);
    assert_eq!(seen.kinds, [5]);
    assert_eq!(seen.reads, [read(direction(s, t, 3), None)]);
    assert_eq!(on, lowered(&all[7].1, false).0);
}

/// Negative control: a cube (a face operand under 8, no face count read
/// of its view) keeps its decoding, byte for byte, beside a cube array
/// of another view too.
#[test]
fn a_cube_decodes_as_before() {
    let (s, t) = (1.25, 1.75);
    for face in 0..6 {
        for op in [SAMPLE_LZ, SAMPLE_L, SAMPLE_C_LZ, GATHER4_LZ] {
            let cube = program(&[&sample(op, 8, s, t, face as f32, 0), &resinfo(0xB, 8, 4)]);
            let (on, seen) = lowered(&cube, true);
            assert_eq!(on, lowered(&cube, false).0);
            assert_eq!(seen.kinds, [5]);
            assert_eq!(seen.reads, [read(direction(s, t, face), None)]);
        }
    }
    let (_, beside) = lowered(&fixed()[6].1, true);
    assert_eq!(beside.kinds, [5, 9]);
    assert_eq!(
        beside.reads,
        [
            read(direction(s, t, 2), None),
            read(direction(s, t, 5), Some(1))
        ]
    );
}

/// A cube read sharing its view with a cube array's read or face count
/// is a cube array's too: its operand is face `operand` of slice 0.
#[test]
fn a_cube_sharing_a_view_with_a_cube_array_is_one() {
    let (s, t) = (1.25, 1.75);
    let all = fixed();
    // ... with the face count of its view
    let (_, on) = lowered(&all[4].1, true);
    assert_eq!(on.kinds, [9, 9]);
    assert_eq!(on.reads, [read(direction(s, t, 2), Some(0))]);
    assert_eq!(on.stores, [(0, None), (4, Some(18))]);
    let (_, off) = lowered(&all[4].1, false);
    assert_eq!(off.kinds, [5, 5]);
    assert_eq!(off.reads, [read(direction(s, t, 2), None)]);
    assert_eq!(off.stores, [(0, None), (4, Some(1))]);
    // ... with a cube array's read of it
    let (_, on) = lowered(&all[5].1, true);
    assert_eq!(on.kinds, [9, 9]);
    assert_eq!(
        on.reads,
        [
            read(direction(s, t, 1), Some(0)),
            read(direction(s, t, 5), Some(1))
        ]
    );
    let (_, off) = lowered(&all[5].1, false);
    assert_eq!(off.kinds, [5, 5]);
    assert_eq!(
        off.reads,
        [
            read(direction(s, t, 1), None),
            read(direction(s, t, 0), None)
        ]
    );
}

/// The fork's programs lower as cube arrays: the six compute ones (one
/// of them in 16-bit coordinates) and the pixel one, whose operand is
/// 8 × 1 + 2 (slice 1, face 2 at the face's centre: +y).
#[test]
fn the_forks_programs_lower_as_cube_arrays() {
    for (n, words) in fork_programs().iter().enumerate() {
        let (_, on) = lowered(words, true);
        assert!(
            !on.kinds.is_empty() && on.kinds.iter().all(|&k| k == 9),
            "fork {}: {:?}",
            n + 1,
            on.kinds
        );
        assert!(on.reads.iter().all(|r| r[3] != At::Undef), "fork {}", n + 1);
    }
    let (_, on) = lowered_pixel(true);
    assert_eq!(on.kinds, [9]);
    assert_eq!(on.reads, [read([0.0, 1.0, 0.0], Some(1))]);
    let (_, off) = lowered_pixel(false);
    assert_eq!(off.kinds, [5]);
    assert_eq!(off.reads, [read([1.0, -0.0, -0.0], None)]);
}

/// The image sites of `words` that [`cube_arrays`] finds, by name.
fn found(words: &[u32], stage: HwStage) -> Vec<&'static str> {
    let (images, marked) = marks(words, stage);
    assert!(marked.iter().all(|s| images.iter().any(|(i, _)| i == s)));
    images
        .into_iter()
        .filter(|(s, _)| marked.contains(s))
        .map(|(_, name)| name)
        .collect()
}

/// Which sites [`cube_arrays`] finds: every cube site of the fork's
/// programs (their face operands made six ways, the sizes of a second
/// load of the view, the pixel program's `v_madak_f32`); the face count
/// read through a join; a face operand chosen between a cube array's and
/// a cube's; not a cube's face, a product by 4, the sizes without the
/// face count or a face count no one reads, or another view's cube.
#[test]
fn which_sites_are_cube_arrays() {
    let (s, t) = (1.25, 1.75);
    let forks = fork_programs();
    assert_eq!(found(&forks[0], HwStage::Cs), ["image_sample_lz"]);
    assert_eq!(
        found(&forks[1], HwStage::Cs),
        ["image_sample_lz", "image_get_resinfo"]
    );
    assert_eq!(found(&forks[2], HwStage::Cs), ["image_sample_l"]);
    assert_eq!(found(&forks[3], HwStage::Cs), ["image_sample_c_lz"]);
    assert_eq!(found(&forks[4], HwStage::Cs), ["image_sample_lz"]);
    assert_eq!(found(&forks[5], HwStage::Cs), ["image_sample_lz"]);
    assert_eq!(found(&FORK_PIXEL, HwStage::Ps), ["image_sample_b"]);
    // a face operand of 8 or more; a cube's face
    assert_eq!(
        found(
            &program(&[&sample(GATHER4_LZ, 8, s, t, 8.0, 0)]),
            HwStage::Cs
        ),
        ["image_gather4_lz"]
    );
    assert!(
        found(
            &program(&[&sample(SAMPLE_LZ, 8, s, t, 5.0, 0)]),
            HwStage::Cs
        )
        .is_empty()
    );
    // v_mul_f32 v3, v0, 4.0 (no output modifier); v_add_f32 v3, 2.0, v3
    let by4 = [0xD508_0003, 0x0001_EC00, 0x0606_06F4];
    assert!(
        found(
            &program(&[
                &mov(1, s),
                &mov(2, t),
                &by4,
                &mimg(SAMPLE_LZ, 1, 8, 1, 8),
                &store(8, 0)
            ]),
            HwStage::Cs
        )
        .is_empty()
    );
    // the sizes: the face count read, not read, or left unused
    assert_eq!(
        found(&program(&[&resinfo(4, 8, 0)]), HwStage::Cs),
        ["image_get_resinfo"]
    );
    assert!(found(&program(&[&resinfo(0xB, 8, 0)]), HwStage::Cs).is_empty());
    let unused = program(&[&mov(0, 0.0), &mimg(RESINFO, 0xF, 8, 0, 8), &store(8, 0)]);
    assert!(found(&unused, HwStage::Cs).is_empty());
    // the shared view, and another view
    let all = fixed();
    assert_eq!(
        found(&all[4].1, HwStage::Cs),
        ["image_sample_lz", "image_get_resinfo"]
    );
    assert_eq!(
        found(&all[5].1, HwStage::Cs),
        ["image_sample_lz", "image_sample_lz"]
    );
    assert_eq!(found(&all[6].1, HwStage::Cs), ["image_sample_lz"]);
    assert_eq!(marks(&all[6].1, HwStage::Cs).0.len(), 2);
    // The face count reaches its store through a join (v9 is 1.0 where
    // the branch skips the sizes): the fork followed joins of joins only.
    let joined = program(&[
        &mov(0, 0.0),
        &mov(9, 1.0),
        &[0xBF06_8000], // s_cmp_eq_u32 s0, 0
        &[0xBF85_0002], // s_cbranch_scc1 2
        &mimg(RESINFO, 4, 9, 0, 8),
        &store(9, 0),
    ]);
    assert_eq!(found(&joined, HwStage::Cs), ["image_get_resinfo"]);
    // v_cndmask_b32 v3, v5, v6, vcc of 2.0 and 10.0
    let chosen = program(&[
        &mov(1, s),
        &mov(2, t),
        &mov(5, 2.0),
        &mov(6, 10.0),
        &[0xBEEA_0300], // s_mov_b32 vcc_lo, s0
        &[0x0206_0D05], // v_cndmask_b32 v3, v5, v6, vcc
        &mimg(SAMPLE_LZ, 1, 8, 1, 8),
        &store(8, 0),
    ]);
    assert_eq!(found(&chosen, HwStage::Cs), ["image_sample_lz"]);
}

/// The switch is on unless `VICTORY_CUBE_ARRAYS=0`.
#[test]
fn the_switch_is_on_by_default() {
    if std::env::var_os("VICTORY_CUBE_ARRAYS").is_none() {
        assert!(super::cube_arrays_on());
    }
}
