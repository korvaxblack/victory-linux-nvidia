#!/usr/bin/env bash
# `perf mem record` on the title's process for a span: loads and stores sampled by instruction address and data
# address, from outside the process (docs/reverse-engineering.md). Run it from a second terminal while a session
# is at its spot; perf_mem_join.py turns the samples into AccessSample rows against the session's records.
#
#   scripts/linux/re/perf_mem.sh --dir DIR [--pid PID] [--seconds N] [--dry-run] [-- <perf mem record options>]
#
# DIR is the session's folder (session.sh prints it); it may not be inside the checkout. The span is N seconds
# (default 60). The process is the one whose command line holds `victory.exe run`, exactly one (Wine names the
# process `main`, so its name cannot find it); --pid names it instead. perf needs kernel.perf_event_paranoid 1 or
# lower (or the capability CAP_PERFMON); memory sampling needs Intel's load-latency events or AMD's IBS (Linux 6.1
# and later). --dry-run prints the perf command and runs nothing.
#
# Out: DIR/perf-mem-<stamp>.data (perf's own format; local only).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
. "$SCRIPT_DIR/lib.sh"

usage() { echo "ERROR: $* (see --help)" >&2; exit 2; }
need() { [ $# -ge 2 ] || usage "$1 needs a value"; }

DIR=""
PID=""
SPAN=60
DRY=0
EXTRA=()
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --dir) need "$@"; DIR="$2"; shift ;;
        --pid) need "$@"; PID="$2"; shift ;;
        --seconds) need "$@"; SPAN="$2"; shift ;;
        --dry-run) DRY=1 ;;
        --) shift; EXTRA=("$@"); break ;;
        *) usage "unknown argument '$1'" ;;
    esac
    shift
done
[ -n "$DIR" ] || usage "--dir names the session's folder"
[[ "$SPAN" =~ ^[1-9][0-9]{0,5}$ ]] || usage "--seconds takes a whole number of seconds"
[ -z "$PID" ] || [[ "$PID" =~ ^[1-9][0-9]*$ ]] || usage "--pid takes a process id"
re_outside_checkout "$DIR"
[ -n "$PID" ] || PID="$(re_title_pid)" || exit 1

OUT="$(realpath -m -- "$DIR")/perf-mem-${RE_STAMP:-$(date +%Y%m%d-%H%M%S)}.data"
# Long options only: `perf mem` reads -p as its own --phys-data, and hands what it does not know to perf record.
CMD=(perf mem record "--pid=$PID" "--output=$OUT" "${EXTRA[@]}" -- sleep "$SPAN")
if [ "$DRY" = 1 ]; then
    echo "${CMD[*]}"
    exit 0
fi

command -v perf >/dev/null 2>&1 || re_fail "no perf (the linux-tools or perf package)"
[ -d "/proc/$PID" ] || re_fail "no process $PID"
paranoid="$(cat /proc/sys/kernel/perf_event_paranoid 2>/dev/null || echo unknown)"
if [ "$(id -u)" != 0 ] && [ "$paranoid" != unknown ] && [ "$paranoid" -gt 1 ]; then
    echo "note     kernel.perf_event_paranoid is $paranoid: perf may refuse (sudo sysctl -w kernel.perf_event_paranoid=1)" >&2
fi
mkdir -p "$(dirname -- "$OUT")"
echo "perf mem $SPAN s on process $PID"
"${CMD[@]}"
echo "perf data  $OUT"
