# Stand-ins by cause, and the pool's warning (2026-12-04)

For the white and grey stand-ins, the models that sharpen late and the miscoloured or garbled textures that the
fixes so far reduced and did not end. No default changes; a diagnostics build counts, another build is as it was.

**The stand-in by cause.** Every place that leaves a slot with the grey stand-in now says why, finer than the
seven reasons: 14 causes (the table in `docs/reverse-engineering.md`, "Stand-ins by cause"). The framelog has the
slots of each cause at every window's end and the age of the oldest of each (`standin_cause_*`, the last 28
columns); the report's line is "stand-ins by cause (last N s, ...)", right after "the grey stand-in". What each
answers:

| The line names | It means | Where to look next |
|---|---|---|
| `queued` with a high oldest | slots the texture pass never takes: the queue is longer than a pass (4096 slots) or the slot is not made due | the texture queue lines of the report |
| `pass_time`, `pass_bytes` | the pass stops before them every frame: its 250 ms or its bytes a frame are the limit | `VICTORY_TEXTURE_STAGE_MS`, `VICTORY_TEXTURE_STAGE_MB` |
| `pass_room`, `card_full`, `evicted` | the card is full | card memory in the report; `alias1`, a smaller render size |
| `pass_memory` | the PC's commit reserve, a staging buffer or a pool block refused | RAM and commit in the report |
| `unmapped` with a high oldest | the title has not mapped the texture's memory: storage, not our upload | `pageslots`, `texlook0` |
| `gone` | shown, then its memory went (streamed out); the view is let go after 3 s | `VICTORY_TEXTURE_AWAY_MS` |
| `object` | a texture object nothing has used yet | (expected while small) |
| `upload`, `lists` | waits for a list to run: a frame or two | `texatonce0` |
| `refused` | the host makes no view of it: a format, kind or size we do not make | the log's lines on refused views |
| `stale` | its memory holds another texture's view now | |

With `--mem` the harness also records each stand-in's end with its cause and how long it lasted (StandIn records;
the report's section 8, "Stand-ins by cause").

**The pool's warning was a false alarm.** "POOL: the card reads a pooled texture's first level past the end of the
piece it was placed in" (56 lines in every `gputiming` run, the only runs with device-removed data on, which the
check needs) measured two wrong things. Its address came from a descriptor's bytes read as an AMD card's, and
under Proton a descriptor heap's memory is vkd3d-proton's own records, on any card: not an address. And it
measured the level by `GetCopyableFootprints`, the layout of a copy in a buffer (rows at multiples of 256 bytes),
which is larger than the level in memory for every texture whose rows are not a multiple of 256 bytes, up to
more than the whole allocation. By D3D12's rules a placed texture takes the bytes `GetResourceAllocationInfo`
gives for its description from its offset, and the pool cuts exactly that at that alignment: no sizing bug was
found (model test over 6,000 seeded descriptions). The check now checks that rule on every card, and reads a
descriptor's address only on an AMD card under Windows, with the level's bytes in memory.

So the face with another texture's lettering is not explained by the warning. What the pool does do: a piece
used again holds what the texture before it left there, and a level that is not uploaded (a texture streaming
in) would show it. Not proven: `pool0` tests it by eye.

**Runs:** base, `pool0`, base2, at the spot and save where miscoloured textures were seen; a diagnostics build.
- `pool0` against base: do the miscoloured or garbled textures go away. If yes, the pool's reused pieces are
  the cause and the fix is to show a level only once it is uploaded; if no, the pool is cleared.
- In every run's report: "the grey stand-in" and "stand-ins by cause". The cause with the most slots and the
  highest oldest is the one to fix first.

---

# What session J decided, and what comes next (2026-12-04)

Session J's results are in `PLAYTEST-2026-11-30-5090.md` ("Session J").
- **Stay off:** `SMALL_COPY` (faster in 13 of 22 cycles) and `RANGE_MEMO` (10 of 22): neither reached three quarters.
- **The harness recorded five sessions** with nothing dropped. Its first report must not be used yet. Its accounting
  is wrong in five places:
  1. Every frame counts as play: the recorder always passes `Phase::Play`.
  2. Link bytes back count the declared ranges the card compares, not the pieces fetched across the link: 154 MiB a
     frame where a few MiB cross.
  3. Memory counts reserved address ranges, and views of physical pages, as stored bytes: a 24 GiB range the game
     maps pages into made "PC memory today" 83 GiB and the stored-once target 55 GiB.
  4. The ranking lists steps that grow a resource as closing its gap.
  5. Per-frame averages include title-screen frames.
- **Next:** the fixed report runs over the same five recordings: a new diag build, then `victory.sh re report` again,
  with no new sessions. The placement work starts from that report.

---

# What session I decided, and session J (2026-12-03)

Session I's results are in `PLAYTEST-2026-11-30-5090.md` ("Session I").
- **Adopted:** `VICTORY_INDIRECT_WIDE_NV=1`, a play.sh default. It beat both bases (+8.0 %, +8.5 %) and cleared the
  smear at the bottom of the picture. `widenv0` turns it off again.
- **Stay on:** the stand-in fixes (`NOTICE_PER_HEAP`, `TEXTURE_LOOK_MS`, `TEXTURE_RETRY`). `noticeheap0` beat both
  bases with more of our work done, not less: no cause, so the fix stays.
- **Stay off:** `STANDIN_OPAQUE` (the trees still flicker), `FAULT_NO_QUERY`, `PAGE_ASK`, `GUARD_BATCH`,
  `REFUSED_KEEP`.
- **Again, longer:** `SMALL_COPY` and `RANGE_MEMO` (`abcopy`). Each is adopted if faster in at least three quarters of
  at least 20 cycles, with the picture fine.
- **Fixed:** play.sh's thread sampler and the harness's process lookup find the title by its command line, past
  `start.exe` (Wine names the title's process `main`).

## Session J (main with #71, #72, #73 and session I's PR; the diag build; a preload first)

The translator batch (#71) changes translated programs, so the preload makes them again.
1. `abcopy`, 15 minutes on the boat: the copy switches.
2. `gputiming`: the card's time by program, the heaviest first. The reverse-engineering reports do not rank them.
3. The reverse-engineering harness, `docs/reverse-engineering.md` "First use": step 1 once, then step 2's memory
   sessions. The harness places nothing; its reports say what each piece of memory is and what it costs.

---

# The ReVIctory picture batch (built 2026-12-02/03 while session I runs; ReVIctory at 925ac0a3)

The second look at ReTerryDavis/ReVIctory (97 commits since our review at 2a9cb3f4), for the picture faults of the
playtests: grey stand-ins, white faces and late colours in the prologue; walls and floors briefly black; distant
trees flickering; checkered window reflections. Each item was first shown to be at fault in our own code
(file:line in its commit); each is tested against a copy of the code before it, with a model of the ordering where
it changes one and a deliberately broken variant the model must catch. None changes a shader: no preload.

| Switch | Default | What | Source | Run |
|---|---|---|---|---|
| `VICTORY_SWEEP_FIRST` | on | the refreshes of the frame's pass over the heap's buffer views go to the first list of the frame **submitted** that picks views of the heap, not the first translated (which began the pass); if the frame's pass has not ended by then, the newest one that has, and the list that began the frame's pass the rest of it | ReVIctory b2a3e09a | `sweepfirst0` |
| `VICTORY_TEXTURES_AT_ONCE` | on | slots written after the frame's texture passes are made by the next list that picks views of the heap (one early pass, at most 4 ms and 32 MiB, ahead of its draws), not the next frame's pass | ReVIctory dddc21cb (no texture thread here: the pass runs in the list) | `texatonce0` |
| `VICTORY_GLASS_SSR` | off | one byte of the title's reflection pre-pass selector at load (`test cl, 5` to 7): glass takes the pre-pass with a screen-space march, as opaque surfaces and water do; its 16 bytes compared first by length and BLAKE3 hash, none of them kept | ReVIctory b1d65e8b | `glassssr` |
| (none: a count) | | the grey stand-in counted: each title slot's reason and since when; per frame the slots draws read while grey, by reason; the longest; the slots grey at a window's end | ours, for ReVIctory 361624b0/3d2620c3's question | every run with `FRAMES=1` |

**What each answers, and what it costs:**
- **`sweepfirst0`:** lists submitted ahead of the one that began the pass ran on the heap buffers' data of the
  frame before (the model of the old code: 3,582 stale reads in 4,000 frames; with the switch, none). ReVIctory saw
  the frame's culling run on old data and objects vanish for a frame. The trade, also in the code's comments: a
  range is brought up to date once a frame, now at the first reading list's submission, so what the title writes
  into it between that and a later list's submission is seen by the later lists a frame late (before, the lists
  ahead of the one that began the pass had that). No more refreshes than before; a new 5 s line, in the report
  as "heap buffers per frame".
- **`texatonce0`:** the session H log had slots written 8 frames before their upload. Off, a slot written after
  the frame's passes waits for the next frame's pass (grey or empty until then). On, the next list that picks
  views makes it: in the model 9,946 slots a frame sooner and 305 sooner in the same frame, never later. It costs
  one extra pass per round of the heaps' records that wrote waiting slots, at most 4 ms, on a recording thread; on a
  six-core processor (the collaborator's) that is time the other threads lack: `abheap` turns both inside one run.
  The report says "texture passes asked for per frame".
- **`glassssr`:** our ray-tracing structures are not built and glass's miss program is left out
  (`sky_miss_left_out`), so glass's texels of the reflections' image keep whatever they held: likely the
  checkered windows. The risk: the new program (`CS_RayPrePass_Alpha_SSR`) may need the wave-wide fallback, which
  in its opaque sibling once gave green and purple glitter in windows. The report says whether the patch took.
- **The stand-in count:** gives the grey stand-ins a number, instead of the tester's eye. Its line in the report:
  "the grey stand-in". For `noticeheap0`, `texlook0`, `texretry0` and `texatonce0` against base, this is the
  number to compare.

**Not taken:**
- ReVIctory's moved-texture levels (3e76210c, 02cb337a) and `VICTORY_KEEP_MOVED_HELD` (822ef9f0): they mend its
  `keep_safely` / `holds_at`, which we do not have. Our default keeps a slot whose texture moved without reading
  any bytes (`kept_meanwhile`, `keep_shown()=1`); only the opt-in `VICTORY_KEEP_SHOWN=checked` compares bytes
  (first and last 4 KiB). Letting the copy's digest decide in the default would turn some kept slots grey: a
  change of the default picture, not this batch's.
- ReVIctory's texture thread and copy-queue uploads: not in our tree.

**Runs (after session I, on its build or later):** the picture first, then the processor.
- **Part 1, the picture:** base, `sweepfirst0`, `texatonce0`, `glassssr`, base2.
- **Part 2, the processor:** `abheap` (5 minutes).
- On the collaborator's six-core PC, `abheap` first: if the passes cost it frames, `VICTORY_TEXTURES_AT_ONCE=0`
  there.

---

# The translator batch, part 1 (built 2026-12-02; from `FORK-SWEEP-2026-12-02.md` items 10 and 11)

Two fixes of wrong translations, ported from giangero1's VIctory-RTX3070-8GB (GPL-3.0). Each is on in the code with an
`=0` that translates exactly as before, and each is in the shader key: **the session after this merges needs a
preload** (it makes again only the pipelines whose programs these change, if the exe stays in its folder).

| Switch | Default | What | Source | Undo run |
|---|---|---|---|---|
| `VICTORY_LOOP_TRIPS` | on | a loop whose trip count the program fixes (one back edge; an SGPR counter starting from a constant, stepping by constants, compared with a constant) runs that count, up to 65,536, where the stage cap was lower (pixel 128, vertex and mesh 256, compute 4,096). The environment lighting's 256 and 512 were cut at 128: wrong specular light and reflections, and a lead for the checkered windows | a0f6abf `lower/trips.rs` | `notrips` |
| `VICTORY_CUBE_ARRAYS` | on | a cube site whose face operand is 8 × slice + face, or whose `resinfo` reads the face count, or that shares a view with such a site, is a `TextureCubeArray`: face = operand % 8 of slice = operand / 8; the face count is 6 × the host's cube count. Reflection probes and sky and light probes were read from the wrong face and slice | 39785ac `lower/cube_array.rs` | `cubearr0` |

**Proof:**
- **Undo is exact:**
  - `trips`: the old cap kept as `old_loop_cap`; same DXIL and caps for hand-built and 300 seeded programs.
  - `cube_array`: `Lower::image` is too large for an `old_` copy, so the DXIL digests of 16 hand-built and 300 seeded programs were recorded on main at `c01dd6df` (re-record them if another change alters these programs' lowering).
- **The fixes change only what they claim:** a loop bounded by data keeps the cap, and a plain cube is byte-identical.
- **Tests:** victory-shader 386 passed on the merged tree. The cube arrays' WARP test runs in Windows CI.

**Not proven:** in the game. Loops tested at the top keep the cap. A cube array read only at slice 0 with a constant
face looks like a cube and stays one.

**Its session:**
- The preload, then base, `notrips`, `cubearr0`, base2.
- The picture: specular light, reflections, the checkered windows, the sky and light probes.
- With session I part 2's `gputiming` ranking, the next translator work goes to the programs that take the card's time.

---

# Session I's batch (built 2026-12-02 while session H runs; from `FORK-SWEEP-2026-12-02.md`)

Every item is tested against a copy of the code before it. The fixes are on, each with an `=0` that restores the old
code exactly. The other changes are off, each with a run that turns it on.

| Switch | Default | What | Source | Run |
|---|---|---|---|---|
| `VICTORY_NOTICE_REVISIT` | on | after the list of memory notices under texture views overflows (32,768), the next pass makes every placed slot due once | klbf 2d4546c | `noticerev0` |
| `VICTORY_NOTICE_PER_HEAP` | on | the notices in a numbered ring, each view heap with its own cursor (ours let the first heap take them all) | vinividivici 7af243f | `noticeheap0` |
| `VICTORY_TEXTURE_LOOK_MS` | 4000 | a slot whose memory is away is looked at again about every 4 s by the frame clock, not only every pass or 256 frames (9.5 s at 27 fps, 32 s in the opening cutscene) | VIctory-RDNA d5662ea | `texlook0` |
| `VICTORY_TEXTURE_RETRY` | on | a texture refused for card memory (`E_OUTOFMEMORY`) is tried again after 500 ms; held back while anything failed for memory in the last 500 ms or while `VICTORY_ROOM_REAL` sees the budget | ruff-lab 92c5eb2 | `texretry0` |
| `VICTORY_STANDIN_OPAQUE` | off | the 1x1 grey stand-in made opaque (its alpha 0.5 flips alpha-tested foliage in and out) | SlaktarnVI dd0bd32, alpha part | `opaquegrey` |
| `VICTORY_INDIRECT_WIDE_NV` | off | NVIDIA cards run indirect dispatches wider than 65,535 groups, as AMD cards do; capped at the device's `Max1DDispatchSize` where it answers (log `device_says`) | VIctory-NVIDIA-8GB df405de | `widenv` |
| `VICTORY_PLANE_LOCKLESS` | off | plane uploads read without the runtime's mapping lock first, kept only when no mapping change overlapped (foxhound's version kept mixed reads in over 100 of 200 test cases) | foxhound `PLANE_PIN` | `planes` |
| `VICTORY_SMALL_COPY` | off | copies under 1 KiB by SSE2 moves inside the fault range; same bytes and same faults as `rep movsb`, also where the destination begins inside the source | upstream 36c23d49 | `smallcopy` |
| `VICTORY_FAULT_NO_QUERY` | off | a fault waiting while another thread opens its block trusts a bit that opening set, and asks Windows nothing | foxhound 5126fa3a | `noquery` |
| `VICTORY_PAGE_ASK` | off | a fault asks about its one page (`QueryWorkingSetEx`) before the region; Wine 9.0 answers it correctly | VIctory-Neo 976ad1b | `pageask` |

**Not taken:**
- foxhound's `PLANE_SAME` (planes not uploaded again while unchanged). Its model differed from the old code in 48 of 2,000 runs, during video playback. With that mended it still shows a plane a frame late whenever the title writes it after the frame's first use, or lists go out of order: not the same results.
- VIctory-RDNA's texture-lateness meter (timestamps in the texture queue): later.

**Counters (the processor plan's first step; no switch, nothing changes but what is counted):**
- New framelog columns, at the end: the line's thread busy (and by queue kind), taking lists out, standing for lists
  being translated; the title's waits for room and at presents; the list threads' calls and time; the preludes
  inside the steps; the walks over every step of a submission's lists.
- `play.sh` with `FRAMES=1` reads each thread's processor time from `/proc` every 5 s (`RUN.threads.csv`): the
  release build and wineserver included, at no cost inside the process.
- The report gains three lines: the submitting thread's split, the line of submissions, and processor by thread.
- What they decide: whether `victory-submit` is the frame's limit (busy near the frame time), whether it waits for
  the list threads, how big the tail of a submission is (`heaps` + `card copies` + `send`), how big the walks are;
  on six cores, who takes the cores.

**Runs.** Session H's winners are play.sh defaults (#69). A switch wins only if it beats both the base before it
and the base2 after it, with the picture fine (the owner's rule, amended 2026-12-02).
- **Part 1, the picture (7 runs):**
  - base, `noticeheap0`, `texlook0`, `texretry0`, `opaquegrey`, `widenv`, base2.
  - The new exe goes into session H's exe folder, so the preload makes only what twin bias and host float change
    (its marks are kept by the exe's path).
  - `noticerev0` is left out: no notices were dropped on the RTX 5090 PC in session H, so it cannot differ there.
- **Part 2, speed judged inside one run (`VICTORY_AB`, diag build), then the card's time by pipeline:**
  - **Turned inside one run** (each switch read through `asked_for!`, and checked safe to change between calls):
    - `abfaults` (no query, page ask);
    - `abcopy` (small copy, range memo);
    - `abguards` (guard batch, refused keep: both lost single runs in session H with their own counters better);
    - `abconst` (session H's constants once, confirmed).
    Each stays 5 minutes in the world. The report's "A/B turns" lines compare each switch's phases on and off
    within every full cycle (slow drift cancels), and give each combination's fps.
  - **Safe to turn, as checked:**
    - the range memo is now made for every copy while it turns, so copies made in an off phase have one;
    - the opening's bit is set and cleared whatever no-query says;
    - a refusal kept by mistake costs time, not correctness;
    - the constants table is emptied whatever the switch says, and its review tests already flip it per ask;
    - `planes` now turns too, but runs only during video, so it gets no turned run on the boat.
  - **Bracketed by base and base2** (start-time switches):
    - `thin3`, `library0`;
    - `pipewait` (XLauncher's 10 s pipeline wait, for the prologue's black walls);
    - `gputiming` (the card's time by pipeline: the report's "card time by command" line ranks the programs).
    The existing timing serialises the lists but ranks the programs; no new timer is needed for that.

---

# What session G decided, and the next batch (updated 2026-12-01, after session G)

## Session G's answers (`notes/PLAYTEST-2026-11-30-5090.md`)
- **Defaults now** (the owner's rule):
  - `VICTORY_ALIAS_CAST=1` (+16.1 %);
  - `VICTORY_ALIAS_DIRECT=1` (+15.5 %);
  - the two reflection programs paired (+6.5 %);
  - `VICTORY_HEAP=mi` (+4.9 %, within the noise).
- **Left off:**
  - `cardall`: +1.1 %, within the noise, and card memory a 16 GB card lacks;
  - `takeblocks`, `waterlight0`, `alias1`.
  `native1440` is a choice for play.
- **Short-lived targets:** the layer decides by the card's memory, not `play.sh`. They get memory of their own above
  20 GB and share pages on smaller cards (`confirmations/025`: a ~90 s world-entry freeze on a 16 GB card).
- **The card is no longer the limit on the RTX 5090.** With the alias copies gone, the GPU wait is 0.1-0.4 ms and
  preparing is ~26 ms. What comes next is processor work, first.
- **The title's 30 fps cap is live on Linux:** its title screen holds 30.0 fps. It must be lifted before play passes 30.
- **The card's untimed time:** ~8.5 ms of the card's frame is inside the title's lists in no timed command, and our
  own lists take 3.6 ms (sends 3.39, compares 0.10).

## The next batch, ranked for the processor (each with its gate)
| # | Item | Source | Size | Gate |
|---|---|---|---|---|
| 1 | The title's frame interval patched on Linux too, so the 30 fps cap lifts | ours: `play.rs settings()` | small | none: play is at ~26-28 fps |
| 2 | Unchanged single-level R8 textures not uploaded again; read without the runtime's mapping lock | foxhound `PLANE_SAME`, `PLANE_PIN` | ~60-80 lines | none: preparing is the limit |
| 3 | The fault handler asks no `VirtualQuery` while another thread opens the block | foxhound `FAULT_ASK` | small | guard lock waits 15-19 ms summed a frame |
| 4 | Retired objects dropped on a thread of their own | foxhound `BURY_ASIDE` | small | preparing |
| 5 | The submit thread's passes | mandy `COPY_SCOPED`, `ENTRY_ONCE`, `KEEP_BY_LIST`, `CLOSED_AHEAD` | ~200 lines each | met: preparing is the limit |
| 6 | Heap spans indexed as slots change; the texture queue kept by due frame | mandy d367675c7, 2a1e66b15, 716fc15d7 | ~470 + 90 lines | met |
| 7 | A play build: release, no diagnostics' per-call clock or allocation counting; later `dist` with LTO, measured first | foxhound `[profile.dist]` | build scripts | measure against the diag build |
| 8 | Preparing the next submission while one is sent | foxhound `SUBMIT_SPLIT`, `OFF_LINE` | ~700 lines | after 2-6, if preparing still leads |
| 9 | The shader GPU tests (the paired form's among them) run under Wine on NVIDIA, as `victory-gpu`'s are | TuxBox's method | small | none: they have never run there |
| 10 | The programs translated in an approximate half-wave form listed (`VICTORY_HOST_WAVE=32 VICTORY_WAVE_WHY=1 victory translate`), then a run with them paired | TuxBox's exact-or-none rule | none, then a run | none: a lead for blocks and splotches |
| 11 | Barriers folded inside the title's lists | upstream `UAV_FOLD`, `WAIT_SHARE`, `QUIET_WAITS` | ~300-400 lines | when the card is the limit again |
| 12 | Writes marked for every view heap that shows the same bytes | Vice-Tay `fix/refresh-aliased-texture-writes` | ~200 lines | met: missing and stand-in assets remain |
| 13 | The main idle sweep's `mapped_bytes` reads only the end pages | ours | small | none: a correctness fix |
| 14 | The card's time by pipeline without serialising lists (timestamps around each draw and dispatch) | TuxBox `gpu_timing.rs` | ~270 lines | none: finds the ~8.5 ms no timed command carries |
| 15 | A fault marker ring in a readback heap and a 50 ms card sampler, since DRED does not work under vkd3d-proton | TuxBox `diagnostics/gpu_trace.rs` | ~400 lines | the next device loss |
| 16 | Texture slots made due by DirectStorage writes by default | ours (`VICTORY_PAGE_WRITES` bit 2) | a default | session H's `pageslots` |

- **Dropped:** foxhound's compares in one dispatch (`CARD_BATCH`): `ownstamps` put the compares at 0.10 ms.
- **Done:** pipelines remembered by content (#59); the paired reflection programs (now a default).
- **Waiting for their gates:**
  - a fault sink in card memory: faults stay at ~80 a frame;
  - relay fetch at landing;
  - torn cars and people: none reported.

## Session H
In `notes/PLAYTEST-2026-11-30-5090.md`, "Next runs".

---

# Before session G: what session F was to decide, and the batch after #58 (written 2026-12-01, before session F)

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
