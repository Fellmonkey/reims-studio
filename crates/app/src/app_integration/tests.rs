//! Unit tests for the app-layer host integration: launcher resolution,
//! shortcut spec builders, status mapping and orchestration over a fake
//! host runner.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use reims_platform::host_mutations::{
    HostMutations, HostProbe, HostRunner, MutationPlan, MutationSpec, MutationStatus, PlanAction,
    RunnerError, RunnerEvidence,
};

use super::installer::resolve_installer_path_from;
use super::*;
use crate::apps_registry::{AppRecord, AppSource, AppsRegistry, REGISTRY_SCHEMA_VERSION};
use crate::state::InstallKind;

struct FakeRunner {
    probes: Mutex<HashMap<String, HostProbe>>,
    supported: bool,
    applied: Mutex<Vec<String>>,
    reverted: Mutex<Vec<String>>,
}

impl FakeRunner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            probes: Mutex::new(HashMap::new()),
            supported: true,
            applied: Mutex::new(Vec::new()),
            reverted: Mutex::new(Vec::new()),
        })
    }

    fn set_probe(&self, id: &str, probe: HostProbe) {
        self.probes
            .lock()
            .expect("probes lock")
            .insert(id.to_owned(), probe);
    }

    fn applied(&self) -> Vec<String> {
        self.applied.lock().expect("applied lock").clone()
    }

    fn reverted(&self) -> Vec<String> {
        self.reverted.lock().expect("reverted lock").clone()
    }
}

impl HostRunner for FakeRunner {
    fn supports(&self, _spec: &MutationSpec) -> bool {
        self.supported
    }

    fn probe(
        &self,
        spec: &MutationSpec,
        _record: Option<&reims_platform::host_mutations::HostMutationRecord>,
    ) -> HostProbe {
        self.probes
            .lock()
            .expect("probes lock")
            .get(&spec.id())
            .cloned()
            .unwrap_or(HostProbe::Absent)
    }

    fn apply(&self, spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
        self.applied.lock().expect("applied lock").push(spec.id());
        Ok(RunnerEvidence {
            fingerprint: Some(format!("fp:{}", spec.id())),
            previous: None,
        })
    }

    fn revert(
        &self,
        spec: &MutationSpec,
        _record: Option<&reims_platform::host_mutations::HostMutationRecord>,
        _mode: reims_platform::host_mutations::RevertMode,
    ) -> Result<(), RunnerError> {
        self.reverted.lock().expect("reverted lock").push(spec.id());
        self.probes
            .lock()
            .expect("probes lock")
            .insert(spec.id(), HostProbe::Absent);
        Ok(())
    }
}

fn layer(root: &Path, runner: &Arc<FakeRunner>) -> HostMutations {
    let dynamic: Arc<dyn HostRunner> = runner.clone();
    HostMutations::with_runner(root, dynamic)
}

fn seed_registry(root: &Path, vm: &str, apps: &[(&str, &str)]) {
    let registry = AppsRegistry {
        schema_version: REGISTRY_SCHEMA_VERSION,
        updated_at_ms: 1,
        guest_arch: String::from("x86_64"),
        apps: apps
            .iter()
            .map(|(bundle, name)| AppRecord {
                bundle: (*bundle).to_owned(),
                name: (*name).to_owned(),
                path: format!("/Applications/{name}.app"),
                version: None,
                arch: vec![String::from("x86_64")],
                icon: None,
                source: AppSource::Listed,
                managed: false,
                installed_at_ms: None,
            })
            .collect(),
    };
    registry.save(root, vm).expect("seed registry");
}

fn plan(action: PlanAction, status: MutationStatus, message: &str) -> MutationPlan {
    MutationPlan {
        id: String::from("id"),
        kind: String::from("kind"),
        target: String::from("target"),
        status,
        action,
        steps: Vec::new(),
        message: message.to_owned(),
    }
}

#[test]
fn launcher_resolution_prefers_wrapper_then_appimage_and_ignores_env_on_windows() {
    let wrapper = OsStr::new("/nix/store/abc/bin/reims-studio");
    let appimage = OsStr::new("/home/u/Reims.AppImage");
    let inner = || Ok(PathBuf::from("/tmp/.mount/usr/bin/reims-studio"));
    assert_eq!(
        launcher_exe_from(false, Some(wrapper), Some(appimage), inner).expect("wrapper wins"),
        PathBuf::from("/nix/store/abc/bin/reims-studio")
    );
    assert_eq!(
        launcher_exe_from(false, Some(OsStr::new("")), Some(appimage), inner)
            .expect("empty wrapper ignored"),
        PathBuf::from("/home/u/Reims.AppImage")
    );
    assert_eq!(
        launcher_exe_from(false, None, None, inner).expect("current exe fallback"),
        PathBuf::from("/tmp/.mount/usr/bin/reims-studio")
    );
    let windows_exe = || Ok(PathBuf::from(r"C:\Reims Studio\reims-studio.exe"));
    assert_eq!(
        launcher_exe_from(true, Some(wrapper), Some(appimage), windows_exe)
            .expect("Windows ignores Linux overrides"),
        PathBuf::from(r"C:\Reims Studio\reims-studio.exe")
    );
}

#[test]
fn launcher_resolution_validates_absolute_utf8_and_control_free_paths() {
    let current = || Ok(PathBuf::from("/opt/reims/reims-studio"));
    assert!(
        launcher_exe_from(false, Some(OsStr::new("relative/bin")), None, current).is_err(),
        "relative wrapper is refused"
    );
    assert!(
        launcher_exe_from(false, None, Some(OsStr::new("/tmp/bad\nname")), current).is_err(),
        "control characters are refused"
    );
    assert!(
        launcher_exe_from(false, Some(OsStr::new("/tmp/a/../b")), None, current).is_err(),
        "parent traversal is refused"
    );
    let relative_exe = || Ok(PathBuf::from("reims-studio"));
    assert!(launcher_exe_from(false, None, None, relative_exe).is_err());
    let unix_path_on_windows = || Ok(PathBuf::from("/opt/reims/reims-studio"));
    assert!(
        launcher_exe_from(true, None, None, unix_path_on_windows).is_err(),
        "Windows requires a drive or UNC absolute path"
    );
    let long = format!("/{}/reims-studio", "a".repeat(MAX_PATH_BYTES));
    assert!(
        launcher_exe_from(false, None, Some(OsStr::new(&long)), current).is_err(),
        "over-long paths are refused"
    );
}

#[test]
fn shortcut_specs_pick_platform_icons_and_reject_unsafe_inputs() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm = "vm";
    let png = format!("a{}", "0".repeat(63));
    let icon_key = format!("app-icons/{png}.png");
    let runtime_dir = apps_registry::runtime_icon_dir(root, vm);
    std::fs::create_dir_all(&runtime_dir).expect("runtime icons dir");
    std::fs::write(runtime_dir.join(format!("{png}.png")), b"png").expect("png cache");
    let ico_path = apps_registry::icons::engine_icon_dir(root, vm).join("com.example.Foo.ico");
    std::fs::create_dir_all(ico_path.parent().expect("icon parent")).expect("engine icons dir");
    std::fs::write(&ico_path, b"ico").expect("ico cache");
    let launcher = root.join("reims-studio");
    let windows = shortcut_spec_for_platform(
        root,
        vm,
        "com.example.Foo",
        "Foo",
        Some(&icon_key),
        &launcher,
        ShortcutPlatform::Windows,
    )
    .expect("windows spec");
    match windows {
        MutationSpec::AppShortcut {
            icon_path,
            install_icon,
            launcher_exe,
            ..
        } => {
            assert_eq!(icon_path, ico_path);
            assert!(!install_icon);
            assert_eq!(launcher_exe, launcher);
        }
        other => panic!("expected shortcut spec, got {other:?}"),
    }
    let linux = shortcut_spec_for_platform(
        root,
        vm,
        "com.example.Foo",
        "Foo",
        Some(&icon_key),
        &launcher,
        ShortcutPlatform::Linux,
    )
    .expect("linux spec");
    match linux {
        MutationSpec::AppShortcut {
            icon_path,
            install_icon,
            ..
        } => {
            assert_eq!(icon_path, runtime_dir.join(format!("{png}.png")));
            assert!(install_icon);
        }
        other => panic!("expected shortcut spec, got {other:?}"),
    }
    let linux_no_icon = shortcut_spec_for_platform(
        root,
        vm,
        "com.example.Foo",
        "Foo",
        Some("app-icons/0000000000000000000000000000000000000000000000000000000000000000.png"),
        &launcher,
        ShortcutPlatform::Linux,
    )
    .expect("linux no-icon spec");
    match linux_no_icon {
        MutationSpec::AppShortcut {
            icon_path,
            install_icon,
            ..
        } => {
            assert_eq!(icon_path, ico_path);
            assert!(!install_icon);
        }
        other => panic!("expected shortcut spec, got {other:?}"),
    }
    for bundle in [
        "",
        "safari",
        "com..example",
        "com.example.app",
        "com.example.Foo.app",
        "com/example/Foo",
        ".com.example",
        "-com.example",
    ] {
        assert!(
            shortcut_spec_for_platform(
                root,
                vm,
                bundle,
                "Foo",
                None,
                &launcher,
                ShortcutPlatform::Windows
            )
            .is_err(),
            "{bundle:?} must be rejected"
        );
    }
    assert!(
        shortcut_spec_for_platform(
            root,
            vm,
            "com.example.Foo",
            "   ",
            None,
            &launcher,
            ShortcutPlatform::Linux
        )
        .is_err()
    );
    assert_eq!(
        associations_spec(&launcher),
        MutationSpec::AppFileAssociations {
            launcher_exe: launcher.clone(),
            install_args: vec![String::from("--install-app")],
        }
    );
    assert!(shortcut_spec(root, vm, "com.example.Foo", "Foo", None, &launcher).is_ok());
}

#[test]
fn row_and_overall_mapping_cover_every_action_and_state() {
    let mut cases = vec![
        (
            PlanAction::Unsupported,
            MutationStatus::Missing,
            false,
            IntegrationState::Unsupported,
        ),
        (
            PlanAction::AlreadyApplied,
            MutationStatus::Applied,
            true,
            IntegrationState::Active,
        ),
        (
            PlanAction::WouldApply,
            MutationStatus::Missing,
            false,
            IntegrationState::Off,
        ),
        (
            PlanAction::WouldApply,
            MutationStatus::Missing,
            true,
            IntegrationState::NeedsRepair,
        ),
        (
            PlanAction::WouldUpdate,
            MutationStatus::Applied,
            true,
            IntegrationState::NeedsRepair,
        ),
        (
            PlanAction::AlreadyPresent,
            MutationStatus::Present,
            false,
            IntegrationState::Conflict,
        ),
        (
            PlanAction::BlockedStale,
            MutationStatus::Stale,
            true,
            IntegrationState::Conflict,
        ),
    ];
    for (action, status, recorded, expected) in cases.drain(..) {
        let mapped = row_state(recorded, &plan(action, status, "detail"));
        assert_eq!(mapped.state, expected, "{action:?}");
        assert_eq!(mapped.recorded, recorded);
        assert_eq!(mapped.message, "detail");
    }
    let failed = row_state(
        true,
        &plan(PlanAction::AlreadyApplied, MutationStatus::Failed, "boom"),
    );
    assert_eq!(failed.state, IntegrationState::Failed);

    let row = |bundle: &str, state: IntegrationState| AppShortcutRow {
        bundle: bundle.to_owned(),
        name: bundle.to_owned(),
        installed: true,
        row: IntegrationRow {
            state,
            message: String::new(),
            recorded: matches!(
                state,
                IntegrationState::Active
                    | IntegrationState::NeedsRepair
                    | IntegrationState::Conflict
                    | IntegrationState::Failed
            ),
        },
    };
    let assoc = |state: IntegrationState| IntegrationRow {
        state,
        message: String::new(),
        recorded: false,
    };
    assert_eq!(
        overall_state(false, &[], &assoc(IntegrationState::Off)),
        OverallState::Unavailable
    );
    assert_eq!(
        overall_state(
            true,
            &[row("a", IntegrationState::Off)],
            &assoc(IntegrationState::Off)
        ),
        OverallState::None
    );
    assert_eq!(
        overall_state(
            true,
            &[
                row("a", IntegrationState::Active),
                row("b", IntegrationState::Active)
            ],
            &assoc(IntegrationState::Active)
        ),
        OverallState::Active { count: 3 }
    );
    assert_eq!(
        overall_state(
            true,
            &[row("a", IntegrationState::Conflict)],
            &assoc(IntegrationState::Active)
        ),
        OverallState::NeedsRepair
    );
    assert_eq!(
        overall_state(
            true,
            &[row("a", IntegrationState::NeedsRepair)],
            &assoc(IntegrationState::Failed)
        ),
        OverallState::Failed
    );
}

#[test]
fn actions_track_ownership_repair_and_manifest_only_cleanup() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm = "vm";
    let runner = FakeRunner::new();
    let host = layer(root, &runner);
    let launcher = root.join("reims-studio");
    let moved_launcher = root.join("moved").join("reims-studio");
    seed_registry(root, vm, &[("com.example.Foo", "Foo")]);

    let initial = load_summary_with(&host, root, vm, &launcher).expect("summary");
    assert_eq!(initial.overall, OverallState::None);
    assert_eq!(initial.apps.len(), 1);
    assert_eq!(initial.apps[0].row.state, IntegrationState::Off);
    assert_eq!(initial.associations.state, IntegrationState::Off);
    assert_eq!(initial.removable, 0);
    assert!(!initial.repairable);

    let applied =
        apply_app_shortcut_with(&host, root, vm, "com.example.Foo", &launcher).expect("apply Foo");
    assert_eq!(applied.succeeded, 1);
    assert_eq!(applied.changed, 1);
    assert_eq!(runner.applied(), vec!["app-shortcut:com.example.Foo"]);
    runner.set_probe("app-shortcut:com.example.Foo", HostProbe::Owned);
    let applied_assoc = apply_associations_with(&host, &launcher).expect("apply associations");
    assert_eq!(applied_assoc.changed, 1);
    runner.set_probe("app-file-associations", HostProbe::Owned);

    let active = load_summary_with(&host, root, vm, &launcher).expect("summary");
    assert_eq!(active.overall, OverallState::Active { count: 2 });
    assert_eq!(active.apps[0].row.state, IntegrationState::Active);
    assert_eq!(active.associations.state, IntegrationState::Active);
    assert_eq!(active.removable, 2);
    assert!(!active.repairable);

    let moved = load_summary_with(&host, root, vm, &moved_launcher).expect("moved summary");
    assert_eq!(moved.overall, OverallState::NeedsRepair);
    assert_eq!(moved.apps[0].row.state, IntegrationState::NeedsRepair);
    assert_eq!(moved.associations.state, IntegrationState::NeedsRepair);
    assert!(moved.repairable);

    let repaired = repair_with(&host, root, vm, &moved_launcher).expect("repair");
    assert_eq!(repaired.succeeded, 2);
    assert_eq!(repaired.failed, 0);
    assert_eq!(repaired.changed, 2);
    let stable = repair_with(&host, root, vm, &moved_launcher).expect("second repair");
    assert_eq!(stable.succeeded, 2);
    assert_eq!(stable.changed, 0);
    let after = load_summary_with(&host, root, vm, &moved_launcher).expect("summary");
    assert_eq!(after.overall, OverallState::Active { count: 2 });
    assert!(!after.repairable);

    // An app recorded in the manifest that is no longer in the registry
    // stays visible as a manifest-only row and is removed by remove-all.
    let gone_spec = shortcut_spec_for_platform(
        root,
        vm,
        "com.example.Gone",
        "Gone",
        None,
        &moved_launcher,
        ShortcutPlatform::Windows,
    )
    .expect("gone spec");
    host.apply(&gone_spec).expect("apply gone shortcut");
    runner.set_probe("app-shortcut:com.example.Gone", HostProbe::Owned);
    let with_gone = load_summary_with(&host, root, vm, &moved_launcher).expect("summary");
    assert_eq!(with_gone.apps.len(), 2);
    let gone_row = with_gone
        .apps
        .iter()
        .find(|row| row.bundle == "com.example.Gone")
        .expect("manifest-only row");
    assert!(!gone_row.installed);
    assert_eq!(gone_row.row.state, IntegrationState::Active);
    assert_eq!(with_gone.overall, OverallState::Active { count: 3 });

    let removed_shortcuts = remove_all_shortcuts_with(&host).expect("remove shortcuts");
    assert_eq!(removed_shortcuts.succeeded, 2);
    assert_eq!(removed_shortcuts.failed, 0);
    let removed_assoc = remove_associations_with(&host).expect("remove associations");
    assert_eq!(removed_assoc.succeeded, 1);
    let empty = load_summary_with(&host, root, vm, &moved_launcher).expect("empty summary");
    assert_eq!(empty.overall, OverallState::None);
    assert_eq!(empty.removable, 0);
    assert!(host.list().expect("manifest views").is_empty());
}

#[test]
fn foreign_and_stale_entries_are_refused_and_never_removed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm = "vm";
    let runner = FakeRunner::new();
    let host = layer(root, &runner);
    let launcher = root.join("reims-studio");
    seed_registry(root, vm, &[("com.example.Foo", "Foo")]);
    runner.set_probe("app-shortcut:com.example.Foo", HostProbe::Present);
    runner.set_probe(
        "app-file-associations",
        HostProbe::Stale(String::from("a foreign default handler exists")),
    );

    let summary = load_summary_with(&host, root, vm, &launcher).expect("summary");
    assert_eq!(summary.overall, OverallState::NeedsRepair);
    assert_eq!(summary.apps[0].row.state, IntegrationState::Conflict);
    assert_eq!(summary.associations.state, IntegrationState::Conflict);
    assert_eq!(summary.removable, 0);
    assert!(!summary.repairable);
    assert!(
        apply_app_shortcut_with(&host, root, vm, "com.example.Foo", &launcher)
            .expect_err("foreign shortcut refused")
            .contains("not managed")
    );
    assert!(
        apply_associations_with(&host, &launcher)
            .expect_err("foreign defaults refused")
            .contains("foreign default handler exists")
    );
    assert!(runner.applied().is_empty());

    // Recorded but edited outside the launcher: stale refusal, record kept.
    let directory = tempfile::tempdir().expect("temp dir 2");
    let root = directory.path();
    let runner = FakeRunner::new();
    let host = layer(root, &runner);
    let launcher = root.join("reims-studio");
    seed_registry(root, vm, &[("com.example.Foo", "Foo")]);
    apply_app_shortcut_with(&host, root, vm, "com.example.Foo", &launcher).expect("apply");
    runner.set_probe(
        "app-shortcut:com.example.Foo",
        HostProbe::Stale(String::from("shortcut edited outside the launcher")),
    );
    let summary = load_summary_with(&host, root, vm, &launcher).expect("stale summary");
    assert_eq!(summary.apps[0].row.state, IntegrationState::Conflict);
    assert_eq!(
        summary.apps[0].row.message,
        "shortcut edited outside the launcher"
    );
    let error = remove_app_shortcut_with(&host, "com.example.Foo").expect_err("stale refused");
    assert!(error.contains("shortcut edited outside the launcher"));
    assert!(runner.reverted().is_empty());
    let remove_all = remove_all_shortcuts_with(&host).expect("remove all report");
    assert_eq!(remove_all.succeeded, 0);
    assert_eq!(remove_all.failed, 1);
    assert!(remove_all.error_summary().contains("shortcut edited"));
    assert_eq!(host.list().expect("record kept").len(), 1);

    // Repair never creates entries that were not recorded.
    let fresh = FakeRunner::new();
    let repository = tempfile::tempdir().expect("temp dir 3");
    let fresh_host = layer(repository.path(), &fresh);
    seed_registry(repository.path(), vm, &[("com.example.Foo", "Foo")]);
    let report = repair_with(
        &fresh_host,
        repository.path(),
        vm,
        &repository.path().join("reims-studio"),
    )
    .expect("repair");
    assert_eq!(report.succeeded, 0);
    assert!(fresh.applied().is_empty());
}

#[test]
fn uninstall_cleanup_removes_only_the_owned_shortcut() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm = "vm";
    let runner = FakeRunner::new();
    let host = layer(root, &runner);
    let launcher = root.join("reims-studio");
    seed_registry(root, vm, &[("com.example.Foo", "Foo")]);
    apply_app_shortcut_with(&host, root, vm, "com.example.Foo", &launcher).expect("apply");
    runner.set_probe("app-shortcut:com.example.Foo", HostProbe::Owned);
    assert!(remove_shortcut_for_uninstalled_with(&host, "com.example.Foo").expect("remove"));
    assert_eq!(runner.reverted(), vec!["app-shortcut:com.example.Foo"]);
    assert!(!remove_shortcut_for_uninstalled_with(&host, "com.example.Foo").expect("absent"));

    // A stale record is reported and left in the manifest.
    apply_app_shortcut_with(&host, root, vm, "com.example.Foo", &launcher).expect("re-apply");
    runner.set_probe(
        "app-shortcut:com.example.Foo",
        HostProbe::Stale(String::from("changed")),
    );
    assert!(remove_shortcut_for_uninstalled_with(&host, "com.example.Foo").is_err());
    assert_eq!(host.list().expect("record kept").len(), 1);
}

#[test]
fn installer_paths_validate_kind_missing_files_and_relative_resolution() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    std::fs::write(root.join("Foo.dmg"), b"dmg").expect("dmg");
    std::fs::write(root.join("Bar.PKG"), b"pkg").expect("pkg");
    std::fs::write(root.join("NotAnApp.app"), b"file").expect("fake app file");
    std::fs::write(root.join("notes.txt"), b"text").expect("txt");
    std::fs::create_dir_all(root.join("Baz.app")).expect("app dir");
    std::fs::create_dir_all(root.join("Other")).expect("plain dir");
    std::fs::create_dir_all(root.join("sub")).expect("sub");

    let dmg = resolve_installer_path_from("Foo.dmg", Some(root)).expect("relative dmg");
    assert_eq!(dmg.path, root.join("Foo.dmg"));
    assert_eq!(dmg.kind, InstallKind::Dmg);
    let pkg = resolve_installer_path_from("sub/../Bar.PKG", Some(root)).expect("normalized pkg");
    assert_eq!(pkg.path, root.join("Bar.PKG"));
    assert_eq!(pkg.kind, InstallKind::Pkg);
    let app = resolve_installer_path_from("Baz.app", Some(root)).expect("app dir");
    assert_eq!(app.kind, InstallKind::App);
    let absolute = resolve_installer_path_from(&root.join("Foo.dmg").to_string_lossy(), None)
        .expect("absolute");
    assert_eq!(absolute.kind, InstallKind::Dmg);

    for (raw, base) in [
        ("Foo.dmg", None),
        ("Missing.dmg", Some(root)),
        ("NotAnApp.app", Some(root)),
        ("Other", Some(root)),
        ("notes.txt", Some(root)),
        ("", Some(root)),
    ] {
        assert!(
            resolve_installer_path_from(raw, base).is_err(),
            "{raw:?} on {base:?} must be rejected"
        );
    }
    assert!(validate_installer_path("relative/Foo.dmg").is_err());
    assert!(resolve_installer_path_from("Foo\n.dmg", Some(root)).is_err());
    let long = format!(
        "{}.dmg",
        "a".repeat(super::installer::MAX_INSTALL_PATH_BYTES)
    );
    assert!(resolve_installer_path_from(&long, Some(root)).is_err());
    let target = root.join("Foo.dmg");
    let validated = validate_installer_path(&target.to_string_lossy()).expect("absolute validated");
    assert_eq!(validated.path, target);
    assert_eq!(installer_display_name(&target), "Foo.dmg");
}
