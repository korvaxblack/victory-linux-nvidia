# Port plan: `VICTORY_WINE_MAP` (RDNA4 `94530f03`) onto NV `origin/main` (`c24f61d8`)

Status: plan, written before any code (claude, 2026-11-29). Step 1 (§4: the GPU side's view-space book and its four
checks, inert) is the first pull request; the rest follows in §4's order. Line references are:
- **R4@c**: RDNA4 at `94530f03`
- **R4@H**: RDNA4 HEAD `f7d19879`; `wine_map.rs` there has 653 lines
- **NV**: `victory-linux-nvidia` at `origin/main` `c24f61d8`

Anything marked *(inference)* was not verified by running code.

## 0. Summary

- **What it is.** Under Wine, a title "placeholder" becomes a plain reservation. A physical page is shown there with libc
  `mmap(MAP_SHARED|MAP_FIXED)` of the section's server fd, followed by a Wine `MEM_COMMIT` that fixes Wine's books. It
  is hidden with `MEM_DECOMMIT`. wineserver is never asked, so the O(n) view-list walk under ntdll's `virtual_mutex`
  is gone. In RDNA4 this took mapping calls from 768 to 13 ms of every second (`docs/linux-wine-pr440.md:40-112`).
- **Changes after the commit.** The only later change to `wine_map.rs` is `1be9bdaa`, which adds `own()` and
  `one_own_mapping()` for renderer port 1's "home" heap (R4@H `wine_map.rs:213-224, 431-462`). It is not needed on
  NV: NV's port 1 opens its own Wine view (`NV port.rs:198`). The xmem hooks (`free_in_space`, `XMemVirtualAlloc`,
  `unmap`, `title_virtual_free`) are byte-identical at R4@c and R4@H. Only `show`/`hide` gained port-1 lines.
- **What makes it correct.** Wine reports a shown page as `MEM_PRIVATE`, so every decision NV makes by memory *type*
  must learn about the "view space". In NV those are `is_view`, `readable_view`, `placeholder` and `private_whole`. A
  missed one reproduces the Belobug#478 failure: pages taken as foreign and copied whole every frame, at 8-10 GB per
  frame.
- **Belobug#478 is not in NV** (§3.3). NV's own `is_view` and `foreign` path has the same type dependence, though.
- **New for NV, not in RDNA4.** These parts of NV's xmem must be adapted:
  - lazy and soft views (`map_lazy` uses `one_placeholder_there`);
  - `one_placeholder` (`MEM_COALESCE_PLACEHOLDERS`);
  - `show_as`'s `quiet` flag;
  - `materialize_for`;
  - the counters (`VICTORY_WINE_COUNT`, M line).
- **Policy.** The NV port inverts the switch. Only `VICTORY_WINE_MAP=1` turns it on; unset or any other value leaves
  it off. RDNA4 is on by default and turned off with `=0` (R4@H `wine_map.rs:71`).

## 1. What `94530f03` changes (RDNA4)

### 1.1 New `crates/victory-hle/src/modules/wine_map.rs` (R4@H line numbers)

| Piece | Lines | What it does |
|---|---|---|
| `DIRECT: LazyLock<Option<Direct>>` | 66-90 | `None` if not Wine (`xmem::on_wine`), if `VICTORY_WINE_MAP=0`, or if `find`/`probe` fails (warn with reason). Otherwise an info line, and on. |
| `on()` | 93-95 | `DIRECT.is_some()`. |
| `host_file`, `host_folder` | 98-117 | Read host paths via `\\?\unix…` or `Z:`. |
| `own_maps()` | 124-196 | Finds this process's `/proc/<pid>/maps`. It writes a marker temp file, maps it (a Wine section and view), then scans **every** `/proc/*/maps` for the marker name, trying those whose cmdline names our exe first. `/proc/self` is wineserver, so it cannot be used. |
| `mapping()`, `symbols()` | 199-271 | Parse one maps line, and an ELF64 `.dynsym` for function values. |
| `find()` | 275-323 | `wine_server_handle_to_fd` from ntdll. Exactly one `libc.so.6` mapped. `mmap` and `close` taken from its dynsym, base + value, which must lie in an executable mapping. Reason (`:29-31`): Wine's syscall user dispatch lets syscalls through only from libc. |
| `probe()` | 327-396 | A 128 KiB `SEC_COMMIT` section and a view of it, plus a 128 KiB reservation. It shows page 1 via `Direct::show` and checks: the section's byte is read; a write reaches the view; `VirtualQuery` gives `MEM_COMMIT`, RW, 64 KiB; `VirtualProtect` RO and back works; `hide` leaves `MEM_RESERVE`. The fd is closed and all is freed. |
| `Direct::fd_of` | 399-404 | `wine_server_handle_to_fd(section, 0, &fd, &opts)`. The fd is ours to close (Wine dups a cached fd; *inference from Wine source, not re-read here*). |
| `Direct::show` | 406-428 | `mmap(base, len, RW, MAP_SHARED|MAP_FIXED, fd, off)`, then `VirtualAlloc(base, len, MEM_COMMIT, RW)` for Wine's books and protection. If the commit fails it decommits and returns false. |
| `fd_of`, `close`, `show`, `hide` | 466-492 | Public wrappers. `hide` is `VirtualFree(MEM_DECOMMIT)`, which under Wine maps fresh PROT_NONE anonymous memory over the range. |
| `Spaces(BTreeMap<start, len>)`, `SPACES`, `ANY` | 498-511 | Reservations that stand for placeholders, in the pieces the title split them into. `holds(at)` is `ANY && piece(at)` (takes the mutex). |
| `made`, `piece`, `split`, `join`, `released` | 513-573 | Book-keeping. `made` and `released` call `victory_gpu::title_view_space(at, len, true/false)`. |
| tests | 575-653 | Pure tests, valid on Windows CI: `a_mapping_line_is_read`, `pieces_are_cut_joined_and_released`, `functions_are_found_in_dynamic_symbols`. |

### 1.2 `crates/victory-hle/src/modules/xmem.rs` (R4@c)

- **`:20, :33`.** Imports `MEM_DECOMMIT`, and `use super::wine_map`.
- **Reserve: `XMemVirtualAlloc` `:141-158`.**
  - `direct` = the kind has `MEM_RESERVE_PLACEHOLDER`, has neither `MEM_COMMIT` nor `MEM_REPLACE_PLACEHOLDER`, and
    `wine_map::on()`. Then `MEM_RESERVE_PLACEHOLDER` is stripped, giving a plain `MEM_RESERVE`. `MEM_WRITE_WATCH` was
    already withheld, because the flag was set when `:134-139` ran.
  - Otherwise, if the kind has `MEM_REPLACE_PLACEHOLDER` and the base is in a space, both `REPLACE` and `RESERVE` are
    stripped. That leaves a plain commit in the reservation, logged 8 times at most.
  - `:199-201`: on success with `direct`, `wine_map::spaces().made(at, size)`.
- **fd: `Section` `:423-425`.**
  - New field `fd: Option<i32>`.
  - `Drop` `:522-524` calls `wine_map::close(fd)`.
  - `XMemAllocatePhysicalPages` `:720` sets `fd: wine_map::fd_of(handle)`. `:722-724` warns if the switch is on and no
    fd was given.
- **Show: `show()` `:1769-1785`.**
  - In a space: no fd means warn and fail.
  - Otherwise `counted(Call::Map, || wine_map::show(base, len, fd, index*PAGE))`, then
    `slice.section.commit_shown(...)`. That sets the commit bits so `arrange` treats the page as not fresh.
- **Hide: new `hide()` `:1823-1834`.**
  - In a space: `wine_map::hide`. Otherwise `UnmapViewOfFile2(…, MEM_PRESERVE_PLACEHOLDER)`.
  - Used by `Op::run` `:1542-1550` and `unmap()` `:1928`, both still inside `counted(Call::Unmap, …)`.
- **Split: `split()` `:1753-1757`.** Returns at once in a space: there is no placeholder to cut.
- **Free: new `free_in_space()` `:2028-2083`, called first in `title_virtual_free` `:2089-2091`.** It returns `None`
  outside spaces.
  - `MEM_RELEASE|MEM_PRESERVE_PLACEHOLDER` (the title's split, kind 0x8002): refused if the size is 0, if a view lies
    inside, or if `Spaces::split` fails. Memory the title committed in its place is decommitted after a `VirtualQueryEx`
    check, with `title_memory_freed` called first.
  - `MEM_RELEASE|MEM_COALESCE_PLACEHOLDERS`: `Spaces::join`.
  - `MEM_RELEASE` of a whole piece with no view in it: `title_memory_freed`, `released`, then a host
    `VirtualFree(at, len, MEM_RELEASE)`. Its comment says Wine allows releasing part of a reservation.
  - Anything else: `None`, so the normal path runs.
- **Probe and fallback.** The probe runs once, on the first `on()` or `fd_of()`. If it fails, every path above is the
  old view path.
  - There is **no per-page fallback**. Once a space exists, a section without an fd cannot be shown there, and the
    title's map call fails (`:1773-1776`).

### 1.3 victory-gpu (R4@c)

- **`watch.rs:2911-2951`.** `VIEW_SPACE: RwLock<Vec<(start, end)>>` plus `VIEW_SPACE_ANY`.
  - `pub fn title_view_space(at, len, there)` cuts the range out, adds it back if `there`, and sorts.
  - `in_view_space(at)` does a `partition_point` on the sorted list. It costs one relaxed atomic load when empty.
- **`watch.rs:2063-2066`, `placeholder()`.** Returns true for any block in the view space, before the class-7 query.
- **`watch.rs:2980`, `is_view()`.** `MEM_MAPPED || (MEM_COMMIT && in_view_space(at))`.
- **`watch.rs:3599`, `readable_view()`.** `MEM_MAPPED || in_view_space(at)`, used by the fault path's `came_back`.
- **`inplace.rs:653`, `private_whole()`.** Adds `&& !in_view_space(at)`, so title views are never opened as a host
  heap of private memory.
- **`lib.rs:136`.** Exports `title_view_space`. **`mod.rs:38-39`.** Adds `#[cfg(windows)] mod wine_map;`.
- **`tests/fixtures/wine-bench`** (standalone crate, no dependencies). Costs of `GetWriteWatch`, `VirtualProtect`,
  `VirtualQuery`, a VEH write fault, and a map plus unmap, by the number of views already there.

## 2. Hook points in NV, the differences, and the adaptation

### 2.1 xmem.rs (NV)

| # | NV place | What differs from R4 | Adaptation |
|---|---|---|---|
| X1 | imports `:19-24`, `:33` | Same set, no `MEM_DECOMMIT` | Add `MEM_DECOMMIT` and `use super::wine_map;`. `mod.rs:41-42`: add `#[cfg(windows)] mod wine_map;`. |
| X2 | `XMemVirtualAlloc` `:87-204` | NV first calls `materialize_for(base,…)` (`:95-97`) and adds `title_memory_write_combined` (`:187-189`). The placeholder logic `:118-143` is identical. | Insert R4's `direct`/replace block between `:143` and `:144`, and `made()` after success, next to `:184`. Keep `materialize_for` first. **Recommend two hardenings R4 lacks:** (a) in the replace branch, refuse (return null, log) if `physical.views` has a view in `[base, base+size)`, since Windows refuses `REPLACE_PLACEHOLDER` over a view; (b) for `MEM_RESERVE|MEM_REPLACE_PLACEHOLDER` with no `MEM_COMMIT` (non-`PAGES_64K`), R4 leaves kind 0 and the call fails. Return `base` and log instead (open question Q6). |
| X3 | `Section` `:403-411`, `Drop` `:494-511`, `XMemAllocatePhysicalPages` `:767-772` | NV recycles page numbers (`table.take`, `:774`) and keeps a per-section `window` view (`:425-458`). Both are Wine views, unaffected. | Add `fd` and close it in `Drop` after the window is unmapped. Set `fd: wine_map::fd_of(handle)` at `:769`. Warn as R4 does. Sections are already `SEC_COMMIT` under Wine (`:748`), so the fd's file is full-size. |
| X4 | `show_as(base,len,slice,own,quiet)` `:2031-2071` (R4 has no `quiet`) | NV split `show` and `show_as`. `commit_shown` (`:464-487`) is the same, and `commit()` is a no-op under Wine (`:2075-2077`). | Put R4's branch at the top of `show_as`, respecting `quiet`. Make one `wine_map::piece(base)` call give both "in a space" and the piece end. If `base+len` crosses the piece end, warn (capped): Windows would refuse such a view. |
| X5 | `Op::run` `:1778-1797`, `unmap` `:2182-2196` | NV's `unmap` has an `unlazy` branch first (`:2165-2180`). Keep it. | Add `hide()` and replace both `UnmapViewOfFile2` blocks with `counted(Call::Unmap, \|\| hide(at, size))`, keeping `gone` semantics (`bool`, not `!= 0`). |
| X6 | `split` `:2013-2022` | Same | Early return in a space, as R4 does. It is called from `change` `:1843`, `map_lazy` `:2508` and `show_as` `:2050`. |
| X7 | `one_placeholder` `:1513-1544` (NV only; used by `VICTORY_MAP_RUNS=1`, off by default) | Calls the host `VirtualFree(MEM_RELEASE|MEM_COALESCE_PLACEHOLDERS)` directly (`:1535`). On a plain reservation Wine should refuse it, though a release there would be fatal (*inference, unverified*). | In a space: return true if `[base, base+len)` lies inside one `Spaces` piece. After `unmap()` nothing of ours is there, and any range of a plain reservation can take one `mmap`. Never call the host. |
| X8 | `map_lazy` `:2496-2534`, `one_placeholder_there` `:2635-2645` (NV only: `VICTORY_LAZY_VIEWS`, `VICTORY_SOFT_VIEWS`) | The test needs `AllocationBase == base && RegionSize == len`. In a space the allocation base is the whole reservation, so it fails. `map_lazy` then falls back to a real `map`, and **soft views are silently off** in spaces. The launcher sets `SOFT_VIEWS=copies` by default (`apps/victory/src/play.rs` SETTINGS). | In a space, replace the test with `State == MEM_RESERVE && BaseAddress == base && RegionSize >= len`: one `VirtualQuery`, as today. `materialize_for` (`:2659-2727`) then calls `show(base,size,&slice,true)`, which takes the wine_map path, so no other change is needed there. |
| X9 | `title_virtual_free` `:2853-2864` | NV calls `materialize_for` first (`:2857`) | Call `free_in_space` after `materialize_for`, keeping the lazy semantics. **Recommend** also refusing `MEM_DECOMMIT` over a range with a view in a space (`Some(false)`), as Windows does. R4 lets it through, which would hide a page behind our books. |
| X10 | `XMemVirtualQuery` `:237-259`, `title_virtual_query` `:2869-2874` | Not in R4 either. The title now sees `Type=MEM_PRIVATE`, the reservation's `AllocationBase`, and merged `RegionSize` for pool pages. | No change in the first port. `XMemVirtualQuery`'s flags depend on `State` only (`:251`). Whether the title reads `Type` is open question Q5. |
| X11 | `count_title_committed` `:2763-2787` (`VICTORY_TITLE_COMMITTED=1`) | Counts `MEM_COMMIT && !MEM_IMAGE` (`:2776`): the same total for private or mapped pages. | No change. Adjacent shown pages with equal protection merge into one region, so the walk should get cheaper (*inference*). |
| X12 | `arrange` `:1221-1295` (port 1) | Reads the commit bits ("fresh") | Covered by `commit_shown` in X4. |
| X13 | `View::map` `:830-856`, `Section::window` `:425-458` | DirectStorage's own Wine views of the section | Unchanged. The pages are coherent: same file, `MAP_SHARED`, and R4's probe checks that. |

### 2.2 victory-gpu (NV)

- **G1, `watch.rs:2353-2380` `is_view`. Mandatory.**
  - Change `:2368` to `info.Type == MEM_MAPPED || (info.State == MEM_COMMIT && in_view_space(at))`.
  - Without it, `writes()` (`:876`) fails in `kernel_written`, because a space is not write-watched. It then goes to
    `guard()`, which returns `None` at `:2235`: the range is not watched and is copied whole.
  - Worse, a block that comes back after a hide is classified at `:2265` and put in `g.foreign` at `:2276-2278`, then
    copied at every asking. That is #478's failure, through NV's own code.
- **G2, `watch.rs:3005-3017` `readable_view`.** Add `|| in_view_space(at)` at `:3015`. This is the fault-path wait
  (`came_back` `:2988`).
- **G3, `watch.rs:1555-1600` `placeholder`.** An early `in_view_space` return, before the class-7 query at `:1584`.
  - NV already has the class-7 fallback, `reserved_like_a_placeholder` (`:1613-1627`). It also passes for a space's
    reserved blocks: private, `MEM_RESERVE`, `AllocationProtect = PAGE_NOACCESS` from `XMemVirtualAlloc` `:123`.
  - So this is a saving (no `NtQueryVirtualMemory` + `VirtualQuery` per hole), not a correctness fix.
  - `look_at_holes` (`:1646-1680`) still catches a hole filled behind our back. In a space an ordinary commit
    succeeds where a placeholder would refuse it, so its warning (`:1671-1676`) is worth grepping for.
- **G4, `inplace.rs:645-655` `private_whole`.** Add `!in_view_space(at)`. It matters only with `VICTORY_INPLACE` or
  `VICTORY_INPLACE_PROBE`, both off by default (`inplace.rs:44-90`). `kind_of` (`:1132-1160`) asks the books
  (`cover`) before any query, so the census stays right.
- **G5, `watch.rs` new statics and functions.** Port `VIEW_SPACE`, `title_view_space` and `in_view_space` (R4@c
  `:2911-2951`) next to the soft-view hooks (`:3269`). Export from `lib.rs:179-183`.
- **G6, the remaining queries need no change:**
  - `uncommitted_end` `:2592-2605` and `writable` `:3460-3469` read `State`/`Protect` only.
  - `protect_here` `:2518-2588` and `protect_alias` `:2459-2515` do no type query. They `VirtualProtect` and check
    the old value is RW or RO, which works on the mmap (R4's probe tests `VirtualProtect`).
  - `allocation_end` `:3153-3170` is reached only for a free with no length. `free_in_space` passes an explicit
    length.
  - Diagnostics: `copystat.rs:600-680` and `:1475` will count pool pages as private.
  - `port.rs:198-240` maps its own Wine view of the section, unaffected.
  - The `State`-only checks in `texture.rs:2299-2372` and `host.rs:9665-9700` are unaffected.
- **G7, alias guarding is unchanged.** It uses xmem's books (`title_memory_view`, `xmem.rs:1855, 2006, 2527`), not
  queries. Aliases are separate `MAP_SHARED` mappings of one file offset, the same pages as views.
- **G8, soft guards** (`soft_block` `:3287`, `protect_here`'s `in_books`): books only. In a space a soft view's
  address is `MEM_RESERVE`, which `is_view` takes as a hole, as with a placeholder.

## 3. Conflicts and risks

### 3.1 When ON (`VICTORY_WINE_MAP=1`)

1. **Wrong view/private decisions.** This is the dominant risk: §2.2 G1-G4 must land before or with the xmem switch.
   - Signature: `copy_mb` and the log's copies jump from about 100 MB to GBs per frame, as in RDNA4 runs 67-68.
   - Add a test (§4 commit 1) that fails if a committed block in the view space is ever classified foreign.
2. **Lost writes.**
   - *Expected none.* Aliases share pages through `MAP_SHARED`. Guards, faults and `title_memory_remapped` work as with
     views. The VEH sees ordinary `STATUS_ACCESS_VIOLATION`, since Wine's books say committed and RO.
   - Real hazards:
     - (a) A Wine operation that remaps anonymous memory over a shown page outside `hide`. That would silently zero
       the page *for that address* while the file keeps the data. A protection change or commit on Wine is mprotect
       only (`wine_map.rs:22-24`, checked by the probe).
     - (b) Decommit punching a hole in the shared file (`MADV_REMOVE`). That would zero the page for *every* alias.
       The probe does not check that bytes survive a `hide`: **extend it to re-read the view after `hide`**.
3. **MAP_FIXED over the wrong memory.**
   - `show` trusts `Spaces`. If the title frees a placeholder by a path other than the hooked `VirtualFree`
     (`VirtualFreeEx`, `NtFreeVirtualMemory`, or `VirtualAlloc2(REPLACE)` through kernel32), the books go stale, and a
     later `MAP_FIXED` lands on memory reused by someone else. That would be silent corruption.
   - The xmem module binds `VirtualFree` only (`xmem.rs:2884-2896`). Open question Q1.
   - Mitigation: `VICTORY_WINE_MAP=check`, where `show` first asks `VirtualQuery` for `MEM_RESERVE` inside a known
     reservation. One extra query per map; for diagnosis, not timing.
4. **fd lifetime.**
   - There is one fd per physical-page section. It is closed in `Section::drop`, which runs after the last view's
     `Slice` goes, because views hold the `Arc`. Each mmap keeps the file on its own.
   - A missing fd makes every map of that section fail (no fallback). Log it loudly. Expect a crash right after, and
     tell the tester to use `=0`/unset.
5. **Wine version behaviour.**
   - Partial `MEM_RELEASE` of a piece (`free_in_space`, R4@c `:2069-2080`). Q2.
   - Syscall user dispatch letting libc through (`wine_map.rs:29-31`). Q4.
   - `wine_server_handle_to_fd` still exported.
   - The probe covers show, protect and hide, but not release. Add a release-a-middle-piece check to the Wine-only test
     (§4).
6. **Protection changes.**
   - `show` maps RW, then commits RW, which is no change.
   - Guards make runs of adjacent shown pages RO in **one** `VirtualProtect`. They are one Wine view now, where a run
     across several views failed and fell back per block. So `protect_n` may drop (*inference*).
7. **Decommit semantics.** Hidden pages are `MEM_RESERVE` / `PAGE_NOACCESS`, as an unmapped placeholder is.
   `uncommitted_end` sees longer reserved runs (fine). The title can commit into a space where Windows would refuse:
   `look_at_holes` warns.
8. **Threads and locks.**
   - Lock order PHYSICAL then SPACES (`holds()` under PHYSICAL). `free_in_space` takes them one after the other, never
     nested (R4@c `:2046-2052`).
   - `holds()` takes a mutex on every show, hide and split. That is fine at about 5k per second with
     `VICTORY_MAP_THREADS=1` (the launcher default). With more threads, consider an `RwLock` or an atomic snapshot.
   - The `VIEW_SPACE` `RwLock` is read in the VEH path (`readable_view`). Its writer never touches title memory, so
     there is no self-deadlock.
9. **Title-visible answers** (`XMemVirtualQuery`, `VirtualQuery`): `MEM_PRIVATE`, the reservation's base, and merged
   regions. Q5.
10. **Address-space limits.** Each shown page is still a host VMA, as with views; RDNA4 had about 53,000 mappings in
    the first scene. Check `vm.max_map_count` on the tester's distro (§5).
11. **Startup.** `own_maps` reads `cmdline` and `maps` of every process on the host (R4@H `:158-181`). It runs once;
    log how long it took. It reads only.
12. **Interplay with soft views.** Without X8, `SOFT_VIEWS=copies` quietly stops working in spaces. Watch the M
    line's soft fields.

### 3.2 When OFF (unset, the default): it must be byte-for-byte the old behaviour

- `wine_map::on()` must not run `find`/`probe`, and must not touch `/proc` or write the marker file, unless the
  variable is exactly `1`. Evaluate the env before `on_wine()`'s probe work.
- On Windows CI, `on_wine()` is false, so `DIRECT` is `None`.
- Every hook guard is one relaxed atomic (`ANY`, `VIEW_SPACE_ANY`) plus the `LazyLock` already taken.
  - `holds()` gives false, so `split`, `show_as`, `hide`, `one_placeholder`, `map_lazy` and `free_in_space` take
    today's code.
  - `fd_of` gives `None`.
  - `in_view_space` gives false, so `is_view`, `readable_view`, `placeholder` and `private_whole` are unchanged.
- `hide()` must keep `UnmapViewOfFile2(…, MEM_PRESERVE_PLACEHOLDER)` with the same `counted(Call::Unmap)`, and its
  success test must match today's `!= 0`.
- No new log lines when off, other than none at all. RDNA4 logs an info line for `=0` (R4@H `:72`); drop that.
- Keep the hooks as early returns at function tops (`notes/UPSTREAM-SYNC.md:54`: "avoid editing the middle of
  upstream functions").

### 3.3 Belobug#478

- **What it is.** Belobug/VIctory-Belobug-AMD PR #478, commit `870d09c7` (2026-11-26): "the write guard makes only view
  memory read-only".
  - It fixes a Wine crash: SIGSEGV `SI_KERNEL` after the guard made a thread's syscall stack read-only. A loose 4 MiB
    window ran past a pool into a gap where Wine had put the stack.
  - Its `protect_here` asks `VirtualQuery` per region, guards only `MEM_MAPPED`, and marks other committed memory
    `foreign`, copied every time.
- **Why RDNA4 dropped it.** Merged into RDNA4 as `74137326`, reverted by `f9eae87d` (2026-11-27). With `WINE_MAP` the
  pages are `MEM_PRIVATE` (0x20000), so they were never guarded. Runs 67-68 copied 8-10 GB per frame against 58 MB in
  run 65, at 1.2-1.6 s per frame.
- **Not in NV, on three checks:**
  - NV's `protect_here` (`watch.rs:2518-2588`) has no type query.
  - `foreign` is still `BTreeSet<usize>` (`:1927`); #478 made it `Blocks`.
  - `git log origin/main --grep` finds nothing.
- **But NV likely carries the bug #478 fixed** *(inference)*: the per-block fallback `set(block, block+1)`
  (`watch.rs:2572-2575`) makes any committed RW block in an asked range read-only.
- **If #478 or an equivalent is ever ported,** its `There::View` must be
  `MEM_MAPPED || (MEM_COMMIT && in_view_space)`. Add that to the WINE_MAP commit's doc comment and to
  `notes/MERGE-PLAN.md` Phase 2. Also note ReVIctory's `VICTORY_GPU_ONLY`, which touches the same paths: port it after
  WINE_MAP (`notes/ReVIctory.md:706-707`).

## 4. Port order: small commits, each with its tests

Build checks for every commit:
- Windows CI: `cargo test --workspace --locked` and clippy (`.github/workflows/ci.yml`).
- The Linux xwin cross-build (`linux.yml`).

Wine-only checks run by hand:
1. `cargo xwin test -p victory-hle --target x86_64-pc-windows-msvc --no-run`
2. `wine target/x86_64-pc-windows-msvc/debug/deps/victory_hle-*.exe xmem`, with `VICTORY_WINE_MAP` unset and with `=1`
   (and the same for `victory_gpu-*.exe watch`).

RDNA4 reported 20/20 xmem tests both ways (`docs/linux-wine-pr440.md:96-97`). NV has about 25 xmem tests, including
the soft and lazy ones.

1. **gpu: a book of view space** (`watch.rs`, `inplace.rs`, `lib.rs`; G1-G5). It is inert: nothing registers a space.
   - Factor the cut-and-merge step into a pure function. Windows tests:
     - (a) the interval cut, add and remove;
     - (b) a fresh private RW allocation registered as view space gives `is_view` true, `readable_view` true,
       `private_whole` false, and `placeholder` true for its reserved tail. After unregistering, all are back to
       before;
     - (c) the **#478 gate**: in a registered space, decommit and recommit a guarded block between
       `title_memory_unmapping` and `title_memory_remapped`, ask `writes(..,true)`, and assert `Some(..)` with the
       block not in `foreign` and the write found.
   - On Windows that is exactly the memory WINE_MAP leaves behind for Wine's queries, minus the aliasing.
2. **hle: `wine_map.rs` as a module, off unless `VICTORY_WINE_MAP=1`.** Nothing calls it yet.
   - Take R4@c's 604-line version, without `own()` and `one_own_mapping()` (port 1 only).
   - Make the env parse a pure function, and log the probe's time.
   - Extend `probe()`: the bytes survive `hide`, read through the view, and a second hidden page does not alias.
   - Windows tests: the three pure R4 tests; the env parse (`"1"` on; unset, `"0"`, `"true"` off); `on()` false on
     Windows.
3. **hle: xmem hooks (X1-X6, X9).** One commit: a space with no show/hide is broken when ON, so this must land whole.
   Off, it is inert.
   - Windows: all existing xmem tests pass unchanged; that is the OFF evidence.
   - New test `pages_in_a_reservation_alias_and_come_back`. It is valid on both paths: on Windows it runs views, under
     Wine with `=1` it runs mmap. It covers:
     - one page at two addresses: write through one, read through the other;
     - unmap one, the other keeps the bytes; remap, the bytes are back;
     - `title_virtual_free` 0x8002 split, refused with a view inside;
     - `MEM_COALESCE` join;
     - release of a first piece and of a middle piece (Q2);
     - `VirtualQuery` reports private and committed, and `in_view_space` is true.
4. **hle: soft and lazy views in spaces (X7, X8).**
   - Wine `=1`: `lazy_views_are_mapped_when_touched` (`xmem.rs:3198`), `views_in_the_books_alone_are_read_from_their_pages`
     (`:3285`), `a_reader_in_place_faults_into_a_lazy_view_while_a_mapping_waits` (`:3387`) and
     `a_copy_of_consecutive_pages_shows_them_through_one_view` (`:3422`) must pass.
   - Before this commit they would fail under `=1`: views do not stay lazy.
   - Tests that call the host `VirtualFree(…COALESCE)` directly on `XMemVirtualAlloc` placeholders (`:3637`, `:3677`)
     must go through `title_virtual_free` instead, or be skipped when `wine_map::on()`.
5. **Counters.**
   - The mmap goes into `wincount`'s `map` group: a small public `wincount` hook. Without it, `map_n` falls to almost
     0 and the cost shows only as commit and decommit in `alloc_n`.
   - One log line a minute: the number of spaces and pieces, the shows, hides and failures. The M line already counts
     show and hide (`Call::Map`/`Unmap`).
   - Windows test: the existing wincount table test still holds.
6. **Docs and tools.**
   - `docs/linux-proton.md`: the switch, what to check in the log, and known limits. `notes/MERGE-PLAN.md`: the
     Belobug#478 note.
   - Optionally bring `tests/fixtures/wine-bench`. It is standalone, has no dependencies, and is excluded by
     `Cargo.toml:5`. It holds no game bytes. It calibrates the view-list cost on the tester's Proton, stock against
     the view-tree wineserver (MERGE-PLAN 0.2b).
   - No launcher change: `play.sh` keeps any `VICTORY_*` the caller sets. Optionally add a menu item with
     `live: false`, as for `SOFT_VIEWS` (`host/menu.rs:184`).
7. **Later, after measurement.** A separate decision commit on whether `on_wine()` should default it on. That is a
   launcher-default change, which goes through the upstream-sync gate.

**Optional: the alias gate under WINE_MAP.** `no_write_through_another_view_is_lost_between_askers`
(`watch.rs:5237-5330`) builds its aliases with `MapViewOfFile`. It cannot use wine_map, which lives in victory-hle.
- Gating it needs a `test-hooks` cargo feature on victory-gpu, enabled from victory-hle's dev-dependencies, that
  exposes `writes()`, plus a copy of the test in xmem driven through `map_pages`.
- Recommended before any default-on, not for the first switch.

## 5. What to measure on the tester's machine

- **Setup.** The same save and scene, the same Proton, 3 runs per arm, 60 s after a fixed warm-up, with `FRAMES=1`
  (it sets `VICTORY_WINE_COUNT=1`) and `VICTORY_DSTORAGE_LOG=<file>` for the M line.
  - A: `VICTORY_WINE_MAP` unset. B: `VICTORY_WINE_MAP=1`.
  - If the tester has both, a 2×2 against stock and view-tree wineserver.
- **First check the log** for either "title pages are shown with the host's mmap" or the warn with its reason.
- **Mapping calls.**
  - Per second, from the M line: title mapping calls in ms and per call. RDNA4 went from 768 to 13 ms of every second,
    and from about 418/319 µs per map/unmap to 3/7 µs.
  - Framelog `map_n/map_ms` and `alloc_n/alloc_ms`. Compare the sums, because commit and decommit move into `alloc`.
- **Indirect effects** (less `virtual_mutex` contention): `protect_n/ms`, `query_n/ms`, `watch_n/ms`, `faults_n/ms`,
  `ask_ms`, `ask_finding_ms`, `lock_wait_ms`.
  - Also the log's report lines read by `victory-analyse.py`: guard wait, protections, asks. Baseline 94.68 / 58.52 /
    73.83 ms per frame (`notes/GUARD-HANDOFF-REVIEW.md`).
- **The #478 tripwire.** `copy_mb`, `refresh_ms`, `texture_mb` must not jump. If they do, a "view" decision missed the
  space.
- **Frame time.** `frame_ms`, median, p95, p99, over_50ms, `card_busy_pct`.
- **Host side.**
  - wineserver CPU% (`pidstat -p $(pgrep -x wineserver) 1`). RDNA4 went from 79 % to 0.2 %.
  - `wc -l /proc/<pid>/maps` and `sysctl vm.max_map_count`.
  - The time the probe takes at startup.
- **Soft views.** Compare the M line's Noted/Real/Gone fields between A and B. Similar counts mean X8 works.
- **Correctness**, in one untimed run per arm:
  - `VICTORY_UPCOPY_CHECK=1`: count of mismatch lines;
  - a visual check of streamed textures and models;
  - grep for "mapping physical pages … failed", "no file descriptor", "VirtualFree in a reservation that stands for a
    placeholder" (and its return values), and "a placeholder of the title's was filled with nobody telling".
- **Expectation.** Smaller than RDNA4's gain:
  - NV's `SOFT_VIEWS=copies` already avoids many host views (MERGE-PLAN 0.2b);
  - a view-tree wineserver, if used, shrinks the walk;
  - the guard and ask terms remain, and only the write-tracking provider removes them.

## 6. Open questions

- **Q1.** Does the title call `VirtualFreeEx`, `NtFreeVirtualMemory`, kernel32 `VirtualAlloc2` (`REPLACE_PLACEHOLDER`)
  or `MapViewOfFile3` itself on its placeholders? If so, `Spaces` goes stale (§3.1-3). Check the title's import table
  and wincount's per-import counts.
- **Q2.** Does the tester's Wine/Proton allow `MEM_RELEASE` of part of a reservation, in particular a middle piece, as
  R4@c `xmem.rs:2073-2074` assumes? The commit-3 test answers it.
- **Q3.** Is the GPU's tiled heap (the `CopyPageMappings` target, `map_alias`) a title placeholder made through
  `XMemVirtualAlloc`, so a space, or a reservation of ours, which would stay on views? Log `holds()` for the first
  alias target.
- **Q4.** On the tester's Proton build, does syscall user dispatch exempt libc, as `wine_map.rs:29-31` says? The probe
  checks the effect. The mechanism is unverified here.
- **Q5.** Does the title read `Type`, `AllocationBase` or `RegionSize` of pool addresses (`XMemVirtualQuery`,
  `VirtualQuery`)? If so, report `MEM_MAPPED` and the view's bounds for spaces from xmem's books.
- **Q6.** Does the title use `MEM_RESERVE|MEM_REPLACE_PLACEHOLDER` without commit, or `MEM_DECOMMIT` on pool pages?
  R4's info lines are capped at 8 and 16; check the logs. That decides the X2 and X9 hardenings.
- **Q7.** How much is left to gain on NV with `SOFT_VIEWS=copies`, and with or without the view-tree wineserver
  (RDNA4 Q5)? Measure only.
- **Q8.** Does Wine's decommit ever release the shared file's pages (`MADV_REMOVE`)? The extended probe answers it on
  each machine.
- **Q9.** Does NV actually hit #478's stack crash, with or without WINE_MAP? It is independent of this port, but if it
  does, the fix must know about view space (§3.3).
- **Q10.** The policy for a default under Wine after N clean runs. That is the owner's decision (§4 commit 7).
