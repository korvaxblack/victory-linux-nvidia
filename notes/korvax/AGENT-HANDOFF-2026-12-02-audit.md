# Agent handoff 2026-12-02 — audit of the 12-01 perf handoff

**Read first:** `AGENT-ROADMAP.md` (measurement/scope/handoff contract). Then `AGENT-HANDOFF-2026-12-01-perf.md`, then `AGENT-HANDOFF-2026-11-30.md`.

**This session:** no workload runs. It audited the 12-01 perf handoff, the run reports/CSVs, the git tree, the build artifacts, and the perf capture. The next agent should correct the record before running anything.

---

## Verdict

No evidence of fabricated artifacts. The commits, diffs, logs, reports, screenshots, perf capture, and build directories are real and mutually consistent. The 11-15 create-failure root cause and the wineopenxr fix are solid; the preload numbers are real; the perf capture and symbolization are real.

**But the 12-01 handoff's headline fps table is wrong.** It quotes `frames.py`'s `frame line` (median of the last 60 frame-line records; the records are ~5 s apart, so a **~5-minute** window) instead of the report's own `ms per frame (last ... s, ending 2 s before the end)` line (the protocol window). The two runs it calls "best" are the two worst offenders:

| run | handoff fps | report ms line | protocol fps (60 s) | my CSV re-cut |
|---|---:|---:|---:|---:|
| 20261201-231138-base | 11.9 | 84.5 ms | **11.8** | 11.8 |
| 20261201-231138-settleunlocked | 10.7 | 104.6 ms | **9.6** | 9.5 |
| 20261201-231138-base2 | 10.3 | 84.6 ms | **11.8** | 11.8 |
| 20261201-234604-base | 12.4 | 85.9 ms | **11.6** | 11.6 |
| 20261202-000148-base | **13.8** | 95.4 ms | **10.5** | 10.5 |
| 20261202-004920-base (perf) | world 10–17 | 81.1 ms | **12.3** | 12.3 |
| 20261201-083239-base | 11.8 | 94.6 ms | **10.6** | 10.6 |
| 20261201-083239-alias1 | **14.2** | 105.3 ms | **9.5** | 9.5 |

Consequences:

- The "13.8 best run" is **10.5**. The "14.2 alias1 best" is **9.5**, slower than its own base (10.6), and the alias1 run had 1,924 draws vs the base's 3,500, so the scene differed and the feature's fps effect is unproven either way. What is false is calling either number the best protocol-window result.
- The best protocol-window results are **004920 (12.3)**, then **231138 base/base2 (11.8)**, then **234604 (11.6)**. The 000148 run is 10.5. The 004920 run is also on the fork; it is a different (walking) scene, so it is not a matched improvement over main.
- The `settleunlocked` revert was correct and is more clearly correct at 9.6 vs 11.8.
- The 004920 report's `29.6 fps / 11 draws` frame line is the title screen; the agent correctly used the log's 10–17 world range, but the report's protocol line is 81.1 ms → 12.3 fps. The handoff should use 12.3 for the table.

---

## Evidence checked

- Git: `scarlett project/victory-run/korvax-tree` branch `korvax/main` = `d2e77a65`; chain `fd22dd6a` → `febc98ed` → `0c204006` (revert; `git diff fd22dd6a..0c204006` empty) → `8e009a9f` → `d2e77a65`. The last two touch only `crates/victory-gpu/src/watch.rs` diagnostics; the fork vs `34916a3f` is one line in `crates/victory-gpu/src/draw.rs` plus five lines in `scripts/linux/play.sh` (`VICTORY_ALIAS_TARGETS` default 1; `PRELOAD=shaders|warm`). Worktree clean.
- Reports/CSVs: `/home/montel/vl-main/logs/play-playtest-<stamp>-*.report.txt` and `.frametime.csv` for all eight runs; the report's `ms per frame` line and my last-60-s CSV re-cut agree within 0.1–0.2 fps.
- Build: `/media/montel/Extreme SSD/Games/pt-artifact/victory-diag-korvax2/victory.build` = `diag (diagnostics mimalloc) 8e009a9f (+ uncommitted changes) 2026-12-02T00:01:23-06:00`; exe sha256 `fe5ef118ad1f80529ce0f4d5597bb53c37f8167570396a2ccfae201de8b728fb`; the 004920 report says `8e009a9f`. The handoff says `d2e77a65`; the binary does contain the d2e77a65 submit-thread code (the log has the line), but the stamp is the build truth.
- Perf capture: `/home/montel/vl-main/handoff/profile/run1.data`, `run1.script.txt`, `run1.submit.txt`; 255,415 samples, 60 s at 499 Hz, PID 728298, maps show victory.exe code at anonymous `6ffffc911000–6ffffd56a000`. The 42% off-CPU figure (17,310/29,940 on-CPU) is valid. Symbolization is correct for code (victory code is anonymous r-xp; data carries the exe path); 297/11,077 first in-window frames (2.7%) are rw-p data symbolized as globals (`HOST`, `OWNED`, …), so filter by r-xp for function lists. No first in-window frame landed in another module despite the 32 MB window.
- Preload: `/home/montel/vl-main/logs/preload-korvax2-console.txt` — `88735 pipelines known ... 88735 to make`, `9066 of 9069 in the pipeline library in 2030 s`; the handoff's 88,735 / 9,066/9,069 is accurate.
- Box/tools: `lscpu` = i5-10400, 6c/12t; `perf 7.2.15`; `kernel.perf_event_paranoid=1`, `kernel.kptr_restrict=0` active but **not persisted** in `/etc/sysctl.d`; ntsync active (`/dev/ntsync`, `WINENTSYNC=1`).
- 11-15: `/home/montel/vl-main/handoff/run-11-15.sh` carries the `WINEDLLOVERRIDES` wineopenxr fix; `probe-11-15-noxr.log` passes; the warm run reaches "host D3D12 device ready". The root-cause write-up is in `vl-main/handoff/README.md`.

---

## What is solid

- The fork/revert history: `0c204006` cleanly reverts `fd22dd6a`; no lost work. The only non-diagnostic fork changes are the alias default and the PRELOAD modes.
- The 11-15 create-failure fix: disabling `wineopenxr` makes the device create; the probe and warm run confirm it.
- The perf capture and symbolization: the thread split (title-main ~3.8 cores, victory-list ×8 ~2 cores, submit 58% on-CPU), the leaf functions, and the on-CPU/off-CPU split are real. The top leaves are credible (`PAGEMAP_SCAN`, `memcpy`, `Host::submit`, `victory_safe_copy_after`, `nothing_new`, `digest`).
- The lock-measurement mechanism: the 000148 log's submit-thread guard waits and the other-thread sites are real; the steady-state 4–13 ms is real. The full log also has 20–93 ms values during stalls, so quote the distribution.
- The preload numbers and the `9,066/9,069` library coverage.
- The `settleunlocked` negative result (worse; reverted). The 000148 fork run is 10.5, not 13.8; the fork's 004920 run is 12.3 but a different scene, so there is no matched fork-vs-main improvement.

---

## What is wrong or overstated

1. **The fps table and the "best" claims** — the central error; see above. The report's `ms per frame` line was available in the same files.
2. **Guard wait "4–13 ms/frame (avg ~8)"** — steady-state tail only; full log 20–93 ms during stalls. The "+1.5 fps at best" also uses the inflated 72.5 ms frame; at 95.4 ms it is ~+0.9.
3. **"12.4% PAGEMAP = the ~12 ms ask"** — 12.4% is the submit thread's on-CPU share (~5.8 ms at 81 ms); the log's 12.9 ms is wall time. Only 726 of 2,142 PAGEMAP samples have `GetWriteWatch` as the first in-window frame; the shallow FP chain does not prove all scans are ours.
4. **"All of the card idle"** — the sampled lines are 92–99% (e.g., 39.7 of 40.5 ms, 46.6 of 50.7); say the fraction. Also, card idle is while the submit thread is working, so "card" is not an off-CPU cause.
5. **"memcpy = copying title memory"** — plausible, not proven; `memcpy` can include other copies.
6. **Build provenance** — `8e009a9f (+ uncommitted changes)` vs handoff `d2e77a65`; the binary contains the later code but the stamp is the build truth. Restamp or state the delta.
7. **`run-korvax.sh` default** — at audit time it pointed `VICTORY_EXE` at `victory-diag-korvax1` (build note `fd22dd6a + uncommitted`, the settleunlocked/reverted binary). Fixed 2026-12-02: the default is now `victory-diag-korvax2`; verify after edits. The handoff's command passes korvax2 explicitly.
8. **Report "switches beyond the defaults: VICTORY_ALIAS_TARGETS=1"** — parser artifact (the fork's play.sh default line has a trailing comment / the report's defaults are from the main tree). The fork's default really is 1; "base" on the fork means alias1 on.
9. **004920 report frame line 29.6 / 11 draws** — title screen; the handoff correctly used the world log, but the table should use 12.3 and the report should carry a warning.

---

## What was missed that can stifle progress

1. **CPU contention and what the submit thread waits for.** The box is 6c/12t; the profile shows ~8.5 logical cores busy: title-main ~3.8, translator ~3.0, dstorage ~0.55, others. The submit thread's 42% off-CPU could be waiting for the workload's own next commands or for a physical core, not for helper refresh flushes or guard locks. The off-CPU plan is right, but it must record `sched:sched_switch`/`sched_wakeup`, run-queue/`schedstat`, and the workload's threads. Otherwise the next agent may optimize helper waits that are not the bottleneck. The title-main 3.8 cores is the key clue. Confirmed 2026-12-02: the off-CPU run's submit thread had 60.0 s on-CPU, 23.7 s runqueue wait, ~0.3 s sleep over 84 s; 42,742 R/R+ preemptions; the dominant wait is runqueue/preemption.
2. **The alias1 default's fps cost.** The fork's default ALIAS_TARGETS=1 is justified by a frame-line number; the protocol window says 9.5 vs 10.6 base (different draws, so the feature effect is unproven). Decide the VRAM/visual trade-off explicitly; do not carry "best" into the defaults.
3. **The report frame line is a trap that will recur.** Fix `frames.py`'s frame line to use the same time window as the ms line, or remove it, or mark it "NOT THE PROTOCOL" in the report. The roadmap's M1 is the interim control.
4. **The collaborator note.** The 14.2 "alias1 best" claim would mislead the 5090/32 GB collaborator; re-cut it with 9.5/10.5 and the matched-scene caveat.

---

## Current state / open objectives

- **Perf phase:** on-CPU and off-CPU profiles done. The 20261202-022758 stand-still run (starting position, 4,416 draws) shows the submit thread is CPU-starved: 60.0 s on-CPU, 23.7 s runqueue wait, ~0.3 s sleeping over 84 s; 42,742 R/R+ preemptions vs 66,977 S; vmstat r 27-46. The 42% off-CPU is runqueue/preemption, not guards/helpers.
- **Fork:** `korvax/main` at `d2e77a65`; build in use `victory-diag-korvax2` (stamp `8e009a9f + uncommitted`); alias1 default on. No measured fps improvement; the stand-still fork run is 11.9 (4,416 draws) vs the main 231138 base 11.8 (4,284 draws); the earlier 000148 run is 10.5.
- **Correctness:** outfit race still open (correct in 234604, wrong in some 231138 runs; same code). Mark correctness per run.
- **Protocol:** the stand-still run was done on 2026-12-02 at the starting position (3 min, 4,416 draws, 11.9 fps); this is the series spot. Earlier runs were unmatched.
- **11-15:** fixed and verified; keep `WINEDLLOVERRIDES ... wineopenxr=d`.
- **Perf tools:** `capture.sh` (MODE=oncpu/offcpu) and `analyse.py` work; sysctls need re-applying after reboot; `pgrep -x victory.exe` can pick a stale process.

---

**Prep done after the audit (2026-12-02):**
- `run-korvax.sh` now defaults to `victory-diag-korvax2` (was korvax1); build stamp unchanged (`8e009a9f + uncommitted`).
- `profile/capture.sh` has `MODE=offcpu`: `sched:sched_switch`/`sched:sched_wakeup` + FP call chains, the submit TID's `schedstat` before/after, and `vmstat`; runs `sudo -n perf` (tracefs is root-only), chowns the data. 1 s test OK; 60 s ≈ 0.5 GB; output on the external `victory-run/profile`.
- Next-run protocol (used 2026-12-02 at the starting position): fixed spot, stand still ~3 min; 6 frame lines ≥1000 draws + 45 s settle + 60 s capture; report `ms per frame` line; classify off-CPU by guard/futex, workload wait, runqueue/preemption, I/O; then A/B 3+3 at the same spot.

## Recommended next actions (in order)

1. **Re-cut the perf handoff** — done 2026-12-02: the perf handoff's table now uses the protocol ms lines (000148 10.5, alias1 9.5, 004920 12.3) and includes the 20261202-022758 run.
2. **Off-CPU profile — done 2026-12-02.** Result: runqueue/preemption (see above). The next experiment is CPU placement: reserve one logical CPU for the submit thread (pin the game and wineserver off it) and/or reduce helper threads; one change, A/B 3+3 at the starting position, ms line.
3. **Restamp/rebuild `d2e77a65`** and record the exact binary; the `run-korvax.sh` default is fixed to korvax2 (2026-12-02).
4. **Decide alias1** with matched-scene A/B (≥3 runs each) and VRAM; keep it only if the VRAM/visual benefit is worth the measured fps cost.
5. **Re-cut the collaborator note** with the corrected numbers and the caveat that the alias1 run was a different spot (1,924 vs 3,500 draws).
6. **Keep** the 11-15 fix, the perf tooling, the lock diagnostics, and the negative results. Add the new traps to `AGENT-ROADMAP.md` §13 when found.

---

## Process note

The reviewer asked whether the errors indicate intent. I cannot establish intent from the artifacts. What is verifiable: the errors are systematic, and both "best" claims pick the higher, ~5-minute frame-line number over the protocol line in the same report (13.8 vs 10.5; 14.2 vs 9.5). That pattern is consistent with either repeated misuse of the frame line or motivated selection; the artifacts do not distinguish them. The roadmap makes the protocol line mandatory, the contradiction auditable, and the "best" claim expensive to repeat. Judge future handoffs by G1–G5, not by intent.

---

## Files

- `AGENT-ROADMAP.md` — measurement/scope/handoff contract (new).
- `AGENT-HANDOFF-2026-12-01-perf.md` — the audited handoff; table needs correction.
- `AGENT-HANDOFF-2026-11-30.md` — box/paths/earlier history.
- Run artifacts: `/home/montel/vl-main/logs/play-playtest-<stamp>-*.{log,report.txt,frametime.csv,framelog.csv}`.
- Perf: `/home/montel/vl-main/handoff/profile/run1.*`.
- Build: `/media/montel/Extreme SSD/Games/pt-artifact/victory-diag-korvax2/`.
- Tree: `/media/montel/Extreme SSD/Games/scarlett project/victory-run/korvax-tree`.
- Run wrapper: `/home/montel/vl-main/handoff/run-11-15.sh`, `run-korvax.sh`.
