//! A cube array read on the host GPU (`VICTORY_CUBE_ARRAYS`, `lower/cube_array.rs`;
//! fork review 2026-12-02): the translation of a console program's reads of
//! face operands `8 × slice + face` reads that face of that cube of a
//! `TextureCubeArray` view, and its face count is 6 × the cubes.

use super::host::{Dispatch, Host, Root, View};
use super::intersect_tests::build_compute_shader;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use windows::Win32::Graphics::Direct3D12::*;

#[test]
fn cube_array_reads_read_their_face_of_their_cube() {
    if std::env::var_os("VICTORY_CUBE_ARRAYS").is_some_and(|v| v == "0") {
        eprintln!("VICTORY_CUBE_ARRAYS=0; skipped");
        return;
    }
    const SIZE: u32 = 4;
    const CUBES: u32 = 3;
    let mut words = vec![
        0xBE81_0380,
        0xBE83_0380, // s1, s3 = 0 (upper halves of the tables)
        0xF40C_0400,
        0xFA00_0000, // cube-array SRV to s[16:23] from s[0:1]
        0xF408_0300,
        0xFA00_0020, // raw output UAV to s[12:15] from s[0:1]+32
        0xF408_0601,
        0xFA00_0000, // sampler to s[24:27] from s[2:3]
        0x7E1E_0280, // v15 = 0 for output byte offsets
    ];
    // image_sample_lz at the centre of each face of each cube: v0 = s,
    // v1 = t, v2 = 8 × cube + face; the red channel to v10, stored at 4 × n.
    let mut n = 0;
    for cube in 0..CUBES {
        for face in 0..6 {
            for (reg, value) in [1.5f32, 1.5, (8 * cube + face) as f32]
                .into_iter()
                .enumerate()
            {
                words.extend([0x7E00_02FF | ((reg as u32) << 17), value.to_bits()]);
            }
            words.extend([0xF09C_0118, 0x00C4_0A00]);
            words.extend([0xE070_1000 | (n * 4), 0x8003_0A0F]);
            n += 1;
        }
    }
    // image_get_resinfo v10, v0 (level 0), s[16:23] dmask:4 (the face count).
    words.extend([0x7E00_0280, 0xF038_0418, 0x0004_0A00]);
    words.extend([0xE070_1000 | (n * 4), 0x8003_0A0F]);
    words.push(0xBF81_0000); // s_endpgm
    let table = |slot, user_data| RootParam {
        root: RootType::Table,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data,
        slot,
    };
    let range = |kind, at, words, slot, user_data| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords: at,
        lower_bound: 0,
        stride: 0,
        dwords: words,
        user_data,
        slot,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![table(0, 0), table(1, 2)],
        used: vec![
            range(ResourceType::Srv, 0, 8, 0, 0),
            range(ResourceType::Uav, 8, 4, 0, 0),
            range(ResourceType::Sampler, 0, 4, 1, 2),
        ],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 3 << 1,
            threads: [1, 1, 1],
        }),
        code: words.into_iter().flat_map(u32::to_le_bytes).collect(),
    };
    let (shader, _) = build_compute_shader(&native).unwrap();
    // Every texel of face f of cube c reads 10 × c + f.
    let texels: Vec<_> = (0..CUBES * 6)
        .flat_map(|layer| {
            std::iter::repeat_n(
                [(10 * (layer / 6) + layer % 6) as f32; 4],
                (SIZE * SIZE) as usize,
            )
        })
        .collect();
    let sampler = D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxLOD: f32::MAX,
        MaxAnisotropy: 1,
        ..Default::default()
    };
    for (name, warp) in [("WARP", true), ("hardware", false)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {name} device; skipped");
            continue;
        };
        let (root, pso) = host.compute_pipeline(&shader).unwrap();
        let out = host
            .dispatch(
                &root,
                &pso,
                &Dispatch {
                    roots: vec![(
                        0,
                        Root::Constants(vec![0; shader.user_data_dwords() as usize]),
                    )],
                    views: &[View::CubeArray(SIZE, CUBES, &texels), View::RawUav(n + 1)],
                    samplers: &[sampler],
                    groups: [1, 1, 1],
                },
            )
            .unwrap();
        let read: Vec<_> = out[0][..n as usize]
            .iter()
            .copied()
            .map(f32::from_bits)
            .collect();
        let expected: Vec<_> = (0..CUBES)
            .flat_map(|c| (0..6).map(move |f| (10 * c + f) as f32))
            .collect();
        assert_eq!(read, expected, "{name}");
        assert_eq!(out[0][n as usize], 6 * CUBES, "{name}: the face count");
    }
}
