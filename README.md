# VIctory without a dedicated GPU

A fork of [avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX)
(itself a fork of [VIctory](https://github.com/Marvisak/VIctory)), merged with
[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD).
VIctory is a compatibility layer that runs an Xbox Series title natively on
Windows from files the user supplies.

**This fork's aim: start the title on a PC with no dedicated GPU, on Linux
as well as Windows.** The machine it is made on: Intel i5-12450H, its Intel
UHD (Alder Lake GT2) integrated GPU, 32 GB of RAM, Ubuntu with Wine. That
GPU has no mesh shaders and, under Vulkan, no barycentrics. Everything
here is generic: nothing is tied to one copy of the title, and every change
is tested without it.

**This repository contains no game files, code or assets.** You need your own
copy of the game. It is not affiliated with or endorsed by the game's developer
or publisher.

*Em português:* um fork para rodar sem placa de vídeo dedicada (GPU
integrada Intel), no Linux pelo Wine e no Windows. Não contém nada do jogo,
e é preciso ter a própria cópia. O que mudou e como rodar está abaixo.

## Where this fork stands (2026-11-26)

On the machine above, under Wine 11 (Proton) with vkd3d-proton 3.1 and the
Series S profile:

- The title loads and draws its loading screen at about 15 fps (63 ms a
  frame: the GPU 6.8 ms, VIctory's preparation 4.7 ms, the rest the title's
  own threads), with about 13 GB of RAM left free.
- No pipeline is refused any more: shaders that read barycentrics have a
  fallback, and mesh shaders are emulated.
- Two runs ended making the same compute pipeline: Mesa's Intel driver
  crashed on the Linux side, and winevulkan ended the process. The compiler
  guard now takes that too, leaves the pipeline out, and the next run skips
  it. Whether the title then gets past loading is not known yet.
- Not tried on Windows on this machine yet.

What this fork adds to the merge:

| | |
|---|---|
| Barycentrics fallback | A pixel shader that reads `SV_Barycentrics` on a host without them gets them from a geometry shader we write, or from the emulated mesh path ([docs/mesh-emulation.md](docs/mesh-emulation.md)); `VICTORY_BARYCENTRICS=0` forces it |
| Mesh shader emulation | Compute plus a draw when the host has no mesh shaders; on by default there ([docs/mesh-emulation.md](docs/mesh-emulation.md)) |
| Compiler guard | Taken over from Belobug for access violations. It now also takes `abort()` in the compiler, and a crash in the Vulkan driver behind winevulkan. The pipeline is left out and named in `warm-bad.txt`, and the run goes on |
| Every end of the process is told | `abort()` in either C runtime, every exit the title asks for, and any end through `ntdll!NtTerminateProcess`. Each gives one line with its code and its callers as `module+offset` ([docs/linux.md](docs/linux.md), "How a run ended") |
| One return block | DXIL with several `ret` made SPIR-V that Mesa refuses (`VK_ERROR_UNKNOWN` on every Mesa driver); now one return block |
| XMA decoding | A streamed voice that ran out of input goes on when the title refills it, its end bit cleared (codec-d/cool_fox's refill, on by default as in ScarlettPort; `VICTORY_XMA_REFILL=0`: off). The decoder thread runs at high priority while loading takes every core, and the log says when voices ran dry (`VICTORY_XMA_PRIORITY`) |
| Saves | A leftover version folder that cannot be removed is left for later instead of making the save unreadable; brief holds by a scanner are retried (from ScarlettPort; `VICTORY_SAVE_NO_WAIT=0`: retries always) |
| Out of memory | A failed allocation says its size, the commit and the RAM free before the process ends (from ScarlettPort) |
| Integrated-GPU memory | The HUD and the texture cap count the shared memory of an iGPU |
| Linux tools | `scripts/linux/` installs Wine, vkd3d-proton and DXC without root, cross-builds `victory.exe`, runs the Windows tests on the GPU under Wine (`test-wine.sh`), and checks a PC (`check.py`); `scripts/play.sh` runs the title |

## Upstream's goal and numbers (avatarmanz, RX 7900 XTX)

**A stable 30 fps or more without ray tracing, then as high a frame rate and as
low frame times as the PC allows**, on an AMD RX 7900 XTX first and on PCs with
32 GB (later 16 GB) of RAM.

The way there is **porting, not emulating**: patching the title's renderer so it
behaves the way a PC renderer does, rather than having the layer watch and copy
the console's shared memory every frame. Shaders are translated ahead of time
into a versioned store that is kept between builds. Ray tracing stays optional
and off by default. The picture comes after the frame rate: texture pop-in and
lighting that is too bright or too dark when walking indoors are next in line.

**This repository contains no game files, code or assets.** You need your own
copy of the game. It is not affiliated with or endorsed by the game's developer
or publisher.

### Where it stood upstream (2026-11-26)

Tested on one machine only: Windows 11, Intel i9-12900K, 64 GB RAM, Radeon
RX 7900 XTX, ray tracing off.

| | |
|---|---|
| City street, Series S profile, renderer patches 1, 2, 5, 6 and 7 on | about 45 ms a frame (about 22 fps, 44.9 ms in run merge-5) |
| Same, patches 1, 2, 5 and 6 | 45.6 ms, p95 47 ms |
| Same, patches 1, 2 and 5 | 47.3 ms (about 21 fps), p95 49 ms |
| Series X profile, patches 1+2 | about 53 ms (about 19 fps) |
| Same scene before the patches | 57-75 ms (13-17 fps) |
| Shaders the title uses that translate | all of them (25,790 of 25,985; the rest are unused geometry shaders) |
| Memory | about 30 GB of private memory, 10.5 GB of VRAM: **64 GB of RAM recommended** for now |

It started at 280 ms a frame in the same scenes three days earlier. What sets
the frame now is the one thread that submits the title's work to the card
(about 40 ms); the card itself needs about 36 ms and now waits about 7 ms a frame with nothing queued.

#### Renderer patches (off by default while they are tested)

| Switch | What it does |
|---|---|
| `VICTORY_PORT_CONSTANTS=1` | The title's 174 MB constants heap is read by the card where the title writes it: no uploads, no fills |
| `VICTORY_PORT_DESCRIPTORS=1` | The title's descriptor-table stores are patched (byte-checked) to report the slots they write, instead of a scan of ~600,000 slots a frame |
| `VICTORY_PORT_CBV=1` | Translated shaders read constant buffers in place as raw bytes (~22,000 fills a frame to none; -4.7 ms) |
| `VICTORY_PORT_GUARD=1` | The write guards' lock is shared by faults and refreshes, with a claim per 64 KiB block; the submission's planning runs beside it (title threads' waits 29 ms to ~2 ms a frame; -2 ms) |
| `VICTORY_PORT_JOURNAL=1` | The heaps' records are asked for at the title's submit, and the journal's notes are split into 64 parts with locks of their own (the submit thread's waits ~5 ms + 1 ms to ~0.3 ms; -1 to -3 ms) |

#### Other switches

| Switch | What it does |
|---|---|
| `--console series-s` | The Series S profile: 1080p output, about 5 ms faster, a softer picture |
| `VICTORY_OUTPUT=1920x1080` | The title renders to that output size itself (Series X profile; about 16 ms less card time) |
| `VICTORY_FRAME_INTERVAL_MS=16.667` | Lets the title go above 30 fps (menus and videos reach 60; the game's clock stays right) |
| `VICTORY_AMBIENT_SETTLE` | How fast light settles after walking indoors (on by default, `250,3`; `0` turns it off) |
| `VICTORY_TEXTURE_STORE=1` | Converted textures kept between runs (about 8 ms a frame for now: off) |

What is known to be wrong:

- Trees, signs and far objects flicker in the distance in some places.
- Lighting is too bright or too dark after walking indoors, until the title has
  run for a while; rooms with little direct light are too dark without `-RayTracing`.
- Textures of what just came into view appear late while the title streams.
- The first run of a new build stutters while the driver makes pipelines
  (`victory warm` makes them ahead).
- Recording a frame in the world makes the title's own watchdog end it.

## How to run it

You need Windows 10/11 x64, a CPU with AVX2, a Direct3D 12 GPU with shader
model 6.6, Rust (the toolchain is pinned), the MSVC build tools, and your own
dump of the title. Without mesh shaders (an integrated GPU) they are emulated.

```powershell
git clone https://github.com/jezuisbug/without-gpu-belobug-victory
cd without-gpu-belobug-victory
copy victory.example.toml victory.toml      # then set your paths, outside this folder
cargo build --locked --profile diag -p victory --features diagnostics
scripts\play.ps1 -Exe <path of your copy's executable> -SeriesS
```

`-SeriesS` is the Series S profile, the one for an integrated GPU. `play.ps1`
also finds a `victory.exe` built on Linux (`target\x86_64-pc-windows-msvc\diag`),
so the build from `scripts/linux/build.sh` can be copied to Windows as it is.
`scripts\play.ps1 -Safe` leaves out the newest, faster ways; try it first when
something is wrong. `-RayTracing` turns the title's ray-traced indirect light on.

For PC FSR 4.1.2, set `[paths].fidelityfx_dir` in `victory.toml` or
`VICTORY_FIDELITYFX_DIR` to the folder containing AMD's signed
`amd_fidelityfx_upscaler_dx12.dll`. Use the DirectX 12 upscaler in
`Kits/FidelityFX/signedbin`. [AMD FSR SDK 2.4.0](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/v2.4.0/Kits/FidelityFX/signedbin)

`scripts\play.ps1 -Exe <path> -Fsr4K quality` selects 2560×1440 input for
the retail 1.0.2.1 Series X 4K SDR profile. `balanced` selects 2258×1270
and `performance` selects 1920×1080. All three output 3840×2160. With
`victory run` directly, set `VICTORY_FSR_4K` to the preset name.
The log reports the provider at context creation and the actual input and
output sizes at the first successful temporal dispatch. The title profile
and PC FidelityFX bridge were ported from [DexNom/VIctory](https://github.com/DexNom/VIctory/commit/ab34a8b21477c94da2a6cf07249138e8bc84602e).

On a hybrid-graphics PC, the runtime and offline pipeline checks prefer a
high-performance adapter with Shader Model 6.6. The runtime logs its adapter
name, PCI vendor and device IDs, and dedicated VRAM. Set
`VICTORY_D3D12_ADAPTER` to a zero-based DXGI index or part of the adapter's
name to select it explicitly. With the launcher, pass
`-More @{VICTORY_D3D12_ADAPTER='NVIDIA'}`.

Before the first run, ahead of time (both can be stopped and go on later):

```powershell
target\diag\victory.exe shaders <the shader archives>   # every shader translated, minutes
target\diag\victory.exe warm --used                     # pipelines earlier runs drew with, for a new driver or build
```

### On Linux

The same `victory.exe`, built on Linux and run under Wine or Proton with
vkd3d-proton ([docs/linux.md](docs/linux.md)). On an Intel integrated GPU the title
loads (see above). Without Vulkan mesh shaders (anything older than AMD RDNA 2,
NVIDIA Turing or Intel Arc) they are emulated, more slowly
([docs/mesh-emulation.md](docs/mesh-emulation.md)).

```bash
python3 scripts/linux/check.py                      # whether this PC can run it
scripts/linux/tools.sh                              # Wine, vkd3d-proton, dxil.dll, cargo-xwin; no root
scripts/linux/build.sh                              # target/x86_64-pc-windows-msvc/diag/victory.exe
scripts/play.sh --exe <path of your copy's executable> --series-s --log logs.log
```

`scripts/linux/tools.sh` puts its Wine in `~/.local/share/victory/tools`.
`VICTORY_PROTON=<a Proton folder>` runs under a Proton instead. `--log` adds
everything the run prints to the end of the file, Wine's and vkd3d-proton's
lines included.

`scripts/play.sh` takes `play.ps1`'s options as `--safe`, `--ray-tracing`,
`--fsr-4k <preset>` and `--set KEY=VALUE`; on an integrated GPU start with
`--series-s` (the Series S profile).

Commands, debugging switches and upstream's own description:
[docs/README-fxceless.md](docs/README-fxceless.md). Every `VICTORY_...` switch is
described in a comment where it is read.

## What upstream changed

In short; the reasons and the measurements are in [docs/findings.md](docs/findings.md).

- **List calls are written down, not carried out, on the title's threads**
  (`VICTORY_THIN`): eight threads of ours translate them.
- **Submissions are prepared by a thread of ours and joined**
  (`VICTORY_ASYNC_SUBMIT`, `VICTORY_JOIN_PARTS`), with what can be spread over
  threads spread: refreshes, compares (AVX2), descriptor records, landings.
- **What shaders wrote comes back beside the write guards**, by the dwords that
  changed, on a thread of its own (`VICTORY_RELAY`, `VICTORY_LAND`).
- **Buffer fills that need bytes still on the card are done on the card**
  (`VICTORY_CARD_STEPS`) instead of waiting for it.
- **The title's writes are caught more cheaply**: one view opened at a fault,
  blocks that rest, places in the title's code that look before they write.
- **Textures go up on a copy queue of their own** and a slot shows one only after
  its upload ran, which also ended a device loss that came every 15 minutes or so.
- **Boats float**: textures that shaders write and the title's CPU reads go back
  to title memory (from fxceless and Geckomacabre, on by default here).
- **Frame record and replay** with per-pass times and shader variants compared
  turn by turn ([docs/replay.md](docs/replay.md)).

## Credits

This is a tree of other people's work with more on top. The history is kept, and
commits taken from elsewhere name the commit and its author.

- **[avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX)**:
  the tree this fork is built on, with its measurements and renderer patches.
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end and
  the shader recompiler.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**: the fork
  this one started from, and the people whose pull requests it carries.
- **[DexNom/VIctory](https://github.com/DexNom/VIctory)**: ray tracing fixes,
  cube gradients, sparse textures.
- **[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)**:
  the ambient light idea, pipeline workers, the compiler guard, the HUD, and
  work by romainhedouin; merged here.
- **[FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY)**.
- **[ZigZagBoi1/ScarlettPort](https://github.com/ZigZagBoi1/ScarlettPort)** (its
  GPL-3.0-or-later `engine/`): the out-of-memory line, the save leftovers, the XMA
  refill on by default. Its `runtime/xcl` (GPL-2.0-only) was not used.
- **[myokex/victory-amd](https://github.com/myokex/victory-amd)**: the guard over
  every view of a page (with Spexivus, joroyt and tightfall), and Joshua Odom's
  reads into title memory.
- **Geckomacabre** and **cxy0072019-sketch**: the texture read-back.
- **[XCL](https://github.com/ivall/xcl)** (GPL-2.0-only) was read for how the same
  title behaves under another layer; no code of it is here.
- This fork's changes were made with [Claude Code](https://claude.com/claude-code).

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE); the one file that is not
covered is named in [docs/asset-policy.md](docs/asset-policy.md).
