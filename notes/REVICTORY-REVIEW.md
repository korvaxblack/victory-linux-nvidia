# Review: ReTerryDavis/ReVIctory

**Verdict: a source of individual vendor-neutral fixes, not a base.**
- No single change makes it fast. Its CPU side is no faster than VIctory-NVIDIA's on the same CPU.
- Its 30 fps comes from the fast CPU, from machinery NV already has, and from about 60 measured fixes of its own.

The full deep dive is in `ReVIctory.md`. Items marked "verified" below were re-checked in the code.

## Is the 30 fps real? (the FSR question)
- **No FSR or frame generation by default** (verified, `scripts/play.ps1:183-191`). FSR and frame generation are
  only set with `-Fsr3`/`-Fsr4K` and `-FrameGen`.
- **Upscaling:** the title's own upscaler renders 2560x1440 for a 3840x2160 output.
- **The caveat:** an FSR profile saved in the F1 menu still applies with no flags, and the logs behind the README
  number aren't in the repo. So "FSR was off" can't be proven for that exact run.
- **It wouldn't inflate the fps anyway:**
  - The log counts one frame per host `Present` (`host.rs:11485-11494`). FSR frame generation presents inside its own
    swap chain, so generated frames are never counted. Only the F3 HUD's big number switches to presented frames.
  - FSR Quality renders the same 2560x1440. Only FSR Balanced or Performance would lower the internal resolution.
- **Rendered fps:** 27.8-29.0 median, capped at 30; before the cap, uncapped runs gave 27.8-28.9, plus one run at
  35.2.
- **Highest internal resolution of all the headline numbers:**

  | Fork | Internal resolution | fps |
  |---|---|---|
  | ReVIctory | 2560x1440 | 27.8-29.0 median, capped at 30 |
  | NV (RTX 5080, DLSS Performance) | 1280x720 | 35.2 |
  | megafork | 540p | 18-22 (README) |
  | RDNA4-linux | 1080p | 15-21 |

- **The cap is the title's own frame interval, set at launch.** The in-game 30/40/60 buttons change only the layer's
  clock. Uncapping needs `VICTORY_FRAME_INTERVAL_MS=0` before start.
- **Same CPU (Ryzen 9950X3D):**

  | | NV, RTX 5080 | ReVIctory |
  |---|---|---|
  | fps | 35.2 uncapped | capped at 30 |
  | preparing | 20-22 ms | 20-25 ms |
  | submit thread total | — | 29-30 ms |

  Comparable CPU sides. ReVIctory's RX 9070 XT is also 85-95% busy, so it is near both limits at once.

## Lineage
- **Root commit:** squash `1e9d2a82`. Its tree is identical to Belobug `4eb6cfdf`, which descends from avatarmanz
  `0a43566532`, the same snapshot NV's line starts from.
- **Authorship:** zeex64's 389 commits (about 45 hours, Claude Code agents) exist nowhere else, apart from a partial
  port in RTX3090.
- **What RTX3090 `94484f9c` took:**
  - the `draw.rs`/`shadow.rs` hunks of `ae74b12b`;
  - the DirectStorage order/wake change, made default-on unconditionally (ReVIctory turns it on only on its
    soft-pages path);
  - the submit merge.
- **What it skipped:** the `watch.rs` hunk, which caused error 998 file-read failures until `49994932`. So skipping
  it was right.

## Worth taking (now in MERGE-PLAN.md)
| Phase | Item | Why it matters on NVIDIA + Proton |
|---|---|---|
| 0 | VRAM-by-maker ledger | overlaps ai2n `memstat.rs`; take one |
| 1 | ISA test generator | test infrastructure for shader fixes |
| 2 | **`VICTORY_GPU_ONLY`** (verified, `watch.rs:1928-1960`) | the title's ~710 MB render-target pool is never guarded, write-watched, refreshed or copied, which attacks the biggest Proton cost at its source. Risk: a CPU write there would be missed; validate with `VICTORY_UPCOPY_CHECK=1` |
| 2 | `bigalloc` | large allocations skip the heap and address-space locks, the same lock family that hurts under Wine |
| 2 | DirectStorage wakes one worker per read | less thread churn |
| 3 | Split of 71 over-limit mesh shaders | NV emits them past D3D12's 32 KiB by default (verified, `nv:lower.rs:5850-5858`); pick this or ai2n's output pruning |
| 4 | Translator-thread contention package (about 15 switches), submit-thread package, joined sends, clamp scan, dropping cache-only syncs (about 2 ms of GPU time) | CPU-bound frames |
| 4 (maybe) | Precise enhanced barriers (about 750 → 120 full GPU drains a frame) | needs a vkd3d-proton check; close to a rewrite on NV |
| 5 | Window reuse, commit valve, residency rules for 8-12 GB cards | memory goal; RTX 30/40 cards with 8-12 GB |

**Porting cost:** only 2 of its 58 perf commits apply cleanly to NV `d4b5d51` (`190778f6`, `5f7a4421`); the rest are
hand ports.

## Second look, 2026-12-02 (at 925ac0a3, 97 commits on)
Picture fixes ported: the heap pass's refreshes in the first list submitted (b2a3e09a), slots written late made
at once (dddc21cb), glass's screen-space reflection pre-pass (b1d65e8b, off); and a count of the grey stand-in of
our own. The moved-texture fixes do not apply here. Details in `NEXT-SESSIONS-AND-BATCH.md`. Its aliasing fix
da9a8083 was already in ours (`pool::is_pooled`).

## Skip
- **The soft-page table:** NV's `VICTORY_SOFT_VIEWS=copies` covers it.
- **`MESH_ONE_DIM`:** it fixes the same black-beaches bug as NV#996, already in phase 1.
- **AMD-only items:** wave64 paths, RDNA4 compiler workarounds, FSR 4.
- **Its title patches as they stand:** they embed raw title code bytes. Convert them to BLAKE3-keyed compares first.
- **The committed AMD DLLs:** use NV's hash-pinned fetch instead.

## Memory (Windows, diag builds)
- **RAM:** 29-33 GB private, including 4.3 GB of command memory. That's why the README asks for 64 GB.
- **VRAM:** held at 90% of the live budget (`vram.rs:58-67`).
- **Caveat:** all figures are from diag builds with a counting allocator.

## Security
- **No downloader or network code.**
- **`bin/fidelityfx-2.4.0`** (3 DLLs, 85 MB, MIT): valid Authenticode signatures from Advanced Micro Devices via
  Sectigo R36. Checked offline; revocation not checked.
  - Two of the three match NV's pinned FidelityFX SDK v2.4.0 hashes.
  - The upscaler DLL's only provenance is its signature.
