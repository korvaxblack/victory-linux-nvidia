# Plan: a write-tracking provider for the title's views under Wine (`PAGEMAP_SCAN`)

Status: written before any code (claude, 2026-11-29), as `MERGE-PLAN.md` Phase 2 asks ("plan in writing
before coding"). The groundwork is built since ("What is built", below); nothing has run under Wine yet. It builds on WINE_MAP (`notes/WINE-MAP-PORT-PLAN.md`, steps 1-5 in PRs #17, #18, #20) and on the
analysis in `GUARD-HANDOFF-REVIEW.md` §3 and `COMPAT-PACKAGE-REVIEW.md` (option e).

**Kernel API details were first written from memory of the kernel's documentation; step 0 and the kernel half of
step 1 have since been done** (below, "Findings so far").

## What is built (2026-11-29, the P9 groundwork PR), and what is left
Steps 0 to 4 as far as they go without the tester's box. Off unless `VICTORY_WINE_MAP=1 VICTORY_WRITE_TRACK=scan`.
- **`victory-core`'s `linux_abi`** (builds and is tested natively; the PE uses it through the C library's `syscall`):
  the kernel's numbers and structs, and a `Tracker`. It registers and protects each mapping it is given
  (`show`), keeps which file block every address shows, and answers `written(start, end)` with 64 KiB blocks and
  their 4 KiB parts. Asking about a range scans every address of its pages in one locked step and keeps what it
  finds *for each address* until that address is asked about. So no asking can clear another's answer, and no
  alias knowledge is needed in `watch.rs`.
- **Things the kernel test showed, and what was done about each** (each has a native test):
  - A scan with `PM_SCAN_WP_MATCHING` passes over a mapping that is not registered and says "nothing written".
    Every scan sets `PM_SCAN_CHECK_WPASYNC`, which makes that an error; an error ends the tracking for good and
    the guards answer.
  - A view that goes takes the kernel's note of its writes with it. `hide` scans it first and tells what it finds
    at the other addresses of its pages.
  - A page shown anew holds other bytes with no write: `show` notes it to be told whole once (as a guard's
    "not clean").
  - A written page the kernel drops from the page tables (memory pressure; tried with `MADV_DONTNEED`) is still
    "written" on 6.18. The tracker tries this when it starts. A kernel that forgets is asked for "written or not
    there" from then on (`Tracker::exact` is false, logged), which copies more and loses nothing.
  - Protection changes (`mprotect`, what Wine's commit and `VirtualProtect` come to) keep the notes. A kernel
    write (`read` into the page) is noted. A write through no mapping (`pwrite` to the file) is not; nothing here
    does that.
- **`wine_map.rs`:** finds `syscall` and `__errno_location` beside `mmap`; makes the tracker after its own probe;
  `show` and `hide` go through it; answers the GPU side only for ranges that lie wholly in spaces with no memory
  the title committed there itself (`Spaces::only_views`); a released piece is forgotten.
- **`watch.rs`** (kept small: an upstream sync will rewrite parts of it): `WriteTrack`, `use_write_track`, one
  early return in `kernel_written`, and a word to the tracker where a guard would be opened for a write the
  kernel does not see (`writing`, `title_memory_written`). `guard()` is untouched and is the fall-back:
  whatever the tracker does not answer (it refused, memory of another kind, views in the books alone) is
  guarded as before. A range can go from one to the other at any asking, because each tells as written what it
  has not itself seen clean.
- **Run so far, besides the native tests:** all of `scripts/linux/wine-tests.sh` under the distribution's Wine 9.0
  (not Proton; Linux 6.18, as root). The tracker starts there, `the_kernel_notes_writes_to_shown_pages` passes with
  the kernel's "written" exact, and showing and hiding one block takes about 7 microseconds with tracking against
  about 3 without (two runs: 6.9 and 7.1 against 2.5 and 3.2). (Three `watch` tests about placeholders fail on that Wine with and without this change; `main` fails
  the same three there.)
- **Tracked view memory now answers like write-watched memory**, not like guarded memory, in one respect: a
  submission's one asking (`ask_once`) can hold it, and then a page shown or written during the submission is
  told at the next submission's asking, as for any write-watched range.
- **Left:**
  1. The runs on the tester's box (below): nothing has run under Proton, or with the title.
  2. A row for `playtest.sh` once `winemap` passes:
     `writetrack|VICTORY_GPU_ONLY=1 VICTORY_WINE_MAP=1 VICTORY_WRITE_TRACK=scan|no|writes to title pages noted by the host's kernel: protect_n, faults_n, ask_ms, copy_mb, lock_wait_ms; once with VICTORY_UPCOPY_CHECK=1`.
  3. Counters of its own (scans, pages found, show/hide calls): left out here because another change is adding
     counters to the same files. The two calls a show adds are already in `VICTORY_WINE_COUNT`'s map group.
  4. Speed, only if step 5 shows the need: the tracker has one lock, held through a scan; the quick "nothing
     new" answer (`nothing_new`, `published`) does not know tracked ranges, so each asking of one is a scan
     unless the submission's one asking (`ask_once`) holds it.
  5. With `VICTORY_SOFT_VIEWS` (the launcher sets `copies`), ranges with views in the books alone stay with the
     guards. How much of a frame that is, is not known.

## Questions only the tester's box can answer, and the check for each
`scripts/linux/wine-tests.sh` prints the host's side of 1 to 5 and runs the tests in a third pass.
1. **Is the kernel new enough, and does it let an unprivileged process have this?** (OQ2, risk 5.) The script
   prints the kernel and `vm.unprivileged_userfaultfd`; the tracker's trial at its start decides, and
   `the_kernel_notes_writes_to_shown_pages` fails with the step and error number if it is refused.
2. **Does GE-Proton let the C library's `syscall` through, run as `play.sh` runs it?** (OQ3.) Same test. Under
   the Steam runtime it is a question only if the title is ever started there.
3. **Are Wine's sections memfds on the tester's runner?** (OQ1; the review says yes for GE-Proton 11, no for 10.)
   Same test: registering a page of a section fails on a disk file. With the title running:
   `grep -c 'memfd:wine-mapping' /proc/<pid>/maps`.
4. **Do Wine's commit and protection calls keep the kernel's notes, and is a file read into a page a write?**
   (Risk 4, OQ5.) Same test, both.
5. **What do the two calls a show adds cost?** (OQ4.) `what_showing_a_block_costs` prints microseconds per
   show and hide, in the second pass without tracking and in the third with.
6. **Do Wine's own write watch and this one live in one process?** (Risk 4, answered from source in the
   review.) The xmem tests of the third pass run with both.
7. **Is "written" exact on that kernel?** The same test prints it. Swap and huge pages for shared memory are
   printed by the script (risk 6).
8. **With the title** (after the `winemap` run passes): the row above against `winemap`. `protect_n` and
   `faults_n` should fall towards zero for view memory; `copy_mb` should fall (4 KiB parts) and must not rise;
   `ask_ms` and `lock_wait_ms` say what the scans and the tracker's lock cost; the log's first lines say whether
   the tracker started, and a later warning whether the kernel refused a call. One run with
   `VICTORY_UPCOPY_CHECK=1` for the picture.
9. **How often does the title commit memory of its own in a space?** Such ranges stay with the guards. The log
   line "memory asked for in a placeholder's place" counts them.

## Findings so far (2026-11-29, Linux 6.18, Ubuntu 24.04's 6.8 UAPI headers)
- **Step 0:** the headers match what this plan uses: `PAGEMAP_SCAN` = `_IOWR('f', 16, struct pm_scan_arg)`,
  `PAGE_IS_WRITTEN` = `1 << 1`, `PM_SCAN_WP_MATCHING` = `1 << 0`, `UFFD_FEATURE_WP_HUGETLBFS_SHMEM` = `1 << 12`,
  `UFFD_FEATURE_WP_UNPOPULATED` = `1 << 13`, `UFFD_FEATURE_WP_ASYNC` = `1 << 15` (it implies `WP_UNPOPULATED`),
  `UFFDIO_REGISTER_MODE_WP` = `1 << 1`, `UFFDIO_WRITEPROTECT_MODE_WP` = `1 << 0`, `UFFD_USER_MODE_ONLY` = 1.
- **Step 1, kernel half** (a C test: a memfd, two `MAP_SHARED` aliases of it, both registered and write-protected
  with `userfaultfd(O_CLOEXEC|O_NONBLOCK|UFFD_USER_MODE_ONLY)`, features `WP_ASYNC|WP_HUGETLBFS_SHMEM|WP_UNPOPULATED`):
  - a write through alias A is reported by A's scan only; one through B by B's only. **Every alias must be scanned**,
    as §2 assumes; the bytes agree through both;
  - a scan with `PM_SCAN_WP_MATCHING` clears: the next one finds nothing until the next write;
  - a page faulted in before registration is tracked like the others;
  - cost: a scan of 256 MiB (populated) took 0.05-0.2 ms, with 4,096 written pages found in 0.20 ms. About 0.3-1.3
    ms for 1.6 GB, in line with `pmscan.c`'s ~1 ms.
  - Not shown here: the unprivileged case (the test ran as root; `UFFD_USER_MODE_ONLY` is what makes it work at
    `vm.unprivileged_userfaultfd=0`), and Wine's own backing (OQ1).

## 1. The problem, in this tree's terms
- The title's physical-page views are sections. Sections cannot be write-watched (`crates/victory-gpu/src/watch.rs`
  header), so the layer guards them instead:
  - a refresh makes each clean 64 KiB block read-only (`protect_here`, one `VirtualProtect` per run of blocks);
  - the title's first write to a block faults: SIGSEGV, Wine's signal handler, our VEH (`watch.rs` `on_write`), a
    `VirtualProtect` back to read-write under the guards' lock and Wine's `virtual_mutex`;
  - a block counts as clean only while every view (alias) of its page is read-only.
- Measured on the collaborator's box: the guard is what turns ~3.9 GB/frame of refresh requests into ~94 MB of copies
  (`GUARD-HANDOFF-REVIEW.md`); dropping it collapsed frames to seconds. So the guard's *job* must stay; its *cost* is
  the target: protection calls, faults delivered to user space, and the locks around both.
- `VICTORY_WINE_COUNT=1` (PR #12) now measures exactly those terms per frame: `protect_n/_ms`, `faults_n/_ms`, plus
  `ask_ms` and `lock_wait_ms` in `VICTORY_FRAMELOG`. The provider is judged by them.

## 2. The mechanism
Under WINE_MAP (`VICTORY_WINE_MAP=1`) every shown page is a plain `mmap(MAP_SHARED|MAP_FIXED)` of the section's file
in our process. Linux can track writes to such mappings in the kernel:

1. **userfaultfd write-protect, asynchronous** (`UFFD_FEATURE_WP_ASYNC`, Linux 6.7): a range registered in WP mode and
   write-protected takes a write without a signal: the kernel clears the page's WP marker itself and lets the write
   through. `UFFD_FEATURE_WP_UNPOPULATED` makes pages not yet faulted in count as protected, so a first write is seen
   too. Shared memory (tmpfs/memfd) needs `UFFD_FEATURE_WP_HUGETLBFS_SHMEM`.
2. **`PAGEMAP_SCAN`** (ioctl on `/proc/self/pagemap`, Linux 6.7): returns the ranges whose pages match a category
   (`PAGE_IS_WRITTEN`: written since last protected) and, with `PM_SCAN_WP_MATCHING`, write-protects the matched pages
   again in the same walk: "get dirty and clear" in one call, under the mmap read lock.

Compared with today (from `GUARD-HANDOFF-REVIEW.md` §3): no SIGSEGV, no Wine signal path, no VEH, no `VirtualProtect`
on a write; one ioctl per asked range to re-arm instead of per-block `VirtualProtect`s. The C bench there (`pmscan.c`)
measured about 1 ms per get+clear over 1.6 GB with 0 lost writes.

**Aliases.** Write-protection is per page-table entry, so a write through alias B leaves alias A's entry protected.
Asking about A must therefore scan every address that shows the same physical pages, and OR the results. xmem's books
already know every view of every page (`Physical::views`, the alias notes it gives `watch.rs` through
`title_memory_view`). The provider takes a range, turns it into its physical pages, scans all their current addresses,
and reports a block written if any alias of any of its pages was.

**System calls.** Wine lets system calls through only from the C library (syscall user dispatch; `wine_map.rs`
header). `wine_map::find` already locates libc's `mmap` and `close` through its dynamic symbols; the provider adds
`syscall` (for `userfaultfd`), `ioctl` and `open`. `/proc/self/pagemap` opened through libc's `open` in our process is
our own (the "/proc/self is the server" note in `wine_map.rs` applies to Windows file APIs, which wineserver serves).

## 3. Design in this tree
- **Switch:** `VICTORY_WRITE_TRACK=scan`, only meaningful with `VICTORY_WINE_MAP=1`; off by default; any failure in the
  start-up probe leaves the guards in charge, with one warning naming the step that failed.
- **victory-hle `wine_map.rs`** (it owns the mappings):
  - `Track { uffd, pagemap }` made at start-up after the WINE_MAP probe, with its own probe (step 2 below).
  - After each `show` (`mmap` + commit): `UFFDIO_REGISTER` the range in WP mode and write-protect it. Registration
    belongs to the VMA, and `MAP_FIXED` makes a new VMA, so it is per show; a `hide` (decommit: Wine maps fresh
    anonymous memory there) drops it with the VMA. Two ioctls per show, against the 3,000-5,500 shows a second
    (measure; `VICTORY_WINE_COUNT`'s `map` group would carry them, as `host_map` carries `mmap`).
  - `scan(ranges) -> Vec<page>`: one `PAGEMAP_SCAN` with `PM_SCAN_WP_MATCHING`, category `PAGE_IS_WRITTEN`, per
    contiguous run; results as 4 KiB page numbers like the journal's.
- **victory-gpu `watch.rs`** (it owns the decisions):
  - A hook like the existing soft-view hooks (`LAZY_VIEWS`, `SOFT_VIEWS`): `WRITE_TRACK: OnceLock<fn(&[(usize,
    usize)], &mut Vec<usize>) -> bool>`, set by xmem when the provider is on.
  - In `writes()` / `guard()`: for a range in view space (`in_view_space`, PR #17) with the hook set, ask the hook for
    the range *and its aliases* instead of protecting blocks; note the pages in the journal as today; never call
    `protect_here` for those blocks.
  - The fault handler then sees no writes there (nothing is protected), and the guards' lock is not taken for them.
- **Aliases:** xmem gives the hook the physical-page → addresses map it keeps; the hook expands each asked range to
  all addresses of its pages before scanning.

## 4. Risks
1. **Lost writes (correctness).** The gate is the alias test the plan already names
   (`no_write_through_another_view_is_lost_between_askers` in `watch.rs`): it fails within a few rounds when a write
   through another view is missed. It must pass under Wine with the provider on, and the scan must happen before any
   copy that clears.
2. **Backing store.** WP on file mappings works for shared memory (tmpfs/memfd) and not for regular files on a disk
   file system (inference from the kernel's support matrix; verify, OQ1). Where Wine's anonymous sections live
   decides whether this works at all.
3. **Registration cost per show.** If two ioctls per show eat the gain of WINE_MAP, register the space's whole
   reservation once and re-register only what `MAP_FIXED` replaced (measure first).
4. **Interplay with Wine's own userfaultfd** (MR 7871: Wine 11, and GE-Proton10-34 through Valve's Wine, `STATUS.md` fact 2) for private `MEM_WRITE_WATCH` memory: separate file
   descriptors and disjoint ranges (WINE_MAP strips the write-watch from spaces), so no overlap is expected; verify.
5. **Kernel and runtime:** Linux ≥ 6.7 with `CONFIG_USERFAULTFD` and the PTE-marker support WP_UNPOPULATED needs;
   `UFFD_USER_MODE_ONLY` works with `vm.unprivileged_userfaultfd=0` (`confirmations/005`); a Steam runtime container
   could filter `userfaultfd` (OQ3). The probe decides; the guards stay otherwise.
6. **Transparent huge pages** on the backing shmem would make the scan's granularity coarser; tmpfs defaults to no
   huge pages (verify on the tester's box).

## 5. Steps (small PRs, each off by default)
0. **Headers checked**: copy the exact structs and constants for `pm_scan_arg`, `page_region`, `uffdio_api`,
   `uffdio_register`, `uffdio_writeprotect`, the ioctl numbers and feature bits from a 6.7+ kernel's UAPI headers into a
   `linux_abi` module with size asserts. No logic.
1. **A Linux-native bench/test first** (no Wine): a small Rust test in a crate that builds natively (not the PE): memfd,
   two `MAP_SHARED` aliases, register both, write through one, scan both, check the write is reported once and cleared;
   measure get+clear over 1.6 GB. It runs in the Linux CI job. This settles OQ1-OQ2's kernel half before any PE code.
2. **The probe in `wine_map.rs`**: libc `syscall`/`ioctl`/`open` found; `userfaultfd` made; API features accepted; a
   probe section shown, registered, written through a second alias, scanned, cleared, re-scanned clean. Off unless
   `VICTORY_WRITE_TRACK=scan`.
3. **Register on show**, unregister by hide; counted.
4. **The watch hook** with aliases, and the gate test under Wine (`scripts/linux/wine-tests.sh` gains a third pass with
   `VICTORY_WINE_MAP=1 VICTORY_WRITE_TRACK=scan`).
5. **Measure** (below); decide a default only after.

## 6. What to measure on the tester's box
Same save and spot, `FRAMES=1 VICTORY_WINE_COUNT=1 VICTORY_WINE_MAP=1`, with and without `VICTORY_WRITE_TRACK=scan`,
three runs each (`scripts/bench/frames.py compare`):
- `protect_n/_ms` and `faults_n/_ms` should fall towards zero for view space;
- `ask_ms`, `lock_wait_ms`, `copy_ms`/`copy_mb` (the copies must not rise: a rise means writes reported too broadly; a
  fall with picture errors means writes lost);
- frame-time median/p95/p99.
One untimed run with `VICTORY_UPCOPY_CHECK=1` for correctness.

## 7. Open questions
- **OQ1.** Where do Wine's (GE-Proton 11's) anonymous sections live: `memfd`, tmpfs, or a file on disk?
  Check: `/proc/<pid>/maps` of the running title (`/memfd:…`, `/dev/shm/…`, or a path).
- **OQ2.** ~~Does `UFFD_FEATURE_WP_ASYNC` with `WP_HUGETLBFS_SHMEM` cover `MAP_SHARED` memfd mappings?~~ Yes on
  6.18 (findings above); still to confirm on the tester's kernel as non-root, and for tmpfs files if Wine uses those.
- **OQ3.** Does GE-Proton run directly (as `play.sh` does, outside the Steam runtime) let libc's `userfaultfd` through?
  Under the Steam runtime container?
- **OQ4.** Is two ioctls per show cheap enough next to the 3,000-5,500 shows a second (step 3 measures it)?
- **OQ5.** Does any title path write view memory through a kernel call (`kernel_writing`) that the scan would see as a
  write? (It should: it is one; today the guards are opened for it.)
