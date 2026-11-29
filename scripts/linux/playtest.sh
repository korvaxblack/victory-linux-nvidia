#!/usr/bin/env bash
# Runs the test checklist's runs one after another (confirmations 008 to 012): the
# baseline first, then one switch each against it, every run through play.sh with
# FRAMES=1. What to send back goes into one file: each run's report
# (scripts/bench/frames.py report) and its frame times against the baseline's.
#
#   scripts/linux/playtest.sh [--list] [--dry-run] [RUN ...] [-- <args for play.sh>]
#
# RUN is one of the names --list shows (default: the runs marked "default", in that
# order). The baseline runs first whatever is named. Three runs are never in the
# default list:
#   gpuonly   only once the gpucheck run's report says 0 writes by title code
#   winemap   only once scripts/linux/wine-tests.sh passed
#   bigdirect only in a session of its own on a release build, baseline and all:
#             VICTORY_EXE=<release victory.exe> scripts/linux/playtest.sh bigdirect
#             (the diag build's allocator keeps no big blocks: there it is the
#             baseline again)
#
# Each run: the same save and the same spot, the window focused, 10 s still, then
# 60 s; quit the title to go on to the next. Environment as play.sh (PROTON,
# GAME_EXE, VL_HOME, ...); VICTORY_ADVISOR_FIRST is 0 unless set, so the F2 panel
# does not draw over a measured run.
#
# Out: $VL_HOME/logs/playtest-<stamp>.txt (paste it as it is).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
PLAY_SH="${PLAY_SH:-$SCRIPT_DIR/play.sh}"
FRAMES_PY="$REPO_DIR/scripts/bench/frames.py"

# name|switches|in the default list|what it answers
RUNS_TABLE='base||yes|the baseline (008 run 1, 009 run 1)
meshlink|VICTORY_MESH_LINK=1|yes|oversized mesh shaders linked to their pixel program (009 run 2)
pieces|VICTORY_PIPELINE_PIECES=1|yes|pipelines from pieces, graphics; fills the list of stages that fail (009 run 3 B)
refusing|VICTORY_PIPELINE_PIECES=1 VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1|yes|the same, refusing those stages (009 run 3 C; after pieces)
meshstrict|VICTORY_MESH_OUTPUT_STRICT=1|yes|which dropped draws are oversized mesh shaders (008 Q24)
gpucheck|VICTORY_GPU_ONLY=check|yes|whether title code writes the render-target pool (008 run 2)
bigdirect|VICTORY_BIG_DIRECT=1|no|big allocations outside the heap lock (008 run 6); a release build only, see --help
dswake|VICTORY_DSTORAGE_WAKE=one|yes|one DirectStorage worker woken per command (008 run 6)
batch1|VICTORY_INDIRECT_BATCH=1|yes|a dispatch ends a batch of clamped indirect arguments (the launcher sets 2, which keeps it open until the title waits): whether the sea surface still drops out for a frame, and what it costs (011)
picked|VICTORY_PICKED_WRITES=1|yes|buffers shaders write through views they pick are declared: torn or flashing triangles (011)
fastsync|WINEFSYNC=1 WINEESYNC=1 WINENTSYNC=1|yes|Wine fast waits, set as the proton launcher sets them for every game (play.sh sets none): frame times, and the waits per frame in the report (012)
rtresolve|VICTORY_RT_RESOLVE=1|yes|ray-tracing resolve passes run, every ray a miss: magenta blocks and stepped bars in shade; its first run builds ~1,000 more pipelines, so its frame times are slow at first (011)
gpuonly|VICTORY_GPU_ONLY=1|no|the render-target pool left to the card (008 run 3)
winemap|VICTORY_GPU_ONLY=1 VICTORY_WINE_MAP=1|no|title pages mapped by the host (008 run 5)'

field() { awk -F'|' -v n="$1" -v f="$2" '$1 == n { print $f }' <<< "$RUNS_TABLE"; }

DRY=()
PASS=()
NAMED=()
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --list)
            awk -F'|' '{ printf "%-11s %-8s %s\n            %s\n", $1, ($3 == "yes" ? "default" : ""), $4, ($2 == "" ? "(no switch)" : $2) }' <<< "$RUNS_TABLE"
            exit 0 ;;
        --dry-run) DRY=(--dry-run) ;;
        --) shift; PASS=("$@"); break ;;
        -*) echo "ERROR: unknown argument '$1' (see --help)" >&2; exit 2 ;;
        *)
            [ -n "$(field "$1" 1)" ] || { echo "ERROR: no run '$1' (see --list)" >&2; exit 2; }
            NAMED+=("$1") ;;
    esac
    shift
done
if [ ${#NAMED[@]} -eq 0 ]; then
    mapfile -t NAMED < <(awk -F'|' '$3 == "yes" { print $1 }' <<< "$RUNS_TABLE")
fi
RUNS=(base)
for run in "${NAMED[@]}"; do
    [ "$run" = base ] || RUNS+=("$run")
done

# A switch of these runs set already would be on in every run, the baseline too.
for name in $(awk -F'|' '{ print $2 }' <<< "$RUNS_TABLE" | tr ' ' '\n' | sed -n 's/=.*//p' | sort -u); do
    if [ -n "${!name+x}" ]; then
        echo "ERROR: $name is set (to '${!name}'); unset it: it would be on in every run, the baseline too" >&2
        exit 2
    fi
done

VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"
LOG_DIR="$VL_HOME/logs"
SESSION="$(date +%Y%m%d-%H%M%S)"
OUT="$LOG_DIR/playtest-$SESSION.txt"
mkdir -p "$LOG_DIR"
{
    echo "playtest $SESSION: ${RUNS[*]}"
    echo "build: $(git -C "$REPO_DIR" log -1 --format='%h %s' 2>/dev/null || echo 'no git')"
} > "$OUT"

i=0
for run in "${RUNS[@]}"; do
    i=$((i + 1))
    switches="$(field "$run" 2)"
    echo
    echo "== run $i of ${#RUNS[@]}: $run: $(field "$run" 4)"
    echo "   switches: ${switches:-none beyond the defaults}"
    if [ -t 0 ]; then
        read -r -p "   Enter to start (the same save and spot; quit the title to go on) " _
    fi
    stamp="playtest-$SESSION-$run"
    status=0
    # (the run's switches as words: NAME=value each)
    # shellcheck disable=SC2086
    env -u VICTORY_FRAMETIME -u VICTORY_FRAMELOG PLAY_STAMP="$stamp" FRAMES=1 VICTORY_ADVISOR_FIRST="${VICTORY_ADVISOR_FIRST:-0}" $switches \
        "$PLAY_SH" "${DRY[@]}" ${PASS[@]+"${PASS[@]}"} || status=$?
    {
        echo
        echo "== $run (${switches:-baseline}), exit $status"
        if [ -f "$LOG_DIR/play-$stamp.report.txt" ]; then
            cat "$LOG_DIR/play-$stamp.report.txt"
        else
            echo "(no report: the run did not get far enough to write a log)"
        fi
        base_csv="$LOG_DIR/play-playtest-$SESSION-base.frametime.csv"
        this_csv="$LOG_DIR/play-$stamp.frametime.csv"
        if [ "$run" != base ] && [ -f "$base_csv" ] && [ -f "$this_csv" ]; then
            echo "frame times against the baseline (frames.py compare, 60 s after 10 s):"
            python3 "$FRAMES_PY" compare --a "$base_csv" --b "$this_csv" --seconds 60 2>&1 || true
        fi
    } >> "$OUT"
done
echo
echo "done: send $OUT"
