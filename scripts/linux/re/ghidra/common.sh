# Shared by import.sh and pass.sh (sourced, not run): the knowledge base, Ghidra's launchers, and the sandbox.

GHIDRA_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=../lib.sh
. "$GHIDRA_DIR/../lib.sh"

# The knowledge base must exist (kb-init.sh), and its project folder.
re_need_kb() {
    [ -f "$VL_RE/.victory-kb" ] || re_fail "no knowledge base at $VL_RE: run scripts/linux/re/kb-init.sh first"
    re_outside_checkout "$VL_RE"
    PROJECT_DIR="$VL_RE/ghidra"
    LOG_DIR="$PROJECT_DIR/logs"
    SCRIPTS_DIR="$PROJECT_DIR/scripts"
    mkdir -p "$LOG_DIR" "$SCRIPTS_DIR"
}

# Ghidra's own folder (GHIDRA_HOME, the folder that holds support/analyzeHeadless).
re_need_ghidra() {
    : "${GHIDRA_HOME:?set GHIDRA_HOME to your Ghidra folder (the one holding support/analyzeHeadless)}"
    [ -x "$GHIDRA_HOME/support/analyzeHeadless" ] || re_fail "no $GHIDRA_HOME/support/analyzeHeadless"
}

# The passes are run from a copy in the knowledge base, so whatever Ghidra's Python keeps beside a script (a
# compiled copy) lands there and not in the checkout.
re_sync_scripts() {
    local f
    for f in facts.py fpcore.py ghidra_glue.py fingerprint.py functions.py xrefs.py pointer_use.py wait_loop.py \
            dccore.py decompile.py; do
        cp -f "$GHIDRA_DIR/$f" "$SCRIPTS_DIR/$f"
    done
}

# Ghidra headless, inside a network namespace of its own (unshare -rn, as play.sh runs the title) where the kernel
# allows it. With PYTHON=1 the launcher that runs Python scripts: PyGhidra's (support/pyghidraRun --headless,
# Ghidra 11.3 and later) unless GHIDRA_PY=jython, else analyzeHeadless with its Jython.
re_headless() {
    local -a launch=("$GHIDRA_HOME/support/analyzeHeadless")
    if [ "${PYTHON:-0}" = 1 ] && [ "${GHIDRA_PY:-pyghidra}" = pyghidra ] && [ -x "$GHIDRA_HOME/support/pyghidraRun" ]; then
        launch=("$GHIDRA_HOME/support/pyghidraRun" --headless)
    fi
    if unshare -rn true 2>/dev/null; then
        unshare -rn "${launch[@]}" "$@"
    else
        echo "note     unshare -rn is not allowed here: Ghidra runs with the network" >&2
        "${launch[@]}" "$@"
    fi
}

# A build id: 32 lower-case hex characters.
re_build_ok() { [[ "$1" =~ ^[0-9a-f]{32}$ ]]; }
