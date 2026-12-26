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
        Field::StorageDir => studio.form.storage_dir_draft = value,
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
///
/// Borrows the report when no finding is filtered; the filtered copy is
/// memoized per report fingerprint so a frame never re-runs the filter.
pub(crate) fn doctor_report_for_setup<'a>(
    studio: &Studio,
    report: &'a reims_platform::PreflightReport,
) -> std::borrow::Cow<'a, reims_platform::PreflightReport> {
    if studio.installed_engine_id.is_some() {
        return std::borrow::Cow::Borrowed(report);
    }
    let fingerprint = setup_report_fingerprint(studio, report);
    SETUP_REPORT.with(|cache| {
        let mut cache = cache.borrow_mut();
        let fresh = cache
            .as_ref()
            .is_some_and(|(cached, _, _)| *cached == fingerprint);
        if !fresh {
            let shown = setup_shown(studio, report);
            let signature = crate::warning_signature(&shown);
            *cache = Some((fingerprint, shown.into_owned(), signature));
        }
        match cache.as_ref() {
            Some((_, shown, _)) => std::borrow::Cow::Owned(shown.clone()),
            None => std::borrow::Cow::Borrowed(report),
        }
    })
}

/// The report as the setup views show it: the engine-bundle noise finding
/// removed while no engine is installed yet, borrowed otherwise.
fn setup_shown<'a>(
    studio: &Studio,
    report: &'a reims_platform::PreflightReport,
) -> std::borrow::Cow<'a, reims_platform::PreflightReport> {
    if studio.installed_engine_id.is_some() {
        return std::borrow::Cow::Borrowed(report);
    }
    let mut shown = report.clone();
    shown
        .findings
        .retain(|finding| !(finding.code == "engine" && finding.message.contains("manifest")));
    std::borrow::Cow::Owned(shown)
}

/// Content fingerprint of everything the setup views derive from a Doctor
/// report: the findings' full text and the engine filter's input. Hashing is
/// allocation-free, unlike the filter's clone and the signature's sort.
fn setup_report_fingerprint(studio: &Studio, report: &reims_platform::PreflightReport) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    studio.installed_engine_id.is_none().hash(&mut hasher);
    report.findings.len().hash(&mut hasher);
    for finding in &report.findings {
        finding.code.hash(&mut hasher);
        finding.level.label().hash(&mut hasher);
        finding.variant.hash(&mut hasher);
        finding.message.hash(&mut hasher);
        finding.params.hash(&mut hasher);
    }
    hasher.finish()
}

thread_local! {
    /// Last derived setup report view, by [`setup_report_fingerprint`]:
    /// the engine-filtered report and its warning signature.
    static SETUP_REPORT: std::cell::RefCell<
        Option<(u64, reims_platform::PreflightReport, Option<String>)>,
    > = const { std::cell::RefCell::new(None) };
}

/// [`crate::warning_signature`] of the setup view of `report`, memoized per
/// report fingerprint: the Doctor step asks for it several times per frame
/// and it sorts every finding's formatted code and message.
pub(crate) fn setup_warning_signature(
    studio: &Studio,
    report: &reims_platform::PreflightReport,
) -> Option<String> {
    let fingerprint = setup_report_fingerprint(studio, report);
    SETUP_REPORT.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached, _, signature)) = cache.as_ref()
            && *cached == fingerprint
        {
            return signature.clone();
        }
        let shown = setup_shown(studio, report);
        let signature = crate::warning_signature(&shown);
        *cache = Some((fingerprint, shown.into_owned(), signature.clone()));
        signature
    })
}

thread_local! {
    /// Last gate verdict per setup step, by input fingerprint. The UI is
    /// single-threaded and `can_continue` takes `&Studio` from the render
    /// path, so the memo keeps its own interior mutability: a verdict is a
    /// pure function of the fingerprinted inputs.
    static CONTINUE_GATE: std::cell::RefCell<crate::state::ContinueGate> =
        std::cell::RefCell::new(crate::state::ContinueGate::default());
}

/// Returns whether a setup step may advance and why it may not.
///
/// The footer asks this several times per frame; a verdict is reused until
/// an input's fingerprint ([`continue_gate_fingerprint`]) changes, so the
/// expensive parts of [`continue_verdict`] (the preflight report clone, the
/// installer-source probe, the VM form validation) stay off the render path.
pub(crate) fn can_continue(studio: &Studio, step: SetupStep) -> (bool, String) {
    let fingerprint = continue_gate_fingerprint(studio, step);
    if let Some(cached) = CONTINUE_GATE.with(|gate| gate.borrow().cached(step, fingerprint)) {
        return cached;
    }
    let verdict = continue_verdict(studio, step);
    CONTINUE_GATE.with(|gate| gate.borrow_mut().store(step, fingerprint, verdict.clone()));
    verdict
}

/// The uncached gate decision: the policy for one step, given the current
/// state and the filesystem answers it names.
fn continue_verdict(studio: &Studio, step: SetupStep) -> (bool, String) {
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
                    match setup_warning_signature(studio, shown.as_ref()) {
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
                    || existing_disk_source_ok(
                        raw_passthrough,
                        &studio.form.raw_disk_path_draft,
                        || std::path::Path::new(studio.installer.source.trim()).is_file(),
                    );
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

/// The ExistingDisk source rule: a raw passthrough names a device, anything
/// else must point at an existing image file. `source_is_file` is a closure
/// so the filesystem probe (possibly a network path) runs only when the
/// raw-device spelling did not already answer. Pure over its inputs, so both
/// branches are table-tested on any host.
fn existing_disk_source_ok(
    raw_passthrough: bool,
    raw_path: &str,
    source_is_file: impl FnOnce() -> bool,
) -> bool {
    (raw_passthrough && reims_core::contracts::is_raw_device_path(raw_path.trim()))
        || source_is_file()
}

/// Fingerprint of every input [`continue_verdict`] reads for `step`: the
/// step, the locale (the reasons are translated), the pending action and the
/// step's own fields.
///
/// Filesystem answers (installer source exists, engine bundle installed) are
/// not hashed: they are re-probed whenever the field naming them changes,
/// and the action behind a Continue revalidates for real.
fn continue_gate_fingerprint(studio: &Studio, step: SetupStep) -> u64 {
    use std::hash::{Hash as _, Hasher as _};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    step.index().hash(&mut hasher);
    studio.locale.active.hash(&mut hasher);
    hash_debug(
        &mut hasher,
        &studio.pending_action.as_ref().map(|job| job.kind),
    );
    match step {
        SetupStep::Welcome => {}
        SetupStep::Doctor => {
            match studio.doctor.report.as_ref() {
                Some(report) => setup_report_fingerprint(studio, report).hash(&mut hasher),
                None => 0_u8.hash(&mut hasher),
            }
            studio.doctor.warning_signature.hash(&mut hasher);
        }
        SetupStep::Engine => {
            studio.engine_install.installing.hash(&mut hasher);
            studio.installed_engine_id.hash(&mut hasher);
            hash_selected_engine(&mut hasher, studio);
        }
        SetupStep::Configure => {
            studio.form.vm_created.hash(&mut hasher);
            hash_debug(&mut hasher, &studio.installer.kind);
            hash_selected_engine(&mut hasher, studio);
            studio.form.macos_version.hash(&mut hasher);
            studio.installer.source.hash(&mut hasher);
            studio.form.raw_disk_passthrough.hash(&mut hasher);
            studio.form.raw_disk_path_draft.hash(&mut hasher);
            studio.form.storage_dir_draft.hash(&mut hasher);
            // The ExistingDisk gate probes the image file's existence; fold a
            // cheap identity of the probed path into the fingerprint so a
            // background download (or a vanished file) invalidates the cached
            // verdict without any field changing.
            if studio.installer.kind == InstallerKind::ExistingDisk
                && !studio.form.raw_disk_passthrough
            {
                hash_file_identity(
                    &mut hasher,
                    std::path::Path::new(studio.installer.source.trim()),
                );
            }
            hash_vm_form(&mut hasher, studio);
        }
        SetupStep::Install => {
            hash_debug(&mut hasher, &studio.installer.kind);
            hash_debug(&mut hasher, &studio.installer.state);
            hash_debug(&mut hasher, &studio.disk_import.state);
            studio.pending_action.is_some().hash(&mut hasher);
            studio.vm.launched.hash(&mut hasher);
            studio.vm.launch_error.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// The selected engine's id, or `None`: part of `engine_ready` and of the
/// Configure gate.
fn hash_selected_engine(hasher: &mut std::collections::hash_map::DefaultHasher, studio: &Studio) {
    use std::hash::Hash as _;

    selected(studio)
        .map(|engine| engine.engine_id.as_str())
        .hash(hasher);
    // A catalog refresh can replace the row behind the same index.
    studio.engines.len().hash(hasher);
}

/// The [`crate::vm::vm_config`] inputs of the form: every studio field the
/// VM form builder reads, so an edit invalidates the Configure verdict.
fn hash_vm_form(hasher: &mut std::collections::hash_map::DefaultHasher, studio: &Studio) {
    use std::hash::Hash as _;

    let form = &studio.form;
    studio.vm.name.hash(hasher);
    form.ram.hash(hasher);
    form.vcpus.hash(hasher);
    form.disk_size_gib.hash(hasher);
    form.storage_dir_draft.hash(hasher);
    form.resolution.hash(hasher);
    form.forward_ssh.hash(hasher);
    form.forward_smb.hash(hasher);
    form.forward_screen_sharing.hash(hasher);
    hash_debug(hasher, &form.network_mode);
    form.network_uplink_guid.hash(hasher);
    form.network_uplink_name.hash(hasher);
    form.autoinstall_enabled.hash(hasher);
    form.autoinstall_guest_lang.hash(hasher);
    form.autoinstall_sla_accepted.hash(hasher);
    form.provision_enabled.hash(hasher);
    form.provision_full_name.hash(hasher);
    form.provision_account_name.hash(hasher);
    hash_debug(hasher, &form.provision_appearance);
    form.provision_sla_accepted.hash(hasher);
    form.lock_aspect_ratio.hash(hasher);
    form.displays.hash(hasher);
    form.auto_resolution.hash(hasher);
    form.borderless.hash(hasher);
    form.drop_to_guest.hash(hasher);
    form.ime_bridge.hash(hasher);
    form.guest_tools.hash(hasher);
    hash_debug(hasher, &form.clipboard);
    hash_debug(hasher, &form.keymap);
    form.audio.hash(hasher);
    hash_debug(hasher, &form.graphics);
    hash_debug(hasher, &form.disk_bus);
    form.disk_extended_l2.hash(hasher);
    hash_debug(hasher, &form.disk_cache);
}

/// Hashes a value through its `Debug` spelling without allocating the text:
/// most contract types derive `Debug` but not `Hash`, and the gate only asks
/// whether the value changed.
fn hash_debug(
    hasher: &mut std::collections::hash_map::DefaultHasher,
    value: &impl std::fmt::Debug,
) {
    use std::hash::Hasher as _;

    /// Forwards `fmt::Write` chunks into the hasher.
    struct HashSink<'a>(&'a mut std::collections::hash_map::DefaultHasher);

    impl std::fmt::Write for HashSink<'_> {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0.write(text.as_bytes());
            Ok(())
        }
    }

    let _ = std::fmt::write(&mut HashSink(hasher), format_args!("{value:?}"));
}

/// Hashes a cheap identity of `path` — whether it exists, its length and its
/// modified time — enough to notice a file appearing, disappearing or being
/// replaced without reading its contents. Missing files hash a distinguishing
/// sentinel, so an absent probe never collides with an empty present one.
fn hash_file_identity(
    hasher: &mut std::collections::hash_map::DefaultHasher,
    path: &std::path::Path,
) {
    use std::hash::Hash as _;

    match std::fs::metadata(path) {
        Ok(metadata) => {
            true.hash(hasher);
            metadata.len().hash(hasher);
            // Modified time: many filesystems report second granularity, so
            // length alone could miss an in-place rewrite of the same size.
            metadata.modified().ok().hash(hasher);
        }
        Err(_) => false.hash(hasher),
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
/// (headless creation and the guest CLI).
pub(crate) fn bridge_port_in(root: &std::path::Path) -> u16 {
    reims_core::contracts::load_toml::<StudioSettings>(&root.join("settings.toml")).map_or_else(
        |_| StudioSettings::for_host(HostOs::current()).bridge_port,
        |settings| settings.bridge_port,
    )
}

/// The bridge port the served guest-tools conf in `guest-tools/` was
/// last rendered with, when one is there to read.
///
/// This is the most honest host-side source for "the port the
/// installed guest agent still uses": `prepare_guest_agent` renders
/// exactly this conf (and is re-run at every bridge start), and the
/// guest pulls exactly this file when guest tools are (re)installed
/// — so the port in it is the port the agent boots with until the
/// next reinstall, whatever `settings.toml` has said since. The
/// agent's own copy inside the guest is not readable from the host.
/// A pre-conf install is still read from the old `share/` plist, so an
/// upgrade discovers the port it must keep listening on.
pub(crate) fn guest_agent_port_in(root: &std::path::Path) -> Option<u16> {
    if let Ok(conf) = std::fs::read_to_string(root.join("guest-tools").join("guest-tools.conf"))
        && let Some(port) = parse_conf_port(&conf)
    {
        return Some(port);
    }
    let plist = std::fs::read_to_string(root.join("share").join("reims-clip-agent.plist")).ok()?;
    parse_guest_agent_port(&plist)
}

/// The `port=` value of a served `guest-tools.conf` (one `key=value`
/// per line), when it parses as a TCP port.
pub(crate) fn parse_conf_port(conf: &str) -> Option<u16> {
    conf_value(conf, "port").and_then(|value| value.parse().ok())
}

/// The `legacy_port=` values of a served `guest-tools.conf`, in file order:
/// the previous agent ports the bridge keeps listening on (and the
/// management guestfwd keeps mapped) until every installed agent and root
/// daemon has migrated to `port=`. Multiple lines are allowed so two
/// consecutive port changes never strand an agent still on the first port.
pub(crate) fn parse_conf_legacy_ports(conf: &str) -> Vec<u16> {
    conf_values(conf, "legacy_port")
        .filter_map(|value| value.parse::<u16>().ok())
        .collect()
}

/// First value of `key=` in a flat conf.
fn conf_value<'a>(conf: &'a str, key: &str) -> Option<&'a str> {
    conf_values(conf, key).next()
}

/// Every value of `key=` in a flat conf, in file order.
fn conf_values<'a>(conf: &'a str, key: &str) -> impl Iterator<Item = &'a str> {
    conf.lines().filter_map(move |line| {
        let (name, value) = line.trim_end_matches('\r').split_once('=')?;
        (name.trim() == key).then(|| value.trim())
    })
}

/// Every agent port recorded in `guest-tools/guest-tools.conf` (current
/// first, then legacy ports), when one is there to read; an older `share/`
/// plist supplies the current port on a pre-conf install.
pub(crate) fn guest_agent_ports_in(root: &std::path::Path) -> Vec<u16> {
    if let Ok(conf) = std::fs::read_to_string(root.join("guest-tools").join("guest-tools.conf")) {
        let mut ports = Vec::new();
        if let Some(port) = parse_conf_port(&conf) {
            ports.push(port);
        }
        ports.extend(parse_conf_legacy_ports(&conf));
        if !ports.is_empty() {
            return ports;
        }
    }
    std::fs::read_to_string(root.join("share").join("reims-clip-agent.plist"))
        .ok()
        .and_then(|plist| parse_guest_agent_port(&plist))
        .into_iter()
        .collect()
}

/// The previous agent ports recorded in `guest-tools/guest-tools.conf`,
/// when one is there to read (the dual-listen/guestfwd grace ports).
pub(crate) fn guest_agent_legacy_ports_in(root: &std::path::Path) -> Vec<u16> {
    let Ok(conf) = std::fs::read_to_string(root.join("guest-tools").join("guest-tools.conf"))
    else {
        return Vec::new();
    };
    let mut ports = parse_conf_legacy_ports(&conf);
    if ports.is_empty()
        && let Some(port) = parse_conf_port(&conf)
    {
        ports.push(port);
    }
    ports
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
    write_settings(&studio.portable_root.join("settings.toml"), &settings)
}

/// Read-modify-writes `settings.toml`: every key this launcher knows takes
/// the new value, while unknown keys (a newer launcher's field, a
/// hand-written extra) stay in the document instead of being dropped by the
/// round trip through `Settings`.
fn write_settings(path: &std::path::Path, settings: &StudioSettings) -> AppResult<()> {
    let mut document: toml::Table = match std::fs::read_to_string(path) {
        Ok(raw) => toml::from_str(&raw).unwrap_or_default(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(error) => return Err(AppError::io(error)),
    };
    match toml::Value::try_from(settings)? {
        toml::Value::Table(known) => {
            for (key, value) in known {
                document.insert(key, value);
            }
        }
        other => {
            return Err(AppError::Task(format!(
                "settings serialized to {}, not a table",
                other.type_str()
            )));
        }
    }
    fsutil::write_toml(path, &document)
}

/// Reads, migrates and validates `settings.toml`.
///
/// Unknown keys are ignored here (and kept in the file by
/// [`save_settings`]); a document from an older schema is migrated; a
/// document from a newer launcher is read best-effort and left untouched on
/// disk, so a downgrade does not destroy its fields.
///
/// # Errors
///
/// Returns the I/O, TOML, contract or validation failure as text; the caller
/// decides whether to back the file up and recreate it.
pub(crate) fn load_settings(root: &std::path::Path) -> Result<StudioSettings, String> {
    let path = root.join("settings.toml");
    let raw = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
    let mut document: toml::Table = toml::from_str(&raw).map_err(|error| error.to_string())?;
    let current = reims_core::contracts::SETTINGS_SCHEMA_VERSION;
    let version = document
        .get("schema_version")
        .and_then(toml::Value::as_integer)
        .and_then(|version| u32::try_from(version).ok())
        .unwrap_or(0);
    if version < current {
        migrate_settings(&mut document, version);
    } else if version > current {
        // A newer launcher wrote this file: read what this build
        // understands, keep every other key, and leave the file's own
        // version alone (the in-memory stamp satisfies the contract).
        document.insert(
            String::from("schema_version"),
            toml::Value::Integer(i64::from(current)),
        );
    }
    let known = known_settings_keys();
    document.retain(|key, _| known.contains_key(key));
    let settings: StudioSettings = toml::Value::Table(document)
        .try_into()
        .map_err(|error: toml::de::Error| error.to_string())?;
    settings.validate().map_err(|error| error.to_string())?;
    Ok(settings)
}

/// Every key `Settings` understands, derived from the contract itself: a
/// probe value keeps `skip_serializing_if` fields (`gpu_select`) in the
/// table, so a new contract field cannot be forgotten here.
fn known_settings_keys() -> toml::Table {
    let probe = StudioSettings {
        gpu_select: String::from("probe"),
        ..StudioSettings::for_host(HostOs::current())
    };
    match toml::Value::try_from(probe) {
        Ok(toml::Value::Table(table)) => table,
        _ => toml::Table::new(),
    }
}

/// Migrates a settings document up to the current schema version.
///
/// v1 is the first versioned schema, so no field has moved yet: an
/// unversioned file is treated as v1 and stamped with the current version.
/// A future bump adds one arm per old version here.
fn migrate_settings(document: &mut toml::Table, _from: u32) {
    // v1 is the first versioned schema: no field has moved yet. A future
    // bump matches on `_from` here, one arm per old version, before the
    // document is stamped with the current version.
    document.insert(
        String::from("schema_version"),
        toml::Value::Integer(i64::from(reims_core::contracts::SETTINGS_SCHEMA_VERSION)),
    );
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

    /// An unknown key (a newer launcher's field) must not look like
    /// corruption: the file is not renamed `.bak` nor reset to defaults,
    /// and a later save keeps the key.
    #[test]
    fn unknown_settings_keys_are_kept_instead_of_resetting_the_file() {
        use crate::test_support::boot_with_root;
        use reims_core::prelude::Channel;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"development\"\nbridge_port = 9090\nqmp_port = 4444\ngpu_select = \"10de:2204\"\nfuture_key = \"kept\"\n",
        )
        .expect("settings fixture");
        let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let (settings, notice) = crate::bootstrap_settings(root, &english);
        assert!(
            notice.is_none(),
            "an unknown key is not corruption: {notice:?}"
        );
        assert_eq!(settings.channel, Channel::Development);
        assert_eq!(settings.bridge_port, 9090);
        assert_eq!(settings.gpu_select, "10de:2204");
        assert!(!root.join("settings.toml.bak").exists());

        let mut studio = boot_with_root(root);
        studio.form.bridge_port = String::from("18080");
        super::save_settings(&studio).expect("saves");
        let raw = std::fs::read_to_string(root.join("settings.toml")).expect("saved settings");
        assert!(raw.contains("future_key = \"kept\""), "{raw}");
        assert!(raw.contains("bridge_port = 18080"), "{raw}");
    }

    /// An unversioned (pre-schema) file migrates instead of resetting: its
    /// channel and ports survive.
    #[test]
    fn an_unversioned_settings_file_is_migrated_with_its_values() {
        use reims_core::prelude::Channel;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "channel = \"development\"\nbridge_port = 9090\nqmp_port = 4444\n",
        )
        .expect("settings fixture");
        let loaded = super::load_settings(root).expect("migrates");
        assert_eq!(
            loaded.schema_version,
            reims_core::contracts::SETTINGS_SCHEMA_VERSION
        );
        assert_eq!(loaded.channel, Channel::Development);
        assert_eq!(loaded.bridge_port, 9090);
        assert_eq!(loaded.qmp_port, 4444);
    }

    /// A file from a newer launcher is read best-effort and left exactly as
    /// written: a downgrade must not destroy fields it does not know.
    #[test]
    fn a_newer_settings_schema_is_read_without_rewriting_the_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let raw = "schema_version = 99\nchannel = \"patched\"\nbridge_port = 9091\nqmp_port = 4445\nfuture_key = 7\n";
        std::fs::write(root.join("settings.toml"), raw).expect("settings fixture");
        let loaded = super::load_settings(root).expect("read best-effort");
        assert_eq!(loaded.bridge_port, 9091);
        assert_eq!(loaded.qmp_port, 4445);
        assert_eq!(
            std::fs::read_to_string(root.join("settings.toml")).expect("file kept"),
            raw
        );
    }

    /// The setup report view and its warning signature are memoized by the
    /// report's content: an unchanged report never re-filters or re-sorts,
    /// and a changed one recomputes.
    #[test]
    fn the_setup_report_view_is_memoized_by_report_content() {
        use reims_platform::{Finding, Level, PreflightReport};

        let (_directory, mut studio) = crate::test_support::test_studio();
        studio.installed_engine_id = None;
        let finding = |code: &'static str, level: Level, message: &str| Finding {
            code,
            level,
            variant: "",
            params: Vec::new(),
            message: message.to_owned(),
        };
        let mut report = PreflightReport {
            findings: vec![finding("advisory", Level::Warning, "advisory finding")],
            disable_video_decode: false,
            allow_wgpu: false,
            gpu_selection: reims_platform::GpuSelection::Default,
        };
        let first = super::setup_warning_signature(&studio, &report);
        assert!(first.is_some());
        assert_eq!(super::setup_warning_signature(&studio, &report), first);

        report.findings[0].message = String::from("changed finding");
        let changed = super::setup_warning_signature(&studio, &report);
        assert_ne!(changed, first, "a changed report recomputes");

        // The engine-bundle noise finding is filtered on a fresh install,
        // in the signature and in the panel's report view alike.
        report.findings.push(finding(
            "engine",
            Level::Blocker,
            "cannot read manifest.json",
        ));
        assert_eq!(super::setup_warning_signature(&studio, &report), changed);
        assert_eq!(
            super::doctor_report_for_setup(&studio, &report)
                .findings
                .len(),
            1
        );

        // With an engine recorded nothing is filtered.
        studio.installed_engine_id = Some(String::from("eng"));
        assert_eq!(
            super::doctor_report_for_setup(&studio, &report)
                .findings
                .len(),
            2
        );
    }

    /// The ExistingDisk source rule: a raw device spelling answers without
    /// the filesystem probe, everything else falls back to it.
    #[test]
    fn the_existing_disk_source_rule_skips_the_file_probe_for_a_raw_device() {
        let mut probes = 0;
        assert!(super::existing_disk_source_ok(false, "", || {
            probes += 1;
            true
        }));
        assert_eq!(probes, 1, "an image source is probed once");
        assert!(!super::existing_disk_source_ok(false, "", || false));

        // A platform-independent device spelling (the check is textual).
        assert!(
            reims_core::contracts::is_raw_device_path("/dev/sdb"),
            "fixture must be a device path"
        );
        assert!(super::existing_disk_source_ok(true, "/dev/sdb", || {
            panic!("the file probe must not run for a raw device")
        }));
        // The raw toggle with a non-device spelling still falls back.
        assert!(super::existing_disk_source_ok(true, "not-a-device", || {
            true
        }));
        assert!(!super::existing_disk_source_ok(
            true,
            "not-a-device",
            || false
        ));
    }

    /// The gate fingerprint covers every input class: unchanged state keeps
    /// it, and a form edit, a source change, a locale switch or a pending
    /// action each invalidate it.
    #[test]
    fn the_continue_gate_fingerprint_changes_with_every_gate_input() {
        use crate::SetupStep;

        let (_directory, mut studio) = crate::test_support::test_studio();
        let fingerprint =
            |studio: &crate::Studio, step| super::continue_gate_fingerprint(studio, step);
        assert_eq!(
            fingerprint(&studio, SetupStep::Configure),
            fingerprint(&studio, SetupStep::Configure),
            "unchanged state keeps the fingerprint"
        );
        assert_ne!(
            fingerprint(&studio, SetupStep::Configure),
            fingerprint(&studio, SetupStep::Doctor),
            "each step has its own verdict"
        );

        struct Mutation {
            label: &'static str,
            apply: fn(&mut crate::Studio),
        }
        let mutations = [
            Mutation {
                label: "a VM form edit",
                apply: |studio| studio.form.vcpus = String::from("1"),
            },
            Mutation {
                label: "an installer source change",
                apply: |studio| studio.installer.source = String::from("installer.img"),
            },
            Mutation {
                label: "a locale switch",
                apply: |studio| studio.locale.set_explicit(crate::i18n::Locale::RUSSIAN),
            },
            Mutation {
                label: "a pending action",
                apply: |studio| {
                    studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Vm));
                },
            },
        ];
        for Mutation { label, apply } in mutations {
            let before = fingerprint(&studio, SetupStep::Configure);
            apply(&mut studio);
            assert_ne!(
                fingerprint(&studio, SetupStep::Configure),
                before,
                "{label} must invalidate the cached Configure verdict"
            );
        }
    }

    /// The Configure fingerprint covers the filesystem answer the gate probes:
    /// an existing-disk image that appears (a background download landing)
    /// must invalidate the cached verdict without any field changing.
    #[test]
    fn the_configure_gate_fingerprint_changes_when_the_existing_disk_file_appears() {
        use crate::InstallerKind;
        use crate::SetupStep;

        let (directory, mut studio) = crate::test_support::test_studio();
        studio.installer.kind = InstallerKind::ExistingDisk;
        let image = directory.path().join("installer.img");
        let image = image.to_string_lossy().into_owned();
        studio.installer.source = image.clone();
        studio.form.raw_disk_path_draft = image.clone();
        studio.form.raw_disk_passthrough = false;

        let absent = super::continue_gate_fingerprint(&studio, SetupStep::Configure);
        std::fs::write(directory.path().join("installer.img"), b"disk").expect("create image");
        let present = super::continue_gate_fingerprint(&studio, SetupStep::Configure);
        assert_ne!(
            absent, present,
            "the fingerprint must change when the image file appears"
        );
    }
}
