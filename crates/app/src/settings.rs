//! Settings-form applicators: edits, validation gate, persistence and progress helpers.
use crate::ActionKind;
use crate::AppError;
use crate::AppResult;
use crate::Field;
use crate::InstallerKind;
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

/// The first-run wizard may only finish when the VM really boots. An
/// existing-disk VM is prepared by the disk import instead of an
/// installer download, so its readiness reads that state.
pub(crate) fn setup_succeeded(studio: &Studio) -> bool {
    let prepared = if studio.installer.kind == InstallerKind::ExistingDisk {
        studio.disk_import.state.ready()
    } else {
        studio.installer.state.ready()
    };
    prepared && studio.vm.launched && studio.vm.launch_error.is_none()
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
        Field::DiskSize => studio.form.disk_size_gib = value,
        Field::Resolution => studio.form.resolution = value,
        Field::BridgePort => studio.form.bridge_port = value,
        Field::QmpPort => studio.form.qmp_port = value,
        Field::GpuSelect => studio.gpu.select = value,
        Field::InstallerSource => studio.installer.source = value,
        Field::SnapshotName => studio.snapshots.name = value,
        Field::ResizeSize => studio.snapshots.resize_draft = value,
    }
}

/// The Doctor report as the setup Doctor step judges it. On a fresh install
/// (no engine installed yet) the engine bundle's not-ready finding — code
/// `"engine"`, a "cannot read …manifest.json" message — is expected noise:
/// the next setup step installs the engine. The view, the ack signature and
/// the continue gate all read the report through this one filter so they can
/// never disagree (an unfiltered signature would demand an ack for a
/// checkbox the step never shows). The stored report itself is untouched.
pub(crate) fn doctor_report_for_setup(
    studio: &Studio,
    report: &reims_platform::PreflightReport,
) -> reims_platform::PreflightReport {
    let mut shown = report.clone();
    if studio.installed_engine_id.is_none() {
        shown
            .findings
            .retain(|finding| !(finding.code == "engine" && finding.message.contains("manifest")));
    }
    shown
}

/// Returns whether a setup step may advance and why it may not.
pub(crate) fn can_continue(studio: &Studio, step: SetupStep) -> (bool, String) {
    let tr = |key: &str| studio.locale.tr(key);
    match step {
        SetupStep::Welcome => (true, String::new()),
        SetupStep::Doctor
            if studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == ActionKind::Doctor) =>
        {
            (false, tr("continue-doctor-running"))
        }
        SetupStep::Doctor => match &studio.doctor.report {
            None => (false, tr("continue-doctor-first")),
            Some(report) => {
                let shown = doctor_report_for_setup(studio, report);
                if shown.has_blocker() {
                    (false, tr("continue-doctor-blockers"))
                } else {
                    match warning_signature(&shown) {
                        Some(signature)
                            if studio.doctor.warning_signature.as_deref()
                                != Some(signature.as_str()) =>
                        {
                            (false, tr("continue-doctor-ack"))
                        }
                        _ => (true, String::new()),
                    }
                }
            }
        },
        SetupStep::Engine => {
            if engine_ready(studio) {
                (true, String::new())
            } else {
                (false, tr("continue-engine-first"))
            }
        }
        SetupStep::Configure => {
            if studio.form.vm_created {
                (true, String::new())
            } else if studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == ActionKind::Vm)
            {
                (false, tr("continue-vm-creating"))
            } else {
                // An existing disk needs no macOS version (nothing is
                // downloaded and no engine range applies): a non-empty
                // path to an existing image file is its whole version
                // check, beside the ordinary guest-settings validation
                // (which also refuses a blanked-out source via the path).
                let existing_disk = studio.installer.kind == InstallerKind::ExistingDisk;
                let version = studio.form.macos_version.trim();
                let version_ok = existing_disk
                    || (!version.is_empty()
                        && selected(studio)
                            .is_some_and(|engine| catalog::supports_macos(engine, version)));
                let source_ok = !existing_disk
                    || std::path::Path::new(studio.installer.source.trim()).is_file();
                if version_ok && source_ok && vm_config(studio).is_ok() {
                    (true, String::new())
                } else {
                    (false, tr("continue-guest-settings"))
                }
            }
        }
        SetupStep::Install => {
            // An existing-disk VM waits on the disk import where an
            // installer VM waits on the installer preparation; the
            // launch half of the gate is shared.
            let preparing = if studio.installer.kind == InstallerKind::ExistingDisk {
                matches!(studio.disk_import.state, crate::DiskImportState::Running)
            } else {
                matches!(studio.installer.state, InstallerState::Downloading(_))
            };
            let prepared = if studio.installer.kind == InstallerKind::ExistingDisk {
                studio.disk_import.state.ready()
            } else {
                studio.installer.state.ready()
            };
            if preparing {
                (false, tr("continue-installer-preparing"))
            } else if studio.pending_action.is_some() {
                (false, tr("continue-vm-starting"))
            } else if !prepared {
                (false, tr("continue-installer-failed"))
            } else if !studio.vm.launched {
                (false, tr("continue-qemu-waiting"))
            } else if studio.vm.launch_error.is_some() {
                (false, tr("continue-vm-failed"))
            } else {
                (true, String::new())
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

/// The bridge port stored in the portable `settings.toml` — the same
/// file the form seeds its bridge-port field from and
/// [`save_settings`] writes back. An unreadable settings file falls
/// back to the host default port. Used where no form is in reach
/// (the `reims-ctl start` host-drop env in `actions::ctl`).
pub(crate) fn bridge_port_in(root: &std::path::Path) -> u16 {
    reims_core::contracts::load_toml::<StudioSettings>(&root.join("settings.toml")).map_or_else(
        |_| StudioSettings::for_host(HostOs::current()).bridge_port,
        |settings| settings.bridge_port,
    )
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
pub(crate) fn progress_detail(done: u64, total: u64, tr: &crate::i18n::Translator) -> String {
    done.saturating_mul(100).checked_div(total).map_or_else(
        || {
            tr.format_args(
                "act-progress-downloaded",
                Some(&crate::i18n::make_args([(
                    "done",
                    crate::i18n::owned_arg(size(done)),
                )])),
            )
        },
        |percent| {
            tr.format_args(
                "act-progress-line",
                Some(&crate::i18n::make_args([
                    ("pct", crate::i18n::num_arg(percent)),
                    ("done", crate::i18n::owned_arg(size(done))),
                    ("total", crate::i18n::owned_arg(size(total))),
                ])),
            )
        },
    )
}
