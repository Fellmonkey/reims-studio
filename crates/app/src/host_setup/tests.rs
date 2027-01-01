use crate::host_facts::UDEV_FILE;
use crate::host_facts::UDEV_RULE;
use crate::host_setup::linux::DISK_UDEV_FILE;
use crate::host_setup::linux::DISK_UDEV_RULE;
use crate::host_setup::linux::LinuxState;
use crate::host_setup::linux::kvm_group_command;
use crate::host_setup::linux::linux_fixes_for;
use crate::host_setup::linux::validated_username;
use reims_platform::host_mutations::{
    HostMutationRecord, HostMutations, HostProbe, HostRunner, MutationSpec, RevertMode,
    RunnerError, RunnerEvidence,
};
use reims_platform::map_count_target;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Counts real apply calls and reports the target as owned once applied, so
/// tests can prove fixes route through the host-mutation layer without
/// spawning a process.
#[derive(Default)]
struct FakeRunner {
    applied: AtomicUsize,
}

impl HostRunner for FakeRunner {
    fn supports(&self, _spec: &MutationSpec) -> bool {
        true
    }

    fn probe(&self, _spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
        if record.is_some() && self.applied.load(Ordering::SeqCst) > 0 {
            HostProbe::Owned
        } else {
            HostProbe::Absent
        }
    }

    fn apply(&self, _spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
        self.applied.fetch_add(1, Ordering::SeqCst);
        Ok(RunnerEvidence {
            fingerprint: None,
            previous: None,
        })
    }

    fn revert(
        &self,
        _spec: &MutationSpec,
        _record: Option<&HostMutationRecord>,
        _mode: RevertMode,
    ) -> Result<(), RunnerError> {
        Ok(())
    }
}

/// The `hyperv_hypervisor` blocker is answered by enabling both
/// Windows features elevated, in the DISM syntax the finding
/// prescribes: `HypervisorPlatform` first (the `whpx` fix's feature),
/// then `Microsoft-Hyper-V-Hypervisor` itself.
#[test]
fn hyperv_hypervisor_command_enables_both_features_elevated() {
    let command = crate::host_setup::windows::hyperv_hypervisor_command();
    let platform =
        "dism.exe /online /enable-feature /featurename:HypervisorPlatform /all /norestart";
    let hypervisor = "dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart";
    let platform_at = command
        .find(platform)
        .expect("HypervisorPlatform DISM line");
    let hypervisor_at = command
        .find(hypervisor)
        .expect("Microsoft-Hyper-V-Hypervisor DISM line");
    assert!(
        platform_at < hypervisor_at,
        "HypervisorPlatform must be enabled first: {command}"
    );
    assert!(
        command.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "one elevated UAC prompt, like the whpx fix: {command}"
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"hyperv_hypervisor"),
        "the new fix code must be registered for the help ratchet"
    );
}

#[test]
fn tap_fix_installs_the_driver_silently() {
    let root = std::path::Path::new("C:/portable");
    let fix = crate::host_setup::windows::tap_fix(root, false);
    assert_eq!(fix.code, "tap-windows");
    assert!(!fix.done);
    assert!(
        fix.command.contains("pnputil.exe /add-driver"),
        "silent driver staging, no wizard: {}",
        fix.command
    );
    assert!(
        fix.command.contains("oemvista.inf"),
        "bundled driver package: {}",
        fix.command
    );
    assert!(
        fix.command.contains("--tap-create"),
        "adapter creation via the launcher helper: {}",
        fix.command
    );
    assert!(
        fix.command.contains("netsh bridge create"),
        "the same elevated run joins the adapter to the physical one: {}",
        fix.command
    );
    assert!(
        fix.command
            .contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "one elevated UAC prompt, like the whpx fix: {}",
        fix.command
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"tap-windows"),
        "the new fix code must be registered for the help ratchet"
    );
    // Extraction stages exactly the three catalog-bound files.
    let directory = tempfile::tempdir().expect("temp dir");
    crate::host_setup::windows::extract_tap_driver(directory.path()).expect("extract");
    let dir = directory.path().join("cache/tap0901");
    assert!(dir.join("oemvista.inf").is_file());
    assert_eq!(
        std::fs::read(dir.join("tap0901.sys")).expect("sys"),
        crate::host_setup::windows::TAP_SYS
    );
    assert_eq!(
        std::fs::read(dir.join("tap0901.cat")).expect("cat"),
        crate::host_setup::windows::TAP_CAT
    );
}

#[test]
fn tap_bridge_command_joins_via_netsh_idempotently() {
    let command =
        crate::host_setup::windows::tap_bridge_command("{12345678-9ABC-DEF0-1122-334455667788}");
    assert!(
        command.contains("netsh bridge create"),
        "silent membership creation: {command}"
    );
    assert!(
        command.contains("netsh bridge add"),
        "fallback into an existing bridge: {command}"
    );
    assert!(
        command.contains("netsh bridge show adapter"),
        "idempotence + verification probe: {command}"
    );
    assert!(
        command.contains("12345678-9ABC-DEF0-1122-334455667788"),
        "the TAP GUID is interpolated: {command}"
    );
    assert!(
        command.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "one elevated UAC prompt, like the other fixes: {command}"
    );
}

#[test]
fn windows_feature_probe_names_the_requested_feature() {
    let probe = crate::host_setup::windows::windows_feature_probe_command();
    assert!(
        probe.contains("Name='Microsoft-Hyper-V-Hypervisor'"),
        "{probe}"
    );
    assert!(probe.contains("Name='HypervisorPlatform'"), "{probe}");
    assert!(probe.contains("InstallState"), "{probe}");
}

#[test]
fn map_count_uses_the_upstream_rule() {
    let (want, raise) = map_count_target(8192);
    assert_eq!(want, 8192 * 256 + 24_576);
    assert!(raise >= want);
    assert!(raise.is_power_of_two());
}

#[test]
fn linux_fixes_emit_expected_commands() {
    let memory_mib = 8192;
    let (want, raise) = map_count_target(memory_mib);
    let broken = LinuxState {
        udmabuf: false,
        udmabuf_list_limit: Some(32_768),
        kvm: false,
        maps: want - 1,
        min_ttl: 1_000,
        kvm_ignore_msrs: Some(false),
        udev: false,
        disk_udev: false,
        reims_bridge: false,
    };
    let fixes = linux_fixes_for(memory_mib, &broken, Some("alice"));
    let codes: Vec<&str> = fixes.iter().map(|fix| fix.code).collect();
    assert_eq!(
        codes,
        [
            "udmabuf",
            "kvm",
            "vm.max_map_count",
            "lru_gen min_ttl_ms",
            "kvm_ignore_msrs",
            "usb",
            "raw-disks",
            "bridge-prepare"
        ]
    );
    assert!(fixes.iter().all(|fix| !fix.restart));
    assert!(fixes.iter().all(|fix| !fix.done));
    assert_eq!(
        fixes[0].command,
        "modprobe udmabuf && printf 'udmabuf\\n' > /etc/modules-load.d/reims-studio.conf"
    );
    // Elevated, `$USER` is `root` under pkexec: the command resolves
    // the invoking user from `$PKEXEC_UID` and only falls back to the
    // pre-elevation captured (validated, quoted) name.
    assert_eq!(
        fixes[1].command,
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
         [ -n \"$invoking_user\" ] || invoking_user='alice'; \
         usermod -aG kvm \"$invoking_user\""
    );
    assert!(!fixes[1].command.contains("\"$USER\""));
    assert_eq!(
        fixes[2].command,
        format!(
            "sysctl -w vm.max_map_count={raise} && printf 'vm.max_map_count={raise}\\n' > /etc/sysctl.d/99-reims-studio.conf"
        )
    );
    assert_eq!(
        fixes[3].command,
        "printf 0 > /sys/kernel/mm/lru_gen/min_ttl_ms && printf 'w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0\\n' > /etc/tmpfiles.d/reims-studio-min-ttl.conf"
    );
    // The kvm.ignore_msrs fix mirrors min_ttl exactly: the sysfs
    // switch now, the persistence file for the next boot.
    assert_eq!(
        fixes[4].command,
        "printf Y > /sys/module/kvm/parameters/ignore_msrs && printf 'options kvm ignore_msrs=Y\\n' > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"kvm_ignore_msrs"),
        "the new fix code must be registered for the help ratchet"
    );
    assert_eq!(
        fixes[5].command,
        format!(
            "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
        )
    );
    // The raw-disk rule mirrors the USB one: the invoking user
    // (resolved under elevation, never `$USER`) joins the disk
    // group, the rule lands in its own file, udev reloads and the
    // block subsystem re-triggers.
    assert_eq!(
        fixes[6].command,
        format!(
            "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
             [ -n \"$invoking_user\" ] || invoking_user='alice'; \
             usermod -aG disk \"$invoking_user\" && \
             printf '# reims-studio: raw disks for VMs\\n%s\\n' '{DISK_UDEV_RULE}' \
             > {DISK_UDEV_FILE} && udevadm control --reload && \
             udevadm trigger --subsystem-match=block"
        )
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"raw-disks"),
        "the new fix code must be registered for the help ratchet"
    );
    assert_eq!(
        fixes[7].command,
        "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
         ip link set reimsbr0 up"
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"bridge-prepare"),
        "the new fix code must be registered for the help ratchet"
    );

    let healthy = LinuxState {
        udmabuf: true,
        udmabuf_list_limit: Some(32_768),
        kvm: true,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(true),
        udev: true,
        disk_udev: true,
        reims_bridge: true,
    };
    let fixes = linux_fixes_for(memory_mib, &healthy, Some("alice"));
    assert_eq!(fixes.len(), 1);
    assert_eq!(fixes[0].code, "udmabuf");
    assert!(fixes[0].done);
    assert!(!fixes[0].restart);
}

#[test]
fn kvm_fix_is_skipped_without_a_validated_invoking_user() {
    let memory_mib = 8192;
    let (want, _) = map_count_target(memory_mib);
    let broken = LinuxState {
        udmabuf: false,
        udmabuf_list_limit: Some(32_768),
        kvm: false,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(true),
        udev: true,
        disk_udev: true,
        reims_bridge: true,
    };
    for captured in [None, Some(""), Some("alice; rm -rf /"), Some("a b")] {
        let fixes = linux_fixes_for(memory_mib, &broken, captured);
        let manual = fixes
            .iter()
            .find(|fix| fix.code == "kvm")
            .unwrap_or_else(|| panic!("captured {captured:?} must produce a manual kvm fix"));
        assert!(
            manual.command.is_empty() && !manual.done,
            "captured {captured:?} must not produce an automated kvm fix: {manual:?}"
        );
        assert!(
            manual.detail.contains("usermod -aG kvm"),
            "manual kvm fix must show the manual step: {}",
            manual.detail
        );
    }
    let fixes = linux_fixes_for(memory_mib, &broken, Some("alice_1-x"));
    assert!(
        fixes
            .iter()
            .any(|fix| fix.code == "kvm" && !fix.command.is_empty())
    );
}

#[test]
fn raw_disk_fix_renders_the_disk_group_udev_rule() {
    use crate::host_setup::linux::disk_group_command;
    // The rule gives the disk group read/write on the disk device
    // families (whole disks and their partitions alike).
    assert!(
        DISK_UDEV_RULE.contains("SUBSYSTEM==\"block\""),
        "{DISK_UDEV_RULE}"
    );
    assert!(DISK_UDEV_RULE.contains("KERNEL==\"sd*"), "{DISK_UDEV_RULE}");
    assert!(
        DISK_UDEV_RULE.contains("GROUP=\"disk\""),
        "{DISK_UDEV_RULE}"
    );
    assert!(DISK_UDEV_RULE.contains("MODE=\"0660\""), "{DISK_UDEV_RULE}");
    assert_eq!(DISK_UDEV_FILE, "/etc/udev/rules.d/71-reims-ctl-disk.rules");

    let command = disk_group_command(Some("alice")).expect("valid user");
    assert!(
        command.contains("usermod -aG disk \"$invoking_user\""),
        "{command}"
    );
    assert!(command.contains("invoking_user='alice'"), "{command}");
    assert!(command.contains(DISK_UDEV_RULE), "{command}");
    assert!(command.contains(DISK_UDEV_FILE), "{command}");
    assert!(command.contains("udevadm control --reload"), "{command}");
    assert!(
        command.contains("udevadm trigger --subsystem-match=block"),
        "{command}"
    );
    assert!(!command.contains("\"$USER\""), "{command}");
    // No safely validated name: no automated command at all.
    assert_eq!(disk_group_command(None), None);
    assert_eq!(disk_group_command(Some("a;id")), None);

    // Through `linux_fixes_for` without a captured name the fix
    // degrades to the manual-guidance row (empty command).
    let (want, _) = map_count_target(8192);
    let broken = LinuxState {
        udmabuf: true,
        udmabuf_list_limit: Some(32_768),
        kvm: true,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(true),
        udev: true,
        disk_udev: false,
        reims_bridge: true,
    };
    let fixes = linux_fixes_for(8192, &broken, None);
    let manual = fixes
        .iter()
        .find(|fix| fix.code == "raw-disks")
        .expect("raw-disks fix present");
    assert!(manual.command.is_empty() && !manual.done, "{manual:?}");
    assert!(
        manual.detail.contains("usermod -aG disk"),
        "manual fix must show the manual step: {}",
        manual.detail
    );
    // With the rule installed the fix is not offered at all.
    let installed = LinuxState {
        disk_udev: true,
        ..broken
    };
    assert!(
        linux_fixes_for(8192, &installed, Some("alice"))
            .iter()
            .all(|fix| fix.code != "raw-disks")
    );
}

#[test]
fn bridge_prepare_fix_creates_the_empty_shared_bridge() {
    let (want, _) = map_count_target(8192);
    let missing = LinuxState {
        udmabuf: true,
        udmabuf_list_limit: Some(32_768),
        kvm: true,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(true),
        udev: true,
        disk_udev: true,
        reims_bridge: false,
    };
    let fixes = linux_fixes_for(8192, &missing, Some("alice"));
    let fix = fixes
        .iter()
        .find(|fix| fix.code == "bridge-prepare")
        .expect("bridge-prepare fix present when reimsbr0 is missing");
    assert!(!fix.done && !fix.restart, "{fix:?}");
    assert_eq!(
        fix.command,
        "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
         ip link set reimsbr0 up"
    );
    assert!(
        fix.detail.contains("reimsbr0") && fix.detail.contains("iproute2"),
        "the detail names the bridge and its tool: {}",
        fix.detail
    );

    let present = LinuxState {
        reims_bridge: true,
        ..missing
    };
    assert!(
        linux_fixes_for(8192, &present, Some("alice"))
            .iter()
            .all(|fix| fix.code != "bridge-prepare"),
        "an existing reimsbr0 needs no fix"
    );
}

/// The `kvm_ignore_msrs` fix (the min_ttl twin): offered only on
/// a proven `Some(false)`, writing `Y` to the sysfs parameter and
/// persisting `options kvm ignore_msrs=Y` in modprobe.d. Its code
/// is the Doctor finding's code, so the finding's Apply button
/// resolves it directly through `diagnose::doctor_fix`.
#[test]
fn kvm_ignore_msrs_fix_writes_y_and_persists_in_modprobe() {
    let (want, _) = map_count_target(8192);
    let off = LinuxState {
        udmabuf: true,
        udmabuf_list_limit: Some(32_768),
        kvm: true,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(false),
        udev: true,
        disk_udev: true,
        reims_bridge: true,
    };
    let fixes = linux_fixes_for(8192, &off, Some("alice"));
    let fix = fixes
        .iter()
        .find(|fix| fix.code == "kvm_ignore_msrs")
        .expect("kvm_ignore_msrs fix present when the parameter is off");
    assert!(!fix.done && !fix.restart, "{fix:?}");
    assert_eq!(
        fix.command,
        "printf Y > /sys/module/kvm/parameters/ignore_msrs && printf 'options kvm ignore_msrs=Y\\n' > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
    );
    assert!(
        fix.detail.contains("kvm.ignore_msrs is off"),
        "the detail names the proven state: {}",
        fix.detail
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"kvm_ignore_msrs"),
        "the fix code must be registered for the help ratchet"
    );

    for value in [Some(true), None] {
        let state = LinuxState {
            kvm_ignore_msrs: value,
            ..off
        };
        assert!(
            linux_fixes_for(8192, &state, Some("alice"))
                .iter()
                .all(|fix| fix.code != "kvm_ignore_msrs"),
            "value {value:?} needs no fix (already on, or unreadable)"
        );
    }
}

/// The `udmabuf.list_limit` fix: offered only when the sysfs parameter is
/// readable and below the 32768 target. The fix writes the module parameter
/// when present and persists the `options udmabuf list_limit=32768` line in a
/// dedicated modprobe.d file.
#[test]
fn udmabuf_list_limit_fix_raises_parameter_and_persists_in_modprobe() {
    let (want, _) = map_count_target(8192);
    let low = LinuxState {
        udmabuf: true,
        udmabuf_list_limit: Some(64),
        kvm: true,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(true),
        udev: true,
        disk_udev: true,
        reims_bridge: true,
    };
    let fixes = linux_fixes_for(8192, &low, Some("alice"));
    let fix = fixes
        .iter()
        .find(|fix| fix.code == "udmabuf.list_limit")
        .expect("udmabuf.list_limit fix present when the limit is low");
    assert!(!fix.done && !fix.restart, "{fix:?}");
    assert_eq!(
        fix.command,
        "if [ -e /sys/module/udmabuf/parameters/list_limit ]; then printf 32768 > \
         /sys/module/udmabuf/parameters/list_limit; fi && printf 'options udmabuf \
         list_limit=32768\\n' > /etc/modprobe.d/reims-studio-udmabuf.conf"
    );
    let spec = fix.mutation.as_ref().expect("mutation spec");
    assert_eq!(spec.command_preview(), fix.command);
    assert_eq!(
        spec.id(),
        "udmabuf.list_limit",
        "manifest id matches the finding code"
    );
    assert!(
        crate::host_setup::FIX_CODES.contains(&"udmabuf.list_limit"),
        "the fix code must be registered for the help ratchet"
    );

    for value in [Some(32_768), Some(65_536), None] {
        let state = LinuxState {
            udmabuf_list_limit: value,
            ..low
        };
        assert!(
            linux_fixes_for(8192, &state, Some("alice"))
                .iter()
                .all(|fix| fix.code != "udmabuf.list_limit"),
            "value {value:?} needs no fix (at target, above, or unreadable)"
        );
    }
}

#[test]
fn invoking_user_validation_rejects_shell_unsafe_names() {
    assert_eq!(
        validated_username(Some("alice")),
        Some(String::from("alice"))
    );
    assert_eq!(
        validated_username(Some("bob_2-x")),
        Some(String::from("bob_2-x"))
    );
    for raw in [
        "",
        "-alice",
        "Alice",
        "a b",
        "a'b",
        "a\"b",
        "a;b",
        "a$(id)",
        "a/b",
        "alice\nroot",
    ] {
        assert_eq!(validated_username(Some(raw)), None, "{raw:?}");
    }
    assert_eq!(validated_username(None), None);
    assert_eq!(kvm_group_command(None), None);
    assert_eq!(kvm_group_command(Some("a;id")), None);
    let command = kvm_group_command(Some("alice")).expect("valid user");
    assert!(command.contains("getent passwd \"$PKEXEC_UID\""));
    assert!(command.contains("invoking_user='alice'"));
    assert!(command.contains("usermod -aG kvm \"$invoking_user\""));
}

/// The TAP install command embeds the portable root only as a quoted
/// literal: a folder named `$(calc)` must not become an elevated command,
/// and a quote in the name must not break out of the literal.
#[test]
fn tap_install_command_quotes_the_portable_root() {
    let root = std::path::Path::new(r"C:\portable $(calc) 'quoted'");
    let command = crate::host_setup::windows::tap_fix(root, false).command;
    assert!(
        !command.contains("$d = \""),
        "the path must never sit in an expandable string: {command}"
    );
    // The command embeds the inner script as one single-quoted literal:
    // undo exactly that layer and inspect what the elevated shell receives.
    let rest = command
        .split_once("'-Command',")
        .expect("the elevated runner passes -Command")
        .1
        .strip_suffix("; if ($null -eq $p) { exit 1 }; exit $p.ExitCode } catch { exit 1 }")
        .expect("the elevated runner propagates the child exit code");
    assert!(
        rest.starts_with('\'') && rest.ends_with('\''),
        "the inner script must be one quoted literal: {rest}"
    );
    let inner = rest[1..rest.len() - 1].replace("''", "'");
    let dir = root
        .join("cache")
        .join("tap0901")
        .to_string_lossy()
        .into_owned();
    let dir_literal = format!("'{}'", dir.replace('\'', "''"));
    assert!(
        inner.contains(&format!("$d = {dir_literal};")),
        "the staged driver directory must be one quoted literal in the inner script: {inner}"
    );
}

#[test]
fn doctor_fix_apply_routes_through_host_mutations_with_fake_runner() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let fake = Arc::new(FakeRunner::default());
    let integration = HostMutations::with_runner(root, Arc::clone(&fake) as Arc<dyn HostRunner>);
    let spec = MutationSpec::UsbUdev;
    let fix = crate::host_setup::HostFix {
        code: "usb",
        title: String::from("USB passthrough rule"),
        detail: String::from("detail"),
        variant: "",
        params: Vec::new(),
        command: spec.command_preview(),
        mutation: Some(spec),
        done: false,
        restart: false,
    };
    crate::host_setup::apply_with(&integration, &fix).expect("first apply");
    let manifest = integration.manifest_path();
    assert!(
        manifest.is_file(),
        "manifest written at {}",
        manifest.display()
    );
    let text = std::fs::read_to_string(&manifest).expect("manifest");
    assert!(
        text.contains("\"usb\""),
        "manifest records the mutation id: {text}"
    );
    assert_eq!(fake.applied.load(Ordering::SeqCst), 1);
    let second = crate::host_setup::apply_with(&integration, &fix);
    assert!(second.is_ok(), "second apply is idempotent: {second:?}");
    assert_eq!(
        fake.applied.load(Ordering::SeqCst),
        1,
        "an applied mutation is not re-run"
    );
}

#[test]
fn linux_fixes_carry_matching_mutation_specs() {
    let memory_mib = 8192;
    let (want, _) = map_count_target(memory_mib);
    let broken = LinuxState {
        udmabuf: false,
        udmabuf_list_limit: Some(32_768),
        kvm: false,
        maps: want - 1,
        min_ttl: 1_000,
        kvm_ignore_msrs: Some(false),
        udev: false,
        disk_udev: false,
        reims_bridge: false,
    };
    let fixes = linux_fixes_for(memory_mib, &broken, Some("alice"));
    for fix in &fixes {
        let spec = fix
            .mutation
            .as_ref()
            .unwrap_or_else(|| panic!("{} must carry a mutation spec", fix.code));
        assert_eq!(
            spec.command_preview(),
            fix.command,
            "{} preview matches the fix command",
            fix.code
        );
    }
    let missing_user = LinuxState {
        udmabuf: true,
        udmabuf_list_limit: Some(32_768),
        kvm: false,
        maps: want,
        min_ttl: 0,
        kvm_ignore_msrs: Some(true),
        udev: true,
        disk_udev: false,
        reims_bridge: true,
    };
    let manual = linux_fixes_for(memory_mib, &missing_user, None);
    let codes: Vec<&str> = manual.iter().map(|fix| fix.code).collect();
    assert_eq!(codes, ["udmabuf", "kvm", "raw-disks"]);
    let udmabuf = manual
        .iter()
        .find(|fix| fix.code == "udmabuf")
        .expect("udmabuf row");
    assert!(udmabuf.done);
    assert_eq!(
        udmabuf.mutation.as_ref().map(MutationSpec::command_preview),
        Some(udmabuf.command.clone())
    );
    for fix in manual.iter().filter(|fix| fix.code != "udmabuf") {
        assert!(fix.mutation.is_none(), "{} is manual guidance", fix.code);
        assert!(
            fix.command.is_empty(),
            "{} has no automated command",
            fix.code
        );
    }
}

#[test]
fn windows_fixes_carry_matching_mutation_specs() {
    let root = std::path::Path::new("C:/portable");
    for fix in [
        crate::host_setup::windows::whpx_fix(false),
        crate::host_setup::windows::hyperv_hypervisor_fix(false),
        crate::host_setup::windows::tap_fix(root, false),
    ] {
        let spec = fix
            .mutation
            .as_ref()
            .unwrap_or_else(|| panic!("{} must carry a mutation spec", fix.code));
        assert_eq!(
            spec.command_preview(),
            fix.command,
            "{} preview matches the fix command",
            fix.code
        );
    }
    assert_eq!(
        crate::host_setup::windows::hyperv_hypervisor_command(),
        MutationSpec::HypervHypervisor.command_preview()
    );
    let tap = crate::host_setup::windows::tap_fix(root, false);
    assert!(
        tap.command.contains("pnputil.exe /add-driver"),
        "{}",
        tap.command
    );
    assert!(tap.command.contains("--tap-create"), "{}", tap.command);
    assert!(
        tap.command.contains("netsh bridge create"),
        "{}",
        tap.command
    );
    let bridge = MutationSpec::TapBridge {
        tap_guid: String::from("{12345678-9ABC-DEF0-1122-334455667788}"),
    };
    assert_eq!(
        crate::host_setup::windows::tap_bridge_command("{12345678-9ABC-DEF0-1122-334455667788}"),
        bridge.command_preview()
    );
}
