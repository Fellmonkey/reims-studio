//! VM configuration (`vm.toml`) and its sub-contracts.

use std::collections::HashSet;
use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::engine::HostOs;
use super::io::{
    ContractError, Validate, check_schema, is_hex_id, is_mac_address, is_safe_name,
    is_safe_relative_path,
};
use super::{
    DEFAULT_DISK_SIZE_GIB, DEFAULT_DISPLAYS, DEFAULT_RAM_MIB, DEFAULT_VCPUS, DISK_SIZE_GIB_RANGE,
    DISPLAYS_RANGE, HOST_PROFILE_SCHEMA_VERSION, RAM_MIB_RANGE, RESOLUTION_HEIGHT_RANGE,
    RESOLUTION_WIDTH_RANGE, SCAN_POLICY_INSTALL, SCAN_POLICY_RUNTIME, SMBIOS_SCHEMA_VERSION,
    VCPU_RANGE, VM_SCHEMA_VERSION,
};

/// Screen resolution stored in `vm.toml`.
///
/// Parses from the `WIDTHxHEIGHT` form the CLI flags and the setup form use
/// (either `x` case, surrounding whitespace trimmed) and formats back to the
/// canonical lowercase spelling:
///
/// ```
/// use reims_core::contracts::Resolution;
///
/// let resolution: Resolution = " 1920X1080 ".parse()?;
/// assert_eq!(resolution.width, 1920);
/// assert_eq!(resolution.height, 1080);
/// assert_eq!(resolution.to_string(), "1920x1080");
/// # Ok::<(), reims_core::contracts::ResolutionParseError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct Resolution {
    /// Horizontal pixels.
    pub width: u32,
    /// Vertical pixels.
    pub height: u32,
}

impl Default for Resolution {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

/// Failure to parse a [`Resolution`] from `WIDTHxHEIGHT` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ResolutionParseError {
    /// The text is not two unsigned numbers around one `x`/`X` separator.
    #[error("expected WIDTHxHEIGHT, e.g. 1920x1080")]
    Format,
    /// One side parsed as zero pixels; no display has a zero dimension.
    #[error("width and height must be non-zero")]
    Zero,
}

impl FromStr for Resolution {
    type Err = ResolutionParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || ResolutionParseError::Format;
        let (width, height) = value.trim().split_once(['x', 'X']).ok_or_else(invalid)?;
        let width: u32 = width.trim().parse().map_err(|_| invalid())?;
        let height: u32 = height.trim().parse().map_err(|_| invalid())?;
        if width == 0 || height == 0 {
            return Err(ResolutionParseError::Zero);
        }
        Ok(Self { width, height })
    }
}

impl fmt::Display for Resolution {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}x{}", self.width, self.height)
    }
}

/// Pixel density of the guest display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HiDpi {
    /// One physical pixel per logical pixel.
    #[serde(rename = "1x")]
    OneX,
    /// Two physical pixels per logical pixel.
    #[serde(rename = "2x")]
    TwoX,
}

/// Guest graphics adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsMode {
    /// `reims-graphics-pci` at PCI slot `0x3`.
    Reims,
    /// Safe Mode with `vmware-svga`, capped at 1080p.
    SvgaSafe,
    /// Driver isolation with `lavapipe`, Linux diagnostics only.
    Lavapipe,
}

/// System disk controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskBus {
    /// `NVMe` at `addr=0xa`, the default.
    Nvme,
    /// Legacy SATA for macOS 11-13.
    SataLegacy,
}

impl DiskBus {
    /// The `--disk-controller` value `reims-ctl set` understands for this
    /// controller (`ahci` is the SATA spelling upstream uses; the stored
    /// `sata_legacy` serde name is a launcher-side word for the same bus).
    #[must_use]
    pub const fn ctl_value(self) -> &'static str {
        match self {
            Self::Nvme => "nvme",
            Self::SataLegacy => "ahci",
        }
    }
}

/// Cache mode of the system disk (`cache=` on the QEMU `-drive`).
///
/// `Default` is what a `vm.toml` written before the field existed reads,
/// and what writes nothing back: the adapter spells it `writeback` (the
/// historical default QEMU drive line), and registration passes no
/// `--disk-cache` flag for it. `Unsafe` skips host-side flushing entirely
/// — fastest, and a host crash can corrupt the guest filesystem — so the
/// Settings UI confirms it behind a dialog before saving.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskCache {
    /// No stored choice: the historical `writeback` drive line.
    #[default]
    Default,
    /// Write-back caching (explicit spelling of the historical default).
    Writeback,
    /// No host cache (`cache=none`).
    None,
    /// No flushing (`cache=unsafe`): fastest, corruption-prone on host loss.
    Unsafe,
}

impl DiskCache {
    /// The stored spelling (`vm.toml` and the `--disk-cache` flag value
    /// `reims-ctl` understands share it).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Writeback => "writeback",
            Self::None => "none",
            Self::Unsafe => "unsafe",
        }
    }

    /// The `--disk-cache` value `reims-ctl create`/`set` understands.
    #[must_use]
    pub const fn ctl_value(self) -> &'static str {
        self.as_str()
    }

    /// The QEMU `-drive cache=` value: `Default` spells the historical
    /// `writeback`, so a default VM's command line is unchanged.
    #[must_use]
    pub const fn qemu_value(self) -> &'static str {
        match self {
            Self::Default | Self::Writeback => "writeback",
            Self::None => "none",
            Self::Unsafe => "unsafe",
        }
    }

    /// Whether this is the stored default (the serde skip test: a default
    /// cache writes nothing into `vm.toml`).
    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Default)
    }
}

fn is_default_disk_cache(value: &DiskCache) -> bool {
    value.is_default()
}

/// What backs the system disk: a launcher-owned qcow2 image (the default),
/// or a raw host device passed through with `format=host_device`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskKind {
    /// A `disk.qcow2` image in the VM folder (the historical default).
    #[default]
    Image,
    /// A whole host disk or an unmounted partition, passed through raw
    /// ([`VmConfig::raw_disk_path`]).
    Raw,
}

impl DiskKind {
    /// The stored spelling (`vm.toml`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Raw => "raw",
        }
    }

    /// Whether this is the default image-backed disk (the serde skip test).
    #[must_use]
    pub const fn is_default(self) -> bool {
        matches!(self, Self::Image)
    }
}

fn is_default_disk_kind(value: &DiskKind) -> bool {
    value.is_default()
}

/// Whether `value` spells a whole host device or device partition rather
/// than a disk image file: a Windows physical-drive / volume /
/// harddisk-partition device path (`\\.\PhysicalDrive0`,
/// `\\?\Volume{…}\`, `\\.\HarddiskVolume1`,
/// `\\.\Harddisk0Partition2`) or a Linux device node (`/dev/sdb`,
/// `/dev/nvme0n1p2`). Both separators count (a picked path may spell
/// either) and the match is case-insensitive. A path with control
/// characters never counts.
#[must_use]
pub fn is_raw_device_path(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return false;
    }
    let lower = text.replace('\\', "/").to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("/dev/") {
        return !rest.is_empty() && !rest.contains(char::is_whitespace);
    }
    // Windows device namespaces: `//./…` and the extended-length `//?/…`.
    let Some(rest) = lower
        .strip_prefix("//./")
        .or_else(|| lower.strip_prefix("//?/"))
    else {
        return false;
    };
    if rest.starts_with("physicaldrive") || rest.starts_with("harddiskvolume") {
        return true;
    }
    if rest.starts_with("volume{") {
        return true;
    }
    // `harddisk<N>partition<M>`: digits, then the partition word, then digits.
    if let Some(after_disk) = rest.strip_prefix("harddisk") {
        let digits: usize = after_disk.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0
            && let Some(after_partition) = after_disk[digits..].strip_prefix("partition")
        {
            return !after_partition.is_empty()
                && after_partition.bytes().all(|byte| byte.is_ascii_digit());
        }
    }
    false
}

/// A USB device passed through with `usb-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct UsbDevice {
    /// Vendor ID as four hexadecimal digits.
    pub vid: String,
    /// Product ID as four hexadecimal digits.
    pub pid: String,
}

impl UsbDevice {
    /// The canonical `vid:pid` identity of this device, lowercased so a
    /// case-only spelling difference in the hex ids never counts as a
    /// different device (the one spelling every comparison shares).
    #[must_use]
    pub fn canonical_id(&self) -> String {
        format!("{}:{}", self.vid, self.pid).to_lowercase()
    }
}

impl Validate for UsbDevice {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(is_hex_id(&self.vid, 4), "vid", "expected four hex digits")?;
        ContractError::require(is_hex_id(&self.pid, 4), "pid", "expected four hex digits")?;
        Ok(())
    }
}

/// The protocol a forwarded host port speaks, as QEMU's `hostfwd` spells it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardProtocol {
    /// TCP, the default.
    #[default]
    Tcp,
    /// UDP.
    Udp,
}

impl ForwardProtocol {
    /// The QEMU spelling of this protocol.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            ForwardProtocol::Tcp => "tcp",
            ForwardProtocol::Udp => "udp",
        }
    }
}

/// The host address a forwarded port binds: this host alone, or every interface, so the
/// guest's service is reachable from the host's network. It never names one interface:
/// an address picked where the VM was made goes stale when the host's network changes,
/// where binding every interface does not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardBind {
    /// 127.0.0.1: reachable from this host only. The default.
    #[default]
    Loopback,
    /// 0.0.0.0: every host interface, the host's network included.
    All,
}

impl ForwardBind {
    /// The host address QEMU binds for this choice.
    #[must_use]
    pub const fn addr(self) -> &'static str {
        match self {
            ForwardBind::Loopback => "127.0.0.1",
            ForwardBind::All => "0.0.0.0",
        }
    }
}

/// One host port forwarded into the guest over user networking: QEMU's `hostfwd`, as
/// `reims-ctl create --forward` spells it. Stored in `vm.toml` under `forwards`, one
/// entry per `[[forwards]]` table; an empty list leaves the command line unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct GuestForward {
    /// The protocol it speaks. TCP unless named.
    #[serde(default)]
    pub protocol: ForwardProtocol,
    /// The host address it binds. This host alone unless it binds every interface.
    #[serde(default)]
    pub bind: ForwardBind,
    /// The host port it listens on.
    pub host_port: u16,
    /// The guest address it forwards to, where one is named (an IPv4 address in text).
    /// Absent is user networking's own guest address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_addr: Option<String>,
    /// The guest port it forwards to.
    pub guest_port: u16,
}

impl GuestForward {
    /// A forward as named, with no guest address.
    #[must_use]
    pub const fn new(
        protocol: ForwardProtocol,
        bind: ForwardBind,
        host_port: u16,
        guest_port: u16,
    ) -> Self {
        Self {
            protocol,
            bind,
            host_port,
            guest_addr: None,
            guest_port,
        }
    }

    /// SSH on this host alone: host port 2222 to the guest's SSH port.
    #[must_use]
    pub const fn ssh_loopback() -> Self {
        Self::new(ForwardProtocol::Tcp, ForwardBind::Loopback, 2222, 22)
    }

    /// The guest's file sharing on every host interface: host port 1445 (445 is the
    /// host's own file sharing on Windows) to the guest's SMB port.
    #[must_use]
    pub const fn smb_lan() -> Self {
        Self::new(ForwardProtocol::Tcp, ForwardBind::All, 1445, 445)
    }

    /// The guest's Screen Sharing on every host interface: host port 5900 to its own.
    #[must_use]
    pub const fn screen_sharing_lan() -> Self {
        Self::new(ForwardProtocol::Tcp, ForwardBind::All, 5900, 5900)
    }

    /// This forward as QEMU's `hostfwd` takes it: `tcp:0.0.0.0:1445-:445`, with the
    /// guest address where one is named.
    #[must_use]
    pub fn hostfwd(&self) -> String {
        let guest = match &self.guest_addr {
            Some(addr) => format!("{addr}:{}", self.guest_port),
            None => format!(":{}", self.guest_port),
        };
        format!(
            "{}:{}:{}-{}",
            self.protocol.as_str(),
            self.bind.addr(),
            self.host_port,
            guest
        )
    }
}

impl Validate for GuestForward {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require_port("forwards.host_port", self.host_port)?;
        ContractError::require_port("forwards.guest_port", self.guest_port)?;
        if let Some(addr) = &self.guest_addr {
            ContractError::require(
                addr.parse::<Ipv4Addr>().is_ok(),
                "forwards.guest_addr",
                "expected an IPv4 address",
            )?;
        }
        Ok(())
    }
}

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

/// Default clipboard text payload cap in bytes (1 MiB): the cap the guest
/// bridge enforced before limits became part of the stored policy.
pub const DEFAULT_CLIPBOARD_TEXT_BYTES: usize = 1024 * 1024;
/// Default clipboard image (PNG) payload cap in bytes (16 MiB).
pub const DEFAULT_CLIPBOARD_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Default clipboard files payload cap in bytes (128 MiB, total decoded).
pub const DEFAULT_CLIPBOARD_FILES_BYTES: usize = 128 * 1024 * 1024;

/// Accepted range for `clipboard.limits.max_text_bytes` (1 KiB to 16 MiB;
/// the default sits well inside, at 1 MiB).
pub const CLIPBOARD_TEXT_BYTES_RANGE: std::ops::RangeInclusive<u64> = 1024..=16 * 1024 * 1024;
/// Accepted range for `clipboard.limits.max_image_bytes` (1 MiB to 64 MiB;
/// the default is 16 MiB).
pub const CLIPBOARD_IMAGE_BYTES_RANGE: std::ops::RangeInclusive<u64> =
    1024 * 1024..=64 * 1024 * 1024;
/// Accepted range for `clipboard.limits.max_files_bytes` (1 MiB to 512 MiB,
/// matching the upstream bridge's validation range; the default is 128 MiB).
pub const CLIPBOARD_FILES_BYTES_RANGE: std::ops::RangeInclusive<u64> =
    1024 * 1024..=512 * 1024 * 1024;

/// One kind of clipboard payload, for the policy table below. The names
/// mirror the bridge wire kinds (`text` / `files` / `image`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipKind {
    /// Plain text.
    Text,
    /// One or more files copied as files.
    Files,
    /// A PNG image.
    Image,
}

impl ClipKind {
    /// The short wire spelling of this kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Files => "files",
            Self::Image => "image",
        }
    }
}

/// Which clipboard directions a [`ClipboardPolicy`] permits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardDirection {
    /// Both host-to-guest and guest-to-host sync.
    #[default]
    Bidirectional,
    /// The host clipboard reaches the guest; the guest clipboard never uploads.
    HostToGuest,
    /// The guest clipboard reaches the host; the host clipboard never uploads.
    GuestToHost,
}

impl ClipboardDirection {
    /// The stored spelling of this direction (`vm.toml` and the bridge's
    /// `X-Clip-Policy` header share it).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bidirectional => "bidirectional",
            Self::HostToGuest => "host_to_guest",
            Self::GuestToHost => "guest_to_host",
        }
    }
}

/// Byte caps for one typed clipboard payload, in decoded bytes. The
/// defaults are the caps the guest bridge enforced before limits were
/// stored in `vm.toml`; a field at its default is not serialized inside a
/// stored `[clipboard.limits]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct ClipboardLimits {
    /// Maximum plain-text payload in bytes.
    #[serde(
        default = "default_max_text_bytes",
        skip_serializing_if = "is_default_max_text_bytes"
    )]
    pub max_text_bytes: u64,
    /// Maximum PNG image payload in bytes.
    #[serde(
        default = "default_max_image_bytes",
        skip_serializing_if = "is_default_max_image_bytes"
    )]
    pub max_image_bytes: u64,
    /// Maximum total decoded files payload in bytes.
    #[serde(
        default = "default_max_files_bytes",
        skip_serializing_if = "is_default_max_files_bytes"
    )]
    pub max_files_bytes: u64,
}

const fn default_max_text_bytes() -> u64 {
    DEFAULT_CLIPBOARD_TEXT_BYTES as u64
}

const fn default_max_image_bytes() -> u64 {
    DEFAULT_CLIPBOARD_IMAGE_BYTES as u64
}

const fn default_max_files_bytes() -> u64 {
    DEFAULT_CLIPBOARD_FILES_BYTES as u64
}

fn is_default_max_text_bytes(value: &u64) -> bool {
    *value == default_max_text_bytes()
}

fn is_default_max_image_bytes(value: &u64) -> bool {
    *value == default_max_image_bytes()
}

fn is_default_max_files_bytes(value: &u64) -> bool {
    *value == default_max_files_bytes()
}

impl Default for ClipboardLimits {
    fn default() -> Self {
        Self {
            max_text_bytes: default_max_text_bytes(),
            max_image_bytes: default_max_image_bytes(),
            max_files_bytes: default_max_files_bytes(),
        }
    }
}

impl ClipboardLimits {
    /// Whether every limit is at its default (the serde skip test: a
    /// default limits table writes nothing into `vm.toml`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Validate for ClipboardLimits {
    fn validate(&self) -> Result<(), ContractError> {
        for (field, value, range) in [
            (
                "clipboard.limits.max_text_bytes",
                self.max_text_bytes,
                &CLIPBOARD_TEXT_BYTES_RANGE,
            ),
            (
                "clipboard.limits.max_image_bytes",
                self.max_image_bytes,
                &CLIPBOARD_IMAGE_BYTES_RANGE,
            ),
            (
                "clipboard.limits.max_files_bytes",
                self.max_files_bytes,
                &CLIPBOARD_FILES_BYTES_RANGE,
            ),
        ] {
            ContractError::require(
                range.contains(&value),
                field,
                format!("expected {}..={} bytes", range.start(), range.end()),
            )?;
        }
        Ok(())
    }
}

/// Stored clipboard sync policy for one VM (`[clipboard]` in `vm.toml`):
/// whether sync runs at all, in which direction, and which payload kinds
/// travel. Text is the historical default; files and images are opt-in.
///
/// This is the policy a config *derives* when no `[clipboard]` table is
/// stored (see [`effective_clipboard_policy`]): enabled, bidirectional,
/// text only — exactly the behaviour before this table existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct ClipboardPolicy {
    /// Master switch: when false no clipboard payload moves either way.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Which directions may move payloads.
    #[serde(default)]
    pub direction: ClipboardDirection,
    /// Whether plain text syncs.
    #[serde(default = "default_true")]
    pub sync_text: bool,
    /// Whether copied files sync as files.
    #[serde(default)]
    pub sync_files: bool,
    /// Whether copied PNG images sync.
    #[serde(default)]
    pub sync_images: bool,
    /// Per-kind byte caps. At the defaults the table writes nothing.
    #[serde(default, skip_serializing_if = "ClipboardLimits::is_default")]
    pub limits: ClipboardLimits,
}

impl Default for ClipboardPolicy {
    fn default() -> Self {
        Self::text_only()
    }
}

impl ClipboardPolicy {
    /// The pre-policy behaviour: enabled, bidirectional, text only.
    #[must_use]
    pub const fn text_only() -> Self {
        Self {
            enabled: true,
            direction: ClipboardDirection::Bidirectional,
            sync_text: true,
            sync_files: false,
            sync_images: false,
            limits: ClipboardLimits {
                max_text_bytes: DEFAULT_CLIPBOARD_TEXT_BYTES as u64,
                max_image_bytes: DEFAULT_CLIPBOARD_IMAGE_BYTES as u64,
                max_files_bytes: DEFAULT_CLIPBOARD_FILES_BYTES as u64,
            },
        }
    }

    /// The policy a stored legacy `clipboard_files` flag derives: text
    /// always, and files plus images when the flag is on.
    #[must_use]
    pub const fn from_legacy_files_enabled(files_enabled: bool) -> Self {
        Self {
            sync_files: files_enabled,
            sync_images: files_enabled,
            ..Self::text_only()
        }
    }

    /// Whether this kind is switched on at all, direction aside.
    #[must_use]
    pub const fn syncs(self, kind: ClipKind) -> bool {
        match kind {
            ClipKind::Text => self.sync_text,
            ClipKind::Files => self.sync_files,
            ClipKind::Image => self.sync_images,
        }
    }

    /// Whether a payload of `kind` may travel from the host to the guest:
    /// the master switch, the direction, and the kind's toggle.
    #[must_use]
    pub const fn allows_host_to_guest(self, kind: ClipKind) -> bool {
        self.enabled
            && !matches!(self.direction, ClipboardDirection::GuestToHost)
            && self.syncs(kind)
    }

    /// Whether a payload of `kind` may travel from the guest to the host.
    #[must_use]
    pub const fn allows_guest_to_host(self, kind: ClipKind) -> bool {
        self.enabled
            && !matches!(self.direction, ClipboardDirection::HostToGuest)
            && self.syncs(kind)
    }

    /// Whether any payload kind may travel host-to-guest.
    #[must_use]
    pub const fn allows_any_host_to_guest(self) -> bool {
        self.allows_host_to_guest(ClipKind::Text)
            || self.allows_host_to_guest(ClipKind::Files)
            || self.allows_host_to_guest(ClipKind::Image)
    }

    /// Whether any payload kind may travel guest-to-host.
    #[must_use]
    pub const fn allows_any_guest_to_host(self) -> bool {
        self.allows_guest_to_host(ClipKind::Text)
            || self.allows_guest_to_host(ClipKind::Files)
            || self.allows_guest_to_host(ClipKind::Image)
    }

    /// The `X-Clip-Policy` header value the guest bridge stamps on its
    /// clipboard meta responses, so the guest agent can cache the policy
    /// and gate its own uploads: `enabled=1;dir=bidirectional;text=1;files=0;images=1`.
    #[must_use]
    pub fn header_value(&self) -> String {
        fn bit(on: bool) -> u32 {
            u32::from(on)
        }
        format!(
            "enabled={};dir={};text={};files={};images={}",
            bit(self.enabled),
            self.direction.as_str(),
            bit(self.sync_text),
            bit(self.sync_files),
            bit(self.sync_images),
        )
    }
}

impl Validate for ClipboardPolicy {
    fn validate(&self) -> Result<(), ContractError> {
        self.limits.validate()
    }
}

/// Default DNS-over-HTTPS endpoint for [`DnsMode::Doh`]: Cloudflare's
/// RFC 8484 endpoint, used when `[dns]` names the mode but no endpoint.
pub const DEFAULT_DOH_ENDPOINT: &str = "https://cloudflare-dns.com/dns-query";

fn default_doh_endpoint() -> String {
    String::from(DEFAULT_DOH_ENDPOINT)
}

fn is_default_doh_endpoint(value: &String) -> bool {
    value == DEFAULT_DOH_ENDPOINT
}

/// How the guest's DNS questions are answered on the host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsMode {
    /// No host DNS for the guest: the bridge refuses `/dns-query`.
    #[default]
    Off,
    /// Plain DNS to the host's own configured servers (detected at
    /// runtime; see the launcher's host facts).
    System,
    /// DNS-over-HTTPS to [`DnsConfig::endpoint`] (RFC 8484 wire format).
    Doh,
}

impl DnsMode {
    /// The stored spelling (`vm.toml`): `off`, `system` or `doh`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::System => "system",
            Self::Doh => "doh",
        }
    }
}

/// Stored host-DNS policy for one VM (`[dns]` in `vm.toml`): whether the
/// guest may ask the host to resolve names at all, and — for
/// [`DnsMode::Doh`] — which HTTPS endpoint answers.
///
/// Absent — including every `vm.toml` written before this field existed —
/// means [`DnsMode::Off`] (see [`effective_dns_config`]), and the file
/// serializes exactly as before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct DnsConfig {
    /// Which host resolver answers the guest.
    #[serde(default)]
    pub mode: DnsMode,
    /// DoH endpoint URL. Only meaningful (and only validated) under
    /// [`DnsMode::Doh`]; at the default it writes nothing into the
    /// `[dns]` table.
    #[serde(
        default = "default_doh_endpoint",
        skip_serializing_if = "is_default_doh_endpoint"
    )]
    pub endpoint: String,
}

impl Default for DnsConfig {
    fn default() -> Self {
        Self::off()
    }
}

impl DnsConfig {
    /// DNS for the guest switched off: the whole feature at rest.
    #[must_use]
    pub fn off() -> Self {
        Self {
            mode: DnsMode::Off,
            endpoint: default_doh_endpoint(),
        }
    }

    /// Whether this config is exactly the off default (the serde skip
    /// test: a default `[dns]` table writes nothing into `vm.toml`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::off()
    }
}

impl Validate for DnsConfig {
    fn validate(&self) -> Result<(), ContractError> {
        // The endpoint is inert unless the mode spends it: a stored
        // `system`/`off` config may carry any leftover text there and
        // only DoH turns it into a request target.
        if !matches!(self.mode, DnsMode::Doh) {
            return Ok(());
        }
        // The bridge posts to the stored string, not to a trimmed copy:
        // surrounding whitespace would pass the checks below on a trim
        // while the untrimmed value travels to the request. Refuse it.
        ContractError::require(
            self.endpoint == self.endpoint.trim(),
            "dns.endpoint",
            "must not have surrounding whitespace",
        )?;
        let endpoint = self.endpoint.as_str();
        let rest = endpoint
            .strip_prefix("https://")
            .ok_or_else(|| ContractError::Invalid {
                field: "dns.endpoint",
                reason: String::from("expected an https:// endpoint"),
            })?;
        ContractError::require(
            !endpoint
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control()),
            "dns.endpoint",
            "must not contain whitespace or control characters",
        )?;
        ContractError::require(
            !rest.contains('#'),
            "dns.endpoint",
            "must not contain a fragment",
        )?;
        let authority = rest.split(['/', '?']).next().unwrap_or_default();
        ContractError::require(
            !authority.contains('@'),
            "dns.endpoint",
            "must not contain userinfo",
        )?;
        let host = if let Some(stripped) = authority.strip_prefix('[') {
            stripped.split(']').next().unwrap_or_default()
        } else {
            authority.split(':').next().unwrap_or_default()
        };
        ContractError::require(!host.is_empty(), "dns.endpoint", "host must not be empty")?;
        Ok(())
    }
}

/// Whether an optional stored DNS config is absent or exactly the off
/// default, so `vm.toml` writes no `[dns]` table for it and a default VM
/// stays byte-for-byte what it was before the field existed.
fn is_default_dns_option(value: &Option<DnsConfig>) -> bool {
    value.as_ref().is_none_or(DnsConfig::is_default)
}

/// Whether an optional stored policy is absent or exactly the derived
/// text-only default, so `vm.toml` writes no `[clipboard]` table for it
/// and a default VM stays byte-for-byte what it was before the field
/// existed.
fn is_default_clipboard_option(value: &Option<ClipboardPolicy>) -> bool {
    value
        .as_ref()
        .is_none_or(|policy| *policy == ClipboardPolicy::text_only())
}

/// How the guest reaches the host network: QEMU user networking (NAT, the
/// historical default), a user-space Ethernet bridge to a physical uplink
/// (`reims-packetbridge`, wired adapters only in the MVP), or no main
/// network at all (the management link to the launcher bridge still runs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    /// QEMU user networking (SLIRP): the guest sits behind NAT at
    /// `10.0.2.15`, host ports reach it through `forwards`. The default —
    /// a `vm.toml` written before the field existed reads as NAT.
    #[default]
    Nat,
    /// The guest NIC is bridged to a physical uplink by the launcher's
    /// packetbridge over a QEMU `stream` netdev chardev.
    Bridge,
    /// No main guest NIC: only the management link to the launcher bridge
    /// is present (the guest has no route off the host).
    Off,
}

impl NetworkMode {
    /// The stored spelling (`vm.toml`): `nat`, `bridge` or `off`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nat => "nat",
            Self::Bridge => "bridge",
            Self::Off => "off",
        }
    }
}

/// Stored guest-networking policy for one VM (`[network]` in `vm.toml`):
/// which mode the main NIC runs in, and — for [`NetworkMode::Bridge`] —
/// which physical uplink it bridges to. `mgmt_mac` is the management
/// NIC's address, generated once at the first bridge/off start and then
/// kept stable (like the guest's main MAC).
///
/// Absent — including every `vm.toml` written before this field existed —
/// means NAT (see [`effective_network_config`]), and a stored config
/// equal to that default writes no `[network]` table, so a default VM's
/// file stays byte-for-byte what it was before the field existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct NetworkConfig {
    /// Which networking the main guest NIC runs.
    #[serde(default)]
    pub mode: NetworkMode,
    /// Physical uplink adapter GUID (`{...}` form, as `list_adapters`
    /// spells it). Required under [`NetworkMode::Bridge`]; ignored under
    /// the other modes (it may stay as the last picked uplink).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uplink_guid: Option<String>,
    /// User-visible name of the picked uplink, kept so the UI can show
    /// the choice even when the adapter list no longer matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uplink_name: Option<String>,
    /// Management NIC MAC (six colon-separated hex pairs), generated at
    /// the first bridge/off start. Absent until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mgmt_mac: Option<String>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self::nat()
    }
}

impl NetworkConfig {
    /// NAT user networking, no uplink picked: the whole feature at rest.
    #[must_use]
    pub const fn nat() -> Self {
        Self {
            mode: NetworkMode::Nat,
            uplink_guid: None,
            uplink_name: None,
            mgmt_mac: None,
        }
    }

    /// Whether this config is exactly the NAT default (the serde skip
    /// test: a default `[network]` table writes nothing into `vm.toml`).
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::nat()
    }

    /// Whether bridge mode still needs an uplink picked: the mode is
    /// [`NetworkMode::Bridge`] and `uplink_guid` is absent or blank —
    /// the one judgement the form, the settings setter and the start
    /// path all refuse on (with their own sentences).
    #[must_use]
    pub fn needs_uplink(&self) -> bool {
        matches!(self.mode, NetworkMode::Bridge)
            && self
                .uplink_guid
                .as_deref()
                .is_none_or(|guid| guid.trim().is_empty())
    }
}

impl Validate for NetworkConfig {
    fn validate(&self) -> Result<(), ContractError> {
        // A bridge without an uplink could never open: refuse it here,
        // at load/save time, instead of at the first bridge start.
        if matches!(self.mode, NetworkMode::Bridge) {
            ContractError::require(
                self.uplink_guid
                    .as_deref()
                    .is_some_and(|guid| !guid.trim().is_empty()),
                "network.uplink_guid",
                "bridge mode needs an uplink adapter GUID",
            )?;
        }
        for (field, value) in [
            ("network.uplink_guid", self.uplink_guid.as_deref()),
            ("network.uplink_name", self.uplink_name.as_deref()),
        ] {
            if let Some(text) = value {
                ContractError::require(
                    !text.trim().is_empty()
                        && text.len() <= 255
                        && !text.chars().any(|ch| ch.is_whitespace() || ch.is_control()),
                    field,
                    "must be a single-line name or omitted",
                )?;
            }
        }
        if let Some(mac) = &self.mgmt_mac {
            ContractError::require(
                is_mac_address(mac),
                "network.mgmt_mac",
                "expected six hex byte pairs",
            )?;
        }
        Ok(())
    }
}

/// Whether an optional stored network config is absent or exactly the
/// NAT default, so `vm.toml` writes no `[network]` table for it and a
/// default VM stays byte-for-byte what it was before the field existed.
fn is_default_network_option(value: &Option<NetworkConfig>) -> bool {
    value.as_ref().is_none_or(NetworkConfig::is_default)
}

impl GraphicsMode {
    /// The `--graphics` value `reims-ctl create` understands for this mode.
    ///
    /// `Lavapipe` has no such value: it is a launcher-side diagnostic render
    /// (driver isolation for the `--check` path), so registration leaves the
    /// tool's default graphics in place and returns `None`.
    #[must_use]
    pub fn ctl_value(self) -> Option<&'static str> {
        match self {
            Self::Reims => Some("reims-vgpu"),
            Self::SvgaSafe => Some("vmware-svga"),
            Self::Lavapipe => None,
        }
    }

    /// Whether the window aspect-ratio lock applies to this mode. The lock is
    /// a property of the accelerated display device; the safe-mode device
    /// stretches freely, so asking for a lock there would be a silent no-op.
    #[must_use]
    pub fn supports_aspect_lock(self) -> bool {
        matches!(self, Self::Reims)
    }
}

/// One named shared folder exposed to the guest over WebDAV in addition to
/// the default `share` folder.
///
/// `path` is relative to the portable root (the folder may move between
/// machines), must stay inside it, and is validated as a safe relative path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SharedFolder {
    /// Stable identifier used in the guest mount URL (`/davf/<id>/…`).
    pub id: String,
    /// Host directory relative to the portable root, e.g. `shared/docs`.
    pub path: String,
    /// Whether the guest may write into the folder; read-only folders reject
    /// PUT/DELETE/MKCOL at the bridge.
    #[serde(default = "default_true")]
    pub writable: bool,
}

fn default_true() -> bool {
    true
}

/// Default display count when `vm.toml` predates the field (one display).
const fn default_displays() -> u32 {
    DEFAULT_DISPLAYS
}

/// Whether a display count is the default one, so `vm.toml` omits it.
const fn is_one_display(displays: &u32) -> bool {
    *displays == DEFAULT_DISPLAYS
}

/// Default system disk size when `vm.toml` predates the field (128 GiB).
const fn default_disk_size_gib() -> u64 {
    DEFAULT_DISK_SIZE_GIB
}

/// Whether a disk size is the default one, so `vm.toml` omits it.
const fn is_default_disk_size_gib(disk_size_gib: &u64) -> bool {
    *disk_size_gib == DEFAULT_DISK_SIZE_GIB
}

impl Validate for SharedFolder {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(
            is_safe_name(&self.id) && self.id != "share",
            "shared_folders.id",
            "must be a safe name other than the reserved default share",
        )?;
        ContractError::require(
            is_safe_relative_path(&self.path),
            "shared_folders.path",
            "must be a relative path inside the portable folder",
        )?;
        Ok(())
    }
}

/// How far an unattended install may drive the guest on its own.
///
/// `RecoveryOnly` is the only mode this release runs: boot Recovery, erase
/// the disk and start `startosinstall` from the offline terminal, then hand
/// the machine back to the user at the Setup Assistant. `Full` (driving the
/// Setup Assistant too) is reserved for a later release and does not
/// validate yet, so a config naming it is refused instead of silently
/// running a shorter install than asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoInstallMode {
    /// Recovery-only install; the user finishes Setup Assistant by hand.
    #[default]
    RecoveryOnly,
    /// Reserved for a later release; rejected by validation for now.
    Full,
}

/// Default guest language when `[autoinstall]` omits it: the Recovery
/// language chooser's own default selection.
pub const DEFAULT_GUEST_LANG: &str = "en-US";

fn default_guest_lang() -> String {
    String::from(DEFAULT_GUEST_LANG)
}

fn is_default_guest_lang(value: &String) -> bool {
    value == DEFAULT_GUEST_LANG
}

/// Stored unattended-install intent for one VM (`[autoinstall]` in
/// `vm.toml`): which mode to run, the guest language to pick in Recovery,
/// and whether the user accepted Apple's license terms for the install.
/// A password is never stored here — the flow stops before the account
/// step and the user creates credentials by hand.
///
/// Absent — including every `vm.toml` written before this field existed —
/// means unattended install is off, and the file serializes exactly as
/// before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct AutoInstallConfig {
    /// How far the install drives the guest (see [`AutoInstallMode`]).
    #[serde(default)]
    pub mode: AutoInstallMode,
    /// Guest language chosen in Recovery (`en-US` unless named). At the
    /// default it writes nothing into the `[autoinstall]` table.
    #[serde(
        default = "default_guest_lang",
        skip_serializing_if = "is_default_guest_lang"
    )]
    pub guest_lang: String,
    /// Whether the user accepted Apple's software license terms for the
    /// unattended install. Off by default and never serialized at the
    /// default, like every other opt-in bool in this file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sla_accepted: bool,
}

impl AutoInstallConfig {
    /// The recovery-only install in the default guest language, with the
    /// license terms accepted — the one configuration this release runs.
    #[must_use]
    pub fn recovery_only() -> Self {
        Self {
            mode: AutoInstallMode::RecoveryOnly,
            guest_lang: default_guest_lang(),
            sla_accepted: true,
        }
    }
}

impl Default for AutoInstallConfig {
    fn default() -> Self {
        Self::recovery_only()
    }
}

/// Guest appearance preference applied by offline provisioning
/// (`appearance` in the `[provision]` table).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvisionAppearance {
    /// Follow the system (the default; avoids a wrong-mode flash).
    #[default]
    Auto,
    /// Light appearance.
    Light,
    /// Dark appearance.
    Dark,
}

impl ProvisionAppearance {
    /// The stored spelling (`vm.toml`): `auto`, `light` or `dark`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The appearance named by a CLI `--appearance` value (`auto`,
    /// `light` or `dark`, case-insensitive).
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::UnknownVariant`] for any other spelling.
    pub fn from_name(value: &str) -> Result<Self, ContractError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            _ => Err(ContractError::UnknownVariant {
                field: "provision.appearance",
                value: value.to_owned(),
            }),
        }
    }
}

/// Lifecycle state of the stored offline-provisioning intent.
///
/// `Staged` means a REIMSPROV image was generated and awaits its first
/// boot; `Applied` means the provision-ready marker was observed;
/// `Wiped` means the image was securely wiped (or cleared by hand).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvisionState {
    /// A freshly staged image awaits its first boot.
    #[default]
    Staged,
    /// The provision script completed one boot.
    Applied,
    /// The provision image was securely wiped.
    Wiped,
}

impl ProvisionState {
    /// The stored spelling (`vm.toml`): `staged`, `applied` or `wiped`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Applied => "applied",
            Self::Wiped => "wiped",
        }
    }
}

/// Whether `account` spells a dslocal account name
/// (`^[a-z][a-z0-9_-]{0,31}$`), matching the provisioning generator's
/// validation exactly.
fn is_provision_account_name(account: &str) -> bool {
    let mut chars = account.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    account.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Stored offline first-boot provisioning intent for one VM
/// (`[provision]` in `vm.toml`): the guest account the REIMSPROV image
/// creates, its appearance preference, and whether Apple's license
/// terms were accepted for it.
///
/// A password (and any password hash) is *never* stored here: the
/// plaintext lives only in memory while the image is generated, and
/// only its derived shadow hash lands inside the image itself.
///
/// Absent — including every `vm.toml` written before this field existed
/// — means offline provisioning is off, and the file serializes exactly
/// as before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct StoredProvision {
    /// Human-readable full name (realname) for the guest account.
    pub full_name: String,
    /// dslocal account name (`^[a-z][a-z0-9_-]{0,31}$`).
    pub account_name: String,
    /// Appearance preference the provision script applies.
    #[serde(default)]
    pub appearance: ProvisionAppearance,
    /// Whether the user accepted Apple's software license terms for
    /// the offline account creation. Validation refuses the table
    /// without it.
    pub sla_accepted: bool,
    /// Where this intent stands in the image lifecycle.
    #[serde(default)]
    pub state: ProvisionState,
}

impl Validate for StoredProvision {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(
            !self.full_name.trim().is_empty() && !self.full_name.chars().any(char::is_control),
            "provision.full_name",
            "must be a non-empty name",
        )?;
        ContractError::require(
            is_provision_account_name(&self.account_name),
            "provision.account_name",
            "expected ^[a-z][a-z0-9_-]{0,31}$",
        )?;
        ContractError::require(
            self.sla_accepted,
            "provision.sla_accepted",
            "offline provisioning needs Apple's license terms accepted first",
        )?;
        Ok(())
    }
}

impl Validate for AutoInstallConfig {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(
            matches!(self.mode, AutoInstallMode::RecoveryOnly),
            "autoinstall.mode",
            "only recovery_only is available in this release",
        )?;
        ContractError::require(
            !self.guest_lang.trim().is_empty()
                && self.guest_lang.len() <= 32
                && !self.guest_lang.chars().any(char::is_control),
            "autoinstall.guest_lang",
            "must be a language tag or omitted",
        )?;
        ContractError::require(
            self.sla_accepted,
            "autoinstall.sla_accepted",
            "unattended install needs Apple's license terms accepted first",
        )?;
        Ok(())
    }
}

/// Virtual machine configuration stored in `vm.toml`.
///
/// Unknown keys are refused at every level: this struct and each sub-contract
/// carry `deny_unknown_fields`, so a typo (`ram_mb`, `[resolution] widht`)
/// fails to load with a parse error instead of silently falling back to a
/// default, and optional fields are absent by design (defaults fill them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct VmConfig {
    /// Schema version of this file.
    pub schema_version: u32,
    /// VM folder name.
    pub name: String,
    /// Guest RAM in MiB.
    pub ram_mib: u64,
    /// System disk size in GiB, chosen at creation. Absent from files
    /// written before the field existed, which read as the default, and
    /// not serialized at the default.
    #[serde(
        default = "default_disk_size_gib",
        skip_serializing_if = "is_default_disk_size_gib"
    )]
    pub disk_size_gib: u64,
    /// Guest vCPU count; QEMU always receives `threads=1`.
    pub vcpus: u32,
    /// System disk controller.
    pub disk_bus: DiskBus,
    /// Prefer extended L2 entries on the next disk creation or compaction
    /// rewrite. Off by default (and not serialized at the default), like
    /// every other opt-in bool here; a stored image's own setting is
    /// preserved across rewrites unless this preference asks for it on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disk_extended_l2: bool,
    /// Cache mode of the system disk ([`DiskCache`]). Absent from files
    /// written before the field existed — which read as the default — and
    /// not serialized at the default, so a default VM's file is unchanged.
    #[serde(default, skip_serializing_if = "is_default_disk_cache")]
    pub disk_cache: DiskCache,
    /// What backs the system disk ([`DiskKind`]). Absent reads as the
    /// launcher-owned qcow2 image and is not serialized at that default.
    #[serde(default, skip_serializing_if = "is_default_disk_kind")]
    pub disk_kind: DiskKind,
    /// Host device path of a raw-passthrough system disk
    /// ([`is_raw_device_path`]). Present exactly when `disk_kind` is
    /// [`DiskKind::Raw`] (validated); absent writes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_disk_path: Option<String>,
    /// Whether the installer image is attached at `ide.1`.
    pub installer_attached: bool,
    /// Graphics adapter mode.
    pub graphics: GraphicsMode,
    /// Whether `virtio-sound-pci` is present.
    pub audio: bool,
    /// Whether verbose boot (`-v`) is enabled.
    pub verbose: bool,
    /// Guest screen resolution.
    pub resolution: Resolution,
    /// Guest pixel density.
    pub hidpi: HiDpi,
    /// How many displays the guest has, 1 to 4, each in a window of its
    /// own. The single stored [`Resolution`](Self::resolution) is
    /// replicated to every display (per-display distinct resolutions are
    /// not supported); `auto_resolution` continues to apply to that one
    /// replicated resolution. Absent from files written before the field
    /// existed, which read as one display, and not serialized at one.
    #[serde(default = "default_displays", skip_serializing_if = "is_one_display")]
    pub displays: u32,
    /// Guest MAC address.
    pub mac: String,
    /// USB devices for hotplug-capable passthrough.
    pub usb_devices: Vec<UsbDevice>,
    /// Host ports forwarded into the guest over user networking ([`GuestForward`]).
    /// Empty leaves the command line unchanged, as a `vm.toml` written before forwards
    /// existed reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<GuestForward>,
    /// Legacy switch from when the guest agent was an opt-in extra and the
    /// guest-setup command could be typed automatically. The REIMSPROV
    /// provisioning image now installs the agent whenever its payload is
    /// available, so the launcher ignores this value; it is kept readable
    /// so `vm.toml` files that stored it still load.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_guest_setup: bool,
    /// Unattended install intent ([`AutoInstallConfig`]). Absent — including
    /// files written before the field existed — is off, and writes nothing
    /// into `vm.toml`. Carries no secret: the flow stops before the account
    /// step, so there is never a password to store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autoinstall: Option<AutoInstallConfig>,
    /// Stored offline first-boot provisioning intent ([`StoredProvision`]).
    /// Absent — including files written before the field existed — is off,
    /// and writes nothing into `vm.toml`, so an existing file stays
    /// byte-for-byte unchanged. Carries no secret: no password or hash is
    /// ever stored here (see [`StoredProvision`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provision: Option<StoredProvision>,
    /// How host key chords map onto guest keycodes for the CLI `key` command
    /// ([`KeymapConfig`]). The default — and what a `vm.toml` written before
    /// this field existed reads — is the raw mapping; the macOS preset maps
    /// the host's Ctrl onto the guest's Cmd.
    #[serde(default, skip_serializing_if = "KeymapConfig::is_default")]
    pub keymap: KeymapConfig,
    /// Keep the guest window at the guest resolution's aspect ratio while it
    /// is resized. Only meaningful with the accelerated graphics mode
    /// ([`GraphicsMode::supports_aspect_lock`]): a start registers the
    /// resolution as a shape ([`resolution_setting`]) the engine window
    /// keeps natively, falling back to the plain size — with the legacy
    /// engine switch on pre-shape builds, and a launcher-side snap where
    /// no shape was emitted — where the shape does not fit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_aspect_ratio: bool,
    /// Resolve the guest resolution from the target display at every start
    /// instead of freezing the configured [`Resolution`] into the VM. The
    /// stored resolution stays as the fallback for headless starts and for
    /// hosts where no display can be enumerated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_resolution: bool,
    /// Name of the display `auto_resolution` should target (`None` follows
    /// the primary display). Ignored unless `auto_resolution` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_display: Option<String>,
    /// Start with the guest window borderless (no title bar or frame),
    /// restoring the normal window when the setting is turned off or the VM
    /// stops. The launcher applies this to the engine window at runtime; it
    /// never removes the ability to close or move the window by keyboard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub borderless: bool,
    /// Forward files dropped onto the engine window into the guest:
    /// the engine reports the drop (paths + normalized point) to the
    /// launcher bridge, which stages copies and pastes them into the
    /// guest frontmost app. Only engines advertising the `host-drop`
    /// capability receive the report env at start. Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drop_to_guest: bool,
    /// Bridge Windows IME (`VK_PACKET`) text into the guest over the
    /// bridge's `/input/type` queue instead of letting it fall into the
    /// QEMU window, so CJK/emoji/voice input composed on the host lands
    /// in the guest. Windows-host only; the launcher installs a
    /// low-level keyboard hook while it runs. Off by default on purpose:
    /// a global LL hook reads as an antivirus heuristic, so it is never
    /// enabled unasked (the Reims-Go default-on behavior is NOT copied).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ime_bridge: bool,
    /// Sync clipboard files and images in both directions, not only text.
    /// Off by default: file payloads are heavier than text and the guest
    /// must visibly receive them, so they are never enabled unasked.
    ///
    /// Deprecated: superseded by the stored [`ClipboardPolicy`] in
    /// `clipboard`. Kept readable so a `vm.toml` written before the policy
    /// table existed still loads; [`effective_clipboard_policy`] derives
    /// the policy from it when no stored policy is present. Setting a
    /// policy through [`VmConfig::set_clipboard_policy`] clears this flag,
    /// so the first policy write migrates the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipboard_files: bool,
    /// Stored clipboard policy ([`ClipboardPolicy`]). Absent — including
    /// files written before the field existed — derives the policy from
    /// the deprecated `clipboard_files` flag (see
    /// [`effective_clipboard_policy`]). A stored policy equal to that
    /// derived default (text-only) is not serialized, so a default VM's
    /// file stays byte-for-byte unchanged.
    #[serde(default, skip_serializing_if = "is_default_clipboard_option")]
    pub clipboard: Option<ClipboardPolicy>,
    /// Stored host-DNS policy ([`DnsConfig`]). Absent — including files
    /// written before the field existed — is off (see
    /// [`effective_dns_config`]), and a stored config equal to that
    /// default is not serialized, so a default VM's file stays
    /// byte-for-byte unchanged.
    #[serde(default, skip_serializing_if = "is_default_dns_option")]
    pub dns: Option<DnsConfig>,
    /// Stored guest-networking policy ([`NetworkConfig`]). Absent —
    /// including files written before the field existed — is NAT (see
    /// [`effective_network_config`]), and a stored config equal to that
    /// default is not serialized, so a default VM's file stays
    /// byte-for-byte unchanged. `forwards` are valid only under NAT:
    /// bridge/off modes have no user-netdev listener to forward through.
    #[serde(default, skip_serializing_if = "is_default_network_option")]
    pub network: Option<NetworkConfig>,
    /// Additional named shared folders beyond the default `share` folder
    /// ([`SharedFolder`]). Empty — including files written before this field
    /// existed — keeps the single-folder behaviour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_folders: Vec<SharedFolder>,
    /// `OpenCore` `ScanPolicy`: `983811` during install, `983299` afterwards.
    pub scan_policy: u32,
}

impl VmConfig {
    /// Returns the default configuration of a new macOS VM.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            schema_version: VM_SCHEMA_VERSION,
            name: name.into(),
            ram_mib: u64::from(DEFAULT_RAM_MIB),
            disk_size_gib: DEFAULT_DISK_SIZE_GIB,
            vcpus: DEFAULT_VCPUS,
            disk_bus: DiskBus::Nvme,
            disk_extended_l2: false,
            disk_cache: DiskCache::Default,
            disk_kind: DiskKind::Image,
            raw_disk_path: None,
            installer_attached: true,
            graphics: GraphicsMode::Reims,
            audio: true,
            verbose: false,
            resolution: Resolution::default(),
            hidpi: HiDpi::OneX,
            displays: DEFAULT_DISPLAYS,
            mac: String::from("52:54:00:11:22:33"),
            usb_devices: Vec::new(),
            forwards: Vec::new(),
            auto_guest_setup: false,
            autoinstall: None,
            provision: None,
            keymap: KeymapConfig::default(),
            lock_aspect_ratio: false,
            auto_resolution: false,
            target_display: None,
            borderless: false,
            drop_to_guest: false,
            ime_bridge: false,
            clipboard_files: false,
            clipboard: None,
            dns: None,
            network: None,
            shared_folders: Vec::new(),
            scan_policy: SCAN_POLICY_INSTALL,
        }
    }

    /// Stores `policy` as this VM's clipboard policy and clears the
    /// deprecated `clipboard_files` flag, so the first policy write
    /// migrates the file off the legacy boolean. A policy equal to the
    /// derived text-only default is stored as "absent" instead (see the
    /// field's serde note), which serializes identically.
    pub fn set_clipboard_policy(&mut self, policy: ClipboardPolicy) {
        self.clipboard_files = false;
        self.clipboard = if policy == ClipboardPolicy::text_only() {
            None
        } else {
            Some(policy)
        };
    }

    /// Stores `config` as this VM's host-DNS policy. The off default is
    /// stored as "absent" instead (see the field's serde note), which
    /// serializes identically.
    pub fn set_dns_config(&mut self, config: DnsConfig) {
        self.dns = if config.is_default() {
            None
        } else {
            Some(config)
        };
    }

    /// Stores `config` as this VM's guest-networking policy. The NAT
    /// default is stored as "absent" instead (see the field's serde
    /// note), which serializes identically. The management MAC is *not*
    /// generated here: it is minted at the first bridge/off start (see
    /// the launcher's `enable_bridge_mac`), so merely naming a mode does
    /// not rewrite the file.
    pub fn set_network_config(&mut self, config: NetworkConfig) {
        self.network = if config.is_default() {
            None
        } else {
            Some(config)
        };
    }
}

/// The clipboard policy in effect for `config`: the stored `[clipboard]`
/// policy when one is present, otherwise the policy derived from the
/// deprecated `clipboard_files` flag — on means files and images sync,
/// off or absent means the historical text-only behaviour (enabled,
/// bidirectional, text only).
#[must_use]
pub fn effective_clipboard_policy(config: &VmConfig) -> ClipboardPolicy {
    config
        .clipboard
        .unwrap_or_else(|| ClipboardPolicy::from_legacy_files_enabled(config.clipboard_files))
}

/// The host-DNS config in effect for `config`: the stored `[dns]` config
/// when one is present, otherwise off — the behaviour before the field
/// existed.
#[must_use]
pub fn effective_dns_config(config: &VmConfig) -> DnsConfig {
    config.dns.clone().unwrap_or_default()
}

/// The guest-networking config in effect for `config`: the stored
/// `[network]` config when one is present, otherwise NAT — the behaviour
/// before the field existed.
#[must_use]
pub fn effective_network_config(config: &VmConfig) -> NetworkConfig {
    config.network.clone().unwrap_or_default()
}

impl Validate for VmConfig {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, VM_SCHEMA_VERSION, "schema_version")?;
        ContractError::require_name("name", &self.name, "unsafe folder name")?;
        ContractError::require(
            RAM_MIB_RANGE.contains(&self.ram_mib),
            "ram_mib",
            format!(
                "expected {}..={} MiB",
                RAM_MIB_RANGE.start(),
                RAM_MIB_RANGE.end()
            ),
        )?;
        ContractError::require(
            DISK_SIZE_GIB_RANGE.contains(&self.disk_size_gib),
            "disk_size_gib",
            format!(
                "expected {}..={} GiB",
                DISK_SIZE_GIB_RANGE.start(),
                DISK_SIZE_GIB_RANGE.end()
            ),
        )?;
        ContractError::require(
            VCPU_RANGE.contains(&self.vcpus),
            "vcpus",
            format!("expected {}..={}", VCPU_RANGE.start(), VCPU_RANGE.end()),
        )?;
        ContractError::require(
            is_mac_address(&self.mac),
            "mac",
            "expected six hex byte pairs",
        )?;
        ContractError::require(
            RESOLUTION_WIDTH_RANGE.contains(&self.resolution.width)
                && RESOLUTION_HEIGHT_RANGE.contains(&self.resolution.height),
            "resolution",
            "resolution out of range",
        )?;
        ContractError::require(
            !matches!(self.graphics, GraphicsMode::SvgaSafe)
                || (self.resolution.width <= 1920 && self.resolution.height <= 1080),
            "resolution",
            "Safe Mode is capped at 1920x1080",
        )?;
        ContractError::require(
            DISPLAYS_RANGE.contains(&self.displays),
            "displays",
            format!(
                "expected {}..={}",
                DISPLAYS_RANGE.start(),
                DISPLAYS_RANGE.end()
            ),
        )?;
        // VMware SVGA has one display; more displays take reims-vgpu's own
        // device (mirrors upstream reims-ctl's `Display::check_on`).
        ContractError::require(
            !matches!(self.graphics, GraphicsMode::SvgaSafe) || self.displays == 1,
            "displays",
            "Safe Mode (VMware SVGA) has one display; more displays take the \
             reims-vgpu device",
        )?;
        ContractError::require(
            matches!(self.scan_policy, SCAN_POLICY_INSTALL | SCAN_POLICY_RUNTIME),
            "scan_policy",
            format!("expected {SCAN_POLICY_INSTALL} or {SCAN_POLICY_RUNTIME}"),
        )?;
        // Raw passthrough and its device path name each other: a raw disk
        // without a device could never boot, and a stray device path on
        // an image-backed VM would silently do nothing at registration.
        let raw_path = self.raw_disk_path.as_deref();
        match (self.disk_kind, raw_path) {
            (DiskKind::Raw, Some(path)) => {
                // The stored value reaches QEMU verbatim while the matcher
                // trims internally: `" /dev/sdb "` would validate and then
                // name another device (or none) at boot. Refuse the edges.
                ContractError::require(
                    path == path.trim(),
                    "raw_disk_path",
                    "must not have surrounding whitespace",
                )?;
                ContractError::require(
                    is_raw_device_path(path),
                    "raw_disk_path",
                    "expected a raw device path (\\\\.\\PhysicalDrive0, \
                     \\\\?\\Volume{…}, /dev/sdb, …)",
                )?;
            }
            (DiskKind::Raw, None) => {
                return Err(ContractError::Invalid {
                    field: "raw_disk_path",
                    reason: String::from("a raw disk needs its device path"),
                });
            }
            (DiskKind::Image, Some(_path)) => {
                return Err(ContractError::Invalid {
                    field: "raw_disk_path",
                    reason: String::from(
                        "a device path is only valid for a raw disk (disk_kind = \"raw\")",
                    ),
                });
            }
            (DiskKind::Image, None) => {}
        }
        for device in &self.usb_devices {
            device.validate()?;
        }
        let mut forward_keys = HashSet::with_capacity(self.forwards.len());
        for forward in &self.forwards {
            forward.validate()?;
            // Insert reports whether the (protocol, host port) pair is new:
            // one pass instead of rescanning every earlier forward.
            ContractError::require(
                forward_keys.insert((forward.protocol.as_str(), forward.host_port)),
                "forwards",
                "one host port under one protocol may be forwarded only once",
            )?;
        }
        if let Some(target) = &self.target_display {
            ContractError::require(
                !target.trim().is_empty()
                    && target.len() <= 255
                    && !target.chars().any(char::is_control),
                "target_display",
                "must be a display name or omitted",
            )?;
        }
        if let Some(policy) = &self.clipboard {
            policy.validate()?;
        }
        if let Some(dns) = &self.dns {
            dns.validate()?;
        }
        if let Some(network) = &self.network {
            network.validate()?;
            // Forwards are hostfwd listeners on the user netdev, which
            // only NAT registers. Under bridge/off there is nothing to
            // forward through, so carrying forwards there would silently
            // do nothing at the next start — refuse the config instead.
            ContractError::require(
                matches!(network.mode, NetworkMode::Nat) || self.forwards.is_empty(),
                "forwards",
                "forwards require NAT user networking (network.mode = \"nat\")",
            )?;
        }
        if let Some(autoinstall) = &self.autoinstall {
            autoinstall.validate()?;
        }
        if let Some(provision) = &self.provision {
            provision.validate()?;
        }
        let mut folder_ids = HashSet::with_capacity(self.shared_folders.len());
        for folder in &self.shared_folders {
            folder.validate()?;
            ContractError::require(
                folder_ids.insert(folder.id.as_str()),
                "shared_folders.id",
                "one folder id may be mounted only once",
            )?;
        }
        Ok(())
    }
}

/// Resolves the effective guest resolution for one start.
///
/// With `auto_resolution` off this is the stored resolution. With it on, an
/// enumerated target display wins; when no display can be enumerated (a
/// headless host) the stored resolution is the fallback, so the start never
/// depends on display probing succeeding. Safe-mode graphics are capped at
/// 1080p either way, matching the stored-config validation.
#[must_use]
pub fn effective_resolution(config: &VmConfig, auto: Option<(u32, u32)>) -> Resolution {
    // An auto-detected display size is host data, not stored config: it
    // gets the same named-range check the stored resolution passed, or a
    // bogus probe (a placeholder like 1x1, a wrapped negative) would reach
    // the guest. Out-of-range sizes fall back to the stored resolution.
    let auto = auto.filter(|&(width, height)| {
        RESOLUTION_WIDTH_RANGE.contains(&width) && RESOLUTION_HEIGHT_RANGE.contains(&height)
    });
    let resolved = if config.auto_resolution {
        auto.map_or(config.resolution, |(width, height)| Resolution {
            width,
            height,
        })
    } else {
        config.resolution
    };
    if config.graphics == GraphicsMode::SvgaSafe {
        return Resolution {
            width: resolved.width.min(1920),
            height: resolved.height.min(1080),
        };
    }
    resolved
}

/// The most pixels a shape's step may be either way (upstream
/// reims-vgpu-window's `SHAPE_STEP_MAX`): a window keeps its shape by
/// resizing in whole steps, so a shape with a larger step would resize in
/// jumps of more than this and is refused at the engine.
pub const SHAPE_STEP_MAX: u32 = 256;

/// The greatest common divisor of `a` and `b`; `a` where `b` is 0.
fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let remainder = a % b;
        // Euclid's step: the remainder is below the divisor, so b
        // strictly decreases and the loop ends in O(log b) iterations.
        assert!(
            remainder < b,
            "remainder {remainder} must be below divisor {b}"
        );
        (a, b) = (b, remainder);
    }
    a
}

/// `width:height` reduced by their greatest common divisor, as the
/// resolution setting's shape grammar spells it (`1920x1080` is `16:9`).
/// A side of 0 is left as written: no ratio exists for it, and the
/// callers in this file fall back to the plain size.
#[must_use]
pub fn reduced_ratio(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (width, height);
    }
    let divisor = gcd(width, height);
    (width / divisor, height / divisor)
}

/// The step of the shape `width:height`: the least size of its ratio whose
/// width is a multiple of 16 pixels and whose height is even (the steps of
/// every mode the engine offers the guest), `k` times the reduced ratio
/// where `k` is the least common multiple of `16 / gcd(a, 16)` and
/// `2 / gcd(b, 2)`. 16:9 steps by 32x18, 16:10 by 16x10, 43:18 by 688x288.
/// The ratio is reduced first, so an unreduced spelling steps the same.
#[must_use]
pub fn shape_step(width: u32, height: u32) -> (u32, u32) {
    let (a, b) = reduced_ratio(width, height);
    if a == 0 || b == 0 {
        return (0, 0);
    }
    let for_width = 16 / gcd(a, 16);
    let for_height = 2 / gcd(b, 2);
    let k = for_width / gcd(for_width, for_height) * for_height;
    (k.saturating_mul(a), k.saturating_mul(b))
}

/// The shape nearest `width:height` whose step is at most
/// [`SHAPE_STEP_MAX`] pixels either way, of coprime sides up to 64: the
/// nearest ratio by their logarithms' distance, ties broken toward the
/// smaller step. 43:18 (3440x1440's) has 12:5, and 683:384 (1366x768's)
/// has 16:9.
#[must_use]
pub fn nearest_shape(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    let target = (f64::from(width) / f64::from(height)).ln();
    let mut best = ((1, 1), f64::INFINITY, u32::MAX);
    for p in 1..=64 {
        for q in 1..=64 {
            let (step_w, step_h) = shape_step(p, q);
            if gcd(p, q) != 1 || step_w > SHAPE_STEP_MAX || step_h > SHAPE_STEP_MAX {
                continue;
            }
            let off = ((f64::from(p) / f64::from(q)).ln() - target).abs();
            if off < best.1 || (off == best.1 && step_w.max(step_h) < best.2) {
                best = ((p, q), off, step_w.max(step_h));
            }
        }
    }
    best.0
}

/// The resolution string a start carries: the reduced shape `a:b` when
/// aspect lock is on, the graphics mode supports it, the engine build
/// understands shapes, and the shape's step fits [`SHAPE_STEP_MAX`];
/// otherwise the plain `WxH` size. The same spelling serves
/// `reims-ctl create --resolution` and the check-render device's
/// `resolution=` property. A resolution whose shape does not fit falls
/// back to its size here rather than failing validation: the lock is a
/// per-VM setting (off by default), and a preset such as 1366x768 must stay
/// loadable (the launcher snaps such a window itself instead).
#[must_use]
pub fn resolution_setting(
    resolution: Resolution,
    lock_aspect: bool,
    supports_aspect_lock: bool,
    shape_supported: bool,
) -> String {
    if lock_aspect && supports_aspect_lock && shape_supported {
        let (a, b) = reduced_ratio(resolution.width, resolution.height);
        let (step_w, step_h) = shape_step(a, b);
        if a > 0 && b > 0 && step_w <= SHAPE_STEP_MAX && step_h <= SHAPE_STEP_MAX {
            return format!("{a}:{b}");
        }
    }
    format!("{}x{}", resolution.width, resolution.height)
}

/// SMBIOS identity stored in `smbios.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SmbiosConfig {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Mac model reported to the guest.
    pub model: String,
    /// Serial number reported to the guest.
    pub serial: String,
    /// Board-ID used by the Apple recovery client.
    pub board_id: String,
}

impl SmbiosConfig {
    /// Returns the default identity, an iMac20,1.
    pub fn new() -> Self {
        Self {
            schema_version: SMBIOS_SCHEMA_VERSION,
            model: String::from("iMac20,1"),
            serial: String::new(),
            board_id: String::new(),
        }
    }
}

impl Default for SmbiosConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Longest SMBIOS identity string, in bytes: the wire format stores each
/// string as a length-prefixed NUL-terminated entry.
const SMBIOS_STRING_MAX: usize = 255;

/// Whether `value` is one printable line within the SMBIOS limit:
/// non-empty, at most [`SMBIOS_STRING_MAX`] bytes, no control character
/// (a newline would split the identity the guest reads).
fn is_smbios_string(value: &str) -> bool {
    !value.is_empty() && value.len() <= SMBIOS_STRING_MAX && !value.chars().any(char::is_control)
}

impl Validate for SmbiosConfig {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, SMBIOS_SCHEMA_VERSION, "schema_version")?;
        for (field, value) in [
            ("model", &self.model),
            ("serial", &self.serial),
            ("board_id", &self.board_id),
        ] {
            ContractError::require(
                is_smbios_string(value),
                "smbios",
                format!("{field} must be one line of 1..=255 bytes without control characters"),
            )?;
        }
        Ok(())
    }
}

/// CPU vendor reported by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuVendor {
    /// Intel.
    Intel,
    /// AMD.
    Amd,
    /// The probe could not determine the vendor (for example the Windows
    /// host-facts batch failed), so no vendor-specific claim is made.
    Unknown,
}

/// Hardware backend used by the VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VmBackend {
    /// Windows Hypervisor Platform.
    Whpx,
    /// Kernel-based Virtual Machine.
    KVM,
}

/// Host-specific probe results cached in `host_profiles/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct HostProfile {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Fingerprint of the host hardware and OS.
    pub fingerprint: String,
    /// Host operating system.
    pub os: HostOs,
    /// CPU vendor.
    pub cpu_vendor: CpuVendor,
    /// Backend available on this host.
    pub backend: VmBackend,
    /// Selected GPU vendor ID.
    pub gpu_vid: String,
    /// Selected GPU device ID.
    pub gpu_did: String,
    /// Video decoder reported by the host.
    pub decoder: String,
    /// Whether the probe finished successfully.
    pub probe_done: bool,
}

impl Validate for HostProfile {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            HOST_PROFILE_SCHEMA_VERSION,
            "schema_version",
        )?;
        ContractError::require_name("fingerprint", &self.fingerprint, "unsafe name")?;
        ContractError::require(
            is_hex_id(&self.gpu_vid, 4) && is_hex_id(&self.gpu_did, 4),
            "gpu_vid",
            "GPU identifiers must be four hex digits",
        )?;
        ContractError::require(
            self.probe_done,
            "probe_done",
            "an incomplete profile must not be cached",
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
