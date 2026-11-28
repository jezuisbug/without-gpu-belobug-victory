//! The machine profile, and what the run takes from it: the console the
//! title sees and some memory settings, each with the reason it was
//! chosen.
//!
//! This fork's settings were tuned on a card of its own with 24 GB (an RX
//! 7900 XTX). On an integrated GPU, whose memory is the PC's, the title ran
//! only with `--series-s --low-ram` given by hand (runs 6 to 11, an Intel
//! UHD under Wine: with the Series X profile and 4 MiB windows the PC ran
//! out of memory at world entry). `victory run` (console `auto`, the
//! default) and `victory profile` read the machine ([`machine`]) on the
//! adapter the host device will be made on (the one `VICTORY_D3D12_ADAPTER`
//! names, else the first by high performance, as
//! `create_preferred_device`), and [`plan`] picks by its class ([`Tier`]):
//!
//! - integrated: Series S; streamed textures capped at 512
//!   (`VICTORY_TEXTURE_MAX`); windows of title memory on a 1 MiB grid, from
//!   the asked address on (`VICTORY_WINDOW_KB`, `VICTORY_WINDOW_TAILS`):
//!   what `play.sh --low-ram` set. Measured: runs 8 to 11 ran with them.
//!   The card is not kept awake (`VICTORY_CARD_AWAKE=0`): its counting
//!   group takes the one engine the title's work runs on (an Intel UHD has
//!   `rcs0` alone), and work beside it took 74.5 ms instead of 46.7
//!   (`host::awake`'s test, three times, under Wine on that UHD).
//! - a card of its own with under 10 GiB: Series S. Not measured.
//! - 10 GiB or more: Series X and the settings as they are (Series S was
//!   measured not worth it on the 7900 XTX, docs/findings.md).
//! - a card of its own: kept awake (`VICTORY_CARD_AWAKE=1`, which play.sh
//!   set for every card before): measured on the 7900 XTX, a captured frame
//!   of 30 ms took 38-40 ms without it (`host::awake`).
//! - a card of its own and under 20 GiB of memory for the run (the PC's,
//!   or less under `play.sh --ram-limit`): the windows as above. Not
//!   measured.
//!
//! What was not measured on a real machine is only said ("would ...")
//! unless `VICTORY_PROFILE=all`; `VICTORY_PROFILE=0` picks nothing (Series
//! X, the settings as they are). What the environment sets is kept
//! (play.sh's `--set`), and so is a console given by name.

pub mod json;
pub mod machine;

use std::sync::OnceLock;

use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::console::Console;
use json::Json;
pub use machine::Machine;

/// What a run is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Its memory is the PC's.
    Integrated,
    /// A card of its own with under [`LARGE_MB`].
    SmallCard,
    /// A card of its own with [`LARGE_MB`] or more.
    LargeCard,
}

/// The card memory from which the Series X profile is taken.
pub const LARGE_MB: u64 = 10 << 10;

/// The run's memory under which the windows are cut finer.
pub const FEW_MB: u64 = 20 << 10;

/// The class of a GPU that is `integrated`, with `memory_mb` of its own.
pub fn tier(integrated: bool, memory_mb: u64) -> Tier {
    if integrated {
        Tier::Integrated
    } else if memory_mb < LARGE_MB {
        Tier::SmallCard
    } else {
        Tier::LargeCard
    }
}

/// How much the run takes from the profile (`VICTORY_PROFILE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `0`: nothing.
    Off,
    /// Unset: what was measured on a real machine.
    Measured,
    /// `all`: the unmeasured choices too.
    All,
}

pub fn mode() -> Mode {
    match std::env::var("VICTORY_PROFILE").ok().as_deref().map(str::trim) {
        Some("0") => Mode::Off,
        Some("all") => Mode::All,
        _ => Mode::Measured,
    }
}

/// One choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    Console(Console),
    Setting(&'static str, &'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub what: What,
    pub because: String,
    /// Measured on a real machine (else taken only with `VICTORY_PROFILE=all`).
    pub measured: bool,
}

/// The choices for a GPU of `tier` (with `memory_mb` of its own, its type
/// known by `how`) and `ram_mb` of memory for the run.
pub fn plan(tier: Tier, memory_mb: u64, how: &str, ram_mb: u64) -> Vec<Pick> {
    let windows = |because: &str, measured: bool| {
        [("VICTORY_WINDOW_KB", "1024"), ("VICTORY_WINDOW_TAILS", "1")]
            .map(|(k, v)| Pick { what: What::Setting(k, v), because: because.to_owned(), measured })
    };
    let mut out = Vec::new();
    match tier {
        Tier::Integrated => {
            out.push(Pick {
                what: What::Console(Console::SeriesS),
                because: format!("integrated (by {how}): runs 6 to 11 on an Intel UHD ran as Series S"),
                measured: true,
            });
            out.push(Pick {
                what: What::Setting("VICTORY_TEXTURE_MAX", "512"),
                because: "integrated: runs 8 to 11 ran with it (play.sh --low-ram)".to_owned(),
                measured: true,
            });
            out.extend(windows("integrated: runs 8 to 11 ran with it (play.sh --low-ram)", true));
            out.push(Pick {
                what: What::Setting("VICTORY_CARD_AWAKE", "0"),
                because: "integrated: keeping the card awake takes the one engine the title's work runs on \
                          (on an Intel UHD under Wine the same work took 74.5 ms beside it, 46.7 ms alone)"
                    .to_owned(),
                measured: true,
            });
        }
        Tier::SmallCard => out.push(Pick {
            what: What::Console(Console::SeriesS),
            because: format!("a card of its own with {memory_mb} MB, under {LARGE_MB} MB"),
            measured: false,
        }),
        Tier::LargeCard => out.push(Pick {
            what: What::Console(Console::SeriesX),
            because: format!(
                "a card of its own with {memory_mb} MB: Series S was measured not worth it on the 7900 XTX (docs/findings.md)"
            ),
            measured: true,
        }),
    }
    if tier != Tier::Integrated {
        out.push(Pick {
            what: What::Setting("VICTORY_CARD_AWAKE", "1"),
            because: "a card of its own: kept awake its clocks stay up between submissions \
                      (on the 7900 XTX a captured frame of 30 ms took 38-40 ms without it)"
                .to_owned(),
            measured: true,
        });
    }
    if tier != Tier::Integrated && ram_mb < FEW_MB {
        out.extend(windows(&format!("{ram_mb} MB of memory for the run, under {FEW_MB} MB"), false));
    }
    out
}

/// What the run takes, and the lines that say why.
#[derive(Debug, Clone)]
pub struct Picks {
    pub tier: Option<Tier>,
    pub mode: Mode,
    /// The console `auto` stands for (none: Series X, as before).
    pub console: Option<Console>,
    /// Each choice and whether it was taken.
    pub taken: Vec<(Pick, bool)>,
    pub lines: Vec<String>,
}

impl Picks {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("tier", Json::opt(self.tier, |t| Json::str(format!("{t:?}")))),
            ("mode", Json::str(format!("{:?}", self.mode))),
            (
                "choices",
                Json::Arr(
                    self.taken
                        .iter()
                        .map(|(p, taken)| {
                            let what = match &p.what {
                                What::Console(c) => Json::str(format!("console {}", c.name())),
                                What::Setting(k, v) => Json::str(format!("{k}={v}")),
                            };
                            Json::obj([
                                ("what", what),
                                ("because", Json::str(&p.because)),
                                ("measured", Json::Bool(p.measured)),
                                ("taken", Json::Bool(*taken)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

/// The run's memory: the PC's, or the run's limit if lower.
fn ram_mb(m: &Machine) -> u64 {
    m.memory.limit_mb.map_or(m.memory.total_mb, |l| l.min(m.memory.total_mb))
}

/// The choices for `machine` under `mode`; with `apply`, the settings
/// taken are set where the environment gives none.
///
/// # Safety
/// With `apply`: before any other thread runs that reads or writes the
/// environment (`std::env::set_var`'s rule).
unsafe fn decide(machine: &Machine, mode: Mode, apply: bool) -> Picks {
    let mut picks = Picks { tier: None, mode, console: None, taken: Vec::new(), lines: Vec::new() };
    let (Some(adapter), Some((integrated, how))) = (machine.adapter.as_ref(), machine.integrated()) else {
        picks.lines.push("nothing: no hardware adapter answered".to_owned());
        return picks;
    };
    let tier = tier(integrated, adapter.dedicated_mb);
    picks.tier = Some(tier);
    if mode == Mode::Off {
        picks.lines.push("nothing (VICTORY_PROFILE=0): Series X, the settings as they are".to_owned());
        return picks;
    }
    for pick in plan(tier, adapter.dedicated_mb, how, ram_mb(machine)) {
        let wanted = pick.measured || mode == Mode::All;
        let mut taken = false;
        match &pick.what {
            What::Console(c) if wanted => {
                picks.console = Some(*c);
                taken = true;
                picks.lines.push(format!("console {}, because {}", c.name(), pick.because));
            }
            What::Setting(key, value) if wanted => match std::env::var(key) {
                Ok(given) if given != *value => {
                    picks.lines.push(format!("{key}={given} kept as given ({value} would be taken, because {})", pick.because))
                }
                Ok(_) => taken = true,
                Err(_) => {
                    if apply {
                        // SAFETY: the caller's.
                        unsafe { std::env::set_var(key, value) };
                    }
                    taken = true;
                    picks.lines.push(format!("{key}={value}, because {}", pick.because));
                }
            },
            What::Console(c) => picks.lines.push(format!(
                "would take console {}, because {} (not measured: VICTORY_PROFILE=all takes it)",
                c.name(),
                pick.because
            )),
            What::Setting(key, value) => picks.lines.push(format!(
                "would set {key}={value}, because {} (not measured: VICTORY_PROFILE=all takes it)",
                pick.because
            )),
        }
        picks.taken.push((pick, taken));
    }
    picks
}

/// What `machine` would have the run take, changing nothing.
pub fn describe(machine: &Machine) -> Picks {
    // SAFETY: nothing is set without `apply`.
    unsafe { decide(machine, mode(), false) }
}

/// The run's choices for `machine`: the settings taken are set where the
/// environment gives none.
///
/// # Safety
/// Before any other thread runs that reads or writes the environment.
pub unsafe fn apply(machine: &Machine) -> Picks {
    // SAFETY: the caller's.
    unsafe { decide(machine, mode(), true) }
}

/// The machine without a device of its own, gathered once (the run's: the
/// adapter, Vulkan, the processor, the memory).
pub fn detect() -> &'static Machine {
    static MACHINE: OnceLock<Machine> = OnceLock::new();
    MACHINE.get_or_init(|| machine::gather(false))
}

/// The adapter the host device will be made on, as
/// `victory_shader::emit::host::create_preferred_device` picks it (without
/// its shader-model test, which needs a device).
pub(crate) fn chosen_adapter() -> Option<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> {
    let software = |d: &DXGI_ADAPTER_DESC1| {
        d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || (d.VendorId, d.DeviceId) == (0x1414, 0x8c)
    };
    let requested = std::env::var("VICTORY_D3D12_ADAPTER").unwrap_or_default();
    let requested = requested.trim().to_lowercase();
    // SAFETY: plain adapter queries.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let mut all: Vec<(u32, IDXGIAdapter1, DXGI_ADAPTER_DESC1)> = Vec::new();
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            if let Ok(desc) = adapter.GetDesc1() {
                all.push((index, adapter, desc));
            }
        }
        if !requested.is_empty() {
            let name = |d: &DXGI_ADAPTER_DESC1| String::from_utf16_lossy(&d.Description).to_lowercase();
            return all
                .into_iter()
                .find(|(i, _, d)| {
                    !software(d) && requested.parse::<u32>().map_or_else(|_| name(d).contains(&requested), |n| n == *i)
                })
                .map(|(_, a, d)| (a, d));
        }
        if let Ok(six) = factory.cast::<IDXGIFactory6>()
            && let Some(found) = (0..)
                .map_while(|i| six.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok())
                .filter_map(|a| a.GetDesc1().ok().map(|d| (a, d)))
                .find(|(_, d)| !software(d))
        {
            return Some(found);
        }
        all.into_iter().map(|(_, a, d)| (a, d)).find(|(_, d)| !software(d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consoles(p: &[Pick]) -> Vec<(Console, bool)> {
        p.iter()
            .filter_map(|p| match p.what {
                What::Console(c) => Some((c, p.measured)),
                _ => None,
            })
            .collect()
    }

    fn settings(p: &[Pick]) -> Vec<(&'static str, &'static str, bool)> {
        p.iter()
            .filter_map(|p| match p.what {
                What::Setting(k, v) => Some((k, v, p.measured)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_gpu_s_class_picks_the_console_and_the_settings() {
        // This PC: an Intel UHD, 31 GiB.
        assert_eq!(tier(true, 21_115), Tier::Integrated);
        let igpu = plan(Tier::Integrated, 21_115, "Vulkan's device type", 31_000);
        assert_eq!(consoles(&igpu), [(Console::SeriesS, true)]);
        assert_eq!(
            settings(&igpu),
            [
                ("VICTORY_TEXTURE_MAX", "512", true),
                ("VICTORY_WINDOW_KB", "1024", true),
                ("VICTORY_WINDOW_TAILS", "1", true),
                ("VICTORY_CARD_AWAKE", "0", true)
            ]
        );
        // An 8 GB card on a PC of 32 GB, and in one of 16 GB: not measured.
        assert_eq!(tier(false, 8 << 10), Tier::SmallCard);
        let small = plan(Tier::SmallCard, 8 << 10, "", 32 << 10);
        assert_eq!(consoles(&small), [(Console::SeriesS, false)]);
        assert_eq!(settings(&small), [("VICTORY_CARD_AWAKE", "1", true)]);
        let small = plan(Tier::SmallCard, 8 << 10, "", 16 << 10);
        assert_eq!(
            settings(&small),
            [("VICTORY_CARD_AWAKE", "1", true), ("VICTORY_WINDOW_KB", "1024", false), ("VICTORY_WINDOW_TAILS", "1", false)]
        );
        // The card this fork was tuned on: as before.
        assert_eq!(tier(false, 24 << 10), Tier::LargeCard);
        let large = plan(Tier::LargeCard, 24 << 10, "", 64 << 10);
        assert_eq!(consoles(&large), [(Console::SeriesX, true)]);
        assert_eq!(settings(&large), [("VICTORY_CARD_AWAKE", "1", true)]);
    }

    fn a_machine(integrated: bool, dedicated_mb: u64, total_mb: u64) -> Machine {
        Machine {
            adapter: Some(machine::Adapter {
                name: "a GPU".into(),
                vendor: 0x1002,
                device: 1,
                revision: 0,
                driver: None,
                dedicated_mb,
                shared_mb: 0,
                budget_mb: None,
            }),
            d3d12: None,
            vulkan: Some(vec![machine::VulkanDevice {
                name: "a GPU".into(),
                kind: if integrated { "integrated" } else { "discrete" },
                vendor: 0x1002,
                device: 1,
                api: "1.3.0".into(),
                driver_name: String::new(),
                driver_info: String::new(),
                extensions: Vec::new(),
            }]),
            wine: None,
            cpu: machine::Cpu {
                brand: String::new(),
                logical: 12,
                classes: Vec::new(),
                avx2: true,
                avx512f: false,
                bmi2: true,
                f16c: true,
            },
            memory: machine::Memory {
                total_mb,
                free_mb: 0,
                commit_limit_mb: 0,
                commit_free_mb: 0,
                limit_mb: None,
                room_mb: None,
            },
        }
    }

    /// Unmeasured choices are only said; `all` takes them; nothing is set
    /// without `apply`.
    #[test]
    fn unmeasured_choices_wait_for_all() {
        let small = a_machine(false, 8 << 10, 16 << 10);
        // SAFETY: nothing is set without `apply`.
        let said = unsafe { decide(&small, Mode::Measured, false) };
        assert_eq!(said.tier, Some(Tier::SmallCard));
        assert_eq!(said.console, None);
        // Only the measured choice is taken (the card kept awake, as play.sh
        // had it); the console and the windows are only said.
        let taken: Vec<&What> = said.taken.iter().filter(|(_, taken)| *taken).map(|(p, _)| &p.what).collect();
        assert_eq!(taken, [&What::Setting("VICTORY_CARD_AWAKE", "1")]);
        assert_eq!(said.lines.iter().filter(|l| l.starts_with("would ")).count(), 3, "{:?}", said.lines);
        // SAFETY: as above.
        let all = unsafe { decide(&small, Mode::All, false) };
        assert_eq!(all.console, Some(Console::SeriesS));
        assert_eq!(all.taken.iter().filter(|(_, taken)| *taken).count(), 4);
        // SAFETY: as above.
        let off = unsafe { decide(&small, Mode::Off, false) };
        assert!(off.console.is_none() && off.taken.is_empty());
        let igpu = a_machine(true, 23_000, 31_000);
        // SAFETY: as above.
        let measured = unsafe { decide(&igpu, Mode::Measured, false) };
        assert_eq!((measured.tier, measured.console), (Some(Tier::Integrated), Some(Console::SeriesS)));
        assert_eq!(igpu.integrated(), Some((true, "Vulkan's device type")));
        let text = igpu.to_json(&measured).pretty();
        assert!(text.contains("\"version\": 1") && text.contains("\"integrated\": true"), "{text}");
    }

    /// (Under Wine on this PC, an Intel UHD: integrated, by Vulkan.)
    #[test]
    fn the_machine_is_asked() {
        let machine = detect();
        let Some(adapter) = &machine.adapter else {
            return;
        };
        let picks = describe(machine);
        eprintln!("{}", machine.summary(&picks));
        assert!(!adapter.name.is_empty() && machine.memory.total_mb > 0 && machine.cpu.logical > 0);
        assert!(machine.integrated().is_some() && picks.tier.is_some());
    }
}
