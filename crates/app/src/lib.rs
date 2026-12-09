//! Reims Studio launcher GUI on iced 0.14.
//!
//! First launch is a sequential setup flow: welcome, host checks, engine,
//! macOS version, VM settings, installation and a final summary. After setup
//! the app opens a compact dashboard; advanced controls live in Settings.
//!
//! The binary is a thin wrapper around [`run`]; the launcher state and
//! behaviour live in the `state`, `boot`, `diagnose`, `vm`, `bridge`,
//! `installer` and `settings` modules re-exported below, so its pure UI
//! pieces can be exercised as a library.

// SAFETY scope: one environment variable is set on the main thread before any
// window or runtime thread exists; see `run`.
#![allow(unsafe_code, reason = "select the iced backend before window init")]

mod actions;
mod args;
mod boot;
mod bridge;
mod catalog;
mod cli;
mod cli_cmd;
mod console;
mod constants;
mod diagnose;
mod diagnostics;
mod disk;
mod error;
mod fsutil;
mod gpu_probe;
mod host_facts;
mod host_setup;
mod http;
pub mod i18n;
mod installer;
mod output;
mod pipe_proto;
mod pipe_server;
mod qimg;
mod qmp;
mod screen;
mod settings;
mod snapshot;
mod state;
mod suspend;
mod tray;
mod ui;
mod update_check;
mod vm;

pub use crate::ui::toast::{Kind, Toast};

use crate::actions::{
    CtlClient, CtlReplyKind, engine_catalogs_task, evaluate_engine_update, update,
};
use crate::error::{AppError, AppResult};
use crate::ui::help::HelpEntry;

pub use boot::run;

pub(crate) use boot::needs_fast_tick;
pub(crate) use bridge::{
    GuestTypedClipboard, HostTypedCapture, copy_dropped_file, guest_clipboard_task,
    guest_network_task, guest_paste_pending_task, guest_paste_send_task,
    guest_typed_clipboard_task, host_typed_capture_task, post_clipboard, reset_bridge_session,
    start_bridge, stop_bridge, type_bootstrap_into_guest, typed_clipboard_post_task,
};
pub(crate) use diagnose::{
    apply_doctor_fix, apply_fix_task, apply_post_install, diagnose, finish_doctor, run_doctor,
    warning_signature,
};
pub(crate) use installer::{
    apply_catalog, open_path, open_url, prepare_installer_task, start_install,
};
pub(crate) use settings::{
    apply_edit, can_continue, doctor_report_for_setup, progress_detail, save_settings,
    setup_succeeded,
};
// Items reached from crate root only by tests (`use super::*` in `flow_tests` and
// `provision_tests`); their home modules keep them `pub(crate)` for all builds.
#[cfg(test)]
pub(crate) use boot::{animation_frames_needed, boot_from, bootstrap_settings};
#[cfg(test)]
pub(crate) use diagnose::{diagnose_into, preflight_input};
#[cfg(test)]
pub(crate) use installer::{
    InstallerJob, installer_version, is_udif_dmg, prepare_installer_sync, run_with_progress,
};
#[cfg(test)]
pub(crate) use settings::Ports;
pub(crate) use state::{
    ActionFeedback, ActionKind, ActionResult, CatalogState, DEFAULT_RAM_MIB, Diagnosis, Field,
    InstallerKind, InstallerState, LOG_LINES, Message, Modal, Page, SetupStep, SnapshotConfirm,
    Stage, Studio, TICKS_TO_CLEAR_SENTINEL, VmCreateJob, finish_action, selected,
};
pub(crate) use vm::{
    VmResumeJob, VmStartJob, adopted_vm_started_at, apply_host_settings_sync, count_windowed_vms,
    create_vm, engine_ready, engine_supports_suspend, load_vm_config, provision_vm, read_vm_config,
    render_command, resume_vm_sync, set_vm_display_settings, set_vm_forwards, set_vm_keymap,
    set_vm_settings, start_vm_sync, start_vm_task, suspend_expectation, tool_version,
    vm_create_job, vm_is_running, vm_qmp_socket,
};
#[cfg(test)]
pub(crate) use vm::{kexts_in_order, prepare_guest_agent};

#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod test_support;

#[cfg(test)]
mod provision_tests {
    use crate::catalog::recorded_engine_id;
    use crate::vm::{adopted_vm_started_at, provision_vm, read_extra_args, with_share_path};
    use reims_core::prelude::VmConfig;

    #[test]
    fn reprovisioning_preserves_existing_disk_and_firmware_vars() {
        let root =
            std::env::temp_dir().join(format!("reims-provision-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let firmware = root.join("engines").join("win64-test-1").join("firmware");
        std::fs::create_dir_all(&firmware).expect("firmware dir");
        std::fs::write(firmware.join("OpenCore.qcow2"), b"new-opencore").expect("opencore");
        std::fs::write(firmware.join("OVMF_VARS.fd"), b"bundle-vars").expect("vars");
        let vm_dir = root.join("vms").join("testvm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("disk.qcow2"), b"installed-system").expect("disk");
        std::fs::write(vm_dir.join("OVMF_VARS.fd"), b"vm-vars").expect("vm vars");

        provision_vm(
            &root,
            "win64-test-1",
            &VmConfig::new("testvm"),
            crate::i18n::Locale::ENGLISH,
        )
        .expect("provision");

        assert_eq!(
            std::fs::read(vm_dir.join("disk.qcow2")).expect("disk"),
            b"installed-system",
            "engine switch must never recreate the system disk"
        );
        assert_eq!(
            std::fs::read(vm_dir.join("OVMF_VARS.fd")).expect("vm vars"),
            b"vm-vars",
            "engine switch must not reset firmware variables"
        );
        assert_eq!(
            std::fs::read(firmware.join("OpenCore.qcow2")).expect("opencore"),
            b"new-opencore",
            "OpenCore still refreshes from the new bundle"
        );

        // create_vm makes the VM directory before provisioning; mirror that.
        std::fs::create_dir_all(root.join("vms").join("freshvm")).expect("fresh vm dir");
        provision_vm(
            &root,
            "win64-test-1",
            &VmConfig::new("freshvm"),
            crate::i18n::Locale::ENGLISH,
        )
        .expect("provision");
        assert!(
            root.join("vms").join("freshvm").join("disk.qcow2").exists(),
            "a fresh VM still gets a system disk"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extra_args_are_read_from_both_array_and_string_records() {
        let dir = std::env::temp_dir().join(format!("reims-extra-args-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("vm.toml");

        std::fs::write(
            &path,
            "extra_args = [\"-L\", \"D:/portable macOS/engines/e1/share/qemu\"]\n",
        )
        .expect("toml");
        assert_eq!(
            read_extra_args(&path),
            "-L \"D:/portable macOS/engines/e1/share/qemu\"",
            "array form keeps the quoted -L path a resume needs"
        );

        std::fs::write(&path, "extra_args = \"-L /somewhere\"\n").expect("toml");
        assert_eq!(read_extra_args(&path), "-L /somewhere");

        assert_eq!(read_extra_args(&dir.join("missing.toml")), String::new());

        let bios = std::path::Path::new("D:/portable macOS/engines/e1/share/qemu");
        assert_eq!(
            with_share_path("", bios),
            "-L \"D:/portable macOS/engines/e1/share/qemu\""
        );
        assert_eq!(
            with_share_path("-incoming defer", bios),
            "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer"
        );
        assert_eq!(
            with_share_path(
                "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer",
                bios
            ),
            "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer",
            "an existing share path is left untouched"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adoption_requires_a_live_qemu_pid() {
        let root = std::env::temp_dir().join(format!("reims-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("dir");
        assert_eq!(adopted_vm_started_at(&root), None, "no pidfile");

        std::fs::write(root.join("qemu.pid"), "4294967295").expect("pidfile");
        assert_eq!(adopted_vm_started_at(&root), None, "dead pid");

        std::fs::write(root.join("qemu.pid"), "not-a-pid").expect("pidfile");
        assert_eq!(adopted_vm_started_at(&root), None, "garbage pidfile");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recorded_engine_id_reads_the_vm_record_when_the_bundle_exists() {
        let root =
            std::env::temp_dir().join(format!("reims-recorded-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(recorded_engine_id(&root, "vm1"), None, "no vm dir yet");

        let vm_dir = root.join("vms").join("vm1");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("engine.id"), "win64-development-test\n").expect("engine.id");
        assert_eq!(
            recorded_engine_id(&root, "vm1"),
            None,
            "a recorded id without its bundle on disk does not count"
        );

        let bundle = root.join("engines").join("win64-development-test");
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        std::fs::write(bundle.join("manifest.json"), "{}").expect("manifest");
        assert_eq!(
            recorded_engine_id(&root, "vm1").as_deref(),
            Some("win64-development-test")
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
