//! What the run uses of the machine, a line in the log every few seconds
//! (`VICTORY_USAGE_SECONDS`, 5; `0`: none): the CPU, the GPU, the disk and
//! the memory, each from the system's own count and saying which.
//!
//! The frame line's "waiting for the card" is how long the submitting
//! thread stood waiting, not how busy the card was: with submissions sent
//! ahead it is 0.0 whether the card works or not, which read as "the GPU is
//! at zero". The GPU here is the kernel's count of this process's work on
//! each engine of the card (Linux's DRM client counters, `drm-engine-*` in
//! `/proc/<pid>/fdinfo`, which Mesa's driver's handles carry; under Wine
//! the process is a Linux process and `Z:` the Linux root: [`own`]), the same count
//! `intel_gpu_top`, `nvtop` and the desktops' monitors show per process.
//!
//! - CPU: this process's time on all threads (`GetProcessTimes`), as a
//!   share of one thread (`400 %`: four threads' worth), and the PC's
//!   (`GetSystemTimes`).
//! - GPU: busy share of each engine the kernel counts (`render`, `copy`,
//!   `video`; an engine with several units counts as their sum), the
//!   card's clock now and its highest (`gt_act_freq_mhz`, `gt_max_freq_mhz`)
//!   and the PC's memory the card holds for this process
//!   (`drm-resident-*`). Not read on Windows itself yet (its Task Manager
//!   shows it).
//! - Disk: bytes this process read from and wrote to storage
//!   (`/proc/<pid>/io` `read_bytes`/`write_bytes`; on Windows every read and
//!   write, `GetProcessIoCounters`), and the busiest disk's own count
//!   (`/proc/diskstats`: bytes and the share of the time it was busy).
//! - Memory: this process's resident memory (`VmRSS`, else the working
//!   set), the PC's free memory, and the run's limit (play.sh
//!   `--ram-limit`).

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A path of the Linux side under Wine (`Z:` is its root).
pub(crate) fn linux(path: &str) -> String {
    format!("Z:{}", path.replace('/', "\\"))
}

/// This process's own folder under `/proc`. Not `/proc/self`: under Wine
/// the wineserver opens the files, and `self` there is the wineserver
/// (measured: its `status` says `Name: wineserver`). The process is found
/// by a thread name of its own: Wine gives a thread's description to the
/// Linux thread (`comm`), so the calling thread is named something no
/// other thread is, looked for among Wine's processes, and named back.
pub(crate) fn own() -> Option<&'static str> {
    static OWN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OWN.get_or_init(|| {
        if !crate::profile::machine::on_wine() {
            return None;
        }
        use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThread, SetThreadDescription};
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        // SAFETY: a plain query.
        let mark = format!("vu{:012x}", (now ^ (u64::from(unsafe { GetCurrentProcessId() }) << 40)) & 0xffff_ffff_ffff);
        let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let named = wide(&mark);
        // SAFETY: the current thread's pseudo handle and a terminated name.
        unsafe { SetThreadDescription(GetCurrentThread(), named.as_ptr()) };
        let found = std::fs::read_dir(linux("/proc")).ok().and_then(|procs| {
            procs.flatten().find_map(|p| {
                let pid = p.file_name().to_string_lossy().into_owned();
                if !pid.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                // Only Wine's processes.
                let cmdline = std::fs::read(linux(&format!("/proc/{pid}/cmdline"))).ok()?;
                if !String::from_utf8_lossy(&cmdline).to_lowercase().contains(".exe") {
                    return None;
                }
                let tasks = std::fs::read_dir(linux(&format!("/proc/{pid}/task"))).ok()?;
                tasks
                    .flatten()
                    .any(|t| {
                        read(&linux(&format!("/proc/{pid}/task/{}/comm", t.file_name().to_string_lossy())))
                            .is_some_and(|c| c.trim() == mark)
                    })
                    .then(|| format!("/proc/{pid}"))
            })
        });
        let back = wide(&std::thread::current().name().unwrap_or("victory").chars().take(15).collect::<String>());
        // SAFETY: as above.
        unsafe { SetThreadDescription(GetCurrentThread(), back.as_ptr()) };
        match &found {
            Some(dir) => tracing::info!(folder = %dir, "this process on the Linux side, for the usage line"),
            None => tracing::warn!("this process was not found on the Linux side: the usage line has no GPU, disk or resident memory of its own"),
        }
        found
    })
    .as_deref()
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// A field `name:` of a `key: value` text, its first word as a number.
fn field(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name))
        .and_then(|rest| rest.trim_start_matches(':').split_whitespace().next())
        .and_then(|v| v.parse().ok())
}

/// The kernel's count of this process's GPU work.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gpu {
    /// Driver ("i915", "xe", "amdgpu") and PCI place of the card.
    pub driver: String,
    pub pdev: String,
    /// Per engine: busy nanoseconds summed over our clients, and units.
    pub engines: BTreeMap<String, (u64, u64)>,
    /// Per client and engine: busy nanoseconds. A client first seen in a
    /// later look counts from there (its time before may lie before the
    /// look that missed it: the fds are looked for every 30 s).
    pub busy: BTreeMap<(u64, String), u64>,
    /// The PC's memory (or the card's) resident for our clients, KiB.
    pub resident_kb: u64,
    pub clients: usize,
}

/// The DRM clients' counters in fdinfo texts, each client once.
pub fn gpu_of(texts: impl IntoIterator<Item = String>) -> Option<Gpu> {
    let mut seen = HashSet::new();
    let mut g = Gpu::default();
    for text in texts {
        let Some(driver) = text.lines().find_map(|l| l.strip_prefix("drm-driver:")) else {
            continue;
        };
        let id = field(&text, "drm-client-id").unwrap_or(u64::MAX);
        if !seen.insert(id) {
            continue;
        }
        g.clients += 1;
        g.driver = driver.trim().to_owned();
        if let Some(p) = text.lines().find_map(|l| l.strip_prefix("drm-pdev:")) {
            g.pdev = p.trim().to_owned();
        }
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            if let Some(engine) = key.strip_prefix("drm-engine-capacity-") {
                let units = value.parse().unwrap_or(1).max(1);
                g.engines.entry(engine.to_owned()).or_insert((0, 1)).1 = units;
            } else if let Some(engine) = key.strip_prefix("drm-engine-")
                && let Some(ns) = value.strip_suffix(" ns").and_then(|v| v.trim().parse::<u64>().ok())
            {
                g.engines.entry(engine.to_owned()).or_insert((0, 1)).0 += ns;
                *g.busy.entry((id, engine.to_owned())).or_insert(0) += ns;
            } else if key.starts_with("drm-resident-") && !key.contains("stolen") {
                g.resident_kb += value.strip_suffix(" KiB").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
            }
        }
    }
    (g.clients > 0).then_some(g)
}

/// The fds of ours that were DRM clients at the last full look.
static DRM_FDS: Mutex<(Vec<String>, Option<Instant>)> = Mutex::new((Vec::new(), None));

/// This process's GPU counters (under Wine): the DRM fds are looked for
/// among all of them at most every 30 s, else only those seen.
pub fn gpu() -> Option<Gpu> {
    if !crate::profile::machine::on_wine() {
        return None;
    }
    let own = own()?;
    let mut fds = DRM_FDS.lock().unwrap_or_else(|e| e.into_inner());
    let stale = fds.1.is_none_or(|at| at.elapsed() > Duration::from_secs(30)) || fds.0.is_empty();
    if stale {
        let dir = std::fs::read_dir(linux(&format!("{own}/fdinfo"))).ok()?;
        let mut found = Vec::new();
        for entry in dir.flatten() {
            let path = entry.path().to_string_lossy().into_owned();
            if read(&path).is_some_and(|t| t.contains("drm-driver:")) {
                found.push(path);
            }
        }
        *fds = (found, Some(Instant::now()));
    }
    gpu_of(fds.0.iter().filter_map(|p| read(p)))
}

/// The card's clock now and its highest (MHz), of the first card that
/// says (i915's files), and the busy share amdgpu gives for the card.
fn clock() -> (Option<(u64, u64)>, Option<u64>) {
    let Ok(dir) = std::fs::read_dir(linux("/sys/class/drm")) else {
        return (None, None);
    };
    let mut cards: Vec<String> = dir
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("card") && !n.contains('-'))
        .collect();
    cards.sort();
    let mut mhz = None;
    let mut busy = None;
    for card in cards {
        let at = |f: &str| read(&linux(&format!("/sys/class/drm/{card}/{f}"))).and_then(|t| t.trim().parse::<u64>().ok());
        if mhz.is_none()
            && let (Some(now), Some(max)) = (at("gt_act_freq_mhz"), at("gt_max_freq_mhz"))
        {
            mhz = Some((now, max));
        }
        if busy.is_none() {
            busy = at("device/gpu_busy_percent");
        }
    }
    (mhz, busy)
}

/// The busiest whole disk's bytes read and written and its busy time (ms),
/// summed since boot, by name (`/proc/diskstats`).
fn disks() -> BTreeMap<String, (u64, u64, u64)> {
    let mut out = BTreeMap::new();
    let Some(text) = read(&linux("/proc/diskstats")) else { return out };
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() < 13 {
            continue;
        }
        let name = w[2];
        // Whole disks: nvme0n1, sda, mmcblk0, vda (not their partitions,
        // loops or RAM disks).
        let whole = if let Some(rest) = name.strip_prefix("nvme") {
            !rest.contains('p')
        } else if let Some(rest) = name.strip_prefix("mmcblk") {
            !rest.contains('p')
        } else {
            (name.starts_with("sd") || name.starts_with("vd") || name.starts_with("hd"))
                && !name.ends_with(|c: char| c.is_ascii_digit())
        };
        if !whole {
            continue;
        }
        let n = |i: usize| w[i].parse::<u64>().unwrap_or(0);
        out.insert(name.to_owned(), (n(5) * 512, n(9) * 512, n(12)));
    }
    out
}

fn filetime(t: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// This process's CPU time (100 ns), and the PC's busy and all time.
fn cpu() -> (Option<u64>, Option<(u64, u64)>) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
    let zero = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut a, mut b, mut kernel, mut user) = (zero(), zero(), zero(), zero());
    // SAFETY: our own process's handle and four structures of ours.
    let process = (unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) } != 0)
        .then(|| filetime(kernel) + filetime(user));
    let (mut idle, mut k, mut u) = (zero(), zero(), zero());
    // SAFETY: three structures of ours.
    let system = (unsafe { GetSystemTimes(&mut idle, &mut k, &mut u) } != 0).then(|| {
        // (The kernel's time holds the idle time.)
        let all = filetime(k) + filetime(u);
        (all.saturating_sub(filetime(idle)), all)
    });
    (process, system)
}

/// This process's bytes from and to storage, and whether that is what
/// reached the disk (Linux's count) or every read and write (Windows').
fn io() -> Option<(u64, u64, bool)> {
    if let Some(own) = own()
        && let Some(t) = read(&linux(&format!("{own}/io")))
        && let (Some(r), Some(w)) = (field(&t, "read_bytes"), field(&t, "write_bytes"))
    {
        return Some((r, w, true));
    }
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
    // SAFETY: plain data, all zeros valid; our process's handle.
    let mut c: IO_COUNTERS = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    (unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut c) } != 0).then_some((
        c.ReadTransferCount,
        c.WriteTransferCount,
        false,
    ))
}

/// This process's resident memory (MiB) and how it was read.
fn resident_mb() -> Option<(u64, &'static str)> {
    if let Some(own) = own()
        && let Some(t) = read(&linux(&format!("{own}/status")))
        && let Some(kb) = field(&t, "VmRSS")
    {
        return Some((kb >> 10, "resident"));
    }
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain data, all zeros valid; a sized structure of ours.
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: as above.
    (unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0)
        .then_some(((c.WorkingSetSize as u64) >> 20, "working set"))
}

/// The PC's free and total memory (MiB).
fn pc_memory_mb() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data, all zeros valid; a sized structure of ours.
    let mut s: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    s.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: as above.
    (unsafe { GlobalMemoryStatusEx(&mut s) } != 0).then_some((s.ullAvailPhys >> 20, s.ullTotalPhys >> 20))
}

/// One look at everything.
#[derive(Clone)]
struct Sample {
    at: Instant,
    cpu: Option<u64>,
    pc: Option<(u64, u64)>,
    gpu: Option<Gpu>,
    io: Option<(u64, u64, bool)>,
    disks: BTreeMap<String, (u64, u64, u64)>,
}

fn sample() -> Sample {
    let (cpu, pc) = cpu();
    Sample { at: Instant::now(), cpu, pc, gpu: gpu(), io: io(), disks: disks() }
}

/// The last GPU and CPU shares (tenths of a percent; `u32::MAX`: none), for
/// the window's title.
static SHOWN: [AtomicU32; 2] = [AtomicU32::new(u32::MAX), AtomicU32::new(u32::MAX)];

/// " GPU 37% CPU 412%" for the window's title, once a line was made.
pub(crate) fn caption() -> String {
    let [gpu, cpu] = [0, 1].map(|i| SHOWN[i].load(Ordering::Relaxed));
    let mut out = String::new();
    if gpu != u32::MAX {
        out.push_str(&format!(" GPU {}%", gpu / 10));
    }
    if cpu != u32::MAX {
        out.push_str(&format!(" CPU {}%", cpu / 10));
    }
    out
}

/// The busy share of each engine between two counts, over `wall`.
/// Only the clients seen in both looks count.
fn engine_shares(before: &Gpu, after: &Gpu, wall: Duration) -> Vec<(String, f64)> {
    let wall = wall.as_nanos().max(1) as f64;
    let known: HashSet<u64> = before.busy.keys().map(|k| k.0).collect();
    let mut ns: BTreeMap<&str, u64> = after.engines.keys().map(|e| (e.as_str(), 0)).collect();
    for ((client, engine), &now) in &after.busy {
        if known.contains(client) {
            let was = before.busy.get(&(*client, engine.clone())).copied().unwrap_or(0);
            *ns.entry(engine.as_str()).or_insert(0) += now.saturating_sub(was);
        }
    }
    ns.into_iter()
        .map(|(name, ns)| {
            let units = after.engines.get(name).map_or(1, |e| e.1);
            (name.to_owned(), ns as f64 / wall / units as f64 * 100.0)
        })
        .collect()
}

/// The line for the time between `a` and `b`.
fn line(a: &Sample, b: &Sample) -> String {
    let wall = b.at - a.at;
    let secs = wall.as_secs_f64().max(1e-3);
    let mut parts = Vec::new();
    // CPU.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut cpu = String::from("CPU");
    if let (Some(x), Some(y)) = (a.cpu, b.cpu) {
        let share = y.saturating_sub(x) as f64 / 1e7 / secs * 100.0;
        SHOWN[1].store((share * 10.0) as u32, Ordering::Relaxed);
        cpu.push_str(&format!(" this run {share:.0} % (of {} %: {threads} threads)", threads * 100));
    }
    if let (Some((busy0, all0)), Some((busy1, all1))) = (a.pc, b.pc) {
        let share = busy1.saturating_sub(busy0) as f64 / all1.saturating_sub(all0).max(1) as f64 * 100.0;
        cpu.push_str(&format!(", the PC {share:.0} %"));
    }
    parts.push(cpu);
    // GPU.
    let (mhz, amd_busy) = clock();
    let mut gpu = String::from("GPU");
    match (&a.gpu, &b.gpu) {
        (Some(x), Some(y)) => {
            let shares = engine_shares(x, y, wall);
            let main = shares.iter().find(|(n, _)| n == "render" || n == "gfx" || n == "rcs").or(shares.first());
            if let Some((_, s)) = main {
                SHOWN[0].store((s * 10.0) as u32, Ordering::Relaxed);
            }
            let each: Vec<String> = shares.iter().map(|(n, s)| format!("{n} {s:.0} %")).collect();
            gpu.push_str(&format!(
                " this run {} (the kernel's count, {} {}, {} clients)",
                each.join(", "),
                y.driver,
                y.pdev,
                y.clients
            ));
            if y.resident_kb > 0 {
                gpu.push_str(&format!(", {} MB of memory held for the card", y.resident_kb >> 10));
            }
        }
        _ if crate::profile::machine::on_wine() => gpu.push_str(" this run: no DRM client of ours yet (no card opened, or the kernel gives no counters)"),
        _ => gpu.push_str(" this run: not read on Windows itself (Task Manager's GPU column shows it)"),
    }
    if let Some((now, max)) = mhz {
        gpu.push_str(&format!(", the card at {now} of {max} MHz"));
    }
    if let Some(busy) = amd_busy {
        gpu.push_str(&format!(", the whole card {busy} % busy (amdgpu)"));
    }
    parts.push(gpu);
    // Disk.
    let mut disk = String::from("disk");
    if let (Some((r0, w0, _)), Some((r1, w1, stored))) = (a.io, b.io) {
        let mb = |x: u64, y: u64| y.saturating_sub(x) as f64 / 1e6 / secs;
        disk.push_str(&format!(
            " this run read {:.1} MB/s, wrote {:.1} MB/s ({})",
            mb(r0, r1),
            mb(w0, w1),
            if stored { "from and to the disk" } else { "all reads and writes" }
        ));
    }
    let busiest = b
        .disks
        .iter()
        .filter_map(|(name, &(r, w, ms))| {
            let &(r0, w0, ms0) = a.disks.get(name)?;
            Some((name, r.saturating_sub(r0), w.saturating_sub(w0), ms.saturating_sub(ms0)))
        })
        .max_by_key(|d| d.3);
    if let Some((name, r, w, ms)) = busiest {
        disk.push_str(&format!(
            "; {name} read {:.1} MB/s, wrote {:.1} MB/s, busy {:.0} %",
            r as f64 / 1e6 / secs,
            w as f64 / 1e6 / secs,
            (ms as f64 / 1e3 / secs * 100.0).min(100.0)
        ));
    }
    parts.push(disk);
    // Memory.
    let mut memory = String::from("RAM");
    if let Some((mb, how)) = resident_mb() {
        memory.push_str(&format!(" this run {mb} MB ({how})"));
    }
    if let Some((free, total)) = pc_memory_mb() {
        memory.push_str(&format!(", the PC {free} MB free of {total}"));
    }
    if let (Some(limit), Some(room)) = (crate::host::shared::cgroup_limit(), crate::host::shared::cgroup_room()) {
        memory.push_str(&format!(", the run's limit {} of {} MB used", limit.saturating_sub(room) >> 20, limit >> 20));
    }
    parts.push(memory);
    format!("usage, the last {secs:.0} s: {}", parts.join("; "))
}

fn seconds() -> u64 {
    std::env::var("VICTORY_USAGE_SECONDS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(5)
}

/// Starts the line every [`seconds`] (once a run).
pub fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    let every = seconds();
    if every == 0 {
        return;
    }
    STARTED.call_once(|| {
        tracing::info!(
            seconds = every,
            "a usage line every few seconds (VICTORY_USAGE_SECONDS, 0: none): CPU from GetProcessTimes and GetSystemTimes; \
             the GPU from the kernel's DRM client counters of this process (/proc/<pid>/fdinfo, as intel_gpu_top counts it); \
             the disk from /proc/<pid>/io and /proc/diskstats; RAM from /proc/<pid>/status, the PC's and the run's limit"
        );
        let _ = std::thread::Builder::new().name("victory usage".into()).spawn(move || {
            let mut last = sample();
            loop {
                std::thread::sleep(Duration::from_secs(every));
                let now = sample();
                tracing::info!("{}", line(&last, &now));
                last = now;
            }
        });
    });
}

/// Puts the card to work through Direct3D 12 for `seconds` and says what
/// the kernel counted of it for this process: that the work this program
/// sends the card runs on the card (under Wine: Direct3D 12 by
/// vkd3d-proton, Vulkan by winevulkan, Mesa's driver, the kernel's).
pub fn gpu_check(seconds: f64) -> String {
    let Some(host) = crate::host::host() else {
        return "no Direct3D 12 device: nothing to check".to_owned();
    };
    let idle_from = sample();
    std::thread::sleep(Duration::from_millis(500));
    let idle_to = sample();
    let awake = crate::host::awake::start(&host.device, || true);
    std::thread::sleep(Duration::from_millis(200));
    let from = sample();
    std::thread::sleep(Duration::from_secs_f64(seconds));
    let to = sample();
    drop(awake);
    let (Some(i0), Some(i1), Some(g0), Some(g1)) = (&idle_from.gpu, &idle_to.gpu, &from.gpu, &to.gpu) else {
        return format!(
            "the kernel gives no GPU counters for this process{}",
            if crate::profile::machine::on_wine() { " (no DRM client in /proc/<pid>/fdinfo, or the process not found there)" } else { " (not read on Windows itself)" }
        );
    };
    let show = |s: Vec<(String, f64)>| s.iter().map(|(n, v)| format!("{n} {v:.0} %")).collect::<Vec<_>>().join(", ");
    let (mhz, _) = clock();
    format!(
        "the card ({} {}), as the kernel counts this process's work: idle {}; with a compute loop sent through Direct3D 12 for {seconds:.1} s: {}{}",
        g1.driver,
        g1.pdev,
        show(engine_shares(i0, i1, idle_to.at - idle_from.at)),
        show(engine_shares(g0, g1, to.at - from.at)),
        mhz.map_or_else(String::new, |(now, max)| format!(", the card at {now} of {max} MHz"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const I915: &str = "pos:\t0\nflags:\t02104002\ndrm-driver:\ti915\ndrm-client-id:\t10599\ndrm-pdev:\t0000:00:02.0\n\
        drm-total-system0:\t353268 KiB\ndrm-resident-system0:\t166892 KiB\ndrm-resident-stolen-system0:\t0\n\
        drm-engine-render:\t53926988440 ns\ndrm-engine-copy:\t0 ns\ndrm-engine-video:\t10 ns\ndrm-engine-capacity-video:\t2\n";

    #[test]
    fn the_kernel_s_counters_are_read() {
        // The same client through two fds counts once; another fd is not one.
        let g = gpu_of([I915.to_owned(), I915.to_owned(), "pos:\t0\nflags:\t0\n".to_owned()]).unwrap();
        assert_eq!((g.driver.as_str(), g.pdev.as_str(), g.clients), ("i915", "0000:00:02.0", 1));
        assert_eq!(g.engines["render"], (53_926_988_440, 1));
        assert_eq!(g.engines["video"], (10, 2));
        assert_eq!(g.resident_kb, 166_892);
        let busier = I915.replace("drm-engine-render:\t53926988440", "drm-engine-render:\t54426988440");
        let later = gpu_of([busier.clone()]).unwrap();
        let shares = engine_shares(&g, &later, Duration::from_secs(1));
        assert!(shares.iter().any(|(n, s)| n == "render" && (*s - 50.0).abs() < 1e-9), "{shares:?}");
        // A client first seen later does not bring its time before.
        let other = I915.replace("10599", "777");
        let more = gpu_of([busier, other]).unwrap();
        let shares = engine_shares(&g, &more, Duration::from_secs(1));
        assert!(shares.iter().any(|(n, s)| n == "render" && (*s - 50.0).abs() < 1e-9), "{shares:?}");
        assert!(gpu_of(["nothing".to_owned()]).is_none());
    }

    /// Under Wine on a PC with a GPU: the work sent through Direct3D 12 is
    /// counted by the kernel for this process (measured: --nocapture).
    #[test]
    fn work_sent_to_the_card_is_counted_by_the_kernel() {
        if crate::host::host().is_none() || !crate::profile::machine::on_wine() || gpu().is_none() {
            return;
        }
        let text = gpu_check(1.0);
        eprintln!("{text}");
        let before = gpu().unwrap();
        let awake = crate::host::awake::start(&crate::host::host().unwrap().device, || true);
        std::thread::sleep(Duration::from_millis(800));
        drop(awake);
        let after = gpu().unwrap();
        let busy: u64 = after.engines.values().map(|e| e.0).sum::<u64>() - before.engines.values().map(|e| e.0).sum::<u64>();
        assert!(busy > 100_000_000, "the kernel counted {busy} ns of card work in 0.8 s of a compute loop");
        let a = sample();
        std::thread::sleep(Duration::from_millis(300));
        eprintln!("{}", line(&a, &sample()));
    }
}
