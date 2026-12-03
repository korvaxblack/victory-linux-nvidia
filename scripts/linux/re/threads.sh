#!/usr/bin/env bash
# Processor time and run-queue wait of the title's process by thread group, over a span: read from outside the
# process, from /proc/<pid>/task/*/stat and schedstat at the span's start and end (nothing in the process pays
# for it, nothing is changed), and written as Thread records (type 28) in a side file the report reads beside the
# session's records (docs/reverse-engineering.md).
#
#   scripts/linux/re/threads.sh --dir DIR [--pid PID] [--seconds N] [--frames FIRST:LAST | --frametime CSV]
#                               [--groups FILE] [--names]
#
# DIR is the session's folder (not inside the checkout). The span is N seconds (default 60). The process is the
# one whose command line holds `victory.exe run`, exactly one (Wine names the process `main`); --pid names it
# instead. The records carry the span's frames: --frames gives them, or --frametime reads the last frame of
# play.sh's frame-time file (FRAMES=1) at the start and at the end; else 0 and 0. Threads are grouped by their
# name: FILE's patterns first (default $VL_RE/thread-groups.tsv, made by kb-init.sh), then the built-in ones
# (threads.py). --names also lists each thread name with its group on the terminal, to write that file: the
# title's own thread names stay local. (VL_PROC: where /proc is, for the tests.)
#
# Out: DIR/re-<stamp>.threads.vre, and a table by group on the terminal.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
. "$SCRIPT_DIR/lib.sh"

usage() { echo "ERROR: $* (see --help)" >&2; exit 2; }
need() { [ $# -ge 2 ] || usage "$1 needs a value"; }

DIR=""
PID=""
ARGS=()
GROUPS_FILE=""
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --dir) need "$@"; DIR="$2"; shift ;;
        --pid) need "$@"; PID="$2"; shift ;;
        --groups) need "$@"; GROUPS_FILE="$2"; shift ;;
        --seconds|--frames|--frametime) need "$@"; ARGS+=("$1" "$2"); shift ;;
        --names) ARGS+=("$1") ;;
        *) usage "unknown argument '$1'" ;;
    esac
    shift
done
[ -n "$DIR" ] || usage "--dir names the session's folder"
[ -z "$PID" ] || [[ "$PID" =~ ^[1-9][0-9]*$ ]] || usage "--pid takes a process id"
re_outside_checkout "$DIR"
if [ -z "$GROUPS_FILE" ] && [ -f "$VL_RE/thread-groups.tsv" ]; then GROUPS_FILE="$VL_RE/thread-groups.tsv"; fi
if [ -n "$GROUPS_FILE" ]; then ARGS+=(--groups "$GROUPS_FILE"); fi
[ -n "$PID" ] || PID="$(re_title_pid)" || exit 1

OUT="$(realpath -m -- "$DIR")/re-${RE_STAMP:-$(date +%Y%m%d-%H%M%S)}.threads.vre"
mkdir -p "$(dirname -- "$OUT")"
exec python3 -I "$SCRIPT_DIR/threads.py" --pid "$PID" --out "$OUT" "${ARGS[@]}"
