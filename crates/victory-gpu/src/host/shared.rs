//! Whether the card's memory is the PC's own (an integrated GPU), and what
//! the card has room for then.
//!
//! Most rules about the card's memory were made for a card of its own: keep
//! idle textures while what is in use is under 88 % of the budget the
//! system gives (`vram_keep`), put a copy of big title buffers in the
//! card's memory (`shadow::cards`), keep empty texture blocks. On an
//! integrated GPU that memory is the PC's: an Intel UHD under Wine has a
//! budget of 21,115 MB on a PC of 30.5 GiB, so those rules could keep up
//! to 18.6 GB of caches in the RAM the title needs, and a card copy of a
//! title buffer took the PC's memory four times (the title's bytes, the
//! CPU's side, the card's side and its "before" twin) where a card of its
//! own takes it over the bus.
//!
//! What it changes there:
//! - What is "in use" of the card is how far the PC is from running out:
//!   its free memory beyond a reserve, against the largest budget the
//!   system gave ([`used_of_ram`]). The rules that let go of idle memory
//!   then do so as the PC's memory runs low, and the ones that make more
//!   stop. (The budget itself follows the free memory under DXVK on Intel:
//!   the smaller of 21,115 MB and nine tenths of the free memory, so the
//!   largest one stands for the card's whole share.)
//!   Under Wine nothing else tells: with DXVK's `dxgi.dll` and with Wine's,
//!   the memory in use read 0 MB after vkd3d-proton had made 1 GB.
//! - No card copies of title buffers (`shadow::cards`).
//!
//! `VICTORY_SHARED_MEMORY=1` or `=0` says it outright;
//! `VICTORY_RAM_RESERVE_MB` is the reserve (by default an eighth of the
//! PC's memory, at least 2 GiB: 3.8 GiB on a PC of 30.5).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter3;

static SHARED: OnceLock<bool> = OnceLock::new();

/// Whether the card's memory is the PC's (once the host is made; before,
/// no).
pub(crate) fn shared_memory() -> bool {
    SHARED.get().copied().unwrap_or(false)
}

/// Decides [`shared_memory`] for the host's device, once.
pub(super) fn decide(device: &ID3D12Device, adapter: Option<&IDXGIAdapter3>) -> bool {
    *SHARED.get_or_init(|| {
        let (shared, how) = detect(device, adapter);
        tracing::info!(
            shared,
            how,
            "the card's memory {} the PC's",
            if shared { "is" } else { "is not" }
        );
        shared
    })
}

fn detect(device: &ID3D12Device, adapter: Option<&IDXGIAdapter3>) -> (bool, &'static str) {
    if let Some(v) = std::env::var_os("VICTORY_SHARED_MEMORY") {
        return (v == "1", "VICTORY_SHARED_MEMORY");
    }
    let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE::default();
    // SAFETY: a sized structure the query fills.
    let asked = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_ARCHITECTURE,
            (&raw mut arch).cast(),
            size_of_val(&arch) as u32,
        )
    };
    if asked.is_ok() && arch.UMA.as_bool() {
        return (true, "Direct3D (UMA)");
    }
    // vkd3d-proton says no UMA for any device; Vulkan says what it is.
    if !under_wine() {
        return (false, "Direct3D (no UMA)");
    }
    // SAFETY: a plain query.
    let Some(desc) = adapter.and_then(|a| unsafe { a.GetDesc1() }.ok()) else {
        return (false, "no adapter to ask about");
    };
    // The machine profile's answer (`crate::profile`), which the run's
    // console was chosen by, where it is of this device's adapter.
    let machine = crate::profile::detect();
    if machine.adapter.as_ref().is_some_and(|a| (a.vendor, a.device) == (desc.VendorId, desc.DeviceId))
        && let Some((integrated, how)) = machine.integrated()
    {
        return (integrated, how);
    }
    match vulkan_integrated(desc.VendorId, desc.DeviceId) {
        Some(integrated) => (integrated, "Vulkan's device type (not the machine profile's adapter)"),
        None => (false, "Vulkan not asked"),
    }
}

/// Whether we run under Wine (its ntdll exports `wine_get_version`).
pub(crate) fn under_wine() -> bool {
    static WINE: OnceLock<bool> = OnceLock::new();
    *WINE.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: plain lookups in ntdll, always loaded.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
        }
    })
}

/// Whether Vulkan's device of `vendor` and `device` is an integrated GPU
/// (if no device has those numbers, as Wine's own `dxgi.dll` gives, the
/// one GPU there is). `None` if Vulkan cannot be asked.
pub(crate) fn vulkan_integrated(vendor: u32, device: u32) -> Option<bool> {
    use std::ffi::{c_char, c_void};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    #[repr(C)]
    struct ApplicationInfo {
        kind: u32,
        next: *const c_void,
        name: *const c_char,
        version: u32,
        engine: *const c_char,
        engine_version: u32,
        api: u32,
    }
    #[repr(C)]
    struct InstanceInfo {
        kind: u32,
        next: *const c_void,
        flags: u32,
        application: *const ApplicationInfo,
        layers: u32,
        layer_names: *const *const c_char,
        extensions: u32,
        extension_names: *const *const c_char,
    }
    type Create = unsafe extern "system" fn(*const InstanceInfo, *const c_void, *mut usize) -> i32;
    type Enumerate = unsafe extern "system" fn(usize, *mut u32, *mut usize) -> i32;
    type Properties = unsafe extern "system" fn(usize, *mut c_void);
    type Destroy = unsafe extern "system" fn(usize, *const c_void);
    const INTEGRATED: u32 = 1;
    const CPU: u32 = 4;
    // SAFETY: Vulkan's loader and its entry points with their signatures;
    // structures as Vulkan lays them out; the instance is ours and gone at
    // the end. (The loader stays loaded: vkd3d-proton has it too.)
    unsafe {
        let vulkan = LoadLibraryA(c"vulkan-1.dll".as_ptr().cast());
        if vulkan.is_null() {
            return None;
        }
        let entry = |name: &std::ffi::CStr| GetProcAddress(vulkan, name.as_ptr().cast());
        let create: Create = std::mem::transmute(entry(c"vkCreateInstance")?);
        let enumerate: Enumerate = std::mem::transmute(entry(c"vkEnumeratePhysicalDevices")?);
        let properties: Properties = std::mem::transmute(entry(c"vkGetPhysicalDeviceProperties")?);
        let destroy: Destroy = std::mem::transmute(entry(c"vkDestroyInstance")?);
        let application = ApplicationInfo {
            kind: 0,
            next: std::ptr::null(),
            name: c"victory".as_ptr(),
            version: 0,
            engine: std::ptr::null(),
            engine_version: 0,
            api: 1 << 22,
        };
        let info = InstanceInfo {
            kind: 1,
            next: std::ptr::null(),
            flags: 0,
            application: &application,
            layers: 0,
            layer_names: std::ptr::null(),
            extensions: 0,
            extension_names: std::ptr::null(),
        };
        let mut instance = 0usize;
        if create(&info, std::ptr::null(), &mut instance) != 0 {
            return None;
        }
        let mut n = 0u32;
        let mut devices = Vec::new();
        if enumerate(instance, &mut n, std::ptr::null_mut()) == 0 {
            devices.resize(n as usize, 0usize);
            if enumerate(instance, &mut n, devices.as_mut_ptr()) < 0 {
                devices.clear();
            }
            devices.truncate(n as usize);
        }
        // `VkPhysicalDeviceProperties`: API and driver versions, vendor,
        // device, device type, then 804 bytes more.
        let kinds: Vec<(u32, u32, u32)> = devices
            .iter()
            .map(|&d| {
                let mut p = [0u64; 128];
                properties(d, p.as_mut_ptr().cast());
                let w = |i: usize| (p[i / 2] >> (32 * (i % 2))) as u32;
                (w(2), w(3), w(4))
            })
            .collect();
        destroy(instance, std::ptr::null());
        if let Some(&(.., kind)) = kinds.iter().find(|&&(v, d, _)| v == vendor && d == device) {
            return Some(kind == INTEGRATED);
        }
        let gpus: Vec<u32> = kinds.iter().map(|k| k.2).filter(|&k| k != CPU).collect();
        (gpus.len() == 1).then(|| gpus[0] == INTEGRATED)
    }
}

/// What is "in use" of a card whose memory is the PC's, for the rules that
/// weigh it against `budget`: the share of the budget that what the PC has
/// free beyond `reserve` is short of `most`, the largest budget given.
/// Nothing while there is `most` free beyond the reserve, all of it when
/// the free memory is down to the reserve. So the rules' shares of the
/// budget (88 % to keep idle textures, 90 % to make more) are met at the
/// same free memory whether the budget stays or follows the free memory.
pub(crate) fn used_of_ram(budget: u64, most: u64, free: u64, reserve: u64) -> u64 {
    let beyond = free.saturating_sub(reserve).min(most);
    if most == 0 {
        return budget;
    }
    let short = u128::from(most - beyond);
    (u128::from(budget) * short / u128::from(most)) as u64
}

/// [`used_of_ram`] now, for `budget` the system gives (`None` if the free
/// memory cannot be asked).
pub(crate) fn in_use(budget: u64) -> Option<u64> {
    static MOST: AtomicU64 = AtomicU64::new(0);
    let most = MOST.fetch_max(budget, Ordering::Relaxed).max(budget);
    Some(used_of_ram(budget, most, free_ram()?, reserve()))
}

/// The PC's free memory, asked at most every quarter of a second (the
/// budget is looked at many times a frame). Under Wine what it says changes
/// about once a second: holding 2 GiB more at a time, it changed every
/// second asking of 0.9 s apart.
pub(crate) fn free_ram() -> Option<u64> {
    static FREE: AtomicU64 = AtomicU64::new(0);
    static AT: AtomicU64 = AtomicU64::new(0);
    let now = super::now_ms() + 1;
    let at = AT.load(Ordering::Relaxed);
    if at != 0 && now.saturating_sub(at) < 250 {
        return Some(FREE.load(Ordering::Relaxed));
    }
    let free = super::available_physical_ram()?;
    FREE.store(free, Ordering::Relaxed);
    AT.store(now, Ordering::Relaxed);
    Some(free)
}

/// What the memory limit of the run's own cgroup leaves it, in bytes, asked
/// at most every quarter of a second; `None` with no limit (not Linux under
/// Wine, or no folder of the process's cgroup and those above it has one).
///
/// `scripts/play.sh` runs the title in a scope of its own with a limit
/// (`--ram-limit`), so that a run that outgrows the RAM ends alone: in run 10
/// of 2026-11-28 the PC ran out of memory and systemd-oomd ended the whole
/// desktop session (gnome-shell), which looked like a restart. On an
/// integrated GPU the card's memory is in that count too (the driver's
/// buffers are shmem pages charged to the process that fills them). The
/// PC's free memory ([`super::available_physical_ram`]) is taken as no more
/// than this, so the rules that let go of memory and stop making more as it
/// runs out ([`used_of_ram`], the sweeps' idle times) do so before the
/// limit. That matters: a fault in the card's memory at the limit does not
/// end the process, it is retried for ever (a probe on the i915 driver
/// filled 610 MB of a 600 MB limit through a mapping and stood there, with
/// 5.3 million refusals in two minutes and no kill).
pub(crate) fn cgroup_room() -> Option<u64> {
    static ROOM: AtomicU64 = AtomicU64::new(0);
    static AT: AtomicU64 = AtomicU64::new(0);
    let dirs = cgroup_limited();
    if dirs.is_empty() {
        return None;
    }
    let now = super::now_ms() + 1;
    let at = AT.load(Ordering::Relaxed);
    if at != 0 && now.saturating_sub(at) < 250 {
        return Some(ROOM.load(Ordering::Relaxed));
    }
    let read = |dir: &std::path::Path, name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let room = dirs
        .iter()
        .filter_map(|(dir, _)| cgroup_room_of(&read(dir, "memory.max")?, &read(dir, "memory.current")?, &read(dir, "memory.stat")?))
        .min()?;
    ROOM.store(room, Ordering::Relaxed);
    AT.store(now, Ordering::Relaxed);
    Some(room)
}

/// The smallest of the limits [`cgroup_room`] goes by, in bytes.
pub(crate) fn cgroup_limit() -> Option<u64> {
    cgroup_limited().iter().map(|(_, max)| *max).min()
}

/// The folders, through Wine's Z: drive, of the process's cgroup and those
/// above it that have a memory limit, and their limits as they were at the
/// start, read once (and said).
fn cgroup_limited() -> &'static [(std::path::PathBuf, u64)] {
    static DIRS: OnceLock<Vec<(std::path::PathBuf, u64)>> = OnceLock::new();
    DIRS.get_or_init(|| {
        if !under_wine() {
            return Vec::new();
        }
        // Not /proc/self: under Wine that is the wineserver, which is in the
        // run's cgroup only when the run started it (run 15 found one
        // already running, read no limit, and the kernel ended it there).
        // (The wineserver's as the last resort: right when the run started it.)
        let Some(own) = crate::usage::own()
            .and_then(|dir| std::fs::read_to_string(crate::usage::linux(&format!("{dir}/cgroup"))).ok())
            .or_else(|| std::fs::read_to_string(r"Z:\proc\self\cgroup").ok())
        else {
            tracing::warn!("this process's cgroup was not found: the run's memory limit is not known");
            return Vec::new();
        };
        let limited: Vec<(std::path::PathBuf, u64)> = cgroup_dirs(&own)
            .into_iter()
            .filter_map(|dir| {
                let max = std::fs::read_to_string(dir.join("memory.max")).ok()?.trim().parse::<u64>().ok()?;
                Some((dir, max))
            })
            .collect();
        for (dir, max) in &limited {
            tracing::info!(
                "the run's memory has a limit: {} MB (memory.max of {}); the PC's free memory counts as no more than what it leaves",
                max >> 20,
                dir.display()
            );
        }
        limited
    })
}

/// The cgroup folders of a process whose `/proc/<pid>/cgroup` is `own` (the
/// version 2 line, `0::/a/b`), its own first and then those above it up to
/// the top's child, as Wine's Z: drive names them. A folder whose name has a
/// backslash (systemd's `\x2d` escapes) cannot be named through Z:, so only
/// those above it are.
pub(crate) fn cgroup_dirs(own: &str) -> Vec<std::path::PathBuf> {
    let Some(path) = own.lines().find_map(|l| l.strip_prefix("0::")) else {
        return Vec::new();
    };
    let parts: Vec<&str> = path.trim().split('/').filter(|p| !p.is_empty()).collect();
    let usable = parts.iter().position(|p| p.contains('\\')).unwrap_or(parts.len());
    (1..=usable)
        .rev()
        .map(|n| {
            let mut dir = std::path::PathBuf::from(r"Z:\sys\fs\cgroup");
            dir.extend(&parts[..n]);
            dir
        })
        .collect()
}

/// What a cgroup's limit leaves, from its `memory.max`, `memory.current`
/// and `memory.stat`: what is under the limit and not in use, and the page
/// cache in use that the kernel takes back first (its file pages but the
/// shmem ones, which hold the card's memory here and cannot be let go
/// without swap). `None` for no limit (`max`).
pub(crate) fn cgroup_room_of(max: &str, current: &str, stat: &str) -> Option<u64> {
    let max = max.trim().parse::<u64>().ok()?;
    let current = current.trim().parse::<u64>().ok()?;
    let field = |name: &str| {
        stat.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    let cache = field("file").saturating_sub(field("shmem")).min(current);
    Some(max.saturating_sub(current) + cache)
}

/// The free memory the card's use leaves the PC ([`used_of_ram`]): an
/// eighth of the PC's memory, or of the run's memory limit if that is less
/// ([`cgroup_limit`]), at least 2 GiB (`VICTORY_RAM_RESERVE_MB`).
pub(crate) fn reserve() -> u64 {
    static RESERVE: OnceLock<u64> = OnceLock::new();
    *RESERVE.get_or_init(|| {
        if let Some(mb) = std::env::var("VICTORY_RAM_RESERVE_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            return mb << 20;
        }
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: plain data the call fills in.
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: a sized structure.
        let total = if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 {
            m.ullTotalPhys
        } else {
            0
        };
        let total = cgroup_limit().map_or(total, |limit| total.min(limit));
        (total / 8).max(2 << 30)
    })
}

#[cfg(test)]
mod tests {
    use super::used_of_ram;

    #[test]
    fn a_cgroup_s_folders_are_named_from_its_own_up() {
        let own = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/victory-run-7.scope\n";
        let dirs: Vec<String> = super::cgroup_dirs(own).iter().map(|d| d.display().to_string()).collect();
        assert_eq!(dirs.len(), 5);
        assert_eq!(
            dirs[0],
            r"Z:\sys\fs\cgroup\user.slice\user-1000.slice\user@1000.service\app.slice\victory-run-7.scope"
        );
        assert_eq!(dirs[4], r"Z:\sys\fs\cgroup\user.slice");
        // systemd's escapes cannot be named through Z:: the folders above.
        let escaped = r"0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-google\x2dchrome-9.scope";
        assert_eq!(super::cgroup_dirs(escaped).len(), 4);
        // Version 1 lines only, or nothing: none.
        assert!(super::cgroup_dirs("12:memory:/user.slice\n").is_empty());
        assert!(super::cgroup_dirs("").is_empty());
    }

    #[test]
    fn a_cgroup_s_room_counts_the_page_cache_but_not_shmem() {
        let mib = 1u64 << 20;
        let stat = format!("anon {}\nfile {}\nfile_mapped 1\nshmem {}\n", 100 * mib, 700 * mib, 600 * mib);
        // 1000 MiB limit, 900 in use of which 100 are cache it can take back.
        let room = super::cgroup_room_of(&format!("{}\n", 1000 * mib), &format!("{}\n", 900 * mib), &stat);
        assert_eq!(room, Some(200 * mib));
        // No limit.
        assert_eq!(super::cgroup_room_of("max\n", "5", &stat), None);
        // Over the limit (it was lowered): only the cache.
        assert_eq!(super::cgroup_room_of("100", "200", "file 50\nshmem 0\n"), Some(50));
    }

    /// Under Wine in a scope with a limit (`systemd-run --user --scope -p
    /// MemoryMax=...`, the limit in MiB in `VICTORY_TEST_CGROUP_LIMIT_MB`),
    /// the limit is read through Z: and the free memory goes by it.
    #[test]
    fn under_wine_the_run_s_memory_limit_is_read() {
        let Some(mb) = std::env::var("VICTORY_TEST_CGROUP_LIMIT_MB").ok().and_then(|v| v.parse::<u64>().ok()) else {
            return;
        };
        assert!(super::under_wine());
        assert_eq!(super::cgroup_limit(), Some(mb << 20));
        let room = super::cgroup_room().expect("the room under the limit");
        assert!(room <= mb << 20);
        // (The room is asked again after a quarter of a second: some slack.)
        let free = super::super::available_physical_ram().unwrap();
        assert!(free <= room + (64 << 20), "free {free} room {room}");
        eprintln!("limit {mb} MiB, room {} MiB, reserve {} MiB", room >> 20, super::reserve() >> 20);
    }

    #[test]
    fn what_is_in_use_follows_the_free_memory() {
        let gib = 1u64 << 30;
        let (most, reserve) = (21 * gib, 2 * gib);
        // The largest budget's worth free beyond the reserve: nothing.
        assert_eq!(used_of_ram(most, most, 25 * gib, reserve), 0);
        // 6 GiB free, 2 of them the reserve: 4 of the 21 left.
        assert_eq!(used_of_ram(most, most, 6 * gib, reserve), 17 * gib);
        // Down to the reserve or below: all of it.
        assert_eq!(used_of_ram(most, most, 2 * gib, reserve), most);
        assert_eq!(used_of_ram(most, most, gib, reserve), most);
        // So the rules let go of idle textures from 2.5 GiB beyond the
        // reserve down (88 % of the budget in use), and make no more host
        // textures under 2.1 (90 %).
        let share = |free: u64, budget: u64| {
            used_of_ram(budget, most, free, reserve) as f64 / budget as f64
        };
        assert!(share(reserve + 25 * gib / 10, most) >= 0.88);
        assert!(share(reserve + 3 * gib, most) < 0.88);
        // The same where the budget is nine tenths of the free memory, as
        // DXVK gives on Intel: the shares are met at the same free memory.
        for free in [3 * gib, 4 * gib + gib / 2, 5 * gib, 9 * gib] {
            let budget = free / 10 * 9;
            assert!((share(free, budget) - share(free, most)).abs() < 1e-6);
        }
        // No budget seen: all of it.
        assert_eq!(used_of_ram(gib, 0, 9 * gib, reserve), gib);
    }
}
