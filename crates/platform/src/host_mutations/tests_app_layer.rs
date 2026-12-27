use reims_testkit::temp_root;

use super::test_support::layer as make_layer;
use super::test_support::{Call, FakeRunner, expect_stale, journal, manifest_raw, record};
use super::{
    CleanupItemOutcome, HostMutationsError, HostProbe, HostRunner, LocalRunner, MutationSpec,
    MutationStatus, PlanAction, RevertMode,
};

fn shortcut(root: &std::path::Path) -> MutationSpec {
    MutationSpec::AppShortcut {
        bundle_id: String::from("com.apple.Safari"),
        app_name: String::from("Safari"),
        launcher_exe: root.join("reims-studio.exe"),
        icon_path: root.join("app.png"),
        install_icon: true,
    }
}

fn associations(root: &std::path::Path) -> MutationSpec {
    MutationSpec::AppFileAssociations {
        launcher_exe: root.join("reims-studio.exe"),
        install_args: vec![String::from("--install-app")],
    }
}

fn reverts(calls: &[Call]) -> Vec<(String, bool, RevertMode)> {
    calls
        .iter()
        .filter_map(|call| match call {
            Call::Revert {
                id, recorded, mode, ..
            } => Some((id.clone(), *recorded, *mode)),
            _ => None,
        })
        .collect()
}

#[test]
fn app_shortcut_apply_is_recorded_idempotent_and_reapplies_after_missing() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = make_layer(root.path(), &fake);
    let spec = shortcut(root.path());
    let first = layer.apply(&spec).expect("apply shortcut");
    assert_eq!(first.status, MutationStatus::Applied);
    assert!(first.changed);
    assert_eq!(fake.apply_calls("app-shortcut:com.apple.Safari"), 1);
    let stored = record(&layer, "app-shortcut:com.apple.Safari").expect("stored shortcut");
    assert_eq!(stored.spec, spec);
    fake.set_probe(&spec, HostProbe::Owned);
    assert_eq!(
        layer.status_of(&spec).expect("status"),
        MutationStatus::Applied
    );
    let before = manifest_raw(&layer);
    let second = layer.apply(&spec).expect("second apply");
    assert_eq!(second.status, MutationStatus::Applied);
    assert!(!second.changed);
    assert_eq!(second.message, "already applied");
    assert_eq!(fake.apply_calls("app-shortcut:com.apple.Safari"), 1);
    assert_eq!(manifest_raw(&layer), before);

    fake.set_probe(&spec, HostProbe::Absent);
    let third = layer.apply(&spec).expect("re-apply missing");
    assert_eq!(third.message, "re-applied");
    assert_eq!(fake.apply_calls("app-shortcut:com.apple.Safari"), 2);
    let plan = layer.dry_run(&spec).expect("dry run");
    assert_eq!(plan.id, "app-shortcut:com.apple.Safari");
    assert_eq!(plan.kind, "app-shortcut");
    assert_eq!(plan.action, PlanAction::WouldApply);
}

#[test]
fn app_associations_update_records_the_new_spec_and_refuses_unowned_targets() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = make_layer(root.path(), &fake);
    let first_spec = associations(root.path());
    let outcome = layer.apply(&first_spec).expect("apply associations");
    assert_eq!(outcome.status, MutationStatus::Applied);
    assert_eq!(outcome.message, "applied");
    let stored = record(&layer, "app-file-associations").expect("stored associations");
    assert_eq!(stored.spec, first_spec);

    fake.set_probe(&first_spec, HostProbe::Owned);
    let updated_spec = MutationSpec::AppFileAssociations {
        launcher_exe: root.path().join("reims-studio.exe"),
        install_args: vec![String::from("--install-app"), String::from("--quiet")],
    };
    let plan = layer.dry_run(&updated_spec).expect("dry run update");
    assert_eq!(plan.action, PlanAction::WouldUpdate);
    let updated = layer.apply(&updated_spec).expect("update associations");
    assert_eq!(updated.message, "updated");
    assert_eq!(fake.apply_calls("app-file-associations"), 2);
    let stored = record(&layer, "app-file-associations").expect("updated record");
    assert_eq!(stored.spec, updated_spec);

    fake.set_probe(&updated_spec, HostProbe::Present);
    let error = layer
        .apply(&updated_spec)
        .expect_err("owned but present is stale");
    assert!(
        matches!(error, HostMutationsError::Stale { .. }),
        "{error:?}"
    );

    let fresh_root = temp_root();
    let fresh_fake = FakeRunner::new();
    let fresh = make_layer(fresh_root.path(), &fresh_fake);
    let unowned = associations(fresh_root.path());
    fresh_fake.set_probe(&unowned, HostProbe::Present);
    let outcome = fresh
        .apply(&unowned)
        .expect("unowned present returns status");
    assert_eq!(outcome.status, MutationStatus::Present);
    assert!(!outcome.changed);
    assert!(
        outcome.message.contains("not managed"),
        "{}",
        outcome.message
    );
    assert!(outcome.record.is_none());
    assert_eq!(fresh_fake.apply_calls("app-file-associations"), 0);
    assert!(!fresh.manifest_path().exists());
}

#[test]
fn stale_recorded_app_mutations_refuse_apply_remove_and_cleanup() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = make_layer(root.path(), &fake);
    let shortcut_spec = shortcut(root.path());
    let associations_spec = associations(root.path());
    layer.apply(&shortcut_spec).expect("apply shortcut");
    layer.apply(&associations_spec).expect("apply associations");

    fake.set_probe(
        &shortcut_spec,
        HostProbe::Stale(String::from("shortcut edited")),
    );
    fake.set_probe(&associations_spec, HostProbe::Present);
    let message = expect_stale(layer.apply(&shortcut_spec));
    assert_eq!(message, "shortcut edited");
    let message = expect_stale(layer.remove(&shortcut_spec));
    assert_eq!(message, "shortcut edited");
    let message = expect_stale(layer.remove(&associations_spec));
    assert!(message.contains("not owned"), "{message}");

    let plan = layer.cleanup_plan().expect("cleanup plan");
    let ids: Vec<&str> = plan.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["app-file-associations", "app-shortcut:com.apple.Safari"]
    );
    assert_eq!(plan.removable, 0);
    assert_eq!(plan.skipped, 2);
    assert!(plan.items.iter().all(|item| !item.will_remove));
    assert_eq!(
        plan.items[0].note.as_deref(),
        Some("target is present but not owned by the recorded mutation")
    );
    assert_eq!(plan.items[1].note.as_deref(), Some("shortcut edited"));

    fake.clear_calls();
    let report = layer.cleanup().expect("cleanup skips stale/present");
    assert_eq!(report.removed, 0);
    assert_eq!(report.skipped, 2);
    assert_eq!(report.remaining, 2);
    assert!(
        report
            .results
            .iter()
            .all(|result| result.outcome == CleanupItemOutcome::Skipped)
    );
    assert!(reverts(&fake.calls()).is_empty());
    assert!(record(&layer, "app-shortcut:com.apple.Safari").is_some());
    assert!(record(&layer, "app-file-associations").is_some());
}

#[test]
fn cleanup_removes_owned_app_shortcut_and_associations_in_reverse_order() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = make_layer(root.path(), &fake);
    let shortcut_spec = shortcut(root.path());
    let associations_spec = associations(root.path());
    let udmabuf = MutationSpec::Udmabuf;
    for spec in [&shortcut_spec, &associations_spec, &udmabuf] {
        layer.apply(spec).expect("apply owned entry");
    }
    for spec in [&shortcut_spec, &associations_spec, &udmabuf] {
        fake.set_probe(spec, HostProbe::Owned);
    }
    fake.clear_calls();
    let plan = layer.cleanup_plan().expect("cleanup plan");
    let ids: Vec<&str> = plan.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "udmabuf",
            "app-file-associations",
            "app-shortcut:com.apple.Safari"
        ]
    );
    assert_eq!(plan.removable, 3);
    assert_eq!(plan.skipped, 0);
    for item in &plan.items {
        assert!(item.will_remove);
        assert!(!item.steps.is_empty(), "{}", item.id);
    }

    let report = layer.cleanup().expect("cleanup");
    assert_eq!(report.removed, 3);
    assert_eq!(report.remaining, 0);
    assert_eq!(
        reverts(&fake.calls()),
        vec![
            (String::from("udmabuf"), true, RevertMode::Cleanup),
            (
                String::from("app-file-associations"),
                true,
                RevertMode::Cleanup
            ),
            (
                String::from("app-shortcut:com.apple.Safari"),
                true,
                RevertMode::Cleanup
            ),
        ]
    );
    assert!(record(&layer, "app-shortcut:com.apple.Safari").is_none());
    assert!(record(&layer, "app-file-associations").is_none());
    let cleanup_events: Vec<String> = journal(&layer)
        .into_iter()
        .filter(|event| event.action == "cleanup")
        .map(|event| event.id)
        .collect();
    assert_eq!(
        cleanup_events,
        vec![
            "udmabuf",
            "app-file-associations",
            "app-shortcut:com.apple.Safari"
        ]
    );
}

#[test]
fn failed_app_apply_rolls_back_without_recording_an_entry() {
    for (root_spec, id) in [
        (
            shortcut as fn(&std::path::Path) -> MutationSpec,
            "app-shortcut:com.apple.Safari",
        ),
        (associations, "app-file-associations"),
    ] {
        let root = temp_root();
        let fake = FakeRunner::new();
        let layer = make_layer(root.path(), &fake);
        let spec = root_spec(root.path());
        fake.fail_apply(&spec, "backend exploded");
        let error = layer.apply(&spec).expect_err("apply fails");
        assert!(
            matches!(&error, HostMutationsError::Backend { id: error_id, message } if error_id == id && message == "backend exploded"),
            "{error:?}"
        );
        let revert_calls = reverts(&fake.calls());
        assert_eq!(
            revert_calls,
            vec![(String::from(id), false, RevertMode::Remove)]
        );
        assert!(record(&layer, id).is_none());
        let last = journal(&layer).pop().expect("journal entry");
        assert_eq!(last.action, "apply");
        assert!(!last.ok);
    }
}

#[test]
fn local_runner_supports_app_integration_and_rejects_foreign_paths() {
    let root = temp_root();
    let runner = LocalRunner::new();
    let local_shortcut = shortcut(root.path());
    let local_associations = associations(root.path());
    let supported = cfg!(windows) || cfg!(target_os = "linux");
    assert_eq!(runner.supports(&local_shortcut), supported);
    assert_eq!(runner.supports(&local_associations), supported);

    let foreign_text = if cfg!(windows) {
        std::path::PathBuf::from("/home/a/Reims Studio/reims-studio")
    } else {
        std::path::PathBuf::from(r"C:\Users\A\Reims Studio\reims-studio.exe")
    };
    let foreign_shortcut = MutationSpec::AppShortcut {
        bundle_id: String::from("com.apple.Safari"),
        app_name: String::from("Safari"),
        launcher_exe: foreign_text.clone(),
        icon_path: root.path().join("app.png"),
        install_icon: false,
    };
    let foreign_associations = MutationSpec::AppFileAssociations {
        launcher_exe: foreign_text.clone(),
        install_args: vec![String::from("--install-app")],
    };
    assert!(!runner.supports(&foreign_shortcut));
    assert!(!runner.supports(&foreign_associations));
    assert_eq!(runner.probe(&foreign_shortcut, None), HostProbe::Absent);
    let error = runner
        .apply(&foreign_shortcut)
        .expect_err("unsupported apply");
    assert!(error.to_string().contains("not supported"), "{error}");

    let _ = &foreign_text;
    let invalid = MutationSpec::AppFileAssociations {
        launcher_exe: root.path().join("reims-studio.exe"),
        install_args: vec![String::from("bad\narg")],
    };
    if supported {
        let error = runner.apply(&invalid).expect_err("invalid spec rejected");
        assert!(error.to_string().contains("control"), "{error}");
    }
}
