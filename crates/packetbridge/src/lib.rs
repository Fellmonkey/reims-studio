//! User-space Ethernet bridge between QEMU guests and a physical uplink:
//! the port of the Reims-Go `packetbridge` + management relay. On Windows
//! one Npcap capture set is shared per uplink by a hub (one capture, many
//! VM sockets); guest chardevs speak the QEMU stream format — 4-byte
//! big-endian length-prefixed Ethernet frames — over AF_UNIX sockets in a
//! per-VM directory. On Linux the guest's main NIC never enters this hub:
//! it is a kernel TAP device on a host bridge (this crate only enumerates
//! adapters, resolves an uplink by key and probes the TAP prerequisites
//! there — see the scope limits below).
//!
//! Scope limits of the MVP, all surfaced as explicit errors rather than
//! silent degradation:
//!
//! * Wireless uplinks are rejected (`Error::Unsupported`); only wired
//!   passthrough translation is implemented (see `frame`).
//! * Peer authorization is the closed-directory model plus a same-user
//!   check on Unix (`SO_PEERCRED` on Linux/Android; Windows keeps the
//!   directory ACL). The full PID/image/pidfile check from Go is a follow-up.
//! * The capture hub above is the Windows path (Npcap). On Linux the
//!   guest NIC never enters this hub: the kernel TAP + bridge path is
//!   used instead, and this crate only enumerates adapters, resolves an
//!   uplink by key and probes the TAP prerequisites (iproute2,
//!   `/dev/net/tun`) — see `adapters_linux`/`uplink_linux`. There is
//!   deliberately no Linux capture backend: `Bridge::open` and
//!   [`available`] stay Windows-capture surfaces, and Linux callers must
//!   not use them for the main NIC (the app's Linux lifecycle does not).
//!   Other non-Windows platforms keep the honest `Unsupported` stubs.
//!
//! Direct `extern` FFI is used for `wpcap.dll`, `iphlpapi.dll` and
//! `ws2_32.dll` instead of `windows-sys` because the workspace
//! architecture gate confines the `windows-sys` bindings to the platform
//! layer. All `unsafe` is confined to the FFI modules (`pcap_windows`,
//! `tap_windows`, `adapters_windows`, `uplink_windows`, `unix_sock`).

pub mod frame;
pub mod host;
pub mod relay;

mod capture;
mod guest_conn;
mod stream;
mod unix_sock;

#[cfg(feature = "bench-api")]
#[doc(hidden)]
pub mod bench_api;

pub use stream::{read_stream_frame, write_stream_frame};

#[cfg(not(any(windows, target_os = "linux")))]
mod adapters_other;
// The Linux sysfs modules are pure filesystem parsing plus PATH probing,
// so they also compile under `cfg(test)` on every host: their fixture
// tests then run on a Windows development machine too. Non-test Windows
// builds exclude them entirely, so no dead code is emitted there.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "Linux backend; only dispatched on Linux, exercised by tests elsewhere"
    )
)]
mod adapters_linux;
#[cfg(windows)]
mod adapters_windows;
#[cfg(not(windows))]
mod pcap_other;
#[cfg(windows)]
mod pcap_windows;
#[cfg(windows)]
mod tap_windows;
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "Linux backend; only dispatched on Linux, exercised by tests elsewhere"
    )
)]
mod uplink_linux;
#[cfg(not(any(windows, target_os = "linux")))]
mod uplink_other;
#[cfg(windows)]
mod uplink_windows;
// The GUID/speed/UTF-16/wireless/stack-BFS logic behind the Windows FFI
// modules is pure, so it also compiles under `cfg(test)` on every host
// (same pattern as the Linux sysfs modules above): its tests then run on
// Linux CI too. Non-test non-Windows builds exclude it entirely.
#[cfg(any(windows, test))]
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "Windows pure helpers; only dispatched on Windows, exercised by tests elsewhere"
    )
)]
mod windows_pure;

// The TAP-Windows registry-row/ioctl/wait helpers behind `tap_windows` are
// pure too, so they also compile under `cfg(test)` on every host (same
// pattern as `windows_pure` above): their tables run on the Linux CI leg
// while the FFI wrappers stay `cfg(windows)`-only in `tap_windows`.
#[cfg(any(windows, test))]
mod tap_pure;

// One link-speed spelling for the Windows and Linux adapter backends;
// compiled only where at least one backend (or a test) uses it.
#[cfg(any(windows, target_os = "linux", test))]
mod link_speed;

#[cfg(target_os = "linux")]
use adapters_linux as adapters_impl;
#[cfg(not(any(windows, target_os = "linux")))]
use adapters_other as adapters_impl;
#[cfg(windows)]
use adapters_windows as adapters_impl;
#[cfg(not(windows))]
use pcap_other as pcap_impl;
#[cfg(windows)]
use pcap_windows as pcap_impl;
#[cfg(target_os = "linux")]
use uplink_linux as uplink_impl;
#[cfg(not(any(windows, target_os = "linux")))]
use uplink_other as uplink_impl;
#[cfg(windows)]
use uplink_windows as uplink_impl;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture::CaptureDevice;
use frame::Translator;
use guest_conn::{ConnHandles, accept_loop, write_loop};
use host::{HostLink, normalize_host_frames};
use stream::stream_packet;
use unix_sock::{UnixListener, UnixStream};

/// Bounded per-bridge guest send queue (Go `bridgeSendQueueSize`).
pub const BRIDGE_SEND_QUEUE_SIZE: usize = 512;
/// Single-frame write stall budget toward a guest that stopped reading.
pub const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Minimum Ethernet frame size carried by the chardev stream.
pub const MIN_FRAME_SIZE: usize = 14;
/// Maximum Ethernet frame size carried by the chardev stream.
pub const MAX_FRAME_SIZE: usize = 65_536;
/// The one honest sentence for a wireless uplink, on every platform:
/// Wi-Fi bridging without WDS cannot carry the guest's MAC, so wireless
/// uplinks are refused instead of silently degrading.
pub const WIRELESS_UPLINK_UNSUPPORTED: &str =
    "wireless (WLAN) uplink translation is not implemented in packetbridge MVP; use a wired uplink";
/// The kernel bridge the Linux TAP path shares when the selected
/// uplink is a physical interface (created once by the Doctor's
/// `bridge-prepare` fix, never torn down by a VM stop).
pub const LINUX_DEFAULT_BRIDGE: &str = "reimsbr0";

/// Errors reported by packetbridge.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Feature exists in the design but is not implemented (yet).
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// A legacy TCP endpoint (or missing socket path) was supplied; the
    /// bridge only speaks AF_UNIX.
    #[error("legacy transport: AF_UNIX socket path required, TCP port must be 0")]
    LegacyTransport,
    /// Guest MAC failed to parse or is not a unicast address.
    #[error("invalid guest MAC address: {0}")]
    InvalidMac(String),
    /// No adapter matches the requested GUID/index pair.
    #[error("adapter not found")]
    AdapterMissing,
    /// The adapter GUID string did not parse.
    #[error("invalid adapter GUID")]
    AdapterGuidInvalid,
    /// More than one IP-carrying upper interface matches the stack walk.
    #[error("ambiguous adapter selection")]
    AdapterAmbiguous,
    /// The selected uplink is not operationally up.
    #[error("uplink is down")]
    UplinkDown,
    /// A Linux kernel-TAP bridge prerequisite is missing (the named
    /// item: the `ip` command from iproute2, or the `/dev/net/tun`
    /// device). Only the Linux `available_linux` probe reports this.
    #[error("linux bridge prerequisite missing: {0}")]
    LinuxBridgePrerequisite(&'static str),
    /// A direct Win32 API call failed.
    #[error("win32 {api} failed with code {code}")]
    WindowsApi {
        /// API that failed.
        api: &'static str,
        /// Win32 error code.
        code: u32,
    },
    /// Npcap binaries are not installed.
    #[error("npcap is not installed (wpcap.dll/Packet.dll missing)")]
    NpcapMissing,
    /// The installed Npcap is too old for per-handle send modes.
    #[error("npcap does not support per-handle send modes (needs Npcap 1.83+)")]
    NpcapHostUnsupported,
    /// `pcap_create` failed.
    #[error("pcap_create failed")]
    PcapOpen,
    /// A `pcap_set_*` call failed.
    #[error("pcap settings failed")]
    PcapSettings,
    /// `pcap_activate` failed.
    #[error("pcap_activate failed")]
    PcapActivate,
    /// The link type is not Ethernet.
    #[error("pcap link type is not Ethernet")]
    PcapLinkType,
    /// BPF filter compilation failed.
    #[error("pcap filter compile failed")]
    PcapFilterCompile,
    /// BPF filter installation failed.
    #[error("pcap filter apply failed")]
    PcapFilterApply,
    /// `pcap_setnonblock` failed.
    #[error("pcap_setnonblock failed")]
    PcapNonBlock,
    /// The capture device disconnected.
    #[error("pcap device disconnected")]
    PcapDisconnected,
    /// `pcap_sendpacket` failed.
    #[error("pcap_sendpacket failed")]
    PcapSend,
    /// The capture is shutting down.
    #[error("capture closed")]
    CaptureClosed,
    /// A frame length was outside the accepted range.
    #[error("frame length {0} out of range")]
    FrameLength(usize),
    /// The bridge was closed while waiting for a guest connection.
    #[error("bridge closed")]
    BridgeClosed,
    /// Timed out waiting for the guest chardev to connect.
    #[error("timed out waiting for guest connection")]
    ConnectTimeout,
    /// Underlying I/O error.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A physical adapter that can serve as a bridge uplink.
#[derive(Clone, Debug)]
pub struct Adapter {
    /// The stable selection key callers store and resolve by: the
    /// normalized GUID on Windows (see [`normalize_adapter_key`]), the
    /// interface name on Linux (`eth0`, `br0`, ...). Resolution goes
    /// through [`resolve_by_key`] on every platform, so the app layer
    /// never re-implements matching.
    pub key: String,
    /// Interface index (matches `BridgeConfig::adapter_index` on
    /// Windows; the Linux `ifindex` there).
    pub index: u32,
    /// Interface GUID in `{...}` form (Npcap device suffix). Empty on
    /// Linux, where interfaces have no GUID; kept for Windows UI
    /// compatibility with stored `vm.toml` values.
    pub guid: String,
    /// Interface alias (user-visible name). On Linux this is the
    /// interface name itself.
    pub name: String,
    /// Driver description. Empty on Linux (sysfs carries none).
    pub description: String,
    /// `"Up"` or `"Disconnected"`. On Linux an `unknown` operstate
    /// (common for bridges) reads as `"Disconnected"`: the picker
    /// treats it as not-yet-carrying, while resolution only refuses an
    /// explicit `down`.
    pub status: String,
    /// Transmit link speed, human-readable. Empty when the host does
    /// not report one (Linux `-1`).
    pub speed: String,
    /// Whether the adapter is a WLAN device. Wireless uplinks are
    /// rejected by this MVP; the flag exists for UI honesty.
    pub wireless: bool,
    /// Whether this is the loopback device. Loopback adapters stay in
    /// the listing marked with this flag (rather than being filtered
    /// out here) so the UI decides how to present them; resolution
    /// always refuses them.
    pub loopback: bool,
    /// Whether this interface is itself a kernel bridge (Linux only;
    /// always `false` on Windows).
    pub is_bridge: bool,
    /// The bridge this interface is a member of, when known (Linux
    /// only; always `None` on Windows).
    pub bridge_of: Option<String>,
    /// Bridge member interface names, for a bridge adapter (Linux
    /// only; empty elsewhere).
    pub members: Vec<String>,
}

/// Result of resolving one selected adapter to a capture endpoint.
#[derive(Clone, Debug)]
pub struct ResolvedUplink {
    /// The key the caller resolved by (see [`Adapter::key`]).
    pub key: String,
    /// Interface name: the alias on Windows, the interface name on
    /// Linux. On Linux this is what `ip link set ... master` names.
    pub name: String,
    /// Index the caller selected.
    pub physical_index: u32,
    /// Index of the IP-carrying interface (may equal `physical_index`;
    /// on Linux always equal — the kernel bridge, not a capture GUID,
    /// is the carrier).
    pub carrier_index: u32,
    /// GUID of the interface Npcap opens. On Linux there is no capture
    /// GUID: this carries the interface name so the field stays
    /// meaningful as "what identifies the uplink" without inventing a
    /// GUID. Linux callers must use [`ResolvedUplink::name`]/
    /// [`ResolvedUplink::key`], never open a capture with it.
    pub capture_guid: String,
    /// MAC of the carrier interface.
    pub mac: [u8; 6],
    /// Carrier MTU.
    pub mtu: u32,
    /// Whether the uplink is wireless.
    pub wireless: bool,
    /// Whether the uplink is itself a kernel bridge (Linux only).
    pub is_bridge: bool,
    /// The bridge this interface belongs to, when it is a port (Linux
    /// only).
    pub bridge_of: Option<String>,
}

/// The Windows adapter-selection normalization, shared by every
/// matching path: trim whitespace, strip surrounding braces, lowercase.
/// Stored `vm.toml` values spelled `"{GUID}"` keep matching because
/// both sides pass through here. Trim and brace-stripping repeat until
/// stable so whitespace *inside* the braces (`"{ abc }"`) normalizes in
/// one pass — the function is idempotent, as selection keys are compared
/// after arbitrary re-normalization.
pub fn normalize_adapter_key(key: &str) -> String {
    let mut normalized = key.trim();
    loop {
        let next = normalized.trim_matches(|ch| ch == '{' || ch == '}').trim();
        if next == normalized {
            break;
        }
        normalized = next;
    }
    normalized.to_ascii_lowercase()
}

/// Whether `adapter` is the one `stored` (a persisted selection key)
/// names. Windows compares normalized GUIDs (either spelling);
/// Linux compares the interface name exactly after trimming (names
/// are case-sensitive there, and conventionally lowercase).
pub fn adapter_matches_key(adapter: &Adapter, stored: &str) -> bool {
    #[cfg(windows)]
    {
        !normalize_adapter_key(stored).is_empty()
            && (normalize_adapter_key(&adapter.guid) == normalize_adapter_key(stored)
                || adapter.key == normalize_adapter_key(stored))
    }
    #[cfg(target_os = "linux")]
    {
        adapter.key == stored.trim()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (adapter, stored);
        false
    }
}

/// The Linux kernel-TAP bridge path's host prerequisites: the
/// `ip` command (iproute2) that creates/attaches the TAP and bridge,
/// and `/dev/net/tun`, which the TAP device comes from. Probed by
/// [`linux_prerequisites`]; off Linux both stay `false` because the
/// TAP path does not exist there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinuxBridgePrerequisites {
    /// `ip` found on `PATH` as an executable file.
    pub iproute2: bool,
    /// `/dev/net/tun` exists.
    pub tun_device: bool,
}

impl LinuxBridgePrerequisites {
    /// Whether every prerequisite is present.
    pub fn is_ready(&self) -> bool {
        self.iproute2 && self.tun_device
    }

    /// The missing prerequisites, named for user-facing sentences.
    pub fn missing(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.iproute2 {
            missing.push("iproute2 (ip command)");
        }
        if !self.tun_device {
            missing.push("/dev/net/tun device");
        }
        missing
    }
}

/// Probes the [`LinuxBridgePrerequisites`] on this host. Off Linux
/// this returns the all-missing default without touching the host:
/// the values are only meaningful where the TAP path can run.
pub fn linux_prerequisites() -> LinuxBridgePrerequisites {
    #[cfg(target_os = "linux")]
    {
        uplink_impl::prerequisites()
    }
    #[cfg(not(target_os = "linux"))]
    {
        LinuxBridgePrerequisites::default()
    }
}

/// Whether the Linux kernel-TAP bridge path can run on this host.
/// This — not [`available`] — is the availability probe Linux callers
/// use; [`available`] keeps meaning "the Windows capture backend".
pub fn linux_tap_available() -> Result<(), Error> {
    #[cfg(target_os = "linux")]
    {
        uplink_impl::available_linux()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(Error::Unsupported(
            "Linux TAP bridging is only available on Linux",
        ))
    }
}

/// Resolves a stored adapter selection key to its uplink on this
/// platform: the single matching point every caller (app lifecycle,
/// Doctor checks) shares, so stored `"{GUID}"` values keep matching
/// on Windows and interface names match on Linux.
pub fn resolve_by_key(key: &str) -> Result<ResolvedUplink, Error> {
    uplink_impl::resolve_by_key(key)
}

/// The deterministic per-VM TAP interface name for the Linux bridge
/// path: `reims-<vm-safe>-<hash4>`, at most 15 bytes (`IFNAMSIZ`
/// includes the NUL, so 15 usable). `<vm-safe>` is the VM name
/// lowercased with every non `[a-z0-9-]` character folded to `-`,
/// trimmed and truncated so the total fits; `<hash4>` is the low 16
/// bits of the name's FNV-1a hash, keeping truncated names distinct.
/// Pure and platform-independent: registration (owned fragments) and
/// the Linux start path derive the same name from the VM name.
pub fn tap_ifname_for(vm_name: &str) -> String {
    const PREFIX: &str = "reims-";
    // 6 (prefix) + safe + 1 (separator) + 4 (hash) <= 15.
    const SAFE_BUDGET: usize = 4;
    let folded: String = vm_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' {
                ch
            } else if ch.is_ascii_uppercase() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = folded.trim_matches('-');
    let mut safe = if trimmed.is_empty() {
        String::from("vm")
    } else {
        trimmed.to_owned()
    };
    safe.truncate(SAFE_BUDGET);
    let safe = safe.trim_end_matches('-');
    let safe = if safe.is_empty() { "vm" } else { safe };
    let hash = reims_core::units::fnv1a(vm_name.as_bytes()) & 0xffff;
    let name = format!("{PREFIX}{safe}-{hash:04x}");
    debug_assert!(name.len() <= 15, "tap name must fit IFNAMSIZ: {name}");
    name
}

/// Parses a MAC address (`52:54:00:11:22:33` or `52-54-00-11-22-33`),
/// delegating to the shared core parser and mapping its failure onto
/// this crate's [`Error::InvalidMac`] with the original text.
pub fn parse_mac(text: &str) -> Result<[u8; 6], Error> {
    reims_core::contracts::io::parse_mac_address(text)
        .map_err(|_| Error::InvalidMac(text.to_string()))
}

/// Rejects legacy TCP endpoints before any resource is opened (Go
/// `RequireUnixEndpoint`): a non-empty socket path and port 0 are required.
pub fn require_unix_endpoint(path: &Path, legacy_port: u32) -> Result<(), Error> {
    let empty = path.as_os_str().is_empty() || path.to_string_lossy().trim().is_empty();
    if empty || legacy_port != 0 {
        return Err(Error::LegacyTransport);
    }
    Ok(())
}

/// Lists physical adapters usable as uplinks.
pub fn list_adapters() -> Result<Vec<Adapter>, Error> {
    adapters_impl::list_adapters()
}

/// Whether a Windows capture backend is usable: Npcap present **or**
/// any TAP-Windows adapter registered (no DLL is loaded by this probe
/// on Windows). On Linux this stays the capture answer —
/// `Unsupported` — and is *not* the bridge availability signal: Linux
/// callers use [`linux_tap_available`] / [`linux_prerequisites`]
/// instead, because the Linux main NIC runs over a kernel TAP device,
/// never through the capture hub.
pub fn available() -> Result<(), Error> {
    #[cfg(windows)]
    {
        match pcap_impl::available() {
            Ok(()) => Ok(()),
            Err(npcap_err) => tap_windows::available().map_err(|_| npcap_err),
        }
    }
    #[cfg(not(windows))]
    {
        pcap_impl::available()
    }
}

/// GUIDs (`{...}` form) of every registered TAP-Windows adapter.
/// Empty off Windows or when none is registered. The app layer uses
/// this to recognize the TAP adapter in host probes (for example the
/// Windows network-bridge membership check) without duplicating the
/// registry enumeration.
#[cfg(windows)]
pub fn tap_adapter_guids() -> Vec<String> {
    tap_windows::list_tap_adapters()
        .iter()
        .map(|adapter| adapter.guid.clone())
        .collect()
}

/// GUIDs of every registered TAP-Windows adapter (non-Windows: none).
#[cfg(not(windows))]
pub fn tap_adapter_guids() -> Vec<String> {
    Vec::new()
}

/// Whether `guid` (any spelling) names a TAP-Windows adapter.
/// Always `false` off Windows.
#[cfg(windows)]
pub fn is_tap_adapter_guid(guid: &str) -> bool {
    tap_windows::is_tap_adapter_guid(guid)
}

/// Whether `guid` names a TAP-Windows adapter (non-Windows: never).
#[cfg(not(windows))]
pub fn is_tap_adapter_guid(_guid: &str) -> bool {
    false
}

/// The connection alias (the `Connection\Name` registry value, as
/// [`list_adapters`] reports it) of the adapter named by `guid`, in
/// any spelling. This is the spelling QEMU's Windows tap netdev
/// looks up (`tap-win32.c` compares `ifname` against the connection
/// name — a GUID there never matches). `None` off Windows, for an
/// unknown GUID, or when enumeration fails.
#[cfg(windows)]
pub fn adapter_alias_for_guid(guid: &str) -> Option<String> {
    let want = normalize_adapter_key(guid);
    if want.is_empty() {
        return None;
    }
    list_adapters()
        .ok()?
        .into_iter()
        .find(|adapter| adapter.key == want)
        .map(|adapter| adapter.name)
}

/// The connection alias of `guid` (non-Windows: none).
#[cfg(not(windows))]
pub fn adapter_alias_for_guid(_guid: &str) -> Option<String> {
    None
}

/// Opens the capture backend for one adapter: the TAP-Windows backend
/// when `guid` names a TAP adapter, the Npcap backend otherwise.
#[cfg(windows)]
fn open_capture_backend(guid: &str, promiscuous: bool) -> Result<Arc<dyn CaptureDevice>, Error> {
    if tap_windows::is_tap_adapter_guid(guid) {
        return tap_windows::open_capture(guid, promiscuous);
    }
    pcap_impl::open_capture(guid, promiscuous)
}

/// Opens the capture backend for one adapter (non-Windows: the stub).
#[cfg(not(windows))]
fn open_capture_backend(guid: &str, promiscuous: bool) -> Result<Arc<dyn CaptureDevice>, Error> {
    pcap_impl::open_capture(guid, promiscuous)
}

/// Validates that the selected adapter can serve as an uplink without
/// starting a bridge (wireless adapters report `Unsupported` in the
/// MVP). On Windows this additionally opens (and closes) a capture;
/// on Linux resolution alone is the validation — there is no capture
/// to open on the TAP path.
pub fn check_adapter(guid: &str, index: u32) -> Result<(), Error> {
    let resolved = uplink_impl::resolve_uplink(guid, index, None)?;
    if resolved.wireless {
        return Err(Error::Unsupported(WIRELESS_UPLINK_UNSUPPORTED));
    }
    #[cfg(windows)]
    {
        let capture = open_capture_backend(&resolved.capture_guid, true)?;
        capture.close();
    }
    #[cfg(not(windows))]
    {
        let _ = &resolved;
    }
    Ok(())
}

/// Configuration for one guest bridge.
#[derive(Clone, Debug)]
pub struct BridgeConfig {
    /// Physical adapter GUID (`{...}` form) from [`list_adapters`].
    pub adapter_guid: String,
    /// Physical adapter interface index.
    pub adapter_index: u32,
    /// Guest NIC MAC (must be unicast).
    pub guest_mac: [u8; 6],
    /// AF_UNIX socket path of the per-VM chardev endpoint.
    pub socket_path: PathBuf,
    /// Overrides adapter wireless detection. `Some(true)` is rejected in
    /// the MVP (wireless translation unsupported); `Some(false)` asserts
    /// a wired uplink.
    pub wireless: Option<bool>,
    /// Must be 0; kept so legacy TCP configurations fail loudly at open
    /// time instead of silently falling back (Go parity).
    pub legacy_port: u32,
}

impl BridgeConfig {
    /// Creates a wired bridge configuration.
    pub fn new(
        socket_path: PathBuf,
        guest_mac: [u8; 6],
        adapter_guid: String,
        adapter_index: u32,
    ) -> Self {
        Self {
            adapter_guid,
            adapter_index,
            guest_mac,
            socket_path,
            wireless: None,
            legacy_port: 0,
        }
    }
}

struct HostPacket {
    bridge: Weak<BridgeCore>,
    frame: Vec<u8>,
}

/// One learned MAC route: which bridge last sourced the address and when,
/// so stale entries age out instead of pinning traffic forever.
struct MacEntry {
    bridge_id: u64,
    learned_at: Instant,
}

/// Entries older than this are treated as unlearned (and pruned).
const MAC_ENTRY_TTL: Duration = Duration::from_secs(300);
/// Table size at which expired entries are swept on the next learn.
const MAC_TABLE_PRUNE_AT: usize = 4096;

/// Reference state of one hub. `count` and `closing` share one lock so
/// "the last reference is gone" and "a new bridge may reuse this hub" are
/// decided in the same critical section: an acquirer either bumps `count`
/// first or observes `closing` and replaces the registry entry with a
/// fresh hub.
struct HubRefs {
    count: usize,
    closing: bool,
}

/// Shared capture hub for one uplink: one capture, many guest bridges.
struct HubInner {
    key: String,
    host_mac: [u8; 6],
    mtu: u32,
    capture: Arc<dyn CaptureDevice>,
    host: HostLink,
    host_tx: SyncSender<HostPacket>,
    host_rx: Mutex<Option<Receiver<HostPacket>>>,
    /// Read by every received frame (iterate under the read guard; enqueue
    /// is a non-blocking `try_send`), written only when a bridge attaches
    /// or detaches.
    bridges: RwLock<HashMap<u64, Weak<BridgeCore>>>,
    mac_table: RwLock<HashMap<[u8; 6], MacEntry>>,
    refs: Mutex<HubRefs>,
    closed: AtomicBool,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl HubInner {
    fn new(
        key: String,
        host_mac: [u8; 6],
        mtu: u32,
        capture: Arc<dyn CaptureDevice>,
        host: HostLink,
        spawn_threads: bool,
    ) -> Arc<Self> {
        let (host_tx, host_rx) = sync_channel(BRIDGE_SEND_QUEUE_SIZE);
        let hub = Arc::new(Self {
            key,
            host_mac,
            mtu,
            capture,
            host,
            host_tx,
            host_rx: Mutex::new(Some(host_rx)),
            bridges: RwLock::new(HashMap::new()),
            mac_table: RwLock::new(HashMap::new()),
            refs: Mutex::new(HubRefs {
                count: 1,
                closing: false,
            }),
            closed: AtomicBool::new(false),
            threads: Mutex::new(Vec::new()),
        });
        if spawn_threads {
            hub.spawn_threads();
        }
        hub
    }

    fn spawn_threads(self: &Arc<Self>) {
        let hub = Arc::clone(self);
        let receive = std::thread::spawn(move || hub.receive_loop());
        let hub = Arc::clone(self);
        let write_host = std::thread::spawn(move || hub.write_host_loop());
        if let Ok(mut threads) = self.threads.lock() {
            threads.push(receive);
            threads.push(write_host);
        }
    }

    #[cfg(test)]
    fn new_for_test(
        host_mac: [u8; 6],
        mtu: u32,
        capture: Arc<dyn CaptureDevice>,
        host: HostLink,
    ) -> Arc<Self> {
        Self::new("test-hub".to_string(), host_mac, mtu, capture, host, false)
    }

    fn attach(&self, core: &Arc<BridgeCore>) {
        if let Ok(mut bridges) = self.bridges.write() {
            bridges.insert(core.id, Arc::downgrade(core));
        }
    }

    /// Takes one reference on this hub unless it is already retiring;
    /// `false` means the caller must install a fresh hub instead of
    /// reusing this one.
    fn try_acquire(&self) -> bool {
        let Ok(mut refs) = self.refs.lock() else {
            return false;
        };
        if refs.closing {
            return false;
        }
        refs.count += 1;
        true
    }

    /// Detaches a bridge and drops one reference; returns `true` when the
    /// hub reached zero references with no bridges left (caller shuts down).
    ///
    /// The zero count and the retirement flag are decided under the `refs`
    /// lock: a concurrent [`acquire_hub`] either bumps the count first (the
    /// hub stays live) or observes `closing` and replaces the registry
    /// entry. Once this returns `true` the hub is never handed out again,
    /// even though it stays alive until the caller's shutdown finishes.
    fn release(&self, bridge_id: Option<u64>) -> bool {
        if let Some(id) = bridge_id
            && let Ok(mut bridges) = self.bridges.write()
        {
            bridges.remove(&id);
        }
        if let Some(id) = bridge_id
            && let Ok(mut table) = self.mac_table.write()
        {
            table.retain(|_, entry| entry.bridge_id != id);
        }
        let Ok(mut refs) = self.refs.lock() else {
            return false;
        };
        refs.count = refs.count.saturating_sub(1);
        if refs.count != 0 {
            return false;
        }
        // Still under the refs lock: attach only follows a successful
        // acquire, and every acquire is excluded while this lock is held,
        // so an empty bridge map here really is final.
        let no_bridges = self.bridges.read().is_ok_and(|bridges| bridges.is_empty());
        if no_bridges {
            refs.closing = true;
        }
        no_bridges
    }

    fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.capture.signal_close();
        if let Ok(mut threads) = self.threads.lock() {
            for handle in threads.drain(..) {
                let _ = handle.join();
            }
        }
        self.capture.close();
    }

    fn learn_mac(&self, mac: [u8; 6], bridge_id: u64) {
        let now = Instant::now();
        if let Ok(mut table) = self.mac_table.write() {
            table.insert(
                mac,
                MacEntry {
                    bridge_id,
                    learned_at: now,
                },
            );
            if table.len() > MAC_TABLE_PRUNE_AT {
                table.retain(|_, entry| now.duration_since(entry.learned_at) < MAC_ENTRY_TTL);
            }
        }
    }

    /// The live bridge for `mac`, if the route was learned within the TTL.
    fn lookup_mac(&self, mac: &[u8; 6]) -> Option<u64> {
        let now = Instant::now();
        let table = self.mac_table.read().ok()?;
        let entry = table.get(mac)?;
        (now.duration_since(entry.learned_at) < MAC_ENTRY_TTL).then_some(entry.bridge_id)
    }

    fn receive_loop(&self) {
        while !self.closed.load(Ordering::SeqCst) {
            if self.capture.wait_readable().is_err() {
                if self.closed.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            loop {
                if self.closed.load(Ordering::SeqCst) {
                    return;
                }
                match self.capture.read_packet() {
                    Ok(Some(frame)) => self.dispatch_inbound(&frame),
                    Ok(None) => break,
                    Err(_) => {
                        if self.closed.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_secs(1));
                        let _ = self.capture.reopen();
                        break;
                    }
                }
            }
        }
    }

    fn dispatch_inbound(&self, frame: &[u8]) {
        if frame.len() < 14 {
            return;
        }
        // The address provider calls into the OS; refresh it before taking
        // the bridges lock so inbound delivery never holds that lock across
        // the call.
        self.host.refresh_addresses();
        let Ok(bridges) = self.bridges.read() else {
            return;
        };
        // Physical TX and host injections are both recaptured; never echo a
        // guest's own frame back to any guest.
        for weak in bridges.values() {
            if let Some(bridge) = weak.upgrade()
                && frame[6..12] == bridge.translator.guest_mac()
            {
                return;
            }
        }
        if frame[6..12] == self.host_mac {
            if !self.host.from_host(frame) {
                return;
            }
            // Multicast host frames are identical for every guest, so one
            // framed buffer is shared; unicast frames get their MAC
            // rewritten per guest and must stay private.
            let multicast = frame[0] & 1 != 0;
            let mut shared: Option<Arc<[u8]>> = None;
            for weak in bridges.values() {
                let Some(bridge) = weak.upgrade() else {
                    continue;
                };
                let packet = if multicast {
                    shared.get_or_insert_with(|| stream_packet(frame)).clone()
                } else {
                    match bridge.translator.host_inbound_framed(frame) {
                        Some(packet) => packet,
                        None => continue,
                    }
                };
                bridge.enqueue(packet);
                bridge.received.fetch_add(1, Ordering::SeqCst);
            }
            return;
        }
        // Wired inbound is verbatim for every accepting guest: frame once,
        // share the `Arc` with all of them (never N+1 copies).
        let mut shared: Option<Arc<[u8]>> = None;
        for weak in bridges.values() {
            let Some(bridge) = weak.upgrade() else {
                continue;
            };
            if !bridge.translator.inbound_accepts(frame) {
                continue;
            }
            let packet = shared.get_or_insert_with(|| stream_packet(frame)).clone();
            bridge.enqueue(packet);
            bridge.received.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Non-blocking local delivery between guests on the same hub.
    /// Returns `true` when a unicast frame was consumed locally.
    fn forward_local(&self, sender: &Arc<BridgeCore>, frame: &[u8]) -> bool {
        if frame.len() < 6 {
            return false;
        }
        let Ok(bridges) = self.bridges.read() else {
            return false;
        };
        let is_multicast = frame[0] & 1 != 0;
        if is_multicast {
            let mut shared: Option<Arc<[u8]>> = None;
            for weak in bridges.values() {
                let Some(peer) = weak.upgrade() else {
                    continue;
                };
                if peer.id != sender.id {
                    let packet = shared.get_or_insert_with(|| stream_packet(frame)).clone();
                    peer.enqueue(packet);
                }
            }
            return false;
        }
        let dst: [u8; 6] = frame[0..6].try_into().unwrap_or([0u8; 6]);
        if let Some(owner) = self.lookup_mac(&dst)
            && owner != sender.id
            && let Some(peer) = bridges
                .values()
                .filter_map(Weak::upgrade)
                .find(|b| b.id == owner)
        {
            peer.enqueue(stream_packet(frame));
            return true;
        }
        for weak in bridges.values() {
            let Some(peer) = weak.upgrade() else {
                continue;
            };
            if peer.id != sender.id && peer.translator.guest_mac() == dst {
                peer.enqueue(stream_packet(frame));
                return true;
            }
        }
        false
    }

    /// Queues a guest frame for host injection; returns host-local exclusivity.
    fn forward_host(&self, bridge: &Arc<BridgeCore>, frame: &[u8]) -> bool {
        let (deliver, exclusive) = self.host.to_host(frame);
        if deliver {
            let packet = HostPacket {
                bridge: Arc::downgrade(bridge),
                frame: frame.to_vec(),
            };
            match self.host_tx.try_send(packet) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    bridge.dropped.fetch_add(1, Ordering::SeqCst);
                }
                Err(TrySendError::Disconnected(_)) => {}
            }
        }
        exclusive
    }

    fn write_host_loop(&self) {
        // The receiver is taken exactly once, by this thread (or by tests
        // when threads are not spawned).
        let rx = self.host_rx.lock().ok().and_then(|mut guard| guard.take());
        let Some(rx) = rx else {
            return;
        };
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return;
            }
            let packet = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(packet) => packet,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            };
            let Some(bridge) = packet.bridge.upgrade() else {
                continue;
            };
            if bridge.closed.load(Ordering::SeqCst) {
                continue;
            }
            let packets = normalize_host_frames(&packet.frame, self.mtu);
            if packets.is_empty() {
                bridge.dropped.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            for normalized in &packets {
                match self.capture.write_host_packet(normalized) {
                    Ok(()) => {
                        bridge.sent.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(_) => {
                        bridge.dropped.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        }
    }
}

static HUB_REGISTRY: OnceLock<Mutex<HashMap<String, Weak<HubInner>>>> = OnceLock::new();
static NEXT_BRIDGE_ID: AtomicU64 = AtomicU64::new(1);

fn registry() -> &'static Mutex<HashMap<String, Weak<HubInner>>> {
    HUB_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns the registry entry for `key` with one reference taken, or
/// `None` when it is absent or retiring. A retiring entry stays in the
/// map for the caller to replace; the releasing side removes it only
/// while it still owns it.
fn acquire_registered(map: &HashMap<String, Weak<HubInner>>, key: &str) -> Option<Arc<HubInner>> {
    let existing = map.get(key).and_then(Weak::upgrade)?;
    existing.try_acquire().then_some(existing)
}

fn acquire_hub(cfg: &BridgeConfig) -> Result<Arc<HubInner>, Error> {
    let resolved = uplink_impl::resolve_uplink(&cfg.adapter_guid, cfg.adapter_index, cfg.wireless)?;
    if resolved.wireless && cfg.wireless != Some(false) {
        return Err(Error::Unsupported(WIRELESS_UPLINK_UNSUPPORTED));
    }
    let key = normalize_adapter_key(&cfg.adapter_guid);
    {
        let map = registry().lock().map_err(|_| Error::BridgeClosed)?;
        if let Some(existing) = acquire_registered(&map, &key) {
            return Ok(existing);
        }
    }
    let capture = open_capture_backend(&resolved.capture_guid, !resolved.wireless)?;
    let carrier_index = resolved.carrier_index;
    let provider: host::AddressProvider = Arc::new(move || {
        #[cfg(windows)]
        {
            adapters_impl::interface_ip_addresses(carrier_index).map_err(|e| e.to_string())
        }
        #[cfg(not(windows))]
        {
            let _ = carrier_index;
            Ok(Vec::<std::net::IpAddr>::new())
        }
    });
    let host = HostLink::new(resolved.mac, resolved.mtu, provider);
    let hub = HubInner::new(key.clone(), resolved.mac, resolved.mtu, capture, host, true);
    let mut map = registry().lock().map_err(|_| Error::BridgeClosed)?;
    if let Some(existing) = acquire_registered(&map, &key) {
        drop(map);
        // Lost the race: tear down the just-created hub without touching
        // the winner.
        hub.shutdown();
        return Ok(existing);
    }
    // No entry, or one that is retiring: install this hub. The retiring
    // hub's `release_hub` will see it no longer owns the entry and skip the
    // removal, so it can never delete this fresh one.
    map.insert(key, Arc::downgrade(&hub));
    Ok(hub)
}

fn release_hub(hub: &Arc<HubInner>, bridge_id: Option<u64>) {
    if !hub.release(bridge_id) {
        return;
    }
    if let Ok(mut map) = registry().lock()
        && map
            .get(&hub.key)
            .and_then(Weak::upgrade)
            .is_some_and(|current| Arc::ptr_eq(&current, hub))
    {
        map.remove(&hub.key);
    }
    hub.shutdown();
}

/// Shared per-bridge state used by all bridge/hub threads.
struct BridgeCore {
    id: u64,
    cfg: BridgeConfig,
    hub: Arc<HubInner>,
    translator: Translator,
    send_tx: SyncSender<Arc<[u8]>>,
    conn: Mutex<Option<ConnHandles>>,
    conn_seq: AtomicU64,
    pending: AtomicUsize,
    closed: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
    dropped: AtomicU64,
}

impl BridgeCore {
    fn new(
        id: u64,
        cfg: BridgeConfig,
        hub: Arc<HubInner>,
        queue_capacity: usize,
    ) -> (Arc<Self>, Receiver<Arc<[u8]>>) {
        let (send_tx, rx) = sync_channel(queue_capacity);
        let translator = Translator::new(cfg.guest_mac, hub.host_mac);
        (
            Arc::new(Self {
                id,
                cfg,
                hub,
                translator,
                send_tx,
                conn: Mutex::new(None),
                conn_seq: AtomicU64::new(0),
                pending: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
                sent: AtomicU64::new(0),
                received: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
            }),
            rx,
        )
    }

    #[cfg(test)]
    fn new_for_test(
        id: u64,
        guest_mac: [u8; 6],
        hub: Arc<HubInner>,
        queue_capacity: usize,
    ) -> (Arc<Self>, Receiver<Arc<[u8]>>) {
        Self::new(
            id,
            BridgeConfig::new(PathBuf::from("unused.sock"), guest_mac, String::new(), 0),
            hub,
            queue_capacity,
        )
    }

    fn enqueue(&self, packet: Arc<[u8]>) {
        match self.send_tx.try_send(packet) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::SeqCst);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn is_connected(&self) -> bool {
        self.conn.lock().is_ok_and(|guard| guard.is_some())
    }

    fn handle_guest_frame(self: &Arc<Self>, frame: &[u8]) {
        if frame.len() < 14 || frame[6..12] != self.translator.guest_mac() {
            return;
        }
        self.translator.learn_guest(frame);
        let mut src = [0u8; 6];
        src.copy_from_slice(&frame[6..12]);
        self.hub.learn_mac(src, self.id);
        if self.hub.forward_local(self, frame) {
            return;
        }
        if self.hub.forward_host(self, frame) {
            return;
        }
        if self.translator.outbound_accepts(frame) {
            match self.hub.capture.write_packet(frame) {
                Ok(()) => {
                    self.sent.fetch_add(1, Ordering::SeqCst);
                }
                Err(_) => {
                    self.dropped.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
    }

    /// The write handle installed by the serve thread, if any: an `Arc`
    /// clone, never a fresh socket duplicate.
    fn write_handle(&self) -> Option<Arc<UnixStream>> {
        let guard = self.conn.lock().ok()?;
        guard.as_ref().map(|handles| Arc::clone(&handles.write))
    }

    fn shutdown_conn(&self) {
        if let Ok(guard) = self.conn.lock()
            && let Some(handles) = guard.as_ref()
        {
            // Duplicates share one socket, so shutting the accepted handle
            // down wakes reads and writes on every clone (including the
            // write `Arc` held by `write_loop`) without contending on the
            // clone's own stream lock.
            let _ = handles.read.shutdown_both();
        }
    }
}

impl unix_sock::AcceptState for BridgeCore {
    fn accept_closed(&self) -> &AtomicBool {
        &self.closed
    }

    fn accept_pending(&self) -> &AtomicUsize {
        &self.pending
    }
}

fn open_bridge_listener(path: &Path) -> Result<Arc<UnixListener>, Error> {
    Ok(Arc::new(unix_sock::bind_listener(path)?))
}

/// One guest bridge: an AF_UNIX chardev endpoint forwarding to a hub.
pub struct Bridge {
    core: Arc<BridgeCore>,
    hub: Arc<HubInner>,
    // The listener itself is owned by the accept thread; when that thread
    // exits on `core.closed`, dropping the listener unlinks the endpoint.
    accept_handle: Option<JoinHandle<()>>,
    serve_threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
    write_handle: Option<JoinHandle<()>>,
    closed: bool,
}

impl Bridge {
    /// Opens a bridge: acquires (or creates) the uplink hub, binds the
    /// AF_UNIX endpoint and starts accept/write threads.
    pub fn open(cfg: BridgeConfig) -> Result<Self, Error> {
        require_unix_endpoint(&cfg.socket_path, cfg.legacy_port)?;
        if cfg.guest_mac[0] & 1 != 0 {
            return Err(Error::InvalidMac(format!("{:02x?}", cfg.guest_mac)));
        }
        if cfg.wireless == Some(true) {
            return Err(Error::Unsupported(WIRELESS_UPLINK_UNSUPPORTED));
        }
        let hub = acquire_hub(&cfg)?;
        let listener = match open_bridge_listener(&cfg.socket_path) {
            Ok(listener) => listener,
            Err(err) => {
                release_hub(&hub, None);
                return Err(err);
            }
        };
        // The accept loop only observes `closed` between accepts, so a
        // blocking listener would make `close` join it forever.
        if let Err(err) = listener.set_nonblocking(true) {
            release_hub(&hub, None);
            return Err(Error::Io(err));
        }
        let id = NEXT_BRIDGE_ID.fetch_add(1, Ordering::SeqCst);
        let (core, rx) = BridgeCore::new(id, cfg, Arc::clone(&hub), BRIDGE_SEND_QUEUE_SIZE);
        hub.attach(&core);
        let serve_threads = Arc::new(Mutex::new(Vec::new()));
        let write_core = Arc::clone(&core);
        let write_handle = Some(std::thread::spawn(move || write_loop(write_core, rx)));
        let accept_core = Arc::clone(&core);
        let accept_threads = Arc::clone(&serve_threads);
        let accept_handle = Some(std::thread::spawn(move || {
            accept_loop(accept_core, listener, accept_threads);
        }));
        Ok(Self {
            core,
            hub,
            accept_handle,
            serve_threads,
            write_handle,
            closed: false,
        })
    }

    /// The configuration this bridge was opened with.
    pub fn config(&self) -> &BridgeConfig {
        &self.core.cfg
    }

    /// The AF_UNIX socket path QEMU should attach to.
    pub fn socket_path(&self) -> &Path {
        &self.core.cfg.socket_path
    }

    /// `(sent, received)` frame counters.
    pub fn stats(&self) -> (u64, u64) {
        (
            self.core.sent.load(Ordering::SeqCst),
            self.core.received.load(Ordering::SeqCst),
        )
    }

    /// Frames dropped because a queue was full or normalization failed.
    pub fn dropped(&self) -> u64 {
        self.core.dropped.load(Ordering::SeqCst)
    }

    /// Whether a guest chardev is currently connected.
    pub fn is_connected(&self) -> bool {
        self.core.is_connected()
    }

    /// Waits until QEMU connects (or the bridge closes / times out).
    pub fn wait_connected(&self, timeout: Duration) -> Result<(), Error> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.core.is_connected() {
                return Ok(());
            }
            if self.core.closed.load(Ordering::SeqCst) {
                return Err(Error::BridgeClosed);
            }
            if std::time::Instant::now() >= deadline {
                return Err(Error::ConnectTimeout);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Closes the listener and guest connection, detaches from the hub
    /// (shutting the hub down when it was the last bridge) and joins all
    /// bridge threads. Idempotent.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.core.closed.store(true, Ordering::SeqCst);
        self.core.shutdown_conn();
        if let Some(handle) = self.accept_handle.take() {
            let _ = handle.join();
        }
        if let Ok(mut threads) = self.serve_threads.lock() {
            for handle in threads.drain(..) {
                let _ = handle.join();
            }
        }
        if let Some(handle) = self.write_handle.take() {
            let _ = handle.join();
        }
        let hub = Arc::clone(&self.hub);
        let id = self.core.id;
        release_hub(&hub, Some(id));
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod prop_tests;

#[cfg(test)]
mod hub_registry_tests {
    use super::*;

    /// Minimal capture: the registry test never touches the wire.
    struct QuietCapture;

    impl CaptureDevice for QuietCapture {
        fn wait_readable(&self) -> Result<(), Error> {
            Ok(())
        }
        fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
            Ok(None)
        }
        fn write_packet(&self, _frame: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn write_host_packet(&self, _frame: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn reopen(&self) -> Result<(), Error> {
            Ok(())
        }
        fn signal_close(&self) {}
        fn close(&self) {}
    }

    fn test_hub() -> Arc<HubInner> {
        let mac = [0x02, 0, 0, 0, 0, 0xf0];
        let host = HostLink::new(mac, 1500, Arc::new(|| Ok(Vec::<std::net::IpAddr>::new())));
        HubInner::new_for_test(mac, 1500, Arc::new(QuietCapture), host)
    }

    /// Deterministic interleaving of the last-stop and a racing start:
    /// while a reference remains the registry keeps handing out the same
    /// hub; once the last reference is released the still-alive `Weak`
    /// must never be upgraded into a hub that is about to be shut down.
    #[test]
    fn hub_registry_never_hands_out_a_hub_being_released() {
        let key = "test-uplink".to_string();
        let hub = test_hub();
        let mut map: HashMap<String, Weak<HubInner>> =
            HashMap::from([(key.clone(), Arc::downgrade(&hub))]);

        // Acquire twice, release once: another VM still holds a
        // reference, so the entry stays usable.
        let first = acquire_registered(&map, &key).expect("first acquire");
        let second = acquire_registered(&map, &key).expect("second acquire");
        assert!(Arc::ptr_eq(&first, &second));
        assert!(
            !hub.release(None),
            "one of several references is not the last"
        );
        let still = acquire_registered(&map, &key).expect("live hub stays usable");
        assert!(Arc::ptr_eq(&still, &hub));

        // Release to zero: the hub is marked closing under the refs lock.
        // Its Weak still upgrades (the releaser holds the Arc), but the
        // registry must refuse to hand it out.
        assert!(!hub.release(None));
        assert!(!hub.release(None));
        assert!(hub.release(None), "the last reference retires the hub");
        assert!(
            Arc::downgrade(&hub).upgrade().is_some(),
            "the retired hub is still alive while its releaser finishes"
        );
        assert!(
            acquire_registered(&map, &key).is_none(),
            "a hub being released must never be handed out"
        );

        // The racing start installs a fresh hub, as acquire_hub does.
        let fresh = test_hub();
        map.insert(key.clone(), Arc::downgrade(&fresh));
        let acquired = acquire_registered(&map, &key).expect("fresh hub is usable");
        assert!(Arc::ptr_eq(&acquired, &fresh));
        assert!(!Arc::ptr_eq(&acquired, &hub));
    }
}
