# Plan: the paired form for the reflections' refused programs (written before code, 2026-11-30)

Status (2026-12-01): built, behind `VICTORY_PAIRED_FOR=<hash prefix>[,...]` (unset: every program translates as
before, checked byte for byte against the base build over 572 lowerings). The two cheap checks are done:
- `7168dd78` broke nothing in the wave-wide form and has it now.
- The other two use only LDS operations the paired form takes.

Steps 1-3 and 5 are done, and step 4 was not needed. Not yet run:
- its GPU tests (no device here takes 32-lane waves; they run on one with
  `cargo test -p victory-shader --lib paired_tests -- --test-threads=1`);
- DXIL validation;
- the real programs: the playtest run `ssrpaired`.

**Session D (2026-11-30, `PLAYTEST-2026-11-30-5090.md`):** both programs took the paired form on the owner's PC
(`wave Some(32)`, nothing refused), and in the game they showed both of the wave-wide form's artefacts again,
with a mosaic of other textures on skin. Two different forms giving the same picture points away from the wave
translation, to what the programs read: texels nothing writes while the title's ray tracing is off (the run
`pairedmiss`). `VICTORY_PAIRED_FOR` stays unset by default.

The plan as written before the code follows.

## The problem
Three compute programs of the reflections run on the console as 64-lane waves, in groups of 64 that share LDS:
`71883e40620a567a` (the opaque temporal resolve, `CS_TemporalResolve2_Opaque_FrameStatistics`), `7168dd781ca7efb9` and
`34992f2b65a789a5`. NVIDIA's waves are 32 lanes.
- **Every form refuses them** (`confirmations/015`'s diagnostic) because a 64-lane group shares LDS, except the
  wave-wide form.
- **The wave-wide form wrote garbage into glossy surfaces on 11-28.** So they are in `WIDE_SKIP_DEFAULT` (`lower.rs`),
  untranslated, and their dispatches are dropped: those reflections are missing.

## Why not fix the wave-wide form
- Read in code: the wave-wide form already makes the two halves agree on every branch it lists.
  - Each half's answer goes to LDS, then a group barrier, then both read the OR (`lower.rs` `wave_wide`, the
    exchange).
  - `v_mbcnt`, `v_readlane`, `v_readfirstlane` and the mask as data are exchanged exactly.
- So the 11-28 garbage has another cause. Candidates, none shown:
  - the loop branches each host wave decides for itself (`WAVE-LOOPS`), which are right only if the LDS order
    analysis is right for these programs;
  - per-lane loops of unknown console meaning, which leave partial waves on NVIDIA;
  - `v_readlane`/`v_writelane` lane selects not wrapped to 6 bits.
- No targeted fix can be shown without the programs.

## The paired form
- **What it is:** mandy `d3d12/crates/leonida-shader/src/emit/paired.rs` (`8d300d783`, then `584e8e945` and
  `1411b6ca3`). Vice-Tay has a version too (`paired.rs`, `paired_fp32.rs`), with `71883e40` on its default list.
- **How it works:** one host thread runs console lanes n and n+32. Every instruction is lowered for each lane in turn,
  and every per-lane branch is decided for both lanes together, so no host wave diverges. Wave values ask the host wave
  for both lanes, and nothing crosses between waves through LDS. Group barriers come only before LDS accesses, in
  uniform flow.
- **What it covers:** every reason the diagnostic gave: LDS in a group of 64, shared LDS writes in lane-branch
  loops, LDS reads and writes in one region, the mask as data, `v_mbcnt`, `v_readlane`, `v_readfirstlane`.
- **What it refuses:**
  - returning LDS atomics (`ds_*_rtn`, `cmpst`, `wrxchg`), and LDS accesses other than 32-bit reads and writes;
  - descriptors chosen per lane, branches on a waterfall loop's scalars;
  - FP prefix sums, spilled programs, LDS over 32 KiB.
- **Its cost:** two lanes per thread doubles registers and code; Vice-Tay measured about 0.1 ms a frame for 28
  programs on an RTX 4090.

## Before any code: two checks on the owner's PC
1. **Which of the three the wave-wide form breaks:** the playtest runs `wide71883`, `wide7168d` and `wide34992` each
   give one of them the wave-wide form again, at glossy floors and windows.
   - If only one turns surfaces green, the other two can be taken off the skip list now (a one-line change), and the
     port is for one program only.
2. **Which LDS operations they use** (text only, from the `.cdxil` files 015 saved):
   `shader-info --disasm` piped to `grep -o 'ds_[a-z0-9_]*' | sort | uniq -c`. A returning atomic in the list means
   step 4 below is needed.

## Steps (each off by default: `VICTORY_PAIRED_FOR=<hash prefix>[,...]`)
1. **`crates/victory-shader/src/emit/lower/paired.rs`** from mandy, and the paired paths in `lower.rs`:
   - a lane state and the swap of the two lanes;
   - the constructor (no exchange, no split LDS, no pairs);
   - `run()` for both lanes' inputs and phis;
   - `mask_dword`, `scc_some`, `wave_wide`, `lane_bit`, the console thread and lane, `thread_id`;
   - `ds()` through `paired_lds`, keeping `lds_bounds()`;
   - `s_barrier` always waiting;
   - refused: per-lane descriptors, and non-wide per-lane branches at the exit;
   - `v_writelane` wrapped to 6 bits.
   - `bitcode.rs` gains `Cast::FpExt`.
   - Our `lower.rs` differs from mandy's by about 6,700 diff lines, so this is a port by hand.
2. **`emit/mod.rs`:** `paired()` tried first for named compute wave64 programs on 32-lane hosts. A 32-lane result is
   returned; otherwise the chain goes on unchanged. `WAVE64-PAIRED` lines are printed under `VICTORY_WAVE_WHY`.
3. **The shader key and the tool:**
   - `VICTORY_PAIRED_FOR` goes in `KEYED`;
   - `victory translate` names each program it translates (`emit::with_program`), so `--list` applies the skip list
     as the runtime does.
4. **Only if check 2 shows them:** returning LDS atomics (one host atomic per lane, lower lanes first) and wider or
   narrower LDS accesses.
5. **Tests:**
   - On Linux, through `emit()` with 32-lane hosts:
     - a shared LDS write in a lane loop;
     - LDS write then read of lane t^32 in an execz region;
     - masked `ds_min/max/add`;
     - `s_bcnt1`, `v_readfirstlane` and `v_mbcnt` after a loop that lanes leave apart;
     - `v_readlane` of lanes 37 and 101;
     - 8x8 thread ids;
     - an unsupported LDS op refused with the chain going on;
     - an unnamed program's DXIL byte-identical with the switch set.

     Each asserts `wave_size == Some(32)` and the group barriers.
   - On Windows, mandy's `paired_tests.rs`, skipped where no device takes 32-lane waves (WARP does not).
6. **On the owner's PC:**
   - `VICTORY_HOST_WAVE=32 VICTORY_WAVE_WHY=1 VICTORY_PAIRED_FOR=<the hashes> victory translate --list` on the
     saved programs should print `WAVE64-PAIRED ... wave Some(32)` for each, or the refusal that is left.
   - Then a playtest run `ssrpaired` at wet roads, polished floors and shop windows: reflections back, with no green
     floors and no glitter. The report should show fewer dropped draws and no "shader does not translate" for the
     three.

## Risks
- The port touches the translator's busiest code. Opt-in per program keeps the rest byte-identical (test 8).
- FP sums are added in the host's order (Vice-Tay replays the console's; mandy does not).
- Both forks ran it on Windows' own D3D12, not under vkd3d-proton.
