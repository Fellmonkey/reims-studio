use super::runner::exec::{parse_ignore_msrs, recorded_file_allows_revert};
use super::runner::probe::{group_has_member, parse_feature_states};
use super::{
    CleanupItemOutcome, HostMutationRecord, HostProbe, HostRunner, LocalRunner, MutationSpec,
    MutationStatus, PlanAction, RevertMode, RunnerError, content_fingerprint,
};
use reims_testkit::temp_root;

fn all_specs(root: &std::path::Path) -> Vec<MutationSpec> {
    vec![
        MutationSpec::Autostart {
            exe: root.join("reims-studio.exe"),
            workdir: root.to_path_buf(),
        },
        MutationSpec::Whpx,
        MutationSpec::HypervHypervisor,
        MutationSpec::TapWindows {
            driver_dir: root.join("cache"),
            launcher_exe: root.join("reims-studio.exe"),
        },
        MutationSpec::TapBridge {
            tap_guid: String::from("{12345678-9ABC-DEF0-1122-334455667788}"),
        },
        MutationSpec::Udmabuf,
        MutationSpec::KvmGroup {
            user: String::from("alice"),
        },
        MutationSpec::MaxMapCount { target: 1024 },
        MutationSpec::MinTtl,
        MutationSpec::KvmIgnoreMsrs,
        MutationSpec::UsbUdev,
        MutationSpec::RawDisks {
            user: String::from("alice"),
        },
        MutationSpec::BridgePrepare,
        MutationSpec::LinuxTap {
            vm: String::from("tahoe"),
            tap: String::from("tap-tahoe"),
            bridge: String::from("reimsbr0"),
            uplink: String::from("eth0"),
            user: String::from("alice"),
            create_tap: true,
            attach_uplink: true,
            bridge_up: true,
            attach_tap: true,
            tap_up: true,
        },
    ]
}

#[test]
fn local_runner_support_matrix_matches_host_platform() {
    let root = temp_root();
    let runner = LocalRunner::new();
    let defaulted: LocalRunner = Default::default();
    assert_eq!(runner, defaulted);
    assert!(format!("{runner:?}").contains("LocalRunner"));
    let windows_only = |spec: &MutationSpec| {
        matches!(
            spec,
            MutationSpec::Whpx
                | MutationSpec::HypervHypervisor
                | MutationSpec::TapWindows { .. }
                | MutationSpec::TapBridge { .. }
        )
    };
    for spec in all_specs(root.path()) {
        let expected = if windows_only(&spec) {
            cfg!(windows)
        } else if matches!(spec, MutationSpec::Autostart { .. }) {
            cfg!(windows) || cfg!(target_os = "linux")
        } else {
            cfg!(target_os = "linux")
        };
        assert_eq!(runner.supports(&spec), expected, "{}", spec.id());
    }

    let unsupported_apply = if cfg!(windows) {
        MutationSpec::Udmabuf
    } else {
        MutationSpec::Whpx
    };
    assert!(!runner.supports(&unsupported_apply));
    assert_eq!(runner.probe(&unsupported_apply, None), HostProbe::Absent);
    let error = runner
        .apply(&unsupported_apply)
        .expect_err("unsupported apply");
    assert!(error.to_string().contains("not supported"), "{error}");
    let error = runner
        .revert(&unsupported_apply, None, RevertMode::Remove)
        .expect_err("unsupported revert");
    assert!(error.to_string().contains("not supported"), "{error}");
}

#[test]
fn local_runner_rejects_invalid_specs_before_spawning() {
    let runner = LocalRunner::new();
    let invalid = if cfg!(windows) {
        MutationSpec::TapBridge {
            tap_guid: String::new(),
        }
    } else if cfg!(target_os = "linux") {
        MutationSpec::KvmGroup {
            user: String::from("bad user"),
        }
    } else {
        return;
    };
    let error = runner.apply(&invalid).expect_err("invalid apply");
    assert!(
        error.to_string().contains("empty") || error.to_string().contains("invalid user"),
        "{error}"
    );
    let error = runner
        .revert(&invalid, None, RevertMode::Remove)
        .expect_err("invalid revert");
    assert!(
        error.to_string().contains("empty") || error.to_string().contains("invalid user"),
        "{error}"
    );
}

#[test]
fn probe_parsers_cover_groups_features_and_ignore_msrs() {
    assert_eq!(
        parse_feature_states("HypervisorPlatform=1\nMicrosoft-Hyper-V-Hypervisor=0\nOther=1\n"),
        (Some(1), Some(0))
    );
    assert_eq!(parse_feature_states(""), (None, None));
    assert_eq!(parse_feature_states("HypervisorPlatform=abc"), (None, None));

    let groups = "root:x:0:\nkvm:x:104:alice,bob\ndisk:x:6:alice\nwheel:x:10:carol\n";
    assert!(group_has_member(groups, "kvm", "alice"));
    assert!(group_has_member(groups, "kvm", "bob"));
    assert!(!group_has_member(groups, "kvm", "carol"));
    assert!(group_has_member(groups, "disk", "alice"));
    assert!(!group_has_member(groups, "disk", "bob"));
    assert!(!group_has_member(groups, "missing", "alice"));
    assert!(!group_has_member(groups, "kvm", "ali"));
    assert!(!group_has_member("kvm:x:104:", "kvm", ""));

    for value in ["Y", "y", "1"] {
        assert_eq!(parse_ignore_msrs(value), Some(true), "{value}");
    }
    for value in ["N", "n", "0"] {
        assert_eq!(parse_ignore_msrs(value), Some(false), "{value}");
    }
    for value in ["", "maybe", "2"] {
        assert_eq!(parse_ignore_msrs(value), None, "{value}");
    }
}

#[test]
fn recorded_file_guard_detects_modified_files() {
    let root = temp_root();
    let path = root.path().join("persist.conf");
    let expected = "expected\n";
    let record = HostMutationRecord {
        id: String::from("test"),
        spec: MutationSpec::Udmabuf,
        applied_at_unix: 1,
        fingerprint: Some(content_fingerprint(expected.as_bytes())),
        previous: None,
        last_error: None,
    };

    assert_eq!(
        recorded_file_allows_revert(&path, Some(&record), expected),
        Ok(true)
    );
    assert_eq!(recorded_file_allows_revert(&path, None, expected), Ok(true));

    std::fs::write(&path, expected).expect("write expected");
    assert_eq!(
        recorded_file_allows_revert(&path, Some(&record), expected),
        Ok(true)
    );
    assert_eq!(recorded_file_allows_revert(&path, None, expected), Ok(true));

    std::fs::write(&path, "modified\n").expect("write modified");
    let error = recorded_file_allows_revert(&path, Some(&record), expected)
        .expect_err("recorded mismatch is stale");
    assert!(
        matches!(&error, RunnerError(message) if message.contains("stale")),
        "{error:?}"
    );
    assert_eq!(
        recorded_file_allows_revert(&path, None, expected),
        Ok(false),
        "record-less rollback leaves foreign content alone"
    );

    let no_fingerprint = HostMutationRecord {
        fingerprint: None,
        ..record
    };
    std::fs::write(&path, expected).expect("write expected again");
    assert_eq!(
        recorded_file_allows_revert(&path, Some(&no_fingerprint), expected),
        Ok(true)
    );
    std::fs::write(&path, "changed\n").expect("write changed");
    assert!(recorded_file_allows_revert(&path, Some(&no_fingerprint), expected).is_err());
}

#[test]
fn labels_and_error_display_are_stable() {
    assert_eq!(MutationStatus::Applied.as_str(), "applied");
    assert_eq!(MutationStatus::Present.as_str(), "present");
    assert_eq!(MutationStatus::Missing.as_str(), "missing");
    assert_eq!(MutationStatus::Stale.as_str(), "stale");
    assert_eq!(MutationStatus::Failed.as_str(), "failed");
    assert_eq!(PlanAction::WouldApply.as_str(), "would_apply");
    assert_eq!(PlanAction::WouldUpdate.as_str(), "would_update");
    assert_eq!(PlanAction::AlreadyApplied.as_str(), "already_applied");
    assert_eq!(PlanAction::AlreadyPresent.as_str(), "already_present");
    assert_eq!(PlanAction::Unsupported.as_str(), "unsupported");
    assert_eq!(PlanAction::BlockedStale.as_str(), "blocked_stale");
    assert_eq!(CleanupItemOutcome::Removed.as_str(), "removed");
    assert_eq!(CleanupItemOutcome::AlreadyAbsent.as_str(), "already_absent");
    assert_eq!(CleanupItemOutcome::Skipped.as_str(), "skipped");
    assert_eq!(CleanupItemOutcome::Failed.as_str(), "failed");
    assert_eq!(RunnerError(String::from("detail")).to_string(), "detail");
}

#[test]
fn autostart_command_preview_contains_background_entry() {
    let root = temp_root();
    let exe = root.path().join("reims-studio.exe");
    let spec = MutationSpec::Autostart {
        exe: exe.clone(),
        workdir: root.path().to_path_buf(),
    };
    let preview = spec.command_preview();
    assert!(preview.contains("--background"), "{preview}");
    assert!(
        preview.contains(&exe.to_string_lossy().into_owned()),
        "{preview}"
    );
    assert_eq!(spec.id(), "autostart");
}
