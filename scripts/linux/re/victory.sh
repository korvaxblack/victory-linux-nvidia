#!/usr/bin/env bash
# Runs a subcommand of victory.exe that needs no title under the Proton build's Wine: `victory re ...` (the
# harness's reports, docs/reverse-engineering.md) and `victory replay ...` (a captured frame run again,
# docs/replay.md). victory.exe is a Windows program; this is how its command line is reached on Linux.
#
#   PROTON=~/.steam/root/compatibilitytools.d/GE-Proton11-15 \
#   scripts/linux/re/victory.sh [--dry-run] re report /path/to/re-*.vre -o /path/to/reports/first
#   scripts/linux/re/victory.sh replay /path/to/captures --prune-check
#
# Every argument that is an absolute Linux path is handed over as Wine's name for it (Z:\...), as play.sh does
# for its own. It runs in play.sh's prefix (made by play.sh's first run) with play.sh's Wine and driver
# settings, and with no network (unshare -rn; NET=1 allows it). --dry-run prints the command and runs nothing.
#
# Environment: PROTON (required), VICTORY_EXE, VL_HOME and PREFIX as play.sh has them.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../../.." && pwd)"
# shellcheck source=lib.sh
. "$SCRIPT_DIR/lib.sh"

DRY=0
case "${1:-}" in
    -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
    --dry-run) DRY=1; shift ;;
esac
case "${1:-}" in
    re|replay) ;;
    *) echo "ERROR: a subcommand that needs no title: re or replay (see --help)" >&2; exit 2 ;;
esac

: "${PROTON:?set PROTON to a Proton or GE-Proton folder}"
WINE="$PROTON/files/bin/wine"
if [ -z "${VICTORY_EXE:-}" ]; then
    # The diagnostics build first: `replay` is in no other.
    for build in diag release; do
        candidate="$REPO_DIR/target/x86_64-pc-windows-msvc/$build/victory.exe"
        if [ -f "$candidate" ]; then VICTORY_EXE="$candidate"; break; fi
    done
fi
[ -n "${VICTORY_EXE:-}" ] || VICTORY_EXE="$REPO_DIR/target/x86_64-pc-windows-msvc/diag/victory.exe"
PROTON_VERSION="$(awk '{print $2}' "$PROTON/version" 2>/dev/null || echo unknown)"
PREFIX="${PREFIX:-$VL_HOME/prefix-$PROTON_VERSION}"

# A Unix path as Wine names it (Z: is / in a Proton prefix).
winpath() { printf 'Z:%s' "$(realpath -m "$1" | sed 's|/|\\|g')"; }
ARGS=()
for arg in "$@"; do
    case "$arg" in /*) ARGS+=("$(winpath "$arg")") ;; *) ARGS+=("$arg") ;; esac
done
CMD=("$WINE" "$VICTORY_EXE" "${ARGS[@]}")

# Wine and vkd3d-proton as play.sh sets them (its section 2): a replay makes a D3D12 device.
default() { if [ -z "${!1+x}" ]; then export "$1=$2"; fi; }
default WINEDEBUG "-all"
default WINEDLLOVERRIDES "d3d12,d3d12core,dxgi,d3d11,d3d10core=n,b;d3dcompiler_47=n;nvapi,nvapi64=n;wineopenxr=d"
default VKD3D_CONFIG "ignore_shared_fence,descriptor_heap"
default VKD3D_FEATURE_LEVEL "12_2"
default VKD3D_SHADER_CACHE_PATH "$VL_HOME/vkd3d-cache"
export WINEPREFIX="$PREFIX/pfx"

if [ "$DRY" -eq 1 ]; then
    echo "prefix   $WINEPREFIX"
    printf 'command '
    printf ' %s' "${CMD[@]}"
    printf '\n'
    exit 0
fi
[ -x "$WINE" ] || re_fail "no $WINE: is PROTON a Proton folder?"
[ -f "$VICTORY_EXE" ] || re_fail "no victory.exe: build it with scripts/linux/build-xwin.sh --diag"
[ -d "$WINEPREFIX" ] || re_fail "no prefix at $WINEPREFIX: scripts/linux/play.sh makes it on its first run"
if [ "${NET:-0}" = 1 ]; then
    exec "${CMD[@]}"
fi
exec unshare -rn sh -c 'ip link set lo up 2>/dev/null; exec "$@"' sh "${CMD[@]}"
