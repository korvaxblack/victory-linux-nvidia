# Sweep of every source fork, 2026-12-01: everything that could make it faster or look better

Read-only reviewers went through every commit since the last sweep (2026-11-29 12:00 UTC) in each source. Their
claims of "ours / not ours" were made by reading our tree at `34916a3f`, not by git ancestry. Every number below is
the source's own, on its own hardware, mostly under Windows. None was measured under Proton here unless it says so.

## The sources
| Source | New commits read | Notes |
|---|---|---|
| trustno1-coder/VIctory-NVIDIA (our upstream) | 490 (256 not merges) | The parked sync stays parked; fixes are taken one by one |
| ProjectLeonida/mandy | 512 (~110 not merges), plus PRs #2660 and #2662 merged with older dates | The busiest source; our paired form and NaN-scrub corrections came from it |
| TaynanGT/Vice-Tay | 144, plus 3 fix branches | Its main was rebuilt on upstream on 11-30 |
| Kemerd/Broadside-RT | 73 | Native ray tracing work; 27.4 fps with it on, 35.5 off, on an RTX 5090 at 1440p |
| readmet3xt-lab/foxhound | 60 | |
| XaviFortes/VIctory-RDNA | 12 | |
| ReTerryDavis/ReVIctory | 9 | |
| Marvisak/VIctory, Cyphco/VIctory-RTX3090, rorodev6/megafork, ai2n-dev/VIctory-NVIDIA, anoyarou/VIctory-RDNA4-linux | 0 | |

## Checked against our measurements (session E, RTX 5090 eGPU at the boat)
- **The alias copies are worth fixing:** 7.05 ms of the card's 27.9 ms of commands, 80 a frame. Upstream counted the
  same (81 a frame, 8.4 ms). mandy's copies were only 1.6 ms of its card time, and its cast saved 1.3-1.7 ms. So ours
  may save more.
- **The water light fix (foxhound 84c55140) is probably not for our boat:** its programs (`6f225b641c5b0708`,
  `5dc3b25986622949`) cost 8.5 ms only on water tiles that hold local lights. Neither is in our heaviest list, where
  the top program is 1.23 ms. The run `waterlight0` settles it with no code.
- **The exact host float forms (foxhound 9b11fac5) target programs not in our boat list** (`1ac5f63486c4698b`,
  `48e74d16cbfa45e3`, a night city drive). It gained in 2 of 4 of their replays. It is in the batch behind a switch.
  It may show more in a night scene than at the boat.
- **The pipeline library may never be compacted on Linux.** `rebuild()` passes an empty Rust slice, whose pointer is
  never null; foxhound found vkd3d-proton refuses that. Session F's grep for "host pipeline library not rebuilt"
  confirms it. The fix is in the batch.

## In the batch (branch `batch/forks-2026-12-01`)
Four ports, each in its own branch, merged here; every item has tests. The translator items change the shader key, so
the batch needs one new preload.

- **On by default:** fixes. Each translator fix has a switch that restores the old form, kept for a run that shows
  what it changed.
- **Off by default:** speed changes. Each is a switch with a playtest run of its own, and becomes the default after
  one winning run with the picture fine (the owner's rule).

**The translator (needs the new preload)**
| Change | Source | Switch, default | Run |
|---|---|---|---|
| Test-only files left out of the translator fingerprint: fewer preloads after this one | Vice-Tay 99a66463, mandy aec6998a9 | always | — |
| A skip around a loop stays only where lanes reach the scalars; ordinary loops keep their 32-lane forms ("cannot swim, boats sink") | upstream 73472599 | `VICTORY_LOOP_SKIP_LANES`, on | — |
| A packed word written to all four channels stored as an integer (R9G9B9E5 words zeroed as NaN: black splotches) | upstream 033c372c | `VICTORY_PACKED_STORE`, on | — |
| Shadow rays blocked while no ray-tracing structures are built (a grid of white dots in shade) | upstream 8e53c2c5 | on; `VICTORY_SHADOW_RAYS_LIT=1` restores | `shadowlit` |
| NaN tests on the bits (NVIDIA's compiler folds float-compare NaN guards: growing black blocks) | mandy a4fcebbf1 | `VICTORY_NAN_EXACT`, on | — |
| 1-D groups' console base from the flat id; whole-wave sections after an unmatched saveexec | mandy 903e3731e, 709a6bbb1 | `VICTORY_WAVE_BASE_FLAT`, `VICTORY_WAVE_SECTIONS_PAST`, on | — |
| Saturating float-to-int conversions; the shift-adds' carry in SCC | mandy 1341d658b (Broadside-RT 46f85d80 the same) | `VICTORY_CVT_SATURATE`, `VICTORY_LSHL_ADD_SCC`, on | — |
| Programs writing only through global stores get the UAV fence at group barriers | VIctory-RDNA 7bc31e7 | `VICTORY_UAV_FENCE_GLOBAL`, on | `fenceglobal0` |
| Max, min, med3 and the legacy multiply as plain host operations on NVIDIA | foxhound 9b11fac5 | `VICTORY_HOST_FLOAT`, off | `hostfloat` |
| Float min and max with a non-zero constant, med3 of constants, in shorter code with the same bits | mandy 52db6f8d4 | `VICTORY_MINMAX_NONZERO`, `VICTORY_MED3_CLAMP`, off | `floatshort` |
| The paired form exact in more of the console's code: wider and narrower LDS accesses, returning atomics, fixed-lane reads, spilled programs, partial groups, groups of several waves | mandy #2662, 0bc6e21a1, 9899a9801 | by name (`VICTORY_PAIRED_FOR`) | `ssrpaired` |
| LDS subtracts as compare-exchange loops (the same result) | mandy 9899a9801 | always | — |
| `VICTORY_PAIRED_FOR` keys only the programs it names, so a change of the list translates those alone | mandy | always | — |
| Raw twins that do not begin on 16 bytes kept with a bias, not made null (distant trees) | mandy 1bb188cf5, de66085aa | `VICTORY_TWIN_BIAS`, off | `twinbias` |

**The card (no preload)**
| Change | Source | Switch, default | Run |
|---|---|---|---|
| Alias copy layouts made again when the texture at a view's address changes format or levels (lists failed to close) | upstream 2a637617 | always | — |
| Alias copies texture to texture in one copy, no buffer between | upstream 1ef976c3 | `VICTORY_ALIAS_DIRECT`, off | `aliasdirect` |
| The R9G9B9E5 views read straight from the R32 texture through castable formats: no copy | mandy #2660 (d9a75eb8f, fdfe5ccbf, 8aaf91fd9) | `VICTORY_ALIAS_CAST`, off | `aliascast` |
| The layer's own lists timed on the card: sends, compares, preludes, present | mandy 281280d3f | `VICTORY_OWN_STAMPS`, off (diagnostics) | `ownstamps` |
| Depth twins made at first use, so no depth-to-twin sync is skipped (blocks of stale content) | upstream 4ffb47bb | on; `VICTORY_LAZY_TWINS=1` restores | `lazytwins` |
| The dead render-target sweep lets a host copy go only when its whole range is unmapped | Broadside-RT 61df6b30, 01a8414a | always | — |
| A pipeline a frame waits for jumps the making queue; a wait budget never moves backward | mandy ffd3681b2, 233602088 | on; `VICTORY_PIPELINE_AWAITED=0` restores | `awaited0` |

**The processor, the pipeline library and audio (no preload)**
| Change | Source | Switch, default | Run |
|---|---|---|---|
| Write-watch askings the kernel refuses not asked again for 64 frames; read-only view memory not asked | upstream b36fff9e, 897b0f92 | `VICTORY_REFUSED_KEEP`, off | `refusedkeep` |
| A submission guards its refreshed view ranges in one go | foxhound 8ecf5ab5 | `VICTORY_GUARD_BATCH`, off | `guardbatch` |
| Written pages go up by the 4 KiB blocks that changed | mandy 6d0ba44f0, d920d850d | `VICTORY_TAKE_BLOCKS`, off | `takeblocks` |
| A refresh job does its nested copies in place | VIctory-RDNA 69ebdaf | `VICTORY_WIDE_NESTED`, off | `widenested` |
| Quiet guarded textures hashed one turn in 16 | mandy b8bd37111 | `VICTORY_TEXTURE_HASH_BACKOFF`, off | `hashbackoff` |
| Ranges already compared not read again | upstream 8ab3c034, 7ada6b27 | `VICTORY_RANGE_MEMO`, off | `rangememo` |
| The rebuilt pipeline library asked for with a null blob (an empty Rust slice's pointer is never null; vkd3d-proton refused it, so the library was never compacted) | ours; foxhound 06fd9b5c found it | always | — |
| No host pipeline library, for a run | Vice-Tay d9d53e70 | `VICTORY_LIBRARY`, kept (1) | `library0` |
| A failed rename keeps the saved pipelines counted; one save at a time | Vice-Tay e9b0d0e0 | always | — |
| One condition variable per pending pipeline, not one waking every waiter | Vice-Tay 59c47e63 | always | — |
| The XMA decoder at the helpers' priority (+1); it was starved, and the audio stuttered | upstream 867a1534 | `VICTORY_XMA_PRIORITY`, 1 (0 = before) | — |
| XMA and Opus decoders keep their buffers | Vice-Tay 6cc88412 | always | — |
| XMemFreeDefault's 32-bit path tells the GPU side | mandy 1341d658b | always | — |

**Known risks**
- `VICTORY_ALIAS_CAST` needs `ID3D12Device10`, enhanced barriers and relaxed format casting from vkd3d-proton; the
  report line "alias cast offered" says. Views a shader picks by computed index are not covered by its fallback, as
  in mandy.
- The paired form's fence between lanes of one host wave in a branching group of several waves was tested by mandy
  on Windows D3D12 only.
- `VICTORY_TWIN_BIAS` is measured on an RX 6800 only.
- Found while porting, not changed: the main idle sweep's `mapped_bytes` answers "nothing mapped" when neither end
  page is mapped, even with pages mapped between.
- The translator's file was 8 KB over the policy's per-file limit once all four ports were merged. The handle
  lowering moved whole into `emit/lower/handles.rs`.

## Runs that need no code
- `cardall` (`VICTORY_CARD_ALL=1`): every title buffer gets a card copy, not only those of 64 KiB and up. It is part of
  upstream's 11-30 benchmark set (15.7 → 17.4-18.4 fps, dips 8.8-10 → 12.7-15.7, with other switches).
- `waterlight0` (`VICTORY_WATER_LIGHT=0`): upstream's default on NVIDIA since 11-29 leaves the water's two tiled
  light programs out (dark tiles; 5-15 ms a frame there). The water looks darker and bluer.
- `samplemask0` (exists): Broadside-RT turned the sample-mask path off by default because single objects came and went
  as the camera moved. That may be our distant trees popping.
- List threads: mandy found 6 faster than 8 on a 6-core CPU (-0.8 to -0.9 ms). Ours is `VICTORY_THIN_THREADS`
  (8 by default, `list/thin.rs:459`). Our 5090 PC has 32 threads, so it is for the collaborator's PC first.

## Later, ranked (not in tonight's batch)
**The card's time**
1. Barriers folded (upstream `UAV_FOLD`, `WAIT_SHARE` and `QUIET_WAITS`: 94282db7, 8005d38d, ccf92026, 432bca45).
   - One call's UAV barriers become one, dropped when nothing wrote since the last full wait, and one of the title's
     full waits is dropped when only bindings changed.
   - Upstream's default since 11-30. About 300-400 lines.
   - Wait for `VICTORY_OWN_STAMPS` to show how much of the untimed 15 ms is barriers. mandy measured about 2,000
     barrier waits under 2 ms of its card.
2. Compares batched into one dispatch per resource (foxhound 40b7f157, `VICTORY_CARD_BATCH`): compares took 5.3 ms
   of card time there, mandy 3.4-4.7 ms. About 660 lines. Wait for `OWN_STAMPS`.
3. A fault sink in card memory once 2,048 faults are reached (ReVIctory 925ac0a3): fault stores stop crossing the
   bus, which matters on an eGPU. About 80 lines.
4. Clustered `global_load`s with one lookup and 16-byte loads (ReVIctory 925ac0a3): about 300 lines, translator.
5. Constants read from the card's copy (Broadside-RT 46f85d80, `VICTORY_PORT_CBV_CARD`): eGPU-relevant, no evidence.

**The processor (the collaborator's PC first)**
1. mandy's submit-thread passes: `COPY_SCOPED` (-0.8 ms frame, -1.1 ms submitting thread on NVIDIA), `ENTRY_ONCE`
   (-0.55 to -1.59 ms), `KEEP_BY_LIST` and `CLOSED_AHEAD` (-0.4 to -1.3 ms). About 200 lines each, medium risk (stale
   views).
2. mandy's heap spans indexed as slots change (d367675c7, 2a1e66b15; -1.6 ms) and the texture queue kept by due
   frame (716fc15d7; 4.64 → 3.40 ms). About 470 and 90 lines.
3. Upstream `RANGE_MEMO` (8ab3c034, 7ada6b27): about 60 MB a frame read again for nothing. About 150 lines. (In the
   batch if the CPU port finished it.)
4. Upstream `LAND_CAPTURE` (7addcfc7): relay fetch waits 34-38 ms → 0 on an RTX 3080. It needs `CardShared` first.
5. Buffer copies made outside the `BUFFERS` write lock (ReVIctory 3e5cb1d4): lock waits 7.48 ms → 0 on an RX 9070 XT.
   About 60 lines, medium race risk.
6. Prepare the next submission while one is sent (foxhound `VICTORY_SUBMIT_SPLIT`): 53.1 → 50.5 ms on an RTX 4090,
   about 650 lines, high risk.
7. Smaller: in-place `join_ranges` (foxhound c4a74c18), the refresh helper count worked out once (foxhound
   f00857a4), and ReVIctory's draw-memo key (late lists 35 → 0-1.6 a frame).

**The picture**
1. Writes through one mapping marked changed for every view heap that shows the same bytes (Vice-Tay branch
   `fix/refresh-aliased-texture-writes`): a guess for missing assets. About 200 lines.
2. Refreshes that cross another copy's flight mended on the card (mandy `CROSS_COPY`): torn cars and people.
   +1.6 ms on the submitting thread. About 450 lines.
3. ReVIctory's ray-tracing-off stand-ins for glass, water and ray-miss reflections (b1d65e8b, 81a5b56a). HLSL only,
   large, tuned on AMD.
4. Image stores keep infinities under the NaN scrub (mandy b8bd37111, `NAN_SCRUB_STORE_INF`): a black disc toward
   the sun on the water. About 50 lines, translator.
5. Vice-Tay's retry for programs refused with `MASK_ELSEWHERE` (0145ae9d). About 220 lines, translator. It does not
   cover the two reflection programs.

**Preload time**
1. Pipelines remembered by content (upstream dc31a059, c85cc7dd): a translator change remakes only the pipelines it
   changed. A full remake was 33.7 minutes on an RTX 4090. About 400 lines.
2. A finer translator fingerprint that ignores comments and unrelated `Cargo.lock` lines (Broadside-RT 46f85d80,
   about 560 lines). The batch already leaves test files out.
3. Translator speed (mandy 986771506 and others, -12 % of the translate step; Broadside-RT ee3967ac, 7a545e90).
4. The launcher noticing a driver shader cache emptied since the preload (mandy 8d48f1923): up to 480 ms a frame
   otherwise.

**Memory** (Broadside-RT 3e845bf9, 6fb58575, caa35a8a): a cap on PC memory, card refusals pausing texture passes,
and a guard counting commit and pagefile. These are for 16 GB PCs first.

## Not for us, and why
- Native hardware ray tracing (upstream `VICTORY_HW_RT`, about 14,000 lines; Broadside-RT's bundle; Vice-Tay's,
  reverted after device losses): device losses, and slower than ray tracing off.
- mandy's dynamic resolution 1080-1440 (-13 % frame there): our 1440p run showed pixels are not the 5090's limit.
- AMD-only, Windows-only, launcher UI, README and CI changes; mandy's old C++ runtime and tools.
- Upstream's tree-flashing fix 1b4b6cd4 restores code upstream itself had reverted (#479); it does not map onto ours as
  it is. To check later whether ours lacks the idle list trimming it restores.
- Narrower UAV barriers (upstream #2360, #2606): vkd3d-proton makes every UAV barrier global.
- Copies at their place back to COMMON (Vice-Tay 6ca29bc1, mandy 71282aca7): debug-layer messages only, and about 29
  more barriers a frame.
