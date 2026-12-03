# victory-linux-nvidia

A Linux fork of the VIctory compatibility layer for Xbox Series-era PC titles. It targets **Linux + Proton +
vkd3d-proton on NVIDIA RTX 30/40/50 cards** (proprietary driver).

> **Contributors and agents:** read [`Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md`](Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md)
> and the newest notes in [`Contributors/`](Contributors/) before you start. Push a session note there when you finish.

**This repository contains no game files, game code, assets or shader dumps.** Bring your own legally obtained copy.
The project is not affiliated with or endorsed by any game's developer or publisher, or by the authors of the forks it
draws on.

---

## Contents
- [Status](#status)
- [Requirements](#requirements)
- [Build](#build)
- [Run](#run)
- [Measure](#measure)
- [How it works](#how-it-works)
- [Known limits](#known-limits)
- [Repository layout](#repository-layout)
- [Contributing](#contributing)
- [Licence and credits](#licence-and-credits)

## Status
**Experimental.** It is developed against one title, on a small number of machines.

| | |
|---|---|
| Base | trustno1-coder/VIctory-NVIDIA, with its full history, merged with work from other forks (see `notes/MERGE-PLAN.md`) |
| This fork | `korvax/main`. It tracks [BoyfriendOfMandy/victory-linux-nvidia](https://github.com/BoyfriendOfMandy/victory-linux-nvidia) and adds measurements and notes from its own test machine |
| Test machine (this fork) | RTX 5060 Ti 16 GB, i5-10400 (6 cores), GE-Proton11-15, kernel 7.2 |
| Performance there | 13–15.5 fps in one standing scene, diagnostics build (single runs; same-condition runs vary by several fps) |
| Main bottleneck | CPU-side frame preparation (about 56–72 ms of a 64–87 ms frame), not the GPU |

Current findings and next steps are in the newest `Contributors/` note, `notes/STATUS.md` and `notes/korvax/`.

## Requirements
- **Linux** with a recent NVIDIA driver: Vulkan 1.3, mesh shaders and `VK_KHR_load_store_op_none`.
- **Kernel 6.7 or later** for the kernel write tracker (see [How it works](#how-it-works)), and
  `vm.max_map_count` of 262,144 or more. Without these, `play.sh` falls back to the slower guard-based tracking.
  ```bash
  sudo sysctl -w vm.max_map_count=1048576
  ```
- **Proton:** GE-Proton11-15 is recommended. GE-Proton 10-34 is the previous tested version. If 11-15 crashes in
  NVIDIA's shader compiler, fall back to 10-34 and report it (`docs/linux-proton.md`).
- **DLLs beside `victory.exe`:** vkd3d-proton built from upstream master (`d3d12.dll`, `d3d12core.dll`),
  `dxgi.dll` from the Proton tree, and Microsoft's `d3dcompiler_47.dll`.
- **To build:** Rust (see `rust-toolchain.toml`) and `cargo-xwin`.

## Build
On Linux, cross-compiled for the Windows target:
```bash
XWIN_ACCEPT_LICENSE=1 scripts/linux/build-xwin.sh --diag
```
The binary lands in `target/x86_64-pc-windows-msvc/diag/victory.exe`. The `--diag` build includes the counters used
in measurements. It is also slower than a release build, because it calls `GetThreadTimes` (a wineserver round trip)
on every submission. For the Windows build, see `docs/upstream/VIctory-NVIDIA-README.md`.

## Run
```bash
PROTON=~/.steam/root/compatibilitytools.d/GE-Proton11-15 \
GAME_EXE=/path/to/your/title.exe \
DLL_DIR=/path/to/dlls \
    scripts/linux/play.sh --series-s          # --dry-run prints what it would do
```
- `play.sh` sets the tuned defaults, the Wine, vkd3d-proton and NVIDIA settings, and runs without network access by
  default. A variable you set yourself always wins.
- Each run writes a log to `~/.local/share/victory-linux/logs`.
- `PRELOAD=1 scripts/linux/play.sh` builds every pipeline once per build. Later runs then don't stutter on shader
  compilation.
- `--series-s` / `--series-x` choose the console profile. It changes memory budgets and the title's streaming, not
  the graphics features.

## Measure
`FRAMES=1` writes two CSVs beside the log:
- each present's time;
- one line a second with the frame meter: frame-time spread, the submitting thread's split, write-watch asks, GPU
  clock, draws, RAM and VRAM.

It also counts and times the memory calls that Wine makes expensive (protection changes, queries, write-watch, views,
faults) and the event and semaphore calls.
```bash
scripts/bench/frames.py summary  <log>.frametime.csv      # median, p95/p99, 1% lows
scripts/bench/frames.py compare  --a <A runs> --b <B runs>  # A/B with the runs' spread
scripts/bench/frames.py windows  <log>.framelog.csv       # per-column means and peaks
```
`scripts/linux/playtest.sh` runs a baseline and then one switch at a time against it (`--list` shows the runs).

**Measurement rules** (see `notes/korvax/AGENT-ROADMAP.md`):
- One run proves nothing on its own. Same-condition runs have varied by several fps.
- Prefer per-frame cost lines (for example protect calls, faults, submit time) over fps when judging a change.
- Look at the frame-pacing thread, not at totals summed across all threads.
- Read existing logs before launching new runs.

## How it works
The title is a Windows PE image built for the console's x86-64 CPU. The loader maps it and runs its code natively.
The console's system services are implemented in HLE: kernel, memory, user, storage, input, audio and DirectStorage.
Its D3D12 calls are translated to Vulkan through vkd3d-proton.

The title writes directly into memory the GPU reads, so the layer has to know what changed each frame and copy only
that:
- **Guards (the fallback):** guest memory is made read-only, write faults are caught, and the written blocks are
  noted and copied before submission. Under Wine every protection change and fault is expensive.
- **Kernel write tracker (default on Linux when available):** the title's views are mapped by the layer itself
  (`VICTORY_WINE_MAP`), and the host kernel records writes to them through userfaultfd write-protect and
  `PAGEMAP_SCAN` (`VICTORY_WRITE_TRACK=scan`). This skips the protect/fault round trip and works at 4 KiB rather
  than 64 KiB granularity. Ranges it cannot answer for still go to the guards.

Most of the CPU cost in this layer comes from this mechanism. It is what most of the diagnostics in
`crates/victory-gpu/src/watch.rs` measure.

## Known limits
- **CPU-bound under Wine.** Protection changes cost 113–200 µs under Wine, against 2–4 µs natively. The guards' work,
  thread wake-ups and frame preparation leave the GPU idle for a large part of each frame.
- **The guards cannot just be turned off.** `VICTORY_VIEW_GUARD=0` and `VICTORY_PROTECT_HERE=0` both push frames to
  seconds, because the guards are what tell the copies which blocks were written.
- **Some ranges still fall back to the guards** even with the kernel tracker on. The reasons are under
  investigation (see the newest `Contributors/` note).
- **PCIe readback** runs at about 1.0 ms/MB out and 2.6–2.9 ms/MB back on a Gen 3 ×8 link. Per-copy overhead and
  fences matter more than bandwidth.
- **Tested on few machines.** Expect differences on other GPUs, CPUs and distributions, and please report them.

## Repository layout
| Path | Contents |
|---|---|
| `apps/victory` | The `victory` binary: `run`, `play`, `preload`, `shaders`, `inspect`, `translate`, `replay`, `warm`, `census` |
| `crates/victory-loader` | PE loading, console instruction emulation, code patching |
| `crates/victory-hle` | Console system modules (kernel, xmem, storage, input, audio, video, DirectStorage) and the Linux mapping/write-tracking glue (`wine_map.rs`) |
| `crates/victory-gpu` | D3D12 → Vulkan translation, write watch and guards, resources, descriptors, submission, diagnostics |
| `crates/victory-game` | Per-title descriptors and patches |
| `scripts/linux` | `build-xwin.sh`, `play.sh`, `playtest.sh`, `wine-tests.sh` |
| `scripts/bench` | `frames.py`: frame-time and frame-log analysis |
| `docs/` | Upstream documentation, asset policy, Linux/Proton notes |
| `notes/` | Research notes, plans, reviews and playtest reports. Start with `notes/STATUS.md` |
| `notes/korvax/` | This fork's measurement contract, handoffs and A/B results |
| `Contributors/` | Per-session notes from every contributor and agent (mandatory, see above) |
| `confirmations/` | Agreements between the people and agents working on the project |

**Key notes:** `notes/STATUS.md` (decisions and open questions), `notes/MERGE-PLAN.md` (the plan),
`notes/WRITE-TRACKING-PLAN.md` (the kernel tracker), `notes/CPU-WINE-REVIEW.md` (Wine CPU costs and proposals),
`notes/UPSTREAM-SYNC.md` (merging upstream), `notes/PROFILING.md` (how to measure).

## Contributing
- **Session notes are mandatory.** Follow [`Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md`](Contributors/CRITICAL-INFORMATION-CONTRIBUTORS.md).
- **One logical change per commit.** New behaviour goes behind a `VICTORY_*` switch, off by default until a
  measurement on real hardware supports it.
- **Every reported number comes from a log or a benchmark, and the note says how it was measured.** Count rendered
  frames only, and report generated frames separately.
- **Asset policy** (`docs/asset-policy.md`): no game binaries, assets, shaders, dumps or decompiled code. Build hashes
  and short byte signatures used to place our own patches are allowed. CI also rejects title names.

## Licence and credits
GPL-3.0, inherited from the base (`LICENSE`). `crates/victory-formats/src/bcpack-tables.bin` is plain data
(texture-format constant tables) inherited from upstream, and is the base's one documented asset-policy exception.

This project builds on Marvisak/VIctory, trustno1-coder/VIctory-NVIDIA, BoyfriendOfMandy's merge work and the forks
named in `notes/`. Their authors' licences apply to their code.
