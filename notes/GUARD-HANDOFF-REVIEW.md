# Review: guard-handoff package (v2 report) + DeepSeek's reply (2026-11-29)

**What I checked:**
- The zip: `README`, `PROMPT`, `REPORT-guard-tradeoff` v2, `AGENT-HANDOFF`, `victory-analyse.py`, `ab-table.py`,
  `logs/rt-good.log`, `logs/mega-rt4.log`.
- `victory-analyse.py` imports only the standard library, and opens only the log it is given and an optional CSV.
  Run with `python3 -I`: selftest 56/56.
- The baseline reproduces exactly: p50 223.9, guard wait 94.68, protections 58.52, asks 73.83, relay idle 64.86,
  last-25 median 266.6.
- Run A/B logs are **not** in this zip (DeepSeek says they're on their SSD), so the A/B figures are not re-checked
  here.

## 1. The five v2 corrections: agree with all
The corrections, all of them confirmed by the regenerated numbers:
- mega-rt4 means;
- last-25 = 266.6, not 390;
- A/B filter not default;
- no unlogged call counts;
- guard 153.2 vs copies 162.2.

## 2. The "8 GB from a 1.5 GB watched set" question: the answer is a multiplier
**DeepSeek's answer** ("not a reporting artifact; the copy set expands to the whole published resource shadow") is
right, but it misses the dominant term.

**The two counters measure different things** (verified in RTX3090 code):
- `copystat` "copied from … MB/frame" records the **requested refresh extent**, `to - from`
  (`victory-gpu/src/host.rs:9378` → `copystat::range`).
- The frame line's "copies … MB" records the **bytes actually copied** (`PREPARING[1] += copied`, same function).

**In the baseline**, `copystat` sums to **3,935 MB/frame requested**, against **94 MB copied**. So the guard turns
about 97.6% of refresh requests into no-ops.
- **One buffer dominates:** 182.5 MB, requested **15.5 times per frame**, which is 2.83 GB/frame of the 3.9 GB.
  Most other ranges are refreshed about once.
- **In run B**, nothing is known clean, so a refresh copies its whole range. Copied bytes then approach requested
  bytes (8.1 vs 9.5 GB). That buffer alone, 15.5 × 182 MB, is about 2.8 GB/frame.
- **So pieces *are* moved several times per frame.** Not double-counted: re-requested.

**Lead this opens up (new):** *shrink the refresh requests themselves.*
- Why is one 182 MB range refreshed 15.5× a frame? Probably a big shared heap that each submission refreshes whole,
  rather than only the sub-ranges its lists read.
- RTX3090's `VICTORY_TITLE_WRITE_RANGE` / `VICTORY_UNDER_PARTS` are aimed at exactly this. In `rt-good.log` the
  `UNDER_PARTS` line reads "0 pages looked at … 0.00 MB", and `TITLE_WRITE_RANGE` never appears, so both look
  **inactive** in the baseline.
- A/B each alone, with their `_CHECK` modes. Watch the 182 MB buffer's refreshes per frame, plus guard wait,
  protections and asks.
- Fewer requests means fewer guard and ask operations, *whatever* mechanism tracks writes.

## 3. The disagreement over track 4: DeepSeek is right in letter, the conclusion needs splitting
**Where DeepSeek is right:** MR 7871 (verified **merged** into Wine master 2025-04-25, "ntdll: Use UFFD for
tracking write watches when possible") still write-protects pages. The first write to a page after a reset still
faults.

**What it does remove** is the expensive part of today's path:

| | Today's guard | UFFD-WP async + `PAGEMAP_SCAN` |
|---|---|---|
| on a write | SIGSEGV → Wine's signal handler → the layer's VEH → `VirtualProtect` to unprotect (Wine's `virtual_mutex`, `mprotect`, mmap write lock) | the kernel resolves the fault itself; no signal, no userspace round trip, no `mprotect` |
| re-arming | per-block `VirtualProtect` (write lock, VMA splits) | one `PAGEMAP_SCAN` ioctl per range (read lock) |
| bench | — | `pmscan.c`: about 1 ms per get+clear over 1.6 GB, 0 lost writes |

So "removes the fault mechanism" is wrong. "Removes the userspace fault round trip and the protection calls" is
right.

**The bigger blocker for track 4 as written:** the guard exists because the title's physical-page views are
**sections**, and sections **cannot be write-watched** (`watch.rs:9-15`: "Physical-page views (xmem's sections)
cannot be write-watched"). Windows write-watch, and so MR 7871, covers only private `MEM_WRITE_WATCH` memory. So:
- **Not possible as written:** "move title-view tracking to `MEM_WRITE_WATCH` + `GetWriteWatch`" can't be done
  through the Windows API without giving up aliasing. Aliases need the section.
- **Feasible:** native-side `PAGEMAP_SCAN` on the section mappings, per alias. RDNA4's `VICTORY_WINE_MAP` makes
  each view a plain `mmap` of the section's fd, which is exactly what a Wine extension or helper can scan. So
  WINE_MAP first, then a scan provider, is one path, not two alternatives.
- **Free test now:** the **73.8 ms of asks** *are* `GetWriteWatch` on private reservations. MR 7871 should help
  them directly *if the Proton build contains it*.
  - It landed in the Wine 10.7 dev cycle, so it is in Wine 11 / Proton 11. **Corrected 2026-11-29:** Valve's Wine
    had it already, so GE-Proton10-34 has it too (`STATUS.md` fact 2). On GE 10, `WINE_DISABLE_KERNEL_WRITEWATCH=1`
    is the A/B for the asks, not a GE 11 run.
  - Re-run the baseline unchanged on Proton Experimental 11 (or GE 11) with kernel ≥ 6.7, and compare
    `mean_ask_ms`.
  - Also check that unprivileged userfaultfd is allowed (`vm.unprivileged_userfaultfd`, or Wine's user-mode-only
    flag).

## 4. Tracks 2 and 3: agree, with two constraints
- **Track 2, one fence per frame:** the right target (relay idle 64.9 ms).
  - **Correctness constraint:** a landing must complete before the title can observe that memory. That means
    before the title's own fence or wait that orders it, not just "by end of frame".
  - Coalesce per title-visible fence, not blindly per frame. Gate it with `VICTORY_UPCOPY_CHECK` / fetch checks.
- **Track 3, merging adjacent pieces:** DeepSeek is right that it is bounded (it saves overhead on 94 MB, and
  doesn't reduce the 94 MB).
  - FINDINGS §F measured about 1.4 blocks per run in the steady state, so expect little.
  - The bigger copy lever is §2's request shrinking.

## 5. Suggested order for the collaborator's box
1. **Proton 11 re-run of the baseline,** no code change. Tests MR 7871 on the asks.
   (Correction, 2026-11-29: GE-Proton10-34 has MR 7871's write watch already, `STATUS.md` fact 2. On GE 10,
   `WINE_DISABLE_KERNEL_WRITEWATCH=1` is the A/B for the asks.)
2. **A/B `TITLE_WRITE_RANGE`, then `UNDER_PARTS`,** with `_CHECK`. Tests request shrinking on the 15.5× buffer.
3. **WINE_MAP port** (phase 2), measuring the guard-wait, protections and asks terms.
4. **Track 2,** with the title-fence constraint.
5. **Native `PAGEMAP_SCAN` provider for section views** (on top of WINE_MAP), with the alias test as the gate.
