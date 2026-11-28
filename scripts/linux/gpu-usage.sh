#!/usr/bin/env bash
# The GPU use of every process, from the kernel's own count (Linux's DRM
# client counters, `drm-engine-*` in /proc/<pid>/fdinfo: what intel_gpu_top
# and the desktops' monitors count per process), without root and outside
# the emulator: to check the run's `usage` lines against a count of no part
# of VIctory.
#
#   scripts/linux/gpu-usage.sh [seconds between lines, 2]
#
# A line every interval: each process that used the card, its busy share of
# each engine (`render` is where games draw and compute on Intel; `gfx` on
# AMD), busiest first. A client of the card is counted once even when it has
# several fds; a client first seen in a later look counts from there.
set -u
every=${1:-2}
look() {
    # pid client engine ns, for every DRM client fd of every process we can read.
    grep -H -E '^drm-(client-id|engine-[a-z-]+):' /proc/[0-9]*/fdinfo/* 2>/dev/null | awk -F: '
        { split($1, p, "/"); pid = p[3]; file = $1; key = $2; value = $3 + 0 }
        key == "drm-client-id" { client[file] = value; next }
        key ~ /^drm-engine-capacity-/ { next }
        { sub(/^drm-engine-/, "", key); if (file in client) print pid, client[file], key, value }' | sort -u
}
before=$(look)
t0=$(date +%s.%N)
while sleep "$every"; do
    after=$(look)
    t1=$(date +%s.%N)
    printf '%s\n--\n%s\n' "$before" "$after" | awk -v wall="$(echo "$t1 - $t0" | bc -l)" '
        $0 == "--" { second = 1; next }
        !second { was[$1 " " $2 " " $3] = $4; seen[$1 " " $2] = 1; next }
        ($1 " " $2) in seen { busy[$1, $3] += $4 - was[$1 " " $2 " " $3]; pids[$1] = 1; engines[$3] = 1 }
        END {
            for (pid in pids) {
                line = ""; top = 0
                for (e in engines) {
                    share = busy[pid, e] / (wall * 1e9) * 100
                    if (share >= 0.5) line = line sprintf(" %s %.0f%%", e, share)
                    if (share > top) top = share
                }
                if (line != "") {
                    comm = ""; getline comm < ("/proc/" pid "/comm"); close("/proc/" pid "/comm")
                    printf "%08.3f %s (%s):%s\n", top, comm, pid, line
                }
            }
        }' | sort -r | cut -d' ' -f2- | sed "s/^/$(date +%T) /"
    [[ -n $after ]] || echo "$(date +%T) no process has the card open"
    before=$after
    t0=$t1
done
