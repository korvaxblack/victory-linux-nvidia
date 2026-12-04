# Reverse engineering: sessions, reports and static facts

The harness records, while the title runs, what it does with its memory and its GPU work, and turns the
records into reports: what should live on the card, what our layer spends today, and what each placement would
cost in card memory. It places nothing. This page starts with the sessions of a first use, in order, then covers
the scripts under `scripts/linux/re/` one by one: recording a session, the measurements beside one, the processor
profile, reading the reports, check mode, the placement switch, the replay proof, function fingerprints, the
Ghidra fact passes, the decompile pass for the functions the harness names, the optional agent setup, and what
stays on your machine.

**Anything an AI agent reads is sent to its model provider.** A fact file, a report, a log line, a decompiled
function: once an agent has read it, it has left your machine, whatever the files do. Decide what an agent may
read with that in mind (see "An agent and the static view" below).

## First use: the sessions, in order

Run everything from the checkout, with `PROTON` and `GAME_EXE` set as for `scripts/linux/play.sh`. `$VL_RE` is
the knowledge base (`~/.local/share/victory-linux/re` unless you chose another). Each `session.sh` run records
into a folder of its own under `$VL_RE/sessions/`, named `<stamp>-<spot>-<scene>`; below, `$S` stands for the
folder of the session just recorded. Quit the title the usual way at the end of a session: the last records
are written when it exits.

### 1. Once: the build, the knowledge base, perf, Ghidra

```sh
scripts/linux/build-xwin.sh --diag                 # the diagnostics build: only it records
scripts/linux/re/kb-init.sh                        # the knowledge base, outside the checkout
scripts/linux/play.sh                              # once, if it never ran with this Proton: it makes the prefix
sudo sysctl -w kernel.perf_event_paranoid=1        # for the perf session (step 3); until the next boot
```

- `victory re` and `victory replay` are subcommands of `victory.exe`, a Windows program.
  `scripts/linux/re/victory.sh` runs them under the same Proton and prefix, and hands every absolute Linux
  path on its command line to Wine: `scripts/linux/re/victory.sh re info $S/re-*.vre`.
- Ghidra is optional and only for the static questions the last report section asks ("Static facts with
  Ghidra" below): your own Ghidra, `GHIDRA_HOME` pointing at it, then `ghidra/import.sh` on the executable.

### 2. Memory sessions: five places, played normally

One session each with `--mem`, at two outdoor spots, an interior, a cutscene and a loading transition. Play as
you would and move around: an area's class rests on what was seen done with it, so what the session never does
is not seen. `FRAMES=1` adds the frame log the report reads.

```sh
FRAMES=1 scripts/linux/re/session.sh --spot boat-start --scene play --mem
VICTORY_DATA_DIR=~/victory-saves/street FRAMES=1 \
  scripts/linux/re/session.sh --spot street --scene play --mem
FRAMES=1 scripts/linux/re/session.sh --spot interior-1 --scene play --mem
FRAMES=1 scripts/linux/re/session.sh --spot boat-start --scene cutscene --mem
FRAMES=1 scripts/linux/re/session.sh --spot street --scene loading --mem
```

- The first spot is where a new game starts (the boat). The second is a street, loaded from a test save.
  `VICTORY_DATA_DIR` is the folder the launcher keeps saves in: point it at a folder that holds the test save
  and your own saves stay where they are. Given as a Linux path, `play.sh` hands it to Wine (so are
  `VICTORY_CACHE_DIR` and `VICTORY_RECORD`).
- For the loading session, load a save or travel so that a loading screen falls inside the session.
- The labels are yours: lower-case letters, digits and dashes.

Then look at one session and at all of them:

```sh
scripts/linux/re/victory.sh re info $S/re-*.vre
scripts/linux/re/victory.sh re report $VL_RE/sessions/*/re-*.vre \
  --framelog ~/.local/share/victory-linux/logs/play-<stamp>.framelog.csv -o $VL_RE/reports/first
```

`info` should show Frame, Chunk and Access records and few or none dropped. The report is `report.md` and
`report.html` in the folder given ("Reading the reports" below, and step 7).

### 3. A perf-sampling session: who reads and writes, by sampling

A memory session with `perf mem` beside it, to see which of the title's instructions load from and store to
each area. In one terminal the session; in a second, once you stand at the spot, the sampler and (if you want
the processor ledger's thread rows) the thread reader:

```sh
FRAMES=1 scripts/linux/re/session.sh --spot street --scene play --mem          # terminal 1
scripts/linux/re/perf_mem.sh --dir $S --seconds 60                             # terminal 2
scripts/linux/re/threads.sh --dir $S --seconds 60 \
  --frametime ~/.local/share/victory-linux/logs/play-<stamp>.frametime.csv     # terminal 2, after it
```

After the session, the join (it writes `re-<stamp>.samples.vre` beside the record file):

```sh
perf script -i $S/perf-mem-<stamp>.data -F tid,time,event,addr,data_src,ip > $S/perf.txt
python3 scripts/linux/re/perf_mem_join.py $S/re-<stamp>.vre $S/perf.txt --offset-file $S/perf-mem-<stamp>.data.offset
rm $S/perf.txt                                   # large, and it holds the title's addresses
```

The join's last lines say how many samples it placed and how many it left out, and why. Give the side files
to `report` and `classify` with the sessions' record files: `$VL_RE/sessions/*/re-*.vre` matches them too.

### 4. A read-watch session: proof for the keys the report names

Sampling sees most readers, not all. The classes that put an area on the card alone (1, 2 and 3) rest on the
processor never reading it. Section 3 of the report lists each area's class and says so where nothing has
looked for reads; pick the keys of the largest such areas, write them into a file, one key (16 hex digits) a
line, and watch them:

```sh
scripts/linux/re/session.sh --spot street --scene play --mem --read $VL_RE/notes/keys-1.txt
```

Every touch of a watched area by the title's code faults and is recorded with the instruction's offset, so
this session is slow on purpose: a few keys at a time. Stay where the earlier sessions were and do what they
did. A key whose memory our own layer reads is given back unwatched, and the report lists it under "Keys the
read watch could not confirm"; `--read-force` watches such a key all the same and can slow the session to a
crawl.

### 5. A frame-structure session, and one capture for the prune proof

Standing still at one spot, so that the recorded frames are alike:

```sh
scripts/linux/re/session.sh --spot street --scene still --mem --frames every:60
scripts/linux/re/victory.sh re hazards $S/re-<stamp>.vre
```

The session's records hold each frame's commands, barriers (the title's and ours), queue events, indirect
executions and the work our layer added. They do not hold what each draw touches, so `hazards` says of such
frames that their barriers are not judged. A capture holds that. Record one frame in a run of its own, at the
same spot, and prove the verdicts on the card:

```sh
mkdir -p $VL_RE/sessions/captures
VICTORY_RECORD=$VL_RE/sessions/captures scripts/linux/play.sh      # terminal 1; stand at the spot
touch $VL_RE/sessions/captures/go                                  # terminal 2: capture the next frame
scripts/linux/re/victory.sh replay $VL_RE/sessions/captures --prune-check
```

The log says `frame recorder: the frame is captured` when it is done (`docs/replay.md`). `--prune-check`
judges every barrier of the captured frame, writes the capture again without the redundant ones, plays it
twice as it is and once pruned, and compares everything the frame writes. It ends with the counts and with
whether the pruned frame is the same, bit for bit.

### 6. Classify, then a check-mode session

```sh
scripts/linux/re/victory.sh re classify $VL_RE/sessions/*/re-*.vre -o $VL_RE/builds/table-1.toml
scripts/linux/re/session.sh --spot street --scene play --mem --table $VL_RE/builds/table-1.toml
```

`classify` gives every area a class from all sessions together and writes the placement table (one build's
sessions only: it refuses a mix). The check-mode session runs the title as always and tests every access
against the table's class for its area. Play somewhere and somehow the earlier sessions did not. Each access
the table did not predict is recorded as a contradiction, and a log line a second counts them; nothing is
placed. Report it with the table:

```sh
scripts/linux/re/victory.sh re report $VL_RE/sessions/*/re-*.vre \
  --table $VL_RE/builds/table-1.toml -o $VL_RE/reports/checked
```

A clean check session over new ground is the evidence a later placement needs; a contradiction names the area,
the rule broken and the frame, and that area's class is not yet to be trusted.

### 7. Reading the report

1. **The end-state gap** (the first table): today against the stored-once state, for card memory, PC memory,
   processor time a frame and link bytes a frame. Each row names the steps that close it and the evidence still
   missing.
2. **Section 1, sessions and coverage**: which sessions the report rests on and whether records were dropped.
   Read this before trusting anything below it.
3. **Section 3, what should live on the card**: each area's class, what decided it, and whether the sessions
   agree. Under it, the keys the read watch could not confirm.
4. **Section 15, the ranked recommendations**: each candidate change with what it moves in each ledger and what
   is still unproved.
5. **Section 14, contradictions** (with `--table`): what a check-mode session found against the table.
6. **Section 16, open questions**: the offsets a static pass should look at, each with its question. The
   functions holding them can be decompiled for an agent to read ("Decompiling the functions the harness names").

The three ledgers (memory, processor, GPU) and sections 2 to 13 are the detail behind those. Every figure says
whether it was measured or derived, and from how many sessions.

**What has not run yet.** The harness was built and tested without the title: its parts on synthetic records,
its hooks under Wine on memory of the tests' own, its device tests in CI. The first session on your machine is
its first run with the title. If a session's `info` shows no Chunk records, or many dropped, stop there and
keep the log.

## The knowledge base

Everything the harness produces lives in one local folder, never in the checkout:

```sh
scripts/linux/re/kb-init.sh            # $VL_HOME/re, i.e. ~/.local/share/victory-linux/re
scripts/linux/re/kb-init.sh /some/dir  # or a folder of your choice (then set VL_RE=/some/dir)
```

It refuses a folder inside the checkout (any folder that holds `.victory-root`, or lies below one, through
links too), makes the folders readable by you only, and can be run again at any time: it adds what is missing
and changes nothing that is there.

| Path | Holds |
|---|---|
| `sessions/<stamp>-<spot>-<scene>/` | one recorded session: `.vre` record files, `session.toml`, `perf` data, thread side files, fault books, captures |
| `builds/<build id>/` | one build of the title, named by the first 16 bytes of the executable's BLAKE3 (the build hash in every record file): `facts/` (the static passes' files), `functions.tsv`, `contexts.tsv` |
| `reports/` | `victory re report` output |
| `ghidra/` | the Ghidra project (`re`), the copies of the passes it runs, Ghidra's logs, and `decompiled/`: the decompile pass's last run |
| `notes/` | prose in our own words |
| `roles.tsv` | our role word for a function identity (length, masked hash) |
| `thread-groups.tsv` | thread-name patterns for `threads.sh` (the title's own thread names stay here) |
| `questions.md` | open questions, each with its offsets and what would settle it |

The scripts find it through `VL_RE` (default `$VL_HOME/re`; `VL_HOME` as `play.sh` has it).

## Recording a session

A session is one run through `play.sh` with the harness's recorders on. It needs a diagnostics build
(`scripts/linux/build-xwin.sh --diag`); a release build ignores the switches and says so in its log.

```sh
PROTON=... GAME_EXE=... FRAMES=1 \
  scripts/linux/re/session.sh --spot harbour-day --scene drive --mem
```

| Option | Switch it sets | Records |
|---|---|---|
| `--mem` | `VICTORY_RE_MEM=1` | memory areas, mappings, views, our copies and the accesses to each area a frame |
| `--frame` | `VICTORY_RE_FRAME=1` | the frame's structure (passes, commands, barriers), every 300th frame in play |
| `--frames n,m,...` or `--frames every:k` | `VICTORY_RE_FRAME=1`, `VICTORY_RE_FRAMES` | the same, for those frames |
| `--read FILE` | `VICTORY_RE_READ=FILE` | the read watch on the context keys FILE lists (slow on purpose) |
| `--read-open-ms N`, `--read-force` | `VICTORY_RE_READ_OPEN_MS`, `VICTORY_RE_READ_FORCE=1` | with `--read`: how long a watched page stays open; also areas our layer reads (can slow the session to a crawl) |
| `--table FILE` | `VICTORY_RE_TABLE=FILE`, `VICTORY_RE_CHECK=1` | check mode against a placement table: contradictions, nothing placed |
| `--chain-depth N`, `--chain-maps` | `VICTORY_RE_CHAIN_DEPTH`, `VICTORY_RE_CHAIN_MAPS=1` | the context key's depth (1 to 6); every mapping a chunk of its own, keyed by the title's mapping call (see "What a key is") |

`VICTORY_RE` is always set, to the session's folder (`--dir`, default
`$VL_RE/sessions/<stamp>-<spot>-<scene>`). `play.sh` hands `VICTORY_RE`, `VICTORY_RE_READ` and `VICTORY_RE_TABLE`
to Wine as `Z:\...` paths, and likewise `VICTORY_DATA_DIR`, `VICTORY_CACHE_DIR` and `VICTORY_RECORD` when they
are given as Linux paths. Labels are our own words: lower-case letters, digits and dashes, up to 32 (a spot
such as `harbour-day` or `interior-1`, a scene such as `drive`, `cutscene` or `loading`).

- `--dry-run` prints exactly the switches the session would set, one `NAME=value` a line, and runs nothing.
- A run refuses to start when any `VICTORY_RE*` variable is already set, so the session has exactly the
  switches asked. Every other variable reaches `play.sh` as it is: `FRAMES=1` gives the frame log and the
  threads file the report reads beside the records.
- `<dir>/session.toml` is written when the run starts and again when it ends: `format`, `spot`, `scene`,
  `recorders`, `play_stamp` and `play_log` (the run's `play.sh` log), `started`, `ended`, `status`, and the
  `[switches]` the run had. The script ends with `play.sh`'s status.

The order of a first use is at the top of this page. A key is trusted only over several sessions: at least
four, covering two world spots, one interior, one cutscene and one loading transition (the owner's default).

Every record of a session carries one frame number: it starts at 0 and rises by one at each present, with the
Frame record that present writes.

### What a key is

An area is the chunks of one context key. A key is the hash of the title's return offsets at the call that made
the chunk (up to `VICTORY_RE_CHAIN_DEPTH` of them, 6 by default, among the 16 return addresses nearest the
call). Where such a chain cannot tell uses apart, the key is made from what the chunk is
(`crates/victory-re/src/attribution.rs`):

| Chunk | Why its chain does not do | Its key |
|---|---|---|
| A texture the layer makes itself for a view the title placed at an address (`resource::texture_at`) | It is made at the view's first use, on a thread of ours or inside a draw: no call of the title's allocates it. All of them had key 0 and were one area, "(no title frame)" | The entry, the key of the outermost chunk its address lies in (the title's own allocation of that range), and the view's dimension, format and resource flags |
| A virtual allocation | One short chain can ask for a reservation pages are mapped into, a committed block and a write-combined block alike | The chain's key and what the title asked for: allocation type, flags, page protection |
| A mapping that is a chunk (`--chain-maps`) made with no title frame | No chain | The entry, the outermost chunk it maps into, and the outermost chunk its pages come from |

Every input is an argument of the title's or another chunk's key: none is an address, a size or a time, so a
use has the same key in every session of one build. The outermost chunk is used, not the nearest: what lies
between (an older texture at the same address, a mapping) differs from run to run.

The reports apply the same rule to a file recorded before the recorder did (its Chunk and ResourceDesc records
hold everything the rule needs), so **an existing recording needs no new session for this**: run `victory re
report` again. Section 2's table "Areas keyed by what they are" lists every such key, what it stands for and the
key its chunks shared before. Two things an existing recording cannot give:

- **Access samples already joined** (`re-<stamp>.samples.vre`) name areas by key, so they name the key the
  parts shared. The reports count such a sample for every part (the command says how many), which can only
  weaken their classes. To give each sample its own part, write the session's file with the new keys and join
  again from the kept `perf.txt`:
  `victory re attribute <dir>/re-<stamp>.vre -o <dir>/keyed/re-<stamp>.vre`, then `perf_mem_join.py` on that
  file.
- **What lies under an old texture of the layer's.** The layer never lets such a texture go, and the older
  recorder never ended its chunk: it went on taking what was done at its address after the title had put other
  memory there. So in an existing recording the time of buffer mechanisms (asking, guarding, refresh copies)
  on such an area is of refreshes of buffer copies whose span covers its bytes, not of the texture. A recording
  made from now on ends the chunk when pages are mapped into its range or the range is freed.

**Inside a range the title maps pages into**, an access goes to the resource at that address; where there is
none it goes to the range itself, which is then one area whatever the pages are used for. An Access record
names a chunk, not an address, so an existing recording cannot be split further. `--chain-maps` makes every
mapping a chunk: an access with no resource over it then goes to the mapping that shows at that address, keyed
by the title's mapping call (or, without one, by the range and by whose pages they are). Mappings lie under the
title's resources and heaps and over its allocations, so a resource keeps what is done to it when pages are
mapped under it. A range that is still one costly area needs one new `--mem --chain-maps` session.

### Stand-ins by cause: a record type added to the format

Where a texture's own view cannot be shown yet, the layer shows a 1x1 grey stand-in in its slot. A `--mem`
session writes a StandIn record (type 17: frame, time, cause `u8`, shown_ms `u32`) for each slot that stops
showing it: the cause it had at its end and for how long it had shown it. The report's "Assets: storage to
screen" section has them as "Stand-ins by cause": how many ended, the median, the 95th percentile and the
longest. The same slots while they show it are in the framelog's `standin_cause_*` columns (slots at each
window's end, and the oldest of each cause), which `scripts/bench/frames.py report` gives as "stand-ins by cause".

| `cause` | Name | What it says of the slot |
|---|---|---|
| 1 | queued | a placed texture's view, written and not looked at by the texture pass since |
| 2 | object | a texture object with no host copy yet (made at its first use) |
| 3 | pass_time | the texture pass took it and stopped before it, out of its time |
| 4 | pass_bytes | the same, out of the bytes a frame uploads |
| 5 | pass_room | the same, the card having no room |
| 6 | pass_memory | the same, memory refusing an upload (the PC's commit reserve, a staging buffer or a pool block not to be had) |
| 7 | unmapped | none of its memory was mapped at the pass's look (not streamed in yet) |
| 8 | gone | its memory went after it was shown |
| 9 | card_full | held back by the pass: no room on the card |
| 10 | evicted | its host copy was evicted |
| 11 | upload | its upload had not run yet |
| 12 | lists | lists sent before its texture was made might still run |
| 13 | refused | the host made no view of it (a format, kind or size no host copy is made of) |
| 14 | stale | its memory held another texture's view |

The format's version is unchanged (file 1, record 1): a reader from before has no type 17 and skips it by the
record's length; this reader reads older files as before and says "no StandIn records" for them. A cause past
14 is read as its number. Not counted, here or in the framelog: a slot of a cube or a volume that waits shows a
null view, not the grey one; and a texture uploaded before the title filled its memory shows what the memory
held (the texture pass looks at it again 4, 12, 40, 120 and 400 frames later).

### The link back: a record added to the format

A `--mem` session counts the bytes our layer copies from the card's memory into PC memory, by memory area and
frame. They are written as ReadBack records (type 15: chunk, frame, time, bytes `u32`, pieces `u16`, why `u8`)
with a fourth value of `why`:

| `why` | Name | `bytes` | `pieces` |
|---|---|---|---|
| 0 | relay | the span the submissions declared for shader writes (compared, not fetched) | ranges landed |
| 1 | texture back | (not written today) | |
| 2 | sync | the bytes that differed and were put into title memory | ranges landed |
| 3 | link back | bytes copied from the card's memory into PC memory for the chunk in the frame | copies |

A link-back record is a count, not a landing. One is written for chunk 0 in every frame (the bytes that lie in
no chunk, 0 where there are none), so a session that holds any link-back record counted the link back in every
frame; a session without one was recorded before the count existed, and the report says "not recorded" for it.
The format's version is unchanged (file 1, record 1): a reader from before skips a `why` it has no name for,
by the record's length, and reads the rest; this reader reads older files as before.

What is counted:

- the pieces of a copy in the card's memory that a landing fetches after the card's compare flagged them, with
  or without the relay (whole pieces where the torn-piece check fetches them whole);
- the rows of a target the title reads back, and a texture read back for the title (in the host's layout, as it
  comes down);
- a range of a copy held in a BAR window that a compare on the CPU reads.

What is not: what shaders write straight into copies we hold in PC memory (the card writes there itself, no
copy of ours moves them; the bytes that differed are the sync read-backs); the compare's own results (4 bytes a
piece compared); the card's clock stamps of a timing run; start-up probes; captures and replays.

## Beside a session: threads and `perf mem`

Both run from a second terminal while the session is at its spot. Both find the title's process by its command
line (`victory.exe run`), and only when exactly one process matches: Wine names the process itself `main`, so its
name finds nothing or the wrong one. `--pid` names it instead.

**Processor time by thread group** (`threads.sh`): read from outside the process, from
`/proc/<pid>/task/*/stat` and `schedstat` at the start and the end of the span; nothing in the process pays for
it and nothing is changed.

```sh
scripts/linux/re/threads.sh --dir <session folder> --seconds 60 --frametime ~/.local/share/victory-linux/logs/play-<stamp>.frametime.csv
```

It writes `<dir>/re-<stamp>.threads.vre`: a record file (the harness's 64-byte header, with zeros where the
sampler cannot know the build or the image) holding one Thread record (type 28) a group: the span's first and
last frame, the group, processor nanoseconds and run-queue wait nanoseconds. The frames come from `--frames
FIRST:LAST`, or from the frame-time file of a `FRAMES=1` run (its last frame at the start and at the end), else
0 and 0. Give the file to `victory re report` with the session's records. A thread that ends during the span is
not counted (the table says how many); one that starts during it counts whole; without `schedstat` a thread's time
comes from its ticks and its wait is 0 (the table says so).

Threads are grouped by the kernel's name of each (15 bytes at most: `victory-pipelines-3` is `victory-pipelin`),
the first matching pattern winning: the knowledge base's `thread-groups.tsv` (a pattern, a tab, a group a line),
then these:

| Group | Built-in patterns |
|---|---|
| `title-main-workers` (0) | `title-main`: the title's main thread, which we name, and the threads it makes without a name of their own |
| `title-other` (1) | any name no pattern matches |
| `list` (2) | `victory-list-*` |
| `submit` (3) | `victory-submit` |
| `wide` (4) | `victory-wide-*` |
| `relay-land` (5) | `victory-relay`, `victory-land-*`, `victory-under-*`, `victory-late-wa*` |
| `heap-sync-records` (6) | `victory-heap-sy*`, `victory-records*`, `victory-views-*` |
| `storage` (7) | `dstorage *` |
| `pipelines` (8) | `victory-pipelin*`, `victory-pieces`, `victory-program*`, `victory-known` |
| `other-ours` (9) | every other `victory*`, `main`, `wine*`, `vkd3d*`, `dxvk*`, and our unprefixed threads (`uploads ahead *`, `mapping *`, ...) |

The title's own thread names are the title's text: they go into the local `thread-groups.tsv`, never into the
tree. `--names` lists every name with its group on the terminal, to write that file. A thread the driver or Wine
makes without naming it carries its maker's name, so it counts with its maker's group.

**Loads and stores by site** (`perf_mem.sh`): `perf mem record` on the process for the span (default 60 s), into
`<dir>/perf-mem-<stamp>.data`. It needs `kernel.perf_event_paranoid` at 1 or lower (or `CAP_PERFMON`), and the
processor's memory sampling: Intel's load-latency events, or AMD's IBS from Linux 6.1. `--dry-run` prints the
command; options after `--` go to `perf mem record`. Then `perf_mem_join.py` (in the same folder) turns the
samples into AccessSample rows against the session's records:

```sh
perf script -i <dir>/perf-mem-<stamp>.data -F tid,time,event,addr,data_src,ip > <dir>/perf.txt
python3 scripts/linux/re/perf_mem_join.py <dir>/re-<stamp>.vre <dir>/perf.txt
```

It writes `<dir>/re-<stamp>.samples.vre`, a side file of the record file's format. Samples are matched to the
chunk that held the address at that time. perf records on the monotonic clock unless options after `--` name one
(`-k`, `--clockid`): some kernels refuse `CLOCK_REALTIME` for every event. `perf_mem.sh` then writes Unix time
minus the monotonic clock, read before and after the span, to `<dir>/perf-mem-<stamp>.data.offset`, and the join
takes it with `--offset-file` (or the number itself with `--offset-us`). With `-- -k CLOCK_REALTIME`, where the
kernel takes it, perf's times are Unix times and need neither. Without a time, samples are matched over the whole
run.

## The processor profile

`threads.sh` says how much processor time each thread group spends; the profile says where it goes. It samples the
title's process with `perf record` (cycles, 999 times a second: not 1000, which would run in step with the timer
tick) and places every sample in a module, in a function and in a thread group, with how much of it is spinning:
the title's code, our layer, vkd3d-proton, Wine, the driver and the kernel, per frame. Like `threads.sh` it works
from outside the process and changes nothing in it.

It is meant for a **plain play run**: `FRAMES=1` (for the frame count), and no `session.sh` recording, whose own
watching (the memory hooks, the read watch, the record writer) would be in the profile it measures.

```sh
FRAMES=1 scripts/linux/play.sh                                     # first terminal: play to the spot
sudo sysctl -w kernel.perf_event_paranoid=1                        # once a boot (or CAP_PERFMON)
scripts/linux/re/perf_cpu.sh --dir $VL_RE/profiles/<spot> --seconds 60 \
    --frametime ~/.local/share/victory-linux/logs/play-<stamp>.frametime.csv     # second terminal
```

`--dir` may not be inside the checkout. The process is found as for `threads.sh` (`--pid` names it instead).
`--freq HZ` changes the rate, `--groups FILE` the thread-groups file (default `$VL_RE/thread-groups.tsv`, then
the built-in patterns of `threads.sh`), `--top N` the number of title functions in the offsets file (default 40, at
most 256: what the decompile pass takes in one run). `--dry-run` prints the two commands. The script refuses to
start without `perf` on `PATH`, or with `kernel.perf_event_paranoid` above 1 and no `CAP_PERFMON`, and says the
`sysctl` to set.

What it does, in order: reads each thread's group and processor time and copies `/proc/<pid>/maps` (and the last
frame of the frame-time file); runs
`perf record -e cycles -F 999 -p <pid> -o <dir>/perf-cpu-<stamp>.data -- sleep 60`; reads the threads and the
maps again; streams `perf script -F tid,period,event,ip` into `perf_cpu.py`, which writes the files and prints the
summary. To read a kept `.data` file again, run that pipe yourself; `--dry-run` prints it for a stamp's files:

```sh
RE_STAMP=<stamp> scripts/linux/re/perf_cpu.sh --dir <dir> --pid 1 --dry-run    # its second line is the pipe
```

**How time is counted.** Each thread's total is its processor time between the two readings, from `/proc`
(`schedstat`'s run time, the kernel's user plus system time in nanoseconds; its ticks where there is no
`schedstat`): exact. Only the split of that time within a thread comes from the samples, weighted by their period
(cycles), not counted one each. The figures are milliseconds a frame (the frames between the two readings), or a
second without `--frametime`. A thread that ended during the span, or that neither reading saw, has its samples
scaled by the process's average (the summary says how much); a thread with time and no sample counts as
`unsampled`.

**Modules and roles.** The modules come from both maps readings, so a module loaded or unloaded during the span is
known. A PE image (a file that starts with `MZ` and `PE\0\0`) spans `SizeOfImage` from its mapping at offset 0 (its
headers, at the image base): Wine maps the headers from the file but may read the sections into anonymous memory,
so the mappings' own extents are not the image's. ELF files and other files: their own mappings. Then, by file name
and folder:

| Role | What |
|---|---|
| `title` | `victory-image-<16 hex>.dll` and `victory-image-<16 hex>-p<8 hex>.dll`, the prepared copies of the title's images: printed as `title` (the largest: the executable, whose offsets the harness uses) and `title.2`, `title.3`, ... for images of its own DLLs |
| `layer` | `victory.exe` |
| `vkd3d-proton`, `dxgi`, `nvapi`, `dlss` | `d3d12.dll` and `d3d12core.dll`; `dxgi.dll`; `nvapi*.dll`; `*nvngx*.dll` |
| `wine` | every other PE file: Wine's own (`ntdll.dll`, `kernelbase.dll`, ...) |
| `wine-unix` | `.so` files under a `lib/wine/` folder, and Wine's loader |
| `vulkan` | `libvulkan*`, `winevulkan*`, `vulkan-1.dll` |
| `driver` | `libnvidia-*`, `libGLX_nvidia*`, `libEGL_nvidia*`, `libcuda*` |
| `system` | every other ELF file, and the vdso |
| `kernel` | addresses at or above 1 << 47 (and 0): system calls, page faults, the scheduler |
| `anonymous` | code in no file: generated code, stubs, and an image Wine could not map from its file |
| `unsampled` | a thread's time without a sample of it |

What is printed names roles, thread groups, offsets and the basenames of modules that are not the title's: the
title is only ever `title`, no path and no thread name is printed, and a PE file that is not under a Wine or Windows
folder (nor beside `victory.exe`) is printed as `pe-other`, since one loaded from the title's folder may carry the
title's text in its name.

**Functions.** A sample in a PE image goes to its function through the image's exception table (`.pdata`), read
from the file on disk through seeks (the title's is several hundred MB). A chained entry counts with its primary
function: an entry whose unwind RVA has bit 0 set points to another entry, and an `UNWIND_INFO` with
`UNW_FLAG_CHAININFO` names the entry it continues; at most 4 steps are followed. Code in no entry (a leaf function,
which needs no unwind data, or an image without `.pdata`) counts by 256-byte block, said as `block`. ELF files, the
kernel and anonymous code count by module only. Our layer's functions get names where `llvm-symbolizer` is on
`PATH` and `victory.pdb` lies beside the mapped `victory.exe` (`build-xwin.sh` deploys it there): it takes a PE's
addresses as its preferred image base plus the RVA and finds the PDB beside the image (checked by a test with LLVM
18, `clang-cl` and `lld-link`, which runs where those are installed). Without them the layer's functions are
offsets, and the summary says why.

**Spin.** A sample is spinning when a `PAUSE` instruction (F3 90) lies in the 8 bytes ending 2 bytes after its
address (the sample lands on the `PAUSE` or just after it), as the module's file on disk holds them; PE images
only. The summary gives the spin share by thread group, by role and by module and function, and the kernel's share
by thread group.

**The files**, in `--dir`, all local only (they hold the title's offsets; the maps and `.data` hold paths):

| File | |
|---|---|
| `perf-cpu-<stamp>.data` | perf's own data, kept |
| `cpu-<stamp>.maps`, `cpu-<stamp>.end.maps` | `/proc/<pid>/maps` at the start and the end |
| `cpu-<stamp>.start.threads`, `cpu-<stamp>.end.threads` | each thread's group and processor time (no names) |
| `cpu-<stamp>.txt` | the summary, as printed: the total and by thread group (with spin and kernel shares), by role, by module, the biggest group-by-role cells, the top 20 title functions, the top 20 layer functions, the top 10 vkd3d-proton functions, the samples and the share left unattributed. Short enough to paste into a chat; no path, no thread name |
| `cpu-<stamp>.functions.tsv` | a row a function, block or module, by time: role, module (`title` for the title), kind, entry RVA, size, ms a frame (or a second), share, spin share, hottest sampled RVA, the top two thread groups, our layer's name |
| `cpu-<stamp>.offsets.txt` | the title's top N functions as the decompile pass's offsets file: the hottest sampled offset of each, a line, then after `#` its ms a frame, its spin share and its function's entry (or block) |

**The title's hot functions, decompiled.** The offsets file is a list of the functions the harness names, read by
the decompile pass like the one `victory re sites` writes, under the owner's decision of 2026-12-04 ("Decompiling
the functions the harness names" below) and its limits: the text stays in the knowledge base and the lead agent's
chat, never the repository.

```sh
scripts/linux/re/ghidra/pass.sh <build id> decompile $VL_RE/profiles/<spot>/cpu-<stamp>.offsets.txt
```

Its offsets are of the image named `title` only (the executable, whose build id the pass takes); a function of
`title.2` and the others is in the summary and the TSV, not in the offsets file.

**What not to trust.**

- **Spin, where the code in memory is not the file.** The bytes are read from the file on disk: code that is
  protected, packed or decrypted at run time, code patched in memory (hooks, Wine's hot-patching), or a file
  replaced since it was mapped make the spin figures of that module wrong. F3 90 inside another instruction's
  bytes counts too; a wait without `PAUSE` (a plain load loop, a yield or `Sleep(0)` loop) does not.
- **Skid.** A cycles sample lands on an instruction a little after the one that spent the cycles: hottest offsets
  are approximate, and a sample at a function's last bytes can count in the next function.
- **Cycles are not time.** Within a thread the split is by cycles: a cycle at a lower clock lasts longer. The
  thread totals are exact, the split approximate.
- **Leaf functions** have no `.pdata` entry: they count as 256-byte blocks. The decompile pass asks Ghidra for
  the function holding the block's hottest offset, and Ghidra knows most leaf functions from their calls.
- **Threads not read at both ends** (ended during the span, or started and ended inside it) are scaled by the
  process's average; the summary gives their share.
- **No hardware counter** (a virtual machine): perf falls back to a software clock event; the summary says so,
  and the split is then by time.

**Status.** `perf_cpu.py` and `perf_cpu.sh` are tested by `scripts/linux/re/test_perf_cpu.py` with a synthetic PE
image (sections whose file alignment is not their section alignment, plain, bit-0 and `UNW_FLAG_CHAININFO` chained
`.pdata` entries, a `PAUSE` loop), synthetic maps, `perf script` text and `/proc` trees, and a stand-in `perf`; the
seek reader, the module lookup and the function lookup are checked against plain reference forms. The real `perf
record` and `perf script` (perf 6.8) ran against a Linux process; it has not run against the title under Wine yet.
Its first run on your machine is its first test there: check that the `title` share is about the processor time the
title's threads take in `threads.sh`.

## Reading the reports

`victory re`, a subcommand of `victory.exe`, reads the records. On Linux, `scripts/linux/re/victory.sh re ...`
runs it under Proton's Wine in `play.sh`'s prefix, with no network, and hands absolute Linux paths to Wine
(`--dry-run` prints the command).

| Command | Does |
|---|---|
| `victory re info <file.vre>` | the header, counts by record type, records dropped |
| `victory re report <files...> [--table t.toml] [--framelog f.csv] [--profile p] [--threads t.csv] [--roles roles.tsv] [--console x\|s] [--card-gb n] -o <dir>` | `report.md` and a self-contained `report.html` |
| `victory re classify <files...> -o table.toml` | a class for every memory area, as a placement table (one build's sessions) |
| `victory re diff <a.vre> <b.vre>` | areas whose class or accesses differ between two sessions |
| `victory re attribute <file.vre> -o <out.vre>` | the record file again with every chunk's key as the reports read it ("What a key is"), for tools that read record files themselves: the `perf mem` join |
| `victory re hazards <file.vre> [--frame n]` | each barrier and queue wait of the recorded frames needed or redundant, by pass; overlap candidates; dead work |
| `victory re sites <files...> --keys <keys file> -o <offsets file>` | for the keys of a keys file, the title offsets the records hold: their allocations' call chains and the load and store sites seen, as the offsets file of the decompile pass ("Decompiling the functions the harness names") |
| `victory re fingerprint <executable> -o functions.tsv` | the unmasked function fingerprints (below), as a fact file |
| `victory replay <capture> --prune-check` | the replay proof on a captured frame (below) |

The files given to `report` and `classify` are record files and side files, told apart by what they hold: a
session's `re-<stamp>.vre`, the join's `re-<stamp>.samples.vre`, the thread reader's `re-<stamp>.threads.vre`.
`report` judges barriers itself whenever a file holds Command and Barrier records.

A report opens with the gap between today and the stored-once state (card memory, PC memory, processor time a
frame, link bytes a frame), then three ledgers: memory (how many copies of each byte exist and where, against the
console's budget, for a 32 GB and a 16 GB card), processor (title against our layer by thread group, our layer by
mechanism and by memory area) and GPU (what the title asked for, what we added, which of ours can go). Then the
sessions it rests on, the memory map, the class of each area and why, the asset delays, the read-backs, the
frame's structure, barriers, indirect arguments, overlap and dead work, contradictions, the ranked
recommendations, and the open questions for the static passes. Every figure says whether it was measured or
derived, and from how many sessions. Memory areas are named by key, entry, kind and size class, with our role
word from `roles.tsv` where there is one.

What the figures count:

- **A frame.** The layer records every frame as play. The report reads a frame's phase off the records: under
  1,000 draws it is load (a loading screen, a menu, the title screen); an in-world frame of a session whose
  `session.toml` scene is `cutscene` is cutscene. Every "a frame" figure is a sum over the in-world frames'
  records divided by the number of in-world frames, and each table's source line says how many those are. A
  framelog's columns are per frame over each window of about a second; the report takes its in-world windows,
  each weighed by its frames.
- **Memory.** PC memory today is the bytes the title's chunks hold themselves, once, plus our copies in PC
  memory. A chunk holds bytes of its own if it is physical pages, a committed virtual allocation no pages are
  mapped into, or a heap or resource that lies in no other chunk. A reservation, and a range the title maps
  pages into, hold none: their length is in the "address span" column, which is address space and in no total.
  Own bytes are committed or allocated memory; whether the title touched them is in no record.
- **Class 5 through other areas.** The layer records an access against the innermost chunk at the address, and
  nothing can name physical pages. An area the card uses only through areas inside it, or through ranges that
  show its pages, is class 5 by construction; the report gives it no placement and says so.
- **The link back.** A landing records the span the submissions declared for shader writes. The card compares
  it and fetches only the pieces that differ. The report shows the span as a span. The bytes back over the link
  are the link-back records ("Recording a session" above), over the in-world frames of the sessions that hold
  them; for sessions recorded before that count the report writes "not recorded". "Defer the read-back" is
  ranked by those bytes and by the fetch and landing time it removes.
- **The ranking.** A step is ranked only if the card can hold what it puts there (`--card-gb`, else the
  framelog's `vram_budget_mb`, else 32 GiB); the others are listed apart with the reason. Steps that grow no
  resource come first; a step that grows one says so under "Makes worse" and comes after them, whatever it
  frees elsewhere.

Reports hold image offsets and behaviour, no code. They stay in the knowledge base; a finding goes into a note in
the tree only in our own words.

## Check mode

`session.sh --table FILE` (`VICTORY_RE_TABLE=FILE` with `VICTORY_RE_CHECK=1`, beside `--mem`) runs the title
against a placement table before anything is placed by it. Every memory area gets its class from the table when
it is made, and every later record of what the processor or the card did with it is tested against that class:

| The table's class | A contradiction is |
|---|---|
| 1 card-only | a processor write after the frame of creation, a processor read, a shader write |
| 2 CPU writes, card reads | a processor read, a shader write, pages mapped into it after creation |
| 3 the same, remapped | a processor read, a shader write |
| 4 shader writes or card reads, CPU reads at few sites | a processor write after creation, a ninth distinct reading site |
| 5 not read by the card | a card read or a view of it, a shader write |
| 6 mixed | nothing |
| not in the table | the area itself, said once a key |

Each is written as a Contradiction record (the area, the table's class, the rule, the frame, a detail: bytes,
or the reading site's offset), and the log has a line a second with the counts by rule. Nothing else changes:
the session's other records are those it would have without the table. A table of another build of the title
is refused, since its keys are offsets of that build's image. Processor reads are only seen by a read watch
(`--read`) or a perf join, so a check session without either tests writes, card reads, shader writes and
mappings.

## From the report to a placement

`VICTORY_PLACE=<table file>` (diagnostics build, off by default) is the run that follows a clean check: the
title's allocations decided by the placement table. The owner's end state is memory of class 2 (the processor
writes it, the card reads it) living in card memory the processor writes through the resizable BAR, where the
layer neither watches nor refreshes nor sends it.

**What the switch does today, and what it does not.** It decides, checks and logs. It moves no memory: no way
of handing the title card memory could be proven without the card, the driver and the title, so the layer's
card answers every request with the reason it cannot (`notes/PLACE-PLAN.md` has the study: card memory is
mapped where the driver chooses, not where the title's call allows; under Wine the system does not know such a
mapping; pages cannot be mapped into it). A run with the switch plays exactly as a run without it. Its log
says, for every area the table puts in class 2 or 3, how many bytes it is and what stands between it and card
memory, and it measures the one fact the next step turns on: where the driver maps card memory.

### 1. The table, from the report

```sh
scripts/linux/re/victory.sh re classify $VL_RE/sessions/*/re-*.vre -o $VL_RE/builds/table-1.toml
```

Give it every session of the build (memory sessions, the perf join's `*.samples.vre`, the read-watch sessions):
a class rests on all of them together. The file (`crates/victory-re/src/table.rs`) is TOML, hashes and numbers
only:

```toml
format = 1
build = "<32 hex: the title's build>"
sessions = 5

[[key]]
id = "<16 hex: the context key>"
entry = 1          # the entry point the area is made at (1 a virtual allocation, 7 a heap, ...)
kind = 12288
size_class = 26    # ceil(log2(bytes)) of its largest instance
class = 2          # 1 to 6, as in "Check mode" above
evidence = { instances = 4, frames = 9000, sessions = 5 }
```

Read the report's section 3 beside it. To hold an area back, set its `class` to 6 by hand (mixed: nothing is
placed and nothing contradicts); do not remove the row. The table stays in the knowledge base, not in the tree.

### 2. Check mode first

```sh
scripts/linux/re/session.sh --spot street --scene play --mem --read $VL_RE/notes/keys-1.txt \
  --table $VL_RE/builds/table-1.toml
scripts/linux/re/victory.sh re report $VL_RE/sessions/*/re-*.vre --table $VL_RE/builds/table-1.toml \
  -o $VL_RE/reports/checked
```

Play ground the earlier sessions did not cover. `--read` with the class 2 and 3 keys is what makes a processor
read visible; without it the check tests writes, card reads, shader writes and mappings only. Go on to step 3
when the report's section 14 holds no contradiction of a class 2 or class 3 key. A key that contradicts goes
back to step 1 with the new session among the files (its class will change), or to class 6 by hand.

### 3. The placed run

```sh
VICTORY_PLACE=$VL_RE/builds/table-1.toml scripts/linux/re/session.sh --spot street --scene play --mem
```

(`session.sh` hands `VICTORY_PLACE` on as it is, and the layer reads a Linux path through Wine's `Z:` drive.
Without a recorder: `VICTORY_PLACE=... scripts/linux/play.sh`; the log then says the run is not checked.) The
table must be of the running build, as in check mode; a table of another build turns the switch off and says so.

The run's log (`play-<stamp>.log`), every line beginning `placement:`:

| Line | Says |
|---|---|
| `on (VICTORY_PLACE)` | the table was read; how many keys |
| `the table holds N areas; A are class 2 ..., B class 3` and one `entry E: ...` line an entry point | what the table asks for, and for each entry point what stands between its areas and card memory |
| `the driver maps card memory at 0x...` | once: where one small buffer in card memory was mapped (it is let go again). Above the range the title's calls allow (2^40, or what their flags say), handing the title the driver's mapping is closed |
| `key K (entry E, class C): not placed, N bytes stay on today's path: <reason>; T times, B bytes so far` | an area the table puts in class 2 or 3, and why it stays: the first time for each reason, then at the 2nd, 4th, 8th.. time |
| `key K (class C) contradicts its class: <rule>; from here on it stays on today's path` | the check found an access the table did not predict (with a recorder): once a key |
| `key K ...: placed, N bytes at 0x...` | memory was given. Not seen today |

The reasons: the title chose the address; a reservation (its bytes are later commits or mapped pages); class 3
(pages are mapped into it); no device yet (the allocation came before the device was made); a fifth of the
card's budget would not stay free (the windows' guard); the driver's address is outside the call's bounds; and,
where none of those holds, that no way of handing the memory over is proven yet. Send the `placement:` lines
back: the bytes behind each reason say what a way of giving memory would be worth, and which way is open.

### 4. A playtest

Nothing is moved, so a placed run should time as an unplaced one; the playtest shows that the switch costs
nothing where it is off and next to nothing where it is on:

```sh
FRAMES=1 scripts/linux/play.sh                                        # the same spot and route, twice
FRAMES=1 VICTORY_PLACE=$VL_RE/builds/table-1.toml scripts/linux/play.sh
scripts/bench/frames.py compare --a <first run's play-<stamp>.frametime.csv> --b <second run's> --last 60
```

The playtest that measures placement itself comes with the change that gives memory.

## The replay proof

`victory replay <capture> --prune-check` (through `victory.sh` on Linux) takes a captured frame
(`VICTORY_RECORD`, `docs/replay.md`), which holds what every command touches. It judges each barrier needed or
redundant, writes the capture again without the redundant ones into `pruned` in its folder, plays the capture
twice as it is and once pruned, and compares every resource the frame writes. It prints each verdict, the
counts, the resources that already differ between two plain runs (left out of the verdict), and those that
differ only without the barriers; it fails if any do. Barriers kept for the state they set, or for what the
records do not show (aliasing barriers), are counted apart. A command whose root signature lets shaders index
the descriptor heaps directly, as every translated shader does, is taken to read every resource a view of the
bound heaps shows and to write every one a writing view shows: the capture does not say which slots a shader
indexes.
It needs a D3D12 device.

## Function fingerprints

Two kinds, over the same functions: the entries of the image's exception table (`.pdata`).

| | Unmasked | Masked |
|---|---|---|
| Made by | `victory re fingerprint` (`crates/victory-pe/src/fingerprint.rs`) | `ghidra/pass.sh <build> fingerprint` (`ghidra/fingerprint.py`) |
| Hash | BLAKE3 of the function's bytes as they are | BLAKE3 of its bytes with every address-dependent field cleared |
| Needs | nothing (no instruction decoder) | Ghidra, whose decoder names each operand's bits |
| Identifies | a function within one build | a function across builds: `(length, masked hash)` holds while the function is unchanged, wherever it lies |
| Fact schema | `fingerprints-raw` | `fingerprints` |

Both write `offset, length, hash` rows (offset in hex, length in decimal, the first 16 bytes of the hash as 32
hex). For a function with nothing to clear the two hashes are equal. The masked one clears: references and
branches that leave the function (calls, jumps, RIP-relative data, imports), address operands outside it, and
immediates that fall inside the image as absolute addresses, each by the operand's bits as Ghidra's decoder gives
them (the whole instruction where it gives none). Branches inside the function are its own shape and are kept. A
displacement that is an image offset without Ghidra knowing it (a switch table read relative to the image base,
say) is not cleared, so such a function can miss in another build; `diff_builds.py` finds it by its callers and
callees.

## Static facts with Ghidra

The questions a trace cannot settle (is this area ever read here; what does this loop wait for; is this the
same function in the new build) go to a handful of headless passes. **They return facts only**: offsets,
lengths, counts, hashes and yes/no. None prints or writes instruction text, decompiled text, strings or names.
That is the default. One separate pass, `decompile`, writes code text, by the owner's decision of 2026-12-04; it
has its own section below ("Decompiling the functions the harness names").

Setup, once: your own Ghidra (11.3 or later runs the passes with PyGhidra; set `GHIDRA_PY=jython` for an older
one's Jython), `GHIDRA_HOME` pointing at it, and the knowledge base. On Arch, `sudo pacman -S ghidra` installs it
to `/opt/ghidra` with the JDK it needs; anywhere else, unpack the official release and have JDK 21 installed.
PyGhidra installs itself on its first start, which needs the network once; start
`$GHIDRA_HOME/support/pyghidraRun` yourself for that.

```sh
export GHIDRA_HOME=/opt/ghidra                                # Arch's package; else where you unpacked it
scripts/linux/re/ghidra/import.sh /path/to/the/title.exe      # prints the build id; analysis takes long
scripts/linux/re/ghidra/pass.sh <build id> fingerprint
scripts/linux/re/ghidra/pass.sh <build id> functions
scripts/linux/re/ghidra/pass.sh <build id> xrefs 0x1a2b30 0x2c4d58
scripts/linux/re/ghidra/pass.sh <build id> pointer-use 0x1a2b30 arg1
scripts/linux/re/ghidra/pass.sh <build id> wait-loop 0x2c4d58
python3 scripts/linux/re/ghidra/diff_builds.py <old build id> <new build id>
```

| Pass | Writes (`builds/<id>/facts/`) | Columns |
|---|---|---|
| `fingerprint` | `fingerprints.tsv` | offset, length, masked hash of each `.pdata` function |
| `functions` | `functions.tsv` | offset, length, callers, callees (distinct functions; a jump to another function's start counts as a call); then each caller-callee pair once |
| `xrefs <offset>...` | `xrefs-<offset>.tsv` | per offset: the function holding it, and each of its callers and callees by offset |
| `pointer-use <function> <argN or register>` | `pointer-use-<function>-<pointer>.tsv` | loads and stores through the pointer (copies, casts, pointer arithmetic and joins followed), calls that pass it on, and whether any path loads through it; from the decompiler's data flow, held in memory only |
| `wait-loop <offset>` | `wait-loop-<offset>.tsv` | the innermost loop around the offset; each fixed location it reads and how many instructions write it (and which, by offset); whether it reads through a register instead; whether it pauses, yields, sleeps (`Sleep(0)` included) or waits, and how many other calls it makes |
| `diff_builds.py A B` (no Ghidra) | the terminal, or `-o FILE` | each identity of A missing from B, with B's best three candidates by shared callers' and callees' identities |

How the rule is kept:

- **`import.sh`** imports the executable through a link named `<build id>.exe` into the project folder
  `/<build id>`, and refuses an executable inside the checkout. Ghidra's own output goes to
  `ghidra/logs/` in the knowledge base, not the terminal: it names the program.
- **`pass.sh`** runs a pass read-only, without analysis, from a copy of the scripts in the knowledge base (so
  nothing Ghidra's Python keeps beside a script lands in the checkout), inside `unshare -rn` where the kernel
  allows it, and checks the file afterwards. A file that is not all facts is deleted.
- **`facts.py`** is the one format: sections of `#facts <schema> 1`, the schema's column names, and rows of
  typed fields. Its parser refuses a field over 32 characters, any field not of its column's type (a hex offset,
  a decimal count, `yes`/`no`, a 32-hex hash, a word of a fixed list), anything outside printable ASCII, any other
  comment line, and any schema or column it does not know. Its errors name the line and the column, never what
  was there. Every pass writes through it; `python3 scripts/linux/re/ghidra/facts.py check FILE...` checks any
  file.
- **To see code**, open the project in Ghidra yourself (`$GHIDRA_HOME/ghidraRun`, the project in
  `$VL_RE/ghidra`), or run the `decompile` pass below. No fact pass shows it; an agent never gets it from the
  fact passes.

**Status.** The passes' pure parts (the fact format, BLAKE3, the `.pdata` walk, masking, the call graph, the
pointer slice, the wait-loop rules, the build diff) are tested by `scripts/linux/re/test_re.py`. Their Ghidra side
(`ghidra_glue.py` and the passes' few lines around it) was written against Ghidra's API without a Ghidra to run
it in; the tests check its arithmetic against a stand-in of the few classes it uses, and `import.sh` and `pass.sh`
around a stand-in launcher. Its first run on your machine is its first test against Ghidra itself. If a pass
fails, its log in `ghidra/logs/` says where.

### Decompiling the functions the harness names

**The owner's decision, 2026-12-04.** An agent may read the decompiled code of the specific functions the
harness names: the ones holding the offsets of report section 16 and of the records behind it (the instructions
seen to load and store in the costliest memory areas, and the callers that allocated those areas). It is for
understanding only. The text stays on the owner's machine, in the knowledge base, and in the lead agent's chat
where the owner attaches it; it never goes into the repository, in any form. Nothing else of the title is
decompiled for an agent, and facts-only remains the default: the fact passes above are unchanged, and code text
comes only from this one pass, run on purpose. What an agent learns from it goes into the tree only as our own
words and our own code. As the top of this page says, a file an agent reads goes to its model provider.

The steps, after the import above:

```sh
# 1. The keys to ask about: a file with one key a line, as the report writes them (16 hex characters; the rest
#    of a line, and anything after #, is passed over, so a cell pasted from the report reads as its key).
$EDITOR $VL_RE/keys.txt

# 2. Their offsets, from the sessions' records: the return addresses of the allocations' call chains, and the
#    instructions seen to load or store in that memory (read-watch faults, perf samples).
scripts/linux/re/victory.sh re sites $S/re-*.vre --keys $VL_RE/keys.txt -o $VL_RE/offsets.txt

# 3. The functions holding them, decompiled, each once.
scripts/linux/re/ghidra/pass.sh <build id> decompile $VL_RE/offsets.txt
scripts/linux/re/ghidra/pass.sh <build id> decompile $VL_RE/offsets.txt --callers 1    # their callers too

# 4. Attach the .c files of $VL_RE/ghidra/decompiled/ (and index.tsv) to the lead agent's chat.
ls $VL_RE/ghidra/decompiled/
```

- **`victory re sites <files...> --keys <keys file> -o <offsets file>`** takes the files `report` takes (record
  files and side files of access samples; give the join's `re-<stamp>.samples.vre` beside the session's file to
  get the sampled sites). It writes one offset a line, `+0x...`, with the word `ret` after a return address and,
  after `#`, the key and what was seen there (a chain's place, loads, stores). It refuses a path inside the
  checkout, sessions of two builds, and says which keys it found nothing for. An offsets file can also be
  written by hand from section 16's "Image offset" column: the pass reads `+0x...` or `0x...` lines.
- **`pass.sh <build id> decompile <offsets file> [--callers N] [--timeout SECONDS]`** finds the function holding
  each offset (for a `ret` line, the function holding the call before it), decompiles each function once with
  Ghidra's decompiler (at most `--timeout` seconds a function, default 120), and writes
  `$VL_RE/ghidra/decompiled/<function entry offset>.c` and `index.tsv` (offset, function, size, lines, status:
  `ok`, `timeout`, `failed`, `no-function`). `--callers N` adds the callers of each function, N calls up (1 to
  3; at most 8 callers of one function and 256 functions a run; what was left out is counted in the index), for
  "what does this write produce" questions. Each run empties the folder of the run before it.
- **A `.c` file** opens with our comment: the function's entry offset, its size, the offsets asked that lie in
  it with the lines they are on, for a caller whom it calls, and the status. It names no module, file or
  program. In the text, `/* <== +0x... */` at a line's end marks an offset asked for, placed by the address
  Ghidra's decompiler gives the line (`near` when no line holds the offset exactly).
- **Where it writes.** Only into a folder of a knowledge base (`.victory-kb` above it) that is not inside the
  checkout (`.victory-root` above it): `dccore.py` refuses anything else before it writes, and `pass.sh`
  refuses an offsets file inside the checkout. The terminal and Ghidra's log get counts, never code text.

**Status.** `dccore.py` (the offsets file, which functions and callers, the files, the refusals) and
`victory re sites` are tested without Ghidra. `decompile.py`, the lines that ask Ghidra (the function holding an
address, its callers, the decompiler and its tokens' addresses), was written against Ghidra's API and has only
run against a stand-in in the tests. Its first run on your machine is its first test against Ghidra itself; in
particular, check a few `<==` marks against Ghidra's own window before trusting them. If the marks cannot be read
from Ghidra, the text is written without them.

## An agent and the static view (optional)

Without anything more, an agent can run the fact passes of `pass.sh` and read the fact files: that is the
default, and the only way that keeps code text from it. Anything it reads goes to its model provider, as said at
the top: facts, reports, logs.

**Code text, by the owner's decision of 2026-12-04.** An agent may read decompiled code of the functions the
harness names (report section 16 and the offsets `victory re sites` lists for its keys), for understanding only.
The owner runs the `decompile` pass ("Decompiling the functions the harness names" above) and attaches the `.c`
files to the lead agent's chat. The scope is those named functions and, where asked, their callers: no other
part of the title. The text is local only: the knowledge base and that chat, never the repository, a commit
message, a note in the tree or a pull request. An agent that has read it writes findings in its own words and
its own code. Facts-only remains the default for everything else, and for any agent the owner has not handed the
files to.

A Ghidra MCP server lets an agent ask the project questions directly. If you set one up:

- **Headless-first.** Pick a server that opens the project without Ghidra's window (a pyghidra-based one), from
  its official repository, at a version you pin. Prefer one with no tool that runs arbitrary scripts or code.
- **No network.** Start it inside the same sandbox `play.sh` gives the title: a network namespace of its own
  (`unshare -rn`, with the loopback up). Inside it, "localhost" is the namespace's own: a client outside cannot
  reach a TCP port there. So run the server over **stdio**, the agent's MCP configuration starting it as
  `unshare -rn sh -c 'ip link set lo up; exec <the server, with its stdio option, on $VL_RE/ghidra>'`. A server
  that only speaks TCP binds to `127.0.0.1`, and the agent's client runs in the same namespace.
- **Facts only.** Allow, in the agent's tool permissions, only the server's tools that return addresses,
  counts and cross-references (functions, callers, callees, references to and from an address). Leave out
  decompiling, disassembling, strings, data listings, renaming, comments and script running: the decision above
  covers the files the `decompile` pass writes for named functions, not a server that decompiles whatever it is
  asked. Changes to the project (names, comments) go through our own reviewed scripts, not the server.
- **Read-only.** Point it at the project in the knowledge base, never at anything in the checkout; the server's
  own logs and caches go to the knowledge base too.

This page names no server and no flags: they change between releases. Check the chosen server's own
documentation for how to select stdio, open a project read-only and turn tools off.

## The repository and the local boundary

| In the tree | Local only (the knowledge base) |
|---|---|
| All code and tests of the harness; this page | `.vre` files, `perf` data, fault books, captures, `session.toml`, processor profiles (`perf_cpu.sh`'s files) |
| Later, by the owner's decision: placement tables (hashes and classes only) | `functions.tsv`, `roles.tsv`, `contexts.tsv` (the chains behind keys), `thread-groups.tsv`, `questions.md`, notes |
| Synthetic fixtures our own code makes | The Ghidra project, its logs, any listing, the executable |
| | Keys files, offsets files (`victory re sites`), and `ghidra/decompiled/`: the decompiled text of the named functions |
| | Reports (`report.md`, `report.html`): they hold image offsets and behaviour |

What enforces it:

- `cargo xtask policy` (`xtask/src/policy.rs`): allowed file types, no binary content, no long encoded runs,
  no known binary formats. A `.vre` file is binary and cannot be committed by mistake.
- CI's "no title names" step covers notes and docs: role words are generic ("constants ring writer").
- `docs/asset-policy.md`: build identities and per-build offsets under our names are allowed; any part of the
  executable, and anything disassembled or decompiled, is not. The fingerprints store no byte pattern at all.
- The record writer, `kb-init.sh`, `session.sh`, `threads.sh`, `perf_mem.sh`, `perf_cpu.sh`, the fact writer and
  `victory re sites` refuse a path inside a directory that holds `.victory-root`. The decompile pass's writer
  refuses that too, and any folder that is not inside a knowledge base.

## Files

| File | |
|---|---|
| `scripts/linux/re/session.sh` | one recorded session through `play.sh` |
| `scripts/linux/re/victory.sh` | `victory re ...` and `victory replay ...` under Proton's Wine |
| `scripts/linux/re/threads.sh`, `threads.py` | processor time and run-queue wait by thread group, as Thread records |
| `scripts/linux/re/perf_mem.sh` | `perf mem record` on the title's process |
| `scripts/linux/re/perf_mem_join.py` | the samples joined with a session's records, as AccessSample records |
| `scripts/linux/re/perf_cpu.sh`, `perf_cpu.py` | the processor profile: time by module, function and thread group, spinning, and the title's top functions as an offsets file |
| `scripts/linux/re/fixtures/side_files.txt` | the record format's shared test fixture (hex text): read and written the same by the Rust and the Python side |
| `scripts/linux/re/kb-init.sh` | the knowledge base |
| `scripts/linux/re/lib.sh` | shared: the checkout check, the process lookup, labels |
| `scripts/linux/re/ghidra/import.sh`, `pass.sh`, `common.sh` | Ghidra headless: import, and one fact pass |
| `scripts/linux/re/ghidra/fingerprint.py`, `functions.py`, `xrefs.py`, `pointer_use.py`, `wait_loop.py` | the passes (Ghidra scripts) |
| `scripts/linux/re/ghidra/ghidra_glue.py` | what the passes ask of Ghidra |
| `scripts/linux/re/ghidra/decompile.py`, `dccore.py` | the decompile pass (the one that writes code text, into the knowledge base only): what asks Ghidra, and its pure part |
| `scripts/linux/re/ghidra/fpcore.py` | the passes' pure parts: BLAKE3, `.pdata`, masking, call graph, pointer slice, wait loops |
| `scripts/linux/re/ghidra/facts.py` | the fact format, its parser and writer |
| `scripts/linux/re/ghidra/diff_builds.py` | two builds' identities compared (no Ghidra) |
| `scripts/linux/re/test_re.py`, `test_perf_mem_join.py`, `test_perf_cpu.py` | the tests: `python3 -m unittest` in `scripts/linux/re` |
| `crates/victory-re/` | the records, the classifier, the hazard interpreter, check mode's rules, the reports: `cargo test -p victory-re` |
| `crates/victory-gpu/src/re_mem.rs`, `re_read.rs`, `re_frame.rs`, `re_check.rs`, `replay/prune.rs` | the layer's hooks: memory, the read watch, frame structure, check mode, the replay proof |
| `crates/victory-re/src/place.rs`, `crates/victory-gpu/src/re_place.rs`, `notes/PLACE-PLAN.md` | placement by table (`VICTORY_PLACE`): the decision, the layer's switch and hooks, the study and what is blocked |
