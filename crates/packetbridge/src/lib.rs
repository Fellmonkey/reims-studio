//! User-space Ethernet bridge between QEMU guests and a physical uplink:
//! the port of the Reims-Go `packetbridge` + management relay. On Windows
//! one Npcap capture pair is shared per uplink by a hub (one capture, many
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
//! * Peer authorization is the closed-directory model: the socket lives in
//!   a per-VM directory only that VM's QEMU should reach. The full
//!   PID/image/pidfile authorization from Go is a follow-up.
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
//! `adapters_windows`, `uplink_windows`, `unix_sock`).

pub mod frame;
pub mod host;
pub mod relay;

mod capture;
mod unix_sock;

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
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use capture::CaptureDevice;
use frame::Translator;
use host::{HostLink, normalize_host_frames};
use unix_sock::{StreamRead, StreamWrite, UnixListener, UnixStream};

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
/// both sides pass through here.
pub fn normalize_adapter_key(key: &str) -> String {
    key.trim()
        .trim_matches(|ch| ch == '{' || ch == '}')
        .to_ascii_lowercase()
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

fn read_exact_into<R: StreamRead>(reader: &R, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read_some(&mut buf[filled..])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "stream ended mid-frame",
            ));
        }
        filled += n;
    }
    Ok(())
}

/// Writes one QEMU-stream frame (4-byte big-endian length + payload).
pub fn write_stream_frame<W: StreamWrite>(writer: &W, frame: &[u8]) -> io::Result<()> {
    let len = u32::try_from(frame.len()).unwrap_or(u32::MAX);
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(frame)
}

/// Reads one QEMU-stream frame. `Ok(None)` means clean EOF at a frame
/// boundary; lengths outside `14..=65536` are rejected.
pub fn read_stream_frame<R: StreamRead>(reader: &R) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < header.len() {
        let n = reader.read_some(&mut header[filled..])?;
        if n == 0 {
            if filled == 0 {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "stream ended inside frame header",
            ));
        }
        filled += n;
    }
    let len = u32::from_be_bytes(header) as usize;
    if !(MIN_FRAME_SIZE..=MAX_FRAME_SIZE).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid stream frame length {len}"),
        ));
    }
    let mut frame = vec![0u8; len];
    read_exact_into(reader, &mut frame)?;
    Ok(Some(frame))
}

/// Lists physical adapters usable as uplinks.
pub fn list_adapters() -> Result<Vec<Adapter>, Error> {
    adapters_impl::list_adapters()
}

/// Whether the Windows capture backend (Npcap binaries) is installed
/// (no DLL is loaded by this probe on Windows). On Linux this stays the
/// capture answer — `Unsupported` — and is *not* the bridge
/// availability signal: Linux callers use [`linux_tap_available`] /
/// [`linux_prerequisites`] instead, because the Linux main NIC runs
/// over a kernel TAP device, never through the capture hub.
pub fn available() -> Result<(), Error> {
    pcap_impl::available()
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
        let capture = pcap_impl::open_capture(&resolved.capture_guid, true)?;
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

/// Shared capture hub for one uplink: one capture, many guest bridges.
struct HubInner {
    key: String,
    host_mac: [u8; 6],
    mtu: u32,
    capture: Arc<dyn CaptureDevice>,
    host: HostLink,
    host_tx: SyncSender<HostPacket>,
    host_rx: Mutex<Option<Receiver<HostPacket>>>,
    bridges: Mutex<HashMap<u64, Weak<BridgeCore>>>,
    mac_table: Mutex<HashMap<[u8; 6], u64>>,
    refs: Mutex<usize>,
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
            bridges: Mutex::new(HashMap::new()),
            mac_table: Mutex::new(HashMap::new()),
            refs: Mutex::new(1),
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
        if let Ok(mut bridges) = self.bridges.lock() {
            bridges.insert(core.id, Arc::downgrade(core));
        }
    }

    /// Detaches a bridge and drops one reference; returns `true` when the
    /// hub reached zero references with no bridges left (caller shuts down).
    fn release(&self, bridge_id: Option<u64>) -> bool {
        if let Some(id) = bridge_id
            && let Ok(mut bridges) = self.bridges.lock()
        {
            bridges.remove(&id);
        }
        if bridge_id.is_some()
            && let Ok(mut table) = self.mac_table.lock()
        {
            let id = bridge_id.unwrap_or(0);
            table.retain(|_, owner| *owner != id);
        }
        let refs_zero = {
            let Ok(mut refs) = self.refs.lock() else {
                return false;
            };
            *refs = refs.saturating_sub(1);
            *refs == 0
        };
        let no_bridges = self.bridges.lock().is_ok_and(|bridges| bridges.is_empty());
        refs_zero && no_bridges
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

    fn snapshot_bridges(&self) -> Vec<Arc<BridgeCore>> {
        let Ok(mut bridges) = self.bridges.lock() else {
            return Vec::new();
        };
        bridges.retain(|_, weak| weak.upgrade().is_some());
        bridges.values().filter_map(Weak::upgrade).collect()
    }

    fn learn_mac(&self, mac: [u8; 6], bridge_id: u64) {
        if let Ok(mut table) = self.mac_table.lock() {
            table.insert(mac, bridge_id);
        }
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
        let bridges = self.snapshot_bridges();
        // Physical TX and host injections are both recaptured; never echo a
        // guest's own frame back to any guest.
        for bridge in &bridges {
            if frame[6..12] == bridge.translator.guest_mac() {
                return;
            }
        }
        if frame[6..12] == self.host_mac {
            if !self.host.from_host(frame) {
                return;
            }
            for bridge in &bridges {
                if let Some(packet) = bridge.translator.host_inbound(frame) {
                    bridge.enqueue(packet);
                    bridge.received.fetch_add(1, Ordering::SeqCst);
                }
            }
            return;
        }
        for bridge in &bridges {
            if let Some(packet) = bridge.translator.inbound(frame) {
                bridge.enqueue(packet);
                bridge.received.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    /// Non-blocking local delivery between guests on the same hub.
    /// Returns `true` when a unicast frame was consumed locally.
    fn forward_local(&self, sender: &Arc<BridgeCore>, frame: &[u8]) -> bool {
        if frame.len() < 6 {
            return false;
        }
        let bridges = self.snapshot_bridges();
        let is_multicast = frame[0] & 1 != 0;
        if is_multicast {
            for peer in &bridges {
                if peer.id != sender.id {
                    peer.enqueue(frame.to_vec());
                }
            }
            return false;
        }
        let dst: [u8; 6] = frame[0..6].try_into().unwrap_or([0u8; 6]);
        if let Ok(table) = self.mac_table.lock()
            && let Some(owner) = table.get(&dst).copied()
            && owner != sender.id
            && let Some(peer) = bridges.iter().find(|b| b.id == owner)
        {
            peer.enqueue(frame.to_vec());
            return true;
        }
        for peer in &bridges {
            if peer.id != sender.id && peer.translator.guest_mac() == dst {
                peer.enqueue(frame.to_vec());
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

fn acquire_hub(cfg: &BridgeConfig) -> Result<Arc<HubInner>, Error> {
    let resolved = uplink_impl::resolve_uplink(&cfg.adapter_guid, cfg.adapter_index, cfg.wireless)?;
    if resolved.wireless && cfg.wireless != Some(false) {
        return Err(Error::Unsupported(WIRELESS_UPLINK_UNSUPPORTED));
    }
    let key = normalize_adapter_key(&cfg.adapter_guid);
    {
        let map = registry().lock().map_err(|_| Error::BridgeClosed)?;
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            if let Ok(mut refs) = existing.refs.lock() {
                *refs += 1;
            }
            return Ok(existing);
        }
    }
    let capture = pcap_impl::open_capture(&resolved.capture_guid, !resolved.wireless)?;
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
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        if let Ok(mut refs) = existing.refs.lock() {
            *refs += 1;
        }
        drop(map);
        // Lost the race: tear down the just-created hub without touching
        // the winner.
        hub.shutdown();
        return Ok(existing);
    }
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

struct ConnHandles {
    id: u64,
    read: UnixStream,
    write: UnixStream,
}

/// Shared per-bridge state used by all bridge/hub threads.
struct BridgeCore {
    id: u64,
    cfg: BridgeConfig,
    hub: Arc<HubInner>,
    translator: Translator,
    send_tx: SyncSender<Vec<u8>>,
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
    ) -> (Arc<Self>, Receiver<Vec<u8>>) {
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
    ) -> (Arc<Self>, Receiver<Vec<u8>>) {
        Self::new(
            id,
            BridgeConfig::new(PathBuf::from("unused.sock"), guest_mac, String::new(), 0),
            hub,
            queue_capacity,
        )
    }

    fn enqueue(&self, frame: Vec<u8>) {
        match self.send_tx.try_send(frame) {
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
        if let Some(packet) = self.translator.outbound(frame)
            && self.hub.capture.write_packet(&packet).is_ok()
        {
            self.sent.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn write_handle(&self) -> Option<UnixStream> {
        let guard = self.conn.lock().ok()?;
        guard.as_ref()?.write.try_clone().ok()
    }

    fn shutdown_conn(&self) {
        if let Ok(guard) = self.conn.lock()
            && let Some(handles) = guard.as_ref()
        {
            let _ = handles.read.shutdown_both();
            let _ = handles.write.shutdown_both();
        }
    }
}

/// Simplified MVP peer authorization.
///
/// The per-VM socket lives in a directory the launcher creates for that
/// one VM; any AF_UNIX peer able to connect is therefore that VM's QEMU
/// chardev. The Go implementation's full PID + executable-image + pidfile
/// verification is a documented follow-up for the integration phase.
fn authorize_peer(_stream: &UnixStream, _cfg: &BridgeConfig) -> bool {
    true
}

fn open_bridge_listener(path: &Path) -> Result<Arc<UnixListener>, Error> {
    unix_sock::check_socket_path(path)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(Arc::new(UnixListener::bind(path)?))
}

fn serve_guest_conn(core: Arc<BridgeCore>, stream: UnixStream) {
    if !authorize_peer(&stream, &core.cfg) {
        return;
    }
    let write = match stream.try_clone() {
        Ok(handle) => handle,
        Err(_) => return,
    };
    let id = core.conn_seq.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let Ok(mut slot) = core.conn.lock() else {
            return;
        };
        if core.closed.load(Ordering::SeqCst) || slot.is_some() {
            return;
        }
        *slot = Some(ConnHandles {
            id,
            read: stream,
            write,
        });
    }
    let read_handle = {
        let Ok(slot) = core.conn.lock() else {
            return;
        };
        match slot.as_ref().and_then(|h| h.read.try_clone().ok()) {
            Some(handle) => handle,
            None => return,
        }
    };
    while let Ok(Some(frame)) = read_stream_frame(&read_handle) {
        core.handle_guest_frame(&frame);
    }
    if let Ok(mut slot) = core.conn.lock()
        && slot.as_ref().is_some_and(|h| h.id == id)
    {
        *slot = None;
    }
}

fn accept_loop(
    core: Arc<BridgeCore>,
    listener: Arc<UnixListener>,
    serve_threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    while !core.closed.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok(conn) => {
                if core.pending.fetch_add(1, Ordering::SeqCst) >= 16 {
                    core.pending.fetch_sub(1, Ordering::SeqCst);
                    drop(conn);
                    continue;
                }
                let core_clone = Arc::clone(&core);
                let handle = std::thread::spawn(move || {
                    serve_guest_conn(Arc::clone(&core_clone), conn);
                    core_clone.pending.fetch_sub(1, Ordering::SeqCst);
                });
                if let Ok(mut threads) = serve_threads.lock() {
                    threads.push(handle);
                } else {
                    let _ = handle.join();
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                if core.closed.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn write_loop(core: Arc<BridgeCore>, rx: Receiver<Vec<u8>>) {
    loop {
        if core.closed.load(Ordering::SeqCst) {
            return;
        }
        let frame = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(frame) => frame,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(handle) = core.write_handle() else {
            continue;
        };
        let _ = handle.set_write_timeout(Some(WRITE_STALL_TIMEOUT));
        match write_stream_frame(&handle, &frame) {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                // The guest stopped reading (QEMU RX backpressure): drop
                // this frame and keep the channel, like Go does.
                core.dropped.fetch_add(1, Ordering::SeqCst);
            }
            Err(_) => {
                core.shutdown_conn();
            }
        }
    }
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
        let _ = listener.set_nonblocking(true);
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
mod tests {
    use super::*;
    use std::io::{Cursor, Read, Write};
    use std::net::IpAddr;

    struct Pipe(Mutex<Cursor<Vec<u8>>>);

    impl StreamRead for Pipe {
        fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
            let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.read(buf)
        }
    }

    impl StreamWrite for Pipe {
        fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
            let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.write(buf)
        }
    }

    #[test]
    fn stream_framing_round_trip_and_header() {
        let pipe = Pipe(Mutex::new(Cursor::new(Vec::new())));
        let payload: Vec<u8> = (0..42u8).collect();
        write_stream_frame(&pipe, &payload).unwrap_or_else(|e| panic!("{e}"));
        {
            let guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
            let bytes = guard.get_ref();
            assert_eq!(&bytes[0..4], &42u32.to_be_bytes(), "length must be BE u32");
            assert_eq!(&bytes[4..], payload.as_slice());
        }
        {
            let mut guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.set_position(0);
        }
        let back = read_stream_frame(&pipe).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back.as_deref(), Some(payload.as_slice()));

        // Clean EOF at a frame boundary reads as None.
        let empty = Pipe(Mutex::new(Cursor::new(Vec::new())));
        assert_eq!(
            read_stream_frame(&empty).unwrap_or_else(|e| panic!("{e}")),
            None
        );

        // Bogus length (below minimum frame) is rejected.
        let bad = Pipe(Mutex::new(Cursor::new(vec![0, 0, 0, 3, 9, 9, 9])));
        assert!(read_stream_frame(&bad).is_err());
    }

    #[test]
    fn legacy_transport_rejected_before_touching_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("existing.sock");
        std::fs::write(&path, b"preserve").unwrap_or_else(|e| panic!("{e}"));
        for (socket_path, legacy_port) in [
            (PathBuf::new(), 0),
            (path.clone(), 12_345),
            (PathBuf::from(" "), 0),
        ] {
            let cfg = BridgeConfig {
                socket_path: socket_path.clone(),
                legacy_port,
                ..BridgeConfig::new(
                    path.clone(),
                    [0x52, 0x54, 0, 0, 0, 1],
                    "{12345678-9abc-def0-1122-334455667788}".to_string(),
                    7,
                )
            };
            let err = Bridge::open(cfg)
                .err()
                .unwrap_or_else(|| panic!("must reject"));
            assert!(
                matches!(err, Error::LegacyTransport),
                "got {err:?} for port {legacy_port}"
            );
            let content = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(content, b"preserve", "rejection must not remove the file");
        }
    }

    #[test]
    fn wireless_and_multicast_mac_rejected_before_hardware() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let base = BridgeConfig::new(
            dir.path().join("b.sock"),
            [0x52, 0x54, 0, 0, 0, 1],
            "{12345678-9abc-def0-1122-334455667788}".to_string(),
            7,
        );
        let mut wireless = base.clone();
        wireless.wireless = Some(true);
        let err = Bridge::open(wireless)
            .err()
            .unwrap_or_else(|| panic!("must reject"));
        assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");

        let mut multicast = base;
        multicast.guest_mac = [0x01, 0x00, 0x5e, 0, 0, 1];
        let err = Bridge::open(multicast)
            .err()
            .unwrap_or_else(|| panic!("must reject"));
        assert!(matches!(err, Error::InvalidMac(_)), "got {err:?}");
    }

    #[test]
    fn parse_mac_variants() {
        assert_eq!(
            parse_mac("52:54:00:11:22:33").unwrap_or_else(|e| panic!("{e}")),
            [0x52, 0x54, 0, 0x11, 0x22, 0x33]
        );
        assert_eq!(
            parse_mac("52-54-00-11-22-33").unwrap_or_else(|e| panic!("{e}")),
            [0x52, 0x54, 0, 0x11, 0x22, 0x33]
        );
        assert!(parse_mac("52:54:00:11:22").is_err());
        assert!(parse_mac("zz:54:00:11:22:33").is_err());
    }

    struct FakeCapture {
        written: Mutex<Vec<Vec<u8>>>,
        host_written: Mutex<Vec<Vec<u8>>>,
    }

    impl CaptureDevice for FakeCapture {
        fn wait_readable(&self) -> Result<(), Error> {
            Ok(())
        }
        fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
            Ok(None)
        }
        fn write_packet(&self, frame: &[u8]) -> Result<(), Error> {
            self.written
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(frame.to_vec());
            Ok(())
        }
        fn write_host_packet(&self, frame: &[u8]) -> Result<(), Error> {
            self.host_written
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(frame.to_vec());
            Ok(())
        }
        fn reopen(&self) -> Result<(), Error> {
            Ok(())
        }
        fn signal_close(&self) {}
        fn close(&self) {}
    }

    fn test_hub(host_mac: [u8; 6]) -> (Arc<HubInner>, Arc<FakeCapture>) {
        let fake = Arc::new(FakeCapture {
            written: Mutex::new(Vec::new()),
            host_written: Mutex::new(Vec::new()),
        });
        let host = HostLink::new(
            host_mac,
            1500,
            Arc::new(|| {
                Ok(vec![
                    "192.0.2.10"
                        .parse::<IpAddr>()
                        .unwrap_or_else(|e| panic!("{e}")),
                ])
            }),
        );
        let capture: Arc<dyn CaptureDevice> = fake.clone();
        (HubInner::new_for_test(host_mac, 1500, capture, host), fake)
    }

    fn guest_ipv4_frame(dst: [u8; 6], src: [u8; 6]) -> Vec<u8> {
        let mut frame = vec![0u8; 34];
        frame[0..6].copy_from_slice(&dst);
        frame[6..12].copy_from_slice(&src);
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        frame
    }

    #[test]
    fn hub_learns_mac_to_bridge_and_forwards_locally() {
        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let guest_a = [0x52, 0x54, 0, 0, 0, 1];
        let guest_b = [0x52, 0x54, 0, 0, 0, 2];
        let (hub, _fake) = test_hub(host_mac);
        let (a, rx_a) = BridgeCore::new_for_test(1, guest_a, Arc::clone(&hub), 16);
        let (b, rx_b) = BridgeCore::new_for_test(2, guest_b, Arc::clone(&hub), 16);
        hub.attach(&a);
        hub.attach(&b);

        // B transmits toward A: hub learns B's MAC -> B's socket.
        let b_to_a = guest_ipv4_frame(guest_a, guest_b);
        b.handle_guest_frame(&b_to_a);
        {
            let table = hub.mac_table.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(table.get(&guest_b), Some(&2), "MAC->bridge learning");
        }
        // A received the peer frame through its queue.
        let got_a = rx_a
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got_a, b_to_a);

        // A replies to B using the learned route.
        let a_to_b = guest_ipv4_frame(guest_b, guest_a);
        a.handle_guest_frame(&a_to_b);
        let got_b = rx_b
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got_b, a_to_b);
    }

    #[test]
    fn forward_local_nonblocking_when_peer_stalled() {
        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let guest_a = [0x52, 0x54, 0, 0, 0, 1];
        let guest_b = [0x52, 0x54, 0, 0, 0, 2];
        let (hub, _fake) = test_hub(host_mac);
        let (a, _rx_a) = BridgeCore::new_for_test(1, guest_a, Arc::clone(&hub), 16);
        let (b, _rx_b) = BridgeCore::new_for_test(2, guest_b, Arc::clone(&hub), 1);
        hub.attach(&a);
        hub.attach(&b);
        // Stall B: one frame already fills its 1-slot queue.
        b.enqueue(vec![0u8; 1]);

        let frame = guest_ipv4_frame(guest_b, guest_a);
        let start = std::time::Instant::now();
        for _ in 0..100 {
            a.handle_guest_frame(&frame);
        }
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "stalled peer must not block sender: {:?}",
            start.elapsed()
        );
        assert_eq!(b.dropped.load(Ordering::SeqCst), 100);

        // TX reflection of any local guest is dropped by dispatch.
        let mut reflected = vec![0xffu8; 64];
        reflected[6..12].copy_from_slice(&guest_a);
        reflected[12] = 0x08;
        reflected[13] = 0x06;
        reflected[18] = 6;
        reflected[19] = 4;
        hub.dispatch_inbound(&reflected);
        assert_eq!(a.received.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn dispatch_host_frame_reaches_guest() {
        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let guest = [0x52, 0x54, 0, 0x11, 0x22, 0x33];
        let (hub, _fake) = test_hub(host_mac);
        let (a, rx_a) = BridgeCore::new_for_test(1, guest, Arc::clone(&hub), 16);
        hub.attach(&a);

        // Host ARP broadcast (source IP owned by the host link).
        let mut frame = vec![0u8; 42];
        frame[0..6].copy_from_slice(&[0xffu8; 6]);
        frame[6..12].copy_from_slice(&host_mac);
        frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
        frame[14..16].copy_from_slice(&1u16.to_be_bytes());
        frame[16..18].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[18] = 6;
        frame[19] = 4;
        frame[20..22].copy_from_slice(&1u16.to_be_bytes());
        frame[22..28].copy_from_slice(&host_mac);
        frame[28..32].copy_from_slice(&[192, 0, 2, 10]);
        frame[38..42].copy_from_slice(&[192, 0, 2, 20]);
        hub.dispatch_inbound(&frame);
        let got = rx_a
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got, frame);

        // Same source MAC but a foreign source IP must be dropped.
        frame[28..32].copy_from_slice(&[192, 0, 2, 99]);
        hub.dispatch_inbound(&frame);
        assert!(
            rx_a.try_recv().is_err(),
            "foreign frame must not reach guest"
        );
    }

    /// The GUID normalization older stored `vm.toml` values rely on:
    /// braces and case never change identity.
    #[test]
    fn adapter_key_normalization_keeps_old_guid_spellings_matching() {
        assert_eq!(
            normalize_adapter_key("{12345678-9ABC-def0-1122-334455667788}"),
            "12345678-9abc-def0-1122-334455667788"
        );
        assert_eq!(
            normalize_adapter_key("  12345678-9abc-def0-1122-334455667788  "),
            "12345678-9abc-def0-1122-334455667788"
        );
        assert_eq!(normalize_adapter_key(""), "");
    }

    /// On Windows the stored `"{GUID}"` spelling must keep matching the
    /// enumerated adapter (trim braces + lowercase on both sides).
    #[cfg(windows)]
    #[test]
    fn windows_stored_guid_key_matches_the_adapter() {
        let adapter = Adapter {
            key: normalize_adapter_key("{12345678-9ABC-def0-1122-334455667788}"),
            index: 7,
            guid: String::from("{12345678-9abc-def0-1122-334455667788}"),
            name: String::from("Ethernet"),
            description: String::new(),
            status: String::from("Up"),
            speed: String::from("1 Gbps"),
            wireless: false,
            loopback: false,
            is_bridge: false,
            bridge_of: None,
            members: Vec::new(),
        };
        assert!(adapter_matches_key(
            &adapter,
            "{12345678-9ABC-def0-1122-334455667788}"
        ));
        assert!(adapter_matches_key(
            &adapter,
            "12345678-9abc-def0-1122-334455667788"
        ));
        assert!(!adapter_matches_key(
            &adapter,
            "{12345678-9abc-def0-1122-334455667789}"
        ));
    }

    /// On Linux the key is the interface name, matched exactly.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stored_name_key_matches_the_adapter() {
        let adapter = Adapter {
            key: String::from("eth0"),
            index: 2,
            guid: String::new(),
            name: String::from("eth0"),
            description: String::new(),
            status: String::from("Up"),
            speed: String::from("1 Gbps"),
            wireless: false,
            loopback: false,
            is_bridge: false,
            bridge_of: None,
            members: Vec::new(),
        };
        assert!(adapter_matches_key(&adapter, "eth0"));
        assert!(adapter_matches_key(&adapter, " eth0 "));
        assert!(!adapter_matches_key(&adapter, "eth1"));
    }

    #[test]
    fn tap_ifname_is_deterministic_sanitized_and_fits_ifnamesz() {
        for name in [
            "macos-tahoe",
            "My VM (2024) fast!",
            "a",
            "",
            "---",
            "Ünïcödé-名前-very-long-vm-name-over-fifteen-bytes",
            "reims-br0-clash",
        ] {
            let tap = tap_ifname_for(name);
            assert!(tap.len() <= 15, "{name:?} -> {tap:?} over IFNAMSIZ");
            assert!(tap.starts_with("reims-"), "{tap:?}");
            assert!(
                tap.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "{tap:?} must be a safe interface name"
            );
            assert_eq!(tap_ifname_for(name), tap, "deterministic for {name:?}");
        }
        // Distinct long names sharing a truncated prefix still differ
        // by hash (the common case: family VMs).
        assert_ne!(
            tap_ifname_for("macos-tahoe"),
            tap_ifname_for("macos-sequoia")
        );
        assert_ne!(tap_ifname_for("alpha-vm"), tap_ifname_for("omega-vm"));
        // Known vector: fnv1a("macos-tahoe") & 0xffff == 0x4c16.
        assert_eq!(tap_ifname_for("macos-tahoe"), "reims-maco-4c16");
    }

    /// Off Windows and Linux (macOS today) the capture/adapter surface
    /// is honest stubs: every entry point answers `Unsupported` with
    /// its pinned reason text, so such a build never silently pretends
    /// a bridge could open.
    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn non_windows_stubs_report_unsupported_with_pinned_text() {
        match available() {
            Err(Error::Unsupported(message)) => assert_eq!(
                message,
                "packet capture (Npcap/wpcap) is Windows-only in this build"
            ),
            other => panic!("available() must be Unsupported off Windows, got {other:?}"),
        }
        match list_adapters() {
            Err(Error::Unsupported(message)) => assert_eq!(
                message,
                "adapter enumeration (GetIfTable2) is Windows-only in this build"
            ),
            other => panic!("list_adapters() must be Unsupported off Windows, got {other:?}"),
        }
        match check_adapter("{12345678-9abc-def0-1122-334455667788}", 7) {
            Err(Error::Unsupported(message)) => assert_eq!(
                message,
                "uplink resolution (GetIfEntry2/GetIfStackTable) is Windows-only in this build"
            ),
            other => panic!("check_adapter() must be Unsupported off Windows, got {other:?}"),
        }
    }

    /// On Linux the capture backend stays honestly unavailable, but
    /// adapter enumeration and resolution are real (sysfs), and the
    /// TAP prerequisites answer without touching the capture path.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_capture_stays_unsupported_while_adapters_are_real() {
        match available() {
            Err(Error::Unsupported(message)) => assert_eq!(
                message,
                "packet capture (Npcap/wpcap) is Windows-only in this build"
            ),
            other => panic!("available() must stay Unsupported on Linux, got {other:?}"),
        }
        let adapters = list_adapters().expect("sysfs enumeration on Linux");
        assert!(
            adapters
                .iter()
                .any(|adapter| adapter.key == "lo" && adapter.loopback),
            "the live sysfs listing must carry lo flagged loopback: {adapters:?}"
        );
        assert!(
            adapters.iter().all(|adapter| adapter.key == adapter.name),
            "on Linux the key is the interface name"
        );
        // A nonexistent selection is a clean AdapterMissing, not a stub.
        assert!(matches!(
            check_adapter("reims-no-such-iface0", 0),
            Err(Error::AdapterMissing)
        ));
        assert!(matches!(
            resolve_by_key("reims-no-such-iface0"),
            Err(Error::AdapterMissing)
        ));
        // Prerequisites are probed, never a capture call.
        let prerequisites = linux_prerequisites();
        assert_eq!(prerequisites.missing().is_empty(), prerequisites.is_ready());
    }
}
