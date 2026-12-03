# Shared by the harness scripts of scripts/linux/re (sourced, not run). Nothing here is title-specific.

# Where play.sh keeps prefixes and logs, and the local knowledge base under it (docs/reverse-engineering.md).
VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"
VL_RE="${VL_RE:-$VL_HOME/re}"

re_fail() { echo "ERROR: $*" >&2; exit 1; }

# 0 when the path, made absolute with the symlinks of its existing part resolved, lies in a directory that holds
# .victory-root (the checkout) or is one: records, facts and reports never go there.
re_inside_checkout() {
    local dir
    dir="$(realpath -m -- "$1")" || return 0
    while :; do
        [ -e "$dir/.victory-root" ] && return 0
        [ "$dir" = / ] && return 1
        dir="$(dirname -- "$dir")"
    done
}

# Fails when the path is inside the checkout.
re_outside_checkout() {
    if re_inside_checkout "$1"; then
        re_fail "$1 is inside the checkout (a .victory-root above it): records, facts and reports stay outside it (docs/reverse-engineering.md)"
    fi
}

# A label of ours: lower-case letters, digits and dashes, 1 to 32 of them, starting with a letter or digit.
re_label_ok() { [[ "$1" =~ ^[a-z0-9][a-z0-9-]{0,31}$ ]]; }

# The title's process: the one whose command line holds `victory.exe run`, other than start.exe. Not its name:
# Wine names the process `main`, so a name match finds nothing or the wrong one; and start.exe, which Wine runs
# the title through, holds the same command line and waits for it (session I, GE-Proton11-15). Exactly one,
# else it says what it found and fails. (VL_PROC: where /proc is, for the tests.)
re_title_pid() {
    local proc="${VL_PROC:-/proc}" pattern='victory\.exe run' dir line comm
    local -a found=() args
    for dir in "$proc"/[0-9]*; do
        [ -r "$dir/cmdline" ] || continue
        mapfile -d '' -t args < "$dir/cmdline" 2>/dev/null || continue
        line="${args[*]}"
        [[ "$line" =~ $pattern ]] || continue
        { IFS= read -r comm < "$dir/comm"; } 2>/dev/null || comm=""
        [ "${comm,,}" != start.exe ] || continue
        found+=("${dir##*/}")
    done
    case ${#found[@]} in
        1) echo "${found[0]}" ;;
        0) echo "ERROR: no process runs 'victory.exe run' (is the title running?)" >&2; return 1 ;;
        *) echo "ERROR: ${#found[@]} processes run 'victory.exe run' (pids ${found[*]}): name one with --pid" >&2; return 1 ;;
    esac
}
