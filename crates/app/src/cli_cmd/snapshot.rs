use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use reims_engine_mgr::{Tool, tool, vm_dir};
use serde_json::{Value, json};

use super::{CmdOutcome, Flags, resolve_engine, settings, target_vm};

/// Resolves one engine tool inside its bundle: `(portable root, engine
/// id, tool) -> path`. The production resolver is the bundle layout
/// ([`tool`]); the resize outcome takes it injected so its
/// happy-path test can point `qemu-img` at a script shim on every
/// host (no `.cmd` batch file can occupy the bundle's
/// `bin/qemu-img.exe` name on Windows) — the `ToolResolver` pattern
/// of the import seam in `create.rs`.
type ToolResolver<'a> = dyn Fn(&Path, &str, Tool) -> PathBuf + 'a;

fn snapshot_paths(root: &Path, name: &str) -> Result<(PathBuf, PathBuf), String> {
    snapshot_paths_with(root, name, &|root, engine_id, tool_kind| {
        tool(root, engine_id, tool_kind)
    })
}

fn snapshot_paths_with(
    root: &Path,
    name: &str,
    resolve_tool: &ToolResolver<'_>,
) -> Result<(PathBuf, PathBuf), String> {
    let engine_id = if name == reims_engine_mgr::DEFAULT_VM {
        let settings = settings(root)?;
        resolve_engine(root, settings.channel).ok_or_else(|| String::from("no engine selected"))?
    } else {
        crate::vm_inventory::scan(root, reims_engine_mgr::DEFAULT_VM)
            .into_iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| format!("no VM named {name} (see vm list)"))?
            .engine
            .installed_id()
            .map(ToOwned::to_owned)
            .ok_or_else(|| format!("VM {name}'s engine bundle is not installed (see vm list)"))?
    };
    let img = resolve_tool(root, &engine_id, Tool::QemuImg);
    // A raw-passthrough VM has no qcow2 image: snapshot, compact and
    // resize all refuse here, centrally, before any tool runs.
    let config = crate::load_vm_config(root, name);
    if let Some(config) = &config
        && let Err(error) = crate::disk::ensure_image_disk(
            config,
            "raw host disks do not support snapshot, compact or resize operations",
        )
    {
        return Err(error);
    }
    let disk = config.as_ref().map_or_else(
        || vm_dir(root, name).join("disk.qcow2"),
        |config| crate::vm_paths::disk_path(root, name, config),
    );
    Ok((img, disk))
}

pub(super) fn snapshot_list_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let (img, disk) = match snapshot_paths(root, target_vm(flags)) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    match crate::snapshot::list_snapshots(&img, &disk, crate::i18n::Locale::ENGLISH) {
        Ok(list) => {
            let mut human = format!(
                "{} used of {} · {} snapshot(s)\n",
                crate::ui::format::bytes(list.disk_actual_bytes),
                crate::ui::format::bytes(list.disk_virtual_bytes),
                list.snapshots.len(),
            );
            if let Some(enabled) = list.extended_l2 {
                human.push_str(&format!(
                    "extended L2: {}\n",
                    if enabled { "on" } else { "off" }
                ));
            }
            let items: Vec<Value> = list
                .snapshots
                .iter()
                .map(|snap| {
                    human.push_str(&format!(
                        "  #{} {} · {} · VM state {}\n",
                        snap.id,
                        snap.name,
                        snap.created_label,
                        crate::ui::format::bytes(snap.vm_state_bytes),
                    ));
                    json!({
                        "id": snap.id,
                        "name": snap.name,
                        "created_label": snap.created_label,
                        "created_unix": snap.created_at_unix,
                        "vm_state_bytes": snap.vm_state_bytes,
                    })
                })
                .collect();
            CmdOutcome::ok(
                json!({
                    "snapshots": items,
                    "disk_actual_bytes": list.disk_actual_bytes,
                    "disk_virtual_bytes": list.disk_virtual_bytes,
                    "format": list.format,
                    "extended_l2": list.extended_l2,
                }),
                human.trim_end().to_owned(),
            )
        }
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

pub(super) fn snapshot_op_outcome(
    root: &Path,
    args: &[String],
    flags: &Flags,
    op: crate::snapshot::SnapshotOp,
) -> CmdOutcome {
    snapshot_op_outcome_inner(root, args, flags, op, &|pid| {
        reims_platform::qemu_process_is_alive(pid)
    })
}

/// [`snapshot_op_outcome`] with the QEMU-liveness probe injected, so the
/// running guard can be unit-tested without a real QEMU: the production probe
/// is name-checked (`qemu_process_is_alive` is false for an ordinary test
/// process, whose name carries no `qemu`) — the same seam `vm_delete` uses.
fn snapshot_op_outcome_inner(
    root: &Path,
    args: &[String],
    flags: &Flags,
    op: crate::snapshot::SnapshotOp,
    qemu_is_alive: &dyn Fn(u32) -> bool,
) -> CmdOutcome {
    // Usage checks (name, --yes) come before touching config/toolchain, so
    // misuse is reported the same way with or without a readable settings
    // file. CLI output stays English (docs/I18N.md), hence the English
    // translator for the shared validation/summary wording.
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let tag = match op {
        crate::snapshot::SnapshotOp::Create => {
            let name = args.first().cloned().unwrap_or_else(|| {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs());
                format!("cli-{secs}")
            });
            match crate::snapshot::validate_snapshot_name(&name, &english) {
                Ok(tag) => tag,
                Err(error) => return CmdOutcome::fail(error),
            }
        }
        _ => {
            if !flags.yes {
                return CmdOutcome::usage(format!(
                    "snapshot {} is destructive; pass --yes to confirm",
                    op.verb()
                ));
            }
            let Some(name) = args.first() else {
                return CmdOutcome::usage("snapshot name required");
            };
            match crate::snapshot::validate_snapshot_name(name, &english) {
                Ok(tag) => tag,
                Err(error) => return CmdOutcome::fail(error),
            }
        }
    };
    // The disk image must not be touched by an external qemu-img while QEMU
    // has it open: a snapshot taken that way corrupts the snapshot metadata
    // (the running emulator's cached tables overwrite the external writes).
    // Resize and compact guard the same way; listing stays read-only.
    let target = target_vm(flags);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, target);
    let pidfile_pid = std::fs::read_to_string(ctl_dir.join("qemu.pid"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok());
    if pidfile_pid.is_some_and(qemu_is_alive) {
        let action = match op {
            crate::snapshot::SnapshotOp::Create => "creating",
            crate::snapshot::SnapshotOp::Restore => "restoring",
            crate::snapshot::SnapshotOp::Delete => "deleting",
        };
        return CmdOutcome::fail(format!("VM is running; stop it before {action} a snapshot"));
    }
    let (img, disk) = match snapshot_paths(root, target) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    match crate::snapshot::run_snapshot_op_in(
        root,
        &img,
        &disk,
        op,
        &tag,
        crate::i18n::Locale::ENGLISH,
    ) {
        Ok(message) => CmdOutcome::ok(json!({ "snapshot": tag, "op": op.verb() }), message),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// Whether the pidfile of `name` names a still-running QEMU process (the
/// same liveness signal `vm status` uses).
fn vm_is_live(root: &Path, name: &str) -> bool {
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let Ok(raw) = std::fs::read_to_string(dir.join("qemu.pid")) else {
        return false;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return false;
    };
    reims_platform::qemu_process_is_alive(pid)
}

/// `vm resize SIZE` / `disk resize SIZE`: grow the stopped VM's disk.
///
/// The size is required (`256G`, or `+64G` for a delta) and validated
/// against the current image size before anything runs — misuse is a usage
/// error (exit 2), while a running or suspended VM and tool failures are
/// operational failures (exit 1). Unlike compaction, a resize never
/// requires `--yes` and internal snapshots are allowed. On success the
/// saved `disk_size_gib` follows when the new size is a whole GiB count,
/// and the guest APFS expansion is left to the user (Phase 1: the command
/// is printed, never typed into the guest).
pub(super) fn resize_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    resize_outcome_for(
        root,
        target_vm(flags),
        args,
        &|root, engine_id, tool_kind| tool(root, engine_id, tool_kind),
    )
}

/// [`resize_outcome`] against the default VM: the historical entry the
/// tool-seam tests drive.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the default-VM entry is kept for the resize tool-seam tests; production goes through resize_outcome"
    )
)]
pub(super) fn resize_outcome_inner(
    root: &Path,
    args: &[String],
    resolve_tool: &ToolResolver<'_>,
) -> CmdOutcome {
    resize_outcome_for(root, reims_engine_mgr::DEFAULT_VM, args, resolve_tool)
}

/// [`resize_outcome`] with the `qemu-img` resolution injected (see
/// [`ToolResolver`]): production resolves `bin/qemu-img.exe` on
/// Windows, tests point it at a `reims_testkit::write_executable`
/// shim so the full resize outcome runs dual-host.
///
/// `name` is the VM the caller targeted (`--vm`, else the default): the
/// running/suspended guards, the disk and the saved `disk_size_gib` all
/// follow it, so `--vm other-vm` never resizes the default VM's disk.
fn resize_outcome_for(
    root: &Path,
    name: &str,
    args: &[String],
    resolve_tool: &ToolResolver<'_>,
) -> CmdOutcome {
    let Some(spec) = args.first() else {
        return CmdOutcome::usage("disk resize requires a size, e.g. 256G or +64G");
    };
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    if vm_is_live(root, name) {
        return CmdOutcome::fail("VM is running; stop it before resizing the disk");
    }
    if crate::suspend::has_suspend_state(&ctl_dir) {
        return CmdOutcome::fail(
            "VM is suspended; resume or discard the suspend state before resizing the disk",
        );
    }
    let (img, disk) = match snapshot_paths_with(root, name, resolve_tool) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let info = match crate::qimg::info(&img, &disk, &english) {
        Ok(info) => info,
        Err(error) => return CmdOutcome::fail(format!("{error}")),
    };
    if let Err(error) = crate::disk::parse_resize_target(info.virtual_bytes, spec, &english) {
        return CmdOutcome::usage(error);
    }
    match crate::disk::resize_disk_in(root, &img, &disk, spec, crate::i18n::Locale::ENGLISH) {
        Ok(result) => {
            const GIB: u64 = 1024 * 1024 * 1024;
            if result.new_virtual_bytes % GIB == 0 {
                // Locked read-modify-write: only the size field changes, so
                // a concurrent settings save keeps its fields.
                let _ = crate::vm::apply_vm_update(root, name, |config| {
                    config.disk_size_gib = result.new_virtual_bytes / GIB;
                });
            }
            CmdOutcome::ok(
                json!({
                    "path": result.path.to_string_lossy(),
                    "old_virtual_bytes": result.old_virtual_bytes,
                    "new_virtual_bytes": result.new_virtual_bytes,
                    "guest_expand_cmd": result.guest_expand_cmd,
                    "guest_expand_pending": true,
                }),
                format!(
                    "Disk resized: {} -> {}. In the guest Terminal (or Recovery Terminal), expand APFS:\n{}\nRecovery Terminal (no sudo):\n{}",
                    crate::ui::format::bytes(result.old_virtual_bytes),
                    crate::ui::format::bytes(result.new_virtual_bytes),
                    result.guest_expand_cmd,
                    crate::disk::GUEST_APFS_EXPAND_COMMAND_RECOVERY,
                ),
            )
        }
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

pub(super) fn compact_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    // An explicit `--extended-l2`/`--no-extended-l2` flag decides;
    // without one the saved preference in vm.toml decides, exactly
    // like the GUI checkbox seeded from the same preference.
    let preference = flags.options.extended_l2().unwrap_or_else(|| {
        crate::load_vm_config(root, target_vm(flags)).is_some_and(|config| config.disk_extended_l2)
    });
    compact_outcome_with_settings(root, flags, preference, flags.options.compress())
}

/// [`compact_outcome`] with explicit per-run flags (`--extended-l2` and
/// `--compress`); compression is never persisted in `vm.toml`.
pub(super) fn compact_outcome_with_settings(
    root: &Path,
    flags: &Flags,
    enable_extended_l2: bool,
    compress: bool,
) -> CmdOutcome {
    let name = target_vm(flags);
    if crate::vm::vm_is_running_for(root, name) {
        return CmdOutcome::fail("VM is running; stop it before compacting the disk");
    }
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    if crate::suspend::has_suspend_state(&ctl_dir) {
        return CmdOutcome::fail(
            "VM is suspended; resume or discard the suspend state before compacting the disk",
        );
    }
    let (img, disk) = match snapshot_paths(root, name) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    let progress = Arc::new(AtomicU64::new(0));
    let result = if compress {
        crate::disk::compact_disk_with_options_in(
            root,
            &img,
            &disk,
            &progress,
            crate::disk::CompactOptions {
                extended_l2: enable_extended_l2,
                compress: true,
            },
            crate::i18n::Locale::ENGLISH,
        )
    } else {
        crate::disk::compact_disk_with_l2_in(
            root,
            &img,
            &disk,
            &progress,
            enable_extended_l2,
            crate::i18n::Locale::ENGLISH,
        )
    };
    match result {
        Ok(result) => {
            // The rewritten image's extended-L2 state becomes the saved
            // preference, as the GUI's compact handler persists it. The
            // write is a locked read-modify-write: only this field changes,
            // and an already-equal value writes nothing.
            let _ = crate::vm::update_vm_config(root, name, |config| {
                if config.disk_extended_l2 == result.extended_l2_enabled {
                    return Ok(None);
                }
                config.disk_extended_l2 = result.extended_l2_enabled;
                Ok(Some(()))
            });
            let (data, human) = compact_summary(&result);
            CmdOutcome::ok(data, human)
        }
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// JSON payload and human line of a compaction result (pure for tests).
fn compact_summary(result: &crate::disk::CompactResult) -> (Value, String) {
    let data = json!({
        "before_bytes": result.before_bytes,
        "after_bytes": result.after_bytes,
        "reclaimed_bytes": result.reclaimed_bytes,
        "extended_l2_enabled": result.extended_l2_enabled,
        "compressed": result.compressed,
    });
    let human = format!(
        "Disk compacted{}: {} reclaimed ({} -> {}).",
        if result.compressed {
            " (zstd compressed)"
        } else {
            ""
        },
        crate::ui::format::bytes(result.reclaimed_bytes),
        crate::ui::format::bytes(result.before_bytes),
        crate::ui::format::bytes(result.after_bytes),
    );
    (data, human)
}

const INSTALLER_REMOVE_CONFIRM_ERROR: &str =
    "installer remove is destructive; pass --yes to confirm";

/// `installer remove --yes [--vm <name>]`: remove `installer.img` from the
/// stopped VM (detaching it from `vm.toml` when attached). A missing image
/// counts as already removed.
pub(super) fn installer_remove_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    installer_remove_outcome_inner(root, flags, &|name| {
        crate::vm::vm_is_running_for(root, name)
    })
}

/// [`installer_remove_outcome`] with the QEMU liveness probe injected for
/// the running guard test (the same seam the snapshot-op tests use).
fn installer_remove_outcome_inner(
    root: &Path,
    flags: &Flags,
    is_running: &dyn Fn(&str) -> bool,
) -> CmdOutcome {
    let name = target_vm(flags);
    if !flags.yes {
        return CmdOutcome {
            code: 2,
            data: json!({
                "error": INSTALLER_REMOVE_CONFIRM_ERROR,
                "dry_run": true,
                "name": name,
            }),
            human: String::from(INSTALLER_REMOVE_CONFIRM_ERROR),
        };
    }
    if is_running(name) {
        return CmdOutcome::fail("VM is running; stop it before removing the installer image");
    }
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let config = crate::load_vm_config(root, name);
    let installer = crate::disk::installer_path_for(root, name, config.as_ref());
    if crate::suspend::has_suspend_state(&ctl_dir) {
        let Some(info) = crate::suspend::read_suspend_info(&ctl_dir) else {
            return CmdOutcome::fail(
                "VM is suspended; resume or discard the suspend state before removing the installer image",
            );
        };
        if crate::disk::media_references_installer(&info.media, &installer) {
            return CmdOutcome::fail(
                "VM is suspended with the installer image; resume or discard the suspend state before removing it",
            );
        }
    }
    if config
        .as_ref()
        .is_some_and(|config| config.installer_attached)
        && let Err(error) = crate::vm::apply_vm_update(root, name, |config| {
            config.installer_attached = false;
        })
    {
        return CmdOutcome::fail(format!("cannot write vm.toml: {error}"));
    }
    match crate::disk::remove_file_reporting_freed(&installer) {
        Ok(freed_bytes) => {
            let human = if freed_bytes > 0 {
                format!(
                    "Removed installer.img for VM {name} ({} freed).",
                    crate::ui::format::bytes(freed_bytes)
                )
            } else {
                format!("Installer image for VM {name} was already absent.")
            };
            CmdOutcome::ok(
                json!({ "removed": true, "freed_bytes": freed_bytes, "name": name }),
                human,
            )
        }
        Err(error) => CmdOutcome::fail(format!("cannot remove installer image: {error}")),
    }
}

/// `host raw-disks`: the fail-closed raw-passthrough candidate listing.
pub(super) fn raw_disks_outcome(root: &Path) -> CmdOutcome {
    match reims_platform::list_raw_disks(root) {
        Ok(candidates) => {
            let mut human = String::new();
            let items: Vec<Value> = candidates
                .iter()
                .map(|candidate| {
                    let mut line = format!(
                        "{} · {} · {}",
                        candidate.device_path,
                        candidate.label,
                        crate::ui::format::bytes(candidate.size_bytes),
                    );
                    if candidate.is_apfs {
                        line.push_str(" · APFS");
                    }
                    line.push_str(if candidate.offline {
                        " · offline"
                    } else {
                        " · online"
                    });
                    human.push_str(&line);
                    human.push('\n');
                    json!({
                        "device_path": candidate.device_path,
                        "disk_number": candidate.disk_number,
                        "partition_number": candidate.partition_number,
                        "size_bytes": candidate.size_bytes,
                        "label": candidate.label,
                        "is_apfs": candidate.is_apfs,
                        "offline": candidate.offline,
                        "read_only": candidate.read_only,
                    })
                })
                .collect();
            if items.is_empty() {
                human.push_str(
                    "No raw disk candidates (system and portable disks, \
                                mounted volumes and EFI/MSR/WinRE partitions are excluded).\n",
                );
            }
            CmdOutcome::ok(json!({ "raw_disks": items }), human.trim_end().to_owned())
        }
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Flags, compact_summary, installer_remove_outcome_inner, snapshot_op_outcome_inner,
    };
    use crate::disk::CompactResult;
    use crate::snapshot::SnapshotOp;

    /// A portable root whose ctl pidfile parses; the injected probe reports
    /// the pid alive, so the running-VM guard fires without a real QEMU.
    fn live_fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temp dir");
        let ctl_dir =
            crate::actions::ctl::ctl_vm_dir(directory.path(), reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join("qemu.pid"), std::process::id().to_string()).expect("pidfile");
        directory
    }

    #[test]
    fn resize_targets_the_vm_named_by_the_flag() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // A suspended non-default VM: the guard fires only when the resize
        // actually targets the VM `--vm` named.
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "other-vm");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join(crate::suspend::STATE_FILE), b"state").expect("state");
        std::fs::write(ctl_dir.join(crate::suspend::META_FILE), b"{}").expect("meta");

        let flags = Flags {
            vm: Some(String::from("other-vm")),
            ..Flags::default()
        };
        let outcome = super::resize_outcome(root, &[String::from("+1G")], &flags);
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert!(
            outcome.human.contains("suspended"),
            "the --vm target's suspend state must be seen: {}",
            outcome.human
        );

        // Without --vm the default VM is targeted, which has no suspend
        // state: it gets past the guard (and fails later on the missing
        // engine), so the flag really changed the target.
        let outcome = super::resize_outcome(root, &[String::from("+1G")], &Flags::default());
        assert!(!outcome.human.contains("suspended"), "{}", outcome.human);
    }

    #[test]
    fn snapshot_ops_refuse_a_running_vm() {
        let directory = live_fixture();
        let create = snapshot_op_outcome_inner(
            directory.path(),
            &["x".to_owned()],
            &Flags::default(),
            SnapshotOp::Create,
            &|_| true,
        );
        assert_eq!(create.code, 1, "{}", create.human);
        assert!(
            create.human.contains("stop it before creating a snapshot"),
            "{}",
            create.human
        );

        let yes = Flags {
            yes: true,
            ..Flags::default()
        };
        for (op, action) in [
            (SnapshotOp::Restore, "restoring"),
            (SnapshotOp::Delete, "deleting"),
        ] {
            let outcome =
                snapshot_op_outcome_inner(directory.path(), &["x".to_owned()], &yes, op, &|_| true);
            assert_eq!(outcome.code, 1, "{action}: {}", outcome.human);
            assert!(
                outcome
                    .human
                    .contains(&format!("stop it before {action} a snapshot")),
                "{action}: {}",
                outcome.human
            );
        }
    }

    fn vm_fixture(
        root: &std::path::Path,
        attached: bool,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let name = reims_engine_mgr::DEFAULT_VM;
        let dir = root.join("vms").join(name);
        std::fs::create_dir_all(&dir).expect("vm dir");
        let mut config = reims_core::prelude::VmConfig::new(name);
        config.installer_attached = attached;
        let toml_path = dir.join("vm.toml");
        std::fs::write(&toml_path, toml::to_string(&config).expect("toml")).expect("vm.toml");
        let installer = dir.join("installer.img");
        (toml_path, installer)
    }

    #[test]
    fn compact_summary_reports_compression_in_json_and_human_text() {
        let plain = CompactResult {
            before_bytes: 100,
            after_bytes: 60,
            reclaimed_bytes: 40,
            extended_l2_enabled: false,
            compressed: false,
        };
        let (data, human) = compact_summary(&plain);
        assert_eq!(data["compressed"], false);
        assert!(!human.contains("zstd"), "{human}");
        let compressed = CompactResult {
            compressed: true,
            ..plain
        };
        let (data, human) = compact_summary(&compressed);
        assert_eq!(data["compressed"], true);
        assert_eq!(data["reclaimed_bytes"], 40);
        assert!(human.contains("zstd compressed"), "{human}");
    }

    #[test]
    fn installer_remove_requires_confirmation_without_side_effects() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let (toml_path, installer) = vm_fixture(root, true);
        std::fs::write(&installer, b"img").expect("installer");
        let outcome = installer_remove_outcome_inner(root, &Flags::default(), &|_| false);
        assert_eq!(outcome.code, 2);
        assert_eq!(
            outcome.data["error"],
            "installer remove is destructive; pass --yes to confirm"
        );
        assert_eq!(outcome.data["dry_run"], true);
        assert!(installer.exists(), "no side effect without --yes");
        let saved: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&toml_path).expect("vm.toml");
        assert!(saved.installer_attached, "config untouched without --yes");
    }

    #[test]
    fn installer_remove_refuses_running_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let (_toml_path, installer) = vm_fixture(root, true);
        std::fs::write(&installer, b"img").expect("installer");
        let flags = Flags {
            yes: true,
            ..Flags::default()
        };
        let outcome = installer_remove_outcome_inner(root, &flags, &|_| true);
        assert_eq!(outcome.code, 1);
        assert!(outcome.human.contains("running"), "{}", outcome.human);
        assert!(installer.exists());
    }

    #[test]
    fn installer_remove_deletes_image_detaches_config_and_reports_freed_bytes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let (toml_path, installer) = vm_fixture(root, true);
        std::fs::write(&installer, b"12345").expect("installer");
        let flags = Flags {
            yes: true,
            ..Flags::default()
        };
        let outcome = installer_remove_outcome_inner(root, &flags, &|_| false);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["removed"], true);
        assert_eq!(outcome.data["freed_bytes"], 5);
        assert_eq!(outcome.data["name"], reims_engine_mgr::DEFAULT_VM);
        assert!(
            outcome.human.contains("Removed installer.img"),
            "{}",
            outcome.human
        );
        assert!(!installer.exists());
        let saved: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&toml_path).expect("vm.toml");
        assert!(!saved.installer_attached);

        // Missing image still counts as removed and detaches a stale flag.
        let outcome = installer_remove_outcome_inner(root, &flags, &|_| false);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["removed"], true);
        assert_eq!(outcome.data["freed_bytes"], 0);
    }

    #[test]
    fn installer_remove_refuses_when_suspend_media_contains_installer() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let (_toml_path, installer) = vm_fixture(root, true);
        std::fs::write(&installer, b"img").expect("installer");
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join(crate::suspend::STATE_FILE), b"state").expect("state");
        let info = crate::suspend::SuspendInfo {
            schema_version: 1,
            vm_name: String::from(reims_engine_mgr::DEFAULT_VM),
            ram_mib: 8192,
            vcpus: 4,
            resolution: String::from("1920x1080"),
            graphics: String::from("reims"),
            disk_bus: String::from("nvme"),
            config_hash: String::new(),
            engine_id: String::new(),
            qemu_revision: String::new(),
            media: vec![installer.to_string_lossy().replace('\\', "/")],
            created_at_unix: 1,
            vmstate_size: 5,
            display_profile: None,
        };
        std::fs::write(
            ctl_dir.join(crate::suspend::META_FILE),
            serde_json::to_vec(&info).expect("json"),
        )
        .expect("meta");
        let flags = Flags {
            yes: true,
            ..Flags::default()
        };
        let outcome = installer_remove_outcome_inner(root, &flags, &|_| false);
        assert_eq!(outcome.code, 1);
        assert!(outcome.human.contains("suspended"), "{}", outcome.human);
        assert!(installer.exists(), "refused removal leaves the image");
    }
}
