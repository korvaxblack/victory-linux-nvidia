# Linux and Proton (experimental)

Notes from first runs on one Linux PC on 2026-11-27. Windows remains what the
project is written for. These runs were short and do **not** show that the
title is stable or playable under Proton.

## Tested on

| | |
|---|---|
| System | CachyOS, kernel 7.3.6 |
| Card and driver | GeForce RTX 5080, NVIDIA 620.73.04 |
| Build | commit `29d8dbf`, cross-compiled on Linux with `cargo-xwin` |
| Launcher | `umu-launcher` |
| Settings | Series X profile, DLSS off, frame generation not made ready |

## Building on Linux

The pinned toolchain targets MSVC. With `clang`, `lld` and
[cargo-xwin](https://github.com/rust-cross/cargo-xwin) installed:

```sh
cargo install --locked cargo-xwin
cargo xwin build --release --locked -p victory --target x86_64-pc-windows-msvc
```

`cargo-xwin` downloads Microsoft's C runtime and Windows SDK, which come under
Microsoft's licence terms.

The program is then at
`target/x86_64-pc-windows-msvc/release/victory.exe`.

## Running

Use your own dump. Change the three paths to yours:

```sh
env GAMEID=umu-default \
    WINEPREFIX="$HOME/Games/victory-prefix" \
    PROTONPATH="$HOME/.local/share/Steam/steamapps/common/Proton - Experimental" \
    umu-run /path/to/victory.exe \
    play /path/to/dump/game.exe --dlss off --no-framegen-ready
```

Logs are in the prefix, under
`drive_c/users/steamuser/AppData/Local/victory/logs`.

## With `scripts/linux/play.sh` on GE-Proton11-15 (an RTX 5090 PC, 2026-11-29)

`scripts/linux/play.sh` is how the Linux path is run and measured now
(`scripts/linux/playtest.sh` runs one switch at a time through it). Found on a
PC with an RTX 5090, an RTX 4060 and an AMD integrated GPU (KDE Plasma 6.8 on
Wayland, NVIDIA 620.73.04, kernel 7.3.6):

- **GE-Proton's files are named for the architecture now:**
  `GE-Proton11-15-x86_64.tar.gz` and `GE-Proton11-15-x86_64.sha512sum` (the
  names without `-x86_64` are not found). The archive unpacks to
  `GE-Proton11-15-x86_64/`.
- **A card that cannot present to an X11 window.** For the 5090, `vulkaninfo`
  listed only the display and Wayland surfaces (the 4060 and the integrated GPU
  listed X11's too), whichever card ran the desktop. With `DISPLAY` set, the
  swap chain is refused ("Surface is not supported for presentation") and the
  window flickers white while the layer retries each second. With `DISPLAY`
  unset, Wine uses its Wayland driver, and the title runs:

  ```sh
  env -u DISPLAY scripts/linux/play.sh
  ```
- **Which card the layer takes:** the first with 2 GB or more that a monitor is
  on. RADV reports an integrated GPU's memory as about two thirds of the RAM
  plus its carve-out, so an integrated GPU with the monitor on it is taken over
  an NVIDIA card with none. The log names the card taken
  (`adapter=... own_memory_mb=...`). On that PC, moving the desktop to the 5090
  took SDDM's Wayland login screen (a file in `/etc/sddm.conf.d`) and
  `KWIN_DRM_DEVICES`: KDE's default X11 login screen lights only the boot GPU.
- **Quitting:** under the Wayland driver the window has no title bar. Alt+F4
  (or the compositor's close) ends the title cleanly ("window closed:
  suspending the title"), and the run's report is written.
- **Pads:** the layer reads a DualSense itself, and it connected in every run
  inside `play.sh`'s no-network sandbox (`unshare -rn`). A pad read through
  Wine's XInput was not seen inside the sandbox on another PC; `NET=1` runs
  with network, and with that pad.
- **`scripts/linux/wine-tests.sh`** copies vkd3d's DLLs from the Proton tree
  into its own prefix: without them, every test program failed to start on
  GE-Proton11-15.
- **`vm.max_map_count`:** `play.sh` turns on the host's mmap of title pages (`VICTORY_WINE_MAP`) and the switches
  that build on it only where the kernel allows 262,144 mappings or more. It makes 50,000 and more of them in the
  world. Some distributions keep 65,530, and the run then says so:

  ```sh
  sudo sysctl -w vm.max_map_count=1048576
  ```
- **An eGPU or a narrow slot:** this layer reads title memory across the PCIe link every frame, where PC games keep
  theirs on the card, so the link's width shows in fps. `nvidia-smi -q` shows the link (`Link Width`, current against
  max) and Resizable BAR (`BAR1 Memory Usage`, the card's whole memory when it is on). With Resizable BAR on,
  `play.sh` keeps the title memory draws read in the card's memory (`VICTORY_WINDOWS_BAR_MB=6144`): on an RTX 5090
  eGPU on 4 lanes at Gen 3 it gave 23 % more fps and 13 GB less RAM. The log says whether the driver offers it
  (`card memory the CPU maps supported=true`). Without Resizable BAR the playtest run `cardwindows` keeps more of
  it on the card by copies.
- **A measured run:** keep the title's window focused (an unfocused window ran
  at 0.4 fps on another PC). `playtest.sh` measures each run over its last
  60 s: get to the same spot in control, keep hands off for 70 s (10 to settle,
  60 measured), then quit at once.

## Render size and upscaler under `play.sh` (read from the code, 2026-12-04)

Nothing here has been played yet: this is what the code does, and the runs that
will measure it. Lines are as of the commit that added this section.

**What a `play.sh` run draws today.** `play.sh` starts `victory.exe run`
(`scripts/linux/play.sh:341`), not `victory play`. It reads the launcher's table
of switches (`SETTINGS`, `apps/victory/src/play.rs:60`, read at `play.sh:127`),
but the picture's size, the upscaler, frame generation and the frame cap are not
in that table: `victory play` makes them in `settings()` (`play.rs:356`) from
`--res` (default `1440`, `play.rs:180`) and `--dlss` (default `quality`,
`play.rs:183`) and from what the F1 menu saved:

| Choice | Switches `settings()` sets | Line |
|---|---|---|
| `--res 1440` (Series X) | `VICTORY_NATIVE_1440P=1`: output and scene 2560x1440 | `play.rs:392` |
| `--res 1080to1440` (Series X) | `VICTORY_RENDER_1080P=1`: output 2560x1440, scene 1920x1080 | `play.rs:393` |
| `--res 4k` | none: the title's own 3840x2160 output | `play.rs:394` |
| `--dlss <mode>` with NVIDIA's files | `VICTORY_DLSS=1`, `VICTORY_DLSS_MODE=<mode>`, `VICTORY_STREAMLINE_DIR=<folder>` | `play.rs:402` |
| `--dlss off`, or no files | none | `play.rs:398` |
| `--framegen N` (with DLSS on) | `VICTORY_FRAMEGEN=1`, `VICTORY_FRAMEGEN_X=N`, `VICTORY_TEXTURE_ROOM_PERCENT=80`, and with `--fg-type auto` `VICTORY_FSR_FRAMEGEN=1` | `play.rs:411`, `:426` |
| `--fps N` | `VICTORY_FRAME_INTERVAL_US` (`play.sh` sets 1000 itself) | `play.rs:438` |

None of these reach a `play.sh` run, so `victory.exe run` finds nothing asked
(`Asked::from_env`, `apps/victory/src/run.rs:183`): Streamline is not loaded, no
upscaler path is patched in, and the title's image is the stock one
(`run.rs:319`). On the Series X profile the title then presents 3840x2160 from
a scene it draws at 2560x1440 (two thirds each way) and scales up with its own
temporal pass, renderer 6 (`apps/victory/src/native_1440p.rs:1`, the stock
temporal scale checked at `native_1440p.rs:150`; the title picks its FidelityFX
path only on Series S, `docs/dlss.md`). So a Linux run renders **2560x1440,
upscaled to 3840x2160 by the title's own temporal pass, with no DLSS and no
frame generation**: not `victory play`'s default (a 2560x1440 output with DLSS
quality from 1706x960), and not native 4K. `playtest.sh`'s `native1440` shrinks
the output to 2560x1440 and leaves the scene at 2560x1440.

**The F1 menu's saved choices do nothing under `play.sh`.** The menu saves to
`victory-settings.txt` under `VICTORY_HOME` or `%LOCALAPPDATA%\victory` (in the
prefix) when `VICTORY_MENU_FILE` is not set
(`crates/victory-gpu/src/host/menu.rs:233`), and says "APPLIES WHEN VICTORY.EXE
STARTS THE GAME". Only `victory play` reads that file (`play.rs:991`), so the
picture size, DLSS mode, frame generation and frame rate picked there are not
applied by `play.sh`; items the menu changes live still change.

**The run says what it drew.** `victory.exe run` prints one line in every run,
which the report repeats (`scripts/bench/frames.py`, `picture_lines`):

```text
picture        output 3840x2160, scene 2560x1440, by the title's own temporal pass
picture        output 3840x2160, scene 2560x1440, by DLSS (quality)
```

The scene's size is read from the image as it is mapped, patched or stock
(`stock_picture` and `picture_line` in `run.rs`); for a build that is not the
known one it says the size is not known. The report adds what `play.sh` was
asked for and a `DLSS:` line: what `victory.exe` said at its start
(`upscaling      DLSS on | asked, not available`, `run.rs:202`), the sizes of the
last upscaling DLSS took (`DLSS: upscaling recorded in place of the title's
FidelityFX render=[..] output=[..] mode=..`) and, per frame, how many DLSS took,
failed at, or left to the title (`DLSS per frame: ...`). When DLSS was asked for
and is not on, the report copies the layer's `Streamline: ...` warnings.

**Choosing them: `PLAY_RES` and `PLAY_DLSS`.** `play.sh` takes the same choices
as variables and sets the same switches (section 1b of the script):
`PLAY_RES=1440|1080to1440|4k` and
`PLAY_DLSS=off|dlaa|quality|balanced|performance|ultraperformance`. Unset,
nothing changes: the defaults are as before. `scripts/linux/play-choices.txt`
lists every combination with its switches; a test of `play.rs`
(`the_linux_launchers_choices_are_this_launchers`) holds `settings()` to that
list and `scripts/bench/test_frames.py` holds `play.sh` to it. A `VICTORY_...`
switch set by hand still wins. Frame generation is not mapped: set
`VICTORY_FRAMEGEN=1 VICTORY_FRAMEGEN_X=2` by hand with `PLAY_DLSS` (it has not
been tried under Proton, and `settings()`'s restart after a first start with it
does not exist here).

`VICTORY_SCENE_NATIVE=1` (new, Series X, the 3840x2160 output, no DLSS) sets the
title's temporal scene scale to 1, so the scene is drawn at 3840x2160 and the
temporal pass only anti-aliases (`native_1440p::prepare_scene_native`). It is the
field the 1440p output and DLAA already set to 1; at this output it has not run
yet. With DLSS the same scene size is `PLAY_DLSS=dlaa`. The title's own
FidelityFX cannot stand in for DLSS at these sizes: its upscaler is made for
1280x720 or 1920x1080 in and 1920x1080 out only
(`crates/victory-hle/src/modules/fidelityfx.rs:257`).

**DLSS under Proton: what it needs.**

1. NVIDIA's files. `victory get-dlss` and `Get-NVIDIA-DLSS.cmd` run a PowerShell
   script (`play.rs:507`), which a Proton prefix does not have, and the layer's
   default folder is a Windows path (`crates/victory-gpu/src/streamline.rs:50`).
   `scripts/linux/get-dlss.sh` fetches the same release from NVIDIA's GitHub and
   keeps the same eight files only as the SHA-256s `scripts/get-nvidia-sdks.ps1`
   pins, in `$VL_HOME/nvidia-sdk/Streamline/bin/x64`, where `play.sh` looks
   (`VICTORY_STREAMLINE_DIR=<a Linux folder>` names another; it is handed to
   Wine as `Z:\...`). Without them `play.sh` leaves DLSS off and says so in the
   log and the report, as `victory play` does.
2. The interposer's signature. The layer loads `sl.interposer.dll` only if
   `WinVerifyTrust` accepts it (`streamline.rs`, `verify_signature`). Under Wine
   that depends on the root certificates Wine takes from the host (the file is
   signed through DigiCert's Trusted Root G4). Where the check fails, the file
   is now also taken if its SHA-256 is the pinned release's
   (`signed_or_pinned`), and the log says which way it was taken; any other
   file is refused as before.
3. NGX in the prefix. DLSS itself is NVIDIA's NGX, reached under Proton through
   `nvngx.dll` and `_nvngx.dll` in the prefix's `system32` (Proton copies them
   from the driver's `nvidia/wine` folder when it makes the prefix, which
   `play.sh` has it do with `PROTON_ENABLE_NVAPI=1`) and dxvk-nvapi's
   `nvapi64.dll` (`WINEDLLOVERRIDES` has `nvapi,nvapi64=n`, `DXVK_ENABLE_NVAPI=1`
   and `dxgi.hideNvidiaGpu = False` are set, `play.sh:200`-`209`). `play.sh`
   looks for the three when DLSS is asked for and notes a prefix without them
   (section 7 of the script); it copies nothing.

Whether the three together work on GE-Proton11-15 is not known until the first
run with `PLAY_DLSS`. Its log answers it: `Streamline: DLSS Super Resolution is
supported on this GPU` with the driver it detected, or `Streamline: ... is not
supported here: <why>` / `Streamline: <why>; DLSS and frame generation stay
off` (`streamline.rs:378`, `:631`, `:635`), then `Streamline loaded ...
dlss=true mode=quality`, then the `upscaling` and `picture` lines, then one
`DLSS: upscaling recorded ...` with the real sizes. If DLSS is not available
the run goes on with the title's own picture (the stock image), so the run is
not lost, and its `picture` line says so.

**The playtest rows** (`scripts/linux/playtest.sh`, none in the default list):

| Run | Switches | Scene at the 3840x2160 output |
|---|---|---|
| `base` | none | 2560x1440, the title's temporal pass |
| `4knative` | `PLAY_RES=4k PLAY_DLSS=off VICTORY_SCENE_NATIVE=1` | 3840x2160, the title's temporal pass (2.25 times the pixels) |
| `4kdlssq` | `PLAY_RES=4k PLAY_DLSS=quality` | 2560x1440, DLSS (the upscaler alone changes) |
| `4kdlssb` | `PLAY_RES=4k PLAY_DLSS=balanced` | 2227x1252, DLSS (0.76 of the pixels) |
| `4kdlssp` | `PLAY_RES=4k PLAY_DLSS=performance` | 1920x1080, DLSS (0.56 of the pixels) |

```sh
scripts/linux/get-dlss.sh        # once: NVIDIA's files, about 70 MB kept
env -u DISPLAY scripts/linux/playtest.sh 4kdlssq 4kdlssb 4kdlssp 4knative base2
```

Each run's report has the `picture` and `DLSS` lines beside its frame times; a
default changes only after a run beats both the base before it and the base2
after it with the picture fine. A run on the FidelityFX path (the DLSS runs)
draws through passes the default does not use, so its first start may make
pipelines of its own: a second start of the same run is the one to judge.

## Shader compiler crash with proton-cachyos

| Proton | vkd3d-proton | What happened |
|---|---|---|
| `proton-cachyos` 11.0-20261015 (slr) | 3.1.0 | crashed after about a minute or less, in both runs |
| Proton Experimental 11.0-20261123b | 3.2.0 | built both shaders below and went on |

With `proton-cachyos`, the Proton log (`PROTON_LOG=1`) showed an illegal
instruction inside NVIDIA's shader compiler (`libnvidia-gpucomp`):

```text
err:vulkan:vkCreateComputePipelines Exception 0xc000001d in Unix call.
```

In each run, one translated compute shader had no `host pipeline` line after it
in the layer's log, so it is the likely trigger (the driver does not name it):

1. first run: `4e296b1885c37b29`;
2. second run, with that one added to `VICTORY_LEAVE_OUT`: `8bb272e763f76148`.

Switching to Proton Experimental avoided this without leaving either shader
out. The two setups differ in more than the vkd3d-proton version, so which
difference matters is not known.

The Experimental run lasted a little over two minutes, with about 670 host
pipelines logged. The Proton log had no such error when checked about 90
seconds in. The run ended with `title suspended; ending the title`.

If you have to stay on the other Proton, a shader can be skipped, at the cost
of whatever it draws or computes. Keep the two the launcher already leaves out:

```sh
--set VICTORY_LEAVE_OUT=02384a60fda6f2d0,731a39171b568298,<hash>
```

This got past the first shader only to stop at the second.

## Also seen

- `no host pipeline library: pipelines are not kept` appears in the layer's
  log, with Proton Experimental too.
- `--preload` was started once. The Proton log showed `vkd3d-proton` failing to
  open its cache's write file (`Failed to open stream archive write file
  exclusively`), probably because several processes compile at once. How much
  of a preload is kept under Proton has not been measured.
- A full `PROTON_LOG=1` log reached about 290 MB in one short run.
  `PROTON_LOG='-seh,-unwind'` kept it far smaller.

## Not tested

DLSS, frame generation (DLSS or FSR 3), HDR, other cards and drivers, and long
play sessions. `Get-NVIDIA-DLSS.cmd` and the built-in download need Windows
PowerShell, which was not set up in these runs; `scripts/linux/get-dlss.sh`
fetches the same files without it ("Render size and upscaler" above, which also
says what a first DLSS run's log will show).
