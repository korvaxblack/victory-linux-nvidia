# korvax fork notes

Results from the RTX 5060 Ti 16 GB / i5-10400 box go here, on branch `korvax/main` of
`$PROJECT` = the local project folder (the run box keeps these notes and the run tree there).
https://github.com/korvaxblack/victory-linux-nvidia (not to BoyfriendOfMandy's repo, and not using its CI builds).
**Every agent: read `Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md` first, and push a note there when you finish.**
Read `AGENT-ROADMAP.md` first (measurement contract, §0a), then the newest `AGENT-HANDOFF-*.md`.

- `../../Contributors/` (read `CRITICAL-INFORMATION-CONTRIBUTORS.md` first): per-contributor session notes, named `<username>-YYYY-MM-DD-HHMM.md`. Agents push theirs there. Newest: `korvaxblack-2026-12-02-1902.md` (guards still used with the kernel scan on; proposal).
- `AGENT-HANDOFF-2026-12-02-masks.md`: thread-mask A/B, rejected (+0.29 fps, 3+3).
- `ab-run.sh`: the stand-still A/B runner (arms none|wide|thin3); `ab-masks-summary.txt`: its rows.
