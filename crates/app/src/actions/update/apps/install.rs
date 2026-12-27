//! Install modal handlers: native pickers, package-helper gating, off-thread
//! staging and the hand-off into an `install`/`install_pkg` job.

use std::time::Instant;

use iced::Task;

use crate::apps_registry::StageError;
use crate::bridge::apps::AppsJobClient;
use crate::i18n::{make_args, num_arg, str_arg};
use crate::state::{
    AppJobView, DeferredInstall, InstallKind, InstallModal, InstallSelection, PendingJob,
    PendingJobKind,
};
use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::{Kind, Message, Studio};

use super::jobs::session_live;
use super::problem::{AppProblem, report_problem};

/// Opens the install modal (header and empty-state `Install…` buttons).
pub(super) fn on_pick_installer(studio: &mut Studio) -> Task<Message> {
    if studio.apps.active_job.is_some() {
        studio.status = Notice::key(Tone::Warning, "apps-install-busy");
        return Task::none();
    }
    studio.apps.install_modal = Some(InstallModal::default());
    Task::none()
}

/// Opens the native file dialog for `.dmg`/`.pkg` files.
pub(super) fn on_pick_file(studio: &mut Studio) -> Task<Message> {
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("apps-install-title"))
        .add_filter("macOS installer", &["dmg", "pkg"])
        .pick_file();
    if let Some(path) = picked {
        select_path(studio, path);
    }
    Task::none()
}

/// Opens the native folder dialog for an `.app` bundle.
pub(super) fn on_pick_bundle(studio: &mut Studio) -> Task<Message> {
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("apps-install-title"))
        .pick_folder();
    if let Some(path) = picked {
        let is_app_bundle = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.len() > 4 && name.ends_with(".app"));
        if is_app_bundle {
            select_path(studio, path);
        } else if let Some(modal) = studio.apps.install_modal.as_mut() {
            modal.selection = None;
            modal.error_key = Some("apps-error-invalid-bundle");
        }
    }
    Task::none()
}

fn select_path(studio: &mut Studio, path: std::path::PathBuf) {
    let Some(modal) = studio.apps.install_modal.as_mut() else {
        return;
    };
    modal.error_key = None;
    match InstallKind::for_path(&path) {
        Some(kind) => {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .map_or_else(|| path.display().to_string(), str::to_owned);
            modal.selection = Some(InstallSelection { path, name, kind });
        }
        None => {
            modal.selection = None;
            modal.error_key = Some("apps-error-unsupported");
        }
    }
}

fn pkg_helper_enabled(studio: &Studio) -> bool {
    pkg_helper_enabled_for(studio, &studio.vm.name)
}

fn pkg_helper_enabled_for(studio: &Studio, vm: &str) -> bool {
    if vm == studio.vm.name {
        studio
            .vm_config
            .as_ref()
            .map(|config| config.pkg_helper)
            .unwrap_or_else(|| {
                crate::read_vm_config(&studio.portable_root, vm)
                    .ok()
                    .is_some_and(|config| config.pkg_helper)
            })
    } else {
        crate::read_vm_config(&studio.portable_root, vm)
            .ok()
            .is_some_and(|config| config.pkg_helper)
    }
}

/// Builds the off-thread staging task for one selected installer.
pub(super) fn staging_task(
    root: std::path::PathBuf,
    vm: String,
    token: u64,
    source: std::path::PathBuf,
) -> Task<Message> {
    let share_root = crate::vm::share_dir(&root, &vm);
    Task::perform(
        async move {
            let result = tokio::task::spawn_blocking(move || {
                crate::apps_registry::staging::stage_install(&share_root, &source, &|path| {
                    reims_platform::free_bytes_at(path)
                })
            })
            .await
            .unwrap_or_else(|error| Err(StageError::Io(format!("staging task failed: {error}"))));
            Message::AppsInstallStaged { token, vm, result }
        },
        |message| message,
    )
}

/// Accepts an installer requested from outside the Apps page (`--install-app`,
/// the `install_app` pipe request or `app install`): validates the local
/// path, gates on a live session/busy/package helper and queues staging for
/// the next Apps tick.
///
/// # Errors
///
/// Returns a short detail for the launch/install flow (`Busy`,
/// `PkgHelperOff` or `Failed: ...`).
pub(crate) fn start_external_install(
    studio: &mut Studio,
    vm: &str,
    raw: &str,
) -> Result<(), String> {
    let installer = crate::app_integration::validate_installer_path(raw)
        .map_err(|error| format!("Failed: {error}"))?;
    let pending_busy = studio.apps.pending.values().any(|job| {
        job.vm == vm
            && matches!(
                job.kind,
                PendingJobKind::Install { .. }
                    | PendingJobKind::Uninstall { .. }
                    | PendingJobKind::Refresh { .. }
            )
    });
    let busy = (vm == studio.vm.name && studio.apps.active_job.is_some()) || pending_busy;
    if busy {
        return Err(String::from("Busy"));
    }
    if installer.kind.needs_pkg_helper() && !pkg_helper_enabled_for(studio, vm) {
        return Err(String::from("PkgHelperOff"));
    }
    if !session_live(studio, vm) {
        return Err(String::from(
            "Failed: the VM is not running in the App windows view",
        ));
    }
    if crate::bridge::sessions::apps_jobs(studio, vm).is_none() {
        return Err(String::from(
            "Failed: the guest app service for this VM is not connected",
        ));
    }
    let name = crate::app_integration::installer_display_name(&installer.path);
    let selection = InstallSelection {
        path: installer.path,
        name: name.clone(),
        kind: installer.kind,
    };
    let token = studio.apps.next_token();
    studio.apps.pending.insert(
        token,
        PendingJob {
            vm: vm.to_owned(),
            kind: PendingJobKind::Install {
                name: name.clone(),
                staged: None,
                external: true,
            },
        },
    );
    if vm == studio.vm.name {
        studio.apps.clear_banner();
        let op = if installation_uses_root(installer.kind) {
            "install_pkg"
        } else {
            "install"
        };
        studio.apps.active_job = Some(AppJobView {
            id: token,
            op: String::from(op),
            label: studio.locale.tr_args(
                "apps-tile-installing-name",
                &make_args([("name", str_arg(&name))]),
            ),
            bundle: None,
            started: Instant::now(),
        });
        studio.apps.pending_install_name = Some(name);
    }
    studio.apps.deferred_installs.push(DeferredInstall {
        token,
        vm: vm.to_owned(),
        selection,
    });
    Ok(())
}

fn installation_uses_root(kind: InstallKind) -> bool {
    matches!(kind, InstallKind::Pkg)
}

/// Pure gate for starting a staged install: single-flight, live session and
/// package-helper opt-in for `.pkg`.
pub(super) fn install_gate(
    kind: InstallKind,
    helper_enabled: bool,
    live: bool,
    busy: bool,
) -> Result<(), &'static str> {
    if busy {
        return Err("apps-install-busy");
    }
    if !live {
        return Err("apps-gate-paused-note");
    }
    if kind.needs_pkg_helper() && !helper_enabled {
        return Err("apps-install-pkg-helper-off");
    }
    Ok(())
}

/// Starts staging + submitting the chosen installer.
pub(super) fn on_install_start(studio: &mut Studio) -> Task<Message> {
    let Some(selection) = studio
        .apps
        .install_modal
        .as_ref()
        .and_then(|modal| modal.selection.clone())
    else {
        return Task::none();
    };
    let vm = studio.vm.name.clone();
    let live = session_live(studio, &vm);
    let busy = studio.apps.active_job.is_some();
    if let Err(key) = install_gate(selection.kind, pkg_helper_enabled(studio), live, busy) {
        if key == "apps-install-pkg-helper-off"
            && let Some(modal) = studio.apps.install_modal.as_mut()
        {
            modal.error_key = Some(key);
        }
        let tone = if key == "apps-install-pkg-helper-off" {
            Tone::Error
        } else {
            Tone::Warning
        };
        studio.status = Notice::key(tone, key);
        return Task::none();
    }
    if crate::bridge::sessions::apps_jobs(studio, &vm).is_none() {
        let problem = AppProblem::local_failed(
            "Failed",
            "apps-error-failed",
            String::from("the guest app service for this VM is not connected"),
        );
        report_problem(studio, &vm, &problem, None, true);
        return Task::none();
    }
    super::jobs::wake_if_paused(studio, &vm);
    studio.apps.install_modal = None;
    studio.apps.clear_banner();
    let token = studio.apps.next_token();
    let label = studio.locale.tr_args(
        "apps-tile-installing-name",
        &make_args([("name", str_arg(&selection.name))]),
    );
    let op = if selection.kind == InstallKind::Pkg {
        "install_pkg"
    } else {
        "install"
    };
    studio.apps.active_job = Some(AppJobView {
        id: token,
        op: String::from(op),
        label,
        bundle: None,
        started: Instant::now(),
    });
    studio.apps.pending_install_name = Some(selection.name.clone());
    studio.apps.pending.insert(
        token,
        PendingJob {
            vm: vm.clone(),
            kind: PendingJobKind::Install {
                name: selection.name.clone(),
                staged: None,
                external: false,
            },
        },
    );
    staging_task(
        studio.portable_root.clone(),
        vm,
        token,
        selection.path.clone(),
    )
}

/// Closes the install modal without starting anything.
pub(super) fn on_install_cancel(studio: &mut Studio) -> Task<Message> {
    studio.apps.install_modal = None;
    Task::none()
}

/// Closes the install modal and jumps to the package-helper setting.
pub(super) fn on_goto_pkg_helper(studio: &mut Studio) -> Task<Message> {
    studio.apps.install_modal = None;
    Task::done(Message::Stage(crate::Stage::Settings))
}

/// Handles the finished staging job: submits the guest job on success or
/// reports the local failure (and cleans up any staged folder).
pub(super) fn on_install_staged(
    studio: &mut Studio,
    token: u64,
    vm: String,
    result: Result<crate::apps_registry::StagedInstall, StageError>,
) -> Task<Message> {
    let active_vm = studio.vm.name == vm;
    let external = matches!(
        studio.apps.pending.get(&token).map(|pending| &pending.kind),
        Some(PendingJobKind::Install { external: true, .. })
    );
    let root = studio.portable_root.clone();
    let share_root = crate::vm::share_dir(&root, &vm);
    let staged = match result {
        Ok(staged) => staged,
        Err(error) => {
            studio.apps.pending.remove(&token);
            fail_staged(
                studio,
                token,
                &vm,
                active_vm,
                external,
                &AppProblem::from_stage(&error),
            );
            return Task::none();
        }
    };
    let Some(service) = crate::bridge::sessions::apps_jobs(studio, &vm) else {
        cleanup_or_log(studio, &share_root, &staged);
        studio.apps.pending.remove(&token);
        fail_staged(
            studio,
            token,
            &vm,
            active_vm,
            external,
            &AppProblem::local_failed(
                "Failed",
                "apps-error-failed",
                String::from("the guest app service for this VM is not connected"),
            ),
        );
        return Task::none();
    };
    super::jobs::wake_if_paused(studio, &vm);
    let client = AppsJobClient::new(service.clone());
    let submit = if staged.kind == crate::apps_registry::StagedKind::Pkg {
        client.submit_install_pkg(&staged.path, &staged.sha256, false)
    } else {
        client.submit_install(&staged.path, staged.kind.as_str(), &staged.sha256, false)
    };
    let receipt = match submit {
        Ok(receipt) => receipt,
        Err(error) => {
            cleanup_or_log(studio, &share_root, &staged);
            studio.apps.pending.remove(&token);
            fail_staged(
                studio,
                token,
                &vm,
                active_vm,
                external,
                &AppProblem::from_client(&error),
            );
            return Task::none();
        }
    };
    if let Some(pending) = studio.apps.pending.get_mut(&token) {
        pending.kind = PendingJobKind::Install {
            name: staged.source_name.clone(),
            staged: Some(staged.clone()),
            external,
        };
    }
    if active_vm {
        let op = if staged.kind == crate::apps_registry::StagedKind::Pkg {
            "install_pkg"
        } else {
            "install"
        };
        if let Some(job) = studio.apps.active_job.as_mut()
            && job.id == token
        {
            job.op = String::from(op);
            job.label = studio.locale.tr_args(
                "apps-tile-installing-name",
                &make_args([("name", str_arg(&staged.source_name))]),
            );
        }
        studio.apps.pending_install_name = Some(staged.source_name.clone());
        let staged_line = studio.locale.tr_args(
            "apps-installer-staged-log",
            &make_args([
                ("name", str_arg(&staged.name)),
                ("bytes", num_arg(staged.bytes)),
            ]),
        );
        studio.push_log(staged_line);
        let started = NoticeText::key_args(
            "apps-toast-install-started",
            [("name", NoticeArg::text(staged.source_name.clone()))],
        );
        studio.status = Notice::localized(Tone::Info, started.clone());
        studio.toasts.push_notice(started, None, Kind::Default);
    }
    super::jobs::spawn_wait(service, receipt, token, vm)
}

fn fail_staged(
    studio: &mut Studio,
    token: u64,
    vm: &str,
    active_vm: bool,
    external: bool,
    problem: &AppProblem,
) {
    if active_vm {
        super::problem::clear_active_job(&mut studio.apps, token);
    }
    if active_vm || external {
        report_problem(studio, vm, problem, None, true);
    }
    if external {
        crate::launch_app::report_external_app_failure(studio, vm, problem.notice.clone());
    }
}

fn cleanup_or_log(
    studio: &mut Studio,
    share_root: &std::path::Path,
    staged: &crate::apps_registry::StagedInstall,
) {
    if let Err(error) = crate::apps_registry::staging::cleanup_staged(share_root, &staged.uuid) {
        let dir = share_root.join(&staged.path);
        let line = studio.locale.tr_args(
            "apps-installer-cleanup-failed-log",
            &make_args([
                ("dir", str_arg(&dir.to_string_lossy())),
                ("error", str_arg(&error)),
            ]),
        );
        studio.push_log(line);
    }
}

#[cfg(test)]
mod tests {
    use super::install_gate;
    use crate::apps_registry::staging::stage_install;
    use crate::apps_registry::{AppsRegistry, StageError, StagedKind};
    use crate::state::{AppJobView, AppTile, InstallKind, Load, PendingJobKind};
    use crate::test_support::boot_with_root;
    use reims_guest_bridge::{AppOp, AppsChannel, AppsJobService};
    use serde_json::json;
    use std::time::Instant;

    fn always_free(_: &std::path::Path) -> Option<u64> {
        Some(100 * 1024 * 1024 * 1024)
    }

    fn seed_tile(studio: &mut crate::Studio, bundle: &str, name: &str, managed: bool) {
        studio.apps.list = Load::Ready(vec![AppTile {
            bundle: bundle.to_owned(),
            name: name.to_owned(),
            version: Some(String::from("1.0")),
            arch: vec![String::from("x86_64")],
            managed,
            installed_path: format!("/Applications/{name}.app"),
            icon_key: None,
        }]);
    }

    #[test]
    fn install_gate_checks_busy_live_and_helper() {
        assert_eq!(
            install_gate(InstallKind::Dmg, false, true, true),
            Err("apps-install-busy")
        );
        assert_eq!(
            install_gate(InstallKind::Dmg, false, false, false),
            Err("apps-gate-paused-note")
        );
        assert_eq!(
            install_gate(InstallKind::Pkg, false, true, false),
            Err("apps-install-pkg-helper-off")
        );
        assert_eq!(install_gate(InstallKind::Pkg, true, true, false), Ok(()));
        assert_eq!(install_gate(InstallKind::Dmg, false, true, false), Ok(()));
        assert_eq!(install_gate(InstallKind::App, false, true, false), Ok(()));
    }

    fn stage_fixture(
        root: &std::path::Path,
        vm: &str,
        file_name: &str,
    ) -> (std::path::PathBuf, crate::apps_registry::StagedInstall) {
        let share = crate::vm::share_dir(root, vm);
        let source = root.join(file_name);
        std::fs::write(&source, b"installer-bytes").expect("source");
        let staged = stage_install(&share, &source, &always_free).expect("stage");
        (share, staged)
    }

    fn prep_install(
        studio: &mut crate::Studio,
        token: u64,
        staged: &crate::apps_registry::StagedInstall,
        op: &str,
    ) {
        studio.apps.reset_for_vm(&studio.vm.name.clone());
        studio.apps.pending.insert(
            token,
            crate::state::PendingJob {
                vm: studio.vm.name.clone(),
                kind: PendingJobKind::Install {
                    name: staged.source_name.clone(),
                    staged: None,
                    external: false,
                },
            },
        );
        studio.apps.active_job = Some(AppJobView {
            id: token,
            op: op.to_owned(),
            label: String::from("Installing"),
            bundle: None,
            started: Instant::now(),
        });
        studio.apps.pending_install_name = Some(staged.source_name.clone());
    }

    #[test]
    fn staged_dmg_submits_user_install_and_cleans_up_after_success() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = boot_with_root(root);
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        super::super::attach_test_session(&mut studio, &vm, service.clone());
        let (share, staged) = stage_fixture(root, &vm, "Foo.dmg");
        assert_eq!(staged.kind, StagedKind::Dmg);
        prep_install(&mut studio, 42, &staged, "install");
        let _task = super::on_install_staged(&mut studio, 42, vm.clone(), Ok(staged.clone()));
        let job = service
            .poll_ready(AppsChannel::User)
            .expect("install job queued");
        assert_eq!(job.op, AppOp::Install);
        assert_eq!(
            job.args,
            json!({
                "path": staged.path,
                "kind": "dmg",
                "sha256": staged.sha256,
                "replace": false
            })
        );
        assert_eq!(studio.apps.active_job.as_ref().map(|job| job.id), Some(42));
        // Simulate the wait task delivering the guest result.
        let result = json!({
            "bundle": "com.example.Foo",
            "name": "Foo",
            "installed_path": "/Applications/Foo.app",
            "version": "1.2",
            "arch": ["x86_64"],
            "replaced": false
        });
        let _ = super::super::jobs::on_job_done(&mut studio, 42, vm.clone(), Ok(result));
        assert!(studio.apps.active_job.is_none());
        assert!(!share.join(".apps-inbox").join(&staged.uuid).exists());
        let registry = AppsRegistry::load(root, &vm);
        assert_eq!(registry.apps.len(), 1);
        assert!(registry.apps[0].managed);
        assert_eq!(registry.apps[0].bundle, "com.example.Foo");
        assert!(
            studio
                .apps
                .list
                .ready()
                .is_some_and(|tiles| tiles.iter().any(|tile| tile.bundle == "com.example.Foo"))
        );
    }

    #[test]
    fn staged_pkg_submits_root_channel_and_reports_errors() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = boot_with_root(root);
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        super::super::attach_test_session(&mut studio, &vm, service.clone());
        let (share, staged) = stage_fixture(root, &vm, "Bar.pkg");
        assert_eq!(staged.kind, StagedKind::Pkg);
        prep_install(&mut studio, 7, &staged, "install_pkg");
        let _task = super::on_install_staged(&mut studio, 7, vm.clone(), Ok(staged.clone()));
        let job = service
            .poll_ready(AppsChannel::Root)
            .expect("root install job queued");
        assert_eq!(job.op, AppOp::InstallPkg);
        assert_eq!(
            job.args,
            json!({
                "path": staged.path,
                "sha256": staged.sha256,
                "replace": false
            })
        );
        // A helper-off failure keeps the banner actionable and cleans up.
        let _ = super::super::jobs::on_job_done(
            &mut studio,
            7,
            vm.clone(),
            Err(crate::bridge::apps::AppsClientError::Guest {
                code: reims_guest_bridge::AppErrorCode::NeedsElevation,
                message: String::from("helper disabled"),
                detail: Some(json!({"reason": "helper_disabled"})),
            }),
        );
        assert!(studio.apps.active_job.is_none());
        assert_eq!(
            studio.apps.last_error_key,
            Some("apps-install-pkg-helper-off")
        );
        assert!(!share.join(".apps-inbox").join(&staged.uuid).exists());
        assert!(AppsRegistry::load(root, &vm).apps.is_empty());
    }

    #[test]
    fn external_install_gate_checks_paths_busy_helper_and_live_session() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        let dmg = directory.path().join("Foo.dmg");
        std::fs::write(&dmg, b"dmg").expect("dmg");
        let pkg = directory.path().join("Bar.pkg");
        std::fs::write(&pkg, b"pkg").expect("pkg");
        let dmg_text = dmg.to_string_lossy().into_owned();
        let pkg_text = pkg.to_string_lossy().into_owned();

        let missing = directory.path().join("Missing.dmg");
        let error = super::start_external_install(&mut studio, &vm, &missing.to_string_lossy())
            .expect_err("missing installer refused");
        assert!(error.starts_with("Failed:"), "{error}");
        let error = super::start_external_install(&mut studio, &vm, "relative.dmg")
            .expect_err("relative path refused");
        assert!(error.starts_with("Failed:"), "{error}");

        // The package helper gate runs before the live-session check.
        studio.vm_config = Some(reims_core::prelude::VmConfig::new(vm.clone()));
        let error = super::start_external_install(&mut studio, &vm, &pkg_text)
            .expect_err("pkg helper off refused");
        assert_eq!(error, "PkgHelperOff");

        if let Some(config) = studio.vm_config.as_mut() {
            config.pkg_helper = true;
        }
        let error = super::start_external_install(&mut studio, &vm, &pkg_text)
            .expect_err("no live session refused");
        assert!(
            error.contains("not running in the App windows view"),
            "{error}"
        );

        studio.apps.active_job = Some(AppJobView {
            id: 1,
            op: String::from("install"),
            label: String::from("Installing"),
            bundle: None,
            started: Instant::now(),
        });
        let error =
            super::start_external_install(&mut studio, &vm, &dmg_text).expect_err("busy refused");
        assert_eq!(error, "Busy");
        studio.apps.active_job = None;
        let error =
            super::start_external_install(&mut studio, &vm, &dmg_text).expect_err("still not live");
        assert!(
            error.contains("not running in the App windows view"),
            "{error}"
        );
    }

    #[test]
    fn staging_failure_clears_the_active_job_without_submitting() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        studio.apps.reset_for_vm(&vm);
        studio.apps.pending.insert(
            5,
            crate::state::PendingJob {
                vm: vm.clone(),
                kind: PendingJobKind::Install {
                    name: String::from("Bad.dmg"),
                    staged: None,
                    external: false,
                },
            },
        );
        studio.apps.active_job = Some(AppJobView {
            id: 5,
            op: String::from("install"),
            label: String::from("Installing"),
            bundle: None,
            started: Instant::now(),
        });
        let _ = super::on_install_staged(
            &mut studio,
            5,
            vm,
            Err(StageError::TooLarge(String::from("too big"))),
        );
        assert!(studio.apps.active_job.is_none());
        assert!(studio.apps.pending.is_empty());
        assert_eq!(studio.apps.last_error_key, Some("apps-error-too-large"));
    }

    #[test]
    fn uninstall_confirm_submits_and_removes_the_managed_entry() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = boot_with_root(root);
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        super::super::attach_test_session(&mut studio, &vm, service.clone());
        let mut registry = AppsRegistry::default();
        registry
            .add_installed(
                root,
                &vm,
                &json!({
                    "bundle": "com.example.App",
                    "name": "App",
                    "installed_path": "/Applications/App.app",
                    "version": "1.0",
                    "arch": ["x86_64"],
                    "replaced": false
                }),
                1_700_000_000_000,
            )
            .expect("seed managed entry");
        studio.apps.reset_for_vm(&vm);
        seed_tile(&mut studio, "com.example.App", "App", true);
        let _ = super::super::jobs::on_ask_uninstall(&mut studio, "com.example.App".into());
        assert_eq!(
            studio.apps.confirm_uninstall.as_deref(),
            Some("com.example.App")
        );
        let _ = super::super::jobs::on_uninstall_confirm(&mut studio, "com.example.App".into());
        assert!(studio.apps.confirm_uninstall.is_none());
        let token = studio
            .apps
            .active_job
            .as_ref()
            .map(|job| job.id)
            .expect("uninstall active job");
        let job = service
            .poll_ready(AppsChannel::User)
            .expect("uninstall job queued");
        assert_eq!(job.op, AppOp::Uninstall);
        assert_eq!(job.args, json!({"bundle": "com.example.App"}));
        let _ = super::super::jobs::on_job_done(
            &mut studio,
            token,
            vm.clone(),
            Ok(json!({"bundle": "com.example.App", "removed_path": "/Applications/App.app"})),
        );
        assert!(AppsRegistry::load(root, &vm).apps.is_empty());
        assert!(
            studio
                .apps
                .list
                .ready()
                .is_some_and(|tiles| tiles.is_empty()),
            "the tile disappears after a successful uninstall"
        );
        assert!(studio.apps.active_job.is_none());
    }

    #[test]
    fn open_and_show_enqueue_the_expected_jobs() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        super::super::attach_test_session(&mut studio, &vm, service.clone());
        studio.apps.reset_for_vm(&vm);
        seed_tile(&mut studio, "com.example.App", "App", false);
        let _ = super::super::jobs::on_open(&mut studio, "com.example.App".into());
        let job = service
            .poll_ready(AppsChannel::User)
            .expect("launch job queued");
        assert_eq!(job.op, AppOp::Launch);
        assert_eq!(job.args, json!({"bundle": "com.example.App"}));
        let done = serde_json::to_vec(&json!({
            "v": 1,
            "id": job.id,
            "ok": true,
            "result": {"pid": 77}
        }))
        .expect("result");
        service.submit_result_json(AppsChannel::User, &done);
        // Show requires a running app from the window feed.
        let _ = super::super::jobs::on_show(&mut studio, "com.example.App".into());
        assert!(studio.apps.last_error_key.is_some());
        assert!(service.poll_ready(AppsChannel::User).is_none());
        studio.apps.running.insert(
            String::from("com.example.App"),
            crate::state::RunningApp {
                pid: 77,
                windows: 1,
                minimized: false,
                window_id: Some(9),
            },
        );
        let _ = super::super::jobs::on_show(&mut studio, "com.example.App".into());
        let job = service
            .poll_ready(AppsChannel::User)
            .expect("raise job queued");
        assert_eq!(job.op, AppOp::RaiseWindow);
        assert_eq!(job.args, json!({"pid": 77, "window_id": 9}));
    }
}
