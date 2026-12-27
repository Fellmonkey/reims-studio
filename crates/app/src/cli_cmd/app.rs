//! `app list|install|open|remove|sync`: the per-VM app registry from disk
//! (`list`) and the GUI-backed install/open/remove/sync commands.
//!
//! `app list` is local-only and reads `vms/<vm>/runtime/apps.json`.
//! `install`, `open`, `remove` and `sync` need the running launcher instance
//! (the pipe reducer answers them and starts the asynchronous flow); a
//! direct invocation without the GUI refuses with a clear message. `remove`
//! is destructive and without `--yes` prints the dry-run refusal and exits 2.

use std::path::Path;

use serde_json::{Value, json};

use crate::apps_registry::AppsRegistry;

use super::{CmdOutcome, Flags, target_vm};

const REMOVE_CONFIRM_ERROR: &str = "app remove is destructive; pass --yes to confirm";

/// `app list [--vm <name>]`: registry entries from disk.
pub(super) fn app_list_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let vm = target_vm(flags);
    let registry = AppsRegistry::load(root, vm);
    let apps: Vec<Value> = registry
        .apps
        .iter()
        .map(|record| {
            json!({
                "bundle": record.bundle,
                "name": record.name,
                "version": record.version,
                "path": record.path,
                "arch": record.arch,
                "managed": record.managed,
                "icon": record.icon,
            })
        })
        .collect();
    let human = if registry.apps.is_empty() {
        format!("No apps recorded for VM {vm}.")
    } else {
        let mut lines = vec![format!("Apps in VM {vm}: {}", registry.apps.len())];
        for record in &registry.apps {
            let version = record.version.as_deref().unwrap_or("-");
            let managed = if record.managed { " managed" } else { "" };
            lines.push(format!(
                "{}  {}  {}  {}{}",
                record.name, record.bundle, version, record.path, managed
            ));
        }
        lines.join("\n")
    };
    let data = json!({
        "vm": vm,
        "guest_arch": registry.guest_arch,
        "updated_at_ms": registry.updated_at_ms,
        "count": registry.apps.len(),
        "apps": apps,
    });
    CmdOutcome::ok(data, human)
}

/// `app install <path> [--vm <name>]`: install a `.dmg`/`.pkg`/`.app` through
/// the running launcher instance.
pub(super) fn app_install_outcome(
    _root: &Path,
    args: &[String],
    _flags: &Flags,
    served: bool,
) -> CmdOutcome {
    let Some(path) = args.first() else {
        return CmdOutcome::usage("app install needs one installer path (.dmg, .pkg or .app)");
    };
    if args.len() > 1 {
        return CmdOutcome::usage("app install takes exactly one installer path");
    }
    if let Err(error) = crate::app_integration::validate_installer_path(path) {
        return CmdOutcome::usage(format!("app install: {error}"));
    }
    if served {
        CmdOutcome::fail("app install is answered by the running launcher's reducer")
    } else {
        CmdOutcome::fail("app install needs the running launcher instance: open Reims Studio first")
    }
}

/// `app open <bundle|path> [--vm <name>]`: open an app through the running
/// launcher's App windows flow.
pub(super) fn app_open_outcome(
    _root: &Path,
    args: &[String],
    _flags: &Flags,
    served: bool,
) -> CmdOutcome {
    let Some(target) = args.first() else {
        return CmdOutcome::usage("app open needs a bundle identifier or absolute .app path");
    };
    if args.len() > 1 {
        return CmdOutcome::usage("app open takes exactly one target");
    }
    if !crate::launch_app::validate_target(target) {
        return CmdOutcome::usage(format!(
            "app open: `{target}` is neither a bundle identifier nor an absolute .app path"
        ));
    }
    if served {
        CmdOutcome::fail("app open is answered by the running launcher's reducer")
    } else {
        CmdOutcome::fail("app open needs the running launcher instance: open Reims Studio first")
    }
}

/// `app remove <bundle> --yes [--vm <name>]`: uninstall a managed app; without
/// `--yes` the dry-run refusal is a usage error, like the other destructive
/// commands.
pub(super) fn app_remove_outcome(
    _root: &Path,
    args: &[String],
    flags: &Flags,
    served: bool,
) -> CmdOutcome {
    let Some(bundle) = args.first() else {
        return CmdOutcome::usage("app remove needs a bundle identifier");
    };
    if args.len() > 1
        || bundle.is_empty()
        || bundle.len() > 128
        || bundle.chars().any(char::is_control)
    {
        return CmdOutcome::usage("app remove takes one valid bundle identifier");
    }
    let vm = target_vm(flags);
    if !flags.yes {
        return CmdOutcome {
            code: 2,
            data: json!({
                "error": REMOVE_CONFIRM_ERROR,
                "dry_run": true,
                "bundle": bundle,
                "vm": vm,
            }),
            human: String::from(REMOVE_CONFIRM_ERROR),
        };
    }
    if served {
        CmdOutcome::fail("app remove is answered by the running launcher's reducer")
    } else {
        CmdOutcome::fail("app remove needs the running launcher instance: open Reims Studio first")
    }
}

/// `app sync [--vm <name>]`: refresh the registry from the guest through the
/// running launcher instance.
pub(super) fn app_sync_outcome(
    _root: &Path,
    args: &[String],
    _flags: &Flags,
    served: bool,
) -> CmdOutcome {
    if !args.is_empty() {
        return CmdOutcome::usage("app sync takes no arguments");
    }
    if served {
        CmdOutcome::fail("app sync is answered by the running launcher's reducer")
    } else {
        CmdOutcome::fail("app sync needs the running launcher instance: open Reims Studio first")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps_registry::AppRecord;
    use crate::cli_cmd::{Flags, parse_cli};

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn parse_cli_routes_app_as_two_word_commands() {
        let (_, path, args, flags) =
            parse_cli(&words(&["app", "open", "com.apple.Safari", "--vm", "work"]));
        assert_eq!(path, ["app", "open"]);
        assert_eq!(args, ["com.apple.Safari"]);
        assert_eq!(flags.vm.as_deref(), Some("work"));
        let (_, path, args, _) = parse_cli(&words(&["app", "list"]));
        assert_eq!(path, ["app", "list"]);
        assert!(args.is_empty());
    }

    #[test]
    fn app_list_reports_registry_entries_and_empty_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let empty = app_list_outcome(directory.path(), &Flags::default());
        assert_eq!(empty.code, 0);
        assert_eq!(empty.data["count"], 0);
        assert_eq!(empty.data["apps"], json!([]));
        assert!(empty.human.contains("No apps recorded"), "{}", empty.human);

        let registry = AppsRegistry {
            schema_version: crate::apps_registry::REGISTRY_SCHEMA_VERSION,
            updated_at_ms: 5,
            guest_arch: String::from("x86_64"),
            apps: vec![AppRecord {
                bundle: String::from("com.example.Foo"),
                name: String::from("Foo"),
                path: String::from("/Applications/Foo.app"),
                version: Some(String::from("1.0")),
                arch: vec![String::from("x86_64")],
                icon: None,
                source: crate::apps_registry::AppSource::Listed,
                managed: false,
                installed_at_ms: None,
            }],
        };
        registry.save(directory.path(), "work").expect("save");
        let flags = Flags {
            vm: Some(String::from("work")),
            ..Flags::default()
        };
        let outcome = app_list_outcome(directory.path(), &flags);
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.data["vm"], "work");
        assert_eq!(outcome.data["count"], 1);
        assert_eq!(outcome.data["apps"][0]["bundle"], "com.example.Foo");
        assert_eq!(outcome.data["apps"][0]["managed"], false);
    }

    #[test]
    fn install_open_remove_and_sync_validate_arguments_and_require_the_gui() {
        let directory = tempfile::tempdir().expect("temp dir");
        let file = directory.path().join("Foo.dmg");
        std::fs::write(&file, b"dmg").expect("fixture");
        let path = file.to_string_lossy().into_owned();
        let flags = Flags::default();
        let install = app_install_outcome(directory.path(), &[path], &flags, false);
        assert_eq!(install.code, 1);
        assert!(install.human.contains("needs the running launcher"));
        let bad = app_install_outcome(
            directory.path(),
            &[String::from("relative.dmg")],
            &flags,
            false,
        );
        assert_eq!(bad.code, 2, "{}", bad.human);
        let missing = app_install_outcome(directory.path(), &[], &flags, false);
        assert_eq!(missing.code, 2);

        let open = app_open_outcome(
            directory.path(),
            &[String::from("com.apple.Safari")],
            &flags,
            false,
        );
        assert_eq!(open.code, 1);
        let bad_open = app_open_outcome(directory.path(), &[String::from("nope")], &flags, false);
        assert_eq!(bad_open.code, 2);

        let remove = app_remove_outcome(
            directory.path(),
            &[String::from("com.example.Foo")],
            &flags,
            false,
        );
        assert_eq!(remove.code, 2);
        assert_eq!(remove.data["error"], REMOVE_CONFIRM_ERROR);
        assert_eq!(remove.data["dry_run"], true);
        let confirmed = Flags {
            yes: true,
            ..Flags::default()
        };
        let remove_yes = app_remove_outcome(
            directory.path(),
            &[String::from("com.example.Foo")],
            &confirmed,
            false,
        );
        assert_eq!(remove_yes.code, 1);
        assert!(remove_yes.human.contains("needs the running launcher"));

        let sync = app_sync_outcome(directory.path(), &[], &flags, false);
        assert_eq!(sync.code, 1);
        let extra = app_sync_outcome(directory.path(), &[String::from("x")], &flags, false);
        assert_eq!(extra.code, 2);
    }
}
