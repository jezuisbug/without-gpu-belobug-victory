# VIctory on Linux

VIctory runs on Linux the way it runs on Windows: the same `victory.exe`,
built from Linux and started under Wine or Proton, with vkd3d-proton turning
Direct3D 12 into Vulkan. This is not yet tested with a title on Linux. The
build, the scripts and the native tests are.

## Why Wine, and not a native port

The loader (docs/architecture.md) hands the title's image to the *Windows*
loader, which maps it, relocates it, gives it static TLS and registers its
unwind tables. Imports VIctory does not implement go to the host's own DLLs
(`kernel32`, `ws2_32`, `ucrtbase` and others), and the title's code calls into
them directly. On Linux, Wine is what provides all of that. A native port would
have to reimplement the PE loader and that API surface, which is Wine's job.
Upstream already has code paths for Wine (`xmem::on_wine`, the WARP and
vkd3d-proton notes in `victory-gpu`), from people who ran it under Proton.

## What the PC needs

`python3 scripts/linux/check.py` checks all of this and needs nothing else
installed:

- **CPU with AVX2** (the title is built for Zen 2).
- **A Vulkan GPU, best with `VK_EXT_mesh_shader`.** The title draws much of
  its world with mesh shaders. On a GPU without them VIctory emulates them
  with compute programs and plain draws ([mesh-emulation.md](mesh-emulation.md)),
  which is slower. Cards that have them: AMD RDNA 2 or newer on RADV (what
  this fork is tuned for), NVIDIA Turing or newer, Intel Arc. Integrated
  Intel UHD/Iris Xe graphics (11th to 14th generation Core) and AMD cards
  before RDNA 2 do not.
  Ray tracing (`--ray-tracing`) also needs `VK_KHR_ray_query`.
- **Memory:** the title keeps about 30 GB of private memory and 10.5 GB of
  VRAM (README.md), so 64 GB of RAM is recommended, as on Windows. An
  integrated GPU takes its memory from the same RAM; VIctory then lets go of its caches as the RAM runs low ("RAM on
  an integrated GPU" below).
- A current Wine with vkd3d-proton, or Proton (GE-Proton, Proton
  Experimental). Newer is better here, because VIctory uses recent memory APIs
  (placeholders, `MapViewOfFile3`). With `/dev/ntsync` in the kernel, recent
  Wine and Proton builds synchronise faster.

## Install the tools (no root needed)

```bash
scripts/linux/tools.sh
```

This puts the following into `~/.local/share/victory/tools`, at pinned
versions (the downloaded DLLs are checked against their SHA-256):

- a portable Wine (Valve's Proton branch, WoW64);
- vkd3d-proton;
- DXVK, for its `dxgi.dll`;
- Microsoft's `d3dcompiler_47.dll`, from Mozilla's fxc2 repository, the
  same file winetricks installs;
- Microsoft's DirectX shader compiler.

It also installs cargo-xwin and makes the Wine prefix.

Wine's own copies of the two DLLs do not work for VIctory:

- **Wine's `dxgi.dll` makes no swap chain on vkd3d-proton's queue.** It falls
  back to wined3d and crashes at the title's first frame (`wined3d.dll`,
  reading address 0, after `IWineDXGISwapChainFactory not implemented`).
- **Wine's `d3dcompiler_47.dll` drops `[RootSignature]`.** Every compute
  shader of ours takes its root signature from there, among them the
  indirect argument clamp. Without it, the indirect draws are lost (`the card
  is not kept awake ... 0x80004005` is the first sign).

`scripts/linux/test-wine.sh victory-gpu --test platform` checks both, and
`check.py` reads which DLLs the prefix overrides. `build.sh` also puts
`d3dcompiler_47.dll` beside `victory.exe`, so a Proton prefix gets it
too.
`scripts/play.sh` and `scripts/linux/prefix.sh` find this Wine without
`VICTORY_WINE`. `clang-cl` and `llvm-lib` must come from the system LLVM
(`sudo apt install clang llvm`). Versioned names such as `clang-cl-21` are
fine.

## Build

```bash
scripts/linux/build.sh                # diag build; `release` for the plain one
```

The executable is `target/x86_64-pc-windows-msvc/diag/victory.exe`. cargo-xwin
downloads Microsoft's CRT and Windows SDK libraries on first use (accepting
Microsoft's license for them, as installing the MSVC build tools on Windows
does). `lld-link` comes from LLVM if it is installed, otherwise from the Rust
toolchain's `rust-lld`. `blake3` gets `clang-cl` and so uses its GNU-syntax
assembly; MSVC's would need `ml64.exe`.

## Run

Copy `victory.example.toml` to `victory.toml` and point it at your files. Linux
paths work (`game_dir = '/home/you/victory-data/game'`), as do Wine's
(`'Z:\home\you\...'`). As on Windows, every path must be outside this folder.

**With Proton** (vkd3d-proton and DXVK built in):

```bash
VICTORY_PROTON=~/.steam/steam/compatibilitytools.d/<a Proton folder> \
    scripts/play.sh --exe <path of your own copy's executable>
```

Its prefix is `~/.local/share/victory/proton` (`VICTORY_PROTON_PREFIX`).

**With Wine:** make a prefix with vkd3d-proton once. Wine's own `d3d12` lacks
shader model 6.6 and mesh shaders.

```bash
scripts/linux/prefix.sh <unpacked vkd3d-proton release> [<unpacked DXVK release>]
scripts/play.sh --exe <path of your own copy's executable>
```

The prefix is `WINEPREFIX` (default `~/.local/share/victory/prefix`), and the
Wine binary is `VICTORY_WINE` (default `wine`).

`scripts/play.sh` takes the options of `play.ps1` (`--safe`, `--ray-tracing`,
`--fsr-4k quality|balanced|performance`, `--build`, `--set KEY=VALUE`) and sets
the same switches. Like `play.ps1`, it names the `VICTORY_*` values left in the
shell that it drops (pass them with `--set`).

**The machine picks the console and the memory settings.** `victory run`
reads the machine before the title starts (`crates/victory-gpu/src/profile.rs`):
the adapter the host device will be made on, Vulkan's devices, the processor
and the memory. The log's first lines say what it found and each choice with
its reason (`machine ...`). `victory profile` gathers the same, plus what
Direct3D 12 says the adapter can do (a device of its own), and writes it to
`machine-profile.json` in the cache folder (`--json` prints it):

```bash
WINEPREFIX=~/.local/share/victory/prefix ~/.local/share/victory/tools/wine/bin/wine \
    target/x86_64-pc-windows-msvc/diag/victory.exe profile
```

| the host GPU | console (`--console auto`, the default) | settings, where none is given | measured |
|---|---|---|---|
| integrated (its memory is the PC's; Vulkan's device type under Wine) | Series S | `VICTORY_TEXTURE_MAX=512`, `VICTORY_WINDOW_KB=1024`, `VICTORY_WINDOW_TAILS=1`, `VICTORY_CARD_AWAKE=0` | yes: runs 6 to 11 on this Intel UHD; the awake thread below |
| a card of its own with under 10 GiB | Series S | `VICTORY_CARD_AWAKE=1` (the cap on streamed textures follows the card's budget already) | the console no; the awake thread on the 7900 XTX |
| a card of its own with 10 GiB or more | Series X | `VICTORY_CARD_AWAKE=1`: this fork's settings, tuned on a 7900 XTX | yes: Series S was not worth it there (docs/findings.md) |
| a card of its own, under 20 GiB of memory for the run (the PC's, or `--ram-limit`) | as above | `VICTORY_WINDOW_KB=1024`, `VICTORY_WINDOW_TAILS=1` | no |

What was not measured is only said ("would take ...") unless
`--set VICTORY_PROFILE=all`; `--set VICTORY_PROFILE=0` picks nothing (Series X,
the settings as they are). So on this PC's Intel UHD `--series-s --low-ram`
is no longer needed. `--series-s` and `--series-x` choose the console outright
(1080p output for Series S, about 5 ms faster on the 7900 XTX), `--low-ram`
sets its three values whatever the GPU, and `--set` overrides any of them.
The shared-memory rules (`host/shared.rs`) take the device type from the same
profile, where its adapter is the device's. `--fsr-4k` needs AMD's
`amd_fidelityfx_upscaler_dx12.dll` in `VICTORY_FIDELITYFX_DIR` (README.md) and
an AMD card that runs FSR 4; on an Intel GPU it cannot. It also sets
`MESA_SHADER_CACHE_MAX_SIZE=16G`, since Mesa's 1 GiB default is too small for
the title's pipelines. `--dry-run` prints the environment and the command
without running anything. Caches and saves default to `%LOCALAPPDATA%\victory`
inside the prefix; set `VICTORY_CACHE_DIR` and `VICTORY_DATA_DIR` (Linux paths
are fine) to keep them elsewhere.

To keep a run's log, `--log FILE`:

- Everything the run prints is added to the end of FILE: VIctory's log,
  Wine, vkd3d-proton and DXVK. Each run gets a line at its start (the build,
  the title's path, the settings) and one at its end (the exit status, and
  whether Ctrl+C stopped it).
- Nothing goes to the terminal: follow the file with `tail -f FILE`, or add
  `--tee` to see it on the terminal as well.
- A plain `>> FILE` gets only standard output. The log is on standard error,
  and on a terminal Wine breaks its lines at the console's width.

```bash
scripts/play.sh --exe <path of your own copy's executable> --log logs.log
```

## Native Linux builds

The platform-level crates build and test natively: `cargo test --workspace`
runs the shader translator, the texture and audio formats, the PE reader and
the replay tests. `victory inspect`, `census` and `translate` work natively too.
`translate --validate` and `--pipelines` need `dxil.dll` and D3D12, so they say
so and stop. `victory run` exists only in the Windows build. Tests that need
Windows (reading the test executable as a PE image, Windows paths, host
dialogs) are compiled only there.

## Tests on this PC's GPU

```bash
scripts/linux/test-wine.sh victory-shader              # all of the translator's tests
scripts/linux/test-wine.sh victory-shader mesh_emu     # a filter, as for cargo test
```

`--test <file>` runs an integration test instead, such as `victory-gpu
--test platform`.

This builds the Windows-target tests and runs them under Wine. Direct3D 12
goes to vkd3d-proton and the GPU, and `dxil.dll` validates the translated
shaders. The script also sets two things:

- Tests written for WARP, which Wine does not have, run on the GPU
  (`VICTORY_WARP_TESTS_ON_HARDWARE=1`).
- A crate's own tests use Wine's `dxgi.dll` (`WINEDLLOVERRIDES=dxgi=b`). They
  make a DXGI factory each, and with DXVK's (a Vulkan instance per factory)
  the process crashed after about 200 tests. They present nothing. The
  integration tests (`--test`) keep DXVK's.

Results on an Intel UHD (Alder Lake) GPU (2026-11-26):

- `victory-shader`: all 288 pass. The run skips the half of
  `stub_pipeline_is_created` that expects the runtime to refuse an unsigned
  shader, because vkd3d-proton checks no signatures.
- `victory-gpu`: 330 of 331 pass. Five of the six earlier failures were
  bugs under Wine, fixed ("Stutter under Wine" below). The one left,
  `views_are_made_beside_the_heap_and_copied_in`, compares the bytes behind
  two descriptor handles. Their layout is the driver's: under vkd3d-proton
  a shader-visible slot reads as zeros. The views themselves are copied
  with `CopyDescriptorsSimple`, and no other code reads those bytes.
- `victory-hle`: all 152 pass.
  - Wine's `ws2_32.dll` has no `WSAConnectByList` and no `GetAddrInfoExA`.
    Their overrides called the host's through `host!`, which stops the run
    when the host lacks the function. They now fail the call instead: the
    first with `WSAEOPNOTSUPP`, the second with "not found" (`host_maybe!`).
    Every other `host!` function is in Wine's DLLs (checked with `winedump`).
  - Under Wine, `a_kept_blob_past_the_link_limit_is_copied` skips its
    NTFS-only half: a Linux folder allows far more than 1,024 links to a
    file.
- `victory-core`, `victory-formats`, `victory-game`, `victory-loader`,
  `victory-pe` and `victory-pipeline` all pass.

### Intel's integrated GPUs

- **Wave width.** They pick each compute program's wave width, at 8, 16 or 32
  lanes. Programs with wave operations are given `WaveSize(32)` there
  (`set_host_min_wave`; docs/mesh-emulation.md).
- **No doubles** (no `DoublePrecisionFloatShaderOps`). The only doubles
  translated programs use are the console's whole-wave `v_add_f64` sums,
  which are then made from 32- and 64-bit integers (`soft_f64.rs`,
  `set_host_doubles`):
  - each lane's double goes on the grid of the wave's largest exponent,
    with three guard bits, the lowest one sticky;
  - 32-bit wave sums add it up in three pieces;
  - the total is rounded once, to nearest even.

  Two doubles add correctly rounded. A wave's sum is the exact sum rounded
  once, where the console's tree of adds rounds after each add, so the two
  can differ in the last bit. `whole_wave_f64_sum_and_cvt_f32_f64` checks 19
  cases on the GPU, with lanes of different exponents and signs.
  `VICTORY_SOFT_DOUBLES=1` uses the integer form on any GPU, to compare.
- **No barycentrics.** Mesa 26.0 does not give these GPUs
  `VK_KHR_fragment_shader_barycentric`. vkd3d-proton refuses every pipeline
  whose pixel shader reads them ("Attempting to use barycentrics ... not
  supported", returned as `E_INVALIDARG`). The translator needs them where
  a console pixel shader reads its i and j itself, or an attribute at each
  vertex (`SV_Barycentrics`, `GetAttributeAtVertex`).

  The fallback (`emit/bary.rs`, 2026-11-26) works so: on a host without
  `BarycentricsSupported`, such a pixel shader reads inputs of its own
  instead.
  - `VICTORYBARY`: the weights, interpolated in the mode they were read in.
  - `VICTORYV1_<name>` and `VICTORYV2_<name>`: vertex 1's and 2's values,
    constant. Vertex 0 is the flat input itself.

  The stage before writes them:
  - For vertex and pixel shaders, a geometry shader of ours
    (`barycentric_gs`) does it. It passes the vertex shader's outputs on,
    and adds (1, 0, 0), (0, 1, 0), (0, 0, 1) at the three vertices and the
    other vertices' values.
  - For an emulated mesh program, its vertex shader does it, as it knows
    the corner it draws.

  Both are exact, not an estimate. The GPU tests draw them on this Intel
  GPU: `first_half_values_render_on_hardware_and_warp` and
  `emulated_triangles_feed_the_barycentrics_fallback`.

  It has limits:
  - It covers triangles only. Points and lines with such a pixel shader are
    still refused, and so is a native mesh pipeline (on a host with mesh
    shaders but without barycentrics, `VICTORY_MESH_EMULATION=1`).
  - The copies take registers: a pixel shader past 32 of them is refused.

  `VICTORY_BARYCENTRICS=0` uses the fallback on any GPU, to compare.
- **Pipelines the driver cannot compile.** The driver refuses some
  pipelines with `VK_ERROR_UNKNOWN` (`VkResult -13`). vkd3d-proton
  reports this as `E_FAIL` for compute pipelines and as `E_OUTOFMEMORY` for
  graphics ones, so an "Out of memory" there is not about memory. Their
  draws and dispatches are dropped, as for any pipeline the host refuses.
  One cause is found and fixed (2026-11-26, translator version 2): a
  program with more than one `ret`, one of them on a loop's way out.
  dxil-spirv then gave the loop a merge block nothing reaches, and Mesa's
  SPIR-V parser (every Mesa driver, RADV too) refused the result with
  "Unrecognized branch". The translator now gives every program one return
  block, as DXC does (`Module::unify_returns`); the upstream test
  `a_first_lane_read_of_a_wave_alike_sum_under_a_wave_alike_loop` shows
  it. To tell whether a refused pipeline failed there, set
  `MESA_SPIRV_FAIL_DUMP_PATH=<folder>`: Mesa writes each program its
  parser refused into it.
- **dxil-spirv can crash.** vkd3d-proton turns DXIL into SPIR-V with
  dxil-spirv. Its control-flow structurizer can stop the process on some
  programs: a null read under `CreateComputePipelineState`, in the code
  that makes its `.impossible-ladder` blocks. vkd3d-proton 3.1, the newest,
  does it. Ladder blocks are what it makes for loops with several ways
  out, so the single return block may have removed this too; that is not
  verified. On the pipeline workers such a null read is now caught
  (`VICTORY_COMPILER_GUARD`, from the Belobug fork): the pipeline is left
  out, named in `warm-bad.txt` beside the pipeline library, and the run
  goes on. The same goes for `abort()` (an assertion, an unhandled C++
  exception, memory that ran out) in ucrt, which `d3d12core.dll` uses.
  And for a crash in the driver itself, on the Linux side: winevulkan
  then ends the process with `ExitProcess(3)`, which says "Exception ...
  in Unix call" only when `WINEDEBUG` shows errors. Two runs on this
  Intel iGPU (Mesa's ANV) ended so, both making the same compute pipeline.
  winevulkan's import of `ExitProcess` is pointed at the guard. Inside a
  compile on a worker, the pipeline is left out and named in
  `warm-bad.txt`, and the next run does not make it. Anywhere else the
  log says "winevulkan ends the process" and the run ends as before. The
  driver may still hold a lock of its own from the call that failed; if
  later compiles hang, the next run starts without that pipeline.

### How a run ended

The shell's status is the low byte of the process's exit code. Measured
under this Wine (`crash::tests::an_abort_says_who_called_it`):
- 5: an access violation (0xC0000005).
- 9: a fail-fast (0xC0000409). ucrt's `abort()` ends so once a
  `SIGABRT` handler has returned, as ours does.
- 3: `abort()` with no handler (ucrt's, before ours is set), msvcrt.dll's
  `abort()` (Wine's own DLLs use that runtime), or an exit with code 3
  (`_exit`, `ExitProcess`).

Each of these leaves a line in the log:
- An exception: the crash report ("first-chance exception",
  "unhandled exception").
- `abort()` in either runtime: "victory: abort() in the C runtime (ucrt
  or msvcrt.dll) on thread ...", with the chain of callers as
  `module+offset`.
- An exit the title asks for: "title exits", "title exits at once
  (_exit)", "title ends the process (ExitProcess)", "title terminates the
  process", "title fails fast", "title ends with a fatal message".

- Any end in user mode, whoever asks for it (a host DLL, a runtime
  whose `SIGABRT` handler was put back to the default, the system for an
  exception no one handled): "victory: the process ends with code N
  through ...", once, with the callers. It comes from
  `ntdll!NtTerminateProcess`, where every end passes
  (`crates/victory-loader/src/ending.rs`; `VICTORY_REPORT_END=0`: not
  done).

If none of these lines appears, the end came from the Linux side of Wine
or from outside the process.

### The first run of a scene, and a lost card on an Intel iGPU

The first time a scene is drawn, its pipelines are made while it plays.
On this Intel iGPU that is about 1,400 at once after the opening screens,
and the draws whose pipeline is not ready are left out: the picture stays
black for a while, at about 1 fps. `scripts/play.sh` writes down the
pipelines the title creates (`VICTORY_PIPELINE_BOOK=1`). After such a run,
`scripts/play.sh --warm` makes them ahead, each in a process
of its own, so a driver's compiler that crashes or hangs costs that one
pipeline. The next run then finds them in the driver's cache.

The kernel's i915 driver resets the card when one piece of work cannot be
preempted for `preempt_timeout_ms` (7.5 s here). The log then shows
`VK_ERROR_DEVICE_LOST`, and the kernel's log shows `GPU HANG ... context
reset`. The run ends with status 5 (0x887A0005). VIctory's log names the
card's limit when the device is made ("the Linux kernel resets the card
..."), and the report of a device removal repeats it. Work that is only slow
on a small iGPU gets more time with, until the next boot:

```bash
echo 30000 | sudo tee /sys/class/drm/card*/engine/rcs0/preempt_timeout_ms
```

Runs on 2026-11-27 lost the card the same way with 30 s. Each time it
was in a small compute dispatch entering the world: 2 groups of 256
threads, and before that 27 of 512. The kernel's record
(`sudo cat /sys/class/drm/card1/error`) showed the command streamer
waiting for that dispatch to end. Work that never ends, in a group that
small, is most likely a group barrier some thread never reaches. On the
console, a wave that ended is not waited for; on Intel, as on NVIDIA, the
group waits for ever. So on any host that is not AMD RDNA hardware, the
title's barriers now wait only where every thread is sure to reach them
(`VICTORY_GROUP_SYNC=1`). `--set VICTORY_GROUP_SYNC=2` brings back every
wait. `=0` drops every wait for one run, which tells whether a barrier is
what stops the card. Any of these makes the shaders translate anew.
Reading the record clears it (`echo 1 | sudo tee .../error`): the kernel
keeps only the first.

The iGPU also draws the desktop: while one piece of work runs that long,
the whole screen stands still. A shader that never ends still loses the
card, only later.

A run on 2026-11-27 drew nothing at all, and the GPU stayed idle: five
of the eight pipeline workers ended in the first seconds with "thread
'victory-pipelines-N' has overflowed its stack". The pipelines they were
making stayed waiting, no worker took their place, and after a while no
pipeline was finished at all. The overflow is in vkd3d-proton 3.1's
dxil-spirv (`d3d12core.dll`). Its routine that looks for a common
dominator calls itself again for ever on some of our compute shaders.
The same address was 8,000 levels deep in a stack of 1 MiB, and a stack
of 256 MiB overflowed too. Upstream dxil-spirv rewrote these recursive
walks in November 2026, after 3.1. Now:
- The guard takes a stack overflow on a worker as it takes a crash. The
  pipeline is left out and named in `warm-bad.txt`, another worker takes
  the place, and the run goes on.
- Workers have stacks of 8 MiB, for walks that are deep but end.
- `victory warm` makes pipelines on a stack of the same size. An
  overflow ends that process at once with 0xC00000FD (status 253; "the
  compiler ran out of stack"). Under Wine the process used to stay alive
  with that thread gone, and warm called it "hung for 180 s".
- Mesa's compiler can also take memory without end on a pipeline. One
  went past 23 GB in 50 s, all inside `libvulkan_intel.so` under
  `vkCreateComputePipelines`, and the system stopped warm. Each warm
  process may now hold a sixth of the RAM (2 to 8 GiB; `VICTORY_WARM_MB`
  sets it). Above that the process is ended and its pipeline named in
  `warm-bad.txt`. The number of processes at once also follows the free
  memory.

A run skips the pipelines in `warm-bad.txt`, so running `--warm` before
the title keeps such pipelines out of the title's process too. Each line
names the translator and driver it failed under (`victory warm`'s
fingerprint; lines written before translator version 3 name none). After
a change of either, warm tries the pipeline again in a process of its own
and writes down what came of it. A run keeps leaving it out until warm
has made it under the new fingerprint.

What dxil-spirv recursed on was ours (found 2026-11-27, fixed in
translator version 3). Every translated loop counts its iterations
(`LOOP_LIMIT`). A loop the console closes with a plain jump back
(`while (true) { ...; if (x) break; }`) tested the count on that jump and
sent lanes past the limit to the program's end. That was a branch out of
the loop and out of every loop around it, into one block that all such
loops shared (18 loops in a compute shader of 122 blocks). Now the loop's
own way out, where one ends every iteration, also takes lanes past the
limit, as a loop closed by a conditional branch already did; they go on
after the loop instead of ending (`limit_exits` in `lower.rs`). A loop
without such a way out keeps the old test. Measured on this Intel UHD
under Wine, compiling the compute pipelines of `warm-bad.txt` one at a
time with `victory translate --pipelines` (45 s each at most):

| 113 compute pipelines of `warm-bad.txt` | version 2 | version 3 |
|---|---|---|
| dxil-spirv out of stack | 74 | 1 |
| the compile crashed the process (3: Mesa, via winevulkan; 5: an access violation) | 29 | 0 |
| made | 0 | 31 |
| still compiling in Mesa after 45 s | 10 | 81 |

Of 185 compute pipelines warm had made, 181 are made now (179 before,
with 3 the driver used to refuse now among them); 2 took more than 45 s
(one took 43 s before). The one overflow left is the title's
own: an inner loop whose way out leaves the outer loop too.

Most of what is left is Mesa's Intel compiler, not dxil-spirv: it
finishes its NIR passes, then works on the SIMD32 code without end (three
of them ran 7 minutes). These programs need waves of 32 (they read the
console's lane masks as data), and a SIMD32 program has half the
registers a lane. One that did finish, in 53 s, had 157,383 instructions
with 5,924 spills and 11,312 fills (`INTEL_DEBUG=cs`). `victory warm`
stops each after 180 s and writes it down; a run then leaves it out.

### Which command a lost card was on (`--crumbs`)

vkd3d-proton gives no device-removed data, and its releases are built
without its own breadcrumbs, so a GPU HANG said only "device-removed data;
none". The kernel's error state names the work only with root
(`sudo cat /sys/class/drm/card1/error`, kept until the next hang or until
cleared with `echo 1 | sudo tee /sys/class/drm/card1/error`).

Run 11 (2026-11-28 06:40, Series S, `--low-ram`, the memory limit at
24,253 MiB) got past world entry, where run 10 had run the PC out of
memory. The limit held: 20.3 GB at the peak. Of the mesh records' card
buffers, 798 had been made for 414 MB, where run 10 made 733 for 6,814 MB.
Then the frames went to 0.3 fps (3 s each, 4,099 draws). After 09:42:41
nothing more was logged, and at 09:43:08 i915 said `GPU HANG ... in
title-main ... context reset` (with a "Fence expiration time out" at
09:43:01). The run ended with status 5.

`scripts/play.sh --crumbs` (`VICTORY_CRUMBS=1`, diag build) names that
command:

- Before each command a host list notes (the title's draws, dispatches,
  mesh dispatches, indirect executions, copies), the list writes two words
  into memory the PC reads: its number and the command's place. It uses
  `WriteBufferImmediate` with `MARKER_OUT`, which writes only once all
  earlier work is done (`vkCmdWriteBufferMarkerAMD`, which Mesa's ANV has).
  When the list closes, it writes its end.
- When the card has stayed on one command for 3 s, the log says "the card
  has been on one command for ..." with that command's text: its pipeline,
  sizes and targets, the three before it and the next one. The report of
  the device removal repeats it ("crumbs (VICTORY_CRUMBS): ...").
- Tested on this Intel UHD: between two marks, 24 copies of 128 MiB kept
  the first mark there for 251 ms.
- The cost: every noted command waits for the one before it. On a
  loading screen that is nothing; in the world, with thousands of draws a
  frame, it is slower. Run 12 also spent 17 s a frame (all threads)
  writing each draw's whole text; a draw's note now says only its kind and
  pipeline when the crumbs are on without `VICTORY_D3D12_DRED=1` (a
  dispatch keeps the whole text).

Run 12 (2026-11-28 07:39, the same settings, now chosen by the machine
profile, plus `--crumbs`) named it: 17 s after world entry the card stood
for 3 s, and then until the kernel reset it, in the last command of a list,
`dispatch 32x1x1 [compute a1bf269d5b19f025]`. Its loops run as many
times as a count it reads from a buffer of 1 KiB says, and for a dispatch
of 32 groups the card should be done in well under a millisecond; to stand
there seconds the count must have been garbage, so that the loops ran to
the translation's limit (2^20 iterations a loop, `lower.rs` `LOOP_LIMIT`).
That is a reading of the program, not a measurement: what wrote the count
is not known yet; 222 of the run's compute pipelines were left out (`warm-bad.txt`,
Mesa's compiler not done in 180 s) and three were refused for asking for
waves of 64 (this card has 8 to 32).

**A pipeline the card hung in is left out in the runs after**
(`card-hung.txt` beside the pipeline library, its shaders and why, a line
each). With the crumbs on, a run whose card the kernel resets while it
stood 3 s or more on one noted command writes that command's pipeline
there; later runs on this machine do not make it, and its draws or
dispatches are dropped instead of the run ending. A wrong picture where
that pass was, rather than no picture. `VICTORY_CARD_HUNG=0` makes them all
again; deleting the file forgets them. Run 12's line was written by hand
from its log.

### What the run uses: the usage line

Every 5 s the log has a line `usage, the last 5 s: CPU ...; GPU ...; disk
...; RAM ...` (`crates/victory-gpu/src/usage.rs`; `VICTORY_USAGE_SECONDS`,
`0`: none), and the window's title shows the GPU and CPU shares:

- CPU: this run's threads (`400 %` is four threads' worth, of `1200 %` on
  12 threads) and the whole PC.
- GPU: the kernel's own count of this process's work on each engine of the
  card (`render`, `copy`, `video`), the card's clock now and its highest,
  and the memory the card holds for it. It is the count `intel_gpu_top`
  and the desktops' monitors show per process (Linux's DRM client
  counters, `drm-engine-*` in `/proc/<pid>/fdinfo`).
- Disk: what this run read from and wrote to the disk, and the busiest
  disk's MB/s and the share of the time it was busy.
- RAM: this run's resident memory, the PC's free memory, and the run's
  limit.

Under Wine `/proc/self` is the wineserver's (it opens the files: its
`status` says `Name: wineserver`), so the run finds its own Linux process
by a thread name of its own, which Wine gives to the Linux thread.

The frame line's field that said "on the GPU" was the time the submitting
thread stood waiting for the card. With submissions sent ahead that is
0.0 whether the card works or not; it now says "waiting for the card".

**Wine does use this GPU.** `victory.exe profile --gpu-check` sends a
compute loop through Direct3D 12 for two seconds (vkd3d-proton, then
winevulkan, Mesa's ANV and the kernel's i915) and prints what the kernel
counted for the process. On this Intel UHD, 2026-11-28: idle `render 0 %`;
with the loop, `render 100 %`, the card at 1,150 of 1,200 MHz. When the
usage line shows little GPU in a run, the card is not being given work:
the menus draw 4 to 11 things a frame, and in the world the CPU side is the
wall (run 12: our recording threads 40 s a frame over 8 threads).

To check the line against a count of no part of VIctory,
`scripts/linux/gpu-usage.sh [seconds]` prints every process's share of
each engine from the same kernel counters, without root. With
`victory.exe profile --gpu-check` running beside it, it showed the Wine
process at `render 99%` (2026-11-28). GNOME's Resources 1.10 showed 0 % in
run 14's menus while the line said 9 to 58 %; why it leaves the Wine
process out is not known.

### Compute programs Mesa's Intel compiler does not finish

Run 14 (2026-11-28 09:02) reached the world and ran 70 s without a hang,
but 222 compute pipelines were left out (`warm-bad.txt`), 210 of them
because the driver's compiler did not finish in 180 s. One of them, made
alone (`victory warm --these <key>`, which now takes a pipeline's key):

- dxil-spirv turned its DXIL (343 KB) into SPIR-V (1.1 MB) in 0.1 s
  (`VKD3D_SHADER_DUMP_PATH` wrote both).
- Mesa's compiler then stood in its register allocator. Stacks under gdb,
  with Mesa's debug symbols (`mesa-vulkan-drivers-dbgsym` from
  ddebs.ubuntu.com; debuginfod.ubuntu.com cut the download at about 4 MB):
  `brw_reg_alloc::assign_regs` → `spill_reg` / `ra_allocate`, spilling
  366 values by 40 s and 2,930 by 80 s, rebuilding the interference graph
  after each round.
- The program runs in 32 lanes (`api_subgroup_size` 32: it depends on the
  console's lanes, so the translation gives it `WaveSize(32)` even without
  the `Shader::finish` rule), a group of 32×1×1, 65,258 virtual registers
  in 6,116 blocks. In SIMD32 a 32-bit value takes 4 of Xe-LP's 128
  registers: about 30 live values a lane.
- Mesa's `shader_spilling_rate` (a driconf option, also read from the
  environment) at 1, the fastest, still did not finish in 400 s.

The console program behind it has about 18,000 instructions, uses v0 to
v145 and s0 to s104, and runs one 32-thread wave per group, without LDS.
321 programs are left out this way on this machine, one pipeline each;
their containers are 2 to 79 KB (median 61 KB).

`VICTORY_REGS_IN_LDS` (off by default; in the translation's key only when
set) keeps the
console's registers in group memory, one 32-bit slot per register and
thread. Each instruction stores what it wrote. A value read more than 8
instructions after it was written is loaded again. `1` does this for the
VGPRs, `2` also for s0 to s105 that never hold a lane mask, where they fit
in 32 KiB. The translator's tests pass with it on (321 under Wine,
including those that run compute programs on the GPU and check the
results). Measured on the program above, under gdb:

| | values in the program | spilled at 60 s | at 120 s |
|---|---|---|---|
| off | 65,258 | 367 | 2,930 (at 80 s) |
| `1` | 77,966 | 54 | 1,744 |
| `2` | 82,249 | 1 | 733 |
| `2`, store at each write | 88,519 | 0 | 0, still in its first allocation that may spill |

None finished in 400 s. Mesa's final NIR (`INTEL_DEBUG=cs`) shows why: a
SIMD32 program on Xe-LP has room for about 32 live 32-bit values, so
some spilling is certain (one sampling with its 64-bit addresses comes
near that). Each round of Mesa's allocator over a program of 80,000
values and 7,000 blocks takes minutes. The blocks come from the
translation's guarded memory accesses: about 1,800 joins of "the loaded
value, or 0", each access 2 or 3 blocks with its bounds tests.

What is left to try: fewer values and blocks in the translation (the
guards and address arithmetic of each memory access), and a console wave
of 32 run as two host waves of 16, as a wave of 64 already runs as two of
32 where the host's waves are 32 (SIMD16 has room for twice the values).

### Run 15: a new translator fingerprint, and a limit not read

Run 15 (2026-11-28 12:55) drew nothing in the world, and the kernel ended
it at its memory limit 20 s after the world began. Two faults of mine:

- Putting `VICTORY_REGS_IN_LDS` in the translation's key, even unset,
  changed the translator's fingerprint (`victory warm` prints it). Under a
  new fingerprint a run leaves out every pipeline an earlier translator's
  compile failed on, until `victory warm` makes it again: 321 instead of
  222, 59 of them drawing the world. Switches added later are now in the
  key only when set; the fingerprint is `9d567fbb2dbbc7e2` again. Each run
  now logs how many pipelines are left out this way, and why.
- The run's memory limit was read from `/proc/self/cgroup`. Under Wine
  that is the wineserver's, in the run's cgroup only when the run started
  it. In run 15 one was already running, so the run read no limit, did
  not hold back, and the kernel ended it. It is now read from the run's
  own process. Checked with a wineserver started outside the scope: "the
  run's limit 20000 MB".

### Run 16: two compiles that never end, and the memory they took

Run 16 (2026-11-28 17:19) had both fixes: 222 pipelines left out, and the
limit read (21,773 MB). In the menus it ran at 30 fps, and the kernel's
count put the card's render engine at 35 to 47 % busy. The card's own
sleep counter (`gt/gt0/rc6_residency_ms`) agreed: awake 75 % of 4 s, at
about 300 MHz. The kernel ended the run at its limit at 17:24, 20 s after
the world's first pipelines. Its report: 22.3 GB at the limit, plus 9.8 GB
of the run's memory in swap (anon 10.3 GB, shmem 12.3 GB).

- From its first seconds to its end, the frame line said `(2 being made)`.
- The process's private memory grew about 20 MB/s: 11.4 to 14.6 GB from
  20:21:26 to 20:24:05 UTC. Over the same time the copies, the textures
  and our own allocations stood still.
- `play.sh --warm` made the 129 pipelines that earlier runs had drawn
  with and that no warm had made. Two hung for 180 s:
  `c320b040520123b33eeaaf785488bdcd` and `34005824a3878a5780d6057a697eac64`.
- One of them alone (`victory warm --these c320b040...`) used one core at
  99 % and held 0.9 GB at 9 s, 1.8 GB at 29 s, 4.2 GB at 89 s and 4.5 GB at
  124 s. Two of them over five minutes account for the swap.

Both are now in `warm-bad.txt`. A run now also watches the compiles that
go on:

- It logs each minute of one, with its key and the private memory.
- It writes one that passes 180 s into `warm-bad.txt`, as `victory warm`
  does, so the next runs leave it out (`VICTORY_COMPILE_HUNG_S`; `0`:
  never).
- It cannot stop the worker, which is inside the driver.

Also seen in this run, not changed: as the world began, the windows outside
buffers went from 0.2 to 3.3 GB in 15 s. Under them lay only 1.6 GB of
title memory, because memory asked for with different ranges is copied
once for each window. Run 14 had 3.3 GB over 1.7 GB.

**Run 17** (17:48) reached the world and ran 4,000 to 6,700 draws a frame
for 4.5 minutes, at 0.3 fps. The card ran at 1,200 MHz, render 70 to 100 %.
The frame was the CPU's:

- 9.3 s of list calls over 8 threads;
- 1.7 GB compared after submissions;
- 8.2 GB checked by the write watch.

The run ended with a lost device. The kernel said `GPU HANG` for
`dispatch 16x16x1 [compute b0d5ffa0801b7450]`; crumbs named it, and it was
written into `card-hung.txt`. For the 34 s before the reset, the usage line
read render 0 % and 0 MHz. The i915 error state, which would say whether
the card was in a loop or a wait, needs root.

The watchdog named two compiles at 63 s. `play.sh --warm` afterwards found
them and one more hung for 180 s: `4665942e…`, `684aaaf4…` and `812e5d63…`.

**Run 18** (18:03) was started while that warm still ran. It read
`warm-bad.txt` before `684aaaf4…` was written into it, and made that
pipeline from its first seconds. The warm's processes took swap beside it,
and the kernel ended the run at its limit, with 9.9 GB in swap and 11.2 GB
unevictable (the card's buffers). `play.sh` now refuses to start while a
VIctory run or warm is still running.

### Compute programs vkd3d-proton's DXIL converter crashes on

Ten compute pipelines under the current translator do not reach the
driver at all. vkd3d-proton 3.1's DXIL-to-SPIR-V converter (dxil-spirv)
crashes while giving their control flow its structure. One of them,
compute `e35b7de6a9d2bfd4`, dropped 76 dispatches a frame in run 14, the
largest loss in that run after the Mesa compile hangs above.

How the cause was placed:

- The crash is in `d3d12core.dll` + 0x1AFF55, below the pipeline's
  creation. The disassembly matches `CFGNode::find_common_post_dominator`
  in dxil-spirv's source at vkd3d-proton 3.1's commit (8b48f0e0): it reads
  through a null `immediate_post_dominator`, the field at 0x118. The other
  crashes are its stack-overflow form (`0xc00000fd`, exit code 253) or
  another null pointer in the same structurizer.
- Our DXIL is valid. DXC's validator (`dxv.exe`) accepts it, and every
  block reaches the return (`VICTORY_CFG_DUMP=1` prints the graph as
  written).
- What the ten have in common are loop shapes DXC never writes, since
  LLVM's LoopSimplify leaves DXC's loops with one latch each:
  - one block that is the latch of two nested loops;
  - a header with two or more back edges;
  - loops whose exits go to two or three places, some from an inner loop
    straight past the outer one into code that is not the return.

`VICTORY_LOOP_FORM=1` (off by default; in the translation's key only when
set) gives the loops that form (`Module::simplify_loops`):

- a latch of two loops reaches the outer header through a block of its
  own;
- a header's several back edges go through one latch;
- exits that lead to one block share one exit block.

Measured, one pipeline at a time in a scratch cache:

| | without | with |
|---|---|---|
| the ten pipelines made | 0 | 5 |
| 150 pipelines made before | 150 | 150 (11 of 274 programs changed) |
| the 76-a-frame pipeline | crashes | crashes |

The DXIL of the ones it changes passes DXC's validator. The five it
mends were not used in run 14 except one (3 dispatches a frame). The
76-a-frame program has none of the first two shapes. Its loop exits by
two breaks and by its latch to the end, and that still crashes with the
exits shared. Finding what dxil-spirv fails on there needs dxil-spirv's
own assertions: a local build of it, run on the dumped DXIL
(`VKD3D_SHADER_DUMP_PATH`).

Turning the switch on changes the translator's fingerprint, so that run
needs `play.sh --warm` first (see run 15 above). It stays off until a run
with it is measured.

### The card kept awake takes an integrated GPU

`VICTORY_CARD_AWAKE=1`, which play.sh set for every card, keeps one group
of 64 threads counting on a compute queue so that a card of its own keeps
its clocks up between submissions (`host/awake.rs`). This Intel UHD has one
engine for drawing and compute (`rcs0`; no `ccs0` under
`/sys/class/drm/card1/engine`), so that group shares it with all of the
title's work. Measured with `host::awake`'s test under Wine here, the same
work (8 dispatches of 4,096 groups) took 46.7 ms alone and 74.5 ms with the
card kept awake (median of 15, three times the same). In run 12's menus the
card had work queued nearly all of every 65 ms frame while the title's own
took about 4.5 ms of it.

The machine profile now chooses it: off on an integrated GPU, on for a
card of its own (as before: on the 7900 XTX a captured frame of 30 ms took
38-40 ms without it). `--set VICTORY_CARD_AWAKE=1` still turns it on.
Run 13 (2026-11-28 08:48, the profile's choices, awake off): the menus went
from 15 fps (65 ms frames, runs 11 and 12) to 30 fps (33.3 ms), the same
number of draws.

### Sound that breaks while loading

A streamed voice that runs out of input for a moment (loading takes every
core) goes on when the title gives it input again (`VICTORY_XMA_REFILL`, on
by default; `=0`: such a voice stays silent, as before).

The console decodes XMA in hardware. Here a thread of ours does it, at
the highest normal priority (`VICTORY_XMA_PRIORITY=0`: normal). Wine
raises a thread's priority only where the user may: an `RLIMIT_NICE`
above 0 (`ulimit -e`, `/etc/security/limits.conf`). Every ten seconds
with a break, the log says how often voices' rings ran dry ("XMA
decoding over ...") and the longest wait between two passes of the
decoder:
- dry rings with short waits: the title read sound faster than it was
  given input;
- with long waits: the decoder did not get the CPU.

### RAM on an integrated GPU

The card's memory there is the PC's, but the rules for it were made for a
card of its own. Measured on this PC (Intel UHD, 30.5 GiB, Wine with
vkd3d-proton), with no title:

- The budget the system gives the card is at most 21,115 MB. The rules keep
  idle textures while the card's memory in use is under 88 % of it, and
  keep making host textures under 90 %. So up to 18.6 GB of caches could
  stay in the RAM the title needs.
- Under DXVK the budget follows the free RAM: it is the smaller of
  21,115 MB and nine tenths of the free RAM. Holding 8 GiB more, the budget
  was 17,650 MB with 19,611 MB free.
- What is in use read 0 MB, with DXVK's `dxgi.dll` and with Wine's, even
  after vkd3d-proton had made 1 GB. So under Wine those limits were never
  reached at all.
- Big title buffers got a copy in the card's memory (`shadow::cards`). On a
  card of its own that saves the bus. Here it took the PC's memory four
  times: the title's bytes, the CPU's side, the card's side and its twin.
- D3D12's `UMA` reads false under vkd3d-proton for every device, so it
  cannot tell an integrated GPU.

What VIctory does now (`crates/victory-gpu/src/host/shared.rs`):

- It asks whether the card's memory is the PC's: D3D12's `UMA`, then under
  Wine Vulkan's device type for the same vendor and device. The log says
  "the card's memory is the PC's" and how it knew.
- There, what is "in use" of the card is how near the PC is to running out.
  It is the share of the budget by which the free RAM beyond a reserve
  falls short of the largest budget given so far:
  - The reserve is an eighth of the RAM, at least 2 GiB (3.8 GiB here).
  - Measuring against the largest budget means the limits come at the same
    free RAM, whether the budget stays put or follows the free RAM.
  - The free RAM is asked for at most every 250 ms. Under Wine its value
    changes about once a second.

  Here, idle textures are let go once less than 6.3 GiB is free. No new
  host textures are made past the first 2 GiB once less than 5.9 GiB is
  free. With more free, the caches stay, which saves remaking them.
- No card copies of title buffers.

Settings (`scripts/play.sh --set K=V`):

- `VICTORY_SHARED_MEMORY=1` or `0` says outright whether the memory is
  shared.
- `VICTORY_RAM_RESERVE_MB` sets the reserve.
- `VICTORY_CARD_BUFFERS=1` brings back the card copies.
- `VICTORY_TEXTURE_BUDGET_MB` sets a fixed limit on host textures, on any
  GPU.
- `VICTORY_TEXTURE_MAX` (from the Belobug fork) caps the side of streamed
  textures by leaving out their largest levels: unset, 1024, then 512 from
  92 % and 256 from 97 % of the budget in use. On an integrated GPU that
  "in use" is the RAM measure above, so the cap comes down as the free RAM
  nears the reserve. `--set VICTORY_TEXTURE_MAX=512` holds it lower from
  the start, for less RAM and a softer picture.

The HUD (`--set VICTORY_PANEL=1`, F3 shows and hides it) shows on an
integrated GPU the bytes it holds, marked "in RAM", not that measure:
Wine counts nothing in use there.

Measured and left as they are:

- Command lists: 600 host lists take 40 MB. Recording and running 64 lists
  of 50,000 copies each grew the working set by 12 MB (private memory by
  1 MB), which stayed the same after their reset and after they were gone.
- In place (`VICTORY_INPLACE`): the card reads the title's own memory
  instead of a copy. A probe on this GPU, without the title, found that
  this works for private memory. It does not work for views of the page
  pool's sections, opened by their handle or by their address: the heap
  opens, but the GPU does not see the view's bytes. Where the card's
  memory is the PC's, stage 1 (windows in private memory) is now on by
  default; `--set VICTORY_INPLACE=0` turns it off. In the run of
  2026-11-27, 312 of the 343 copied regions were page-pool views, so most
  windows stay copies. The probe runs again with
  `VICTORY_TEST_CARD_PROBE=1 scripts/linux/test-wine.sh victory-gpu the_card_s_driver --nocapture`.
- `scripts/play.sh --low-ram` caps streamed textures at 512
  (`VICTORY_TEXTURE_MAX=512`). It also cuts the windows of title memory on
  a 1 MiB grid, from the asked address on (`VICTORY_WINDOW_KB=1024`,
  `VICTORY_WINDOW_TAILS=1`). In that run the 3,072 MB of windows lay over
  2,248 MB of title memory, and 1,208 MB of them were ever copied. A finer
  grid holds less, but copies more each frame. The memory line every five
  seconds shows what it gives.

On a card of its own under Wine, what is in use may read 0 MB the same way.
That was not measured here. If it does, nothing lets go of the card's
memory before the budget, and `VICTORY_TEXTURE_BUDGET_MB` is the limit to
set.

### When the PC runs out of memory

The run of 2026-11-28 05:06 (Series S, `--low-ram`, no zram) ended the
desktop session, and it looked as if the PC had restarted. The kernel had
not restarted (`uptime -s` was the day before). What happened:

- About 2 minutes in, the title entered the world. In the next 14 s the
  PC's free memory fell from 11.5 GB to 3.2 GB. Three things grew:
  - the windows of title memory, from 12 MB to 3,517 MB. They lay over
    1,616 MB of title memory: in place was turned down for 2,220 of them,
    as page-pool views;
  - buffers in the card's memory, from 71 made to 733 (6.8 GB made);
  - the host textures, by 660 MB.
- The log does not say which card buffers those were. The likeliest are
  the records of emulated mesh programs: the world's first mesh pipelines
  came in those seconds. Each list had its own pair of record buffers,
  made again after every reset of the list. One dispatch of 2,000 groups
  of 32 KiB (128 vertices of 64 dwords) fills the 64 MiB a buffer holds,
  and the primitive records were made as big as the vertex ones. Now
  every list shares one set, which grows to the largest ever asked for,
  and each kind is sized on its own (`draw.rs`, `MESH_RECORDS`). The log
  says "the records of emulated mesh programs, one set for every list"
  each time it grows. The next run's "card buffers" count shows whether
  that was it.
- At 05:09:44 systemd-oomd saw the session's memory pressure at 58.5 %
  (its limit is 50 % for 20 s). It ended the cgroup with the most reclaim,
  `org.gnome.Shell@ubuntu.service`. That took the compositor, Xwayland,
  the terminal and the run with it (`XIO: fatal IO error 110` at the end of
  the log). See it with
  `journalctl -b 0 -u systemd-oomd` or `journalctl --user -b 0 | grep oom`.

Since then, `scripts/play.sh` runs the title in a systemd scope of its own
with a memory limit (`--ram-limit`):

- By default the limit is the memory free at the start less 2 GiB.
  `--ram-limit 20000` sets it in MiB, and `--ram-limit off` removes it.
- Swap: all of zram, or 2 GiB of a disk's swap.
- The kernel counts the integrated GPU's memory in the scope too. A probe
  that filled Vulkan memory on the i915 driver, by the CPU or by the GPU,
  was counted in its cgroup.
- At the limit the run ends, and the rest of the PC keeps its memory.
  The log's end line then says "the run took all of its memory limit".
  If the limit was reached in the driver, the run may end with a device
  removal instead. A fault in the card's memory at the limit is retried
  and does not end the process: a probe stood at a 600 MB limit for two
  minutes.
- So VIctory reads the limit through `Z:\sys\fs\cgroup`, and takes what it
  leaves as the free memory (`host/shared.rs`, `cgroup_room`). The rules
  above let go of idle memory and make no more before the limit. The log
  says "the run's memory has a limit" at the start. Each memory line is
  followed by one with what is left of it.

Less memory to begin with:

- Close the browsers before a run. In that session Chrome, Chromium and
  Telegram peaked at about 5 GB together, and the file indexer
  `localsearch` at 3.3 GB.
- zram set up with `sudo` until the next boot was gone after the restart
  of 2026-11-27. To keep it on, install `systemd-zram-generator`, write
  `/etc/systemd/zram-generator.conf` as below, then run
  `sudo systemctl daemon-reload && sudo systemctl start systemd-zram-setup@zram0`:

  ```ini
  [zram0]
  zram-size = ram / 2
  compression-algorithm = zstd
  swap-priority = 100
  ```

Not yet changed: windows that overlap are each copied (3,517 MB over
1,616 MB of title memory in run 10; 3,497 MB over 1,714 MB in run 11).
Copying their shared bytes once would take back about 1.8 GB.

## Stutter under Wine

Found on 2026-11-26 and measured on this PC with no title: things that cost
more under Wine than on Windows, or did not work there.

- **Waits and events went through the wineserver.** Without ntsync or
  fsync, each one is a round trip to one process for all threads:
  - setting an event and polling it: 8.2 µs, against 0.38 µs with fsync;
  - two threads handing an event back and forth: 12 µs, against 4.2 µs;
  - eight such pairs at once: 194 ms, against 44 ms.

  `scripts/linux/sync.sh` now picks the kind for every script that starts
  Wine. It uses ntsync if `/dev/ntsync` can be opened; that is the
  kernel's, loaded with `sudo modprobe ntsync`. Otherwise it uses fsync
  (`WINEFSYNC=1`). `scripts/linux/check.py` says which.
- **No pipeline library.** vkd3d-proton refuses an empty library whose blob
  pointer is not null (`E_INVALIDARG`), and the Windows binding passes an
  empty slice as a dangling pointer. So there was no library at all, and
  each run compiled every pipeline again. `empty_library` now passes null.
  `a_saved_library_gives_back_its_pipelines` checks that a library saved and
  reopened gives its pipelines back.
- **Holes in placeholders were never "known".** `watch.rs` tells placeholders
  from other reservations with `MemoryRegionInformationEx`, which Wine does
  not have (`STATUS_INVALID_INFO_CLASS`). Its other answers are the same
  for both kinds. So every asking of a range with holes asked the system
  once for each hole, under the guards' lock. The runtime now says which
  reservations it made as placeholders (`title_memory_placeholder`, from
  `xmem`). On a range of 256 blocks, 192 of them holes:
  - one thread: 64 µs an asking, now 32 µs;
  - eight threads at once: 258 ms for 4,000 askings, now 14.5 ms.

Measured and left as they are, being Wine's own costs:

- a first write to a page under `MEM_WRITE_WATCH`: 0.46 µs (a plain write:
  0.013 µs);
- a fault on a guarded page and its handler: 2.5 µs;
- mapping a 64 KiB view into a placeholder: 11 µs, and unmapping it 6 µs.

## What to look at first on a real run

The first title run under Wine is where these would show up:

- Title memory is built from placeholders, `VirtualAlloc2` and `MapViewOfFile3`
  (`victory-hle/src/modules/xmem.rs`, `victory-gpu/src/watch.rs`,
  `inplace.rs`). Wine implements them, but less widely tested than on Windows.
- Write watches (`MEM_WRITE_WATCH`, `GetWriteWatch`) are emulated by Wine with
  page protection, so they cost more per page than on Windows.
- Device-removed data (`VICTORY_D3D12_DRED`) is a feature of the Windows
  runtime. Where vkd3d-proton lacks it, VIctory logs "crash tracing asked for
  and not there" and goes on.
- `VKD3D_DEBUG=warn` (the default here) and `WINEDEBUG=+seh` are the first
  logs to read when the title stops.
