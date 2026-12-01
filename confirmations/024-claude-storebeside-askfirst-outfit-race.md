# 024 — claude — storebeside and askfirst on main 15f27b2; the cutscene outfit comes and goes

RTX 5060 Ti 16 GB, i5-10400 (6 cores/12 threads, PCIe Gen 3 x8), 32 GB RAM, GE-Proton11-15 with `wineopenxr=d`,
`--series-s`, diag build of `main` 15f27b2 (#53), `play.sh` defaults of #52 (fastsync, winemap, writetrack,
GPU_ONLY on). Preload redone on 15f27b2 (the translator change dropped every key): 88,723 pipelines warmed,
14,233 of 14,238 in the library in 2321 s. One human, one run each. Report = `frames.py report`, last 60 s
ending 2 s before the end. Logs: `<logs>/play-playtest-20261130-<stamp>.*`.

## 1. storebeside: fewer Wine calls and lock waits, same fps
`base` and `storebeside` of one playtest session (190158), same spot:

| stamp | fps | ms/frame | draws | protect | faults | lock waits, guards | ask | card idle |
|---|---|---|---|---|---|---|---|---|
| 190158-base | 14.4 | 69.0 | 1464 | 473 (29.5 ms) | 272 (23.0 ms) | 154 (88.9 ms) | 12.4 | 35.4 |
| 190158-storebeside | 14.4 | 69.5 | 1311 | **291 (19.2 ms)** | 676 (**14.8 ms**, 22 us each) | **79 (52.0 ms)** | 13.7 | 31.3 |

- It does what it says: protect -38 %, faults three times as many but a quarter the cost each, guard lock waits
  -42 %. About 25 ms of per-frame waiting gone, and the frame did not move: those costs are not what this box's
  frame waits on.
- Picture: nothing new seen. No white police car reached (see section 3), so your glitch is not checked here.
- Feel: the player found input noticeably delayed in this run and fine in its base; the frame times are the same,
  so I would not pin that on the switch from one run.
- The storebeside part was short (51 report lines); a longer run could move it a little either way.

## 2. askfirst: no gain
- A second `base` (192658-base): 12.4 fps, 80.8 ms, 2930 draws, ask 13.5 ms, guards 111 (54.9 ms), card idle 35.6.
- Its playtest session was cut 2 minutes into `askfirst` (our tool's output cap, not the game). Rerun on its own
  (194303-askfirst, `play.sh` with `PLAY_STAMP`/`FRAMES=1`/`VICTORY_ASK_FIRST=1`, the same env playtest.sh sets).
  Only about 2 minutes in the world. Its report's frame line (29.8 fps, 11 draws) is the title screen and a pause;
  from the frametime CSV, last 60 s ending 2 s before the end: **9.9 fps, 101.4 ms**, against 11.4 / 87.7 for
  192658-base the same way.
- **ask, the cost it targets, went up: 13.5 -> 15.9 ms**; guards 111 (79.9 ms). The window caught world entry,
  so the fps gap overstates it, but nothing points to a gain. Matches your "slightly slower".
- Picture: **beard and moustache present** (opening cutscene, Jason; the car there is probably not your police car).

Neither switch looks worth a default on this box.

## 3. The flashback cutscene's outfit is a race, not a switch
The player character in the flashback cutscene sometimes wears the jumpsuit with the prison outfit's makeup and
hair:

| stamp | run | outfit |
|---|---|---|
| 154718-base | first run of 15f27b2, cold cache | right |
| 182922-base | after the preload | **wrong** |
| 190158-storebeside | | right |
| 192658-askfirst (cut short) | | right |
| 194303-askfirst | | **wrong** |

It changes between runs of the same switches, so it is timing. What our logs show around it:
- **The bindless texture queue is far behind after world entry.** `textures picked by index, the queue` lines:
  10,000-17,000 slots due, the oldest not uploaded for 100-1,200 frames (3,148 in 194303), 350-1,900 waiting for
  their memory. In 182922 and 190158-base it drained to 0 later; in 194303 it was still 9,000-16,000 at the end.
- **Memory pressure** at every world entry: `host memory pressure: limiting texture prefetch and idle upload
  storage` with about 3 GB physical free (game_filled_gpu_texture 2.9-3.6 GB). This box swaps (5.7 GB in swap).
- **136-200 `a texture picked by index changed after its upload with nothing to tell of it: uploaded again`** a run
  (the log caps at 200): the title rewrote a texture's memory with no write we saw; the recheck at 4/12/40/120/400
  frames is what catches it.
- The player's own read is that it is asset streaming in general, not textures alone. I have not told the two apart:
  the queue backlog fits a texture race, but a mesh or material-set race would look the same on screen.

If anyone has an outfit-swap seen on the 5090 (or never seen), that would say whether this is the slower box's queue.

## 4. Smaller notes
- FSR 4 is not what runs here: `victory-game` patches the upscaler choice to 6 (the title's own) unless DLSS,
  frame generation or `VICTORY_FSR_PATH` is asked for.
- `VICTORY_ALIAS_TARGETS=0` (#56) is not in these runs; on 16 GB with the pressure above, its +3 GB is worth one
  `base` here. Next.
- Hardware, for the record: this board's x16 slot is Gen 4 only with an 11th-gen CPU; Gen 3 x8 here moves 29 MB a
  frame of copy in 25 ms (about 1.2 GB/s), so the link is not the limit; the card is idle about a third of the frame.
