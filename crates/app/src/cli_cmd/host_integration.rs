//! `host integration list|status|cleanup`: host-side changes recorded in the
//! host-mutations manifest outside the portable folder, their live status and
//! the cleanup that removes only manifest-owned entries.
//!
//! The command is local-only: it reads and cleans the manifest of the root
//! this process resolved (see `is_local_only`). `cleanup` without `--yes`
//! prints the dry-run plan and exits with a usage error, exactly like the
//! other destructive commands.

use std::path::Path;

use serde_json::{Value, json};

use reims_platform::host_mutations::{
    CleanupItem, CleanupPlan, CleanupReport, HostIntegrationStatus, HostMutations, MutationView,
};

use super::{CmdOutcome, Flags};

/// Confirmation error shared by the dry-run payload and human rendering.
const CLEANUP_CONFIRM_ERROR: &str =
    "host integration cleanup is destructive; pass --yes to confirm";

/// The `host integration` subcommands, for usage errors.
const HOST_INTEGRATION_USAGE: &str = "\
Usage: reims-studio --cli host integration list|status|cleanup

  host integration list     recorded host-side changes with live status
  host integration status   same entries plus counts and manifest/journal summary
  host integration cleanup  show what cleanup would remove; pass --yes to remove only \
manifest-owned entries";

/// The `host integration <sub>` dispatcher. `args[0]` is the subcommand (the
/// parser keeps `host integration` as the two-word path and the subcommand in
/// the trailing arguments).
pub(super) fn host_integration_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    let Some((verb, rest)) = args.split_first() else {
        return CmdOutcome::usage(format!(
            "host integration requires a subcommand: list|status|cleanup\n{HOST_INTEGRATION_USAGE}"
        ));
    };
    let verb = verb.as_str();
    if !matches!(verb, "list" | "status" | "cleanup") {
        return CmdOutcome::usage(format!(
            "unknown host integration subcommand: {verb}\n{HOST_INTEGRATION_USAGE}"
        ));
    }
    if !rest.is_empty() {
        return CmdOutcome::usage(format!(
            "host integration {verb} takes no arguments\n{HOST_INTEGRATION_USAGE}"
        ));
    }
    match verb {
        "list" => list_outcome(root),
        "status" => status_outcome(root),
        _ => cleanup_outcome(root, flags),
    }
}

/// One mutation as the machine-readable JSON shape shared by `list` and
/// `status`.
fn mutation_json(view: &MutationView) -> Value {
    json!({
        "id": view.id,
        "kind": view.kind,
        "target": view.target,
        "description": view.description,
        "status": view.status.as_str(),
        "recorded": view.recorded,
        "supported": view.supported,
        "applied_at_unix": view.applied_at_unix,
        "last_error": view.last_error,
        "remove_steps": view.remove_steps,
    })
}

/// One journal event of `status`.
fn journal_json(event: &reims_platform::host_mutations::JournalEvent) -> Value {
    json!({
        "at_unix": event.at_unix,
        "action": event.action,
        "id": event.id,
        "ok": event.ok,
        "detail": event.detail,
    })
}

/// One host mutation as a human-readable line: status, id, target, description.
fn mutation_line(view: &MutationView) -> String {
    let status = view.status.as_str();
    format!(
        "{status}  {}  {}  - {}",
        view.id, view.target, view.description
    )
}

/// One cleanup-plan item as a human-readable line.
fn cleanup_item_line(item: &CleanupItem) -> String {
    let action = if item.will_remove { "remove" } else { "skip" };
    let status = item.status.as_str();
    let mut line = format!(
        "{action}  {status}  {}  {}  - {}",
        item.id, item.target, item.description
    );
    if !item.steps.is_empty() {
        line.push_str(&format!(" [{}]", item.steps.join("; ")));
    }
    if let Some(note) = &item.note {
        line.push_str(&format!(" ({note})"));
    }
    line
}

/// `host integration list`: the recorded host-side mutations with live status.
pub(super) fn list_outcome(root: &Path) -> CmdOutcome {
    let host = HostMutations::new(root);
    let manifest = host.manifest_path().display().to_string();
    match host.list() {
        Ok(mutations) => {
            let human = if mutations.is_empty() {
                String::from("No host integration recorded.")
            } else {
                mutations
                    .iter()
                    .map(mutation_line)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            CmdOutcome::ok(
                json!({
                    "manifest": manifest,
                    "mutations": mutations.iter().map(mutation_json).collect::<Vec<_>>(),
                }),
                human,
            )
        }
        Err(error) => CmdOutcome::fail(error.to_string()),
    }
}

/// `host integration status`: entries plus counts and the manifest/journal
/// summary.
pub(super) fn status_outcome(root: &Path) -> CmdOutcome {
    match HostMutations::new(root).status() {
        Ok(status) => {
            let data = json!({
                "manifest": status.manifest_path.display().to_string(),
                "manifest_present": status.manifest_present,
                "counts": {
                    "applied": status.applied,
                    "present": status.present,
                    "missing": status.missing,
                    "stale": status.stale,
                    "failed": status.failed,
                },
                "mutations": status.mutations.iter().map(mutation_json).collect::<Vec<_>>(),
                "journal": status.journal.iter().map(journal_json).collect::<Vec<_>>(),
            });
            CmdOutcome::ok(data, status_human(&status))
        }
        Err(error) => CmdOutcome::fail(error.to_string()),
    }
}

/// Human rendering of [`HostIntegrationStatus`].
fn status_human(status: &HostIntegrationStatus) -> String {
    let manifest_state = if status.manifest_present {
        "present"
    } else {
        "missing"
    };
    let mut lines = vec![
        format!(
            "Manifest: {} ({manifest_state})",
            status.manifest_path.display()
        ),
        format!(
            "Counts: applied {}, present {}, missing {}, stale {}, failed {}",
            status.applied, status.present, status.missing, status.stale, status.failed
        ),
    ];
    if status.mutations.is_empty() {
        lines.push(String::from("No host integration recorded."));
    } else {
        lines.extend(status.mutations.iter().map(mutation_line));
    }
    lines.push(format!("Journal: {} event(s)", status.journal.len()));
    lines.join("\n")
}

/// `host integration cleanup`: without `--yes` prints the dry-run cleanup
/// plan as a usage error; with `--yes` runs the manifest-owned cleanup and
/// exits 0 when no item failed.
pub(super) fn cleanup_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let host = HostMutations::new(root);
    if !flags.yes {
        return match host.cleanup_plan() {
            Ok(plan) => cleanup_plan_outcome(&plan),
            Err(error) => CmdOutcome::fail(error.to_string()),
        };
    }
    match host.cleanup() {
        Ok(report) => cleanup_report_outcome(&report),
        Err(error) => CmdOutcome::fail(error.to_string()),
    }
}

/// The dry-run cleanup plan: exit 2 with the structured plan and the
/// confirmation instruction, without touching anything.
fn cleanup_plan_outcome(plan: &CleanupPlan) -> CmdOutcome {
    let mut lines = vec![
        format!("Manifest: {}", plan.manifest_path.display()),
        format!(
            "Cleanup plan: removable {}, skipped {}",
            plan.removable, plan.skipped
        ),
    ];
    if plan.items.is_empty() {
        lines.push(String::from("No host integration recorded."));
    } else {
        lines.extend(plan.items.iter().map(cleanup_item_line));
        lines.push(String::from(
            "Stop running VMs before cleanup; live TAP and bridge state may be in use.",
        ));
    }
    lines.push(String::from(CLEANUP_CONFIRM_ERROR));
    let data = json!({
        "error": CLEANUP_CONFIRM_ERROR,
        "dry_run": true,
        "manifest": plan.manifest_path.display().to_string(),
        "removable": plan.removable,
        "skipped": plan.skipped,
        "items": plan.items.iter().map(cleanup_item_json).collect::<Vec<_>>(),
    });
    CmdOutcome {
        code: 2,
        data,
        human: lines.join("\n"),
    }
}

/// One cleanup-plan item as the structured dry-run JSON shape.
fn cleanup_item_json(item: &CleanupItem) -> Value {
    json!({
        "id": item.id,
        "kind": item.kind,
        "target": item.target,
        "description": item.description,
        "status": item.status.as_str(),
        "supported": item.supported,
        "will_remove": item.will_remove,
        "steps": item.steps,
        "note": item.note,
    })
}

/// The applied cleanup report: exit 0 when nothing failed, 1 otherwise.
fn cleanup_report_outcome(report: &CleanupReport) -> CmdOutcome {
    let mut lines = vec![
        format!("Manifest: {}", report.manifest_path.display()),
        format!(
            "Cleanup finished: removed {}, already absent {}, skipped {}, failed {}, remaining {}",
            report.removed, report.already_absent, report.skipped, report.failed, report.remaining
        ),
    ];
    for result in &report.results {
        let outcome = result.outcome.as_str();
        lines.push(format!(
            "{outcome}  {}  {}  - {}: {}",
            result.item.id, result.item.target, result.item.description, result.detail
        ));
    }
    let data = json!({
        "manifest": report.manifest_path.display().to_string(),
        "removed": report.removed,
        "already_absent": report.already_absent,
        "skipped": report.skipped,
        "failed": report.failed,
        "remaining": report.remaining,
        "results": report.results.iter().map(cleanup_result_json).collect::<Vec<_>>(),
    });
    CmdOutcome {
        code: if report.failed == 0 { 0 } else { 1 },
        data,
        human: lines.join("\n"),
    }
}

/// One cleanup result as the structured post-cleanup JSON shape.
fn cleanup_result_json(result: &reims_platform::host_mutations::CleanupEntryResult) -> Value {
    json!({
        "id": result.item.id,
        "target": result.item.target,
        "description": result.item.description,
        "outcome": result.outcome.as_str(),
        "detail": result.detail,
        "status": result.item.status.as_str(),
    })
}

#[cfg(test)]
mod tests {
    use super::{CLEANUP_CONFIRM_ERROR, host_integration_outcome, list_outcome, status_outcome};
    use crate::cli_cmd::{Flags, execute, parse_cli};
    use reims_platform::host_mutations::HostMutations;

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn parse_cli_keeps_integration_as_two_word_path_with_subcommand_arg() {
        let (_, path, args, flags) = parse_cli(&words(&[
            "host",
            "integration",
            "cleanup",
            "--json",
            "--yes",
        ]));
        assert_eq!(path, ["host", "integration"]);
        assert_eq!(args, ["cleanup"]);
        assert!(flags.json && flags.yes);
    }

    #[test]
    fn list_on_an_empty_root_reports_no_mutations() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = list_outcome(directory.path());
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert!(outcome.data["manifest"].is_string(), "{}", outcome.data);
        assert_eq!(outcome.data["mutations"], serde_json::json!([]));
        assert!(
            outcome.human.contains("No host integration recorded."),
            "{}",
            outcome.human
        );
    }

    #[test]
    fn status_on_an_empty_root_reports_zero_counts_and_shape() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = status_outcome(directory.path());
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["manifest_present"], false);
        let counts = &outcome.data["counts"];
        assert_eq!(counts["applied"], 0, "{}", outcome.data);
        assert_eq!(counts["present"], 0, "{}", outcome.data);
        assert_eq!(counts["missing"], 0, "{}", outcome.data);
        assert_eq!(counts["stale"], 0, "{}", outcome.data);
        assert_eq!(counts["failed"], 0, "{}", outcome.data);
        assert_eq!(outcome.data["mutations"], serde_json::json!([]));
        assert_eq!(outcome.data["journal"], serde_json::json!([]));
        assert!(outcome.human.contains("Manifest:"), "{}", outcome.human);
        assert!(outcome.human.contains("Counts:"), "{}", outcome.human);
    }

    #[test]
    fn cleanup_without_yes_shows_the_plan_and_exits_2_without_side_effects() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &words(&["host", "integration"]),
            &words(&["cleanup"]),
            &Flags::default(),
        );
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        assert_eq!(outcome.data["error"], CLEANUP_CONFIRM_ERROR);
        assert_eq!(outcome.data["dry_run"], true);
        assert!(outcome.data["manifest"].is_string(), "{}", outcome.data);
        assert_eq!(outcome.data["removable"], 0);
        assert_eq!(outcome.data["skipped"], 0);
        assert_eq!(outcome.data["items"], serde_json::json!([]));
        assert!(outcome.human.contains("--yes"), "{}", outcome.human);
        assert_eq!(
            std::fs::read_dir(directory.path())
                .expect("root listing")
                .count(),
            0,
            "the dry run must not create files under the portable root"
        );
    }

    #[test]
    fn cleanup_with_yes_on_an_empty_root_returns_zero_counts() {
        let directory = tempfile::tempdir().expect("temp dir");
        let flags = Flags {
            yes: true,
            ..Flags::default()
        };
        let outcome = execute(
            directory.path(),
            &words(&["host", "integration"]),
            &words(&["cleanup"]),
            &flags,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert!(outcome.data["manifest"].is_string(), "{}", outcome.data);
        assert_eq!(outcome.data["removed"], 0, "{}", outcome.data);
        assert_eq!(outcome.data["already_absent"], 0, "{}", outcome.data);
        assert_eq!(outcome.data["skipped"], 0, "{}", outcome.data);
        assert_eq!(outcome.data["failed"], 0, "{}", outcome.data);
        assert_eq!(outcome.data["remaining"], 0, "{}", outcome.data);
        assert_eq!(outcome.data["results"], serde_json::json!([]));
    }

    #[test]
    fn usage_errors_cover_missing_unknown_and_extra_arguments() {
        let directory = tempfile::tempdir().expect("temp dir");
        let flags = Flags::default();
        for (args, needle) in [
            (Vec::new(), "requires a subcommand"),
            (words(&["bogus"]), "unknown host integration subcommand"),
            (words(&["list", "extra"]), "takes no arguments"),
        ] {
            let outcome = host_integration_outcome(directory.path(), &args, &flags);
            assert_eq!(outcome.code, 2, "{args:?}: {}", outcome.human);
            assert!(
                outcome.human.contains(needle),
                "{args:?}: {}",
                outcome.human
            );
        }
    }

    #[test]
    fn a_corrupt_manifest_is_an_error_with_json_shape() {
        let directory = tempfile::tempdir().expect("temp dir");
        let manifest = HostMutations::new(directory.path()).manifest_path();
        if let Some(parent) = manifest.parent() {
            std::fs::create_dir_all(parent).expect("manifest parent");
        }
        std::fs::write(&manifest, b"not json").expect("corrupt manifest");
        let outcome = list_outcome(directory.path());
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert!(outcome.data["error"].is_string(), "{}", outcome.data);
    }
}
