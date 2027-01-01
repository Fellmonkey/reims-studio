//! Read-only live probes for the local runner.

use std::path::Path;

use super::super::constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, DISK_UDEV_RULE, GROUPS_FILE, KVM_IGNORE_MSRS_FILE,
    KVM_IGNORE_MSRS_MODPROBE_FILE, MAX_MAP_COUNT_FILE, MIN_TTL_FILE, MIN_TTL_TMPFILES_FILE,
    SYS_CLASS_NET, SYSCTL_FILE, UDEV_FILE, UDEV_RULE, UDMABUF_DEVICE, UDMABUF_LIST_LIMIT_FILE,
    UDMABUF_LIST_LIMIT_MODPROBE_FILE, UDMABUF_LOAD_FILE, disk_udev_content,
    kvm_ignore_msrs_modprobe_content, min_ttl_tmpfiles_content, sysctl_content,
    udmabuf_list_limit_modprobe_content, udmabuf_load_content, usb_udev_content,
};
use super::super::revert_scripts::{
    tap_bridge_probe_script, tap_windows_adapter_guid_script, tap_windows_probe_script,
    windows_feature_probe_command,
};
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, HostProbe};
use super::{autostart, exec};

/// Parses `Name=InstallState` lines printed by the Windows feature probe.
pub(crate) fn parse_feature_states(text: &str) -> (Option<u32>, Option<u32>) {
    let mut states = (None, None);
    for line in text.lines() {
        let Some((name, state)) = line.trim().split_once('=') else {
            continue;
        };
        let parsed = state.trim().parse::<u32>().ok();
        match name.trim() {
            "HypervisorPlatform" => states.0 = parsed,
            "Microsoft-Hyper-V-Hypervisor" => states.1 = parsed,
            _ => {}
        }
    }
    states
}

/// Whether `group` in `/etc/group`-style text lists `user` as a member.
pub(crate) fn group_has_member(text: &str, group: &str, user: &str) -> bool {
    for line in text.lines() {
        let mut fields = line.split(':');
        if fields.next() != Some(group) {
            continue;
        }
        let _password = fields.next();
        let _gid = fields.next();
        let Some(members) = fields.next() else {
            continue;
        };
        return members
            .split(',')
            .any(|member| !member.is_empty() && member.trim() == user);
    }
    false
}

/// Whether the live account database lists `user` in `group`.
pub(crate) fn system_group_has_member(group: &str, user: &str) -> bool {
    system_group_has_member_checked(group, user).unwrap_or(false)
}

fn system_group_has_member_checked(group: &str, user: &str) -> Option<bool> {
    let text = exec::read_text(Path::new(GROUPS_FILE))?;
    Some(group_has_member(&text, group, user))
}

fn present_owned(present: bool, record: Option<&HostMutationRecord>) -> HostProbe {
    if !present {
        HostProbe::Absent
    } else if record.is_some() {
        HostProbe::Owned
    } else {
        HostProbe::Present
    }
}

fn probe_unavailable(message: &str) -> HostProbe {
    HostProbe::Stale(message.to_owned())
}

/// Classifies an existing persistence file with exact expected content when no
/// manifest record owns it: matching content is `present` (never adopted),
/// different content is `stale` (refused rather than overwritten).
pub(crate) fn unowned_exact_file_probe(bytes: &[u8], expected: &str) -> HostProbe {
    if bytes == expected.as_bytes() {
        HostProbe::Present
    } else {
        HostProbe::Stale(String::from(
            "persistence file exists with different content",
        ))
    }
}

/// Classifies an existing rule file when no manifest record owns it: a file
/// carrying the expected rule line is `present`, any other content is `stale`.
pub(crate) fn unowned_rule_file_probe(bytes: &[u8], rule: &str) -> HostProbe {
    let text = String::from_utf8_lossy(bytes);
    if text.lines().any(|line| line.trim() == rule) {
        HostProbe::Present
    } else {
        HostProbe::Stale(String::from("rule file exists with different content"))
    }
}

pub(super) fn windows_feature_states() -> Option<(Option<u32>, Option<u32>)> {
    let output = exec::run_user_powershell(&windows_feature_probe_command())?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(parse_feature_states(&text))
}

/// Serializes a Windows optional-feature probe snapshot for manifest
/// `previous` evidence.
pub(crate) fn feature_states_previous(states: (Option<u32>, Option<u32>)) -> String {
    fn state_text(state: Option<u32>) -> String {
        state.map_or_else(|| String::from("unknown"), |value| value.to_string())
    }
    format!(
        "HypervisorPlatform={};Microsoft-Hyper-V-Hypervisor={}",
        state_text(states.0),
        state_text(states.1)
    )
}

/// Whether a feature in a recorded Windows-feature snapshot was already
/// enabled (`InstallState` 1) before the launcher changed anything.
pub(crate) fn feature_was_enabled(previous: Option<&str>, feature: &str) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    previous.split(';').any(|part| {
        let Some((name, value)) = part.split_once('=') else {
            return false;
        };
        name.trim() == feature && value.trim().parse::<u32>().is_ok_and(|state| state == 1)
    })
}

/// Reads the interface GUID of the first present TAP-Windows adapter, keeping
/// "probe could not run" (`None`) apart from "no adapter is present"
/// (`Some(None)`).
pub(super) fn tap_adapter_guid_probe() -> Option<Option<String>> {
    let output = exec::run_user_powershell(&tap_windows_adapter_guid_script())?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let guid = text.trim();
    Some((!guid.is_empty()).then(|| guid.to_owned()))
}

fn probe_windows(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    match spec {
        MutationSpec::Whpx => match windows_feature_states() {
            Some((hypervisor_platform, _)) => present_owned(hypervisor_platform == Some(1), record),
            None => probe_unavailable("cannot read Windows optional feature state"),
        },
        MutationSpec::HypervHypervisor => match windows_feature_states() {
            Some((hypervisor_platform, hyperv_hypervisor)) => present_owned(
                hypervisor_platform == Some(1) && hyperv_hypervisor == Some(1),
                record,
            ),
            None => probe_unavailable("cannot read Windows optional feature state"),
        },
        MutationSpec::TapWindows { .. } => {
            if let Some(record) = record {
                let guid = match tap_adapter_guid_probe() {
                    Some(guid) => guid,
                    None => {
                        return HostProbe::Stale(String::from(
                            "cannot inspect TAP-Windows adapters",
                        ));
                    }
                };
                let fallback_present = || {
                    exec::run_user_powershell(&tap_windows_probe_script())
                        .map(|output| output.status.success())
                };
                return match guid {
                    Some(guid) => match record.previous.as_deref() {
                        Some(recorded) if recorded.eq_ignore_ascii_case(&guid) => HostProbe::Owned,
                        Some(_) => HostProbe::Stale(String::from(
                            "TAP-Windows adapter differs from the recorded one",
                        )),
                        None => HostProbe::Stale(String::from(
                            "TAP-Windows adapter identity was not recorded",
                        )),
                    },
                    None => match fallback_present() {
                        Some(true) => HostProbe::Stale(String::from(
                            "TAP-Windows device exists without a usable adapter GUID",
                        )),
                        Some(false) => HostProbe::Absent,
                        None => {
                            HostProbe::Stale(String::from("cannot inspect TAP-Windows devices"))
                        }
                    },
                };
            }
            let Some(output) = exec::run_user_powershell(&tap_windows_probe_script()) else {
                return probe_unavailable("cannot inspect TAP-Windows devices");
            };
            present_owned(output.status.success(), record)
        }
        MutationSpec::TapBridge { tap_guid } => {
            let Some(output) = exec::run_user_powershell(&tap_bridge_probe_script(tap_guid)) else {
                return probe_unavailable("cannot inspect TAP bridge membership");
            };
            present_owned(output.status.success(), record)
        }
        _ => HostProbe::Absent,
    }
}

fn probe_udmabuf(record: Option<&HostMutationRecord>) -> HostProbe {
    let device = Path::new(UDMABUF_DEVICE).exists();
    let load_file = std::fs::read(UDMABUF_LOAD_FILE);
    let Some(record) = record else {
        if device {
            return HostProbe::Present;
        }
        return match load_file {
            Ok(bytes) => unowned_exact_file_probe(&bytes, &udmabuf_load_content()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
            Err(_) => HostProbe::Stale(String::from("cannot read the udmabuf persistence file")),
        };
    };
    match load_file {
        Ok(bytes) => {
            let expected = udmabuf_load_content();
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            HostProbe::Owned
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the udmabuf persistence file")),
    }
}

fn probe_udmabuf_list_limit(target: u64, record: Option<&HostMutationRecord>) -> HostProbe {
    let runtime = exec::read_u64(Path::new(UDMABUF_LIST_LIMIT_FILE));
    let expected = udmabuf_list_limit_modprobe_content(target);
    let Some(record) = record else {
        if runtime.is_some_and(|value| value >= target) {
            return HostProbe::Present;
        }
        return match std::fs::read(UDMABUF_LIST_LIMIT_MODPROBE_FILE) {
            Ok(bytes) => unowned_exact_file_probe(&bytes, &expected),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
            Err(_) => HostProbe::Stale(String::from(
                "cannot read the udmabuf modprobe persistence file",
            )),
        };
    };
    match std::fs::read(UDMABUF_LIST_LIMIT_MODPROBE_FILE) {
        Ok(bytes) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            match runtime {
                Some(value) if value >= target => HostProbe::Owned,
                Some(_) => HostProbe::Stale(String::from("runtime value lower than target")),
                None => HostProbe::Owned,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from(
            "cannot read the udmabuf modprobe persistence file",
        )),
    }
}

fn probe_kvm_group(user: &str, record: Option<&HostMutationRecord>) -> HostProbe {
    match system_group_has_member_checked("kvm", user) {
        Some(member) => present_owned(member, record),
        None if record.is_some() => HostProbe::Stale(String::from("cannot read /etc/group")),
        None => HostProbe::Absent,
    }
}

fn probe_raw_disks(user: &str, record: Option<&HostMutationRecord>) -> HostProbe {
    let member = match system_group_has_member_checked("disk", user) {
        Some(member) => member,
        None if record.is_some() => {
            return HostProbe::Stale(String::from("cannot read /etc/group"));
        }
        None => false,
    };
    let bytes = match std::fs::read(DISK_UDEV_FILE) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return HostProbe::Absent;
        }
        Err(_) => {
            return HostProbe::Stale(String::from("cannot read the disk udev rule"));
        }
    };
    let expected = disk_udev_content();
    match record {
        Some(record) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            if record.previous.as_deref() == Some("member") || member {
                HostProbe::Owned
            } else {
                HostProbe::Stale(String::from("group membership missing"))
            }
        }
        None => unowned_rule_file_probe(&bytes, DISK_UDEV_RULE),
    }
}

fn probe_max_map_count(target: u64, record: Option<&HostMutationRecord>) -> HostProbe {
    let runtime = exec::read_u64(Path::new(MAX_MAP_COUNT_FILE));
    let expected = sysctl_content(target);
    let Some(record) = record else {
        if runtime.is_some_and(|value| value >= target) {
            return HostProbe::Present;
        }
        return match std::fs::read(SYSCTL_FILE) {
            Ok(bytes) => unowned_exact_file_probe(&bytes, &expected),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
            Err(_) => HostProbe::Stale(String::from("cannot read the sysctl persistence file")),
        };
    };
    match std::fs::read(SYSCTL_FILE) {
        Ok(bytes) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            match runtime {
                Some(value) if value >= target => HostProbe::Owned,
                Some(_) => HostProbe::Stale(String::from("runtime value lower than target")),
                None => HostProbe::Stale(String::from("runtime value is unreadable")),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the sysctl persistence file")),
    }
}

fn probe_min_ttl(record: Option<&HostMutationRecord>) -> HostProbe {
    let runtime = exec::read_u64(Path::new(MIN_TTL_FILE));
    let expected = min_ttl_tmpfiles_content();
    let Some(record) = record else {
        if runtime == Some(0) {
            return HostProbe::Present;
        }
        return match std::fs::read(MIN_TTL_TMPFILES_FILE) {
            Ok(bytes) => match unowned_exact_file_probe(&bytes, &expected) {
                HostProbe::Present => HostProbe::Stale(String::from(
                    "persistence file exists but runtime value is not 0",
                )),
                other => other,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
            Err(_) => HostProbe::Stale(String::from("cannot read the min_ttl persistence file")),
        };
    };
    match std::fs::read(MIN_TTL_TMPFILES_FILE) {
        Ok(bytes) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            match runtime {
                Some(0) | None => HostProbe::Owned,
                Some(value) => HostProbe::Stale(format!("runtime value is {value}, expected 0")),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the min_ttl persistence file")),
    }
}

fn probe_kvm_ignore_msrs(record: Option<&HostMutationRecord>) -> HostProbe {
    let runtime = exec::read_text(Path::new(KVM_IGNORE_MSRS_FILE))
        .and_then(|text| exec::parse_ignore_msrs(&text));
    let expected = kvm_ignore_msrs_modprobe_content();
    let Some(record) = record else {
        if runtime == Some(true) {
            return HostProbe::Present;
        }
        return match std::fs::read(KVM_IGNORE_MSRS_MODPROBE_FILE) {
            Ok(bytes) => match unowned_exact_file_probe(&bytes, &expected) {
                HostProbe::Present => HostProbe::Stale(String::from(
                    "persistence file exists but kvm.ignore_msrs is not enabled",
                )),
                other => other,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
            Err(_) => HostProbe::Stale(String::from("cannot read the modprobe persistence file")),
        };
    };
    match std::fs::read(KVM_IGNORE_MSRS_MODPROBE_FILE) {
        Ok(bytes) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            match runtime {
                Some(true) | None => HostProbe::Owned,
                Some(false) => HostProbe::Stale(String::from("runtime parameter is not enabled")),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the modprobe persistence file")),
    }
}

fn probe_usb_udev(record: Option<&HostMutationRecord>) -> HostProbe {
    let expected = usb_udev_content();
    match std::fs::read(UDEV_FILE) {
        Ok(bytes) => match record {
            Some(record) => {
                if exec::recorded_bytes_match(record, &bytes, &expected) {
                    HostProbe::Owned
                } else {
                    HostProbe::Stale(String::from("udev rule changed"))
                }
            }
            None => unowned_rule_file_probe(&bytes, UDEV_RULE),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the USB udev rule")),
    }
}

fn probe_bridge_prepare(record: Option<&HostMutationRecord>) -> HostProbe {
    let base = Path::new(SYS_CLASS_NET).join(BRIDGE_NAME);
    if !base.exists() {
        return HostProbe::Absent;
    }
    if !base.join("bridge").exists() {
        return HostProbe::Stale(format!("{BRIDGE_NAME} exists but is not a bridge"));
    }
    if record.is_some() {
        HostProbe::Owned
    } else {
        HostProbe::Present
    }
}

fn probe_linux_tap(tap: &str, record: Option<&HostMutationRecord>) -> HostProbe {
    let exists = Path::new(SYS_CLASS_NET).join(tap).exists();
    present_owned(exists, record)
}

fn probe_linux(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    match spec {
        MutationSpec::Udmabuf => probe_udmabuf(record),
        MutationSpec::UdmabufListLimit { target } => probe_udmabuf_list_limit(*target, record),
        MutationSpec::KvmGroup { user } => probe_kvm_group(user, record),
        MutationSpec::MaxMapCount { target } => probe_max_map_count(*target, record),
        MutationSpec::MinTtl => probe_min_ttl(record),
        MutationSpec::KvmIgnoreMsrs => probe_kvm_ignore_msrs(record),
        MutationSpec::UsbUdev => probe_usb_udev(record),
        MutationSpec::RawDisks { user } => probe_raw_disks(user, record),
        MutationSpec::BridgePrepare => probe_bridge_prepare(record),
        MutationSpec::LinuxTap { tap, .. } => probe_linux_tap(tap, record),
        _ => HostProbe::Absent,
    }
}

/// Dispatches a read-only probe for a supported mutation.
pub(super) fn probe(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    if matches!(spec, MutationSpec::Autostart { .. }) {
        return autostart::probe(spec, record);
    }
    if matches!(spec, MutationSpec::AppShortcut { .. }) {
        return super::app_shortcut::probe(spec, record);
    }
    if matches!(spec, MutationSpec::AppFileAssociations { .. }) {
        return super::app_associations::probe(spec, record);
    }
    if cfg!(windows) {
        probe_windows(spec, record)
    } else if cfg!(target_os = "linux") {
        probe_linux(spec, record)
    } else {
        HostProbe::Absent
    }
}
