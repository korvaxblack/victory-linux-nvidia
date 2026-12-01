//! The paired form (`lower/paired.rs`, [`super::paired`]) of console wave64 compute programs on a
//! host of 32-lane waves, on the card: the fixtures of [`super::paired_lower_tests`] and a few
//! more, each named for the paired form and translated by [`super::emit`], validated by
//! `dxil.dll` when present, and run on the hardware device when it takes waves of 32 (NVIDIA).
//! The expected values are what the console computes. Without such a device (WARP takes no
//! `WaveSize(32)`) a test says so and does not run the program.
//!
//! From ProjectLeonida/mandy `paired_tests.rs` (`8d300d783`, GPL-3.0; after TaynanGT/Vice-Tay
//! 5e588e8 `wave64_after_loop.rs`, the loop after darkworldhm 08fdf0b, the encoders after
//! fxceless/victory-fork #993). Its tests of its own switch's modes are not taken: here the
//! paired form is asked for by name alone.

use super::host::{Dispatch, Host, Root, View};
use super::paired_lower_tests::{
    EXEC, NAMED, after_loop_program, counted_in_threads, emitted, k, lane_broadcast_in_a_section,
    lane_read, lane_read_after_the_section, lane_reads_after_sections, lane_write, lds_accesses,
    lds_between_halves, lds_halves_in_execz, lds_pairs, lds_subtracts, masked_atomics, program,
    sop1, stores, thread_ids_8_by_8, vop1, vop2, vopc, waves_meeting,
};
use super::{HostShader, validator};
use crate::native::{NativeProgram, RootType, StageIo};

/// What the console's lanes of [`after_loop_program`] store with the root constants `s0`, `s1`.
fn after_loop_console(threads: u32, s0: u32, s1: u32) -> Vec<u32> {
    (0..threads)
        .flat_map(|t| {
            let first = t / 64 * 64;
            let counted: Vec<u32> = (first..first + 64).filter(|t| t & s1 != 0).collect();
            let number = if t & s1 != 0 {
                counted.iter().filter(|&&u| u < t).count() as u32
            } else {
                0x55
            };
            [
                (t & s1) * ((t & s0) + 1),
                number,
                counted.len() as u32,
                counted.first().copied().unwrap_or(0),
            ]
        })
        .collect()
}

/// What the console's lanes of [`lds_halves_in_execz`] store with the root constant `s0`.
fn lds_halves_in_execz_console(threads: u32, s0: u32) -> Vec<u32> {
    (0..threads)
        .flat_map(|t| {
            let partner = t ^ 32;
            let read = if t % 64 >= s0 {
                17
            } else if partner % 64 < s0 {
                partner + 1
            } else {
                0x55
            };
            [read, t + 1, t, t]
        })
        .collect()
}

/// The cases (s0: the limit, s1: what the thread index is XORed with) of [`masked_atomics`].
const MASKED_CASES: [(u32, u32); 6] = [(0, 0), (1, 0), (31, 0), (32, 32), (33, 32), (64, 0)];

/// `native` named for the paired form, translated by `emit` for a host of 32-lane waves: the
/// paired form's, validated when `dxil.dll` is there.
fn paired(native: &NativeProgram) -> HostShader {
    let (shader, did) = emitted(native, NAMED);
    assert!(matches!(did, Some(Ok((Some(32), _)))), "the paired form takes the program: {did:?}");
    let shader = shader.expect("the paired form's translation");
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    shader
}

/// The hardware device, or None (and a line) without one.
fn device() -> Option<Host> {
    match Host::new(false) {
        Ok(h) => Some(h),
        Err(e) => {
            if std::env::var_os("VICTORY_REQUIRE_HW_GPU").is_some() {
                panic!("hardware SM 6.6 D3D12 device required (VICTORY_REQUIRE_HW_GPU=1): {e}");
            }
            eprintln!("no SM 6.6 hardware device; not run");
            None
        }
    }
}

/// Runs `shader` in one group with `views` and the root constants `s0`, `s1`, and gives what the
/// views hold after; None (and a line) without a device that takes waves of 32, as
/// `wave64_tests` tells one.
fn dispatched(shader: &HostShader, constants: [u32; 2], views: &[View]) -> Option<Vec<Vec<u32>>> {
    let host = device()?;
    let (root, pso) = match host.compute_pipeline(shader) {
        Ok(x) => x,
        Err(e)
            if std::env::var_os("VICTORY_REQUIRE_HW_GPU").is_none()
                && (std::env::var("VICTORY_WARP").is_ok_and(|v| v == "1")
                    || e.contains("maximum wave lane count")) =>
        {
            eprintln!("the device does not take WaveSize(32) ({e}); not run");
            return None;
        }
        Err(e) => panic!("a device that takes waves of 32 must take the paired form's pipeline: {e}"),
    };
    let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
    for u in &shader.user_data {
        if let (RootType::Constants, 0, d @ 0..=1) = (u.root, u.slot, u.dword) {
            ud[u.index as usize] = constants[d as usize];
        }
    }
    let out = host
        .dispatch(
            &root,
            &pso,
            &Dispatch {
                roots: vec![(0, Root::Constants(ud))],
                views,
                samplers: &[],
                groups: [1, 1, 1],
            },
        )
        .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
    Some(out)
}

/// [`dispatched`] with one raw UAV: its first `dwords` dwords.
fn on_the_card(shader: &HostShader, constants: [u32; 2], dwords: u32) -> Option<Vec<u32>> {
    let out = dispatched(shader, constants, &[View::RawUav(dwords)])?;
    Some(out[0][..dwords as usize].to_vec())
}

/// `native` in the paired form, run with each case's root constants and compared with what the
/// console stores (four dwords a thread); whether it ran.
fn runs_as_the_console(
    native: &NativeProgram,
    cases: &[(u32, u32)],
    console: impl Fn(u32, u32) -> Vec<u32>,
) -> bool {
    let shader = paired(native);
    let StageIo::Cs(cs) = native.io else {
        unreachable!()
    };
    let threads = cs.threads.iter().product::<u32>();
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &(s0, s1) in cases {
        // (twice: a group of a later dispatch finds what the first left in the LDS)
        for _ in 0..2 {
            let Some(out) = on_the_card(&shader, [s0, s1], 4 * threads) else {
                return false;
            };
            let want = console(s0, s1);
            if out != want {
                let at = out.iter().zip(&want).position(|(a, b)| a != b).unwrap_or(0);
                panic!(
                    "s0 {s0}, s1 {s1}: thread {} dword {} is {:#x}, the console's {:#x}",
                    at / 4,
                    at % 4,
                    out[at],
                    want[at]
                );
            }
        }
    }
    true
}

#[test]
fn lane_counts_first_lanes_and_ranks_after_a_loop_lanes_leave_apart() {
    let cases = [(0, 1), (3, 1), (7, 5), (24, 63), (7, 32), (7, 16), (63, 9)];
    for threads in [64, 128] {
        if !runs_as_the_console(&after_loop_program(threads), &cases, |s0, s1| {
            after_loop_console(threads, s0, s1)
        }) {
            return;
        }
    }
    eprintln!("ran on the hardware device: counts, first lanes and ranks over both halves after the loop");
}

#[test]
fn lds_written_by_one_half_is_read_by_the_other_without_a_barrier() {
    for threads in [64u32, 128] {
        let ran = runs_as_the_console(&lds_between_halves(threads), &[(0, 0)], |_, _| {
            (0..threads)
                .flat_map(|t| [(t ^ 32) + 1, t % 64, t + 1, t])
                .collect()
        });
        if !ran {
            return;
        }
    }
    eprintln!("ran on the hardware device: each lane read what the other half of its console wave wrote");
}

/// The same inside a branch closed by `s_cbranch_execz`, the lanes below s0 in it.
#[test]
fn lds_written_and_read_across_the_halves_inside_an_execz_branch() {
    let cases = [(0, 0), (1, 0), (31, 0), (32, 0), (33, 0), (40, 0), (63, 0), (64, 0)];
    if runs_as_the_console(&lds_halves_in_execz(64), &cases, |s0, _| lds_halves_in_execz_console(64, s0)) {
        eprintln!("ran on the hardware device: the halves' LDS inside the wave's branch");
    }
}

#[test]
fn lds_pairs_written_and_read_across_the_halves() {
    let ran = runs_as_the_console(&lds_pairs(), &[(0, 0)], |_, _| {
        (0..64)
            .flat_map(|t| [(t ^ 32) + 64, (t ^ 32) + 1, t + 1, t + 64])
            .collect()
    });
    if ran {
        eprintln!("ran on the hardware device: pairs of dwords across the halves");
    }
}

#[test]
fn the_tiles_minimum_and_maximum_of_the_lanes_that_go_on() {
    let ran = runs_as_the_console(&masked_atomics(false), &MASKED_CASES, |limit, xor| {
        let on = (0..64).filter(|t| (t ^ xor) < limit).map(|t| t + 1);
        let max = on.clone().max().unwrap_or(0);
        let min = on.min().unwrap_or(u32::MAX);
        (0..64).flat_map(|t| [max, min, t, t + 1]).collect()
    });
    if ran {
        eprintln!("ran on the hardware device: the tile's minimum and maximum over both halves");
    }
}

#[test]
fn a_count_added_by_the_lanes_that_go_on() {
    let ran = runs_as_the_console(&masked_atomics(true), &MASKED_CASES, |limit, xor| {
        let on = (0..64).filter(|t| (t ^ xor) < limit).map(|t| t + 1);
        let max = on.clone().max().unwrap_or(0);
        let sum = on.fold(u32::MAX, |s, x: u32| s.wrapping_add(x));
        (0..64).flat_map(|t| [max, sum, t, t + 1]).collect()
    });
    if ran {
        eprintln!("ran on the hardware device: the lanes' adds over both halves");
    }
}

/// The wave's OR and `v_readlane_b32` of lane 37, and of lane 101 (lane 37 on the console).
#[test]
fn a_wave_or_and_a_lane_read_over_both_halves() {
    for lane in [37, 101, 5] {
        let ran = runs_as_the_console(&lane_read(lane), &[(0, 0)], |_, _| {
            (0..64).flat_map(|t| [3, lane & 63, t, t]).collect()
        });
        if !ran {
            return;
        }
    }
    eprintln!("ran on the hardware device: the wave's OR and lanes 37, 101 and 5");
}

/// `v_writelane_b32` into lane 37, and into lane 101 (lane 37 on the console).
#[test]
fn a_lane_write_takes_the_low_six_bits_of_its_lane() {
    for lane in [37, 101, 5] {
        let ran = runs_as_the_console(&lane_write(lane), &[(0, 0)], |_, _| {
            (0..64)
                .flat_map(|t| [if t == lane & 63 { 0xABC } else { 0x55 }, t, t, t])
                .collect()
        });
        if !ran {
            return;
        }
    }
    eprintln!("ran on the hardware device: lane writes of lanes 37, 101 and 5");
}

/// What a whole-wave section left in lane 0 (the wave's OR), read after the section.
#[test]
fn a_lane_read_after_a_whole_wave_section() {
    if runs_as_the_console(&lane_read_after_the_section(), &[(0, 0)], |_, _| {
        (0..64).flat_map(|t| [3, t, t, t]).collect()
    }) {
        eprintln!("ran on the hardware device: the section's OR read after it");
    }
}

/// `ds_bpermute_b32` of `t + 1` from lane `(t ^ 33) + offset / 4` of the same half, with only the
/// lanes below s0 in EXEC: an inactive source gives 0, an inactive lane keeps its 17.
#[test]
fn a_backward_permute_stays_in_its_half_and_reads_exec_there() {
    for offset in [0u32, 4, 128] {
        let mut body = vec![
            sop1(0x04, 2, EXEC),     // s_mov_b64 s[2:3], exec
            vop2(0x25, 2, k(1), 0),  // v2 = t + 1
            vop2(0x1D, 3, k(33), 0), // v_xor_b32 v3, 33, v0
            vop2(0x1A, 3, k(2), 3),
            vop1(0x01, 4, k(17)), // v_mov_b32 v4, 17
            vopc(0xD4, 0, 0),     // v_cmpx_gt_u32 exec, s0, v0
            0xDACC_0000 | offset,
            0x0400_0203,         // ds_bpermute_b32 v4, v3, v2 offset:<offset>
            sop1(0x04, EXEC, 2), // s_mov_b64 exec, s[2:3]
        ];
        body.extend(stores([4, 0, 2, 0]));
        let cases = [(0, 0), (1, 0), (31, 0), (32, 0), (33, 0), (63, 0), (64, 0)];
        let ran = runs_as_the_console(&program(&body, 64, false), &cases, |limit, _| {
            (0..64)
                .flat_map(|t| {
                    let partner = (t & 32) | (((t ^ 33) + offset / 4) & 31);
                    let value = if t >= limit {
                        17
                    } else if partner >= limit {
                        0
                    } else {
                        partner + 1
                    };
                    [value, t, t + 1, t]
                })
                .collect()
        });
        if !ran {
            return;
        }
    }
    eprintln!("ran on the hardware device: permutes within each half, EXEC per half");
}

/// The console's 16-bit wave sum (`v_add_f16` in the compiler's tree, each addition rounded):
/// the paired form gives it bit for bit, in the whole wave and where the lanes at or past s0
/// have left the program (they add +0).
#[test]
fn a_sum_of_halves_is_the_consoles_tree_with_and_without_lanes_gone() {
    let terms = [
        0x340C_0085, // v_lshlrev_b32 v6, 5, v0
        0x340E_0082, // v_lshlrev_b32 v7, 2, v0
        0x4A0E_0F06, // v_add_nc_u32 v7, v6, v7
        0x4A0E_0F00, // v_add_nc_u32 v7, v0, v7
        0x4A0E_0EFF,
        0x0000_3C00, // v_add_nc_u32 v7, 0x3c00, v7
    ];
    let mut words = vec![
        0x7DA8_0000, // v_cmpx_gt_u32 exec, s0, v0: the lanes below s0 stay
        0,           // s_cbranch_execz to the end (filled in below)
    ];
    words.extend(terms);
    // (the wave OR's words with v_add_f16 for v_or_b32: opcode 50 for 28)
    words.extend(super::wave::WAVE_OR_V7_TO_S7.iter().map(|&w| {
        if w >> 25 == 28 {
            w & 0x01FF_FFFF | 50 << 25
        } else {
            w
        }
    }));
    words.extend([
        0x7E00_0207, // v_mov_b32 v0, s7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
    ]);
    words[1] = 0xBF88_0000 | (words.len() as u32 - 2);
    let shader = paired(&program(&words, 64, false));
    let wide = |h: u16| {
        if h == 0 {
            0.0
        } else {
            f32::from_bits((u32::from(h >> 10) + 112) << 23 | u32::from(h & 0x3FF) << 13)
        }
    };
    let narrow = |f: f32| {
        if f == 0.0 {
            return 0;
        }
        let b = f.to_bits();
        let h = ((b >> 23) - 112) << 10 | (b >> 13 & 0x3FF);
        let rest = b & 0x1FFF;
        (h + u32::from(rest > 0x1000 || rest == 0x1000 && h & 1 == 1)) as u16
    };
    let add = |a: u16, b: u16| narrow(wide(a) + wide(b));
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for stay in [64u32, 63, 40, 33, 32, 17, 5, 1] {
        let mut tree: Vec<u16> = (0..64u32)
            .map(|t| if t < stay { (0x3C00 + 37 * t) as u16 } else { 0 })
            .collect();
        while tree.len() > 1 {
            tree = tree.chunks(2).map(|c| add(c[0], c[1])).collect();
        }
        let Some(got) = on_the_card(&shader, [stay, 0], 1) else {
            return;
        };
        // (the high half is lane 0's term's: zero)
        assert_eq!(
            got[0],
            u32::from(tree[0]),
            "{stay} lanes stay: got {:#x}, the console's tree {:#x}",
            got[0],
            tree[0]
        );
    }
    eprintln!("ran on the hardware device: the console's 16-bit tree, lanes gone or not");
}

/// "Some lane is left" of a mask operation as a number (`v_mbcnt` ranks, `s_and_b64` with EXEC,
/// `s_cselect`, `s_orn2_b64`'s SCC), as a wait loop takes it: the paired form asks both halves.
#[test]
fn some_lane_of_a_mask_is_a_number_the_whole_wave_agrees_on() {
    let native = program(
        &[
            0xD765_0001,
            0x0001_00C1, // v_mbcnt_lo_u32_b32 v1, -1, 0
            0xD766_0001,
            0x0002_02C1, // v_mbcnt_hi_u32_b32 v1, -1, v1
            0x7D84_0200, // v_cmp_eq_u32 vcc, s0, v1
            0x8792_7E6A, // s_and_b64 s[18:19], vcc, exec
            0x8592_80C1, // s_cselect_b64 s[18:19], -1, 0
            0xBF09_8501, // s_cmp_ge_u32 s1, 5
            0x8594_80C1, // s_cselect_b64 s[20:21], -1, 0
            0x8B92_1214, // s_orn2_b64 s[18:19], s[20:21], s[18:19]
            0x8506_8081, // s_cselect_b32 s6, 1, 0
            0x7E04_0206, // v_mov_b32 v2, s6
            0xE070_0000,
            0x8002_0200, // buffer_store_dword v2, off, s[8:11], 0
        ],
        64,
        false,
    );
    let shader = paired(&native);
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // (lane s0 waits, if there is one; s1 rounds)
    for (wait, rounds, done) in [(0, 0, 0), (37, 4, 0), (63, 4, 0), (64, 0, 1), (37, 5, 1), (64, 9, 1)] {
        let Some(out) = on_the_card(&shader, [wait, rounds], 1) else {
            return;
        };
        assert_eq!(out[0], done, "lane {wait} after {rounds} rounds");
    }
    eprintln!("ran on the hardware device: the wave's answer over both halves");
}

/// The console threads of an 8 x 8 group of one console wave: each host thread is two of them,
/// (x, y) of `t` and of `t + 32`. Thread (x, y) stores its rank (`v_mbcnt`) at dword 8y + x.
#[test]
fn the_console_threads_of_an_8_by_8_group_are_each_given_once() {
    let shader = paired(&thread_ids_8_by_8());
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(out) = on_the_card(&shader, [0, 0], 64) else {
        return;
    };
    // the console's lane of (x, y) is 8y + x
    assert_eq!(out, (0..64).collect::<Vec<u32>>());
    eprintln!("ran on the hardware device: 64 of 64 console threads of the 8 x 8 group, each in its lane");
}

/// `lds_loop_tests`' 8 x 8 tile: each lane updates its pixel from the pixel of the opposite
/// lane of the console wave (`t ^ 63`), through LDS in a loop each lane leaves after its own
/// number of rounds; the console's lanes are in step, so every lane still in the loop writes
/// before any reads.
#[test]
fn a_shared_lds_write_in_a_lane_loop_is_the_consoles() {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for shared_light in [false, true] {
        let shader = paired(&super::lds_loop_tests::tile(shared_light));
        let Some(out) = dispatched(&shader, [0, 0], &[View::TextureUav(8, 8)]) else {
            return;
        };
        let mut intensity: [u32; 64] = std::array::from_fn(|t| t as u32);
        let mut lds = [0; 64];
        let rounds = if shared_light { 4 } else { 0 };
        for round in 0..rounds {
            let first = 16 * round;
            lds[first..].copy_from_slice(&intensity[first..]);
            for t in first..64 {
                intensity[t] += lds[t ^ 63];
            }
        }
        assert_eq!(out[0].len(), 64 * 4);
        for (t, rgba) in out[0].chunks_exact(4).enumerate() {
            let expected = [intensity[t] as f32 / 512.0, 0.5, 0.0, 1.0];
            assert_eq!(rgba, expected.map(f32::to_bits), "pixel {t}, shared light {shared_light}");
        }
    }
    eprintln!("ran on the hardware device: the tile's pixels, LDS shared in a loop");
}

/// The LDS accesses the paired form takes since ProjectLeonida/mandy #2662 and 0bc6e21a1
/// ([`lds_accesses`]: two to four dwords, the `2st64` pairs, halves and bytes two lanes of a
/// thread share a dword of, `_d16`, the returning subtract and compare-and-store, accesses past
/// the program's LDS), each between the halves of the console wave.
#[test]
fn wider_narrower_and_returning_lds_accesses_are_the_consoles() {
    for (name, native, _, console) in lds_accesses() {
        let ran = runs_as_the_console(&native, &[(0, 0)], |_, _| {
            (0..64).flat_map(console).collect()
        });
        if !ran {
            return;
        }
        eprintln!("ran on the hardware device: {name}");
    }
}

/// `ds_sub_u32` and `ds_add_u32` of `0 - t` by every lane from one dword: a compare-exchange
/// loop each (ProjectLeonida/mandy 9899a9801), atomic over both halves.
#[test]
fn lds_subtracts_are_atomic_over_both_halves() {
    for negated in [false, true] {
        let cases = [(10_000, 0), (5, 0), (0, 0)];
        let ran = runs_as_the_console(&lds_subtracts(negated), &cases, |s0, _| {
            (0..64)
                .flat_map(|t| [s0.wrapping_sub(2016), t, t, t])
                .collect()
        });
        if !ran {
            return;
        }
    }
    eprintln!("ran on the hardware device: LDS subtracts as compare-exchange loops");
}

/// A whole-wave section's read of one lane inside a branch (`wave::Shape::Lane`): every lane in
/// the branch stores that lane's value, below 32 and above (ProjectLeonida/mandy #2662).
#[test]
fn a_lane_broadcast_in_a_section_is_the_consoles() {
    for lane in [0u32, 19, 31, 32, 37, 63] {
        let cases = [(0, 0), (16, 0), (40, 0)];
        let ran = runs_as_the_console(&lane_broadcast_in_a_section(lane), &cases, |start, _| {
            (0..64)
                .flat_map(|t| {
                    let broadcast = 0x1234_0000 + lane;
                    if t >= start {
                        [broadcast, broadcast, 0x1234_0000 + t, t]
                    } else {
                        [0; 4]
                    }
                })
                .collect()
        });
        if !ran {
            return;
        }
    }
    eprintln!("ran on the hardware device: one lane's value in every lane of the branch");
}

/// The wave's OR read after its section from lane 63, and a scalar parked in lane 5 of a VGPR
/// and read back (ProjectLeonida/mandy #2662, 55c6dcbb2).
#[test]
fn lane_reads_after_sections_are_the_consoles() {
    let cases = [(0xCAFE_BABE, 0), (0x1357_9BDF, 0), (42, 0)];
    let ran = runs_as_the_console(&lane_reads_after_sections(), &cases, |s0, _| {
        (0..64).flat_map(|t| [u32::MAX, s0, t, t]).collect()
    });
    if ran {
        eprintln!("ran on the hardware device: the OR from lane 63 and the parked scalar");
    }
}

/// Two console waves that branch on s0 and meet at the title's barrier after the join, LDS
/// written before it and the partner's read after it (`emit::barriers_on_every_way`; the LDS
/// accesses fenced, not waited for: ProjectLeonida/mandy 0bc6e21a1).
#[test]
fn several_waves_that_branch_meet_at_their_barrier() {
    let ran = runs_as_the_console(&waves_meeting(true, true), &[(0, 0), (1, 0)], |s0, _| {
        (0..128)
            .flat_map(|t| [(t ^ 32) + 1, u32::from(s0 != 0), t, t])
            .collect()
    });
    if ran {
        eprintln!("ran on the hardware device: two waves that branch, meeting at their barrier");
    }
}

/// A program dispatched by a count of threads ([`counted_in_threads`]), two groups: a lane past
/// the count stores nothing, and the others count, OR and read through LDS only the lanes inside
/// it, each half on its own (ProjectLeonida/mandy #2662).
#[test]
fn a_program_counted_in_threads_runs_only_the_counted_lanes() {
    let shader = paired(&counted_in_threads());
    let limit = shader
        .user_data
        .iter()
        .find(|u| u.root == RootType::Other(super::USER_DISPATCH_THREADS_X))
        .expect("the count of threads")
        .index;
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(host) = device() else {
        return;
    };
    let (root, pso) = match host.compute_pipeline(&shader) {
        Ok(x) => x,
        Err(e)
            if std::env::var_os("VICTORY_REQUIRE_HW_GPU").is_none()
                && e.contains("maximum wave lane count") =>
        {
            eprintln!("the device does not take WaveSize(32) ({e}); not run");
            return;
        }
        Err(e) => {
            panic!("a device that takes waves of 32 must take the paired form's pipeline: {e}")
        }
    };
    for count in [0u32, 1, 16, 31, 32, 33, 45, 63, 64, 65, 96, 97, 127, 128] {
        let total = if count == 0 { 128 } else { count };
        let mut ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
        ud[limit as usize] = count;
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(0, Root::Constants(ud))],
                    views: &[View::RawUav(128 * 4)],
                    samplers: &[],
                    groups: [2, 1, 1],
                },
            )
            .unwrap_or_else(|e| panic!("dispatch of {count} threads failed: {e}"));
        for g in 0..2u32 {
            let active = total.saturating_sub(g * 64).min(64);
            let or = (0..active).fold(0u32, |acc, l| acc | 1 << (l >> 1));
            for l in 0..64u32 {
                let at = ((g * 64 + l) * 4) as usize;
                let got = &out[0][at..at + 4];
                if l >= active {
                    assert_eq!(
                        got, [0; 4],
                        "{count} threads, group {g}, lane {l} past the count"
                    );
                    continue;
                }
                assert_eq!(
                    got[0], active,
                    "{count} threads, group {g}, lane {l}: the count"
                );
                assert_eq!(
                    got[1], or,
                    "{count} threads, group {g}, lane {l}: the wave's OR"
                );
                assert_eq!(
                    got[3],
                    100 + l,
                    "{count} threads, group {g}, lane {l}: its own"
                );
                if (l ^ 32) < active {
                    assert_eq!(
                        got[2],
                        100 + (l ^ 32),
                        "{count} threads, group {g}, lane {l}: the partner's"
                    );
                }
            }
        }
    }
    eprintln!("ran on the hardware device: the lanes inside the count of threads alone");
}
