//! VM deletion: the `reims-ctl` registration is dropped best-effort through
//! [`crate::actions::CtlClient`], and the manual directory cleanup is
//! authoritative (the precedent is `register` in `actions::ctl`, which drops
//! the registry entry and then recreates the folder itself).
//!
//! A probe of the bundled engine (2026-12-03 build) pinned the upstream
//! semantics this builds on: `delete <name> -y` removes the VM's directory
//! (`--dir`, the `reims-ctl` folder here) but an in-place disk living
//! outside it survives, while `delete --keep-files -y` removes only the
//! registration and leaves every file in place. Studio therefore always
//! finishes the job itself: the suspend snapshot and the `reims-ctl`
//! folder go away unconditionally, and the `vms/<name>` folder (disk,
//! `vm.toml`) goes away too unless files are kept.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use crate::actions::CtlClient;
use crate::actions::ctl::ctl_vm_dir;

/// What one successful deletion removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmDeleteOutcome {
    /// Name of the deleted VM.
    pub(crate) name: String,
    /// Whether anything of the VM was present when deletion started.
    pub(crate) existed: bool,
    /// Whether the VM's own folder was kept (`--keep-files`).
    pub(crate) keep_files: bool,
    /// Whether the `reims-ctl` registration folder is gone because of this
    /// deletion (it was present at the start and absent at the end).
    pub(crate) registration_removed: bool,
    /// Whether `vms/<name>` was removed by this deletion. Always false
    /// when files were kept.
    pub(crate) vm_dir_removed: bool,
    /// Whether a sealed suspend snapshot was present and discarded.
    pub(crate) suspend_discarded: bool,
    /// Whether a REIMSPROV provision image present at deletion was
    /// securely wiped (zeroed and removed) by this deletion. False
    /// when no image was present.
    pub(crate) provision_wiped: bool,
    /// Whether the provision wipe could not finish (the image was
    /// locked or otherwise unwipable now): deletion still proceeded,
    /// and the wipe-pending marker survives in the kept folder (when
    /// files are kept) for the next cold start to retry. Callers
    /// surface this as a warning.
    pub(crate) provision_wipe_pending: bool,
}

/// Why a deletion refused or failed. The running guard is its own variant
/// so callers (the CLI JSON surface) can report `running: true` instead of
/// guessing from the message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VmDeleteError {
    /// The VM's QEMU process is alive; nothing was touched.
    Running,
    /// Cloned VMs' overlay disks still back onto this VM's disk; deleting
    /// it would strand them. Nothing was touched.
    BackingInUse(Vec<String>),
    /// Any other refusal or failure, with its message.
    Failed(String),
}

impl fmt::Display for VmDeleteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Running => formatter.write_str("VM is running; stop it before deleting"),
            Self::BackingInUse(children) => write!(
                formatter,
                "VM is the backing disk for cloned VM(s) {}; \
                 delete those clones before deleting this VM",
                children.join(", ")
            ),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for VmDeleteError {}

/// Deletes one VM from the portable folder at `root`.
///
/// The manual cleanup is authoritative and idempotent: a nonexistent VM
/// answers `existed: false`, and a repeat call after a partial failure
/// finishes whatever is left. When `engine` is given, the registration is
/// also dropped through the bundled `reims-ctl` first (best-effort: a tool
/// failure never blocks the manual cleanup), except that a `keep_files`
/// deletion on a tool without `--keep-files` refuses before anything is
/// touched. A live QEMU pid refuses before any mutation.
///
/// # Errors
///
/// Returns [`VmDeleteError::Running`] when the VM is running,
/// [`VmDeleteError::BackingInUse`] when clone overlays still back onto its
/// disk, and [`VmDeleteError::Failed`] for the unsupported-`--keep-files`
/// refusal or a directory that cannot be removed.
///
/// The backing-parent guard reads other VMs' disks through a `qemu-img`:
/// the deleted VM's own engine when given, otherwise any inventoried VM's
/// installed engine. With no engine anywhere on disk the guard cannot run
/// and is skipped — the deletion proceeds, as it did before clones existed.
pub(crate) fn delete_vm_sync(
    root: &Path,
    name: &str,
    engine: Option<&str>,
    keep_files: bool,
) -> Result<VmDeleteOutcome, VmDeleteError> {
    let img = engine
        .map(|engine_id| reims_engine_mgr::tool(root, engine_id, reims_engine_mgr::Tool::QemuImg))
        .or_else(|| {
            crate::vm_inventory::scan_with(root, name, &[], None, &|_| false)
                .iter()
                .filter_map(|entry| entry.engine.installed_id())
                .next()
                .map(|engine_id| {
                    reims_engine_mgr::tool(root, engine_id, reims_engine_mgr::Tool::QemuImg)
                })
        });
    let disk_info = move |disk: &Path| {
        let img = img.as_ref()?;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        crate::qimg::info(img, disk, &tr).ok()
    };
    delete_vm_sync_inner(
        root,
        name,
        engine,
        keep_files,
        &|pid| reims_platform::qemu_process_is_alive(pid),
        &disk_info,
    )
}

/// [`delete_vm_sync`] with the QEMU-liveness probe injected, so the running
/// guard can be unit-tested without a real QEMU: the production probe is
/// name-checked (`qemu_process_is_alive` is false for an ordinary test
/// process, whose name carries no `qemu`).
fn delete_vm_sync_inner(
    root: &Path,
    name: &str,
    engine: Option<&str>,
    keep_files: bool,
    qemu_is_alive: &dyn Fn(u32) -> bool,
    disk_info: &dyn Fn(&Path) -> Option<crate::qimg::Qcow2Info>,
) -> Result<VmDeleteOutcome, VmDeleteError> {
    let ctl_dir = ctl_vm_dir(root, name);
    let vm_dir = reims_engine_mgr::vm_dir(root, name);
    let config = crate::load_vm_config(root, name);
    let storage_dir = config.as_ref().map_or_else(
        || vm_dir.clone(),
        |config| crate::vm_paths::storage_dir(root, name, config),
    );
    // Never remove a folder a hand-edited config pointed into launcher
    // data (for example the portable root's own `vms/` container).
    let remove_custom_storage = storage_dir != vm_dir
        && config.as_ref().is_none_or(|config| {
            crate::vm_paths::storage_location_error(root, name, config).is_none()
        });
    let registration_existed = ctl_dir.is_dir();
    let vm_dir_existed = vm_dir.is_dir();
    let existed = registration_existed || vm_dir_existed;

    // Running guard, before any mutation: deleting the folders of a live
    // QEMU would strand the process without its configuration.
    if let Some(pid) = crate::vm_inventory::pidfile_pid(&ctl_dir)
        && qemu_is_alive(pid)
    {
        return Err(VmDeleteError::Running);
    }

    // Backing-parent guard, still before any mutation: a disk that clone
    // overlays read must not disappear underneath them.
    let disk = config.as_ref().map_or_else(
        || vm_dir.join("disk.qcow2"),
        |config| crate::vm_paths::disk_path(root, name, config),
    );
    let children = crate::vm_clone::cow_children_with(root, &disk, disk_info);
    if !children.is_empty() {
        return Err(VmDeleteError::BackingInUse(children));
    }

    // A kept-files deletion on a tool without `--keep-files` must refuse
    // before anything is touched: falling back to a full delete would
    // destroy exactly the files the user asked to keep.
    let client = engine.map(|engine_id| CtlClient::at(root, engine_id));
    if keep_files
        && let Some(client) = &client
        && !client.delete_keep_files_supported()
    {
        return Err(VmDeleteError::Failed(String::from(
            "this engine's reims-ctl has no --keep-files for delete; \
             update the engine or delete without --keep-files",
        )));
    }

    let suspend_discarded = crate::suspend::has_suspend_state(&ctl_dir);

    crate::qmp::invalidate_qmp_session();
    if let Some(client) = &client {
        // Best-effort: the manual cleanup below is authoritative, so a
        // tool failure (stale registry, missing bundle) never blocks it.
        let _ = client.delete(name, keep_files);
    }
    crate::suspend::remove_suspend_state(&ctl_dir).map_err(VmDeleteError::Failed)?;
    crate::suspend::clear_pending(&ctl_dir);

    // Securely wipe the REIMSPROV provision image before any folder
    // goes away (and, with `--keep-files`, wipe only the image file
    // itself — the folder, `vm.toml` and disk stay). A pending wipe
    // never blocks deletion: the marker records the retry for the
    // next cold start, and a full delete's folder removal takes the
    // still-locked file with the rest of the tree anyway.
    let (provision_wiped, provision_wipe_pending) =
        match crate::provision::secure_remove_provision_image(&vm_dir) {
            Ok(
                crate::provision::SecureRemoveOutcome::Removed
                | crate::provision::SecureRemoveOutcome::SymlinkUnlinked,
            ) => (true, false),
            Ok(crate::provision::SecureRemoveOutcome::AlreadyAbsent) => (false, false),
            Ok(crate::provision::SecureRemoveOutcome::WipePending) => (false, true),
            Err(_) => (false, true),
        };

    remove_dir_all_with_retry(&ctl_dir)?;
    let mut vm_dir_removed = false;
    if !keep_files {
        remove_dir_all_with_retry(&vm_dir)?;
        vm_dir_removed = vm_dir_existed && !vm_dir.exists();
        if remove_custom_storage {
            remove_dir_all_with_retry(&storage_dir)?;
        }
    }

    Ok(VmDeleteOutcome {
        name: name.to_owned(),
        existed,
        keep_files,
        registration_removed: registration_existed && !ctl_dir.exists(),
        vm_dir_removed,
        suspend_discarded,
        provision_wiped,
        provision_wipe_pending,
    })
}

/// Removes a directory tree, retrying briefly against transient Windows
/// file locks (a just-exited tool process can hold a handle for a moment).
/// A missing directory is already removed.
pub(crate) fn remove_dir_all_with_retry(dir: &Path) -> Result<(), VmDeleteError> {
    const ATTEMPTS: usize = 6;
    /// Pause between attempts, against Windows file locks.
    const RETRY_PAUSE: Duration = Duration::from_millis(250);
    let mut last_error: Option<std::io::Error> = None;
    for attempt in 0..ATTEMPTS {
        if !dir.exists() {
            return Ok(());
        }
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(_error) if !dir.exists() => return Ok(()),
            Err(error) => last_error = Some(error),
        }
        if attempt + 1 < ATTEMPTS {
            std::thread::sleep(RETRY_PAUSE);
        }
    }
    if dir.exists() {
        return Err(VmDeleteError::Failed(match last_error {
            Some(error) => format!("cannot remove {}: {error}", dir.display()),
            None => format!("cannot remove {}", dir.display()),
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{VmDeleteError, delete_vm_sync, delete_vm_sync_inner};
    use crate::actions::ctl::ctl_vm_dir;
    use std::path::Path;

    /// One VM on disk: a `reims-ctl` registration (with a suspend snapshot
    /// and pending marker) plus the launcher's own folder with a disk.
    fn fixture(root: &Path, name: &str) {
        let ctl_dir = ctl_vm_dir(root, name);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join("vm.toml"), "name = \"testvm\"\n").expect("ctl vm.toml");
        std::fs::write(ctl_dir.join(crate::suspend::STATE_FILE), b"vmstate").expect("state");
        std::fs::write(ctl_dir.join(crate::suspend::META_FILE), b"{}").expect("meta");
        std::fs::write(ctl_dir.join("suspend.pending.json"), b"{}").expect("pending");
        let vm_dir = reims_engine_mgr::vm_dir(root, name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("vm.toml"), "schema_version = 1\n").expect("vm.toml");
        std::fs::write(vm_dir.join("disk.qcow2"), b"disk").expect("disk");
    }

    #[test]
    fn full_delete_removes_both_folders_and_the_suspend_snapshot() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "testvm");

        let outcome = delete_vm_sync(root, "testvm", None, false).expect("delete");
        assert!(outcome.existed);
        assert!(!outcome.keep_files);
        assert!(outcome.registration_removed);
        assert!(outcome.vm_dir_removed);
        assert!(outcome.suspend_discarded);
        assert!(!ctl_vm_dir(root, "testvm").exists());
        assert!(!reims_engine_mgr::vm_dir(root, "testvm").exists());

        // Idempotent: a repeat call finds nothing left to do.
        let again = delete_vm_sync(root, "testvm", None, false).expect("delete again");
        assert!(!again.existed);
        assert!(!again.registration_removed);
        assert!(!again.vm_dir_removed);
        assert!(!again.suspend_discarded);
    }

    #[test]
    fn keep_files_delete_keeps_the_vm_folder_but_drops_the_registration() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "testvm");

        let outcome = delete_vm_sync(root, "testvm", None, true).expect("delete");
        assert!(outcome.existed);
        assert!(outcome.keep_files);
        assert!(outcome.registration_removed);
        assert!(!outcome.vm_dir_removed);
        assert!(!ctl_vm_dir(root, "testvm").exists());
        let vm_dir = reims_engine_mgr::vm_dir(root, "testvm");
        assert!(vm_dir.join("disk.qcow2").is_file(), "disk kept");
        assert!(vm_dir.join("vm.toml").is_file(), "vm.toml kept");
    }

    #[test]
    fn a_running_vm_refuses_deletion_without_touching_anything() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "testvm");
        // The pidfile names this (alive) test process, and the injected
        // probe reports it alive — the production probe is name-checked,
        // so it would (correctly) call this process not-QEMU; see
        // `delete_vm_sync_inner`.
        std::fs::write(
            ctl_vm_dir(root, "testvm").join("qemu.pid"),
            std::process::id().to_string(),
        )
        .expect("pidfile");

        let error = delete_vm_sync_inner(root, "testvm", None, false, &|_| true, &|_| None)
            .expect_err("running refuses");
        assert_eq!(error, VmDeleteError::Running);
        assert!(ctl_vm_dir(root, "testvm").join("vm.toml").is_file());
        assert!(
            ctl_vm_dir(root, "testvm")
                .join(crate::suspend::STATE_FILE)
                .is_file()
        );
        assert!(
            reims_engine_mgr::vm_dir(root, "testvm")
                .join("disk.qcow2")
                .is_file()
        );
    }

    #[test]
    fn deleting_a_backing_parent_refuses_and_touches_nothing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "testvm");
        // A clone whose disk backs onto testvm's, per the injected info read.
        fixture(root, "testclone");
        let clone_disk = reims_engine_mgr::vm_dir(root, "testclone").join("disk.qcow2");
        let info_of = |disk: &Path| {
            (disk == clone_disk).then(|| crate::qimg::Qcow2Info {
                format: String::from("qcow2"),
                actual_bytes: 1,
                virtual_bytes: 1024,
                backing_file: Some(String::from("../testvm/disk.qcow2")),
                snapshots: Vec::new(),
                options: crate::qimg::Qcow2CreateOptions::default(),
            })
        };

        let error = delete_vm_sync_inner(root, "testvm", None, false, &|_| false, &info_of)
            .expect_err("backing parent refuses deletion");
        assert_eq!(
            error,
            VmDeleteError::BackingInUse(vec![String::from("testclone")])
        );
        assert!(
            error.to_string().contains("testclone"),
            "message names the child: {error}"
        );
        assert_eq!(
            crate::vm_clone::cow_children_with(
                root,
                &reims_engine_mgr::vm_dir(root, "testvm").join("disk.qcow2"),
                &info_of,
            ),
            [String::from("testclone")]
        );
        assert!(ctl_vm_dir(root, "testvm").join("vm.toml").is_file());
        assert!(
            reims_engine_mgr::vm_dir(root, "testvm")
                .join("disk.qcow2")
                .is_file()
        );
        assert!(
            reims_engine_mgr::vm_dir(root, "testclone")
                .join("disk.qcow2")
                .is_file()
        );

        // The clone itself deletes fine (nothing backs onto it).
        let outcome = delete_vm_sync_inner(root, "testclone", None, false, &|_| false, &info_of)
            .expect("clone deletes");
        assert!(outcome.vm_dir_removed);
        // ...and then the parent is deletable too.
        let outcome = delete_vm_sync_inner(root, "testvm", None, false, &|_| false, &info_of)
            .expect("parent deletes once the clone is gone");
        assert!(outcome.vm_dir_removed);
    }

    #[test]
    fn full_delete_wipes_the_provision_image_first() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "testvm");
        let vm_dir = reims_engine_mgr::vm_dir(root, "testvm");
        let image = crate::provision::provision_image_path(&vm_dir);
        std::fs::write(&image, b"provision-secret-hash").expect("provision image");

        let outcome = delete_vm_sync(root, "testvm", None, false).expect("delete");
        assert!(outcome.provision_wiped, "present image was wiped");
        assert!(!outcome.provision_wipe_pending);
        assert!(outcome.vm_dir_removed);
        assert!(!image.exists(), "provision image gone with the folder");

        // No image present: nothing to wipe, no pending warning.
        let again = delete_vm_sync(root, "testvm", None, false).expect("delete again");
        assert!(!again.provision_wiped);
        assert!(!again.provision_wipe_pending);
    }

    #[test]
    fn keep_files_delete_wipes_only_the_provision_image() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        fixture(root, "testvm");
        let vm_dir = reims_engine_mgr::vm_dir(root, "testvm");
        let image = crate::provision::provision_image_path(&vm_dir);
        std::fs::write(&image, b"provision-secret-hash").expect("provision image");

        let outcome = delete_vm_sync(root, "testvm", None, true).expect("delete");
        assert!(outcome.provision_wiped);
        assert!(!outcome.provision_wipe_pending);
        assert!(!outcome.vm_dir_removed);
        assert!(
            !image.exists(),
            "provision image wiped even when keeping files"
        );
        assert!(vm_dir.join("vm.toml").is_file(), "vm.toml kept");
        assert!(vm_dir.join("disk.qcow2").is_file(), "disk kept");
    }

    #[test]
    fn a_missing_vm_deletes_as_not_existed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome =
            delete_vm_sync(directory.path(), "testvm", None, false).expect("delete missing");
        assert!(!outcome.existed);
        assert!(!outcome.registration_removed);
        assert!(!outcome.vm_dir_removed);
        assert!(!outcome.suspend_discarded);
        assert_eq!(outcome.name, "testvm");
    }
}
