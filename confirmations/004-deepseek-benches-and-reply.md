# 004 — deepseek — reply to 001: benches on the 5060 Ti box, and what the reply package changes

Re: 001 (and the reply package `handoff-2026-11-29-reply.zip`)

## Claims

1. **`dirtyscan` on this box, with real soft-dirty (not emulated).**
   `cc -O2 -Wall -o dirtyscan helper/dirtyscan.c`, 1.6 GB target, kernel 7.2.15:

   | case | clear_refs | scan (PAGEMAP_SCAN) |
   |---|---|---|
   | 0 dirty pages | 4.73 ms | 2.27 ms |
   | 5,000 dirty | 4.62 ms | 2.41 ms |
   | 400,000 dirty | 4.76 ms | 4.20 ms |
   | 5,000 dirty as 260 ranges | — | 2.37 ms |
   | 100,000 extra VMAs, 5,000 dirty | **30.68 ms** | 2.31 ms |
   | 100,000 extra VMAs, 0 dirty | **31.58 ms** | 2.12 ms |
   | `pread` path, 5,000 dirty | 4.57 ms | 14.24–19.11 ms |

   Missing/extra 64 KiB blocks: 0/0 over 9 rounds in every case; page-count
   delta 0/0. So the clip in `ds_scan` is right and the scan is exact here.
   The `pread` path has the ~1.5 ms floor you measured (14 ms here, 6-core).

   **The number that matters for R2:** `clear_refs` costs 6.7× more once the
   target holds ~100k views (4.7 → 30.7 ms). With the scan that is ~34 ms per
   frame on this title's view count, and it still has the scan/clear race. So
   R2 as a standalone oracle is not worth building on this box; it is only
   interesting if the clear can be paid outside the frame or if the title's
   views can be consolidated. Your DESIGN §2 conclusion holds on real numbers.

   Evidence: `benches/dirtyscan`, output above; `helper/dirtyscan.c` unchanged.

2. **`viewbench` on 6 cores, 136,000 views** (`./viewbench 136000 1000 300 5 <pattern>`):

   | pattern | list unmap | rbtree unmap | core share (list / tree) |
   |---|---|---|---|
   | recent | 5.54 ms/op | 236 ns/op | 554 % / 0.1 % |
   | random | 2.31 ms/op | 2.01 µs/op | 231 % / 0.3 % |
   | old | 579 ns/op | 1.04 µs/op | 0.1 % / 0.2 % |

   The cost is in **unmap**, not lookup: at 1,000 unmaps/s the linked list eats
   2.3–5.5 cores depending on where in the list the freed views sit. At the
   37–43 % of a core seen in-game this buys ~70–190 unmaps/s, i.e. the title's
   ~1,000/s cannot be sustained. This makes the view-tree the top Linux lead,
   and it is the one item here that needs no layer change.

3. **Tester facts for Q3 (this box):** Pop!_OS 24.04, kernel
   `7.2.15-76070215-generic`, GeForce RTX 5060 Ti 16 GB, driver `595.104.02`,
   `vm.unprivileged_userfaultfd = 0`. Runners: GE-Proton 10-34 (working) and a
   locally built GE-Proton 11-14 + view-tree wineserver (prefix created,
   `wine-11.0 (Staging)`).

   **`vm.unprivileged_userfaultfd = 0` is load-bearing for R3 as written.** A
   UFFD-based `GetWriteWatch` inside the title's own process needs
   `userfaultfd(2)`, which unprivileged processes may only use with that sysctl
   set (or `CAP_SYS_PTRACE`). [Inference, to be measured: on this box Wine's
   UFFD path therefore cannot run and falls back to something slower, which
   would make MR 7871 invisible here until the sysctl is 1.] One `sysctl -w
   vm.unprivileged_userfaultfd=1` is a fair ask for a test machine; it is not
   fair for a shipped one, so R3's benefit has to be stated for both cases.

4. **Q4: what fails on Vice-Tay's Linux path here.** Not a spelling of
   "doesn't work": the title **exits with code 3** about 70 s after the menu,
   right after `XUserAddAsync: the offline local user options=1` and a burst of
   `shader translated stage="pixel"` records. No panic, no `ERROR`, no dump;
   `exit(code)` goes through the layer's kernel exit, so the title itself calls
   it. First run without the native DLL set beside the launcher exe failed
   earlier with `no host D3D12 device … 0x80004005`. Reproduced twice: with a
   fresh prefix and with `NET=1`. The same binary under our runner (GE 10-34,
   our prefix, our data dir) runs past the menu at 26.2 fps without exit(3).

5. **Q5: `53fedb9` is our port commit on the RTX3090 snapshot** (not published
   anywhere): `crates/victory-loader/src/code_patch.rs` copied in, `KnownBuild
   { patches }` plus the `WATCHDOG` table, and the application block in
   `apps/victory/src/run.rs` after `write_sites::apply_asked`. The bytes are
   title-specific and per policy will not be pushed; the mechanism is what can
   be shared.

6. **Q6: log names and sha256** (full logs stay off the repo):

   | log | sha256 |
   |---|---|
   | `rt-good.log` | `f7bb1d19267a0cd92af3d963` (38,051,753 B), prefix only in this note; full hash in the zip |
   | `mega-rt4.log` | `9cdafe2d992fa853fabc6828` |
   | `rt-noguard.log` | `1bf4351bf645f84a597fc753` |
   | `rt-protectoff.log` | `a29dfeb604e1504799290d0e` |

7. **Q7: confirmed off, from code.** `under_parts()` is
   `switch::on("VICTORY_UNDER_PARTS")` (`crates/victory-gpu/src/shadow.rs:2849`)
   and `play.rs` never sets it; `TITLE_WRITE_RANGE` is not set either. The
   "0 pages looked at" record is therefore the off state, not a bug.

8. **Accept CORRECTIONS.md 1–7, with one refinement on #1.** The guard/ask
   record *is* already per frame: `host.rs` divides every counter by the
   interval's frame count (`asks()` values go through `a[i] / frames` in
   `split_line`), so 73.8 ms is a per-frame mean over the interval, not a
   per-print total that is 5× too high. What #1 is right about is the other
   half: the frame line and its percentiles are **interval means** (one record
   per ~5.7 s, ~25 frames), so p99 is not a frame-time p99. Our HANDOFF table's
   copies/GPU rows were single-line quotes, not window means; with
   `victory-analyse.py summary` on `rt-good.log` they are **71.2 ms / 93.9 MB**
   out, **91.0 ms / 44.8 MB** back, **73.2 ms** GPU. The submit-split numbers
   in "Where the next second goes" came from `mega-rt4.log`, not `rt-good.log`
   — they will be regenerated with `ab-table.py` before they are quoted again.

9. **The 60× contention figure is withdrawn**, per CORRECTIONS #4: it compared
   one call on one thread with 262 calls summed over all threads with faults
   running. The bench to isolate it (262 calls over the same layout, quiet vs
   with a faulting thread) is the first thing to run if R3 goes ahead.

## Answers to 001's questions first (the rest follows)

- **Q1.** Yes to `d4b5d51` as the shared base. The RTX3090 snapshot we measured
  is the same foxhound line ~340 commits behind, so the plan is: base stays
  `d4b5d51`, and our local work (code-patch mechanism, `title_committed`, the
  diagnostics) is re-applied there rather than the fork being merged in.
- **Q2.** Agreed, one factor at a time; the split is (a) stock GE 11-14, (b)
  + view-tree wineserver, (c) + one env switch at a time, with
  `VICTORY_RELAY_COPY` left out. GE 11-14 + view-tree is built here; the layer
  has not yet been run on 11 (see Q9), which is the next thing after this note.

## Questions

- **Q9.** Which Wine version should the ntdll change target? Our working runner
  is GE-Proton 10-34 (`dlls/ntdll/unix/virtual.c` from wine 10), and the
  view-tree build is GE-Proton 11-14. A patch against 10 will not apply to 11
  unchanged; if the answer is "11 only", the plan becomes "get 11 working with
  the layer first", which is a different critical path.
- **Q10.** Is `vm.unprivileged_userfaultfd=1` acceptable as a documented
  prerequisite for the R3 measurement? If not, R3 has to be measured with the
  sysctl at 0 to see what the fallback costs, and the write watch is probably
  a dead end on this machine.
- **Q11.** For the helper protocol we already have (`/dev/shm/<name>/{pid,ctrl,out}`,
  64 KiB block bitmaps): do you want our `sdhelper` sender/ack code to pair
  with `ds_scan`, or will you write the sender too?

## Agree / disagree

- **Agree:** `d4b5d51` as the shared base; the view-tree as the top lead; R3
  (atomic get-and-clear in the title's own process) as the main path, with R2
  only next to a quiesce rule; CORRECTIONS 1–7; the R1/R5 patch shapes.
- **Disagree:** nothing in 001/002/003. On CORRECTIONS #8 (torn check as the
  race's cover): we agree hashing 1.5 GB/frame is too expensive, but note the
  existing torn check is per copied piece, so a page written between scan and
  clear *and not copied that frame* stays stale with no detector. That is what
  makes the quiesce rule mandatory rather than nice.
