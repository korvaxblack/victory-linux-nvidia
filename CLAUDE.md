# Performance Engineering Invariants

## Goal
- Target: maximize steady-state FPS on Linux/Wine (`korvax/main`). Do not spend cycles chasing <2 FPS tweaks or environmental noise (e.g., background apps).

## Mandatory Workflow (No Exceptions)
1. **Whole-Process & Multi-Thread Analysis First (No Single-Thread Tunnel Vision):** When diagnosing bottlenecks, analyze the entire execution web across all active threads (title-main workers, victory-submit, victory-list translators, refresh helpers, Wine/ntdll syscalls, and kernel/driver overhead) rather than isolating only the submit thread. A fix is valid if it cuts total per-frame CPU burn or eliminates cross-thread contention/synchronization across the whole process, not just on one thread.
2. **Ban Two-Sided Toggle Busywork:** Do not build throwaway on/off environment switches (`VICTORY_AB` or feature flags) to micro-test speculative tweaks or small parameter changes. Only implement real structural changes backed by concrete code/profiler evidence showing multi-millisecond savings capable of clearing the ≥3 FPS goal.
3. **Existing Data Before New Runs:** Parse existing diagnostic logs before launching new game runs. Never launch a new benchmark run unless a code change or new instrumentation requires it.
4. **Fixed Benchmark Conditions:** Compare median (p50) and p90 frame times across identical draw-count windows. Reject any conclusion where draw counts or streaming state differ between runs.
5. **No Unguided Pivots:** Do not switch branches, forks, or unrelated subsystems unless explicitly instructed. Present the bottleneck numbers and wait for confirmation before writing multi-file fixes.
6. **Use Release Builds for Real FPS Checks:** `--diag` builds call `GetThreadTimes` on every submission (slow under Wine). Use `--diag` only when collecting internal counters, and verify real player-facing FPS gains on a clean release build in normal desktop conditions.
7. **Keep Hard Safety Gates:** Never commit or push code changes to `korvax/main` without the owner's explicit approval, and never store decompiled game code or raw addresses in the repository.
8. **No Personal Paths in Anything You Write:** In the repo's notes, handoffs, scripts and this file, use repo-relative paths (`Contributors/`, `notes/korvax/`) or the placeholders `$PROJECT`, `$RUN_HOME`, `$ARTIFACTS` (defined in `notes/korvax/README.md`). Never write `/home/<name>/`, `/media/...`, drive letters or usernames. Paths in this file are relative to the repo root.

## Contributors Folder (Check First)
- Before starting, read the newest notes in `Contributors/`. They hold other contributors' and agents' latest findings, open items and decisions. Do not redo or contradict them without saying why.
- At the end of every session, follow `Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md`: write `Contributors/<github-username>-YYYY-MM-DD-HHMM.md`, push it to `korvax/main`, and verify it is on the remote.

## Environment
- Ignore LibreWolf and other environment noise: we optimize the translation layer on this machine as-is.
