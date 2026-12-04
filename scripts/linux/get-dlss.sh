#!/usr/bin/env bash
# Fetches the NVIDIA files DLSS and DLSS frame generation need from NVIDIA's own
# GitHub (github.com/NVIDIA-RTX/Streamline), on Linux: what `victory get-dlss`
# and Get-NVIDIA-DLSS.cmd do on Windows through scripts/get-nvidia-sdks.ps1,
# which needs Windows PowerShell and so does not run under Proton.
#
#   scripts/linux/get-dlss.sh [--to <folder>]
#
# They go to <folder>/Streamline/bin/x64 (default folder: $VL_HOME/nvidia-sdk, with
# VL_HOME as play.sh has it, ~/.local/share/victory-linux), where
# scripts/linux/play.sh looks for them when PLAY_DLSS is set; VICTORY_STREAMLINE_DIR
# names another folder to play.sh.
#
# The files are NVIDIA's, under NVIDIA's licences (saved beside them: read them);
# this repository does not and may not carry them, so each person gets them from
# NVIDIA directly. The release and the SHA-256 of each file are the ones
# scripts/get-nvidia-sdks.ps1 pins: a file that is not those bytes is not kept.
# The whole archive is downloaded (about 280 MB) and removed again; about 70 MB stay.
#
# Environment:
#   VL_HOME          as for play.sh
#   STREAMLINE_ZIP   the release's archive, already downloaded: nothing is fetched
#   PINS_FROM        the script the release and the pins are read from (for the tests)
#
# Needs curl, python3 and sha256sum. Nothing here is title-specific.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
fail() { echo "ERROR: $*" >&2; exit 1; }

VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"
TO="$VL_HOME/nvidia-sdk"
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --to) shift; TO="${1:?--to needs a folder}" ;;
        *) echo "ERROR: unknown argument '$1' (see --help)" >&2; exit 2 ;;
    esac
    shift
done
case "$(realpath -m "$TO")/" in
    "$REPO_DIR"/*) fail "'$TO' is inside the repository; NVIDIA's files stay outside it (docs/asset-policy.md)" ;;
esac

# The release and its pins, from the Windows fetcher: one list for both.
PINS_FROM="${PINS_FROM:-$REPO_DIR/scripts/get-nvidia-sdks.ps1}"
[ -f "$PINS_FROM" ] || fail "no $PINS_FROM"
# (That script has Windows line ends.)
PINNED="$(tr -d '\r' < "$PINS_FROM")"
TAG="$(sed -n "s/^ *\[string\]\$StreamlineTag = '\([^']*\)'.*/\1/p" <<< "$PINNED" | head -1)"
[ -n "$TAG" ] || fail "could not read the Streamline release from $PINS_FROM"
# name SHA-256, a line each.
PINS="$(sed -n "s/^ *'\([A-Za-z0-9_.]*\.dll\)' *= *'\([0-9A-Fa-f]\{64\}\)' *\$/\1 \2/p" <<< "$PINNED")"
[ -n "$PINS" ] || fail "could not read the pinned SHA-256s from $PINS_FROM"

SL="$TO/Streamline"
BIN="$SL/bin/x64"
# The files of the list that are not there as the pinned bytes.
not_pinned() {
    local name pin got
    while read -r name pin; do
        got="$(sha256sum "$BIN/$name" 2>/dev/null | cut -d' ' -f1)"
        [ "${got,,}" = "${pin,,}" ] || echo "$name"
    done <<< "$PINS"
}

echo "NVIDIA Streamline $TAG with DLSS and frame generation, from github.com/NVIDIA-RTX/Streamline:"
if [ -z "$(not_pinned)" ]; then
    echo "  all there already: $BIN"
else
    mkdir -p "$BIN"
    ZIP="${STREAMLINE_ZIP:-}"
    FETCHED=""
    if [ -z "$ZIP" ]; then
        ZIP="$TO/streamline-sdk-$TAG.zip"
        FETCHED="$ZIP"
        echo "  getting the release's archive (about 280 MB) ..."
        curl --location --fail --silent --show-error --output "$ZIP.part" \
            "https://github.com/NVIDIA-RTX/Streamline/releases/download/$TAG/streamline-sdk-$TAG.zip" \
            || { rm -f "$ZIP.part"; fail "the archive did not arrive"; }
        mv -f "$ZIP.part" "$ZIP"
    fi
    [ -f "$ZIP" ] || fail "no archive '$ZIP'"
    # The listed DLLs and the licence texts beside them (bin/x64, not its development
    # folder), and the SDK's own licence.
    python3 -I - "$ZIP" "$SL" $(cut -d' ' -f1 <<< "$PINS") <<'PY'
import os
import re
import sys
import zipfile

archive, into, wanted = sys.argv[1], sys.argv[2], set(sys.argv[3:])
with zipfile.ZipFile(archive) as z:
    for name in z.namelist():
        m = re.search(r"(?:^|/)bin/x64/([^/]+)$", name)
        if m and (m.group(1) in wanted or re.search(r"license[^/]*\.txt$", m.group(1))):
            to = os.path.join(into, "bin", "x64", m.group(1))
        elif re.fullmatch(r"(?:[^/]+/)?license\.txt", name):
            to = os.path.join(into, "license.txt")
        else:
            continue
        with open(to, "wb") as f:
            f.write(z.read(name))
        print(f"  {os.path.relpath(to, into)}  {os.path.getsize(to) / 1e6:.1f} MB")
PY
    [ -z "$FETCHED" ] || rm -f "$FETCHED"
fi

STILL="$(not_pinned)"
if [ -n "$STILL" ]; then
    for name in $STILL; do rm -f "$BIN/$name"; done
    fail "not NVIDIA's $TAG files (missing, or not the pinned SHA-256), not kept: $(echo $STILL)"
fi
echo "  licences: $SL/license.txt (Streamline) and the *.license.txt files in $BIN (DLSS, Reflex)"
echo
echo "Done. scripts/linux/play.sh uses them when PLAY_DLSS is set (PLAY_DLSS=quality, ...)."
