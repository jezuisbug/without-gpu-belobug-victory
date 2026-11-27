#!/usr/bin/env python3
"""Checks this Linux PC against what VIctory needs under Wine/Proton.

    python3 scripts/linux/check.py

Reads only the system: the CPU flags, memory, the Vulkan devices (through
libvulkan.so.1, no other packages) and which Wine/Proton tools are installed.
vkd3d-proton turns the title's Direct3D 12 into Vulkan, so what the Vulkan
driver offers is what the title gets:

- VK_EXT_mesh_shader: the title draws much of the world with mesh shaders.
  Without them VIctory emulates them (compute programs and plain draws,
  `victory_shader::emit::mesh_emu`), which draws the world, slowly.
- VK_KHR_ray_query and acceleration structures: only for `-RayTracing`.
- VK_EXT_subgroup_size_control with waves of 32 and 64: how the console's
  wave64 programs are kept (AMD RDNA has both, like the console).
"""

import ctypes
import os
import pathlib
import shutil
import sys

VK_SUCCESS = 0
VK_INCOMPLETE = 5
STRUCTURE_TYPE_APPLICATION_INFO = 0
STRUCTURE_TYPE_INSTANCE_CREATE_INFO = 1
DEVICE_TYPES = {0: "other", 1: "integrated", 2: "discrete", 3: "virtual", 4: "cpu"}
VENDORS = {0x1002: "AMD", 0x10DE: "NVIDIA", 0x8086: "Intel", 0x10005: "Mesa (software)"}

NEEDED = [
    ("VK_EXT_mesh_shader", False, "mesh shaders (without them they are emulated, slowly)"),
    ("VK_EXT_subgroup_size_control", True, "fixed wave sizes (required by the translated shaders)"),
    ("VK_EXT_descriptor_indexing", False, "bindless descriptors (core in Vulkan 1.2)"),
    ("VK_KHR_ray_query", False, "ray queries (only for -RayTracing)"),
    ("VK_KHR_acceleration_structure", False, "acceleration structures (only for -RayTracing)"),
    ("VK_EXT_shader_image_atomic_int64", False, "64-bit image atomics (shader model 6.6 on vkd3d-proton)"),
]


class AppInfo(ctypes.Structure):
    _fields_ = [
        ("sType", ctypes.c_int),
        ("pNext", ctypes.c_void_p),
        ("pApplicationName", ctypes.c_char_p),
        ("applicationVersion", ctypes.c_uint32),
        ("pEngineName", ctypes.c_char_p),
        ("engineVersion", ctypes.c_uint32),
        ("apiVersion", ctypes.c_uint32),
    ]


class InstanceInfo(ctypes.Structure):
    _fields_ = [
        ("sType", ctypes.c_int),
        ("pNext", ctypes.c_void_p),
        ("flags", ctypes.c_uint32),
        ("pApplicationInfo", ctypes.POINTER(AppInfo)),
        ("enabledLayerCount", ctypes.c_uint32),
        ("ppEnabledLayerNames", ctypes.c_void_p),
        ("enabledExtensionCount", ctypes.c_uint32),
        ("ppEnabledExtensionNames", ctypes.c_void_p),
    ]


class ExtensionProperties(ctypes.Structure):
    _fields_ = [("extensionName", ctypes.c_char * 256), ("specVersion", ctypes.c_uint32)]


def version(v):
    return f"{v >> 22}.{(v >> 12) & 0x3FF}.{v & 0xFFF}"


def vulkan_devices():
    """(name, vendor, type, api, extensions) of every Vulkan device; None without Vulkan."""
    try:
        vk = ctypes.CDLL("libvulkan.so.1")
    except OSError:
        return None
    app = AppInfo(STRUCTURE_TYPE_APPLICATION_INFO, None, b"victory-check", 1, b"victory", 1, (1 << 22) | (3 << 12))
    info = InstanceInfo(STRUCTURE_TYPE_INSTANCE_CREATE_INFO, None, 0, ctypes.pointer(app), 0, None, 0, None)
    instance = ctypes.c_void_p()
    vk.vkCreateInstance.argtypes = [ctypes.POINTER(InstanceInfo), ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    if vk.vkCreateInstance(ctypes.byref(info), None, ctypes.byref(instance)) != VK_SUCCESS:
        return None
    count = ctypes.c_uint32()
    vk.vkEnumeratePhysicalDevices.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32), ctypes.c_void_p]
    vk.vkEnumeratePhysicalDevices(instance, ctypes.byref(count), None)
    handles = (ctypes.c_void_p * count.value)()
    vk.vkEnumeratePhysicalDevices(instance, ctypes.byref(count), handles)
    vk.vkGetPhysicalDeviceProperties.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    vk.vkEnumerateDeviceExtensionProperties.argtypes = [
        ctypes.c_void_p, ctypes.c_char_p, ctypes.POINTER(ctypes.c_uint32), ctypes.c_void_p,
    ]
    found = []
    for handle in handles[: count.value]:
        # VkPhysicalDeviceProperties: apiVersion, driverVersion, vendorID,
        # deviceID, deviceType, then deviceName[256] (the rest is not read).
        props = (ctypes.c_ubyte * 4096)()
        vk.vkGetPhysicalDeviceProperties(handle, props)
        api, _driver, vendor, _device, kind = (ctypes.c_uint32 * 5).from_buffer(props)
        name = bytes(props[20:276]).split(b"\0", 1)[0].decode(errors="replace")
        n = ctypes.c_uint32()
        vk.vkEnumerateDeviceExtensionProperties(handle, None, ctypes.byref(n), None)
        exts = (ExtensionProperties * n.value)()
        vk.vkEnumerateDeviceExtensionProperties(handle, None, ctypes.byref(n), exts)
        names = {e.extensionName.decode() for e in exts[: n.value]}
        found.append((name, vendor, kind, api, names))
    vk.vkDestroyInstance.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    vk.vkDestroyInstance(instance, None)
    return found


def meminfo_gib(key):
    try:
        with open("/proc/meminfo") as f:
            for line in f:
                if line.startswith(key + ":"):
                    return int(line.split()[1]) / (1 << 20)
    except OSError:
        pass
    return 0.0


def main():
    problems = []
    notes = []
    print("CPU")
    flags = ""
    try:
        with open("/proc/cpuinfo") as f:
            for line in f:
                if line.startswith("model name"):
                    print("  ", line.split(":", 1)[1].strip())
                if line.startswith("flags"):
                    flags = line
                    break
    except OSError:
        pass
    avx2 = " avx2" in flags
    print(f"   AVX2: {'yes' if avx2 else 'NO'}")
    if not avx2:
        problems.append("the CPU lacks AVX2, which Xbox Series titles are built for")

    ram = meminfo_gib("MemTotal")
    swap = meminfo_gib("SwapTotal")
    print(f"\nMemory\n   {ram:.0f} GiB RAM, {swap:.0f} GiB swap (64 GiB of RAM recommended)")

    # Wine's waits and events (scripts/linux/sync.sh): ntsync, else fsync,
    # else a wineserver round trip each, which stutters.
    ntsync = os.access("/dev/ntsync", os.R_OK | os.W_OK)
    release = tuple(int(x) for x in os.uname().release.split("-")[0].split(".")[:2] if x.isdigit())
    print("\nWine synchronisation (waits, events: scripts/linux/sync.sh)")
    if ntsync:
        print("   ntsync: yes (/dev/ntsync)")
    else:
        module = any(pathlib.Path("/lib/modules", os.uname().release).rglob("ntsync.ko*"))
        print(f"   ntsync: no{' (the module is there, not loaded)' if module else ''}")
        print(f"   fsync: {'yes' if release >= (5, 16) else 'no (Linux 5.16 or later)'}")
        if module:
            notes.append("ntsync is not loaded: `sudo modprobe ntsync` (every boot: "
                         "`echo ntsync | sudo tee /etc/modules-load.d/ntsync.conf`); fsync is used meanwhile")
        if release < (5, 16):
            problems.append("neither ntsync nor fsync: every wait goes through the wineserver, which stutters")

    print("\nVulkan devices (vkd3d-proton runs Direct3D 12 on these)")
    devices = vulkan_devices()
    if devices is None:
        print("   none: libvulkan.so.1 is missing or no driver answers")
        problems.append("no Vulkan driver (install Mesa's Vulkan drivers, or the vendor's)")
        devices = []
    usable = []
    emulated = []
    for name, vendor, kind, api, exts in devices:
        if kind == 4:  # lavapipe: runs everything, at seconds a frame
            print(f"   {name} (CPU, Vulkan {version(api)}): skipped, far too slow")
            continue
        print(f"   {name} ({VENDORS.get(vendor, hex(vendor))}, {DEVICE_TYPES.get(kind, kind)}, Vulkan {version(api)})")
        ok = True
        if "VK_EXT_mesh_shader" not in exts:
            emulated.append(name)
        for ext, required, what in NEEDED:
            have = ext in exts
            mark = "yes" if have else ("NO " if required else "no ")
            print(f"      {mark} {ext}: {what}")
            ok &= have or not required
        if ok:
            usable.append(name)
    if devices and not usable:
        problems.append("no GPU offers what the translated shaders need "
                        "(AMD RDNA 2 or newer on RADV is what this fork is tuned for)")
    # The fork's measurement on Windows (README.md, 2026-11-26): about 30 GB
    # of private memory, of which not all is in use at once, and 10.5 GB of
    # VRAM, which an integrated GPU takes from the same RAM. A guide, not a
    # limit.
    integrated = bool(usable) and all(kind == 1 for name, _, kind, _, _ in devices if name in usable)
    wanted = 30 + (10.5 if integrated else 0)
    if ram + swap < wanted + 4:
        where = " (its own and, on this integrated GPU, the 10.5 GB of VRAM)" if integrated else ""
        notes.append(f"{ram:.0f} GiB RAM + {swap:.0f} GiB swap is close to or under the about "
                     f"{wanted:g} GB measured on Windows{where}: watch for swapping")
    if usable and all(name in emulated for name in usable):
        notes.append("no GPU offers mesh shaders: VIctory emulates them, which costs "
                     "a compute pass and a buffer round trip per mesh draw (AMD RDNA 2 "
                     "or newer, NVIDIA Turing or newer and Intel Arc have them)")

    print("\nWine / Proton")
    tools = os.environ.get("VICTORY_TOOLS", os.path.expanduser("~/.local/share/victory/tools"))
    ours = os.path.join(tools, "wine", "bin", "wine")
    print(f"   scripts/linux/tools.sh's wine: {ours if os.access(ours, os.X_OK) else '-'}")
    for tool in ("wine", "umu-run", "winetricks"):
        print(f"   {tool}: {shutil.which(tool) or '-'}")
    for env in ("VICTORY_PROTON", "VICTORY_WINE"):
        if os.environ.get(env):
            print(f"   {env}={os.environ[env]}")
    prefix = os.environ.get("WINEPREFIX", os.path.expanduser("~/.local/share/victory/prefix"))
    if not os.environ.get("VICTORY_PROTON") and os.path.exists(os.path.join(prefix, ".victory-prefix")):
        try:
            with open(os.path.join(prefix, "user.reg"), encoding="utf-8", errors="replace") as f:
                reg = f.read().lower()
        except OSError:
            reg = ""
        native = {d for d in ("d3d12", "d3d12core", "dxgi", "d3dcompiler_47")
                  if f'"{d}"="native"' in reg}
        print(f"   prefix {prefix}: native {', '.join(sorted(native)) or 'nothing'}")
        if not {"d3d12", "d3d12core"} <= native:
            problems.append("the prefix has no vkd3d-proton (scripts/linux/tools.sh)")
        if "dxgi" not in native:
            problems.append("the prefix has Wine's dxgi.dll, which makes no swap chain on vkd3d-proton "
                            "(scripts/linux/tools.sh installs DXVK's)")
        if "d3dcompiler_47" not in native:
            notes.append("the prefix has Wine's d3dcompiler_47.dll, which drops [RootSignature]: "
                         "indirect draws are lost (scripts/linux/tools.sh installs Microsoft's)")

    print()
    for n in notes:
        print("Note:", n)
    if problems:
        print("This PC cannot run the title yet:")
        for p in problems:
            print("  -", p)
        return 1
    print("Nothing here stops the title (see docs/linux.md for the rest).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
