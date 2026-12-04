#!/usr/bin/env bash
# Runs one fact pass over an imported build (import.sh), headless, read-only, and checks its output: offsets,
# lengths, counts, hashes and yes/no only (facts.py). A file that is not all facts is deleted, not kept.
#
#   GHIDRA_HOME=<your Ghidra folder> scripts/linux/re/ghidra/pass.sh <build id> <pass> [arguments]
#
#   fingerprint                          the masked fingerprint of each .pdata function   facts/fingerprints.tsv
#   functions                            each .pdata function's callers and callees      facts/functions.tsv
#   xrefs <offset>...                    the function holding each offset, its callers and callees
#                                                                                         facts/xrefs-<offset>.tsv
#   pointer-use <function> <argN|reg>    loads and stores through a pointer   facts/pointer-use-<function>-<ptr>.tsv
#   wait-loop <offset>                   a wait loop's location, writers, and how it waits
#                                                                                     facts/wait-loop-<offset>.tsv
#
# Offsets are image offsets in hex (0x optional). The files go to $VL_RE/builds/<build id>/facts/; Ghidra's own
# output to $VL_RE/ghidra/logs/<pass>-<build id>.log, not the terminal. diff_builds.py compares two builds' files
# and needs no Ghidra. The passes are Python: PyGhidra's launcher where Ghidra has one (GHIDRA_PY=jython for the
# older Jython); PyGhidra installs itself on its first start, which needs the network once, outside this script.
#
# One pass is not a fact pass and writes code text, by the owner's decision (docs/reverse-engineering.md, "Static
# facts with Ghidra"): only for the functions the harness names, only into the knowledge base, never the checkout.
#
#   decompile <offsets file> [--callers N] [--timeout SECONDS]
#                                        the function holding each offset of the file, decompiled once
#                                                               $VL_RE/ghidra/decompiled/<function offset>.c, index.tsv
#
# The offsets file: an image offset a line (+0x1a2b30 or 0x1a2b30), the word ret after a return address, # for
# comments; `victory re sites` writes one from a session's records. --callers N also decompiles the callers of each
# function, N calls up (1 to 3; at most 8 callers of one function, 256 functions a run). --timeout bounds the
# decompiler for one function (default 120). Each run empties ghidra/decompiled/ of the run before it. The
# terminal gets counts, never code text.
set -euo pipefail

# shellcheck source=common.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

usage() { echo "ERROR: $* (see --help)" >&2; exit 2; }
case "${1:-}" in
    -h|--help|"") awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
esac
[ $# -ge 2 ] || usage "a build id and a pass"
ID="$1"
PASS="$2"
shift 2
re_build_ok "$ID" || usage "a build id is 32 hex characters (import.sh prints it)"
offsets_ok() {
    local arg
    for arg in "$@"; do [[ "$arg" =~ ^(0x)?[0-9a-fA-F]{1,8}$ ]] || usage "'$arg' is not an image offset in hex"; done
}
case "$PASS" in
    fingerprint) [ $# -eq 0 ] || usage "fingerprint takes no arguments"; SCRIPT=fingerprint.py; NAME=fingerprints ;;
    functions) [ $# -eq 0 ] || usage "functions takes no arguments"; SCRIPT=functions.py; NAME=functions ;;
    xrefs) [ $# -ge 1 ] || usage "xrefs takes offsets"; offsets_ok "$@"; SCRIPT=xrefs.py; NAME="xrefs-${1#0x}" ;;
    pointer-use) [ $# -eq 2 ] || usage "pointer-use takes a function offset and argN or a register"
        offsets_ok "$1"
        [[ "$2" =~ ^(arg[0-9]{1,2}|r[a-z0-9]{1,2})$ ]] || usage "the pointer is arg1 to arg16 or a 64-bit register"
        SCRIPT=pointer_use.py; NAME="pointer-use-${1#0x}-$2" ;;
    wait-loop) [ $# -eq 1 ] || usage "wait-loop takes one offset"; offsets_ok "$1"; SCRIPT=wait_loop.py
        NAME="wait-loop-${1#0x}" ;;
    decompile)
        OFFSETS=""; CALLERS=0; SECONDS_EACH=120
        while [ $# -gt 0 ]; do
            case "$1" in
                --callers) [ $# -ge 2 ] || usage "--callers needs a number"; CALLERS="$2"; shift ;;
                --timeout) [ $# -ge 2 ] || usage "--timeout needs seconds"; SECONDS_EACH="$2"; shift ;;
                -*) usage "unknown argument '$1'" ;;
                *) [ -z "$OFFSETS" ] || usage "decompile takes one offsets file"; OFFSETS="$1" ;;
            esac
            shift
        done
        [ -n "$OFFSETS" ] || usage "decompile takes an offsets file"
        [[ "$CALLERS" =~ ^[0-3]$ ]] || usage "--callers takes 0 to 3"
        [[ "$SECONDS_EACH" =~ ^[1-9][0-9]{0,3}$ ]] || usage "--timeout takes seconds (1 to 9999)"
        [ -f "$OFFSETS" ] || re_fail "$OFFSETS is not a file"
        if re_inside_checkout "$OFFSETS"; then
            re_fail "the offsets file is inside the checkout; the title's offsets stay outside it"
        fi
        python3 -I "$GHIDRA_DIR/dccore.py" check "$OFFSETS" || exit 1
        OFFSETS="$(realpath -- "$OFFSETS")"
        SCRIPT=decompile.py ;;
    *) usage "no pass '$PASS'" ;;
esac
re_need_kb
re_need_ghidra
BUILD="$VL_RE/builds/$ID"
[ -e "$BUILD/imported" ] || re_fail "build $ID is not imported (import.sh)"
if [ "$PASS" = decompile ]; then
    # Code text: into the knowledge base only (dccore.py checks the folder again before it writes).
    OUT_DIR="$PROJECT_DIR/decompiled"
    LOG="$LOG_DIR/$PASS-$ID.log"
    (umask 077; mkdir -p "$OUT_DIR")
    re_outside_checkout "$OUT_DIR"
    re_sync_scripts
    rm -f "$OUT_DIR/index.tsv"
    if ! PYTHON=1 re_headless "$PROJECT_DIR" "re/$ID" -process -readOnly -noanalysis -scriptPath "$SCRIPTS_DIR" \
            -postScript "$SCRIPT" "$OUT_DIR" "$OFFSETS" "$CALLERS" "$SECONDS_EACH" > "$LOG" 2>&1 \
            || [ ! -f "$OUT_DIR/index.tsv" ]; then
        re_fail "the $PASS pass wrote nothing; Ghidra's log: $LOG"
    fi
    python3 -I "$GHIDRA_DIR/dccore.py" summary "$OUT_DIR" || re_fail "the $PASS pass wrote no index that reads"
    echo "written  $OUT_DIR (index.tsv and a .c file a function; local only, never into the repository)"
    exit 0
fi
mkdir -p "$BUILD/facts"
OUT="$BUILD/facts/$NAME.tsv"
LOG="$LOG_DIR/$PASS-$ID.log"
re_sync_scripts
rm -f "$OUT"
if ! PYTHON=1 re_headless "$PROJECT_DIR" "re/$ID" -process -readOnly -noanalysis -scriptPath "$SCRIPTS_DIR" \
        -postScript "$SCRIPT" "$OUT" "$@" > "$LOG" 2>&1 || [ ! -f "$OUT" ]; then
    re_fail "the $PASS pass wrote nothing; Ghidra's log: $LOG"
fi
if ! python3 -I "$GHIDRA_DIR/facts.py" check "$OUT"; then
    rm -f "$OUT"
    re_fail "the $PASS pass wrote something that is not facts: deleted"
fi
