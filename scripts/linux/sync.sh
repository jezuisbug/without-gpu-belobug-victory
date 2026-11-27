# Sourced by the scripts that start Wine (play.sh, test-wine.sh, prefix.sh):
# how Wine's waits, events, mutexes and semaphores are done.
#
# Unset, every one is a round trip to the wineserver, one process for all
# threads. Measured under this Wine (wine-proton 11.0-2, 2026-11-26):
#   setting an event and polling it  8.2 us, with fsync 0.38 us
#   two threads handing an event     12 us,  with fsync 4.2 us
#   eight such pairs at once         194 ms, with fsync 44 ms (5,000 each)
# The title's waits and events, and the fences waited on through events,
# are of that kind.
#
# - ntsync (the kernel's NT primitives, /dev/ntsync, Linux 6.14+): this Wine's
#   wineserver uses it by itself when it can open the device. The module is
#   in the kernel but is loaded only by hand: `sudo modprobe ntsync`, and for
#   every boot `echo ntsync | sudo tee /etc/modules-load.d/ntsync.conf`.
# - Otherwise fsync (futexes, Linux 5.16+): WINEFSYNC=1, unless set already
#   (WINEFSYNC=0 turns it off).
#
# Every Wine of a prefix must agree: a program started with fsync fails on a
# wineserver started without it ("Failed to open fsync shared memory file").
# Hence one place for the choice. (Proton makes its own: fsync on.)
victory_sync() {
    if [[ -r /dev/ntsync && -w /dev/ntsync ]]; then
        victory_sync_kind=ntsync
    else
        export WINEFSYNC=${WINEFSYNC:-1}
        if [[ $WINEFSYNC == 1 ]]; then victory_sync_kind=fsync; else victory_sync_kind=wineserver; fi
    fi
}
victory_sync
