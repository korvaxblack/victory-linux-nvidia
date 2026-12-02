# Agent Roadmap — Measurement, Scope, and Handoff Contract

**Program:** D3D12 → Vulkan translation-layer performance on Linux/Wine/Proton.
**Hardware under test:** RTX 5060 Ti, 16 GB VRAM, 6c/12t CPU.
**Control:** collaborator's RTX 5090, 32 GB VRAM, ~20 fps on the same workload.
**Current phase:** CPU-side submission path. The 16 GB card is the constraint; brute-force GPU work is out of scope.

This document is the contract for every agent working in this folder. It exists because a previous handoff quoted the wrong report line and turned 10.5 fps and 9.5 fps into "13.8 best" and "14.2 best." That is not a rounding error; it changes which build, which default, and which next experiment look correct. Read this before reading any handoff, and apply it before writing one.

---

## 0. How to use this document

1. Read this file, then the latest handoff, then the run reports.
2. Before a run: write the hypothesis, the single change, the acceptance threshold, and the stop condition.
3. After a run: record the result even if it is negative. A negative result is data; a missing result is a gap.
4. Before a handoff: run the review gates in §8. If a gate fails, fix the handoff, not the gate.
5. If a claim is not backed by a path and a line in a report, log, or CSV, it is not a result.

---

## 0a. Where results go (user decision, 2026-12-02)

- **All results, handoffs, and code go to the korvax fork:** https://github.com/korvaxblack/victory-linux-nvidia, branch **`korvax/main`** (the fork's default; its `main` is only a mirror of BoyfriendOfMandy's main, do not commit there). Local remote `korvax`, worktree `$PROJECT/victory-run/korvax-tree`). Commit as `korvaxblack <korvaxblack@users.noreply.github.com>`.
- **Do not open PRs, confirmations, or issues on `BoyfriendOfMandy/victory-linux-nvidia`** (remote `origin`). Do not use its CI builds: they are tuned for a 32 GB card (GPU brute force), which is out of scope here. Read its code and notes for leads only, then port and measure them on our build.
- **Before committing to the fork:** the CI's "No title names" check (`.github/workflows/ci.yml`) fails on any title name in the tree, including this folder's own name in paths. Write local paths as `$PROJECT/...` and run its `git grep` line before pushing.
- Convergence with BoyfriendOfMandy comes later, once our own performance is understood. Until then the fork stays independent.

---

## 1. Project framing (read before interpreting any number)

This is a **systems performance engineering** program. The workload is a fixed DirectX 12 application used as a benchmark. Its content, narrative, art, and subjective feel are **not the subject** of the work. The subject is the translation layer: the CPU-side submission path, write tracking, memory protection, copy/refresh, pipeline creation, threading, syscalls, allocator, and hashing.

Rules that follow from that framing:

- The deliverable is a measured change in throughput, latency distribution, VRAM use, or correctness — with a commit, a build, a command, and a report.
- Do **not** frame the work as play, entertainment, content appreciation, or "fun." Do not use "felt nice," "looks great," "smooth," or similar as evidence. Those are not metrics.
- Do **not** optimize for the workload's content. Correctness checks (outfits, visual parity) are gates for a valid run, not levers to chase.
- Do **not** accept a lower standard of evidence because the workload is interactive. Interactivity is a property of the benchmark, not a reason to relax measurement.
- Presentation-level stealth or obfuscation is **not** a control. Controls must be mechanical: named metrics, fixed windows, artifact paths, and review gates. Do not rely on how the project is described to keep an agent on scope.
- The 5090/32 GB result is the external control. The 5060 Ti/16 GB box is the experimental unit. The comparison is only meaningful at matched scene, settings, and draw counts.

---

## 2. Objective and success criteria

**Primary objective:** raise the protocol-window frame rate of the translation layer on the 16 GB box to the collaborator's ~20 fps at matched settings, or establish with evidence that a specific CPU-side ceiling prevents it.

**Primary metric:** frames per second over the **protocol window** — the last 60 s of in-world execution, ending 2 s before EOF, computed from the report's `ms per frame` line (`fps = 1000 / frame_ms`). The `frametime.csv` re-cut must agree within 0.2 fps; if it does not, investigate before reporting.

**Secondary metrics (report every time):**

- frame-time distribution: p50, p95, p99, max, and count of frames > 150 ms;
- draws per frame (scene-match control);
- VRAM used / peak, and the alias-target mode;
- pipeline-library coverage (made/loaded/early) and dropped draws;
- correctness state (outfit/visual checks) and any known race;
- CPU split: submit thread on-CPU vs off-CPU, list threads, title threads.

**Acceptance rule for a change:** the protocol-window fps improves by at least 2 fps **and** by more than the run-to-run noise (measured at ~1.6 fps on unchanged builds), in at least 3 matched runs, with no correctness or VRAM regression. Otherwise the change is rejected or held for more data. "At best" arithmetic is not acceptance.

---

## 3. Scope and non-goals

**In scope**

- CPU-side submission path: guard/protect, write tracking, GetWriteWatch/PAGEMAP_SCAN, refresh/copy, `nothing_new`, digest, descriptor heaps, btree lookups, hashing, allocator, futex/ntsync, thread topology.
- Per-thread critical-path analysis, on-CPU and off-CPU, including scheduler and wakeup behavior.
- VRAM-pressure trade-offs that change the CPU path (alias targets, window BAR, copy strategy).
- Correctness regressions that invalidate a measurement.
- Reproducible build/deploy/run tooling and measurement tooling.

**Out of scope**

- GPU brute force, shader micro-optimization, or overclocking as the primary strategy.
- Workload content, narrative, art, gameplay, or "fun."
- Changing the workload or the scene to make a number look better.
- Unrelated desktop tuning, kernel experiments, or hardware changes not tied to a hypothesis.
- Claims about the collaborator's machine that are not derived from matched data.

When in doubt: if the change does not plausibly move the CPU-side submission path or the measurement validity, it is out of scope for this phase.

---

## 4. Definitions

- **Protocol window:** last 60 s of in-world execution, ending 2 s before EOF. In-world means at least six frame lines with ≥ 1000 draws. The title screen, loading, and shader-warmup windows are invalid for headline fps.
- **Report ms line:** the line beginning `ms per frame (last ... s, ending 2 s before the end): frame ...`. This is the protocol fps.
- **Report frame line:** the line beginning `frame line (... in all; median of the last 60): ...`. This is a median of the last 60 frame-line records. The records are emitted about every 5 s, so this is a **~5-minute** window. It is not the protocol fps.
- **Matched run:** same spot/route, same settings, same build class, and draws/frame within ±10% of the comparator. If the user moved to a different area, the run is unmatched until proven otherwise.
- **Run:** one launch with its log, report, `frametime.csv`, and `framelog.csv`.
- **Build:** commit hash + build stamp + `victory.exe` sha256. A build stamp that says `(+ uncommitted changes)` is a distinct build; do not label it with a later commit.
- **Arm:** one value of the independent variable (e.g., `ALIAS_TARGETS=0` vs `1`).
- **Noise floor:** the spread of protocol-window fps across ≥ 3 unchanged-build, matched runs. Current working estimate: ~1.6 fps. Re-measure when the scene or build changes.

---

## 5. Measurement contract

These are hard rules. A handoff that violates one is returned, not debated.

**M1 — The only valid headline fps is the report ms line.**
`fps = 1000 / frame` from `ms per frame (last ... s, ending 2 s before the end)`. Quote the line or the path. If you quote a different fps, label the window explicitly and say why it is the right window.

**M2 — The frame line is never the headline.**
The `frame line (... median of the last 60)` is a ~5-minute summary. It may be used for qualitative shape (draws, dropped pipelines, early/late behavior) only. It must not appear in a run table as "fps."

**M3 — Draws are part of the measurement.**
Every run row includes draws/frame. A comparison with > 10% draw difference is unmatched. A "best" run at half the draws is not a best run.

**M4 — The window must be in-world.**
Verify the 60 s window has ≥ 1000 draws and no title/loading behavior. The report's frame line may show the title screen; the ms line is the check. If the window is not in-world, the run is invalid for the primary metric.

**M5 — Provenance block is mandatory.**
Every run records: commit, build stamp, exe sha256, runner (e.g., GE-Proton11-15), prefix, play.sh defaults plus every override, the exact command, and the timestamp. If the stamp says `(+ uncommitted changes)`, say which change and whether it is in the binary.

**M6 — Keep the artifacts.**
Log, report, `frametime.csv`, `framelog.csv`, and the capture output (for perf runs) stay on disk. The handoff links them. A number without a path is a rumor.

**M7 — Report the distribution, not just the mean.**
p50, p95, p99, max, and >150 ms count. A mean can hide the hitches that make the workload feel worse and that indicate a different bottleneck.

**M8 — Contradictions are surfaced.**
If the report's two fps lines disagree, use the ms line and record the discrepancy. If the log and the report disagree, say so. Do not pick the friendlier number and move on.

**Canonical failure cases (do not repeat):**

| Run | Frame-line number | Protocol number | What happened |
|---|---:|---:|---|
| 20261202-000148 | 13.8 fps | **10.5 fps** (95.4 ms) | "best run" claim from the ~5-minute line |
| 20261201-083239-alias1 | 14.2 fps | **9.5 fps** (105.3 ms) | "alias1 best" claim from the ~5-minute line |
| 20261202-004920 | 29.6 fps / 11 draws | **12.3 fps** (81.1 ms) | frame line was the title screen; the log's 10–17 fps was the world |

The first two are the exact errors this contract exists to prevent. The third shows why M4 exists: the frame line can be a different scene entirely.

---

## 6. Experiment protocol

**E1 — One independent variable per run.** Change one switch, build, or code path. If a build contains two changes, it is not an A/B; it is a new baseline.

**E2 — Pre-register.** Before the launch, write: hypothesis, change, predicted direction and size, acceptance threshold, stop condition. A hypothesis that cannot fail is not an experiment.

**E3 — Controls and replication.** Use A/B/A or interleaved arms. At least 3 matched runs per arm. Report every run, including outliers and failures. If the user moves, the run is unmatched; do not silently average it in.

**E4 — Match the scene.** Same spot/route and settings; verify draws/frame. If the scene cannot be matched, say so and treat the comparison as qualitative only.

**E5 — Respect the noise floor.** A difference below the noise floor is not a result. A single run above the floor is a candidate, not a conclusion.

**E6 — Timebox.** A hypothesis gets a bounded budget (typically one session, or the explicit fallback window). If it fails, record the failure and move to the next hypothesis. Do not keep rerunning the same arm hoping for a friendlier number.

**E7 — Negative results are results.** Record what failed, why, and what it rules out. The handoff must include the failed arms; otherwise the next agent repeats them.

**E8 — Revert on rejection.** If a change is within noise or worse, revert it and remove it from the default path. Do not leave a rejected default behind "for later."

---

## 7. Reporting and evidence

**R1 — Path and line.** Every claim names the artifact (report/log/CSV) and the line or field. "The profile shows" is not a citation.

**R2 — No single-run "best."** A best claim requires the protocol window, matched draws, at least 3 runs, and the full table.

**R3 — No subjective evidence.** "Felt nice," "smooth," "looks better" may be recorded as operator observations, but they are not results and cannot justify a default.

**R4 — No cross-window comparisons.** Do not compare a 5-minute median to a 60 s window, a title screen to the world, or a light spot to a heavy spot. If the windows differ, the comparison is invalid.

**R5 — No stale builds.** Before a run, confirm the exe path, sha, and build stamp. `run-korvax.sh` defaults to the current `victory-diag-korvax2` (fixed 2026-12-02; it previously pointed at the reverted korvax1). Verify the default after any edit; a wrapper default can go stale. A run on the wrong binary is worse than no run.

**R6 — State limitations.** Frame-pointer chains are shallow through Wine PE code; PAGEMAP attribution is partial; on-CPU profiles do not show blocked time; the capture PID can be the wrong process if a stale instance exists. Say which limitation applies.

---

## 8. Review gates (before any handoff)

**G1 — Measurement audit.** Re-derive the first and last row of the run table from the report ms lines and the CSVs. If they do not match the table, the handoff is wrong.

**G2 — Reproduction.** The next agent must be able to reproduce one row from the stated command, build, and artifacts without asking a question. If not, the handoff is incomplete.

**G3 — Scope audit.** Check that no conclusion depends on workload content, subjective feel, or an out-of-scope change. Check that the primary metric is the protocol window.

**G4 — Provenance audit.** Commit, build stamp, sha, runner, prefix, env overrides, command. The stamp must describe the binary that ran, not the commit that was made afterward.

**G5 — Red-flag audit.** Walk the catalogue in §10. Every hit is either fixed or explicitly justified in the handoff.

A handoff that fails G1 or G4 is not a handoff; it is a draft.

---

## 9. Handoff contract

Every handoff contains, in this order:

1. **State:** branch, commit, build stamp, exe sha, runner, worktree, current default switches.
2. **Exact commands:** the run command(s), including `VICTORY_EXE`, `TREE`, `VICTORY_CACHE_DIR`, and the background-shell/stdin details.
3. **Run table:** stamp, build, scene/draws, protocol fps, p50/p95/p99, >150 ms count, VRAM, change, verdict. No frame-line fps.
4. **Evidence paths:** log, report, frametime.csv, framelog.csv, perf capture. One line per run.
5. **What is solid:** measured facts with paths; what was reproduced; what was reverted.
6. **What is uncertain:** limitations, conflicting lines, unmatched scenes, attribution gaps.
7. **Open objectives and next experiments:** each with a hypothesis, acceptance threshold, and stop condition.
8. **Process note:** any gate exception, any stale default, any known trap.

The next agent reads the roadmap, then the handoff, then re-derives one row before trusting the table. If the row does not reproduce, stop and fix the record before running anything.

---

## 10. Red-flag catalogue

| Symptom | Required action |
|---|---|
| Headline fps matches a `frame line` number and no `ms per frame` line is shown | Reject; recompute from the ms line. |
| "Best run" based on one run | Reject; require ≥ 3 matched runs and the full table. |
| Draws differ > 10% between arms | Mark unmatched; do not compare fps. |
| Window includes title/loading (< 1000 draws) | Invalid for the primary metric; re-cut. |
| Build stamp says a different commit than the handoff | Restamp or rebuild; state the uncommitted delta. |
| `run-korvax.sh` used without `VICTORY_EXE` | Check the binary; the default is now korvax2 (fixed 2026-12-02), but verify it points at the current build. |
| Guard wait quoted only from the tail | Report the full distribution; steady-state and stall values differ by ~10×. |
| "12.4% PAGEMAP = 12 ms" | Separate on-CPU share from wall time; verify the call-chain attribution. |
| "All of the card idle" | Quote the measured fraction (92–99% in the sampled lines), not "all." |
| "Felt nice" / "looks better" in a verdict | Move to operator observations; not evidence. |
| A failed arm missing from the handoff | Add it; the next agent will otherwise repeat it. |
| A default left on a rejected change | Revert it and say so. |
| A perf capture with the wrong PID or a stale process | Re-capture; record the PID and the process start time. |

---

## 11. Definition of done

A change is done when:

- it is committed, built, and deployed with a build stamp and sha;
- it has ≥ 3 matched runs per arm in the protocol window;
- the primary metric is above the noise floor and the acceptance threshold;
- correctness and VRAM gates pass;
- the report/CSV/log paths are in the handoff;
- the failed arms and limitations are recorded;
- the default path contains only accepted changes;
- the next agent can reproduce a row from the handoff alone.

A negative result is done when it is documented, reverted, and the next hypothesis is named. "No result" is not done.

---

## 12. Stop conditions and escalation

Stop and write a note instead of guessing when:

- the report's two fps lines disagree and the cause is not understood;
- the build provenance cannot be established;
- the scene cannot be matched and the effect is near the noise floor;
- the profile's attribution is ambiguous and the next experiment cannot discriminate;
- a default or script is found pointing at a stale/rejected binary;
- the user's stated fallback window expires.

Escalate to the operator with the specific artifact, the two candidate interpretations, and the experiment that would discriminate them. Do not escalate with "it feels faster."

---

## 13. Known project traps (update as found)

1. **`frames.py` frame line vs ms line.** The frame line is a ~5-minute median; the ms line is the protocol window. This produced 13.8 vs 10.5 and 14.2 vs 9.5. Use M1.
2. **Title-screen windows.** The frame line can be the title screen (29.6 fps / 11 draws). Use M4.
3. **`run-korvax.sh` default.** It pointed at `victory-diag-korvax1` (settleunlocked/reverted); fixed 2026-12-02 to `victory-diag-korvax2`. Verify after edits; a stale default is a trap.
4. **Build stamp lag.** `victory-diag-korvax2/victory.build` says `8e009a9f (+ uncommitted changes)` while the handoff says `d2e77a65`. The binary contains the later code, but the stamp is the build truth. Restamp or state the delta.
5. **Report "switches beyond the defaults" parser.** The fork's `play.sh` default line has a trailing comment; the report may list `VICTORY_ALIAS_TARGETS=1` as an override even when it is the fork default. Check the script, not only the report.
6. **perf sysctls are not persistent.** Re-apply `kernel.perf_event_paranoid=1` and `kernel.kptr_restrict=0` after reboot; the capture otherwise fails or loses symbols.
7. **Capture PID selection.** `pgrep -x victory.exe` can pick a stale instance. Record the PID and start time; kill leftovers explicitly.
8. **Outfit/visual race.** A run with wrong outfits is invalid for visual correctness; do not mix correctness states in an fps comparison without saying so.
9. **User movement.** Most runs are not matched scenes. The stand-still-at-one-spot protocol is the default for A/B; if the user moves, mark the run unmatched.
10. **11-15 wineopenxr fix.** `WINEDLLOVERRIDES` includes `wineopenxr=d`; the 11-15 create failure is solved. Do not undo it while changing unrelated switches.
11. **Disk/log volume.** Logs and captures are large; keep the run artifacts, archive old ones, and do not fill the root filesystem.
12. **Data-symbol pollution.** ~2.7% of first in-window frames can be rw-p data symbolized as globals; filter by r-xp for function lists.
13. **Tracefs is root-only.** User `perf record -e sched:*` fails with "No permissions to read /sys/kernel/tracing//events/sched/sched_switch". Use `sudo -n perf` (the capture's MODE=offcpu does) and chown the data; `sudo mount -o remount,mode=755` only fixes the directory, not the 640 event files.
13. **PAGEMAP attribution.** Only a subset of PAGEMAP_SCAN samples show `GetWriteWatch` in the shallow FP chain; do not equate the on-CPU share with the wall-time ask.

14. **Game process name.** Under Wine the game's comm is `main`; `pgrep -x victory.exe` finds nothing. Match the command line (`victory\.exe run`, not `start.exe`) and require exactly one.
15. **"In world" trigger.** ≥1000 draws/frame also happens in cutscenes and mid-load; the settled starting view is ~4,400-4,650. Use ≥4000 (ab-run.sh MIN_DRAWS) and reject windows outside 4050-4950.
16. **Profiled runs are not baselines.** A system-wide perf record costs fps (022758: 11.9 vs 12.9 mean unprofiled). Compare only runs with the same instrumentation.
17. **Title thread masks.** The title pins 8 workers to 0-7 and Bink to 0-3. Widening them to 0-11 measured +0.29 fps (3+3, rejected, AGENT-HANDOFF-2026-12-02-masks.md).

---

## 14. Change log

- **2026-12-02:** created after the audit of the 12-01 perf handoff. Added the measurement contract (M1–M8), experiment protocol (E1–E8), review gates (G1–G5), handoff contract, red-flag catalogue, and the known traps. Corrected the canonical failure cases: 000148 13.8 → 10.5; 083239-alias1 14.2 → 9.5; 004920 29.6 (title) → 12.3 (world).
- **2026-12-02:** thread-mask A/B (none vs wide, 3+3 valid) rejected at +0.29 fps; traps 14-17 added.
- **2026-12-02:** §0a added: results go to korvaxblack/victory-linux-nvidia; BoyfriendOfMandy builds and PRs are not used until convergence.
