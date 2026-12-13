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
    ContractError, EngineManifest, GraphicsMode, HiDpi, HostOs, SLIRP_GATEWAY, Validate, VmConfig,
    resolution_setting,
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
    /// (management NIC TX, `filter-redirector queue=tx`). Required under
    /// bridge/off modes, ignored under NAT.
    pub mgmt_out_socket: Option<String>,
    /// AF_UNIX socket path of the management relay's input chardev
    /// (frames injected toward the guest, `filter-redirector queue=rx`).
    /// Required under bridge/off modes, ignored under NAT.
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
            format!("if=pflash,format=raw,readonly=on,file={engine}/firmware/OVMF_CODE.fd"),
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
                format!("if=none,id=installer,format=raw,snapshot=on,file={image}"),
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
        // management pair the relay strips DHCP routes on).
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
    let escaped = path.replace('\\', "/").replace(',', ",,");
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
/// NIC is a second `virtio-net-pci` on a `user` netdev (`ipv6=off`), with
/// two `filter-redirector` objects splitting its TX (`queue=tx`, toward
/// the relay's output socket) from frames injected toward the guest
/// (`queue=rx`, from the relay's input socket) — the shape the relay in
/// `reims-packetbridge` serves and the live registration stamps into
/// `extra_args`. Missing socket paths or management MAC refuse the spec:
/// a half-rendered network must never reach QEMU.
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
                    format!("tap,ifname={tap_ifname},script=no,downscript=no,id=reimsbridge0"),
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
                pairs.push((
                    "-chardev",
                    format!("socket,id=reimsbridge0-chardev,path={bridge_socket}"),
                ));
                pairs.push((
                    "-netdev",
                    String::from("stream,id=reimsbridge0,chardev=reimsbridge0-chardev"),
                ));
            }
        }
        pairs.push((
            "-device",
            format!(
                "virtio-net-pci,addr=0x4,netdev=reimsbridge0,ctrl_vq=off,mac={},romfile=",
                spec.vm.mac
            ),
        ));
    }
    pairs.push((
        "-chardev",
        format!("socket,id=reimstools-out-chardev,path={mgmt_out}"),
    ));
    pairs.push((
        "-chardev",
        format!("socket,id=reimstools-in-chardev,path={mgmt_in}"),
    ));
    pairs.push(("-netdev", String::from("user,id=reimstools-net,ipv6=off")));
    pairs.push((
        "-device",
        format!("virtio-net-pci,netdev=reimstools-net,mac={mgmt_mac},romfile="),
    ));
    pairs.push((
        "-object",
        String::from(
            "filter-redirector,id=reimstools-filter-tx,netdev=reimstools-net,\
             chardev=reimstools-out-chardev,queue=tx",
        ),
    ));
    pairs.push((
        "-object",
        String::from(
            "filter-redirector,id=reimstools-filter-rx,netdev=reimstools-net,\
             chardev=reimstools-in-chardev,queue=rx",
        ),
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
        let device = vm.raw_disk_path.as_deref().unwrap_or_default();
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
        "reims-graphics-pci,addr=0x3,romfile={engine}/firmware/{romfile}{displays},\
         resolution={resolution}",
        romfile = spec.manifest.rom_filename,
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
mod tests {
    use crate::AdapterError;
    use crate::CommandSpec;
    use crate::EngineAdapter;
    use crate::VmSpec;

    use reims_core::contracts::{
        Channel, EngineManifest, GraphicsMode, HiDpi, HostOs, UsbDevice, VmConfig,
    };

    fn manifest(os: HostOs) -> EngineManifest {
        let mut manifest = reims_testkit::manifest_for(os, Channel::Master, "linux64-master-abc");
        manifest.source_revision = String::from("abc");
        manifest.qemu_revision = String::from("def");
        manifest.rom_filename = String::from("Custom.rom");
        manifest.video_prop_name = Some(String::from("custom-video-disable"));
        manifest.guest_kexts = Vec::new();
        manifest
    }

    fn spec(os: HostOs, graphics: GraphicsMode) -> VmSpec {
        let mut vm = VmConfig::new("macos-tahoe");
        vm.graphics = graphics;
        vm.usb_devices = vec![UsbDevice {
            vid: String::from("1234"),
            pid: String::from("5678"),
        }];
        VmSpec {
            os,
            engine_id: String::from("linux64-master-abc"),
            manifest: manifest(os),
            vm,
            installer_image: Some(String::from("BaseSystem.img")),
            qmp_port: 4444,
            bridge_port: 8080,
            shader_cache_dir: String::from("../../cache/shaders/linux64"),
            disable_video_decode: false,
            gpu_select: String::new(),
            gpu_ids: None,
            gpu_driver_file: None,
            bridge_socket: None,
            tap_ifname: None,
            mgmt_out_socket: None,
            mgmt_in_socket: None,
            provision_image: None,
        }
    }

    fn has_arg(command: &CommandSpec, needle: &str) -> bool {
        command.args.iter().any(|arg| arg.contains(needle))
    }

    #[test]
    fn linux_v1_uses_the_fixed_pci_map() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter
            .build(&spec(HostOs::Linux, GraphicsMode::Reims))
            .expect("command");

        assert_eq!(
            command.program,
            "../../engines/linux64-master-abc/bin/qemu-system-x86_64"
        );
        assert_eq!(command.working_dir, "vms/macos-tahoe");
        assert!(has_arg(&command, "max-ram-below-4g=1G"));
        assert!(has_arg(&command, "dump-guest-core=off"));
        assert!(has_arg(&command, "threads=1"));
        assert!(has_arg(&command, "base=utc,clock=host"));
        assert!(has_arg(&command, "memory-backend-memfd"));
        assert!(has_arg(&command, "prealloc-threads=4"));
        assert!(has_arg(&command, "ICH9-LPC.disable_s3=1"));
        assert!(has_arg(
            &command,
            "readonly=on,file=../../engines/linux64-master-abc/firmware/OVMF_CODE.fd"
        ));
        assert!(has_arg(&command, "if=pflash,format=raw,file=OVMF_VARS.fd"));
        assert!(has_arg(&command, "ich9-ahci,id=sata,addr=0x2"));
        assert!(has_arg(&command, "bus=sata.0,drive=opencore,bootindex=1"));
        assert!(has_arg(&command, "bus=sata.1,drive=installer"));
        assert!(
            !command
                .args
                .iter()
                .filter(|arg| arg.starts_with("ide-hd,"))
                .any(|arg| arg.contains("romfile="))
        );
        assert!(has_arg(&command, "-accel"));
        assert!(has_arg(&command, "Skylake-Client-noTSX-IBRS"));
        assert!(has_arg(&command, "nvme,addr=0xa"));
        assert!(has_arg(&command, "Custom.rom"));
        assert!(has_arg(&command, "addr=0x4,netdev=net0,ctrl_vq=off"));
        assert!(has_arg(&command, "host=10.0.2.2"));
        assert!(has_arg(
            &command,
            "addr=0x5,conditional-intr-mapping=on,p2=7,p3=7"
        ));
        assert!(has_arg(
            &command,
            "usb-host,bus=xhci.0,vendorid=0x1234,productid=0x5678"
        ));
        assert!(has_arg(&command, "addr=0x7,streams=1"));
        assert!(has_arg(&command, "addr=0x8,streams=1,input-streams=1"));
        assert!(has_arg(&command, "isa-applesmc,osk="));
        assert!(has_arg(&command, "tcp:127.0.0.1:4444,server=on,wait=off"));
        assert_eq!(
            command.env.get("LIBVA_DRIVER_NAME").map(String::as_str),
            Some("nvidia")
        );
    }

    #[test]
    fn windows_v1_shares_memory_and_uses_windows_binary() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter
            .build(&spec(HostOs::Windows, GraphicsMode::Reims))
            .expect("command");
        assert!(command.program.ends_with("qemu-system-x86_64.exe"));
        assert!(has_arg(
            &command,
            "memory-backend-ram,id=ram,size=8192M,share=on"
        ));
        assert!(!has_arg(&command, "dump-guest-core=off"));
        assert!(has_arg(&command, "-display"));
        assert!(command.args.iter().any(|arg| arg == "whpx"));
        assert!(command.env.contains_key("LIBVA_DRIVERS_PATH"));
        assert!(!command.env.contains_key("XDG_CACHE_HOME"));
    }

    #[test]
    fn safe_mode_caps_the_display_and_drops_reims_device() {
        let mut input = spec(HostOs::Linux, GraphicsMode::SvgaSafe);
        input.vm.resolution.width = 1280;
        input.vm.resolution.height = 720;
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter.build(&input).expect("command");
        assert!(has_arg(&command, "vmware-svga,addr=0x3"));
        assert!(!has_arg(&command, "reims-graphics-pci"));
        assert!(!has_arg(&command, "-display"));
        assert!(!has_arg(&command, "-vga"));
    }

    #[test]
    fn video_property_comes_from_the_manifest() {
        let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
        input.disable_video_decode = true;
        input.manifest.rom_filename = String::from("Other.rom");
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter.build(&input).expect("command");
        assert!(has_arg(&command, "Other.rom"));
        assert!(has_arg(&command, ",custom-video-disable"));
    }

    #[test]
    fn gpu_select_enables_the_bundled_layer() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
        input.gpu_select = String::from("10de:2204");
        let command = adapter.build(&input).expect("command");
        assert_eq!(
            command
                .env
                .get("VK_LOADER_LAYERS_ENABLE")
                .map(String::as_str),
            Some("VK_LAYER_REIMS_gpu_select")
        );
        assert_eq!(
            command.env.get("VK_ADD_LAYER_PATH").map(String::as_str),
            Some("../../engines/linux64-master-abc/bin")
        );
        assert_eq!(
            command.env.get("REIMS_GPU_SELECT").map(String::as_str),
            Some("10de:2204")
        );

        let safe = adapter
            .build(&spec(HostOs::Windows, GraphicsMode::SvgaSafe))
            .expect("safe command");
        assert!(!safe.env.contains_key("VK_LOADER_LAYERS_ENABLE"));
    }

    #[test]
    fn autodetected_gpu_sets_both_device_select_variables() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
        input.gpu_ids = Some((0x10de, 0x2204));
        input.gpu_driver_file = Some(String::from("/icd/nvidia.json"));
        let command = adapter.build(&input).expect("command");
        assert_eq!(
            command.env.get("MESA_VK_DEVICE_SELECT").map(String::as_str),
            Some("10de:2204")
        );
        assert_eq!(
            command
                .env
                .get("VK_LOADER_DEVICE_SELECT")
                .map(String::as_str),
            Some("0x10de:0x2204")
        );
        assert_eq!(
            command.env.get("VK_DRIVER_FILES").map(String::as_str),
            Some("/icd/nvidia.json")
        );
    }

    /// A locked accelerated start carries the reduced shape in the
    /// device's `resolution=` (the window keeps it natively); a shape
    /// past the step bound falls back to the plain size. The legacy
    /// aspect-lock env var is never set by the adapter, in any case.
    #[test]
    fn locked_reims_emits_a_shape_and_never_the_legacy_env() {
        use reims_core::contracts::Resolution;

        const LOCK_ENV: &str = "REIMS_VGPU_WINDOW_LOCK_ASPECT";
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let locked = |graphics: GraphicsMode, width: u32, height: u32| {
            let mut input = spec(HostOs::Windows, graphics);
            input.vm.lock_aspect_ratio = true;
            input.vm.resolution = Resolution { width, height };
            adapter.build(&input).expect("command")
        };

        let shaped = locked(GraphicsMode::Reims, 1920, 1080);
        assert!(has_arg(&shaped, "resolution=16:9"), "{:?}", shaped.args);
        assert!(!shaped.env.contains_key(LOCK_ENV));

        for (width, height) in [(3440, 1440), (1366, 768)] {
            let fallback = locked(GraphicsMode::Reims, width, height);
            assert!(
                has_arg(&fallback, &format!("resolution={width}x{height}")),
                "{:?}",
                fallback.args
            );
            assert!(!fallback.env.contains_key(LOCK_ENV));
        }

        let safe = locked(GraphicsMode::SvgaSafe, 1280, 720);
        assert!(has_arg(&safe, "vmware-svga,addr=0x3"));
        assert!(!has_arg(&safe, "reims-graphics-pci"));
        assert!(!safe.env.contains_key(LOCK_ENV));

        let unlocked = adapter
            .build(&spec(HostOs::Windows, GraphicsMode::Reims))
            .expect("unlocked command");
        assert!(has_arg(&unlocked, "resolution=1920x1080"));
        assert!(!unlocked.env.contains_key(LOCK_ENV));

        // `hidpi=2x` still follows the shape.
        let mut hidpi = spec(HostOs::Windows, GraphicsMode::Reims);
        hidpi.vm.lock_aspect_ratio = true;
        hidpi.vm.hidpi = HiDpi::TwoX;
        let hidpi = adapter.build(&hidpi).expect("hidpi command");
        assert!(
            has_arg(&hidpi, "resolution=16:9,hidpi=2x"),
            "{:?}",
            hidpi.args
        );
    }

    /// Static multi-display (wave 4): above one display the device names
    /// `displays={n}` before `resolution=`, and the single stored
    /// resolution (shape when locked, plain size otherwise) is replicated
    /// to every display with each inner comma doubled. One display emits
    /// no `displays=` at all (the goldens pin that byte-for-byte).
    #[test]
    fn several_displays_replicate_the_resolution_with_doubled_commas() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");

        let mut locked = spec(HostOs::Windows, GraphicsMode::Reims);
        locked.vm.lock_aspect_ratio = true;
        locked.vm.displays = 3;
        let command = adapter.build(&locked).expect("command");
        assert!(
            has_arg(&command, ",displays=3,resolution=16:9,,16:9,,16:9"),
            "{:?}",
            command.args
        );
        assert!(!has_arg(&command, "displays=1"), "{:?}", command.args);

        let mut plain = spec(HostOs::Windows, GraphicsMode::Reims);
        plain.vm.displays = 2;
        let command = adapter.build(&plain).expect("command");
        assert!(
            has_arg(&command, ",displays=2,resolution=1920x1080,,1920x1080"),
            "{:?}",
            command.args
        );

        // `hidpi=2x` still follows the replicated list.
        plain.vm.hidpi = HiDpi::TwoX;
        let command = adapter.build(&plain).expect("hidpi command");
        assert!(
            has_arg(&command, "resolution=1920x1080,,1920x1080,hidpi=2x"),
            "{:?}",
            command.args
        );

        // One display: no `displays=` property, single resolution entry.
        let single = adapter
            .build(&spec(HostOs::Windows, GraphicsMode::Reims))
            .expect("single-display command");
        assert!(!has_arg(&single, "displays="), "{:?}", single.args);
        assert!(
            has_arg(&single, "resolution=1920x1080"),
            "{:?}",
            single.args
        );
    }

    #[test]
    fn lavapipe_sets_the_loader_override() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter
            .build(&spec(HostOs::Linux, GraphicsMode::Lavapipe))
            .expect("command");
        assert_eq!(
            command
                .env
                .get("VK_LOADER_DRIVERS_SELECT")
                .map(String::as_str),
            Some("lavapipe")
        );
    }

    #[test]
    fn unsupported_abi_is_rejected() {
        assert!(matches!(
            EngineAdapter::for_abi(2),
            Err(AdapterError::UnsupportedAbi { version: 2 })
        ));
    }

    #[test]
    fn mismatched_os_is_rejected() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
        input.os = HostOs::Linux;
        assert!(matches!(
            adapter.build(&input),
            Err(AdapterError::InvalidSpec(_))
        ));
    }

    /// The disk cache rides from the stored config, and the default
    /// spells the historical drive line byte-for-byte (the goldens).
    #[test]
    fn disk_cache_modes_spell_into_the_drive_line() {
        use reims_core::contracts::{DiskCache, DiskKind};

        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let drive = |mutate: &dyn Fn(&mut VmConfig)| -> String {
            let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
            mutate(&mut input.vm);
            let command = adapter.build(&input).expect("command");
            command
                .args
                .iter()
                .find(|arg| arg.contains("id=disk0"))
                .expect("system drive")
                .clone()
        };

        assert_eq!(
            drive(&|_| {}),
            "if=none,id=disk0,format=qcow2,file=disk.qcow2,discard=unmap,\
             detect-zeroes=unmap,aio=threads,cache=writeback"
        );
        assert!(drive(&|vm| vm.disk_cache = DiskCache::Writeback).ends_with("cache=writeback"));
        assert!(drive(&|vm| vm.disk_cache = DiskCache::None).ends_with("cache=none"));
        assert!(drive(&|vm| vm.disk_cache = DiskCache::Unsafe).ends_with("cache=unsafe"));

        // Raw passthrough: the host device, host_device format, same cache.
        let raw = drive(&|vm| {
            vm.disk_kind = DiskKind::Raw;
            vm.raw_disk_path = Some(String::from(r"\\.\PhysicalDrive2"));
        });
        assert_eq!(
            raw,
            r"if=none,id=disk0,format=host_device,file=\\.\PhysicalDrive2,discard=unmap,detect-zeroes=unmap,aio=threads,cache=writeback"
        );
        let raw_none = drive(&|vm| {
            vm.disk_kind = DiskKind::Raw;
            vm.raw_disk_path = Some(String::from("/dev/sdb"));
            vm.disk_cache = DiskCache::None;
        });
        assert!(
            raw_none.contains("format=host_device,file=/dev/sdb")
                && raw_none.ends_with("cache=none"),
            "{raw_none}"
        );
    }

    /// REIMSPROV parity: a staged provision image renders the exact
    /// drive/device pair the live start merges into extra args, after
    /// the xhci bus exists; absent renders nothing, empty is refused.
    #[test]
    fn provision_image_renders_usb_storage_after_xhci() {
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
        input.provision_image = Some(String::from(".reims-studio-provision.img"));
        let command = adapter.build(&input).expect("provision command");
        let drive_at = command
            .args
            .iter()
            .position(|arg| arg.contains("id=reimsprov,"))
            .expect("provision drive");
        assert_eq!(
            command.args[drive_at],
            "id=reimsprov,if=none,format=raw,readonly=on,file=.reims-studio-provision.img"
        );
        assert_eq!(command.args[drive_at - 1], "-drive");
        assert_eq!(
            command.args[drive_at + 2],
            "usb-storage,id=reimsprov-dev,drive=reimsprov,bus=xhci.0"
        );
        assert_eq!(command.args[drive_at + 1], "-device");
        let xhci_at = command
            .args
            .iter()
            .position(|arg| arg.contains("qemu-xhci"))
            .expect("xhci");
        assert!(drive_at > xhci_at, "provision drive follows the xhci bus");

        let plain = adapter
            .build(&spec(HostOs::Windows, GraphicsMode::Reims))
            .expect("plain command");
        assert!(
            !has_arg(&plain, "reimsprov"),
            "no provision args when absent"
        );

        let mut empty = input;
        empty.provision_image = Some(String::new());
        assert!(matches!(
            adapter.build(&empty),
            Err(AdapterError::InvalidSpec(message)) if message.contains("provision")
        ));
    }

    #[test]
    fn hidpi_reaches_the_graphics_device() {
        let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
        input.vm.hidpi = HiDpi::TwoX;
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter.build(&input).expect("command");
        assert!(has_arg(&command, ",hidpi=2x"));
    }

    /// Bridge mode: the main NIC becomes a `stream` netdev on the
    /// packetbridge chardev at the usual slot, the management pair
    /// follows, and no SLIRP main netdev (or its forwards) survives —
    /// the contract already forbids forwards outside NAT.
    #[test]
    fn bridge_mode_renders_stream_main_and_management_pair() {
        use reims_core::contracts::{NetworkConfig, NetworkMode};

        let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
        input.vm.set_network_config(NetworkConfig {
            mode: NetworkMode::Bridge,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: Some(String::from("Ethernet")),
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });
        input.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
        input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
        input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter.build(&input).expect("bridge command");
        assert!(has_arg(
            &command,
            "socket,id=reimsbridge0-chardev,path=/tmp/vm/bridge.sock"
        ));
        assert!(has_arg(
            &command,
            "stream,id=reimsbridge0,chardev=reimsbridge0-chardev"
        ));
        assert!(has_arg(
            &command,
            "virtio-net-pci,addr=0x4,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33"
        ));
        assert!(has_arg(&command, "user,id=reimstools-net,ipv6=off"));
        assert!(has_arg(
            &command,
            "virtio-net-pci,netdev=reimstools-net,mac=52:54:00:aa:bb:cc,romfile="
        ));
        assert!(has_arg(
            &command,
            "filter-redirector,id=reimstools-filter-tx,netdev=reimstools-net,chardev=reimstools-out-chardev,queue=tx"
        ));
        assert!(has_arg(
            &command,
            "filter-redirector,id=reimstools-filter-rx,netdev=reimstools-net,chardev=reimstools-in-chardev,queue=rx"
        ));
        assert!(
            !has_arg(&command, "host=10.0.2.2"),
            "no SLIRP main netdev under bridge: {:?}",
            command.args
        );
        assert!(
            !has_arg(&command, "netdev=net0"),
            "the NAT device must not survive under bridge: {:?}",
            command.args
        );

        // Missing socket paths or management MAC refuse the spec.
        let mut no_socket = input.clone();
        no_socket.bridge_socket = None;
        assert!(matches!(
            adapter.build(&no_socket),
            Err(AdapterError::InvalidSpec(message)) if message.contains("bridge socket")
        ));
        let mut no_mac = input;
        no_mac.vm.network.as_mut().expect("bridge config").mgmt_mac = None;
        assert!(matches!(
            adapter.build(&no_mac),
            Err(AdapterError::InvalidSpec(message)) if message.contains("mgmt")
        ));
    }

    /// Linux bridge mode with a TAP name: the main NIC is the kernel
    /// `tap` netdev under the same owned id (so stale/strip detection
    /// keeps working), with no stream chardev at all; the management
    /// pair still follows. An empty tap name refuses, and a tap name
    /// wins over a bridge socket when both are set.
    #[test]
    fn linux_bridge_mode_renders_tap_main_without_stream() {
        use reims_core::contracts::{NetworkConfig, NetworkMode};

        let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
        input.vm.set_network_config(NetworkConfig {
            mode: NetworkMode::Bridge,
            uplink_guid: Some(String::from("eth0")),
            uplink_name: Some(String::from("eth0")),
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });
        input.tap_ifname = Some(String::from("reims-maco-4c16"));
        input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
        input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter.build(&input).expect("linux bridge command");
        assert!(has_arg(
            &command,
            "tap,ifname=reims-maco-4c16,script=no,downscript=no,id=reimsbridge0"
        ));
        assert!(has_arg(
            &command,
            "virtio-net-pci,addr=0x4,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33"
        ));
        assert!(has_arg(&command, "user,id=reimstools-net,ipv6=off"));
        assert!(
            !has_arg(&command, "stream,id=reimsbridge0"),
            "no stream netdev on the TAP path: {:?}",
            command.args
        );
        assert!(
            !has_arg(&command, "reimsbridge0-chardev"),
            "no bridge chardev on the TAP path: {:?}",
            command.args
        );
        assert!(
            !command.args.iter().any(|arg| arg.contains("bridge.sock")),
            "no socket path leaks into the TAP render: {:?}",
            command.args
        );

        // Tap wins over a stray bridge socket; empty refuses.
        let mut both = input.clone();
        both.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
        let command = adapter.build(&both).expect("tap wins over socket");
        assert!(has_arg(&command, "tap,ifname=reims-maco-4c16"));
        assert!(!has_arg(&command, "bridge.sock"));

        let mut empty = input;
        empty.tap_ifname = Some(String::new());
        assert!(matches!(
            adapter.build(&empty),
            Err(AdapterError::InvalidSpec(message)) if message.contains("tap")
        ));
    }

    /// Off mode: no main NIC at all, only the management pair.
    #[test]
    fn off_mode_renders_only_the_management_pair() {
        use reims_core::contracts::{NetworkConfig, NetworkMode};

        let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
        input.vm.set_network_config(NetworkConfig {
            mode: NetworkMode::Off,
            uplink_guid: None,
            uplink_name: None,
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });
        input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
        input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
        let adapter = EngineAdapter::for_abi(1).expect("adapter");
        let command = adapter.build(&input).expect("off command");
        assert!(has_arg(&command, "user,id=reimstools-net,ipv6=off"));
        assert!(has_arg(
            &command,
            "netdev=reimstools-net,mac=52:54:00:aa:bb:cc"
        ));
        assert!(
            !has_arg(&command, "reimsbridge0"),
            "off mode has no main bridge: {:?}",
            command.args
        );
        assert!(
            !has_arg(&command, "netdev=net0"),
            "off mode has no NAT device: {:?}",
            command.args
        );
    }
}
