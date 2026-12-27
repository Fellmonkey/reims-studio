use super::guest_agent_finding;
use super::raw_disks_finding;
use super::stream_finding;
use super::suspend_finding;
use crate::GuestAgentState;
use reims_platform::Level;

#[test]
fn guest_agent_unknown_yields_no_doctor_finding() {
    // A stopped VM (or a boot-time Doctor run before any report) is
    // the normal state, not a problem: no row, no warning spam.
    assert_eq!(guest_agent_finding(GuestAgentState::Unknown), None);
}

#[test]
fn guest_agent_outdated_and_legacy_warn_with_the_reinstall_action() {
    let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
    let outdated = guest_agent_finding(GuestAgentState::Outdated {
        reported: String::from("0.5.1"),
    })
    .expect("outdated warns");
    assert_eq!(outdated.code, "guest-agent");
    assert_eq!(outdated.level, Level::Warning);
    assert_eq!(outdated.variant, "outdated");
    assert!(
        outdated.message.contains("0.5.1") && outdated.message.contains(expected),
        "{}",
        outdated.message
    );
    assert!(
        outdated.message.contains("Reinstall"),
        "the finding names the remedy: {}",
        outdated.message
    );
    assert_eq!(
        outdated.params,
        vec![
            (String::from("reported"), String::from("0.5.1")),
            (String::from("expected"), expected.to_owned()),
        ]
    );

    let legacy = guest_agent_finding(GuestAgentState::Legacy).expect("legacy warns");
    assert_eq!(legacy.code, "guest-agent");
    assert_eq!(legacy.level, Level::Warning);
    assert_eq!(legacy.variant, "legacy");
    assert!(
        legacy.message.contains("legacy") && legacy.message.contains("Reinstall"),
        "{}",
        legacy.message
    );
}

#[test]
fn guest_agent_current_is_an_ok_row() {
    let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
    let current = guest_agent_finding(GuestAgentState::Current).expect("current reports ok");
    assert_eq!(current.code, "guest-agent");
    assert_eq!(current.level, Level::Ok);
    assert_eq!(current.variant, "");
    assert!(current.message.contains(expected), "{}", current.message);
    assert_eq!(
        current.params,
        vec![(String::from("version"), expected.to_owned())]
    );
}

#[test]
fn dns_finding_warns_only_on_proven_problems() {
    use super::{dns_finding, guest_dns_active};
    use reims_core::contracts::DnsMode;

    // Unknown guest (stopped VM / no report): never a finding,
    // whatever the mode.
    for mode in [DnsMode::Off, DnsMode::System, DnsMode::Doh] {
        assert_eq!(dns_finding(mode, true, false, None), None, "{mode:?}");
    }
    // Off mode: a guest reporting inactive is expected, not a problem.
    assert_eq!(dns_finding(DnsMode::Off, true, true, Some(false)), None);
    // System mode, probed-empty host servers: the no-servers warning.
    let finding = dns_finding(DnsMode::System, true, true, None).expect("no-servers warns");
    assert_eq!(finding.code, "host-dns");
    assert_eq!(finding.variant, "no-servers");
    assert_eq!(finding.level, Level::Warning);
    // Unprobed host: empty says nothing, so no warning.
    assert_eq!(dns_finding(DnsMode::System, false, true, None), None);
    // Non-off mode with a running guest reporting inactive: the
    // apply-dns.sh remedy.
    let finding =
        dns_finding(DnsMode::Doh, true, false, Some(false)).expect("guest-inactive warns");
    assert_eq!(finding.variant, "guest-inactive");
    assert_eq!(finding.level, Level::Warning);
    assert!(
        finding.message.contains("apply-dns.sh"),
        "{}",
        finding.message
    );
    // Active proxy: an Ok row.
    let finding = dns_finding(DnsMode::System, true, false, Some(true)).expect("ok row");
    assert_eq!(finding.level, Level::Ok);
    assert_eq!(finding.variant, "");

    // The report-line reader: `1` active, anything else (or a
    // pre-DNS agent report without the line) inactive.
    assert!(guest_dns_active(Some("agent_impl=rust\ndns_active=1\n")));
    assert!(!guest_dns_active(Some("agent_impl=rust\ndns_active=0\n")));
    assert!(!guest_dns_active(Some(
        "agent_impl=rust\nagent_version=0.5.3\n"
    )));
    assert!(!guest_dns_active(None));
}

#[test]
fn clip_tool_finding_warns_only_on_linux_when_unresolved() {
    use super::clip_tool_finding;
    use reims_core::prelude::HostOs;

    let finding = clip_tool_finding(HostOs::Linux, false).expect("linux missing warns");
    assert_eq!(finding.code, "clip-tool-missing");
    assert_eq!(finding.level, Level::Warning);
    assert_eq!(finding.variant, "");
    assert!(
        finding.message.contains("reims-clip-tool"),
        "{}",
        finding.message
    );
    // The platform is helper-only: no system-tool fallback exists
    // to promise; delivery degrades to the staged folder.
    assert!(
        finding.message.contains("staged folder") && !finding.message.contains("system tools"),
        "{}",
        finding.message
    );
    assert_eq!(clip_tool_finding(HostOs::Linux, true), None);
    assert_eq!(clip_tool_finding(HostOs::Windows, false), None);
    assert_eq!(clip_tool_finding(HostOs::Windows, true), None);
}

#[test]
fn usbdk_finding_warns_only_with_a_usb_vm() {
    use super::usbdk_finding;

    let finding = usbdk_finding(true).expect("usb vm warns");
    assert_eq!(finding.code, "usbdk-unverified");
    assert_eq!(finding.level, Level::Warning);
    assert_eq!(finding.variant, "");
    assert!(
        finding.message.contains("WinUSB/UsbDk")
            && finding.message.contains("could not be verified"),
        "{}",
        finding.message
    );
    assert_eq!(usbdk_finding(false), None);
}

#[test]
fn monitors_finding_warns_only_on_native_wayland() {
    use super::monitors_finding;

    let finding = monitors_finding(true, false).expect("native wayland warns");
    assert_eq!(finding.code, "monitors-unknown");
    assert_eq!(finding.level, Level::Warning);
    assert_eq!(finding.variant, "");
    assert!(finding.message.contains("sysfs"), "{}", finding.message);
    assert_eq!(
        monitors_finding(true, true),
        None,
        "XWayland enumerates via X11"
    );
    assert_eq!(monitors_finding(false, false), None);
    assert_eq!(monitors_finding(false, true), None);
}

#[test]
fn data_paths_finding_detects_stale_prefixes_without_writing() {
    use super::{data_migrate_incomplete_finding, data_paths_finding};

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("newdata");
    let old_root = directory.path().join("olddata");
    // The disk exists under the new root; the registration still
    // names the old one.
    let disk = root.join("vms/vm1/disk.qcow2");
    std::fs::create_dir_all(disk.parent().expect("parent")).expect("vm dir");
    std::fs::write(&disk, b"disk").expect("disk");
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&root, "vm1");
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    let old = old_root.display().to_string().replace('\\', "/");
    let registration = ctl_dir.join("vm.toml");
    std::fs::write(
        &registration,
        format!("disk = '{old}/vms/vm1/disk.qcow2'\n"),
    )
    .expect("ctl vm.toml");

    let finding = data_paths_finding(&root).expect("stale prefix warns");
    assert_eq!(finding.code, "data-paths-stale");
    assert_eq!(finding.level, Level::Warning);
    assert_eq!(finding.variant, "");
    assert_eq!(
        finding.params,
        vec![(String::from("count"), String::from("1"))]
    );
    // The dry probe wrote nothing.
    let text = std::fs::read_to_string(&registration).expect("ctl vm.toml");
    assert!(text.contains(&old), "probe is read-only: {text}");

    // After the real repair the finding is gone.
    crate::datamigrate::repair_paths_at(&root).expect("repair");
    assert_eq!(data_paths_finding(&root), None);

    // No registration at all: silent, like the guest-agent unknown.
    assert_eq!(data_paths_finding(directory.path()), None);
    assert_eq!(data_migrate_incomplete_finding(&root), None);
}

#[test]
fn data_migrate_incomplete_finding_keys_on_the_marker() {
    use super::data_migrate_incomplete_finding;

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    assert_eq!(data_migrate_incomplete_finding(root), None);
    std::fs::write(
        root.join(crate::datamigrate::MARKER_FILE),
        b"migration in progress\n",
    )
    .expect("marker");
    let finding = data_migrate_incomplete_finding(root).expect("marker warns");
    assert_eq!(finding.code, "data-migrate-incomplete");
    assert_eq!(finding.level, Level::Warning);
    assert_eq!(finding.variant, "");
}

#[test]
fn suspend_needs_an_engine_that_advertises_it() {
    let finding = suspend_finding(false, None, true);
    assert_eq!(finding.code, "vm-suspend");
    assert_eq!(finding.level, Level::Warning);
    assert_eq!(finding.variant, "engine");
}

#[test]
fn suspend_reports_both_environment_overrides() {
    assert_eq!(suspend_finding(true, Some("0"), true).variant, "opted-out");
    assert_eq!(suspend_finding(true, Some("1"), true).variant, "forced");
    assert_eq!(suspend_finding(true, Some("0"), true).level, Level::Warning);
}

#[test]
fn raw_disks_finding_reports_ready_no_access_and_unsupported() {
    let candidate = reims_platform::RawDiskCandidate {
        device_path: String::from(r"\\.\PhysicalDrive2"),
        disk_number: Some(2),
        partition_number: None,
        size_bytes: 1 << 40,
        label: String::from("Spare SSD"),
        is_apfs: false,
        offline: true,
        read_only: false,
    };
    let ready = raw_disks_finding(&Ok(vec![candidate]));
    assert_eq!(ready.code, "raw-disks");
    assert_eq!(ready.level, Level::Ok);
    assert_eq!(ready.variant, "");
    assert!(ready.message.contains("1 raw disk"), "{}", ready.message);

    let none = raw_disks_finding(&Ok(Vec::new()));
    assert_eq!(none.level, Level::Warning);
    assert_eq!(none.variant, "no-access");

    let unsupported = raw_disks_finding(&Err(reims_platform::RawDisksError::Unsupported));
    assert_eq!(unsupported.level, Level::Warning);
    assert_eq!(unsupported.variant, "unsupported");
    // Never a blocker, whatever the host answered.
    assert_ne!(unsupported.level, Level::Blocker);
    assert_ne!(none.level, Level::Blocker);

    let failed = raw_disks_finding(&Err(reims_platform::RawDisksError::Probe(String::from(
        "boom",
    ))));
    assert_eq!(failed.variant, "unsupported");
    assert!(failed.message.contains("boom"), "{}", failed.message);
}

#[test]
fn bridge_linux_finding_resolves_to_the_bridge_prepare_fix() {
    // The preflight `bridge-linux` finding (Linux TAP prerequisites
    // missing) is answered by the `bridge-prepare` host fix: the
    // finding's Apply button must find it through the alias.
    let fixes = vec![crate::host_setup::HostFix {
        code: "bridge-prepare",
        title: String::from("Create bridge reimsbr0"),
        detail: String::from("pending"),
        variant: "",
        params: Vec::new(),
        command: String::from("ip link add name reimsbr0 type bridge"),
        mutation: None,
        done: false,
        restart: false,
    }];
    let fix = super::doctor_fix(&fixes, "bridge-linux").expect("autofix resolves");
    assert_eq!(fix.code, "bridge-prepare");
    assert!(!fix.restart, "creating a bridge needs no reboot");
    // Direct codes still resolve as themselves, unknown codes not at all.
    assert_eq!(super::doctor_fix(&fixes, "bridge-prepare"), Some(fix));
    assert!(super::doctor_fix(&fixes, "capture-driver").is_none());
}

#[test]
fn bridge_vm_count_reads_stored_network_modes() {
    use super::bridge_vm_count;

    // Minimal parseable registrations (the core contracts' shape):
    // one NAT VM (no [network] table at all), one bridge VM, and
    // one broken folder that must count as not-bridge.
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let nat = "schema_version = 1\nname = \"nat-vm\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let bridge = format!(
        "{nat}[network]\nmode = \"bridge\"\n\
         uplink_guid = \"{{12345678-9abc-def0-1122-334455667788}}\"\n"
    )
    .replace("nat-vm", "bridge-vm");
    for (vm, text) in [("nat-vm", nat), ("bridge-vm", bridge.as_str())] {
        let dir = root.join("vms").join(vm);
        std::fs::create_dir_all(&dir).expect("vm dir");
        std::fs::write(dir.join("vm.toml"), text).expect("vm.toml");
    }
    let broken = root.join("vms/broken");
    std::fs::create_dir_all(&broken).expect("broken dir");
    std::fs::write(broken.join("vm.toml"), "not a vm config").expect("broken vm.toml");

    assert_eq!(bridge_vm_count(root), 1, "only the bridge VM counts");
    assert_eq!(bridge_vm_count(&root.join("no-such-root")), 0);
}

#[test]
fn hyperv_hypervisor_finding_resolves_to_its_autofix() {
    // The preflight blocker's code is the host fix's code: clicking the
    // finding must find the elevated DISM fix, not the generic notice.
    let fixes = vec![crate::host_setup::HostFix {
        code: "hyperv_hypervisor",
        title: String::from("Microsoft Hyper-V Hypervisor"),
        detail: String::from("pending"),
        variant: "pending",
        params: Vec::new(),
        command: String::from(
            "dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart",
        ),
        mutation: None,
        done: false,
        restart: true,
    }];
    let fix = super::doctor_fix(&fixes, "hyperv_hypervisor").expect("autofix resolves");
    assert!(fix.restart, "enabling the feature needs a restart");
    assert!(super::doctor_fix(&fixes, "virtualization").is_none());
}

#[test]
fn stream_finding_reports_support_and_absence_without_blocking() {
    let ready = stream_finding(true);
    assert_eq!(ready.code, "qemu-stream");
    assert_eq!(ready.level, Level::Ok);
    assert_eq!(ready.variant, "");

    let missing = stream_finding(false);
    assert_eq!(missing.code, "qemu-stream");
    assert_eq!(missing.level, Level::Warning);
    assert_eq!(missing.variant, "missing");
    assert_ne!(missing.level, Level::Blocker, "NAT must keep starting");
    assert!(
        missing.message.contains("stream netdev"),
        "{}",
        missing.message
    );
}

#[test]
fn suspend_passes_only_with_a_probed_gpu_and_no_override() {
    let ready = suspend_finding(true, None, true);
    assert_eq!(ready.level, Level::Ok);
    assert_eq!(ready.variant, "");
    assert_eq!(suspend_finding(true, None, false).variant, "gpu-unknown");
    assert_eq!(
        suspend_finding(true, Some("anything-else"), true).level,
        Level::Ok
    );
}

fn report_with(findings: Vec<reims_platform::Finding>) -> reims_platform::PreflightReport {
    reims_platform::PreflightReport {
        findings,
        disable_video_decode: false,
        allow_wgpu: true,
        gpu_selection: reims_platform::GpuSelection::Default,
    }
}

fn finding(code: &'static str, variant: &'static str, level: Level) -> reims_platform::Finding {
    reims_platform::Finding {
        code,
        level,
        variant,
        params: Vec::new(),
        message: format!("{code} message"),
    }
}

#[test]
fn finding_id_qualifies_the_variant_and_ids_skip_ok_rows() {
    assert_eq!(
        super::finding_id(&finding("gpu", "", Level::Warning)),
        "gpu"
    );
    assert_eq!(
        super::finding_id(&finding("gpu", "icd-none", Level::Warning)),
        "gpu:icd-none"
    );
    let report = report_with(vec![
        finding("engine", "", Level::Ok),
        finding("gpu", "icd-none", Level::Warning),
        finding("gpu", "icd-none", Level::Warning),
        finding("vm-memory", "", Level::Warning),
    ]);
    assert_eq!(
        super::non_ok_finding_ids(&report),
        vec![String::from("gpu:icd-none"), String::from("vm-memory")]
    );
}

#[test]
fn doctor_summary_first_run_reports_counts_without_new() {
    // No baseline (first run after the update that learned the
    // persisted ids): counts only, never a "new" claim.
    let report = report_with(vec![
        finding("virtualization", "", Level::Blocker),
        finding("gpu", "", Level::Warning),
        finding("engine", "", Level::Ok),
    ]);
    let summary = super::doctor_summary(None, &report).expect("issues summarize");
    assert_eq!(summary.blockers, 1);
    assert_eq!(summary.warnings, 1);
    assert_eq!(summary.new_count, 0);
    assert!(summary.first_new.is_none());
}

#[test]
fn doctor_summary_names_only_ids_absent_from_the_baseline() {
    let report = report_with(vec![
        finding("gpu", "", Level::Warning),
        finding("vm-memory", "", Level::Warning),
        finding("guest-agent", "legacy", Level::Warning),
    ]);
    let previous = vec![String::from("gpu")];
    let summary = super::doctor_summary(Some(&previous), &report).expect("new findings summarize");
    assert_eq!(summary.warnings, 3);
    assert_eq!(summary.new_count, 2);
    assert_eq!(
        summary.first_new.as_ref().map(|finding| finding.code),
        Some("vm-memory"),
        "the first new finding in report order is named"
    );

    // A clean previous run (persisted empty baseline) makes
    // every current issue new.
    let summary = super::doctor_summary(Some(&[]), &report).expect("issues summarize");
    assert_eq!(summary.new_count, 3);
}

#[test]
fn doctor_summary_is_ordinary_when_the_set_is_unchanged() {
    let report = report_with(vec![
        finding("gpu", "", Level::Warning),
        finding("vm-memory", "", Level::Warning),
    ]);
    // Same ids, different order (producer order is not part of
    // the identity): no summary, the ordinary toast stands.
    let previous = vec![String::from("vm-memory"), String::from("gpu")];
    assert_eq!(super::doctor_summary(Some(&previous), &report), None);
}

#[test]
fn doctor_summary_counts_without_new_when_findings_disappeared() {
    let report = report_with(vec![finding("gpu", "", Level::Warning)]);
    let previous = vec![String::from("gpu"), String::from("vm-memory")];
    let summary = super::doctor_summary(Some(&previous), &report).expect("live issue summarizes");
    assert_eq!(summary.warnings, 1);
    assert_eq!(summary.new_count, 0);
    assert!(summary.first_new.is_none());
}

#[test]
fn doctor_summary_is_none_when_clean() {
    let report = report_with(vec![finding("engine", "", Level::Ok)]);
    assert_eq!(super::doctor_summary(None, &report), None);
    assert_eq!(super::doctor_summary(Some(&[]), &report), None);
}
