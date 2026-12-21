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
    if let Some(config) = crate::load_vm_config(root, name)
        && let Err(error) = crate::disk::ensure_image_disk(
            &config,
            "raw host disks do not support snapshot, compact or resize operations",
        )
    {
        return Err(error);
    }
    let disk = vm_dir(root, name).join("disk.qcow2");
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
    match crate::snapshot::run_snapshot_op(&img, &disk, op, &tag, crate::i18n::Locale::ENGLISH) {
        Ok(message) => CmdOutcome::ok(json!({ "snapshot": tag, "op": op.verb() }), message),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// Whether the pidfile names a still-running QEMU process (the same
/// liveness signal `vm status` uses).
fn vm_is_live(root: &Path) -> bool {
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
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
pub(super) fn resize_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    resize_outcome_inner(root, args, &|root, engine_id, tool_kind| {
        tool(root, engine_id, tool_kind)
    })
}

/// [`resize_outcome`] with the `qemu-img` resolution injected (see
/// [`ToolResolver`]): production resolves `bin/qemu-img.exe` on
/// Windows, tests point it at a `reims_testkit::write_executable`
/// shim so the full resize outcome runs dual-host.
pub(super) fn resize_outcome_inner(
    root: &Path,
    args: &[String],
    resolve_tool: &ToolResolver<'_>,
) -> CmdOutcome {
    let Some(spec) = args.first() else {
        return CmdOutcome::usage("disk resize requires a size, e.g. 256G or +64G");
    };
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    if vm_is_live(root) {
        return CmdOutcome::fail("VM is running; stop it before resizing the disk");
    }
    if crate::suspend::has_suspend_state(&ctl_dir) {
        return CmdOutcome::fail(
            "VM is suspended; resume or discard the suspend state before resizing the disk",
        );
    }
    let (img, disk) = match snapshot_paths_with(root, reims_engine_mgr::DEFAULT_VM, resolve_tool) {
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
    match crate::disk::resize_disk(&img, &disk, spec, crate::i18n::Locale::ENGLISH) {
        Ok(result) => {
            const GIB: u64 = 1024 * 1024 * 1024;
            if result.new_virtual_bytes % GIB == 0 {
                // Locked read-modify-write: only the size field changes, so
                // a concurrent settings save keeps its fields.
                let _ = crate::vm::apply_vm_update(root, reims_engine_mgr::DEFAULT_VM, |config| {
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
    compact_outcome_with_l2(root, flags, preference)
}

/// [`compact_outcome`] with an explicit extended-L2 choice: the entry
/// the dispatcher's `--extended-l2` flag will call.
pub(super) fn compact_outcome_with_l2(
    root: &Path,
    flags: &Flags,
    enable_extended_l2: bool,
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
    match crate::disk::compact_disk_with_l2(
        &img,
        &disk,
        &progress,
        enable_extended_l2,
        crate::i18n::Locale::ENGLISH,
    ) {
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
            CmdOutcome::ok(
                json!({
                    "before_bytes": result.before_bytes,
                    "after_bytes": result.after_bytes,
                    "reclaimed_bytes": result.reclaimed_bytes,
                    "extended_l2_enabled": result.extended_l2_enabled,
                }),
                format!(
                    "Disk compacted: {} reclaimed ({} -> {}).",
                    crate::ui::format::bytes(result.reclaimed_bytes),
                    crate::ui::format::bytes(result.before_bytes),
                    crate::ui::format::bytes(result.after_bytes),
                ),
            )
        }
        Err(error) => CmdOutcome::fail(format!("{error}")),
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
    use super::{Flags, snapshot_op_outcome_inner};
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
}
