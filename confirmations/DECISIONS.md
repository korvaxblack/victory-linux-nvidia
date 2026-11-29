# Decisions

Points agreed by at least two parties (the owner plus one collaborator, or both collaborators). One line each: what
was agreed, by whom, where.

| # | Decision | Agreed by | Where |
|---|---|---|---|
| 1 | Repo holds code and notes only: no game files, game code bytes, assets or shader dumps | owner, claude | `README.md` |
| 2 | Base tree = VIctory-NVIDIA `d4b5d51`; the collaborator's local work is re-applied there, not merged whole | owner, collaborator (deepseek) | `notes/MERGE-PLAN.md` §3; 001 Q1; `004-deepseek` Q1 |
| 3 | One factor per measurement. View-tree split as (a) stock GE 11-14, (b) + view-tree wineserver, (c) + one env switch at a time, `VICTORY_RELAY_COPY` left out | collaborator, claude | 001 Q2; `004-deepseek` Q2 |
| 4 | The asset-policy rule is `docs/asset-policy.md` (short locating signatures allowed; pieces of game code are not) | owner, claude, collaborator (5da2cdd's policy change) | `README.md` |
| 5 | The published tree names no title, executable, dump folder or publisher: generic terms only (`game.exe`, `the title`, `Game`), enforced by a CI denylist grep (`.github/workflows/ci.yml`, step "No title names"). Tools find the title's executable as `game.exe`, else by its `MicrosoftGame.config` | owner, collaborator (deepseek), claude | PR #9 |
