use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use reims_engine_mgr::{Tool, tool, vm_dir};
use serde_json::{Value, json};

use super::{CmdOutcome, Flags, resolve_engine, settings};

fn snapshot_paths(root: &Path) -> Result<(PathBuf, PathBuf), String> {
    let settings = settings(root)?;
    let engine_id =
        resolve_engine(root, settings.channel).ok_or_else(|| String::from("no engine selected"))?;
    let img = tool(root, &engine_id, Tool::QemuImg);
    let disk = vm_dir(root, reims_engine_mgr::DEFAULT_VM).join("disk.qcow2");
    Ok((img, disk))
}

pub(super) fn snapshot_list_outcome(root: &Path) -> CmdOutcome {
    let (img, disk) = match snapshot_paths(root) {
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
    let (img, disk) = match snapshot_paths(root) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    match crate::snapshot::run_snapshot_op(&img, &disk, op, &tag, crate::i18n::Locale::ENGLISH) {
        Ok(message) => CmdOutcome::ok(json!({ "snapshot": tag, "op": op.verb() }), message),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

pub(super) fn compact_outcome(root: &Path) -> CmdOutcome {
    let (img, disk) = match snapshot_paths(root) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    let progress = Arc::new(AtomicU64::new(0));
    match crate::disk::compact_disk(&img, &disk, &progress, crate::i18n::Locale::ENGLISH) {
        Ok(result) => CmdOutcome::ok(
            json!({
                "before_bytes": result.before_bytes,
                "after_bytes": result.after_bytes,
                "reclaimed_bytes": result.reclaimed_bytes,
            }),
            format!(
                "Disk compacted: {} reclaimed ({} -> {}).",
                crate::ui::format::bytes(result.reclaimed_bytes),
                crate::ui::format::bytes(result.before_bytes),
                crate::ui::format::bytes(result.after_bytes),
            ),
        ),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}
