# Handoff 2026-12-02: thread-mask A/B (title's own masks vs all CPUs)

Verdict: **REJECTED.** Widening every victory.exe thread's CPU mask to 0-11 gives +0.29 fps (+2.2 %), 3 valid runs per arm. That is under the +2 fps bar and under the ~1.6 fps noise. The earlier single-run "+1.8 fps" (022758 vs 033151) is not reproduced: 022758 ran with a system-wide off-CPU perf record, which cost fps.

## 1. State
- Tree: `$PROJECT/victory-run/korvax-tree`, korvax/main `d2e77a65`, clean. No code changed.
- Build: `pt-artifact/victory-diag-korvax2/victory.exe`, sha256 `fe5ef118ad1f8052…` (full: fe5ef118ad1f80529ce0f4d5597bb53c37f8167570396a2ccfae201de8b728fb), stamp `8e009a9f (+uncommitted)` = d2e77a65 code.
- Runner: GE-Proton11-15, prefix /home/montel/vl-main/prefix-GE-Proton11-15, cache-korvax. Defaults unchanged.
- CPU: i5-10400, 6 cores / 12 threads; logical CPU n and n+6 are SMT siblings.

## 2. Commands
- One run per call: `/home/montel/vl-main/handoff/profile/ab-run.sh none|wide` (it launches `run-korvax.sh base` itself, in the background with stdin not a tty).
  - `none`: leaves the title's masks untouched. `wide`: `taskset -a -pc 0-11 <game pid>` once in world. Wine processes are untouched in both arms; no perf.
  - In world = 6 frame lines in a row with ≥ `MIN_DRAWS` (4000) draws. Then SETTLE 45 s, HOLD 60 s, kill the exact game pid.
  - Under Wine the game's process comm is `main`, not `victory.exe`. The script finds it by command line (`victory\.exe run`, excluding `start.exe`) and requires exactly one.
  - It records masks before and after, `system-at-window` (uptime and top processes), `vmstat 5`, and the report copy. It appends a row to `ab-summary.txt` with `valid` = draws 4050-4950 and io_wait < 5 %.
- User loads the save and stands at the starting position with no input.

## 3. Run table (protocol fps from the report ms line; window = last 58 s ending 2 s before the end)
| stamp (play-playtest-20261202-…-base) | arm | draws | fps (ms) | p50/p95/p99/max ms | >150 ms | valid |
|---|---|---|---|---|---|---|
| 040019 | none | 4,488 | 12.47 (80.2) | 76/117/137/151 | 2 | yes (run by hand after a pid-lookup bug; same steps) |
| 040504 | wide | 4,457 | 13.53 (73.9) | 69/112/134/153 | 1 | yes |
| 041052 | none | 4,577 | 13.18 (75.9) | 69/113/141/191 | 5 | yes |
| 041454 | wide | 4,549 | 5.07 (197.3) | 146/450/489/978 | 142 | **no**: ~1-3 fps from load start, before any mask change; card idle 147 ms/frame; cause unknown (no system capture then) |
| 042105 | wide | 1,642 | 13.28 (75.3) | 57/129/446/983 | 29 | **no**: old 1000-draw trigger fired during cutscenes, so the stand-still spot was never reached; swapping, io_wait 15-25 % |
| 043418 | wide | 4,441 | 13.16 (76.0) | 72/116/132/171 | 2 | yes |
| 043938 | none | 4,484 | 13.07 (76.5) | 73/118/130/173 | 2 | yes |
| 044502 | wide | 4,461 | 12.89 (77.6) | 74/115/135/165 | 1 | yes |

VRAM: not in the report; not recorded.

Valid runs only: none 12.47 / 13.18 / 13.07, mean **12.91** (sd 0.38, 77.5 ms). wide 13.53 / 13.16 / 12.89, mean **13.19** (sd 0.32, 75.8 ms). Δ **+0.29 fps** (−1.7 ms). Tails are the same: p99 130-141 vs 132-135. Order was A/B/A/B interleaved; both invalid runs were re-run in the same arm.

## 4. Evidence
- Logs: `/home/montel/vl-main/logs/play-playtest-20261202-<stamp>-base.{log,report.txt,frametime.csv,framelog.csv}` for each stamp above.
- Per-run artifacts and summary: `$PROJECT/victory-run/profile/ab-masks/` (`<tag>.masks-before/-after`, `.run.txt`, `.report.txt`, `.vmstat`, `.system-at-window` from 042105 on, `ab-summary.txt`).

## 5. Solid
- The title sets its own masks: 8 `title-main`-type workers on 0-7 and 4 Bink threads on 0-3; the other ~145 threads are on 0-11. Seen identically in all 7 runs.
- Freeing those 12 threads onto all 12 CPUs does not move fps beyond noise (+0.29).
- Cutscenes render correctly (user observation, run 042105).

## 6. Uncertain
- Run 041454's slowdown has no recorded cause; system capture was added afterwards.
- LibreWolf (~12 % CPU) was open in every run: the same in both arms, but it adds noise.
- The off-CPU finding (submit thread 23.7 s runqueue wait in 84 s) came from a run with system-wide perf, which inflates contention. Re-measure starvation without perf (e.g. `/proc/<pid>/task/<tid>/schedstat` before and after the window) before acting on it.

## 7. Next experiments
1. **Submit-thread starvation without perf.** Hypothesis: the submit thread still waits ≥ 10 % of its time in the runqueue. Measure with schedstat deltas in `ab-run.sh none`. Stop if the wait is < 5 %: CPU placement is then not the lever.
2. **Reserved physical core for victory-submit** (only if 1 holds). The submit tid goes on 4,10 (both siblings); every other game thread and the Wine processes go on 0-3,5-9,11. 3+3 interleaved against `none`. Accept at ≥ +2 fps and > noise. Stop at < +1 fps after 3+3.
3. If 2 passes: implement it in `crates/victory-gpu/src/cores.rs` for non-V-Cache CPUs (today `split` needs ≥ 16 LPs under a larger cache, so it does nothing on this CPU).

## 8. Process notes
- `capture.sh` changed: it no longer resets masks unless `AFFINITY` is set. Before, every profile run silently changed thread masks.
- `series-affinity.sh` deleted: it wrote outside the project, its frames.py path did not exist, and its "base" arm was not a baseline.
- Traps added to the roadmap §13: game comm is `main`; a 1000-draw "in world" trigger fires in cutscenes and loading; perf runs are not baselines.

---

# Addendum 2026-12-02 ~05:50: thin3 A/B (VICTORY_THIN_THREADS=3 vs default 8)

Verdict: **REJECTED.** −0.16 fps (3+3, interleaved, same build fe5ef118, masks untouched in both arms). Command: `ab-run.sh thin3|none`; the runner logs the game's real `VICTORY_THIN*` environment at world entry (`VICTORY_THIN=1 VICTORY_THIN_THREADS=3` seen in thin3 runs).

| stamp | arm | draws | fps (ms) | p50/p95/p99/max | >150 | swap KB/s | valid |
|---|---|---|---|---|---|---|---|
| 051122 | thin3 | 4,437 | 10.58 (94.5) | 89/144/176/242 | 19 | 479 | yes |
| 051735 | none | 4,464 | 13.68 (73.1) | 68/114/131/154 | 1 | 3,243 | yes |
| 052249 | thin3 | 4,447 | 14.08 (71.0) | 66/113/136/166 | 2 | 9 | yes |
| 052822 | none | 4,456 | 13.57 (73.7) | 70/113/126/170 | 2 | 5,886 | yes |
| 053427 | thin3 | 4,445 | 14.06 (71.1) | 67/107/126/166 | 2 | 85 | yes |
| 054119 | none | 4,488 | 11.96 (83.6) | 79/132/151/186 | 7 | 210 | yes |

thin3 mean 12.91 (sd 2.0); none mean 13.07 (sd 0.96). Δ −0.16 fps.

**Noise finding (more important than the verdict):** in both arms, about one run in three is 2-3.5 fps slow with fatter tails (051122, 054119; earlier 040019 12.47). In 051122 the whole box showed 76 % user CPU vs 63-66 % in the others and load 28.8 vs 17-25. The cause is not identified (LibreWolf at ~12 % CPU and zram swap 4 GB are present in every run). With a per-arm sd of 1-2 fps, a 3+3 test cannot detect changes under ~2-3 fps. Next agent: find the source of the slow runs (record per-process CPU for the whole window, not one `ps` snapshot) or close background apps before measuring thread-level changes.

**Correction:** the 8 threads on CPUs 0-7 stay with 3 list threads, so they are not the layer's list threads; most likely the title's own workers.

**Next (user-agreed direction):** the memory side: the cost of turning the console's shared CPU/GPU memory into a separate card. Measure, without perf, how much of the submitting thread's frame goes to write tracking (guards' lock, GetWriteWatch/PAGEMAP scans) and copies/uploads, using the d2e77a65 diag lines in the report.
