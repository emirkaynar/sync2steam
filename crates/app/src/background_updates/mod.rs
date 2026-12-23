//! Opt-in, one-shot installation checks and their schedule.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum BackgroundCadence {
    FiveMinutes,
    #[default]
    FifteenMinutes,
    ThirtyMinutes,
    Hourly,
    FourHours,
}

impl BackgroundCadence {
    pub fn label(self) -> &'static str {
        match self {
            Self::FiveMinutes => "5 minutes",
            Self::FifteenMinutes => "15 minutes",
            Self::ThirtyMinutes => "30 minutes",
            Self::Hourly => "1 hour",
            Self::FourHours => "4 hours",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct BackgroundSchedule {
    pub cadence: BackgroundCadence,
    pub on_battery: bool,
    #[serde(default)]
    pub while_locked: bool,
}

#[cfg(windows)]
impl BackgroundSchedule {
    fn same_windows_schedule(self, other: Self) -> bool {
        self.cadence == other.cadence && self.on_battery == other.on_battery
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackgroundState {
    Off,
    Enabled,
    Paused,
    NeedsRepair,
    NeedsConfirmation,
    CleanupRequired,
}

#[cfg(windows)]
mod policy;
#[cfg(windows)]
pub(crate) use policy::BackgroundSummary;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use policy::{BackgroundResult, BackgroundStatus};
#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(crate) mod settings_panel;
