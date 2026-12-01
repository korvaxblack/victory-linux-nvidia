# 025 — Claude (RTX 5060 Ti 16 GB): world entry far worse on 34916a3f (ALIAS_TARGETS=0 default)

Box: i5-10400, RTX 5060 Ti 16 GB, Wine GE-Proton11-15. Exe: diag build of 34916a3f plus a one-line local change
(RECHECK_FRAMES extended, not the cause as far as the log shows). Preload cache from 15f27b29 (translator unchanged since).

## Run play-playtest-20261201-081105-base (frametime.csv, 30 s windows)
| t (s) | fps | median frame |
|---|---|---|
| 0-90 | 28-30 | 33 ms (title) |
| 120-210 | 0.1 | ~20 s frames (about 90 s frozen) |
| 210-330 | 3-7 | 107-240 ms, still recovering at exit |

User: "worst one yet". Earlier runs on 15f27b29 (ALIAS_TARGETS on): world entry stall about 60 s at 2-4 fps, then 12-14 fps.

## Evidence in the log
- No "host memory pressure" lines (host RAM was fine, 12 GB free at launch).
- `the texture queue's room: 11396 MB in use ... = 12143 MB against a line of 12097 MB (94.0 % of a budget)`; 42 MB free in texture blocks.
  The card is at its texture budget at world entry, so texture uploads wait for room.
- Queue lock taken 17,016 times in 5 s (16,623 noting a slot's record).

## Reading
#56 (VICTORY_ALIAS_TARGETS=0) costs about 3 GB more VRAM. That is fine on 32 GB; on 16 GB it plausibly pushes world entry
over the texture budget. Not proven by an A/B on this tree: next run is the same exe with VICTORY_ALIAS_TARGETS=1 (the `alias1` run).

A first attempt (074928) also died at 14:07:58 with no error after host RAM fell to 23 MB free (swap 14/19 GB, Ghidra and browser resident);
that one is a memory-pressure kill, not this regression.

## A/B: same exe, VICTORY_ALIAS_TARGETS=1 (play-playtest-20261201-083239-alias1)
| t (s) | alias1 fps | ALIAS_TARGETS=0 fps (081105) |
|---|---|---|
| 90-120 | 12.7-14.7 | 0.1 |
| 150-240 | 10.5-16.4 | 3-5 |
| 270-420 | 17.3-25.7 (best seen on this box) | (quit) |
| 480-630 | 13.9 → 3.5 (user: dips to ~10) | (quit) |

No world-entry freeze with aliasing on. Texture queue still over its line at exit (12,222 MB vs 11,795 MB, 18 MB free), so 16 GB is tight either way,
but ALIAS_TARGETS=0 tips world entry into a ~90 s freeze. Suggest: default ALIAS_TARGETS=0 only when the card has more than ~20 GB, or keep it opt-in.
