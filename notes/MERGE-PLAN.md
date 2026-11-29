# Combined fork: merge plan (handoff for the merge model)

Inputs: `BRIEF.md` (goals), and the four deep dives `VIctory-NVIDIA.md`, `VIctory-RTX3090.md`,
`VIctory-RDNA4-linux.md`, `victory-nvidia-megafork.md`. Section references like "NV §4.6" point into those.
Every commit hash below was named in those notes; re-check each against the code before applying.

## 1. Goals (from the user; do not drift)
1. User's own Xbox Series build; **no game files, code bytes or assets in the repo** (that also rules out RTX3090's
   `submit_merge.rs`, which embeds raw title bytes).
2. Arch Linux, **Proton + vkd3d-proton + DXVK's dxgi + dxvk-nvapi** (confirmed required: the layer is a Windows PE and
   `run()` refuses other targets, NV §0).
3. NVIDIA RTX 30 / 40 / 50 on the proprietary driver (user's card: RTX 5090).
4. DualSense.
5. Correct shaders, no missing draws, minimal stutter.
6. ≥30 fps floor, 60 target, 120 stretch.
7. Lowest RAM and VRAM.
8. Single player.

## 2. Ground truth that shapes everything
- **Lineage.** All three code lines start from one identical tree (`e23ba0d`; = RDNA4 base `0a43566532` = NV
  `aebe5a06`). NV merge `4db42779` (11-26) kept the foxhound tree only. Live NV (`d4b5d51`) and RTX3090 are on the
  foxhound line. RDNA4-linux and the megafork are on the discarded old line.
- **Bottleneck everywhere:** the CPU, specifically the one thread that prepares and submits GPU work. Examples:
  - RTX 5070 under megafork: 34 ms CPU vs 4.6 ms GPU.
  - 9070 XT under RDNA4: about 43 of 52 ms is preparing.
  - Under Wine, the single memory lock adds about 40 ms of guard waits per frame, summed over threads (RDNA4 §4.5).
- **Best measured numbers today** (docs-only, Windows unless noted):
  - RTX 5080, 1440p, DLSS Performance: about 35 fps.
  - RTX 5090 D, 4K, DLSS Balanced: about 20 fps rendered, 72-87 fps shown with FG 4x.
  - RDNA4 on Linux: 12-21 fps.
  - RTX3090's "21.9 fps on a 5090" has no method behind it.
  - **First measured NVIDIA + Proton gameplay number** (collaborator, 2026-11-29): **219.8 ms median at 4,356
    draws** (about 4.5 fps).
    - Setup: Series S profile, RTX 5060 Ti on PCIe Gen3 x8, Proton GE 10-34, vkd3d-proton master.
    - Tree: RTX3090 snapshot + their own `53fedb9`.
    - Breakdown of a 290 ms frame: 143-178 ms "lists' steps", 137 ms write-watch askings, 36-60 ms guard wait,
      54-75 ms protection changes.
    - RTX3090's whole "fast" switch bundle on that box: **3.7-6.2 s per frame**. Bundles are not to be trusted on
      Linux; one switch per measurement.
- **Memory:**
  - RAM: 26-34 GiB commit on Windows, 14-16 GB resident on Linux, growing with play time; root cause unknown.
  - VRAM: fills to the budget by design.
  - Cause: up to three copies of GPU-visible title memory (title RAM, host copy, VRAM card copy, plus "before" twins).
- **Honest expectation:** the 30 fps floor on a 5090 is plausible after phases 2-4. 60 fps needs real
  submit-thread work. 120 fps is realistic only with DLSS FG on RTX 40/50. On RTX 30, FG means FSR3 FG at 2x, so
  roughly 60.

## 3. Base decision
**State (2026-11-29):** the owner accepted VIctory-NVIDIA as the base; collaborator confirmation is pending in
`confirmations/`.

**Base = VIctory-NVIDIA `d4b5d51` (foxhound line).** It is the only tree with:
- DLSS SR, DLSS FG 2x-6x and Reflex via Streamline;
- the frame-interval uncap (`frame_rate.rs`, PR #269);
- native DualSense HID input (`gameinput/playstation.rs`);
- the VRAM budget and eviction controls;
- the vkd3d-proton pipeline-library fix (`d9377769`);
- the full NVIDIA wave32 stack (retry ladder, LDS prover);
- the NVIDIA 1M-view descriptor handling;
- the F3 frame meter (p50/p95/p99).

Do **not** merge the megafork or RDNA4 branches with git. Port their commits as patches:
- A 3-way merge from the megafork base reads as NV deleting files (NV §9).
- RDNA4 picks were already simulated with `git merge-tree` (RDNA4 §9 tables give clean/conflict per commit and
  target).

## 4. Working rules for the merge
1. **One logical change per commit.** The message gives the source fork and commit, why it is taken, and how it was
   checked.
2. **Every ported behaviour lands behind a `VICTORY_*` switch, default off,** unless it is a pure bug fix. Change the
   default only after a measured A/B on the user's 5090 (see §6).
3. **Never change two performance switches in one measurement.**
4. **Correctness before speed.** A perf change that drops draws or changes the picture is rejected. Use the existing
   `_CHECK` modes (RTX3090 submit package, NV `CARD_*`).
5. **Strip Windows-only launch paths from the Linux flow; don't delete them.** That means PowerShell, `.cmd` and the
   Agility fetch. Keep Windows builds working so RTX 30/40/50 Windows users can still run it.
6. **Per change:** state the hypothesis, the expected gain, and the measurement that would prove it. No
   trial-and-error flipping of switches.

## 5. Phases

### Phase 0: repo, Linux launch, measurement (before any porting)
**0.1 Repo.** Start from NV `d4b5d51`:
- Keep upstream remotes for NV, RTX3090, RDNA4 and Marvisak (for later cherry-picks).
- Add `notes/` (these files).
- Keep NV's asset policy and the `bcpack-tables.bin` exception (verified plain data, megafork §8).

**0.2 Linux launcher** (`scripts/linux/play.sh`, new; modelled on RDNA4's `play.sh` and NV's
`docs/linux-proton.md`/umu path, with the RADV parts removed):
- Run through `umu-run` / the `proton` script, not Proton's `wine` binary directly. Running `wine` directly makes
  `PROTON_*` options do nothing (RDNA4 §4.2).
- Set `PROTON_ENABLE_NVAPI=1` and DXVK `dxgi.hideNvidiaGpu = False`. Otherwise:
  - the card reports as AMD;
  - `indirect::amd()` flips;
  - DLSS/FG detection, which matches the adapter name, fails (RDNA4 §4.2, NV `streamline.rs:682`).
- Pin a known-good Proton: Proton Experimental 11.0-20261123b worked; proton-cachyos 11.0-20261015 crashed in
  NVIDIA's compiler (megafork §10 Q12).
- Choose the input route per launch:
  - **default:** NV's HID DualSense with hidraw enabled;
  - **fallback:** RDNA4's SDL route (`SDL_JOYSTICK_HIDAPI=1 PROTON_DISABLE_HIDRAW=1`).
  - The two are mutually exclusive (RDNA4 §4.3).
- Provide DLSS/FSR DLLs without PowerShell: a bash fetch with hash pinning, plus a documented manual path.

**0.2b Proton build choice (from `Vice-Tay.md`):** the first Linux step needs no code.
- **The view-tree wineserver.** Vice-Tay `70ac49d8` adds `linux/wineserver/view-tree.patch` (verified: 165 lines,
  `server/mapping.c`). It puts wineserver's views in a red-black tree instead of a list searched from the front.
  - Claimed: one RTX 5080, Series S, 2.7-4 fps → about 20 fps. README only: no logs, no run length.
  - GE master carries an equivalent patch (em-fixups `0078`): 140 → 42 µs per map+unmap at 20k views.
- **One switch can test both no-code fixes.** A GE-Proton 11 build is Wine-11-based, so it should also contain MR
  7871 (UFFD write-watch).
  - Correction (2026-11-29): GE-Proton10-34's Wine has that write watch already (`STATUS.md` fact 2), so this
    step separates the view tree, not MR 7871. On GE 10, `WINE_DISABLE_KERNEL_WRITEWATCH=1` shows what it is worth.
  - Step 1: collaborator's baseline on stock GE 10-34 → stock GE-Proton11 → GE-Proton11 + view-tree.
  - That separates the MR 7871 effect from the view-tree effect.
- **Overlap with RDNA4's `WINE_MAP`.** Both attack wineserver's view-list walk under `virtual_mutex`. Measure the
  view-tree first; `WINE_MAP` may then be worth less.
- **Expect a smaller gain on NV.** Its launcher sets `VICTORY_SOFT_VIEWS=copies`, which already avoids many host
  views.
- **Launcher caveat.** Vice-Tay's `play.sh` says `proton run` exits 1 for victory.exe, so it runs `wine` directly.
  If that holds, enable NVAPI by hand rather than via `PROTON_ENABLE_NVAPI`:
  - `DXVK_ENABLE_NVAPI=1`;
  - dxvk-nvapi's `nvapi64.dll` in the prefix;
  - `dxgi.hideNvidiaGpu = False`;
  - the NVIDIA `nvngx` DLLs.
  - Check `umu-run` first.

**0.3 Blocking checks on the user's machine** (unmodified base; each check is one short run):

| # | Check | Pass signal | If it fails |
|---|---|---|---|
| a | Internal HLSL with `[RootSignature]` compiles under Proton | no "no argument clamp" in log (`indirect.rs:251`) | install native `d3dcompiler_47` in the prefix (RDNA4 did) |
| b | Adapter reported as NVIDIA "RTX 5090" | adapter log line | nvapi / dxvk.conf fix above |
| c | Streamline loads, `victory upscaler-check --device --present` passes; `WinVerifyTrust` OK under Wine | DLSS active | investigate wintrust; else FSR path |
| d | Pipeline library persists across runs (`d9377769`) | second run loads much faster | debug library.rs |
| e | DualSense: buttons, sticks, rumble | in-game | SDL fallback |
| f | Wave64 leftovers on 32-lane host: `VICTORY_HOST_WAVE=32 VICTORY_WAVE_WHY=1 victory translate --warm` | count of programs still WaveSize(64) | drives phase 3 |
| g | Faces animate on NV base | visual | port halves/#114 (phase 3) |
| i | Stock vs view-tree wineserver (and GE 10 vs GE 11) on the same baseline | frame time, asks, guard wait, protections | pin the faster build |
| h | `libnvidia-gpucomp` illegal-instruction crash on two compute shaders (NV linux doc) | no crash | pin driver/Proton; guard 0xc000001d |

**0.4 Measurement harness** (the profiler the user asked for). The full tool stack and code additions are in
`PROFILING.md`. Build on what exists (each note's §11):
- **Fixed scenes:** one save, and five positions or paths. Indoor standing, indoor walking with camera turns,
  driving, outdoor standing, busy street. Each run is 60 s, after a fixed warm-up.
- **Release-build frame log:** per-frame CSV with:
  - frame time;
  - submit-thread split (record / refresh / land / send);
  - GPU busy;
  - draws issued vs dropped, by reason (RTX3090 §11 lists this as a gap);
  - pipeline compiles this frame;
  - RAM commit and resident;
  - VRAM by category (textures, card buffers, twins, upload, staging, pipelines, other).
  - Extend NV's frame line and `VICTORY_POOL_STATS`. It must be cheap enough to leave on.
- **Wine counters:** write-watch faults, `NtProtectVirtualMemory` calls, and guard wait time. This attributes the
  Wine overhead (NV §10 Q3, RDNA4 §11).
- **Tracy zones** (`tracy-client`) behind a cargo feature for deep dives. Nsight Systems / Nsight Graphics on the
  Vulkan side. Frame record/replay from the diag build for GPU-only iteration.
- **Borrow from ai2n-dev:**
  - `frametrace.rs` (`VICTORY_FRAMETIME` per-frame CSV): trivial.
  - `memstat.rs`: a ledger that subtracts a resource's bytes when D3D12 destroys it; rework, for RAM/VRAM by category.
  - For GPU timing, un-gate NV's own `host/spans.rs` (ai2n `cardmeter.rs` as a reference only).
- **Long-session memory:** a 30-minute RSS/commit/VRAM log at 10 s intervals, for the growth leak (RDNA4 §10 Q9).
- **Output:** `bench/` scripts producing a summary per scene (median, p95, p99, peak RAM, peak VRAM) and an A/B
  compare tool.
- **Baseline:** record the unmodified base on the 5090 at 1440p DLSS Quality, both FG off and FG on. Every later
  change is judged against this.

### Phase 1: low-risk correctness and VRAM fixes (small, mostly clean)
| Item | Source | Effort onto NV | Why |
|---|---|---|---|
| Constant table starts after instructions | upstream Marvisak `e04c078` (#2143) → `emit/lower.rs:2464-2505` | hand-port, small | multi-GB NVIDIA VRAM reservation under vkd3d-proton (verified missing in NV) |
| s_wqm killed lanes | RDNA4 `d8d7473e` (+`2c5625dc`, `d7bab7e2`) | clean | sparkling glass |
| Indirect mesh (X,1,1) | RDNA4 `9c9a05de` (NV PR #996) | clean | missing mesh draws |
| Translator ops | RTX3090 eleboucher `dd2ef36d`, `9550f5a2`, `888e8e8a`, `67338cdc`, `42b4483a`, `9d67e9aa`, `10f05b10`; Cyphco `2cc4ffc1`, `c6c866e8` | small, hand | shader correctness |
| Class-7 memory query placeholder | RDNA4 `fa54da36` | clean | Wine compat |
| Own memcpy (`rep movsb`) | RDNA4 `33ca7a18` | one-line conflict | Wine perf |
| Wine-safe stack walks and recorder | RDNA4 `6e49fd63`, `acbeb30b`, `f4bfa5b9` | clean | diagnostics under Wine |
| `VICTORY_CLAMP_SYNC` (switch) | RDNA4 `ad0846c0` | clean | narrower barriers; A/B on NVIDIA |
| `VICTORY_JOIN_PARTS_DRAWS` (switch) | RDNA4 `25d81d06` | clean | |
| PlayStation button prompts | RDNA4 `6fe9d73f`, `9c30b492` | Cargo.lock only | DualSense goal; first check whether the Xbox build contains PS glyphs (NV §10 Q6) |
| Upstream shader fixes | Marvisak #2468, #2306, #2395, #2484, #2462, #2449, #2286, #2301 | hand-port each | NV §9 MAYBE; structurisers diverged. **Outcome:** #2301 and #2449 ported (phase 1c); #2395 ported (POPS seed); the #2306 bug is absent here (regression test added); #2468 and #2484 have no target here (no `dead_on_edge`; no shader-side dirty bitmap); #2462 superseded by NV `target_format`; #2286 not applicable |
| `s_wqm_b32/b64` as value op, `v_cvt_pknorm_{i16,u16}_f16` | ai2n `2ccde7f6` | small rework | only if the shader census shows them refused |
| f16 round-to-nearest-even and denormals; upstream #2493 | Marvisak `77053a0`, `f3578e38` | hand-port from upstream | NV still uses host rounding. **Scheduled after phase 2:** 842 lines over 9 files; its discard half overlaps the s_wqm port; the rest (f16 RNE, denormal flush in min/max/select, med3, signed zeros, FMA probe) is accuracy, not speed |
| Vice-Tay shader and Wine fixes | loop-latch canonicalisation `80583441` (conflicts only on the translator version; replaces RDNA4's `SINGLE_LATCH`); fused legacy multiply-add `8f40c451`; composer root signature in code; `#351`; upstream #2154 and #573; placeholder bitset `fcded4eb` (avoids about 13.7k `VirtualQuery`/frame under Wine; pick it or RDNA4 `fa54da36`, not both) | small | `Vice-Tay.md` §9 |
| FidelityFX jitter-phase-count guard | Kemerd/RTX3090 Hinton `e0850f13` (`fidelityfx.rs` part only) | applies cleanly to NV | fixes a title divide-by-zero crash |
| `CalculateLOD` coordinates on array textures | Kemerd/RTX3090 swarm `7526692f` | applies cleanly | fixes a DXIL validation failure (refused shaders) |
| **`VICTORY_BVH_MISS` for RTX3090-based trees** | NV (default on, `play.rs`), megafork `emit/intersect.rs` | NV already has it; the collaborator's RTX3090 tree has **no** `BVH_MISS` (verified) | without it, the title's ray walks read unbuilt memory even with RT off: about 10 ms/frame plus hang risk (megafork). Never put RTX3090's fast-set `MEMORY_*`, `MEMORY_FAULT_PAGES=40000` or `BUFFER_FAULTS=1` in the Linux launcher |
| Title watchdog disarm (`VICTORY_NO_WATCHDOG`) | megafork `crates/victory-loader/src/hooks.rs:16-60` (`afd84de1`); lost from NV in the foxhound move | port; build-hash keyed (only build 1.0.2.1 `b99f876b…` today), needs RVAs for other builds | the title kills itself when its main thread stalls about 30 s. Multi-second frames and long first loads under Proton can trigger it |
| `SINGLE_LATCH` | RDNA4 `43e29081` | skip if pinned vkd3d-proton has dxil-spirv ≥ `694cc674` | |

### Phase 2: Wine/Proton CPU overhead (largest Linux-specific win)
- **Order (agreed with the collaborator): `WINE_MAP` first, then the write-tracking provider below.** They are
  complementary, not alternatives:
  - `WINE_MAP` removes view **map/unmap** traffic from wineserver. That traffic is 3,000-5,500 calls per second over
    50k+ views, each walking Wine's view list while holding ntdll's single `virtual_mutex`. In RDNA4's first scene it
    was 800-1,000 ms of every second.
  - Protection changes, queries, faults and write-watch askings **still go through Wine**
    (`VIctory-RDNA4-linux/crates/victory-hle/src/modules/wine_map.rs:1-31`).
  - So it cuts the askings and protection terms only indirectly, through less lock contention. The provider removes
    them outright.
  - Measure the askings, guard-wait and protection terms before and after `WINE_MAP` to see how much remains.
- **`VICTORY_WINE_MAP`** (RDNA4 `94530f03`): rework onto NV's rewritten `xmem.rs` (+1,325 lines vs base).
  - What it does: maps title pages with libc `mmap`, bypassing wineserver's view list.
  - Must not coexist with Belobug#478.
  - Measure guard waits and protection-change time before and after.
- **Pipeline watch** (`17061a2c`) and **compute wait** (`d9ee5f2f`, `1bf01b56`): rework onto NV's `make.rs`.
  - Pipeline watch fixes compile threads that Wine kills on stack overflow.
  - Compute wait fixes characters without heads on a cold cache.
- **Write-watch cost** (NV §0 d): every title reservation is `MEM_WRITE_WATCH`, and Wine emulates that with page
  faults. Use the phase-0 counters to decide among:
  - (a) leave it;
  - (b) reconstruct the unpublished ntdll section-writewatch patch behind `VICTORY_SECTION_WATCH`, about 57 ms of
    thread time per frame on RDNA4 (RDNA4 §10 Q7);
  - (c) a layer-side alternative (`mprotect`-based tracking on the mapped views).
  - Plan in writing before coding.
- **Skip:** RDNA4's `patches/wine` and `patches/vkd3d-proton`. They are udmabuf workarounds for amdgpu only. Revisit
  only if phase-0 profiling shows per-submit host-page cost on NVIDIA (RDNA4 §10 Q1-2).

- **From ReVIctory (cheap, high Linux value; each behind a switch):**
  - **`VICTORY_GPU_ONLY`** (`ReVIctory/crates/victory-gpu/src/watch.rs:1928-1960`, verified). The title's ~710 MB
    render-target aliasing pool is recognised from `XMemVirtualAlloc`'s protection, kind and flags. It is then never
    guarded, write-watched, refreshed or copied back. That shrinks the dominant Proton cost at its source.
    - Risk: a CPU write into that pool would be missed. Validate with `VICTORY_UPCOPY_CHECK=1`.
    - Do this before or alongside `WINE_MAP`.
  - **`bigalloc`:** large allocations bypass the process-heap and address-space locks.
  - **DirectStorage:** wake one worker per read instead of all.
- **Write-tracking provider (from `COMPAT-PACKAGE-REVIEW.md`):**
  - One interface: dirty 64 KiB blocks since the last query, with clear.
  - Backends, in order: `PAGEMAP_SCAN` (Linux 6.7+) via a native helper or Wine patch; then a soft-dirty helper;
    then today's guard pages / write-watch.
  - Goal: remove the userspace fault round trip and the per-block `VirtualProtect` calls. Kernel-level write-protect
    faults remain (UFFD-WP async), but they are resolved in-kernel.
  - Windows write-watch (and Wine MR 7871, merged 2025-04-25; in Wine/Proton 11, and in GE-Proton10-34 through
    Valve's Wine, `STATUS.md` fact 2) covers only private
    `MEM_WRITE_WATCH` memory. The guarded title views are sections (`watch.rs:9-15`), so the provider for them must
    be native-side `PAGEMAP_SCAN` per alias, which is easiest on top of `WINE_MAP`'s plain mmaps.
  - The ~74 ms of private-memory asks already run on the kernel's watch in GE-Proton10-34: a Proton 11 build will
    not drop them for that reason. `WINE_DISABLE_KERNEL_WRITEWATCH=1` on GE 10 shows what the watch is worth.
  - Details: `GUARD-HANDOFF-REVIEW.md`.
- **Shrink refresh requests first (`GUARD-HANDOFF-REVIEW.md` §2):**
  - In the baseline, 3,935 MB/frame of refreshes are requested for 94 MB copied. One 182.5 MB buffer is requested
    15.5×/frame.
  - A/B RTX3090's `VICTORY_TITLE_WRITE_RANGE` and `VICTORY_UNDER_PARTS` (both look inactive in the baseline) with
    their `_CHECK` modes.
  - Fewer requests means less guard and ask work under any tracking mechanism.
  - Acceptance: zero false negatives incl. aliased views; scan before clear. Port the existing alias test
    `no_write_through_another_view_is_lost_between_askers` (`watch.rs:5208-5213` in RTX3090; also in NV) as the
    gate: it fails within a few rounds when a write through another view is missed.
  - **It must replace the alias guard and write-watch together.** The collaborator's run with `VICTORY_VIEW_GUARD=0`
    (11-29) collapsed:
    - frame time: 3.2-7.6 s vs 224 ms;
    - write-watch asks: 3.1-3.3 s vs 74 ms, at the same ~254 calls;
    - copies: 1.5-2.7 s / 82-132 MB;
    - texture backlog: 12,655 vs 1,564.
  - Cause, per `watch.rs:17-27, 2429-2454`: a block counts as clean only while every view of its page is read-only.
    Without the guard, blocks stop being known clean, so every ask finds and copies far more. The guard limits work
    as well as keeping the picture correct.

### Vice-Tay items for phases 3-6 (each behind a switch, A/B)
- **Phase 3:** the wave64 `ds_bpermute` fix scoped to 32-lane halves (`9bb7dbff`, upstream #573); NV refuses those
  programs on NVIDIA. Paired wave64 for 29 shadow/water/sky programs only if NV shows those artefacts.
- **Phase 4:** A/B NV's `VICTORY_PLACED_READS`, then `VICTORY_PLACED_FILLS`. These are equivalent to Vice-Tay's
  "GPU read-through" (`VICTORY_PLACED_FILL_REDIRECT`, 22.60 → 26.38 rendered fps on an RTX 4090).
- **Phase 5:**
  - `VICTORY_POOL_SMALL=1` (4 KiB small-texture placement) A/B on NVIDIA. It saved 3.2 GB RAM and 3.4 GB VRAM on
    the 4090; NV's launcher forces 0 (`play.rs:92`, verified).
  - **The placed-view leak (16.7 GB after 70 min) is already fixed on the base:** NV PR #58 `502f54ce`, verified.
    About 0.5 GB stays held at the cap.
- **Phase 6:** Vice-Tay's NGX-direct DLSS SR is the only DLSS path with a reported Proton run (driver 620.73.04).
  Fallback only if Streamline fails check 0.3c.
- **Lineage note:** Vice-Tay and NV are siblings by content from codec-d/cool_fox ("CGBJ", `f4b48ad7` = NV
  `545f8901`), even though git puts Vice-Tay on the old line. Still, a whole-tree merge conflicts in 70 files, so
  port per item.

### Porting method for the Kemerd/RTX3090 items (from `VIctory-NVIDIA-RT.md`)
- **Use Kemerd's `rt-native-builder-calls` branch as a 3-way merge source.** It is the pre-rewrite copy of Kemerd's
  work, and it shares NV history (fork at `a0fb040c`, merges `0f0ada19`). Simulated against NV: 22 files and 66
  conflict regions, against 45/221 through the rewritten history.
- **Merge per feature group:** pieces, submit package, sampler table, Reflex, wide output. Remove the semantic
  duplicates, e.g. two `frame_rate.rs` frame-interval fixes.
- eleboucher's and Cyphco's follow-ups still come from RTX3090.
- **Pieces evidence:** 1,339 of 2,964 pieces containers translated offline. Compute pieces gave a "grey world",
  hence graphics-only.

### Phase 3: missing draws
- **Pipelines from pieces** (RTX3090; files and commits listed in RTX3090 §9):
  - What it is: implements device methods 0x1c8/0x218. NV stubs both, and they fail by design, so the title
    silently drops those pipelines. Verified at `crates/victory-gpu/src/device.rs:349-455`.
  - Heavy conflicts with NV `lower.rs` and `pipeline/make.rs`. Add `VICTORY_HEAP_VIEW` to the cache key.
  - **Highest-value correctness port.** Expect fps to drop (more draws); measure.
  - **Off by default in RTX3090's code** (`pipeline/pieces.rs:51`, `device.rs` reads `pieces::asked()`). Only
    `PLAY.cmd:273` / `PLAY-RTX3090.cmd:46` set `VICTORY_PIPELINE_PIECES=1 VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1
    VICTORY_PIPELINE_PIECES_ONLY=graphics`.
  - A Proton launch that doesn't copy these runs without it, and draws vanish. The same holds for every switch the
    `.cmd` launchers set: the Linux launcher must carry RTX3090's switch list explicitly (RTX3090 notes §5).
  - **Outcome (2026-11-29):** ported in #28-#30 (`notes/PIECES.md`), graphics only by default, off until measured.
    - Translation at creation runs on a side thread here.
    - Not taken yet: the three translator changes that also change stock shaders (`6d9c88a6`, `e0a55533`, the
      `s_bfm_b64` hunk of `c5a40cbd`), and the 32:9 composite by shape (`2f8e8b9b`).
- **Wave32:** use the 0.3f count; port only the RDNA4 commits that close gaps NV still has. Above all `431cab5d`,
  which lets the RT structure builder run on NVIDIA.
- **Faces:** only if 0.3g fails. Port RDNA4 `9274523f`, the #114 and raw-typed-load parts; NV lacks
  `halves.rs`/half views.
- **From ai2n-dev `dev/nvidia-blackwell`** (`notes/ai2n-VIctory-NVIDIA.md`). Each item behind a switch, measured by
  refusal and dropped-draw counts:
  - God489 `366615a7`: wave64 programs on 32-lane hosts where the two halves of a console wave disagree. Absent in
    NV and RDNA4; rework.
  - **Over-limit mesh shaders.** NV does *not* refuse these by default: it emits them past D3D12's 32 KiB with lowered
    maxima ("drivers take them"). It refuses them only with `VICTORY_MESH_OUTPUT_STRICT=1`
    (`nv:lower.rs:5850-5858`, verified). Risk: undefined behaviour or hangs on some drivers. Two candidate fixes; pick
    one by measurement:
    - (a) ai2n Tex/eIBart0 `0540ff1b` + `21340e72`: translate mesh + pixel together and prune unread outputs (about
      800 lines);
    - (b) ReVIctory's split of the 71 over-limit mesh shaders (`notes/ReVIctory.md` §9).
    - **Update (2026-11-29):** upstream's `8fdfef0e`, in with #27, is a third candidate and is already here. It links
      oversized mesh output signatures to their pixel program, behind `VICTORY_MESH_LINK=1` (opt-in). Measure it
      first, against Q24 (`VICTORY_MESH_OUTPUT_STRICT=1`), before porting (a) or (b).
- **MTrv0 picture fixes** (`7b9bd6fc`, `72ad3345`, `469403d4`): untested ports, conflicts in
  `descriptor/host.rs`/`draw.rs`/`shadow.rs`. Behind switches.
  - **Outcome (2026-11-29):** `72ad3345` ported behind `VICTORY_TABLED_LEVELS=1` (off). `469403d4` not needed: this
    tree's `VICTORY_WINDOW_REACH_KB` (2 MiB by default) already reads root views past the 4 MiB line, for the same
    vehicle symptom. `7b9bd6fc` (refresh stale slots instead of nulling them; 374 lines, 5 conflicts in
    `descriptor/host.rs`) waits for evidence: this tree's own head rule already narrows what goes stale, and the log
    counts it (`STALE[0]`, the "slots made stale" figure); port it if black textures show with a high count.
- **Live textures / null CBV** (`dfb6e021`, `04f30e8d`): rework.

### Phase 4: submit-thread CPU (the path to 60 fps)
- **RTX3090 submit package**, every part behind a switch with its `_CHECK` mode:
  - send thread, refresh sets, title-write ranges, 4 KiB part merges, lean probes;
  - commits: `d47ba060`, `d06b7abb`, `8b402309`, `05c8fa95`, `03ef5ac8`, `4c0d0e96`;
  - files: `host/sets.rs`, `host/lean.rs`, `host/send_thread.rs`, and the `UNDER_PARTS`/`TITLE_WRITE_RANGE` hunks.
  - NV has rewritten these files heavily since `8fc2254`, so this is a manual port.
  - Measure each part alone.
- **NV's own submit work, measured individually:** THIN (megafork set THIN=0 for an RTX 5060 Ti whiteout; root
  cause unknown), `ASYNC_SUBMIT`, `VICTORY_SUBMIT_CORE`/`PRIORITY` (#1093), and the #126/#127/#125/#34/#740/#620
  switches.
- **Coalesced readback** (from `COMPAT-PACKAGE-REVIEW.md`): all fetches of a frame share one list and one fence, so
  the landing thread never blocks mid-frame. Target: frame time ≈ max(CPU, GPU) instead of the sum. Verify the
  title doesn't read GPU output earlier in the frame.
  - The only existing single-fence prototype is ai2n `VICTORY_CARD_PREFETCH_READBACK` (`card.rs:652, 972-1007`),
    which is capped at 1 MiB.
- **ReVIctory (ReTerryDavis/ReVIctory)** — AMD + Windows; a source of vendor-neutral fixes only
  (`notes/ReVIctory.md`, `notes/REVICTORY-REVIEW.md`).
  - **Its numbers:**
    - 27.8-29.0 fps rendered (median), capped at 30; one uncapped run reached 35.2.
    - Measured at 2560x1440 internal, through the title's own upscaler.
    - The default launcher turns on no FSR/FG (`play.ps1:183-191`, verified), and the log counts host `Present`s
      only, so generated frames are never counted.
  - **Its CPU side is no faster than NV's** on the same 9950X3D (NV RTX 5080: 35.2 fps uncapped, 20-22 ms
    preparing). No single change makes it fast.
  - **Phase 4 items** (each behind a switch, A/B; 56 of its 58 perf commits are hand ports):
    - the translator-thread contention package (about 15 switches);
    - its submit-thread package;
    - joined sends, the clamp scan, dropping cache-only syncs (about 2 ms GPU);
    - MAYBE precise enhanced barriers (about 750 → 120 full drains a frame; check vkd3d-proton support; near-rewrite
      on NV).
  - **Its title patches** embed raw title bytes. Convert them to NV-style BLAKE3-keyed compares before taking any.
- **Then profile-driven:** take the top submit-thread zone from Tracy, write the design, implement, measure. Repeat.
- **Skip:** `CARD_COALESCE_GAP` default-on (correctness risk; RTX3090 §10 Q9), and RTX3090's DirectStorage
  reordering default-on (opt-in at most).

### Phase 5: memory (RAM and VRAM)
- **Levers that exist today, per card size** (VRAM sizes: RTX 3060 12 GB, 3060 Ti/3070 8 GB, 3080 10/12 GB, 3090
  24 GB, 4060 8 GB, 4070 12 GB, 4080 16 GB, 4090 24 GB, 5070 12 GB, 5080 16 GB, 5090 32 GB):
  - `VICTORY_VRAM_BUDGET_MB`, `TEXTURE_BUDGET_MB`, `SLOT_EVICT*`, `UPLOAD_POOL_MB`, `ALLOCATOR_TRIM`;
  - the card-buffer tuning (1 MiB / 1536 MiB, megafork §9);
  - `CARD_BUFFERS_MIN_KB`;
  - #1179 for 8 GB GPUs.
  - Deliver a per-card profile table in the launcher.
  - Don't let VRAM fill to the budget "by design" on a 32 GB card when it isn't needed. Cap it, and measure the
    hitch rate.
- **RAM growth leak:** find it with the long-session log and per-category counters.
  - ReVIctory's window reuse and commit valve, and its residency rules for 8-12 GB cards, are candidates. Its own
    footprint on Windows was 29-33 GB private, including 4.3 GB of command memory.
  - First hypothesis to test: sparse copies of title memory never freed. ai2n recorded 3.8 GB of them after 15 min
    of driving (`shadow.rs:1918-1931` there); NV's design differs. Candidates: texture copies,
  never-reset host lists, window copies (RDNA4 §10 Q9).
- **Structural (last, experimental):** drop duplicate copies via `VICTORY_INPLACE` / `PORT_CONSTANTS` and RDNA4's
  port-1 Wine paths. Port 1 may work on NVIDIA without patches if `VK_EXT_external_memory_host` imports section views
  (RDNA4 §10 Q1).
- **Texture cap:** `VICTORY_TEXTURE_MAX` 1024 px (RDNA4) is a big VRAM saver but costs sharpness. Offer it only as a
  low-VRAM profile option, never as the default.

### Phase 6: frame rate presentation and features
- **The 30 fps cap is the title's own frame interval, and it is fixed at launch.** ReVIctory's in-game 30/40/60
  buttons change only the layer's clock. Uncapping needs `VICTORY_FRAME_INTERVAL_MS=0` (or a target) set before
  start.
- **Frame-interval uncap** (NV `frame_rate.rs`): validate physics and scripts at 60 and 120 (NV §10 Q7) before
  advertising it.
- **DLSS SR on all RTX.** **DLSS FG:** 2x on RTX 40, up to 6x on RTX 50. **RTX 30:** FSR3 FG 2x; test Smooth Motion
  through vkd3d-proton as an option (megafork §10 Q11). FG off by default: it costs about 30% of real fps
  (RTX3090 §0).
- **Reflex:** NV's, plus RTX3090's standalone Reflex (`64631416`, `eca711dd`, `14f973b3`). Needs NVAPI under Proton.
- **Optional:** RTX3090's 32:9/21:9 output and its upload fix (`77153e48`, `2181fb2c`, `2f8e8b9b`, `f8b1433d`,
  `bd48a7e1`), HDR10 (`ea1285c2`), and the sampler table with `d9377769` (faster loading).
- **Render-scale lever:** compare NV's `NATIVE_1440P`/`DLSS_MODE`, RDNA4's `resolution.rs` and the megafork's
  `hooks.rs`. Keep one implementation.

## 6. Acceptance criteria per change
- **Picture:** no new dropped draws in the frame log, and a frame capture of each scene matches the baseline (or is
  better).
- **Speed:** median and p95 frame time over three runs per scene. Keep a change only if it is better beyond run-to-run
  noise, or if it is a correctness fix.
- **Memory:** peak and 30-minute RAM/VRAM are not worse, unless that is a deliberate, documented trade.
- **Every result goes into `bench/results/`,** with commit, switches, driver and Proton version.

## 7. Skip list (with reason)
- **Native DXR ray tracing (RTX3090):** unmeasured, stalls the submit thread, minimal tests. It depends on Kemerd's
  builder interposer and an unverified geometry layout.
- **Software RT** (`VICTORY_RT_NATIVE`): 66-79 ms a frame after warm-up.
- **If title RT is revisited** (only after phase 2, since on Linux it multiplies the write-watch and arena traffic):
  start from NV's own builder. NV `30b979e` (PR #88) records 22-28 fps on an RTX 4090 in the prison area with RT on
  (30 cap, verified), the best title-RT number in any tree. Add Kemerd's interposer.
- **DLSS Ray Reconstruction:** the title denoises its own rays before the upscale, so RR could only act as a guided
  upscaler. Its G-buffer reading is guessed, it has never been seen running, and it costs about 26 MB of VRAM.
- **Phase-0 check (from Kemerd's docs):** "the title passes zero jitter" (run 17). If true, that caps DLSS SR
  quality.
- MFG Unlocker: loaded with no check (NV §8). The user's 5090 doesn't need it; RTX 30 uses FSR3 FG.
- RDNA4 AMD-only items: `RADV_EXPERIMENTAL`, `wmma_rdna3_workaround`, FSR 4.1.2 / `amdxcffx64`, Belobug VRAM
  thresholds, `SUBMIT_FRAMES=2`, `PORT_GUARD`/`PORT_JOURNAL`.
- RTX3090 regressions:
  - FG-ready by default;
  - the removed FSR-without-DLSS boot guard;
  - `target-cpu=x86-64-v3`;
  - the AZERTY-breaking keybind change;
  - dead `BVH_HOOK` and `PRELOAD_JOBS` launcher settings.
- `submit_merge.rs` (embeds title bytes; asset policy).
- Megafork's Agility SDK xtask and PowerShell wrappers (Windows-only; NV's version is better).
- Megafork's 8 commits otherwise: already covered in NV, except the `THIN=0` switch decision (phase 4).

## 8. Open questions still unresolved (to answer by measurement, not guessing)
These are carried from each note's §10:
- whiteout root cause with THIN on;
- vkd3d-proton view-heap size on NVIDIA (`descriptor_heap`);
- `GPUUploadHeapSupported` on NVIDIA with ReBAR;
- Wine placeholder APIs at about 100k views;
- whether the ~45 cherry-picked PRs in RTX3090 are already in NV in another form (match by content, not subject);
- whether `TitleAffinity::Fast` pinning behaves under Wine;
- whether the NVIDIA Linux driver has a TDR-like timeout for long builds.
