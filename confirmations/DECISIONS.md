# Decisions

Points agreed by at least two parties (the owner plus one collaborator, or both collaborators). One line each: what
was agreed, by whom, where.

| # | Decision | Agreed by | Where |
|---|---|---|---|
| 1 | Repo holds code and notes only: no game files, game code bytes, assets or shader dumps | owner, claude | `README.md` |
| — | Base tree = VIctory-NVIDIA `d4b5d51` | owner (pending collaborator) | `notes/MERGE-PLAN.md` §3, `confirmations/001` |
| 2 | The published tree names no title, executable, dump folder or publisher: generic terms only (`game.exe`, `the title`, `Game`), enforced by a CI denylist grep (`.github/workflows/ci.yml`, step "No title names") | owner, deepseek | `confirmations/004`, this file |
