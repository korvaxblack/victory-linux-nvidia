//! The paired form (`lower/paired.rs`, [`super::paired`]) of console wave64 compute programs on
//! a host of 32-lane waves, through [`emit`] as the shader cache calls it, with the program
//! named as `VICTORY_PAIRED_FOR` names it (the test's own list, `lower::TEST_PAIRED_FOR`):
//! which programs it takes, at what wave size and with how many group barriers, which it
//! refuses with the other forms going on, and that every program it is not asked for comes
//! out byte for byte as before. No card: the fixtures run on one in `paired_tests` (Windows),
//! where the expected values are what the console computes.
//!
//! Most fixtures are from ProjectLeonida/mandy `paired_tests.rs` (`8d300d783`, GPL-3.0; after
//! TaynanGT/Vice-Tay 5e588e8 `wave64_after_loop.rs`, the loop after darkworldhm 08fdf0b, the
//! encoders after fxceless/victory-fork #993).

use super::*;
use crate::native::{ComputeIo, ResourceType, RootParam, StageIo, UsedResource};

/// The program the tests translate (16 hex digits, as run logs name a shader).
pub(super) const PROGRAM: &str = "0123456789abcdef";
/// `VICTORY_PAIRED_FOR` naming [`PROGRAM`] (by the first 8 digits, as a log line is copied).
pub(super) const NAMED: Option<&[&str]> = Some(&["01234567"]);
/// `VICTORY_PAIRED_FOR` naming another program only.
const OTHER: Option<&[&str]> = Some(&["fedcba9876543210"]);

const S_ENDPGM: u32 = 0xBF81_0000;
pub(super) const EXEC: u32 = 126;
pub(super) const LIT: u32 = 255;

pub(super) const fn v(n: u32) -> u32 {
    256 + n
}

pub(super) const fn k(n: u32) -> u32 {
    128 + n
}

pub(super) const fn sop1(op: u32, sdst: u32, src0: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | op << 8 | src0
}

pub(super) const fn sop2(op: u32, sdst: u32, src0: u32, src1: u32) -> u32 {
    0x8000_0000 | op << 23 | sdst << 16 | src1 << 8 | src0
}

/// A branch by `imm` dwords from the next instruction.
pub(super) const fn sopp(op: u32, imm: i16) -> u32 {
    0xBF80_0000 | op << 16 | imm as u16 as u32
}

pub(super) const fn vop1(op: u32, vdst: u32, src0: u32) -> u32 {
    0x7E00_0000 | vdst << 17 | op << 9 | src0
}

pub(super) const fn vop2(op: u32, vdst: u32, src0: u32, vsrc1: u32) -> u32 {
    op << 25 | vdst << 17 | vsrc1 << 9 | src0
}

pub(super) const fn vopc(op: u32, src0: u32, vsrc1: u32) -> u32 {
    0x7C00_0000 | op << 17 | vsrc1 << 9 | src0
}

pub(super) const fn vop3(op: u32, dst: u32, src0: u32, src1: u32) -> [u32; 2] {
    [0xD400_0000 | op << 16 | dst, src0 | src1 << 9]
}

/// DS `op` with its destination, address and two data VGPRs, and `offset0` / `offset1`.
pub(super) const fn ds(
    op: u32,
    vdst: u32,
    addr: u32,
    data0: u32,
    data1: u32,
    offset0: u32,
    offset1: u32,
) -> [u32; 2] {
    [
        0x36 << 26 | op << 18 | offset1 << 8 | offset0,
        vdst << 24 | data1 << 16 | data0 << 8 | addr,
    ]
}

/// `buffer_store_dword v<data>, v<addr>, s[8:11], 0 offen offset:<offset>`
pub(super) const fn store(data: u32, addr: u32, offset: u32) -> [u32; 2] {
    [0xE070_1000 | offset, 0x8002_0000 | data << 8 | addr]
}

/// `v<regs>` stored as each thread's four dwords of the UAV, from the thread's index (v0) times 16.
pub(super) fn stores(regs: [u32; 4]) -> Vec<u32> {
    let mut w = vec![vop2(0x1A, 15, k(4), 0)]; // v_lshlrev_b32 v15, 4, v0
    for (n, r) in regs.into_iter().enumerate() {
        w.extend(store(r, 15, 4 * n as u32));
    }
    w
}

/// A console wave64 compute program of `threads` threads in one dimension (the thread index in
/// v0), with 4 root constants in s0..s3 and a raw UAV's descriptor in s[8:11], then `body`; with
/// 512 bytes of LDS when `lds`. (The same as `wave64_tests::native_of`, which is Windows' only.)
pub(super) fn program(body: &[u32], threads: u32, lds: bool) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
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
            rsrc2: 5 << 1 | u32::from(lds) << 15, // 5 user SGPRs: s0..s4
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// What [`super::paired`] did: the wave size and group barriers of what it made, or why it
/// refused (none: it was not asked).
pub(super) type Did = Option<Result<(Option<u32>, u32), &'static str>>;

/// `native` translated by [`emit`] as [`PROGRAM`] on a host whose waves have at most
/// `host_wave` lanes, with `VICTORY_PAIRED_FOR` as `named` (None: unset), and what
/// [`super::paired`] did.
pub(super) fn emitted_on(
    native: &NativeProgram,
    named: Option<&'static [&'static str]>,
    host_wave: u32,
) -> (Result<HostShader, ShaderError>, Did) {
    let p = crate::spill::build(native).expect("build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let c = Container {
        version: (1, 0),
        parts: vec![],
        digest: [0; 16],
    };
    let host = lower::TEST_HOST_WAVE.replace(Some(host_wave));
    let list = lower::TEST_PAIRED_FOR.replace(named);
    super::TEST_PAIRED.set(None);
    let shader = lower::with_program(PROGRAM, || emit(&c, native, &p, &st, &io, &res));
    let did = super::TEST_PAIRED.take();
    lower::TEST_PAIRED_FOR.set(list);
    lower::TEST_HOST_WAVE.set(host);
    (shader, did)
}

/// [`emitted_on`] a host of 32-lane waves.
pub(super) fn emitted(native: &NativeProgram, named: Option<&'static [&'static str]>) -> (Result<HostShader, ShaderError>, Did) {
    emitted_on(native, named, 32)
}

/// `native` named: the paired form takes it with waves of 32 and `barriers` group barriers, and
/// it is another program than the one made without the name. Its translation.
pub(super) fn takes(native: &NativeProgram, barriers: u32) -> HostShader {
    let (shader, did) = emitted(native, NAMED);
    assert_eq!(did, Some(Ok((Some(32), barriers))), "the paired form, waves of 32, {barriers} group barriers");
    let shader = shader.expect("the paired form's translation is the one given");
    let (plain, did) = emitted(native, None);
    assert_eq!(did, None, "the paired form is not asked for a program no one names");
    if let Ok(plain) = plain {
        assert_ne!(plain.dxil, shader.dxil, "the paired form is another program");
    }
    shader
}

/// One console wave of 64 threads. Lane t goes round a loop `(t & s0) + 1` times, adding
/// `t & s1` to its sum each round; the loop is the compiler's usual one for lanes that leave
/// apart (a mask of the lanes still going round, the wave's branch back while some lane is
/// left). After it, over the lanes whose `t & s1` is not 0: their count (`s_bcnt1_i32_b64`),
/// the first of them (`v_readfirstlane_b32` of the thread index) and each one's number among
/// them (`v_mbcnt_lo/hi`). Every thread stores its sum, its number (0x55 where it has none),
/// the count and the first.
pub(super) fn after_loop_program(threads: u32) -> NativeProgram {
    let mut w = vec![
        vop2(0x1B, 4, 0, 0), // v_and_b32 v4, s0, v0: the lane's last round
        vop2(0x1B, 5, 1, 0), // v_and_b32 v5, s1, v0: what the lane adds a round
        vop1(0x01, 7, k(0)), // v_mov_b32 v7, 0
        vop1(0x01, 8, LIT),  // v_mov_b32 v8, 0x55
        0x55,
        sop1(0x03, 6, k(0)),      // s_mov_b32 s6, 0: the round
        sop1(0x04, 2, EXEC),      // s_mov_b64 s[2:3], exec
        sop1(0x04, 12, EXEC),     // s_mov_b64 s[12:13], exec: the lanes still going round
        sop1(0x04, 14, EXEC),     // s_mov_b64 s[14:15], exec
        sop2(0x0F, EXEC, 14, 12), // loop: s_and_b64 exec, s[14:15], s[12:13]
        vop2(0x25, 7, v(5), 7),   // v_add_nc_u32 v7, v5, v7
        sop1(0x04, EXEC, 14),     // s_mov_b64 exec, s[14:15]
        sop2(0x02, 6, 6, k(1)),   // s_add_i32 s6, s6, 1
    ];
    w.extend(vop3(0xC4, 14, 6, v(4))); // v_cmp_gt_u32 s[14:15], s6, v4: the lanes that are done
    w.extend([
        sop1(0x24, 14, 14),       // s_and_saveexec_b64 s[14:15], s[14:15]
        sop2(0x15, 12, 12, EXEC), // s_andn2_b64 s[12:13], s[12:13], exec
        sopp(0x05, -9),           // s_cbranch_scc1 loop
        sop1(0x04, EXEC, 2),      // s_mov_b64 exec, s[2:3]
        vopc(0xD5, k(0), 5),      // v_cmpx_ne_u32 exec, 0, v5
        sop1(0x10, 7, EXEC),      // s_bcnt1_i32_b64 s7, exec
        vop1(0x02, 16, v(0)),     // v_readfirstlane_b32 s16, v0
    ]);
    w.extend(vop3(0x365, 8, EXEC, k(0))); // v_mbcnt_lo_u32_b32 v8, exec_lo, 0
    w.extend(vop3(0x366, 8, EXEC + 1, v(8))); // v_mbcnt_hi_u32_b32 v8, exec_hi, v8
    w.extend([
        sop1(0x04, EXEC, 2), // s_mov_b64 exec, s[2:3]
        vop1(0x01, 9, 7),    // v_mov_b32 v9, s7
        vop1(0x01, 10, 16),  // v_mov_b32 v10, s16
    ]);
    w.extend(stores([7, 8, 9, 10]));
    program(&w, threads, false)
}

/// Every lane writes its thread index + 1 to LDS dword `lane`, then reads the dword of lane `t ^ 32`
/// (the other half of its console wave) with no barrier between (the console's wave is in step),
/// and its rank (`v_mbcnt` of all lanes). In a group of two console waves (128 threads) each
/// wave reads its own half's partner.
pub(super) fn lds_between_halves(threads: u32) -> NativeProgram {
    let mut body = vec![
        vop2(0x1A, 1, k(2), 0), // v_lshlrev_b32 v1, 2, v0: this lane's byte address
        vop2(0x25, 2, k(1), 0), // v_add_nc_u32 v2, 1, v0
        0xD834_0000,
        0x0000_0201,             // ds_write_b32 v1, v2
        vop2(0x1D, 3, k(32), 0), // v_xor_b32 v3, 32, v0: the partner
        vop2(0x1A, 3, k(2), 3),
        0xD8D8_0000,
        0x0400_0003, // ds_read_b32 v4, v3
    ];
    body.extend(vop3(0x365, 5, 193, k(0))); // v_mbcnt_lo_u32_b32 v5, -1, 0
    body.extend(vop3(0x366, 5, 193, v(5))); // v_mbcnt_hi_u32_b32 v5, -1, v5
    body.extend(stores([4, 5, 2, 0]));
    program(&body, threads, true)
}

/// Every lane sets its LDS dword to 0x55; then inside `if (t < s0)`, closed by
/// `s_cbranch_execz`, a group barrier (`s_barrier`), and each lane writes t + 1 to its dword
/// and reads lane `t ^ 32`'s, as in [`lds_between_halves`]: a lane of one half reads what the
/// other half wrote where it went in, and 0x55 where it did not. Each thread stores what it
/// read (17 outside the branch) and t + 1.
pub(super) fn lds_halves_in_execz(threads: u32) -> NativeProgram {
    let mut body = vec![
        vop2(0x1A, 1, k(2), 0), // v_lshlrev_b32 v1, 2, v0: this lane's byte address
        vop1(0x01, 2, LIT),     // v_mov_b32 v2, 0x55
        0x55,
        0xD834_0000,
        0x0000_0201,             // ds_write_b32 v1, v2
        vop1(0x01, 4, k(17)),    // v_mov_b32 v4, 17
        vop2(0x25, 2, k(1), 0),  // v_add_nc_u32 v2, 1, v0
        vop2(0x1D, 3, k(32), 0), // v_xor_b32 v3, 32, v0: the partner
        vop2(0x1A, 3, k(2), 3),  // v_lshlrev_b32 v3, 2, v3
        sop1(0x04, 2, EXEC),     // s_mov_b64 s[2:3], exec
        vopc(0xD4, 0, 0),        // v_cmpx_gt_u32 exec, s0, v0
        sopp(0x08, 5),           // s_cbranch_execz past the branch
        0xBF8A_0000,             // s_barrier
        0xD834_0000,
        0x0000_0201, // ds_write_b32 v1, v2
        0xD8D8_0000,
        0x0400_0003,         // ds_read_b32 v4, v3
        sop1(0x04, EXEC, 2), // s_mov_b64 exec, s[2:3]
    ];
    body.extend(stores([4, 2, 0, 0]));
    program(&body, threads, true)
}

/// `ds_write2_b32` of two dwords a lane, `ds_read2_b32` of the partner's (`t ^ 32`).
pub(super) fn lds_pairs() -> NativeProgram {
    let mut body = vec![
        vop2(0x1A, 1, k(3), 0),  // v_lshlrev_b32 v1, 3, v0
        vop2(0x25, 2, k(1), 0),  // v2 = t + 1
        vop2(0x25, 3, k(64), 0), // v3 = t + 64
        0xD838_0100,
        0x0003_0201,             // ds_write2_b32 v1, v2, v3 offset1:1
        vop2(0x1D, 4, k(32), 0), // v_xor_b32 v4, 32, v0
        vop2(0x1A, 4, k(3), 4),
        0xD8DC_0001,
        0x0700_0004, // ds_read2_b32 v[7:8], v4 offset0:1
    ];
    body.extend(stores([7, 8, 2, 3]));
    program(&body, 64, true)
}

/// A tile's bounds: lane 0 stores a starting maximum (0) and minimum (-1); the lanes whose
/// `t ^ s1` is below s0 go on (the others skip, `s_cbranch_execz`) and `ds_max_u32` and
/// `ds_min_u32` (`add`: `ds_add_u32`) their key `t + 1` in; every lane reads both back.
pub(super) fn masked_atomics(add: bool) -> NativeProgram {
    let mut body = vec![
        vop2(0x1A, 1, k(3), 0), // v_lshlrev_b32 v1, 3, v0
        vop1(0x01, 2, k(0)),    // v_mov_b32 v2, 0
        vop1(0x01, 3, 193),     // v_mov_b32 v3, -1
        0xD838_0100,
        0x0003_0201,            // ds_write2_b32 v1, v2, v3 offset1:1 (lane 0's are the tile's)
        vop1(0x01, 4, k(0)),    // v_mov_b32 v4, 0
        vop2(0x25, 5, k(1), 0), // v5 = t + 1
        vop2(0x1D, 6, 1, 0),    // v_xor_b32 v6, s1, v0
        sop1(0x04, 2, EXEC),    // s_mov_b64 s[2:3], exec
        vopc(0xD4, 0, 6),       // v_cmpx_gt_u32 exec, s0, v6
        sopp(0x08, 4),          // s_cbranch_execz past the atomics
        if add { 0xD800_0004 } else { 0xD81C_0004 },
        0x0000_0504, // ds_add_u32 / ds_min_u32 v4, v5 offset:4
        0xD820_0000,
        0x0000_0504,         // ds_max_u32 v4, v5
        sop1(0x04, EXEC, 2), // s_mov_b64 exec, s[2:3]
        0xD8DC_0100,
        0x0700_0004, // ds_read2_b32 v[7:8], v4 offset1:1
    ];
    body.extend(stores([7, 8, 0, 5]));
    program(&body, 64, true)
}

/// A wave OR of `(t >> 5) + 1` (the lower half's bit 0, the upper half's bit 1: the compiler's
/// DPP tree, [`super::wave::WAVE_OR_V7_TO_S7`]) and `v_readlane_b32` of lane `lane` (an SGPR
/// set from a literal): the console takes its low six bits, so 101 is lane 37.
pub(super) fn lane_read(lane: u32) -> NativeProgram {
    let mut body = vec![vop2(0x16, 7, k(5), 0), vop2(0x25, 7, k(1), 7)]; // v7 = (t >> 5) + 1
    body.extend(super::wave::WAVE_OR_V7_TO_S7);
    body.extend([sop1(0x03, 20, LIT), lane]); // s_mov_b32 s20, lane
    body.extend(vop3(0x360, 16, v(0), 20)); // v_readlane_b32 s16, v0, s20
    body.extend([vop1(0x01, 9, 7), vop1(0x01, 10, 16)]);
    body.extend(stores([9, 10, 0, 0]));
    program(&body, 64, false)
}

/// `v_writelane_b32` of 0xabc into lane `lane` of v2 (0x55 in every lane): the console takes
/// the lane's low six bits, so 101 is lane 37.
pub(super) fn lane_write(lane: u32) -> NativeProgram {
    let mut body = vec![
        vop1(0x01, 2, LIT), // v_mov_b32 v2, 0x55
        0x55,
        sop1(0x03, 16, LIT), // s_mov_b32 s16, 0xabc
        0xABC,
        sop1(0x03, 20, LIT), // s_mov_b32 s20, lane
        lane,
    ];
    body.extend(vop3(0x361, 2, 16, 20)); // v_writelane_b32 v2, s16, s20
    body.extend(stores([2, 0, 0, 0]));
    program(&body, 64, false)
}

/// [`super::wave::WAVE_OR_V7_TO_S7`] with EXEC put back before the last lane read: the OR of
/// the whole wave is lane 0's value of v1, which a `v_readlane_b32` after the whole-wave
/// section takes (`wave::Section::reads`). Every thread stores it.
pub(super) fn lane_read_after_the_section() -> NativeProgram {
    let or = super::wave::WAVE_OR_V7_TO_S7;
    let mut body = vec![vop2(0x16, 7, k(5), 0), vop2(0x25, 7, k(1), 7)]; // v7 = (t >> 5) + 1
    body.extend(&or[..17]); // .. v_or_b32 v1, s7, v1
    body.push(or[19]); // s_mov_b64 exec, s[4:5]
    body.extend(&or[17..19]); // v_readlane_b32 s7, v1, 0
    body.push(vop1(0x01, 9, 7)); // v_mov_b32 v9, s7
    body.extend(stores([9, 0, 0, 0]));
    program(&body, 64, false)
}

/// The console threads of an 8 x 8 group of one console wave: each host thread is two of them,
/// (x, y) of `t` and of `t + 32`. Thread (x, y) stores its rank (`v_mbcnt`) at dword 8y + x.
pub(super) fn thread_ids_8_by_8() -> NativeProgram {
    let mut body = vec![
        vop2(0x1A, 2, k(3), 1), // v_lshlrev_b32 v2, 3, v1
        vop2(0x25, 2, v(2), 0), // v_add_nc_u32 v2, v2, v0: 8y + x
        vop2(0x1A, 2, k(2), 2), // v_lshlrev_b32 v2, 2, v2
    ];
    body.extend(vop3(0x365, 3, 193, k(0))); // v_mbcnt_lo_u32_b32 v3, -1, 0
    body.extend(vop3(0x366, 3, 193, v(3))); // v_mbcnt_hi_u32_b32 v3, -1, v3
    body.extend(store(3, 2, 0));
    let mut native = program(&body, 64, false);
    if let StageIo::Cs(cs) = &mut native.io {
        cs.threads = [8, 8, 1];
        cs.rsrc2 |= 1 << 11; // thread ids x and y
    }
    native
}

/// `ds_add_rtn_u32`: an LDS atomic that returns the old value, each lane's a host atomic of its
/// own (ProjectLeonida/mandy 0bc6e21a1; before it the paired form refused it).
pub(super) fn returning_atomic() -> NativeProgram {
    let mut body = vec![
        vop1(0x01, 1, k(0)),    // v_mov_b32 v1, 0
        vop2(0x25, 2, k(1), 0), // v_add_nc_u32 v2, 1, v0
        0xD880_0000,
        0x0400_0201, // ds_add_rtn_u32 v4, v1, v2
    ];
    body.extend(stores([4, 2, 0, 0]));
    program(&body, 64, true)
}

/// `ds_wrxchg_rtn_b32`, an LDS operation the paired form does not take (an exchange: what each
/// lane gets back depends on the order of the lanes).
pub(super) fn exchange_atomic() -> NativeProgram {
    let mut body = vec![
        vop1(0x01, 1, k(0)),    // v_mov_b32 v1, 0
        vop2(0x25, 2, k(1), 0), // v_add_nc_u32 v2, 1, v0
    ];
    body.extend(ds(0x2D, 4, 1, 2, 0, 0, 0)); // ds_wrxchg_rtn_b32 v4, v1, v2
    body.extend(stores([4, 2, 0, 0]));
    program(&body, 64, true)
}

/// An LDS case of the paired form ([`lds_accesses`]): its name, its program (64 threads), the
/// group barriers it gets, and what console thread t stores.
pub(super) type LdsCase = (&'static str, NativeProgram, u32, fn(u32) -> [u32; 4]);

/// LDS reads and writes the paired form takes since ProjectLeonida/mandy #2662 and 0bc6e21a1,
/// each between the halves of the console wave (lane t reads what lane `t ^ 32` wrote): two and
/// four dwords with one past the program's 512 bytes (dropped, read as 0), the `2st64` pairs of
/// dwords and of two dwords, halves and bytes that the two lanes of a thread write into one dword
/// (and read signed and unsigned), the `_d16` forms that keep the register's other half, and the
/// returning atomics: a subtract and a compare-and-store with the old value back, one past the
/// program's LDS giving 0. From mandy `paired_tests.rs` (#2662).
pub(super) fn lds_accesses() -> Vec<LdsCase> {
    let lds_of = |body: &[u32], bytes: u32, vgprs: u16| {
        let mut native = program(body, 64, false);
        if let StageIo::Cs(cs) = &mut native.io {
            cs.rsrc2 |= (bytes / 512) << 15;
        }
        native.vgprs = vgprs;
        native
    };
    // ds_write_b64, once more 512 bytes on (dropped), ds_read_b64 of the partner's and of that
    let mut b64 = vec![
        vop2(0x1A, 1, k(3), 0), // v1 = 8t
        vop2(0x25, 2, LIT, 0),
        0xA000, // v2 = 0xa000 + t
        vop2(0x25, 3, LIT, 0),
        0xB000, // v3 = 0xb000 + t
    ];
    b64.extend(ds(0x4D, 0, 1, 2, 0, 0, 0)); // ds_write_b64 v1, v[2:3]
    b64.extend(ds(0x4D, 0, 1, 2, 0, 0, 2)); // ds_write_b64 v1, v[2:3] offset:512
    b64.extend([vop2(0x1D, 4, k(32), 0), vop2(0x1A, 4, k(3), 4)]); // v4 = 8 (t ^ 32)
    b64.extend(ds(0x76, 6, 4, 0, 0, 0, 0)); // ds_read_b64 v[6:7], v4
    b64.extend(ds(0x76, 8, 1, 0, 0, 0, 2)); // ds_read_b64 v[8:9], v1 offset:512
    b64.extend(stores([6, 7, 8, 9]));
    // ds_write2st64_b32 at 4t and 256 bytes on, ds_read2st64_b32 of the partner's the other way
    let mut st64 = vec![
        vop2(0x1A, 1, k(2), 0), // v1 = 4t
        vop2(0x25, 2, LIT, 0),
        100, // v2 = 100 + t
        vop2(0x25, 3, LIT, 0),
        200, // v3 = 200 + t
    ];
    st64.extend(ds(0x0F, 0, 1, 2, 3, 0, 1)); // ds_write2st64_b32 v1, v2, v3 offset1:1
    st64.extend([vop2(0x1D, 4, k(32), 0), vop2(0x1A, 4, k(2), 4)]); // v4 = 4 (t ^ 32)
    st64.extend(ds(0x38, 6, 4, 0, 0, 1, 0)); // ds_read2st64_b32 v[6:7], v4 offset0:1
    st64.extend(stores([6, 7, 2, 3]));
    // lane n the low half of dword n, lane n + 32 its high half; the other half read back
    let mut halves = vec![
        vop2(0x1B, 1, k(31), 0), // v1 = t & 31
        vop2(0x1A, 1, k(2), 1),  // v1 = 4 (t & 31)
        vop2(0x16, 2, k(4), 0),  // v2 = t >> 4
        vop2(0x1B, 2, k(2), 2),  // v2 = (t >> 4) & 2
        vop2(0x1C, 3, v(2), 1),  // v3 = v1 | v2
        vop2(0x25, 4, LIT, 0),
        0x8100, // v4 = 0x8100 + t (negative as a signed half)
    ];
    halves.extend(ds(0x1F, 0, 3, 4, 0, 0, 0)); // ds_write_b16 v3, v4
    halves.push(vop2(0x1D, 5, k(2), 3)); // v5 = v3 ^ 2
    halves.extend(ds(0x3C, 6, 5, 0, 0, 0, 0)); // ds_read_u16 v6, v5
    halves.extend(ds(0x3B, 7, 5, 0, 0, 0, 0)); // ds_read_i16 v7, v5
    halves.extend(stores([6, 7, 0, 0]));
    // lanes n, n + 16, n + 32 and n + 48 the four bytes of dword n
    let mut bytes = vec![
        vop2(0x1B, 1, k(15), 0), // v1 = t & 15
        vop2(0x1A, 1, k(2), 1),  // v1 = 4 (t & 15)
        vop2(0x16, 2, k(4), 0),  // v2 = t >> 4
        vop2(0x1C, 3, v(2), 1),  // v3 = v1 | v2
        vop2(0x25, 4, LIT, 0),
        0x80, // v4 = 0x80 + t (negative as a signed byte)
    ];
    bytes.extend(ds(0x1E, 0, 3, 4, 0, 0, 0)); // ds_write_b8 v3, v4
    bytes.push(vop2(0x1D, 5, k(2), 3)); // v5 = v3 ^ 2
    bytes.extend(ds(0x3A, 6, 5, 0, 0, 0, 0)); // ds_read_u8 v6, v5
    bytes.extend(ds(0x39, 7, 5, 0, 0, 0, 0)); // ds_read_i8 v7, v5
    bytes.extend(stores([6, 7, 0, 0]));
    // the data's high half written; the partner's read into the low half, then the high half
    let mut d16 = vec![
        vop2(0x1B, 1, k(31), 0), // v1 = t & 31
        vop2(0x1A, 1, k(2), 1),  // v1 = 4 (t & 31)
        vop2(0x16, 2, k(4), 0),  // v2 = t >> 4
        vop2(0x1B, 2, k(2), 2),  // v2 = (t >> 4) & 2
        vop2(0x1C, 3, v(2), 1),  // v3 = v1 | v2
        vop2(0x25, 4, LIT, 0),
        0xC000,                  // v4 = 0xc000 + t
        vop2(0x1A, 4, k(16), 4), // v4 <<= 16
        vop2(0x1C, 4, LIT, 4),
        0xBEEF, // v4 |= 0xbeef
        vop1(0x01, 6, LIT),
        0xDEAD_1111,
        vop1(0x01, 7, LIT),
        0x2222_FACE,
    ];
    d16.extend(ds(0xA1, 0, 3, 4, 0, 0, 0)); // ds_write_b16_d16_hi v3, v4
    d16.push(vop2(0x1D, 5, k(2), 3)); // v5 = v3 ^ 2
    d16.extend(ds(0xA6, 6, 5, 0, 0, 0, 0)); // ds_read_u16_d16 v6, v5
    d16.extend(ds(0xA7, 7, 5, 0, 0, 0, 0)); // ds_read_u16_d16_hi v7, v5
    d16.extend(stores([6, 7, 0, 0]));
    // ds_write_b128, ds_read_b96 and ds_read_b128 of the partner's; ds_write2st64_b64 and
    // ds_read2st64_b64 in the upper 1 KiB (2 KiB of LDS)
    let mut wide = vec![
        vop2(0x1A, 1, k(4), 0), // v1 = 16t
        vop2(0x25, 4, LIT, 0),
        0x1000,
        vop2(0x25, 5, LIT, 0),
        0x2000,
        vop2(0x25, 6, LIT, 0),
        0x3000,
        vop2(0x25, 7, LIT, 0),
        0x4000, // v[4:7] = 0x1000 + t .. 0x4000 + t
    ];
    wide.extend(ds(0xDF, 0, 1, 4, 0, 0, 0)); // ds_write_b128 v1, v[4:7]
    wide.extend([vop2(0x1D, 2, k(32), 0), vop2(0x1A, 3, k(4), 2)]); // v3 = 16 (t ^ 32)
    wide.extend(ds(0xFE, 8, 3, 0, 0, 0, 0)); // ds_read_b96 v[8:10], v3
    wide.extend(ds(0xFF, 12, 3, 0, 0, 0, 0)); // ds_read_b128 v[12:15], v3
    wide.extend([
        vop2(0x1A, 1, k(3), 0), // v1 = 8t
        vop2(0x25, 1, LIT, 1),
        1024,                   // v1 += 1024
        vop2(0x1A, 3, k(3), 2), // v3 = 8 (t ^ 32)
        vop2(0x25, 3, LIT, 3),
        1024, // v3 += 1024
    ]);
    wide.extend(ds(0x4F, 0, 1, 4, 6, 0, 1)); // ds_write2st64_b64 v1, v[4:5], v[6:7] offset1:1
    wide.extend(ds(0x78, 16, 3, 0, 0, 1, 0)); // ds_read2st64_b64 v[16:19], v3 offset0:1
    wide.extend([
        vop1(0x01, 11, v(15)),     // v11 = v15 (`stores` takes v15)
        vop2(0x25, 16, v(18), 16), // v16 += v18
    ]);
    wide.extend(stores([8, 10, 11, 16]));
    // ds_sub_rtn_u32 of the partner's dword, ds_cmpst_rtn_b32 of its own, one past the LDS
    let mut returning = vec![
        vop2(0x1A, 1, k(2), 0), // v1 = 4t
        vop2(0x25, 2, LIT, 0),
        10_000, // v2 = 10000 + t
    ];
    returning.extend(ds(0x0D, 0, 1, 2, 0, 0, 0)); // ds_write_b32 v1, v2
    returning.extend([
        vop2(0x1D, 3, k(32), 0), // v3 = p = t ^ 32
        vop2(0x1A, 4, k(2), 3),  // v4 = 4p
        vop2(0x25, 5, LIT, 0),
        100, // v5 = 100 + t
    ]);
    returning.extend(ds(0x21, 6, 4, 5, 0, 0, 0)); // ds_sub_rtn_u32 v6, v4, v5
    returning.extend([
        vop2(0x25, 8, LIT, 3),
        100,                    // v8 = 100 + p
        vop2(0x26, 7, v(2), 8), // v7 = (10000 + t) - (100 + p)
        vop2(0x25, 9, LIT, 0),
        0x7700, // v9 = 0x7700 + t
    ]);
    returning.extend(ds(0x30, 10, 1, 7, 9, 0, 0)); // ds_cmpst_rtn_b32 v10, v1, v7, v9
    returning.extend(ds(0x21, 11, 1, 5, 0, 0, 2)); // ds_sub_rtn_u32 v11, v1, v5 offset:512
    returning.extend(ds(0x36, 12, 4, 0, 0, 0, 0)); // ds_read_b32 v12, v4
    returning.extend(stores([6, 10, 11, 12]));
    vec![
        (
            "ds_write_b64 / ds_read_b64, past the LDS",
            lds_of(&b64, 512, 16),
            3,
            |t| [0xA000 + (t ^ 32), 0xB000 + (t ^ 32), 0, 0],
        ),
        (
            "ds_write2st64_b32 / ds_read2st64_b32",
            lds_of(&st64, 1024, 16),
            2,
            |t| [200 + (t ^ 32), 100 + (t ^ 32), 100 + t, 200 + t],
        ),
        (
            "ds_write_b16 / ds_read_u16 / ds_read_i16",
            lds_of(&halves, 512, 16),
            2,
            |t| {
                let u = 0x8100 + (t ^ 32);
                [u, u as u16 as i16 as i32 as u32, t, t]
            },
        ),
        (
            "ds_write_b8 / ds_read_u8 / ds_read_i8",
            lds_of(&bytes, 512, 16),
            2,
            |t| {
                let u = (0x80 + (t ^ 32)) & 0xFF;
                [u, u as u8 as i8 as i32 as u32, t, t]
            },
        ),
        (
            "ds_write_b16_d16_hi / ds_read_u16_d16 / _d16_hi",
            lds_of(&d16, 512, 16),
            2,
            |t| {
                let p = 0xC000 + (t ^ 32);
                [0xDEAD_0000 | p, p << 16 | 0xFACE, t, t]
            },
        ),
        (
            "ds_write_b128 / ds_read_b96 / ds_read_b128 / 2st64_b64",
            lds_of(&wide, 2048, 24),
            4,
            |t| {
                let p = t ^ 32;
                [
                    0x1000 + p,
                    0x3000 + p,
                    0x4000 + p,
                    (0x3000 + p) + (0x1000 + p),
                ]
            },
        ),
        (
            "ds_sub_rtn_u32 / ds_cmpst_rtn_b32, past the LDS",
            lds_of(&returning, 512, 16),
            5,
            |t| {
                let p = t ^ 32;
                [10_000 + p, (10_000 + t) - (100 + p), 0, 0x7700 + p]
            },
        ),
    ]
}

/// Every lane writes s0 to LDS dword 0, then takes its thread index t away from it (`negated`:
/// adds `0 - t`, the compiler's other spelling), then reads it: every lane reads s0 less the sum
/// of 0..63, wrapping. Both are a compare-exchange loop on the host (`Lower::lds_int_sub`,
/// ProjectLeonida/mandy 9899a9801).
pub(super) fn lds_subtracts(negated: bool) -> NativeProgram {
    let mut body = vec![
        vop1(0x01, 5, k(0)), // v_mov_b32 v5, 0
        vop1(0x01, 1, 0),    // v_mov_b32 v1, s0
    ];
    body.extend(ds(0x0D, 0, 5, 1, 0, 0, 0)); // ds_write_b32 v5, v1
    if negated {
        body.push(vop2(0x26, 6, k(0), 0)); // v_sub_nc_u32 v6, 0, v0
        body.extend(ds(0x00, 0, 5, 6, 0, 0, 0)); // ds_add_u32 v5, v6
    } else {
        body.extend(ds(0x01, 0, 5, 0, 0, 0, 0)); // ds_sub_u32 v5, v0
    }
    body.extend(ds(0x36, 4, 5, 0, 0, 0, 0)); // ds_read_b32 v4, v5
    body.extend(stores([4, 0, 0, 0]));
    program(&body, 64, true)
}

/// Inside `if (t >= s0)`, a whole-wave section that reads lane `lane` of v7 (`0x12340000 + t`)
/// into s6 and copies it to v8 there, and to v9 after it: every lane in the branch stores lane
/// `lane`'s value twice, whatever lane it is (`wave::Shape::Lane`). From ProjectLeonida/mandy
/// `paired_tests.rs` (#2662).
pub(super) fn lane_broadcast_in_a_section(lane: u32) -> NativeProgram {
    let mut section = vec![
        sop1(0x03, 20, k(2)), // s_mov_b32 s20, 2
        0xBE84_25C1,          // s_or_saveexec_b64 s[4:5], -1
    ];
    section.extend(vop3(0x360, 6, v(7), k(lane))); // v_readlane_b32 s6, v7, lane
    section.extend([
        vop1(0x01, 8, 6), // v_mov_b32 v8, s6
        0xBEFE_0404,      // s_mov_b64 exec, s[4:5]
        vop1(0x01, 9, 6), // v_mov_b32 v9, s6
    ]);
    section.extend(stores([8, 9, 7, 0]));
    let mut body = vec![
        vop2(0x25, 7, LIT, 0),
        0x1234_0000,                      // v_add_nc_u32 v7, 0x12340000, v0
        sop1(0x03, 20, k(1)),             // s_mov_b32 s20, 1
        vopc(0xC3, 0, 0),                 // v_cmp_le_u32 vcc, s0, v0
        sop1(0x24, 12, 106),              // s_and_saveexec_b64 s[12:13], vcc
        sopp(0x08, section.len() as i16), // s_cbranch_execz past the section
    ];
    body.extend(section);
    body.extend([sop1(0x04, EXEC, 12), vop1(0x01, 10, 20)]); // s_mov_b64 exec, s[12:13]; v10 = s20
    program(&body, 64, false)
}

/// After a wave OR whose last lanes hold it before the first do, `v_readlane_b32` of lane 63
/// (`wave::Section::reads`); then s0 parked in lane 5 of a VGPR whose other lanes a whole-wave
/// section left unknown, and read back (`resource::Resources::restored_lanes`). Every thread
/// stores the OR of `1 << (t >> 1)` (every bit) and s0. From ProjectLeonida/mandy
/// `paired_tests.rs` (#2662, 55c6dcbb2).
pub(super) fn lane_reads_after_sections() -> NativeProgram {
    let mut body = vec![
        vop1(0x01, 5, k(1)),    // v_mov_b32 v5, 1
        vop2(0x16, 6, k(1), 0), // v_lshrrev_b32 v6, 1, v0
        vop2(0x1A, 7, v(6), 5), // v_lshlrev_b32 v7, v6, v5
    ];
    body.extend(&super::wave::WAVE_OR_V7_TO_S7[..14]);
    body.extend([
        0xD760_0007,
        0x0001_0101, // v_readlane_b32 s7, v1, 0
        0x3802_0207, // v_or_b32 v1, s7, v1
        0xBEFE_0404, // s_mov_b64 exec, s[4:5]
        0xD760_0006,
        0x0001_7F01,          // v_readlane_b32 s6, v1, 63
        0xBE84_25C1,          // s_or_saveexec_b64 s[4:5], -1
        vop1(0x38, 10, v(0)), // v_bfrev_b32 v10, v0
        0xBEFE_0404,          // s_mov_b64 exec, s[4:5]
        0xD761_000A,
        k(5) << 9, // v_writelane_b32 v10, s0, 5
        0xD760_0010,
        k(5) << 9 | v(10), // v_readlane_b32 s16, v10, 5
        vop1(0x01, 8, 6),  // v_mov_b32 v8, s6
        vop1(0x01, 9, 16), // v_mov_b32 v9, s16
    ]);
    body.extend(stores([8, 9, 0, 0]));
    program(&body, 64, false)
}

/// A program of the structure builder's kind (its root parameters in a spilled table, its
/// dispatches counted in threads, `USER_DISPATCH_THREADS_X`), one console wave a group: each
/// lane counts the lanes that run (`s_bcnt1_i32_b64` of EXEC), writes `t + 100` to LDS and
/// reads the partner's (`t ^ 32`), and ORs `1 << (t >> 1)` over the wave; it stores the count,
/// the OR, the partner's and its own at its place in the dispatch. A lane past the count does
/// none of it, and no other lane counts it. From ProjectLeonida/mandy `paired_tests.rs` (#2662).
pub(super) fn counted_in_threads() -> NativeProgram {
    let mut body = vec![
        sop1(0x03, 18, 2), // s_mov_b32 s18, s2 (the group's x, before s2 is taken)
        0x8703_FF01,
        0x0000_00FF, // s_and_b32 s3, s1, 0xff
        0xBE82_0300, // s_mov_b32 s2, s0
        0x3D << 26 | 4 << 6 | 1,
        125 << 25,   // s_load_dword s4, s[2:3], 0
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25,              // s_load_dwordx4 s[8:11], s[4:5], 0
        sop1(0x10, 6, EXEC),    // s_bcnt1_i32_b64 s6, exec
        vop2(0x1A, 8, k(2), 0), // v8 = 4t
        vop2(0x25, 9, LIT, 0),
        100, // v9 = 100 + t
    ];
    body.extend(ds(0x0D, 0, 8, 9, 0, 0, 0)); // ds_write_b32 v8, v9
    body.extend([vop2(0x1D, 10, k(32), 0), vop2(0x1A, 10, k(2), 10)]); // v10 = 4 (t ^ 32)
    body.extend(ds(0x36, 11, 10, 0, 0, 0, 0)); // ds_read_b32 v11, v10
    body.extend([
        vop1(0x01, 5, k(1)),    // v_mov_b32 v5, 1
        vop2(0x16, 6, k(1), 0), // v_lshrrev_b32 v6, 1, v0
        vop2(0x1A, 7, v(6), 5), // v_lshlrev_b32 v7, v6, v5
    ]);
    body.extend(super::wave::WAVE_OR_V7_TO_S7);
    body.extend([
        sop2(0x1E, 19, 18, k(6)), // s_lshl_b32 s19, s18, 6
        vop2(0x25, 12, 19, 0),    // v_add_nc_u32 v12, s19, v0: the thread in the dispatch
        vop2(0x1A, 12, k(4), 12), // v12 *= 16
        vop1(0x01, 2, 6),         // v2 = s6
        vop1(0x01, 3, 7),         // v3 = s7
    ]);
    for (n, r) in [2u32, 3, 11, 9].into_iter().enumerate() {
        body.extend(store(r, 12, 4 * n as u32));
    }
    body.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 16,
            slot: 0,
        }],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 16,
            slot: 0,
        }],
        io: StageIo::Cs(ComputeIo {
            // 2 user SGPRs (the table's address), the group's x in s2, 512 bytes of LDS
            rsrc2: 2 << 1 | 1 << 7 | 1 << 15,
            threads: [64, 1, 1],
        }),
        code: body.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// Two console waves (128 threads) whose way branches on s0 (`s_cmp_eq_u32 s0, 0`, then
/// `s_cbranch_scc1` over `v_mov_b32 v1, 1`), with the title's barrier after the join
/// (`after_join`: every wave passes it once, `emit::barriers_on_every_way`) or on the one way
/// only. With `lds`, each lane writes `t + 1` to its LDS dword before the branch and reads its
/// partner's (`t ^ 32`) after the barrier. From ProjectLeonida/mandy `paired_tests.rs`
/// (0bc6e21a1).
pub(super) fn waves_meeting(after_join: bool, lds: bool) -> NativeProgram {
    let (cmp, skip) = (0xBF00_0000 | 6 << 16 | k(0) << 8, sopp(5, 1));
    let (set, barrier) = (vop1(1, 1, k(1)), sopp(10, 0));
    let mut body = vec![vop1(0x01, 4, k(0)), vop1(0x01, 1, k(0))]; // v_mov_b32 v4, 0; v1, 0
    if lds {
        body.extend([vop2(0x1A, 2, k(2), 0), vop2(0x25, 3, k(1), 0)]); // v2 = 4t, v3 = t + 1
        body.extend(ds(0x0D, 0, 2, 3, 0, 0, 0)); // ds_write_b32 v2, v3
    }
    body.extend([cmp, skip]);
    body.extend(if after_join {
        [set, barrier]
    } else {
        [barrier, set]
    });
    if lds {
        body.extend([vop2(0x1D, 5, k(32), 0), vop2(0x1A, 5, k(2), 5)]); // v5 = 4 (t ^ 32)
        body.extend(ds(0x36, 4, 5, 0, 0, 0, 0)); // ds_read_b32 v4, v5
    }
    body.extend(stores([4, 1, 0, 0]));
    program(&body, 128, lds)
}

/// Every fixture above, by name.
fn fixtures() -> Vec<(&'static str, NativeProgram)> {
    let mut all = vec![
        ("shared LDS in a lane loop", super::lds_loop_tests::tile(true)),
        ("the tile without LDS", super::lds_loop_tests::tile(false)),
        ("after a loop", after_loop_program(64)),
        ("after a loop, two waves", after_loop_program(128)),
        ("LDS between halves", lds_between_halves(64)),
        ("LDS between halves, two waves", lds_between_halves(128)),
        ("LDS between halves in a branch", lds_halves_in_execz(64)),
        ("LDS pairs", lds_pairs()),
        ("masked min and max", masked_atomics(false)),
        ("masked add", masked_atomics(true)),
        ("lane 37", lane_read(37)),
        ("lane 101", lane_read(101)),
        ("lane write 37", lane_write(37)),
        ("lane write 101", lane_write(101)),
        ("a lane read after the section", lane_read_after_the_section()),
        ("8 x 8", thread_ids_8_by_8()),
        ("a returning atomic", returning_atomic()),
        ("an exchange", exchange_atomic()),
        ("LDS subtracts", lds_subtracts(false)),
        ("LDS adds of a negation", lds_subtracts(true)),
        (
            "a lane broadcast in a section",
            lane_broadcast_in_a_section(37),
        ),
        ("lane reads after sections", lane_reads_after_sections()),
        ("counted in threads", counted_in_threads()),
        ("waves meeting after the join", waves_meeting(true, false)),
        ("waves meeting on one way", waves_meeting(false, false)),
        (
            "waves meeting after the join, LDS",
            waves_meeting(true, true),
        ),
    ];
    all.extend(
        lds_accesses()
            .into_iter()
            .map(|(name, native, _, _)| (name, native)),
    );
    all
}

#[test]
fn the_switch_names_programs_by_their_hash() {
    let (names, left_out) = lower::parse_paired_for(Some(" 71883E40620A567A, 34992f2b+7168dd78 ,,"));
    assert_eq!(names, ["71883e40620a567a", "34992f2b", "7168dd78"]);
    assert!(left_out.is_empty());
    // (a short or odd name would take programs no one meant)
    let (names, left_out) = lower::parse_paired_for(Some("1,7188,71883e40620a567a00,not-a-hash,71883e40"));
    assert_eq!(names, ["71883e40"]);
    assert_eq!(left_out, ["1", "7188", "71883e40620a567a00", "not-a-hash"]);
    assert_eq!(lower::parse_paired_for(None), (Vec::new(), Vec::new()));
    assert_eq!(lower::parse_paired_for(Some("")), (Vec::new(), Vec::new()));
    assert!(lower::names_program(&["71883e40"], "71883e40620a567a"));
    assert!(!lower::names_program(&["71883e40"], "34992f2b65a789a5"));
    // (a translation with no program named on its thread is no one's)
    assert!(!lower::names_program(&["71883e40"], ""));
}

#[test]
fn the_lds_operations_the_paired_form_takes() {
    for name in ["ds_read_b32", "ds_write_b32", "ds_read2_b32", "ds_write2_b32", "ds_add_u32", "ds_or_b32", "ds_min_u32", "ds_max_u32"] {
        assert!(lower::supports_paired_lds(name), "{name}");
    }
    // (since ProjectLeonida/mandy #2662 and 0bc6e21a1: two to four dwords, the `st64` pairs,
    // bytes and halves, the atomics with the old value back and the compare-and-store)
    for name in [
        "ds_read_b64",
        "ds_read_b96",
        "ds_write_b128",
        "ds_read2_b64",
        "ds_write2_b64",
        "ds_read2st64_b32",
        "ds_write2st64_b32",
        "ds_read2st64_b64",
        "ds_write2st64_b64",
        "ds_write_b8",
        "ds_write_b16",
        "ds_read_u8",
        "ds_read_i16",
        "ds_read_i8_d16_hi",
        "ds_write_b16_d16_hi",
        "ds_add_rtn_u32",
        "ds_sub_rtn_u32",
        "ds_cmpst_rtn_b32",
    ] {
        assert!(lower::supports_paired_lds(name), "{name}");
    }
    for name in [
        "ds_cmpst_b32",
        "ds_wrxchg_rtn_b32",
        "ds_add_f32",
        "ds_add_rtn_f32",
        "ds_read_addtid_b32",
        "ds_wrxchg2_rtn_b32",
        "ds_max_f32",
        "ds_cmpst_rtn_b64",
    ] {
        assert!(!lower::supports_paired_lds(name), "{name}");
    }
}

/// A shared LDS write in a loop each lane leaves on its own (`lds_loop_tests`): the loop is
/// the wave's, and a group barrier before the write and the read in it.
#[test]
fn a_shared_lds_write_in_a_lane_loop() {
    takes(&super::lds_loop_tests::tile(true), 2);
}

/// An LDS write and a read of lane `t ^ 32` inside a branch closed by `s_cbranch_execz`: the
/// branch is the wave's, so the group barriers inside it (the title's, then one before the
/// write and one before the read) are met by every thread; one more before the first write.
#[test]
fn lds_written_and_read_across_the_halves_inside_an_execz_branch() {
    takes(&lds_halves_in_execz(64), 4);
}

/// Without a branch, a group of one console wave and a group of two (whose host waves take
/// their console waves from the flat id; with `VICTORY_WAVE_BASE_FLAT=0` from a counter: one
/// more group barrier, at the start).
#[test]
fn lds_written_and_read_across_the_halves() {
    takes(&lds_between_halves(64), 2);
    takes(&lds_between_halves(128), 2);
    takes(&lds_pairs(), 2);
    lower::TEST_FLAT_WAVE_BASE.set(Some(false));
    takes(&lds_between_halves(128), 3);
    lower::TEST_FLAT_WAVE_BASE.set(None);
}

/// `ds_min_u32`, `ds_max_u32` and `ds_add_u32` of the lanes a branch leaves on: before the
/// starting values' write, before each atomic and before the read after the branch.
#[test]
fn masked_lds_minimum_maximum_and_add() {
    takes(&masked_atomics(false), 4);
    takes(&masked_atomics(true), 4);
}

/// `s_bcnt1_i32_b64` of EXEC, `v_readfirstlane_b32` and `v_mbcnt` after a loop the lanes leave
/// apart: no LDS, no barrier. A group of two console waves without LDS or barriers takes it
/// too, its host waves' console waves from the flat id (mandy 903e3731e); with
/// `VICTORY_WAVE_BASE_FLAT=0` with the one group barrier of the counter that hands them out, at
/// the start.
#[test]
fn counts_first_lanes_and_ranks_after_a_loop_lanes_leave_apart() {
    takes(&after_loop_program(64), 0);
    takes(&after_loop_program(128), 0);
    lower::TEST_FLAT_WAVE_BASE.set(Some(false));
    takes(&after_loop_program(128), 1);
    lower::TEST_FLAT_WAVE_BASE.set(None);
}

/// `v_readlane_b32` and `v_writelane_b32` of lane 37 and of lane 101 (lane 37 of a wave of 64)
/// take the paired form. (Which host lane the reads take: `lower/paired.rs`'s own test.)
#[test]
fn lane_reads_and_writes_of_lanes_37_and_101() {
    for lane in [37, 101] {
        takes(&lane_read(lane), 0);
        takes(&lane_write(lane), 0);
    }
}

/// A lane read after a whole-wave section of what the section left in the lane (the OR of
/// the wave in lane 0): the paired form takes the section's value over both halves, as the
/// other forms take theirs; without it the read had no value and the store refused the form.
#[test]
fn a_lane_read_after_a_whole_wave_section() {
    takes(&lane_read_after_the_section(), 0);
}

/// An 8 x 8 group of one console wave: thread ids of the console's group, two per host
/// thread.
#[test]
fn the_thread_ids_of_an_8_by_8_group() {
    takes(&thread_ids_8_by_8(), 0);
}

/// An LDS operation the paired form does not take (an exchange; a returning atomic before
/// ProjectLeonida/mandy 0bc6e21a1): it refuses the program, and the other forms go on as for a
/// program no one names.
#[test]
fn an_lds_operation_it_does_not_take_leaves_the_program_to_the_other_forms() {
    let native = exchange_atomic();
    let (named, did) = emitted(&native, NAMED);
    assert_eq!(did, Some(Err("an LDS operation the paired form does not take")));
    let (plain, did) = emitted(&native, None);
    assert_eq!(did, None);
    assert_eq!(named, plain);
}

/// The LDS accesses the paired form takes since ProjectLeonida/mandy #2662 and 0bc6e21a1
/// ([`lds_accesses`], a returning add): a group barrier before each write and before each read
/// that follows a write.
#[test]
fn wider_narrower_and_returning_lds_accesses() {
    takes(&returning_atomic(), 1);
    for (name, native, barriers, _) in lds_accesses() {
        let (shader, did) = emitted(&native, NAMED);
        assert_eq!(did, Some(Ok((Some(32), barriers))), "{name}");
        shader.unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// `ds_sub_u32` and `ds_add_u32` of `0 - t` take the paired form (each a compare-exchange
/// loop: `lower/paired.rs`'s own test).
#[test]
fn lds_subtracts_take_the_paired_form() {
    takes(&lds_subtracts(false), 3);
    takes(&lds_subtracts(true), 3);
}

/// A lane read inside a whole-wave section of a fixed lane, below 32 and above (which host
/// lanes it reads: `lower/paired.rs`'s own test). Before ProjectLeonida/mandy #2662 the
/// section's value had no shape and the store of it refused the form.
#[test]
fn a_lane_broadcast_inside_a_whole_wave_section() {
    for lane in [0, 19, 31, 32, 37, 63] {
        takes(&lane_broadcast_in_a_section(lane), 0);
    }
}

/// A lane read after a section of what its last lanes hold, and a scalar parked in a lane and
/// read back (ProjectLeonida/mandy #2662, 55c6dcbb2).
#[test]
fn lane_reads_after_sections_and_of_a_parked_scalar() {
    takes(&lane_reads_after_sections(), 0);
}

/// A spilled program dispatched by a count of threads takes the paired form (each lane inside
/// the count or not on its own), and the host is told the console's group width, 64, with the
/// count's word. Before ProjectLeonida/mandy #2662 the form refused spilled programs.
#[test]
fn a_program_counted_in_threads() {
    let native = counted_in_threads();
    assert!(crate::spill::is_spilled(&native));
    let shader = takes(&native, 2);
    let count = shader
        .user_data
        .iter()
        .find(|u| u.root == RootType::Other(super::USER_DISPATCH_THREADS_X))
        .expect("the count of threads");
    assert_eq!(count.dword, 64, "the console's group width");
}

/// A group of two console waves that branch: with the title's barrier where every way meets
/// again, the paired form takes it (the counter's group barrier and the title's; LDS accesses
/// fenced, not waited for); with the barrier on one way only, it refuses it
/// (ProjectLeonida/mandy 0bc6e21a1).
#[test]
fn several_waves_pair_where_every_way_passes_their_barriers() {
    // The host waves take their console waves from the flat id (mandy 903e3731e): the barrier of
    // the counter that hands them out is gone; with `VICTORY_WAVE_BASE_FLAT=0` it is back.
    takes(&waves_meeting(true, false), 1);
    takes(&waves_meeting(true, true), 1);
    lower::TEST_FLAT_WAVE_BASE.set(Some(false));
    takes(&waves_meeting(true, false), 2);
    takes(&waves_meeting(true, true), 2);
    lower::TEST_FLAT_WAVE_BASE.set(None);
    let (shader, did) = emitted(&waves_meeting(false, false), NAMED);
    assert_eq!(
        did,
        Some(Err("the paired form where host waves would have to meet"))
    );
    let (plain, _) = emitted(&waves_meeting(false, false), None);
    assert_eq!(shader, plain);
}

/// Every program the switch does not name comes out byte for byte as with the switch unset:
/// another program named, or this one on a host of 64-lane waves (no paired form there).
#[test]
fn a_program_not_named_is_translated_as_before() {
    for (label, native) in fixtures() {
        let (plain, did) = emitted(&native, None);
        assert_eq!(did, None, "{label}");
        let (other, did) = emitted(&native, OTHER);
        assert_eq!(did, None, "{label}: the paired form is not asked for another program");
        assert_eq!(other, plain, "{label}");
        let (wide_plain, _) = emitted_on(&native, None, 64);
        let (wide_named, did) = emitted_on(&native, NAMED, 64);
        assert_eq!(did, None, "{label}: no paired form on a host of 64-lane waves");
        assert_eq!(wide_named, wide_plain, "{label}");
    }
}

/// The paired form's translation does not depend on anything a translation before it on
/// the thread left behind: the same program twice, and around another program.
#[test]
fn the_paired_form_translates_alike_every_time() {
    let first = emitted(&masked_atomics(false), NAMED).0.expect("paired");
    let _ = emitted(&after_loop_program(64), NAMED);
    let _ = emitted(&returning_atomic(), None);
    let again = emitted(&masked_atomics(false), NAMED).0.expect("paired");
    assert_eq!(first, again);
}
