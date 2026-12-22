//! Versioned `manifest.abi_version -> QEMU CLI args` mapper.
//!
//! # Quick start
//!
//! ```
//! use reims_platform::adapter::EngineAdapter;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let adapter = EngineAdapter::for_abi(1)?;
//! println!("ABI {}", adapter.abi_version());
//! # Ok(())
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;

use reims_core::contracts::{
    ContractError, EngineManifest, GraphicsMode, HiDpi, HostArch, HostOs, SLIRP_GATEWAY, Validate,
    VmConfig, resolution_setting,
};
use thiserror::Error;

/// Highest ABI version understood by this adapter.
pub const LATEST_ABI: u32 = 1;

// `concat!` only accepts literals, so build the network string's bytes in a
// const fn to derive it from the core gateway constant.
const SLIRP_NETWORK_PREFIX: &[u8] = b"net=10.0.2.0/24,host=";
const SLIRP_NETWORK_LEN: usize = SLIRP_NETWORK_PREFIX.len() + SLIRP_GATEWAY.len();
const fn slirp_network_bytes() -> [u8; SLIRP_NETWORK_LEN] {
    let gateway = SLIRP_GATEWAY.as_bytes();
    let mut bytes = [0u8; SLIRP_NETWORK_LEN];
    let mut i = 0;
    while i < SLIRP_NETWORK_PREFIX.len() {
        bytes[i] = SLIRP_NETWORK_PREFIX[i];
        i += 1;
    }
    let mut j = 0;
    while j < gateway.len() {
        bytes[SLIRP_NETWORK_PREFIX.len() + j] = gateway[j];
        j += 1;
    }
    bytes
}
const SLIRP_NETWORK_BYTES: [u8; SLIRP_NETWORK_LEN] = slirp_network_bytes();
const SLIRP_NETWORK: &str = match core::str::from_utf8(&SLIRP_NETWORK_BYTES) {
    Ok(value) => value,
    Err(_) => panic!("SLIRP network is not valid UTF-8"),
};
const APPLE_SMC_OSK: &str = "ourhardworkbythesewordsguardedpleasedontsteal(c)AppleComputerInc";
const ENGINE_LOG: &str = "warn,reims_vgpu_core::device::lifecycle=info";

/// Failures of the engine adapter.
#[derive(Debug, Error)]
pub enum AdapterError {
    /// The bundle uses an ABI version this launcher does not implement.
    #[error("unsupported engine ABI {version}; supported range is 1..={LATEST_ABI}")]
    UnsupportedAbi {
        /// Declared ABI version.
        version: u32,
    },
    /// A versioned contract failed validation.
    #[error(transparent)]
    Contract(#[from] ContractError),
    /// The command specification is internally inconsistent.
    #[error("invalid command spec: {0}")]
    InvalidSpec(String),
}

/// Inputs that are not part of the stored VM configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmSpec {
    /// Host the VM will run on.
    pub os: HostOs,
    /// CPU architecture of the VM host (the running launcher's host).
    pub arch: HostArch,
    /// Engine folder name from `settings.toml` and `index.json`.
    pub engine_id: String,
    /// Contract of the selected engine bundle.
    pub manifest: EngineManifest,
    /// Stored VM configuration.
    pub vm: VmConfig,
    /// Installer image path relative to the VM folder, when attached.
    pub installer_image: Option<String>,
    /// Local QMP TCP port.
    pub qmp_port: u16,
    /// Guest bridge port on the SLIRP gateway.
    pub bridge_port: u16,
    /// Shader cache path relative to the VM folder.
    pub shader_cache_dir: String,
    /// Whether to disable hardware video decoding with the manifest property.
    pub disable_video_decode: bool,
    /// Vulkan GPU to hand the guest, as `VID:DID`, or empty for the host default.
    pub gpu_select: String,
    /// Autodetected GPU IDs, for both loader device-select variables.
    pub gpu_ids: Option<(u16, u16)>,
    /// ICD manifest of that GPU, needed when two devices share their IDs.
    pub gpu_driver_file: Option<String>,
    /// AF_UNIX socket path of the bridge-mode main chardev (the QEMU
    /// `stream` netdev endpoint `reims-packetbridge` listens on). Required
    /// under [`NetworkMode::Bridge`](reims_core::contracts::NetworkMode::Bridge)
    /// unless `tap_ifname` is set (the Linux kernel-TAP path, which has
    /// no chardev), ignored under NAT/off.
    pub bridge_socket: Option<String>,
    /// Kernel TAP interface name for the Linux bridge path
    /// (`tap,ifname=<tap>,script=no,downscript=no`). When set (and
    /// non-empty) under bridge mode it replaces the `stream` chardev
    /// main netdev entirely; `bridge_socket` is then ignored. Empty is
    /// refused; ignored under NAT/off.
    pub tap_ifname: Option<String>,
    /// AF_UNIX socket path of the management relay's output chardev
    /// (`reimstools-out-chardev`). The relay binds the listener before
    /// start because QEMU's socket chardev connects as a client and
    /// aborts the launch when nothing listens; no QEMU object consumes
    /// the chardev, so it carries no frames in the current shape.
    /// Required under bridge/off modes, ignored under NAT.
    pub mgmt_out_socket: Option<String>,
    /// AF_UNIX socket path of the management relay's input chardev
    /// (`reimstools-in-chardev`), the relay's second listener. Inert for
    /// the same reason as [`Self::mgmt_out_socket`]: the listener must
    /// exist for QEMU to connect, but no QEMU object routes frames
    /// through it. Required under bridge/off modes, ignored under NAT.
    pub mgmt_in_socket: Option<String>,
    /// REIMSPROV provisioning image path relative to the VM folder,
    /// attached read-only as USB storage when present. Mirrors the live
    /// start's extra-args merge (`id=reimsprov` drive + `usb-storage`
    /// device on `xhci.0`) so the `--check` render matches reality.
    pub provision_image: Option<String>,
}

/// Fully rendered QEMU invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// Engine binary path relative to the VM folder.
    pub program: String,
    /// Ordered QEMU arguments.
    pub args: Vec<String>,
    /// Environment variables for the engine process.
    pub env: BTreeMap<String, String>,
    /// Working directory of the engine process.
    pub working_dir: String,
}

/// Maps one engine ABI version to a QEMU command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineAdapter {
    abi_version: u32,
}

impl EngineAdapter {
    /// Creates an adapter from a validated engine contract.
    ///
    /// # Errors
    ///
    /// Returns [`AdapterError::UnsupportedAbi`] for an unknown ABI version.
    pub fn for_manifest(manifest: &EngineManifest) -> Result<Self, AdapterError> {
        Self::for_abi(manifest.abi_version)
    }

    /// Creates an adapter for an explicit ABI version.
    ///
    /// # Errors
    ///
    /// Returns [`AdapterError::UnsupportedAbi`] for an unknown ABI version.
    pub fn for_abi(abi_version: u32) -> Result<Self, AdapterError> {
        if (1..=LATEST_ABI).contains(&abi_version) {
            Ok(Self { abi_version })
        } else {
            Err(AdapterError::UnsupportedAbi {
                version: abi_version,
            })
        }
    }

    /// Returns the ABI version handled by this adapter.
    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    /// Renders the QEMU command for `spec`.
    ///
    /// All engine paths are relative to the VM folder, so a portable folder
    /// can move between hosts without rewriting configuration files.
    ///
    /// # Errors
    ///
    /// Returns [`AdapterError`] when a contract or spec invariant is violated.
    pub fn build(&self, spec: &VmSpec) -> Result<CommandSpec, AdapterError> {
        spec.vm.validate()?;
        spec.manifest.validate()?;
        if spec.manifest.abi_version != self.abi_version {
            return Err(AdapterError::InvalidSpec(String::from(
                "manifest ABI does not match the adapter",
            )));
        }
        if spec.manifest.os != spec.os {
            return Err(AdapterError::InvalidSpec(String::from(
                "engine OS does not match the target host",
            )));
        }
        if spec.manifest.arch.unwrap_or_default() != spec.arch {
            return Err(AdapterError::InvalidSpec(String::from(
                "engine architecture does not match the target host",
            )));
        }
        if spec.arch != HostArch::X86_64 {
            return Err(AdapterError::InvalidSpec(String::from(
                "this adapter renders the x86_64 macOS VM command (qemu-system-x86_64, q35, -cpu); \
                 arm64 macOS VMs are created and started through reims-ctl on ARM hosts",
            )));
        }
        if spec.qmp_port == 0 || spec.bridge_port == 0 {
            return Err(AdapterError::InvalidSpec(String::from(
                "ports must not be zero",
            )));
        }
        if spec.shader_cache_dir.is_empty() {
            return Err(AdapterError::InvalidSpec(String::from(
                "shader cache path must not be empty",
            )));
        }
        if spec.installer_image.as_deref().is_some_and(str::is_empty) {
            return Err(AdapterError::InvalidSpec(String::from(
                "installer image path must not be empty",
            )));
        }
        if spec.provision_image.as_deref().is_some_and(str::is_empty) {
            return Err(AdapterError::InvalidSpec(String::from(
                "provision image path must not be empty",
            )));
        }
        // The bridge/off renderings are chardev-shaped: without the
        // socket paths (and, for the management NIC, its MAC) the
        // command could not be built honestly, so refuse it here
        // instead of emitting half a network.
        let network = reims_core::contracts::effective_network_config(&spec.vm);
        let network_args = network_socket_args(spec, &network)?;

        let engine = format!("../../engines/{}", spec.engine_id);
        let binary = if spec.os == HostOs::Windows {
            "qemu-system-x86_64.exe"
        } else {
            "qemu-system-x86_64"
        };
        let vcpus = spec.vm.vcpus.to_string();
        let ram = format!("{}M", spec.vm.ram_mib);
        let safe_mode = spec.vm.graphics == GraphicsMode::SvgaSafe;

        let mut args = Vec::new();
        pair(
            &mut args,
            "-machine",
            machine_arg(spec.os, spec.vm.graphics),
        );
        if !safe_mode {
            pair(&mut args, "-display", "none");
            pair(&mut args, "-vga", "none");
        }
        pair(
            &mut args,
            "-smp",
            format!("{vcpus},sockets=1,cores={vcpus},threads=1"),
        );
        pair(&mut args, "-rtc", "base=utc,clock=host");
        pair(&mut args, "-m", ram.clone());
        pair(&mut args, "-object", memory_backend(spec, &vcpus, &ram));
        pair(
            &mut args,
            "-accel",
            if spec.os == HostOs::Windows {
                "whpx"
            } else {
                "kvm"
            },
        );
        pair(&mut args, "-cpu", cpu_arg(spec.os));
        pair(
            &mut args,
            "-global",
            "ICH9-LPC.acpi-pci-hotplug-with-bridge-support=off",
        );
        pair(&mut args, "-global", "ICH9-LPC.disable_s3=1");
        pair(
            &mut args,
            "-device",
            "pcie-root-port,bus=pcie.0,addr=0x1,slot=1,speed=16,width=32",
        );
        // Upstream runs every disk on an AHCI controller. The legacy ISA IDE
        // bus makes QEMU look for kvmvapic.bin, which is absent from the
        // portable bundle, and the VM exits before firmware starts.
        pair(&mut args, "-device", "ich9-ahci,id=sata,addr=0x2");

        pair(
            &mut args,
            "-drive",
            format!(
                "if=pflash,format=raw,readonly=on,file={}",
                qemu_opt_value(&format!("{engine}/firmware/OVMF_CODE.fd"))
            ),
        );
        pair(
            &mut args,
            "-drive",
            "if=pflash,format=raw,file=OVMF_VARS.fd",
        );

        pair(
            &mut args,
            "-drive",
            "if=none,id=opencore,format=qcow2,file=OpenCore.qcow2",
        );
        pair(
            &mut args,
            "-device",
            "ide-hd,bus=sata.0,drive=opencore,bootindex=1",
        );

        if let Some(image) = &spec.installer_image {
            pair(
                &mut args,
                "-drive",
                format!(
                    "if=none,id=installer,format=raw,snapshot=on,file={}",
                    qemu_opt_value(image)
                ),
            );
            pair(&mut args, "-device", "ide-hd,bus=sata.1,drive=installer");
        }

        pair(&mut args, "-drive", system_drive_arg(&spec.vm));
        pair(
            &mut args,
            "-device",
            if spec.vm.disk_bus == reims_core::contracts::DiskBus::Nvme {
                "nvme,addr=0xa,id=nvme0,serial=REIMSSTUDIO1,drive=disk0"
            } else {
                "ide-hd,bus=sata.2,drive=disk0,rotation_rate=1"
            },
        );

        pair(&mut args, "-device", graphics_device(spec, &engine));

        // Guest networking by mode: NAT keeps the historical SLIRP
        // device/netdev pair byte-for-byte (the goldens pin it);
        // bridge/off render the owned-fragment shape the live path
        // registers through `reims-ctl set --extra-args` (a `stream`
        // netdev on the packetbridge socket for the main NIC, plus the
        // management pair: a plain `user` netdev with guestfwd and two
        // relay chardevs that no QEMU object attaches to).
        match network.mode {
            reims_core::contracts::NetworkMode::Nat => {
                pair(
                    &mut args,
                    "-device",
                    format!(
                        "virtio-net-pci,addr=0x4,netdev=net0,ctrl_vq=off,mac={},romfile=",
                        spec.vm.mac
                    ),
                );
                let mut netdev = format!("user,id=net0,{SLIRP_NETWORK}");
                for forward in &spec.vm.forwards {
                    netdev.push_str(&format!(",hostfwd={}", forward.hostfwd()));
                }
                pair(&mut args, "-netdev", netdev);
            }
            reims_core::contracts::NetworkMode::Bridge
            | reims_core::contracts::NetworkMode::Off => {
                for (flag, value) in network_args {
                    pair(&mut args, flag, value);
                }
            }
        }

        pair(
            &mut args,
            "-device",
            "qemu-xhci,id=xhci,addr=0x5,conditional-intr-mapping=on,p2=7,p3=7",
        );
        pair(&mut args, "-device", "usb-kbd,bus=xhci.0");
        pair(&mut args, "-device", "usb-tablet,bus=xhci.0");
        for device in &spec.vm.usb_devices {
            pair(
                &mut args,
                "-device",
                format!(
                    "usb-host,bus=xhci.0,vendorid=0x{},productid=0x{}",
                    device.vid, device.pid
                ),
            );
        }

        // REIMSPROV: the read-only offline-provisioning disk on the USB
        // bus, spelled by [`provision_usb_args`] exactly like the live
        // start's merged extra args so `--check` parity holds.
        if let Some(image) = &spec.provision_image {
            let mut tokens = provision_usb_args(image).into_iter();
            while let (Some(flag), Some(value)) = (tokens.next(), tokens.next()) {
                pair(&mut args, &flag, value);
            }
        }

        if spec.vm.audio {
            pair(&mut args, "-device", "virtio-sound-pci,addr=0x7,streams=1");
            pair(
                &mut args,
                "-device",
                "virtio-sound-pci,addr=0x8,streams=1,input-streams=1",
            );
        }

        pair(
            &mut args,
            "-device",
            format!("isa-applesmc,osk={APPLE_SMC_OSK}"),
        );
        pair(&mut args, "-serial", "none");
        pair(&mut args, "-monitor", "none");
        pair(&mut args, "-pidfile", "qemu.pid");
        pair(
            &mut args,
            "-qmp",
            format!("tcp:127.0.0.1:{},server=on,wait=off", spec.qmp_port),
        );

        Ok(CommandSpec {
            program: format!("{engine}/bin/{binary}"),
            args,
            env: environment(spec, &engine),
            working_dir: format!("vms/{}", spec.vm.name),
        })
    }
}

/// The REIMSPROV provisioning-disk QEMU tokens for `path`: the
/// read-only `-drive`/`-device usb-storage` pair on `xhci.0`, with
/// Windows backslashes folded to forward slashes and every comma in
/// the path doubled (QEMU drive-syntax escaping). This is the single
/// spelling both the adapter's `--check` render and the live start's
/// merged extra args use, so the two can never drift.
#[must_use]
pub fn provision_usb_args(path: &str) -> Vec<String> {
    let escaped = qemu_opt_value(&path.replace('\\', "/"));
    vec![
        String::from("-drive"),
        format!("id=reimsprov,if=none,format=raw,readonly=on,file={escaped}"),
        String::from("-device"),
        String::from("usb-storage,id=reimsprov-dev,drive=reimsprov,bus=xhci.0"),
    ]
}

/// The QEMU argument pairs for the bridge/off network modes (empty for
/// NAT, whose historical rendering stays inline in [`EngineAdapter::build`]).
///
/// Bridge renders the main NIC as a `stream` netdev on the packetbridge
/// chardev at the usual `addr=0x4` with the configured MAC (or, when
/// `tap_ifname` is set, as a kernel TAP netdev with the same id), then the
/// management pair; off renders only the management pair. The management
/// NIC is a second `virtio-net-pci` on a plain `user` netdev
/// (`ipv6=off`, `10.222.0.0/24`, `guestfwd` to the launcher's
/// guest-bridge server) — that guestfwd rule is the management link the
/// guest tools use. The two relay chardevs (`reimstools-out-chardev`,
/// `reimstools-in-chardev`) are still emitted because the launcher's
/// `ManagementRelay` binds their listeners before start and QEMU's socket
/// chardevs connect as clients; no `filter-redirector` or other QEMU
/// object references them, so they carry no frames and the relay's
/// DHCP-stripping forwarding path is dormant. Missing socket paths or
/// management MAC refuse the spec: a half-rendered network must never
/// reach QEMU.
fn network_socket_args(
    spec: &VmSpec,
    network: &reims_core::contracts::NetworkConfig,
) -> Result<Vec<(&'static str, String)>, AdapterError> {
    use reims_core::contracts::NetworkMode;

    if matches!(network.mode, NetworkMode::Nat) {
        return Ok(Vec::new());
    }
    let mgmt_mac = network.mgmt_mac.as_deref().filter(|mac| !mac.is_empty());
    let (Some(mgmt_out), Some(mgmt_in), Some(mgmt_mac)) = (
        spec.mgmt_out_socket
            .as_deref()
            .filter(|path| !path.is_empty()),
        spec.mgmt_in_socket
            .as_deref()
            .filter(|path| !path.is_empty()),
        mgmt_mac,
    ) else {
        return Err(AdapterError::InvalidSpec(String::from(
            "bridge/off network modes need mgmt socket paths and a mgmt_mac",
        )));
    };
    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    if matches!(network.mode, NetworkMode::Bridge) {
        // Linux renders the main NIC as a kernel TAP netdev (the guest
        // sits on the host bridge through the TAP device; no userspace
        // hub or chardev exists on that path). The netdev id stays
        // `reimsbridge0` so owned-fragment staleness and stripping
        // recognize it exactly like the stream shape. An explicitly
        // empty tap name refuses instead of falling back silently.
        match spec.tap_ifname.as_deref() {
            Some("") => {
                return Err(AdapterError::InvalidSpec(String::from(
                    "bridge network mode tap ifname must not be empty",
                )));
            }
            Some(tap_ifname) => {
                pairs.push((
                    "-netdev",
                    format!(
                        "tap,ifname={},script=no,downscript=no,id=reimsbridge0",
                        qemu_opt_value(tap_ifname)
                    ),
                ));
            }
            None => {
                let Some(bridge_socket) = spec
                    .bridge_socket
                    .as_deref()
                    .filter(|path| !path.is_empty())
                else {
                    return Err(AdapterError::InvalidSpec(String::from(
                        "bridge network mode needs a bridge socket path",
                    )));
                };
                // The engine QEMU's stream netdev takes a SocketAddress
                // (`addr`), not a chardev: `chardev=` is rejected as an
                // unexpected parameter. The launcher binds the unix
                // listener before start, so QEMU connects as a client.
                pairs.push((
                    "-netdev",
                    format!(
                        "stream,id=reimsbridge0,addr.type=unix,addr.path={}",
                        qemu_opt_value(bridge_socket)
                    ),
                ));
            }
        }
        // No PCI `addr=`: reims-ctl's own devices (graphics) claim
        // slots first, so a pinned slot collides at device init.
        // QEMU auto-assigns the lowest free slot deterministically
        // for a given command shape.
        pairs.push((
            "-device",
            format!(
                "virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac={},romfile=",
                spec.vm.mac
            ),
        ));
    }
    pairs.push((
        "-chardev",
        format!(
            "socket,id=reimstools-out-chardev,path={}",
            qemu_opt_value(mgmt_out)
        ),
    ));
    pairs.push((
        "-chardev",
        format!(
            "socket,id=reimstools-in-chardev,path={}",
            qemu_opt_value(mgmt_in)
        ),
    ));
    // The management SLIRP network lives on its own subnet
    // (10.222.0.0/24, host alias 10.222.0.2): the guest reaches the
    // launcher's guest-bridge server through the guestfwd rule to
    // 127.0.0.1:{bridge_port}. No filter-redirector sits on this
    // netdev: every redirector wiring tried on the engine fork
    // (tx loopback, rx sink) starved SLIRP's DHCP replies before
    // they reached the guest, while plain SLIRP on the dedicated
    // subnet just works (the portal address is on-link, so no
    // relay route-stripping is needed). The relay's two listeners
    // are still bound before start because QEMU's socket chardevs
    // connect as clients and a failed connect aborts the launch;
    // with no QEMU object attached to those chardevs, no frames
    // ever reach the relay, so its forwarding/stripping path stays
    // dormant.
    // reconnect-ms: the guest-bridge server is started by the GUI
    // around the same pipe start; QEMU must not die when its first
    // connect attempt lands before the listener exists.
    pairs.push((
        "-chardev",
        format!(
            "socket,id=reimstools-guestfwd,host=127.0.0.1,port={},reconnect-ms=2000",
            spec.bridge_port
        ),
    ));
    pairs.push((
        "-netdev",
        format!(
            "user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,\
             dhcpstart=10.222.0.15,\
             guestfwd=tcp:10.222.0.2:{0}-chardev:reimstools-guestfwd",
            spec.bridge_port
        ),
    ));
    pairs.push((
        "-device",
        format!("virtio-net-pci,netdev=reimstools-net,mac={mgmt_mac},romfile="),
    ));
    Ok(pairs)
}

/// The system-disk `-drive` argument: the launcher-owned qcow2 image, or
/// — for a raw-passthrough VM — the stored host device as
/// `format=host_device`. The cache mode rides from the stored
/// configuration ([`reims_core::contracts::DiskCache::qemu_value`]); the
/// default spells the historical `writeback`, so a default VM's drive
/// line is unchanged byte-for-byte. `aio=threads` is kept in every case.
fn system_drive_arg(vm: &VmConfig) -> String {
    let cache = vm.disk_cache.qemu_value();
    if vm.disk_kind == reims_core::contracts::DiskKind::Raw {
        let device = qemu_opt_value(vm.raw_disk_path.as_deref().unwrap_or_default());
        format!(
            "if=none,id=disk0,format=host_device,file={device},discard=unmap,\
             detect-zeroes=unmap,aio=threads,cache={cache}"
        )
    } else {
        format!(
            "if=none,id=disk0,format=qcow2,file=disk.qcow2,discard=unmap,\
             detect-zeroes=unmap,aio=threads,cache={cache}"
        )
    }
}

fn pair(args: &mut Vec<String>, flag: &str, value: impl Into<String>) {
    args.push(String::from(flag));
    args.push(value.into());
}

/// Escapes one value for a comma-separated QEMU option string: a comma
/// separates options, so a literal comma (legal in VM names, engine ids and
/// host paths) is doubled. Every interpolation of a path or name into an
/// option value goes through this; plain argument values (program paths,
/// environment) are not QEMU option syntax and stay unescaped.
fn qemu_opt_value(value: &str) -> String {
    value.replace(',', ",,")
}

fn env_set(env: &mut BTreeMap<String, String>, key: &str, value: impl Into<String>) {
    env.insert(String::from(key), value.into());
}

fn machine_arg(os: HostOs, graphics: GraphicsMode) -> String {
    let mut value = String::from("q35,memory-backend=ram,max-ram-below-4g=1G");
    if os == HostOs::Linux && graphics != GraphicsMode::SvgaSafe {
        value.push_str(",dump-guest-core=off");
    }
    value
}

/// The `-cpu` argument. Linux uses the pinned Skylake model with KVM
/// features; Windows (WHPX) uses `max` because the Hyper-V hypervisor refuses
/// CPUID features its partition does not expose (observed as `whpx_init_vcpu
/// failed: Invalid argument` with hr=80070057).
fn cpu_arg(os: HostOs) -> String {
    if os == HostOs::Windows {
        String::from("max")
    } else {
        String::from(
            "Skylake-Client-noTSX-IBRS,kvm=on,vendor=GenuineIntel,+invtsc,vmware-cpuid-freq=on,+ssse3,+sse4.2,+popcnt,+avx,+aes,+xsave,+xsaveopt,check",
        )
    }
}

fn memory_backend(spec: &VmSpec, vcpus: &str, ram: &str) -> String {
    if spec.os == HostOs::Windows {
        format!("memory-backend-ram,id=ram,size={ram},share=on")
    } else {
        format!(
            "memory-backend-memfd,id=ram,size={ram},share=on,prealloc=on,prealloc-threads={vcpus}"
        )
    }
}

fn graphics_device(spec: &VmSpec, engine: &str) -> String {
    if spec.vm.graphics == GraphicsMode::SvgaSafe {
        return String::from("vmware-svga,addr=0x3");
    }
    // A locked shape-capable start registers the reduced shape (`16:9`),
    // which the window keeps natively; a shape past the step bound (or no
    // lock) spells the plain size. The check render assumes a current
    // engine, so shape support is taken as given here — the real launch
    // path probes the installed `reims-ctl` for it.
    let resolution = resolution_setting(
        spec.vm.resolution,
        spec.vm.lock_aspect_ratio,
        spec.vm.graphics.supports_aspect_lock(),
        true,
    );
    // Static multi-display (wave 4): above one display the device names
    // its count and the single stored resolution is replicated to every
    // display, each inner comma doubled on QEMU's line (mirroring
    // upstream reims-ctl's `opt`: `16:9,,16:9,,16:9`), and `displays=`
    // precedes `resolution=` as upstream orders them. One display emits
    // exactly what it always did.
    let (displays, resolution) = if spec.vm.displays > 1 {
        let replicated = vec![resolution.as_str(); spec.vm.displays as usize].join(",,");
        (format!(",displays={}", spec.vm.displays), replicated)
    } else {
        (String::new(), resolution)
    };
    let mut device = format!(
        "reims-graphics-pci,addr=0x3,romfile={}{displays},\
         resolution={resolution}",
        qemu_opt_value(&format!("{engine}/firmware/{}", spec.manifest.rom_filename)),
    );
    if spec.vm.hidpi == HiDpi::TwoX {
        device.push_str(",hidpi=2x");
    }
    if spec.disable_video_decode
        && let Some(prop) = &spec.manifest.video_prop_name
    {
        // Appending into the same buffer avoids a throwaway allocation;
        // writing to a `String` cannot fail.
        let _ = write!(device, ",{prop}");
    }
    device
}

fn environment(spec: &VmSpec, engine: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env_set(&mut env, "REIMS_VGPU_LOG", ENGINE_LOG);
    env_set(&mut env, "REIMS_VGPU_STRICT", "0");
    env_set(&mut env, "__GL_SHADER_DISK_CACHE", "1");
    env_set(
        &mut env,
        "__GL_SHADER_DISK_CACHE_PATH",
        spec.shader_cache_dir.clone(),
    );
    env_set(&mut env, "__GL_SHADER_DISK_CACHE_SKIP_CLEANUP", "1");
    env_set(
        &mut env,
        "MESA_SHADER_CACHE_DIR",
        spec.shader_cache_dir.clone(),
    );
    env_set(&mut env, "MESA_SHADER_CACHE_MAX_SIZE", "2G");
    if spec.os == HostOs::Linux {
        env_set(&mut env, "XDG_CACHE_HOME", "../../cache");
        if spec.vm.graphics == GraphicsMode::Lavapipe {
            env_set(&mut env, "VK_LOADER_DRIVERS_SELECT", "lavapipe");
        }
    }
    // reims-ctl's device-select path: the bundled layer exposes the guest to
    // one GPU even where several report identical VID:DID pairs. Without this
    // the guest window can stay black or never open at all.
    if spec.vm.graphics != GraphicsMode::SvgaSafe {
        env_set(
            &mut env,
            "VK_LOADER_LAYERS_ENABLE",
            "VK_LAYER_REIMS_gpu_select",
        );
        env_set(&mut env, "VK_ADD_LAYER_PATH", format!("{engine}/bin"));
        if !spec.gpu_select.is_empty() {
            env_set(&mut env, "REIMS_GPU_SELECT", spec.gpu_select.clone());
        }
        if let Some((vendor, device)) = spec.gpu_ids {
            // Upstream sets Mesa's variable and the loader's, in that order.
            env_set(
                &mut env,
                "MESA_VK_DEVICE_SELECT",
                format!("{vendor:04x}:{device:04x}"),
            );
            env_set(
                &mut env,
                "VK_LOADER_DEVICE_SELECT",
                format!("{vendor:#06x}:{device:#06x}"),
            );
        }
    }
    if let Some(file) = &spec.gpu_driver_file {
        // Loaders before 1.3.207 read VK_ICD_FILENAMES instead.
        env_set(&mut env, "VK_DRIVER_FILES", file.clone());
        env_set(&mut env, "VK_ICD_FILENAMES", file.clone());
    }
    if let (Some(name), Some(path)) = (
        &spec.manifest.va_driver_name,
        &spec.manifest.va_drivers_relpath,
    ) {
        env_set(&mut env, "LIBVA_DRIVER_NAME", name.clone());
        env_set(&mut env, "LIBVA_DRIVERS_PATH", format!("{engine}/{path}"));
    }
    env
}

#[cfg(test)]
mod tests;
