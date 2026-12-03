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
    *) usage "no pass '$PASS'" ;;
esac
re_need_kb
re_need_ghidra
BUILD="$VL_RE/builds/$ID"
[ -e "$BUILD/imported" ] || re_fail "build $ID is not imported (import.sh)"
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
