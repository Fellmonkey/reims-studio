//! Read-only live probes for the local runner.

use std::path::Path;

use super::super::constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, DISK_UDEV_RULE, GROUPS_FILE, KVM_IGNORE_MSRS_FILE,
    KVM_IGNORE_MSRS_MODPROBE_FILE, MAX_MAP_COUNT_FILE, MIN_TTL_FILE, MIN_TTL_TMPFILES_FILE,
    SYS_CLASS_NET, SYSCTL_FILE, UDEV_FILE, UDEV_RULE, UDMABUF_DEVICE, UDMABUF_LOAD_FILE,
    disk_udev_content, kvm_ignore_msrs_modprobe_content, min_ttl_tmpfiles_content, sysctl_content,
    udmabuf_load_content, usb_udev_content,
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
    let text = exec::read_text(Path::new(GROUPS_FILE)).unwrap_or_default();
    group_has_member(&text, group, user)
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

fn windows_feature_probe() -> Option<(Option<u32>, Option<u32>)> {
    let output = exec::run_user_powershell(&windows_feature_probe_command())?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(parse_feature_states(&text))
}

/// Reads the interface GUID of the first present TAP-Windows adapter.
pub(super) fn tap_adapter_guid() -> Option<String> {
    let output = exec::run_user_powershell(&tap_windows_adapter_guid_script())?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let guid = text.trim();
    (!guid.is_empty()).then(|| guid.to_owned())
}

fn probe_windows(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    match spec {
        MutationSpec::Whpx => match windows_feature_probe() {
            Some((hypervisor_platform, _)) => present_owned(hypervisor_platform == Some(1), record),
            None => HostProbe::Absent,
        },
        MutationSpec::HypervHypervisor => match windows_feature_probe() {
            Some((hypervisor_platform, hyperv_hypervisor)) => present_owned(
                hypervisor_platform == Some(1) && hyperv_hypervisor == Some(1),
                record,
            ),
            None => HostProbe::Absent,
        },
        MutationSpec::TapWindows { .. } => {
            if let Some(record) = record {
                let guid = tap_adapter_guid();
                let fallback_present = || {
                    exec::run_user_powershell(&tap_windows_probe_script())
                        .is_some_and(|output| output.status.success())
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
                    None if fallback_present() => HostProbe::Stale(String::from(
                        "TAP-Windows device exists without a usable adapter GUID",
                    )),
                    None => HostProbe::Absent,
                };
            }
            let Some(output) = exec::run_user_powershell(&tap_windows_probe_script()) else {
                return HostProbe::Absent;
            };
            present_owned(output.status.success(), record)
        }
        MutationSpec::TapBridge { tap_guid } => {
            let Some(output) = exec::run_user_powershell(&tap_bridge_probe_script(tap_guid)) else {
                return HostProbe::Absent;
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
        return if device || load_file.is_ok() {
            HostProbe::Present
        } else {
            HostProbe::Absent
        };
    };
    match load_file {
        Ok(bytes) => {
            let expected = udmabuf_load_content();
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            if device {
                HostProbe::Owned
            } else {
                HostProbe::Absent
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the udmabuf persistence file")),
    }
}

fn probe_kvm_group(user: &str, record: Option<&HostMutationRecord>) -> HostProbe {
    present_owned(system_group_has_member("kvm", user), record)
}

fn probe_raw_disks(user: &str, record: Option<&HostMutationRecord>) -> HostProbe {
    let member = system_group_has_member("disk", user);
    let bytes = match std::fs::read(DISK_UDEV_FILE) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(_) = record else {
                return if member {
                    HostProbe::Present
                } else {
                    HostProbe::Absent
                };
            };
            return HostProbe::Absent;
        }
        Err(_) => {
            return if record.is_some() {
                HostProbe::Stale(String::from("cannot read the disk udev rule"))
            } else if member {
                HostProbe::Present
            } else {
                HostProbe::Absent
            };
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
        None => {
            let text = String::from_utf8_lossy(&bytes);
            let rule_present = text.lines().any(|line| line.trim() == DISK_UDEV_RULE);
            if rule_present || member {
                HostProbe::Present
            } else {
                HostProbe::Absent
            }
        }
    }
}

fn probe_max_map_count(target: u64, record: Option<&HostMutationRecord>) -> HostProbe {
    let runtime = exec::read_u64(Path::new(MAX_MAP_COUNT_FILE));
    let Some(record) = record else {
        return if runtime.is_some_and(|value| value >= target) {
            HostProbe::Present
        } else {
            HostProbe::Absent
        };
    };
    let expected = sysctl_content(target);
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
    let Some(record) = record else {
        return if runtime == Some(0) {
            HostProbe::Present
        } else {
            HostProbe::Absent
        };
    };
    let expected = min_ttl_tmpfiles_content();
    match std::fs::read(MIN_TTL_TMPFILES_FILE) {
        Ok(bytes) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            match runtime {
                Some(0) => HostProbe::Owned,
                Some(value) => HostProbe::Stale(format!("runtime value is {value}, expected 0")),
                None => HostProbe::Absent,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => HostProbe::Stale(String::from("cannot read the min_ttl persistence file")),
    }
}

fn probe_kvm_ignore_msrs(record: Option<&HostMutationRecord>) -> HostProbe {
    let runtime = exec::read_text(Path::new(KVM_IGNORE_MSRS_FILE))
        .and_then(|text| exec::parse_ignore_msrs(&text));
    let Some(record) = record else {
        return if runtime == Some(true) {
            HostProbe::Present
        } else {
            HostProbe::Absent
        };
    };
    let expected = kvm_ignore_msrs_modprobe_content();
    match std::fs::read(KVM_IGNORE_MSRS_MODPROBE_FILE) {
        Ok(bytes) => {
            if !exec::recorded_bytes_match(record, &bytes, &expected) {
                return HostProbe::Stale(String::from("persistence file changed"));
            }
            match runtime {
                Some(true) => HostProbe::Owned,
                Some(false) => HostProbe::Stale(String::from("runtime parameter is not enabled")),
                None => HostProbe::Absent,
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
            None => {
                let text = String::from_utf8_lossy(&bytes);
                if text.lines().any(|line| line.trim() == UDEV_RULE) {
                    HostProbe::Present
                } else {
                    HostProbe::Absent
                }
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
        Err(_) => {
            if record.is_some() {
                HostProbe::Stale(String::from("cannot read the USB udev rule"))
            } else {
                HostProbe::Absent
            }
        }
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
    if cfg!(windows) {
        probe_windows(spec, record)
    } else if cfg!(target_os = "linux") {
        probe_linux(spec, record)
    } else {
        HostProbe::Absent
    }
}
