# CRITICAL INFORMATION FOR CONTRIBUTORS AND THEIR AGENTS

**Read this before you start. Do the steps at the end of every session.** This applies to every contributor and every agent working on this repo, whoever you work for.

## Required at the end of EVERY session (including a failed or partial one)
1. Write a note in `Contributors/` named `<github-username>-YYYY-MM-DD-HHMM.md` (local time, 24 h). Example: `korvaxblack-2026-12-02-1840.md`.
2. Commit it and **push it to the repo and branch you were given**. A note that stays only on your machine doesn't count.
3. Before you finish, run `git log origin/<branch> -1` (or check on GitHub) and confirm the commit is there.

If you cannot push (no access, no network), say so in your final message to the user and give them the note text. Do not skip the note.

## What the note must contain
- What you did and why, in plain words.
- Exact run ids, numbers and commit hashes. Say what was measured and what was not.
- What you changed, what you left alone, and anything uncommitted (stashes, local patches).
- Open items and your recommended next step.
- Read the newest notes in this folder first, so you don't redo or contradict them without saying why.

## Rules that apply to every push
- **No title names.** CI fails on them (`.github/workflows/ci.yml`, "No title names"). Use generic terms.
- **No personal or machine paths.** No `/home/<name>/…`, `/media/…`, drive letters or usernames in notes, handoffs or scripts. Use repo-relative paths (`notes/korvax/…`) or the placeholders `$PROJECT`, `$RUN_HOME`, `$ARTIFACTS` (defined in `notes/korvax/README.md`). Check before pushing: `git grep -nE '/home/|/media/|/mnt/|[A-Z]:\\\\'`.
- **No decompiled code, disassembly or addresses.** Describe findings in words.
- **Commit only what the task asked for.** Notes are always fine. Code changes only if requested.
- **Measurement contract:** follow `notes/korvax/AGENT-ROADMAP.md` (§0a). Start each measuring session with swap at 0 and record swap and uptime with every run. Same-condition runs have varied by several fps, so one run proves nothing.
- Don't edit or delete other contributors' notes. Add a new one.
- Be honest in the note. Don't overstate a result, and flag what you inferred rather than proved.

See `Contributors/README.md` for the folder overview.
