//! Windows' timeout detection and recovery (TDR) for the host GPU, read once
//! when the host device is made (#1054).
//!
//! With `TdrLevel` 0 a GPU that stops answering is never reset: a slow or
//! hung world frame freezes the whole desktop, and the runtime never sees a
//! device removal it could report. With 1 the timeout is a blue screen. Both
//! are set by hand (often to keep slow frames from being reset), so the log
//! names them; raising `TdrDelay` is what gives slow frames room.
//!
//! Under Wine the card is reset by the Linux kernel's driver instead: i915
//! resets it when one piece of work cannot be preempted for its render
//! engine's `preempt_timeout_ms` (7.5 s by default), so the log names that
//! too, and a device removal's report points at it.

use std::sync::OnceLock;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};

/// Where Windows keeps the values.
const KEY: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";

/// The TDR values in the registry; `None` where one is not set and Windows
/// uses its default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tdr {
    /// 0 off, 1 bugcheck, 2 recover to VGA, 3 recover (the default).
    pub(crate) level: Option<u32>,
    /// Seconds the GPU may take before it counts as hung (default 2).
    pub(crate) delay: Option<u32>,
    /// Seconds a driver call may take (default 5).
    pub(crate) ddi_delay: Option<u32>,
}

impl Tdr {
    pub(crate) fn read() -> Self {
        Tdr {
            level: dword("TdrLevel"),
            delay: dword("TdrDelay"),
            ddi_delay: dword("TdrDdiDelay"),
        }
    }

    /// What a hung GPU would do to the PC with these values, when that is
    /// worse than a device removal the runtime reports.
    pub(crate) fn warning(&self) -> Option<&'static str> {
        match self.level {
            Some(0) => Some(
                "TdrLevel is 0: Windows never resets a hung GPU, so a GPU hang freezes \
                 the whole PC instead of ending the run with a device removal; delete \
                 TdrLevel (or set it to 3) and raise TdrDelay to give slow frames room",
            ),
            Some(1) => Some(
                "TdrLevel is 1: a GPU timeout stops Windows with a blue screen instead \
                 of ending the run with a device removal; delete TdrLevel (or set it \
                 to 3) and raise TdrDelay to give slow frames room",
            ),
            _ => None,
        }
    }
}

/// A DWORD value under [`KEY`]; `None` when it is missing or not a DWORD.
fn dword(name: &str) -> Option<u32> {
    let key = wide(KEY);
    let name = wide(name);
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `key` and `name` are NUL-terminated UTF-16 strings that outlive
    // the call, and `value` has room for the `size` bytes a DWORD takes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn shown(value: Option<u32>) -> String {
    value.map_or_else(|| "default".to_owned(), |v| v.to_string())
}

/// Whether this runs under Wine (its ntdll.dll has `wine_get_version`).
fn under_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // SAFETY: ntdll.dll is in every process; the names are NUL-terminated.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
        }
    })
}

/// The render engine's limits of one Linux card with the i915 driver: how
/// long work that cannot be preempted may run before the kernel resets the
/// card (`preempt_timeout_ms`), and how often it checks (`heartbeat_interval_ms`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Engine {
    pub(crate) card: String,
    pub(crate) preempt_ms: u64,
    pub(crate) heartbeat_ms: Option<u64>,
}

/// Below this the line says how to give slow work more time.
const SHORT_PREEMPT_MS: u64 = 20_000;

impl Engine {
    /// From the texts of the two files; `None` without a preempt timeout.
    fn parse(card: &str, preempt: &str, heartbeat: Option<&str>) -> Option<Self> {
        Some(Engine {
            card: card.to_owned(),
            preempt_ms: preempt.trim().parse().ok()?,
            heartbeat_ms: heartbeat.and_then(|h| h.trim().parse().ok()),
        })
    }

    fn line(&self) -> String {
        let heartbeat = self.heartbeat_ms.map_or_else(|| "no".to_owned(), |h| format!("{h} ms"));
        let mut text = format!(
            "the Linux kernel resets the card ({}, render engine) when one piece of work cannot be preempted \
             for {} ms (preempt_timeout_ms; checked every {heartbeat}, heartbeat_interval_ms): the run then \
             ends with a device removal (VK_ERROR_DEVICE_LOST, 0x887A0005) and the kernel log (journalctl -k) \
             says GPU HANG",
            self.card, self.preempt_ms
        );
        if self.preempt_ms < SHORT_PREEMPT_MS {
            text.push_str(&format!(
                "; work that is only slow on this card gets more time until the next boot with \
                 `echo 30000 | sudo tee /sys/class/drm/{}/engine/rcs0/preempt_timeout_ms` (docs/linux.md)",
                self.card
            ));
        }
        text
    }
}

/// The cards under `root` (`/sys/class/drm` as Wine names it) with an i915
/// render engine.
fn engines_in(root: &std::path::Path) -> Vec<Engine> {
    let Ok(dir) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut cards: Vec<String> = dir
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        // `card1`, not its outputs (`card1-eDP-1`).
        .filter(|n| n.strip_prefix("card").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())))
        .collect();
    cards.sort();
    cards
        .into_iter()
        .filter_map(|card| {
            let engine = root.join(&card).join("engine").join("rcs0");
            let preempt = std::fs::read_to_string(engine.join("preempt_timeout_ms")).ok()?;
            let heartbeat = std::fs::read_to_string(engine.join("heartbeat_interval_ms")).ok();
            Engine::parse(&card, &preempt, heartbeat.as_deref())
        })
        .collect()
}

/// The Linux cards' limits, read once, when this runs under Wine.
pub(crate) fn linux_engines() -> &'static [Engine] {
    static ENGINES: OnceLock<Vec<Engine>> = OnceLock::new();
    ENGINES.get_or_init(|| {
        if under_wine() {
            engines_in(std::path::Path::new(r"Z:\sys\class\drm"))
        } else {
            Vec::new()
        }
    })
}

/// For a device removal's report: where the Linux kernel's limit is.
pub(crate) fn removal_hint() -> Option<String> {
    let e = linux_engines().first()?;
    Some(format!(
        "under Linux a GPU HANG line in the kernel log (journalctl -k) means the kernel reset the card \
         for work that could not be preempted for {} ms ({}'s preempt_timeout_ms; docs/linux.md)",
        e.preempt_ms, e.card
    ))
}

/// Logs the values, and warns when a GPU hang would freeze the PC or stop
/// it with a blue screen.
pub(crate) fn log() {
    let tdr = Tdr::read();
    tracing::info!(
        level = %shown(tdr.level),
        delay = %shown(tdr.delay),
        ddi_delay = %shown(tdr.ddi_delay),
        "GPU timeout detection (TdrLevel, TdrDelay, TdrDdiDelay)"
    );
    if let Some(warning) = tdr.warning() {
        tracing::warn!("{warning}");
    }
    for engine in linux_engines() {
        tracing::info!("{}", engine.line());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(level: Option<u32>) -> Tdr {
        Tdr {
            level,
            ..Tdr::default()
        }
    }

    #[test]
    fn off_and_bugcheck_warn() {
        assert!(level(Some(0)).warning().unwrap().contains("freezes"));
        assert!(level(Some(1)).warning().unwrap().contains("blue screen"));
    }

    #[test]
    fn recovery_and_the_default_do_not_warn() {
        for l in [None, Some(2), Some(3)] {
            assert_eq!(level(l).warning(), None, "TdrLevel {l:?}");
        }
    }

    #[test]
    fn delay_alone_does_not_warn() {
        let tdr = Tdr {
            level: Some(3),
            delay: Some(60),
            ddi_delay: Some(60),
        };
        assert_eq!(tdr.warning(), None);
    }

    #[test]
    fn a_missing_value_reads_as_the_default() {
        assert_eq!(dword("VictoryTestNoSuchValue"), None);
    }

    #[test]
    fn an_engine_is_read_from_its_files() {
        let e = Engine::parse("card1", "7500\n", Some("2500\n")).unwrap();
        assert_eq!((e.preempt_ms, e.heartbeat_ms), (7500, Some(2500)));
        let line = e.line();
        assert!(line.contains("7500 ms") && line.contains("2500 ms"), "{line}");
        assert!(line.contains("/sys/class/drm/card1/engine/rcs0/preempt_timeout_ms"), "{line}");
        assert_eq!(Engine::parse("card1", "", None), None);
        let long = Engine::parse("card0", "60000", None).unwrap();
        assert!(!long.line().contains("sudo"), "{}", long.line());
    }

    #[test]
    fn only_cards_with_a_render_engine_are_read() {
        let root = std::env::temp_dir().join(format!("victory-tdr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let rcs = root.join("card1").join("engine").join("rcs0");
        std::fs::create_dir_all(&rcs).unwrap();
        std::fs::write(rcs.join("preempt_timeout_ms"), "7500\n").unwrap();
        std::fs::write(rcs.join("heartbeat_interval_ms"), "2500\n").unwrap();
        // An output of the card and a card of another driver.
        let output = root.join("card1-eDP-1").join("engine").join("rcs0");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("preempt_timeout_ms"), "1\n").unwrap();
        std::fs::create_dir_all(root.join("card0").join("device")).unwrap();
        let engines = engines_in(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            engines,
            vec![Engine {
                card: "card1".to_owned(),
                preempt_ms: 7500,
                heartbeat_ms: Some(2500),
            }]
        );
        assert!(engines_in(&root).is_empty());
    }

    /// Under Wine on a Linux PC with an i915 card, the real files are read
    /// through Wine's Z: drive.
    #[test]
    fn under_wine_the_kernel_s_limits_are_read() {
        let i915 = std::fs::read_dir(r"Z:\sys\class\drm").is_ok_and(|d| {
            d.filter_map(Result::ok)
                .any(|e| e.path().join(r"engine\rcs0\preempt_timeout_ms").exists())
        });
        if !under_wine() || !i915 {
            return;
        }
        let engines = linux_engines();
        assert!(!engines.is_empty());
        eprintln!("{}", engines[0].line());
        assert!(removal_hint().unwrap().contains("preempt_timeout_ms"));
    }

    #[test]
    fn shown_names_the_default() {
        assert_eq!(shown(None), "default");
        assert_eq!(shown(Some(60)), "60");
    }
}
