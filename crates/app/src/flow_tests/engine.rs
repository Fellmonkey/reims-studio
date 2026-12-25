//! Engine and VM-lifecycle flow tests: bundled tools, installer
//! pipeline, catalog fallback, dashboard actions, suspension and
//! restart. Split out of `flow_tests.rs` to keep every file
//! reviewable.

use super::write_index;
use crate::ActionKind;
use crate::CatalogState;
use crate::CtlClient;
use crate::CtlReplyKind;
use crate::InstallerJob;
use crate::InstallerKind;
use crate::InstallerState;
use crate::Message;
use crate::SetupStep;
use crate::apply_catalog;
use crate::can_continue;
use crate::host_setup::set_portable_env;
use crate::installer_version;
use crate::is_udif_dmg;
use crate::kexts_in_order;
use crate::prepare_installer_sync;
use crate::run_with_progress;
use crate::state::Job;
use crate::stop_bridge;
use crate::test_support::{boot_with_root, suspended_info};
use crate::ui::screens::dashboard;
use crate::ui::theme::Notice;
use crate::ui::theme::Tone;
use crate::update;
use crate::vm::vm_config;
use reims_core::prelude::VmConfig;
use reims_platform::HostMetrics;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering;

#[test]
fn a_suspended_vm_offers_resume_and_discard_only() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.suspend.info = Some(suspended_info(&studio));
    assert_eq!(
        dashboard::state(
            &studio,
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .0,
        "suspended"
    );
    let actions = dashboard::actions(&studio);
    assert!(actions.resume && actions.discard);
    assert!(!actions.start && !actions.stop && !actions.snapshot && !actions.suspend);
}

#[test]
fn vm_restart_refuses_a_suspended_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.suspend.info = Some(suspended_info(&studio));

    let _ = update(&mut studio, Message::RestartVm);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Resume or discard"),
        "{}",
        studio.status.text
    );
    assert!(studio.pending_action.is_none());
}

#[test]
fn vm_restarted_success_marks_the_vm_running() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.pending_action = Some(Job::start(ActionKind::Restart));

    let config = VmConfig::new(studio.vm.name.clone());
    let _ = update(
        &mut studio,
        Message::VmRestarted(Ok(crate::VmRestartOutcome {
            config,
            was_running: true,
            stopped: true,
        })),
    );
    assert!(studio.vm.launched);
    assert!(studio.vm.started_at.is_some());
    assert!(studio.vm.launch_error.is_none());
    assert!(studio.vm_config.is_some());
    assert!(studio.pending_action.is_none());
    stop_bridge(&mut studio);
}

#[test]
fn vm_restarted_error_distinguishes_stopped_from_still_running() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());

    // Start half failed after the stop: the VM is off, with the launch error.
    studio.vm.launched = true;
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    let _ = update(
        &mut studio,
        Message::VmRestarted(Err(crate::VmRestartError {
            message: String::from("start boom"),
            was_running: true,
            stopped: true,
            suspended: false,
        })),
    );
    assert!(!studio.vm.launched);
    assert_eq!(
        studio.vm.launch_error.as_deref(),
        Some("start boom"),
        "partial stop must surface as a launch failure"
    );
    assert!(studio.pending_action.is_none());

    // Stop half failed: the running VM is untouched and stays launched.
    studio.vm.launched = true;
    studio.vm.launch_error = None;
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    let _ = update(
        &mut studio,
        Message::VmRestarted(Err(crate::VmRestartError {
            message: String::from("stop boom"),
            was_running: true,
            stopped: false,
            suspended: false,
        })),
    );
    assert!(studio.vm.launched, "a failed stop must not fake a stop");
    assert!(studio.vm.launch_error.is_none());
    assert_eq!(studio.status.tone, Tone::Error);
}

#[test]
fn an_attached_installer_is_ready_at_boot() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut config = VmConfig::new(String::from("macos-tahoe"));
    config.installer_attached = true;
    let path = directory.path().join("vms/macos-tahoe/vm.toml");
    std::fs::create_dir_all(path.parent().expect("vm dir")).expect("create vm dir");
    std::fs::write(&path, toml::to_string(&config).expect("serialize")).expect("write vm.toml");
    assert!(boot_with_root(directory.path()).installer.state.ready());

    config.installer_attached = false;
    std::fs::write(&path, toml::to_string(&config).expect("serialize")).expect("write vm.toml");
    assert!(!boot_with_root(directory.path()).installer.state.ready());
}

#[test]
fn a_blank_screen_dump_never_replaces_the_last_preview() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let good = crate::screen::Frame {
        handle: iced::widget::image::Handle::from_rgba(1, 1, vec![255, 0, 0, 255]),
        width: 1,
        height: 1,
        blank: false,
    };
    let _ = update(&mut studio, Message::ScreenCaptured(Ok(good)));
    assert!(studio.preview.frame.is_some());

    let blank = crate::screen::Frame {
        handle: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
        width: 1,
        height: 1,
        blank: true,
    };
    let _ = update(&mut studio, Message::ScreenCaptured(Ok(blank)));
    assert!(!studio.preview.frame.as_ref().expect("last frame").blank);

    studio.vm.launched = true;
    studio.preview.error = Some(String::from("QMP is not answering"));
    let _ = update(
        &mut studio,
        Message::VmCommandDone {
            kind: crate::actions::ctl::CtlReplyKind::Stop,
            result: Ok(String::from("stopped")),
        },
    );
    assert!(studio.preview.error.is_none());
    assert!(studio.preview.frame.is_some());
}

#[test]
fn portable_env_sets_home_for_bundled_tools() {
    let root = Path::new("C:/ReimsStudio");
    let mut command = Command::new("reims-util");
    set_portable_env(&mut command, root);
    let values: Vec<_> = command
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key.to_str(), value.to_str())))
        .collect();
    assert!(
        values
            .iter()
            .any(|(key, value)| *key == Some("HOME") && *value == root.to_str())
    );
    assert!(values.iter().any(|(key, value)| {
        *key == Some("XDG_CACHE_HOME") && *value == root.join("cache").to_str()
    }));
}

#[test]
#[ignore = "needs a locally installed engine bundle"]
fn bundled_reims_util_creates_firmware_without_an_msys2_shell() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/engines");
    // The bundled helper is `reims-util.exe` on Windows and `reims-util` on
    // Linux; accept either so the nightly test is host-independent. A host
    // without a locally installed engine bundle skips instead of failing.
    let installed = std::fs::read_dir(&root).ok().and_then(|entries| {
        entries.flatten().find_map(|entry| {
            ["reims-util.exe", "reims-util"]
                .into_iter()
                .map(|name| entry.path().join("bin").join(name))
                .find(|util| util.is_file())
                .map(|util| (entry.path(), util))
        })
    });
    let Some((_bundle, util)) = installed else {
        eprintln!(
            "skipping: no installed engine bundle under {}",
            root.display()
        );
        return;
    };
    let directory = tempfile::tempdir().expect("temp dir");
    let vm = directory.path();
    let mut command = Command::new(&util);
    set_portable_env(&mut command, directory.path());
    command
        .current_dir(vm)
        .args(["opencore", "-o", "OpenCore.qcow2"]);
    let output = command.output().expect("reims-util");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(vm.join("OpenCore.qcow2").is_file());
    assert!(vm.join("OVMF_CODE.fd").is_file());
    assert!(vm.join("OVMF_VARS.fd").is_file());
}

#[test]
#[ignore = "needs locally built reims-ctl and reims-util"]
fn registers_vm_with_bundled_reims_ctl() {
    // Skip, do not fail, when the nightly host has no locally built tools.
    let (Some(ctl_path), Some(util_path)) = (
        std::env::var_os("REIMS_TEST_CTL"),
        std::env::var_os("REIMS_TEST_UTIL"),
    ) else {
        eprintln!("skipping: REIMS_TEST_CTL/REIMS_TEST_UTIL are not set");
        return;
    };
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    let engine = reims_engine_mgr::engine_dir(root, id);
    std::fs::create_dir_all(engine.join("bin")).expect("engine bin");
    std::fs::create_dir_all(engine.join("firmware")).expect("engine firmware");
    std::fs::write(
        engine.join("firmware").join("OVMF_CODE.fd"),
        vec![0u8; 4096],
    )
    .expect("ovmf code");
    // Host-aware names: `.exe` on Windows, bare names on Linux.
    std::fs::copy(
        &ctl_path,
        engine
            .join("bin")
            .join(reims_engine_mgr::Tool::ReimsCtl.file_name()),
    )
    .expect("copy ctl");
    std::fs::copy(
        &util_path,
        engine
            .join("bin")
            .join(reims_engine_mgr::Tool::ReimsUtil.file_name()),
    )
    .expect("copy util");
    std::fs::write(
        engine
            .join("bin")
            .join(reims_engine_mgr::Tool::Qemu.file_name()),
        b"qemu",
    )
    .expect("fake qemu");
    let bios = engine.join("share").join("qemu");
    std::fs::create_dir_all(&bios).expect("bios dir");
    std::fs::write(bios.join("kvmvapic.bin"), b"rom").expect("rom");
    let vm_dir = root.join("vms").join("macos-tahoe");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    for name in [
        "disk.qcow2",
        "OpenCore.qcow2",
        "installer.img",
        "OVMF_VARS.fd",
    ] {
        std::fs::write(vm_dir.join(name), vec![0u8; 4096]).expect("vm file");
    }
    let mut studio = boot_with_root(root);
    studio.installed_engine_id = Some(String::from(id));
    studio.vm.name = String::from("macos-tahoe");
    let config = vm_config(&studio).expect("valid config");
    let client = CtlClient::for_studio(&studio).expect("ctl client");
    client
        .register(
            &config,
            studio.installer.kind == InstallerKind::Offline,
            &studio.gpu.select,
        )
        .expect("register VM");
    client
        .register(
            &config,
            studio.installer.kind == InstallerKind::Offline,
            &studio.gpu.select,
        )
        .expect("re-register VM");
    let config_text = std::fs::read_to_string(
        crate::actions::ctl::ctl_vm_dir(root, "macos-tahoe").join("vm.toml"),
    )
    .expect("ctl config");
    assert!(config_text.contains("extra_args"));
    assert!(config_text.contains("\"-L\""));
    assert!(
        client
            .run(["show", "macos-tahoe"])
            .expect("show")
            .contains("macos-tahoe")
    );
}

#[test]
fn installer_version_maps_wizard_versions_to_reims_util_slugs() {
    assert_eq!(installer_version("26.4"), "tahoe");
    assert_eq!(installer_version("15"), "sequoia");
    assert_eq!(installer_version("15.2"), "sequoia");
    assert_eq!(installer_version("10.15.7"), "catalina");
    assert_eq!(installer_version("10.14.6"), "mojave");
    assert_eq!(installer_version("10.13"), "high-sierra");
    assert_eq!(installer_version("macOS Tahoe"), "tahoe");
    assert_eq!(installer_version(""), "latest");
    // Build ids are case-sensitive: never lowercase `25G83` into `25g83`.
    assert_eq!(installer_version("25G83"), "25G83");
    assert_eq!(installer_version("macOS 25G83"), "25G83");
}

#[test]
fn udif_dmg_trailer_is_recognised() {
    let directory = tempfile::tempdir().expect("temp dir");
    let dmg = directory.path().join("recovery.dmg");
    let mut bytes = vec![0u8; 1024];
    bytes[512..516].copy_from_slice(b"koly");
    std::fs::write(&dmg, bytes).expect("write");
    assert!(is_udif_dmg(&dmg).expect("probe"));
    std::fs::write(&dmg, vec![0u8; 1024]).expect("rewrite");
    assert!(!is_udif_dmg(&dmg).expect("probe"));
}

#[test]
fn install_step_waits_for_the_installer_and_the_launch() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!can_continue(&studio, SetupStep::Install).0);
    studio.installer.state = InstallerState::Ready;
    assert!(!can_continue(&studio, SetupStep::Install).0);
    studio.vm.launched = true;
    assert!(can_continue(&studio, SetupStep::Install).0);
}

#[test]
fn catalog_falls_back_to_the_cached_index() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    write_index(directory.path());
    apply_catalog(&mut studio, Err(String::from("network down")));
    assert_eq!(studio.catalog_state, CatalogState::Cached);
    assert_eq!(studio.engines.len(), 1);
    assert!(studio.status.text.contains("Offline"));
}

#[test]
fn stopping_a_vm_clears_its_running_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.vm.launched = true;
    studio.vm.status = Some(String::from("running"));
    let _ = update(
        &mut studio,
        Message::VmCommandDone {
            kind: CtlReplyKind::Stop,
            result: Ok(String::from("stopped")),
        },
    );
    assert!(!studio.vm.launched);
    assert!(studio.vm.status.is_none());
}

#[test]
fn dashboard_enables_only_the_actions_its_state_allows() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let stopped = dashboard::actions(&studio);
    assert!(stopped.start && stopped.snapshot);
    assert!(!stopped.stop && !stopped.status && !stopped.eject);
    // Restart/force-stop need a running VM; delete is offered while stopped.
    assert!(!stopped.restart && !stopped.force_stop && stopped.delete);

    // A suspend snapshot does not block deletion (it is discarded with it).
    studio.suspend.info = Some(suspended_info(&studio));
    let suspended = dashboard::actions(&studio);
    assert!(suspended.delete && !suspended.start && !suspended.restart);
    studio.suspend.info = None;

    studio.vm.launched = true;
    let running = dashboard::actions(&studio);
    assert!(!running.start && !running.snapshot);
    assert!(running.stop && running.status);
    assert!(running.restart && running.force_stop && !running.delete);

    // Busy work disables restart and delete; force-stop stays the escape
    // hatch while launched.
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    let restarting = dashboard::actions(&studio);
    assert!(!restarting.restart && restarting.force_stop);
    studio.pending_action = None;
    studio.vm.launched = false;
    studio.vm.deleting = true;
    assert!(!dashboard::actions(&studio).delete);
    studio.vm.deleting = false;
    studio.snapshots.busy = true;
    assert!(!dashboard::actions(&studio).delete);
    studio.snapshots.busy = false;

    studio.vm_config = Some(VmConfig::new(reims_engine_mgr::DEFAULT_VM));
    assert!(dashboard::actions(&studio).eject);
    studio.vm_config.as_mut().unwrap().installer_attached = false;
    assert!(!dashboard::actions(&studio).eject);
}

#[test]
fn telemetry_replies_reach_the_dashboard_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let metrics = HostMetrics {
        total_memory_mib: 16_384,
        available_memory_mib: 8_192,
        logical_cpus: 8,
        physical_cpus: Some(4),
        cpu_usage_percent: 25,
        volume_total_bytes: 500_000,
        volume_free_bytes: 200_000,
        volume_mount: String::from("C:\\"),
        tracked_file_bytes: 10_000,
    };
    studio.metrics.busy = true;
    let _ = update(&mut studio, Message::MetricsFetched(metrics.clone()));
    assert!(!studio.metrics.busy);
    assert_eq!(studio.metrics.host, Some(metrics));
    assert_eq!(crate::ui::telemetry::meters(&studio).len(), 3);

    studio.preview.busy = true;
    let _ = update(
        &mut studio,
        Message::ScreenCaptured(Err(String::from("no QMP"))),
    );
    assert!(!studio.preview.busy);
    assert_eq!(studio.preview.error.as_deref(), Some("no QMP"));
}

#[cfg(windows)]
fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("@echo off\r\n{body}")).expect("script");
}

#[cfg(unix)]
fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(path, format!("#!/bin/sh\nset -eu\n{body}")).expect("script");
    let mut permissions = std::fs::metadata(path)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("script mode");
}

/// One JSON progress line the fake `reims-util` prints.
#[cfg(windows)]
fn progress_line(text: &str) -> String {
    format!("echo {text}\r\n")
}

#[cfg(unix)]
fn progress_line(text: &str) -> String {
    format!("echo '{text}'\n")
}

/// A minimal UDIF DMG: the `koly` trailer is what `is_udif_dmg` looks for.
fn udif_fixture() -> Vec<u8> {
    let mut bytes = vec![0u8; 2048];
    bytes[..8].copy_from_slice(b"udifdata");
    let length = bytes.len();
    bytes[length - 512..length - 508].copy_from_slice(b"koly");
    bytes
}

/// A fake `qemu-img` that copies its input to its output, standing in for the
/// real DMG -> raw conversion.
#[cfg(windows)]
const QEMU_IMG_SHIM: &str = "copy /y \"%7\" \"%8\"\r\n";

#[cfg(unix)]
const QEMU_IMG_SHIM: &str = "cp \"$7\" \"$8\"\n";

#[test]
fn installer_pipeline_converts_dmg_and_reports_progress() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_dir = root.join("vms").join("macos-tahoe");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let installers = root.join("installers");
    std::fs::create_dir_all(&installers).expect("installers dir");
    let source_bytes = udif_fixture();
    let source = installers.join("recovery.dmg");
    std::fs::write(&source, &source_bytes).expect("installer source");
    assert!(
        is_udif_dmg(&source).expect("probe"),
        "the fixture must drive the conversion branch"
    );

    let util = root.join(if cfg!(windows) {
        "reims-util.cmd"
    } else {
        "reims-util"
    });
    // JSON-escape the path so the fake tool prints a single valid JSON string:
    // Windows separators become `\\`, which parses back to one backslash.
    let image = source.display().to_string().replace('\\', "\\\\");
    write_script(
        &util,
        &[
            progress_line("starting download"),
            progress_line(r#"{"event":"progress","done":128,"total":512}"#),
            progress_line(r#"{"event":"progress","done":512,"total":512}"#),
            progress_line(&format!(
                r#"{{"event":"done","result":{{"image":"{image}"}}}}"#
            )),
        ]
        .concat(),
    );
    // `prepare_installer_sync` runs whatever image path it is given, so the
    // shim works on both hosts without a real qemu-img binary.
    let qemu_img = root.join(if cfg!(windows) {
        "qemu-img.cmd"
    } else {
        "qemu-img"
    });
    write_script(&qemu_img, QEMU_IMG_SHIM);

    let done = std::sync::atomic::AtomicU64::new(0);
    let total = std::sync::atomic::AtomicU64::new(0);
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    prepare_installer_sync(InstallerJob {
        util: &util,
        img: &qemu_img,
        kind: InstallerKind::Online,
        version: "tahoe",
        full_version: "26.4",
        custom: "",
        portable_root: root,
        installers: &installers,
        installer_dir: &vm_dir,
        done: &done,
        total: &total,
        tr: &english,
    })
    .expect("installer prepared");

    assert_eq!(done.load(Ordering::Relaxed), 512, "last progress wins");
    assert_eq!(total.load(Ordering::Relaxed), 512);
    let prepared = std::fs::read(vm_dir.join("installer.img")).expect("installer image");
    assert_eq!(prepared, source_bytes);
    assert!(!vm_dir.join("installer.img.part").exists());

    // An `error` event fails the run even when reims-util exits successfully.
    let failing = root.join(if cfg!(windows) {
        "reims-util-fail.cmd"
    } else {
        "reims-util-fail"
    });
    write_script(
        &failing,
        &[
            progress_line("not json at all"),
            progress_line(r#"{"event":"error","message":"recovery image unavailable"}"#),
        ]
        .concat(),
    );
    let mut command = Command::new(&failing);
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let error = run_with_progress(&mut command, &done, &total, &english).expect_err("error event");
    assert!(error.contains("recovery image unavailable"), "{error}");
}

#[test]
fn is_udif_dmg_handles_short_and_missing_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let short = directory.path().join("short.img");
    std::fs::write(&short, vec![0u8; 511]).expect("short fixture");
    assert!(!is_udif_dmg(&short).expect("short probe"));

    let exact = directory.path().join("exact.dmg");
    let mut bytes = vec![0u8; 512];
    bytes[..4].copy_from_slice(b"koly");
    std::fs::write(&exact, &bytes).expect("exact fixture");
    assert!(is_udif_dmg(&exact).expect("exact probe"));

    let trailing = directory.path().join("trailing.dmg");
    let mut bytes = vec![0u8; 4096];
    let length = bytes.len();
    bytes[length - 512..length - 508].copy_from_slice(b"koly");
    std::fs::write(&trailing, &bytes).expect("trailer fixture");
    assert!(is_udif_dmg(&trailing).expect("trailer probe"));

    let misplaced = directory.path().join("misplaced.dmg");
    let mut bytes = vec![0u8; 4096];
    bytes[100..104].copy_from_slice(b"koly");
    std::fs::write(&misplaced, &bytes).expect("misplaced fixture");
    assert!(!is_udif_dmg(&misplaced).expect("misplaced probe"));

    let missing = directory.path().join("missing.dmg");
    assert!(
        is_udif_dmg(&missing).is_err(),
        "a missing file is an error, not a raw image"
    );
}

#[test]
fn kexts_follow_set_toml_order() {
    let directory = tempfile::tempdir().expect("temp dir");
    let guest = directory.path().join("guest");
    for name in [
        "Lilu.kext",
        "VirtualSMC.kext",
        "WhateverGreen.kext",
        "Unlisted.kext",
    ] {
        std::fs::create_dir_all(guest.join(name)).expect("kext dir");
    }
    std::fs::write(guest.join("Notes.txt"), b"not a kext").expect("plain file");
    std::fs::write(
        guest.join("set.toml"),
        "BundlePath = \"VirtualSMC.kext\"\n\
         BundlePath = \"Lilu.kext\"\n\
         BundlePath = \"Missing.kext\"\n\
         BundlePath = \"WhateverGreen.kext\"\n",
    )
    .expect("set.toml");

    let names = |paths: Vec<PathBuf>| -> Vec<String> {
        paths
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    };
    let ordered = kexts_in_order(
        &guest,
        &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH),
    )
    .expect("set.toml order");
    assert_eq!(
        names(ordered),
        ["VirtualSMC.kext", "Lilu.kext", "WhateverGreen.kext"],
        "OpenCore's Kernel > Add order is set.toml order"
    );

    std::fs::remove_file(guest.join("set.toml")).expect("drop set.toml");
    let fallback = kexts_in_order(
        &guest,
        &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH),
    )
    .expect("alphabetical fallback");
    assert_eq!(
        names(fallback),
        [
            "Lilu.kext",
            "Unlisted.kext",
            "VirtualSMC.kext",
            "WhateverGreen.kext"
        ],
        "older bundles fall back to sorted kext folders"
    );

    assert!(
        kexts_in_order(
            &directory.path().join("absent"),
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .is_err(),
        "a missing guest folder is an error"
    );
}

#[test]
fn restart_requires_second_click() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::RestartHost);
    assert!(!studio.bridge.restart_confirm);
    assert_eq!(studio.status, Notice::info("No restart is pending."));

    studio.bridge.restart_pending = true;
    let _ = update(&mut studio, Message::RestartHost);
    assert!(
        studio.bridge.restart_confirm,
        "the first click only arms the restart"
    );
    assert!(
        studio.bridge.restart_pending,
        "the first click must never restart the PC"
    );
    assert_eq!(
        studio.status,
        Notice::warning("Click Restart PC again to confirm the restart.")
    );
    // The confirmed second click is deliberately not dispatched: it would
    // really reboot the machine running this test.

    // A pending WHPX reboot arms the same confirmation.
    let mut studio = boot_with_root(directory.path());
    studio.doctor.whpx_pending_reboot = true;
    let _ = update(&mut studio, Message::RestartHost);
    assert!(studio.bridge.restart_confirm);
    assert!(!studio.bridge.restart_pending);
}

/// The shipped desktop entry must not pass positional arguments: the app
/// rejects them, and no MimeType is advertised, so `%U` would only ever
/// hand it file arguments it cannot open.
#[test]
fn desktop_entry_passes_no_positional_arguments() {
    let desktop = include_str!("../../assets/reims-studio.desktop");
    let exec = desktop
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .expect("Exec line");
    assert_eq!(exec, "reims-studio", "Exec must name the binary alone");
    assert!(
        !desktop.contains("MimeType="),
        "no MimeType is advertised, so no file arguments are expected"
    );
}
