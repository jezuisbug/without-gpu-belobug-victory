//! Diagnostics (`VICTORY_CRUMBS=1`): where on the card a lost device
//! stopped, without device-removed data.
//!
//! Under Wine the host is vkd3d-proton, whose releases are built without
//! its own breadcrumbs and which gives no device-removed data (DRED): the
//! GPU HANG of run 11 (2026-11-28, i915 reset the context 27 s after the
//! last submission, at world entry) said "device-removed data; none", and
//! nothing named the work that ran for ever. Runs 6 and 8 were named only
//! by the kernel's error state, which needs root.
//!
//! Before each command a host list notes (`HostList::note_op`: the title's
//! draws, dispatches, mesh dispatches, indirect executions and copies), the
//! list writes two words into memory the PC reads: its number and the
//! command's place among its notes. The write is
//! `D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT`, which D3D12 makes wait
//! until everything recorded before it is done (vkd3d-proton records it as
//! `vkCmdWriteBufferMarkerAMD` at the bottom of the pipe; Mesa's ANV has
//! the extension). When the list closes it writes its number and [`END`].
//! So after a hang the two words say that all work before the named
//! command was done: the card stopped in that command, or in work of ours
//! recorded after it with no note of its own.
//!
//! The cost: every noted command waits for the one before it, so the card
//! no longer overlaps them (a few hundred draws per frame on a loading
//! screen are nothing; the world's thousands are slower). A hang that needs
//! work to overlap in order to end is not changed into one that does not:
//! it already waited.

use std::sync::OnceLock;

use super::*;

/// The command place a list writes when it closes: all its work is done.
pub(crate) const END: u32 = u32::MAX;

/// Whether host lists write where they are (`VICTORY_CRUMBS=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CRUMBS").is_some_and(|v| v == "1"))
}

/// The two words, in memory the PC reads, and where the card writes them.
struct Crumbs {
    _buffer: ID3D12Resource,
    data: *mut u32,
    gpu: u64,
}

// SAFETY: a free-threaded buffer, and a mapping only read and zeroed.
unsafe impl Send for Crumbs {}
// SAFETY: as above.
unsafe impl Sync for Crumbs {}

fn crumbs() -> Option<&'static Crumbs> {
    static CRUMBS: OnceLock<Option<Crumbs>> = OnceLock::new();
    CRUMBS
        .get_or_init(|| {
            let (buffer, data) = host()?.shared_buffer(1 << 16)?;
            name(&buffer, || "victory crumbs: the list and command the card reached".to_owned());
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            // SAFETY: the mapping holds 64 KiB.
            unsafe { std::ptr::write_bytes(data, 0, 8) };
            tracing::info!(
                "host lists write the list and command they reach (VICTORY_CRUMBS=1): a lost device is named by the \
                 command the card was on; every noted command waits for the one before it"
            );
            let words = data as usize;
            let _ = std::thread::Builder::new().name("victory crumbs".into()).spawn(move || watch(words));
            Some(Crumbs { _buffer: buffer, data: data.cast(), gpu })
        })
        .as_ref()
}

/// Records, on the open list `list`, the write of (`number`, `at`) once
/// everything recorded on it before is done.
pub(crate) fn mark(list: &ID3D12GraphicsCommandList, number: u32, at: u32) {
    let Some(crumbs) = crumbs() else {
        return;
    };
    let Ok(list) = list.cast::<ID3D12GraphicsCommandList2>() else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("a host list without WriteBufferImmediate: it writes no crumbs"));
        return;
    };
    let params = [
        D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: crumbs.gpu, Value: number },
        D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: crumbs.gpu + 4, Value: at },
    ];
    let modes = [D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT; 2];
    // SAFETY: an open list; the buffer lives for the run and holds both
    // words.
    unsafe { list.WriteBufferImmediate(2, params.as_ptr(), Some(modes.as_ptr())) };
}

/// The words as the card last wrote them: (list number, command place).
fn reached() -> Option<(u32, u32)> {
    let crumbs = crumbs()?;
    // SAFETY: the mapping holds both words; the card writes them.
    unsafe { Some((crumbs.data.read_volatile(), crumbs.data.add(1).read_volatile())) }
}

/// How long the card may stay on one command before [`watch`] says so.
const STUCK: std::time::Duration = std::time::Duration::from_secs(3);

/// Looks at the words twice a second, for the life of the run: a command
/// the card stays on for [`STUCK`] is named then, once, without waiting for
/// the kernel to reset the card (7.5 s here, or 30 s with the limit
/// raised; run 11 waited 27 s) or for what dies after the loss (runs 7 and
/// 8: the title wrote through a null). A list's end ([`END`]) is the card
/// done, or idle.
/// The words [`watch`] last saw stay put for [`STUCK`] (list number, place).
static STUCK_AT: std::sync::Mutex<(u32, u32)> = std::sync::Mutex::new((0, 0));

fn watch(words: usize) {
    let words = words as *const u32;
    let mut last = (0, 0);
    let mut since = std::time::Instant::now();
    let mut said_for = (0, 0);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        // SAFETY: the mapping lives for the run and holds both words.
        let now = unsafe { (words.read_volatile(), words.add(1).read_volatile()) };
        if now != last {
            (last, since) = (now, std::time::Instant::now());
            continue;
        }
        if now.0 != 0 && now.1 != END && now != said_for && since.elapsed() >= STUCK {
            said_for = now;
            *STUCK_AT.lock().unwrap_or_else(|e| e.into_inner()) = now;
            tracing::warn!(
                "the card has been on one command for {:.1} s{}",
                since.elapsed().as_secs_f64(),
                described(now.0, now.1)
            );
        }
    }
}

/// For the report of a removed device: the command the card was on.
pub(super) fn at_loss() -> String {
    if !on() {
        return String::new();
    }
    let Some((number, at)) = reached() else {
        return "; crumbs (VICTORY_CRUMBS): none, the buffer for them was not made".to_owned();
    };
    described(number, at)
}

/// The shaders (`super::super::pipeline` hashes, `+` between) of the
/// command the card stood on when it was lost, where that is the one
/// [`watch`] saw it stay on for [`STUCK`] (a hang, not a fault the card
/// stopped at at once), and its note names a pipeline.
pub(super) fn hung_shaders() -> Option<(String, String)> {
    if !on() {
        return None;
    }
    let (number, at) = reached()?;
    if number == 0 || at == END || at == 0 || *STUCK_AT.lock().unwrap_or_else(|e| e.into_inner()) != (number, at) {
        return None;
    }
    let notes = LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner()).get(&number).and_then(|l| l.0.upgrade())?;
    let text = notes.lock().unwrap_or_else(|e| e.into_inner()).get(at as usize - 1)?.0.clone();
    let shaders = shaders_of(&text)?;
    Some((shaders, text.chars().take(120).collect()))
}

/// The shader hashes in a note's first brackets ("dispatch 32x1x1 [compute
/// a1bf269d5b19f025] | ..."), `+` between, as `pipeline::make::hashes`.
fn shaders_of(note: &str) -> Option<String> {
    let inside = note.split_once('[')?.1.split_once(']')?.0;
    let hashes: Vec<&str> = inside
        .split([' ', ','])
        .filter(|w| w.len() == 16 && w.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect();
    (!hashes.is_empty()).then(|| hashes.join("+"))
}

/// [`said`] with the notes list `number` has now.
fn described(number: u32, at: u32) -> String {
    let notes = LIST_NOTES.lock().unwrap_or_else(|e| e.into_inner()).get(&number).and_then(|l| l.0.upgrade());
    let notes = notes.map(|n| n.lock().unwrap_or_else(|e| e.into_inner()).clone()).unwrap_or_default();
    said(number, at, &notes)
}

/// The text for words (`number`, `at`) and the notes of list `number`.
fn said(number: u32, at: u32, notes: &[Note]) -> String {
    let text = |i: usize| -> String { notes.get(i).map_or_else(|| "(no note)".to_owned(), |n| n.0.chars().take(600).collect()) };
    if number == 0 {
        return "; crumbs (VICTORY_CRUMBS): the card had reached no noted command of any list".to_owned();
    }
    let name = format!("victory host list {number} ({} noted commands)", notes.len());
    if at == END {
        let last = notes.len().checked_sub(1).map_or_else(String::new, |i| format!("; its last: {}", text(i)));
        return format!(
            "; crumbs (VICTORY_CRUMBS): the card had done all the work of {name} and stopped after it, in work with no \
             note (a list's prelude, a list of ours){last}"
        );
    }
    // Places count from 1: `at` names note `at - 1`.
    let Some(i) = (at as usize).checked_sub(1) else {
        return format!("; crumbs (VICTORY_CRUMBS): {name}, place 0 (none is written)");
    };
    let before: Vec<String> = (i.saturating_sub(3)..i).map(text).collect();
    let after = if i + 1 < notes.len() { text(i + 1) } else { "the list's end".to_owned() };
    format!(
        "; crumbs (VICTORY_CRUMBS): the card had done all work before command {at} of {name}, and stopped in it or in \
         work of ours recorded after it with no note: {}; the commands before it, oldest first: {before:?}; the next \
         noted: {after}",
        text(i)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumbs_name_the_command_the_card_was_on() {
        let notes: Vec<Note> = ["dispatch 1x1x1 a", "draw 3x1 b", "dispatch 27x1x1 c", "copy d"]
            .into_iter()
            .map(|s| (s.to_owned(), None))
            .collect();
        let at = said(9, 3, &notes);
        assert!(at.contains("command 3 of victory host list 9 (4 noted commands)"), "{at}");
        assert!(at.contains("or in work of ours recorded after it with no note: dispatch 27x1x1 c;"), "{at}");
        assert!(at.contains("[\"dispatch 1x1x1 a\", \"draw 3x1 b\"]"), "{at}");
        assert!(at.ends_with("the next noted: copy d"), "{at}");
        let done = said(9, END, &notes);
        assert!(done.contains("done all the work of victory host list 9") && done.ends_with("its last: copy d"), "{done}");
        assert!(said(0, 0, &[]).contains("no noted command"));
        assert_eq!(shaders_of("dispatch 32x1x1 [compute a1bf269d5b19f025] | a1bf269d5b19f025: u4=0xa16a00").as_deref(), Some("a1bf269d5b19f025"));
        assert_eq!(
            shaders_of("draw 3x1 [vertex 5d627391703fcb4c, pixel 4a399c417a239bc8] targets []").as_deref(),
            Some("5d627391703fcb4c+4a399c417a239bc8")
        );
        assert_eq!(shaders_of("copy resource 0x1 to 0x2"), None);
        assert!(said(9, 4, &notes).ends_with("the next noted: the list's end"));
    }

    /// The words are written once the work recorded before them is done:
    /// between two marks, copies that take the card some hundred
    /// milliseconds keep the first mark there.
    #[test]
    fn a_mark_waits_for_the_work_before_it() {
        let Some(host) = host() else {
            return;
        };
        let Some(crumbs) = crumbs() else {
            return;
        };
        const SIZE: u64 = 128 << 20;
        let buffer = || -> ID3D12Resource {
            let mut made: Option<ID3D12Resource> = None;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: SIZE,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            // SAFETY: plain creation.
            unsafe {
                host.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut made,
                    )
                    .unwrap();
            }
            made.unwrap()
        };
        let (from, to) = (buffer(), buffer());
        let list = host.new_list().unwrap();
        // SAFETY: the mapping holds both words; nothing runs that writes them.
        unsafe { std::ptr::write_bytes(crumbs.data, 0, 2) };
        const NUMBER: u32 = 0x00c0_ffee;
        mark(&list.list, NUMBER, 1);
        for _ in 0..24 {
            // SAFETY: an open list, live buffers of the same size.
            unsafe { list.list.CopyBufferRegion(&to, 0, &from, 0, SIZE) };
        }
        mark(&list.list, NUMBER, 2);
        // SAFETY: our open list.
        unsafe { list.list.Close() }.unwrap();
        let run: ID3D12CommandList = (*list.list).cast().unwrap();
        let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
        *submitted += 1;
        // SAFETY: a closed list; the fence is the host's, under its lock.
        unsafe {
            host.queue.ExecuteCommandLists(&[Some(run)]);
            host.queue.Signal(&host.fence, *submitted).unwrap();
        }
        let started = std::time::Instant::now();
        let (mut first, mut second) = (None, None);
        while second.is_none() && started.elapsed() < std::time::Duration::from_secs(60) {
            match reached() {
                Some((NUMBER, 1)) => first = first.or(Some(started.elapsed())),
                Some((NUMBER, 2)) => second = Some(started.elapsed()),
                _ => {}
            }
        }
        // SAFETY: the host's fence and event, under its lock.
        unsafe {
            host.fence.SetEventOnCompletion(*submitted, host.event).unwrap();
            WaitForSingleObject(host.event, INFINITE);
            host.device.GetDeviceRemovedReason().unwrap();
        }
        drop(submitted);
        let (Some(first), Some(second)) = (first, second) else {
            panic!("marks seen: first {first:?}, second {second:?}, words now {:?}", reached());
        };
        eprintln!("the first mark seen at {first:?}, the second at {second:?}");
        // 24 copies of 128 MiB move 6 GiB.
        assert!(second - first > std::time::Duration::from_millis(20), "first at {first:?}, second at {second:?}");
    }
}
