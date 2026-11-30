#!/usr/bin/env bash
# Cross-compile VIctory on Linux for x86_64-pc-windows-msvc using cargo-xwin, and optionally
# copy victory.exe (+ .pdb) into the folder run.sh starts it from.
#
# Usage:
#   scripts/linux/build-xwin.sh                       # release build
#   scripts/linux/build-xwin.sh --diag                # diag profile + `diagnostics` feature (logs, panel, replay), with mimalloc linked in
#   scripts/linux/build-xwin.sh --mimalloc            # the `mimalloc` feature in a release build too
#   scripts/linux/build-xwin.sh --diag --no-mimalloc  # a diag build without it
#   scripts/linux/build-xwin.sh --deploy-dir <dir>    # also copy the exe there (the old one kept as victory.exe.prev)
#   scripts/linux/build-xwin.sh --check               # CI's clippy -D warnings, both feature sets, no linking (use before every commit)
#   scripts/linux/build-xwin.sh [flags] -- <extra cargo args>
#
# Environment overrides:
#   REPO_DIR  VIctory git checkout (default: the checkout this script is in)
#   TARGET    Rust target triple   (default: x86_64-pc-windows-msvc)
#
# mimalloc (the `mimalloc` feature; crates/victory-gpu/src/heap.rs): linked in, VICTORY_HEAP=mi makes it
# the layer's heap when victory.exe starts; unset, the heap is the system's as in a build without it,
# so one build compares the two (scripts/linux/playtest.sh heapmi). It is the one part built from C++
# here, against Microsoft's headers: should it not build with your clang-cl, --no-mimalloc.
#
# The checkout's rust-toolchain.toml pins the Rust version and the msvc target;
# rustup installs them on first use. Nothing is committed, pushed or fetched.
# The first run downloads Microsoft's CRT and Windows SDK (about 1 GB) into
# ~/.cache/cargo-xwin. Doing so needs XWIN_ACCEPT_LICENSE=1, which means
# accepting Microsoft's licence for them; the script never sets it for you.
#
# Adapted from anoyarou/VIctory-RDNA4-linux scripts/linux/build-xwin.sh (GPL-3.0).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="${REPO_DIR:-$(cd "$SCRIPT_DIR/../.." && pwd)}"
TARGET="${TARGET:-x86_64-pc-windows-msvc}"

# Ensure rustup's ~/.cargo/bin takes precedence over system /usr/bin/cargo
if [ -d "${HOME}/.cargo/bin" ]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi

CHECK=0
DEPLOY=0
DST=""
PROFILE=release
# With the `mimalloc` feature: "" follows the profile (in the diag build, not in the release one).
MIMALLOC=""
CARGO_ARGS=()

while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help)
            sed -n '2,29p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        --check) CHECK=1 ;;
        --deploy-dir) shift; DST="${1:?--deploy-dir needs a folder}"; DEPLOY=1 ;;
        --diag) PROFILE=diag ;;
        --release) PROFILE=release ;;
        --mimalloc) MIMALLOC=1 ;;
        --no-mimalloc) MIMALLOC=0 ;;
        --) shift; CARGO_ARGS+=("$@"); break ;;
        *) echo "ERROR: unknown argument '$1' (use -- before extra cargo args)" >&2; exit 2 ;;
    esac
    shift
done

for tool in cargo cargo-xwin lld-link llvm-lib clang-cl; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "ERROR: Required tool '${tool}' not found in PATH." >&2
        echo "Install prerequisites:" >&2
        echo "  your distribution's lld, llvm, clang and rustup packages" >&2
        echo "  Debian and Ubuntu keep lld-link, llvm-lib and clang-cl in /usr/lib/llvm-<version>/bin, which is not in PATH:" >&2
        echo "    PATH=\"/usr/lib/llvm-18/bin:\$PATH\" $0 ... (18: the version installed)" >&2
        echo "  rustup-init -y && source ~/.cargo/env" >&2
        echo "  cargo install --locked cargo-xwin" >&2
        echo "  no clang-cl? it is clang in another mode: ln -s \"\$(command -v clang)\" ~/.local/bin/clang-cl" >&2
        echo "(the target ${TARGET} comes from the checkout's rust-toolchain.toml)" >&2
        exit 1
    fi
done

if [ ! -f "${REPO_DIR}/Cargo.toml" ] || [ ! -f "${REPO_DIR}/.victory-root" ]; then
    echo "ERROR: '${REPO_DIR}' is not a VIctory checkout (Cargo.toml / .victory-root missing)." >&2
    exit 1
fi

FEATURES=()
if [ "${PROFILE}" = "diag" ]; then
    PROFILE_ARGS=(--profile diag)
    FEATURES+=(diagnostics)
    [ -n "${MIMALLOC}" ] || MIMALLOC=1
else
    PROFILE_ARGS=(--release)
    [ -n "${MIMALLOC}" ] || MIMALLOC=0
fi
[ "${MIMALLOC}" -eq 0 ] || FEATURES+=(mimalloc)
if [ ${#FEATURES[@]} -gt 0 ]; then
    PROFILE_ARGS+=(--features "$(IFS=,; echo "${FEATURES[*]}")")
fi
if [ "${MIMALLOC}" -eq 1 ] || [ "${CHECK}" -eq 1 ]; then
    # libmimalloc-sys builds mimalloc as C++ for this target, and Microsoft's C++ headers stop at
    # their first line under a clang-cl older than the one they were tested with (STL1000; clang 18
    # against headers that want 19, on Ubuntu 24.04). The headers' own switch takes that check
    # away, and nothing else: with it clang 18 builds mimalloc, and the heap's tests pass on it.
    export CXXFLAGS="${CXXFLAGS:+${CXXFLAGS} }-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"
fi
OUT_DIR="${REPO_DIR}/target/${TARGET}/${PROFILE}"

DIRTY=""
if [ -n "$(git -C "${REPO_DIR}" status --porcelain --untracked-files=no 2>/dev/null)" ]; then
    DIRTY=" (+ uncommitted changes)"
fi

echo "=================================================="
echo "Building VIctory on Linux via cargo-xwin"
echo "Repo:     ${REPO_DIR}"
echo "Commit:   $(git -C "${REPO_DIR}" log -1 --oneline)${DIRTY}"
echo "Profile:  ${PROFILE}"
echo "Features: ${FEATURES[*]:-none}"
echo "Target:   ${TARGET}"
echo "Cargo:    $(command -v cargo)"
echo "=================================================="

cd "${REPO_DIR}"
if [ "${CHECK}" -eq 1 ]; then
    # What .github/workflows/ci.yml runs before its tests: clippy with warnings as
    # errors, with default and with all features (the diagnostics-only code too).
    cargo xwin clippy --workspace --all-targets --locked --target "${TARGET}" "${CARGO_ARGS[@]}" -- -D warnings
    cargo xwin clippy --workspace --all-targets --locked --all-features --target "${TARGET}" "${CARGO_ARGS[@]}" -- -D warnings
    echo "check passed"
    exit 0
fi
if ! cargo xwin build "${PROFILE_ARGS[@]}" --target "${TARGET}" -p victory "${CARGO_ARGS[@]}"; then
    if [ "${MIMALLOC}" -eq 1 ]; then
        echo "HINT: if what failed is libmimalloc-sys (mimalloc's C++ part), build without it: add --no-mimalloc" >&2
    fi
    exit 1
fi

if [ ! -f "${OUT_DIR}/victory.exe" ]; then
    echo "ERROR: '${OUT_DIR}/victory.exe' not found after build." >&2
    exit 1
fi

if [ "${DEPLOY}" -eq 1 ]; then
    mkdir -p "${DST}"
    echo "Deploying ${PROFILE} build to ${DST}"
    # Keep the previous exe so a bad build can be rolled back.
    if [ -f "${DST}/victory.exe" ] && ! cmp -s "${OUT_DIR}/victory.exe" "${DST}/victory.exe"; then
        cp -f "${DST}/victory.exe" "${DST}/victory.exe.prev"
        echo "  previous victory.exe kept as victory.exe.prev"
    fi
    for f in victory.exe victory.pdb; do
        if [ -f "${OUT_DIR}/${f}" ]; then
            cp -f "${OUT_DIR}/${f}" "${DST}/${f}"
            echo "  copied ${f} ($(stat -c %s "${DST}/${f}") bytes)"
        fi
    done
    chmod +x "${DST}/victory.exe"
    echo "${PROFILE} (${FEATURES[*]:-no features}) $(git -C "${REPO_DIR}" log -1 --format=%h)${DIRTY} $(date -Is)" > "${DST}/victory.build"
    echo "  build note written to victory.build"
fi
