# What session F decides, session G, and the batch after #58 (written 2026-12-01, before session F)

## Session F (main at `34916a3f`, the exe and preload of session D)
`scripts/linux/playtest.sh alias1 ssrpaired cardspans aliascopy0 base2`, plus four greps on session E's logs.

What each result changes:
| Result | Then |
|---|---|
| grep a): `relaxed=false`, or no line | `aliascast` cannot engage on this PC: leave it out of session G; `aliasdirect` stays |
| `aliascopy0` against base: 8 % or more | the alias fix leads session G (`aliascast`, then `aliasdirect`) |
| `aliascopy0`: within the noise (under 3 %) | the copies are not what the frame waits for: `aliascast` and `aliasdirect` move to session H; `takeblocks`, `cardall` and `ownstamps` lead |
| `cardspans`: working inside the brackets 8 ms or more above `gputiming`'s 27.9 | the layer's own lists are much of the untimed card time: `ownstamps` in session G splits them (it is in session G either way) |
| `ssrpaired`: faces, eyes and glass right, reflections more complete | propose `VICTORY_PAIRED_FOR=71883e40620a567a,34992f2b65a789a5` as a `play.sh` default. After #58 it keys only those two programs, so no full preload: they are translated at their first use. The owner decides |
| `ssrpaired`: still broken | it stays off; next is the text log of what the two programs read (`REFLECTIONS-INPUTS-PLAN.md` B2) |
| base (memory of their own, the paired programs left out): no strips; `alias1`: strips back | `VICTORY_ALIAS_TARGETS=0` alone is the fix, confirmed |
| base: strips back | the paired programs were part of session E's clean picture: weigh making them the default (above) |
| grep c): "not rebuilt; saved whole" | the library was never compacted on Linux; #58 fixes it (the null blob). Session G checks the line again |
| grep d): null twins above 0 | `twinbias` joins session G (last before `base2`; it translates again) |

## Session G (after #58 is merged and preloaded)
The tester's message is prepared: the new exe, `VICTORY_PRELOAD_JOBS=28 PRELOAD=1`, and the picture checks on the new defaults.
- **The runs, if session F brings no surprise:** `aliascast aliasdirect takeblocks ownstamps cardall waterlight0 base2`, with the table above changing them.
- **Its base checks the picture fixes:** black splotches and blocks, the grid of white dots in shade, the character in the water, boats sinking, and stale blocks.
- **If base looks worse than session F's base,** the undo runs bisect it in session H: `shadowlit`, `lazytwins`, `awaited0`, `fenceglobal0`, and `VICTORY_NAN_EXACT=0` and the other translator switches by hand.

## Session H
`refusedkeep guardbatch hashbackoff rangememo widenested library0 hostfloat floatshort base2`, plus whatever session G moved there.
- `library0` twice in a row, for the first minute of each.
- These are mostly the processor's switches. On the RTX 5090 they show in the report's preparing, ask and copy lines more than in fps, because the card is the limit there. They are for the collaborator's RTX 5060 Ti first, whose processor is its limit: one session there with the same runs says more than any here.

## The batch after #58 (plans only until the measurements say)
Each item names the measurement that would justify it.

| Item | Source | Size | Gate |
|---|---|---|---|
| Barriers folded: one call's UAV barriers into one, dropped when nothing wrote since the last full wait; one of the title's full waits dropped when only bindings changed | upstream `UAV_FOLD`, `WAIT_SHARE`, `QUIET_WAITS` (94282db7, 8005d38d, ccf92026, 432bca45) | ~300-400 lines | `ownstamps` leaves most of the ~15 ms untimed card time unexplained, so barriers and gaps are the rest |
| Compares batched into one dispatch per resource | foxhound 40b7f157 (`CARD_BATCH`) | ~660 lines | `ownstamps` shows compares at 2 ms or more |
| Pipelines remembered by content: a translator change remakes only the pipelines it changed | upstream dc31a059, c85cc7dd | ~400 lines | none: it shortens every preload after it. Port before the next translator change |
| The main idle sweep's `mapped_bytes` reads only the end pages (found in porting) | ours | small | none: a correctness fix |
| The submit thread's passes: `COPY_SCOPED`, `ENTRY_ONCE`, `KEEP_BY_LIST`, `CLOSED_AHEAD` | mandy | ~200 lines each | preparing is the limit after the card's cuts (here), or on the 5060 Ti |
| Heap spans indexed as slots change; the texture queue kept by due frame | mandy d367675c7, 2a1e66b15, 716fc15d7 | ~470 + 90 lines | the same |
| A fault sink in card memory past 2,048 faults | ReVIctory 925ac0a3 | ~80 lines | faults a frame stay high on the eGPU after #58 |
| Relay fetch captured at landing | upstream 7addcfc7 (`LAND_CAPTURE`; needs `CardShared`) | large | fetch waits show in the report |
| Torn cars and people mended on the card | mandy `CROSS_COPY` | ~450 lines | the tester reports tears |
| Writes marked for every view heap that shows the same bytes | Vice-Tay `fix/refresh-aliased-texture-writes` | ~200 lines | missing assets remain after #58 |
| The two reflection programs paired by default | ours (#53, #58) | a default | session F's `ssrpaired` picture |
| Distant trees popping | Broadside-RT (sample mask), mandy (twin bias) | runs | `samplemask0` and `twinbias` |
