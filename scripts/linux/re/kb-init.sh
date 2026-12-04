#!/usr/bin/env bash
# Makes the local knowledge base of the reverse-engineering harness (docs/reverse-engineering.md, "The repository
# and the local knowledge base"): everything a session, a report or a static pass produces lives there, never in
# the checkout.
#
#   scripts/linux/re/kb-init.sh [DIR]
#
# DIR defaults to $VL_RE, else $VL_HOME/re (VL_HOME as play.sh has it: ~/.local/share/victory-linux). It refuses
# a DIR inside the checkout (a directory holding .victory-root, or below one). Run it again at any time: it adds
# what is missing and changes nothing that is there. The folders are readable by their owner only.
#
#   .victory-kb          marks the folder as a knowledge base
#   sessions/            one folder a recorded session (session.sh): .vre files, session.toml, perf data,
#                        thread side files, fault books, captures
#   builds/<build id>/   one folder a build of the title, named by the first 16 bytes of its BLAKE3:
#                        facts/ (the static passes' fact files), functions.tsv, contexts.tsv
#   reports/             victory re report output (report.md, report.html)
#   ghidra/              the Ghidra project (ghidra/import.sh), the copies of the passes it runs, and
#                        decompiled/ (the decompile pass: code text of the functions the harness names)
#   notes/               prose in our own words
#   roles.tsv            our role word for a function identity (length, masked hash)
#   thread-groups.tsv    local thread-name patterns for the thread groups of threads.sh and perf_cpu.sh
#   questions.md         open questions, each with its offsets and what would settle it
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
. "$SCRIPT_DIR/lib.sh"

case "${1:-}" in
    -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
esac
[ $# -le 1 ] || re_fail "one folder at most (see --help)"
KB="${1:-$VL_RE}"
case "$KB" in *$'\n'*) re_fail "a folder name with a line break" ;; esac
re_outside_checkout "$KB"
[ ! -e "$KB" ] || [ -d "$KB" ] || re_fail "$KB is there and is not a folder"

umask 077
mkdir -p "$KB"
KB="$(realpath -- "$KB")"
for dir in sessions builds reports ghidra notes; do mkdir -p "$KB/$dir"; done

# Writes a file only when it is not there yet.
seed() { [ -e "$1" ] || printf '%s' "$2" > "$1"; }
seed "$KB/.victory-kb" "The local knowledge base of the reverse-engineering harness (scripts/linux/re/kb-init.sh).
Never inside the checkout; nothing here goes into the repository.
"
seed "$KB/roles.tsv" $'length\thash\trole\n'
seed "$KB/thread-groups.tsv" "# threads.sh: a thread-name pattern (shell glob over the kernel's 15-byte name), a tab, and its group:
# title-main-workers, title-other, list, submit, wide, relay-land, heap-sync-records, storage, pipelines,
# other-ours (or its number, 0 to 9). Read before the built-in rules; the first match wins.
"
seed "$KB/questions.md" "# Open questions

Each with the offsets it is about and what would settle it.
"
echo "knowledge base  $KB"
