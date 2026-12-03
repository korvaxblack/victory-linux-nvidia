#!/usr/bin/env bash
# Imports a build of the title into the knowledge base's Ghidra project and analyses it, headless: the base the
# fact passes (pass.sh) read. No output but the build's id.
#
#   GHIDRA_HOME=<your Ghidra folder> scripts/linux/re/ghidra/import.sh <executable> [--timeout SECONDS]
#
# The build's id is the first 16 bytes of the executable's BLAKE3 (b3sum when installed, else facts.py), the
# same build hash the session records carry; its folder is $VL_RE/builds/<id> (make the knowledge base with
# kb-init.sh first). The project is $VL_RE/ghidra/re, the build in its folder /<id>, imported through a link
# named <id>.exe. Ghidra's own output goes to $VL_RE/ghidra/logs/import-<id>.log, not the terminal (it names the
# program). Ghidra runs without network (unshare -rn) where the kernel allows it. --timeout bounds the analysis
# (Ghidra's -analysisTimeoutPerFile); a large image takes long. A build imported already is left as it is.
set -euo pipefail

# shellcheck source=common.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

usage() { echo "ERROR: $* (see --help)" >&2; exit 2; }
EXE=""
TIMEOUT=""
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --timeout) [ $# -ge 2 ] || usage "--timeout needs seconds"; TIMEOUT="$2"; shift ;;
        -*) usage "unknown argument '$1'" ;;
        *) [ -z "$EXE" ] || usage "one executable"; EXE="$1" ;;
    esac
    shift
done
[ -n "$EXE" ] || usage "name the executable"
[ -z "$TIMEOUT" ] || [[ "$TIMEOUT" =~ ^[1-9][0-9]*$ ]] || usage "--timeout takes seconds"
[ -f "$EXE" ] || re_fail "$EXE is not a file"
if re_inside_checkout "$EXE"; then
    re_fail "the executable is inside the checkout; keep game files outside it (docs/asset-policy.md)"
fi
re_need_kb
re_need_ghidra

if command -v b3sum >/dev/null 2>&1; then
    ID="$(b3sum --no-names --length 16 -- "$EXE")"
else
    echo "note     no b3sum: hashing in Python, which takes a while for a large executable" >&2
    ID="$(python3 -I "$GHIDRA_DIR/facts.py" build-id "$EXE")"
fi
re_build_ok "$ID" || re_fail "could not hash the executable"
BUILD="$VL_RE/builds/$ID"
mkdir -p "$BUILD/facts"
if [ -e "$BUILD/imported" ]; then
    echo "build    $ID (imported already)"
    exit 0
fi
ln -sfn "$(realpath -- "$EXE")" "$BUILD/$ID.exe"
LOG="$LOG_DIR/import-$ID.log"
args=("$PROJECT_DIR" "re/$ID" -import "$BUILD/$ID.exe")
if [ -n "$TIMEOUT" ]; then args+=(-analysisTimeoutPerFile "$TIMEOUT"); fi
echo "importing  build $ID (Ghidra's log: $LOG)"
if ! re_headless "${args[@]}" > "$LOG" 2>&1; then
    re_fail "the import failed; Ghidra's log: $LOG"
fi
date -Is > "$BUILD/imported"
echo "build    $ID"
