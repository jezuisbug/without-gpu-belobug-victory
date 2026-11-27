#!/usr/bin/env bash
# Builds victory.exe for Windows on Linux, to run under Wine or Proton
# (docs/linux.md). The same code as on Windows: VIctory runs the title through
# the Windows loader and passes host DLLs through, which Wine provides.
#
#   scripts/linux/build.sh [diag|release] [more cargo arguments]
#   scripts/linux/build.sh --tools-only   (only the LLVM links in target/linux-tools)
#
# diag (the default) is the build the measurements in README.md are of:
# release code with the `diagnostics` feature. The executable lands in
# target/x86_64-pc-windows-msvc/<profile>/victory.exe.
#
# Needs: the pinned Rust toolchain (rustup installs it from rust-toolchain.toml),
# cargo-xwin (`cargo install cargo-xwin --locked`), and LLVM's clang-cl and
# llvm-lib (Ubuntu/Debian: `sudo apt install clang llvm`). lld-link is taken
# from LLVM if installed, else from the Rust toolchain's own rust-lld.
# cargo-xwin downloads Microsoft's CRT and Windows SDK libraries once, into
# ~/.cache/cargo-xwin; using it means accepting Microsoft's license for them
# (https://go.microsoft.com/fwlink/?LinkId=2086102), as installing the MSVC
# build tools on Windows does.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
profile=${1:-diag}
[[ $# -gt 0 ]] && shift
case $profile in
    --tools-only) features=() ;;
    diag) features=(--features diagnostics) ;;
    release) features=() ;;
    *) echo "usage: $0 [diag|release] [cargo arguments]" >&2; exit 2 ;;
esac
target=x86_64-pc-windows-msvc

if ! command -v cargo-xwin >/dev/null; then
    echo "cargo-xwin is not installed: cargo install cargo-xwin --locked" >&2
    exit 1
fi

# LLVM tools under their plain names. Distributions often install only
# versioned ones (llvm-lib-21) or keep them in /usr/lib/llvm-N/bin.
tools="$root/target/linux-tools"
mkdir -p "$tools"
llvm_bin=$(ls -d /usr/lib/llvm-*/bin 2>/dev/null | sort -V | tail -1 || true)
search_path=$(printf '%s' "$PATH" | tr ':' '\n' | grep -v -x -F "$tools" | paste -sd: -)
find_tool() {
    local name=$1 found
    # Not in our own links: a shell that has them on its PATH (test-wine.sh,
    # or by hand) would link each to itself.
    local PATH
    PATH=$(printf '%s' "$search_path")
    found=$(command -v "$name" || true)
    [[ -z $found && -n $llvm_bin && -x $llvm_bin/$name ]] && found=$llvm_bin/$name
    if [[ -z $found ]]; then
        found=$(compgen -c "$name-" | grep -E "^$name-[0-9]+$" | sort -V | tail -1 || true)
        [[ -n $found ]] && found=$(command -v "$found")
    fi
    printf '%s' "$found"
}
for name in clang-cl llvm-lib; do
    found=$(find_tool "$name")
    if [[ -z $found ]]; then
        echo "$name not found: install LLVM and clang (Ubuntu/Debian: sudo apt install clang llvm)" >&2
        exit 1
    fi
    ln -sf "$found" "$tools/$name"
done
lld=$(find_tool lld-link)
if [[ -z $lld ]]; then
    # rust-lld is lld itself; named lld-link it links like MSVC's link.exe.
    lld="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"
    [[ -x $lld ]] || { echo "neither lld-link nor rust-lld found (sudo apt install lld)" >&2; exit 1; }
fi
ln -sf "$lld" "$tools/lld-link"
export PATH="$tools:$PATH"

# blake3 assembles its SIMD code with the compiler named here: clang-cl takes
# the GNU-syntax files, where MSVC's would need ml64.exe.
export CC_x86_64_pc_windows_msvc=clang-cl

cd "$root"
[[ $profile == --tools-only ]] && exit 0
cargo xwin build --locked --target "$target" --profile "$profile" -p victory "${features[@]}" "$@"
# Microsoft's HLSL compiler beside the executable (scripts/linux/tools.sh):
# Wine loads a DLL there before its own, in a Proton prefix too, whose
# d3dcompiler_47.dll drops the `[RootSignature]` our compute shaders use.
compiler=${VICTORY_TOOLS:-$HOME/.local/share/victory/tools}/d3dcompiler/d3dcompiler_47.dll
[[ -f $compiler ]] && install -m 644 "$compiler" "$root/target/$target/$profile/d3dcompiler_47.dll"
echo "built $root/target/$target/$profile/victory.exe"
