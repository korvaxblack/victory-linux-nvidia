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
PowerShell, which was not set up in these runs.
