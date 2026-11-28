//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    /// A pass over the screen ([`GraphicsState::screen_pass`]).
    screen: bool,
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        Pending {
            screen: graphics.as_ref().is_some_and(|g| g.screen_pass()),
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            was_slow: AtomicBool::new(false),
            made: OnceLock::new(),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn make(&self) {
        // Not through `OnceLock::get_or_init`: a worker the driver's compiler
        // crashed under stays inside the call for good (see [`guard_start`]),
        // and anyone else asking would wait for it forever.
        if self.made.get().is_none() {
            let made = if is_bad_key(&self.key) {
                SKIPPED_BAD.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(key = self.key, shaders = ?self.shaders, "not made: the driver's compiler crashed on it before");
                None
            } else if is_hung(&hashes(self)) {
                SKIPPED_HUNG.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    key = self.key,
                    shaders = ?self.shaders,
                    "not made: the card hung in it in an earlier run on this machine and the kernel reset the card \
                     (card-hung.txt beside the pipeline library; VICTORY_CARD_HUNG=0 makes it): its draws or dispatches are left out"
                );
                None
            } else {
                let _building = crate::timeline::span("pipeline: build a host pipeline");
                let began = Instant::now();
                let made = HostPipeline::new(&self.shaders, self.graphics.as_deref());
                super::library::note_time(&self.key, began.elapsed().as_millis() as u64);
                made
            };
            let _ = self.made.set(made);
        }
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
}

/// Pipelines not made for being on the list of those the driver's compiler
/// crashes on.
static SKIPPED_BAD: AtomicU64 = AtomicU64::new(0);

/// Pipelines not made for being on the list of those the card hung in.
static SKIPPED_HUNG: AtomicU64 = AtomicU64::new(0);

/// The shaders of the pipelines the card hung in, in earlier runs on this
/// machine (`card-hung.txt` beside the pipeline library, a line each:
/// [`super::known::hung_line`]), loaded on first use. A diagnostics run
/// with `VICTORY_CRUMBS=1` adds the one the card stood on when the kernel
/// reset it ([`note_card_hung`]); left out after that, its draws and
/// dispatches are dropped instead of the run ending (runs 11 and 12 on the
/// Intel UHD ended so entering the world). `VICTORY_CARD_HUNG=0` leaves the
/// file unread.
static HUNG: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

fn hung<R>(f: impl FnOnce(&mut std::collections::HashSet<String>) -> R) -> R {
    let mut all = HUNG.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(|| {
        if std::env::var_os("VICTORY_CARD_HUNG").is_some_and(|v| v == "0") {
            return Default::default();
        }
        let text = super::library::folder()
            .and_then(|d| std::fs::read_to_string(d.join("card-hung.txt")).ok())
            .unwrap_or_default();
        let all = super::known::hung_shaders(&text);
        if !all.is_empty() {
            tracing::info!(
                pipelines = all.len(),
                "pipelines the card hung in in earlier runs are left out (card-hung.txt; VICTORY_CARD_HUNG=0 makes them)"
            );
        }
        all
    });
    f(all)
}

fn is_hung(shaders: &str) -> bool {
    hung(|all| all.contains(shaders))
}

/// The card hung in a pipeline of `shaders` ([`hashes`]) and the run is
/// ending: it is named in `card-hung.txt`, once, for the runs after.
#[cfg(feature = "diagnostics")]
pub(crate) fn note_card_hung(shaders: &str, why: &str) {
    if !hung(|all| all.insert(shaders.to_owned())) {
        return;
    }
    let Some(dir) = super::library::folder() else {
        return;
    };
    use std::io::Write;
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("card-hung.txt"))
        .and_then(|mut f| writeln!(f, "{}", super::known::hung_line(shaders, why)));
    match written {
        Ok(()) => tracing::error!(
            shaders,
            "the card hung in this pipeline: the next runs on this machine leave it out (card-hung.txt; VICTORY_CARD_HUNG=0 makes it)"
        ),
        Err(e) => tracing::warn!(shaders, error = %e, "the pipeline the card hung in could not be written down"),
    }
}

/// The keys of the pipelines the driver's compiler crashed on
/// (`warm-bad.txt` beside the pipeline library, a line each:
/// [`super::known::bad_line`]; `#` begins a comment) that this translator
/// and driver have not made since ([`super::known::run_bad_keys`]), loaded
/// on first use.
/// `VICTORY_WARM_BAD=0` leaves the file unread.
static BAD_KEYS: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

fn bad_keys<R>(f: impl FnOnce(&mut std::collections::HashSet<String>) -> R) -> R {
    let mut keys = BAD_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let keys = keys.get_or_insert_with(|| {
        if std::env::var_os("VICTORY_WARM_BAD").is_some_and(|v| v == "0") {
            return Default::default();
        }
        let read = |name: &str| {
            super::library::folder()
                .and_then(|d| std::fs::read_to_string(d.join(name)).ok())
                .unwrap_or_default()
        };
        let (bad, fingerprint) = (read("warm-bad.txt"), super::known::fingerprint());
        let keys = super::known::run_bad_keys(&bad, &read("warm-done.txt"), &fingerprint);
        if !keys.is_empty() {
            let ours: std::collections::HashSet<&str> = super::known::bad_keys(&bad, &fingerprint).collect();
            let others = keys.iter().filter(|k| !ours.contains(k.as_str())).count();
            tracing::info!(
                fingerprint,
                "pipelines left out, the driver's compiler having failed on them (warm-bad.txt; VICTORY_WARM_BAD=0 \
                 makes them): {}, {} under this translator and driver, {others} under an earlier one that \
                 `victory warm` (play.sh --warm) has not made again under this one",
                keys.len(),
                keys.len() - others
            );
        }
        keys
    });
    f(keys)
}

fn is_bad_key(key: &str) -> bool {
    bad_keys(|keys| keys.contains(key))
}

/// Whether the driver's compiler crashes are caught
/// (`VICTORY_COMPILER_GUARD=0`: not).
fn guard_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COMPILER_GUARD").is_none_or(|v| v != "0"))
}

/// Worker threads that can be told apart by the guard, over the run.
const MAX_SLOTS: usize = 128;
/// Per worker slot: its compile crashed (set in the handler), where.
static CRASHED: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];
static FAULT_ADDR: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static FAULT_RIP: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
/// The event the handler signals (a Win32 handle).
static CRASH_EVENT: AtomicUsize = AtomicUsize::new(0);
/// Per worker slot: its compile ended in the C runtime's `abort()`
/// ([`compiler_aborted`]), not in an access violation.
static ABORTED: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];
/// Per worker slot: its compile ran out of stack ([`compiler_crashed`]).
static OVERFLOWED: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];

/// The stack of a thread that makes host pipelines: the workers, and a
/// `victory warm` process's. vkd3d-proton's dxil-spirv (3.1) walks a
/// shader's control flow recursively; on an Intel UHD under Wine some
/// translated compute shaders took it down without end (8,000 levels in the
/// 1 MiB of a process's first thread, and 256 MiB did not do), and a worker
/// went with each. The guard takes those; this much stack is for walks that
/// are only deep.
pub(crate) const COMPILE_STACK: usize = 8 << 20;
/// Workers the guard took out of a crashed or aborted compile, over the run.
static CAUGHT: AtomicU64 = AtomicU64::new(0);
/// What each slot's worker is making, whether it takes passes over the
/// screen alone, and since when. Never locked by the handler.
static ACTIVE_JOBS: Mutex<Vec<Option<(Arc<Pending>, bool, Instant)>>> = Mutex::new(Vec::new());
/// Per worker slot: the minutes of its compile already logged
/// ([`long_compiles`]).
static TOLD: [AtomicU64; MAX_SLOTS] = [const { AtomicU64::new(0) }; MAX_SLOTS];

thread_local! {
    /// This worker's slot (`usize::MAX`: none).
    static WORKER_SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// Whether this thread is inside the compile of a pipeline.
    static COMPILING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A worker's compile of `p`: noted for the guard while it lasts.
struct Compile {
    slot: usize,
}

impl Compile {
    fn begin(slot: usize, p: &Arc<Pending>, screens_only: bool) -> Compile {
        if slot < MAX_SLOTS && guard_on() {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if jobs.len() < MAX_SLOTS {
                jobs.resize(MAX_SLOTS, None);
            }
            jobs[slot] = Some((p.clone(), screens_only, Instant::now()));
            TOLD[slot].store(0, Ordering::Relaxed);
            COMPILING.set(true);
        }
        Compile { slot }
    }
}

impl Drop for Compile {
    fn drop(&mut self) {
        if COMPILING.replace(false) && self.slot < MAX_SLOTS {
            let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = jobs.get_mut(self.slot) {
                *job = None;
            }
        }
    }
}

/// Installs the handler for the driver's compiler crashing (AMD's does on an
/// RX 9070 XT, and not on the same pipelines in every run: an access of the
/// first pages in `amdxc64.dll`) and the thread that deals with what it
/// left. The handler does the least there is: it notes where, signals, and
/// leaves the worker asleep for good. No allocation, no lock, no file: the
/// crash may have been under any of them. The watcher puts the pipeline on
/// the list of those left out (`warm-bad.txt`), says it is not made, gives
/// the worker's place in the counts back and starts another worker.
fn guard_start() {
    use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
    use windows_sys::Win32::System::Threading::CreateEventW;
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !guard_on() {
        return;
    }
    ONCE.call_once(|| {
        // SAFETY: an unnamed auto-reset event, no security attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            tracing::warn!("no event for the driver's compiler crashes: they are not caught");
            return;
        }
        CRASH_EVENT.store(event as usize, Ordering::Release);
        let spawned = std::thread::Builder::new().name("victory-pipeline-watch".into()).spawn(watch);
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "no thread for the driver's compiler crashes: they are not caught");
            return;
        }
        // SAFETY: a handler that lives as long as the process.
        unsafe {
            AddVectoredExceptionHandler(1, Some(compiler_crashed));
        }
        catch_aborts();
        catch_vulkan_ends();
        tracing::info!("the driver's compiler crashing or aborting on a worker is caught (VICTORY_COMPILER_GUARD=0: not)");
    });
}

/// The handler: a worker inside a compile read or wrote one of the first
/// pages, or ran out of stack (see [`COMPILE_STACK`]; without this the
/// worker ended and its pipeline stayed waiting). See [`guard_start`].
/// Little stack is left after an overflow: this needs little.
unsafe extern "system" fn compiler_crashed(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::Threading::{SetEvent, Sleep};
    const ACCESS_VIOLATION: i32 = 0xc000_0005_u32 as i32;
    const STACK_OVERFLOW: i32 = 0xc000_00fd_u32 as i32;
    const CONTINUE_SEARCH: i32 = 0;
    // SAFETY: the system passes a live record.
    let record = unsafe { &*(*info).ExceptionRecord };
    let overflow = record.ExceptionCode == STACK_OVERFLOW;
    let low = record.ExceptionCode == ACCESS_VIOLATION && record.NumberParameters >= 2 && record.ExceptionInformation[1] < 0x10000;
    if !(overflow || low) {
        return CONTINUE_SEARCH;
    }
    if !COMPILING.try_with(|c| c.get()).unwrap_or(false) {
        return CONTINUE_SEARCH;
    }
    let slot = WORKER_SLOT.try_with(|s| s.get()).unwrap_or(usize::MAX);
    if slot >= MAX_SLOTS {
        return CONTINUE_SEARCH;
    }
    let _ = COMPILING.try_with(|c| c.set(false));
    let address = if record.NumberParameters >= 2 { record.ExceptionInformation[1] } else { 0 };
    FAULT_ADDR[slot].store(address as u64, Ordering::Relaxed);
    OVERFLOWED[slot].store(overflow, Ordering::Relaxed);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the system passes a live context.
    FAULT_RIP[slot].store(unsafe { (*(*info).ContextRecord).Rip }, Ordering::Relaxed);
    CRASHED[slot].store(true, Ordering::Release);
    let event = CRASH_EVENT.load(Ordering::Acquire);
    if event != 0 {
        // SAFETY: the event lives as long as the process.
        unsafe { SetEvent(event as windows_sys::Win32::Foundation::HANDLE) };
    }
    loop {
        // SAFETY: a plain sleep.
        unsafe { Sleep(u32::MAX - 1) };
    }
}

// The C runtime's `signal` and `abort` (ucrt: `api-ms-win-crt-runtime`,
// the same one vkd3d-proton's `d3d12core.dll` and the drivers' compilers
// call).
unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
    #[cfg(test)]
    fn abort() -> !;
}
const SIGABRT: i32 = 22;

/// The handler [`catch_aborts`] took the place of (the crash reporter's,
/// which names who called `abort()`): called for the aborts the guard does
/// not take. 0: none.
static BEFORE: AtomicUsize = AtomicUsize::new(0);

/// Has the C runtime's `abort()` call [`compiler_aborted`]. The runtime sets
/// the handler back to the default before it calls it, so this is done again
/// after each one the guard took.
fn catch_aborts() {
    let ours = compiler_aborted as extern "C" fn(i32) as usize;
    // SAFETY: a handler of the signature the runtime calls, for the
    // process's life.
    let before = unsafe { signal(SIGABRT, ours) };
    // (0 the default, 1 ignore, all ones an error.)
    if before > 1 && before != usize::MAX && before != ours {
        BEFORE.store(before, Ordering::Release);
    }
}

/// `abort()` (an assertion or an unhandled C++ exception: vkd3d-proton's
/// dxil-spirv ends a compile so; ucrt's then fails fast, code 0xC0000409).
/// On a worker inside a compile it is taken as [`compiler_crashed`] takes
/// an access violation: noted, signalled, the worker asleep for good.
/// Anywhere else the handler it took the place of (the crash reporter's,
/// which names the callers) says where, and the process ends as it would.
extern "C" fn compiler_aborted(sig: i32) {
    take_compile(&ABORTED);
    let slot = WORKER_SLOT.try_with(|s| s.get()).unwrap_or(usize::MAX);
    match BEFORE.load(Ordering::Acquire) {
        0 => say_abort(slot),
        before => {
            // SAFETY: the handler `signal` gave back, of this signature.
            let before: extern "C" fn(i32) = unsafe { std::mem::transmute(before) };
            before(sig);
        }
    }
}

/// On a worker inside a compile: notes the compile as ended (`how`, besides
/// [`CRASHED`]), signals the watcher and keeps the thread asleep for good.
/// Anywhere else it returns. No allocation and no lock.
fn take_compile(how: &[AtomicBool; MAX_SLOTS]) {
    use windows_sys::Win32::System::Threading::{SetEvent, Sleep};
    let compiling = COMPILING.try_with(|c| c.get()).unwrap_or(false);
    let slot = WORKER_SLOT.try_with(|s| s.get()).unwrap_or(usize::MAX);
    let event = CRASH_EVENT.load(Ordering::Acquire);
    if !(compiling && slot < MAX_SLOTS && event != 0) {
        return;
    }
    let _ = COMPILING.try_with(|c| c.set(false));
    how[slot].store(true, Ordering::Relaxed);
    CRASHED[slot].store(true, Ordering::Release);
    // SAFETY: the event lives as long as the process.
    unsafe { SetEvent(event as windows_sys::Win32::Foundation::HANDLE) };
    loop {
        // SAFETY: a plain sleep.
        unsafe { Sleep(u32::MAX - 1) };
    }
}

/// Per worker slot: winevulkan ended its compile ([`vulkan_gave_up`]).
static GAVE_UP: [AtomicBool; MAX_SLOTS] = [const { AtomicBool::new(false) }; MAX_SLOTS];
/// The `ExitProcess` winevulkan's import pointed at: for the ends the guard
/// does not take. 0: the import is as it was.
static WINE_EXIT: AtomicUsize = AtomicUsize::new(0);

/// Under Wine a Vulkan call goes on to the driver on the Linux side. An
/// exception there (Mesa's compiler crashing on a pipeline) comes back as a
/// failed call, and winevulkan then ends the process with `ExitProcess(3)`,
/// saying so only where `WINEDEBUG` shows its errors ("Exception ... in Unix
/// call"). Two runs on an Intel iGPU (ANV) ended so, making the same compute
/// pipeline. winevulkan's import of `ExitProcess` is pointed at
/// [`vulkan_gave_up`]; nothing else in the process changes. Not under Wine
/// there is no winevulkan.dll, and nothing is done.
fn catch_vulkan_ends() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.load(Ordering::Acquire) {
        return;
    }
    let ours = vulkan_gave_up as unsafe extern "system" fn(u32) -> ! as usize;
    // SAFETY: the process's own modules; one pointer-sized store.
    match unsafe { point_import(c"winevulkan.dll", c"kernel32.dll", c"ExitProcess", ours) } {
        Ok(before) => {
            WINE_EXIT.store(before, Ordering::Release);
            DONE.store(true, Ordering::Release);
            tracing::info!("winevulkan ending the process for a call the driver failed is caught in pipeline compiles");
        }
        Err(why) => tracing::debug!("winevulkan's ends are not caught: {why}"),
    }
}

/// Points `module`'s import of `name` from `dll` at `to`; gives back what it
/// pointed at.
///
/// # Safety
/// `to` must be a function of the import's signature.
unsafe fn point_import(module: &std::ffi::CStr, dll: &std::ffi::CStr, name: &std::ffi::CStr, to: usize) -> Result<usize, &'static str> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    // SAFETY: reads of a loaded image's headers and import tables, then a
    // store to one import made writable for it.
    unsafe {
        let base = GetModuleHandleA(module.as_ptr().cast());
        if base.is_null() {
            return Err("the module is not loaded");
        }
        let from = GetModuleHandleA(dll.as_ptr().cast());
        let target = GetProcAddress(from, name.as_ptr().cast()).ok_or("no such function")? as usize;
        let base = base as usize;
        let u32_at = |rva: usize| std::ptr::read_unaligned((base + rva) as *const u32) as usize;
        let headers = u32_at(0x3c);
        // "PE\0\0", then a PE32+ optional header.
        if u32_at(headers) != 0x4550 || std::ptr::read_unaligned((base + headers + 24) as *const u16) != 0x20b {
            return Err("not a 64-bit image");
        }
        // The import directory: the second of the optional header's.
        let mut descriptor = u32_at(headers + 24 + 112 + 8);
        if descriptor == 0 {
            return Err("no imports");
        }
        loop {
            let (named, thunks) = (u32_at(descriptor + 12), u32_at(descriptor + 16));
            if named == 0 && thunks == 0 {
                return Err("no such import");
            }
            let imported = std::ffi::CStr::from_ptr((base + named) as *const std::ffi::c_char);
            if imported.to_bytes().eq_ignore_ascii_case(dll.to_bytes()) {
                let mut slot = base + thunks;
                loop {
                    let value = std::ptr::read(slot as *const usize);
                    if value == 0 {
                        break;
                    }
                    if value == target {
                        let mut old = 0;
                        if VirtualProtect(slot as *const _, 8, PAGE_READWRITE, &mut old) == 0 {
                            return Err("the import could not be made writable");
                        }
                        (*(slot as *const AtomicUsize)).store(to, Ordering::SeqCst);
                        VirtualProtect(slot as *const _, 8, old, &mut old);
                        return Ok(value);
                    }
                    slot += 8;
                }
            }
            descriptor += 20;
        }
    }
}

/// winevulkan's `ExitProcess`: a Vulkan call failed on the Linux side. In a
/// compile on a worker it is taken as a crash is ([`take_compile`]): the
/// pipeline is left out and named in `warm-bad.txt`, so the next run does
/// not make it. Anywhere else it is said, and the process ends as it would.
unsafe extern "system" fn vulkan_gave_up(code: u32) -> ! {
    take_compile(&GAVE_UP);
    tracing::error!(
        code,
        "winevulkan ends the process: a Vulkan call failed on the Linux side, outside a pipeline compile (an exception in the driver; \
         WINEDEBUG=err+vulkan names it)"
    );
    // SAFETY: Wine's `ExitProcess`, which the import pointed at.
    let exit: unsafe extern "system" fn(u32) -> ! = unsafe { std::mem::transmute(WINE_EXIT.load(Ordering::Acquire)) };
    unsafe { exit(code) }
}

/// One line on the error output for an `abort()` the guard does not take:
/// no allocation and no lock (it may be for want of memory, or under one).
fn say_abort(slot: usize) {
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    fn put(buf: &mut [u8; 160], n: &mut usize, bytes: &[u8]) {
        for &b in bytes {
            if *n < buf.len() {
                buf[*n] = b;
                *n += 1;
            }
        }
    }
    let (mut buf, mut n) = ([0u8; 160], 0);
    put(&mut buf, &mut n, b"victory: abort() in native code on thread 0x");
    // SAFETY: a plain query.
    let id = unsafe { GetCurrentThreadId() };
    for k in 0..8 {
        put(&mut buf, &mut n, &[b"0123456789abcdef"[(id >> (28 - 4 * k)) as usize & 15]]);
    }
    let whose: &[u8] = if slot < MAX_SLOTS { b", a pipeline worker between compiles" } else { b", not a pipeline worker" };
    put(&mut buf, &mut n, whose);
    put(&mut buf, &mut n, b": the process ends\n");
    // SAFETY: a handle of ours and a buffer that outlives the call.
    unsafe {
        let mut written = 0;
        WriteFile(GetStdHandle(STD_ERROR_HANDLE), buf.as_ptr(), n as u32, &mut written, std::ptr::null_mut());
    }
}

/// The thread that deals with the workers the compiler crashed under.
fn watch() {
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    loop {
        let event = CRASH_EVENT.load(Ordering::Acquire);
        // SAFETY: the event lives as long as the process. Woken every 10 s
        // too, for the compiles that go on and on.
        unsafe { WaitForSingleObject(event as windows_sys::Win32::Foundation::HANDLE, 10_000) };
        long_compiles();
        for slot in 0..MAX_SLOTS {
            if CRASHED[slot].swap(false, Ordering::AcqRel) {
                if ABORTED[slot].load(Ordering::Relaxed) {
                    catch_aborts();
                }
                CAUGHT.fetch_add(1, Ordering::Release);
                lost(slot);
            }
        }
    }
}

/// `p` goes on the list of the pipelines left out (`warm-bad.txt`, read by
/// the next runs and by `victory warm`), once; false if it was there.
fn write_bad(p: &Pending, why: &str) -> bool {
    if bad_keys(|keys| !keys.insert(p.key.clone())) {
        return false;
    }
    if let Some(dir) = super::library::folder() {
        use std::io::Write;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("warm-bad.txt"));
        if let Ok(mut f) = file {
            let _ = writeln!(f, "{}", super::known::bad_line(&p.key, &super::known::fingerprint(), why));
        }
    }
    true
}

/// Seconds after which a compile still going is taken for one the driver's
/// compiler hangs on (`VICTORY_COMPILE_HUNG_S`, 0: never), as `victory warm`
/// takes one (180 s there too).
fn hung_after() -> Option<u64> {
    static AFTER: OnceLock<Option<u64>> = OnceLock::new();
    *AFTER.get_or_init(|| {
        let s = std::env::var("VICTORY_COMPILE_HUNG_S").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(180);
        (s > 0).then_some(s)
    })
}

/// The compiles that go on and on. Runs 14 and 16 had 2 pipelines "being
/// made" from their first seconds to their end, unnamed, while the
/// process's private memory grew some 20 MB/s, and the run ended at its
/// memory limit; `victory warm` knows of compiles on this Intel UHD that
/// took 23 GB in 50 s. Each minute of such a compile is logged with its key
/// and the process's private memory, and one past [`hung_after`] is written
/// in `warm-bad.txt` as `victory warm` writes one, so that the next runs
/// leave it out. The worker is not stopped: it is inside the driver, which
/// may hold locks the other compiles need.
fn long_compiles() {
    let long: Vec<(usize, Arc<Pending>, u64, bool)> = {
        let jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        jobs.iter()
            .enumerate()
            .filter_map(|(slot, job)| {
                let (p, _, began) = job.as_ref()?;
                let secs = began.elapsed().as_secs();
                let (log, hung) = long_compile_due(secs, TOLD[slot].load(Ordering::Relaxed), hung_after());
                log.then(|| (slot, p.clone(), secs, hung))
            })
            .collect()
    };
    for (slot, p, secs, hung) in long {
        TOLD[slot].store(secs / 60, Ordering::Relaxed);
        let private_mb = crate::host::ram_sample().map(|s| s.1 >> 20);
        let written = hung && write_bad(&p, &format!("hung for {secs} s in a run: {:?}", p.shaders));
        tracing::warn!(
            key = p.key,
            shaders = ?p.shaders,
            seconds = secs,
            private_mb,
            "a pipeline is still being made{}",
            if written {
                ": taken for a compile the driver hangs on, the next runs leave it out (warm-bad.txt; VICTORY_COMPILE_HUNG_S)"
            } else {
                ""
            }
        );
    }
}

/// For a compile `secs` old whose first `told` minutes were logged, and the
/// hang limit `after`: whether to log it now (once a minute), and whether
/// it is taken for a hang then.
fn long_compile_due(secs: u64, told: u64, after: Option<u64>) -> (bool, bool) {
    let log = secs / 60 > told;
    (log, log && after.is_some_and(|after| secs >= after))
}

/// The worker at `slot` is gone with the pipeline it was making.
fn lost(slot: usize) {
    let job = {
        let mut jobs = ACTIVE_JOBS.lock().unwrap_or_else(|e| e.into_inner());
        jobs.get_mut(slot).and_then(Option::take)
    };
    let Some((p, screens_only, _)) = job else {
        return;
    };
    if GAVE_UP[slot].swap(false, Ordering::Relaxed) {
        tracing::error!(
            key = p.key,
            shaders = ?p.shaders,
            "the Vulkan driver failed making a pipeline (an exception on the Linux side: winevulkan would end the process): it is left out, the \
             worker is replaced, and the next run does not make it"
        );
    } else if ABORTED[slot].swap(false, Ordering::Relaxed) {
        tracing::error!(
            key = p.key,
            shaders = ?p.shaders,
            "the compiler called abort() making a pipeline (an assertion or an unhandled exception: vkd3d-proton's dxil-spirv, or no memory): it is left out, the worker is replaced"
        );
    } else if OVERFLOWED[slot].swap(false, Ordering::Relaxed) {
        tracing::error!(
            key = p.key,
            shaders = ?p.shaders,
            rip = format_args!("{:#x}", FAULT_RIP[slot].load(Ordering::Relaxed)),
            "the compiler ran out of stack making a pipeline (vkd3d-proton's dxil-spirv walking the shader's control flow without end): it is left out, \
             the worker is replaced, and the next run does not make it"
        );
    } else {
        tracing::error!(
            key = p.key,
            shaders = ?p.shaders,
            rip = format_args!("{:#x}", FAULT_RIP[slot].load(Ordering::Relaxed)),
            address = format_args!("{:#x}", FAULT_ADDR[slot].load(Ordering::Relaxed)),
            "the driver's compiler crashed making a pipeline: it is left out, the worker is replaced"
        );
    }
    write_bad(&p, &format!("ended the compiler in a run: {:?}", p.shaders));
    let _ = p.made.set(None);
    if p.was_slow.swap(false, Ordering::Relaxed) {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.slow_now = queue.slow_now.saturating_sub(1);
        AVAILABLE.notify_all();
    }
    {
        let (lock, done) = &DONE;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        drained();
    }
    if !spawn_worker(screens_only) {
        tracing::warn!("no worker to take the place of the one the compiler crashed under");
    }
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(500);
        tracing::info!(millis, "host pipeline wait budget per frame");
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() {
        start(p, REQUESTED);
        wait(p, crate::frame::current());
    }
    p.made.get()?.as_ref()
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    p.make();
    p.made.get().is_some_and(|made| made.is_some())
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it).
pub(crate) fn early(p: &Arc<Pending>) {
    if !p.shaders.is_empty() && super::library::wanted_early(&p.key) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, EARLY);
    }
}

/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Pending, frame: u64) {
    let screen = p.screen && screens_first();
    let budget = if screen { screen_budget() } else { wait_budget() };
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((u64::MAX, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        if shared {
            spent.1 += left;
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let waiting = crate::timeline::span("pipeline: first use waits for a host pipeline");
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let waited = started.elapsed().min(left);
    waiting.end();
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

const NOT_QUEUED: u8 = 0;
const EARLY: u8 = 1;
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "0") {
            usize::MAX
        } else {
            (worker_count(None, std::thread::available_parallelism().map_or(2, |n| n.get())) / 4).max(1)
        }
    })
}

struct Queue {
    /// Requested passes over the screen: before all others, and the only ones
    /// [`SCREEN_WORKERS`] take.
    screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            requested: VecDeque::new(),
        }
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_as(p, priority, slow_limit() != usize::MAX && super::library::slow(&p.key))
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    fn pop(&mut self, screens_only: bool, slow_limit: usize) -> Option<Arc<Pending>> {
        // An early entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == EARLY)
        };
        let mut p = self.screen.pop_front();
        if p.is_none() && !screens_only {
            p = self.requested.pop_front().or_else(|| unclaimed(&mut self.early));
            if p.is_none() && self.slow_now < slow_limit {
                p = unclaimed(&mut self.slow);
                if let Some(p) = &p {
                    p.was_slow.store(true, Ordering::Relaxed);
                    self.slow_now += 1;
                }
            }
        }
        let p = p?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Start or promote work for a draw without waiting behind the entire early
/// list. Queue changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

fn next(screens_only: bool) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop(screens_only, slow_limit()) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = worker_count(
            std::env::var("VICTORY_PIPELINE_WORKERS")
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            std::thread::available_parallelism().map_or(2, |n| n.get()),
        );
        tracing::info!(workers, "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        guard_start();
        for i in 0..workers + screens {
            if spawn_worker(i >= workers) {
                running = true;
            }
        }
        running
    })
}

/// Starts one worker: one for passes over the screen alone, or one of the
/// others.
fn spawn_worker(screens_only: bool) -> bool {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name(format!("victory-pipelines-{slot}"))
        .stack_size(COMPILE_STACK)
        .spawn(move || {
            WORKER_SLOT.set(slot);
            // Below the title's own threads (loading, recording),
            // and the streaming one, which is below normal itself
            // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
            let lowest = !screens_only && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
            // SAFETY: a plain call on our own thread.
            unsafe {
                use windows::Win32::System::Threading::*;
                let priority = if lowest { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
                let _ = SetThreadPriority(GetCurrentThread(), priority);
            }
            loop {
                let p = next(screens_only);
                {
                    // (If the compiler crashes in here this thread never
                    // returns: `lost` does what follows for it.)
                    let _compile = Compile::begin(slot, &p, screens_only);
                    p.make();
                }
                if p.was_slow.load(Ordering::Relaxed) {
                    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                    queue.slow_now -= 1;
                    AVAILABLE.notify_all();
                }
                if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
                    drained();
                } else {
                    super::library::save(false);
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "no pipeline worker");
        false
    } else {
        true
    }
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved (at most every 20 s).
fn drained() {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
    }
    super::library::save(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `abort()` inside a worker's compile is taken by the guard, twice (the
    /// runtime resets the handler each time): the process goes on.
    #[test]
    fn an_abort_in_a_compile_leaves_the_worker_out() {
        if !guard_on() {
            return;
        }
        guard_start();
        for _ in 0..2 {
            let before = CAUGHT.load(Ordering::Acquire);
            let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
            std::thread::spawn(move || {
                WORKER_SLOT.set(slot);
                COMPILING.set(true);
                // SAFETY: what a compiler does; the guard keeps this thread.
                unsafe { abort() };
            });
            let started = Instant::now();
            while CAUGHT.load(Ordering::Acquire) == before && started.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(CAUGHT.load(Ordering::Acquire) > before, "the abort was taken");
        }
    }

    /// A compile that runs out of stack is taken by the guard, as dxil-spirv
    /// walking a shader's control flow without end was: the process goes on,
    /// and the worker it took is told apart (it is replaced elsewhere).
    #[test]
    fn a_stack_overflow_in_a_compile_leaves_the_worker_out() {
        /// As deep as the stack goes: each level keeps 512 bytes.
        fn deeper(n: u64) -> u64 {
            let here = std::hint::black_box([n; 64]);
            if std::hint::black_box(n) == u64::MAX {
                return here[0];
            }
            deeper(n + 1).wrapping_add(here[7])
        }
        if !guard_on() {
            return;
        }
        guard_start();
        let before = CAUGHT.load(Ordering::Acquire);
        let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
        let worker = std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                WORKER_SLOT.set(slot);
                COMPILING.set(true);
                std::hint::black_box(deeper(0))
            })
            .unwrap();
        let started = Instant::now();
        while CAUGHT.load(Ordering::Acquire) == before && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(CAUGHT.load(Ordering::Acquire) > before, "the overflow was taken");
        assert!(!worker.is_finished(), "the worker stays asleep");
    }

    /// winevulkan ending the process inside a worker's compile is taken by
    /// the guard; its import of `ExitProcess` is pointed at the guard.
    #[test]
    fn a_vulkan_end_in_a_compile_leaves_the_worker_out() {
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryA;
        if !guard_on() {
            return;
        }
        // SAFETY: a system DLL (under Wine); none on Windows.
        let wine = !unsafe { LoadLibraryA(c"winevulkan.dll".as_ptr().cast()) }.is_null();
        guard_start();
        catch_vulkan_ends();
        if wine {
            assert_ne!(WINE_EXIT.load(Ordering::Acquire), 0, "the import was found");
            // SAFETY: looks for the import; it no longer points at ExitProcess.
            let again = unsafe { point_import(c"winevulkan.dll", c"kernel32.dll", c"ExitProcess", 0) };
            assert_eq!(again, Err("no such import"));
        }
        let before = CAUGHT.load(Ordering::Acquire);
        let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            WORKER_SLOT.set(slot);
            COMPILING.set(true);
            // SAFETY: what winevulkan does; the guard keeps this thread.
            unsafe { vulkan_gave_up(3) };
        });
        let started = Instant::now();
        while CAUGHT.load(Ordering::Acquire) == before && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(CAUGHT.load(Ordering::Acquire) > before, "the end was taken");
    }

    /// A compile is logged once a minute from its first, and taken for a
    /// hang at the first look past the limit; never with no limit.
    #[test]
    fn a_long_compile_is_told_once_a_minute_and_taken_for_a_hang_past_the_limit() {
        let limit = Some(180);
        assert_eq!(long_compile_due(59, 0, limit), (false, false));
        assert_eq!(long_compile_due(60, 0, limit), (true, false));
        assert_eq!(long_compile_due(110, 1, limit), (false, false));
        assert_eq!(long_compile_due(125, 1, limit), (true, false));
        assert_eq!(long_compile_due(185, 2, limit), (true, true));
        assert_eq!(long_compile_due(190, 3, limit), (false, false));
        assert_eq!(long_compile_due(250, 0, limit), (true, true));
        assert_eq!(long_compile_due(600, 9, None), (true, false));
    }

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    /// A pipeline the card hung in is not made again.
    #[test]
    fn a_pipeline_the_card_hung_in_is_not_made() {
        let p = Pending::new(Vec::new(), None);
        hung(|all| all.insert(hashes(&p)));
        let before = SKIPPED_HUNG.load(Ordering::Relaxed);
        p.make();
        assert!(matches!(p.made.get(), Some(None)));
        assert!(SKIPPED_HUNG.load(Ordering::Relaxed) > before);
        hung(|all| all.remove(&hashes(&p)));
    }

    /// A pipeline the compiler crashed on is not made again: no compile.
    #[test]
    fn a_pipeline_on_the_bad_list_is_not_compiled() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "bad-pipeline-test".to_owned();
        bad_keys(|keys| keys.insert(p.key.clone()));
        let before = SKIPPED_BAD.load(Ordering::Relaxed);
        p.make();
        assert!(matches!(p.made.get(), Some(None)));
        assert!(SKIPPED_BAD.load(Ordering::Relaxed) > before);
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        assert!(ready(&p).is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &earlier));
        assert!(queue.pop(false, 1).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &long));
        assert!(queue.pop(false, 1).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(false, 1).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &longer));
        assert!(queue.pop(false, 1).is_none());
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &screen));
        assert!(queue.pop(true, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &world));
    }
}
