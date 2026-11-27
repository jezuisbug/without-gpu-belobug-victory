//! A line for every end of the process, whoever asks for it.
//!
//! In user mode the process ends in one place: `ntdll!NtTerminateProcess`.
//! `ExitProcess` (and so the C runtimes' `exit`, `_exit` and `abort` with
//! no handler, in any DLL and any copy of the runtime) calls it with no
//! handle to end the other threads first; `TerminateProcess` and the system's
//! end for an exception no one handled call it with the process's handle.
//! Runs under Wine ended with status 3 and nothing in the log, through no
//! hook of the C runtime or of the title's imports: such an end now says
//! its code, its thread and the chain of callers, as `module+offset`.
//!
//! `NtTerminateProcess` is a system call stub on Windows and under Wine
//! alike, of instructions that do not depend on where they are: its first
//! sixteen bytes are copied beside a jump back (the system's function, still
//! whole), and the stub's first twelve become a jump to [`ended`]. A stub of
//! another shape is left alone. `VICTORY_REPORT_END=0`: not done.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::HANDLE;

/// The bytes of the stub copied: `mov r10, rcx; mov eax, N` and the test of
/// whether to make the call through the system's dispatcher.
const HEAD: usize = 16;
/// The jump put in their place: `mov rax, ended; jmp rax`.
const PATCH: usize = 12;

/// The copied head and the jump back: the system's `NtTerminateProcess`.
static SYSTEM: AtomicUsize = AtomicUsize::new(0);
/// The first end that is ours has been told; later ones (the process's
/// handle after the other threads ended) are not.
static SAID: AtomicBool = AtomicBool::new(false);

/// Whether a stub of `head` is one [`report_ends`] can copy.
fn is_syscall_stub(head: &[u8; HEAD]) -> bool {
    // mov r10, rcx; mov eax, imm32 ... test byte ptr [0x7ffe0308], 1
    head[..4] == [0x4c, 0x8b, 0xd1, 0xb8] && head[8..] == [0xf6, 0x04, 0x25, 0x08, 0x03, 0xfe, 0x7f, 0x01]
}

/// Has every end of the process leave a line on the error output first.
/// Once; before title code runs (no thread may be inside the stub while it
/// is changed).
pub(crate) fn report_ends() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if std::env::var_os("VICTORY_REPORT_END").is_some_and(|v| v == "0") {
            return;
        }
        // SAFETY: the process's start, see above.
        match unsafe { hook() } {
            Ok(()) => tracing::debug!("every end of the process is told (VICTORY_REPORT_END=0: not)"),
            Err(why) => tracing::info!("the ends of the process are not told: {why}"),
        }
    });
}

/// # Safety
/// No other thread may be calling `NtTerminateProcess` meanwhile.
unsafe fn hook() -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: lookups, then writes to memory made writable for them.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        if ntdll.is_null() {
            return Err("no ntdll.dll");
        }
        let stub = GetProcAddress(ntdll, c"NtTerminateProcess".as_ptr().cast()).ok_or("no NtTerminateProcess")? as usize;
        let head: [u8; HEAD] = std::ptr::read_unaligned(stub as *const [u8; HEAD]);
        if !is_syscall_stub(&head) {
            return Err("NtTerminateProcess is not a system call stub of the shape known");
        }
        let system = VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).cast::<u8>();
        if system.is_null() {
            return Err("no memory for the copy");
        }
        // The head, then `jmp [rip+0]` and where to.
        let mut code = [0u8; HEAD + 14];
        code[..HEAD].copy_from_slice(&head);
        code[HEAD..HEAD + 6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
        code[HEAD + 6..].copy_from_slice(&(stub + HEAD).to_le_bytes());
        std::ptr::copy_nonoverlapping(code.as_ptr(), system, code.len());
        let mut old = 0;
        if VirtualProtect(system.cast(), 4096, PAGE_EXECUTE_READ, &mut old) == 0 {
            return Err("the copy could not be made executable");
        }
        FlushInstructionCache(GetCurrentProcess(), system.cast(), code.len());
        SYSTEM.store(system as usize, Ordering::Release);
        let mut patch = [0u8; PATCH];
        patch[..2].copy_from_slice(&[0x48, 0xb8]);
        patch[2..10].copy_from_slice(&(ended as unsafe extern "system" fn(HANDLE, i32) -> i32 as usize).to_le_bytes());
        patch[10..].copy_from_slice(&[0xff, 0xe0]);
        if VirtualProtect(stub as *const _, PATCH, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("the stub could not be made writable");
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), stub as *mut u8, PATCH);
        VirtualProtect(stub as *const _, PATCH, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), stub as *const _, PATCH);
    }
    Ok(())
}

/// `NtTerminateProcess`, by way of the stub's jump.
unsafe extern "system" fn ended(process: HANDLE, status: i32) -> i32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetProcessId};
    let other_threads = process.is_null();
    // SAFETY: a query of a handle the caller passes (0 when not one).
    let ours = other_threads || process as isize == -1 || unsafe { GetProcessId(process) == GetCurrentProcessId() };
    if ours && !SAID.swap(true, Ordering::SeqCst) {
        say_end(other_threads, status);
    }
    // SAFETY: the copy of the system's function, made before the jump.
    let system: unsafe extern "system" fn(HANDLE, i32) -> i32 = unsafe { std::mem::transmute(SYSTEM.load(Ordering::Acquire)) };
    unsafe { system(process, status) }
}

/// One line on the error output, without the heap: the other threads may
/// hold it, and with no handle the call comes from a thread that holds the
/// loader's lock (taken again by the names of the callers: the same thread).
#[inline(never)]
fn say_end(other_threads: bool, status: i32) {
    use crate::crash::{Line, name_into};
    use core::fmt::Write;
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    let mut line = Line::new();
    let code = status as u32;
    // SAFETY: a plain query.
    let id = unsafe { GetCurrentThreadId() };
    let how = if other_threads {
        "ExitProcess: the C runtime's exit, _exit or abort, or a direct call"
    } else {
        "TerminateProcess, or an exception no one handled"
    };
    let _ = write!(line, "victory: the process ends with code {code} ({code:#x}) through {how}, on thread {id:#x}; called from");
    let mut frames = [std::ptr::null_mut(); 32];
    // SAFETY: fills at most `frames.len()` return addresses; skips this
    // function and `ended`, so the first is the caller of the system's.
    let n = unsafe { RtlCaptureStackBackTrace(2, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) };
    for (k, &f) in frames[..usize::from(n)].iter().enumerate() {
        let _ = line.write_str(if k == 0 { " " } else { " < " });
        name_into(&mut line, f as usize);
    }
    let _ = line.write_str("\n");
    // SAFETY: a handle of ours and a buffer that outlives the call.
    unsafe {
        let mut written = 0;
        WriteFile(GetStdHandle(STD_ERROR_HANDLE), line.bytes().as_ptr(), line.bytes().len() as u32, &mut written, std::ptr::null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_stubs_are_recognised() {
        // Wine 11's and Windows 11's NtTerminateProcess.
        let stub = [0x4c, 0x8b, 0xd1, 0xb8, 0x2c, 0, 0, 0, 0xf6, 0x04, 0x25, 0x08, 0x03, 0xfe, 0x7f, 0x01];
        assert!(is_syscall_stub(&stub));
        // A hooked one (a jump first) is not copied.
        let mut hooked = stub;
        hooked[..2].copy_from_slice(&[0x48, 0xb8]);
        assert!(!is_syscall_stub(&hooked));
    }

    /// In a child run of [`every_end_is_told`]: ends the process the way
    /// `how` names.
    fn end_as(how: &str) -> ! {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
        use windows_sys::Win32::System::Threading::{ExitProcess, GetCurrentProcess, TerminateProcess};
        unsafe extern "C" {
            fn _exit(code: i32) -> !;
        }
        crate::report_crashes();
        // SAFETY: each ends this child process, as the test means it to.
        unsafe {
            match how {
                "ExitProcess" => {
                    let _ = std::thread::spawn(|| ExitProcess(3)).join();
                }
                "_exit" => _exit(3),
                // msvcrt.dll's abort() with the default handler put back, as
                // a DLL of ours or the title's may do: no handler speaks.
                "abort, no handler" => {
                    let crt = LoadLibraryA(c"msvcrt.dll".as_ptr().cast());
                    let signal = GetProcAddress(crt, c"signal".as_ptr().cast()).expect("msvcrt's signal");
                    let signal: extern "C" fn(i32, usize) -> usize = std::mem::transmute(signal);
                    signal(22, 0);
                    let abort = GetProcAddress(crt, c"abort".as_ptr().cast()).expect("msvcrt's abort");
                    let abort: extern "C" fn() -> ! = std::mem::transmute(abort);
                    abort()
                }
                "TerminateProcess" => {
                    TerminateProcess(GetCurrentProcess(), 7);
                }
                // Ending another process is not told; this one's end is.
                "another" => {
                    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", "ending::tests::every_end_is_told", "--test-threads=1"])
                        .env("VICTORY_TEST_ENDING", "sleep")
                        .spawn()
                        .unwrap();
                    child.kill().unwrap();
                    let _ = child.wait();
                    _exit(4)
                }
                _ => std::thread::sleep(std::time::Duration::from_secs(60)),
            }
        }
        unreachable!()
    }

    /// Each way to end the process says its code and its callers on the
    /// error output, once, and ends with the code it would have.
    #[test]
    fn every_end_is_told() {
        const HOW: &str = "VICTORY_TEST_ENDING";
        if let Ok(how) = std::env::var(HOW) {
            end_as(&how);
        }
        let exe = std::env::current_exe().unwrap();
        for (how, code, caller) in [
            ("ExitProcess", 3, "kernel32"),
            ("_exit", 3, "ucrtbase"),
            ("abort, no handler", 3, "msvcrt"),
            ("TerminateProcess", 7, "kernel"),
            ("another", 4, "ucrtbase"),
        ] {
            let out = std::process::Command::new(&exe)
                .args(["--exact", "ending::tests::every_end_is_told", "--nocapture", "--test-threads=1"])
                .env(HOW, how)
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(code), "{how}: {err}");
            let told: Vec<&str> = err.lines().filter(|l| l.starts_with("victory: the process ends")).collect();
            assert_eq!(told.len(), 1, "{how}: {err}");
            eprintln!("{how}: {}", told[0]);
            assert!(told[0].contains(&format!("with code {code} ")), "{how}: {}", told[0]);
            assert!(told[0].to_ascii_lowercase().contains(caller), "{how}: the caller is named: {}", told[0]);
        }
    }
}
