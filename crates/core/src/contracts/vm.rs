//! VM configuration (`vm.toml`) and its sub-contracts.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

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

/// A USB device passed through with `usb-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct UsbDevice {
    /// Vendor ID as four hexadecimal digits.
    pub vid: String,
    /// Product ID as four hexadecimal digits.
    pub pid: String,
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
/// the CLI `key` command only; the guest-setup typer always uses the
/// modifier mapping alone.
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
/// guest-setup typer).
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

/// Whether an optional stored policy is absent or exactly the derived
/// text-only default, so `vm.toml` writes no `[clipboard]` table for it
/// and a default VM stays byte-for-byte what it was before the field
/// existed.
fn is_default_clipboard_option(value: &Option<ClipboardPolicy>) -> bool {
    value
        .as_ref()
        .is_none_or(|policy| *policy == ClipboardPolicy::text_only())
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

/// Virtual machine configuration stored in `vm.toml`.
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
    /// Type the guest-tools bootstrap into the guest at its first start of the
    /// installed system (over QMP, once per boot, until the agent answers), instead
    /// of leaving it to a manual copy-paste. Off by default: typing drives the
    /// guest's keyboard, so it is never done unasked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_guest_setup: bool,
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
            keymap: KeymapConfig::default(),
            lock_aspect_ratio: false,
            auto_resolution: false,
            target_display: None,
            borderless: false,
            drop_to_guest: false,
            ime_bridge: false,
            clipboard_files: false,
            clipboard: None,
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
        for device in &self.usb_devices {
            device.validate()?;
        }
        for (index, forward) in self.forwards.iter().enumerate() {
            forward.validate()?;
            let duplicate = self.forwards[..index].iter().any(|other| {
                other.protocol == forward.protocol && other.host_port == forward.host_port
            });
            ContractError::require(
                !duplicate,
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
        for (index, folder) in self.shared_folders.iter().enumerate() {
            folder.validate()?;
            let duplicate = self.shared_folders[..index]
                .iter()
                .any(|other| other.id == folder.id);
            ContractError::require(
                !duplicate,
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
    let resolved = if config.auto_resolution {
        auto.filter(|size| size.0 > 0 && size.1 > 0)
            .map_or(config.resolution, |(width, height)| Resolution {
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
        (a, b) = (b, a % b);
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

impl Validate for SmbiosConfig {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, SMBIOS_SCHEMA_VERSION, "schema_version")?;
        ContractError::require(
            !self.model.is_empty() && !self.serial.is_empty() && !self.board_id.is_empty(),
            "smbios",
            "model, serial and board_id must not be empty",
        )?;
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
mod tests {
    use std::path::Path;

    use crate::contracts::{
        ContractError, DEFAULT_DISK_SIZE_GIB, DISK_SIZE_GIB_RANGE, ForwardBind, ForwardProtocol,
        GraphicsMode, GuestForward, RAM_MIB_RANGE, RESOLUTION_HEIGHT_RANGE, RESOLUTION_WIDTH_RANGE,
        Resolution, SCAN_POLICY_RUNTIME, VCPU_RANGE, Validate, VmConfig, parse_toml,
    };

    fn assert_invalid(
        result: Result<(), ContractError>,
        expected_field: &'static str,
        expected_reason: &str,
    ) {
        match result {
            Err(ContractError::Invalid { field, reason }) => {
                assert_eq!(field, expected_field);
                assert_eq!(reason, expected_reason);
            }
            other => panic!(
                "expected Invalid {{ field: {expected_field:?}, reason: {expected_reason:?} }}, got {other:?}"
            ),
        }
    }

    #[test]
    fn vm_config_rejects_out_of_range_values() {
        fn with(mutate: impl FnOnce(&mut VmConfig)) -> VmConfig {
            let mut config = VmConfig::new("macos-tahoe");
            mutate(&mut config);
            config
        }

        let cases = [
            (
                "ram_mib",
                with(|config| config.ram_mib = RAM_MIB_RANGE.start() - 1),
            ),
            (
                "disk_size_gib",
                with(|config| config.disk_size_gib = DISK_SIZE_GIB_RANGE.start() - 1),
            ),
            (
                "disk_size_gib",
                with(|config| config.disk_size_gib = DISK_SIZE_GIB_RANGE.end() + 1),
            ),
            (
                "vcpus",
                with(|config| config.vcpus = VCPU_RANGE.start() - 1),
            ),
            (
                "resolution",
                with(|config| config.resolution.height = RESOLUTION_HEIGHT_RANGE.start() - 1),
            ),
            (
                "mac",
                with(|config| config.mac = String::from("52:54:00:11:22")),
            ),
            (
                "scan_policy",
                with(|config| config.scan_policy = SCAN_POLICY_RUNTIME + 1),
            ),
        ];
        for (expected, config) in cases {
            match config.validate() {
                Err(ContractError::Invalid { field, .. }) => assert_eq!(field, expected),
                other => panic!("expected Invalid {{ field: {expected:?} }}, got {other:?}"),
            }
        }
    }

    /// Disk size: absent reads as the default (128 GiB) and the default is
    /// not serialized; a non-default size round-trips under its key.
    #[test]
    fn vm_config_disk_size_defaults_and_round_trips() {
        let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n";
        let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.disk_size_gib, DEFAULT_DISK_SIZE_GIB);
        assert_eq!(parsed.disk_size_gib, 128);

        let plain = VmConfig::new("macos-tahoe");
        assert_eq!(plain.disk_size_gib, 128);
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("disk_size_gib"), "{raw}");

        let mut config = VmConfig::new("macos-tahoe");
        config.disk_size_gib = 64;
        config.validate().expect("64 GiB disk is valid");
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("disk_size_gib = 64"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);

        for bad in [31, 16385] {
            let mut config = VmConfig::new("macos-tahoe");
            config.disk_size_gib = bad;
            assert_invalid(
                config.validate(),
                "disk_size_gib",
                "expected 32..=16384 GiB",
            );
        }
    }

    #[test]
    fn vm_config_round_trips_through_toml() {
        let config = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&config).expect("serialize vm config");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
    }

    /// A keymap a VM was given is saved and read back under its
    /// `[keymap]` table; the default keymap writes nothing, and a
    /// `vm.toml` predating the field reads as the raw preset.
    #[test]
    fn vm_config_keymap_round_trips_and_defaults() {
        use crate::contracts::{KeymapConfig, KeymapPreset, ModTarget};

        let mut config = VmConfig::new("macos-tahoe");
        config.keymap = KeymapConfig::macos();
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("keymap"), "{raw}");
        assert!(raw.contains("ctrl = \"meta\""), "{raw}");
        assert!(raw.contains("super = \"meta\""), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
        assert!(parsed.keymap.is_macos());
        assert_eq!(parsed.keymap.preset(), KeymapPreset::Mac);

        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("keymap"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.keymap, KeymapConfig::default());
        assert_eq!(parsed.keymap.preset(), KeymapPreset::Raw);

        let mut custom = KeymapConfig::raw();
        custom.alt = ModTarget::Ctrl;
        assert_eq!(custom.preset(), KeymapPreset::Custom);
        assert_eq!(
            KeymapConfig::from_preset_name(" MAC ").expect("preset name"),
            KeymapConfig::macos()
        );
        assert!(KeymapConfig::from_preset_name("bogus").is_err());
    }

    #[test]
    fn vm_config_display_and_share_fields_default_and_round_trip() {
        use crate::contracts::{GraphicsMode, SharedFolder, effective_resolution};

        // A config written before these fields existed reads with every
        // opt-in off, and serializes back without naming them.
        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        for absent in [
            "lock_aspect_ratio",
            "auto_resolution",
            "target_display",
            "borderless",
            "ime_bridge",
            "clipboard_files",
            "shared_folders",
        ] {
            assert!(!raw.contains(absent), "{absent} leaked into {raw}");
        }
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, plain);

        let mut config = VmConfig::new("macos-tahoe");
        config.lock_aspect_ratio = true;
        config.auto_resolution = true;
        config.target_display = Some(String::from("\\\\.\\DISPLAY2"));
        config.borderless = true;
        config.ime_bridge = true;
        config.clipboard_files = true;
        config.shared_folders = vec![SharedFolder {
            id: String::from("docs"),
            path: String::from("shared/docs"),
            writable: false,
        }];
        config.validate().expect("valid display/share config");
        let raw = toml::to_string(&config).expect("serialize vm config");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);

        // The reserved default mount and escaping paths are refused.
        let mut bad = config.clone();
        bad.shared_folders[0].id = String::from("share");
        assert!(bad.validate().is_err());
        bad.shared_folders[0].id = String::from("docs");
        bad.shared_folders[0].path = String::from("../outside");
        assert!(bad.validate().is_err());
        bad.shared_folders[0].path = String::from("C:/abs");
        assert!(bad.validate().is_err());
        bad.shared_folders.push(SharedFolder {
            id: String::from("docs"),
            path: String::from("shared/other"),
            writable: true,
        });
        bad.shared_folders[0].path = String::from("shared/docs");
        assert!(bad.validate().is_err());

        // Effective resolution: stored unless auto-sized, capped in safe mode.
        assert_eq!(
            effective_resolution(&plain, Some((3840, 2160))),
            plain.resolution
        );
        assert_eq!(
            effective_resolution(&config, Some((3840, 2160))),
            Resolution {
                width: 3840,
                height: 2160
            }
        );
        assert_eq!(effective_resolution(&config, None), config.resolution);
        let mut safe = config.clone();
        safe.graphics = GraphicsMode::SvgaSafe;
        assert_eq!(
            effective_resolution(&safe, Some((3840, 2160))),
            Resolution {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(GraphicsMode::SvgaSafe.ctl_value(), Some("vmware-svga"));
        assert_eq!(GraphicsMode::Reims.ctl_value(), Some("reims-vgpu"));
        assert_eq!(GraphicsMode::Lavapipe.ctl_value(), None);
        assert!(GraphicsMode::Reims.supports_aspect_lock());
        assert!(!GraphicsMode::SvgaSafe.supports_aspect_lock());
    }

    /// Shift targets and whole-chord bindings round-trip; a `[keymap]`
    /// table carrying only bindings loads with every modifier row at its
    /// raw default, and a bindings-carrying macOS keymap reads Custom.
    #[test]
    fn vm_config_keymap_bindings_and_shift_round_trip() {
        use crate::contracts::{KeyBinding, KeymapConfig, KeymapPreset, ModTarget};

        let mut config = VmConfig::new("macos-tahoe");
        config.keymap = KeymapConfig {
            shift: ModTarget::None,
            bindings: vec![KeyBinding {
                host: String::from("alt+space"),
                guest: String::from("cmd+space"),
            }],
            ..KeymapConfig::raw()
        };
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("shift = \"none\""), "{raw}");
        assert!(raw.contains("alt+space"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
        assert_eq!(parsed.keymap.preset(), KeymapPreset::Custom);

        let mut with_binding = KeymapConfig::macos();
        with_binding.bindings.push(KeyBinding {
            host: String::from("ctrl+w"),
            guest: String::from("cmd+w"),
        });
        assert!(!with_binding.is_macos());
        assert_eq!(with_binding.preset(), KeymapPreset::Custom);

        let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n\n\
             [keymap]\nshift = \"none\"\n\n\
             [[keymap.bindings]]\nhost = \"alt+tab\"\nguest = \"cmd+tab\"\n";
        let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.keymap.ctrl, ModTarget::Ctrl);
        assert_eq!(parsed.keymap.alt, ModTarget::Alt);
        assert_eq!(parsed.keymap.super_key, ModTarget::Meta);
        assert_eq!(parsed.keymap.shift, ModTarget::None);
        assert_eq!(parsed.keymap.bindings.len(), 1);
        assert_eq!(parsed.keymap.bindings[0].host, "alt+tab");
        assert_eq!(parsed.keymap.bindings[0].guest, "cmd+tab");
    }

    /// Forwards a VM was given are saved and read back, spell themselves as QEMU's
    /// `hostfwd`, and defaults ride along; a config without any saves none of them.
    #[test]
    fn vm_config_forwards_round_trip_and_spell_as_hostfwd() {
        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![
            GuestForward::ssh_loopback(),
            GuestForward::smb_lan(),
            GuestForward {
                guest_addr: Some(String::from("10.0.2.15")),
                ..GuestForward::screen_sharing_lan()
            },
        ];
        config.forwards[2].bind = ForwardBind::Loopback;
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("forwards"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
        let spellings: Vec<String> = config.forwards.iter().map(GuestForward::hostfwd).collect();
        assert_eq!(
            spellings,
            [
                "tcp:127.0.0.1:2222-:22",
                "tcp:0.0.0.0:1445-:445",
                "tcp:127.0.0.1:5900-10.0.2.15:5900",
            ]
        );

        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("forwards"), "{raw}");
    }

    /// A forward with a port of 0, a guest address that is no IPv4 address, and one
    /// host port under one protocol forwarded twice are refused; the same port under
    /// the other protocol is another forward.
    #[test]
    fn vm_config_refuses_bad_forwards() {
        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![GuestForward {
            host_port: 0,
            ..GuestForward::ssh_loopback()
        }];
        assert_invalid(config.validate(), "forwards.host_port", "must not be 0");

        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![GuestForward {
            guest_addr: Some(String::from("not-an-ip")),
            ..GuestForward::ssh_loopback()
        }];
        assert_invalid(
            config.validate(),
            "forwards.guest_addr",
            "expected an IPv4 address",
        );

        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![GuestForward::smb_lan(), GuestForward::smb_lan()];
        assert_invalid(
            config.validate(),
            "forwards",
            "one host port under one protocol may be forwarded only once",
        );

        let mut config = VmConfig::new("macos-tahoe");
        config.forwards = vec![
            GuestForward::smb_lan(),
            GuestForward {
                protocol: ForwardProtocol::Udp,
                guest_port: 1445,
                ..GuestForward::smb_lan()
            },
        ];
        config.validate().expect("tcp and udp may share a port");
    }

    /// Displays: absent reads as 1 and 1 is not serialized; 2..=4
    /// round-trip; 0 and 5 are refused; Safe Mode with more than one is
    /// refused while the accelerated and diagnostic modes accept them.
    #[test]
    fn vm_config_displays_default_round_trip_and_validate() {
        use crate::contracts::DISPLAYS_RANGE;

        let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n";
        let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.displays, 1, "absent displays reads as one");

        let plain = VmConfig::new("macos-tahoe");
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("displays"), "{raw}");

        for n in 2..=4 {
            let mut config = VmConfig::new("macos-tahoe");
            config.displays = n;
            config.validate().expect("2..=4 displays are valid");
            let raw = toml::to_string(&config).expect("serialize vm config");
            assert!(raw.contains(&format!("displays = {n}")), "{raw}");
            let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
            assert_eq!(parsed, config);
        }

        for bad in [DISPLAYS_RANGE.start() - 1, DISPLAYS_RANGE.end() + 1] {
            let mut config = VmConfig::new("macos-tahoe");
            config.displays = bad;
            assert_invalid(config.validate(), "displays", "expected 1..=4");
        }

        let mut safe = VmConfig::new("macos-tahoe");
        safe.graphics = GraphicsMode::SvgaSafe;
        safe.displays = 2;
        assert_invalid(
            safe.validate(),
            "displays",
            "Safe Mode (VMware SVGA) has one display; more displays take the \
             reims-vgpu device",
        );
        safe.displays = 1;
        safe.validate()
            .expect("Safe Mode with one display is valid");

        let mut lavapipe = VmConfig::new("macos-tahoe");
        lavapipe.graphics = GraphicsMode::Lavapipe;
        lavapipe.displays = 4;
        lavapipe
            .validate()
            .expect("Lavapipe accepts several displays");
    }

    #[test]
    fn safe_mode_rejects_large_resolution() {
        let mut config = VmConfig::new("macos-tahoe");
        config.graphics = GraphicsMode::SvgaSafe;
        config.resolution = Resolution {
            width: 2560,
            height: 1440,
        };
        assert!(config.validate().is_err());
    }

    /// The named range constants must keep the wording users already saw.
    #[test]
    fn vm_config_reports_the_named_ranges() {
        let mut config = VmConfig::new("macos-tahoe");
        config.ram_mib = RAM_MIB_RANGE.end() + 1;
        assert_invalid(config.validate(), "ram_mib", "expected 2048..=262144 MiB");

        let mut config = VmConfig::new("macos-tahoe");
        config.vcpus = VCPU_RANGE.end() + 1;
        assert_invalid(config.validate(), "vcpus", "expected 1..=64");

        let mut config = VmConfig::new("macos-tahoe");
        config.scan_policy = 0;
        assert_invalid(
            config.validate(),
            "scan_policy",
            "expected 983811 or 983299",
        );

        let mut config = VmConfig::new("macos-tahoe");
        config.resolution = Resolution {
            width: RESOLUTION_WIDTH_RANGE.end() + 1,
            height: Resolution::default().height,
        };
        assert_invalid(config.validate(), "resolution", "resolution out of range");
    }

    /// The shape arithmetic mirrors upstream reims-vgpu (geometry.rs /
    /// reims-ctl's vm.rs): steps of the reduced ratio, the 256px bound,
    /// and the nearest shape inside it.
    #[test]
    fn shape_steps_and_nearest_shapes_match_upstream() {
        use crate::contracts::{SHAPE_STEP_MAX, nearest_shape, reduced_ratio, shape_step};

        assert_eq!(reduced_ratio(1920, 1080), (16, 9));
        assert_eq!(reduced_ratio(1366, 768), (683, 384));
        assert_eq!(reduced_ratio(3440, 1440), (43, 18));
        assert_eq!(reduced_ratio(0, 1080), (0, 1080));

        for (width, height, step) in [
            (16, 9, (32, 18)),
            (32, 18, (32, 18)),
            (16, 10, (16, 10)),
            (4, 3, (16, 12)),
            (43, 18, (688, 288)),
            (3440, 1440, (688, 288)),
            (9, 16, (144, 256)),
        ] {
            assert_eq!(shape_step(width, height), step, "{width}:{height}");
        }
        assert!(shape_step(43, 18).0 > SHAPE_STEP_MAX);
        assert!(shape_step(683, 384).0 > SHAPE_STEP_MAX);
        assert_eq!(shape_step(9, 16).1, SHAPE_STEP_MAX);

        assert_eq!(nearest_shape(43, 18), (12, 5));
        assert_eq!(nearest_shape(683, 384), (16, 9));
        assert_eq!(nearest_shape(16, 9), (16, 9));
    }

    /// The resolution setting is the reduced shape only when lock, mode
    /// support, engine support and the step bound all hold; every other
    /// combination spells the plain size.
    #[test]
    fn resolution_setting_shapes_only_locked_supported_fitting_sizes() {
        use crate::contracts::resolution_setting;

        let at = |width, height| Resolution { width, height };
        for (resolution, expected) in [
            (at(1920, 1080), "16:9"),
            (at(2560, 1440), "16:9"),
            (at(3840, 2160), "16:9"),
            (at(1080, 1920), "9:16"),
            (at(3440, 1440), "3440x1440"),
            (at(1366, 768), "1366x768"),
        ] {
            assert_eq!(
                resolution_setting(resolution, true, true, true),
                expected,
                "{resolution:?}"
            );
        }
        // Unlocked, an unsupported mode, or a pre-shape engine: plain size.
        assert_eq!(
            resolution_setting(at(1920, 1080), false, true, true),
            "1920x1080"
        );
        assert_eq!(
            resolution_setting(at(1920, 1080), true, false, true),
            "1920x1080"
        );
        assert_eq!(
            resolution_setting(at(1920, 1080), true, true, false),
            "1920x1080"
        );
    }

    /// The policy table: enabled × direction × kind toggle, both ways.
    #[test]
    fn clipboard_policy_allows_table() {
        use crate::contracts::{ClipKind, ClipboardDirection, ClipboardPolicy};

        let kinds = [ClipKind::Text, ClipKind::Files, ClipKind::Image];
        let all_on = |direction| ClipboardPolicy {
            direction,
            sync_files: true,
            sync_images: true,
            ..ClipboardPolicy::default()
        };
        for kind in kinds {
            let policy = all_on(ClipboardDirection::Bidirectional);
            assert!(policy.allows_host_to_guest(kind), "{kind:?}");
            assert!(policy.allows_guest_to_host(kind), "{kind:?}");

            let policy = all_on(ClipboardDirection::HostToGuest);
            assert!(policy.allows_host_to_guest(kind), "{kind:?}");
            assert!(!policy.allows_guest_to_host(kind), "{kind:?}");

            let policy = all_on(ClipboardDirection::GuestToHost);
            assert!(!policy.allows_host_to_guest(kind), "{kind:?}");
            assert!(policy.allows_guest_to_host(kind), "{kind:?}");

            let mut policy = all_on(ClipboardDirection::Bidirectional);
            policy.enabled = false;
            assert!(!policy.allows_host_to_guest(kind), "{kind:?}");
            assert!(!policy.allows_guest_to_host(kind), "{kind:?}");
        }
        // Each kind toggle gates only its own kind.
        let mut policy = all_on(ClipboardDirection::Bidirectional);
        policy.sync_files = false;
        assert!(policy.allows_host_to_guest(ClipKind::Text));
        assert!(!policy.allows_host_to_guest(ClipKind::Files));
        assert!(policy.allows_host_to_guest(ClipKind::Image));
        policy.sync_text = false;
        assert!(!policy.allows_guest_to_host(ClipKind::Text));
        assert!(policy.allows_guest_to_host(ClipKind::Image));
        policy.sync_images = false;
        assert!(!policy.allows_any_host_to_guest());
        assert!(!policy.allows_any_guest_to_host());
    }

    /// Migration: legacy `clipboard_files` derives files+images when on
    /// and the historical text-only policy when off or absent; a stored
    /// `[clipboard]` always wins, and the text-only default writes no
    /// table at all.
    #[test]
    fn vm_config_clipboard_policy_migration_and_round_trip() {
        use crate::contracts::{
            ClipboardDirection, ClipboardLimits, ClipboardPolicy, effective_clipboard_policy,
        };

        // Neither field present: the historical text-only behaviour.
        let plain = VmConfig::new("macos-tahoe");
        let policy = effective_clipboard_policy(&plain);
        assert!(policy.enabled);
        assert_eq!(policy.direction, ClipboardDirection::Bidirectional);
        assert!(policy.sync_text && !policy.sync_files && !policy.sync_images);
        let raw = toml::to_string(&plain).expect("serialize vm config");
        assert!(!raw.contains("clipboard_files"), "{raw}");
        assert!(!raw.contains("[clipboard]"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse");
        assert_eq!(parsed, plain);

        // Legacy bool on: files and images derive on, still no table.
        let mut legacy = VmConfig::new("macos-tahoe");
        legacy.clipboard_files = true;
        let policy = effective_clipboard_policy(&legacy);
        assert!(policy.sync_text && policy.sync_files && policy.sync_images);
        let raw = toml::to_string(&legacy).expect("serialize vm config");
        assert!(raw.contains("clipboard_files = true"), "{raw}");
        assert!(!raw.contains("[clipboard]"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse");
        assert_eq!(parsed, legacy);

        // A stored policy wins over the legacy bool, round-trips under
        // `[clipboard]`, and setting it clears the bool (migration).
        let stored_policy = ClipboardPolicy {
            direction: ClipboardDirection::GuestToHost,
            sync_images: true,
            limits: ClipboardLimits {
                max_text_bytes: 2048,
                ..ClipboardLimits::default()
            },
            ..ClipboardPolicy::default()
        };
        let mut config = VmConfig::new("macos-tahoe");
        config.clipboard_files = true;
        config.set_clipboard_policy(stored_policy);
        assert!(!config.clipboard_files, "the setter clears the legacy bool");
        assert_eq!(effective_clipboard_policy(&config), stored_policy);
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("[clipboard]"), "{raw}");
        assert!(raw.contains("direction = \"guest_to_host\""), "{raw}");
        assert!(raw.contains("[clipboard.limits]"), "{raw}");
        assert!(raw.contains("max_text_bytes = 2048"), "{raw}");
        assert!(!raw.contains("clipboard_files"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse");
        assert_eq!(parsed, config);
        assert_eq!(effective_clipboard_policy(&parsed), stored_policy);

        // Setting the derived-default policy back stores nothing.
        config.set_clipboard_policy(ClipboardPolicy::text_only());
        assert!(config.clipboard.is_none());
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(!raw.contains("[clipboard]"), "{raw}");
        assert_eq!(
            effective_clipboard_policy(&config),
            ClipboardPolicy::text_only()
        );

        // A stored table carrying only some keys loads the rest at their
        // defaults, like `[keymap]`.
        let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n\n\
             [clipboard]\nenabled = false\n";
        let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse");
        let policy = effective_clipboard_policy(&parsed);
        assert!(!policy.enabled);
        assert!(policy.sync_text && !policy.sync_files && !policy.sync_images);

        // An unknown direction spelling is refused at parse time.
        let bad = raw.replace("enabled = false", "direction = \"sideways\"");
        assert!(parse_toml::<VmConfig>(&bad, Path::new("vm.toml")).is_err());
    }

    /// Limit ranges are validated against the stored policy, and the
    /// header spelling the bridge stamps matches the agent's parser.
    #[test]
    fn vm_config_clipboard_limits_validate_and_header_spells() {
        use crate::contracts::{ClipboardPolicy, effective_clipboard_policy};

        fn assert_policy_invalid(field: &'static str, mutate: impl FnOnce(&mut ClipboardPolicy)) {
            let mut policy = ClipboardPolicy::from_legacy_files_enabled(true);
            mutate(&mut policy);
            let mut config = VmConfig::new("macos-tahoe");
            config.set_clipboard_policy(policy);
            match config.validate() {
                Err(ContractError::Invalid { field: got, .. }) => assert_eq!(got, field),
                other => panic!("expected Invalid {field:?}, got {other:?}"),
            }
        }
        assert_policy_invalid("clipboard.limits.max_text_bytes", |policy| {
            policy.limits.max_text_bytes = 1;
        });
        assert_policy_invalid("clipboard.limits.max_image_bytes", |policy| {
            policy.limits.max_image_bytes = 65 * 1024 * 1024;
        });
        assert_policy_invalid("clipboard.limits.max_files_bytes", |policy| {
            policy.limits.max_files_bytes = 513 * 1024 * 1024;
        });

        let mut config = VmConfig::new("macos-tahoe");
        // The range edges themselves are accepted.
        let mut policy = ClipboardPolicy::default();
        policy.limits.max_text_bytes = 1024;
        policy.limits.max_image_bytes = 1024 * 1024;
        policy.limits.max_files_bytes = 512 * 1024 * 1024;
        config.set_clipboard_policy(policy);
        config.validate().expect("range edges are valid");

        let header_policy = ClipboardPolicy {
            sync_images: true,
            ..ClipboardPolicy::default()
        };
        assert_eq!(
            header_policy.header_value(),
            "enabled=1;dir=bidirectional;text=1;files=0;images=1"
        );
        assert!(effective_clipboard_policy(&config).sync_text);
    }
}
