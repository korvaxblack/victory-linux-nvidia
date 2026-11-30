# Review: the CPU side under Wine/Proton, and what to change next (2026-11-29)

**Done since it was written (PR #33):**
- the playtest run `fastsync` (§3.2's `fsync` row, with all three of Proton's settings: `WINEFSYNC=1 WINEESYNC=1 WINENTSYNC=1`);
- each `play.sh` run starts its own wineserver, so the settings can change between runs;
- `bigdirect` out of the default list (a release build only);
- `frames.py report` prints Wine's wait settings, Wine's calls per frame and the waits per frame, from the framelog
  beside the log (part of P5: the report half, not the new counters);
- `STATUS.md` corrected (§0 item 2).

**Corrected by the sweep of every source fork (`SWEEP-2026-11-29.md`, PR #36):**
- **P11 is dropped.** Under Wine the fault (~87 µs each) is the cost, not the guards' lock: halving the lock waits
  left the frame unchanged (RDNA4 `8ca47229`).
- **P10 is demoted.** avatarmanz measured the ranges read as 99% of the copies' spans (`c83e54c`).
- **P8 ranks below `STORE_BESIDE` and P9.**
- **§1.2's "cost follows the megabytes asked" is settled for this tree: the default stays.** The collaborator measured
  `VICTORY_ASK_GAP_KB` at 512 KiB (more calls: 0.2-0.7 fps) and 32 MiB (more megabytes: a far worse tail) against
  8 MiB, and both lose (`PLAYTEST-2026-11-30-5090.md`).
- **§3.2's rows:** `copybeside` is not added (foxhound measured it slower). `softall` may break the title's saves
  (ReVIctory `cdc8ba5f`): check that saving works before trusting it.
- **The other rows are the playtest's second session** (`playtest.sh --second`).
- **The diag build's memory-map walk** is left out of measured runs (`VICTORY_MEMORY_MAP=0`).

**Done since (P5's counters):** §1.3's first four rows are columns at the end of `VICTORY_FRAMELOG`, in the diag and
the release build alike, under `VICTORY_WINE_COUNT=1`, and `frames.py report` prints them:
- `sync_wake_n/_ms` (`SetEvent`, `ReleaseSemaphore`), `sync_reset_n/_ms` (`ResetEvent`), `sync_wait_n` (the `WaitFor…`
  calls, counted and not timed): the layer's calls and the title's imports. A call another module makes (vkd3d-proton
  setting a fence's event) is not counted;
- `heap_alloc_n`, `heap_free_n`: calls of our allocator (a reallocation is one allocation);
- `ranges_wait_n/_ms`, `journal_read_wait_n/_ms`, `journal_note_wait_n/_ms`, `guards_wait_n/_ms`: waits of all threads;
- `refresh_asked_mb`: what `Batch::update` was asked for, beside `copy_mb`, what it copied.

**Done since (P7, the switch; not measured):** mimalloc is a build feature (`mimalloc`) and a switch at run time,
`VICTORY_HEAP=mi`, read once at the process's first allocation (`crates/victory-gpu/src/heap.rs`; the form of
Kemerd/VIctory-NVIDIA-RT, not the two builds P7 below proposes). Unset, the heap is the system's as before.
- Both of our allocators stand in front of the heap chosen, so `heap_alloc_n`/`heap_free_n`, the diag build's sums of
  our blocks and `VICTORY_BIG_DIRECT` work on either. mimalloc's own calls for memory (`VirtualAlloc`, `VirtualFree`)
  go through our import table: they show in `alloc_n`/`alloc_ms`.
- `scripts/linux/build-xwin.sh --diag` links it in (`--no-mimalloc`: not; `--mimalloc`: a release build too). The C
  part is built as C++ against Microsoft's headers, which refuse clang-cl 18 by a version check; the script sets the
  headers' own switch against that. Linked and not chosen, it reserves about 2 MiB of address space and nothing else.
- The run: `scripts/linux/playtest.sh heapmi`; the report's `heap:` line says which heap the run was on. For §5's
  RAM question: 30 minutes with `VICTORY_HEAP=mi FRAMES=1 scripts/linux/play.sh` and 30 without, `ram_resident_mb`
  from `frames.py windows`.
- Tried under Wine 9.0 without a card: the crate's tests give the same results on either heap.

A review and a plan. No code changed. Read at `main` `c66dfe81`. Nothing here was run with the title: there is no GPU
and no game on the review machine. Every number is quoted from a note, a commit or a source line, and every estimate
is marked as one.

**How sources are cited**
- `path:line` with no prefix: this repository at `c66dfe81`.
- `wine@6a4bd25b`: upstream Wine, "Release 11.23" (wine-mirror).
- `valve-wine@0be231de`: the Wine that GE-Proton11-15 pins (`proton-ge-custom` tag `GE-Proton11-15`, submodule `wine`).
- `valve-wine@1729f00e`: the Wine that GE-Proton10-34 pins (same check, tag `GE-Proton10-34`).
- `GE@1112d61`: `proton-ge-custom` master.
- `upstream@829188e9`: trustno1-coder/VIctory-NVIDIA `main`. `mandy@…`, `rdna@…`, `vice-tay@…`: the forks.
- **(second-hand)** marks a line or a commit that a helper session read for this review (one read Wine and GE-Proton,
  one the forks, one upstream) and that I did not open myself. Everything else I read. §6 lists what nobody checked.
  Numbers quoted from a fork's commit by its hash are second-hand unless `MANDY.md` is cited beside them.

## 0. The short version

1. **The launcher never turns on Wine's fast thread wake-ups.** `scripts/linux/play.sh` starts `files/bin/wine`
   itself (`play.sh:58`, `:123`) and sets no `WINEFSYNC`, `WINEESYNC` or `WINENTSYNC` (`play.sh:99-109`). Proton's own
   launcher sets all three (`GE@1112d61 proton:2462-2471`, `:2510-2514`). On GE-Proton10-34 that leaves every wait on
   an event or semaphore as a round trip to wineserver (§2 P1). Nobody has measured it. It costs one environment
   variable to test.
2. **Three things in `STATUS.md` and the checklist need correcting.**
   - The kernel write watch (MR 7871) **is** in GE-Proton10-34, through Valve's Wine
     (`valve-wine@1729f00e dlls/ntdll/unix/virtual.c:410-414`). `STATUS.md:48` says "likely not". So the GE 10 → 11
     run will not show its effect. GE 10 has a switch that does: `WINE_DISABLE_KERNEL_WRITEWATCH=1` (`:3852`).
   - The wineserver view tree needs no custom build any more. It is in tag GE-Proton11-15
     (`patches/wine-hotfixes/em-fixups/0078-server-store-process-views-in-an-rb-tree.patch`) and in upstream Wine
     11.23 (`wine@6a4bd25b server/mapping.c:400-469`). GE-Proton10-34 and the Wine under 11-15 still walk a list
     (`valve-wine@0be231de server/mapping.c:437-466`).
   - `VICTORY_BIG_DIRECT=1` does nothing in the build the checklist uses. The switch lives in the allocator of
     non-diagnostics builds only (`bigalloc.rs:298-300`). The diag build has the counting allocator instead
     (`copystat.rs:467-468`). `play.sh` picks the diag build first (`play.sh:68`), and CI's artifact is the diag build
     (`.github/workflows/linux.yml:94`). The `bigdirect` run as scripted measures nothing.
3. **Most of what the checklist's report sends back cannot tell these mechanisms apart.** The per-frame Wine counters
   exist (`framelog.rs:281-292`), but `frames.py report` does not print them (`scripts/bench/frames.py:202-311`).
   Lock waits, heap calls and kernel-object waits are not in the CSV at all (§1.3).
4. **About 15 switches that attack these costs already sit in the tree or in the parked upstream sync, unmeasured.**
   The cheapest next step is runs, not code (§3).
5. **The one large code item stays the write-tracking provider** (`WRITE-TRACKING-PLAN.md`). This review answers two of
   its open questions from source (§2 P9).

## 1. Where the frame's CPU time goes under Wine

### 1.1 What was measured, and what was not
- **Baseline A** (the collaborator's older tree, GE-Proton10-34, 223.9 ms p50): guard wait 94.68 ms, protection changes
  58.52 ms, write-watch asks 73.83 ms, relay idle 64.86 ms a frame (`GUARD-HANDOFF-REVIEW.md:8-9`). Copies out
  71.2 ms / 93.9 MB, back 91.0 ms / 44.8 MB, GPU 73.2 ms (`confirmations/004-deepseek`, claim 8).
  **These are sums over all threads and they overlap.** They cannot be added up to a frame.
- **Baseline B** (`main`, same spot): 150 ms p50 (`STATUS.md:8`). **No split of that run is in the repository.** Every
  per-mechanism figure below for `main` is therefore either baseline A's or an estimate.
- Requested against copied: 3,935 MB of refreshes asked for, 94 MB copied; one 182.5 MB buffer asked for 15.5 times a
  frame (`GUARD-HANDOFF-REVIEW.md:30-36`).

### 1.2 Per mechanism

| Mechanism | What the layer does | What Wine does for it | Counters today |
|---|---|---|---|
| **Guards: making blocks read-only** | `guard()` finds the blocks written since last time and protects them by runs (`watch.rs:2517-2628`, `protect_here` `:2817-2888`). Each other view of the same page is protected one 64 KiB block at a time (`protect_alias` `:2758-2814`) | `NtProtectVirtualMemory`: blocks signals (2 `rt_sigprocmask`), takes the one `virtual_mutex`, one `mprotect` (`wine@6a4bd25b dlls/ntdll/unix/virtual.c:5477-5493`). No wineserver. **The range must lie in one view** or the call fails (`:5479`, `find_view` `:1264-1280`). With one view a page, every run of two blocks or more fails first, then goes block by block (`watch.rs:2859-2874`) | `protect_n`, `protect_ms` (all `VirtualProtect`, `wincount.rs:119`). Diag log: "blocks made read-only", "ms changing protections" (`host.rs:8967-8970`) |
| **Guards: the title's write faults** | The handler opens one block with one `VirtualProtect`, without the guards' lock (`open_unlocked`, `watch.rs:1610-1672`; on by default, `:1570`) | SIGSEGV on the signal stack, `virtual_mutex` in the handler (`virtual.c:4556`), exception copied to the user stack, vectored handlers, our `VirtualProtect`, `NtContinue`. About 5 kernel entries, the mutex twice, no wineserver (`virtual.c:4548-4610` read; the signal and return path second-hand, `signal_x86_64.c`) | `faults_n`, `faults_ms`: **our handler only** (`watch.rs:3632-3634`). Diag: faults with and without the lock (`watch.rs:264-283`) |
| **Guards: the lock** | One `Mutex<Guards>` for all of it (`watch.rs:2291`, `:2305`) | Nothing: ours | Diag log only: "guards" waits (`watch.rs:245-256`, `:264`) |
| **Write-watch asks** (private memory) | `GetWriteWatch` with reset, one call per asked run (`kernel_written`, `watch.rs:416-466`); one asking a submission (`VICTORY_ASK_ONCE`, on, `watch.rs:697-703`) | With the kernel watch: signal mask, `virtual_mutex`, then `PAGEMAP_SCAN` over the whole asked range, 256 regions a call (`valve-wine@0be231de dlls/ntdll/unix/virtual.c:422`, `:520`). The cost follows the megabytes asked, not the pages written. Without it: a fault for every first write, and `mprotect` on reset | `watch_n`, `watch_ms`; `ask_ms`, `ask_finding_ms` (submitting thread, `framelog.rs:253-254`) |
| **Views mapped and unmapped** | `MapViewOfFile3` / `UnmapViewOfFile2` on placeholders (`xmem.rs`, `show`/`hide`); soft views for the page-mapping copies (`play.rs:89`) | Map: 2 wineserver round trips, the second under `virtual_mutex`. Unmap: 1, under the mutex (second-hand: `virtual.c:3385-3450`, `:6439`). The server walks a list of every view before Wine 11.23 / GE 11-15 | `map_n`, `map_ms`; the M line of `VICTORY_DSTORAGE_LOG` |
| **Questions about memory** | `is_view` (`watch.rs:2650-2684`), `uncommitted_end` (`:2891`), `writable` in the fault path (`:3752`, `:3769`), `placeholder` (`:1847`, two calls a question under Wine, `:1910-1924`) | `virtual_mutex`, then a walk of the protection bytes to the end of the run (second-hand: `virtual.c:5612-5665`). No wineserver, because our sections are `SEC_COMMIT` under Wine (`xmem.rs:803`) | `query_n`, `query_ms` |
| **Copies** | `Shadow::update` → `writes()` → `copy_stale` (`shadow.rs:4475-4580`, `:4636`). The big copy is `rep movsb` (`safecopy.rs:9`, `:30`) | Nothing, unless a page faults | `copy_ms`, `copy_mb`, `texture_*`, `back_*`. **`copy_ms` is the whole refresh, asking and guarding included** (`host.rs:9429-9439`), not the copying |
| **Waits for flights and the card** | Fence waits through Win32 events (`host.rs:340-341`, `:4071-4076`, `:5589-5607`, `:5896-5898`, `:6172-6177`, `:6686-6694`); the title's fence events set by us (`fence.rs:84`) | With no fast sync: a wineserver round trip per wait and per wake (§2 P1) | `flights_wait_ms`, `under_flights_ms`, `gpu_wait_ms`, `card_idle_ms` (`framelog.rs:255`, `:264`, `:267`) |
| **Allocation and heap** | The system heap through Rust's allocator (`copystat.rs:426-465`, `bigalloc.rs:276-296`) | Wine's own heap in ntdll; blocks of about 1 MiB and more are virtual-memory calls under `virtual_mutex` (inference from `bigalloc.rs:9-17`, not re-read in Wine) | `alloc_n`, `alloc_ms`: `VirtualAlloc`/`VirtualFree` through our import table only (`wincount.rs:131-133`). Heap calls: none |
| **Locks and threads** | Submission lock; `ASKING` range holds (`watch.rs:289-309`); journal `RwLock` (`:219`); pools for landing, views, records (`land.rs:54`, `:348`, `:363`) | `virtual_mutex` is shared by every row above | `lock_wait_ms` is **the submission lock only** (`host.rs:6348`). The rest: diag log |

### 1.3 Counters that are missing
| Missing | Why it matters | Where it would go |
|---|---|---|
| Kernel-object waits and wakes a frame (`SetEvent`, `ReleaseSemaphore`, `WaitFor…`) | The only way to size P1 from inside the layer | a `sync` group in `wincount.rs` (the title's imports are already bound through it) |
| Heap calls a frame, ours | Sizes P7 (mimalloc) before it is built | two relaxed adds in `Counting` and `Direct` |
| Waits for the guards' lock, the journal and the range holds, in the CSV | Today they exist only as a log line in diag builds (`watch.rs:245-264`) | `framelog.rs` columns from `WAITS` |
| Megabytes of refresh asked for, in the CSV | The 3,935 → 94 MB finding came from a diag-only table (`host.rs:9434-9435`) | one atomic in `Batch::update` |
| The whole cost of a guard fault | `faults_ms` starts inside our handler; the signal, Wine's handler and the return are outside it | not countable in the layer: RDNA4's `wine-bench` fixture measures it per Proton (`WINE-MAP-PORT-PLAN.md:103-104`); not in this tree (`tests/fixtures/` holds `hle-probe` only) |
| Which sync backend Wine runs | Decides P1 | read on the tester's box (§3.1) |
| Wineserver's CPU share | 37-43 % of a core was seen once (`confirmations/004-deepseek`, claim 2) | `pidstat`, by hand |

## 2. Proposals, by expected gain for the effort

Each gain is a range with its reasoning. "After the sync" means the code it touches changes in the parked upstream
sync (§2.1), so writing it first means writing it twice.

### 2.1 What the parked upstream sync already holds
1,280 commits (752 without merges) from merge base `e1f2eb60` to `upstream@829188e9`. For this review's subject (the
table is second-hand, except `ee85549b`'s message, `53af8605`'s subject and `docs/linux-proton.md:291-316`, which I
read):

| Upstream | Switch and default there | What | Overlap with this plan |
|---|---|---|---|
| `ee85549b` | none | Under Wine a placeholder question makes no host call after the first. Claimed **on Proton**, 14900KF + RTX 4090: about 16,000 `VirtualQuery` a frame under the guards' lock, 18.6 → 20.5 fps | Replaces our two-call answer (`watch.rs:1910-1924`). Expect a conflict in `placeholder()` |
| `27d312d3`, `20c5818d` | none | "Nothing new" answered without locks (an atomic table beside the journal); `guard()`'s clean check by word masks | Cuts the cost of each of the 15.5 requests. Rewrites the code P10 and P11 touch |
| `7fcac7f1` | `VICTORY_FAULT_ASK` (off = new path) | A fault that waits for another thread's opening reads a bit, not `VirtualQuery`. Claim: 35-46 calls of 0.3-0.4 ms a frame | Fault path, `watch.rs:3752` |
| `53af8605` | `VICTORY_RANGE_LOCK=1` (off) | A read of title memory waits only for a remap that meets its range. Claim: up to 550 ms a frame summed over threads at scene changes | **None of the proposals below touches the mapping lock.** Its meeting with `VICTORY_WINE_MAP`'s remap path is unread |
| `14a1849d`, `2fd6a418`, `311cbba7` | `VICTORY_ROOT_TAILS`, `ROOT_SAME`, `CBV_ONCE` (off) | Fewer refresh requests at bind time | The same aim as P10 |
| `acc6df7d`, `4e42a1d8`, `c2aaf907`, `c2121de9` | `VICTORY_FRONT_SIFT`, `FLUSH_SIFT`, `NEW_BATCH` (off) | Spans known to copy nothing leave before the write-watch asking | Fewer megabytes for `PAGEMAP_SCAN` to walk |
| `f7cc776d`, `e3985af9` | `VICTORY_LAZY_COMPARE_MB`, `LAZY_NARROW` (off) | The 174 MB heap compared about 12 times a frame: only pieces written lately. Claim: submitting thread 49.5 → 45.8 ms | Same buffer as our 15.5× |
| `fce316bc`, `4dcd6460`, `ed5e392f`, `f24d260e` | `VICTORY_FORWARD_PLACED`, `TEAM_FAST`, `LATE_FILLS`, `CUT_WAITING` (off) | Other ways not to wait for flights | The same wait as P6 |
| `b2dfede2` | `VICTORY_REMAP_SAME` (on) | A mapping that shows the same pages is not unmapped and mapped again | Fewer map calls and guards that stay valid |
| `50bef02a` | `VICTORY_KEEP_GUARD_LOCK` (off) | `guard()` keeps the lock where it dropped and retook it | P11 |

Not upstream in any form: per-run unguarding, `PLACED_TITLE`, `LAND_SAME`, mimalloc, any change to the guards' one
mutex (second-hand). All upstream numbers are Windows claims except `ee85549b`.
Upstream's Linux note also warns that `VICTORY_FAULT_UNLOCKED=1` with `VICTORY_GUARD_HOT=50` ended the title twice.

### P1. Fast kernel-object waits: check, then turn on (launcher only)
- **What changes.** Nothing in the layer. A run with `WINEFSYNC=1`; if it wins, `default WINEFSYNC 1` beside
  `play.sh:99`, and a log line saying which backend runs.
- **Evidence.**
  - GE-Proton10-34: fsync only with `WINEFSYNC=1` (`valve-wine@1729f00e server/fsync.c:62`), esync only with
    `WINEESYNC=1` (`server/esync.c:54`), no ntsync in the server. `play.sh` sets neither. So on that runner, with our
    launcher, both are off for certain.
  - GE-Proton11-15: ntsync is used when `/dev/ntsync` opens, unless `PROTON_NO_NTSYNC` (`valve-wine@0be231de
    server/inproc_sync.c:53-56`); fsync still needs `WINEFSYNC=1` (`server/fsync.c:61`). So it depends on the
    tester's kernel module.
  - The server is one thread. Before the view tree it also spends 2.3-5.5 ms on one unmap at 136,000 views
    (`confirmations/004-deepseek`, claim 2). A wait that goes through it queues behind that.
  - What goes through it: the layer's fence waits and the title's events and semaphores (§1.2). What does not: Rust's
    own locks and condition variables (inference: they wait on an address, which Wine serves with a futex; not
    re-read).
- **Expected gain.** 0-20 % of frame time (estimate). The low end holds if the title waits mostly on its own
  locks. The high end holds if "relay idle" (64.86 ms in baseline A) and the waits for the card are partly wake-up
  latency through a busy server. Nobody has counted the calls: the first step is §3.1's check, which is free.
- **Risk.** Picture: none (it is how Proton runs every game). Crash: a wineserver left from the run before must be
  gone when the setting changes, or Wine refuses (`valve-wine@0be231de dlls/ntdll/unix/fsync.c:476-478`).
- **Switch.** Not a `VICTORY_*` one: `WINEFSYNC=1` in the environment (the launcher keeps any `WINE*` already set,
  `play.sh:86`).
- **Measure.** Row `fsync` (§3.2). Frame p50, `gpu_wait_ms`, `flights_wait_ms`, `card_idle_ms`, `after_send_ms`;
  wineserver's CPU share.
- **Size, files.** 3-6 lines, `scripts/linux/play.sh`. One more line in `playtest.sh` to end the wineserver
  between runs.

### P2. The runner: GE-Proton11-15, stock
- **What changes.** The Proton folder. No custom wineserver build.
- **Evidence.** §0 item 2. The view tree's own claims: 54.7 % of wineserver time in the list walk at about 20,000
  views (GE's patch message, second-hand); 2.7-4 → about 20 fps on one RTX 5080 (`vice-tay` README, no logs);
  19.1/19.3 against 13.7/15.3 fps (`upstream@829188e9 docs/linux-proton.md`). The same Wine also backs sections with
  a memfd (`valve-wine@0be231de server/mapping.c:395`), which P9 wants.
- **Expected gain.** Already the top Linux lead in `STATUS.md:44-47`; unchanged. What is new is that it is a
  download.
- **Risk.** The layer has not run on GE 11 on the tester's box (`confirmations/004-deepseek`, Q2). GE 10 → 11-15
  changes the view tree, the sync backend and the section backing together. To keep one factor a run, the tester's
  GE-Proton11-14 with and without its view-tree wineserver still isolates the tree (`STATUS.md:64-66`).
- **Switch.** None: the `PROTON` folder.
- **Measure.** `map_n`, `map_ms`, frame p50, wineserver's CPU share. Separate sessions: `PROTON` is not a row.
- **Size, files.** None.

### P3. Take the upstream sync before writing copy or lock code
- **What changes.** The merge `UPSTREAM-SYNC.md` describes, with its hardware gate.
- **Evidence.** §2.1: one Proton-measured fix (`ee85549b`, +10 % there), lock-free filters that are always on, and
  about 15 switches for the same costs. Our `query_n` column says at once whether `ee85549b`'s problem is ours.
- **Expected gain.** 0-10 % from the always-on parts (estimate: `ee85549b`'s claim is the ceiling, and our tree
  already removed most of those queries, `watch.rs:1898-1903`). More from its switches, each to be run.
- **Risk.** It rewrites `watch.rs` and `xmem.rs`, where `VICTORY_WINE_MAP`'s hooks sit. `scripts/linux/wine-tests.sh`
  must pass again, both ways. No launcher default for memory changed upstream (second-hand).
- **Switch.** None for the merge; its own switches stay off.
- **Measure.** The hardware gate (`UPSTREAM-SYNC.md`, §2 step 5): the baseline before and after; `query_n`,
  `copy_ms`, `ask_ms`, picture.
- **Size, files.** A merge, not new lines. Conflicts expected in `watch.rs` (`placeholder()`, `guard()`), `xmem.rs`,
  `host.rs`.

### P4. Switches that exist and need one run each
None of these is new code. "Launcher" is `SETTINGS` in `apps/victory/src/play.rs`.

| Switch | Default now | What it does for a Wine cost | Evidence | Read |
|---|---|---|---|---|
| `VICTORY_RELAY_COPY=0` | launcher sets 1 (`play.rs:65`) | Where the relay's fetches run (`host.rs:3150-3168`) | The collaborator's own tree measured 1 slower: 240.5 against 219.8 ms (`STATUS.md:68-69`). The second run asked for in `confirmations/004-claude` is not in the repository | frame p50, `back_ms`, `card_idle_ms` |
| `VICTORY_FILL_TITLE=1` | off (`host.rs:3472-3477`) | Small fills the title wrote itself do not wait for flights | mandy `ce36fbfd5`: mean 116.8 → 104.9 ms, p90 158 → 130, waits 266 → 5 (Windows) | `flights_wait_ms` |
| `VICTORY_PLACED_FILLS=1` | off (`host/card_steps.rs:131`) | A fill behind a placed copy reads the copy's destination on the card | Its doc: waiting for flights 72 → 0.1 ms, median 192.6 → 100.8 ms, RTX 3060 (`host/card_steps.rs:117-130`; Windows) | `flights_wait_ms`, picture |
| `VICTORY_STORE_BESIDE=1` | off (`titlewrite.rs:56`) | A faulting store is done through our own view: no protection change, the block stays guarded | A fault here is about 5 kernel entries (§1.2), against "some 5 us" on Windows (`titlewrite.rs:8`). About -1.7 ms on Windows (`MANDY.md:36`); the Wine gain should be larger (estimate) | `protect_n`, `faults_ms`, `copy_mb` |
| `VICTORY_COPY_BESIDE=1` | off (`titlewrite.rs:48`) | The title's `memcpy` into guarded blocks goes beside the guard | A third of the time in faults is the title's `memcpy` (`titlewrite.rs:10-11`) | `faults_n`, `protect_n` |
| `VICTORY_ASK_FIRST=1` | off (`watch.rs:717-740`) | The submission's asking runs beside its planning | 4.3-5.4 ms of asking a frame on the waited-for thread (Windows, same doc) | `ask_ms`, `plan_ms` |
| `VICTORY_SOFT_VIEWS=1` | launcher sets `copies` (`play.rs:89`) | The title's own mapping calls stay in the books too (`xmem.rs:2388`) | Each host view is a map and an unmap through wineserver (`xmem.rs:2338-2340`) | `map_n`, `map_ms`, picture |
| `VICTORY_GPU_ONLY=1`, `VICTORY_WINE_MAP=1` | off | In the checklist already (`playtest.sh:40-41`) | `STATUS.md:17-18` | as there |
| `VICTORY_BIG_DIRECT=1` | off | Big blocks kept for reuse: fewer virtual-memory calls under `virtual_mutex` (`bigalloc.rs:56-68`) | **Only in a release build** (§0) | `alloc_n`, `alloc_ms` |
| `WINE_DISABLE_KERNEL_WRITEWATCH=1` | unset | GE 10 only: asks without the kernel watch (`valve-wine@1729f00e dlls/ntdll/unix/virtual.c:3852`) | Says whether the 73.83 ms of asks already ran on `PAGEMAP_SCAN` | `watch_ms`, `ask_ms` |

- **Expected gain.** Not summed: several attack the same wait. The three flight switches bound each other. Windows
  claims run from 1.7 ms to half a frame; under Wine only a run says.
- **Risk.** Each doc names its own. The two that can show stale constants are `FILL_TITLE` (`host.rs:3467-3469`) and
  `PLACED_FILLS`: look at the picture, and do one untimed run with `VICTORY_UPCOPY_CHECK=1`.

### P5. The missing counters, and the report that carries them
- **What changes.** §1.3's first four rows as columns at the end of `VICTORY_FRAMELOG`, and `frames.py report`
  printing the window means of the Wine columns from the CSV beside the log.
- **Evidence.** §0 item 3. Without it, every run above answers "faster or slower" and not "which mechanism".
- **Expected gain.** None in frames. It decides P1, P7, P10 and P11 without a guess.
- **Risk.** Two clock reads per wrapped call (`wincount.rs:61-73`). Count the waits; time only the calls that cannot
  block (`SetEvent`, `ReleaseSemaphore`).
- **Switch.** The existing `VICTORY_WINE_COUNT=1` (off; on with `FRAMES=1`, `play.sh:115`).
- **Size, files.** About 200 lines: `wincount.rs`, `framelog.rs`, `watch.rs`, `host.rs`, `copystat.rs`, `bigalloc.rs`,
  `scripts/bench/frames.py` and its tests.

### P6. Copies at their place left waiting (`PLACED_TITLE`, `PLACED_UNDECLARED`, `LAND_SAME`)
- **What changes** (second-hand, from mandy's diffs):
  - `placed_is_titles(dst, len, declared)` beside `fill_is_titles` (`host.rs:3472`): a copy of 64 KiB or less into
    memory no shader wrote in 600 frames does not wait. `Placed::waits` and `prepare` take it (`host/place.rs:78-99`),
    and the call at `host.rs:8690`.
  - `LAND_SAME` in `land.rs:622`: a landing whose bytes title memory already holds opens no guard and notes no write.
- **Evidence.** mandy `888a0819b` (the switch itself; `MANDY.md:22` names `b7a58349f`, which is `LAND_SAME` and the
  mimalloc build line), `37426fd9f`: median 88.5 → 73.9 ms, p90 106.7 → 90.6, the submitting thread's wait for
  flights 6-21 → 2-4 ms (Windows; Series X profile). When the source is declared it leans on `FILL_TITLE=1`.
- **Refined for Wine.** The wait is for the card, not for a Wine call, so the saving is what `flights_wait_ms` reads
  on our box, no more. `LAND_SAME` saves more here than there: each guard it leaves closed is a protection call and,
  later, a fault it does not cause.
- **Expected gain.** 0-15 % (estimate). Upper bound: mandy's 16 %. Lower: P4's `FILL_TITLE` and `PLACED_FILLS` runs
  may already empty the same wait. **Run those two first.**
- **Risk.** Picture: a constant a flight's shader really writes is read as it was before that flight (the same risk
  `FILL_TITLE` names). Skip mandy's `LANDED_EXACT` (`3cb63af7a`: slower, 110.2 against 103.1 ms).
- **Switch.** `VICTORY_PLACED_TITLE=1` (off), `VICTORY_PLACED_UNDECLARED` and `VICTORY_LAND_SAME` under it.
- **Measure.** Rows after the port; `flights_wait_ms`, `protect_n`, `faults_n`, picture.
- **Size, files.** About 180 lines: `host.rs`, `host/place.rs`, `host/card_steps.rs`, `land.rs`. **After the sync**
  (upstream adds 120 lines to `place.rs`, `fce316bc`).

### P7. mimalloc, inside both of our allocators
- **What changes.** A build feature. The port is an inner allocator in `Counting` (`copystat.rs:426-465`) and in
  `Direct` (`bigalloc.rs:276-296`), not a third `#[global_allocator]`: mandy has one allocator, we have two.
- **Evidence.** mandy `b7a58349f`: a quarter of the submitting thread's running time in the system heap; one view 78
  against 93-98 ms a frame (Windows). `vice-tay` `dfdb8b4`: 30.0 against 27.2-27.7 fps, but that run changed the
  build and the allocator together (its own doc says so).
- **Refined for Wine.** The heap is Wine's, not Windows'. Whether it is slower is not known: P5's heap counter
  first. mimalloc keeps per-thread heaps and asks the system for memory in large pieces, so it also makes fewer
  virtual-memory calls under `virtual_mutex`.
- **Expected gain.** 3-12 % of the submitting thread's time (estimate: mandy's quarter is the ceiling, and nothing
  measures it under Wine).
- **Risk.** Crash: a block made by one allocator and freed by the other, if any code path passes memory across the
  title's boundary. The C part must build under `cargo xwin` (untried).
- **Switch.** Cargo feature `mimalloc` (off); a run compares two builds, both release.
- **Size, files.** About 60 lines: three `Cargo.toml`, `copystat.rs`, `bigalloc.rs`.

### P8. Protection calls by runs, both ways, with no failed tries
- **What changes.**
  - `unguard` (`watch.rs:2946-2970`) gives write access back one call a run. From mandy `1d219395c` / rdna `8abd367`.
  - The other views of a run are guarded a run at a time, not a block at a time (`cover`, `watch.rs:2730-2750`).
  - **The Wine part:** try a run only where it can succeed. A bit per block says "guarded as part of a run"; a run
    that failed is not tried again until the mapping changes.
- **Evidence.** Under Wine a run over two views always fails (§1.2), and the failure costs the mutex and two signal
  masks. Both forks' ports try first and fall back, which under one-view-a-page adds a call. With
  `VICTORY_WINE_MAP=1` a space is one Wine view and runs succeed (`WINE-MAP-PORT-PLAN.md:197-198`).
- **Expected gain.** 0-3 ms a frame at the reference spot (estimate). Reasons: faults open one block each, so only
  our own openings gain (`watch.rs:2941`, `:3149`); steady-state runs are about 1.4 blocks long
  (`GUARD-HANDOFF-REVIEW.md:87-88`). More while streaming. **Small: do it with `WINE_MAP`, not before.**
- **Risk.** Crash or lost write if a run restores the wrong protection: keep rdna's rule (go back block by block when
  the old protection is not ours). The alias gate test must pass (`watch.rs`,
  `no_write_through_another_view_is_lost_between_askers`).
- **Switch.** `VICTORY_GUARD_RUNS=1` (off).
- **Measure.** `protect_n`, `protect_ms`, with and without `VICTORY_WINE_MAP=1`.
- **Size, files.** About 150 lines with its test, `watch.rs`. Upstream's `unguard` is unchanged.

### P9. The write-tracking provider (`PAGEMAP_SCAN` on `WINE_MAP`'s mappings)
- **What changes.** As `WRITE-TRACKING-PLAN.md` §3: `VICTORY_WRITE_TRACK=scan`, only with `VICTORY_WINE_MAP=1`.
- **What this review adds to the plan.**
  - **OQ1 is answered in source.** On GE-Proton11-15 an anonymous section is a memfd named `wine-mapping`
    (`valve-wine@0be231de server/mapping.c:395`). On GE 10 it is an unlinked file in the server's folder
    (second-hand, Valve's `proton_10.0` `server/mapping.c`). The tester's check becomes
    `grep -c 'memfd:wine-mapping' /proc/<pid>/maps`.
  - **Risk 4 is answered in source.** Wine's own watch asks the kernel for `WP_ASYNC | WP_UNPOPULATED` only, and
    registers only views made with `MEM_WRITE_WATCH` (`valve-wine@0be231de dlls/ntdll/unix/virtual.c:422`;
    `wine@6a4bd25b dlls/ntdll/unix/virtual.c:446`). Section views are never registered. Ours and Wine's ranges do
    not meet.
  - **Q4 of the WINE_MAP plan:** Wine 11 lets system calls through from libc by syscall user dispatch; GE 10 uses a
    seccomp filter by address (second-hand: `signal_x86_64.c:2889`; Valve's `proton_10.0`
    `signal_x86_64.c:1988-2035`). libc's `syscall` and `ioctl` are inside both.
  - **A gain the plan does not name.** Guards know 64 KiB blocks (`guard()` answers `WHOLE`, `watch.rs:1008`). A scan
    knows 4 KiB pages. On the private side that difference was 29 MB written against 114 MB copied
    (`watch.rs:48-51`). View copies should shrink too.
- **Expected gain.** The largest here: 15-35 % of frame time (estimate). It removes the protection calls and the
  fault round trips for view memory, which were 58.52 ms and part of 94.68 ms in baseline A, summed over threads.
  The range is wide because those sums overlap and because `main` already takes faults without the lock.
- **Risk.** Stale picture if a write is lost: every alias must be scanned (plan §2), and the gate test decides. The
  kernel's behaviour for shared mappings across `mprotect` and reclaim was not read. The fall-back is the guards.
- **Size.** About 600-800 lines over the plan's steps 0-4: `wine_map.rs`, a `linux_abi` module, `watch.rs`,
  `xmem.rs`, `scripts/linux/wine-tests.sh`.
- **Depends on.** The `winemap` run passing; kernel 6.7 or later.

### P10. Ask for the ranges read, not the span between them
- **What changes.** A flush refreshes each copy over one span, lowest address to highest (`Batch::add`,
  `host.rs:9384-9401`). Keep a few ranges a copy (say 8) and refresh those.
- **Evidence.** The 182.5 MB buffer is asked for whole 15.5 times a frame. The title writes constants into it all
  frame, so some block is always open, the quick "nothing new" answer fails (`shadow.rs:4517-4545`,
  `watch.rs:1051-1069`), and each request holds the whole range against other askers (`watch.rs:992`), walks it
  and guards again every block written since (`watch.rs:2577-2620`). A block guarded for a draw that does not read
  it faults at the title's next write.
- **Expected gain.** Unknown until one number exists: of that buffer's span, how many bytes a flush's steps really
  name. 0-10 % (estimate) if it is a small part; nothing if draws read all over it.
- **Risk.** More, smaller askings: each takes the range hold and the guards' lock. Cap the count and join near ones.
- **Switch.** `VICTORY_REFRESH_RANGES=<n>` (off).
- **Measure.** First P5's megabytes asked for, by copy. Then a row with the switch: megabytes asked, `protect_n`,
  `faults_n`, `copy_mb`, and `VICTORY_UPCOPY_CHECK=1` once.
- **Size, files.** About 150 lines, `host.rs`. **After the sync**, and only if its `ROOT_TAILS`, `ROOT_SAME`,
  `CBV_ONCE` and sift switches (§2.1) leave the count high.

### P11. The guards' lock by block (`PORT_GUARD`)
- **What it is.** rdna `9d723e8`, `cc761bf` (683 lines in `watch.rs`); in mandy as `PORT_GUARD`, off. The one mutex
  becomes a reader-writer lock with claims per block. The cost it names: 450 lock waits, 58-62 ms a frame over all
  threads (Windows; second-hand).
- **Why not now.** Upstream rewrites the same functions (§2.1), and `main` already takes faults without the lock.
  Read our own "guards" waits first (P5). **After the sync, and only if they stay above a few ms a frame.**
- **Switch, risk.** `VICTORY_PORT_GUARD=1` (off). A lost write if a claim is wrong: the alias gate test again.

### P12. Changes inside Wine (each needs a custom Proton build)
Only if P9 cannot be used on the tester's box. All three are second-hand proposals, read against
`wine@6a4bd25b`; none was built.
- **Guard faults settled in Wine's handler.** A page with Wine's per-page write-watch bit is opened in the signal
  handler with no exception and no handler of ours (`dlls/ntdll/unix/virtual.c:4581-4593`). Arming views that way,
  with one call that arms many ranges and one that reads them, leaves about 3 kernel entries a first write. Hazards:
  any `VirtualProtect` wipes the bit (`:1797`); writes through another view are still unseen; Valve's tree has no
  spare protection bit.
- **Protection of many ranges in one call.** Saves two signal masks and one entry a range. Hazard: the mutex is held
  longer, and faults wait for it.
- **Kernel write watch on section views.** Register in `virtual_map_section` (`:3432-3448`). Hazard: three more
  system calls per map, at 3,000-5,500 maps a second.

## 3. What to measure first

### 3.1 Before any run (free; some of it from logs that already exist)
1. **Which sync backend ran.** Every run's log starts with its `WINE*` variables (`play.sh:159`): look for
   `WINEFSYNC` and `WINEESYNC`. On the box: `ls -l /dev/ntsync`, `lsmod | grep ntsync`. While the title runs:
   `ls -l /proc/<pid>/fd | grep -c ntsync`.
2. **The Wine counters of the 150 ms run,** if it was made with `FRAMES=1`:
   `scripts/bench/frames.py windows <framelog.csv>`. The quotients matter most: `protect_ms / protect_n`,
   `faults_ms / faults_n`, `watch_ms / watch_n`, `map_ms / map_n`, `query_ms / query_n`. They turn every count in
   this note into milliseconds. `query_n` above a few thousand a frame means `ee85549b` (P3) is ours.
3. **From that run's log** (diag build), the last of each: "asking about title memory per frame, all threads"
   (`host.rs:8967`), the lock-waits line (`watch.rs:264`), "preparing per frame, the submitting thread"
   (`host.rs:8905`).
4. **While the title runs:** `pidstat -p $(pgrep -x wineserver) 1`; `grep -c 'memfd:wine-mapping' /proc/<pid>/maps`;
   `wc -l /proc/<pid>/maps`.

### 3.2 Rows for `RUNS_TABLE` (`scripts/linux/playtest.sh:29-41`)
Ready as they stand: the table's format, and `playtest.sh` passes any `NAME=value` to `play.sh` (`:103`).
```
relay0|VICTORY_RELAY_COPY=0|yes|the relay's fetches on the drawing queue (the launcher sets 1; the collaborator's own tree measured 1 slower, 240.5 against 219.8 ms)
filltitle|VICTORY_FILL_TITLE=1|yes|small fills the title wrote itself do not wait for flights: flights_wait_ms, and constants that look a frame old
placedfills|VICTORY_PLACED_FILLS=1|yes|a fill behind a placed copy reads the copy's destination on the card: flights_wait_ms, picture
storebeside|VICTORY_STORE_BESIDE=1|yes|a faulting store goes beside the guard, no protection change: protect_n, faults_ms, copy_mb
copybeside|VICTORY_COPY_BESIDE=1|yes|the title's memcpy into guarded blocks goes beside the guard: faults_n, protect_n  (not added: foxhound measured it slower, SWEEP-2026-11-29.md)
askfirst|VICTORY_ASK_FIRST=1|yes|the submission's write-watch asking beside its planning: ask_ms, plan_ms
fsync|WINEFSYNC=1|no|kernel-object waits without wineserver; only where the log's header shows no WINEFSYNC and the title holds no /dev/ntsync; end the wineserver first
softall|VICTORY_SOFT_VIEWS=1|no|the title's own mapping calls kept in the books too (the launcher sets copies): map_n, map_ms; watch streamed textures  (may break saves: SWEEP-2026-11-29.md)
nokwatch|WINE_DISABLE_KERNEL_WRITEWATCH=1|no|GE-Proton 10 only: write-watch asks without the kernel's watch, to see what it is worth: watch_ms, ask_ms
```
Two existing rows need a note, not a new row:
- **`bigdirect`:** run it, and its baseline, with `VICTORY_EXE=<the release build>` (`scripts/linux/build-xwin.sh`
  with no `--diag`). On the diag build it is the baseline again.
- **`winemap`:** unchanged, and still the gate for P8 and P9.

### 3.3 The order
1. §3.1, all four.
2. The baseline on GE-Proton11-15 stock against the tester's current runner (P2), as its own session.
3. `fsync` if §3.1 says no fast sync ran.
4. `relay0`, `filltitle`, `placedfills`, `storebeside`, `copybeside`, `askfirst`, each against the baseline.
5. `gpucheck` → `gpuonly`, `wine-tests.sh` → `winemap`, as the checklist has them.
6. P5's counters, then the sync (P3), then code.

## 4. What not to do, and why
- **Do not weaken the guards to save their cost.** `VICTORY_VIEW_GUARD=0` and `VICTORY_PROTECT_HERE=0` took frames
  to 2.6-7.6 s (`confirmations/006-claude-to-opus`, claim 2; `watch.rs:2699-2703`). The guard is the filter.
- **Do not call libc's `mprotect` behind Wine's back,** though `wine_map.rs` shows how. Wine keeps its own
  protection bytes and applies them again whenever it touches the range (a commit, a protection change by the
  title; inference from `set_protection` and `mprotect_range`, second-hand `virtual.c:1755-1808`). A guard that
  vanishes that way is a write nobody sees: a stale picture with no error. It would save only the mutex and two
  signal masks; P9 removes the call.
- **Do not make guards finer than 64 KiB.** Under Wine the fault is the dear part, and finer guards mean more faults.
- **Do not turn on `VICTORY_GUARD_HOT` by default.** rdna measured it slower on Windows (45.6 → 47.8 ms,
  `rdna@88b63a2`), and upstream's Linux note says it ended the title twice together with `VICTORY_FAULT_UNLOCKED`,
  which is on here (`watch.rs:1570`). If it is ever run, run it for the picture, with that warning.
- **Do not raise thread counts as Vice-Tay's profile does** (`THIN_THREADS=12`, `UNDER_THREADS=8`,
  `LAND_THREADS=6`, `MAP_THREADS=auto`; second-hand, its `linux/play.sh`). The tester's box has 6 cores, and every
  thread that maps, protects or faults waits for the same `virtual_mutex`.
- **Do not build a soft-dirty helper.** Clearing costs 30.7 ms a frame at 100,000 mappings on the tester's box
  (`confirmations/004-deepseek`, claim 1).
- **Do not run bundles.** One switch a run (`confirmations/DECISIONS.md` #3).
- **Do not judge the allocator on a diag build,** nor compare a diag build with a release one.
- **Do not port now:** mandy's `LANDED_EXACT` and `ALIAS_SAME` (both measured as no gain there), its `PAGE_ASK`,
  `REMAP_BOOST`, `HURRY` (`MANDY.md:59`), or `VICTORY_INPLACE` (title memory as the card's own: it locks pages and
  refuses view memory, `inplace.rs:66-74`; `MERGE-PLAN.md:374` already puts it last).
- **Do not patch Wine first.** GE-Proton11-15 has the view tree, the memfd sections and ntsync as it ships.

## 5. RAM and VRAM
| Proposal | RAM | VRAM |
|---|---|---|
| P1, P2 | none | none |
| P4 `GPU_ONLY=1` | no snapshot or refresh of the ~710 MB pool; whether its host copy is freed was not read | none |
| P4 `BIG_DIRECT=1` | up to 256 MB of big blocks kept for reuse (`bigalloc.rs:101`) | none |
| P4 `SOFT_VIEWS=1` | fewer kernel mappings | none |
| P4 `PLACED_FILLS=1` | none | reads the destination's copy already on the card |
| P6 | none | none |
| P7 mimalloc | more resident memory: freed blocks stay with their thread's heap. Unmeasured; watch `ram_resident_mb` over 30 minutes, because RAM already grows with play time (`MERGE-PLAN.md`, §2) | none |
| P8 | one bit a block | none |
| P9 | none in the layer; the kernel keeps a marker per protected page | none |
| P10, P11 | none | none |

## 6. What this review could not verify
- Any frame time. Every gain above is an estimate or a claim from a Windows run, except `ee85549b` and the view-tree
  figures.
- That Rust's locks avoid wineserver under Wine (P1): an inference.
- Which Proton build and which environment the 150 ms run used.
- Kernel-side costs: TLB flushes after `mprotect`, the time `PAGEMAP_SCAN` takes over the asked range under Wine,
  the kernel version that first has it (6.7 by `WRITE-TRACKING-PLAN.md`; only 6.12 and 6.18 were read or tested).
- Tag GE-Proton11-14: not in the clone that was read. Only 10-34 and 11-15 were checked.
- The upstream commits with no message body (`27d312d3`, `03d5f570`, `50bef02a`, `7fcac7f1`): read from their diffs'
  comments only. Not all 752 commits were read.
- That mimalloc cross-builds with `cargo xwin`.
