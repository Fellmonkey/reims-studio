//! Pure Doctor finding builders over probed facts and stored configs.

use reims_core::prelude::HostOs;
use reims_platform::Finding;
use reims_platform::Level;
use std::path::Path;

/// The Doctor's guest-agent finding, from the agent state derived at run
/// time (see `run_doctor`).
///
/// `Unknown` yields no finding at all, on purpose: the guest-agent state
/// is not a host fact this probe can collect — it exists only while a VM
/// runs and its bridge holds a report (the boot-time Doctor run, the
/// common case, always sees `Unknown`, as does every stopped VM, whose
/// report is cleared with the bridge). Warning there would fire on every
/// healthy install and train users to ignore Doctor. The dashboard badge
/// covers the live case; a Doctor rerun while the VM runs surfaces the
/// warning here. `Current` follows the existing pattern of the
/// bundle checks (`engine`, `qemu`, `reims-util`): an `Ok` row.
pub(crate) fn guest_agent_finding(state: crate::GuestAgentState) -> Option<Finding> {
    let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
    match state {
        crate::GuestAgentState::Unknown => None,
        crate::GuestAgentState::Current => Some(Finding {
            code: "guest-agent",
            level: Level::Ok,
            variant: "",
            params: vec![(String::from("version"), expected.to_owned())],
            message: format!("Guest agent reports the current version ({expected})."),
        }),
        crate::GuestAgentState::Outdated { reported } => Some(Finding {
            code: "guest-agent",
            level: Level::Warning,
            variant: "outdated",
            params: vec![
                (String::from("reported"), reported.clone()),
                (String::from("expected"), expected.to_owned()),
            ],
            message: format!(
                "Guest agent is outdated: guest reports {reported}, launcher has \
                 {expected}. Reinstall it from Guest tools on the dashboard."
            ),
        }),
        crate::GuestAgentState::Legacy => Some(Finding {
            code: "guest-agent",
            level: Level::Warning,
            variant: "legacy",
            params: vec![(String::from("expected"), expected.to_owned())],
            message: format!(
                "Guest agent is the legacy shell build, not this launcher's Rust \
                 agent ({expected}). Reinstall it from Guest tools on the dashboard."
            ),
        }),
    }
}

/// The Doctor's host-DNS finding, from the run's DNS context and the
/// probed host servers.
///
/// Silence is the `Unknown` case, mirroring [`guest_agent_finding`]:
/// no guest report (`guest_active: None`, a stopped VM) never warns
/// about the guest half, and an unprobed host (`dns_probed: false`)
/// never warns about having no servers. What does warn: `system`
/// mode with a probed-but-empty server list (the host resolver has
/// nowhere to ask), and any non-off mode where a running guest
/// reports its proxy inactive — the remedy is running `apply-dns.sh`
/// in the guest (the scripts ride the share from
/// `prepare_guest_agent`). A running guest reporting active is an
/// `Ok` row, like the current guest agent.
pub(crate) fn dns_finding(
    mode: reims_core::contracts::DnsMode,
    dns_probed: bool,
    dns_servers_empty: bool,
    guest_active: Option<bool>,
) -> Option<Finding> {
    use reims_core::contracts::DnsMode;

    if matches!(mode, DnsMode::System) && dns_probed && dns_servers_empty {
        return Some(Finding {
            code: "host-dns",
            level: Level::Warning,
            variant: "no-servers",
            params: Vec::new(),
            message: String::from(
                "Host DNS mode is 'system' but no host DNS servers were detected. \
                 The guest proxy will have nowhere to resolve: set a DNS server on \
                 the host network, or switch the VM's DNS mode to DoH.",
            ),
        });
    }
    match (mode, guest_active) {
        (DnsMode::Off, _) | (_, None) => None,
        (_, Some(false)) => Some(Finding {
            code: "host-dns",
            level: Level::Warning,
            variant: "guest-inactive",
            params: Vec::new(),
            message: String::from(
                "Guest DNS is configured but the guest does not report the host-DNS \
                 proxy active. Run apply-dns.sh in the guest (from the Reims share) \
                 to install and start it.",
            ),
        }),
        (_, Some(true)) => Some(Finding {
            code: "host-dns",
            level: Level::Ok,
            variant: "",
            params: Vec::new(),
            message: String::from("The guest reports the host-DNS proxy active."),
        }),
    }
}

/// The Doctor's bundled-clip-tool finding (Linux only): without
/// the `reims-clip-tool` helper next to the launcher (or a usable
/// `REIMS_CLIP_TOOL` override), clipboard sync degrades to the
/// staged-folder delivery and may not reach the guest desktop —
/// the platform no longer falls back to system `wl-*`/`xclip`
/// tools. A resolved helper is silent, like
/// [`guest_agent_finding`]'s unknown case; non-Linux hosts never warn.
pub(crate) fn clip_tool_finding(os: HostOs, resolved: bool) -> Option<Finding> {
    if os != HostOs::Linux || resolved {
        return None;
    }
    Some(Finding {
        code: "clip-tool-missing",
        level: Level::Warning,
        variant: "",
        params: Vec::new(),
        message: String::from(
            "The bundled reims-clip-tool clipboard helper was not found next to \
             the launcher (and no usable REIMS_CLIP_TOOL override is set): \
             clipboard sync then degrades to the staged folder and may not \
             reach the guest desktop until the helper is present. \
             Reinstall the bundle to restore the helper.",
        ),
    })
}

/// The Doctor's UsbDk finding (Windows only, emitted only when a
/// stored VM configures USB passthrough): whether WinUSB/UsbDk is
/// actually installed cannot be probed honestly from here, so the
/// finding says exactly that instead of guessing — a Warning with
/// no autofix, never a blocker (NAT/USB-keyboard paths keep
/// working regardless).
pub(crate) fn usbdk_finding(has_usb_vm: bool) -> Option<Finding> {
    if !has_usb_vm {
        return None;
    }
    Some(Finding {
        code: "usbdk-unverified",
        level: Level::Warning,
        variant: "",
        params: Vec::new(),
        message: String::from(
            "A VM configures USB passthrough, but whether WinUSB/UsbDk is \
             installed could not be verified. If a device does not attach, \
             install or update UsbDk (or the WinUSB driver) and retry.",
        ),
    })
}

/// How many stored VMs under `root/vms/*` configure at least one
/// USB passthrough device. Unreadable or unparsable registrations
/// count as none — the finding must never invent a USB VM.
pub(crate) fn usb_vm_count(root: &Path) -> usize {
    let mut count = 0;
    if let Ok(entries) = std::fs::read_dir(root.join("vms")) {
        for entry in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path().join("vm.toml")) else {
                continue;
            };
            let Ok(config) = reims_core::contracts::parse_toml::<reims_core::contracts::VmConfig>(
                &text,
                &entry.path().join("vm.toml"),
            ) else {
                continue;
            };
            if !config.usb_devices.is_empty() {
                count += 1;
            }
        }
    }
    count
}

/// The Doctor's monitors finding: a native Wayland session exposes no
/// X11 monitors, so enumeration there is a sysfs approximation —
/// window placement and target-display picks may be inexact.
/// XWayland (`DISPLAY` set) enumerates through X11 and stays
/// silent. Delegates to the one platform spelling of the predicate.
pub(crate) fn monitors_finding(wayland_display: bool, x11_display: bool) -> Option<Finding> {
    if !reims_platform::guest_window_session_is_wayland(wayland_display, x11_display) {
        return None;
    }
    Some(Finding {
        code: "monitors-unknown",
        level: Level::Warning,
        variant: "",
        params: Vec::new(),
        message: String::from(
            "Native Wayland session detected (WAYLAND_DISPLAY is set and \
             DISPLAY is not): monitor enumeration is a sysfs approximation, \
             so window placement and target-display choices may be inexact.",
        ),
    })
}

/// The Doctor's stale-data-paths finding: generated registrations
/// (`reims-ctl/vms/*/vm.toml`, suspend metadata) still naming files
/// under a previous data-folder location, while the files exist
/// under the current root. The boot auto-repair rewrites exactly
/// these on the next launch, so a finding here means the folder was
/// moved without a repair pass since — the dry probe
/// ([`crate::datamigrate::stale_paths_at`]) writes nothing.
pub(crate) fn data_paths_finding(root: &Path) -> Option<Finding> {
    let stale = crate::datamigrate::stale_paths_at(root);
    if stale.is_empty() {
        return None;
    }
    let count = stale.len().to_string();
    Some(Finding {
        code: "data-paths-stale",
        level: Level::Warning,
        variant: "",
        params: vec![(String::from("count"), count.clone())],
        message: format!(
            "{count} registration file(s) still point at the previous data folder \
             while the files exist here. Restarting the app repairs them, or run \
             `reims-studio --cli data migrate --repair-only`."
        ),
    })
}

/// The Doctor's incomplete-migration finding: the folder itself
/// carries the marker a migration removes only at its commit point,
/// so a copy into this folder never finished (cancelled, killed, or
/// failed) — or this is a half-moved folder being inspected.
pub(crate) fn data_migrate_incomplete_finding(root: &Path) -> Option<Finding> {
    if !root.join(crate::datamigrate::MARKER_FILE).is_file() {
        return None;
    }
    Some(Finding {
        code: "data-migrate-incomplete",
        level: Level::Warning,
        variant: "",
        params: Vec::new(),
        message: String::from(
            "This data folder carries an incomplete-migration marker: a migration \
             into it did not finish. Resume the migration into this folder or \
             remove it if it is not your live data folder.",
        ),
    })
}

/// The Doctor's suspend finding, from the same facts the suspend path gates on.
///
/// Exactness is never table-driven: where capture-replay is safe is measured by the
/// engine's own empirical probe (five guarded copies through a capture-replay
/// allocation) when a VM starts, and this finding only reports the preconditions
/// that probe needs — an engine advertising `vm-suspend`, a probed GPU, and no
/// environment override short-circuiting the probe either way.
pub(crate) fn suspend_finding(
    supports: bool,
    capture_override: Option<&str>,
    gpu_probed: bool,
) -> Finding {
    let (level, variant, message): (Level, &'static str, &'static str) = if !supports {
        (
            Level::Warning,
            "engine",
            "This engine does not advertise vm-suspend; suspend to disk is unavailable.",
        )
    } else {
        match capture_override {
            Some("0") => (
                Level::Warning,
                "opted-out",
                "Suspend is disabled by METAL2VULKAN_CAPTURE_REPLAY=0 in the environment.",
            ),
            Some("1") => (
                Level::Warning,
                "forced",
                "METAL2VULKAN_CAPTURE_REPLAY=1 forces capture-replay without the probe; a divergent driver can corrupt textures.",
            ),
            _ if gpu_probed => (
                Level::Ok,
                "",
                "Suspend is ready: capture-replay is probed empirically at VM start and kept only where it copies exactly.",
            ),
            _ => (
                Level::Warning,
                "gpu-unknown",
                "No probed GPU yet: suspend exactness is decided by the engine's empirical probe at VM start.",
            ),
        }
    };
    Finding {
        code: "vm-suspend",
        level,
        variant,
        params: Vec::new(),
        message: String::from(message),
    }
}

/// The Doctor's stream-netdev finding, from the installed QEMU's
/// `-netdev help` probe ([`CtlClient::stream_supported`]).
///
/// Bridge/off network modes attach the guest NIC through a QEMU `stream`
/// netdev chardev, so an engine whose QEMU lacks it cannot run them at
/// all (registration refuses before any mutation). NAT never needs it,
/// hence a Warning, never a Blocker — and the finding is emitted only
/// when an engine bundle is present to probe, like [`suspend_finding`].
pub(crate) fn stream_finding(stream_supported: bool) -> Finding {
    if stream_supported {
        Finding {
            code: "qemu-stream",
            level: Level::Ok,
            variant: "",
            params: Vec::new(),
            message: String::from(
                "The engine's QEMU advertises the stream netdev: bridge/off \
                 network modes can attach.",
            ),
        }
    } else {
        Finding {
            code: "qemu-stream",
            level: Level::Warning,
            variant: "missing",
            params: Vec::new(),
            message: String::from(
                "The engine's QEMU lacks the stream netdev: bridge/off network \
                 modes are unavailable (NAT is unaffected). Update the engine \
                 to use them.",
            ),
        }
    }
}

/// The Doctor's raw-passthrough finding, from the fail-closed listing.
///
/// Never a blocker: raw disk is an optional boot path, and the listing's
/// exclusions (system/portable disks, mounted volumes, EFI/MSR/WinRE)
/// mean an empty result usually just describes a host with no spare
/// disk to give away. Ready reports the candidate count; an empty
/// listing reads as no-access; a probe that could not run at all reads
/// as unsupported.
pub(crate) fn raw_disks_finding(
    listing: &Result<Vec<reims_platform::RawDiskCandidate>, reims_platform::RawDisksError>,
) -> Finding {
    match listing {
        Ok(candidates) if !candidates.is_empty() => Finding {
            code: "raw-disks",
            level: Level::Ok,
            variant: "",
            params: vec![(String::from("count"), candidates.len().to_string())],
            message: format!(
                "{} raw disk candidate(s) available for passthrough.",
                candidates.len()
            ),
        },
        Ok(_) => Finding {
            code: "raw-disks",
            level: Level::Warning,
            variant: "no-access",
            params: Vec::new(),
            message: String::from(
                "No raw disk is available for passthrough: system and portable \
                 disks, mounted volumes and EFI/MSR/WinRE partitions are excluded.",
            ),
        },
        Err(reims_platform::RawDisksError::Unsupported) => Finding {
            code: "raw-disks",
            level: Level::Warning,
            variant: "unsupported",
            params: Vec::new(),
            message: String::from("Raw disk passthrough is not supported on this host OS."),
        },
        Err(error) => Finding {
            code: "raw-disks",
            level: Level::Warning,
            variant: "unsupported",
            params: vec![(String::from("error"), error.to_string())],
            message: format!("Raw disk passthrough could not be probed: {error}"),
        },
    }
}

/// How many stored VMs under `root/vms/*` run in bridge network mode
/// (the effective config: an absent `[network]` table reads as NAT,
/// like everywhere else). Unreadable or unparsable registrations
/// count as not-bridge — the finding must never invent a bridge VM.
pub(crate) fn bridge_vm_count(root: &Path) -> usize {
    use reims_core::contracts::NetworkMode;

    let mut count = 0;
    if let Ok(entries) = std::fs::read_dir(root.join("vms")) {
        for entry in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path().join("vm.toml")) else {
                continue;
            };
            let Ok(config) = reims_core::contracts::parse_toml::<reims_core::contracts::VmConfig>(
                &text,
                &entry.path().join("vm.toml"),
            ) else {
                continue;
            };
            if reims_core::contracts::effective_network_config(&config).mode == NetworkMode::Bridge
            {
                count += 1;
            }
        }
    }
    count
}
