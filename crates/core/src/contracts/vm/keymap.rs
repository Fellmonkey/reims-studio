//! Keymap sub-contract: the per-modifier host-to-guest mapping and the
//! whole-chord bindings of the CLI `key` command. Split out of `vm.rs` for
//! the source-files line cap; `vm.rs` re-exports the public surface so every
//! `contracts::...` path is unchanged.

use serde::{Deserialize, Serialize};

use crate::contracts::ContractError;

/// What a host modifier becomes in the guest, for one row of
/// [`KeymapConfig`].
///
/// The guest is always macOS, where Copy is Cmd+C, not Ctrl+C — a Windows
/// or Linux host user naming `ctrl+c` almost always means the copy shortcut,
/// while automation naming it may mean a literal Ctrl (a terminal's SIGINT,
/// `ctrl+alt+delete`). The mapping is therefore per modifier, not one global
/// profile: each host modifier group can keep its meaning, borrow another
/// modifier's, or be dropped. Serialized as the QEMU-facing name (`meta`
/// means the `meta_l` qcode); friendly spellings (`cmd`, `option`, …) are
/// normalized by the chord parser before this mapping applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModTarget {
    /// The guest's Ctrl.
    Ctrl,
    /// The guest's Alt (Option on a macOS keyboard).
    Alt,
    /// The guest's Cmd (QEMU `meta_l`).
    Meta,
    /// The guest's Shift. Only meaningful for the Shift row of
    /// [`KeymapConfig`], which targets Shift by default.
    Shift,
    /// The modifier is dropped from the chord.
    None,
}

/// Which preset a [`KeymapConfig`] currently equals, for the settings UI:
/// the raw defaults, the macOS-shortcuts preset, or anything in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapPreset {
    /// Every modifier keeps its host meaning (Ctrl→Ctrl, Alt→Alt, ⌘→⌘).
    Raw,
    /// The host's Ctrl acts as the guest's Cmd; Alt stays Option.
    Mac,
    /// Some modifier row diverges from both presets.
    Custom,
}

/// One whole-chord reassignment: when the host chord named by `host`
/// (by canonical spelling, see the chord parser) is sent, `guest` is sent
/// instead — through the per-modifier mapping, never re-matched against
/// the binding list. First match in stored order wins. Bindings apply to
/// the CLI `key` command only; the guest paste chord and autoinstall
/// typing always use the modifier mapping alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct KeyBinding {
    /// The host chord that triggers this binding, as typed.
    pub host: String,
    /// The guest chord sent in its place, as typed.
    pub guest: String,
}

/// Default for the Ctrl row when a `[keymap]` table omits it.
const fn default_ctrl_target() -> ModTarget {
    ModTarget::Ctrl
}

/// Default for the Alt row when a `[keymap]` table omits it.
const fn default_alt_target() -> ModTarget {
    ModTarget::Alt
}

/// Default for the Super row when a `[keymap]` table omits it.
const fn default_super_target() -> ModTarget {
    ModTarget::Meta
}

/// Default for the Shift row when a `[keymap]` table omits it.
const fn default_shift_target() -> ModTarget {
    ModTarget::Shift
}

/// Per-modifier mapping plus whole-chord bindings for host key chords
/// sent to the guest (the CLI `key` command; bindings do not affect the
/// guest paste chord or autoinstall typing).
///
/// Preset semantics: choosing a preset in the UI sets only the four
/// modifier rows and preserves `bindings`; a preset *label* (Raw/Mac,
/// see [`KeymapConfig::preset`]) additionally requires the binding list
/// to be empty, so a keymap with bindings reads as Custom even when its
/// modifiers match a preset exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct KeymapConfig {
    /// What `ctrl`/`control` becomes in the guest.
    #[serde(default = "default_ctrl_target")]
    pub ctrl: ModTarget,
    /// What `alt`/`option`/`opt` becomes in the guest.
    #[serde(default = "default_alt_target")]
    pub alt: ModTarget,
    /// What the Windows/Super key — and the `cmd`/`command`/`meta`/`win`
    /// spellings, which name the same physical key on a host keyboard —
    /// becomes in the guest.
    #[serde(rename = "super", default = "default_super_target")]
    pub super_key: ModTarget,
    /// What `shift` becomes in the guest (Shift by default; None drops it).
    #[serde(default = "default_shift_target")]
    pub shift: ModTarget,
    /// Whole-chord reassignments, first match wins. Empty by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<KeyBinding>,
}

impl Default for KeymapConfig {
    /// The raw preset: every modifier keeps its host meaning.
    fn default() -> Self {
        Self::raw()
    }
}

impl KeymapConfig {
    /// The raw preset: Ctrl→Ctrl, Alt→Alt, Super→Cmd, Shift→Shift, no
    /// bindings.
    #[must_use]
    pub const fn raw() -> Self {
        Self {
            ctrl: ModTarget::Ctrl,
            alt: ModTarget::Alt,
            super_key: ModTarget::Meta,
            shift: ModTarget::Shift,
            bindings: Vec::new(),
        }
    }

    /// The macOS-shortcuts preset: Ctrl→Cmd, Alt→Option, Super→Cmd,
    /// Shift→Shift, no bindings, so a Windows host's `ctrl+c` copies in
    /// the guest.
    #[must_use]
    pub const fn macos() -> Self {
        Self {
            ctrl: ModTarget::Meta,
            alt: ModTarget::Alt,
            super_key: ModTarget::Meta,
            shift: ModTarget::Shift,
            bindings: Vec::new(),
        }
    }

    /// Whether this is the raw preset with no bindings (the serde skip
    /// test: a default keymap writes nothing into `vm.toml`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.bindings.is_empty()
            && matches!(
                (self.ctrl, self.alt, self.super_key, self.shift),
                (
                    ModTarget::Ctrl,
                    ModTarget::Alt,
                    ModTarget::Meta,
                    ModTarget::Shift
                )
            )
    }

    /// Whether the modifiers are exactly the macOS-shortcuts preset and
    /// no bindings are present.
    #[must_use]
    pub fn is_macos(&self) -> bool {
        self.bindings.is_empty()
            && matches!(
                (self.ctrl, self.alt, self.super_key, self.shift),
                (
                    ModTarget::Meta,
                    ModTarget::Alt,
                    ModTarget::Meta,
                    ModTarget::Shift
                )
            )
    }

    /// The preset this configuration currently equals, for the settings
    /// UI: Raw or Mac only when the modifiers match that preset *and*
    /// the binding list is empty; anything else is Custom.
    #[must_use]
    pub fn preset(&self) -> KeymapPreset {
        if self.is_default() {
            KeymapPreset::Raw
        } else if self.is_macos() {
            KeymapPreset::Mac
        } else {
            KeymapPreset::Custom
        }
    }

    /// The preset named by a CLI `--keymap` value (`raw` or `mac`).
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::UnknownVariant`] for any other spelling.
    pub fn from_preset_name(value: &str) -> Result<Self, ContractError> {
        // The flag is user-typed, so it forgives case and padding; the serde
        // spellings inside `vm.toml` stay exact.
        match value.trim().to_ascii_lowercase().as_str() {
            "raw" => Ok(Self::raw()),
            "mac" => Ok(Self::macos()),
            _ => Err(ContractError::UnknownVariant {
                field: "keymap",
                value: value.to_owned(),
            }),
        }
    }
}
