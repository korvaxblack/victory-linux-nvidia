#!/usr/bin/env bash
# Runs victory.exe under a Proton build on Linux, the way `victory play` runs it
# on Windows: the same tuned defaults, plus the Wine/vkd3d-proton/NVIDIA
# settings the Linux path needs.
#
# Usage:
#   PROTON=~/.steam/root/compatibilitytools.d/GE-Proton11-15 \
#   GAME_EXE=/path/to/the/title.exe \
#   scripts/linux/play.sh [--series-s|--series-x] [--dry-run] [-- <args for the title>]
#
# Environment (all optional except PROTON and GAME_EXE):
#   PROTON        Proton or GE-Proton folder (holds `proton` and files/bin/wine)
#   GAME_EXE      the title's executable (your own copy; never inside this repo)
#   VICTORY_EXE   victory.exe to run (default: the diag build, then release)
#   DLL_DIR       folder with vkd3d-proton's d3d12.dll + d3d12core.dll (upstream
#                 master), dxgi.dll from the Proton tree and d3dcompiler_47.dll;
#                 copied beside victory.exe when set
#   VL_HOME       where prefixes and logs go (default ~/.local/share/victory-linux)
#   PREFIX        Wine prefix (default $VL_HOME/prefix-<Proton version>)
#   PLAY_STAMP    the run's name in its files' names (default: date and time;
#                 scripts/linux/playtest.sh names its runs)
#   NET=1         allow network access (default: none, loopback only, via
#                 `unshare -rn`; the title's crash reporter sends data out)
#   After the run, the log's report is written beside it (play-<stamp>.report.txt,
#   scripts/bench/frames.py report): what to send back, without paths. It is
#   written for a run that ends badly too, and the script exits with the run's
#   status. The log's head names the victory.exe that ran by its SHA-256.
#   FRAMES=1      benchmark logs beside the run's log: VICTORY_FRAMETIME (a line
#                 a present) and VICTORY_FRAMELOG (a line a second, with Wine's
#                 memory calls, the calls on events and semaphores, the heap's
#                 calls and the lock waits counted: VICTORY_WINE_COUNT=1), read by
#                 scripts/bench/frames.py; a Unix path set in either variable
#                 is handed to Wine as Z:\...; and RUN.threads.csv, each thread's
#                 processor time every 5 s (VL_THREADS_EVERY), read from /proc
#   Any VICTORY_*, VKD3D_*, DXVK_*, WINE* variable already set wins over the
#   defaults below.
#   PRELOAD=1     instead of a run, `victory preload` over the title's folder: every
#                 shader translated, every pipeline seen before built (the driver's
#                 cache holds them), the loading-time ones kept in the library. Once
#                 per build: about 80 minutes on 8 cores (an RTX 5060 Ti PC). After it
#                 a run makes no pipelines of its own.
#   __GL_SHADER_DISK_CACHE_SIZE, __GL_SHADER_DISK_CACHE_SKIP_CLEANUP: the NVIDIA
#                 driver's disk cache, where pipelines with static samplers are kept
#                 (the library leaves them out); 10 GB and no trimming by default.
#   WINEFSYNC, WINEESYNC, WINENTSYNC: Wine's fast waits, on by default as Proton's
#                 own launcher sets them (0 turns each off). Each run starts its own
#                 wineserver, so they can change between runs.
#   VICTORY_WINE_MAP, VICTORY_GPU_ONLY, VICTORY_WRITE_TRACK: on by default on Linux
#                 (section 4 below) where the kernel allows enough mappings
#                 (vm.max_map_count 262,144 or more); 0 (WRITE_TRACK: off) turns each off.
#   VICTORY_WINDOWS_BAR_MB: 6144 by default on Linux (section 4): the title memory draws
#                 read kept in card memory the processor writes through a resizable
#                 BAR; 0 keeps it in the PC's memory, as before.
#   VICTORY_ALIAS_TARGETS: unset, the layer decides by the card it chose (section 4):
#                 on a card with more than 20 GB of its own, short-lived render targets
#                 and UAV textures each in memory of their own; on a smaller card, on
#                 pages they share. 0 or 1 chooses either way.
#   PLAY_RES, PLAY_DLSS: the picture's size and the upscaler, as `victory play` takes
#                 them with --res and --dlss, turned into the same switches (section 1b
#                 below). PLAY_RES: 1440 (output and scene 2560x1440), 1080to1440 (a
#                 1920x1080 scene scaled to 1440p by the title) or 4k (the title's own
#                 3840x2160 output). PLAY_DLSS: off, or dlaa, quality, balanced,
#                 performance, ultraperformance: DLSS in place of the title's upscaling,
#                 the scene at that mode's share of the output; needs NVIDIA's files
#                 (scripts/linux/get-dlss.sh fetches them; VICTORY_STREAMLINE_DIR names
#                 another folder with them). Unset, as before: the title's own 4K output
#                 from a 2560x1440 scene through its own temporal pass, no DLSS (not
#                 `victory play`'s defaults of 1440 and quality). The run's log and
#                 report say what was drawn (the "picture" line).
#
# Nothing here is title-specific: no paths, names or bytes of a game.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
CONSOLE=series-x
DRY=0
TITLE_ARGS=()
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --series-s) CONSOLE=series-s ;;
        --series-x) CONSOLE=series-x ;;
        --dry-run) DRY=1 ;;
        --) shift; TITLE_ARGS=("$@"); break ;;
        *) echo "ERROR: unknown argument '$1' (see --help)" >&2; exit 2 ;;
    esac
    shift
done

fail() { echo "ERROR: $*" >&2; exit 1; }

: "${PROTON:?set PROTON to a Proton or GE-Proton folder}"
: "${GAME_EXE:?set GAME_EXE to the title executable}"
WINE="$PROTON/files/bin/wine"
if [ "$DRY" -eq 0 ]; then
    [ -x "$WINE" ] || fail "no $WINE: is PROTON a Proton folder?"
    [ -f "$GAME_EXE" ] || fail "GAME_EXE '$GAME_EXE' is not a file"
    case "$(realpath "$GAME_EXE")/" in
        "$REPO_DIR"/*) fail "GAME_EXE is inside the repository; keep game files outside it (docs/asset-policy.md)" ;;
    esac
fi

if [ -z "${VICTORY_EXE:-}" ]; then
    for build in diag release; do
        candidate="$REPO_DIR/target/x86_64-pc-windows-msvc/$build/victory.exe"
        if [ -f "$candidate" ]; then VICTORY_EXE="$candidate"; break; fi
    done
fi
[ -n "${VICTORY_EXE:-}" ] || VICTORY_EXE="$REPO_DIR/target/x86_64-pc-windows-msvc/diag/victory.exe"
[ "$DRY" -eq 1 ] || [ -f "$VICTORY_EXE" ] || fail "no victory.exe: build it with scripts/linux/build-xwin.sh --diag"

VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"
PROTON_VERSION="$(awk '{print $2}' "$PROTON/version" 2>/dev/null || echo unknown)"
PREFIX="${PREFIX:-$VL_HOME/prefix-$PROTON_VERSION}"
LOG_DIR="$VL_HOME/logs"
STAMP="${PLAY_STAMP:-$(date +%Y%m%d-%H%M%S)}"

# A Unix path as Wine names it (Z: is / in a Proton prefix).
winpath() { printf 'Z:%s' "$(realpath -m "$1" | sed 's|/|\\|g')"; }

# Sets a variable only when the caller has not set it.
default() { if [ -z "${!1+x}" ]; then export "$1=$2"; fi; }

# 1. The defaults `victory play` applies on Windows (apps/victory/src/play.rs,
#    SETTINGS), read from the source so they never drift from it.
SETTINGS="$(sed -n '/^const SETTINGS/,/^];/p' "$REPO_DIR/apps/victory/src/play.rs" \
    | grep -o '("VICTORY_[A-Z0-9_]*", "[^"]*")' \
    | sed -E 's/\("([^"]+)", "([^"]*)"\)/\1 \2/')"
[ -n "$SETTINGS" ] || fail "could not read SETTINGS from apps/victory/src/play.rs"
while read -r key value; do default "$key" "$value"; done <<< "$SETTINGS"

# 1b. The picture's size and the upscaler, which `victory play` turns into switches in
#     its settings() from --res and --dlss (and the F1 menu's saved choices): here from
#     PLAY_RES and PLAY_DLSS, into the same switches. scripts/linux/play-choices.txt
#     lists every combination with its switches; a test of play.rs holds settings() to
#     that list and a test of this script holds these lines to it
#     (scripts/bench/test_frames.py), so the two cannot drift apart. Unset, nothing is
#     set, as before: victory.exe is started with `run`, not `play`, so none of
#     settings() runs, the F1 menu's saved choices are read by nothing, and the title
#     draws its own picture (Series X: a 2560x1440 scene scaled to 3840x2160 by its own
#     temporal pass). Frame generation is not taken from here: VICTORY_FRAMEGEN=1 and
#     VICTORY_FRAMEGEN_X=<2..6> by hand, with PLAY_DLSS (docs/linux-proton.md).
#     The names each choice may have, from play.rs (RESOLUTIONS, DLSS_MODES).
choices() {
    sed -n "s/^const $1: \[&str; [0-9]*\] = \[\(.*\)\];\$/\1/p" "$REPO_DIR/apps/victory/src/play.rs" \
        | grep -o '"[^"]*"' | tr -d '"'
}
# Sets a switch a choice stands for, unless the caller has set it.
choice() { default "$1" "$2"; }
# Checks that a choice is one of its names.
one_of() {
    local names
    names="$(choices "$2")"
    [ -n "$names" ] || fail "could not read $2 from apps/victory/src/play.rs"
    grep -qxF -- "${!1}" <<< "$names" || fail "$1=${!1}: not one of $(echo $names)"
}
# What the run's log and report say of its setup (a default or a choice left off, and why).
NOTES=()
note() { NOTES+=("$1"); echo "note     $1" >&2; }
if [ -n "${PLAY_RES:-}" ]; then
    one_of PLAY_RES RESOLUTIONS
    # (The Series S profile has one picture size: as settings() does, nothing is set.)
    if [ "$CONSOLE" = series-x ]; then
        case "$PLAY_RES" in
            1440) choice VICTORY_NATIVE_1440P 1 ;;
            1080to1440) choice VICTORY_RENDER_1080P 1 ;;
        esac
    fi
fi
if [ -n "${PLAY_DLSS:-}" ]; then
    one_of PLAY_DLSS DLSS_MODES
    if [ "$PLAY_DLSS" != off ]; then
        # NVIDIA's files: the folder VICTORY_STREAMLINE_DIR names, else where
        # scripts/linux/get-dlss.sh puts them. (A Windows path is taken as it is.)
        STREAMLINE="${VICTORY_STREAMLINE_DIR:-$VL_HOME/nvidia-sdk/Streamline/bin/x64}"
        case "$STREAMLINE" in
            /*) [ -f "$STREAMLINE/sl.interposer.dll" ] || STREAMLINE="" ;;
        esac
        if [ -n "$STREAMLINE" ]; then
            choice VICTORY_DLSS 1
            choice VICTORY_DLSS_MODE "$PLAY_DLSS"
            export VICTORY_STREAMLINE_DIR="$STREAMLINE"
        else
            # As settings() without the files: no DLSS, the title's own upscaling.
            # (No paths in a note: the report takes them out.)
            note "PLAY_DLSS=$PLAY_DLSS but NVIDIA's files are not there (no sl.interposer.dll): DLSS stays off and the title's own upscaling runs; get-dlss.sh, beside play.sh, fetches them"
        fi
    fi
fi

# 2. Wine and vkd3d-proton: the recipe tested on an RTX 5060 Ti (README,
#    "Running on Linux"). Native D3D12/DXGI beside victory.exe, Microsoft's
#    d3dcompiler_47 for the layer's run-time HLSL (indirect.rs), dxvk-nvapi.
default WINEDEBUG "-all"
#    wineopenxr off: on Wine 11 (GE-Proton11-15) where it loads, vkd3d-proton adds
#    OpenXR's Vulkan extensions to the ones it requires, and Wine 11's winevulkan has
#    not all of them, so creating the device fails (-7). The title uses no VR.
#    (Confirmation 018: an RTX 5060 Ti PC.)
default WINEDLLOVERRIDES "d3d12,d3d12core,dxgi,d3d11,d3d10core=n,b;d3dcompiler_47=n;nvapi,nvapi64=n;wineopenxr=d"
default VKD3D_CONFIG "ignore_shared_fence,descriptor_heap"
default VKD3D_FEATURE_LEVEL "12_2"
default VKD3D_SHADER_CACHE_PATH "$VL_HOME/vkd3d-cache"

# 3. NVIDIA under Wine run directly (`proton run` exits 1 for victory.exe, so
#    PROTON_ENABLE_NVAPI does nothing here): DXVK's dxgi hides an NVIDIA card
#    as AMD unless told otherwise, which turns off DLSS and frame generation.
default DXVK_ENABLE_NVAPI "1"
default DXVK_CONFIG "dxgi.hideNvidiaGpu = False"
default __GL_SHADER_DISK_CACHE_SIZE "10000000000"
default __GL_SHADER_DISK_CACHE_SKIP_CLEANUP "1"

# 4. The Wine-side switches the playtests chose (notes/PLAYTEST-2026-11-30-5090.md;
#    the owner's rule: a switch that wins a run with the picture fine becomes the
#    default, and the owner's choice of 2026-12-01 for the other two):
#    - Wine's fast waits, as Proton's own launcher sets them for every game: a thread's
#      wake-up 7 us, not 38 (an RTX 5090 PC); +5 % on an RTX 5060 Ti PC, whose
#      processor is its limit.
#    - The title's pages shown with the host's mmap, and the render-target pool left
#      to the card (VICTORY_WINE_MAP=1 VICTORY_GPU_ONLY=1): +6.5 % fps, p95 -8 % on the
#      RTX 5090 PC, the picture as before.
#    - Writes to those pages noted by the host's kernel (VICTORY_WRITE_TRACK=scan):
#      Wine's protection changes and faults down by three quarters there, 0 stale
#      copies in the check; a kernel older than 6.7 is told and guarded as before.
#    - The title memory draws read (windows) kept in card memory the processor writes
#      through a resizable BAR (VICTORY_WINDOWS_BAR_MB=6144), with no copy of it in the
#      PC's memory: +23 % fps, p95 -17 %, the RAM at its peak 29.6 GB, not 42.8, and the
#      card's memory 25.1 GB, not 21.0, on the RTX 5090 PC, whose link to the card (4
#      lanes at Gen 3) is its limit; the picture as before. The layer asks the driver
#      first: without a resizable BAR, or where vkd3d-proton does not offer that memory,
#      the log says "card memory the CPU maps supported=false" and windows stay in the
#      PC's memory. Windows go there only while a fifth of the card's budget is free.
#    - Short-lived render targets and UAV textures each in memory of their own on a card
#      with more than 20 GB of its own (VICTORY_ALIAS_TARGETS unset: the layer decides by
#      the card it chose, alias_rt.rs; 0 or 1 to choose), not on 64 KiB pages they share
#      as on the console: the first run in any session without the coloured strips and
#      the glitter on the boat (session E; session G's alias1 brought them all back), fps
#      within the noise, about 3 GB more of the card's memory. Shared, a target made over
#      pages another used reads that one's bytes until it is written; on NVIDIA's
#      compressed targets that can be garbage. (Kemerd's fork made the sharing opt-in for
#      the same reason: no discard when the pages change hands.) On an RTX 5060 Ti of
#      16 GB the 3 GB put world entry over the texture budget: ~90 s frozen, against no
#      freeze with the pages shared (confirmations/025), hence the line at 20 GB.
#    - Session G, 2026-12-01 (build e69682c, RTX 5090 PC; notes/PLAYTEST-2026-11-30-5090.md):
#      - The lighting images the title reads as R9G9B9E5 straight from the R32 texture the
#        card wrote, through a castable view, with no copy (VICTORY_ALIAS_CAST=1): +16.1 %
#        fps, p95 -24.5 %, the sky and room light as before; 816.5 views a frame read in
#        place, 1 copied. The copies were 7 ms of the card's frame; with them gone the
#        processor is the limit. Where the device lacks relaxed format casting or enhanced
#        barriers, the copy stays (the report's "alias cast offered" line says which).
#      - Those copies that stay made texture to texture in one copy (VICTORY_ALIAS_DIRECT=1):
#        +15.5 % fps on its own.
#      - The two reflection programs in the paired form (VICTORY_PAIRED_FOR): +6.5 % fps,
#        p95 -5.1 %, no glowing eyes, no mosaic on faces, no glitter on glass. The list keys
#        the two programs it names alone: they are translated at their first use, no preload.
#      - mimalloc as the layer's heap (VICTORY_HEAP=mi): +4.9 % fps, over 50 ms -20 %; a
#        build without mimalloc says so and keeps the system's heap. It won within what
#        two bases differ by; session H's heapsys run checks it.
#      - No frame cap (VICTORY_FRAME_INTERVAL_US=1000), as `victory play`'s --fps 1000 sets on
#        Windows (play.rs settings(), which play.sh does not apply): the title's own 30 fps
#        cap held its screens at 30.0 fps and clipped the faster frames in play. The owner's
#        choice of 2026-12-01, for every test from session H on; cap30 puts the cap back.
#    - Session H, 2026-12-02 (build e83fff3, RTX 5090 PC; notes/PLAYTEST-2026-11-30-5090.md).
#      Seven identical bases spanned 25.6-29.6 fps (sd 5 %), so from session H a switch wins
#      only if it beats both the base before it and the base2 after it, the picture fine
#      (the owner's rule as amended 2026-12-02):
#      - Constant buffers of the same bytes filled once in a list (VICTORY_CONSTANTS_ONCE=1):
#        +4.8 % and +3.3 %, fewer colours loading late.
#      - Raw buffer-view twins that do not begin on 16 bytes kept with a bias the programs
#        add, not made null (VICTORY_TWIN_BIAS=1): null twins ~700 -> ~8 a frame, +5.0 % and
#        +3.3 %, p95 -14.9 %. A translator switch: the preload makes what it changes.
#      - Max, min, med3 and the legacy multiply as plain host operations on NVIDIA
#        (VICTORY_HOST_FLOAT=1): its second start +8.1 % and +6.4 %, p95 -13.7 %. A
#        translator switch too; its first start, translating at the call, hid a scene.
#      - Guarded textures hashed with AES rounds (VICTORY_DIGEST_AES=1): +6.7 % against the
#        base and -1.7 % against base2, taken for what it is: the same decisions with a
#        cheaper hash (digests are compared only within a run), 23.5 -> 70-139 GB/s.
#      (Every title buffer on the card, VICTORY_CARD_ALL=1, gave +1.1 %, within the noise,
#      and its lower RAM peak was too: RAM peaks of two identical bases differed by 8.4 GB
#      in session E. It is left off, so as not to spend card memory a 16 GB card lacks.)
#    - Session I, 2026-12-02 (build c01dd6d, RTX 5090 PC; notes/PLAYTEST-2026-11-30-5090.md):
#      - Indirect dispatches on NVIDIA as wide as the title asks, up to what the device says
#        (VICTORY_INDIRECT_WIDE_NV=1; 2,147,483,647 groups on the RTX 5090): at 65,535 the
#        title's tile list of 67,440 lost its last 1,905 tiles, the lowest of the picture,
#        where every run without it showed a smear over the boat. +8.0 % and +8.5 %, the
#        bottom of the picture clean.
#    VICTORY_WINE_MAP maps each block of title pages it shows, 50,000 and more in the
#    world: where the kernel's limit on a process's mappings is lower than 262,144
#    (some distributions keep 65,530), the three stay off and the run says how to
#    raise it. (MAX_MAP_COUNT_FILE: where the limit is read, for the tests.)
default WINEFSYNC "1"
default WINEESYNC "1"
default WINENTSYNC "1"
default VICTORY_WINDOWS_BAR_MB "6144"
default VICTORY_ALIAS_CAST "1"
default VICTORY_ALIAS_DIRECT "1"
default VICTORY_PAIRED_FOR "71883e40620a567a,34992f2b65a789a5"
default VICTORY_HEAP "mi"
default VICTORY_FRAME_INTERVAL_US "1000"
default VICTORY_CONSTANTS_ONCE "1"
default VICTORY_TWIN_BIAS "1"
default VICTORY_HOST_FLOAT "1"
default VICTORY_DIGEST_AES "1"
default VICTORY_INDIRECT_WIDE_NV "1"
# The diag build's walk of the whole address space for the memory line, every sixth
# such line, takes Wine's memory lock that guards, faults and write-watch asks wait
# for: left out of play as playtest.sh leaves it out of every measured run (and as
# mandy's NVIDIA launcher does); VICTORY_MEMORY_MAP=1 puts it back.
default VICTORY_MEMORY_MAP "0"
MAX_MAPS="$(cat "${MAX_MAP_COUNT_FILE:-/proc/sys/vm/max_map_count}" 2>/dev/null || true)"
case "$MAX_MAPS" in ''|*[!0-9]*) MAX_MAPS=0 ;; esac
if [ "$MAX_MAPS" -ge 262144 ]; then
    default VICTORY_WINE_MAP "1"
    default VICTORY_GPU_ONLY "1"
    default VICTORY_WRITE_TRACK "scan"
elif [ -z "${VICTORY_WINE_MAP+x}" ]; then
    note "vm.max_map_count is $MAX_MAPS: VICTORY_WINE_MAP, VICTORY_GPU_ONLY and VICTORY_WRITE_TRACK stay off (they need 262144 or more); sudo sysctl -w vm.max_map_count=1048576 turns them on"
fi

# 5. Benchmark logs (FRAMES=1), and Wine's names for the paths of both.
if [ "${FRAMES:-0}" = 1 ]; then
    default VICTORY_FRAMETIME "$LOG_DIR/play-$STAMP.frametime.csv"
    default VICTORY_FRAMELOG "$LOG_DIR/play-$STAMP.framelog.csv"
    default VICTORY_WINE_COUNT "1"
fi
# (So are the launcher's own folders when given as Linux paths: VICTORY_DATA_DIR holds the saves, so a test save
# can be kept apart from your own with VICTORY_DATA_DIR=/some/folder; VICTORY_CACHE_DIR the caches. And the
# frame recorder's folder, VICTORY_RECORD: docs/replay.md. And the folder of NVIDIA's files, VICTORY_STREAMLINE_DIR,
# with the one for Streamline's own log, VICTORY_STREAMLINE_LOG.)
for var in VICTORY_FRAMETIME VICTORY_FRAMELOG VICTORY_RE VICTORY_RE_READ VICTORY_RE_TABLE \
           VICTORY_DATA_DIR VICTORY_CACHE_DIR VICTORY_RECORD VICTORY_STREAMLINE_DIR VICTORY_STREAMLINE_LOG; do
    case "${!var:-}" in /*) export "$var=$(winpath "${!var}")" ;; esac
done

export WINEPREFIX="$PREFIX/pfx"
# No core file when the title's process crashes: it holds 20 GB and more, and writing
# that out froze a PC for minutes (SlaktarnVI's Linux launcher, run-7900.sh:22; fork
# review 2026-12-02). The crash itself is still logged.
ulimit -c 0 2>/dev/null || true
GAME_WIN="$(winpath "$GAME_EXE")"
CMD=("$WINE" "$VICTORY_EXE" run "$GAME_WIN" --console "$CONSOLE" --execute)
# PRELOAD=1: `victory preload` over the title folder (translate, warm the driver cache, fill the library) instead of a run.
[ "${PRELOAD:-0}" = 1 ] && CMD=("$WINE" "$VICTORY_EXE" preload "$(winpath "$(dirname "$GAME_EXE")")")
if [ ${#TITLE_ARGS[@]} -gt 0 ]; then CMD+=(-- "${TITLE_ARGS[@]}"); fi
NETWORK="none (unshare -rn; NET=1 allows it)"
[ "${NET:-0}" = 1 ] && NETWORK="allowed (NET=1)"

if [ "$DRY" -eq 1 ]; then
    echo "proton   $PROTON ($PROTON_VERSION)"
    echo "prefix   $WINEPREFIX"
    echo "network  $NETWORK"
    echo "command  ${CMD[*]}"
    env | grep -E '^(VICTORY_|VKD3D_|DXVK_|WINE|PLAY_RES=|PLAY_DLSS=)' | sort
    exit 0
fi

# The prefix: Proton builds it (vkd3d-proton, DXVK, and dxvk-nvapi with
# PROTON_ENABLE_NVAPI) once, then the title runs on Proton's wine.
if [ ! -d "$PREFIX/pfx" ]; then
    echo "making the Proton prefix in $PREFIX"
    mkdir -p "$PREFIX"
    STEAM_COMPAT_DATA_PATH="$PREFIX" STEAM_COMPAT_CLIENT_INSTALL_PATH="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.local/share/Steam}" \
        PROTON_ENABLE_NVAPI=1 unshare -rn "$PROTON/proton" run cmd /c exit || true
fi

if [ -n "${DLL_DIR:-}" ]; then
    for dll in d3d12.dll d3d12core.dll dxgi.dll d3dcompiler_47.dll; do
        if [ -f "$DLL_DIR/$dll" ]; then cp -f "$DLL_DIR/$dll" "$(dirname "$VICTORY_EXE")/"; fi
    done
fi

# 6. A wineserver of its own. One still up for this prefix keeps the waits it
#    was started with (WINEFSYNC, WINEESYNC), and Wine ends a process that asks
#    for other ones ("Server is running with WINEFSYNC but this process is not,
#    ... restart wineserver"). The run before may have had others, and the
#    prefix's making above goes through Proton's launcher, which sets them.
WINESERVER="$PROTON/files/bin/wineserver"
if [ -x "$WINESERVER" ]; then
    "$WINESERVER" -k >/dev/null 2>&1 || true
    "$WINESERVER" -w >/dev/null 2>&1 || true
fi

# 7. DLSS under Proton (VICTORY_DLSS=1, from PLAY_DLSS or by hand; frame generation too):
#    NVIDIA's NGX is reached through nvngx.dll and _nvngx.dll in the prefix's system32,
#    which Proton copies there from the NVIDIA driver's nvidia/wine folder when it makes a
#    prefix, and through dxvk-nvapi's nvapi64.dll (there, or beside victory.exe). Only
#    looked for: a prefix without them gets a line in the log and the report, and the
#    layer's own lines then say what Streamline answered ("Streamline: ..." and
#    "upscaling ...", docs/linux-proton.md).
if [ "${VICTORY_DLSS:-}" = 1 ] || [ "${VICTORY_FRAMEGEN:-}" = 1 ]; then
    SYSTEM32="$WINEPREFIX/drive_c/windows/system32"
    MISSING=""
    for dll in nvngx.dll _nvngx.dll nvapi64.dll; do
        [ -f "$SYSTEM32/$dll" ] || { [ "$dll" = nvapi64.dll ] && [ -f "$(dirname "$VICTORY_EXE")/$dll" ]; } || MISSING="$MISSING $dll"
    done
    if [ -n "$MISSING" ]; then
        note "DLSS is asked for and the prefix's system32 has no$MISSING: Proton puts them there when it makes a prefix on a PC with the NVIDIA driver (the two nvngx files from the driver's own wine folder); without them, see the Streamline lines below"
    fi
fi

mkdir -p "$LOG_DIR" "$VKD3D_SHADER_CACHE_PATH"
LOG="$LOG_DIR/play-$STAMP.log"
echo "log      $LOG"
echo "network  $NETWORK"
# The bytes that run: the checkout above need not be what built them (a CI artifact).
exe_named() {
    local digest
    digest="$(sha256sum "$1" 2>/dev/null | cut -d' ' -f1)"
    [ -n "$digest" ] || { echo "unknown (no sha256sum)"; return; }
    echo "$digest ($(wc -c < "$1" | tr -d ' ') bytes)"
}
{
    echo "# $(date -Is) victory-linux play.sh, $(git -C "$REPO_DIR" log -1 --format='%h %s' 2>/dev/null || echo 'no git')"
    echo "# exe sha256 $(exe_named "$VICTORY_EXE")"
    for line in ${NOTES[@]+"${NOTES[@]}"}; do echo "# note: $line"; done
    echo "# proton $PROTON ($PROTON_VERSION), prefix $WINEPREFIX, console $CONSOLE"
    env | grep -E '^(VICTORY_|VKD3D_|DXVK_|WINE|__GL_|PLAY_RES=|PLAY_DLSS=)' | sort | sed 's/^/# /'
} > "$LOG"
cd "$(dirname "$VICTORY_EXE")"
# Processor time by thread, read from outside (FRAMES=1): every 5 s
# (VL_THREADS_EVERY), the ticks of each thread of the process that runs and of
# wineserver and the CPU each last ran on, as /proc has them, with each CPU's
# clock and the processor's temperature where the kernel gives them, into
# RUN.threads.csv; its head names the CPUs that share each L3 (on a processor of
# two dies, a die each). Nothing in the process pays for it (the diag build's own
# table asks Wine for a thread's times at every submission, the release build has
# none). The report's "processor by thread" lines come from it (frames.py). Only
# read: nothing is changed. (VL_SYS: where /sys is, for the tests.)
SYS_DIR="${VL_SYS:-/sys}"
# The title's process: the newest whose command line holds `<exe> run`, other than
# start.exe. Not by its name: Wine names a process after its first thread (`main`),
# and start.exe, which Wine runs the title through, holds the same command line and
# waits for it (session I, GE-Proton11-15: `pgrep -x victory.exe` found nothing).
title_pid() {
    local exe="${1,,}" dir comm stat best="" newest=-1
    local -a args f
    for dir in /proc/[0-9]*; do
        mapfile -d '' -t args < "$dir/cmdline" 2>/dev/null || continue
        stat=" ${args[*]} "
        [[ "${stat,,}" == *"$exe run "* ]] || continue
        { IFS= read -r comm < "$dir/comm"; } 2>/dev/null || continue
        [ "${comm,,}" != start.exe ] || continue
        { IFS= read -r stat < "$dir/stat"; } 2>/dev/null || continue
        read -r -a f <<< "${stat##*) }"
        # When it started, field 22: the 20th after the name.
        if [ "${f[19]:-0}" -gt "$newest" ]; then newest="${f[19]}"; best="${dir##*/}"; fi
    done
    [ -n "$best" ] && echo "$best"
}
sample_threads() {
    local out="$1" name="$2" every="$3" t kind pid title="" task stat comm freq cpu khz mdeg h n temp="" sensor=""
    local -a f
    for h in "$SYS_DIR"/class/hwmon/hwmon*; do
        { read -r n < "$h/name"; } 2>/dev/null || continue
        case "$n" in k10temp|zenpower|coretemp) temp="$h/temp1_input"; sensor="$n"; break ;; esac
    done
    while :; do
        t="$(date +%s.%N)"
        # Looked for at every sample, not kept: at the start the launcher holds the
        # command line before it is start.exe and before the title's process exists.
        title="$(title_pid "$name")" || title=""
        for kind in title wineserver; do
            if [ "$kind" = title ]; then
                pid="$title"
                [ -n "$pid" ] || continue
            else
                pid="$(pgrep -n -x wineserver 2>/dev/null)" || continue
            fi
            for task in /proc/"$pid"/task/*; do
                { IFS= read -r stat < "$task/stat"; } 2>/dev/null || continue
                comm="${stat#*(}"
                comm="${comm%)*}"
                read -r -a f <<< "${stat##*) }"
                # utime and stime, fields 14 and 15, and the CPU it last ran on, field 39:
                # the 12th, 13th and 37th after the name.
                [ "${#f[@]}" -gt 36 ] || continue
                echo "$t,$kind,${task##*/},${comm//,/ },$(( f[11] + f[12] )),${f[36]}"
            done
        done
        for freq in "$SYS_DIR"/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_cur_freq; do
            { read -r khz < "$freq"; } 2>/dev/null || continue
            cpu="${freq#"$SYS_DIR"/devices/system/cpu/cpu}"
            echo "$t,clock,${cpu%%/*},,$khz,"
        done
        if [ -n "$temp" ] && { read -r mdeg < "$temp"; } 2>/dev/null; then
            echo "$t,temp,$sensor,,$mdeg,"
        fi
        sleep "$every"
    done >> "$out"
}
SAMPLER=""
if [ "${FRAMES:-0}" = 1 ] && command -v pgrep >/dev/null 2>&1; then
    THREADS="${LOG%.log}.threads.csv"
    {
        echo "# hz $(getconf CLK_TCK 2>/dev/null || echo 100)"
        for l3 in "$SYS_DIR"/devices/system/cpu/cpu[0-9]*/cache/index3/shared_cpu_list; do
            { read -r group < "$l3"; } 2>/dev/null && echo "# l3 $group"
        done | sort -u
        echo "at_s,kind,tid,name,ticks,cpu"
    } > "$THREADS"
    sample_threads "$THREADS" "${VICTORY_EXE##*/}" "${VL_THREADS_EVERY:-5}" &
    SAMPLER=$!
fi
# The run's status, kept for the end: a run that fails or is killed ends the pipe
# with it, which set -e would turn into the script's end before the report.
status=0
if [ "${NET:-0}" = 1 ]; then
    "${CMD[@]}" 2>&1 | tee -a "$LOG" || status="${PIPESTATUS[0]}"
else
    unshare -rn sh -c 'ip link set lo up 2>/dev/null; exec "$@"' sh "${CMD[@]}" 2>&1 | tee -a "$LOG" || status="${PIPESTATUS[0]}"
fi
if [ -n "$SAMPLER" ]; then
    kill "$SAMPLER" 2>/dev/null || true
    wait "$SAMPLER" 2>/dev/null || true
fi
# What to send back: the run's report, without paths (scripts/bench/frames.py report).
if command -v python3 >/dev/null 2>&1; then
    REPORT="${LOG%.log}.report.txt"
    if python3 "$REPO_DIR/scripts/bench/frames.py" report "$LOG" > "$REPORT" 2>&1; then
        echo "report   $REPORT (paste it as it is)"
    fi
fi
exit "$status"
