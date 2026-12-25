//! Discovery of every VM folder under `vms/` for the Machines page and the
//! headless `vm list` command.
//!
//! The scan is a pure filesystem read (plus the platform liveness probe for
//! pidfiles): no subprocesses run here, so it is safe on a blocking worker
//! and in tests. Each folder becomes one [`VmEntry`] — its contract parse
//! outcome, the engine binding recorded in `engine.id`, a status derived by
//! pidfile (never a global QEMU scan), and metadata-only image sizes. The
//! expensive `qemu-img info` read is lazy: [`load_disk_info`] runs it on
//! demand for one VM, through the same allowlisted `qimg` path the
//! dashboard uses.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use reims_core::contracts::is_safe_name;
use reims_core::prelude::{EngineManifest, VmConfig, load_json, load_toml};
use reims_engine_mgr::engine_dir;

use crate::actions::ctl::ctl_vm_dir;
use crate::qimg::Qcow2Info;
use crate::suspend;

/// How the configuration of one VM folder loaded.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VmConfigLoad {
    /// A valid `vm.toml` (boxed: the contract is by far the largest variant).
    Ok(Box<VmConfig>),
    /// A present but unreadable/invalid `vm.toml`; the payload is the
    /// load/validation error text (naming the offending field).
    Broken(String),
    /// No `vm.toml` at all (the folder may still hold a system disk).
    Missing,
}

impl VmConfigLoad {
    /// The parsed config, when it loaded.
    pub(crate) fn config(&self) -> Option<&VmConfig> {
        match self {
            Self::Ok(config) => Some(config),
            Self::Broken(_) | Self::Missing => None,
        }
    }

    /// Whether the folder has a usable contract.
    pub(crate) fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    /// Why the config is unusable, for the Broken status and the card.
    pub(crate) fn broken_reason(&self) -> Option<String> {
        match self {
            Self::Broken(reason) => Some(reason.clone()),
            Self::Missing => Some(String::from("missing vm.toml")),
            Self::Ok(_) => None,
        }
    }
}

/// What the VM's `engine.id` file bound it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineBinding {
    /// The recorded id with a valid bundle on disk.
    Installed(String),
    /// The recorded id is in the catalog but no valid bundle is unpacked;
    /// installing it happens on the Engine page.
    CatalogOnly(String),
    /// The recorded id is neither installed nor in the catalog.
    Missing(String),
    /// No `engine.id` file.
    None,
    /// The recorded text is not a safe single path component (for example a
    /// `../` escape); it is never joined onto a directory.
    Garbage(String),
}

impl EngineBinding {
    /// The recorded id, for labels only — never for path joins unless the
    /// binding is [`Self::Installed`].
    pub(crate) fn recorded_id(&self) -> Option<&str> {
        match self {
            Self::Installed(id) | Self::CatalogOnly(id) | Self::Missing(id) => Some(id),
            Self::None | Self::Garbage(_) => None,
        }
    }

    /// The installed bundle's id, when one backs this VM.
    pub(crate) fn installed_id(&self) -> Option<&str> {
        match self {
            Self::Installed(id) => Some(id),
            Self::CatalogOnly(_) | Self::Missing(_) | Self::None | Self::Garbage(_) => None,
        }
    }

    /// Short machine-readable spelling for the CLI inventory.
    pub(crate) fn kind_label(&self) -> &'static str {
        match self {
            Self::Installed(_) => "installed",
            Self::CatalogOnly(_) => "catalog-only",
            Self::Missing(_) => "missing",
            Self::None => "none",
            Self::Garbage(_) => "garbage",
        }
    }
}

/// One VM's runtime status, by the precedence in [`status_for`]: a live
/// process outranks everything (so a running VM with a broken config can
/// still be stopped), then a pid that belongs to the active VM, then a
/// suspended snapshot, then a broken contract, then stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VmStatus {
    /// No live process, no suspend snapshot, contract usable.
    Stopped,
    /// The VM's own pidfile names a live QEMU process.
    Running {
        /// QEMU process id from the pidfile.
        pid: u32,
        /// Whole seconds since the process started, when known.
        uptime_secs: Option<u64>,
    },
    /// A sealed suspend snapshot waits in the ctl folder.
    Suspended,
    /// The pidfile names the active VM's process under a different folder
    /// name: the process is real but its owner is ambiguous, so every
    /// destructive action is refused.
    Conflict,
    /// The contract is unusable (or names a different VM); the payload is
    /// the human-readable reason.
    Broken {
        /// Why the VM cannot be started as configured.
        reason: String,
    },
}

impl VmStatus {
    /// Short machine-readable spelling for the CLI inventory.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Running { .. } => "running",
            Self::Suspended => "suspended",
            Self::Conflict => "conflict",
            Self::Broken { .. } => "broken",
        }
    }

    /// Whether a QEMU process owns this VM right now.
    pub(crate) const fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

/// The studio's own view of the active VM, handed to the scan so the active
/// entry never re-derives its status from pidfiles while the launcher owns
/// the truth (launched flag, start time, suspend record).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ActiveHint {
    /// The studio considers the VM launched.
    pub launched: bool,
    /// The studio holds a suspend record for the VM.
    pub suspended: bool,
    /// Whole seconds since the studio's start stamp, when launched.
    pub uptime_secs: Option<u64>,
}

/// One image/boot file's metadata: presence is the `Option`, the payload is
/// what `fs::metadata` reports without spawning anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageFile {
    /// Host bytes on disk.
    pub len: u64,
    /// Last-modified stamp, for cache invalidation.
    pub modified: Option<SystemTime>,
}

/// Metadata-only sizes of the four files the Images section shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ImagesMeta {
    /// `disk.qcow2` (system disk).
    pub system_disk: Option<ImageFile>,
    /// `installer.img`.
    pub installer: Option<ImageFile>,
    /// `OpenCore.qcow2` (boot image).
    pub boot: Option<ImageFile>,
    /// `OVMF_CODE.fd` and `OVMF_VARS.fd`, as one firmware pair entry each
    /// is reported in the UI; present when either file exists.
    pub firmware_code: Option<ImageFile>,
    /// `OVMF_VARS.fd`.
    pub firmware_vars: Option<ImageFile>,
}

/// A cross-VM or per-VM problem shown as a warning on the card. Warnings
/// never block an action by themselves; the action guards read the entry
/// fields directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VmWarning {
    /// Another VM's contract configures the same MAC address.
    DuplicateMac,
    /// Another VM forwards the same host port under the same protocol.
    DuplicateHostPort(u16),
    /// The installer is attached in the contract but `installer.img` is
    /// absent; a start would register a nonexistent path.
    InstallerAttachedMissing,
}

/// One discovered VM folder.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VmEntry {
    /// Folder name under `vms/` (also the VM name every action targets).
    pub name: String,
    /// Folder path relative to the portable root (`vms/<name>`).
    pub dir_rel: PathBuf,
    /// Canonicalized absolute folder path, resolved once at scan
    /// (the VM folder's own path when canonicalization fails), so
    /// the card render never canonicalizes per frame.
    pub canonical_path: PathBuf,
    /// Outcome of loading `vm.toml`.
    pub config: VmConfigLoad,
    /// The contract's `name` differs from the folder name: starting it
    /// would register under the wrong folder, so it counts as broken.
    pub config_name_mismatch: bool,
    /// Engine binding from `engine.id`.
    pub engine: EngineBinding,
    /// This is the VM the studio manages (the Dashboard VM).
    pub is_active: bool,
    /// Runtime status by [`status_for`] precedence.
    pub status: VmStatus,
    /// Metadata-only image sizes.
    pub images: ImagesMeta,
    /// Cross-VM duplicate MAC/host-port warnings plus the
    /// attached-installer-missing warning, computed in one clean pass.
    pub warnings: Vec<VmWarning>,
    /// Lazily loaded `qemu-img info` for the system disk; filled by the
    /// Images-section loader, never by the scan itself.
    pub disk_info: Option<Qcow2Info>,
}

impl VmEntry {
    /// The usable contract, when it loaded and names this folder.
    pub(crate) fn usable_config(&self) -> Option<&VmConfig> {
        match &self.config {
            VmConfigLoad::Ok(config) if !self.config_name_mismatch => Some(config),
            _ => None,
        }
    }

    /// The broken reason for this entry: the load/validation error, the
    /// missing contract, or the name mismatch — whichever applies first.
    pub(crate) fn broken_reason(&self) -> Option<String> {
        if self.config_name_mismatch {
            return Some(format!(
                "config name '{}' does not match folder '{}'",
                self.config
                    .config()
                    .map_or_else(String::new, |config| config.name.clone()),
                self.name
            ));
        }
        self.config.broken_reason()
    }
}

/// The stamp an images cache entry was loaded under: the system disk's
/// `(len, modified)` plus the engine that produced the info. A mismatch
/// with the entry's current stamp reloads the info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImageStamp {
    /// System disk length at load time.
    pub len: u64,
    /// System disk modification time at load time.
    pub modified: Option<SystemTime>,
    /// Engine id whose `qemu-img` produced the info.
    pub engine_id: String,
}

impl VmEntry {
    /// The stamp the current system disk + engine binding would load under.
    pub(crate) fn image_stamp(&self) -> Option<ImageStamp> {
        let disk = self.images.system_disk?;
        Some(ImageStamp {
            len: disk.len,
            modified: disk.modified,
            engine_id: self.engine.installed_id()?.to_owned(),
        })
    }
}

/// Folds the raw facts of one folder into its status, in the pinned
/// precedence order. Pure, so the whole table is unit-testable.
fn status_for(
    is_active: bool,
    hint: Option<&ActiveHint>,
    running: Option<(u32, Option<u64>)>,
    conflict: bool,
    suspended: bool,
    broken: Option<String>,
) -> VmStatus {
    if is_active && let Some(hint) = hint {
        if hint.launched {
            return VmStatus::Running {
                pid: running.map_or(0, |(pid, _)| pid),
                uptime_secs: hint.uptime_secs.or_else(|| running.and_then(|(_, up)| up)),
            };
        }
        if hint.suspended {
            return VmStatus::Suspended;
        }
        return broken.map_or(VmStatus::Stopped, |reason| VmStatus::Broken { reason });
    }
    if let Some((pid, uptime_secs)) = running
        && !conflict
    {
        return VmStatus::Running { pid, uptime_secs };
    }
    if conflict {
        return VmStatus::Conflict;
    }
    if suspended {
        return VmStatus::Suspended;
    }
    broken.map_or(VmStatus::Stopped, |reason| VmStatus::Broken { reason })
}

/// Resolves the engine binding recorded in one VM folder's `engine.id`.
///
/// The recorded text is trimmed and checked with `is_safe_name` *before*
/// any path join — an escaping value (`../x`) becomes
/// [`EngineBinding::Garbage`] and never reaches `engine_dir`. A bundle
/// counts as installed only when its manifest parses and names the same
/// engine id.
fn engine_binding(root: &Path, vm_dir: &Path, catalog_ids: &[String]) -> EngineBinding {
    let Ok(bytes) = std::fs::read(vm_dir.join("engine.id")) else {
        return EngineBinding::None;
    };
    let recorded = String::from_utf8_lossy(&bytes).trim().to_owned();
    if !is_safe_name(&recorded) {
        return EngineBinding::Garbage(recorded);
    }
    let manifest_path = engine_dir(root, &recorded).join("manifest.json");
    let installed = load_json::<EngineManifest>(&manifest_path)
        .is_ok_and(|manifest| manifest.engine_id == recorded);
    if installed {
        EngineBinding::Installed(recorded)
    } else if catalog_ids.iter().any(|id| id == &recorded) {
        EngineBinding::CatalogOnly(recorded)
    } else {
        EngineBinding::Missing(recorded)
    }
}

/// Metadata of one named file in the VM folder, when present as a file.
fn image_file(vm_dir: &Path, name: &str) -> Option<ImageFile> {
    let metadata = std::fs::metadata(vm_dir.join(name)).ok()?;
    metadata.is_file().then(|| ImageFile {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Pid named by a folder's `qemu.pid`, when it parses. Shared by the
/// inventory, delete and clone paths so one pidfile spelling serves all.
pub(crate) fn pidfile_pid(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Whole seconds since `pid` started, through the platform creation-time
/// probe; `None` when the OS does not report one.
fn uptime_secs(pid: u32) -> Option<u64> {
    reims_platform::process_created_at(pid).and_then(|created| {
        SystemTime::now()
            .duration_since(created)
            .ok()
            .map(|elapsed| elapsed.as_secs())
    })
}

/// Scans `root/vms` with the catalog the boot sequence would load (the
/// settings channel's cached index); a missing folder scans as empty.
///
/// Call [`scan_with`] from tests that need a fixed catalog or liveness
/// probe. Pidfile liveness uses the real platform probe here.
pub(crate) fn scan(root: &Path, active_name: &str) -> Vec<VmEntry> {
    let catalog_ids = catalog_engine_ids(root);
    scan_with(root, active_name, &catalog_ids, None, &|pid| {
        reims_platform::qemu_process_is_alive(pid)
    })
}

/// Catalog engine ids for the settings channel cached at `root`.
pub(crate) fn catalog_engine_ids(root: &Path) -> Vec<String> {
    let channel = load_toml::<reims_core::prelude::Settings>(&root.join("settings.toml"))
        .map_or_else(
            |_| {
                reims_core::prelude::Settings::for_host(reims_core::prelude::HostOs::current())
                    .channel
            },
            |settings| settings.channel,
        );
    crate::catalog::load_channel(root, channel).map_or_else(
        |_| Vec::new(),
        |engines| {
            engines
                .iter()
                .map(|engine| engine.engine_id.clone())
                .collect()
        },
    )
}

/// The full scan with injectable catalog, active hint and liveness probe.
///
/// A folder is included when it holds `vm.toml` (valid or broken) or
/// `disk.qcow2`; a folder with neither is junk and skipped, as are
/// non-directory entries, symlinked folders (the entry file type does not
/// follow links, so a link to a directory is not a directory here),
/// non-UTF-8 names and names that are not safe single components. A disk
/// without a contract still lists, as a missing-configuration entry.
///
/// Sorting: the active VM first, then folder name ascending.
pub(crate) fn scan_with(
    root: &Path,
    active_name: &str,
    catalog_ids: &[String],
    active_hint: Option<&ActiveHint>,
    qemu_alive: &dyn Fn(u32) -> bool,
) -> Vec<VmEntry> {
    let vms_root = root.join("vms");
    let Ok(entries) = std::fs::read_dir(&vms_root) else {
        return Vec::new();
    };
    // The active VM's live pid, so a differently-named folder whose pidfile
    // names the same process reads as a conflict, not as a second running
    // VM (pid reuse after the active VM died is indistinguishable).
    let active_pid = pidfile_pid(&ctl_vm_dir(root, active_name))
        .filter(|pid| qemu_alive(*pid) || active_hint.is_some_and(|hint| hint.launched));

    let mut scanned: Vec<VmEntry> = Vec::new();
    for dir_entry in entries.flatten() {
        let Ok(file_type) = dir_entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let Some(name) = dir_entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_safe_name(&name) {
            continue;
        }
        let vm_dir = vms_root.join(&name);
        let config_path = vm_dir.join("vm.toml");
        let config = if config_path.is_file() {
            match load_toml::<VmConfig>(&config_path) {
                Ok(config) => VmConfigLoad::Ok(Box::new(config)),
                Err(error) => VmConfigLoad::Broken(error.to_string()),
            }
        } else {
            VmConfigLoad::Missing
        };
        // System disk and installer image follow a valid custom storage
        // folder; boot and firmware files always stay in the VM folder.
        let storage = config.config().map_or_else(
            || vm_dir.clone(),
            |parsed| crate::vm_paths::storage_dir(root, &name, parsed),
        );
        let images = ImagesMeta {
            system_disk: image_file(&storage, "disk.qcow2"),
            installer: image_file(&storage, "installer.img"),
            boot: image_file(&vm_dir, "OpenCore.qcow2"),
            firmware_code: image_file(&vm_dir, "OVMF_CODE.fd"),
            firmware_vars: image_file(&vm_dir, "OVMF_VARS.fd"),
        };
        if !config_path.is_file() && images.system_disk.is_none() {
            continue;
        }
        let config_name_mismatch = config.config().is_some_and(|parsed| parsed.name != name);
        let engine = engine_binding(root, &vm_dir, catalog_ids);
        let is_active = name == active_name;

        let ctl_dir = ctl_vm_dir(root, &name);
        let pid = pidfile_pid(&ctl_dir);
        let running = pid
            .filter(|candidate| qemu_alive(*candidate))
            .map(|candidate| (candidate, uptime_secs(candidate)));
        let conflict = !is_active
            && pid.is_some()
            && active_pid.is_some()
            && pid == active_pid
            && running.is_some();
        let suspended =
            suspend::read_suspend_info(&ctl_dir).is_some() || suspend::has_suspend_state(&ctl_dir);

        let mut entry = VmEntry {
            name: name.clone(),
            dir_rel: PathBuf::from("vms").join(&name),
            canonical_path: std::fs::canonicalize(&vm_dir).unwrap_or_else(|_| vm_dir.clone()),
            config_name_mismatch,
            config,
            engine,
            is_active,
            status: VmStatus::Stopped,
            images,
            warnings: Vec::new(),
            disk_info: None,
        };
        entry.status = status_for(
            is_active,
            active_hint,
            running,
            conflict,
            suspended,
            entry.broken_reason(),
        );
        scanned.push(entry);
    }

    add_warnings(&mut scanned);
    scanned.sort_by(|left, right| {
        right
            .is_active
            .cmp(&left.is_active)
            .then_with(|| left.name.cmp(&right.name))
    });
    scanned
}

/// One VM folder considered when boot binds the dashboard to a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BootVmCandidate {
    /// Folder name under `vms/`.
    pub name: String,
    /// A pidfile for this VM names a live QEMU process.
    pub running: bool,
}

/// Every VM folder under `vms/` with its running flag, for [`pick_boot_vm`].
/// A missing folder scans empty.
///
/// Liveness is the same per-VM pidfile probe the inventory and adoption
/// use, so a stale pidfile never counts as running. The probe is a
/// parameter so tests can inject one (the real probe also matches the
/// process name, which no test process can be).
pub(crate) fn boot_vm_candidates_with(
    root: &Path,
    qemu_alive: &dyn Fn(u32) -> bool,
) -> Vec<BootVmCandidate> {
    let Ok(entries) = std::fs::read_dir(root.join("vms")) else {
        return Vec::new();
    };
    let mut candidates: Vec<BootVmCandidate> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
        })
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .filter(|name| is_safe_name(name))
        .map(|name| BootVmCandidate {
            running: vm_running(root, &name, qemu_alive),
            name,
        })
        .collect();
    candidates.sort_by(|left, right| left.name.cmp(&right.name));
    candidates
}

/// Whether `name`'s QEMU is alive right now, from either pidfile location
/// in use: the launcher's copy under `vms/<name>` or reims-ctl's
/// registration under `reims-ctl/vms/<name>` (the one adoption reads).
fn vm_running(root: &Path, name: &str, qemu_alive: &dyn Fn(u32) -> bool) -> bool {
    [root.join("vms").join(name), ctl_vm_dir(root, name)]
        .iter()
        .any(|dir| pidfile_pid(dir).is_some_and(qemu_alive))
}

/// The VM the dashboard binds to after boot.
///
/// A running VM wins over everything: the dashboard and guest-bridge
/// adoption both read the active VM's pidfile, so staying on a stopped
/// folder while another VM runs strands that VM's bridge.
///
/// Among several running VMs the remembered one is preferred. Otherwise the
/// lexicographically first folder name is taken on purpose: `read_dir`
/// order is filesystem-dependent, and a deterministic pick keeps the choice
/// (and the tests) stable. With none running the remembered VM is kept,
/// falling back to `default`.
pub(crate) fn pick_boot_vm(
    candidates: &[BootVmCandidate],
    remembered: Option<&str>,
    default: &str,
) -> String {
    let running: Vec<&str> = candidates
        .iter()
        .filter(|candidate| candidate.running)
        .map(|candidate| candidate.name.as_str())
        .collect();
    if let Some(remembered) = remembered.filter(|name| running.contains(name)) {
        return remembered.to_owned();
    }
    if let Some(first) = running.iter().min() {
        return (*first).to_owned();
    }
    remembered.unwrap_or(default).to_owned()
}

/// One clean pass computing duplicate-MAC, duplicate-host-port and
/// attached-installer-missing warnings across the scanned entries.
fn add_warnings(entries: &mut [VmEntry]) {
    let mut mac_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut port_counts: BTreeMap<(String, u16), usize> = BTreeMap::new();
    for entry in entries.iter() {
        let Some(config) = entry.config.config() else {
            continue;
        };
        *mac_counts
            .entry(config.mac.to_ascii_uppercase())
            .or_default() += 1;
        for forward in &config.forwards {
            let key = (format!("{:?}", forward.protocol), forward.host_port);
            *port_counts.entry(key).or_default() += 1;
        }
    }
    for entry in entries.iter_mut() {
        let Some(config) = entry.config.config() else {
            continue;
        };
        if mac_counts
            .get(&config.mac.to_ascii_uppercase())
            .copied()
            .unwrap_or(0)
            > 1
        {
            entry.warnings.push(VmWarning::DuplicateMac);
        }
        let mut warned_ports: Vec<u16> = Vec::new();
        for forward in &config.forwards {
            let key = (format!("{:?}", forward.protocol), forward.host_port);
            if port_counts.get(&key).copied().unwrap_or(0) > 1
                && !warned_ports.contains(&forward.host_port)
            {
                warned_ports.push(forward.host_port);
                entry
                    .warnings
                    .push(VmWarning::DuplicateHostPort(forward.host_port));
            }
        }
        if config.installer_attached && entry.images.installer.is_none() {
            entry.warnings.push(VmWarning::InstallerAttachedMissing);
        }
    }
}

/// Runs `qemu-img info` for one entry's system disk through its installed
/// engine. The caller gates on [`EngineBinding::installed_id`] first; this
/// is the only spawn in the module's lazy path and it goes through the
/// allowlisted `qimg` helper.
///
/// # Errors
///
/// Returns why the info could not be read: no installed engine, no disk,
/// or the tool's own failure text.
pub(crate) fn load_disk_info(
    root: &Path,
    entry: &VmEntry,
    locale: crate::i18n::Locale,
) -> Result<Qcow2Info, String> {
    let Some(engine_id) = entry.engine.installed_id() else {
        return Err(String::from("engine bundle not installed"));
    };
    let img = reims_engine_mgr::tool(root, engine_id, reims_engine_mgr::Tool::QemuImg);
    let disk = entry.usable_config().map_or_else(
        || root.join(&entry.dir_rel).join("disk.qcow2"),
        |config| crate::vm_paths::disk_path(root, &entry.name, config),
    );
    let tr = crate::i18n::Translator::new(locale);
    crate::qimg::info(&img, &disk, &tr).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveHint, BootVmCandidate, EngineBinding, ImageFile, ImagesMeta, VmConfigLoad, VmEntry,
        VmStatus, VmWarning, boot_vm_candidates_with, pick_boot_vm, scan_with, status_for,
    };
    use reims_core::prelude::VmConfig;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    /// Writes a valid serialised config for `name` into `dir` (creating it).
    fn write_vm(root: &Path, name: &str, config_name: &str) -> PathBuf {
        let dir = root.join("vms").join(name);
        std::fs::create_dir_all(&dir).expect("vm dir");
        let mut config = VmConfig::new(config_name);
        config.mac = format!("52:54:00:AA:BB:{:02X}", name.len());
        std::fs::write(
            dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
        dir
    }

    fn write_disk(dir: &Path) {
        std::fs::write(dir.join("disk.qcow2"), b"qcow2").expect("disk");
    }

    #[test]
    fn missing_vms_folder_scans_empty() {
        let directory = tempfile::tempdir().expect("temp dir");
        let entries = scan_with(directory.path(), "macos-tahoe", &[], None, &|_| false);
        assert!(entries.is_empty());
    }

    #[test]
    fn scan_records_the_canonical_vm_path() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_vm(root, "vm1", "vm1");
        let entries = scan_with(root, "vm1", &[], None, &|_| false);
        assert_eq!(entries.len(), 1);
        let canonical = &entries[0].canonical_path;
        assert!(canonical.is_absolute(), "{canonical:?}");
        assert!(
            canonical.ends_with("vm1"),
            "the canonical path names the folder: {canonical:?}"
        );
    }

    #[test]
    fn active_first_then_name_order() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        for name in ["zeta", "alpha", "macos-tahoe"] {
            let dir = write_vm(root, name, name);
            write_disk(&dir);
        }
        let entries = scan_with(root, "macos-tahoe", &[], None, &|_| false);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["macos-tahoe", "alpha", "zeta"]);
        assert!(entries[0].is_active);
        assert!(
            entries
                .iter()
                .all(|entry| entry.status == VmStatus::Stopped)
        );
    }

    #[test]
    fn broken_toml_and_invalid_ram_are_broken_with_reason() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let broken = root.join("vms").join("broken1");
        std::fs::create_dir_all(&broken).expect("dir");
        std::fs::write(broken.join("vm.toml"), "name = [").expect("toml");
        write_disk(&broken);

        let bad_ram = write_vm(root, "badram", "badram");
        let mut config = VmConfig::new("badram");
        config.ram_mib = 1;
        std::fs::write(
            bad_ram.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");

        let entries = scan_with(root, "macos-tahoe", &[], None, &|_| false);
        let broken_entry = entries
            .iter()
            .find(|e| e.name == "broken1")
            .expect("broken");
        assert!(
            matches!(broken_entry.status, VmStatus::Broken { .. }),
            "{:?}",
            broken_entry.status
        );
        let ram_entry = entries
            .iter()
            .find(|e| e.name == "badram")
            .expect("bad ram");
        let reason = ram_entry.broken_reason().expect("reason");
        assert!(
            reason.contains("ram_mib"),
            "field named in reason: {reason}"
        );
        assert!(matches!(ram_entry.config, VmConfigLoad::Broken(_)));
    }

    #[test]
    fn name_mismatch_is_broken() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = write_vm(directory.path(), "folder1", "other-name");
        write_disk(&dir);
        let entries = scan_with(directory.path(), "macos-tahoe", &[], None, &|_| false);
        let entry = &entries[0];
        assert!(entry.config_name_mismatch);
        assert!(matches!(entry.status, VmStatus::Broken { .. }));
        assert!(entry.usable_config().is_none());
    }

    #[test]
    fn disk_without_config_is_missing_config_not_syntax_broken() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path().join("vms").join("orphan");
        std::fs::create_dir_all(&dir).expect("dir");
        write_disk(&dir);
        let entries = scan_with(directory.path(), "macos-tahoe", &[], None, &|_| false);
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0].config, VmConfigLoad::Missing));
        assert!(matches!(entries[0].status, VmStatus::Broken { .. }));
    }

    #[test]
    fn folder_without_config_or_disk_is_skipped() {
        let directory = tempfile::tempdir().expect("temp dir");
        let junk = directory.path().join("vms").join("junk");
        std::fs::create_dir_all(&junk).expect("dir");
        std::fs::write(junk.join("notes.txt"), b"x").expect("notes");
        // A plain file under vms/ is skipped too.
        std::fs::create_dir_all(directory.path().join("vms")).expect("vms");
        std::fs::write(directory.path().join("vms").join("file.txt"), b"x").expect("file");
        let entries = scan_with(directory.path(), "macos-tahoe", &[], None, &|_| false);
        assert!(entries.is_empty());
    }

    fn write_engine(root: &Path, vm: &str, recorded: &str, installed: bool) {
        let dir = root.join("vms").join(vm);
        std::fs::create_dir_all(&dir).expect("vm dir");
        std::fs::write(dir.join("engine.id"), recorded).expect("engine.id");
        if installed {
            let engine = root.join("engines").join(recorded);
            std::fs::create_dir_all(&engine).expect("engine dir");
            let mut manifest = reims_testkit::manifest();
            manifest.engine_id = recorded.to_owned();
            std::fs::write(
                engine.join("manifest.json"),
                serde_json::to_string(&manifest).expect("manifest json"),
            )
            .expect("manifest");
        }
    }

    #[test]
    fn engine_binding_covers_every_variant_including_escape() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        for name in ["plain", "cated", "lost", "esc", "none1"] {
            write_vm(root, name, name);
        }
        write_engine(root, "plain", "win64-master-20261208T113654Z", true);
        write_engine(root, "cated", "win64-master-cat", false);
        write_engine(root, "lost", "win64-master-lost", false);
        write_engine(root, "esc", "../escape", false);

        let catalog = vec![String::from("win64-master-cat")];
        let entries = scan_with(root, "macos-tahoe", &catalog, None, &|_| false);
        let by_name = |name: &str| {
            entries
                .iter()
                .find(|entry| entry.name == name)
                .expect("entry")
                .engine
                .clone()
        };
        assert_eq!(
            by_name("plain"),
            EngineBinding::Installed(String::from("win64-master-20261208T113654Z"))
        );
        assert_eq!(
            by_name("cated"),
            EngineBinding::CatalogOnly(String::from("win64-master-cat"))
        );
        assert_eq!(
            by_name("lost"),
            EngineBinding::Missing(String::from("win64-master-lost"))
        );
        assert_eq!(
            by_name("esc"),
            EngineBinding::Garbage(String::from("../escape"))
        );
        assert_eq!(by_name("none1"), EngineBinding::None);
        // The escaping id never produced a path outside the root.
        assert!(!root.join("escape").exists());
    }

    #[test]
    fn duplicate_mac_and_port_warn_on_both_cards() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        for name in ["vm-one", "vm-two"] {
            let dir = root.join("vms").join(name);
            std::fs::create_dir_all(&dir).expect("dir");
            let mut config = VmConfig::new(name);
            config.mac = String::from("52:54:00:11:22:33");
            config.forwards = vec![reims_core::prelude::GuestForward::ssh_loopback()];
            std::fs::write(
                dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("vm.toml");
        }
        let entries = scan_with(root, "macos-tahoe", &[], None, &|_| false);
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            assert!(
                entry.warnings.contains(&VmWarning::DuplicateMac),
                "{entry:?}"
            );
            assert!(
                entry.warnings.contains(&VmWarning::DuplicateHostPort(2222)),
                "{entry:?}"
            );
        }
    }

    #[test]
    fn status_precedence_table() {
        let broken = Some(String::from("bad"));
        // Running outranks suspended and broken.
        assert_eq!(
            status_for(
                false,
                None,
                Some((42, Some(5))),
                false,
                true,
                broken.clone()
            ),
            VmStatus::Running {
                pid: 42,
                uptime_secs: Some(5)
            }
        );
        // Conflict outranks suspended/broken but not a genuine running pid.
        assert_eq!(
            status_for(false, None, Some((42, None)), true, true, broken.clone()),
            VmStatus::Conflict
        );
        assert_eq!(
            status_for(false, None, None, false, true, broken.clone()),
            VmStatus::Suspended
        );
        assert_eq!(
            status_for(false, None, None, false, false, broken),
            VmStatus::Broken {
                reason: String::from("bad")
            }
        );
        assert_eq!(
            status_for(false, None, None, false, false, None),
            VmStatus::Stopped
        );
    }

    #[test]
    fn active_hint_drives_the_active_status() {
        let hint = ActiveHint {
            launched: true,
            suspended: false,
            uptime_secs: Some(9),
        };
        assert_eq!(
            status_for(true, Some(&hint), None, false, false, None),
            VmStatus::Running {
                pid: 0,
                uptime_secs: Some(9)
            }
        );
        let hint = ActiveHint {
            launched: false,
            suspended: true,
            uptime_secs: None,
        };
        assert_eq!(
            status_for(true, Some(&hint), None, false, false, None),
            VmStatus::Suspended
        );
    }

    #[test]
    fn running_inactive_vm_is_detected_through_its_pidfile_only() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_vm(root, "other", "other");
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "other");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        let own_pid = std::process::id();
        std::fs::write(ctl_dir.join("qemu.pid"), own_pid.to_string()).expect("pidfile");

        // The injected probe calls the test process alive (the real probe
        // also matches the process name, which no test process can be).
        let entries = scan_with(root, "macos-tahoe", &[], None, &|pid| pid == own_pid);
        assert!(matches!(entries[0].status, VmStatus::Running { pid, .. } if pid == own_pid));
    }

    #[test]
    fn boot_vm_choice_matrix() {
        let candidate = |name: &str, running: bool| BootVmCandidate {
            name: String::from(name),
            running,
        };
        // Nothing discovered: the remembered VM, else the default.
        assert_eq!(pick_boot_vm(&[], None, "macos-tahoe"), "macos-tahoe");
        assert_eq!(
            pick_boot_vm(&[], Some("macos-27"), "macos-tahoe"),
            "macos-27"
        );
        // A running VM outranks a remembered stopped one.
        let mixed = [candidate("macos-tahoe", false), candidate("macos-27", true)];
        assert_eq!(
            pick_boot_vm(&mixed, Some("macos-tahoe"), "macos-tahoe"),
            "macos-27"
        );
        // Several running: the remembered one wins when it is among them,
        // otherwise the lexicographically first name (input order must not
        // matter: "b" is listed first on purpose).
        let two = [candidate("b", true), candidate("a", true)];
        assert_eq!(pick_boot_vm(&two, Some("b"), "z"), "b");
        assert_eq!(pick_boot_vm(&two, Some("c"), "z"), "a");
        assert_eq!(pick_boot_vm(&two, None, "z"), "a");
        // None running keeps the remembered VM even when the default differs.
        let stopped = [candidate("a", false), candidate("b", false)];
        assert_eq!(pick_boot_vm(&stopped, Some("b"), "a"), "b");
        assert_eq!(pick_boot_vm(&stopped, None, "a"), "a");
    }

    #[test]
    fn boot_candidates_read_both_pidfile_locations() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        for name in ["from-vms", "from-ctl", "stale"] {
            write_vm(root, name, name);
        }
        let own_pid = std::process::id();
        // The launcher's copy under the VM folder...
        std::fs::write(root.join("vms/from-vms/qemu.pid"), own_pid.to_string()).expect("pidfile");
        // ...and reims-ctl's registration, the one adoption reads.
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "from-ctl");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join("qemu.pid"), own_pid.to_string()).expect("pidfile");
        // A pidfile naming a dead process never counts.
        std::fs::write(root.join("vms/stale/qemu.pid"), "4294967295").expect("pidfile");
        // A plain file under vms/ is not a VM folder.
        std::fs::write(root.join("vms/notes.txt"), b"x").expect("file");

        let candidates = boot_vm_candidates_with(root, &|pid| pid == own_pid);
        let running = |name: &str| {
            candidates
                .iter()
                .find(|candidate| candidate.name == name)
                .expect("candidate")
                .running
        };
        assert!(running("from-vms"));
        assert!(running("from-ctl"));
        assert!(!running("stale"));
        assert_eq!(candidates.len(), 3);
    }

    fn bare_entry(name: &str) -> VmEntry {
        VmEntry {
            name: name.to_owned(),
            dir_rel: PathBuf::from("vms").join(name),
            canonical_path: PathBuf::from("vms").join(name),
            config: VmConfigLoad::Missing,
            config_name_mismatch: false,
            engine: EngineBinding::None,
            is_active: false,
            status: VmStatus::Stopped,
            images: ImagesMeta {
                system_disk: Some(ImageFile {
                    len: 10,
                    modified: Some(SystemTime::now()),
                }),
                installer: None,
                boot: Some(ImageFile {
                    len: 1,
                    modified: None,
                }),
                firmware_code: None,
                firmware_vars: None,
            },
            warnings: Vec::new(),
            disk_info: None,
        }
    }

    #[test]
    fn image_stamp_tracks_disk_and_engine() {
        let mut entry = bare_entry("vm1");
        assert!(entry.image_stamp().is_none(), "no engine, no stamp");
        entry.engine = EngineBinding::Installed(String::from("eng-1"));
        let stamp = entry.image_stamp().expect("stamp");
        assert_eq!(stamp.len, 10);
        assert_eq!(stamp.engine_id, "eng-1");
        entry.images.system_disk = None;
        assert!(entry.image_stamp().is_none(), "no disk, no stamp");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_folders_are_skipped() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let real = write_vm(root, "real", "real");
        std::os::unix::fs::symlink(&real, root.join("vms").join("linked")).expect("symlink");
        let entries = scan_with(root, "macos-tahoe", &[], None, &|_| false);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["real"]);
    }
}
