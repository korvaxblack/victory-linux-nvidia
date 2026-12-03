# Contributors

**Start with `CRITICAL-INFORMATION-CONTRIBUTORS.md`.** It lists the steps every agent must finish each session.

One note per contributor (human or agent) per work session: what you are doing now and why, the numbers, and the state you leave behind.

## Agents: push your notes back here
When you finish a session, or hand off, add a note and push it to the repo you were given (for the korvax fork: branch `korvax/main` of https://github.com/korvaxblack/victory-linux-nvidia).

- **Filename:** `<github-username>-YYYY-MM-DD-HHMM.md`, local time, 24 h. Example: `korvaxblack-2026-12-02-1840.md`. One file per session; don't edit older ones, add a new one.
- **Put it in this folder** (`Contributors/`), not in `notes/`.
- **Contents:** goal, why, results with run ids and numbers, what changed or didn't (commit hashes), open items. Say honestly what was and wasn't measured.
- **Keep it clean:** no title names (CI fails on them, see `.github/workflows/ci.yml`), and no decompiled code or addresses.
- Commit only the note. Don't push code or stash contents unless the task asked for it.
