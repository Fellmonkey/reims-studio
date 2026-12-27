use super::test_support::{
    Call, FakeRunner, journal, layer, load_manifest, manifest_raw, record, record_ids,
};
use super::{CleanupItemOutcome, HostProbe, MutationSpec, MutationStatus, RevertMode};
use reims_testkit::temp_root;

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
fn host_integration_cleanup_removes_only_manifest_owned_entries() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);

    let raw = MutationSpec::RawDisks {
        user: String::from("alice"),
    };
    let udmabuf = MutationSpec::Udmabuf;
    let maxmap = MutationSpec::MaxMapCount { target: 1000 };
    let usb = MutationSpec::UsbUdev;
    let unowned = MutationSpec::KvmGroup {
        user: String::from("bob"),
    };
    for spec in [&raw, &udmabuf, &maxmap, &usb] {
        layer.apply(spec).expect("apply owned entry");
    }

    fake.set_probe(&raw, HostProbe::Owned);
    fake.set_probe(&udmabuf, HostProbe::Owned);
    fake.set_probe(&maxmap, HostProbe::Stale(String::from("modified outside")));
    fake.set_probe(&usb, HostProbe::Absent);
    fake.set_probe(&unowned, HostProbe::Present);
    fake.clear_calls();

    let before_plan = manifest_raw(&layer);
    let plan = layer.cleanup_plan().expect("cleanup plan");
    let ids: Vec<String> = plan.items.iter().map(|item| item.id.clone()).collect();
    assert_eq!(
        ids,
        vec![
            String::from("usb"),
            String::from("vm.max_map_count"),
            String::from("udmabuf"),
            String::from("raw-disks:alice"),
        ],
        "cleanup is planned in reverse manifest order"
    );
    assert_eq!(plan.removable, 3);
    assert_eq!(plan.skipped, 1);
    let stale_item = plan
        .items
        .iter()
        .find(|item| item.id == "vm.max_map_count")
        .expect("stale item");
    assert!(!stale_item.will_remove);
    assert!(!stale_item.steps.iter().any(|step| step.contains("rm ")));
    assert_eq!(stale_item.note.as_deref(), Some("modified outside"));
    assert_eq!(stale_item.status, MutationStatus::Stale);
    let owned_item = plan
        .items
        .iter()
        .find(|item| item.id == "udmabuf")
        .expect("owned item");
    assert!(owned_item.will_remove);
    assert_eq!(owned_item.status, MutationStatus::Applied);
    assert_eq!(owned_item.steps, udmabuf.remove_steps());
    assert_eq!(manifest_raw(&layer), before_plan, "plan writes nothing");
    assert!(
        fake.calls()
            .iter()
            .all(|call| matches!(call, Call::Probe { .. })),
        "plan runs probes only"
    );

    fake.clear_calls();
    let report = layer.cleanup().expect("cleanup");
    let result_ids: Vec<String> = report
        .results
        .iter()
        .map(|result| result.item.id.clone())
        .collect();
    assert_eq!(result_ids, ids);
    assert_eq!(report.results[0].outcome, CleanupItemOutcome::AlreadyAbsent);
    assert_eq!(report.results[1].outcome, CleanupItemOutcome::Skipped);
    assert_eq!(report.results[1].detail, "modified outside");
    assert_eq!(report.results[2].outcome, CleanupItemOutcome::Removed);
    assert_eq!(report.results[3].outcome, CleanupItemOutcome::Removed);
    assert_eq!(report.removed, 2);
    assert_eq!(report.already_absent, 1);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.failed, 0);
    assert_eq!(report.remaining, 1);

    let reverts = reverts(&fake.calls());
    assert_eq!(
        reverts,
        vec![
            (String::from("usb"), true, RevertMode::Cleanup),
            (String::from("udmabuf"), true, RevertMode::Cleanup),
            (String::from("raw-disks:alice"), true, RevertMode::Cleanup),
        ],
        "owned entries and absent residuals are reverted, skipped entries never"
    );
    assert!(
        !fake
            .calls()
            .iter()
            .any(|call| matches!(call, Call::Apply { id, .. } if id == "kvm:bob")),
        "unowned entries are never touched"
    );

    assert_eq!(record_ids(&layer), vec![String::from("vm.max_map_count")]);
    assert!(record(&layer, "udmabuf").is_none());
    assert!(record(&layer, "raw-disks:alice").is_none());
    assert!(record(&layer, "usb").is_none());
    let stale = record(&layer, "vm.max_map_count").expect("stale entry kept");
    assert_eq!(stale.last_error, None);
    let events = journal(&layer);
    let cleanup_ids: Vec<String> = events
        .iter()
        .filter(|event| event.action == "cleanup")
        .map(|event| event.id.clone())
        .collect();
    assert_eq!(
        cleanup_ids,
        vec![
            String::from("usb"),
            String::from("udmabuf"),
            String::from("raw-disks:alice"),
        ]
    );
    assert!(
        events
            .iter()
            .filter(|event| event.action == "cleanup")
            .all(|event| event.ok)
    );
    assert_eq!(load_manifest(&layer).mutations.len(), 1);
}

#[test]
fn cleanup_failure_keeps_entry_and_retry_succeeds() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let udmabuf = MutationSpec::Udmabuf;
    let usb = MutationSpec::UsbUdev;
    // Apply usb first so reverse-order cleanup processes udmabuf (the failing
    // entry) first and must continue to usb afterwards.
    layer.apply(&usb).expect("apply usb");
    layer.apply(&udmabuf).expect("apply udmabuf");
    fake.set_probe(&udmabuf, HostProbe::Owned);
    fake.set_probe(&usb, HostProbe::Owned);
    fake.fail_revert(&udmabuf, "boom");
    fake.clear_calls();

    let report = layer.cleanup().expect("first cleanup");
    assert_eq!(report.results.len(), 2);
    assert_eq!(report.results[0].item.id, "udmabuf");
    assert_eq!(report.results[0].outcome, CleanupItemOutcome::Failed);
    assert_eq!(report.results[0].detail, "boom");
    assert_eq!(report.results[1].item.id, "usb");
    assert_eq!(report.results[1].outcome, CleanupItemOutcome::Removed);
    assert_eq!(report.removed, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(report.remaining, 1);

    let kept = record(&layer, "udmabuf").expect("failed entry kept");
    assert_eq!(kept.last_error.as_deref(), Some("boom"));
    assert_eq!(
        layer.status_of(&udmabuf).expect("status"),
        MutationStatus::Failed
    );
    let failed_event = journal(&layer)
        .into_iter()
        .rev()
        .find(|event| event.id == "udmabuf" && event.action == "cleanup")
        .expect("failed cleanup journal event");
    assert!(!failed_event.ok);
    assert_eq!(failed_event.detail, "boom");

    let retry = layer.cleanup().expect("retry cleanup");
    assert_eq!(retry.results.len(), 1);
    assert_eq!(retry.results[0].item.id, "udmabuf");
    assert_eq!(retry.results[0].outcome, CleanupItemOutcome::Removed);
    assert_eq!(retry.removed, 1);
    assert_eq!(retry.failed, 0);
    assert_eq!(retry.remaining, 0);
    assert!(record(&layer, "udmabuf").is_none());
    assert!(record(&layer, "usb").is_none());
}

#[test]
fn cleanup_reverts_residual_owned_state_when_probe_reports_absent() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let raw = MutationSpec::RawDisks {
        user: String::from("alice"),
    };
    layer.apply(&raw).expect("apply raw");
    fake.set_probe(&raw, HostProbe::Absent);
    fake.clear_calls();

    let report = layer.cleanup().expect("cleanup");
    assert_eq!(report.already_absent, 1);
    assert_eq!(report.failed, 0);
    assert_eq!(report.remaining, 0);
    assert_eq!(
        reverts(&fake.calls()),
        vec![(raw.id(), true, RevertMode::Cleanup)],
        "an absent primary probe still reverts residual owned state"
    );
    assert!(record(&layer, &raw.id()).is_none());

    // A residual cleanup failure keeps the record for a later retry.
    layer.apply(&raw).expect("re-apply raw");
    fake.set_probe(&raw, HostProbe::Absent);
    fake.fail_revert(&raw, "residual gpasswd failed");
    let failed = layer.cleanup().expect("failed cleanup persists");
    assert_eq!(failed.failed, 1);
    assert_eq!(failed.remaining, 1);
    let stored = record(&layer, &raw.id()).expect("failed entry kept");
    assert_eq!(
        stored.last_error.as_deref(),
        Some("residual gpasswd failed")
    );
}

#[test]
fn cleanup_skips_unsupported_and_present_entries_without_revert() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let whpx = MutationSpec::Whpx;
    let kvm = MutationSpec::KvmGroup {
        user: String::from("alice"),
    };
    layer.apply(&whpx).expect("apply whpx");
    layer.apply(&kvm).expect("apply kvm");
    fake.set_probe(&whpx, HostProbe::Owned);
    fake.set_probe(&kvm, HostProbe::Present);
    fake.set_unsupported(&whpx);
    fake.clear_calls();

    let plan = layer.cleanup_plan().expect("plan");
    assert_eq!(plan.items.len(), 2);
    assert_eq!(plan.removable, 0);
    assert_eq!(plan.skipped, 2);
    let unsupported_item = plan
        .items
        .iter()
        .find(|item| item.id == "whpx")
        .expect("whpx item");
    assert!(!unsupported_item.supported);
    assert!(!unsupported_item.will_remove);
    assert!(
        unsupported_item
            .note
            .as_deref()
            .is_some_and(|note| note.contains("another host platform"))
    );
    let present_item = plan
        .items
        .iter()
        .find(|item| item.id == "kvm:alice")
        .expect("kvm item");
    assert!(present_item.supported);
    assert!(!present_item.will_remove);
    assert_eq!(present_item.status, MutationStatus::Stale);
    assert!(
        present_item
            .note
            .as_deref()
            .is_some_and(|note| note.contains("not owned"))
    );

    let report = layer.cleanup().expect("cleanup");
    assert_eq!(report.results.len(), 2);
    assert!(
        report
            .results
            .iter()
            .all(|result| result.outcome == CleanupItemOutcome::Skipped)
    );
    assert_eq!(report.skipped, 2);
    assert_eq!(report.removed, 0);
    assert_eq!(report.failed, 0);
    assert_eq!(report.remaining, 2);
    assert!(reverts(&fake.calls()).is_empty());
    assert_eq!(record_ids(&layer).len(), 2);
}

#[test]
fn cleanup_processes_entries_in_reverse_order() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let whpx = MutationSpec::Whpx;
    let udmabuf = MutationSpec::Udmabuf;
    let raw = MutationSpec::RawDisks {
        user: String::from("alice"),
    };
    for spec in [&whpx, &udmabuf, &raw] {
        layer.apply(spec).expect("apply");
        fake.set_probe(spec, HostProbe::Owned);
    }
    fake.clear_calls();

    let report = layer.cleanup().expect("cleanup");
    let result_ids: Vec<String> = report
        .results
        .iter()
        .map(|result| result.item.id.clone())
        .collect();
    assert_eq!(
        result_ids,
        vec![
            String::from("raw-disks:alice"),
            String::from("udmabuf"),
            String::from("whpx"),
        ]
    );
    let revert_ids: Vec<String> = reverts(&fake.calls())
        .into_iter()
        .map(|(id, recorded, mode)| {
            assert!(recorded);
            assert_eq!(mode, RevertMode::Cleanup);
            id
        })
        .collect();
    assert_eq!(revert_ids, result_ids);
    assert_eq!(report.removed, 3);
    assert_eq!(report.remaining, 0);
    assert!(record_ids(&layer).is_empty());
    let cleanup_ids: Vec<String> = journal(&layer)
        .into_iter()
        .filter(|event| event.action == "cleanup")
        .map(|event| event.id)
        .collect();
    assert_eq!(cleanup_ids, result_ids);
}

#[test]
fn cleanup_on_missing_manifest_is_empty_and_writes_nothing() {
    let root = temp_root();
    let fake = FakeRunner::new();
    let layer = layer(root.path(), &fake);
    let plan = layer.cleanup_plan().expect("plan");
    assert!(plan.items.is_empty());
    assert_eq!(plan.removable, 0);
    assert_eq!(plan.skipped, 0);
    assert_eq!(plan.manifest_path, layer.manifest_path());
    let report = layer.cleanup().expect("cleanup");
    assert!(report.results.is_empty());
    assert_eq!(report.removed, 0);
    assert_eq!(report.already_absent, 0);
    assert_eq!(report.skipped, 0);
    assert_eq!(report.failed, 0);
    assert_eq!(report.remaining, 0);
    assert!(!layer.manifest_path().exists());
    assert!(fake.calls().is_empty());
}
