//! App-layer host integration: per-application shortcuts and installer file
//! associations over the platform host-mutation layer.
//!
//! This module resolves the launcher executable external shortcuts must
//! start, builds [`MutationSpec::AppShortcut`] and
//! [`MutationSpec::AppFileAssociations`] from the per-VM app registry, and
//! orchestrates apply, repair, removal and status probes. It never touches
//! host targets directly: every change goes through [`HostMutations`], which
//! records ownership in `host-mutations.json`, refuses stale or foreign
//! targets and reverts only entries it owns.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use reims_platform::host_mutations::{
    HostMutations, HostMutationsError, MutationPlan, MutationSpec, MutationStatus, PlanAction,
};

use crate::apps_registry::{self, AppsRegistry};

mod installer;
pub(crate) use installer::{
    absolutize_install_path, installer_display_name, resolve_installer_path,
    validate_installer_path,
};

/// Launcher flag that registers installer file associations: the platform
/// layer appends `"%1"` (Windows) or `%f` (Linux) after these tokens.
pub(crate) const INSTALL_APP_FLAG: &str = "--install-app";
/// Longest launcher or icon path accepted by the platform mutation specs.
const MAX_PATH_BYTES: usize = 1024;
/// Longest macOS bundle identifier accepted by the platform spec.
const MAX_BUNDLE_BYTES: usize = 128;
/// Longest application display name accepted by the platform spec.
const MAX_APP_NAME_BYTES: usize = 200;

/// Launcher argument tokens placed before the installer path in file
/// associations.
pub(crate) fn install_arg_tokens() -> Vec<String> {
    vec![String::from(INSTALL_APP_FLAG)]
}

/// Which host shortcut form a spec is built for. Kept as a plain enum so the
/// Windows and Linux builders are exercised on every host in unit tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutPlatform {
    /// Start menu `.lnk` shortcuts and HKCU associations.
    Windows,
    /// XDG `.desktop` entries and MIME handlers.
    Linux,
}

/// The shortcut platform of the current host, if host integration is
/// supported at all.
pub(crate) fn current_shortcut_platform() -> Option<ShortcutPlatform> {
    if cfg!(windows) {
        Some(ShortcutPlatform::Windows)
    } else if cfg!(target_os = "linux") {
        Some(ShortcutPlatform::Linux)
    } else {
        None
    }
}

/// Whether host shortcuts and file associations are available here.
pub(crate) fn host_integration_supported() -> bool {
    current_shortcut_platform().is_some()
}

/// Resolves the launcher executable external shortcuts and file associations
/// must start.
///
/// Windows uses `current_exe()`. Linux prefers the wrapper path in
/// `REIMS_LAUNCH_TARGET` (the Nix FHS wrapper), then the AppImage file in
/// `APPIMAGE`, then `current_exe()`. The selected path must be absolute,
/// UTF-8 and free of control characters and `..` components.
///
/// # Errors
///
/// Returns a human-readable reason when no usable launcher path is available.
pub(crate) fn resolve_launcher_exe() -> Result<PathBuf, String> {
    let wrapper = std::env::var_os(crate::constants::LAUNCH_TARGET_ENV);
    let appimage = std::env::var_os("APPIMAGE");
    launcher_exe_from(
        cfg!(windows),
        wrapper.as_deref(),
        appimage.as_deref(),
        std::env::current_exe,
    )
}

/// Pure form of [`resolve_launcher_exe`] with injected platform/env inputs.
fn launcher_exe_from(
    windows: bool,
    wrapper: Option<&OsStr>,
    appimage: Option<&OsStr>,
    current_exe: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<PathBuf, String> {
    if !windows {
        let chosen = wrapper
            .filter(|value| !value.is_empty())
            .or_else(|| appimage.filter(|value| !value.is_empty()));
        if let Some(value) = chosen {
            let text = value
                .to_str()
                .ok_or_else(|| String::from("the launcher override path is not valid UTF-8"))?;
            return validate_launcher_path(Path::new(text), windows, "launcher override");
        }
    }
    let path = current_exe()
        .map_err(|error| format!("cannot resolve the launcher executable: {error}"))?;
    validate_launcher_path(&path, windows, "launcher executable")
}

/// Validates a launcher executable path for the given host shape.
fn validate_launcher_path(path: &Path, windows: bool, what: &str) -> Result<PathBuf, String> {
    let Some(text) = path.to_str() else {
        return Err(format!("{what} path is not valid UTF-8"));
    };
    if text.is_empty() {
        return Err(format!("{what} path must not be empty"));
    }
    if text.len() > MAX_PATH_BYTES {
        return Err(format!(
            "{what} path must be at most {MAX_PATH_BYTES} bytes"
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(format!("{what} path must not contain control characters"));
    }
    if !absolute_shape(text, windows) {
        return Err(format!("{what} must be an absolute path, got {text}"));
    }
    if text.split(['/', '\\']).any(|part| part == "..") {
        return Err(format!("{what} path must not contain .. components"));
    }
    Ok(path.to_path_buf())
}

/// Whether `text` has an absolute path shape for the given host.
fn absolute_shape(text: &str, windows: bool) -> bool {
    if windows {
        let bytes = text.as_bytes();
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/');
        drive || text.starts_with(r"\\")
    } else {
        text.starts_with('/')
    }
}

/// Whether `bundle` satisfies the platform shortcut bundle-id rules:
/// `[A-Za-z0-9._-]`, 1..=128 bytes, contains a dot, never ends in `.app`,
/// and is not a hidden or traversal name.
fn valid_shortcut_bundle(bundle: &str) -> bool {
    if bundle.is_empty() || bundle.len() > MAX_BUNDLE_BYTES {
        return false;
    }
    if !bundle
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return false;
    }
    if bundle.starts_with('.')
        || bundle.ends_with('.')
        || bundle.contains("..")
        || bundle.starts_with('-')
    {
        return false;
    }
    bundle.contains('.') && !bundle.to_ascii_lowercase().ends_with(".app")
}

/// Whether `name` is a usable shortcut display name.
fn valid_shortcut_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= MAX_APP_NAME_BYTES
        && !name.chars().any(char::is_control)
}

/// Builds the per-app shortcut spec for one installed app.
///
/// Windows uses the cached `.ico` under `vms/<vm>/app-icons/`. Linux uses the
/// cached PNG (`runtime/app-icons/<sha>.png`) and installs it into the
/// hicolor theme when the registry has one; without an icon file both hosts
/// fall back to an `.ico` reference path that may not exist (Windows still
/// creates the shortcut, Linux writes a `.desktop` entry with a generic icon).
///
/// # Errors
///
/// Returns a reason when the host is unsupported or the bundle/name cannot
/// be represented in a shortcut.
pub(crate) fn shortcut_spec(
    root: &Path,
    vm: &str,
    bundle: &str,
    name: &str,
    icon_key: Option<&str>,
    launcher_exe: &Path,
) -> Result<MutationSpec, String> {
    let platform = current_shortcut_platform()
        .ok_or_else(|| String::from("host shortcuts are not available on this system"))?;
    shortcut_spec_for_platform(root, vm, bundle, name, icon_key, launcher_exe, platform)
}

fn shortcut_spec_for_platform(
    root: &Path,
    vm: &str,
    bundle: &str,
    name: &str,
    icon_key: Option<&str>,
    launcher_exe: &Path,
    platform: ShortcutPlatform,
) -> Result<MutationSpec, String> {
    if !valid_shortcut_bundle(bundle) {
        return Err(format!(
            "bundle id {bundle:?} cannot be used for a host shortcut"
        ));
    }
    if !valid_shortcut_name(name) {
        return Err(format!(
            "application name for {bundle} cannot be used in a host shortcut"
        ));
    }
    let ico = apps_registry::icons::engine_icon_dir(root, vm).join(format!("{bundle}.ico"));
    let (icon_path, install_icon) = match platform {
        ShortcutPlatform::Windows => (ico, false),
        ShortcutPlatform::Linux => {
            let png = icon_key.and_then(|key| {
                let file = apps_registry::icons::icon_file_name(key)?;
                let path = apps_registry::runtime_icon_dir(root, vm).join(file);
                path.is_file().then_some(path)
            });
            match png {
                Some(path) => (path, true),
                None => (ico, false),
            }
        }
    };
    Ok(MutationSpec::AppShortcut {
        bundle_id: bundle.to_owned(),
        app_name: name.to_owned(),
        launcher_exe: launcher_exe.to_path_buf(),
        icon_path,
        install_icon,
    })
}

/// Builds the global installer file-associations spec.
pub(crate) fn associations_spec(launcher_exe: &Path) -> MutationSpec {
    MutationSpec::AppFileAssociations {
        launcher_exe: launcher_exe.to_path_buf(),
        install_args: install_arg_tokens(),
    }
}

/// UI-facing state of one integration entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IntegrationState {
    /// Not created and nothing blocks creating it.
    Off,
    /// Owned and verified.
    Active,
    /// Owned but the target or spec needs a refresh/repair.
    NeedsRepair,
    /// A foreign target exists or the owned target changed outside the
    /// launcher; applying/removing may be refused.
    Conflict,
    /// The last operation failed or the host could not be probed.
    Failed,
    /// Not supported for this host or for this app entry.
    Unsupported,
}

/// State and live detail of one integration entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IntegrationRow {
    /// Mapped UI state.
    pub(crate) state: IntegrationState,
    /// Host plan message or failure detail (English planner output).
    pub(crate) message: String,
    /// Whether a manifest record exists for this mutation.
    pub(crate) recorded: bool,
}

/// One per-app shortcut row shown in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppShortcutRow {
    /// macOS bundle identifier.
    pub(crate) bundle: String,
    /// Application display name.
    pub(crate) name: String,
    /// Whether the current VM's registry still lists the app.
    pub(crate) installed: bool,
    /// Live integration state.
    pub(crate) row: IntegrationRow,
}

/// Overall card state per the Settings contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OverallState {
    /// Host integration is unsupported on this system.
    Unavailable,
    /// Nothing created.
    None,
    /// Owned shortcuts/associations are active.
    Active {
        /// Active entries (shortcuts plus associations).
        count: usize,
    },
    /// Something needs repair or conflicts with another handler.
    NeedsRepair,
    /// A probe or record failed.
    Failed,
}

/// Full status snapshot for the Settings card and CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShortcutSummary {
    /// Whether this host supports shortcuts/associations.
    pub(crate) platform_supported: bool,
    /// Resolved launcher executable, when supported.
    pub(crate) launcher: Option<PathBuf>,
    /// Per-app rows: registry apps first, then manifest-only records.
    pub(crate) apps: Vec<AppShortcutRow>,
    /// Global installer file associations.
    pub(crate) associations: IntegrationRow,
    /// Aggregated card state.
    pub(crate) overall: OverallState,
    /// Whether a repair can update recorded entries.
    pub(crate) repairable: bool,
    /// Number of supported manifest-owned entries a remove-all would touch.
    pub(crate) removable: usize,
}

/// Maps a dry-run plan to the UI state.
fn row_state(recorded: bool, plan: &MutationPlan) -> IntegrationRow {
    if plan.status == MutationStatus::Failed {
        return IntegrationRow {
            state: IntegrationState::Failed,
            message: plan.message.clone(),
            recorded,
        };
    }
    let state = match plan.action {
        PlanAction::Unsupported => IntegrationState::Unsupported,
        PlanAction::AlreadyApplied => IntegrationState::Active,
        PlanAction::WouldApply if recorded => IntegrationState::NeedsRepair,
        PlanAction::WouldApply => IntegrationState::Off,
        PlanAction::WouldUpdate => IntegrationState::NeedsRepair,
        PlanAction::AlreadyPresent | PlanAction::BlockedStale => IntegrationState::Conflict,
    };
    IntegrationRow {
        state,
        message: plan.message.clone(),
        recorded,
    }
}

/// Pure aggregation of the overall card state.
fn overall_state(
    supported: bool,
    rows: &[AppShortcutRow],
    associations: &IntegrationRow,
) -> OverallState {
    if !supported {
        return OverallState::Unavailable;
    }
    let mut count = 0_usize;
    let mut needs_repair = false;
    for state in rows
        .iter()
        .map(|entry| entry.row.state)
        .chain(std::iter::once(associations.state))
    {
        match state {
            IntegrationState::Failed => return OverallState::Failed,
            IntegrationState::NeedsRepair | IntegrationState::Conflict => needs_repair = true,
            IntegrationState::Active => count = count.saturating_add(1),
            IntegrationState::Off | IntegrationState::Unsupported => {}
        }
    }
    if needs_repair {
        OverallState::NeedsRepair
    } else if count > 0 {
        OverallState::Active { count }
    } else {
        OverallState::None
    }
}

fn failed_row(recorded: bool, message: String) -> IntegrationRow {
    IntegrationRow {
        state: IntegrationState::Failed,
        message,
        recorded,
    }
}

/// Loads the live shortcut/association summary. Runs host probes (including
/// PowerShell on Windows and `xdg-mime` on Linux): call it off the UI thread.
///
/// # Errors
///
/// Returns a reason when the launcher path cannot be resolved or the manifest
/// cannot be read.
pub(crate) fn load_summary(root: &Path, vm: &str) -> Result<ShortcutSummary, String> {
    if !host_integration_supported() {
        return Ok(ShortcutSummary {
            platform_supported: false,
            launcher: None,
            apps: Vec::new(),
            associations: IntegrationRow {
                state: IntegrationState::Unsupported,
                message: String::new(),
                recorded: false,
            },
            overall: OverallState::Unavailable,
            repairable: false,
            removable: 0,
        });
    }
    let launcher = resolve_launcher_exe()?;
    let host = HostMutations::new(root);
    load_summary_with(&host, root, vm, &launcher)
}

/// [`load_summary`] over an injected host layer and resolved launcher.
fn load_summary_with(
    host: &HostMutations,
    root: &Path,
    vm: &str,
    launcher: &Path,
) -> Result<ShortcutSummary, String> {
    let views = host.list().map_err(host_error)?;
    let mut recorded: Vec<&reims_platform::host_mutations::MutationView> = views
        .iter()
        .filter(|view| matches!(view.spec, MutationSpec::AppShortcut { .. }))
        .collect();
    let associations_view = views
        .iter()
        .find(|view| matches!(view.spec, MutationSpec::AppFileAssociations { .. }));
    let registry = AppsRegistry::load(root, vm);
    let mut apps: Vec<AppShortcutRow> = Vec::new();
    for tile in registry.tiles() {
        let position = recorded.iter().position(|view| {
            matches!(
                &view.spec,
                MutationSpec::AppShortcut { bundle_id, .. } if bundle_id == &tile.bundle
            )
        });
        let view = position.map(|index| recorded.remove(index));
        let recorded_now = view.is_some();
        let row = match shortcut_spec(
            root,
            vm,
            &tile.bundle,
            &tile.name,
            tile.icon_key.as_deref(),
            launcher,
        ) {
            Ok(spec) => match host.dry_run(&spec) {
                Ok(plan) => row_state(recorded_now, &plan),
                Err(error) => failed_row(recorded_now, host_error(error)),
            },
            Err(reason) => IntegrationRow {
                state: IntegrationState::Unsupported,
                message: reason,
                recorded: recorded_now,
            },
        };
        apps.push(AppShortcutRow {
            bundle: tile.bundle,
            name: tile.name,
            installed: true,
            row,
        });
    }
    for view in recorded {
        let (bundle, name) = match &view.spec {
            MutationSpec::AppShortcut {
                bundle_id,
                app_name,
                ..
            } => (bundle_id.clone(), app_name.clone()),
            _ => continue,
        };
        let row = if view.supported {
            match host.dry_run(&view.spec) {
                Ok(plan) => row_state(true, &plan),
                Err(error) => failed_row(true, host_error(error)),
            }
        } else {
            IntegrationRow {
                state: IntegrationState::Unsupported,
                message: String::from("maintained by another host platform"),
                recorded: true,
            }
        };
        apps.push(AppShortcutRow {
            bundle,
            name,
            installed: false,
            row,
        });
    }
    apps.sort_by(|left, right| {
        right
            .installed
            .cmp(&left.installed)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.bundle.cmp(&right.bundle))
    });
    let associations_recorded = associations_view.is_some();
    let association_spec = associations_spec(launcher);
    let associations = match host.dry_run(&association_spec) {
        Ok(plan) => row_state(associations_recorded, &plan),
        Err(error) => failed_row(associations_recorded, host_error(error)),
    };
    let overall = overall_state(true, &apps, &associations);
    let repairable = (associations.recorded && associations.state == IntegrationState::NeedsRepair)
        || apps
            .iter()
            .any(|entry| entry.row.recorded && entry.row.state == IntegrationState::NeedsRepair);
    let removable = apps
        .iter()
        .filter(|entry| entry.row.recorded && entry.row.state != IntegrationState::Unsupported)
        .count()
        + usize::from(associations.recorded && associations.state != IntegrationState::Unsupported);
    Ok(ShortcutSummary {
        platform_supported: true,
        launcher: Some(launcher.to_path_buf()),
        apps,
        associations,
        overall,
        repairable,
        removable,
    })
}

/// Result of one batch/apply/remove/repair operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BatchReport {
    /// Entries applied or removed successfully.
    pub(crate) succeeded: usize,
    /// Entries whose live target actually changed.
    pub(crate) changed: usize,
    /// Entries the host refused or failed.
    pub(crate) failed: usize,
    /// Invalid or unsupported entries skipped with a reason.
    pub(crate) skipped: usize,
    /// Human-readable failure reasons.
    pub(crate) errors: Vec<String>,
}

impl BatchReport {
    fn single(changed: bool) -> Self {
        Self {
            succeeded: 1,
            changed: usize::from(changed),
            ..Self::default()
        }
    }

    fn merge(&mut self, other: Self) {
        self.succeeded += other.succeeded;
        self.changed += other.changed;
        self.failed += other.failed;
        self.skipped += other.skipped;
        self.errors.extend(other.errors);
    }

    fn fail(&mut self, message: String) {
        self.failed += 1;
        self.errors.push(message);
    }

    /// Whether any entry failed or was skipped with a reason.
    pub(crate) fn has_problems(&self) -> bool {
        self.failed > 0 || self.skipped > 0
    }

    /// Joined failure/skip reasons for the status line.
    pub(crate) fn error_summary(&self) -> String {
        self.errors.join("; ")
    }
}

/// Flattens a host-mutation error into its core reason.
fn host_error(error: HostMutationsError) -> String {
    match error {
        HostMutationsError::InvalidSpec(message) => message,
        HostMutationsError::Unsupported { id } => {
            format!("{id} is not supported on this host")
        }
        HostMutationsError::Backend { message, .. } => message,
        HostMutationsError::Stale { message, .. } => message,
        other => other.to_string(),
    }
}

fn require_supported() -> Result<(), String> {
    if host_integration_supported() {
        Ok(())
    } else {
        Err(String::from(
            "host shortcuts and file associations are not available on this system",
        ))
    }
}

fn apply_spec(host: &HostMutations, spec: &MutationSpec) -> Result<bool, String> {
    let outcome = host.apply(spec).map_err(host_error)?;
    if outcome.status == MutationStatus::Present {
        return Err(String::from(
            "an existing shortcut or registration is present but not managed by the launcher",
        ));
    }
    Ok(outcome.changed)
}

/// Applies shortcuts for every installed app of `vm`; invalid or conflicting
/// entries are reported and never overwritten.
///
/// # Errors
///
/// Returns a reason when host integration or the launcher path is unusable.
pub(crate) fn apply_all_shortcuts(root: &Path, vm: &str) -> Result<BatchReport, String> {
    require_supported()?;
    let launcher = resolve_launcher_exe()?;
    let host = HostMutations::new(root);
    Ok(apply_all_shortcuts_with(&host, root, vm, &launcher))
}

fn apply_all_shortcuts_with(
    host: &HostMutations,
    root: &Path,
    vm: &str,
    launcher: &Path,
) -> BatchReport {
    let registry = AppsRegistry::load(root, vm);
    let mut report = BatchReport::default();
    for tile in registry.tiles() {
        let spec = match shortcut_spec(
            root,
            vm,
            &tile.bundle,
            &tile.name,
            tile.icon_key.as_deref(),
            launcher,
        ) {
            Ok(spec) => spec,
            Err(reason) => {
                report.skipped += 1;
                report.errors.push(format!("{}: {reason}", tile.bundle));
                continue;
            }
        };
        match apply_spec(host, &spec) {
            Ok(changed) => {
                report.succeeded += 1;
                report.changed += usize::from(changed);
            }
            Err(reason) => report.fail(format!("{}: {reason}", tile.bundle)),
        }
    }
    report
}

/// Applies the shortcut for one app in `vm`'s registry.
///
/// # Errors
///
/// Returns a reason when the app is unknown, the spec is invalid or the host
/// refuses the change.
pub(crate) fn apply_app_shortcut(
    root: &Path,
    vm: &str,
    bundle: &str,
) -> Result<BatchReport, String> {
    require_supported()?;
    let launcher = resolve_launcher_exe()?;
    let host = HostMutations::new(root);
    apply_app_shortcut_with(&host, root, vm, bundle, &launcher)
}

fn apply_app_shortcut_with(
    host: &HostMutations,
    root: &Path,
    vm: &str,
    bundle: &str,
    launcher: &Path,
) -> Result<BatchReport, String> {
    let registry = AppsRegistry::load(root, vm);
    let Some(tile) = registry
        .tiles()
        .into_iter()
        .find(|tile| tile.bundle == bundle)
    else {
        return Err(format!(
            "app {bundle} is not installed in the registry of VM {vm}"
        ));
    };
    let spec = shortcut_spec(
        root,
        vm,
        &tile.bundle,
        &tile.name,
        tile.icon_key.as_deref(),
        launcher,
    )?;
    let changed = apply_spec(host, &spec)?;
    Ok(BatchReport::single(changed))
}

/// Removes one owned app shortcut record. Foreign shortcuts are never
/// touched; a record without a live target is dropped as already absent.
///
/// # Errors
///
/// Returns a reason when the record changed outside the launcher or the host
/// refuses the removal.
pub(crate) fn remove_app_shortcut(root: &Path, bundle: &str) -> Result<BatchReport, String> {
    require_supported()?;
    let host = HostMutations::new(root);
    remove_app_shortcut_with(&host, bundle)
}

fn remove_app_shortcut_with(host: &HostMutations, bundle: &str) -> Result<BatchReport, String> {
    let views = host.list().map_err(host_error)?;
    let Some(view) = views.iter().find(|view| {
        matches!(
            &view.spec,
            MutationSpec::AppShortcut { bundle_id, .. } if bundle_id == bundle
        )
    }) else {
        return Ok(BatchReport::default());
    };
    if !view.supported {
        return Err(String::from(
            "this shortcut is maintained by another host platform",
        ));
    }
    let outcome = host.remove(&view.spec).map_err(host_error)?;
    Ok(BatchReport {
        succeeded: 1,
        changed: usize::from(outcome.changed),
        ..BatchReport::default()
    })
}

/// Removes every manifest-owned app shortcut record, including entries for
/// apps no longer installed. Unsupported (other-OS) records are skipped.
///
/// # Errors
///
/// Returns a reason when host integration is unsupported or the manifest
/// cannot be read.
pub(crate) fn remove_all_shortcuts(root: &Path) -> Result<BatchReport, String> {
    require_supported()?;
    let host = HostMutations::new(root);
    remove_all_shortcuts_with(&host)
}

fn remove_all_shortcuts_with(host: &HostMutations) -> Result<BatchReport, String> {
    let views = host.list().map_err(host_error)?;
    let mut report = BatchReport::default();
    for view in views
        .iter()
        .filter(|view| matches!(view.spec, MutationSpec::AppShortcut { .. }))
    {
        if !view.supported {
            report.skipped += 1;
            continue;
        }
        match host.remove(&view.spec) {
            Ok(outcome) => {
                report.succeeded += 1;
                report.changed += usize::from(outcome.changed);
            }
            Err(error) => report.fail(format!("{}: {}", view.target, host_error(error))),
        }
    }
    Ok(report)
}

/// Applies installer file associations (`.dmg`/`.pkg` and the `.app` verb on
/// Windows). Foreign defaults or existing unowned registrations are refused.
///
/// # Errors
///
/// Returns a reason when host integration or the launcher path is unusable or
/// the host refuses the change.
pub(crate) fn apply_associations(root: &Path) -> Result<BatchReport, String> {
    require_supported()?;
    let launcher = resolve_launcher_exe()?;
    let host = HostMutations::new(root);
    apply_associations_with(&host, &launcher)
}

fn apply_associations_with(host: &HostMutations, launcher: &Path) -> Result<BatchReport, String> {
    let spec = associations_spec(launcher);
    let changed = apply_spec(host, &spec)?;
    Ok(BatchReport::single(changed))
}

/// Removes owned installer file associations; user-owned entries and foreign
/// defaults are left untouched.
///
/// # Errors
///
/// Returns a reason when the owned registration changed outside the launcher
/// or the host refuses the removal.
pub(crate) fn remove_associations(root: &Path) -> Result<BatchReport, String> {
    require_supported()?;
    let host = HostMutations::new(root);
    remove_associations_with(&host)
}

fn remove_associations_with(host: &HostMutations) -> Result<BatchReport, String> {
    let views = host.list().map_err(host_error)?;
    let Some(view) = views
        .iter()
        .find(|view| matches!(view.spec, MutationSpec::AppFileAssociations { .. }))
    else {
        return Ok(BatchReport::default());
    };
    if !view.supported {
        return Err(String::from(
            "these file associations are maintained by another host platform",
        ));
    }
    let outcome = host.remove(&view.spec).map_err(host_error)?;
    Ok(BatchReport {
        succeeded: 1,
        changed: usize::from(outcome.changed),
        ..BatchReport::default()
    })
}

/// Removes every manifest-owned shortcut and association record.
///
/// # Errors
///
/// Returns a reason when host integration is unsupported or the manifest
/// cannot be read.
pub(crate) fn remove_all(root: &Path) -> Result<BatchReport, String> {
    require_supported()?;
    let mut report = remove_all_shortcuts(root)?;
    match remove_associations(root) {
        Ok(associations) => report.merge(associations),
        Err(error) => report.fail(format!("file associations: {error}")),
    }
    Ok(report)
}

/// Re-applies every recorded entry with the current launcher path (and, for
/// installed apps, the current registry name/icon), rewriting stale manifest
/// paths and re-creating missing targets. Never creates entries for apps
/// that were not recorded.
///
/// # Errors
///
/// Returns a reason when host integration or the launcher path is unusable or
/// the manifest cannot be read.
pub(crate) fn repair(root: &Path, vm: &str) -> Result<BatchReport, String> {
    require_supported()?;
    let launcher = resolve_launcher_exe()?;
    let host = HostMutations::new(root);
    repair_with(&host, root, vm, &launcher)
}

fn repair_with(
    host: &HostMutations,
    root: &Path,
    vm: &str,
    launcher: &Path,
) -> Result<BatchReport, String> {
    let views = host.list().map_err(host_error)?;
    let registry = AppsRegistry::load(root, vm);
    let tiles = registry.tiles();
    let mut report = BatchReport::default();
    for view in views
        .iter()
        .filter(|view| matches!(view.spec, MutationSpec::AppShortcut { .. }))
    {
        if !view.supported {
            report.skipped += 1;
            continue;
        }
        let MutationSpec::AppShortcut {
            bundle_id,
            app_name,
            icon_path,
            install_icon,
            ..
        } = &view.spec
        else {
            continue;
        };
        let desired = match tiles.iter().find(|tile| &tile.bundle == bundle_id) {
            Some(tile) => match shortcut_spec(
                root,
                vm,
                &tile.bundle,
                &tile.name,
                tile.icon_key.as_deref(),
                launcher,
            ) {
                Ok(spec) => spec,
                Err(reason) => {
                    report.skipped += 1;
                    report.errors.push(format!("{bundle_id}: {reason}"));
                    continue;
                }
            },
            None => MutationSpec::AppShortcut {
                bundle_id: bundle_id.clone(),
                app_name: app_name.clone(),
                launcher_exe: launcher.to_path_buf(),
                icon_path: icon_path.clone(),
                install_icon: *install_icon,
            },
        };
        match apply_spec(host, &desired) {
            Ok(changed) => {
                report.succeeded += 1;
                report.changed += usize::from(changed);
            }
            Err(reason) => report.fail(format!("{bundle_id}: {reason}")),
        }
    }
    if views
        .iter()
        .any(|view| matches!(view.spec, MutationSpec::AppFileAssociations { .. }))
    {
        match apply_spec(host, &associations_spec(launcher)) {
            Ok(changed) => {
                report.succeeded += 1;
                report.changed += usize::from(changed);
            }
            Err(reason) => report.fail(format!("file associations: {reason}")),
        }
    }
    Ok(report)
}

/// Removes the owned shortcut record for an app that was just uninstalled.
/// Returns whether a record existed and was removed; unsupported records are
/// left to the generic host-integration cleanup.
///
/// # Errors
///
/// Returns a reason when the manifest cannot be read or the removal failed.
pub(crate) fn remove_shortcut_for_uninstalled(root: &Path, bundle: &str) -> Result<bool, String> {
    if !host_integration_supported() {
        return Ok(false);
    }
    let host = HostMutations::new(root);
    remove_shortcut_for_uninstalled_with(&host, bundle)
}

fn remove_shortcut_for_uninstalled_with(
    host: &HostMutations,
    bundle: &str,
) -> Result<bool, String> {
    let views = host.list().map_err(host_error)?;
    let Some(view) = views.iter().find(|view| {
        matches!(
            &view.spec,
            MutationSpec::AppShortcut { bundle_id, .. } if bundle_id == bundle
        )
    }) else {
        return Ok(false);
    };
    if !view.supported {
        return Ok(false);
    }
    host.remove(&view.spec).map_err(host_error)?;
    Ok(true)
}

#[cfg(test)]
mod tests;
