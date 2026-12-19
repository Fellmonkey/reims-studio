//! Settings-form applicators: edits, validation gate, persistence and progress helpers.
use crate::ActionKind;
use crate::AppError;
use crate::AppResult;
use crate::Field;
use crate::InstallerKind;
use crate::InstallerState;
use crate::SetupStep;
use crate::Studio;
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
        Field::MacVersion => {
            // An untouched name follows the version: `macos-tahoe` for 26.x,
            // `macos` once the release has no marketing name (`latest`, 27.0).
            // A name the user typed stands, whatever the version becomes.
            let untouched =
                studio.vm.name == crate::macos_version::default_vm_name(&studio.form.macos_version);
            studio.form.macos_version = value;
            if untouched {
                studio.vm.name = crate::macos_version::default_vm_name(&studio.form.macos_version);
            }
            // A picked row (and any edit) settles the inline version list.
            studio.theme.open_dropdown = None;
        }
        Field::VmName => studio.vm.name = value,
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
        Field::ClipboardLimitText => studio.form.clipboard_limit_text_mib = value,
        Field::ClipboardLimitImage => studio.form.clipboard_limit_image_mib = value,
        Field::ClipboardLimitFiles => studio.form.clipboard_limit_files_mib = value,
        Field::Mac => studio.form.mac = value,
        Field::UsbDraft => studio.form.usb_draft = value,
        Field::TargetDisplay => studio.form.target_display = value,
        Field::SharedFolderId => studio.form.shared_folder_id_draft = value,
        Field::SharedFolderPath => studio.form.shared_folder_path_draft = value,
        Field::RawDiskPath => studio.form.raw_disk_path_draft = value,
        Field::AutoInstallGuestLang => studio.form.autoinstall_guest_lang = value,
        Field::ProvisionFullName => studio.form.provision_full_name = value,
        Field::ProvisionAccountName => studio.form.provision_account_name = value,
        Field::ProvisionPassword => studio.form.provision_password = value,
        Field::ProvisionAppearance => {
            if let Ok(appearance) = reims_core::contracts::ProvisionAppearance::from_name(&value) {
                studio.form.provision_appearance = appearance;
            }
        }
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
                // downloaded): a non-empty path to an existing image file
                // is its whole version check, beside the ordinary
                // guest-settings validation (which also refuses a blanked-out
                // source via the path). Otherwise the selected engine must
                // exist and the selector must be one the chosen installer
                // source can install; the engine range is advisory and does
                // not narrow it (15.2 stays allowed under 26.4+). An
                // uninstallable selector reports its own sentence naming the
                // newest supported family.
                let existing_disk = studio.installer.kind == InstallerKind::ExistingDisk;
                let engine_selected = selected(studio).is_some();
                let kind = studio.installer.kind;
                let version_problem = (!existing_disk && engine_selected)
                    .then(|| {
                        crate::vm::macos_version_error(
                            kind,
                            &studio.form.macos_version,
                            studio.locale.active,
                        )
                    })
                    .flatten();
                let version_ok = existing_disk
                    || (engine_selected
                        && version_problem.is_none()
                        && crate::vm::macos_version_supported(kind, &studio.form.macos_version));
                // A raw passthrough names a device, not a file: its
                // check is the device spelling (the contract validation
                // behind `vm_config` judges it again, with the path).
                let raw_passthrough = existing_disk && studio.form.raw_disk_passthrough;
                let source_ok = !existing_disk
                    || (raw_passthrough
                        && reims_core::contracts::is_raw_device_path(
                            studio.form.raw_disk_path_draft.trim(),
                        ))
                    || std::path::Path::new(studio.installer.source.trim()).is_file();
                if version_ok && source_ok && vm_config(studio).is_ok() {
                    (true, String::new())
                } else {
                    (
                        false,
                        version_problem.unwrap_or_else(|| tr("continue-guest-settings")),
                    )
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

/// The bridge port the guest-agent plist in `share/` was last
/// rendered with, when one is there to read.
///
/// This is the most honest host-side source for "the port the
/// installed guest agent still uses": `prepare_guest_agent` renders
/// exactly this plist (and is re-run at every bridge start), and the
/// guest pulls exactly this file when guest tools are (re)installed
/// — so the port in it is the port the agent boots with until the
/// next reinstall, whatever `settings.toml` has said since. The
/// agent's own copy inside the guest is not readable from the host.
pub(crate) fn guest_agent_port_in(root: &std::path::Path) -> Option<u16> {
    let plist = std::fs::read_to_string(root.join("share").join("reims-clip-agent.plist")).ok()?;
    parse_guest_agent_port(&plist)
}

/// Extracts the `REIMS_BRIDGE_PORT` value from a rendered guest
/// plist: the `<string>` element right after the key.
pub(crate) fn parse_guest_agent_port(plist: &str) -> Option<u16> {
    let after_key = plist.split_once("<key>REIMS_BRIDGE_PORT</key>")?.1;
    let start = after_key.find("<string>")? + "<string>".len();
    let rest = &after_key[start..];
    rest[..rest.find("</string>")?].trim().parse().ok()
}

/// The port the installed guest agent effectively still uses: the
/// `share/` plist's port when one was rendered, else the bridge
/// port the settings file held before the pending save (what the
/// bridge served — and the agent was installed against — most
/// recently). The settings fallback covers a portable root whose
/// share was never rendered by this build.
pub(crate) fn effective_guest_agent_port(root: &std::path::Path) -> u16 {
    guest_agent_port_in(root).unwrap_or_else(|| bridge_port_in(root))
}

/// Whether saving `new_port` strands the installed guest agent on
/// another port: `Some(old)` (the port it keeps using until guest
/// tools are reinstalled) when the save changes the effective port,
/// `None` when they match and no warning is owed.
pub(crate) fn bridge_port_agent_warning(effective_agent_port: u16, new_port: u16) -> Option<u16> {
    (effective_agent_port != new_port).then_some(effective_agent_port)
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

#[cfg(test)]
mod tests {
    use super::{
        bridge_port_agent_warning, effective_guest_agent_port, guest_agent_port_in,
        parse_guest_agent_port,
    };

    const PLIST_18080: &str = "<plist><dict>\
        <key>REIMS_BRIDGE_PORT</key>\n<string>18080</string>\
        </dict></plist>";

    #[test]
    fn guest_plist_port_parses_the_rendered_value() {
        assert_eq!(parse_guest_agent_port(PLIST_18080), Some(18080));
        assert_eq!(parse_guest_agent_port("no key here"), None);
        assert_eq!(
            parse_guest_agent_port("<key>REIMS_BRIDGE_PORT</key><string>nope</string>"),
            None
        );
        assert_eq!(parse_guest_agent_port("<key>REIMS_BRIDGE_PORT</key>"), None);
    }

    #[test]
    fn effective_agent_port_prefers_the_share_plist_over_settings() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 9090\nqmp_port = 4444\n",
        )
        .expect("settings fixture");
        // No rendered plist yet: the previous settings value is the
        // effective port.
        assert_eq!(guest_agent_port_in(root), None);
        assert_eq!(effective_guest_agent_port(root), 9090);

        // Once rendered, the plist wins — including over a settings
        // file changed since (the agent still boots with the plist's
        // port until it reinstalls).
        std::fs::create_dir_all(root.join("share")).expect("share dir");
        std::fs::write(root.join("share/reims-clip-agent.plist"), PLIST_18080)
            .expect("plist fixture");
        assert_eq!(guest_agent_port_in(root), Some(18080));
        assert_eq!(effective_guest_agent_port(root), 18080);
    }

    #[test]
    fn bridge_port_warning_fires_only_when_the_save_changes_the_port() {
        assert_eq!(bridge_port_agent_warning(8080, 8080), None);
        assert_eq!(bridge_port_agent_warning(8080, 18080), Some(8080));
        assert_eq!(bridge_port_agent_warning(18080, 8080), Some(18080));
    }

    /// Writes a `share/` guest plist rendered with `port`, the file
    /// the installed guest agent pulls its bridge port from.
    fn write_share_plist(root: &std::path::Path, port: u16) {
        let share = root.join("share");
        std::fs::create_dir_all(&share).expect("share dir");
        std::fs::write(
            share.join("reims-clip-agent.plist"),
            format!("<key>REIMS_BRIDGE_PORT</key>\n<string>{port}</string>"),
        )
        .expect("plist fixture");
    }

    #[test]
    fn saving_a_new_bridge_port_warns_the_agent_still_uses_the_old_one() {
        use crate::test_support::boot_with_root;
        use crate::ui::theme::Tone;
        use crate::{Message, update};

        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_share_plist(directory.path(), 8080);
        studio.form.bridge_port = String::from("18080");

        let _ = update(&mut studio, Message::SaveSettings);

        assert_eq!(studio.status.tone, Tone::Success);
        let toast = studio
            .toasts
            .items()
            .iter()
            .find(|toast| toast.title.contains("still uses port 8080"))
            .expect("stale-port warning toast");
        assert_eq!(toast.kind, crate::ui::toast::Kind::Warning);
        let (label, message) = toast.action.as_ref().expect("reinstall action");
        assert_eq!(
            label.resolve(&crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)),
            "Reinstall"
        );
        assert!(matches!(message, Message::ReinstallGuestAgent));
        // The save itself still lands with the new port.
        let raw = std::fs::read_to_string(directory.path().join("settings.toml"))
            .expect("saved settings");
        assert!(raw.contains("bridge_port = 18080"), "{raw}");
    }

    #[test]
    fn saving_the_same_bridge_port_pops_no_stale_warning() {
        use crate::test_support::boot_with_root;
        use crate::ui::theme::Tone;
        use crate::{Message, update};

        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_share_plist(directory.path(), 8080);
        studio.form.bridge_port = String::from("8080");

        let _ = update(&mut studio, Message::SaveSettings);

        assert_eq!(studio.status.tone, Tone::Success);
        assert!(
            studio
                .toasts
                .items()
                .iter()
                .all(|toast| toast.action.is_none()),
            "matching ports owe no warning: {:?}",
            studio.toasts.items()
        );
    }
}
