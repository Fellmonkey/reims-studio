//! Tool capability probes: manifest-declared `reims-ctl` capabilities first,
//! with the `--help` probes as the fallback for older manifests that do not
//! describe these flags. Fallback probe results are cached per engine id and
//! `reims-ctl` content hash, never per engine id alone.
//!
//! Manifest contract: the manifest still carries a flat `capabilities` list.
//! Once a manifest lists any capability in the `reims-ctl-` namespace, the
//! manifest is authoritative for the `reims-ctl` flag set: a listed
//! capability advertises the flag and an unlisted one declares it
//! unsupported, so a capability can override an advertising `--help` probe
//! in both directions. The one exception is the `stream` netdev, a QEMU fact
//! rather than a `reims-ctl` flag: listing `reims-ctl-netdev-stream`
//! asserts it, but omitting it never denies it — the `qemu -netdev help`
//! probe decides. Capabilities outside that namespace (`host-drop`,
//! `vm-suspend`, ...) carry no per-flag `reims-ctl` claim, so manifests
//! carrying only those stay on the `--help` probe fallback unchanged.

use std::path::{Path, PathBuf};
use std::process::Command;

use reims_engine_mgr::{Tool, engine_dir, sha256_bytes, sha256_file, tool};
use serde::{Deserialize, Serialize};

use crate::output::combined;

use super::{CreateFlagSupport, CtlClient};

/// Version tag of the on-disk probe cache shape.
const PROBE_CACHE_VERSION: u8 = 1;

/// Capability namespace that marks a manifest as authoritative about the
/// `reims-ctl` flag set.
const CTL_CAPABILITY_NAMESPACE: &str = "reims-ctl-";

/// Canonical `reims-ctl` capability names. One name per probed flag so a
/// manifest can declare support without the launcher parsing help text.
const CAP_CREATE_GRAPHICS: &str = "reims-ctl-create-graphics";
const CAP_CREATE_FORWARD: &str = "reims-ctl-create-forward";
const CAP_CREATE_SHAPE: &str = "reims-ctl-create-shape";
const CAP_CREATE_DISPLAYS: &str = "reims-ctl-create-displays";
const CAP_SET_DISK_CONTROLLER: &str = "reims-ctl-set-disk-controller";
const CAP_USB_ADD: &str = "reims-ctl-usb-add";
const CAP_CREATE_DISK_CACHE: &str = "reims-ctl-create-disk-cache";
const CAP_SET_DISK_CACHE: &str = "reims-ctl-set-disk-cache";
const CAP_NETDEV_STREAM: &str = "reims-ctl-netdev-stream";

/// Per-flag `reims-ctl` compatibility declared by an engine manifest's
/// `capabilities` list. A manifest in the `reims-ctl-` namespace marks every
/// unlisted `reims-ctl` flag as explicitly unsupported; a manifest without
/// any capability from that namespace is silent here and keeps the `--help`
/// probe fallback. [`Self::stream`] is the exception: it describes a QEMU
/// feature, so the manifest can assert it but an omission falls through to
/// the QEMU probe (see [`stream_supported_from`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CtlCapabilities {
    /// `create --graphics` is advertised.
    graphics: bool,
    /// `create --forward` is advertised.
    forwards: bool,
    /// `create --resolution WIDTH:HEIGHT` (shape grammar) is advertised.
    shape: bool,
    /// `create --displays` is advertised.
    displays: bool,
    /// `set --disk-controller` is advertised.
    disk_controller: bool,
    /// `usb --add` is advertised.
    usb: bool,
    /// `create --disk-cache` is advertised.
    disk_cache_create: bool,
    /// `set --disk-cache` is advertised.
    disk_cache_set: bool,
    /// QEMU's `-netdev stream` is advertised.
    stream: bool,
}

impl CtlCapabilities {
    /// Applies one capability from the manifest's flag vocabulary.
    fn advertise(&mut self, capability: &str) {
        match capability {
            CAP_CREATE_GRAPHICS => self.graphics = true,
            CAP_CREATE_FORWARD => self.forwards = true,
            CAP_CREATE_SHAPE => self.shape = true,
            CAP_CREATE_DISPLAYS => self.displays = true,
            CAP_SET_DISK_CONTROLLER => self.disk_controller = true,
            CAP_USB_ADD => self.usb = true,
            CAP_CREATE_DISK_CACHE => self.disk_cache_create = true,
            CAP_SET_DISK_CACHE => self.disk_cache_set = true,
            CAP_NETDEV_STREAM => self.stream = true,
            // Unknown capabilities in the namespace still make the manifest
            // authoritative; they simply do not advertise a known flag.
            _ => {}
        }
    }
}

/// Reads the `reims-ctl` flag capabilities out of a raw `manifest.json`.
/// Returns `None` when the manifest is missing, unparsable, has no
/// `capabilities` list, or lists no capability in the `reims-ctl-` namespace
/// — the signals that the manifest is silent and the `--help` probes decide.
pub(super) fn manifest_ctl_capabilities(raw: &[u8]) -> Option<CtlCapabilities> {
    let value: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let capabilities = value.get("capabilities")?.as_array()?;
    let mut flags = CtlCapabilities::default();
    let mut speaks = false;
    for capability in capabilities {
        let Some(name) = capability.as_str() else {
            continue;
        };
        if !name.starts_with(CTL_CAPABILITY_NAMESPACE) {
            continue;
        }
        speaks = true;
        flags.advertise(name);
    }
    speaks.then_some(flags)
}

/// Minimal `create --help` text carrying the flags the manifest declared.
/// `mod.rs` derives [`CreateFlagSupport`] from this text with [`flag_support`],
/// so the synthetic text must spell every probe token exactly as the real help
/// does: `--graphics`, `--forward`, `WIDTH:HEIGHT`, `--displays`,
/// `--disk-cache`.
fn manifest_create_help(caps: &CtlCapabilities) -> String {
    let mut help = String::from("usage: reims-ctl create");
    if caps.graphics {
        help.push_str(" [--graphics <mode>]");
    }
    if caps.forwards {
        help.push_str(" [--forward <rule>]");
    }
    if caps.shape {
        help.push_str(" [--resolution WIDTH:HEIGHT]");
    }
    if caps.displays {
        help.push_str(" [--displays <N>]");
    }
    if caps.disk_cache_create {
        help.push_str(" [--disk-cache <mode>]");
    }
    help
}

/// Minimal `set --help` text carrying the flags the manifest declared.
fn manifest_set_help(caps: &CtlCapabilities) -> String {
    let mut help = String::from("usage: reims-ctl set");
    if caps.disk_controller {
        help.push_str(" [--disk-controller <CONTROLLER>]");
    }
    if caps.disk_cache_set {
        help.push_str(" [--disk-cache <mode>]");
    }
    help
}

/// Minimal `usb --help` text carrying the flag the manifest declared.
fn manifest_usb_help(caps: &CtlCapabilities) -> String {
    if caps.usb {
        String::from("usage: reims-ctl usb [--add <id>]")
    } else {
        String::from("usage: reims-ctl usb")
    }
}

/// Derives [`CreateFlagSupport`] from a `create --help` text — the exact
/// substring logic the per-flag probes use (`--graphics` / `--forward`
/// anywhere in the help text, and `WIDTH:HEIGHT` for the shape grammar),
/// pinned field-by-field by the unit tests.
pub(super) fn flag_support(help_text: &str) -> CreateFlagSupport {
    CreateFlagSupport {
        graphics_supported: help_text.contains("--graphics"),
        forwards_supported: help_text.contains("--forward"),
        shape_supported: help_text.contains("WIDTH:HEIGHT"),
        displays_supported: help_text.contains("--displays"),
        disk_controller_supported: help_text.contains("--disk-controller"),
        // Never derived from the `create --help` text: USB passthrough
        // is applied by the post-register `usb` command, so this bit
        // stays `false` here and `register` fills it from `usb --help`.
        usb_supported: false,
        disk_cache_supported: help_text.contains("--disk-cache"),
        // Likewise never derived here: the `set` fallback bit is filled
        // by `register` from the `set --help` text.
        disk_cache_set_supported: false,
        // Likewise never derived here: stream support is a QEMU fact,
        // resolved by `stream_supported` from the manifest or QEMU probe.
        stream_supported: false,
    }
}

/// Whether a `qemu -netdev help` text advertises the `stream` netdev —
/// the substring logic the other probes use, pinned by the unit tests
/// against a realistic help fixture.
pub(super) fn stream_netdev_supported(help_text: &str) -> bool {
    help_text.contains("stream")
}

/// The per-start flags a Stream-profile `reims-ctl start` needs, read from
/// `start --help`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by the Stream display profile start flow"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct StartFlagSupport {
    /// `start --headless` is advertised.
    pub(super) headless: bool,
    /// `start --extra-args` is advertised.
    pub(super) extra_args: bool,
    /// `start --env` is advertised.
    pub(super) env: bool,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by the Stream display profile start flow"
    )
)]
impl StartFlagSupport {
    /// Whether every flag the Stream fragment relies on is present.
    pub(super) fn supports_stream(self) -> bool {
        self.headless && self.extra_args && self.env
    }
}

/// Derives [`StartFlagSupport`] from a `start --help` text with the same
/// substring logic as [`flag_support`].
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by the Stream display profile start flow"
    )
)]
pub(super) fn start_flag_support(help_text: &str) -> StartFlagSupport {
    StartFlagSupport {
        headless: help_text.contains("--headless"),
        extra_args: help_text.contains("--extra-args"),
        env: help_text.contains("--env"),
    }
}

/// The stream-netdev decision with its two inputs supplied: a pure seam so
/// the manifest/probe interaction is testable without a real QEMU binary.
/// The manifest can only *assert* stream support (by listing the
/// capability); it never denies it, because `-netdev stream` is a QEMU
/// fact, not a `reims-ctl` flag. A manifest that speaks the `reims-ctl`
/// namespace but omits this capability therefore falls through to the
/// QEMU probe like a silent one.
fn stream_supported_from(caps: Option<CtlCapabilities>, qemu_help: &str) -> bool {
    if caps.is_some_and(|caps| caps.stream) {
        return true;
    }
    stream_netdev_supported(qemu_help)
}

/// Which `reims-ctl` help probe a cached entry belongs to.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the Start probe is consumed by the Stream display profile start flow"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpProbe {
    Create,
    Set,
    Usb,
    Start,
}

impl HelpProbe {
    fn args(self) -> [&'static str; 2] {
        match self {
            Self::Create => super::argv::create_help_args(),
            Self::Set => super::argv::set_help_args(),
            Self::Usb => super::argv::usb_help_args(),
            Self::Start => super::argv::start_help_args(),
        }
    }
}

/// The cached `--help` texts for one `(engine id, reims-ctl content hash)`
/// probe cache key. Each command's text is filled lazily, so asking for
/// `shape_supported` never probes `set` or `usb`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedHelp {
    schema_version: u8,
    engine_id: String,
    tool_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    create: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start: Option<String>,
}

impl CachedHelp {
    fn new(engine_id: &str, tool_sha256: &str) -> Self {
        Self {
            schema_version: PROBE_CACHE_VERSION,
            engine_id: engine_id.to_owned(),
            tool_sha256: tool_sha256.to_owned(),
            create: None,
            set: None,
            usb: None,
            start: None,
        }
    }

    fn get(&self, probe: HelpProbe) -> Option<&str> {
        match probe {
            HelpProbe::Create => self.create.as_deref(),
            HelpProbe::Set => self.set.as_deref(),
            HelpProbe::Usb => self.usb.as_deref(),
            HelpProbe::Start => self.start.as_deref(),
        }
    }

    fn set(&mut self, probe: HelpProbe, text: String) {
        match probe {
            HelpProbe::Create => self.create = Some(text),
            HelpProbe::Set => self.set = Some(text),
            HelpProbe::Usb => self.usb = Some(text),
            HelpProbe::Start => self.start = Some(text),
        }
    }
}

/// Path-safe part of the cache key: the engine id when it is a plain folder
/// name, else its SHA-256 so an arbitrary id cannot escape the portable cache
/// folder. Prefixes keep plain ids and hashed ids in disjoint name spaces.
fn cache_engine_component(engine_id: &str) -> String {
    let plain = !engine_id.is_empty()
        && !matches!(engine_id, "." | "..")
        && engine_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if plain {
        format!("id-{engine_id}")
    } else {
        format!("sha256-{}", sha256_bytes(engine_id.as_bytes()))
    }
}

fn probe_cache_path(root: &Path, engine_id: &str, tool_sha256: &str) -> PathBuf {
    root.join("cache")
        .join("reims-ctl-probes")
        .join(cache_engine_component(engine_id))
        .join(format!("{tool_sha256}.json"))
}

fn load_cached_help(root: &Path, engine_id: &str, tool_sha256: &str) -> Option<CachedHelp> {
    let bytes = std::fs::read(probe_cache_path(root, engine_id, tool_sha256)).ok()?;
    let cached: CachedHelp = serde_json::from_slice(&bytes).ok()?;
    (cached.schema_version == PROBE_CACHE_VERSION
        && cached.engine_id == engine_id
        && cached.tool_sha256 == tool_sha256)
        .then_some(cached)
}

/// Stores `cached` under its `(engine id, reims-ctl content hash)` key. Best
/// effort: cache I/O must never make a probe fail.
fn store_cached_help(root: &Path, cached: &CachedHelp) {
    let path = probe_cache_path(root, &cached.engine_id, &cached.tool_sha256);
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(cached) else {
        return;
    };
    let _ = crate::fsutil::write_atomic(&path, &bytes);
}

/// Resolves one cached `--help` probe for `(engine id, reims-ctl content
/// hash)`, calling `run` only on a miss or a corrupt/mismatched cache entry.
/// A failed probe returns the empty text without caching the failure.
fn cached_probe(
    root: &Path,
    engine_id: &str,
    tool_sha256: &str,
    probe: HelpProbe,
    run: impl FnOnce() -> Option<String>,
) -> String {
    let mut cached = load_cached_help(root, engine_id, tool_sha256)
        .unwrap_or_else(|| CachedHelp::new(engine_id, tool_sha256));
    if let Some(text) = cached.get(probe) {
        return text.to_owned();
    }
    let Some(text) = run() else {
        return String::new();
    };
    cached.set(probe, text.clone());
    store_cached_help(root, &cached);
    text
}

impl CtlClient {
    /// Per-flag capabilities the installed engine manifest declares, or
    /// `None` when the manifest is absent, unreadable, unparsable, or silent
    /// about the `reims-ctl-` flag namespace.
    fn ctl_capabilities(&self) -> Option<CtlCapabilities> {
        let manifest = engine_dir(&self.root, &self.engine_id).join("manifest.json");
        let raw = std::fs::read(manifest).ok()?;
        manifest_ctl_capabilities(&raw)
    }

    fn run_help_probe(&self, args: [&'static str; 2]) -> Option<String> {
        if self.ensure_bin().is_err() {
            return None;
        }
        self.output(args).ok().map(|output| combined(&output))
    }

    /// Cached `--help` text for `probe` under the `(engine id, reims-ctl
    /// content hash)` cache key, probing the tool only on a cache miss or a
    /// corrupt/mismatched entry. Cache I/O is best effort throughout.
    fn probe_help_text(&self, probe: HelpProbe) -> String {
        let bin = self.bin();
        if !bin.is_file() {
            return self.run_help_probe(probe.args()).unwrap_or_default();
        }
        let Ok(tool_sha256) = sha256_file(&bin) else {
            return self.run_help_probe(probe.args()).unwrap_or_default();
        };
        cached_probe(&self.root, &self.engine_id, &tool_sha256, probe, || {
            self.run_help_probe(probe.args())
        })
    }

    /// The effective `create --help` text: when the manifest declares the
    /// `reims-ctl` flag capabilities, a minimal manifest-derived text keeps
    /// [`flag_support`] on the manifest's answer; otherwise the cached
    /// `--help` probe is used.
    pub(super) fn create_help_text(&self) -> String {
        if let Some(caps) = self.ctl_capabilities() {
            return manifest_create_help(&caps);
        }
        self.probe_help_text(HelpProbe::Create)
    }

    /// The effective `set --help` text: manifest capabilities first, then the
    /// cached `set --help` probe fallback.
    pub(super) fn set_help_text(&self) -> String {
        if let Some(caps) = self.ctl_capabilities() {
            return manifest_set_help(&caps);
        }
        self.probe_help_text(HelpProbe::Set)
    }

    /// The effective `usb --help` text: manifest capabilities first, then the
    /// cached `usb --help` probe fallback.
    pub(super) fn usb_help_text(&self) -> String {
        if let Some(caps) = self.ctl_capabilities() {
            return manifest_usb_help(&caps);
        }
        self.probe_help_text(HelpProbe::Usb)
    }

    /// The effective `start --help` text. Stream's per-start flags follow
    /// the cached `--help` probe; the manifest's `reims-ctl-*` namespace
    /// describes create/set/usb flags only.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "consumed by the Stream display profile start flow"
        )
    )]
    pub(super) fn start_help_text(&self) -> String {
        self.probe_help_text(HelpProbe::Start)
    }

    /// The `reims-ctl start` flags the installed bundle advertises.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "consumed by the Stream display profile start flow"
        )
    )]
    pub(super) fn start_flag_support(&self) -> StartFlagSupport {
        start_flag_support(&self.start_help_text())
    }

    /// Whether `reims-ctl start` accepts `--headless`, `--extra-args` and
    /// `--env` — the per-start Stream invocation's flags (engine builds
    /// from `39e3e38a3e` onward).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "consumed by the Stream display profile start flow"
        )
    )]
    pub(crate) fn stream_start_supported(&self) -> bool {
        self.start_flag_support().supports_stream()
    }

    /// Whether the installed engine bundle can run the Stream display
    /// profile: the manifest advertises `window-stream` (authoritative for
    /// the profile gate) and `reims-ctl start` accepts the per-start flags.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "consumed by the Stream display profile start flow"
        )
    )]
    pub(crate) fn window_stream_supported(&self) -> bool {
        crate::vm::engine_supports_window_stream(&self.root, &self.engine_id)
            && self.stream_start_supported()
    }

    /// Whether the installed bundle's `reims-ctl` advertises the
    /// resolution shape grammar in `create --help`: manifest capability
    /// first, else the cached probe fallback.
    pub(crate) fn shape_supported(&self) -> bool {
        flag_support(&self.create_help_text()).shape_supported
    }

    /// The bundled QEMU's `-netdev help` text (empty when the binary is
    /// missing or the probe cannot run, so every netdev reads as
    /// unsupported): the fallback when the manifest is silent about the
    /// `stream` netdev.
    fn qemu_netdev_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        let qemu = tool(&self.root, &self.engine_id, Tool::Qemu);
        if !qemu.is_file() {
            return String::new();
        }
        let mut command = Command::new(&qemu);
        command.args(super::argv::qemu_help_args("-netdev"));
        crate::host_setup::no_console_window(&mut command);
        command
            .output()
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// Whether the installed bundle advertises the `stream` netdev
    /// bridge/off network modes attach through: manifest capability first,
    /// else the `qemu -netdev help` probe.
    pub(crate) fn stream_supported(&self) -> bool {
        stream_supported_from(self.ctl_capabilities(), &self.qemu_netdev_help_text())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CAP_CREATE_DISK_CACHE, CAP_CREATE_DISPLAYS, CAP_CREATE_FORWARD, CAP_CREATE_GRAPHICS,
        CAP_CREATE_SHAPE, CAP_NETDEV_STREAM, CAP_SET_DISK_CACHE, CAP_SET_DISK_CONTROLLER,
        CAP_USB_ADD, CachedHelp, CtlCapabilities, HelpProbe, StartFlagSupport, cached_probe,
        flag_support, load_cached_help, manifest_create_help, manifest_ctl_capabilities,
        probe_cache_path, start_flag_support, store_cached_help, stream_netdev_supported,
        stream_supported_from,
    };
    use reims_engine_mgr::{Tool, sha256_file, tool};
    use std::cell::Cell;
    use std::path::Path;

    const HASH_OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ENGINE: &str = "win64-master-test";

    fn write_manifest(root: &Path, engine: &str, json: &str) {
        let dir = root.join("engines").join(engine);
        std::fs::create_dir_all(&dir).expect("engine dir");
        std::fs::write(dir.join("manifest.json"), json).expect("manifest");
    }

    /// Writes bytes at the bundle's `reims-ctl` path and returns their
    /// content hash. The file never needs to be executable for cache tests:
    /// only its content hash is read before the cached text is returned.
    fn write_fake_tool(root: &Path, engine: &str, bytes: &[u8]) -> String {
        let bin = tool(root, engine, Tool::ReimsCtl);
        if let Some(parent) = bin.parent() {
            std::fs::create_dir_all(parent).expect("bin dir");
        }
        std::fs::write(&bin, bytes).expect("fake reims-ctl");
        sha256_file(&bin).expect("hash fake reims-ctl")
    }

    fn seed_help(root: &Path, engine: &str, hash: &str, probe: HelpProbe, text: &str) {
        let mut cached =
            load_cached_help(root, engine, hash).unwrap_or_else(|| CachedHelp::new(engine, hash));
        cached.set(probe, text.to_owned());
        store_cached_help(root, &cached);
    }

    fn seed_advertising_probes(root: &Path, engine: &str, hash: &str) {
        seed_help(
            root,
            engine,
            hash,
            HelpProbe::Create,
            "usage: reims-ctl create [--graphics <mode>] [--forward <rule>] \
             [--resolution WIDTH:HEIGHT] [--displays <N>] [--disk-cache <mode>]",
        );
        seed_help(
            root,
            engine,
            hash,
            HelpProbe::Set,
            "usage: reims-ctl set [--disk-controller <CONTROLLER>] [--disk-cache <mode>]",
        );
        seed_help(
            root,
            engine,
            hash,
            HelpProbe::Usb,
            "usage: reims-ctl usb [--add <id>]",
        );
    }

    fn all_ctl_capabilities() -> Vec<&'static str> {
        vec![
            CAP_CREATE_GRAPHICS,
            CAP_CREATE_FORWARD,
            CAP_CREATE_SHAPE,
            CAP_CREATE_DISPLAYS,
            CAP_SET_DISK_CONTROLLER,
            CAP_USB_ADD,
            CAP_CREATE_DISK_CACHE,
            CAP_SET_DISK_CACHE,
            CAP_NETDEV_STREAM,
        ]
    }

    #[test]
    fn manifest_ctl_capabilities_read_the_authoritative_flag_set() {
        let all = all_ctl_capabilities();
        let raw = format!(
            r#"{{"capabilities":["host-drop","vm-suspend",{}]}}"#,
            all.iter()
                .map(|name| format!("\"{name}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(
            manifest_ctl_capabilities(raw.as_bytes()),
            Some(CtlCapabilities {
                graphics: true,
                forwards: true,
                shape: true,
                displays: true,
                disk_controller: true,
                usb: true,
                disk_cache_create: true,
                disk_cache_set: true,
                stream: true,
            })
        );

        // Capability-false: an authoritative manifest that omits a flag
        // declares it unsupported, even though every other flag is listed.
        let partial = manifest_ctl_capabilities(
            format!(r#"{{"capabilities":["{CAP_CREATE_GRAPHICS}"]}}"#).as_bytes(),
        )
        .expect("partial manifest speaks");
        assert_eq!(
            partial,
            CtlCapabilities {
                graphics: true,
                ..CtlCapabilities::default()
            }
        );

        // An unknown name in the namespace still makes the manifest
        // authoritative, and advertises no known flag.
        assert_eq!(
            manifest_ctl_capabilities(br#"{"capabilities":["reims-ctl-future-flag"]}"#),
            Some(CtlCapabilities::default())
        );

        // Capability-absent / silent manifests keep the probe fallback.
        for raw in [
            br#"{"capabilities":["host-drop","vm-suspend","win32-native-aio","arm-beta"]}"#
                .as_slice(),
            br#"{"capabilities":[]}"#.as_slice(),
            br#"{}"#.as_slice(),
            b"not json".as_slice(),
        ] {
            assert_eq!(
                manifest_ctl_capabilities(raw),
                None,
                "silent manifest must fall back: {}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn capability_true_is_primary_without_any_help_probe() {
        let root = tempfile::tempdir().expect("temp dir");
        let all = all_ctl_capabilities();
        let raw = format!(
            r#"{{"capabilities":[{}]}}"#,
            all.iter()
                .map(|name| format!("\"{name}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        write_manifest(root.path(), ENGINE, &raw);
        let client = crate::actions::CtlClient::at(root.path(), ENGINE);
        // No reims-ctl or QEMU binary exists: every true bit below can only
        // come from the manifest, never from a probe.
        let flags = flag_support(&client.create_help_text());
        assert!(flags.graphics_supported);
        assert!(flags.forwards_supported);
        assert!(flags.shape_supported);
        assert!(flags.displays_supported);
        assert!(flags.disk_cache_supported);
        assert!(client.set_help_text().contains("--disk-controller"));
        assert!(client.set_help_text().contains("--disk-cache"));
        assert!(client.usb_help_text().contains("--add"));
        assert!(client.shape_supported());
        assert!(client.stream_supported());
    }

    #[test]
    fn capability_false_overrides_an_advertising_help_probe() {
        let root = tempfile::tempdir().expect("temp dir");
        let hash = write_fake_tool(root.path(), ENGINE, b"fake reims-ctl");
        seed_advertising_probes(root.path(), ENGINE, &hash);
        // The cached probes advertise every flag; the manifest declares only
        // --graphics and is therefore authoritative false for all the rest.
        write_manifest(
            root.path(),
            ENGINE,
            &format!(r#"{{"capabilities":["{CAP_CREATE_GRAPHICS}"]}}"#),
        );
        let client = crate::actions::CtlClient::at(root.path(), ENGINE);
        let create_help = client.create_help_text();
        let flags = flag_support(&create_help);
        assert!(flags.graphics_supported);
        assert!(!flags.forwards_supported);
        assert!(!flags.shape_supported);
        assert!(!flags.displays_supported);
        assert!(!flags.disk_cache_supported);
        assert!(!create_help.contains("--forward"));
        assert!(!create_help.contains("WIDTH:HEIGHT"));
        assert!(!create_help.contains("--displays"));
        assert!(!client.set_help_text().contains("--disk-controller"));
        assert!(!client.set_help_text().contains("--disk-cache"));
        assert!(!client.usb_help_text().contains("--add"));
        assert!(!client.shape_supported());
        // Stream is not a reims-ctl flag: the manifest neither asserts nor
        // denies it, so this falls through to the QEMU probe, which reads
        // unsupported here only because no QEMU binary is installed.
        assert!(!client.stream_supported());
    }

    #[test]
    fn capability_absent_falls_back_to_the_cached_help_probe() {
        let root = tempfile::tempdir().expect("temp dir");
        let hash = write_fake_tool(root.path(), ENGINE, b"older reims-ctl");
        seed_advertising_probes(root.path(), ENGINE, &hash);
        // Both an older manifest carrying only semantic capabilities and a
        // missing manifest are silent about reims-ctl flags.
        write_manifest(
            root.path(),
            ENGINE,
            r#"{"capabilities":["host-drop","vm-suspend","win32-native-aio","arm-beta"]}"#,
        );
        let missing_engine = "win64-missing-manifest";
        let missing_hash = write_fake_tool(root.path(), missing_engine, b"older reims-ctl");
        seed_advertising_probes(root.path(), missing_engine, &missing_hash);
        for engine in [ENGINE, missing_engine] {
            let client = crate::actions::CtlClient::at(root.path(), engine);
            let flags = flag_support(&client.create_help_text());
            assert!(flags.graphics_supported);
            assert!(flags.forwards_supported);
            assert!(flags.shape_supported);
            assert!(flags.displays_supported);
            assert!(flags.disk_cache_supported);
            assert!(client.set_help_text().contains("--disk-controller"));
            assert!(client.usb_help_text().contains("--add"));
            assert!(client.shape_supported());
        }
        // The stream netdev is still QEMU's probe when the manifest is silent;
        // without a QEMU binary it stays unsupported.
        let client = crate::actions::CtlClient::at(root.path(), ENGINE);
        assert!(!client.stream_supported());
        assert!(stream_netdev_supported("socket\nstream\n"));
    }

    #[test]
    fn an_unrelated_ctl_capability_does_not_disable_the_stream_netdev_probe() {
        // `stream` is a QEMU fact, not a reims-ctl flag: a manifest that
        // speaks the reims-ctl namespace but never lists
        // `reims-ctl-netdev-stream` must leave the decision to the
        // `qemu -netdev help` probe.
        let unrelated = CtlCapabilities {
            graphics: true,
            ..CtlCapabilities::default()
        };
        assert!(
            stream_supported_from(Some(unrelated), "netdev types:\nsocket\nstream\n"),
            "an unrelated ctl capability must not hide QEMU's stream netdev"
        );
        // Listing the capability asserts stream without any help text.
        let listed = CtlCapabilities {
            stream: true,
            ..CtlCapabilities::default()
        };
        assert!(stream_supported_from(Some(listed), ""));
        // Without a manifest, or with help text lacking stream, it stays off.
        assert!(stream_supported_from(None, "stream"));
        assert!(!stream_supported_from(None, "socket"));
        assert!(!stream_supported_from(Some(unrelated), "socket"));
        // The capability-false override still covers the actual reims-ctl
        // flags: the same manifest omits --forward from the create help.
        assert!(!flag_support(&manifest_create_help(&unrelated)).forwards_supported);
    }

    #[test]
    fn help_probes_are_read_from_the_cache_at_every_call_site() {
        let root = tempfile::tempdir().expect("temp dir");
        // A file that cannot run as a command: a cache miss would probe it,
        // fail, and return empty help text - so non-empty text below can
        // only come from the cached entry, never from a re-run.
        let hash = write_fake_tool(root.path(), ENGINE, b"not an executable tool");
        seed_advertising_probes(root.path(), ENGINE, &hash);
        let client = crate::actions::CtlClient::at(root.path(), ENGINE);
        for _ in 0..3 {
            assert!(client.create_help_text().contains("--graphics"));
            assert!(client.set_help_text().contains("--disk-controller"));
            assert!(client.usb_help_text().contains("--add"));
        }
        // The manifest, when it speaks, is preferred over even the cache.
        write_manifest(
            root.path(),
            ENGINE,
            &format!(r#"{{"capabilities":["{CAP_CREATE_GRAPHICS}"]}}"#),
        );
        let help = client.create_help_text();
        assert!(help.contains("--graphics"));
        assert!(!help.contains("--forward"), "{help}");
    }

    #[test]
    fn cache_hits_by_engine_and_tool_hash_and_misses_for_each_key_part() {
        let root = tempfile::tempdir().expect("temp dir");
        let path = probe_cache_path(root.path(), ENGINE, HASH_OLD);
        assert!(
            path.starts_with(root.path().join("cache")),
            "cache lives under the portable root cache dir: {}",
            path.display()
        );
        assert!(
            path.to_string_lossy().contains(ENGINE),
            "path carries the engine id component: {}",
            path.display()
        );
        assert!(
            path.to_string_lossy().contains(HASH_OLD),
            "path carries the reims-ctl content hash: {}",
            path.display()
        );
        assert_ne!(path, probe_cache_path(root.path(), ENGINE, HASH_NEW));
        assert_ne!(
            path,
            probe_cache_path(root.path(), "linux64-master-test", HASH_OLD)
        );
        // A path-traversal engine id is hashed under the cache folder.
        let weird = probe_cache_path(root.path(), "../escape", HASH_OLD);
        assert!(weird.starts_with(root.path().join("cache")));

        let mut cached = CachedHelp::new(ENGINE, HASH_OLD);
        cached.set(HelpProbe::Create, String::from("cached create"));
        store_cached_help(root.path(), &cached);

        let ran = Cell::new(false);
        let hit = cached_probe(root.path(), ENGINE, HASH_OLD, HelpProbe::Create, || {
            ran.set(true);
            Some(String::from("fresh"))
        });
        assert_eq!(hit, "cached create");
        assert!(!ran.get(), "a cache hit must not run the probe");

        // Same key, different probe: miss that fills the entry lazily.
        let set = cached_probe(root.path(), ENGINE, HASH_OLD, HelpProbe::Set, || {
            Some(String::from("fresh set"))
        });
        assert_eq!(set, "fresh set");
        assert_eq!(
            cached_probe(root.path(), ENGINE, HASH_OLD, HelpProbe::Create, || {
                panic!("still a hit after filling another probe")
            }),
            "cached create"
        );
        assert_eq!(
            load_cached_help(root.path(), ENGINE, HASH_OLD)
                .expect("entry persisted")
                .get(HelpProbe::Set),
            Some("fresh set")
        );

        // Changed tool content hash is a miss even for the same engine id.
        let new_hash = cached_probe(root.path(), ENGINE, HASH_NEW, HelpProbe::Create, || {
            Some(String::from("new tool"))
        });
        assert_eq!(new_hash, "new tool");
        assert_eq!(
            load_cached_help(root.path(), ENGINE, HASH_OLD)
                .expect("old entry untouched")
                .get(HelpProbe::Create),
            Some("cached create")
        );
        // Another engine id is a miss even with the same tool content hash.
        let other_engine = cached_probe(
            root.path(),
            "linux64-master-test",
            HASH_OLD,
            HelpProbe::Create,
            || Some(String::from("other engine")),
        );
        assert_eq!(other_engine, "other engine");
    }

    #[test]
    fn corrupt_cache_entry_falls_back_to_a_fresh_probe_and_is_replaced() {
        let root = tempfile::tempdir().expect("temp dir");
        let path = probe_cache_path(root.path(), ENGINE, HASH_OLD);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("cache dir");
        }
        std::fs::write(&path, b"{not valid json").expect("corrupt cache");
        assert!(load_cached_help(root.path(), ENGINE, HASH_OLD).is_none());

        let calls = Cell::new(0);
        let first = cached_probe(root.path(), ENGINE, HASH_OLD, HelpProbe::Create, || {
            calls.set(calls.get() + 1);
            Some(String::from("reprobed"))
        });
        assert_eq!(first, "reprobed");
        assert_eq!(calls.get(), 1);

        let second = cached_probe(root.path(), ENGINE, HASH_OLD, HelpProbe::Create, || {
            calls.set(calls.get() + 1);
            Some(String::from("should not run"))
        });
        assert_eq!(second, "reprobed");
        assert_eq!(calls.get(), 1, "the replacement entry must now hit");

        // An entry whose path exists but whose stored key fields disagree is
        // treated as corrupt too.
        let mut wrong = CachedHelp::new(ENGINE, HASH_OLD);
        wrong.set(HelpProbe::Create, String::from("wrong key"));
        store_cached_help(root.path(), &wrong);
        let mismatched = std::fs::read_to_string(&path)
            .expect("cache text")
            .replace(HASH_OLD, HASH_NEW);
        std::fs::write(&path, mismatched).expect("tampered cache");
        assert!(load_cached_help(root.path(), ENGINE, HASH_OLD).is_none());
        let recovered = cached_probe(root.path(), ENGINE, HASH_OLD, HelpProbe::Create, || {
            Some(String::from("recovered"))
        });
        assert_eq!(recovered, "recovered");
        assert_eq!(
            load_cached_help(root.path(), ENGINE, HASH_OLD)
                .expect("repaired cache")
                .get(HelpProbe::Create),
            Some("recovered")
        );
    }

    /// The Stream start gate: `window-stream` in the manifest is
    /// authoritative, and the three per-start flags come from the cached
    /// `start --help` probe.
    #[test]
    fn window_stream_gate_needs_capability_and_start_flags() {
        const START_HELP: &str = "usage: reims-ctl start <NAME> [--headless] \
            [--extra-args <EXTRA_ARGS>] [--env <ENV>]...";
        let all = start_flag_support(START_HELP);
        assert_eq!(
            all,
            StartFlagSupport {
                headless: true,
                extra_args: true,
                env: true,
            }
        );
        assert!(all.supports_stream());
        assert!(
            !start_flag_support("usage: reims-ctl start <NAME> [--headless]").supports_stream()
        );
        assert!(!start_flag_support("usage: reims-ctl start <NAME>").supports_stream());
        assert_eq!(
            start_flag_support("usage: reims-ctl start [--extra-args <X>] [--env <E>]"),
            StartFlagSupport {
                headless: false,
                extra_args: true,
                env: true,
            }
        );

        let root = tempfile::tempdir().expect("temp dir");
        let hash = write_fake_tool(root.path(), ENGINE, b"stream reims-ctl");
        seed_help(root.path(), ENGINE, &hash, HelpProbe::Start, START_HELP);
        // Past the manifest cache: the manifest is read fresh on each call,
        // so the start help only needs seeding once.
        let client = crate::actions::CtlClient::at(root.path(), ENGINE);
        assert!(client.stream_start_supported());
        assert!(
            !client.window_stream_supported(),
            "no manifest capability means no Stream"
        );
        write_manifest(
            root.path(),
            ENGINE,
            r#"{"capabilities":["window-stream","vm-suspend"]}"#,
        );
        assert!(client.window_stream_supported());
        assert!(crate::engine_supports_window_stream(root.path(), ENGINE));
        assert!(crate::vm::engine_supports_window_stream(
            root.path(),
            ENGINE
        ));

        // An old reims-ctl without the start flags fails the gate even with
        // the capability advertised.
        let old_hash = write_fake_tool(root.path(), ENGINE, b"older reims-ctl");
        seed_help(
            root.path(),
            ENGINE,
            &old_hash,
            HelpProbe::Start,
            "usage: reims-ctl start <NAME> [--headless]",
        );
        assert!(!client.stream_start_supported());
        assert!(!client.window_stream_supported());
        assert!(!crate::vm::engine_supports_window_stream(
            root.path(),
            "missing-engine"
        ));
    }

    #[test]
    fn cache_key_invalidates_when_the_tool_file_changes() {
        let root = tempfile::tempdir().expect("temp dir");
        let bin = root.path().join("reims-ctl.bin");
        std::fs::write(&bin, b"version one").expect("write tool v1");
        let old_hash = sha256_file(&bin).expect("hash v1");
        std::fs::write(&bin, b"version two changed").expect("write tool v2");
        let new_hash = sha256_file(&bin).expect("hash v2");
        assert_ne!(old_hash, new_hash);
        let old_path = probe_cache_path(root.path(), ENGINE, &old_hash);
        let new_path = probe_cache_path(root.path(), ENGINE, &new_hash);
        assert_ne!(old_path, new_path);
        let mut cached = CachedHelp::new(ENGINE, &old_hash);
        cached.set(HelpProbe::Create, String::from("old help"));
        store_cached_help(root.path(), &cached);
        assert!(load_cached_help(root.path(), ENGINE, &new_hash).is_none());
        assert_eq!(
            load_cached_help(root.path(), ENGINE, &old_hash)
                .expect("old entry")
                .get(HelpProbe::Create),
            Some("old help")
        );
    }
}
