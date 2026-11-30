#!/usr/bin/env bash
# Runs the memory tests that only mean something under Wine, under a Proton
# build, three times: as on Windows; with VICTORY_WINE_MAP=1 (the title's pages
# shown with the host's mmap; notes/WINE-MAP-PORT-PLAN.md); and with
# VICTORY_WRITE_TRACK=scan as well (the host's kernel notes the writes to those
# pages; notes/WRITE-TRACKING-PLAN.md). It first prints what that plan's open
# questions ask of this box. Paste all of the output.
#
# Usage:
#   PROTON=~/.steam/root/compatibilitytools.d/GE-Proton11-15 \
#   scripts/linux/wine-tests.sh [folder with victory_hle-*.exe and victory_gpu-*.exe]
#
# The folder defaults to the CI artifact layout (wine-tests/), else this
# checkout's cross-built test binaries:
#   XWIN_ACCEPT_LICENSE=1 cargo xwin test --no-run -p victory-hle -p victory-gpu \
#     --target x86_64-pc-windows-msvc
# A prefix of its own is made under $VL_HOME (default ~/.local/share/victory-linux),
# with vkd3d's DLLs copied in from the Proton tree, as Proton's own prefixes have them.
# The test programs run with no network (unshare -rn: loopback only), as play.sh
# runs the title; NET=1 runs them with it.
# Nothing here is title-specific, and no game file is used.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
: "${PROTON:?set PROTON to a Proton or GE-Proton folder}"
WINE="$PROTON/files/bin/wine"
[ -x "$WINE" ] || { echo "ERROR: no $WINE: is PROTON a Proton folder?" >&2; exit 1; }

DIR="${1:-}"
if [ -z "$DIR" ]; then
    if [ -d "$REPO_DIR/wine-tests" ]; then DIR="$REPO_DIR/wine-tests"; else DIR="$REPO_DIR/target/x86_64-pc-windows-msvc/debug/deps"; fi
fi
newest() { ls -t "$DIR"/"$1"-*.exe 2>/dev/null | head -1; }
HLE="$(newest victory_hle)"
GPU="$(newest victory_gpu)"
[ -n "$HLE" ] && [ -n "$GPU" ] || { echo "ERROR: no victory_hle-*.exe / victory_gpu-*.exe in $DIR" >&2; exit 1; }

VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"
export WINEPREFIX="$VL_HOME/prefix-tests"
export WINEDEBUG="${WINEDEBUG:--all}"
mkdir -p "$WINEPREFIX"

status=0
# The test programs come from CI's artifact or a build of this checkout: like the
# title in play.sh, they run with no network (loopback only), unless NET=1. Where
# user namespaces are off, unshare fails, the run fails, and NET=1 is the way.
offline() {
    if [ "${NET:-0}" = 1 ]; then
        "$@"
    else
        unshare -rn sh -c 'ip link set lo up 2>/dev/null; exec "$@"' sh "$@"
    fi
}
run() {
    local label="$1"; shift
    echo "=== $label"
    if offline "$@"; then echo "--- $label: passed"; else echo "--- $label: FAILED"; status=1; fi
}
# The prefix. Proton's launcher makes its prefixes from its default one
# (files/share/default_pfx), whose system32 has vkd3d's own DLLs; one made by its
# wine alone has none, and Wine's d3d12, dxgi and d3dcompiler_47 load them: on
# GE-Proton11-15 every test program then fails to start. So the prefix is made once
# (with no prompt for Mono or Gecko), and vkd3d's 64-bit DLLs are copied in from the
# Proton tree each time (the prefix is the same whichever Proton is named).
if [ ! -f "$WINEPREFIX/system.reg" ]; then
    echo "=== making the test prefix"
    WINEDLLOVERRIDES="mscoree,mshtml=" offline "$WINE" wineboot -i >/dev/null 2>&1 \
        || echo "(wineboot ended badly: the tests below say whether the prefix works)"
    if [ -x "$PROTON/files/bin/wineserver" ]; then "$PROTON/files/bin/wineserver" -w >/dev/null 2>&1 || true; fi
fi
VKD3D_DLLS="$PROTON/files/lib/vkd3d/x86_64-windows"
if [ -d "$VKD3D_DLLS" ] && [ -d "$WINEPREFIX/drive_c/windows/system32" ]; then
    copied=""
    for dll in "$VKD3D_DLLS"/libvkd3d*.dll; do
        [ -f "$dll" ] || continue
        cp -f "$dll" "$WINEPREFIX/drive_c/windows/system32/"
        copied="$copied $(basename "$dll")"
    done
    echo "=== the prefix: vkd3d's DLLs from the Proton tree in system32:${copied:- none there}"
fi

# What VICTORY_WRITE_TRACK=scan needs of the host, for the plan's open questions
# (notes/WRITE-TRACKING-PLAN.md, section 7). The tests of the third pass decide;
# these lines say why, if they fail.
host_facts() {
    echo "=== the host, for VICTORY_WRITE_TRACK=scan"
    local kernel
    kernel="$(uname -r)"
    if [ "$(printf '%s\n6.7\n' "$kernel" | sort -V | head -1)" = "6.7" ]; then
        echo "kernel $kernel: 6.7 or later, has PAGEMAP_SCAN (only 6.18 was tried)"
    else
        echo "kernel $kernel: OLDER than 6.7, no PAGEMAP_SCAN: the third pass's tracking test will fail, and the title would be guarded"
    fi
    echo "vm.unprivileged_userfaultfd = $(cat /proc/sys/vm/unprivileged_userfaultfd 2>/dev/null || echo '?') (0 is enough: only user-mode faults are asked for)"
    echo "shared-memory huge pages: $(cat /sys/kernel/mm/transparent_hugepage/shmem_enabled 2>/dev/null || echo '?') (other than [never]: writes may be told 2 MiB at a time)"
    echo "swap: $(awk 'NR > 1 { n++; kb += $3 } END { printf "%d area(s), %d MiB", n, kb / 1024 }' /proc/swaps 2>/dev/null || echo '?') (a written page the kernel drops under pressure must still be told: the tracker tries that when it starts)"
    echo "vm.max_map_count = $(cat /proc/sys/vm/max_map_count 2>/dev/null || echo '?') (VICTORY_WINE_MAP=1 makes a mapping a shown block, 50,000 and more in the world; tracking adds none)"
    if [ -e /run/pressure-vessel ] || [ -n "${PRESSURE_VESSEL_RUNTIME:-}" ]; then
        echo "container: the Steam runtime (it may filter userfaultfd; play.sh runs outside it)"
    else
        echo "container: none seen"
    fi
    echo "runner: $(basename "$PROTON") (GE-Proton 11 keeps sections in memfds, which can be tracked; 10 in files on disk, which cannot)"
}
host_facts

# VICTORY_WINE_MAP and VICTORY_WRITE_TRACK of each pass.
for switches in ":" "1:" "1:scan"; do
    map="${switches%%:*}"
    track="${switches##*:}"
    name="VICTORY_WINE_MAP=${map:-unset} VICTORY_WRITE_TRACK=${track:-unset}"
    set -- env VICTORY_WINE_MAP="$map" VICTORY_WRITE_TRACK="$track"
    run "xmem tests, $name" "$@" "$WINE" "$HLE" modules::xmem --test-threads=1
    # (Shown as they print: what showing a page costs with and without the
    # kernel's tracking, and the step the kernel refused if it did.)
    run "wine_map tests, $name" "$@" "$WINE" "$HLE" modules::wine_map --test-threads=1 --nocapture
    run "watch tests, $name" "$@" "$WINE" "$GPU" watch:: --test-threads=1
done
exit "$status"
