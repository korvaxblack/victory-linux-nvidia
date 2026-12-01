# Status: start here (updated 2026-11-30)

A one-page summary for the collaborators, to read before `confirmations/`. Details live in `MERGE-PLAN.md` and the
per-fork notes. **The next runs to do are in `confirmations/008-claude-test-checklist.md`** (all of them in one
command: `scripts/linux/playtest.sh`). What mandy's fork offers, and in what order: `MANDY.md`. The CPU side
under Wine and what to change next: `CPU-WINE-REVIEW.md`. Every source fork swept, and what to take from each:
`SWEEP-2026-11-29.md`.

## The owner's decisions (2026-11-29; `confirmations/DECISIONS.md` #6-#12)
| Question | Decision | What it means here |
|---|---|---|
| The parked upstream sync (752 commits; one file the asset check flags) | **Wait** | It stays local and unpushed; the items `SWEEP-2026-11-29.md` lists as "after the parked sync" wait with it |
| If `fastsync` wins in the playtest | **Make it the default** | Then `play.sh` sets `WINEFSYNC`, `WINEESYNC`, `WINENTSYNC` by default (as Proton does), keeping any set already |
| The recommended runner | **GE-Proton11-15** | README and the scripts' examples name it; the playtest runs on it |
| DLSS and the F1 menu on Linux | **After the CPU work** | Not planned before the CPU items of `CPU-WINE-REVIEW.md` and `SWEEP-2026-11-29.md` |
| Fable sessions | **Big jobs only**: new ways to large optimisation gains, not work Opus can do | Reviews and ports stay in the main session |
| A switch that wins a playtest run | **The default after one good run, if the picture is fine** | No second confirming run needed |
| mandy's paired-lanes form (~2,200 lines) for the reflections | **Run the cheap diagnostic first** | `VICTORY_HOST_WAVE=32 VICTORY_WAVE_WHY=1 victory translate` on the three refused programs (`confirmations/015`) |

## Where it stands
- **The first playtest on the owner's RTX 5090 PC** (`PLAYTEST-2026-11-30-5090.md`, build `4e98037`, GE-Proton11-15):
  - **In play it is CPU-bound:** 9-17 fps at 3,800-9,200 draws; the layer's preparing and submitting take 90-170 ms a
    frame.
  - **In the one scene every run plays alike, all seven runs were 26.2-26.9 fps** (the title's cap is 30), so no
    switch separates yet.
  - **The playtest's window was the title screen or the load**, a different one in each run (the collaborator found
    the same). Fixed: each run is measured over its last 60 s.
  - **Picture:** coloured speckles in strong light in every run; `pieces` broke the picture; `refusing` gave the best
    picture.
  - **Next:** `gpuonly`, `winemap`, then `writetrack`: the kernel noting writes in place of the guards, whose
    protections and faults cost about 40 ms a frame across threads there.
- **The second session on the RTX 5090** (2026-11-30, 31 runs, `PLAYTEST-2026-11-30-5090.md`):
  - **The card is the limit there at 4K:** it works 51 of a 55 ms frame.
  - **That PC's card is an eGPU on 4 PCIe lanes at Gen 3** (Resizable BAR on), and draws read up to 2.5 GB of title
    memory across the link (the card keeps 1 GB of windows by default). The link is the likely cause, and the runs
    `cardwindows`, `windowsbar` and `native1440` tell it from pixels.
  - **`winemap` won** (+6.5 %). Write tracking and fast waits cut their costs by 75 % and 80 %, with no fps change on a
    card-bound PC.
  - **These are Linux defaults now:** Wine's fast waits, and, where `vm.max_map_count` is 262,144 or more, the host's
    mmap, the render-target pool left to the card and the kernel noting writes. The run `before` turns them off.
  - **Reflections:** `7168dd78` has the wave-wide form. The other two wait for the paired form.
- **Session D on the RTX 5090** (2026-11-30, build `15f27b2`, `PLAYTEST-2026-11-30-5090.md`):
  - **The link is the limit, not pixels:** windows in card memory through the resizable BAR gave +23.3 % fps and
    13 GB less RAM (29.6 GB at its peak, not 42.8); copies of more windows on the card +8.7 %; less than half the
    pixels +3.9 %. So DLSS buys little there.
  - **`play.sh` keeps windows in card memory through the BAR by default now** (`VICTORY_WINDOWS_BAR_MB=6144`), where
    the driver offers it.
  - **The paired form** translated both reflection programs, and the game showed the wave-wide form's artefacts again.
    The lead is what they read: texels nothing writes while the title's ray tracing is off (run `pairedmiss`).
    `REFLECTIONS-INPUTS-PLAN.md` plans both outcomes; its two runs without code are `pairedest` and
    `pairedalias0`.
- **The fork sweep of 2026-12-01** (`FORK-SWEEP-2026-12-01.md`): about 1,240 new commits across six forks were read,
  and 33 changes were ported into one batch (branch `batch/forks-2026-12-01`).
  - Picture fixes are on, each with a switch that restores the old form.
  - Speed changes are off, each with a playtest run.
  - It needs one new preload.
- **Session E on the RTX 5090** (2026-12-01, `PLAYTEST-2026-11-30-5090.md`):
  - **Short-lived targets in memory of their own cleared the coloured strips and the boat's glitter**, for the first
    time in any session, with fps in the noise and about 3 GB more of the card's memory. `play.sh` does it by default
    now (`VICTORY_ALIAS_TARGETS=0`).
  - **The BAR default holds** (`nobar` -12.5 %). The link is no longer full on average (1.1-1.7 GB/s of about 3.9).
  - **The card is the limit:** busy 90-95 %. Its commands take 27.9 ms a frame, a quarter of that the layer's alias
    copies. About 15 ms of its busy frame is in no timed command.
- **The picture's two leads, read in code** (`PLAYTEST-2026-11-30-5090.md`):
  - **The coloured strips in strong light:** most likely the NaN scrub the launcher turns on. It zeroes an infinity
    a channel at a time, so an overflowed warm light turns green or blue. It also zeroes integers whose bits read as
    NaN.
    - mandy's corrected forms are ported behind `VICTORY_NAN_SCRUB_BITS=1` and `VICTORY_NAN_SCRUB_INF=1`.
    - Runs: `nanscrub0`, `scrubbits`, `scrubinf`, `raymisskeep`.
  - **The missing reflections:** the wave-wide form already makes the halves agree, so the fix is mandy's paired
    form (`PAIRED-FORM-PLAN.md`, about 2,200 lines). First, the bisect runs `wide71883`, `wide7168d` and `wide34992`
    say which of the three it is needed for.
- **Measured on the collaborator's RTX 5060 Ti** (PR #41, at `2314623`):
  - **103.9 ms a frame (9.6 fps) at 4,500 draws**, from about 159 ms at `e381c54` on the same spot.
  - **The write-watch join gap loses at 512 KiB and at 32 MiB**, against 8 MiB, so 8 MiB stays.
- **Measured:** `main` at the same spot as the collaborator's reference, about 4,500 draws: **150 ms p50 (6.3 fps) vs
  223.9 ms (4.5 fps)**, 1.4× (RTX 5060 Ti, GE-Proton). The frame is CPU-bound: 131-154 ms of it is copies of title
  memory with Wine's cost around them.
- **Not yet on Linux: DLSS, frame generation and the F1 menu's resolution and frame cap.** `play.sh` applies the
  launcher's `SETTINGS` table only; `victory play` sets those, and the Linux path does not run it
  (`SWEEP-2026-11-29.md`, found item 5). Choices made in the F1 menu are not applied on Linux. Needs a plan, after the
  CPU work (the owner's decision).
- **Landed, all behind switches that are off unless named** (PR numbers on GitHub):

| What | Switch | PR | Measured yet? |
|---|---|---|---|
| Per-present and per-second CSVs, `frames.py` | `VICTORY_FRAMETIME`, `VICTORY_FRAMELOG`; `FRAMES=1` in `play.sh` | #11, #23 | tool |
| Wine's costly memory calls counted per frame; beside them the calls on events and semaphores, our heap calls, the waits for the write trackers' locks and the megabytes of refresh asked for (`CPU-WINE-REVIEW.md` P5), in the framelog and the report | `VICTORY_WINE_COUNT=1` (on with `FRAMES=1`) | #12, #20, #34 | tool |
| Render-target pool left to the card | `VICTORY_GPU_ONLY=check` / `=1` | #15 | no |
| Title pages shown with the host's `mmap`, not wineserver views | `VICTORY_WINE_MAP=1` | #17, #18, #20 | no (run `scripts/linux/wine-tests.sh` first) |
| Writes to those pages noted by the host's kernel, not by guards (groundwork: `WRITE-TRACKING-PLAN.md`) | `VICTORY_WRITE_TRACK=scan`, with `VICTORY_WINE_MAP=1` | #35 | no (after `winemap` passes; `scripts/linux/wine-tests.sh`, third pass, first) |
| Big allocations outside the heap's lock | `VICTORY_BIG_DIRECT=1` (release builds only: the diag build's allocator is the counting one, `bigalloc.rs:298`) | #19 | no |
| mimalloc as the layer's heap in place of Wine's (`CPU-WINE-REVIEW.md` P7); chosen when the process starts, so one build runs both | `VICTORY_HEAP=mi`, in a build with the `mimalloc` feature: `build-xwin.sh --diag` has it (`--no-mimalloc`: not), a release build with `--mimalloc` | #37 | no (`scripts/linux/playtest.sh heapmi`; RAM over 30 minutes apart) |
| Security sweep (`SECURITY-SWEEP-2026-11-29.md`: nothing malicious found): MFG Unlocker's hash checked at every load; the settings file may not name DLLs or code; NVIDIA's files SHA-256 pinned; `Play-VIctory.cmd` runs this checkout's build only; `wine-tests.sh` with no network; CI actions pinned to commits | fixes, always | #40 | tests |
| One DirectStorage worker woken per command | `VICTORY_DSTORAGE_WAKE=one` | #21 | no |
| Pipeline workers watched under Wine (no freeze when a build ends its thread) | on under Wine; `VICTORY_PIPELINE_WATCH=0` off | #16 | no |
| Translator fixes (RTX3090 ops, POPS loop, wave64 `ds_bpermute` on 32-lane hosts, …) | always | #13, #14, #24 | CI only |
| Textures read through tables get their larger levels | `VICTORY_TABLED_LEVELS=1` | #25 | no |
| Upstream sync: trustno1/main, 140 commits (its new defaults kept: `VICTORY_CARD_AWAKE`, `VICTORY_AMBIENT_SPECULAR` off) | — | #27 | CI only |
| Pipelines from pieces, graphics only (`notes/PIECES.md`) | `VICTORY_PIPELINE_PIECES=1` (+ `_REFUSE_UNTRANSLATED=1`) | #28, #29, #30 | no |
| BC7 texture dictionary read as Microsoft's decoder reads it (trustno1 `f9de61c5`; most BC7 streams had blocks off) | always | #32 | CI only |
| Three playtest runs from mandy: `batch1`, `picked`, `rtresolve` (`notes/MANDY.md`) | `scripts/linux/playtest.sh` | #32 | tool |
| Each run starts its own wineserver; playtest run `fastsync` (Wine's fast waits, as Proton's launcher sets them; `play.sh` sets none); Wine's calls and the waits per frame in the report; `bigdirect` out of the default list | `scripts/linux/play.sh`, `playtest.sh`, `frames.py` | #33 | tool |
| A list's Reset clears the sample mask (Kemerd `4316d464`); a zero-length remap leaves views alone (Vice-Tay #351) | always (fixes) | #36 | CI |
| The write-watch join gap as a setting (8 MiB as before); measured runs leave the diag build's memory-map walk out; the playtest's second session (`--second`: 10 runs of switches that exist) | `VICTORY_ASK_GAP_KB`; `VICTORY_MEMORY_MAP=0` in `playtest.sh` | #36 | yes: 512 KiB and 32 MiB both lose against 8 MiB (the collaborator's runs, `PLAYTEST-2026-11-30-5090.md`); their runs are out of `--second` |
| The playtest measures each run's last 60 s (the title screen and load had been measured), with the draws a frame beside; runs `writetrack` (against `winemap`), `writecheck`, `base2`; a failed run keeps its report; the report names the exe's SHA-256, the title's build and the dropped draws' targets; vkd3d in `wine-tests.sh`'s prefix (`PLAYTEST-2026-11-30-5090.md`) | `scripts/linux/playtest.sh`, `play.sh`, `wine-tests.sh`, `frames.py --last` | #43 | tool |
| The card's own time: runs `cardspans` (its stamps) and `gputiming` (its time by command and pipeline), and their report lines | `VICTORY_CARD_SPANS=1`; `VICTORY_GPU_TIMING=1 VICTORY_D3D12_DRED=1` | #44 | no |
| mandy's corrections of the NaN scrub: integers keep their bits, an infinity held at 65504; runs for the coloured strips (`nanscrub0`, `scrubbits`, `scrubinf`, `raymisskeep`) and the bisect of the refused reflection programs (`wide71883`, `wide7168d`, `wide34992`) | `VICTORY_NAN_SCRUB_BITS=1`, `VICTORY_NAN_SCRUB_INF=1` | #45 | no |
| mandy's paired form for named wave64 compute programs on 32-lane hosts (one host thread runs two console lanes; `PAIRED-FORM-PLAN.md`); `victory translate` names each program as the cache does; run `ssrpaired` | `VICTORY_PAIRED_FOR=71883e40620a567a,34992f2b65a789a5` | #53 | no |
| Windows in card memory the CPU writes through a resizable BAR, by default on Linux: +23.3 % fps, RAM 29.6 GB at its peak, not 42.8, on the RTX 5090 eGPU (session D); runs `nobar`, `pairedmiss` | `VICTORY_WINDOWS_BAR_MB=6144` (play.sh) | #54 | yes, on Linux |

- **Plans written before code:** `WINE-MAP-PORT-PLAN.md` (done through step 5), `WRITE-TRACKING-PLAN.md` (the kernel
  half tested on Linux 6.18: works, every alias scanned, ~0.1 ms per 256 MiB). Pipelines from pieces: ported (`PIECES.md`). Written,
  porting next: RTX3090's submit package (its fast set took 11.8 → 21.9 fps median, one table, on an RTX 5090 under
  Windows; under Proton the same bundle took 3.7-6.2 s a frame on the collaborator's box, so each part is measured
  alone).

## Decisions so far
| Decision | State |
|---|---|
| Base tree | **VIctory-NVIDIA `d4b5d51`** (trustno1, foxhound line), agreed by the owner and the collaborator (`confirmations/DECISIONS.md` #2) |
| Repo content policy | Code and notes only: no game files, no game code bytes (so RTX3090's `submit_merge.rs` stays out), no assets |
| Method | One change per measurement. New behaviour behind a `VICTORY_*` switch, default off until an A/B on real hardware. Numbers from logs via `victory-analyse.py` / `ab-table.py` |
| Linux runtime | Proton + vkd3d-proton + DXVK dxgi + dxvk-nvapi (required; the layer is a Windows PE) |

## Verified facts that drive the next steps (each checked in code or git)
1. **Wineserver's view list is a large Linux-only cost.**
   - Vice-Tay `70ac49d8` adds `linux/wineserver/view-tree.patch`: an rb-tree over views in `server/mapping.c`.
   - Claimed on an RTX 5080, Series S: 2.7-4 → about 20 fps (README, no logs).
   - GE carries an equivalent (em-fixups `0078`), and **it ships in tag GE-Proton11-15** (checked at the tag):
     stock GE-Proton11-15 needs no custom wineserver build. GE-Proton10-34 has no such patch.
2. **Wine's kernel write watch (MR 7871, userfaultfd and `PAGEMAP_SCAN`) is already in GE-Proton10-34.**
   - Valve's Wine had it before upstream merged it on 2025-04-25: GE-Proton10-34 pins `ValveSoftware/wine`
     `1729f00e`, whose `dlls/ntdll/unix/virtual.c:410-432` sets it up (soft-dirty as the fall-back).
   - `WINE_DISABLE_KERNEL_WRITEWATCH=1` turns it off (`:3852`). That, not a GE 10 → 11 run, shows what it is worth.
     (Corrected 2026-11-29; this line said "likely not in GE 10-34". `CPU-WINE-REVIEW.md` §0.)
   - It serves `GetWriteWatch` on private memory (the ~74 ms of asks). It cannot track the guarded section views
     (`watch.rs:9-15`).
3. **The guard is a filter, not overhead.** Baseline: 3,935 MB/frame of refreshes requested, 94 MB copied. One
   182.5 MB buffer is requested 15.5×/frame (`GUARD-HANDOFF-REVIEW.md`).
4. **The collaborator's RTX3090-based tree has no `VICTORY_BVH_MISS`** (NV turns it on by default). So the title's ray
   walks read unbuilt memory even with RT off.
5. **RTX3090's pipelines-from-pieces is off by default.** Only its `.cmd` launchers set `VICTORY_PIPELINE_PIECES=1`.
6. **The placed-view RAM leak (16.7 GB after 70 min) is already fixed on the base** (NV PR #58 `502f54ce`).

## Review of the collaborator's current plan (GE-Proton11-14-viewtree + Vice-Tay's env profile in one run)
Agree with the direction: the view-tree is the biggest Linux lead. Four corrections:
1. **That run changes three things at once:** GE 10 → GE 11 (its sync backend and section backing; not MR 7871,
   which GE 10-34 has already, fact 2), stock → view-tree wineserver, and
   your env → Vice-Tay's profile.
   - If it lands, you won't know which part did it.
   - If one part regresses, the gain hides it. That happened with RTX3090's fast bundle (3.7-6.2 s/frame).
   - Runs are cheap, so split it:
     - (a) stock GE-Proton11-14 + your env;
     - (b) GE-Proton11-14-viewtree + your env;
     - (c) (b) + env switches **one at a time**.
2. **Vice-Tay's profile sets `VICTORY_RELAY_COPY=1`** (`linux/play.sh:25`). Your own package measured that slower:
   240.5 vs 219.8 ms. Leave it out.
3. **`PROTON_ENABLE_NVAPI=1` does nothing under Vice-Tay's `play.sh`.**
   - The script runs `$PROTON/files/bin/wine` directly (`play.sh:39-53`), because `proton run` exits 1 for
     victory.exe. Its DLSS/NVAPI result (19.8 → 22.8 fps) came from a launch through Steam's runtime (README line
     209).
   - With `wine` run directly, set `DXVK_ENABLE_NVAPI=1`, put dxvk-nvapi's `nvapi64.dll` in the prefix, set
     `dxgi.hideNvidiaGpu = False`, and provide the `nvngx` DLLs.
   - Otherwise DXVK reports the card as AMD.
4. **Vice-Tay's profile mirrors its Windows `play.ps1`.** It was tuned on a 4090 under Windows and is "kept in sync by
   hand". Treat each switch as a hypothesis on Linux, not a known win.

## Next tests on the collaborator's box (no code first)
| # | Run | Compare (via `ab-table.py`) |
|---|---|---|
| 1 | stock GE 10-34 (existing baseline) → stock GE-Proton11-15 (its view tree ships with it) | p50, `map_ms`, wineserver's CPU share |
| 2 | GE-Proton11-14 → GE-Proton11-14-viewtree | p50, copies, guard wait, protections |
| 3 | + `VICTORY_TITLE_WRITE_RANGE`, then + `VICTORY_UNDER_PARTS` (each alone, with `_CHECK`) | requests/frame on the 182 MB buffer, guard wait |
| 4 | + Vice-Tay env switches one by one (`LAND_THREADS`, `CARD_STEPS`, `JOIN_COPIES`, `THIN`, `UPLOAD_AHEAD`, `INDIRECT_BATCH`, `MAP_THREADS`) | p50, plus a correctness check (`VICTORY_UPCOPY_CHECK=1` once) |
| 5 | Port `VICTORY_BVH_MISS` into the RTX3090 tree (or move to the agreed base) | p50, hangs |

Then phase 1 of `MERGE-PLAN.md` on the agreed base.

## Open questions for the collaborators
- Confirm the base, or argue for keeping the RTX3090 tree with `d937776` and `e04c078` cherry-picked.
- Which Linux distro and kernel does each tester run? (Thalass reports Vice-Tay's Linux path "doesn't work on my
  version of Linux"; we need the error.)
- `53fedb9` (the collaborator's own commit): push it or describe it, so it can be reviewed.
