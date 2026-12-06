//! Settings-form applicators: edits, validation gate, persistence and progress helpers.
use crate::ActionKind;
use crate::AppError;
use crate::AppResult;
use crate::Field;
use crate::InstallerState;
use crate::SetupStep;
use crate::Studio;
use crate::catalog;
use crate::engine_ready;
use crate::fsutil;
use crate::selected;
use crate::vm::vm_config;
use crate::warning_signature;
use reims_core::prelude::HostOs;
use reims_core::prelude::Settings as StudioSettings;
use reims_core::prelude::Validate;
use reims_core::prelude::size;

/// The first-run wizard may only finish when the VM really boots.
pub(crate) fn setup_succeeded(studio: &Studio) -> bool {
    studio.installer.state.ready() && studio.vm.launched && studio.vm.launch_error.is_none()
}

/// Applies one form edit to the field it belongs to.
///
/// This is the single mapping point for [`Message::Edit`]: widgets send a
/// [`Field`] and a string, nothing else.
pub(crate) fn apply_edit(studio: &mut Studio, field: Field, value: String) {
    match field {
        Field::MacVersion => studio.form.macos_version = value,
        Field::VmName => studio.vm_name = value,
        Field::Ram => studio.form.ram = value,
        Field::Vcpus => studio.form.vcpus = value,
        Field::Resolution => studio.form.resolution = value,
        Field::BridgePort => studio.form.bridge_port = value,
        Field::QmpPort => studio.form.qmp_port = value,
        Field::GpuSelect => studio.gpu.select = value,
        Field::InstallerSource => studio.installer.source = value,
        Field::SnapshotName => studio.snapshots.name = value,
    }
}

/// Returns whether a setup step may advance and why it may not.
pub(crate) fn can_continue(studio: &Studio, step: SetupStep) -> (bool, &'static str) {
    match step {
        SetupStep::Welcome => (true, ""),
        SetupStep::Doctor
            if studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == ActionKind::Doctor) =>
        {
            (false, "Host checks are still running.")
        }
        SetupStep::Doctor => match &studio.doctor.report {
            None => (false, "Run the host checks first."),
            Some(report) if report.has_blocker() => (false, "Fix the blocking checks first."),
            Some(report) => match warning_signature(report) {
                Some(signature)
                    if studio.doctor.warning_signature.as_deref() != Some(signature.as_str()) =>
                {
                    (false, "Acknowledge the advisory findings to continue.")
                }
                _ => (true, ""),
            },
        },
        SetupStep::Engine => {
            if engine_ready(studio) {
                (true, "")
            } else {
                (false, "Download and install the selected engine first.")
            }
        }
        SetupStep::Configure => {
            if studio.form.vm_created {
                (true, "")
            } else if studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == ActionKind::Vm)
            {
                (false, "Creating the VM...")
            } else {
                let version = studio.form.macos_version.trim();
                let version_ok = !version.is_empty()
                    && selected(studio)
                        .is_some_and(|engine| catalog::supports_macos(engine, version));
                if version_ok && vm_config(studio).is_ok() {
                    (true, "")
                } else {
                    (false, "Finish the guest settings before continuing.")
                }
            }
        }
        SetupStep::Install => {
            if matches!(studio.installer.state, InstallerState::Downloading(_)) {
                (false, "Preparing the macOS installer...")
            } else if studio.pending_action.is_some() {
                (false, "Starting the VM...")
            } else if !studio.installer.state.ready() {
                (
                    false,
                    "Installer failed. Press Retry installer to try again.",
                )
            } else if !studio.vm.launched {
                (false, "Waiting for QEMU to start...")
            } else if studio.vm.launch_error.is_some() {
                (
                    false,
                    "The VM failed to start. Press Start VM to try again.",
                )
            } else {
                (true, "")
            }
        }
    }
}

/// The two local TCP ports the launcher parses from the settings form.
///
/// Only the numeric form lives here; the form keeps the raw strings so a typo
/// stays visible in its field instead of being replaced by a default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ports {
    pub(crate) bridge: u16,
    pub(crate) qmp: u16,
}

impl Ports {
    /// Parses both fields, keeping the messages shown next to the form.
    pub(crate) fn parse(bridge: &str, qmp: &str) -> AppResult<Self> {
        let bridge = bridge
            .parse::<u16>()
            .map_err(|_| AppError::Invalid(String::from("bridge port must be a number")))?;
        let qmp = qmp
            .parse::<u16>()
            .map_err(|_| AppError::Invalid(String::from("QMP port must be a number")))?;
        Ok(Self { bridge, qmp })
    }
}

pub(crate) fn save_settings(studio: &Studio) -> AppResult<()> {
    let ports = Ports::parse(&studio.form.bridge_port, &studio.form.qmp_port)?;
    let mut settings = StudioSettings::for_host(HostOs::current());
    settings.channel = studio.channel;
    settings.bridge_port = ports.bridge;
    settings.qmp_port = ports.qmp;
    settings.gpu_select = studio.gpu.select.trim().to_owned();
    settings.validate()?;
    fsutil::write_toml(&studio.portable_root.join("settings.toml"), &settings)
}

/// Human progress line for a toast, e.g. `42% · 1 MiB / 3 MiB`.
pub(crate) fn progress_detail(done: u64, total: u64) -> String {
    done.saturating_mul(100).checked_div(total).map_or_else(
        || format!("{} downloaded", size(done)),
        |percent| format!("{percent}% · {} / {}", size(done), size(total)),
    )
}
