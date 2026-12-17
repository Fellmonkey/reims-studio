//! Linux host fixes: udmabuf, kvm group, vm.max_map_count, MGLRU
//! min_ttl, kvm.ignore_msrs, the USB and raw-disk udev rules and the shared
//! bridge.

use std::path::Path;

use reims_platform::map_count_target;

use super::HostFix;
use crate::host_facts::{
    KVM_IGNORE_MSRS_FILE, MIN_TTL_FILE, UDEV_FILE, UDEV_RULE, udev_rule_present,
};

/// The raw-disk udev rule file (the USB rule's sibling; see
/// `host_facts::UDEV_FILE`): disk devices join the `disk` group with
/// read/write for the group, so the account added to that group by
/// the `raw-disks` fix can open them without root.
pub(crate) const DISK_UDEV_FILE: &str = "/etc/udev/rules.d/71-reims-ctl-disk.rules";

/// The raw-disk udev rule itself (mirrors the USB rule's shape):
/// block devices of the disk families, group `disk`, mode `0660`,
/// plus the session `uaccess` tag.
pub(crate) const DISK_UDEV_RULE: &str = "SUBSYSTEM==\"block\", KERNEL==\"sd*|hd*|nvme*|mmcblk*\", \
     GROUP=\"disk\", MODE=\"0660\", TAG+=\"uaccess\"";

/// Whether the raw-disk udev rule is installed (same line-equality
/// check the USB rule uses).
fn disk_udev_rule_present() -> bool {
    std::fs::read_to_string(DISK_UDEV_FILE)
        .is_ok_and(|text| text.lines().any(|line| line.trim() == DISK_UDEV_RULE))
}

const MIN_TTL_TMPFILES: &str = "w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0";

/// The modprobe.d line persisting `kvm.ignore_msrs=Y` across reboots
/// (the min_ttl fix's tmpfiles.d persistence, in its modprobe.d form).
const KVM_IGNORE_MSRS_MODPROBE: &str = "options kvm ignore_msrs=Y";

pub(super) fn linux_fixes(memory_mib: u64) -> Vec<HostFix> {
    // Capture the invoking user before any elevation: under `pkexec` the
    // elevated shell runs as root (`$USER` is `root`), so the name added to
    // the `kvm` group has to be resolved from this pre-elevation value (or
    // from `$PKEXEC_UID` inside the elevated shell; see `kvm_group_command`).
    let captured_user = std::env::var("USER").ok();
    linux_fixes_for(memory_mib, &linux_state(), captured_user.as_deref())
}

/// Validates a login name for safe interpolation into the elevated shell.
///
/// Usernames are practically `[a-z0-9_-]`; anything else (spaces, quotes,
/// shell metacharacters, a leading `-` that `usermod` would read as an
/// option) is rejected so the quoted interpolation stays inert. Returns
/// the name unchanged when valid.
pub(crate) fn validated_username(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.is_empty()
        || raw.starts_with('-')
        || !raw
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return None;
    }
    Some(raw.to_owned())
}

/// Builds the elevated `kvm`-group command for a pre-elevation captured
/// user name. Inside the elevated shell the invoking user is resolved
/// first from `$PKEXEC_UID` (`getent passwd` -> login name); the captured
/// name, single-quoted after validation, is only the fallback for helpers
/// that set no `PKEXEC_UID` (the `sudo` fallback in [`super::apply`]). Returns
/// `None` when no safely validated name is available.
pub(super) fn kvm_group_command(captured_user: Option<&str>) -> Option<String> {
    let user = validated_username(captured_user)?;
    // `validated_username` admits no `'`, so single-quoting cannot break out.
    Some(format!(
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
         [ -n \"$invoking_user\" ] || invoking_user='{user}'; \
         usermod -aG kvm \"$invoking_user\""
    ))
}

/// Builds the elevated raw-disk access command for a pre-elevation
/// captured user name: resolve the invoking user exactly like
/// [`kvm_group_command`], add it to the `disk` group, install
/// [`DISK_UDEV_RULE`] (which gives that group read/write on disk
/// devices), reload udev and re-trigger block devices so the rule
/// applies without a replug. `None` when no safely validated name
/// is available (the caller then offers the manual step instead).
pub(super) fn disk_group_command(captured_user: Option<&str>) -> Option<String> {
    let user = validated_username(captured_user)?;
    // `validated_username` admits no `'`, so single-quoting is inert;
    // the rule constant carries no `'` either.
    Some(format!(
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
         [ -n \"$invoking_user\" ] || invoking_user='{user}'; \
         usermod -aG disk \"$invoking_user\" && \
         printf '# reims-studio: raw disks for VMs\\n%s\\n' '{DISK_UDEV_RULE}' \
         > {DISK_UDEV_FILE} && udevadm control --reload && \
         udevadm trigger --subsystem-match=block"
    ))
}

/// Host state the Linux fixes react to, probed once per call.
pub(super) struct LinuxState {
    pub(super) udmabuf: bool,
    pub(super) kvm: bool,
    pub(super) maps: u64,
    pub(super) min_ttl: u64,
    /// The `kvm.ignore_msrs` module parameter; `None` unreadable.
    pub(super) kvm_ignore_msrs: Option<bool>,
    pub(super) udev: bool,
    pub(super) disk_udev: bool,
    /// Whether the shared `reimsbr0` bridge already exists (the
    /// `bridge-prepare` fix creates it empty; a bridge VM's start
    /// attaches its chosen uplink and TAP to it).
    pub(super) reims_bridge: bool,
}

fn linux_state() -> LinuxState {
    LinuxState {
        udmabuf: Path::new("/dev/udmabuf").exists(),
        kvm: std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok(),
        maps: crate::output::read_trim_parse::<u64>("/proc/sys/vm/max_map_count").unwrap_or(0),
        min_ttl: crate::output::read_trim_parse::<u64>(MIN_TTL_FILE).unwrap_or(0),
        kvm_ignore_msrs: crate::host_facts::kvm_ignore_msrs(),
        udev: udev_rule_present(),
        disk_udev: disk_udev_rule_present(),
        reims_bridge: Path::new("/sys/class/net/reimsbr0").exists(),
    }
}

pub(super) fn linux_fixes_for(
    memory_mib: u64,
    state: &LinuxState,
    captured_user: Option<&str>,
) -> Vec<HostFix> {
    let mut out = Vec::new();

    out.push(HostFix {
        code: "udmabuf",
        title: String::from("Load udmabuf"),
        detail: String::from(
            "The guest's memory reaches the GPU through /dev/udmabuf; without it the guest can crash at 4K.",
        ),
        variant: "",
        params: Vec::new(),
        command: String::from(
            "modprobe udmabuf && printf 'udmabuf\\n' > /etc/modules-load.d/reims-studio.conf",
        ),
        done: state.udmabuf,
        restart: false,
    });

    if !state.kvm {
        // Never emit `usermod -aG kvm "$USER"`: the elevated shell runs as
        // root under pkexec, so `$USER` there is `root`, not the caller.
        // Without a safely validated captured name there is no honest fix
        // to offer, so the fix is skipped (and logged) instead of adding
        // the wrong account to the group.
        match kvm_group_command(captured_user) {
            Some(command) => out.push(HostFix {
                code: "kvm",
                title: String::from("Add this user to kvm"),
                detail: String::from("Log in again after this change for /dev/kvm access."),
                variant: "",
                params: Vec::new(),
                command,
                done: false,
                restart: false,
            }),
            // No validated name: offer a manual-guidance row instead of an
            // automated fix. The empty command marks it non-actionable —
            // the UI hides the Apply button for empty commands and
            // `apply` refuses them — so the user sees the exact manual
            // step instead of a silent omission.
            None => out.push(HostFix {
                code: "kvm",
                title: String::from("Add this user to kvm"),
                detail: String::from(
                    "No validated invoking user name could be captured, so the launcher \
                     cannot add you automatically. Run manually: \
                     sudo usermod -aG kvm <your-user-name>, then log in again.",
                ),
                variant: "",
                params: Vec::new(),
                command: String::new(),
                done: false,
                restart: false,
            }),
        }
    }

    let (want, raise) = map_count_target(memory_mib);
    let maps = state.maps;
    if maps < want {
        out.push(HostFix {
            code: "vm.max_map_count",
            title: String::from("Raise vm.max_map_count"),
            detail: format!(
                "Current {maps}, want at least {want}: on an NVIDIA GPU the guest's views are otherwise copied."
            ),
            variant: "",
            params: vec![
                (String::from("current"), maps.to_string()),
                (String::from("want"), want.to_string()),
            ],
            command: format!(
                "sysctl -w vm.max_map_count={raise} && printf 'vm.max_map_count={raise}\\n' > /etc/sysctl.d/99-reims-studio.conf"
            ),
            done: false,
            restart: false,
        });
    }

    let min_ttl = state.min_ttl;
    if min_ttl > 0 {
        out.push(HostFix {
            code: "lru_gen min_ttl_ms",
            title: String::from("Disable MGLRU thrashing guard"),
            detail: format!(
                "min_ttl_ms is {min_ttl}: the kernel can kill QEMU with RAM still free. 0 turns the guard off."
            ),
            variant: "",
            params: vec![(String::from("value"), min_ttl.to_string())],
            command: format!(
                "printf 0 > {MIN_TTL_FILE} && printf '{MIN_TTL_TMPFILES}\\n' > /etc/tmpfiles.d/reims-studio-min-ttl.conf"
            ),
            done: false,
            restart: false,
        });
    }

    // The twin of the min_ttl fix above, for the `kvm.ignore_msrs`
    // Doctor finding (same code, so the finding's Apply button finds
    // this fix directly — no alias needed): write `Y` to the sysfs
    // module parameter now and persist `options kvm ignore_msrs=Y`
    // in modprobe.d for the next boot. Offered only on a proven
    // `Some(false)` — on `None` (module not loaded or sysfs hidden)
    // the write could not land, so an unverifiable host gets no fix
    // to fail halfway.
    if state.kvm_ignore_msrs == Some(false) {
        out.push(HostFix {
            code: "kvm_ignore_msrs",
            title: String::from("Enable kvm.ignore_msrs"),
            detail: String::from(
                "kvm.ignore_msrs is off: USB passthrough can fail when the kernel \
                 meets an MSR it does not handle. The fix writes Y to the module \
                 parameter and persists options kvm ignore_msrs=Y in modprobe.d.",
            ),
            variant: "",
            params: Vec::new(),
            command: format!(
                "printf Y > {KVM_IGNORE_MSRS_FILE} && printf '{KVM_IGNORE_MSRS_MODPROBE}\\n' > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
            ),
            done: false,
            restart: false,
        });
    }

    if !state.udev {
        out.push(HostFix {
            code: "usb",
            title: String::from("USB passthrough rule"),
            detail: String::from(
                "Lets QEMU open the host's USB devices without root; relog or replug applies it.",
            ),
            variant: "",
            params: Vec::new(),
            command: format!(
                "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
            ),
            done: false,
            restart: false,
        });
    }

    if !state.disk_udev {
        // The `raw-disks` Doctor finding's one-click cure (fix and
        // finding share the code, so the finding's Apply button finds
        // it): without the disk-group rule QEMU cannot open raw disk
        // devices as this account and the candidate listing stays
        // empty. Without a validated invoking user the command stays
        // empty and the detail spells out the manual step, mirroring
        // the kvm fix above.
        match disk_group_command(captured_user) {
            Some(command) => out.push(HostFix {
                code: "raw-disks",
                title: String::from("Raw disk access rule"),
                detail: String::from(
                    "Lets QEMU open raw disks without root: adds your account to the \
                     disk group and installs a udev rule for disk devices. Log in \
                     again after this change.",
                ),
                variant: "",
                params: Vec::new(),
                command,
                done: false,
                restart: false,
            }),
            None => out.push(HostFix {
                code: "raw-disks",
                title: String::from("Raw disk access rule"),
                detail: format!(
                    "No validated invoking user name could be captured, so the launcher \
                     cannot grant access automatically. Run manually: \
                     sudo usermod -aG disk <your-user-name>, write '{DISK_UDEV_RULE}' \
                     to {DISK_UDEV_FILE}, run sudo udevadm control --reload && \
                     sudo udevadm trigger --subsystem-match=block, then log in again."
                ),
                variant: "",
                params: Vec::new(),
                command: String::new(),
                done: false,
                restart: false,
            }),
        }
    }

    if !state.reims_bridge {
        // The `bridge-linux` Doctor finding's one-click cure (the
        // finding's Apply button resolves here through the alias in
        // `diagnose::doctor_fix`): create the shared empty bridge
        // `reimsbr0` and bring it up. Attaching the chosen uplink to
        // it is deliberately NOT part of the fix — that is a per-VM
        // choice the bridge start makes once (see the Linux lifecycle
        // in `vm.rs`), so one host-wide fix stays valid for every VM.
        // The `add` tolerates an existing device (a race with another
        // launcher instance); the `set up` is the success signal.
        out.push(HostFix {
            code: "bridge-prepare",
            title: String::from("Create bridge reimsbr0"),
            detail: String::from(
                "Creates the empty kernel bridge reimsbr0 that Linux bridge-mode \
                 VMs attach their TAP device to. Starting a bridge VM attaches \
                 its chosen uplink to this bridge once. Needs iproute2 (the ip \
                 command).",
            ),
            variant: "",
            params: Vec::new(),
            command: String::from(
                "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
                 ip link set reimsbr0 up",
            ),
            done: false,
            restart: false,
        });
    }
    out
}
