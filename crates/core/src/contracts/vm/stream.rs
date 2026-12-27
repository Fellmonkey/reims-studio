//! Stream display-profile preferences (`vm.toml` top-level fields and the
//! `[power]` policy). Split out of `vm.rs` for the source-files line cap;
//! `vm.rs` re-exports the public surface so every `contracts::...` path is
//! unchanged.

use serde::{Deserialize, Serialize};

use super::{Resolution, VmConfig};
use crate::contracts::io::{ContractError, Validate};

/// Display profile of a VM: the classic engine window or the headless
/// Stream profile.
///
/// Wire and serde form: `"window"` or `"stream"`. This is the core-side copy
/// of `reims-stream`'s enum so `reims-core` stays a leaf crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayProfile {
    /// Classic in-VM window display.
    #[default]
    Window,
    /// Headless engine with QEMU VNC on `display=gfx`, presented as host
    /// surfaces.
    Stream,
}

impl DisplayProfile {
    /// The stored and wire spelling (`"window"` or `"stream"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Stream => "stream",
        }
    }
}

/// Presentation view inside the [`DisplayProfile::Stream`] profile.
///
/// Serde form: `"app_windows"` or `"mac_mode"`. Switching views changes no
/// QEMU arguments and needs no VM restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamView {
    /// One host surface per guest application window.
    #[default]
    AppWindows,
    /// The full guest desktop as a single surface.
    MacMode,
}

impl StreamView {
    /// The stored spelling (`"app_windows"` or `"mac_mode"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppWindows => "app_windows",
            Self::MacMode => "mac_mode",
        }
    }

    /// Parses the stored spelling (`app_windows` or `mac_mode`).
    #[must_use]
    pub fn from_name(value: &str) -> Option<Self> {
        match value.trim() {
            "app_windows" => Some(Self::AppWindows),
            "mac_mode" => Some(Self::MacMode),
            _ => None,
        }
    }
}

/// Preferred display profile and Stream view for the next VM start.
///
/// Absent from older `vm.toml` files, which read as [`Self::Window`], and not
/// serialized at that default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultViewMode {
    /// The classic engine-window profile.
    #[default]
    Window,
    /// Stream profile with App windows.
    AppWindows,
    /// Stream profile with the full Mac desktop.
    MacMode,
}

impl DefaultViewMode {
    /// The display profile this preference starts in.
    #[must_use]
    pub const fn display_profile(self) -> DisplayProfile {
        match self {
            Self::Window => DisplayProfile::Window,
            Self::AppWindows | Self::MacMode => DisplayProfile::Stream,
        }
    }

    /// The Stream view this preference starts in, or `None` for [`Self::Window`].
    #[must_use]
    pub const fn stream_view(self) -> Option<StreamView> {
        match self {
            Self::Window => None,
            Self::AppWindows => Some(StreamView::AppWindows),
            Self::MacMode => Some(StreamView::MacMode),
        }
    }

    /// The stored spelling (`"window"`, `"app_windows"` or `"mac_mode"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::AppWindows => "app_windows",
            Self::MacMode => "mac_mode",
        }
    }

    /// Whether this is the historical Window default (the serde skip test).
    #[must_use]
    pub const fn is_window(&self) -> bool {
        matches!(*self, Self::Window)
    }
}

/// Default idle delay before Stream pauses the guest, in seconds.
pub const DEFAULT_POWER_IDLE_PAUSE_DELAY_SECS: u32 = 300;
/// Accepted range for [`PowerConfig::idle_pause_delay_secs`], in seconds.
pub const POWER_IDLE_PAUSE_DELAY_RANGE: std::ops::RangeInclusive<u32> = 60..=86_400;
/// Accepted range for [`PowerConfig::hibernate_after_secs`], in seconds.
pub const POWER_HIBERNATE_AFTER_RANGE: std::ops::RangeInclusive<u32> = 60..=86_400;

const fn default_true() -> bool {
    true
}

const fn default_idle_pause_delay() -> u32 {
    DEFAULT_POWER_IDLE_PAUSE_DELAY_SECS
}

/// Stored Stream power policy (`[power]` in `vm.toml`).
///
/// Absent means the defaults (`idle_pause` on, a 300 s delay, hibernate off,
/// `wake_on_input` on). Validation keeps delays inside the contract ranges;
/// `wake_on_input = false` is accepted by the contract though v0 always wakes
/// on input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct PowerConfig {
    /// Whether an idle Stream guest is paused with QMP `stop`.
    #[serde(default = "default_true")]
    pub idle_pause: bool,
    /// Idle time before that pause, in seconds.
    #[serde(default = "default_idle_pause_delay")]
    pub idle_pause_delay_secs: u32,
    /// Optional idle time before hibernation; absent means hibernate is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hibernate_after_secs: Option<u32>,
    /// Whether host input wakes a paused guest; v0 always wakes on input.
    #[serde(default = "default_true")]
    pub wake_on_input: bool,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            idle_pause: true,
            idle_pause_delay_secs: DEFAULT_POWER_IDLE_PAUSE_DELAY_SECS,
            hibernate_after_secs: None,
            wake_on_input: true,
        }
    }
}

impl PowerConfig {
    /// Whether this is exactly the default policy.
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Validate for PowerConfig {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(
            POWER_IDLE_PAUSE_DELAY_RANGE.contains(&self.idle_pause_delay_secs),
            "power.idle_pause_delay_secs",
            format!(
                "expected {}..={} seconds",
                POWER_IDLE_PAUSE_DELAY_RANGE.start(),
                POWER_IDLE_PAUSE_DELAY_RANGE.end()
            ),
        )?;
        if let Some(seconds) = self.hibernate_after_secs {
            ContractError::require(
                POWER_HIBERNATE_AFTER_RANGE.contains(&seconds),
                "power.hibernate_after_secs",
                format!(
                    "expected {}..={} seconds",
                    POWER_HIBERNATE_AFTER_RANGE.start(),
                    POWER_HIBERNATE_AFTER_RANGE.end()
                ),
            )?;
        }
        Ok(())
    }
}

/// Accepted width range for [`VmConfig::headless_max_res`], in pixels.
pub const HEADLESS_MAX_RES_WIDTH_RANGE: std::ops::RangeInclusive<u32> = 640..=5120;
/// Accepted height range for [`VmConfig::headless_max_res`], in pixels.
pub const HEADLESS_MAX_RES_HEIGHT_RANGE: std::ops::RangeInclusive<u32> = 360..=2160;

/// The power policy in effect for `config`: the stored `[power]` block when
/// one is present, otherwise the defaults (`idle_pause` on, 300 s, hibernate
/// off, `wake_on_input` on).
#[must_use]
pub fn effective_power_config(config: &VmConfig) -> PowerConfig {
    config.power.clone().unwrap_or_default()
}

/// The headless display resolution cap in effect for `config`: the stored
/// `headless_max_res` when present, otherwise 1920x1080.
#[must_use]
pub fn effective_headless_max_res(config: &VmConfig) -> Resolution {
    config.headless_max_res.unwrap_or_default()
}
