use super::test_support::{
    Call, FakeRunner, expect_stale, journal, layer, manifest_raw, record, record_ids,
};
use super::{
    HostMutationsError, HostProbe, MutationSpec, MutationStatus, PlanAction, RevertMode,
    RunnerEvidence,
};
use reims_testkit::temp_root;

fn autostart_spec(root: &std::path::Path) -> MutationSpec {
    MutationSpec::Autostart {
        exe: root.join("reims-studio.exe"),
        workdir: root.to_path_buf(),
    }
}

fn raw_disks(user: &str) -> MutationSpec {
    MutationSpec::RawDisks {
        user: String::from(user),
    }
}

#[test]
fn host_integration_failed_apply_rolls_back_and_records_no_entry() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::Udmabuf;
    fake.fail_apply(&spec, "boom");

    let error = layer.apply(&spec).expect_err("apply fails");
    assert!(
        matches!(&error, HostMutationsError::Backend { id, message } if id == "udmabuf" && message == "boom"),
        "{error:?}"
    );

    let reverts = fake.revert_calls();
    assert_eq!(reverts.len(), 1, "failed apply rolls back partial state");
    match &reverts[0] {
        Call::Revert {
            id, recorded, mode, ..
        } => {
            assert_eq!(id, "udmabuf");
            assert!(!recorded, "rollback runs without a record");
            assert_eq!(*mode, RevertMode::Remove);
        }
        other => panic!("expected revert call, got {other:?}"),
    }

    assert!(record_ids(&layer).is_empty());
    assert!(record(&layer, "udmabuf").is_none());
    let entries = journal(&layer);
    let last = entries.last().expect("failed journal event");
    assert_eq!(last.action, "apply");
    assert_eq!(last.id, "udmabuf");
    assert!(!last.ok);
    assert_eq!(last.detail, "boom");
    assert_eq!(
        layer.status_of(&spec).expect("status"),
        MutationStatus::Failed
    );
}

#[test]
fn apply_unowned_present_is_not_recorded_but_autostart_is_adopted() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);

    let spec = MutationSpec::Udmabuf;
    fake.set_probe(&spec, HostProbe::Present);
    let outcome = layer.apply(&spec).expect("unowned present");
    assert_eq!(outcome.status, MutationStatus::Present);
    assert!(!outcome.changed);
    assert!(
        outcome.message.contains("not managed"),
        "{}",
        outcome.message
    );
    assert!(outcome.record.is_none());
    assert_eq!(fake.apply_calls("udmabuf"), 0);
    assert!(!layer.manifest_path().exists(), "no manifest is written");

    let autostart = autostart_spec(root.path());
    fake.set_probe(&autostart, HostProbe::Present);
    let outcome = layer.apply(&autostart).expect("autostart adopts");
    assert_eq!(outcome.status, MutationStatus::Applied);
    assert!(outcome.changed);
    assert_eq!(outcome.message, "adopted");
    assert_eq!(fake.apply_calls("autostart"), 1);
    let stored = record(&layer, "autostart").expect("autostart recorded");
    assert_eq!(stored.spec, autostart);
    assert_eq!(journal(&layer).last().expect("journal").detail, "adopted");
}

#[test]
fn idempotent_apply_and_reapply_after_missing() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::Udmabuf;
    fake.set_apply_evidence(
        &spec,
        RunnerEvidence {
            fingerprint: Some(String::from("fp-one")),
            previous: Some(String::from("100")),
        },
    );
    let first = layer.apply(&spec).expect("apply");
    assert!(first.changed);
    let stored = record(&layer, "udmabuf").expect("record");
    assert_eq!(stored.fingerprint.as_deref(), Some("fp-one"));
    assert_eq!(stored.previous.as_deref(), Some("100"));

    fake.set_probe(&spec, HostProbe::Owned);
    let before = manifest_raw(&layer);
    let second = layer.apply(&spec).expect("second apply");
    assert_eq!(second.status, MutationStatus::Applied);
    assert!(!second.changed);
    assert_eq!(second.message, "already applied");
    assert_eq!(fake.apply_calls("udmabuf"), 1);
    assert_eq!(manifest_raw(&layer), before, "no manifest rewrite");
    assert_eq!(journal(&layer).len(), 1);

    fake.fail_revert(&spec, "cannot revert");
    let error = layer.remove(&spec).expect_err("remove fails");
    assert!(matches!(error, HostMutationsError::Backend { .. }));
    let stored = record(&layer, "udmabuf").expect("record kept");
    assert_eq!(stored.last_error.as_deref(), Some("cannot revert"));
    assert_eq!(
        layer.status_of(&spec).expect("status"),
        MutationStatus::Failed
    );

    fake.set_probe(&spec, HostProbe::Absent);
    fake.set_apply_evidence(
        &spec,
        RunnerEvidence {
            fingerprint: Some(String::from("fp-two")),
            previous: Some(String::from("200")),
        },
    );
    let third = layer.apply(&spec).expect("re-apply missing");
    assert!(third.changed);
    assert_eq!(third.message, "re-applied");
    assert_eq!(fake.apply_calls("udmabuf"), 2);
    let stored = record(&layer, "udmabuf").expect("record updated");
    assert_eq!(stored.fingerprint.as_deref(), Some("fp-two"));
    assert_eq!(
        stored.previous.as_deref(),
        Some("100"),
        "previous is preserved when already recorded"
    );
    assert_eq!(stored.last_error, None, "last_error is cleared");
    fake.set_probe(&spec, HostProbe::Owned);
    assert_eq!(
        layer.status_of(&spec).expect("status"),
        MutationStatus::Applied
    );
}

#[test]
fn remove_owned_unowned_and_legacy_autostart() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);

    let owned = MutationSpec::Udmabuf;
    layer.apply(&owned).expect("apply");
    fake.set_probe(&owned, HostProbe::Owned);
    fake.clear_calls();
    let outcome = layer.remove(&owned).expect("remove owned");
    assert_eq!(outcome.status, MutationStatus::Missing);
    assert!(outcome.changed);
    assert_eq!(outcome.message, "removed");
    assert!(outcome.record.is_none());
    let reverts = fake.revert_calls();
    assert_eq!(reverts.len(), 1);
    match &reverts[0] {
        Call::Revert {
            id, recorded, mode, ..
        } => {
            assert_eq!(id, "udmabuf");
            assert!(*recorded);
            assert_eq!(*mode, RevertMode::Remove);
        }
        other => panic!("expected revert call, got {other:?}"),
    }
    assert!(record(&layer, "udmabuf").is_none());
    let last = journal(&layer).into_iter().last().expect("journal event");
    assert_eq!(last.action, "remove");
    assert!(last.ok);

    let unowned = MutationSpec::KvmGroup {
        user: String::from("bob"),
    };
    fake.set_probe(&unowned, HostProbe::Present);
    fake.clear_calls();
    let outcome = layer.remove(&unowned).expect("unowned no-op");
    assert_eq!(outcome.status, MutationStatus::Present);
    assert!(!outcome.changed);
    assert!(
        outcome.message.contains("not managed"),
        "{}",
        outcome.message
    );
    assert!(fake.revert_calls().is_empty());
    assert!(record(&layer, "kvm:bob").is_none());

    let absent = MutationSpec::UsbUdev;
    fake.clear_calls();
    let outcome = layer.remove(&absent).expect("absent no-op");
    assert_eq!(outcome.status, MutationStatus::Missing);
    assert!(!outcome.changed);
    assert!(fake.revert_calls().is_empty());

    let autostart = autostart_spec(root.path());
    fake.set_probe(&autostart, HostProbe::Present);
    fake.clear_calls();
    let outcome = layer.remove(&autostart).expect("legacy autostart");
    assert_eq!(outcome.status, MutationStatus::Missing);
    assert!(outcome.changed);
    assert_eq!(fake.apply_calls("autostart"), 0);
    let reverts = fake.revert_calls();
    assert_eq!(reverts.len(), 1);
    match &reverts[0] {
        Call::Revert {
            id, recorded, mode, ..
        } => {
            assert_eq!(id, "autostart");
            assert!(!recorded, "legacy entry has no record");
            assert_eq!(*mode, RevertMode::Remove);
        }
        other => panic!("expected revert call, got {other:?}"),
    }
    assert!(record(&layer, "autostart").is_none());
    assert!(record_ids(&layer).is_empty());
}

#[test]
fn failed_refresh_marks_the_entry_failed_and_a_later_apply_clears_it() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let first = MutationSpec::MaxMapCount { target: 1000 };
    let second = MutationSpec::MaxMapCount { target: 2000 };
    layer.apply(&first).expect("apply first");
    fake.set_probe(&first, HostProbe::Owned);
    fake.fail_apply(&second, "refresh failed");
    let error = layer.apply(&second).expect_err("refresh fails");
    assert!(
        matches!(&error, HostMutationsError::Backend { message, .. } if message == "refresh failed"),
        "{error:?}"
    );
    let stored = record(&layer, "vm.max_map_count").expect("old entry kept");
    assert_eq!(stored.spec, first);
    assert_eq!(stored.last_error.as_deref(), Some("refresh failed"));
    assert_eq!(
        layer.status_of(&first).expect("status"),
        MutationStatus::Failed
    );

    let retried = layer.apply(&second).expect("retry refresh");
    assert_eq!(retried.status, MutationStatus::Applied);
    assert!(retried.changed);
    let stored = record(&layer, "vm.max_map_count").expect("updated entry");
    assert_eq!(stored.spec, second);
    assert_eq!(stored.last_error, None);
    assert_eq!(
        layer.status_of(&second).expect("status"),
        MutationStatus::Applied
    );
}

#[test]
fn already_applied_apply_clears_a_sticky_last_error() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::Udmabuf;
    layer.apply(&spec).expect("apply");
    fake.set_probe(&spec, HostProbe::Owned);
    fake.fail_revert(&spec, "remove failed");
    layer.remove(&spec).expect_err("remove fails");
    assert_eq!(
        record(&layer, "udmabuf")
            .expect("kept")
            .last_error
            .as_deref(),
        Some("remove failed")
    );

    let outcome = layer.apply(&spec).expect("already applied clears error");
    assert_eq!(outcome.status, MutationStatus::Applied);
    assert!(outcome.changed, "clearing last_error updates the manifest");
    assert_eq!(outcome.message, "already applied");
    assert_eq!(record(&layer, "udmabuf").expect("record").last_error, None);
    assert_eq!(
        layer.status_of(&spec).expect("status"),
        MutationStatus::Applied
    );
}

#[test]
fn stale_autostart_toggle_removal_forces_the_fixed_entry() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let autostart = autostart_spec(root.path());
    layer.apply(&autostart).expect("apply autostart");
    fake.set_probe(
        &autostart,
        HostProbe::Stale(String::from("shortcut changed")),
    );
    fake.clear_calls();

    let outcome = layer.remove(&autostart).expect("explicit toggle removal");
    assert_eq!(outcome.status, MutationStatus::Missing);
    assert!(outcome.changed);
    let reverts = fake.revert_calls();
    assert_eq!(reverts.len(), 1);
    match &reverts[0] {
        Call::Revert {
            id, recorded, mode, ..
        } => {
            assert_eq!(id, "autostart");
            assert!(!recorded, "stale fixed entry is force-removed");
            assert_eq!(*mode, RevertMode::Remove);
        }
        other => panic!("expected revert call, got {other:?}"),
    }
    assert!(record(&layer, "autostart").is_none());
}

#[test]
fn unrecorded_warm_tap_apply_still_rejects_a_corrupt_manifest() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let corrupt = b"{ not json";
    std::fs::write(layer.manifest_path(), corrupt).expect("write corrupt manifest");
    let warm = MutationSpec::LinuxTap {
        vm: String::from("tahoe"),
        tap: String::from("tap-tahoe"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::new(),
        create_tap: false,
        attach_uplink: false,
        bridge_up: false,
        attach_tap: true,
        tap_up: false,
    };
    let error = layer
        .apply(&warm)
        .expect_err("corrupt manifest rejects apply");
    assert!(matches!(error, HostMutationsError::ManifestInvalid { .. }));
    assert_eq!(fake.apply_calls("linux-tap:tahoe"), 0);
    assert_eq!(std::fs::read(layer.manifest_path()).expect("read"), corrupt);
}

#[test]
fn remove_failure_sets_last_error_and_keeps_entry() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::Udmabuf;
    layer.apply(&spec).expect("apply");
    fake.set_probe(&spec, HostProbe::Owned);
    fake.fail_revert(&spec, "cannot remove");
    let error = layer.remove(&spec).expect_err("remove fails");
    assert!(
        matches!(&error, HostMutationsError::Backend { message, .. } if message == "cannot remove"),
        "{error:?}"
    );
    let stored = record(&layer, "udmabuf").expect("entry kept");
    assert_eq!(stored.last_error.as_deref(), Some("cannot remove"));
    let last = journal(&layer).into_iter().last().expect("journal");
    assert_eq!(last.action, "remove");
    assert!(!last.ok);
    assert_eq!(
        layer.status_of(&spec).expect("status"),
        MutationStatus::Failed
    );
    let outcome = layer.remove(&spec).expect("retry succeeds");
    assert_eq!(outcome.status, MutationStatus::Missing);
    assert!(record(&layer, "udmabuf").is_none());
}

#[test]
fn dry_run_reports_actions_without_applying_or_writing() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);

    let plan = layer.dry_run(&MutationSpec::Udmabuf).expect("apply plan");
    assert_eq!(plan.action, PlanAction::WouldApply);
    assert_eq!(plan.status, MutationStatus::Missing);
    assert_eq!(plan.steps, MutationSpec::Udmabuf.apply_steps());
    assert!(!layer.manifest_path().exists());
    assert_eq!(fake.apply_calls("udmabuf"), 0);
    assert!(fake.revert_calls().is_empty());

    fake.set_probe(&MutationSpec::Udmabuf, HostProbe::Present);
    let plan = layer.dry_run(&MutationSpec::Udmabuf).expect("present plan");
    assert_eq!(plan.action, PlanAction::AlreadyPresent);
    assert_eq!(plan.status, MutationStatus::Present);

    let autostart = autostart_spec(root.path());
    fake.set_probe(&autostart, HostProbe::Present);
    let plan = layer.dry_run(&autostart).expect("autostart plan");
    assert_eq!(plan.action, PlanAction::WouldApply);
    assert!(plan.message.contains("adopted"), "{}", plan.message);
    assert!(!layer.manifest_path().exists());

    let unsupported = MutationSpec::Whpx;
    fake.set_unsupported(&unsupported);
    let plan = layer.dry_run(&unsupported).expect("unsupported plan");
    assert_eq!(plan.action, PlanAction::Unsupported);
    assert!(plan.message.contains("not supported"), "{}", plan.message);

    let maxmap = MutationSpec::MaxMapCount { target: 1000 };
    layer.apply(&maxmap).expect("apply maxmap");
    fake.set_probe(&maxmap, HostProbe::Owned);
    let autostart_outcome = layer.apply(&autostart).expect("apply autostart");
    assert!(autostart_outcome.changed);
    fake.set_probe(&autostart, HostProbe::Owned);
    fake.clear_calls();
    let before = manifest_raw(&layer);

    let plan = layer.dry_run(&maxmap).expect("already applied");
    assert_eq!(plan.action, PlanAction::AlreadyApplied);
    assert_eq!(plan.status, MutationStatus::Applied);

    let changed = MutationSpec::MaxMapCount { target: 2000 };
    let plan = layer.dry_run(&changed).expect("update plan");
    assert_eq!(plan.action, PlanAction::WouldUpdate);
    assert!(plan.message.contains("parameters"), "{}", plan.message);

    fake.set_probe(&maxmap, HostProbe::Stale(String::from("modified outside")));
    let plan = layer.dry_run(&maxmap).expect("blocked plan");
    assert_eq!(plan.action, PlanAction::BlockedStale);
    assert_eq!(plan.status, MutationStatus::Stale);
    assert_eq!(plan.message, "modified outside");

    fake.set_probe(&autostart, HostProbe::Stale(String::from("entry differs")));
    let plan = layer.dry_run(&autostart).expect("autostart stale plan");
    assert_eq!(plan.action, PlanAction::WouldUpdate);
    assert_eq!(plan.status, MutationStatus::Stale);
    assert!(plan.message.contains("entry differs"), "{}", plan.message);

    assert_eq!(manifest_raw(&layer), before, "dry run never writes");
    assert!(
        fake.calls()
            .iter()
            .all(|call| matches!(call, Call::Probe { .. })),
        "dry run runs probes only"
    );
}

#[test]
fn stale_record_apply_refused_except_autostart_refresh() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let raw = raw_disks("alice");
    layer.apply(&raw).expect("apply raw");
    let before = manifest_raw(&layer);
    fake.set_probe(&raw, HostProbe::Stale(String::from("modified outside")));
    let message = expect_stale(layer.apply(&raw));
    assert_eq!(message, "modified outside");
    assert_eq!(fake.apply_calls(&raw.id()), 1);
    assert_eq!(manifest_raw(&layer), before);

    fake.set_probe(&raw, HostProbe::Present);
    let message = expect_stale(layer.apply(&raw));
    assert!(message.contains("not owned"), "{message}");

    fake.set_probe(&raw, HostProbe::Stale(String::from("modified outside")));
    let message = expect_stale(layer.remove(&raw));
    assert_eq!(message, "modified outside");
    assert!(fake.revert_calls().is_empty());

    let autostart = autostart_spec(root.path());
    layer.apply(&autostart).expect("apply autostart");
    fake.set_probe(&autostart, HostProbe::Stale(String::from("entry differs")));
    let outcome = layer.apply(&autostart).expect("autostart refresh");
    assert!(outcome.changed);
    assert_eq!(outcome.message, "refreshed");
    assert_eq!(fake.apply_calls("autostart"), 2);
}

#[test]
fn unsupported_and_invalid_specs_are_rejected() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);

    let whpx = MutationSpec::Whpx;
    fake.set_unsupported(&whpx);
    let error = layer.apply(&whpx).expect_err("unsupported apply");
    assert!(matches!(error, HostMutationsError::Unsupported { id } if id == "whpx"));
    assert_eq!(fake.apply_calls("whpx"), 0);

    let invalid = MutationSpec::MaxMapCount { target: 0 };
    assert!(matches!(
        layer.apply(&invalid),
        Err(HostMutationsError::InvalidSpec(_))
    ));
    assert!(matches!(
        layer.dry_run(&invalid),
        Err(HostMutationsError::InvalidSpec(_))
    ));
    assert!(matches!(
        layer.remove(&invalid),
        Err(HostMutationsError::InvalidSpec(_))
    ));
    assert!(matches!(
        layer.status_of(&invalid),
        Err(HostMutationsError::InvalidSpec(_))
    ));

    let recorded = MutationSpec::Udmabuf;
    layer.apply(&recorded).expect("apply");
    fake.set_unsupported(&recorded);
    let error = layer.remove(&recorded).expect_err("unsupported remove");
    assert!(matches!(error, HostMutationsError::Unsupported { id } if id == "udmabuf"));
}

#[test]
fn corrupt_manifest_is_rejected_and_never_overwritten() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let corrupt = b"{ this is not valid json";
    std::fs::write(layer.manifest_path(), corrupt).expect("write corrupt manifest");
    let spec = MutationSpec::Udmabuf;

    let error = layer.apply(&spec).expect_err("apply rejects corrupt");
    assert!(matches!(error, HostMutationsError::ManifestInvalid { .. }));
    assert_eq!(std::fs::read(layer.manifest_path()).expect("read"), corrupt);
    assert_eq!(fake.apply_calls("udmabuf"), 0);

    let error = layer.cleanup().expect_err("cleanup rejects corrupt");
    assert!(matches!(error, HostMutationsError::ManifestInvalid { .. }));
    assert_eq!(std::fs::read(layer.manifest_path()).expect("read"), corrupt);

    assert!(matches!(
        layer.cleanup_plan(),
        Err(HostMutationsError::ManifestInvalid { .. })
    ));
    assert!(matches!(
        layer.list(),
        Err(HostMutationsError::ManifestInvalid { .. })
    ));
    assert!(matches!(
        layer.status(),
        Err(HostMutationsError::ManifestInvalid { .. })
    ));
    assert!(matches!(
        layer.status_of(&spec),
        Err(HostMutationsError::ManifestInvalid { .. })
    ));
    assert!(matches!(
        layer.dry_run(&spec),
        Err(HostMutationsError::ManifestInvalid { .. })
    ));
    assert!(matches!(
        layer.remove(&spec),
        Err(HostMutationsError::ManifestInvalid { .. })
    ));
    assert_eq!(std::fs::read(layer.manifest_path()).expect("read"), corrupt);
}

#[test]
fn legacy_autostart_disable_accepts_a_relative_executable() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::Autostart {
        exe: std::path::PathBuf::from("reims-studio.exe"),
        workdir: std::path::PathBuf::from("."),
    };
    fake.set_probe(&spec, HostProbe::Present);
    let outcome = layer.remove(&spec).expect("legacy disable still works");
    assert_eq!(outcome.status, MutationStatus::Missing);
    assert!(outcome.changed);
    assert!(outcome.record.is_none());
    assert_eq!(fake.revert_calls().len(), 1);
    assert!(matches!(
        layer.apply(&spec),
        Err(HostMutationsError::InvalidSpec(_))
    ));
}

#[test]
fn linux_tap_uplink_ownership_survives_stop_and_cleanup_detaches() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let spec = MutationSpec::LinuxTap {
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
    };
    layer.apply(&spec).expect("apply Linux TAP");
    fake.set_probe(&spec, HostProbe::Owned);
    fake.clear_calls();
    let removed = layer.remove(&spec).expect("stop removes TAP");
    assert!(removed.changed);
    let retained = removed.record.expect("uplink ownership retained");
    assert!(matches!(
        retained.spec,
        MutationSpec::LinuxTap {
            create_tap: false,
            attach_uplink: true,
            ..
        }
    ));
    let stored = record(&layer, "linux-tap:tahoe").expect("record kept for uplink");
    assert!(matches!(
        stored.spec,
        MutationSpec::LinuxTap {
            create_tap: false,
            attach_uplink: true,
            ..
        }
    ));
    let reverts = fake.revert_calls();
    assert_eq!(reverts.len(), 1);
    match &reverts[0] {
        Call::Revert {
            spec,
            recorded,
            mode,
            ..
        } => {
            assert!(recorded);
            assert_eq!(*mode, RevertMode::Remove);
            assert!(matches!(
                spec,
                MutationSpec::LinuxTap {
                    create_tap: true,
                    attach_uplink: true,
                    ..
                }
            ));
        }
        other => panic!("expected revert, got {other:?}"),
    }

    // A later start that reuses an existing TAP keeps the old uplink ownership.
    let warm = MutationSpec::LinuxTap {
        vm: String::from("tahoe"),
        tap: String::from("tap-tahoe"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::from("alice"),
        create_tap: false,
        attach_uplink: false,
        bridge_up: false,
        attach_tap: false,
        tap_up: false,
    };
    fake.set_probe(&warm, HostProbe::Owned);
    layer.apply(&warm).expect("warm apply");
    let stored = record(&layer, "linux-tap:tahoe").expect("ownership remains");
    assert!(matches!(
        stored.spec,
        MutationSpec::LinuxTap {
            create_tap: false,
            attach_uplink: true,
            ..
        }
    ));

    // Cleanup on an absent TAP still runs the recorded Cleanup revert so the
    // uplink is detached, then drops the record.
    fake.set_probe(&warm, HostProbe::Absent);
    fake.clear_calls();
    let report = layer.cleanup().expect("cleanup");
    assert_eq!(report.already_absent, 1);
    assert_eq!(report.remaining, 0);
    let reverts = fake.revert_calls();
    assert_eq!(reverts.len(), 1);
    match &reverts[0] {
        Call::Revert {
            spec,
            recorded,
            mode,
            ..
        } => {
            assert!(recorded);
            assert_eq!(*mode, RevertMode::Cleanup);
            assert!(matches!(
                spec,
                MutationSpec::LinuxTap {
                    create_tap: false,
                    attach_uplink: true,
                    ..
                }
            ));
        }
        other => panic!("expected cleanup revert, got {other:?}"),
    }
}

#[test]
fn status_list_and_counts_follow_live_probes() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let udmabuf = MutationSpec::Udmabuf;
    let usb = MutationSpec::UsbUdev;
    let raw = raw_disks("alice");
    layer.apply(&udmabuf).expect("apply udmabuf");
    layer.apply(&usb).expect("apply usb");
    layer.apply(&raw).expect("apply raw");

    fake.set_probe(&udmabuf, HostProbe::Owned);
    fake.set_probe(&usb, HostProbe::Absent);
    fake.set_probe(&raw, HostProbe::Stale(String::from("udev rule changed")));
    fake.fail_revert(&udmabuf, "temporary failure");
    let _ = layer.remove(&udmabuf).expect_err("mark udmabuf failed");

    let status = layer.status().expect("status");
    assert!(status.manifest_present);
    assert_eq!(status.mutations.len(), 3);
    assert_eq!(status.failed, 1);
    assert_eq!(status.missing, 1);
    assert_eq!(status.stale, 1);
    assert_eq!(status.applied, 0);
    assert_eq!(status.present, 0);
    let udmabuf_view = status
        .mutations
        .iter()
        .find(|view| view.id == "udmabuf")
        .expect("udmabuf view");
    assert_eq!(udmabuf_view.status, MutationStatus::Failed);
    assert_eq!(
        udmabuf_view.last_error.as_deref(),
        Some("temporary failure")
    );
    assert!(udmabuf_view.recorded);
    assert!(udmabuf_view.supported);
    assert!(udmabuf_view.applied_at_unix.is_some());
    assert!(udmabuf_view.description.contains("udmabuf"));
    assert_eq!(udmabuf_view.spec, udmabuf);

    let listed = layer.list().expect("list");
    assert_eq!(listed.len(), 3);
    assert_eq!(
        listed
            .iter()
            .find(|view| view.id == "usb")
            .expect("usb view")
            .status,
        MutationStatus::Missing
    );
    assert_eq!(
        listed
            .iter()
            .find(|view| view.id == "raw-disks:alice")
            .expect("raw view")
            .status,
        MutationStatus::Stale
    );

    let present = MutationSpec::KvmGroup {
        user: String::from("alice"),
    };
    fake.set_probe(&present, HostProbe::Present);
    assert_eq!(
        layer.status_of(&present).expect("unowned present"),
        MutationStatus::Present
    );
    assert_eq!(
        layer
            .status_of(&MutationSpec::BridgePrepare)
            .expect("unowned absent"),
        MutationStatus::Missing
    );
}
