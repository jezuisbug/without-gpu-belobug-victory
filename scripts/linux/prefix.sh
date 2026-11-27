#!/usr/bin/env bash
# Sets up a Wine prefix for VIctory: Direct3D 12 through vkd3d-proton, which
# has what the translated shaders need (shader model 6.6, mesh shaders); Wine's
# own d3d12 (upstream vkd3d) does not. Not needed with Proton, which ships it.
# scripts/linux/tools.sh calls this with all three.
#
#   scripts/linux/prefix.sh <vkd3d-proton folder> [<dxvk folder> [<d3dcompiler_47.dll>]]
#
# The folders are unpacked releases:
#   https://github.com/HansKristian-Work/vkd3d-proton/releases (x64/d3d12.dll, x64/d3d12core.dll)
#   https://github.com/doitsujin/dxvk/releases (its x64/dxgi.dll instead of Wine's:
#     Wine's makes no swap chain on vkd3d-proton's queue)
# d3dcompiler_47.dll: Microsoft's, instead of Wine's, which drops the
#   `[RootSignature]` our compute shaders take their root signatures from.
# Prefix: WINEPREFIX (default ~/.local/share/victory/prefix). Wine: VICTORY_WINE (default: scripts/linux/tools.sh's, else wine).
set -euo pipefail

vkd3d=${1:-}
dxvk=${2:-}
compiler=${3:-}
if [[ -z $vkd3d || ! -f $vkd3d/x64/d3d12.dll ]]; then
    echo "usage: $0 <vkd3d-proton folder, with x64/d3d12.dll> [<dxvk folder>]" >&2
    exit 2
fi
if [[ -n $dxvk && ! -f $dxvk/x64/dxgi.dll ]]; then
    echo "$dxvk has no x64/dxgi.dll" >&2
    exit 2
fi
if [[ -n $compiler && ! -f $compiler ]]; then
    echo "no $compiler" >&2
    exit 2
fi
[[ -n $dxvk ]] || echo "note: no DXVK given: Wine's dxgi.dll makes no swap chain on vkd3d-proton (the title stops at its first frame)" >&2
[[ -n $compiler ]] || echo "note: no d3dcompiler_47.dll given: Wine's drops [RootSignature]; indirect draws are lost" >&2
tools_wine=${VICTORY_TOOLS:-$HOME/.local/share/victory/tools}/wine/bin/wine
[[ -x $tools_wine ]] || tools_wine=wine
wine=${VICTORY_WINE:-$tools_wine}
wine_path=$(command -v "$wine" || true)
[[ -n $wine_path ]] || { echo "No $wine: install Wine (or set VICTORY_WINE), or use Proton (docs/linux.md)" >&2; exit 1; }
wineserver="$(dirname "$wine_path")/wineserver"
command -v "$wineserver" >/dev/null || wineserver=wineserver
export WINEPREFIX=${WINEPREFIX:-$HOME/.local/share/victory/prefix}
export WINEDEBUG=-all
# (The wineserver started here must be of the kind the runs use.)
source "$(dirname "${BASH_SOURCE[0]}")/sync.sh"

echo "prefix  $WINEPREFIX"
mkdir -p "$WINEPREFIX"
"$wine" wineboot -u
"$wineserver" -w

system32="$WINEPREFIX/drive_c/windows/system32"
overrides=()
for dll in d3d12 d3d12core; do
    if [[ -f $vkd3d/x64/$dll.dll ]]; then
        install -m 644 "$vkd3d/x64/$dll.dll" "$system32/$dll.dll"
        overrides+=("$dll")
    fi
done
if [[ -n $dxvk ]]; then
    install -m 644 "$dxvk/x64/dxgi.dll" "$system32/dxgi.dll"
    overrides+=(dxgi)
fi
if [[ -n $compiler ]]; then
    install -m 644 "$compiler" "$system32/d3dcompiler_47.dll"
    overrides+=(d3dcompiler_47)
fi
for dll in "${overrides[@]}"; do
    "$wine" reg add 'HKEY_CURRENT_USER\Software\Wine\DllOverrides' /v "$dll" /d native /f >/dev/null
    echo "native  $dll.dll"
done
"$wineserver" -w
touch "$WINEPREFIX/.victory-prefix"
echo "ready: scripts/play.sh --exe <your copy's executable>"
