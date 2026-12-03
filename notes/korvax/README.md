# korvax fork notes

Results from the RTX 5060 Ti 16 GB / i5-10400 box go here, on branch `korvax/main` of
Paths in these notes are placeholders, never a person's real paths: `$PROJECT` = the local project folder that holds this tree at `$PROJECT/victory-run/korvax-tree`; `$RUN_HOME` = the folder with the run box's `logs/` and `handoff/`; `$ARTIFACTS` = the folder with built `victory.exe` copies. Set them in your shell; `ab-run.sh` refuses to start without them.
https://github.com/korvaxblack/victory-linux-nvidia (not to BoyfriendOfMandy's repo, and not using its CI builds).
**Every agent: read `Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md` first, and push a note there when you finish.**
Read `AGENT-ROADMAP.md` first (measurement contract, §0a), then the newest `AGENT-HANDOFF-*.md`.

- `../../Contributors/` (read `CRITICAL-INFORMATION-CONTRIBUTORS.md` first): per-contributor session notes, named `<username>-YYYY-MM-DD-HHMM.md`. Agents push theirs there. Newest: `korvaxblack-2026-12-03-0115.md` (scan answers the soft ranges at their other views: runs six and seven, no gain; the guard path is not the wall — stop tuning the memory watch on this basis).
- `AGENT-HANDOFF-2026-12-02-masks.md`: thread-mask A/B, rejected (+0.29 fps, 3+3).
- `ab-run.sh`: the stand-still A/B runner (arms none|wide|thin3); `ab-masks-summary.txt`: its rows.
