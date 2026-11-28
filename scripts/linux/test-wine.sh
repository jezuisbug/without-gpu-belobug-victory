#!/usr/bin/env bash
# Runs a crate's Windows-target tests under Wine with vkd3d-proton: the
# tests that need Direct3D 12 and dxil.dll (`VICTORY_DXIL`) run on this
# PC's GPU. Needs scripts/linux/tools.sh first.
# Usage: scripts/linux/test-wine.sh [crate (default victory-shader)] [--test <file>] [test filter and options]
#   --test <file>   the crate's integration test tests/<file>.rs instead of its own tests
# VICTORY_TEST_FEATURES=diagnostics builds the tests with those features (the
# code of diagnostics builds, such as host/crumbs.rs, has tests of its own).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
crate=${1:-victory-shader}
shift || true
which=(--lib)
if [[ ${1:-} == --test ]]; then
    [[ -n ${2:-} ]] || { echo "--test needs a test file name" >&2; exit 2; }
    which=(--test "$2")
    shift 2
fi
[[ -n ${VICTORY_TEST_FEATURES:-} ]] && which+=(--features "$VICTORY_TEST_FEATURES")
tools=${VICTORY_TOOLS:-$HOME/.local/share/victory/tools}
wine=${VICTORY_WINE:-$tools/wine/bin/wine}
[[ -x $wine ]] || { echo "no Wine at $wine: run scripts/linux/tools.sh" >&2; exit 1; }
"$root/scripts/linux/build.sh" --tools-only
links=$root/target/linux-tools
export PATH="$links:$PATH"
export CC_x86_64_pc_windows_msvc=clang-cl AR_x86_64_pc_windows_msvc=llvm-lib
cd "$root"
exe=$(cargo xwin test --locked -p "$crate" "${which[@]}" --no-run --target x86_64-pc-windows-msvc \
    --message-format json 2>/dev/null |
    python3 -c 'import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["profile"]["test"]:
        print(m["executable"])' | tail -1)
[[ -n $exe ]] || { echo "the tests did not build" >&2; exit 1; }
dxil=$tools/dxc/bin/x64/dxil.dll
export WINEPREFIX=${WINEPREFIX:-$HOME/.local/share/victory/prefix}
# The same waits as a run (and the same wineserver kind: they must agree).
source "$root/scripts/linux/sync.sh"
export WINEDEBUG=${WINEDEBUG:--all} VKD3D_DEBUG=${VKD3D_DEBUG:-err} DXVK_LOG_LEVEL=${DXVK_LOG_LEVEL:-warn}
# DXVK writes its logs to the working folder unless told: to stderr only.
export DXVK_LOG_PATH=${DXVK_LOG_PATH:-none}
# (vkd3d-proton keeps its pipeline cache in the working folder unless told)
export VKD3D_SHADER_CACHE_PATH=${VKD3D_SHADER_CACHE_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/victory/vkd3d-tests}
mkdir -p "$VKD3D_SHADER_CACHE_PATH"
# A crate's own tests make a DXGI factory each, hundreds in one process:
# with DXVK's dxgi.dll (a Vulkan instance a factory) Wine runs out and
# crashes after about 200. They present nothing, so Wine's own does there;
# the integration tests (--test, the platform's swap chain) keep DXVK's.
if [[ ${which[0]} == --lib && -z ${WINEDLLOVERRIDES:-} ]]; then
    export WINEDLLOVERRIDES="dxgi=b"
fi
# Wine has no software adapter (WARP): the tests written for it run on the GPU.
export VICTORY_WARP_TESTS_ON_HARDWARE=${VICTORY_WARP_TESTS_ON_HARDWARE:-1}
[[ -f $dxil ]] && export VICTORY_DXIL="Z:${dxil//\//\\}"
exec "$wine" "$exe" --test-threads=1 "$@"
