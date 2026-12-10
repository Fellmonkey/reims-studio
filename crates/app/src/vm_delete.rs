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
}

/// Why a deletion refused or failed. The running guard is its own variant
/// so callers (the CLI JSON surface) can report `running: true` instead of
/// guessing from the message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VmDeleteError {
    /// The VM's QEMU process is alive; nothing was touched.
    Running,
    /// Any other refusal or failure, with its message.
    Failed(String),
}

impl fmt::Display for VmDeleteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Running => formatter.write_str("VM is running; stop it before deleting"),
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
/// Returns [`VmDeleteError::Running`] when the VM is running, and
/// [`VmDeleteError::Failed`] for the unsupported-`--keep-files` refusal or
/// a directory that cannot be removed.
pub(crate) fn delete_vm_sync(
    root: &Path,
    name: &str,
    engine: Option<&str>,
    keep_files: bool,
) -> Result<VmDeleteOutcome, VmDeleteError> {
    delete_vm_sync_inner(root, name, engine, keep_files, &|pid| {
        reims_platform::qemu_process_is_alive(pid)
    })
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
) -> Result<VmDeleteOutcome, VmDeleteError> {
    let ctl_dir = ctl_vm_dir(root, name);
    let vm_dir = reims_engine_mgr::vm_dir(root, name);
    let registration_existed = ctl_dir.is_dir();
    let vm_dir_existed = vm_dir.is_dir();
    let existed = registration_existed || vm_dir_existed;

    // Running guard, before any mutation: deleting the folders of a live
    // QEMU would strand the process without its configuration.
    if let Some(pid) = pidfile_pid(&ctl_dir)
        && qemu_is_alive(pid)
    {
        return Err(VmDeleteError::Running);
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

    remove_dir_all_with_retry(&ctl_dir)?;
    let mut vm_dir_removed = false;
    if !keep_files {
        remove_dir_all_with_retry(&vm_dir)?;
        vm_dir_removed = vm_dir_existed && !vm_dir.exists();
    }

    Ok(VmDeleteOutcome {
        name: name.to_owned(),
        existed,
        keep_files,
        registration_removed: registration_existed && !ctl_dir.exists(),
        vm_dir_removed,
        suspend_discarded,
    })
}

/// The pid named by `dir/qemu.pid`, when the pidfile parses.
fn pidfile_pid(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Removes a directory tree, retrying briefly against transient Windows
/// file locks (a just-exited tool process can hold a handle for a moment).
/// A missing directory is already removed.
fn remove_dir_all_with_retry(dir: &Path) -> Result<(), VmDeleteError> {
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

        let error = delete_vm_sync_inner(root, "testvm", None, false, &|_| true)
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
