#!/usr/bin/env bash
# Installs what running VIctory on Linux needs, without root, into
# ~/.local/share/victory/tools (VICTORY_TOOLS):
#
#   wine/   Wine (Valve's Proton branch, Kron4ek's portable WoW64 build: no
#           32-bit system libraries needed)
#   vkd3d/  vkd3d-proton, Direct3D 12 on Vulkan
#   dxvk/   DXVK, for its dxgi.dll: the swap chain on vkd3d-proton's queue
#           (Wine's own dxgi.dll falls back to wined3d there and crashes)
#   d3dcompiler/d3dcompiler_47.dll
#           Microsoft's HLSL compiler (from Mozilla's fxc2 repository, as
#           winetricks takes it): Wine's own drops `[RootSignature]`, which
#           every compute shader of ours takes its root signature from
#   dxc/    Microsoft's DirectX shader compiler; its dxil.dll validates
#           translated shaders (`VICTORY_DXIL`, the Windows-target tests)
#
# and cargo-xwin, for scripts/linux/build.sh. Then makes the Wine prefix
# (scripts/linux/prefix.sh). The versions are pinned; change them here.
# Usage: scripts/linux/tools.sh [--force]
set -euo pipefail

WINE_TAG=proton-11.0-2
WINE_FILE=wine-proton-11.0-2-amd64-wow64.tar.xz
VKD3D_TAG=v3.1
VKD3D_FILE=vkd3d-proton-3.1.tar.zst
DXC_TAG=v1.9.2609
DXC_FILE=dxc_2026_09_29.zip
DXVK_TAG=v3.1.1
DXVK_FILE=dxvk-3.1.1.tar.gz
DXVK_SHA256=40565b4a724aadc4433fa4e010b4b23916d9b1f1baeee64e17186db94f54e608
D3DCOMPILER_URL=https://raw.githubusercontent.com/mozilla/fxc2/9aba9b11079303d5577e0e3eb455f4d00f3b5946/dll/d3dcompiler_47.dll
D3DCOMPILER_SHA256=4432bbd1a390874f3f0a503d45cc48d346abc3a8c0213c289f4b615bf0ee84f3

tools=${VICTORY_TOOLS:-$HOME/.local/share/victory/tools}
force=${1:-}
here=$(cd "$(dirname "$0")" && pwd)

fetch() { # <url> <file>
    echo "downloading $1"
    curl -fL --retry 3 -o "$2" "$1"
}

checked() { # <file> <sha256 or empty>
    [[ -z $2 ]] && return
    echo "$2  $1" | sha256sum -c --quiet - || { echo "$1: not the pinned file" >&2; exit 1; }
}

unpack() { # <name> <url> <archive kind> [<sha256>]
    local name=$1 url=$2 kind=$3 sum=${4:-}
    if [[ -d $tools/$name && $force != --force ]]; then
        echo "$name: already in $tools/$name"
        return
    fi
    local dl
    dl=$(mktemp -d)
    fetch "$url" "$dl/archive"
    checked "$dl/archive" "$sum"
    rm -rf "${tools:?}/$name"
    mkdir -p "$tools/$name"
    case $kind in
        xz) tar -xJf "$dl/archive" -C "$tools/$name" --strip-components=1 ;;
        gz) tar -xzf "$dl/archive" -C "$tools/$name" --strip-components=1 ;;
        zst) tar --zstd -xf "$dl/archive" -C "$tools/$name" --strip-components=1 ;;
        zip) unzip -q -o "$dl/archive" -d "$tools/$name" ;;
    esac
    rm -rf "$dl"
}

for tool in curl tar unzip zstd sha256sum; do
    command -v "$tool" >/dev/null || { echo "needs $tool" >&2; exit 1; }
done
mkdir -p "$tools"
unpack wine "https://github.com/Kron4ek/Wine-Builds/releases/download/$WINE_TAG/$WINE_FILE" xz
unpack vkd3d "https://github.com/HansKristian-Work/vkd3d-proton/releases/download/$VKD3D_TAG/$VKD3D_FILE" zst
unpack dxc "https://github.com/microsoft/DirectXShaderCompiler/releases/download/$DXC_TAG/$DXC_FILE" zip
unpack dxvk "https://github.com/doitsujin/dxvk/releases/download/$DXVK_TAG/$DXVK_FILE" gz "$DXVK_SHA256"
compiler=$tools/d3dcompiler/d3dcompiler_47.dll
if [[ ! -f $compiler || $force == --force ]]; then
    mkdir -p "$tools/d3dcompiler"
    fetch "$D3DCOMPILER_URL" "$compiler.part"
    checked "$compiler.part" "$D3DCOMPILER_SHA256"
    mv "$compiler.part" "$compiler"
else
    echo "d3dcompiler: already in $tools/d3dcompiler"
fi

if ! command -v cargo-xwin >/dev/null; then
    cargo install cargo-xwin --locked
fi

"$tools/wine/bin/wine" --version
VICTORY_WINE="$tools/wine/bin/wine" "$here/prefix.sh" "$tools/vkd3d" "$tools/dxvk" "$compiler"
echo "tools in $tools; scripts/play.sh and scripts/linux/prefix.sh find this Wine by themselves"
