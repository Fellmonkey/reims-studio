//! Mutation specification and its pure descriptions, commands and steps.

use std::path::PathBuf;

use crate::app_identity::desktop_app_id;

use super::app_integration::associations;
use super::app_integration::shortcut;
use super::commands::{self, validated_interface_name, validated_username};
use super::constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, KVM_IGNORE_MSRS_MODPROBE, KVM_IGNORE_MSRS_MODPROBE_FILE,
    MIN_TTL_TMPFILES_FILE, SYSCTL_FILE, UDEV_FILE, UDMABUF_LIST_LIMIT_FILE,
    UDMABUF_LIST_LIMIT_MODPROBE_FILE, UDMABUF_LOAD_FILE,
};

/// One reversible host mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationSpec {
    /// Launch-at-login entry for the portable launcher.
    Autostart {
        /// Absolute executable started at login.
        exe: PathBuf,
        /// Working directory of the started executable.
        workdir: PathBuf,
    },
    /// Enable Windows Hypervisor Platform (WHPX).
    Whpx,
    /// Enable the Hyper-V hypervisor that WHPX requires.
    HypervHypervisor,
    /// Install the TAP-Windows driver, create an adapter and bridge it.
    TapWindows {
        /// Staged TAP-Windows driver directory.
        driver_dir: PathBuf,
        /// Launcher executable providing `--tap-create`.
        launcher_exe: PathBuf,
    },
    /// Join a TAP-Windows adapter to the Windows network bridge.
    TapBridge {
        /// TAP adapter interface GUID.
        tap_guid: String,
    },
    /// Load and persist the udmabuf module.
    Udmabuf,
    /// Raise and persist the udmabuf list_limit module parameter.
    UdmabufListLimit {
        /// Target runtime value.
        target: u64,
    },
    /// Add a user to the kvm group.
    KvmGroup {
        /// Validated login name.
        user: String,
    },
    /// Raise and persist vm.max_map_count.
    MaxMapCount {
        /// Target runtime value.
        target: u64,
    },
    /// Disable and persist the MGLRU thrashing guard.
    MinTtl,
    /// Enable and persist kvm.ignore_msrs.
    KvmIgnoreMsrs,
    /// Install the USB passthrough udev rule.
    UsbUdev,
    /// Grant a user raw-disk access through the disk group and udev rule.
    RawDisks {
        /// Validated login name.
        user: String,
    },
    /// Create and bring up the shared kernel bridge.
    BridgePrepare,
    /// Prepare a Linux kernel TAP device and attach it to a bridge.
    LinuxTap {
        /// VM name used for the mutation id.
        vm: String,
        /// TAP interface name.
        tap: String,
        /// Bridge interface name.
        bridge: String,
        /// Uplink interface name.
        uplink: String,
        /// Validated login name owning a newly created TAP.
        user: String,
        /// Create the TAP device.
        create_tap: bool,
        /// Attach the uplink to the bridge.
        attach_uplink: bool,
        /// Bring the bridge up.
        bridge_up: bool,
        /// Attach the TAP to the bridge.
        attach_tap: bool,
        /// Bring the TAP up.
        tap_up: bool,
    },
    /// Per-application host shortcut (Start menu `.lnk` on Windows, XDG
    /// `.desktop` entry and optional hicolor icon copy on Linux).
    AppShortcut {
        /// macOS bundle identifier launched with `--launch-app`.
        bundle_id: String,
        /// Application display name.
        app_name: String,
        /// Absolute launcher executable path.
        launcher_exe: PathBuf,
        /// Absolute icon path (`.png` or `.ico`), normally inside the
        /// portable folder.
        icon_path: PathBuf,
        /// On Linux also install the icon into the hicolor theme directory;
        /// ignored on Windows.
        install_icon: bool,
    },
    /// Per-user file associations for `.dmg`/`.pkg` installers (and the
    /// `.app` folder context-menu verb on Windows).
    AppFileAssociations {
        /// Absolute launcher executable path.
        launcher_exe: PathBuf,
        /// Launcher argument tokens placed before the file path.
        install_args: Vec<String>,
    },
}

impl MutationSpec {
    /// Stable identifier: base name or `prefix:parameter`.
    #[must_use]
    pub fn id(&self) -> String {
        match self {
            Self::Autostart { .. } => String::from("autostart"),
            Self::Whpx => String::from("whpx"),
            Self::HypervHypervisor => String::from("hyperv_hypervisor"),
            Self::TapWindows { .. } => String::from("tap-windows"),
            Self::TapBridge { tap_guid } => format!("tap-bridge:{tap_guid}"),
            Self::Udmabuf => String::from("udmabuf"),
            Self::UdmabufListLimit { .. } => String::from("udmabuf.list_limit"),
            Self::KvmGroup { user } => format!("kvm:{user}"),
            Self::MaxMapCount { .. } => String::from("vm.max_map_count"),
            Self::MinTtl => String::from("lru_gen min_ttl_ms"),
            Self::KvmIgnoreMsrs => String::from("kvm_ignore_msrs"),
            Self::UsbUdev => String::from("usb"),
            Self::RawDisks { user } => format!("raw-disks:{user}"),
            Self::BridgePrepare => String::from("bridge-prepare"),
            Self::LinuxTap { vm, .. } => format!("linux-tap:{vm}"),
            Self::AppShortcut { bundle_id, .. } => format!("app-shortcut:{bundle_id}"),
            Self::AppFileAssociations { .. } => String::from("app-file-associations"),
        }
    }

    /// Stable mutation kind without dynamic parameters.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Autostart { .. } => "autostart",
            Self::Whpx => "whpx",
            Self::HypervHypervisor => "hyperv_hypervisor",
            Self::TapWindows { .. } => "tap-windows",
            Self::TapBridge { .. } => "tap-bridge",
            Self::Udmabuf => "udmabuf",
            Self::UdmabufListLimit { .. } => "udmabuf.list_limit",
            Self::KvmGroup { .. } => "kvm",
            Self::MaxMapCount { .. } => "vm.max_map_count",
            Self::MinTtl => "lru_gen min_ttl_ms",
            Self::KvmIgnoreMsrs => "kvm_ignore_msrs",
            Self::UsbUdev => "usb",
            Self::RawDisks { .. } => "raw-disks",
            Self::BridgePrepare => "bridge-prepare",
            Self::LinuxTap { .. } => "linux-tap",
            Self::AppShortcut { .. } => "app-shortcut",
            Self::AppFileAssociations { .. } => "app-file-associations",
        }
    }

    /// Human-readable target of the mutation.
    #[must_use]
    pub fn target(&self) -> String {
        match self {
            Self::Autostart { .. } => String::from("login startup entry"),
            Self::Whpx => String::from("HypervisorPlatform"),
            Self::HypervHypervisor => String::from("Microsoft-Hyper-V-Hypervisor"),
            Self::TapWindows { .. } => String::from("TAP-Windows adapter"),
            Self::TapBridge { tap_guid } => tap_guid.clone(),
            Self::Udmabuf => String::from("/dev/udmabuf"),
            Self::UdmabufListLimit { .. } => String::from(UDMABUF_LIST_LIMIT_FILE),
            Self::KvmGroup { user } => format!("kvm group ({user})"),
            Self::MaxMapCount { .. } => String::from("vm.max_map_count"),
            Self::MinTtl => String::from("/sys/kernel/mm/lru_gen/min_ttl_ms"),
            Self::KvmIgnoreMsrs => String::from("/sys/module/kvm/parameters/ignore_msrs"),
            Self::UsbUdev => String::from(UDEV_FILE),
            Self::RawDisks { .. } => String::from(DISK_UDEV_FILE),
            Self::BridgePrepare => String::from(BRIDGE_NAME),
            Self::LinuxTap { tap, .. } => tap.clone(),
            Self::AppShortcut {
                bundle_id,
                app_name,
                ..
            } => {
                if cfg!(windows) {
                    format!(
                        "Start menu shortcut {}",
                        shortcut::app_shortcut_file_name(bundle_id, app_name)
                    )
                } else {
                    format!(
                        "applications/{}.desktop",
                        desktop_app_id(Some(bundle_id), Some(app_name))
                    )
                }
            }
            Self::AppFileAssociations { .. } => {
                if cfg!(windows) {
                    String::from("HKCU\\Software\\Classes file associations")
                } else {
                    String::from("XDG MIME package and desktop handlers")
                }
            }
        }
    }

    /// Explanation shown in status and cleanup lists.
    #[must_use]
    pub fn description(&self) -> String {
        match self {
            Self::Autostart { .. } => {
                String::from("Launch-at-login entry for the portable launcher")
            }
            Self::Whpx => String::from(
                "Enable Windows Hypervisor Platform (WHPX) so VMs can run on the Windows hypervisor",
            ),
            Self::HypervHypervisor => {
                String::from("Enable the Hyper-V hypervisor that WHPX virtual processors require")
            }
            Self::TapWindows { .. } => String::from(
                "Install the TAP-Windows packet driver and bridge its adapter; removal deletes \
                 adapters and PnP devices but keeps DriverStore driver packages because other \
                 software may share them",
            ),
            Self::TapBridge { tap_guid } => {
                format!("Join TAP-Windows adapter {tap_guid} to the Windows network bridge")
            }
            Self::Udmabuf => String::from("Load the udmabuf module and persist it across boots"),
            Self::UdmabufListLimit { target } => {
                format!("Raise udmabuf list_limit to {target} and persist it across boots")
            }
            Self::KvmGroup { user } => {
                format!("Add {user} to the kvm group for /dev/kvm access")
            }
            Self::MaxMapCount { target } => {
                format!("Raise vm.max_map_count to {target} and persist the sysctl")
            }
            Self::MinTtl => {
                String::from("Disable the MGLRU thrashing guard (lru_gen min_ttl_ms = 0)")
            }
            Self::KvmIgnoreMsrs => {
                String::from("Enable kvm.ignore_msrs=Y for USB passthrough and persist it")
            }
            Self::UsbUdev => {
                String::from("Install the udev rule giving the kvm group access to USB devices")
            }
            Self::RawDisks { user } => {
                format!("Give {user} raw disk access through the disk group and a udev rule")
            }
            Self::BridgePrepare => {
                format!("Create the shared kernel bridge {BRIDGE_NAME}")
            }
            Self::LinuxTap {
                vm, bridge, tap, ..
            } => format!("Prepare TAP device {tap} for VM {vm} on bridge {bridge}"),
            Self::AppShortcut {
                bundle_id,
                app_name,
                ..
            } => format!("Add a host shortcut for {} ({bundle_id})", app_name.trim()),
            Self::AppFileAssociations { .. } => String::from(
                "Register macOS installers (.dmg/.pkg) with the launcher and add an Install \
                 verb for .app folders on Windows",
            ),
        }
    }

    /// Exact command or script the mutation runs, for display before apply.
    #[must_use]
    pub fn command_preview(&self) -> String {
        match self {
            Self::Autostart { exe, workdir } => commands::autostart_preview(exe, workdir),
            Self::Whpx => commands::whpx_command(),
            Self::HypervHypervisor => commands::hyperv_hypervisor_command(),
            Self::TapWindows {
                driver_dir,
                launcher_exe,
            } => commands::tap_install_command(driver_dir, launcher_exe),
            Self::TapBridge { tap_guid } => commands::tap_bridge_command(tap_guid),
            Self::Udmabuf => commands::udmabuf_command(),
            Self::UdmabufListLimit { target } => commands::udmabuf_list_limit_command(*target),
            Self::KvmGroup { user } => commands::kvm_group_command(user),
            Self::MaxMapCount { target } => commands::max_map_count_command(*target),
            Self::MinTtl => commands::min_ttl_command(),
            Self::KvmIgnoreMsrs => commands::kvm_ignore_msrs_command(),
            Self::UsbUdev => commands::usb_udev_command(),
            Self::RawDisks { user } => commands::raw_disks_command(user),
            Self::BridgePrepare => commands::bridge_prepare_command(),
            Self::LinuxTap { .. } => commands::linux_tap_commands(self).join(" && "),
            Self::AppShortcut { .. } => shortcut::preview(self),
            Self::AppFileAssociations { .. } => {
                if cfg!(windows) {
                    associations::windows_associations_apply_script(self)
                } else {
                    associations::linux_associations_preview(
                        self,
                        &associations::linux_association_preview_paths(),
                    )
                }
            }
        }
    }

    /// Human-readable steps apply performs.
    #[must_use]
    pub fn apply_steps(&self) -> Vec<String> {
        match self {
            Self::Autostart { exe, .. } => {
                vec![format!(
                    "Write the launch-at-login entry for {}",
                    exe.display()
                )]
            }
            Self::Whpx => vec![
                String::from("Enable the Windows Hypervisor Platform feature (HypervisorPlatform)"),
                String::from("Restart Windows so WHPX becomes active"),
            ],
            Self::HypervHypervisor => vec![
                String::from("Enable HypervisorPlatform and Microsoft-Hyper-V-Hypervisor"),
                String::from("Restart Windows so the hypervisor becomes active"),
            ],
            Self::TapWindows { launcher_exe, .. } => vec![
                String::from("Stage the bundled TAP-Windows driver package with pnputil"),
                format!(
                    "Create a TAP-Windows adapter through {} --tap-create",
                    launcher_exe.display()
                ),
                String::from("Join the TAP adapter to the physical network bridge"),
            ],
            Self::TapBridge { tap_guid } => vec![format!(
                "Ensure TAP adapter {tap_guid} is a member of the Windows network bridge"
            )],
            Self::Udmabuf => vec![
                String::from("Load udmabuf"),
                format!("Persist udmabuf in {UDMABUF_LOAD_FILE}"),
            ],
            Self::UdmabufListLimit { target } => vec![
                format!("Set udmabuf list_limit to {target} when the parameter is present"),
                format!(
                    "Persist udmabuf list_limit={target} in {UDMABUF_LIST_LIMIT_MODPROBE_FILE}"
                ),
            ],
            Self::KvmGroup { user } => vec![
                format!("Add {user} to the kvm group"),
                String::from("Log in again for the new group membership to apply"),
            ],
            Self::MaxMapCount { target } => vec![
                format!("Raise vm.max_map_count to {target}"),
                format!("Persist vm.max_map_count={target} in {SYSCTL_FILE}"),
            ],
            Self::MinTtl => vec![
                String::from("Set lru_gen min_ttl_ms to 0"),
                format!("Persist the setting in {MIN_TTL_TMPFILES_FILE}"),
            ],
            Self::KvmIgnoreMsrs => vec![
                String::from("Set kvm.ignore_msrs to Y"),
                format!("Persist {KVM_IGNORE_MSRS_MODPROBE} in {KVM_IGNORE_MSRS_MODPROBE_FILE}"),
            ],
            Self::UsbUdev => vec![
                format!("Write the USB passthrough rule to {UDEV_FILE}"),
                String::from("Reload udev rules and trigger USB devices"),
            ],
            Self::RawDisks { user } => vec![
                format!("Add {user} to the disk group"),
                format!("Write the raw-disk udev rule to {DISK_UDEV_FILE}"),
                String::from("Reload udev rules and trigger block devices"),
            ],
            Self::BridgePrepare => vec![
                format!("Create the kernel bridge {BRIDGE_NAME}"),
                format!("Bring {BRIDGE_NAME} up"),
            ],
            Self::LinuxTap { .. } => commands::linux_tap_commands(self),
            Self::AppShortcut {
                bundle_id,
                app_name,
                launcher_exe,
                install_icon,
                ..
            } => {
                let app_id = desktop_app_id(Some(bundle_id), Some(app_name));
                if cfg!(windows) {
                    vec![
                        format!(
                            "Create the Start menu shortcut {}",
                            shortcut::app_shortcut_file_name(bundle_id, app_name)
                        ),
                        format!(
                            "Target {} with --launch-app {bundle_id}",
                            launcher_exe.display()
                        ),
                    ]
                } else {
                    let mut steps = vec![format!(
                        "Write {}.desktop to the XDG applications folder",
                        app_id
                    )];
                    if *install_icon {
                        steps.push(format!(
                            "Install the app icon as {app_id}.png in the hicolor theme"
                        ));
                    }
                    steps
                }
            }
            Self::AppFileAssociations { .. } => {
                if cfg!(windows) {
                    vec![
                        String::from(
                            "Register HKCU file associations for .dmg and .pkg with the launcher",
                        ),
                        String::from("Add an Install in Reims Studio verb for .app folders"),
                    ]
                } else {
                    vec![
                        String::from(
                            "Write MIME types for .dmg and .pkg to the XDG MIME packages folder",
                        ),
                        String::from("Write handler desktop entries for .dmg and .pkg"),
                        String::from("Register the handlers as default with xdg-mime"),
                    ]
                }
            }
        }
    }

    /// Human-readable steps a removal or cleanup performs.
    #[must_use]
    pub fn remove_steps(&self) -> Vec<String> {
        match self {
            Self::Autostart { .. } => {
                vec![String::from("Remove the launch-at-login entry")]
            }
            Self::Whpx => vec![
                String::from("Disable HypervisorPlatform if it is enabled"),
                String::from("Restart Windows to apply the change"),
            ],
            Self::HypervHypervisor => vec![
                String::from(
                    "Disable HypervisorPlatform and Microsoft-Hyper-V-Hypervisor if enabled",
                ),
                String::from("Restart Windows to apply the change"),
            ],
            Self::TapWindows { .. } => vec![
                String::from(
                    "Remove the recorded TAP-Windows adapter, its bridge membership and PnP device",
                ),
                String::from(
                    "Keep DriverStore driver packages because other software may share them",
                ),
            ],
            Self::TapBridge { tap_guid } => vec![format!(
                "Detach TAP adapter {tap_guid} from the Windows network bridge"
            )],
            Self::Udmabuf => vec![
                format!("Remove {UDMABUF_LOAD_FILE}"),
                String::from("Unload udmabuf best-effort"),
            ],
            Self::UdmabufListLimit { .. } => vec![
                format!("Remove {UDMABUF_LIST_LIMIT_MODPROBE_FILE}"),
                String::from("Restore the previous list_limit when it was numeric"),
            ],
            Self::KvmGroup { user } => vec![format!(
                "Remove {user} from the kvm group unless it was already a member before applying"
            )],
            Self::MaxMapCount { .. } => vec![
                format!("Remove {SYSCTL_FILE}"),
                String::from("Restore the previous vm.max_map_count when it was numeric"),
            ],
            Self::MinTtl => vec![
                format!("Remove {MIN_TTL_TMPFILES_FILE}"),
                String::from("Restore the previous min_ttl_ms when it was numeric"),
            ],
            Self::KvmIgnoreMsrs => vec![
                format!("Remove {KVM_IGNORE_MSRS_MODPROBE_FILE}"),
                String::from("Reset kvm.ignore_msrs to N best-effort"),
            ],
            Self::UsbUdev => vec![
                format!("Remove {UDEV_FILE}"),
                String::from("Reload udev rules and trigger USB devices"),
            ],
            Self::RawDisks { user } => vec![
                format!("Remove {DISK_UDEV_FILE}"),
                String::from("Reload udev rules and trigger block devices"),
                format!(
                    "Remove {user} from the disk group unless it was already a member before applying"
                ),
            ],
            Self::BridgePrepare => vec![format!("Delete the bridge {BRIDGE_NAME}")],
            Self::LinuxTap {
                tap,
                uplink,
                bridge,
                create_tap,
                attach_uplink,
                ..
            } => {
                let mut steps = Vec::new();
                if *create_tap {
                    steps.push(format!("Delete TAP device {tap}"));
                } else {
                    steps.push(format!("Leave the reused TAP device {tap} in place"));
                }
                if *attach_uplink {
                    steps.push(format!(
                        "During full cleanup, detach {uplink} from {bridge} when this mutation attached it: ip link set {uplink} nomaster"
                    ));
                }
                steps
            }
            Self::AppShortcut {
                bundle_id,
                app_name,
                install_icon,
                ..
            } => {
                if cfg!(windows) {
                    vec![format!(
                        "Remove the Start menu shortcut {} if it still matches",
                        shortcut::app_shortcut_file_name(bundle_id, app_name)
                    )]
                } else {
                    let app_id = desktop_app_id(Some(bundle_id), Some(app_name));
                    let mut steps = vec![format!("Remove {app_id}.desktop if it still matches")];
                    if *install_icon {
                        steps.push(format!(
                            "Remove the installed {app_id}.png icon if it still matches"
                        ));
                    }
                    steps
                }
            }
            Self::AppFileAssociations { .. } => {
                if cfg!(windows) {
                    vec![String::from(
                        "Remove the owned .dmg/.pkg associations and the .app folder verb from HKCU",
                    )]
                } else {
                    vec![
                        String::from("Remove the owned MIME XML and handler desktop entries"),
                        String::from("Remove the owned default handler entries from mimeapps.list"),
                        String::from("Refresh the MIME database"),
                    ]
                }
            }
        }
    }

    /// Validates the spec before any probe or mutation runs.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message when a path, name, interface or
    /// numeric parameter is unsafe or empty.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Autostart { exe, .. } => {
                if !exe.is_absolute() {
                    return Err(format!(
                        "autostart needs an absolute executable path, got {}",
                        exe.display()
                    ));
                }
                Ok(())
            }
            Self::TapWindows {
                driver_dir,
                launcher_exe,
            } => {
                if driver_dir.as_os_str().is_empty() {
                    return Err(String::from(
                        "TAP-Windows driver directory must not be empty",
                    ));
                }
                if launcher_exe.as_os_str().is_empty() {
                    return Err(String::from(
                        "TAP-Windows launcher executable path must not be empty",
                    ));
                }
                Ok(())
            }
            Self::TapBridge { tap_guid } => {
                if tap_guid.trim().is_empty() {
                    return Err(String::from("TAP bridge GUID must not be empty"));
                }
                Ok(())
            }
            Self::KvmGroup { user } | Self::RawDisks { user } => {
                if validated_username(Some(user)).is_none() {
                    return Err(format!("invalid user name {user:?}"));
                }
                Ok(())
            }
            Self::MaxMapCount { target } => {
                if *target == 0 {
                    return Err(String::from(
                        "vm.max_map_count target must be greater than zero",
                    ));
                }
                Ok(())
            }
            Self::UdmabufListLimit { target } => {
                if *target == 0 {
                    return Err(String::from(
                        "udmabuf list_limit target must be greater than zero",
                    ));
                }
                Ok(())
            }
            Self::LinuxTap {
                vm,
                tap,
                bridge,
                uplink,
                user,
                create_tap,
                ..
            } => {
                if vm.trim().is_empty() {
                    return Err(String::from("VM name must not be empty"));
                }
                for name in [tap, bridge, uplink] {
                    if !validated_interface_name(name) {
                        return Err(format!(
                            "interface name {name:?} is not safe to hand to ip link"
                        ));
                    }
                }
                if *create_tap && validated_username(Some(user)).is_none() {
                    return Err(format!("invalid user name {user:?}"));
                }
                if !create_tap && !user.is_empty() && validated_username(Some(user)).is_none() {
                    return Err(format!("invalid user name {user:?}"));
                }
                Ok(())
            }
            Self::AppShortcut {
                bundle_id,
                app_name,
                launcher_exe,
                icon_path,
                ..
            } => super::app_integration::validate_app_shortcut_local(
                bundle_id,
                app_name,
                launcher_exe,
                icon_path,
            ),
            Self::AppFileAssociations {
                launcher_exe,
                install_args,
            } => super::app_integration::validate_associations_local(launcher_exe, install_args),
            Self::Whpx
            | Self::HypervHypervisor
            | Self::Udmabuf
            | Self::MinTtl
            | Self::KvmIgnoreMsrs
            | Self::UsbUdev
            | Self::BridgePrepare => Ok(()),
        }
    }

    /// Cross-platform validation used when decoding a manifest record: the
    /// absolute path shape may belong to the other host OS so a portable
    /// folder moved between hosts still reports the entry as maintained by
    /// the other platform instead of rejecting the whole manifest.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message for structurally invalid specs.
    pub(crate) fn validate_stored(&self) -> Result<(), String> {
        match self {
            Self::Autostart { .. } => Ok(()),
            Self::AppShortcut {
                bundle_id,
                app_name,
                launcher_exe,
                icon_path,
                ..
            } => super::app_integration::validate_app_shortcut_stored(
                bundle_id,
                app_name,
                launcher_exe,
                icon_path,
            ),
            Self::AppFileAssociations {
                launcher_exe,
                install_args,
            } => super::app_integration::validate_associations_stored(launcher_exe, install_args),
            _ => self.validate(),
        }
    }

    /// Whether apply takes manifest ownership of the target.
    ///
    /// A Linux TAP preparation that only adjusts a reused TAP (neither
    /// creates the device nor attaches the uplink) is idempotent and does
    /// not record ownership, because the target belongs to the user or an
    /// earlier VM start.
    #[must_use]
    pub fn records_ownership(&self) -> bool {
        !matches!(
            self,
            Self::LinuxTap {
                create_tap: false,
                attach_uplink: false,
                ..
            }
        )
    }

    /// Validation used by removal: disabling launch at login does not need an
    /// absolute executable path, matching the historical toggle behavior.
    ///
    /// # Errors
    ///
    /// Returns a validation message for malformed non-autostart specs.
    pub(crate) fn validate_for_remove(&self) -> Result<(), String> {
        match self {
            Self::Autostart { .. } => Ok(()),
            _ => self.validate(),
        }
    }

    /// Whether this is the special launch-at-login mutation that can adopt and
    /// refresh an existing entry.
    #[must_use]
    pub(crate) fn is_autostart(&self) -> bool {
        matches!(self, Self::Autostart { .. })
    }
}
