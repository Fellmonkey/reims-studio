//! Reims Studio launcher GUI on iced 0.15.0-dev (pinned git rev in
//! `crates/app/Cargo.toml`, `vello-cpu` renderer).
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
mod app_integration;
mod apps_registry;
mod args;
mod autoinstall;
#[cfg(feature = "bench-api")]
#[doc(hidden)]
pub mod bench_api;
mod boot;
mod bridge;
mod catalog;
mod cli;
mod cli_cmd;
mod console;
mod constants;
mod datamigrate;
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
mod launch_app;
mod log_view;
mod macos_version;
mod mcp;
mod output;
mod pipe_bridge;
mod pipe_proto;
mod pipe_server;
mod provision;
mod qimg;
mod qmp;
mod screen;
mod settings;
mod snapshot;
mod state;
pub mod stream_engine;
mod stream_profile;
mod stream_session;
mod suspend;
mod tray;
mod ui;
mod update_check;
mod vm;
mod vm_clone;
mod vm_delete;
mod vm_inventory;
mod vm_paths;
mod vm_storage_move;

pub use crate::ui::toast::{Kind, Toast};
pub use macos_version::{
    MacOsVersion, MacOsVersionError, default_vm_name, marketing_name, offered_versions,
    supports_macos_range,
};

use crate::actions::{
    CtlClient, CtlReplyKind, engine_catalogs_task, evaluate_engine_update, update,
};
use crate::error::{AppError, AppResult};
use crate::ui::help::HelpEntry;

pub use boot::run;

pub(crate) use boot::needs_fast_tick;
// Test-only at the crate root: production code calls it inside `boot`.
#[cfg(test)]
pub(crate) use boot::tick_interval;
pub(crate) use bridge::{
    GuestAgentState, GuestDnsState, GuestTypedClipboard, HostTypedCapture, copy_dropped_file,
    current_clipboard_policy, current_dns_config, dns_test_task, frontmost_clipboard_write_task,
    frontmost_paste_press_task, guest_agent_state, guest_clipboard_stats_task, guest_dns_state,
    guest_network_task, guest_paste_pending_task, guest_paste_send_task,
    guest_typed_clipboard_task, host_drag_token, host_typed_capture_task, method_for_capture,
    post_clipboard, start_bridge, stop_bridge, typed_clipboard_post_task,
};
pub(crate) use diagnose::{
    apply_doctor_fix, apply_fix_task, apply_post_install, diagnose, finish_doctor, run_doctor,
    warning_signature,
};
pub(crate) use installer::{
    apply_catalog, open_path, open_url, prepare_installer_task, start_install,
};
pub(crate) use settings::{
    apply_edit, bridge_port_agent_warning, bridge_port_for, bridge_port_in, can_continue,
    doctor_report_for_setup, effective_guest_agent_port, progress_detail, save_settings,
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
    ActionFeedback, ActionKind, ActionResult, CatalogState, DEFAULT_RAM_MIB, Diagnosis,
    DiagnosticsDialogData, DiskImportState, Field, InstallerKind, InstallerState, Message, Modal,
    Page, PendingResizeView, SetupStep, SnapshotConfirm, Stage, Studio, TICKS_TO_CLEAR_SENTINEL,
    VmConfirm, VmCreateJob, finish_action, selected,
};
pub(crate) use vm::engine_supports_window_stream;
#[cfg(test)]
pub(crate) use vm::kexts_in_order;
pub(crate) use vm::{
    VmRestartError, VmRestartJob, VmRestartOutcome, VmResumeJob, VmStartJob, adopted_vm_started_at,
    adopted_vm_started_at_with, apply_host_settings_sync, count_windowed_vms, create_vm,
    engine_ready, engine_supports_host_drag, engine_supports_suspend, load_vm_config, provision_vm,
    read_vm_config, render_command, restart_vm_sync, resume_vm_sync, set_vm_audio,
    set_vm_autoinstall, set_vm_clipboard_policy, set_vm_default_view_mode, set_vm_disk_bus,
    set_vm_disk_cache, set_vm_disk_extended_l2, set_vm_disk_size, set_vm_display_settings,
    set_vm_dns_config, set_vm_forwards, set_vm_graphics, set_vm_headless_max_res,
    set_vm_idle_pause, set_vm_idle_pause_delay, set_vm_keymap, set_vm_mac, set_vm_network,
    set_vm_pkg_helper, set_vm_raw_disk, set_vm_resolution, set_vm_settings, set_vm_shared_folders,
    set_vm_sizing, set_vm_usb_devices, set_vm_verbose, start_disk_import_task, start_vm_sync,
    start_vm_task, suspend_expectation, tool_version, vm_create_job, vm_is_running, vm_qmp_socket,
    vm_start_job_for_entry,
};
pub(crate) use vm_clone::clone_vm_sync;
pub(crate) use vm_delete::{VmDeleteError, VmDeleteOutcome, delete_vm_sync};

#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod vm_storage_move_tests;
#[cfg(test)]
mod vm_storage_tests;

#[cfg(test)]
mod provision_tests;
