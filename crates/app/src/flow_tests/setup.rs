//! Setup-flow tests: first launch, boot, settings, doctor and
//! preflight, diagnostics, toasts/theme and the `can_continue`
//! matrix. Split out of `flow_tests.rs` to keep every file
//! reviewable.

use super::{install_selected_engine, write_index, write_manifest};
use crate::ActionKind;
use crate::ActionResult;
use crate::DEFAULT_RAM_MIB;
use crate::Field;
use crate::InstallerState;
use crate::Message;
use crate::Modal;
use crate::Ports;
use crate::SetupStep;
use crate::Stage;
use crate::Studio;
use crate::TICKS_TO_CLEAR_SENTINEL;
use crate::animation_frames_needed;
use crate::apply_edit;
use crate::bootstrap_settings;
use crate::can_continue;
use crate::catalog;
use crate::catalog::engine_is_installed;
use crate::create_vm;
use crate::diagnose_into;
use crate::engine_ready;
use crate::finish_action;
use crate::gpu_probe;
use crate::host_facts;
use crate::preflight_input;
use crate::save_settings;
use crate::state::Job;
use crate::state::Load;
use crate::test_support::boot_with_root;
use crate::ui;
use crate::ui::screens::setup::doctor;
use crate::ui::screens::setup::forward_label;
use crate::ui::theme::Notice;
use crate::ui::theme::Tone;
use crate::update;
use crate::vm::vm_config;
use crate::vm_create_job;
use crate::warning_signature;
use reims_core::prelude::Channel;
use reims_core::prelude::HostOs;
use reims_core::prelude::Settings as StudioSettings;
use reims_core::prelude::Validate;
use reims_core::prelude::VmConfig;
use reims_core::prelude::load_toml;
use reims_platform::Finding;
use reims_platform::Level;
use reims_platform::PreflightReport;
use reims_platform::WhpxState;
use shadcn_iced::prelude::Mode;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

#[test]
fn apply_edit_routes_every_field_to_its_own_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    for (field, value) in [
        (Field::MacVersion, "26.4"),
        (Field::VmName, "vm-name"),
        (Field::Ram, "16384"),
        (Field::Vcpus, "8"),
        (Field::Resolution, "2560x1440"),
        (Field::BridgePort, "9090"),
        (Field::QmpPort, "4445"),
        (Field::GpuSelect, "10de:2204"),
        (Field::InstallerSource, "C:\\installer.dmg"),
    ] {
        apply_edit(&mut studio, field, value.to_owned());
    }
    assert_eq!(studio.form.macos_version, "26.4");
    assert_eq!(studio.vm.name, "vm-name");
    assert_eq!(studio.form.ram, "16384");
    assert_eq!(studio.form.vcpus, "8");
    assert_eq!(studio.form.resolution, "2560x1440");
    assert_eq!(studio.form.bridge_port, "9090");
    assert_eq!(studio.form.qmp_port, "4445");
    assert_eq!(studio.gpu.select, "10de:2204");
    assert_eq!(studio.installer.source, "C:\\installer.dmg");
    let config = vm_config(&studio).expect("fields form a valid config");
    assert_eq!(config.ram_mib, 16384);
    assert_eq!(config.resolution.width, 2560);
}

/// An existing-disk VM skips the macOS-version/engine-range check: the
/// Configure gate turns on a non-empty path to an existing image file,
/// and the Install gate waits on the disk import, not the installer.
#[test]
fn existing_disk_continue_gates_on_the_source_path_and_the_import() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.installer.kind = crate::InstallerKind::ExistingDisk;

    assert!(
        !can_continue(&studio, SetupStep::Configure).0,
        "no source path yet"
    );
    let missing = directory.path().join("nope.qcow2");
    studio.installer.source = missing.display().to_string();
    assert!(
        !can_continue(&studio, SetupStep::Configure).0,
        "a nonexistent source still refuses"
    );
    let source = directory.path().join("old-disk.vmdk");
    std::fs::write(&source, b"vmdk").expect("source image");
    studio.installer.source = source.display().to_string();
    assert!(
        can_continue(&studio, SetupStep::Configure).0,
        "an existing source file opens Configure with no version check"
    );

    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "import not started"
    );
    studio.disk_import.state = crate::DiskImportState::Running;
    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "import running"
    );
    studio.disk_import.state = crate::DiskImportState::Failed(String::from("bad source"));
    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "import failed"
    );
    assert!(!crate::setup_succeeded(&studio));
    studio.disk_import.state = crate::DiskImportState::Ready;
    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "imported but not launched yet"
    );
    studio.vm.launched = true;
    assert!(can_continue(&studio, SetupStep::Install).0);
    assert!(crate::setup_succeeded(&studio));
}

#[test]
fn sentinel_is_removed_after_three_seconds() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.sentinel.exists());
    for _ in 0..TICKS_TO_CLEAR_SENTINEL {
        let _ = update(&mut studio, Message::Tick);
    }
    assert!(!studio.sentinel.exists());
}

#[test]
fn first_launch_starts_at_welcome_and_setup_finishes_to_dashboard() {
    let directory = tempfile::tempdir().expect("temp dir");
    let studio = boot_with_root(directory.path());
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));
    let mut studio = studio;
    studio.installer.state = InstallerState::Ready;
    studio.vm.launched = true;
    let _ = update(&mut studio, Message::FinishSetup);
    assert_eq!(studio.stage, Stage::Dashboard);
    assert!(directory.path().join("setup_done.flag").exists());
}

#[test]
fn finish_setup_refuses_a_failed_installer() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.installer.state = InstallerState::Failed(String::from("no image"));
    let _ = update(&mut studio, Message::FinishSetup);
    assert!(matches!(studio.stage, Stage::Setup(_)));
    assert!(!directory.path().join("setup_done.flag").exists());
    assert!(!can_continue(&studio, SetupStep::Install).0);
}

#[test]
fn exit_setup_lands_on_dashboard_and_records_done() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));
    studio.has_existing_vms = true;
    let _ = update(&mut studio, Message::ExitSetup);
    assert_eq!(studio.stage, Stage::Dashboard);
    assert!(directory.path().join("setup_done.flag").exists());
}

#[test]
fn boot_creates_a_default_settings_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let (settings, notice) = bootstrap_settings(directory.path(), &english);
    assert!(notice.is_none());
    let path = directory.path().join("settings.toml");
    assert!(path.exists());
    let loaded: StudioSettings = load_toml(&path).expect("settings");
    loaded.validate().expect("valid settings");
    assert_eq!(loaded.channel, settings.channel);
    assert_eq!(loaded.bridge_port, 8080);
}

#[test]
fn doctor_warnings_require_acknowledgement() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Setup(SetupStep::Doctor);
    assert!(!can_continue(&studio, SetupStep::Doctor).0);
    studio.doctor.report = Some(PreflightReport {
        findings: vec![Finding {
            code: "advisory",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("advisory finding"),
        }],
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    });
    assert!(!can_continue(&studio, SetupStep::Doctor).0);
    let signature = warning_signature(studio.doctor.report.as_ref().unwrap()).unwrap();
    studio.doctor.warning_signature = Some(signature);
    assert!(can_continue(&studio, SetupStep::Doctor).0);
    studio.doctor.report.as_mut().unwrap().findings[0].level = Level::Blocker;
    assert!(!can_continue(&studio, SetupStep::Doctor).0);
}

#[test]
fn setup_navigation_is_present_on_every_step() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // Pin the locale: boot resolves the developer machine's system
    // language, and these assertions spell the English labels.
    studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
    for step in SetupStep::ALL {
        assert!(
            !forward_label(step, false, &studio.locale.translator).is_empty(),
            "missing forward label on {step:?}"
        );
        assert_eq!(
            step.previous().is_some(),
            step != SetupStep::Welcome,
            "Back availability on {step:?}"
        );
    }
    assert_eq!(
        forward_label(SetupStep::Configure, true, &studio.locale.translator),
        "Continue to macOS installer"
    );
    studio.stage = Stage::Setup(SetupStep::Engine);
    write_index(directory.path());
    let engines = catalog::load(&directory.path().join("index.json")).expect("index");
    let _ = update(&mut studio, Message::CatalogFetched(Ok(engines)));
    let _ = update(&mut studio, Message::SelectEngine(0));
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    let _ = update(
        &mut studio,
        Message::EngineInstalled {
            engine_id: String::from(id),
            result: Ok(()),
        },
    );
    assert_eq!(
        forward_label(SetupStep::Engine, false, &studio.locale.translator),
        "Continue"
    );
    assert!(can_continue(&studio, SetupStep::Engine).0);
}

#[test]
fn completed_actions_record_their_duration() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let started = std::time::Instant::now() - std::time::Duration::from_millis(42);
    studio.pending_action = Some(Job {
        kind: ActionKind::Doctor,
        state: Load::Loading {
            started,
            progress: None,
        },
    });
    let toast = finish_action(&mut studio, ActionKind::Doctor, ActionResult::Succeeded);
    let action = studio.last_action.as_ref().expect("action");
    assert_eq!(action.kind, ActionKind::Doctor);
    assert!(action.ok);
    assert!((42..200).contains(&action.elapsed_ms));
    let result = studio
        .toasts
        .items()
        .iter()
        .find(|item| item.id == toast)
        .expect("result toast");
    assert_eq!(result.title, "Host checks done");
    assert_eq!(
        result.description.as_deref(),
        Some(format!("Completed in {} ms", action.elapsed_ms).as_str())
    );
}

#[test]
fn configure_step_rejects_invalid_form_values() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.ram = String::from("abc");
    assert!(vm_config(&studio).is_err());
    studio.form.ram = DEFAULT_RAM_MIB.to_string();
    studio.form.vcpus = String::from("0");
    assert!(vm_config(&studio).is_err());
    studio.form.vcpus = String::from("4");
    studio.form.resolution = String::from("wide");
    assert!(vm_config(&studio).is_err());
    studio.form.resolution = String::from("1920x1080");
    assert!(vm_config(&studio).is_ok());
}

#[test]
fn dismissing_a_toast_twice_is_harmless() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = studio
        .toasts
        .push("Saved", None, crate::ui::toast::Kind::Success);
    let _ = update(&mut studio, Message::DismissToast(id));
    let _ = update(&mut studio, Message::DismissToast(id));
    assert!(studio.toasts.is_empty());
}

#[test]
fn notify_updates_status_and_appends_even_while_paused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let before = studio.logs.len();
    studio.notify(Tone::Warning, "check this");
    assert_eq!(studio.status, Notice::warning("check this"));
    assert_eq!(studio.logs.len(), before + 1);
    assert!(studio.logs.page(before, 1).contains("check this"));
    // Pause freezes the view, never the ingest: the line is appended
    // underneath and becomes visible again on resume.
    let _ = update(&mut studio, Message::Pause);
    assert!(studio.logs_ui.paused);
    assert_eq!(studio.logs_ui.frozen_len, Some(before + 1));
    studio.notify(Tone::Error, "still shown");
    assert_eq!(studio.status, Notice::error("still shown"));
    assert_eq!(studio.logs.len(), before + 3);
    assert!(studio.logs.page(before + 2, 1).contains("still shown"));
    let _ = update(&mut studio, Message::Pause);
    assert!(!studio.logs_ui.paused);
    assert_eq!(studio.logs_ui.frozen_len, None);
    assert!(studio.logs.page(before + 2, 1).contains("still shown"));
}

#[test]
fn unseen_errors_grow_only_while_the_panel_is_collapsed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!studio.logs_ui.show_logs);
    studio.push_log("ordinary line");
    assert_eq!(studio.logs_ui.unseen_errors, 0);
    studio.push_log("fatal: something failed");
    assert_eq!(studio.logs_ui.unseen_errors, 1);
    // Expanding the panel acknowledges the badge.
    let _ = update(&mut studio, Message::ToggleLogs);
    assert!(studio.logs_ui.show_logs);
    assert_eq!(studio.logs_ui.unseen_errors, 0);
    studio.push_log("another fatal failure");
    assert_eq!(studio.logs_ui.unseen_errors, 0);
}

#[test]
fn theme_choice_is_persisted_and_restored() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::SetTheme(Mode::Light));
    assert_eq!(studio.theme.mode, Mode::Light);
    assert_eq!(ui::load_ui_prefs(directory.path()).mode, Mode::Light);
    assert_eq!(
        studio.theme.theme,
        ui::theme_for(&ui::UiPrefs {
            mode: Mode::Light,
            ..ui::UiPrefs::default()
        })
    );
}

#[test]
fn saved_theme_is_restored_at_boot() {
    let directory = tempfile::tempdir().expect("temp dir");
    ui::save_ui_prefs(
        directory.path(),
        &ui::UiPrefs {
            mode: Mode::Light,
            follow_system: false,
            ..ui::UiPrefs::default()
        },
    )
    .expect("save theme");
    let studio = boot_with_root(directory.path());
    assert_eq!(studio.theme.mode, Mode::Light);
    assert!(!studio.theme.follow_system);
    assert_eq!(
        studio.theme.theme,
        ui::theme_for(&ui::UiPrefs {
            mode: Mode::Light,
            follow_system: false,
            ..ui::UiPrefs::default()
        })
    );
}

#[test]
fn tick_rate_relaxes_only_when_idle() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let slow = std::time::Duration::from_secs(2);
    assert!(!crate::needs_fast_tick(&studio), "stopped VM ticks slowly");
    assert_eq!(crate::tick_interval(&studio), slow);

    // A launched VM alone no longer forces the fast tick: off the
    // Dashboard nothing consumes sub-second cadence (tick-counted
    // probes simply run once per relaxed tick there).
    studio.vm.launched = true;
    assert!(
        !crate::needs_fast_tick(&studio),
        "launched VM off-Dashboard ticks slowly"
    );
    studio.stage = Stage::Settings;
    assert!(
        !crate::needs_fast_tick(&studio),
        "launched VM on Settings ticks slowly"
    );
    assert_eq!(crate::tick_interval(&studio), slow);
    studio.stage = Stage::Dashboard;
    assert!(
        crate::needs_fast_tick(&studio),
        "launched VM on Dashboard ticks fast"
    );
    assert_eq!(crate::tick_interval(&studio), crate::constants::TICK);
    studio.vm.launched = false;
    assert!(
        !crate::needs_fast_tick(&studio),
        "stopped VM on Dashboard ticks slowly"
    );

    // Busy progress work ticks fast from any page.
    studio.suspend.busy = true;
    assert!(crate::needs_fast_tick(&studio), "busy work ticks fast");
    studio.suspend.busy = false;
    assert!(!crate::needs_fast_tick(&studio));

    // A modal or a toast on screen ticks fast.
    studio.form.modal = Some(Modal::LargeLogCopy);
    assert!(crate::needs_fast_tick(&studio), "modal ticks fast");
    studio.form.modal = None;
    studio
        .toasts
        .push("Working", None, crate::ui::toast::Kind::Default);
    assert!(crate::needs_fast_tick(&studio), "toast ticks fast");
    studio.toasts = crate::ui::toast::Store::default();
    assert!(!crate::needs_fast_tick(&studio));

    // An in-flight frontmost send or staged paste claim ticks fast
    // (their deadlines are sub-second), from any page.
    studio.stage = Stage::Settings;
    studio.bridge.frontmost_write_pending = true;
    assert!(
        crate::needs_fast_tick(&studio),
        "pending frontmost send ticks fast"
    );
    studio.bridge.frontmost_write_pending = false;
    studio.bridge.paste_claim = Some((1, String::new(), false));
    assert!(crate::needs_fast_tick(&studio), "paste claim ticks fast");
    studio.bridge.paste_claim = None;
    assert!(!crate::needs_fast_tick(&studio));
}

#[test]
#[ignore = "needs a real host probe"]
fn doctor_probe_records_a_real_action() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    diagnose_into(&mut studio);
    assert_eq!(
        studio.last_action.as_ref().map(|a| a.kind),
        Some(ActionKind::Doctor)
    );
    assert!(studio.last_action.as_ref().is_some_and(|a| a.ok));
}

#[test]
fn busy_toast_shows_live_progress() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = studio.toasts.busy(
        "Preparing macOS installer",
        Some(String::from("Starting download...")),
    );
    studio.installer.state = InstallerState::Downloading(String::from("downloading"));
    let mib = 1024 * 1024;
    studio.installer.done.store(50 * mib, Ordering::Relaxed);
    studio.installer.total.store(100 * mib, Ordering::Relaxed);
    let _ = update(&mut studio, Message::Tick);
    let toast = studio
        .toasts
        .items()
        .iter()
        .find(|toast| toast.id == id)
        .expect("toast");
    assert_eq!(toast.description.as_deref(), Some("50% · 50 MiB / 100 MiB"));
}

#[test]
fn busy_toast_keeps_its_description_while_spinning() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = studio.toasts.busy(
        "Creating VM",
        Some(String::from("Writing macos-tahoe and its OpenCore image")),
    );
    let _ = update(&mut studio, Message::Tick);
    let toast = studio
        .toasts
        .items()
        .iter()
        .find(|toast| toast.id == id)
        .expect("toast");
    assert_eq!(toast.title, "Creating VM");
    assert_eq!(
        toast.description.as_deref(),
        Some("Writing macos-tahoe and its OpenCore image")
    );
}

#[test]
fn setup_requires_a_selected_engine() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Setup(SetupStep::Engine);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Engine));
    assert_eq!(studio.status.tone, Tone::Warning);
    write_index(directory.path());
    let _ = update(&mut studio, Message::RefreshCatalog);
    // No network in tests; simulate the downloaded catalog result instead.
    let engines = catalog::load(&directory.path().join("index.json")).expect("index");
    let _ = update(&mut studio, Message::CatalogFetched(Ok(engines)));
    let _ = update(&mut studio, Message::SelectEngine(0));
    // Simulate a completed download; tests must not hit the network.
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    let _ = update(
        &mut studio,
        Message::EngineInstalled {
            engine_id: String::from(id),
            result: Ok(()),
        },
    );
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));
}

#[test]
fn vm_step_writes_vm_and_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    studio.installed_engine_id = Some(String::from(id));
    studio.stage = Stage::Setup(SetupStep::Configure);
    let _ = update(&mut studio, Message::SetupNext);
    // The real app finishes this on a worker task; drive it synchronously
    // here so the test does not need a iced runtime.
    let job = vm_create_job(&studio).expect("vm job");
    let config = match create_vm(&job) {
        Ok(config) => config,
        Err(error) => {
            // A build without the embedded guest binaries (the empty
            // placeholders staged in dev builds) refuses VM creation at
            // the guest-agent staging step with the explicit error.
            assert!(crate::vm::GUEST_AGENT_BIN.is_empty(), "{error}");
            assert!(
                error.to_string().contains("not bundled in this build"),
                "{error}"
            );
            return;
        }
    };
    // The real app runs this follow-up write off the UI thread after creation.
    crate::apply_host_settings_sync(directory.path(), &config.name).expect("host settings");
    let _ = update(&mut studio, Message::VmCreated(Ok((config, None))));
    let vm_dir = directory.path().join("vms/macos-tahoe");
    assert!(vm_dir.join("vm.toml").exists());
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("bridge.token")).expect("token"),
        studio.bridge.token
    );
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));
    assert!(studio.form.vm_created);
    assert!(studio.form.post_install_applied);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Install));
    assert!(studio.form.modal.is_none());
    let config: VmConfig =
        reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm config");
    assert_eq!(config.scan_policy, crate::constants::SCAN_POLICY);
}

/// Full first-run walk with a real unpacked engine bundle: Welcome -> Doctor
/// (real host probes) -> engine selection -> macOS -> create the VM.
///
/// Needs a portable root prepared for the current host:
///
/// ```text
/// <root>/
///   settings.toml            channel = "master"
///   index.json                release index (host engine entries)
///   engines/<engine_id>/      unpacked engine archive
///     manifest.json
///     bin/                    qemu-img, qemu-system-x86_64, reims-ctl
///     firmware/               OpenCore.qcow2, OVMF_CODE.fd, OVMF_VARS.fd
/// ```
///
/// Runs only when `REIMS_E2E_PORTABLE_ROOT` points at such a root.
#[test]
#[ignore = "needs a real unpacked engine bundle in REIMS_E2E_PORTABLE_ROOT"]
fn real_engine_setup_to_vm() {
    let Some(root) = std::env::var_os("REIMS_E2E_PORTABLE_ROOT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    assert!(root.join("settings.toml").exists(), "settings.toml missing");
    let mut studio = boot_with_root(&root);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));

    // Welcome -> Doctor. The real app runs the probe on a task; drive it
    // synchronously here.
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Doctor));
    diagnose_into(&mut studio);
    let report = studio.doctor.report.as_ref().expect("doctor ran");
    assert!(
        !report.has_blocker(),
        "Doctor must not block a healthy host: {}",
        report
            .findings
            .iter()
            .filter(|finding| finding.level == Level::Blocker)
            .map(|finding| finding.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    if let Some(signature) = warning_signature(report) {
        studio.doctor.warning_signature = Some(signature);
    }
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Engine));

    // Engine: pick the first installed host engine for the channel.
    let engines = catalog::load(&studio.portable_root.join("index.json")).expect("index");
    let expected_id = engines
        .iter()
        .find(|engine| {
            engine.channel == studio.channel && engine_is_installed(&studio.portable_root, engine)
        })
        .map(|engine| engine.engine_id.clone())
        .expect("installed host engine in index");
    studio.engines = engines;
    studio.selected_engine = Some(0);
    assert!(
        studio.installed_engine_id.is_some(),
        "engine not installed in the root"
    );
    let id = studio.installed_engine_id.clone().unwrap();
    assert_eq!(id, expected_id);
    assert!(engine_ready(&studio), "selected engine is not ready");
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));

    // macOS version default is supported by the engine manifest.
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));

    // Configure -> create the VM with the real bundle (firmware + qemu-img).
    let _ = update(&mut studio, Message::SetupNext);
    let job = vm_create_job(&studio).expect("vm job");
    let config = match create_vm(&job) {
        Ok(config) => config,
        Err(error) => {
            // A build without the embedded guest binaries (the empty
            // placeholders staged in dev builds) refuses VM creation at
            // the guest-agent staging step with the explicit error.
            assert!(crate::vm::GUEST_AGENT_BIN.is_empty(), "{error}");
            assert!(
                error.to_string().contains("not bundled in this build"),
                "{error}"
            );
            return;
        }
    };
    // The real app runs this follow-up write off the UI thread after creation.
    crate::apply_host_settings_sync(&studio.portable_root, &config.name).expect("host settings");
    let _ = update(&mut studio, Message::VmCreated(Ok((config, None))));
    let vm_dir = studio.portable_root.join("vms/macos-tahoe");
    assert!(vm_dir.join("vm.toml").exists(), "vm.toml written");
    assert!(vm_dir.join("bridge.token").exists(), "bridge.token written");
    assert!(vm_dir.join("disk.qcow2").exists(), "disk.qcow2 created");
    assert!(studio.form.vm_created);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Install));
    assert!(studio.form.modal.is_none());
}

#[test]
fn settings_reject_an_invalid_port() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("not-a-port");
    let _ = update(&mut studio, Message::SaveSettings);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(!directory.path().join("settings.toml").exists());
}

#[test]
fn animation_frames_follow_the_toast_store() {
    let mut store = crate::ui::toast::Store::default();
    assert!(!animation_frames_needed(&store));
    let id = store.busy("Downloading", None);
    assert!(animation_frames_needed(&store));
    store.dismiss(id);
    assert!(!animation_frames_needed(&store));
    // A finished action keeps a toast on screen but stops the 60 fps stream.
    store.push("Saved", None, crate::ui::toast::Kind::Success);
    assert!(!animation_frames_needed(&store));
}

#[test]
fn help_opened_from_doctor_closes_cleanly() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::ShowFixHelp("virtualization"));
    assert!(matches!(
        studio.form.modal,
        Some(Modal::FixHelp { help: _ })
    ));
    let _ = update(&mut studio, Message::CloseFixHelp);
    assert!(studio.form.modal.is_none());
}

/// A finished-export payload with one non-`Ok` Doctor finding.
fn diagnostics_dialog_fixture() -> crate::DiagnosticsDialogData {
    crate::DiagnosticsDialogData {
        outcome: crate::diagnostics::ExportOutcome {
            path: PathBuf::from("reports/reims-diagnostics-1.zip"),
            bytes: 123,
            entries: vec![
                crate::diagnostics::ExportEntry {
                    name: String::from("summary.txt"),
                    size: 10,
                },
                crate::diagnostics::ExportEntry {
                    name: String::from("logs/app.log"),
                    size: 20,
                },
            ],
            summary_text: String::from("app_version: test\n"),
            log_findings: vec![crate::diagnostics::LogFinding {
                code: "QMP_CLOSED",
                detail: String::from("qmp channel closed"),
            }],
        },
        findings: vec![Finding {
            code: "whpx",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("WHPX is not available"),
        }],
    }
}

#[test]
fn diagnostics_exported_opens_the_dialog_with_its_payload() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.logs_ui.export_in_flight = true;
    let _ = update(
        &mut studio,
        Message::DiagnosticsExported(Ok(diagnostics_dialog_fixture())),
    );
    assert!(!studio.logs_ui.export_in_flight);
    assert!(matches!(studio.form.modal, Some(Modal::DiagnosticsExport)));
    let data = studio
        .logs_ui
        .diagnostics_dialog
        .as_ref()
        .expect("dialog payload stored");
    assert_eq!(data.findings.len(), 1);
    assert_eq!(data.findings[0].code, "whpx");
    assert_eq!(data.outcome.log_findings.len(), 1);
    assert_eq!(data.outcome.entries.len(), 2);
    assert!(
        studio.status.text.contains("reims-diagnostics-1.zip"),
        "{}",
        studio.status.text
    );

    let _ = update(&mut studio, Message::CloseDiagnosticsExport);
    assert!(studio.form.modal.is_none());
    assert!(studio.logs_ui.diagnostics_dialog.is_none());
}

#[test]
fn diagnostics_export_error_keeps_the_dialog_closed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.logs_ui.export_in_flight = true;
    let _ = update(
        &mut studio,
        Message::DiagnosticsExported(Err(String::from("disk full"))),
    );
    assert!(!studio.logs_ui.export_in_flight);
    assert!(studio.form.modal.is_none());
    assert!(studio.logs_ui.diagnostics_dialog.is_none());
    assert_eq!(studio.status.tone, crate::ui::theme::Tone::Error);
}

#[test]
fn export_start_closes_large_copy_and_a_repeat_is_ignored() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.logs_ui.large_copy_pending = Some(String::from("pending log text"));
    studio.form.modal = Some(Modal::LargeLogCopy);

    let _ = update(&mut studio, Message::ExportDiagnostics);
    assert!(studio.logs_ui.export_in_flight);
    assert!(studio.form.modal.is_none());
    assert!(studio.logs_ui.large_copy_pending.is_none());

    // A second request while the export runs must not touch state (the
    // large-copy slot it would clear at start stays exactly as set).
    studio.logs_ui.large_copy_pending = Some(String::from("second pending"));
    studio.form.modal = Some(Modal::LargeLogCopy);
    let _ = update(&mut studio, Message::ExportDiagnostics);
    assert!(studio.logs_ui.export_in_flight);
    assert!(matches!(studio.form.modal, Some(Modal::LargeLogCopy)));
    assert_eq!(
        studio.logs_ui.large_copy_pending.as_deref(),
        Some("second pending")
    );
}

#[test]
fn setup_steps_round_trip_between_previous_and_next() {
    for step in SetupStep::ALL {
        if let Some(next) = step.next() {
            assert_eq!(next.previous(), Some(step), "{step:?} -> {next:?}");
        }
        if let Some(previous) = step.previous() {
            assert_eq!(previous.next(), Some(step), "{step:?} <- {previous:?}");
        }
    }
    assert_eq!(SetupStep::Install.next(), None);
}

#[test]
fn port_validation_names_the_offending_field() {
    assert_eq!(
        Ports::parse("not-a-port", "4444")
            .expect_err("bridge port must fail")
            .to_string(),
        "bridge port must be a number"
    );
    assert_eq!(
        Ports::parse("8080", "not-a-port")
            .expect_err("QMP port must fail")
            .to_string(),
        "QMP port must be a number"
    );
    assert_eq!(
        Ports::parse("8080", "4444").expect("valid ports"),
        Ports {
            bridge: 8080,
            qmp: 4444
        }
    );
}

#[test]
fn vm_form_validation_messages_name_the_field() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.ram = String::from("abc");
    assert!(
        vm_config(&studio)
            .expect_err("RAM must fail")
            .to_string()
            .contains("invalid RAM")
    );
    studio.form.ram = DEFAULT_RAM_MIB.to_string();
    studio.form.resolution = String::from("wide");
    assert!(
        vm_config(&studio)
            .expect_err("resolution must fail")
            .to_string()
            .contains("resolution must be WIDTHxHEIGHT")
    );
}

#[test]
fn one_edit_never_touches_another_field() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.ram = String::from("16384");
    apply_edit(&mut studio, Field::VmName, String::from("other"));
    assert_eq!(studio.vm.name, "other");
    assert_eq!(studio.form.ram, "16384");
    assert_eq!(studio.form.vcpus, "4");
    assert_eq!(studio.form.bridge_port, "8080");
}

#[test]
fn the_acknowledgement_checkbox_follows_the_report_signature() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.doctor.report = Some(PreflightReport {
        findings: vec![Finding {
            code: "advisory",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("advisory finding"),
        }],
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    });
    let report = studio.doctor.report.clone().expect("report");
    assert!(!doctor::acknowledged(&studio, &report));
    let signature = warning_signature(&report).expect("signature");
    studio.doctor.warning_signature = Some(signature);
    assert!(doctor::acknowledged(&studio, &report));
    // A new report with different findings unchecks the box again.
    let mut changed = report;
    changed.findings[0].message = String::from("different finding");
    assert!(!doctor::acknowledged(&studio, &changed));
}

/// One row of the `can_continue` policy table.
struct ContinueCase {
    name: &'static str,
    step: SetupStep,
    setup: fn(&mut Studio),
    allowed: bool,
    reason: &'static str,
}

fn report_with(findings: Vec<Finding>) -> PreflightReport {
    PreflightReport {
        findings,
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    }
}

fn advisory_report() -> PreflightReport {
    report_with(vec![Finding {
        code: "advisory",
        level: Level::Warning,
        variant: "",
        params: Vec::new(),
        message: String::from("advisory finding"),
    }])
}

#[test]
fn can_continue_matrix() {
    fn doctor_clean(studio: &mut Studio) {
        studio.doctor.report = Some(report_with(Vec::new()));
    }
    fn doctor_advisory(studio: &mut Studio) {
        studio.doctor.report = Some(advisory_report());
    }
    fn doctor_advisory_acked(studio: &mut Studio) {
        doctor_advisory(studio);
        studio.doctor.warning_signature = studio.doctor.report.as_ref().and_then(warning_signature);
    }
    fn doctor_blocker(studio: &mut Studio) {
        studio.doctor.report = Some(report_with(vec![Finding {
            code: "virtualization",
            level: Level::Blocker,
            variant: "",
            params: Vec::new(),
            message: String::from("virtualization is off"),
        }]));
    }
    fn doctor_running(studio: &mut Studio) {
        studio.pending_action = Some(Job::start(ActionKind::Doctor));
    }
    fn engine_installed(studio: &mut Studio) {
        install_selected_engine(studio);
    }
    fn engine_and_unsupported(studio: &mut Studio) {
        engine_installed(studio);
        studio.form.macos_version = String::from("26.3");
    }
    fn engine_and_blank(studio: &mut Studio) {
        engine_installed(studio);
        studio.form.macos_version = String::from("  ");
    }
    fn engine_and_invalid_vm(studio: &mut Studio) {
        engine_installed(studio);
        studio.form.vcpus = String::from("0");
    }
    fn installer_downloading(studio: &mut Studio) {
        studio.installer.state = InstallerState::Downloading(String::from("downloading"));
    }
    fn installer_idle(studio: &mut Studio) {
        studio.installer.state = InstallerState::Idle;
    }
    fn installer_ready(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
    }
    fn installer_ready_launched(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
        studio.vm.launched = true;
    }
    fn launch_pending(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
        studio.pending_action = Some(Job::start(ActionKind::Launch));
    }
    fn launch_failed(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
        studio.vm.launched = true;
        studio.vm.launch_error = Some(String::from("qemu exited"));
    }

    let cases = [
        ContinueCase {
            name: "welcome is always allowed",
            step: SetupStep::Welcome,
            setup: |_| {},
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "doctor needs a report",
            step: SetupStep::Doctor,
            setup: |_| {},
            allowed: false,
            reason: "Run the host checks first.",
        },
        ContinueCase {
            name: "doctor waits for its own run",
            step: SetupStep::Doctor,
            setup: doctor_running,
            allowed: false,
            reason: "Host checks are still running.",
        },
        ContinueCase {
            name: "clean doctor report is allowed",
            step: SetupStep::Doctor,
            setup: doctor_clean,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "an advisory must be acknowledged",
            step: SetupStep::Doctor,
            setup: doctor_advisory,
            allowed: false,
            reason: "Acknowledge the advisory findings to continue.",
        },
        ContinueCase {
            name: "acknowledged advisories are allowed",
            step: SetupStep::Doctor,
            setup: doctor_advisory_acked,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "a blocker stops doctor",
            step: SetupStep::Doctor,
            setup: doctor_blocker,
            allowed: false,
            reason: "Fix the blocking checks first.",
        },
        ContinueCase {
            name: "engine must be installed",
            step: SetupStep::Engine,
            setup: |_| {},
            allowed: false,
            reason: "Download and install the selected engine first.",
        },
        ContinueCase {
            name: "installed engine is allowed",
            step: SetupStep::Engine,
            setup: engine_installed,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "configure needs an engine",
            step: SetupStep::Configure,
            setup: |_| {},
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "configure with installed engine is allowed",
            step: SetupStep::Configure,
            setup: engine_installed,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "configure rejects an unsupported macOS version",
            step: SetupStep::Configure,
            setup: engine_and_unsupported,
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "configure rejects a blank macOS version",
            step: SetupStep::Configure,
            setup: engine_and_blank,
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "configure rejects an invalid form",
            step: SetupStep::Configure,
            setup: engine_and_invalid_vm,
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "installer download blocks install",
            step: SetupStep::Install,
            setup: installer_downloading,
            allowed: false,
            reason: "Preparing the macOS installer...",
        },
        ContinueCase {
            name: "pending launch blocks install",
            step: SetupStep::Install,
            setup: launch_pending,
            allowed: false,
            reason: "Starting the VM...",
        },
        ContinueCase {
            name: "missing installer blocks install",
            step: SetupStep::Install,
            setup: installer_idle,
            allowed: false,
            reason: "Installer failed. Press Retry installer to try again.",
        },
        ContinueCase {
            name: "unlaunched vm blocks install",
            step: SetupStep::Install,
            setup: installer_ready,
            allowed: false,
            reason: "Waiting for QEMU to start...",
        },
        ContinueCase {
            name: "launch error blocks install",
            step: SetupStep::Install,
            setup: launch_failed,
            allowed: false,
            reason: "The VM failed to start. Press Start VM to try again.",
        },
        ContinueCase {
            name: "running vm allows install",
            step: SetupStep::Install,
            setup: installer_ready_launched,
            allowed: true,
            reason: "",
        },
    ];
    for step in SetupStep::ALL {
        assert!(
            cases.iter().any(|case| case.step == step),
            "no policy case for {step:?}"
        );
    }
    for case in cases {
        // A fresh root per case: `engine_installed` writes an index that would
        // otherwise make later "no engine yet" cases pass on Linux, whose
        // default channel matches the fixture.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
        (case.setup)(&mut studio);
        let (allowed, reason) = can_continue(&studio, case.step);
        assert_eq!(
            (allowed, reason.as_str()),
            (case.allowed, case.reason),
            "{}",
            case.name
        );
    }
}

fn facts_fixture() -> host_facts::Facts {
    host_facts::Facts {
        filesystem: String::from("NTFS"),
        cpu_vendor: reims_core::prelude::CpuVendor::Intel,
        elevated: true,
        whpx: WhpxState::PendingReboot,
        virtualization_enabled: Some(true),
        hyperv_hypervisor_enabled: true,
        color_depth: Some(32),
        screen_resolution: Some((1920, 1080)),
        logical_cpus: 8,
        physical_cpus: 4,
        kernel_release: Some(String::from("7.2.0-debug+")),
        kvm_accessible: true,
        kvm_ignore_msrs: Some(true),
        udmabuf_accessible: false,
        udmabuf_group: Some(String::from("kvm")),
        desktop_session: true,
        vulkan_loader: false,
        vulkan_probed: false,
        gpu_count: 1,
        identical_gpu_ids: false,
        old_vulkan_loader: false,
        vulkan_ge_13: None,
        vulkan_min_version: None,
        nvidia: false,
        sound_output: Some(true),
        sound_input: Some(false),
        udev_rule_present: true,
        usb_devices_usable: false,
        vm_max_map_count: Some(65530),
        min_ttl_ms: Some(1000),
        xkbcommon_x11_present: true,
        dns_servers: vec!["192.168.1.1".parse().expect("fixture dns")],
        dns_probed: true,
        capture_available: false,
        network_adapters: Vec::new(),
        linux_iproute2_present: false,
        linux_tun_present: false,
        linux_bridge_present: false,
    }
}

#[test]
fn diagnose_builds_preflight_input_from_facts() {
    let os = HostOs::current();
    let facts = facts_fixture();
    let probe = gpu_probe::Probe {
        gpus: vec![gpu_probe::Gpu {
            label: String::from("NVIDIA GeForce RTX 4090"),
            vendor_id: 0x10de,
            device_id: 0x2684,
            kind: String::from("discrete"),
            driver_file: String::from("/icd/nvidia_icd.json"),
        }],
        answered: true,
        identical_ids: true,
        old_loader: true,
    };
    let input = preflight_input(os, &facts, &probe, Some(16_384), 12_288, 2);
    assert_eq!(input.host.os, os);
    assert_eq!(input.host.filesystem, "NTFS");
    assert_eq!(input.host.available_memory_mib, 12_288);
    assert_eq!(input.host.virtualization_enabled, Some(true));
    assert_eq!(input.host.whpx, WhpxState::PendingReboot);
    assert_eq!(input.host.color_depth, Some(32));
    assert!(input.host.elevated);
    assert_eq!(input.host.cpu_vendor, reims_core::prelude::CpuVendor::Intel);
    assert!(input.host.desktop_session);
    assert_eq!(input.host.windowed_vms, 2);

    assert_eq!(input.linux.kernel_release.as_deref(), Some("7.2.0-debug+"));
    assert!(input.linux.kvm_accessible);
    assert!(!input.linux.udmabuf_accessible);
    assert_eq!(input.linux.vm_max_map_count, Some(65_530));
    assert_eq!(input.linux.min_ttl_ms, Some(1000));
    assert!(input.linux.udev_rule_present);
    assert!(!input.linux.usb_devices_usable);
    assert!(input.linux.amd_debug_kernel, "a debug kernel is detected");

    // The probe answered, so its device list wins over `vulkaninfo`.
    assert_eq!(input.vulkan.gpu_count, 1);
    assert!(input.vulkan.identical_gpu_ids);
    assert!(input.vulkan.old_vulkan_loader);
    assert!(input.vulkan.vulkan_loader);
    assert!(input.vulkan.vulkan_probed);

    assert!(input.gpu.nvidia_gpu, "the device label names NVIDIA");
    assert_eq!(input.gpu.planned_memory_mib, 16_384);
    assert_eq!(
        input.gpu.wayland_nvidia,
        std::env::var_os("WAYLAND_DISPLAY").is_some()
    );
    assert!(input.audio.audio_enabled);
    assert_eq!(input.audio.sound_output, Some(true));
    assert_eq!(input.audio.sound_input, Some(false));
    // A probed NVIDIA-only list is a confirmed non-AMD host.
    assert_eq!(input.gpu.amd_gpu, Some(false));
}

#[test]
fn preflight_input_falls_back_to_host_facts_without_a_probe() {
    let facts = host_facts::Facts {
        kernel_release: Some(String::from("7.2.0-generic")),
        vulkan_probed: true,
        gpu_count: 3,
        identical_gpu_ids: true,
        old_vulkan_loader: true,
        ..facts_fixture()
    };
    let input = preflight_input(
        HostOs::current(),
        &facts,
        &gpu_probe::Probe::default(),
        None,
        1024,
        0,
    );
    assert_eq!(input.vulkan.gpu_count, 3);
    assert!(input.vulkan.identical_gpu_ids);
    assert!(input.vulkan.old_vulkan_loader);
    assert!(
        !input.vulkan.vulkan_loader,
        "no probe and no loader is not a loader"
    );
    assert!(input.vulkan.vulkan_probed);
    assert!(!input.gpu.nvidia_gpu);
    assert_eq!(input.gpu.planned_memory_mib, 0, "unknown memory is zero");
    assert!(!input.gpu.wayland_nvidia);
    assert!(!input.linux.amd_debug_kernel);
    assert_eq!(input.host.windowed_vms, 0);
}

#[test]
fn save_settings_writes_valid_toml_and_rejects_zero_ports() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.channel = Channel::Patched;
    studio.form.bridge_port = String::from("9090");
    studio.form.qmp_port = String::from("4455");
    studio.gpu.select = String::from("10de:2684");
    save_settings(&studio).expect("settings saved");

    let path = directory.path().join("settings.toml");
    let saved: StudioSettings = load_toml(&path).expect("settings.toml");
    saved.validate().expect("saved settings are valid");
    assert_eq!(saved.channel, Channel::Patched);
    assert_eq!(saved.bridge_port, 9090);
    assert_eq!(saved.qmp_port, 4455);
    assert_eq!(saved.gpu_select, "10de:2684");

    // Port 0 parses as a number but violates the contract: nothing is written.
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("0");
    let error = save_settings(&studio).expect_err("zero bridge port");
    assert!(error.to_string().contains("bridge_port"), "{error}");
    assert!(!directory.path().join("settings.toml").exists());

    studio.form.bridge_port = String::from("8080");
    studio.form.qmp_port = String::from("0");
    assert!(save_settings(&studio).is_err(), "zero QMP port");
    assert!(!directory.path().join("settings.toml").exists());
}
