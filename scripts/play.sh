#!/usr/bin/env bash
# Linux twin of play.ps1: starts the title under Wine or Proton with the
# settings this fork is played with (docs/linux.md).
#
#   scripts/play.sh --exe <path of your own copy's executable> [options]
#
#   --safe          without the newer, faster ways (the first thing to try when something is wrong)
#   --ray-tracing   the title's own ray-traced indirect light: lit interiors, about a third slower
#   --fsr-4k P      PC FidelityFX 4.1.2 at 3840x2160, P quality, balanced or performance
#                   (AMD's amd_fidelityfx_upscaler_dx12.dll in VICTORY_FIDELITYFX_DIR; README.md)
#   --low-ram       for a PC whose GPU uses the RAM (an integrated one) and runs out of it:
#                   streamed textures capped at 512, title-memory windows cut on a 1 MiB grid
#                   from the asked address on (more copying, less RAM); docs/linux.md
#   --series-s      the Series S profile (`victory run --console series-s`): 1080p output,
#                   lighter on the card, a softer picture; the one for an integrated GPU
#   --build B       diag (the default, the build all measurements are of) or release
#   --set K=V       another setting, as many times as wanted: --set VICTORY_PANEL=1
#   --log FILE      everything the run prints (VIctory's log, Wine, vkd3d-proton, DXVK) added
#                   to the end of FILE, with a line at the start and end of each run, and
#                   nothing on the terminal; watch it with `tail -f FILE`
#   --tee           with --log: on the terminal too
#   --dry-run       print what would run, run nothing
#   --warm          instead of the title (no --exe needed): `victory warm --used`, the host pipelines earlier
#                   runs drew with made ahead, each in a process of its own (a driver's
#                   compiler that crashes or hangs costs that pipeline, not the run)
#
# Runs with, in this order:
#   VICTORY_PROTON=<a Proton folder>   that Proton (GE-Proton or Proton Experimental:
#                                      vkd3d-proton and DXVK are built in); its prefix is
#                                      VICTORY_PROTON_PREFIX (default ~/.local/share/victory/proton)
#   VICTORY_WINE=<wine binary>         else that Wine (default: scripts/linux/tools.sh's, else `wine`), with the prefix
#                                      WINEPREFIX (default ~/.local/share/victory/prefix),
#                                      set up by scripts/linux/prefix.sh
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
# What runs it, read before the other VICTORY_* settings are cleared below.
proton_dir=${VICTORY_PROTON:-}
proton_prefix=${VICTORY_PROTON_PREFIX:-$HOME/.local/share/victory/proton}
# (scripts/linux/tools.sh puts a Wine of its own in the tools folder)
tools_wine=${VICTORY_TOOLS:-$HOME/.local/share/victory/tools}/wine/bin/wine
[[ -x $tools_wine ]] || tools_wine=wine
wine=${VICTORY_WINE:-$tools_wine}
exe='' safe=0 rt=0 fsr='' console=series-x build=diag dry=0 log='' tee=0 warm=0 low_ram=0
more=()
while [[ $# -gt 0 ]]; do
    case $1 in
        --exe) exe=${2:?--exe needs a path}; shift 2 ;;
        --safe) safe=1; shift ;;
        --ray-tracing) rt=1; shift ;;
        --series-s) console=series-s; shift ;;
        --low-ram) low_ram=1; shift ;;
        --fsr-4k) fsr=${2:?--fsr-4k needs quality, balanced or performance}; shift 2 ;;
        --build) build=${2:?--build needs diag or release}; shift 2 ;;
        --set) more+=("${2:?--set needs KEY=VALUE}"); shift 2 ;;
        --log) log=${2:?--log needs a file}; shift 2 ;;
        --tee) tee=1; shift ;;
        --dry-run) dry=1; shift ;;
        --warm) warm=1; shift ;;
        -h|--help) sed -n '2,33p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
    esac
done
[[ -n $exe || $warm == 1 ]] || { echo "usage: $0 --exe <path> [--safe] [--ray-tracing] [--build diag|release] [--set K=V] [--log FILE [--tee]]" >&2; exit 2; }
[[ $tee == 0 || -n $log ]] || { echo "--tee goes with --log" >&2; exit 2; }
# Both named from the folder it was started in, before the cd below (a
# relative --exe was taken from the repository's folder).
[[ -z $exe ]] || exe=$(realpath -m -- "$exe")
[[ -z $log ]] || log=$(realpath -m -- "$log")
[[ $build == diag || $build == release ]] || { echo "--build is diag or release" >&2; exit 2; }
fsr=${fsr,,}
[[ -z $fsr || $fsr == quality || $fsr == balanced || $fsr == performance ]] ||
    { echo "--fsr-4k is quality, balanced or performance" >&2; exit 2; }

victory="$root/target/x86_64-pc-windows-msvc/$build/victory.exe"
[[ -f $victory ]] || { echo "No $victory. Build it first: scripts/linux/build.sh $build"; exit 1; }
[[ $warm == 1 || -f $exe ]] || { echo "No $exe."; exit 1; }

# A Unix path as Windows programs under Wine see it: Wine's Z: drive is /.
winpath() {
    local p
    p=$(realpath -m -- "$1")
    printf 'Z:%s' "${p//\//\\}"
}

# The same settings as play.ps1.
declare -A settings=(
    [VICTORY_TEXTURE_NO_WAIT]=1 [VICTORY_RELAY]=2 [VICTORY_WIDE_BACK]=1 [VICTORY_CARD_REHASH_RUNS]=1
    [VICTORY_JOIN_COPIES]=1 [VICTORY_INDIRECT_WINDOW]=1 [VICTORY_RELAY_COPY]=1 [VICTORY_CARD_STEPS]=2
    [VICTORY_INDIRECT_BATCH]=2 [VICTORY_MAP_THREADS]=1 [VICTORY_TITLE_PRIORITIES]=0 [VICTORY_CARD_AWAKE]=1
    [VICTORY_SHOW_AFTER]=1 [VICTORY_AMBIENT]=0.8 [VICTORY_D3D12_DRED]=light
    # The pipelines the title creates, written down for `--warm`.
    [VICTORY_PIPELINE_BOOK]=1
)
if [[ $safe == 1 ]]; then
    settings[VICTORY_UNDER_WIDE]=0; settings[VICTORY_LAND_ECHO]=0
else
    settings[VICTORY_THIN]=1; settings[VICTORY_JOIN_PARTS]=8; settings[VICTORY_UPLOAD_AHEAD]=1
fi
[[ $rt == 1 ]] && settings[VICTORY_BVH_BUILDER]=1
if [[ $low_ram == 1 ]]; then
    settings[VICTORY_TEXTURE_MAX]=512; settings[VICTORY_WINDOW_KB]=1024; settings[VICTORY_WINDOW_TAILS]=1
fi
[[ -n $fsr ]] && settings[VICTORY_FSR_4K]=$fsr
declare -A given=()
for kv in "${more[@]}"; do
    [[ $kv == *=* ]] || { echo "--set $kv: not KEY=VALUE" >&2; exit 2; }
    settings[${kv%%=*}]=${kv#*=}
    given[${kv%%=*}]=1
done

# Other settings left over in this shell go; where your files are stays,
# as Windows paths.
paths=(VICTORY_CONFIG VICTORY_GAME_DIR VICTORY_CACHE_DIR VICTORY_DATA_DIR VICTORY_FIDELITYFX_DIR)
discarded=()
while IFS='=' read -r name value; do
    [[ " ${paths[*]} " == *" $name "* ]] && continue
    # (Said when the run gets another value or none: as play.ps1.)
    [[ -n ${given[$name]:-} || ${settings[$name]-unset} == "$value" ]] || discarded+=("$name")
    unset "$name"
done < <(env | grep -E '^VICTORY_[A-Z0-9_]*=' || true)
[[ ${#discarded[@]} == 0 ]] ||
    echo "Discarded inherited values for $(IFS=,; echo "${discarded[*]}" | sed 's/,/, /g'). Use --set to pass them explicitly." >&2
for name in "${paths[@]}"; do
    value=${!name:-}
    [[ $value == /* ]] && export "$name=$(winpath "$value")"
done
for k in "${!settings[@]}"; do export "$k=${settings[$k]}"; done

# Wine and the drivers: quiet Wine logs, and a shader cache large enough for
# the title's pipelines (Mesa's default of 1 GiB is not).
export WINEDEBUG=${WINEDEBUG:--all}
export MESA_SHADER_CACHE_MAX_SIZE=${MESA_SHADER_CACHE_MAX_SIZE:-16G}
export DXVK_LOG_LEVEL=${DXVK_LOG_LEVEL:-warn} VKD3D_DEBUG=${VKD3D_DEBUG:-warn}
# DXVK writes its logs to the working folder unless told: to stderr only.
export DXVK_LOG_PATH=${DXVK_LOG_PATH:-none}
# vkd3d-proton keeps its pipeline cache in the working folder unless told.
export VKD3D_SHADER_CACHE_PATH=${VKD3D_SHADER_CACHE_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/victory/vkd3d}
[[ $dry == 1 ]] || mkdir -p "$VKD3D_SHADER_CACHE_PATH"

if [[ -n $proton_dir ]]; then
    proton="$proton_dir/proton"
    [[ -x $proton ]] || { echo "VICTORY_PROTON=$proton_dir has no proton script"; exit 1; }
    export STEAM_COMPAT_DATA_PATH=$proton_prefix
    # Proton wants a Steam folder; outside Steam an empty one does.
    export STEAM_COMPAT_CLIENT_INSTALL_PATH=${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$STEAM_COMPAT_DATA_PATH/steam}
    [[ $dry == 1 ]] || mkdir -p "$STEAM_COMPAT_DATA_PATH" "$STEAM_COMPAT_CLIENT_INSTALL_PATH"
    run=("$proton" run)
else
    command -v "$wine" >/dev/null || { echo "No $wine: install Wine, or set VICTORY_PROTON (docs/linux.md)"; exit 1; }
    export WINEPREFIX=${WINEPREFIX:-$HOME/.local/share/victory/prefix}
    [[ -f $WINEPREFIX/.victory-prefix ]] || echo "warning: $WINEPREFIX was not set up by scripts/linux/prefix.sh (no vkd3d-proton?)" >&2
    # Waits and events without a wineserver round trip each (sync.sh).
    source "$root/scripts/linux/sync.sh"
    [[ $victory_sync_kind == wineserver ]] && echo "note: Wine's waits go through the wineserver (WINEFSYNC=0); expect stutter" >&2
    run=("$wine")
fi

# victory.toml is looked for in the folder it starts in; name it outright, in
# case a launcher (Proton) starts it elsewhere.
cd "$root"
[[ -z ${VICTORY_CONFIG:-} && -f $root/victory.toml ]] && export VICTORY_CONFIG="$(winpath "$root/victory.toml")"
# The program by its Unix path (Wine and Proton take that); the title's path
# is read by victory.exe itself, so as Windows names it.
if [[ $warm == 1 ]]; then
    command=("${run[@]}" "$victory" warm --used)
else
    command=("${run[@]}" "$victory" run "$(winpath "$exe")" --execute --console "$console")
fi
# No colour codes in a file (VIctory's log honours NO_COLOR).
[[ -n $log ]] && export NO_COLOR=1
settings_now() { env | grep -E '^(VICTORY_|WINE|STEAM_COMPAT|MESA_|VKD3D|DXVK|NO_COLOR)' | sort; }
if [[ $dry == 1 ]]; then
    settings_now
    printf '%q ' "${command[@]}"; echo
    [[ -z $log ]] || echo "log: added to $log$([[ $tee == 1 ]] && echo ', and on the terminal')"
    exit 0
fi
[[ -n $log ]] || exec "${command[@]}"

# With --log: the run's stdout and stderr go to the end of the file. (Into a
# file, not a terminal, Wine no longer breaks VIctory's lines at the
# console's width.)
mkdir -p "$(dirname "$log")"
stamp() { date '+%F %T %z'; }
{
    echo "=== $(stamp) run started"
    echo "victory   $victory (built $(date -r "$victory" '+%F %T'))"
    echo "title     ${exe:-(none: victory warm --used)}"
    echo "with      ${run[*]}${victory_sync_kind:+ (waits: $victory_sync_kind)}"
    settings_now | sed 's/^/setting   /'
} >> "$log"
echo "logging to $log$([[ $tee == 1 ]] && echo ' (and here)')" >&2
# Ctrl+C stops the run (as before) and the end line is still written. A
# trap, not an ignored signal: ignoring it would pass on to the run.
interrupted=0
trap 'interrupted=1' INT
set +e
if [[ $tee == 1 ]]; then
    # (tee -i: it takes what the run prints after a Ctrl+C too.)
    "${command[@]}" 2>&1 | tee -ai "$log"
    status=${PIPESTATUS[0]}
else
    "${command[@]}" >> "$log" 2>&1
    status=$?
fi
set -e
trap - INT
how=''
[[ $interrupted == 0 ]] || how=', stopped with Ctrl+C'
echo "=== $(stamp) run ended with status $status$how" >> "$log"
echo "run ended with status $status$how; log: $log ($(du -h "$log" | cut -f1))" >&2
exit "$status"
