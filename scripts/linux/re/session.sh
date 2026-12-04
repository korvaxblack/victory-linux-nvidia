#!/usr/bin/env bash
# One recorded session of the reverse-engineering harness, through play.sh: the recorders asked for, a spot
# label and a scene label (docs/reverse-engineering.md). A diagnostics build (build-xwin.sh --diag) records; a
# release build ignores the switches and says so.
#
#   scripts/linux/re/session.sh --spot LABEL --scene LABEL RECORDER... [--dir DIR] [--dry-run] [-- <play.sh args>]
#
# Recorders (at least one), each the switch it sets:
#   --mem                VICTORY_RE_MEM=1           memory areas, views, copies and accesses
#   --frame              VICTORY_RE_FRAME=1         the frame's structure, every 300th frame in play
#   --frames LIST        VICTORY_RE_FRAME=1 and VICTORY_RE_FRAMES=LIST (n,m,... or every:k)
#   --read FILE          VICTORY_RE_READ=FILE       the read watch on the context keys FILE lists
#   --read-open-ms N     VICTORY_RE_READ_OPEN_MS=N  (with --read) how long a watched page stays open
#   --read-force         VICTORY_RE_READ_FORCE=1    (with --read) also areas our layer reads: slow
#   --table FILE         VICTORY_RE_TABLE=FILE and VICTORY_RE_CHECK=1: check mode against a placement table
#   --chain-depth N      VICTORY_RE_CHAIN_DEPTH=N   (1 to 6) the context key's depth
#   --chain-maps         VICTORY_RE_CHAIN_MAPS=1    mappings keyed by their own chain
# VICTORY_RE is always set: to DIR, which defaults to $VL_RE/sessions/<stamp>-<spot>-<scene> (VL_RE defaults to
# $VL_HOME/re; make it with kb-init.sh). DIR may not be inside the checkout. Labels are our own words: lower-case
# letters, digits and dashes, up to 32 (a spot such as harbour-day, a scene such as drive or cutscene).
#
# --dry-run prints exactly the switches the session sets, one NAME=value a line, and runs nothing. A run refuses
# to start when any VICTORY_RE* variable is set already, so the session has exactly the switches asked. Every
# other variable reaches play.sh as it is (FRAMES=1 for the frame log the report reads, PROTON, GAME_EXE, ...).
#
# Out: DIR/session.toml (written at the start, rewritten at the end with the end time and play.sh's status), and
# the records the run writes into DIR. The script ends with play.sh's status.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
. "$SCRIPT_DIR/lib.sh"
PLAY_SH="${PLAY_SH:-$SCRIPT_DIR/../play.sh}"

usage() { echo "ERROR: $* (see --help)" >&2; exit 2; }
need() { [ $# -ge 2 ] || usage "$1 needs a value"; }

SPOT=""
SCENE=""
DIR=""
DRY=0
MEM=0
FRAME=0
FRAME_LIST=""
READ=""
READ_OPEN_MS=""
READ_FORCE=0
TABLE=""
CHAIN_DEPTH=""
CHAIN_MAPS=0
PLAY_ARGS=()
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --spot) need "$@"; SPOT="$2"; shift ;;
        --scene) need "$@"; SCENE="$2"; shift ;;
        --dir) need "$@"; DIR="$2"; shift ;;
        --dry-run) DRY=1 ;;
        --mem) MEM=1 ;;
        --frame) FRAME=1 ;;
        --frames) need "$@"; FRAME=1; FRAME_LIST="$2"; shift ;;
        --read) need "$@"; READ="$2"; shift ;;
        --read-open-ms) need "$@"; READ_OPEN_MS="$2"; shift ;;
        --read-force) READ_FORCE=1 ;;
        --table) need "$@"; TABLE="$2"; shift ;;
        --chain-depth) need "$@"; CHAIN_DEPTH="$2"; shift ;;
        --chain-maps) CHAIN_MAPS=1 ;;
        --) shift; PLAY_ARGS=("$@"); break ;;
        *) usage "unknown argument '$1'" ;;
    esac
    shift
done

re_label_ok "$SPOT" || usage "--spot needs a label: lower-case letters, digits and dashes, up to 32"
re_label_ok "$SCENE" || usage "--scene needs a label: lower-case letters, digits and dashes, up to 32"
[ "$MEM" = 1 ] || [ "$FRAME" = 1 ] || [ -n "$READ" ] || [ -n "$TABLE" ] \
    || usage "no recorder: name at least one of --mem, --frame, --frames, --read, --table"
[ -z "$FRAME_LIST" ] || [[ "$FRAME_LIST" =~ ^([0-9]+(,[0-9]+)*|every:[1-9][0-9]*)$ ]] \
    || usage "--frames takes frame numbers n,m,... or every:k"
[ -z "$READ_OPEN_MS" ] || [[ "$READ_OPEN_MS" =~ ^[1-9][0-9]{0,6}$ ]] || usage "--read-open-ms takes milliseconds"
{ [ -z "$READ_OPEN_MS" ] && [ "$READ_FORCE" = 0 ]; } || [ -n "$READ" ] || usage "--read-open-ms and --read-force go with --read"
[ -z "$CHAIN_DEPTH" ] || [[ "$CHAIN_DEPTH" =~ ^[1-6]$ ]] || usage "--chain-depth takes 1 to 6"

# A file the run reads, by its absolute path (play.sh hands it to Wine as Z:\...).
input_file() {
    [ -f "$2" ] || re_fail "$1 '$2' is not a file"
    realpath -- "$2"
}
[ -z "$READ" ] || READ="$(input_file --read "$READ")"
[ -z "$TABLE" ] || TABLE="$(input_file --table "$TABLE")"

STAMP="${RE_STAMP:-$(date +%Y%m%d-%H%M%S)}"
NAME="$STAMP-$SPOT-$SCENE"
[ -n "$DIR" ] || DIR="$VL_RE/sessions/$NAME"
DIR="$(realpath -m -- "$DIR")"
for path in "$DIR" "$READ" "$TABLE" "$VL_HOME"; do
    case "$path" in *$'\n'*|*'"'*|*\\*) re_fail "a path with a line break, a quote or a backslash: $path" ;; esac
done
re_outside_checkout "$DIR"

# The switches, in order.
SWITCHES=("VICTORY_RE=$DIR")
RECORDERS=()
if [ -n "$CHAIN_DEPTH" ]; then SWITCHES+=("VICTORY_RE_CHAIN_DEPTH=$CHAIN_DEPTH"); fi
if [ "$CHAIN_MAPS" = 1 ]; then SWITCHES+=("VICTORY_RE_CHAIN_MAPS=1"); fi
if [ -n "$TABLE" ]; then SWITCHES+=("VICTORY_RE_CHECK=1"); RECORDERS+=(table); fi
if [ "$FRAME" = 1 ]; then SWITCHES+=("VICTORY_RE_FRAME=1"); RECORDERS+=(frame); fi
if [ -n "$FRAME_LIST" ]; then SWITCHES+=("VICTORY_RE_FRAMES=$FRAME_LIST"); fi
if [ "$MEM" = 1 ]; then SWITCHES+=("VICTORY_RE_MEM=1"); RECORDERS+=(mem); fi
if [ -n "$READ" ]; then SWITCHES+=("VICTORY_RE_READ=$READ"); RECORDERS+=(read); fi
if [ "$READ_FORCE" = 1 ]; then SWITCHES+=("VICTORY_RE_READ_FORCE=1"); fi
if [ -n "$READ_OPEN_MS" ]; then SWITCHES+=("VICTORY_RE_READ_OPEN_MS=$READ_OPEN_MS"); fi
if [ -n "$TABLE" ]; then SWITCHES+=("VICTORY_RE_TABLE=$TABLE"); fi

if [ "$DRY" = 1 ]; then
    printf '%s\n' "${SWITCHES[@]}"
    exit 0
fi

# Nothing set from before: the session has exactly the switches above.
already="$(compgen -e | grep -E '^VICTORY_RE($|_)' | tr '\n' ' ' || true)"
[ -z "$already" ] || re_fail "already set: ${already% } (unset them; the session sets its own)"
[ -f "$PLAY_SH" ] || re_fail "no play.sh at $PLAY_SH"
[ ! -e "$DIR/session.toml" ] || re_fail "$DIR holds a session already"

export PLAY_STAMP="${PLAY_STAMP:-re-$NAME}"
STARTED="$(date -Is)"
write_session() {
    local tmp="$DIR/.session.toml.tmp" kv
    {
        echo "# A recorded session of the reverse-engineering harness (scripts/linux/re/session.sh)."
        echo "format = 1"
        echo "spot = \"$SPOT\""
        echo "scene = \"$SCENE\""
        echo "recorders = [$(printf '"%s", ' "${RECORDERS[@]}" | sed 's/, $//')]"
        echo "play_stamp = \"$PLAY_STAMP\""
        echo "play_log = \"$VL_HOME/logs/play-$PLAY_STAMP.log\""
        echo "started = \"$STARTED\""
        if [ $# -gt 0 ]; then
            echo "ended = \"$(date -Is)\""
            echo "status = $1"
        fi
        echo
        echo "[switches]"
        for kv in "${SWITCHES[@]}"; do echo "${kv%%=*} = \"${kv#*=}\""; done
    } > "$tmp"
    mv -f "$tmp" "$DIR/session.toml"
}
umask 077
mkdir -p "$DIR"
write_session
echo "session  $DIR"
status=0
env "${SWITCHES[@]}" "$PLAY_SH" "${PLAY_ARGS[@]}" || status=$?
write_session "$status"
echo "session  $DIR/session.toml (status $status)"
exit "$status"
