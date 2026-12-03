# Reverse engineering: sessions, reports and static facts

The harness records, while the title runs, what it does with its memory and its GPU work, and turns the
records into reports: what should live on the card, what our layer spends today, and what each placement would
cost in card memory. It places nothing. This page covers the scripts under `scripts/linux/re/`: recording a
session, the measurements beside one, reading the reports, function fingerprints, the Ghidra fact passes, the
optional agent setup, and what stays on your machine.

**Anything an AI agent reads is sent to its model provider.** A fact file, a report, a log line, a decompiled
function: once an agent has read it, it has left your machine, whatever the files do. Decide what an agent may
read with that in mind (see "An agent and the static view" below).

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
| `ghidra/` | the Ghidra project (`re`), the copies of the passes it runs, and Ghidra's logs |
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
| `--chain-depth N`, `--chain-maps` | `VICTORY_RE_CHAIN_DEPTH`, `VICTORY_RE_CHAIN_MAPS=1` | the context key's depth (1 to 6); mappings keyed by their own chain |

`VICTORY_RE` is always set, to the session's folder (`--dir`, default
`$VL_RE/sessions/<stamp>-<spot>-<scene>`). `play.sh` hands `VICTORY_RE`, `VICTORY_RE_READ` and `VICTORY_RE_TABLE`
to Wine as `Z:\...` paths. Labels are our own words: lower-case letters, digits and dashes, up to 32 (a spot
such as `harbour-day` or `interior-1`, a scene such as `drive`, `cutscene` or `loading`).

- `--dry-run` prints exactly the switches the session would set, one `NAME=value` a line, and runs nothing.
- A run refuses to start when any `VICTORY_RE*` variable is already set, so the session has exactly the
  switches asked. Every other variable reaches `play.sh` as it is: `FRAMES=1` gives the frame log and the
  threads file the report reads beside the records.
- `<dir>/session.toml` is written when the run starts and again when it ends: `format`, `spot`, `scene`,
  `recorders`, `play_stamp` and `play_log` (the run's `play.sh` log), `started`, `ended`, `status`, and the
  `[switches]` the run had. The script ends with `play.sh`'s status.

An order that works for a first look (study §8): a session with `--mem`; `victory re report`; a second one with
`perf_mem.sh` beside it and the join; `victory re classify`; a read-watch session (`--read`) on the keys the
report's last section names; a session with `--frame`; a check-mode session with the table (`--table`). A key is
trusted only over several sessions: at least four, covering two world spots, one interior, one cutscene and one
loading transition (the owner's default).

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
samples into AccessSample rows against the session's records.

## Reading the reports

`victory re`, a subcommand of `victory.exe`, reads the records:

| Command | Does |
|---|---|
| `victory re info <file.vre>` | the header, counts by record type, records dropped |
| `victory re report <files...> [--table t.toml] [--threads t.csv] [--framelog f.csv] -o <dir>` | `report.md` and a self-contained `report.html` |
| `victory re classify <files...> -o table.toml` | a class for every memory area, as a placement table |
| `victory re diff <a.vre> <b.vre>` | areas whose class or accesses differ between two sessions |
| `victory re hazards <file.vre> [--frame n]` | each barrier of the recorded frames needed or redundant |
| `victory re fingerprint <executable> -o functions.tsv` | the unmasked function fingerprints (below) |

A report opens with the gap between today and the stored-once state (card memory, PC memory, processor time a
frame, link bytes a frame), then three ledgers: memory (how many copies of each byte exist and where, against the
console's budget, for a 32 GB and a 16 GB card), processor (title against our layer by thread group, our layer by
mechanism and by memory area) and GPU (what the title asked for, what we added, which of ours can go). Then the
sessions it rests on, the memory map, the class of each area and why, the asset delays, the read-backs, the
frame's structure, barriers, indirect arguments, overlap and dead work, contradictions, the ranked
recommendations, and the open questions for the static passes. Every figure says whether it was measured or
derived, and from how many sessions. Memory areas are named by key, entry, kind and size class, with our role
word from `roles.tsv` where there is one.

Reports hold image offsets and behaviour, no code. They stay in the knowledge base; a finding goes into a note in
the tree only in our own words.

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

Setup, once: your own Ghidra (11.3 or later runs the passes with PyGhidra; set `GHIDRA_PY=jython` for an older
one's Jython), `GHIDRA_HOME` pointing at it, and the knowledge base. PyGhidra installs itself on its first start,
which needs the network once; start `$GHIDRA_HOME/support/pyghidraRun` yourself for that.

```sh
export GHIDRA_HOME=~/ghidra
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
  `$VL_RE/ghidra`). No script here shows it; an agent never gets it from these passes.

**Status.** The passes' pure parts (the fact format, BLAKE3, the `.pdata` walk, masking, the call graph, the
pointer slice, the wait-loop rules, the build diff) are tested by `scripts/linux/re/test_re.py`. Their Ghidra side
(`ghidra_glue.py` and the passes' few lines around it) was written against Ghidra's API without a Ghidra to run
it in; the tests check its arithmetic against a stand-in of the few classes it uses, and `import.sh` and `pass.sh`
around a stand-in launcher. Its first run on your machine is its first test against Ghidra itself. If a pass
fails, its log in `ghidra/logs/` says where.

## An agent and the static view (optional)

Without anything more, an agent can run `pass.sh` and read the fact files: that is the default, and the only
way that keeps code text from it. Anything it reads goes to its model provider, as said at the top: facts,
reports, logs.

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
  decompiling, disassembling, strings, data listings, renaming, comments and script running until you decide
  otherwise. Changes to the project (names, comments) go through our own reviewed scripts, not the server.
- **Read-only.** Point it at the project in the knowledge base, never at anything in the checkout; the server's
  own logs and caches go to the knowledge base too.

This page names no server and no flags: they change between releases. Check the chosen server's own
documentation for how to select stdio, open a project read-only and turn tools off.

## The repository and the local boundary

| In the tree | Local only (the knowledge base) |
|---|---|
| All code and tests of the harness; this page | `.vre` files, `perf` data, fault books, captures, `session.toml` |
| Later, by the owner's decision: placement tables (hashes and classes only) | `functions.tsv`, `roles.tsv`, `contexts.tsv` (the chains behind keys), `thread-groups.tsv`, `questions.md`, notes |
| Synthetic fixtures our own code makes | The Ghidra project, its logs, any listing, the executable |
| | Reports (`report.md`, `report.html`): they hold image offsets and behaviour |

What enforces it:

- `cargo xtask policy` (`xtask/src/policy.rs`): allowed file types, no binary content, no long encoded runs,
  no known binary formats. A `.vre` file is binary and cannot be committed by mistake.
- CI's "no title names" step covers notes and docs: role words are generic ("constants ring writer").
- `docs/asset-policy.md`: build identities and per-build offsets under our names are allowed; any part of the
  executable, and anything disassembled or decompiled, is not. The fingerprints store no byte pattern at all.
- The record writer, `kb-init.sh`, `session.sh`, `threads.sh`, `perf_mem.sh` and the fact writer refuse a path
  inside a directory that holds `.victory-root`.

## Files

| File | |
|---|---|
| `scripts/linux/re/session.sh` | one recorded session through `play.sh` |
| `scripts/linux/re/threads.sh`, `threads.py` | processor time and run-queue wait by thread group, as Thread records |
| `scripts/linux/re/perf_mem.sh` | `perf mem record` on the title's process |
| `scripts/linux/re/kb-init.sh` | the knowledge base |
| `scripts/linux/re/lib.sh` | shared: the checkout check, the process lookup, labels |
| `scripts/linux/re/ghidra/import.sh`, `pass.sh`, `common.sh` | Ghidra headless: import, and one fact pass |
| `scripts/linux/re/ghidra/fingerprint.py`, `functions.py`, `xrefs.py`, `pointer_use.py`, `wait_loop.py` | the passes (Ghidra scripts) |
| `scripts/linux/re/ghidra/ghidra_glue.py` | what the passes ask of Ghidra |
| `scripts/linux/re/ghidra/fpcore.py` | the passes' pure parts: BLAKE3, `.pdata`, masking, call graph, pointer slice, wait loops |
| `scripts/linux/re/ghidra/facts.py` | the fact format, its parser and writer |
| `scripts/linux/re/ghidra/diff_builds.py` | two builds' identities compared (no Ghidra) |
| `scripts/linux/re/test_re.py` | the tests: `python3 -m unittest` in `scripts/linux/re` |
