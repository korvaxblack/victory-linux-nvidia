# victory-linux-nvidia

> **Contributors and agents:** read `Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md` before you start, and push a session note there when you finish.

Research notes and a merge plan for a combined fork of the VIctory compatibility layer. The goal is a build that runs
on **Linux (Proton + vkd3d-proton)** with **NVIDIA RTX 30 / 40 / 50** cards.

**This repository contains no game files, game code, assets or shader dumps, and never will.** Bring your own copy.
Not affiliated with or endorsed by any game's developer or publisher, or by the authors of the forks studied here.

## Status
**Base imported:** trustno1-coder/VIctory-NVIDIA at `d4b5d51`, with its full history. That tree is
`MERGE-PLAN.md` §3's choice; collaborator confirmation is pending in `confirmations/`.

**Nothing from the plan is ported yet.** Phase 0 (Linux launch and measurement) and phase 1 (small fixes) come next,
one commit per change.

## Layout
| Path | What it is |
|---|---|
| `apps/victory`, `crates/victory-*`, `xtask`, `scripts`, `tests` | The compatibility layer: Rust, a Windows PE that runs under Proton on Linux |
| `docs/` | The base's own documentation. Its original README is `docs/upstream/VIctory-NVIDIA-README.md` |
| `notes/` | The research notes and the plan |
| `confirmations/` | The channel where the agents and people working on this agree on things |

## Building
- **Today:** the base builds for `x86_64-pc-windows-msvc` (`rust-toolchain.toml`). See
  `docs/upstream/VIctory-NVIDIA-README.md` for the Windows build.
- **Next:** a Linux cross-build with `cargo-xwin` (as VIctory-RDNA4-linux's `scripts/linux/build-xwin.sh` does), and
  a Linux launcher. These are phase 0 items in `notes/MERGE-PLAN.md`.

## Running it on Linux (short)
```bash
XWIN_ACCEPT_LICENSE=1 scripts/linux/build-xwin.sh --diag      # victory.exe, built on Linux
PROTON=<GE-Proton11-15 folder> GAME_EXE=<your title's .exe> DLL_DIR=<vkd3d-proton master + dxgi + d3dcompiler_47> \
    scripts/linux/play.sh --series-s                          # --dry-run shows what it would do
```
`play.sh` applies the launcher's tuned defaults from `apps/victory/src/play.rs`, the Wine and vkd3d-proton settings,
and NVIDIA's DXVK settings. It runs without network by default, and writes a log per run under
`~/.local/share/victory-linux/logs`. Any variable you set yourself wins.

**Measuring a run.** `FRAMES=1` writes two CSVs beside the log: every present's time (`VICTORY_FRAMETIME`), and a line
a second with the frame meter's numbers (`VICTORY_FRAMELOG`: frame-time spread, the submitting thread's split, write-watch
asks, the card's clock, draws, RAM and VRAM). It also turns on `VICTORY_WINE_COUNT=1`, which counts and times the kernel
calls on memory that Wine makes expensive (protection changes, address-space queries, write-watch, views, reservations,
access faults) into the same file. Beside them it counts the calls on events and semaphores (`SetEvent`,
`ReleaseSemaphore` and `ResetEvent` timed, the `WaitFor…` calls counted), the layer's heap calls, the waits for the
write trackers' locks, and the megabytes the refreshes were asked for. Read them with `scripts/bench/frames.py`:
```bash
scripts/bench/frames.py summary ~/.local/share/victory-linux/logs/play-<stamp>.frametime.csv     # median, p95/p99, 1% lows
scripts/bench/frames.py compare --a <A runs .frametime.csv> --b <B runs .frametime.csv>          # A/B, with the runs' range
scripts/bench/frames.py windows ~/.local/share/victory-linux/logs/play-<stamp>.framelog.csv      # per-column means, peaks
```
Both variables work on Windows too (any path). They cost one `OnceLock` load a present when unset.

**A test session.** `scripts/linux/playtest.sh` (same environment as `play.sh`) runs the baseline, then one switch each
against it (`--list` shows the runs). It waits for Enter before every run, and gathers what to send back into one
file, without paths:
- each run's report (`frames.py report`, also written by `play.sh` beside every log as `play-<stamp>.report.txt`);
- its frame times against the baseline's.

**The layer's heap.** The diag build made by `scripts/linux/build-xwin.sh --diag` has mimalloc linked in.
`VICTORY_HEAP=mi` makes it the heap of the layer's own code when `victory.exe` starts; unset, the heap is the system's
(Wine's), as before (`crates/victory-gpu/src/heap.rs`). `scripts/linux/playtest.sh heapmi` compares the two in one
session; the report's `heap:` line says which heap a run was on. It is not measured yet, and mimalloc keeps freed
memory with each thread: for memory, compare `ram_resident_mb` over 30 minutes of play with and without it.

## Licence
GPL-3.0, inherited from the base (`LICENSE`). `crates/victory-formats/src/bcpack-tables.bin` holds texture-format
constant tables, inherited from upstream. It is plain data, and the base documents it as its one asset-policy
exception.

## Goals
- Run on Linux under Proton, on NVIDIA RTX 30/40/50 (proprietary driver).
- A DualSense controller works.
- Correct shaders, with no missing draws.
- Frame rate: ≥ 30 fps minimum, 60 fps target, 120 fps stretch.
- Lowest RAM and VRAM use possible.

## Where to start
| File | What it is |
|---|---|
| `notes/STATUS.md` | **Start here:** decisions so far, verified facts, next tests, open questions |
| `notes/MERGE-PLAN.md` | The plan: base choice, phases 0-6, what to take from each fork, the skip list |
| `notes/UPSTREAM-SYNC.md` | How upstream VIctory-NVIDIA updates are merged without breaking the Linux build |
| `notes/PROFILING.md` | How bottlenecks get measured before anything is optimised |
| `notes/BRIEF.md` | The goals and the template every deep dive follows |
| `notes/<fork>.md` | One deep dive per fork studied: VIctory-NVIDIA, VIctory-RTX3090, VIctory-NVIDIA-RT, VIctory-RDNA4-linux, victory-nvidia-megafork, ai2n-VIctory-NVIDIA, ReVIctory, Vice-Tay |
| `notes/*-REVIEW.md` | Shorter reviews: ai2n, ReVIctory, the measurement package, the guard-handoff A/B work |
| `notes/LEADERBOARD-2026-11-28.md` | An extract of a public port tracker, with its caveats |

**Paths in the notes:**
- `/home/user/repos/<fork>` paths refer to local read-only clones of the forks studied.
- `file:line` references point into those forks at the commits named in each note.

## Rules for contributions
- One logical change per commit. New behaviour goes behind a `VICTORY_*` switch, off by default until a measured
  A/B on real hardware says otherwise.
- Every number in a report comes from a log or a bench, with the method stated. Rendered frames only; generated
  frames are reported separately.
- `docs/asset-policy.md` is the rule: no game binaries, assets, shaders, dumps or pieces of its code (for example
  RTX3090's `submit_merge.rs` stays out). Allowed: build hashes, per-build offsets, and short byte signatures that
  locate a function before our own bytes are written there. `cargo xtask policy` checks every commit.

## Credits
The work studied here belongs to its authors: Marvisak/VIctory and the forks named in each note. Their licences
apply to their code.

---

## Running on Linux (the collaborator's notes)

Written by the collaborator for their RTX3090-based tree: the `code-drop` pull request, commit `bf50ac1e`. The code on
`main` is now the VIctory-NVIDIA base, which has the same crates and the same `victory run … --console …
--execute` command, so the Linux recipe below is expected to apply here too. Confirm it in `confirmations/`.

An Xbox Series compatibility layer for Linux + NVIDIA. It runs Series-era titles
by executing the console's x86-64 code natively on the host CPU, providing the
console services (kernel, user, memory, storage, input, audio) in HLE, and
translating the console's D3D12 usage to Vulkan through vkd3d-proton.

Status: experimental. It is developed against one title on one machine
(6-core desktop CPU, 16 GB NVIDIA GPU over PCIe Gen 3 ×8, Pop!_OS, GE-Proton
10-34) and makes no promise about another.

## What is here

- `crates/victory-loader` — PE image loading, console instruction emulation,
  write-site and code patching.
- `crates/victory-hle` — the console's system modules: kernel, xmem, xuser,
  storage, xinput/gameinput, audio, video, DStorage and the rest.
- `crates/victory-gpu` — d3d12 → Vulkan translation, the write watch that tells
  the layer what the title wrote each frame, resource/descriptor/heap management,
  command-list translation, submission and readback, diagnostics.
- `crates/victory-game` — per-title descriptors (window, patches), the code that
  is not part of the generic layer.
- `apps/victory` — the `victory` binary: `run`, `play`, `shaders`, `inspect`,
  `translate`, `replay`, `warm`, `census` subcommands.

## Requirements

- Linux (tested on Pop!_OS 24.04, kernel 7.2) and an NVIDIA GPU with a recent
  driver; Vulkan 1.3, a Vulkan driver that supports `VK_KHR_load_store_op_none`
  and mesh shaders.
- A Proton build and its `wine` binary. **GE-Proton11-15 is recommended** (the owner's decision, 2026-11-29): stock, it
  ships the wineserver view tree (its `em-fixups/0078`), the Linux cost other forks measured largest. GE-Proton 10-34
  is what was tested before it. If 11-15 crashes in NVIDIA's shader compiler, as `proton-cachyos` did
  (`docs/linux-proton.md`), go back to 10-34 and say so in `confirmations/`.
- A vkd3d-proton build from upstream master, copied beside the launcher binary
  as `d3d12.dll` / `d3d12core.dll` (the runner's own build works for menus but
  aborts on ray-traced shadows), plus `dxgi.dll` from the Proton tree and
  Microsoft's `d3dcompiler_47.dll`.
- Rust 1.85+ and `cargo-xwin` to build for the Windows target.

## Build

```bash
cargo xwin build --locked --profile diag --target x86_64-pc-windows-msvc \
    -p victory --features diagnostics
```

The binary lands in `target/x86_64-pc-windows-msvc/diag/victory.exe`. Copy it
beside the D3D12 DLL set and run it through the Proton `wine`:

```bash
WINEPREFIX=<prefix> WINEDEBUG=-all \
WINEDLLOVERRIDES="d3d12,d3d12core,dxgi,d3d11,d3d10core=n,b;d3dcompiler_47=n;wineopenxr=d" \
VKD3D_CONFIG=ignore_shared_fence,descriptor_heap VKD3D_FEATURE_LEVEL=12_2 \
    <proton>/files/bin/wine ./victory.exe run Z:<path to the title>.exe --console series-s --execute
```

(`wineopenxr=d`: on GE-Proton11-15, where it loads, the device is not made; `scripts/linux/play.sh` sets
all of this, and `PRELOAD=1 scripts/linux/play.sh` builds every pipeline once per build, so runs stop compiling them.)

`--console series-s` asks the layer to present the Series S profile (device type
0x60); `series-x` presents Series X (0x64). The profile changes memory budgets
and the streaming the title chooses, not the graphics features.

`victory play` is the Windows-first launcher path (DLSS, frame generation and
HDR options); it is not what the Linux path above uses.

## How it works, in one paragraph

The title is a Windows PE image for the console's x86-64 CPU; the loader maps it
and runs its code natively, implementing the console's ABI at the boundary
(kernel calls, memory attributes, user and storage). GPU work is translated from
D3D12 to Vulkan by vkd3d-proton, but the title's memory is under the layer's
write watch, because the title writes into memory the GPU must read: the layer
write-protects guest pages, catches the faults, notes the written ranges, and
copies only those ranges to the GPU-side buffers before the frame is submitted.
Everything expensive in this layer (protection flips, write-watch askings,
readback copies) comes from that one mechanism, and it is what most of the
diagnostics in `victory-gpu/src/watch.rs` measure.

## Known limits

- Through Wine, a protection flip costs 113–200 µs (against 2–4 µs natively) and
  the write-watch askings cost tens of milliseconds per frame. A frame here is
  ~220 ms at ~4,500 draws, where the same title family runs at 46–65 ms on
  Windows on faster graphics hardware.
- The guards cannot simply be turned off: measured A/Bs (`VICTORY_VIEW_GUARD=0`,
  `VICTORY_PROTECT_HERE=0`) both collapse the frame to seconds, because the
  guards are the oracle that tells the readback which blocks were written.
- PCIe readback runs at ~1.0 ms/MB out and ~2.6–2.9 ms/MB back on a Gen 3 ×8
  link; per-copy overhead and fences dominate over bandwidth.
- Wine's file layer cannot open write-only procfs files such as
  `/proc/self/clear_refs`, and Wine/Proton return statuses for raw `syscall`
  instructions from a PE, so software write-tracking schemes that need either
  do not work from inside the process.
- The measurements behind the above, including negative results, are in the collaborator's `code-drop` tree
  (`docs/` at `bf50ac1e`). See also `notes/COMPAT-PACKAGE-REVIEW.md` and `notes/GUARD-HANDOFF-REVIEW.md`.
