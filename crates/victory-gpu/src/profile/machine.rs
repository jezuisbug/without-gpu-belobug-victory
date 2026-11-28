//! What the machine is, in one place: the adapter, what Direct3D 12 and
//! (under Wine) Vulkan say it can do, Wine's own facts, the processor and
//! the memory. Each fact the run decides by says how it was known: under
//! Wine, Direct3D's answers are vkd3d-proton's (no device has UMA, budgets
//! read 0 MB in use), so the device type is Vulkan's.
//!
//! `victory profile` gathers it with a device of its own and writes it as
//! JSON (`machine-profile.json` in the cache folder, [`VERSION`]); `victory
//! run` takes the cheap part (adapter and Vulkan, no device) through
//! [`super::detect`].

use std::ffi::{CStr, c_char, c_void};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use super::json::Json;

/// The profile file's format: raised whenever a field changes meaning.
pub const VERSION: u64 = 1;

#[derive(Debug, Clone)]
pub struct Adapter {
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    pub revision: u32,
    /// The user-mode driver's version as DXGI gives it (a.b.c.d).
    pub driver: Option<String>,
    pub dedicated_mb: u64,
    pub shared_mb: u64,
    /// The budgets the system gives now, local and non-local (MiB).
    pub budget_mb: Option<(u64, u64)>,
}

#[derive(Debug, Clone)]
pub struct D3d12 {
    pub shader_model: String,
    pub mesh_shader_tier: i32,
    pub barycentrics: bool,
    pub wave_lanes: (u32, u32),
    pub doubles: bool,
    pub int64: bool,
    pub raytracing_tier: i32,
    pub resource_binding_tier: i32,
    pub uma: bool,
    pub cache_coherent_uma: bool,
}

#[derive(Debug, Clone)]
pub struct VulkanDevice {
    pub name: String,
    pub kind: &'static str,
    pub vendor: u32,
    pub device: u32,
    pub api: String,
    pub driver_name: String,
    pub driver_info: String,
    /// The extensions the layer's paths depend on, and whether it has each.
    pub extensions: Vec<(&'static str, bool)>,
}

#[derive(Debug, Clone)]
pub struct Wine {
    pub version: String,
    /// /dev/ntsync is there (Wine uses it only if it can open it).
    pub ntsync_device: bool,
    pub fsync: Option<String>,
    pub esync: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Cpu {
    pub brand: String,
    pub logical: u32,
    /// By efficiency class (higher is faster): processor sets, cores, and
    /// the largest last-level cache one of them shares (KiB).
    pub classes: Vec<(u8, u32, u32, u32)>,
    pub avx2: bool,
    pub avx512f: bool,
    pub bmi2: bool,
    pub f16c: bool,
}

#[derive(Debug, Clone)]
pub struct Memory {
    pub total_mb: u64,
    pub free_mb: u64,
    pub commit_limit_mb: u64,
    pub commit_free_mb: u64,
    /// Under Wine in a cgroup with a limit (play.sh `--ram-limit`): the
    /// limit and what is left of it.
    pub limit_mb: Option<u64>,
    pub room_mb: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Machine {
    pub adapter: Option<Adapter>,
    pub d3d12: Option<D3d12>,
    pub vulkan: Option<Vec<VulkanDevice>>,
    pub wine: Option<Wine>,
    pub cpu: Cpu,
    pub memory: Memory,
}

/// The machine; with `device`, a Direct3D 12 device is made on the chosen
/// adapter to ask what it can do (some hundred milliseconds).
pub fn gather(device: bool) -> Machine {
    let chosen = super::chosen_adapter();
    Machine {
        adapter: chosen.as_ref().map(|(a, d)| adapter(a, d)),
        d3d12: device.then(d3d12).flatten(),
        vulkan: vulkan_devices(),
        wine: wine(),
        cpu: cpu(),
        memory: memory(),
    }
}

fn adapter(adapter: &IDXGIAdapter1, desc: &DXGI_ADAPTER_DESC1) -> Adapter {
    // SAFETY: plain queries of a live adapter.
    let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok().map(|v| {
        let v = v as u64;
        format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xffff, (v >> 16) & 0xffff, v & 0xffff)
    });
    let budget_mb = adapter.cast::<IDXGIAdapter3>().ok().and_then(|a| {
        let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut other = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries into our structures.
        unsafe {
            a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local).ok()?;
            a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut other).ok()?;
        }
        Some((local.Budget >> 20, other.Budget >> 20))
    });
    Adapter {
        name: String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_owned(),
        vendor: desc.VendorId,
        device: desc.DeviceId,
        revision: desc.Revision,
        driver,
        dedicated_mb: (desc.DedicatedVideoMemory as u64) >> 20,
        shared_mb: (desc.SharedSystemMemory as u64) >> 20,
        budget_mb,
    }
}

/// A feature structure filled for `feature`, if the device answers.
fn feature<T: Default>(device: &ID3D12Device, feature: D3D12_FEATURE, mut data: T) -> Option<T> {
    // SAFETY: a structure of the feature's type and its size.
    unsafe { device.CheckFeatureSupport(feature, (&raw mut data).cast(), size_of::<T>() as u32) }.ok()?;
    Some(data)
}

fn d3d12() -> Option<D3d12> {
    let device = match victory_shader::emit::host::create_preferred_device() {
        Ok(device) => device,
        Err(e) => {
            tracing::warn!(error = %e, "no Direct3D 12 device to ask what it can do");
            return None;
        }
    };
    // The highest model the device takes, asked from the highest down.
    let shader_model = [0x69, 0x68, 0x67, 0x66, 0x65, 0x64, 0x63, 0x62, 0x61, 0x60]
        .into_iter()
        .find_map(|m| {
            let asked = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL(m) };
            feature(&device, D3D12_FEATURE_SHADER_MODEL, asked).map(|d| d.HighestShaderModel.0)
        })
        .map_or_else(|| "unknown".to_owned(), |m| format!("{}.{}", m >> 4, m & 0xf));
    let o = feature(&device, D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS::default()).unwrap_or_default();
    let o1 = feature(&device, D3D12_FEATURE_D3D12_OPTIONS1, D3D12_FEATURE_DATA_D3D12_OPTIONS1::default()).unwrap_or_default();
    let o3 = feature(&device, D3D12_FEATURE_D3D12_OPTIONS3, D3D12_FEATURE_DATA_D3D12_OPTIONS3::default()).unwrap_or_default();
    let o5 = feature(&device, D3D12_FEATURE_D3D12_OPTIONS5, D3D12_FEATURE_DATA_D3D12_OPTIONS5::default()).unwrap_or_default();
    let o7 = feature(&device, D3D12_FEATURE_D3D12_OPTIONS7, D3D12_FEATURE_DATA_D3D12_OPTIONS7::default()).unwrap_or_default();
    let arch = feature(&device, D3D12_FEATURE_ARCHITECTURE1, D3D12_FEATURE_DATA_ARCHITECTURE1::default()).unwrap_or_default();
    Some(D3d12 {
        shader_model,
        mesh_shader_tier: o7.MeshShaderTier.0,
        barycentrics: o3.BarycentricsSupported.as_bool(),
        wave_lanes: (o1.WaveLaneCountMin, o1.WaveLaneCountMax),
        doubles: o.DoublePrecisionFloatShaderOps.as_bool(),
        int64: o1.Int64ShaderOps.as_bool(),
        raytracing_tier: o5.RaytracingTier.0,
        resource_binding_tier: o.ResourceBindingTier.0,
        uma: arch.UMA.as_bool(),
        cache_coherent_uma: arch.CacheCoherentUMA.as_bool(),
    })
}

/// The Vulkan extensions the layer's paths depend on.
const EXTENSIONS: [&str; 10] = [
    "VK_EXT_mesh_shader",
    "VK_KHR_fragment_shader_barycentric",
    "VK_EXT_subgroup_size_control",
    "VK_EXT_shader_image_atomic_int64",
    "VK_KHR_ray_query",
    "VK_KHR_acceleration_structure",
    "VK_EXT_memory_budget",
    "VK_EXT_descriptor_buffer",
    "VK_AMD_buffer_marker",
    "VK_EXT_device_fault",
];

/// Vulkan's devices, by the system's loader (`vulkan-1.dll`; under Wine,
/// winevulkan's, which shows the Linux driver's). `None` without one.
fn vulkan_devices() -> Option<Vec<VulkanDevice>> {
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
    type InstanceProc = unsafe extern "system" fn(usize, *const c_char) -> *const c_void;
    type Enumerate = unsafe extern "system" fn(usize, *mut u32, *mut usize) -> i32;
    type Properties2 = unsafe extern "system" fn(usize, *mut c_void);
    type Extensions = unsafe extern "system" fn(usize, *const c_char, *mut u32, *mut c_void) -> i32;
    type Destroy = unsafe extern "system" fn(usize, *const c_void);
    const PROPERTIES_2: u32 = 1_000_059_001;
    const DRIVER_PROPERTIES: u32 = 1_000_196_000;
    // SAFETY: Vulkan's loader and entry points with their signatures;
    // structures laid out as Vulkan's (x64): `VkPhysicalDeviceProperties2`
    // has its properties from byte 16 (API version, driver version, vendor,
    // device, type, then the name at 36), `VkPhysicalDeviceDriverProperties`
    // its driver id at 16, name at 20 and information at 276; an extension's
    // record is a 256-byte name and its version. The buffers are larger
    // than either. The instance is ours and gone at the end.
    unsafe {
        let vulkan = LoadLibraryA(c"vulkan-1.dll".as_ptr().cast());
        if vulkan.is_null() {
            return None;
        }
        let create: Create = std::mem::transmute(GetProcAddress(vulkan, c"vkCreateInstance".as_ptr().cast())?);
        let proc: InstanceProc = std::mem::transmute(GetProcAddress(vulkan, c"vkGetInstanceProcAddr".as_ptr().cast())?);
        let application = ApplicationInfo {
            kind: 0,
            next: std::ptr::null(),
            name: c"victory profile".as_ptr(),
            version: 0,
            engine: std::ptr::null(),
            engine_version: 0,
            api: (1 << 22) | (2 << 12),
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
        let entry = |name: &CStr| -> *const c_void { proc(instance, name.as_ptr()) };
        let (enumerate, properties, extensions, destroy) = (
            entry(c"vkEnumeratePhysicalDevices"),
            entry(c"vkGetPhysicalDeviceProperties2"),
            entry(c"vkEnumerateDeviceExtensionProperties"),
            entry(c"vkDestroyInstance"),
        );
        if [enumerate, properties, extensions, destroy].iter().any(|p| p.is_null()) {
            return None;
        }
        let enumerate: Enumerate = std::mem::transmute(enumerate);
        let properties: Properties2 = std::mem::transmute(properties);
        let extensions: Extensions = std::mem::transmute(extensions);
        let destroy: Destroy = std::mem::transmute(destroy);
        let mut n = 0u32;
        let mut devices = Vec::new();
        if enumerate(instance, &mut n, std::ptr::null_mut()) == 0 {
            devices.resize(n as usize, 0usize);
            if enumerate(instance, &mut n, devices.as_mut_ptr()) < 0 {
                devices.clear();
            }
            devices.truncate(n as usize);
        }
        let text = |bytes: &[u8]| CStr::from_bytes_until_nul(bytes).map_or_else(|_| String::new(), |s| s.to_string_lossy().into_owned());
        let found = devices
            .iter()
            .map(|&d| {
                let mut driver = [0u64; 80];
                driver.as_mut_ptr().cast::<u32>().write(DRIVER_PROPERTIES);
                let mut props = [0u64; 128];
                props.as_mut_ptr().cast::<u32>().write(PROPERTIES_2);
                props.as_mut_ptr().cast::<u8>().add(8).cast::<*mut c_void>().write(driver.as_mut_ptr().cast());
                properties(d, props.as_mut_ptr().cast());
                let bytes = std::slice::from_raw_parts(props.as_ptr().cast::<u8>(), 1024);
                let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
                let driver_bytes = std::slice::from_raw_parts(driver.as_ptr().cast::<u8>(), 640);
                let api = word(16);
                let mut count = 0u32;
                let mut have = Vec::new();
                if extensions(d, std::ptr::null(), &mut count, std::ptr::null_mut()) == 0 {
                    let mut records = vec![0u8; count as usize * 260];
                    if extensions(d, std::ptr::null(), &mut count, records.as_mut_ptr().cast()) >= 0 {
                        have = records.chunks(260).take(count as usize).map(text).collect();
                    }
                }
                VulkanDevice {
                    name: text(&bytes[36..292]),
                    kind: match word(32) {
                        1 => "integrated",
                        2 => "discrete",
                        3 => "virtual",
                        4 => "cpu",
                        _ => "other",
                    },
                    vendor: word(24),
                    device: word(28),
                    api: format!("{}.{}.{}", (api >> 22) & 0x7f, (api >> 12) & 0x3ff, api & 0xfff),
                    driver_name: text(&driver_bytes[20..276]),
                    driver_info: text(&driver_bytes[276..532]),
                    extensions: EXTENSIONS.iter().map(|&e| (e, have.iter().any(|h| h == e))).collect(),
                }
            })
            .collect();
        destroy(instance, std::ptr::null());
        Some(found)
    }
}

/// Whether this process runs under Wine (ntdll has `wine_get_version`).
pub fn on_wine() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: ntdll is always loaded; only an export's presence is asked.
        unsafe { GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr().cast()), c"wine_get_version".as_ptr().cast()).is_some() }
    })
}

fn wine() -> Option<Wine> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    type Version = unsafe extern "C" fn() -> *const c_char;
    // SAFETY: ntdll is always loaded; Wine's export has this signature and
    // gives a static string.
    let version = unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        let f: Version = std::mem::transmute(GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast())?);
        CStr::from_ptr(f()).to_string_lossy().into_owned()
    };
    Some(Wine {
        version,
        // (Wine's Z: drive is the Linux root.)
        ntsync_device: std::path::Path::new(r"Z:\dev\ntsync").exists(),
        fsync: std::env::var("WINEFSYNC").ok(),
        esync: std::env::var("WINEESYNC").ok(),
    })
}

fn cpu() -> Cpu {
    let brand = {
        use std::arch::x86_64::__cpuid;
        // (The brand leaves are asked only if the highest extended leaf
        // has them.)
        if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
            let words: Vec<u32> = (0x8000_0002..=0x8000_0004u32)
                .flat_map(|leaf| {
                    let r = __cpuid(leaf);
                    [r.eax, r.ebx, r.ecx, r.edx]
                })
                .collect();
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            String::from_utf8_lossy(&bytes).trim_matches(['\0', ' ']).to_owned()
        } else {
            String::new()
        }
    };
    let sets = crate::cores::cpu_sets();
    let l3 = crate::cores::l3_of_sets();
    let mut classes: Vec<(u8, u32, u32, u32)> = Vec::new();
    let mut kinds: Vec<u8> = sets.iter().map(|s| s.1).collect();
    kinds.sort_unstable();
    kinds.dedup();
    for class in kinds.into_iter().rev() {
        let of: Vec<&(u32, u8, u8)> = sets.iter().filter(|s| s.1 == class).collect();
        let mut cores: Vec<u8> = of.iter().map(|s| s.2).collect();
        cores.sort_unstable();
        cores.dedup();
        let cache = of.iter().filter_map(|s| l3.iter().find(|l| l.0 == s.0).map(|l| l.1)).max().unwrap_or(0);
        classes.push((class, of.len() as u32, cores.len() as u32, cache >> 10));
    }
    Cpu {
        brand,
        logical: std::thread::available_parallelism().map_or(0, |n| n.get() as u32),
        classes,
        avx2: std::arch::is_x86_feature_detected!("avx2"),
        avx512f: std::arch::is_x86_feature_detected!("avx512f"),
        bmi2: std::arch::is_x86_feature_detected!("bmi2"),
        f16c: std::arch::is_x86_feature_detected!("f16c"),
    }
}

fn memory() -> Memory {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data, all zeros valid; the call fills a sized structure.
    let mut s: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    s.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: as above.
    let ok = unsafe { GlobalMemoryStatusEx(&mut s) } != 0;
    let mb = |v: u64| if ok { v >> 20 } else { 0 };
    Memory {
        total_mb: mb(s.ullTotalPhys),
        free_mb: mb(s.ullAvailPhys),
        commit_limit_mb: mb(s.ullTotalPageFile),
        commit_free_mb: mb(s.ullAvailPageFile),
        limit_mb: crate::host::shared::cgroup_limit().map(|l| l >> 20),
        room_mb: crate::host::shared::cgroup_room().map(|l| l >> 20),
    }
}

fn hex(n: u32) -> Json {
    Json::str(format!("{n:#06x}"))
}

impl Machine {
    /// The device type the run goes by, and how it was known: Direct3D's
    /// UMA where it says yes (vkd3d-proton never does), else Vulkan's type
    /// of the device with the adapter's numbers, else DXGI's memory.
    pub fn integrated(&self) -> Option<(bool, &'static str)> {
        let a = self.adapter.as_ref()?;
        if let Some(v) = std::env::var_os("VICTORY_SHARED_MEMORY") {
            return Some((v == "1", "VICTORY_SHARED_MEMORY"));
        }
        if self.d3d12.as_ref().is_some_and(|d| d.uma) {
            return Some((true, "Direct3D (UMA)"));
        }
        let vulkan = self.vulkan.as_deref().unwrap_or_default();
        if let Some(v) = vulkan.iter().find(|v| (v.vendor, v.device) == (a.vendor, a.device)) {
            return Some((v.kind == "integrated", "Vulkan's device type"));
        }
        let gpus: Vec<&VulkanDevice> = vulkan.iter().filter(|v| v.kind != "cpu").collect();
        if let [one] = gpus[..] {
            return Some((one.kind == "integrated", "Vulkan's device type (the one GPU there is)"));
        }
        Some((a.dedicated_mb < 1024, "the memory DXGI says is its own"))
    }

    pub fn to_json(&self, picks: &super::Picks) -> Json {
        let adapter = Json::opt(self.adapter.as_ref(), |a| {
            Json::obj([
                ("name", Json::str(&a.name)),
                ("vendor", hex(a.vendor)),
                ("device", hex(a.device)),
                ("revision", Json::U(a.revision.into())),
                ("driver", Json::opt(a.driver.clone(), Json::Str)),
                ("dedicated_mb", Json::U(a.dedicated_mb)),
                ("shared_mb", Json::U(a.shared_mb)),
                ("budget_local_mb", Json::opt(a.budget_mb, |b| Json::U(b.0))),
                ("budget_non_local_mb", Json::opt(a.budget_mb, |b| Json::U(b.1))),
            ])
        });
        let integrated = Json::opt(self.integrated(), |(i, how)| Json::obj([("integrated", Json::Bool(i)), ("how", Json::str(how))]));
        let d3d12 = Json::opt(self.d3d12.as_ref(), |d| {
            Json::obj([
                ("shader_model", Json::str(&d.shader_model)),
                ("mesh_shader_tier", Json::I(d.mesh_shader_tier.into())),
                ("barycentrics", Json::Bool(d.barycentrics)),
                ("wave_lanes_min", Json::U(d.wave_lanes.0.into())),
                ("wave_lanes_max", Json::U(d.wave_lanes.1.into())),
                ("doubles", Json::Bool(d.doubles)),
                ("int64", Json::Bool(d.int64)),
                ("raytracing_tier", Json::I(d.raytracing_tier.into())),
                ("resource_binding_tier", Json::I(d.resource_binding_tier.into())),
                ("uma", Json::Bool(d.uma)),
                ("cache_coherent_uma", Json::Bool(d.cache_coherent_uma)),
            ])
        });
        let vulkan = Json::opt(self.vulkan.as_ref(), |all| {
            Json::Arr(
                all.iter()
                    .map(|v| {
                        Json::obj([
                            ("name", Json::str(&v.name)),
                            ("type", Json::str(v.kind)),
                            ("vendor", hex(v.vendor)),
                            ("device", hex(v.device)),
                            ("api", Json::str(&v.api)),
                            ("driver_name", Json::str(&v.driver_name)),
                            ("driver_info", Json::str(&v.driver_info)),
                            ("extensions", Json::obj(v.extensions.iter().map(|&(e, has)| (e, Json::Bool(has))))),
                        ])
                    })
                    .collect(),
            )
        });
        let wine = Json::opt(self.wine.as_ref(), |w| {
            Json::obj([
                ("version", Json::str(&w.version)),
                ("ntsync_device", Json::Bool(w.ntsync_device)),
                ("WINEFSYNC", Json::opt(w.fsync.clone(), Json::Str)),
                ("WINEESYNC", Json::opt(w.esync.clone(), Json::Str)),
                // (Its releases carry no version string to read.)
                ("vkd3d_proton_version", Json::Null),
            ])
        });
        let c = &self.cpu;
        let cpu = Json::obj([
            ("brand", Json::str(&c.brand)),
            ("logical", Json::U(c.logical.into())),
            (
                "classes",
                Json::Arr(
                    c.classes
                        .iter()
                        .map(|&(class, sets, cores, l3)| {
                            Json::obj([
                                ("efficiency_class", Json::U(class.into())),
                                ("sets", Json::U(sets.into())),
                                ("cores", Json::U(cores.into())),
                                ("l3_kb", Json::U(l3.into())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("avx2", Json::Bool(c.avx2)),
            ("avx512f", Json::Bool(c.avx512f)),
            ("bmi2", Json::Bool(c.bmi2)),
            ("f16c", Json::Bool(c.f16c)),
        ]);
        let m = &self.memory;
        let memory = Json::obj([
            ("total_mb", Json::U(m.total_mb)),
            ("free_mb", Json::U(m.free_mb)),
            ("commit_limit_mb", Json::U(m.commit_limit_mb)),
            ("commit_free_mb", Json::U(m.commit_free_mb)),
            ("run_limit_mb", Json::opt(m.limit_mb, Json::U)),
            ("run_room_mb", Json::opt(m.room_mb, Json::U)),
        ]);
        Json::obj([
            ("version", Json::U(VERSION)),
            ("adapter", adapter),
            ("device_type", integrated),
            ("d3d12", d3d12),
            ("vulkan", vulkan),
            ("wine", wine),
            ("cpu", cpu),
            ("memory", memory),
            ("picks", picks.to_json()),
        ])
    }

    /// A few lines for people.
    pub fn summary(&self, picks: &super::Picks) -> String {
        let mut out = String::new();
        let mut line = |s: String| {
            out.push_str(&s);
            out.push('\n');
        };
        match &self.adapter {
            Some(a) => line(format!(
                "adapter   {} ({:#06x}:{:#06x}), driver {}, {} MB its own and {} MB shared as DXGI counts them",
                a.name,
                a.vendor,
                a.device,
                a.driver.as_deref().unwrap_or("unknown"),
                a.dedicated_mb,
                a.shared_mb
            )),
            None => line("adapter   none answered".to_owned()),
        }
        if let Some((integrated, how)) = self.integrated() {
            line(format!(
                "type      {} (by {how})",
                if integrated { "integrated: its memory is the PC's" } else { "a card of its own" }
            ));
        }
        if let Some(d) = &self.d3d12 {
            line(format!(
                "d3d12     shader model {}, mesh shaders {}, barycentrics {}, waves {}-{}, doubles {}, ray tracing tier {:#x}, UMA {}",
                d.shader_model,
                if d.mesh_shader_tier > 0 { "yes" } else { "no (emulated)" },
                if d.barycentrics { "yes" } else { "no (emulated)" },
                d.wave_lanes.0,
                d.wave_lanes.1,
                if d.doubles { "yes" } else { "no" },
                d.raytracing_tier,
                d.uma
            ));
        }
        for v in self.vulkan.iter().flatten().filter(|v| v.kind != "cpu") {
            let has: Vec<&str> = v.extensions.iter().filter(|e| e.1).map(|e| e.0).collect();
            line(format!("vulkan    {} ({}), {} {}, Vulkan {}; has {}", v.name, v.kind, v.driver_name, v.driver_info, v.api, has.join(" ")));
        }
        if let Some(w) = &self.wine {
            line(format!(
                "wine      {}, /dev/ntsync {}, WINEFSYNC={}",
                w.version,
                if w.ntsync_device { "there" } else { "not there" },
                w.fsync.as_deref().unwrap_or("unset")
            ));
        }
        let c = &self.cpu;
        let classes: Vec<String> =
            c.classes.iter().map(|&(class, sets, cores, l3)| format!("class {class}: {cores} cores, {sets} threads, L3 {} MB", l3 >> 10)).collect();
        line(format!(
            "cpu       {}, {} threads ({}), AVX2 {}, AVX-512 {}",
            c.brand,
            c.logical,
            classes.join("; "),
            c.avx2,
            c.avx512f
        ));
        let m = &self.memory;
        line(format!(
            "memory    {} MB, {} MB free, commit limit {} MB{}",
            m.total_mb,
            m.free_mb,
            m.commit_limit_mb,
            m.limit_mb.map_or_else(String::new, |l| format!(", the run's limit {l} MB"))
        ));
        for p in &picks.lines {
            line(format!("pick      {p}"));
        }
        out
    }
}
