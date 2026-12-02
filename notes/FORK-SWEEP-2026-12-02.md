# The VIctory family, 45 forks: what is worth taking (2026-12-02)

## Sources
- **The list:** DesignWithTommy's i95 launcher vendors 45 VIctory-family runtimes. For each it keeps:
  - its launch settings and its author's own numbers (`vendor/<name>/I95.toml`);
  - for 15 of them, a full copy of the code (`vendor/<name>/source`).
- **Gone from GitHub on 2026-12-02 (11):**
  - CuteBooty/victory-8gb, DexNom/VIctory, KomanderDG88/VIniVIdiVIci, LooperSalty/AnyXboxX, PastiiJay/klbf-lab;
  - Peppacodes/playablegames-peppa, TaynanGT/Vice-Tay, edsuuu/VI-BR-PORT, randomguy12000/VIctorious;
  - trustno1-coder/VIctory-NVIDIA (our upstream), voidopcode/vilocity.
  - The launcher keeps the code of 8 of them. Upstream's history to 2026-11-30 and Vice-Tay's final commit are in our clones.
- **How it was read:** four read-only reviewers, one per group: NVIDIA speed; NVIDIA mid-range and 8-16 GB; Linux and the last upstream snapshots; AMD and the rest.
  - Every number below is the fork's own, on its hardware, mostly under Windows.
  - Each "ours" claim was checked in our tree at `main` 4244768f. The leads marked *verified* were re-read by hand.

## Ranked leads
| # | What | From | Ours | Why | Size |
|---|---|---|---|---|---|
| 1 | NVIDIA cards run indirect dispatches wider than 65,535 groups (*verified*) | nv8gbgonza df405de (`widest`/`wide_card`; its test passed on an RTX 5090) | `indirect.rs` `widest()`: wide on AMD only. Our own comment says a 67,440-tile list "lost its last 1,905 tiles, the lowest of the picture" | stale light in the bottom tiles of a 2560x1440 scene; fps ~0 | ~50 lines |
| 2 | The 1x1 grey stand-in made opaque (*verified*) | SlaktarnVI dd0bd32 (`VICTORY_ANTI_FLICKER`, alpha part) | `descriptor/host.rs` fills it with `0x80`: alpha 0.5, which flips alpha-tested foliage in and out | distant trees flickering | 1 line + switch |
| 3 | Dropped texture-view notices trigger one full revisit of placed textures (*verified*) | klbf, vinividivici | `descriptor/host.rs`: past 32,768 ranges the list is cleared and only counted. The log's "under texture views (N dropped)" line says whether it happens | grey stand-ins early on | ~40 lines |
| 4 | Each view heap reads the notices from its own cursor | vinividivici | the first heap takes them all | the same | ~60 lines |
| 5 | The longest wait between looks at a slot whose memory is away, counted by time, not frames | rdna and its AMD siblings (`VICTORY_TEXTURE_LOOK_MS`) | divided by the time since the last pass, which they found was often 256 frames | the same; ~9 s at 27 fps (est.) | ~25 lines |
| 6 | A texture refused for want of card memory is tried again after 500 ms | ruff-lab | refused for good | missing textures on 16 GB cards | ~30 lines |
| 7 | A release build for play (*verified*: our diag build asks `GetThreadTimes`, a wineserver round trip, per submission) | SlaktarnVI: 17.0 against 23.5 fps under Wine (RX 7900 XTX); Flamingo ~9 % on Windows | only the diag build was ever measured here | +5 to +15 % (est.) | CI artifact |
| 8 | Copies under 1 KiB by SSE2 moves | upstream 36c23d49 (`VICTORY_SMALL_COPY`, on there): 64 B at 1.4 → 4.8 GB/s | `safecopy.rs`: `rep movsb` only | copy time; +1 to +5 % (est.) | 65 lines |
| 9 | A write fault on a block another thread is opening asks about its one page (`QueryWorkingSetEx`) | VIctory-Neo `VICTORY_PAGE_ASK` | `watch.rs` `writable()`: `VirtualQuery` | title threads' fault time 17 → 3 ms a frame there; +0 to +2 % here (est.) | ~20 lines |
| 10 | Pixel loops with a fixed trip count exempt from the 128 cap (*verified*) | VIctory-RTX3070-8GB a0f6abf | `lower.rs`: every pixel loop cut at 128; the environment BRDF integration runs 256/512 | specular light and reflections; a lead for the checkered windows | ~250 lines, preload |
| 11 | Cube arrays decoded (face operand = 8 × slice + face) (*verified*) | VIctory-RTX3070-8GB 39785ac | `lower.rs`: "taken as a cube, not a cube array" | reflection probes read from the wrong face | ~700 lines, preload |
| 12 | Pipelines with static samplers kept in the library | tapin (`LIBRARY_SAMPLER_ORDER`) | `VICTORY_LIBRARY_STATIC_SAMPLERS`, off; ~1,200 pipelines compiled each start | the first minute and the opening cutscene | no code: the `libsamplers` run |
| 13 | Three list threads on six cores | VIctory-Neo (`cores.rs`: a quarter of logical processors, 2-8) | fixed at 8 | frames over 50 ms about halved there | no code: the `thin3` run |
| 14 | No core file on a crash | SlaktarnVI | absent | a crash of the 20 GB process froze a PC | 1 line (taken, `play.sh`) |

**For 16 GB cards:**
- tapin's texture pool: a smaller copy instead of a held slot, never-shown textures first, blocks compacted (`TEXTURE_PRESSURE_SKIP`, `QUEUE_FRESH_FIRST`, `POOL_COMPACT`);
- upstream's card headroom (`VICTORY_TEXTURE_KEEP_FREE_MB`, `VICTORY_TEXTURE_SOFT_MB`).

**Bigger processor items:**
- the title's own detail settings lowered: hydra had draws -34 % and preparing 37-44 → 19-25 ms, with pop-in (a choice for play);
- root arguments that would be set again unchanged left out (nvhybrid `BIND_FILTER`, kelvaroq);
- reads in place and mapping changes held apart by byte range (klbf `VICTORY_MAPPING_RANGES`);
- El1xr's work moved off the submitting thread (`TEXTURE_HASH_BEHIND`, `FLUSH_BESIDE`, `RESET_ASIDE`);
- tapin's cheaper card-step planning;
- placed texture views queued again when memory under them is mapped (El1xr `VIEW_REPOINT`, 276 lines);
- upstream's `TABLE_SAME` and `FILE_BACKED_PAGES` deserve a read.

## Not for us, or a warning
- **VIctory-Neo's watchdog quieting:** ours already disarms the title's watchdog (`victory-game/src/lib.rs`).
- **Real occlusion queries (El1xr):** a lot of code for little gain; ours never culls, so they cannot be what flickers.
- **nv8gbgonza's lazy copy-back:** built on no-access pages and faults, which cost more under Wine.
- **Thread placement and driver settings for Windows** (VIctory-Neo's `OWN_CPUS`, its driver background work) do not apply.
- **The view-tree wineserver** is already in GE-Proton11-15.
- **foxhound under Wine:** the collaborator's run gave a black screen at ~3 fps. We take single pieces of it, tested here.
- **Warning:** VIctory_sm86 ported foxhound PR #36 (batched descriptor copies and retirements) and reverted it for a black stutter in the sky on an RTX 3090 (c00d62e). Weigh that before porting from foxhound.

## Where they go
- **Session H, as an add-on with no new build:**
  - the `libsamplers` and `thin3` runs;
  - the release build's base;
  - the "dropped" grep on session G's logs, for item 3.
- **Session I's batch:**
  - items 1 and 2;
  - the stand-in cluster, items 3-6;
  - items 8 and 9;
  - the 16 GB items;
  - the processor ports already ranked in `NEXT-SESSIONS-AND-BATCH.md`.
- **A translator batch with one preload:** items 10 and 11.
