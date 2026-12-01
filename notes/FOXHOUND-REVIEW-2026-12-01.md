# What makes foxhound fast, proven in its code (2026-12-01)

foxhound (readmet3xt-lab/foxhound, `origin/main` 297f58ae) is a VIctory fork reported to play well on an RTX 4070
SUPER. Three read-only reviewers read its code against ours (main `234d108d`). Every claim below has a file:line in
both trees in their reports. Numbers are foxhound's own, with the conditions they were taken under. "FH" is foxhound.

## First: its numbers are taken under easier conditions than ours
- **Its test PC:** Windows 11, Ryzen 7 7800X3D, RTX 4070 SUPER 12 GB, Series X profile (FH README.md:90-102).
- **Resolution:** 2560x1440 output with DLSS Quality, so the scene is about 1707x960. Its launcher now defaults to
  DLSS Balanced (FH `launcher/Launcher.cs`:578-585).
- **The cap:** its 33.3 ms medians are the title's 30 fps cap. Uncapped it records a 38.8 fps median in gameplay and
  31.7 fps in busy scenes (FH commit 964dbc56, 300 s runs).
- **Heavy scenes:** 16-25 fps at 6,000-10,000 draws, with one processor thread its limit (FH docs/findings.md:113-130).
- **Ours on Linux:** native 4K output (the scene at 2560x1440 inside, enlarged by the title), no DLSS, Wine. The
  card is 90-95 % busy.
  - `play.sh` takes only `play.rs`'s `SETTINGS` table. `play.rs settings()` never runs on Linux, so no 1440p output
    (`VICTORY_NATIVE_1440P`), no DLSS and no frame-interval patch: the title's 30 fps cap stays.
  - That does not bind at 23 fps, but it will above 30.
- **By estimate,** foxhound draws about 35-45 % of our resolution-dependent work.
- **So most of the gap is setup:** resolution, the cap, Windows instead of Wine, and a fast processor. What its
  code does better shows mostly on the processor side.

## What its code does that ours does not (ranked by likely value to us)
| # | Mechanism | FH code (on by default) | Ours | FH's evidence | For us |
|---|---|---|---|---|---|
| 1 | Unchanged single-level R8 textures ("planes") are not uploaded again; checked once a frame | `texture.rs`:125-137, :879, :1501 (`PLANE_SAME`) | every list uploads them every frame (`texture.rs`:1360-1378) | before: 19 ms and 25 MB of uploads a frame (`texture.rs`:128-133); submitting thread 21 % → 2 %, heavy frames 48-69 → 33-43 ms (findings.md:137) | processor time, and up to ~6-7 ms of our Gen 3 x4 link if our scene has as many (estimate). ~60-80 lines |
| 2 | Those planes read without the runtime's mapping lock first | `texture.rs`:1200-1219 (`PLANE_PIN`) | always under the lock | 4.9 ms a frame of waits removed | with 1 |
| 3 | Constant-buffer fill copies on the card joined within 4 KiB | `host/card_steps.rs`:221-237, :274, :1086 | one `CopyBufferRegion` per place (`card_steps.rs`:844-846) | 6,300 → 1,781 copies a frame (commit 41c52b5e), about 10,000 of the card's 11,000 commands | card time, part of our ~15 ms untimed. ~150 lines |
| 4 | Change compares on the card in one dispatch per copy | `host.rs`:2604, :2681-2688, :5594 (`CARD_BATCH`) | one dispatch per range (`host.rs`:5344) | 5.3 ms of card a frame before; after not recorded (commit 40b7f157) | card time. ~660 lines |
| 5 | The fault handler asks no `VirtualQuery` while another thread opens the same block | `watch.rs`:1380-1431, :3614-3666 (`FAULT_ASK`) | always asks (`watch.rs`:4087-4114) | 29-30 → 7 ms a frame summed over threads in a cutscene; 11-15 ms of those calls | processor; each call dearer under Wine. Our faults are already low (83 a frame against FH's 590) |
| 6 | Retired objects dropped on a thread of their own | `host.rs`:545-620 (`BURY_ASIDE`) | inline in `bury()` (`host.rs`:611-622) | 533 → ~100 ms per 60 frames (findings.md:136) | processor; under Wine the drops include `VirtualFree` |
| 7 | Preparing the next submission while one is sent; sending on its own thread | `host.rs`:3415-3546 (`SUBMIT_SPLIT`, `OFF_LINE`, set by its launcher) | absent | 53.1 → 50.5 ms, measured on another fork (i9-12900K + RTX 4090) | processor; small while our card is the limit. ~700 lines |
| 8 | Exact host float forms on NVIDIA, on by default | `emit/mod.rs`:357-368 | ported off (`VICTORY_HOST_FLOAT`); **our legacy multiply-adds never take the short form, even with the switch on** (`lower.rs`:5940-5951, :11332-11365) | heavy lighting programs 5.0 → 1.2 and 4.1 → 0.2 ms, in 2 of 4 night-drive replays | card; programs not heavy at our boat. Run `hostfloat`; the multiply-add gap is a translator change |
| 9 | The water's tiled light rewrites | `water_tile_append.rs`, `water_light_writers.rs` | only the tile-append fix | one dispatch 8.5 ms; card 55.6 → 45.9 ms in a boat replay | not hitting us at the boat (no program over 1.23 ms) |
| 10 | Its shipped build: whole-program optimisation, one code unit, x86-64-v3 | `Cargo.toml` `[profile.dist]`, `build-launcher.ps1`:21-25 | our artifact is the diagnostics build (`play.sh` picks it first); no LTO | 22.65 → 23.70 fps, quoted from another fork | processor; the diagnostics build also reads the clock per title call and counts every allocation |

## The same in both, or not about speed
- Same code and defaults: card and window budgets, the left-out programs (decal defragmentation, heat haze), ray-hit
  shading skipped, indirect batching, `WC_NO_BACK`, barrier translation, 64-thread hash passes, the null-blob empty
  library.
- Ours does extra card work FH lacks, each a few instructions: the NaN scrub, `NAN_EXACT`, `HDR_CLAMP`,
  `CVT_SATURATE`, `UAV_FENCE_GLOBAL`, the fused legacy multiply-add, and the wave-wide fallback. That fallback
  translates programs FH may drop instead, which costs us barriers but keeps their light and shadows; unproven.
- Ours saves card work FH lacks: `BVH_MISS`, windows in card memory through the BAR, short-lived targets in memory of
  their own.
- Not for us: its 12 GB-card memory switches; `CARD_AWAKE` (our card is never idle); AMD-only items; settings FH
  itself measured worse.

## What to do with it
- **Runs with no code, in session G:**
  - `native1440` again: session D's +3.9 % was when the link was the limit; the card is the limit now;
  - `hostfloat`;
  - `heapmi`.
- **Port next, after session G (ranked):**
  - 1 and 2, planes;
  - 3, copy joining;
  - 5, the fault handler;
  - 6, the drops' own thread;
  - 4, compares in one dispatch, if `ownstamps` shows the compares large;
  - 7, overlapped submission, when the processor is the limit;
  - ~~the legacy multiply-add short form under `hostfloat`~~: withdrawn (upstream review, 2026-12-01). foxhound's
    short form is an unfused product and add that keeps subnormals; ours and mandy's are the console's fused, flushed
    form, which mandy keeps on NVIDIA on purpose (a fused product of a bounded zero keeps its sign; the flush fixed
    black pixels there).
- **Settings on Linux:**
  - apply `play.rs settings()`'s frame-interval patch on Linux, so the 30 fps cap lifts once we pass it;
  - offer 1440p output, and DLSS once the Linux path has it, as choices for play, not for measurement.
- **A play build:** a release build, not the diagnostics build, for playing (it skips the per-call clock and
  allocation counting), and later a `dist` profile with LTO, measured first.
