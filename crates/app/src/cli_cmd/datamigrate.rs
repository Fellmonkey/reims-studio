//! `data migrate <DST>`: copy the portable data folder to a new
//! location through the [`crate::datamigrate`] core.
//!
//! The command is always local-only (`dispatch` never pipes it: the
//! destination root differs from any running GUI instance's root, so
//! the copy must happen in the process that resolved `--portable`).
//! Destructive `--delete-old` needs `--yes`, exactly like `vm delete`.
//! There is deliberately no Ctrl+C handling: killing the process
//! leaves the destination carrying its `.reims-migration-incomplete`
//! marker, and re-running the same command resumes into it (see the
//! HELP text).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::{CmdOutcome, Flags};
use crate::datamigrate::{MigrateOptions, MigrationError};

/// `data migrate <DST> [--check] [--skip-cache] [--delete-old] [--yes]`,
/// or `data migrate --repair-only` against the current root.
pub(super) fn data_migrate_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    let options = flags.options.data_migrate();
    if options.delete_old && !flags.yes {
        return CmdOutcome::usage(
            "data migrate --delete-old is destructive; pass --yes to confirm",
        );
    }
    if options.repair_only {
        if let Some(extra) = args.first() {
            return CmdOutcome::usage(format!(
                "data migrate --repair-only takes no destination argument (got '{extra}')"
            ));
        }
        return repair_only_outcome(root);
    }
    let dst = match args {
        [] => {
            return CmdOutcome::usage(
                "data migrate requires a destination folder, e.g. data migrate D:\\\\ReimsStudio",
            );
        }
        [dst] => PathBuf::from(dst),
        _ => {
            return CmdOutcome::usage(
                "data migrate takes exactly one argument: the destination folder",
            );
        }
    };
    let opts = MigrateOptions {
        skip_cache: options.skip_cache,
        delete_old: options.delete_old,
    };
    if options.check {
        return check_outcome(root, &dst, &opts, flags);
    }
    migrate_outcome(root, &dst, &opts, flags)
}

/// `--repair-only`: rewrite stored absolute paths that point outside
/// `root` but name a file under it (the manual twin of the boot
/// auto-repair).
fn repair_only_outcome(root: &Path) -> CmdOutcome {
    match crate::datamigrate::repair_paths_at(root) {
        Ok(report) => {
            let mut human = format!(
                "Repaired {} registration(s) and {} suspend record(s) under {}.",
                report.repaired_ctl.len(),
                report.repaired_suspend.len(),
                root.display()
            );
            for warning in &report.warnings {
                human.push_str(&format!("\nwarning: {warning}"));
            }
            CmdOutcome::ok(
                json!({
                    "repaired": true,
                    "repaired_ctl": report.repaired_ctl,
                    "repaired_suspend": report.repaired_suspend,
                    "warnings": report.warnings,
                }),
                human,
            )
        }
        Err(error) => {
            let message = error.to_string();
            let mut data = json!({ "error": message, "repaired": false });
            if matches!(error, MigrationError::BadDestination(_)) {
                data["bad_destination"] = json!(true);
            }
            CmdOutcome::fail_with(data, message)
        }
    }
}

/// `--check`: the preflight plan (gates, sizes, warnings) without
/// copying anything or creating the destination.
fn check_outcome(root: &Path, dst: &Path, opts: &MigrateOptions, flags: &Flags) -> CmdOutcome {
    match crate::datamigrate::plan_migration(root, dst, opts) {
        Ok(summary) => {
            let mut human = format!(
                "Data folder migration check: {} -> {}\n\
                 {} file(s), {} to copy ({} needed with headroom); destination {}.\n\
                 skip-cache: {}, delete-old: {}",
                summary.src.display(),
                summary.dst.display(),
                summary.files,
                crate::ui::format::bytes(summary.total_bytes),
                crate::ui::format::bytes(summary.needed_bytes),
                if summary.destination_exists {
                    "already exists (resume target)"
                } else {
                    "does not exist yet"
                },
                opts.skip_cache,
                opts.delete_old,
            );
            if let Some(available) = summary.available_bytes {
                human.push_str(&format!(
                    "\ndestination free space: {}",
                    crate::ui::format::bytes(available)
                ));
            }
            for warning in &summary.warnings {
                human.push_str(&format!("\nwarning: {warning}"));
            }
            CmdOutcome::ok(
                json!({
                    "check": true,
                    "src": summary.src.display().to_string(),
                    "dst": summary.dst.display().to_string(),
                    "destination_exists": summary.destination_exists,
                    "files": summary.files,
                    "total_bytes": summary.total_bytes,
                    "needed_bytes": summary.needed_bytes,
                    "available_bytes": summary.available_bytes,
                    "has_file_over_4gib": summary.has_file_over_4gib,
                    "skip_cache": opts.skip_cache,
                    "delete_old": opts.delete_old,
                    "warnings": summary.warnings,
                }),
                human,
            )
        }
        Err(error) => migration_error_outcome(error, flags),
    }
}

/// The copy itself, with progress on stderr in human mode (silent
/// under `--json` until the final outcome). Cancellation is never
/// signalled from here: Ctrl+C kills the process and the
/// destination's marker makes the next run resume (module docs).
fn migrate_outcome(root: &Path, dst: &Path, opts: &MigrateOptions, flags: &Flags) -> CmdOutcome {
    let cancel = AtomicBool::new(false);
    let last_percent = std::sync::atomic::AtomicU64::new(u64::MAX);
    let progress = |done: u64, total: u64| {
        if flags.json {
            return;
        }
        let percent = done.saturating_mul(100).checked_div(total).unwrap_or(100);
        if last_percent.swap(percent, Ordering::Relaxed) == percent {
            return;
        }
        let _ = write!(
            std::io::stderr(),
            "\rMigrating {} / {} ({percent}%)",
            crate::ui::format::bytes(done),
            crate::ui::format::bytes(total)
        );
        let _ = std::io::stderr().flush();
    };
    let result = crate::datamigrate::migrate_data_sync(root, dst, opts, &progress, &cancel);
    if !flags.json {
        let _ = writeln!(std::io::stderr());
    }
    match result {
        Ok(report) => {
            let mut human = format!(
                "Data folder migrated to {}: {} file(s), {} copied; \
                 {} registration(s) and {} suspend record(s) repaired.",
                dst.display(),
                report.copied_files,
                crate::ui::format::bytes(report.copied_bytes),
                report.repaired_ctl.len(),
                report.repaired_suspend.len(),
            );
            if report.old_root_cleaned {
                human.push_str("\nOld folder data removed; close this launcher and start it from the new folder.");
            } else if opts.delete_old {
                human.push_str("\nOld folder was not fully cleaned; see warnings.");
            } else {
                human.push_str(
                    "\nClose this launcher and start it from the new folder to use the copy.",
                );
            }
            for warning in &report.warnings {
                human.push_str(&format!("\nwarning: {warning}"));
            }
            CmdOutcome::ok(
                json!({
                    "migrated": true,
                    "src": root.display().to_string(),
                    "dst": dst.display().to_string(),
                    "copied_files": report.copied_files,
                    "copied_bytes": report.copied_bytes,
                    "repaired_ctl": report.repaired_ctl,
                    "repaired_suspend": report.repaired_suspend,
                    "warnings": report.warnings,
                    "old_root_cleaned": report.old_root_cleaned,
                    "skip_cache": opts.skip_cache,
                    "delete_old": opts.delete_old,
                }),
                human,
            )
        }
        Err(error) => migration_error_outcome(error, flags),
    }
}

/// Maps a [`MigrationError`] onto the structured failure shape,
/// mirroring `vm delete`'s (`error` plus typed flags the caller can
/// branch on without parsing the message).
fn migration_error_outcome(error: MigrationError, _flags: &Flags) -> CmdOutcome {
    let message = error.to_string();
    let data: Value = match &error {
        MigrationError::RunningVms(names) => json!({
            "error": message,
            "migrated": false,
            "running": true,
            "running_vms": names,
        }),
        MigrationError::BadDestination(_) => json!({
            "error": message,
            "migrated": false,
            "bad_destination": true,
        }),
        MigrationError::NoSpace { needed, available } => json!({
            "error": message,
            "migrated": false,
            "no_space": true,
            "needed_bytes": needed,
            "available_bytes": available,
        }),
        MigrationError::FsBlocked(_) => json!({
            "error": message,
            "migrated": false,
            "fs_blocked": true,
        }),
        MigrationError::CopyFailed { path, .. } => json!({
            "error": message,
            "migrated": false,
            "copy_failed": true,
            "path": path.display().to_string(),
        }),
        MigrationError::VerificationFailed(_) => json!({
            "error": message,
            "migrated": false,
            "verification_failed": true,
        }),
        MigrationError::Cancelled => json!({
            "error": message,
            "migrated": false,
            "cancelled": true,
        }),
        MigrationError::Failed(_) | MigrationError::Refused(_) => json!({
            "error": message,
            "migrated": false,
        }),
    };
    CmdOutcome::fail_with(data, message)
}

#[cfg(test)]
mod tests {
    use super::data_migrate_outcome;
    use crate::cli_cmd::options::DataMigrateOptions;
    use crate::cli_cmd::{CommandOptions, Flags, execute};
    use std::path::Path;

    /// Flags carrying a `data migrate` option group.
    fn migrate_flags(check: bool, skip_cache: bool, delete_old: bool, repair_only: bool) -> Flags {
        Flags {
            options: CommandOptions::DataMigrate(DataMigrateOptions {
                check,
                skip_cache,
                delete_old,
                repair_only,
            }),
            ..Flags::default()
        }
    }

    /// A minimal live-looking root: settings plus one VM disk and a
    /// ctl registration naming `old_root` (written by the caller).
    fn write_root(root: &Path, named_root: &Path) {
        std::fs::create_dir_all(root.join("vms/vm1")).expect("vm dir");
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        std::fs::write(root.join("vms/vm1/disk.qcow2"), b"disk-bytes").expect("disk");
        std::fs::write(root.join("vms/vm1/vm.toml"), "name = \"vm1\"\n").expect("vm.toml");
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "vm1");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        let old = named_root.display().to_string().replace('\\', "/");
        std::fs::write(
            ctl_dir.join("vm.toml"),
            format!("disk = '{old}/vms/vm1/disk.qcow2'\n"),
        )
        .expect("ctl vm.toml");
    }

    #[test]
    fn delete_old_without_yes_is_a_usage_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("srcdata");
        write_root(&root, &root);
        let dst = directory.path().join("dstdata");
        let flags = migrate_flags(false, false, true, false);
        let outcome = data_migrate_outcome(&root, &[dst.display().to_string()], &flags);
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        assert!(outcome.human.contains("--yes"), "{}", outcome.human);
        assert!(!dst.exists(), "nothing was touched");
    }

    #[test]
    fn missing_destination_is_a_usage_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = data_migrate_outcome(directory.path(), &[], &Flags::default());
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        assert!(outcome.human.contains("destination"), "{}", outcome.human);
    }

    #[test]
    fn check_plans_without_copying_anything() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("srcdata");
        write_root(&root, &root);
        let dst = directory.path().join("dstdata");
        let flags = migrate_flags(true, false, false, false);
        let outcome = data_migrate_outcome(&root, &[dst.display().to_string()], &flags);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["check"], true);
        assert_eq!(outcome.data["destination_exists"], false);
        assert!(
            outcome.data["files"]
                .as_u64()
                .is_some_and(|files| files >= 3),
            "{}",
            outcome.data
        );
        assert!(!dst.exists(), "--check must not create the destination");
        assert!(
            !dst.join(crate::datamigrate::MARKER_FILE).exists(),
            "no marker without a copy"
        );
    }

    #[test]
    fn repair_only_rewrites_stale_ctl_prefixes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("newdata");
        let old_root = directory.path().join("olddata");
        write_root(&root, &old_root);
        let flags = migrate_flags(false, false, false, true);
        let outcome = data_migrate_outcome(&root, &[], &flags);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["repaired"], true);
        let ctl = crate::actions::ctl::ctl_vm_dir(&root, "vm1").join("vm.toml");
        let text = std::fs::read_to_string(&ctl).expect("ctl vm.toml");
        let new_root = root.display().to_string().replace('\\', "/");
        assert!(text.contains(&new_root), "repaired: {text}");
        let old = old_root.display().to_string().replace('\\', "/");
        assert!(!text.contains(&old), "old prefix gone: {text}");

        // A destination argument with --repair-only is a usage error.
        let outcome = data_migrate_outcome(&root, &[String::from("somewhere")], &flags);
        assert_eq!(outcome.code, 2, "{}", outcome.human);
    }

    #[test]
    fn execute_routes_data_migrate_and_host_raw_disks() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("srcdata");
        write_root(&root, &root);
        let dst = directory.path().join("dstdata");
        let flags = migrate_flags(true, false, false, false);
        let outcome = execute(
            &root,
            &["data".to_owned(), "migrate".to_owned()],
            &[dst.display().to_string()],
            &flags,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["check"], true);

        // The host arm is routed (never the unknown-command usage).
        let outcome = execute(
            &root,
            &["host".to_owned(), "raw-disks".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_ne!(
            outcome.code, 2,
            "host raw-disks must be routed: {}",
            outcome.human
        );
    }
}
