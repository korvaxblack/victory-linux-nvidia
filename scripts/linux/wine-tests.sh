#!/usr/bin/env bash
# Runs the memory tests that only mean something under Wine, under a Proton
# build, twice: as on Windows, and with VICTORY_WINE_MAP=1 (the title's pages
# shown with the host's mmap; notes/WINE-MAP-PORT-PLAN.md).
#
# Usage:
#   PROTON=~/.steam/root/compatibilitytools.d/GE-Proton11-14 \
#   scripts/linux/wine-tests.sh [folder with victory_hle-*.exe and victory_gpu-*.exe]
#
# The folder defaults to the CI artifact layout (wine-tests/), else this
# checkout's cross-built test binaries:
#   XWIN_ACCEPT_LICENSE=1 cargo xwin test --no-run -p victory-hle -p victory-gpu \
#     --target x86_64-pc-windows-msvc
# A prefix of its own is made under $VL_HOME (default ~/.local/share/victory-linux).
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
run() {
    local label="$1"; shift
    echo "=== $label"
    if "$@"; then echo "--- $label: passed"; else echo "--- $label: FAILED"; status=1; fi
}
for map in "" 1; do
    name="VICTORY_WINE_MAP=${map:-unset}"
    run "xmem and wine_map tests, $name" env VICTORY_WINE_MAP="$map" "$WINE" "$HLE" modules::xmem modules::wine_map --test-threads=1
    run "watch tests, $name" env VICTORY_WINE_MAP="$map" "$WINE" "$GPU" watch:: --test-threads=1
done
exit "$status"
