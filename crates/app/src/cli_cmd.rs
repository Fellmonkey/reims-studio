//! Headless command surface behind `reims-studio --cli`.
//!
//! One dispatcher serves both entry points: a direct `--cli` invocation and
//! a request forwarded over the single-instance pipe (`pipe_server`). The
//! executor is transport-free — it returns structured data plus a
//! human-readable rendering — so scripts, CI and the GUI's pipe handler all
//! share exactly one implementation of doctor checks, runtime queries, VM
//! lifecycle, installer handling, snapshots, compaction, screenshots and
//! raw QMP probes (the jobs previously scripted through ad-hoc PowerShell).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use reims_core::prelude::{Channel, KeymapConfig, Settings as StudioSettings, VmConfig, load_toml};

mod autoinstall;
mod capture;
mod create;
mod datamigrate;
mod doctor;
mod export;
mod input;
mod provision;
mod runtime;
mod snapshot;
mod vm;

pub(crate) use input::{pointer_commands, release_all_local};

/// Flags shared by every command.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Flags {
    /// Render machine-readable JSON instead of the human layout.
    pub json: bool,
    /// Confirm a destructive operation (snapshot restore/delete).
    pub yes: bool,
    /// Power off at once (`vm stop --force` / `vm force-stop`).
    pub force: bool,
    /// Keep the VM's own folder when deleting it (`vm delete --keep-files`).
    pub keep_files: bool,
    /// Explicit `--keymap` preset for the `key` command; overrides the
    /// VM's saved keymap when given.
    pub keymap: Option<KeymapConfig>,
    /// `--keymap` carried a value that is neither `raw` nor `mac`.
    pub keymap_invalid: bool,
    /// Explicit `--vm=<name>` target for the per-VM commands; `None` means
    /// the default VM, so existing scripts are unaffected.
    pub vm: Option<String>,
    /// `--vm` carried a value that is not a safe single path component.
    pub vm_invalid: bool,
    /// Only preflight `data migrate` (`--check`): plan, gates and
    /// sizes, no copying.
    pub check: bool,
    /// Drop the downloadable engine archives from a `data migrate`
    /// copy (`--skip-cache`).
    pub skip_cache: bool,
    /// Delete the old data folder after a verified `data migrate`
    /// (`--delete-old`; requires `--yes`).
    pub delete_old: bool,
    /// `data migrate --repair-only`: only [`crate::datamigrate::repair_paths_at`]
    /// against the current root, no destination.
    pub repair_only: bool,
    /// Explicit extended-L2 choice for `compact`: `Some(true)` from
    /// `--extended-l2`, `Some(false)` from `--no-extended-l2`,
    /// `None` (the default) defers to the saved `vm.toml` preference.
    pub extended_l2: Option<bool>,
}

/// The VM a per-VM command targets: the `--vm` value, else the default VM.
pub(super) fn target_vm(flags: &Flags) -> &str {
    flags.vm.as_deref().unwrap_or(reims_engine_mgr::DEFAULT_VM)
}

/// Result of one CLI command: process exit code plus structured data.
#[derive(Debug, Clone)]
pub(crate) struct CmdOutcome {
    /// Process exit code (0 ok, 1 operational failure, 2 usage).
    pub code: i32,
    /// Structured payload (also what the pipe returns as `data`).
    pub data: Value,
    /// Human-readable rendering of `data` for terminal output.
    pub human: String,
}

impl CmdOutcome {
    pub(super) fn ok(data: Value, human: String) -> Self {
        Self {
            code: 0,
            data,
            human,
        }
    }

    pub(super) fn fail(message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self {
            code: 1,
            data: json!({ "error": message }),
            human: message,
        }
    }

    /// Operational failure carrying structured fields beyond `error`
    /// (e.g. `running: true` for a refused delete).
    pub(super) fn fail_with(data: Value, human: String) -> Self {
        Self {
            code: 1,
            data,
            human,
        }
    }

    pub(super) fn usage(message: impl Into<String>) -> Self {
        let message: String = message.into();
        Self {
            code: 2,
            data: json!({ "error": message }),
            human: message,
        }
    }
}

/// Runs the `--cli` entry point: parses flags, resolves the portable root,
/// prefers the running GUI instance over the pipe, and otherwise executes
/// in-process. Returns the process exit code.
pub(crate) fn run_cli(arguments: &[String]) -> i32 {
    let (root, path, args, flags) = parse_cli(arguments);
    let outcome = dispatch(&root, &path, &args, &flags);
    // An answered pipe success carries no human rendering (the pipe reply
    // has none); printing nothing in that case is the historical `--cli`
    // behaviour, so an empty human maps back to `None` here. The JSON
    // branch ignores the human either way.
    let human = (!outcome.human.is_empty()).then_some(outcome.human.as_str());
    print_outcome(&flags, outcome.data.clone(), human);
    outcome.code
}

/// Dispatches one already-parsed command: pipe-first against the running
/// GUI instance when one answers, in-process otherwise.
///
/// `vm list` is a purely local inventory scan, `vm clone` creates new
/// folders, and `data migrate` copies the root this process resolved —
/// those execute in-process through the same executor. Every other
/// command, including a non-default `--vm` target (pipe protocol v2
/// carries the VM name), prefers the running instance. A
/// reached-but-silent instance is a failure *without* a local re-run:
/// the instance may still be executing the command, and a second run
/// would open a second QMP session against the same VM.
pub(crate) fn dispatch(root: &Path, path: &[String], args: &[String], flags: &Flags) -> CmdOutcome {
    if flags.keymap_invalid {
        return CmdOutcome::usage("--keymap requires a value: raw or mac");
    }
    if flags.vm_invalid {
        return CmdOutcome::usage("--vm requires a VM folder name (a safe single path component)");
    }
    let local_only = is_local_only(path);
    // A live GUI instance owns the VM lifecycle state; ask it first so
    // status/start/stop/suspend agree with the window the user sees.
    let mut request =
        crate::pipe_proto::Request::new(&path_strs(path), args.to_vec(), flags.json, flags.yes);
    request.vm = flags.vm.clone();
    request.keymap = flags.keymap.clone();
    request.keymap_invalid = flags.keymap_invalid;
    request.force = flags.force;
    request.keep_files = flags.keep_files;
    if !local_only {
        match crate::pipe_proto::try_request(root, &request) {
            crate::pipe_proto::PipeAttempt::Answered(response) => {
                if response.ok {
                    // No human rendering crosses the pipe; the empty
                    // human is mapped back to "print nothing" by the
                    // `--cli` printer and to a JSON rendering by other
                    // callers (MCP).
                    return CmdOutcome::ok(response.data.unwrap_or(Value::Null), String::new());
                }
                let message = response
                    .error
                    .clone()
                    .unwrap_or_else(|| String::from("command failed"));
                // Keep the structured fail data (e.g. `running: true`) when the
                // instance sent it; the bare error is the fallback.
                let data = response
                    .data
                    .unwrap_or_else(|| json!({ "error": message.clone() }));
                return CmdOutcome::fail_with(data, message);
            }
            crate::pipe_proto::PipeAttempt::Failed(reason) => {
                return CmdOutcome::fail(unanswered_instance_message(&reason));
            }
            crate::pipe_proto::PipeAttempt::NoInstance => {}
        }
    }
    execute(root, path, args, flags)
}

/// Whether a command must execute in-process instead of piping to
/// the running GUI instance: pure local inventory (`vm list`), a
/// folder-creating clone, and `data migrate` (it copies the root this
/// process resolved — piping it would migrate the instance's folder,
/// not the `--portable` one named here). A non-default `--vm` target
/// is *not* local-only anymore: pipe protocol v2 carries the VM name
/// to the instance, which re-validates and executes it there.
fn is_local_only(path: &[String]) -> bool {
    path == ["vm", "list"] || path == ["vm", "clone"] || path == ["data", "migrate"]
}

/// Error shown when a running instance was reached but did not answer.
///
/// The command is deliberately not re-run in-process: the instance may
/// still be executing it, and a second run would open a second QMP session
/// against the same VM.
fn unanswered_instance_message(reason: &str) -> String {
    format!(
        "the running instance did not answer ({reason}); \
         the command was not executed twice"
    )
}

fn print_outcome(flags: &Flags, data: Value, human: Option<&str>) {
    if flags.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&data).unwrap_or_else(|_| String::from("null"))
        );
    } else if let Some(text) = human {
        println!("{text}");
    }
}

fn path_strs(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

/// Splits `--cli` arguments into `(portable root, command path, args, flags)`.
///
/// `--portable <dir>`, `--json`, `--yes`, `--force`, `--keep-files`,
/// `--check`, `--skip-cache`, `--delete-old`, `--repair-only`,
/// `--extended-l2`/`--no-extended-l2` and
/// `--keymap <raw|mac>` are accepted anywhere; everything else is positional: command words first,
/// then the trailing arguments for the command (see [`split_command`]). A
/// `--keymap` value that is neither preset sets `keymap_invalid` instead
/// of failing here, so the caller can answer with a usage error.
pub(crate) fn parse_cli(arguments: &[String]) -> (PathBuf, Vec<String>, Vec<String>, Flags) {
    let mut root: Option<PathBuf> = None;
    let mut flags = Flags::default();
    let mut path: Vec<String> = Vec::new();
    let mut iter = arguments.iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => flags.json = true,
            "--yes" | "-y" => flags.yes = true,
            "--force" => flags.force = true,
            "--keep-files" => flags.keep_files = true,
            "--check" => flags.check = true,
            "--skip-cache" => flags.skip_cache = true,
            "--delete-old" => flags.delete_old = true,
            "--repair-only" => flags.repair_only = true,
            "--extended-l2" => flags.extended_l2 = Some(true),
            "--no-extended-l2" => flags.extended_l2 = Some(false),
            "--keymap" => match iter.next() {
                Some(value) => apply_keymap(&mut flags, value),
                None => flags.keymap_invalid = true,
            },
            "--vm" => match iter.next() {
                Some(value) => apply_vm(&mut flags, value),
                None => flags.vm_invalid = true,
            },
            "--portable" => {
                if let Some(value) = iter.next() {
                    root = Some(PathBuf::from(value));
                }
            }
            other if other.starts_with("--keymap=") => {
                apply_keymap(&mut flags, other.trim_start_matches("--keymap="));
            }
            other if other.starts_with("--vm=") => {
                apply_vm(&mut flags, other.trim_start_matches("--vm="));
            }
            other if other.starts_with("--portable=") => {
                root = Some(PathBuf::from(other.trim_start_matches("--portable=")));
            }
            other => path.push(other.to_owned()),
        }
    }
    let (path, args) = split_command(path);
    (
        root.unwrap_or_else(crate::fsutil::portable_root),
        path,
        args,
        flags,
    )
}

/// Records one `--vm` value on the flags, marking the parse invalid when
/// it is not a safe single path component (it names a folder under `vms/`,
/// so a separator or traversal must never reach a path join).
fn apply_vm(flags: &mut Flags, value: &str) {
    let value = value.trim();
    if reims_core::contracts::is_safe_name(value) {
        flags.vm = Some(value.to_owned());
    } else {
        flags.vm_invalid = true;
    }
}

/// Records one `--keymap` value on the flags, marking the parse invalid
/// when it names neither preset.
fn apply_keymap(flags: &mut Flags, value: &str) {
    match KeymapConfig::from_preset_name(value) {
        Ok(keymap) => flags.keymap = Some(keymap),
        Err(_) => flags.keymap_invalid = true,
    }
}

/// Splits collected positionals into `(command path, trailing args)`.
///
/// Two-word commands (`vm status`, `snapshot create NAME`, ...) keep their
/// second word in the path; one-word commands (`shot out.png`,
/// `qmp {"execute":...}`) leave the rest as args. Unknown verbs keep
/// everything in the path so the usage error quotes the full line.
fn split_command(mut positionals: Vec<String>) -> (Vec<String>, Vec<String>) {
    let Some(first) = positionals.first().map(String::as_str) else {
        return (positionals, Vec::new());
    };
    let split_at = if matches!(
        first,
        "vm" | "runtime"
            | "installer"
            | "snapshot"
            | "update"
            | "disk"
            | "diagnostics"
            | "host"
            | "data"
    ) {
        usize::from(positionals.len() >= 2) + 1
    } else if matches!(
        first,
        "version"
            | "doctor"
            | "compact"
            | "shot"
            | "qmp"
            | "key"
            | "type"
            | "click"
            | "mouse"
            | "drag"
            | "focus"
            | "help"
            | "--help"
            | "-h"
    ) {
        1
    } else {
        positionals.len()
    };
    let args = positionals.split_off(split_at.min(positionals.len()));
    (positionals, args)
}

/// Executes one command against the portable folder at `root`.
///
/// `path` is the command words (`["vm", "status"]`), `args` the positional
/// remainder. This is the single implementation behind both the pipe
/// server and direct `--cli` runs, so behavior cannot drift between them.
pub(crate) fn execute(root: &Path, path: &[String], args: &[String], flags: &Flags) -> CmdOutcome {
    if flags.keymap_invalid {
        return CmdOutcome::usage("--keymap requires a value: raw or mac");
    }
    if flags.vm_invalid {
        return CmdOutcome::usage("--vm requires a VM folder name (a safe single path component)");
    }
    let cmd: Vec<&str> = path.iter().map(String::as_str).collect();
    match cmd.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => help_outcome(),
        ["version"] => runtime::version_outcome(root),
        ["doctor"] => doctor::doctor_outcome(root),
        ["diagnostics", "export", ..] => export::export_outcome(root, args),
        ["runtime", "list"] => runtime::runtime_list_outcome(root),
        ["runtime", "check"] => runtime::runtime_check_outcome(root),
        ["vm", "list"] => vm::vm_list_outcome(root),
        ["vm", "status"] => vm::vm_status_outcome(root, target_vm(flags)),
        ["vm", "start"] => vm::vm_start_outcome(root, flags),
        ["vm", "stop"] => vm::vm_stop_outcome(root, flags),
        ["vm", "force-stop"] => vm::vm_force_stop_outcome(root, flags),
        ["vm", "restart"] => vm::vm_restart_outcome(root, flags),
        ["vm", "delete"] => vm::vm_delete_outcome(root, flags),
        ["vm", "clone", ..] => vm::vm_clone_outcome(root, args, flags),
        ["vm", "create", ..] => create::vm_create_outcome(root, args, flags),
        ["vm", "import", ..] => create::vm_import_outcome(root, args, flags),
        ["vm", "set", ..] => vm::vm_set_outcome(root, args, flags),
        ["vm", "provision", ..] => provision::vm_provision_outcome(root, args, flags),
        ["vm", "suspend"] => vm::vm_suspend_outcome(root, target_vm(flags)),
        ["vm", "resume"] => vm::vm_resume_outcome(root, target_vm(flags)),
        ["vm", "discard-suspend"] => vm::vm_discard_suspend_outcome(root, target_vm(flags)),
        ["vm", "fullscreen"] => vm::vm_fullscreen_outcome(root, target_vm(flags)),
        ["vm", "autoinstall", ..] => {
            let mut cmd_args: Vec<String> = path[2..].to_vec();
            cmd_args.extend(args.iter().cloned());
            autoinstall::autoinstall_outcome(root, &cmd_args, flags)
        }
        ["installer", "eject"] => vm::installer_set_outcome(root, target_vm(flags), false),
        ["installer", "attach"] => vm::installer_set_outcome(root, target_vm(flags), true),
        ["snapshot", "list"] => snapshot::snapshot_list_outcome(root, flags),
        ["snapshot", "create", ..] => {
            snapshot::snapshot_op_outcome(root, args, flags, crate::snapshot::SnapshotOp::Create)
        }
        ["snapshot", "restore", ..] => {
            snapshot::snapshot_op_outcome(root, args, flags, crate::snapshot::SnapshotOp::Restore)
        }
        ["snapshot", "delete", ..] => {
            snapshot::snapshot_op_outcome(root, args, flags, crate::snapshot::SnapshotOp::Delete)
        }
        ["host", "raw-disks"] => snapshot::raw_disks_outcome(root),
        ["data", "migrate", ..] => datamigrate::data_migrate_outcome(root, args, flags),
        ["compact"] | ["disk", "compact"] => snapshot::compact_outcome(root, flags),
        ["vm", "resize", ..] | ["disk", "resize", ..] => snapshot::resize_outcome(root, args),
        ["shot", ..] => capture::shot_outcome(root, target_vm(flags), args),
        ["qmp", ..] => input::qmp_outcome(root, target_vm(flags), args),
        ["key", ..] => input::key_outcome(root, target_vm(flags), args, flags),
        ["key-down", ..] => input::key_down_outcome(root, target_vm(flags), args, flags),
        ["key-up", ..] => input::key_up_outcome(root, target_vm(flags), args, flags),
        ["button-down", ..] => input::button_down_outcome(root, target_vm(flags), args),
        ["button-up", ..] => input::button_up_outcome(root, target_vm(flags), args),
        ["release", ..] => input::release_outcome(root, target_vm(flags), args, flags),
        ["type", ..] => input::type_outcome(root, target_vm(flags), args),
        ["click", ..] => input::pointer_outcome(root, target_vm(flags), args, true),
        ["mouse", ..] => input::pointer_outcome(root, target_vm(flags), args, false),
        ["drag", ..] => input::drag_outcome(root, target_vm(flags), args),
        ["update", "check"] => runtime::update_check_outcome(),
        ["focus"] => {
            CmdOutcome::fail("focus only works against a running instance (start the GUI first)")
        }
        _ => CmdOutcome::usage(format!("unknown command: {}\n{}", cmd.join(" "), HELP)),
    }
}

/// Spawns (or flag-resumes) the unattended-install worker inside the
/// long-lived GUI process. The pipe server intercepts
/// `vm autoinstall start|resume` and calls this on its handler thread,
/// so the spawn returns at once and no pipe reply budget is spent on
/// the install itself; a direct `--cli` invocation never reaches it
/// (see `cli_cmd::autoinstall`).
pub(crate) fn autoinstall_pipe_spawn(root: &Path, vm_name: &str, resume: bool) -> CmdOutcome {
    autoinstall::pipe_spawn_outcome(root, vm_name, resume)
}

/// Usage text shared by `help` and unknown-command errors.
pub(crate) const HELP: &str = "\
Usage: reims-studio --cli [--json] [--yes] [--force] [--keep-files] [--check] [--skip-cache] [--delete-old] [--repair-only] [--extended-l2|--no-extended-l2] [--keymap <raw|mac>] [--vm <name>] [--portable <dir>] <command>

  version                 name, version, recorded engine and channel
  doctor                  host checks (exit 1 when a blocker is found)
  diagnostics export [p]  write a redacted diagnostics bundle (zip) for a bug report
  runtime list            catalog engines and what is installed
  runtime check           verify the recorded/installed engine bundle (--check)
  vm list                 every VM under vms/ (name, status, engine); --vm applies to status/start/stop/force-stop/restart/delete/clone, suspend/resume/fullscreen, snapshot *, compact, installer *, shot, qmp, key, type, click, mouse, drag
  vm status               launched?, pid, uptime, suspended state, QMP status
  vm start | stop         start or stop the VM (stop is graceful, then QMP quit)
  vm restart              stop the VM (when running) and start it again
  vm force-stop           power the VM off at once (same as vm stop --force)
  vm delete               delete the VM (needs --yes; --keep-files leaves vms/<name> in place)
  vm clone [NAME]         clone the VM as a CoW overlay on its disk (NAME optional, auto-generated; --vm picks the source)
  vm create NAME          create a VM (--cpus N --memory SIZE --disk-size SIZE --resolution WxH --displays 1..4
                            --graphics reims|svga-safe --disk-controller nvme|ahci --audio|--no-audio
                            --macos-version X.Y --installer-kind online|offline --installer <path> --skip-installer
                            --forward-ssh|--forward-smb|--forward-screen-sharing --gpu VID:DID --start)
  vm import NAME --disk P import an existing disk image as a new VM (sizing flags like create, no --disk-size)
  vm set                  update settings in vm.toml (--cpus/--memory/--resolution/--displays/--graphics/
                            --disk-controller/--audio|--no-audio; --vm picks the VM; applies at next start)
  vm suspend | resume     suspend to disk / resume a sealed snapshot
  vm discard-suspend      delete a sealed suspend snapshot
  vm fullscreen           toggle the guest window between borderless fullscreen and windowed
  vm autoinstall SUB      unattended install: start|status|pause|resume|stop|preflight
                          (start/resume need the running GUI; status/stop read the checkpoint)
  vm provision [<name>]   stage the offline first-boot provision image (--full-name/--account/
                          --password|--password-stdin --agree-sla; --status reads, --clear wipes)
  installer eject|attach  detach or re-attach the macOS installer image
  snapshot list           disk snapshots and usage
  snapshot create NAME    take a snapshot (NAME optional, auto-generated)
  snapshot restore NAME   roll the disk back (needs --yes)
  snapshot delete NAME    remove a snapshot (needs --yes)
  compact | disk compact  rewrite the disk without freed clusters (--extended-l2 forces extended L2 on, --no-extended-l2 off; default is the vm.toml preference)
  host raw-disks          list raw host disks available for passthrough
  data migrate <DST>      copy the whole data folder to DST and repair its stored paths there
                          --check plans only (gates+sizes, copies nothing); --skip-cache drops cache/*.tar.zst
                          --delete-old removes the old folder's data after verification (needs --yes)
                          --repair-only runs only the path repair against the current folder (no DST)
                          progress goes to stderr in human mode; Ctrl+C leaves DST with its
                          .reims-migration-incomplete marker, and re-running resumes into it
  vm resize SIZE          grow the system disk by SIZE (e.g. 256G or +64G; VM must be stopped)
  disk resize SIZE        same as vm resize
  shot <path.png>         QMP screendump of the running VM saved as PNG
  qmp <json>              send one raw QMP command line and print the reply (exit 1 on an error reply)
  key <chord>             send a key chord (esc, cmd+c, ctrl+alt+delete), repeatable
                          --keymap mac sends host Ctrl as Cmd; vm.toml bindings apply
  type <text>             type text into the guest, key by key
  click <x> <y>           absolute pointer press/release at (x, y)
  mouse <x> <y>           absolute pointer move to (x, y)
  drag <x1> <y1> <x2> <y2> press at (x1, y1), move to (x2, y2), release
  focus                   focus the running GUI instance (running instance only)
  update check            report whether a newer GitHub release exists

Without --cli the GUI opens; a second launch focuses the running instance
instead. The portable folder comes from --portable, REIMS_PORTABLE_DIR,
the folder next to the executable (when it holds settings.toml, engines/
or vms/), or otherwise the current directory.

As a top-level mode (not a --cli command), `reims-studio --mcp
[--portable <dir>]` serves an MCP server over stdio (see docs/MCP.md).";

fn help_outcome() -> CmdOutcome {
    CmdOutcome::ok(
        json!({
            "commands": [
                "version", "doctor", "diagnostics export", "runtime list", "runtime check",
                "vm list", "vm status", "vm start", "vm stop", "vm force-stop", "vm restart",
                "vm delete", "vm clone", "vm create", "vm import", "vm set",
                "vm suspend", "vm resume",
                "vm discard-suspend", "vm fullscreen", "vm autoinstall", "vm provision",
                "installer eject", "installer attach",
                "snapshot list", "snapshot create", "snapshot restore",
                "snapshot delete", "compact", "disk compact", "vm resize", "disk resize",
                "host raw-disks", "data migrate",
                "shot", "qmp", "key", "type",
                "click", "mouse", "drag", "focus", "update check"
            ]
        }),
        HELP.to_owned(),
    )
}

fn settings(root: &Path) -> Result<StudioSettings, String> {
    load_toml::<StudioSettings>(&root.join("settings.toml")).map_err(|error| error.to_string())
}

/// The engine the VM is recorded to run, falling back to the first installed
/// catalog build on the settings channel (mirrors the GUI boot order). A
/// recorded engine resolves even when the cached catalog cannot be read.
fn resolve_engine(root: &Path, channel: Channel) -> Option<String> {
    let engines = crate::catalog::load_channel(root, channel).unwrap_or_default();
    crate::catalog::resolve_engine_id(root, channel, &engines)
}

fn vm_config(root: &Path) -> Result<VmConfig, String> {
    vm_config_for(root, reims_engine_mgr::DEFAULT_VM)
}

/// The saved config of one named VM (`vms/<name>/vm.toml`).
pub(super) fn vm_config_for(root: &Path, name: &str) -> Result<VmConfig, String> {
    crate::vm::read_vm_config(root, name).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::execute;
    use super::input::{drag_commands, key_chord_command, pointer_commands, type_commands};
    use crate::cli_cmd::Flags;
    use crate::cli_cmd::parse_cli;
    use reims_core::prelude::KeymapConfig;
    use std::path::PathBuf;

    #[test]
    fn parses_flags_anywhere_and_defaults_to_env_root() {
        let (root, path, args, flags) = parse_cli(&[
            String::from("vm"),
            String::from("--json"),
            String::from("status"),
            String::from("--yes"),
        ]);
        assert_eq!(path, ["vm", "status"]);
        assert!(args.is_empty());
        assert!(flags.json && flags.yes);
        assert_eq!(root, crate::fsutil::portable_root());

        let (root, path, _, _) =
            parse_cli(&[String::from("--portable=/tmp/x"), String::from("doctor")]);
        assert_eq!(root, PathBuf::from("/tmp/x"));
        assert_eq!(path, ["doctor"]);
    }

    #[test]
    fn splits_command_words_from_positional_args() {
        let (_, path, args, _) = parse_cli(&[
            String::from("snapshot"),
            String::from("create"),
            String::from("before-update"),
        ]);
        assert_eq!(path, ["snapshot", "create"]);
        assert_eq!(args, ["before-update"]);

        let (_, path, args, _) = parse_cli(&[String::from("shot"), String::from("out.png")]);
        assert_eq!(path, ["shot"]);
        assert_eq!(args, ["out.png"]);

        let (_, path, args, _) = parse_cli(&[
            String::from("qmp"),
            String::from("{\"execute\":"),
            String::from("\"query-status\"}"),
        ]);
        assert_eq!(path, ["qmp"]);
        assert_eq!(args, ["{\"execute\":", "\"query-status\"}"]);

        // Unknown verbs keep the whole line in the path for the usage error.
        let (_, path, args, _) = parse_cli(&[String::from("bogus"), String::from("extra")]);
        assert_eq!(path, ["bogus", "extra"]);
        assert!(args.is_empty());
    }

    /// A reached-but-silent instance is an error that says the command was
    /// not run a second time; it never silently falls back to a local run.
    #[test]
    fn unanswered_instance_message_reports_no_second_run() {
        let message = super::unanswered_instance_message("timed out waiting for a reply");
        assert!(message.contains("did not answer"), "{message}");
        assert!(message.contains("timed out"), "{message}");
        assert!(message.contains("not executed twice"), "{message}");
    }

    /// The long suspend/resume reply budget keys on the parsed command
    /// path (`parse_cli` output), so flags scattered anywhere —
    /// before, between or after the command words, value-taking ones
    /// included — do not hide `vm suspend`/`vm resume`, and non-suspend
    /// commands keep the default wherever their flags sit.
    #[test]
    fn reply_timeout_follows_parsed_path_when_flags_are_scattered() {
        use crate::pipe_proto::reply_timeout_for;
        use std::time::Duration;

        let long = Duration::from_secs(900);
        let default = Duration::from_secs(120);
        for (arguments, expected) in [
            (vec!["vm", "suspend"], long),
            (vec!["--json", "vm", "suspend"], long),
            (vec!["vm", "--json", "suspend"], long),
            (vec!["vm", "suspend", "--json"], long),
            (vec!["vm", "resume", "--json"], long),
            (vec!["--json", "vm", "--yes", "resume"], long),
            (vec!["--portable", "/tmp/x", "vm", "suspend"], long),
            (vec!["vm", "suspend", "--portable=/tmp/x"], long),
            (vec!["--keymap", "mac", "vm", "resume"], long),
            (vec!["vm", "create", "new-vm", "--cpus", "4"], long),
            (vec!["vm", "create", "--skip-installer", "new-vm"], long),
            (vec!["vm", "import", "imp-vm", "--disk", "src.qcow2"], long),
            (vec!["vm", "set", "--cpus", "8"], default),
            (vec!["vm", "start"], default),
            (vec!["--json", "vm", "status"], default),
            (vec!["vm", "--json", "stop"], default),
            (vec!["vm", "delete", "--yes"], default),
            (vec!["doctor"], default),
            (vec!["--json", "doctor"], default),
        ] {
            let arguments: Vec<String> = arguments.iter().map(|word| (*word).to_owned()).collect();
            let (_, path, _, _) = parse_cli(&arguments);
            assert_eq!(
                reply_timeout_for(&path),
                expected,
                "{arguments:?} parses to {path:?}"
            );
        }
    }

    #[test]
    fn help_lists_focus_and_disk_compact() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["help".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert!(outcome.human.contains("focus"), "{}", outcome.human);
        assert!(outcome.human.contains("disk compact"), "{}", outcome.human);
        let commands = outcome.data["commands"]
            .as_array()
            .expect("help data carries a commands list");
        assert!(
            commands
                .iter()
                .any(|command| command.as_str() == Some("focus")),
            "{commands:?}"
        );
        assert!(
            commands
                .iter()
                .any(|command| command.as_str() == Some("disk compact")),
            "{commands:?}"
        );
    }

    #[test]
    fn unknown_command_is_a_usage_error_with_help() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["bogus".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 2);
        assert!(outcome.human.contains("Usage: reims-studio --cli"));
    }

    #[test]
    fn snapshot_restore_requires_confirmation() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["snapshot".to_owned(), "restore".to_owned()],
            &[String::from("before-update")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 2);
        assert!(outcome.human.contains("--yes"));
    }

    #[test]
    fn parses_force_and_keep_files_anywhere() {
        let (_, path, _, flags) = parse_cli(&[
            String::from("vm"),
            String::from("--force"),
            String::from("stop"),
        ]);
        assert_eq!(path, ["vm", "stop"]);
        assert!(flags.force && !flags.keep_files);

        let (_, path, _, flags) = parse_cli(&[
            String::from("--keep-files"),
            String::from("vm"),
            String::from("delete"),
            String::from("--yes"),
        ]);
        assert_eq!(path, ["vm", "delete"]);
        assert!(flags.keep_files && flags.yes && !flags.force);
    }

    #[test]
    fn parses_data_migrate_and_extended_l2_flags_anywhere() {
        let (_, path, args, flags) = parse_cli(&[
            String::from("data"),
            String::from("migrate"),
            String::from("--check"),
            String::from("D:/new-zone"),
            String::from("--skip-cache"),
            String::from("--delete-old"),
            String::from("--yes"),
        ]);
        assert_eq!(path, ["data", "migrate"]);
        assert_eq!(args, ["D:/new-zone"]);
        assert!(flags.check && flags.skip_cache && flags.delete_old && flags.yes);
        assert!(!flags.repair_only);
        assert_eq!(flags.extended_l2, None);

        let (_, path, args, flags) =
            parse_cli(&[String::from("--extended-l2"), String::from("compact")]);
        assert_eq!(path, ["compact"]);
        assert!(args.is_empty());
        assert_eq!(flags.extended_l2, Some(true));

        let (_, _, _, flags) = parse_cli(&[
            String::from("disk"),
            String::from("compact"),
            String::from("--no-extended-l2"),
        ]);
        assert_eq!(flags.extended_l2, Some(false));

        let (_, path, args, _) = parse_cli(&[String::from("host"), String::from("raw-disks")]);
        assert_eq!(path, ["host", "raw-disks"]);
        assert!(args.is_empty());
    }

    #[test]
    fn only_list_clone_and_data_migrate_are_local_only() {
        let path = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        assert!(super::is_local_only(&path(&["data", "migrate"])));
        assert!(super::is_local_only(&path(&["vm", "list"])));
        assert!(super::is_local_only(&path(&["vm", "clone"])));
        assert!(!super::is_local_only(&path(&["vm", "status"])));
        assert!(!super::is_local_only(&path(&["doctor"])));
        assert!(!super::is_local_only(&path(&["host", "raw-disks"])));
        // Pipe protocol v2 carries the VM name, so a non-default --vm
        // target is no longer local-only for any command: the running
        // instance re-validates and executes it there.
        for words in [
            &["vm", "status"][..],
            &["shot"][..],
            &["key"][..],
            &["vm", "suspend"][..],
        ] {
            assert!(
                !super::is_local_only(&path(words)),
                "{words:?} with --vm other-vm must pipe v2, not run local"
            );
        }
    }

    #[test]
    fn vm_delete_requires_confirmation() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["vm".to_owned(), "delete".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 2);
        assert!(outcome.human.contains("--yes"));
    }

    #[test]
    fn vm_delete_on_an_empty_root_reports_not_existed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let flags = Flags {
            yes: true,
            ..Flags::default()
        };
        let outcome = execute(root, &["vm".to_owned(), "delete".to_owned()], &[], &flags);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["deleted"], true);
        assert_eq!(outcome.data["existed"], false);
        assert_eq!(outcome.data["name"], reims_engine_mgr::DEFAULT_VM);
    }

    #[test]
    fn vm_clone_usage_errors_and_failure_shape() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let clone_path = || vec![String::from("vm"), String::from("clone")];

        // An unsafe name, the source's own name and extra args are usage
        // errors (exit 2) before anything is read or created.
        for (args, flags) in [
            (vec![String::from("../escape")], Flags::default()),
            (
                vec![String::from(reims_engine_mgr::DEFAULT_VM)],
                Flags::default(),
            ),
            (
                vec![String::from("one"), String::from("two")],
                Flags::default(),
            ),
        ] {
            let outcome = execute(root, &clone_path(), &args, &flags);
            assert_eq!(outcome.code, 2, "{}: {}", args.join(" "), outcome.human);
        }

        // No name: auto-naming is attempted against the inventory; with no
        // such VM the operational failure carries cloned:false + source.
        let outcome = execute(root, &clone_path(), &[], &Flags::default());
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["cloned"], false);
        assert_eq!(outcome.data["source"], reims_engine_mgr::DEFAULT_VM);
        assert_eq!(outcome.data["name"], serde_json::Value::Null);

        // With a name, the requested name rides the failure data.
        let outcome = execute(
            root,
            &clone_path(),
            &[String::from("my-clone")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["cloned"], false);
        assert_eq!(outcome.data["name"], "my-clone");

        // --vm picks the source.
        let flags = Flags {
            vm: Some(String::from("other-vm")),
            ..Flags::default()
        };
        let outcome = execute(root, &clone_path(), &[], &flags);
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["source"], "other-vm");
    }

    #[test]
    fn parses_vm_flag_and_rejects_unsafe_names() {
        let (_, path, _, flags) = parse_cli(&[
            String::from("vm"),
            String::from("--vm=other-vm"),
            String::from("status"),
        ]);
        assert_eq!(path, ["vm", "status"]);
        assert_eq!(flags.vm.as_deref(), Some("other-vm"));
        assert!(!flags.vm_invalid);

        for arguments in [
            vec![
                String::from("--vm"),
                String::from("../escape"),
                String::from("status"),
            ],
            vec![String::from("--vm="), String::from("status")],
            vec![String::from("status"), String::from("--vm")],
        ] {
            let (_, _, _, flags) = parse_cli(&arguments);
            assert!(flags.vm_invalid, "{arguments:?} must be rejected");
        }
    }

    /// Two VM folders on a temp root, for the `vm list` / `--vm` tests.
    fn write_two_vm_fixture(root: &std::path::Path) {
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        for name in [reims_engine_mgr::DEFAULT_VM, "other-vm"] {
            let vm_dir = root.join("vms").join(name);
            std::fs::create_dir_all(&vm_dir).expect("vm dir");
            let config = reims_core::prelude::VmConfig::new(name);
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("vm.toml");
            std::fs::write(vm_dir.join("disk.qcow2"), b"disk").expect("disk");
            let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
            std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
            std::fs::write(ctl_dir.join("vm.toml"), "name = \"x\"\n").expect("ctl vm.toml");
        }
    }

    #[test]
    fn vm_list_reports_the_inventory() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_two_vm_fixture(root);

        let outcome = execute(
            root,
            &["vm".to_owned(), "list".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["count"], 2);
        let names: Vec<&str> = outcome.data["vms"]
            .as_array()
            .expect("vms list")
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert_eq!(names, [reims_engine_mgr::DEFAULT_VM, "other-vm"]);
        let other = &outcome.data["vms"][1];
        assert_eq!(other["status"], "stopped");
        assert_eq!(other["configured"], true);
        assert_eq!(other["running"], false);
        assert_eq!(other["engine_state"], "none");
        assert!(outcome.human.contains("other-vm"), "{}", outcome.human);

        // An empty root lists empty, not an error.
        let empty = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            empty.path(),
            &["vm".to_owned(), "list".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["count"], 0);
    }

    #[test]
    fn vm_delete_with_vm_flag_removes_only_the_named_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_two_vm_fixture(root);
        let default_disk = root
            .join("vms")
            .join(reims_engine_mgr::DEFAULT_VM)
            .join("disk.qcow2");
        let default_bytes = std::fs::read(&default_disk).expect("default disk");

        let flags = Flags {
            yes: true,
            vm: Some(String::from("other-vm")),
            ..Flags::default()
        };
        let outcome = execute(root, &["vm".to_owned(), "delete".to_owned()], &[], &flags);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["name"], "other-vm");
        assert!(
            !root.join("vms").join("other-vm").exists(),
            "target folder gone"
        );
        assert_eq!(
            std::fs::read(&default_disk).expect("default disk"),
            default_bytes,
            "default VM untouched"
        );
    }

    #[test]
    fn vm_force_stop_on_a_stopped_vm_fails() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        for path in [
            vec!["vm".to_owned(), "force-stop".to_owned()],
            vec!["vm".to_owned(), "stop".to_owned()],
        ] {
            let flags = if path[1] == "stop" {
                Flags {
                    force: true,
                    ..Flags::default()
                }
            } else {
                Flags::default()
            };
            let outcome = execute(root, &path, &[], &flags);
            assert_eq!(outcome.code, 1, "{}: {}", path.join(" "), outcome.human);
            assert_eq!(outcome.data["stopped"], false, "{}", outcome.human);
        }
    }

    /// `vm fullscreen` on a stopped VM fails cleanly (exit 1,
    /// `{fullscreen: false}`) instead of hunting for a window that
    /// cannot exist.
    #[test]
    fn vm_fullscreen_on_a_stopped_vm_fails_without_panicking() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["vm".to_owned(), "fullscreen".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["fullscreen"], false);
        assert_eq!(outcome.data["changed"], false);
        assert!(outcome.human.contains("not running"), "{}", outcome.human);
    }

    #[test]
    fn parses_vm_autoinstall_two_word_path_with_subcommand_arg() {
        // `vm autoinstall status --json --vm other-vm`: two-word path,
        // subcommand in args, flags anywhere.
        let (_, path, args, flags) = parse_cli(&[
            String::from("vm"),
            String::from("autoinstall"),
            String::from("status"),
            String::from("--json"),
            String::from("--vm=other-vm"),
        ]);
        assert_eq!(path, ["vm", "autoinstall"]);
        assert_eq!(args, ["status"]);
        assert!(flags.json);
        assert_eq!(flags.vm.as_deref(), Some("other-vm"));

        let (_, path, args, _) = parse_cli(&[
            String::from("--json"),
            String::from("vm"),
            String::from("--vm"),
            String::from("other-vm"),
            String::from("autoinstall"),
            String::from("preflight"),
        ]);
        assert_eq!(path, ["vm", "autoinstall"]);
        assert_eq!(args, ["preflight"]);
    }

    #[test]
    fn splits_resize_command_words_from_the_size() {
        let (_, path, args, _) = parse_cli(&[
            String::from("vm"),
            String::from("resize"),
            String::from("256G"),
        ]);
        assert_eq!(path, ["vm", "resize"]);
        assert_eq!(args, ["256G"]);

        let (_, path, args, _) = parse_cli(&[
            String::from("disk"),
            String::from("resize"),
            String::from("+64G"),
        ]);
        assert_eq!(path, ["disk", "resize"]);
        assert_eq!(args, ["+64G"]);
    }

    #[test]
    fn resize_without_a_size_is_a_usage_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        for path in [
            vec!["vm".to_owned(), "resize".to_owned()],
            vec!["disk".to_owned(), "resize".to_owned()],
        ] {
            let outcome = execute(directory.path(), &path, &[], &Flags::default());
            assert_eq!(outcome.code, 2, "{}: {}", path.join(" "), outcome.human);
            assert!(
                outcome.human.contains("requires a size"),
                "{}",
                outcome.human
            );
        }
    }

    #[test]
    fn resize_on_a_suspended_vm_is_an_operational_failure() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join("suspend.vmstate"), b"state").expect("vmstate");
        std::fs::write(ctl_dir.join("suspend.json"), b"{}").expect("meta");

        let outcome = execute(
            root,
            &["vm".to_owned(), "resize".to_owned()],
            &[String::from("256G")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert!(outcome.human.contains("suspended"), "{}", outcome.human);
    }

    // The running-VM refusal itself is covered by the GUI guard tests
    // (`liveness_override`): `qemu_process_is_alive` also matches the
    // process name, so no test process can stand in for QEMU here.

    /// A recorded engine, a dummy disk and a saved config, so `vm resize`
    /// resolves the bundled `qemu-img` path under the temp root. Returns
    /// the disk and the shim path: the resize tests inject the shim
    /// through the `resize_outcome_inner` resolver seam (production
    /// resolves `bin/qemu-img.exe` on Windows, which no script can
    /// occupy). Shim bodies are the dual-host pair `disk.rs` uses for
    /// its direct `resize_disk` tests, via the shared testkit writer.
    fn write_resize_fixture(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let vm_dir = root.join("vms").join(reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("engine.id"), "test-engine").expect("engine id");
        std::fs::write(
            vm_dir.join("vm.toml"),
            "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n\n\
             [keymap]\nctrl = \"meta\"\nalt = \"alt\"\nsuper = \"meta\"\n",
        )
        .expect("vm.toml");
        let engine = root.join("engines").join("test-engine");
        std::fs::create_dir_all(engine.join("bin")).expect("engine bin");
        std::fs::write(engine.join("manifest.json"), "{}").expect("manifest");
        let shim = reims_testkit::write_executable(
            &engine.join("bin"),
            "qemu-img",
            "@echo off\r\necho %*>>\"%~dp0argv.log\"\r\nif \"%1\"==\"resize\" goto resize\r\nset V=137438953472\r\nif exist \"%4.resize-size\" set /p V=<%4.resize-size\r\necho {\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":%V%,\"snapshots\":[]}\r\nexit /b 0\r\n:resize\r\necho 274877906944>\"%2.resize-size\"\r\necho resized\r\nexit /b 0\r\n",
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/argv.log\"\nif [ \"$1\" = \"resize\" ]; then printf '%s' \"274877906944\" > \"$2.resize-size\"; echo resized; exit 0; fi\nV=137438953472\nif [ -f \"$4.resize-size\" ]; then V=$(cat \"$4.resize-size\"); fi\nprintf '{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":%s,\"snapshots\":[]}\\n' \"$V\"\n",
        );
        let disk = vm_dir.join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        (disk, shim)
    }

    /// The full resize outcome over a fake `qemu-img`: canned 128 GiB
    /// info, the resize writes its sidecar, the re-info reads 256 GiB
    /// back. Dual-host through the `resize_outcome_inner` resolver
    /// seam: production resolves `bin/qemu-img.exe` on Windows, where
    /// no `.cmd` shim can occupy an `.exe` name for `CreateProcess`,
    /// so the resolver is pointed at the testkit shim instead (the
    /// import seam's pattern; `resize_disk` itself already took its
    /// tool path explicitly).
    #[test]
    fn fake_qemu_img_resize_grows_128_to_256_gib() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let (disk, shim) = write_resize_fixture(root);
        let resolver = |_root: &std::path::Path,
                        _engine_id: &str,
                        _tool_kind: reims_engine_mgr::Tool| { shim.clone() };

        let outcome =
            super::snapshot::resize_outcome_inner(root, &[String::from("256G")], &resolver);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["path"], disk.to_string_lossy().into_owned());
        assert_eq!(outcome.data["old_virtual_bytes"], 137_438_953_472_u64);
        assert_eq!(outcome.data["new_virtual_bytes"], 274_877_906_944_u64);
        assert_eq!(outcome.data["guest_expand_pending"], true);
        assert!(
            outcome.data["guest_expand_cmd"]
                .as_str()
                .expect("cmd")
                .contains("resizeContainer \"$S\" 0"),
            "{}",
            outcome.data["guest_expand_cmd"]
        );
        assert!(outcome.human.contains("Disk resized:"), "{}", outcome.human);
        assert!(outcome.human.contains("expand APFS"), "{}", outcome.human);

        let argv = std::fs::read_to_string(
            root.join("engines")
                .join("test-engine")
                .join("bin")
                .join("argv.log"),
        )
        .expect("argv log");
        // The Windows shim logs its arguments quoted (`resize "C:\…"`),
        // so compare against the log with the quoting stripped.
        let argv = argv.replace('"', "");
        assert!(
            argv.contains(&format!("resize {}", disk.to_string_lossy())),
            "resize must run on disk.qcow2: {argv}"
        );
        let vm_toml = std::fs::read_to_string(
            root.join("vms")
                .join(reims_engine_mgr::DEFAULT_VM)
                .join("vm.toml"),
        )
        .expect("vm.toml after resize");
        assert!(
            vm_toml.contains("disk_size_gib = 256"),
            "saved size follows the resize:\n{vm_toml}"
        );
        assert!(
            root.join("vms")
                .join(reims_engine_mgr::DEFAULT_VM)
                .join("disk-resize.json")
                .is_file(),
            "the pending marker is written beside the disk"
        );
    }

    #[test]
    fn resize_with_an_invalid_size_is_a_usage_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let (_disk, shim) = write_resize_fixture(root);
        let resolver = |_root: &std::path::Path,
                        _engine_id: &str,
                        _tool_kind: reims_engine_mgr::Tool| { shim.clone() };

        for size in ["abc", "64G", "128G"] {
            let outcome =
                super::snapshot::resize_outcome_inner(root, &[String::from(size)], &resolver);
            assert_eq!(outcome.code, 2, "{size}: {}", outcome.human);
        }
    }

    #[test]
    fn help_lists_the_vm_lifecycle_commands() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["help".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        for command in [
            "vm restart",
            "vm delete",
            "vm clone",
            "vm force-stop",
            "vm create",
            "vm import",
            "vm set",
        ] {
            assert!(outcome.human.contains(command), "{}", outcome.human);
            let commands = outcome.data["commands"]
                .as_array()
                .expect("help data carries a commands list");
            assert!(
                commands.iter().any(|entry| entry.as_str() == Some(command)),
                "{command} missing from {commands:?}"
            );
        }
    }

    #[test]
    fn diagnostics_export_writes_a_bundle_for_an_empty_root() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let outcome = execute(
            root,
            &["diagnostics".to_owned(), "export".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        let reports = root.join("reports");
        let bundles: Vec<_> = std::fs::read_dir(&reports)
            .expect("reports dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "zip"))
            .collect();
        assert_eq!(bundles.len(), 1, "one bundle in {reports:?}: {bundles:?}");
        assert!(
            std::fs::metadata(&bundles[0]).expect("bundle meta").len() > 0,
            "bundle must be non-empty"
        );

        // An explicit path argument is honored (parents created).
        let explicit = root.join("custom").join("bundle.zip");
        let outcome = execute(
            root,
            &["diagnostics".to_owned(), "export".to_owned()],
            &[explicit.to_string_lossy().into_owned()],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(
            outcome.data["path"],
            explicit.to_string_lossy().into_owned()
        );
        assert!(
            std::fs::metadata(&explicit).expect("explicit meta").len() > 0,
            "explicit bundle must exist and be non-empty"
        );
    }

    #[test]
    fn version_reports_the_recorded_engine() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let outcome = execute(root, &["version".to_owned()], &[], &Flags::default());
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.data["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(outcome.data["channel"], "master");
    }

    #[test]
    fn input_sugar_words_split_as_one_word_commands() {
        let (_, path, args, _) = parse_cli(&[String::from("key"), String::from("ctrl+alt+delete")]);
        assert_eq!(path, ["key"]);
        assert_eq!(args, ["ctrl+alt+delete"]);

        let (_, path, args, _) = parse_cli(&[
            String::from("type"),
            String::from("hello"),
            String::from("world"),
        ]);
        assert_eq!(path, ["type"]);
        assert_eq!(args, ["hello", "world"]);

        let (_, path, args, _) = parse_cli(&[
            String::from("click"),
            String::from("10"),
            String::from("20"),
        ]);
        assert_eq!(path, ["click"]);
        assert_eq!(args, ["10", "20"]);
    }

    #[test]
    fn type_maps_characters_to_key_chords() {
        let commands = type_commands("aB1 !").expect("mappable text");
        assert_eq!(commands.len(), 5);
        for command in &commands {
            assert_eq!(
                command["arguments"]["hold-time"], 100,
                "typed keys hold like key chords so guest polling cannot drop them"
            );
        }
        let keys = |index: usize| -> Vec<String> {
            commands[index]["arguments"]["keys"]
                .as_array()
                .expect("keys")
                .iter()
                .map(|key| key["data"].as_str().expect("qcode").to_owned())
                .collect()
        };
        assert_eq!(keys(0), ["a"]);
        assert_eq!(keys(1), ["shift", "b"]);
        assert_eq!(keys(2), ["1"]);
        assert_eq!(keys(3), ["spc"]);
        assert_eq!(keys(4), ["shift", "1"]);
        let error = type_commands("ok€").expect_err("unmappable character");
        assert!(error.contains('€'), "{error}");
    }

    #[test]
    fn key_chord_parses_aliases_and_rejects_empty_parts() {
        let raw = KeymapConfig::raw();
        let mac = KeymapConfig::macos();
        let keys_of = |chord: &str, keymap: &KeymapConfig| -> Vec<String> {
            let command = key_chord_command(chord, keymap).expect("chord");
            assert_eq!(
                command["arguments"]["hold-time"], 100,
                "key chords hold like the guest-setup typer's"
            );
            command["arguments"]["keys"]
                .as_array()
                .expect("keys")
                .iter()
                .map(|key| key["data"].as_str().expect("qcode").to_owned())
                .collect()
        };
        assert_eq!(keys_of("ctrl+enter", &raw), ["ctrl", "ret"]);
        // Every spelling of the host's Cmd key reaches the guest as meta_l
        // under the raw keymap; QEMU has no bare "meta" qcode.
        for spelling in ["cmd+c", "meta+c", "command+c", "super+c", "win+c"] {
            assert_eq!(keys_of(spelling, &raw), ["meta_l", "c"], "{spelling}");
        }
        assert_eq!(keys_of("option+c", &raw), ["alt", "c"]);
        assert_eq!(keys_of("CTRL+C", &raw), ["ctrl", "c"]);
        assert_eq!(keys_of("ctrl + c", &raw), ["ctrl", "c"]);
        // Raw keeps the historical payload byte-identical.
        assert_eq!(keys_of("ctrl+alt+delete", &raw), ["ctrl", "alt", "delete"]);
        // The macOS preset sends the host Ctrl as the guest's Cmd.
        assert_eq!(keys_of("ctrl+c", &mac), ["meta_l", "c"]);
        assert_eq!(
            keys_of("ctrl+alt+delete", &mac),
            ["meta_l", "alt", "delete"]
        );
        assert!(key_chord_command("ctrl++alt", &raw).is_err());
    }

    #[test]
    fn parses_keymap_flag_and_rejects_bad_values() {
        let (_, path, args, flags) = parse_cli(&[
            String::from("--keymap"),
            String::from("mac"),
            String::from("key"),
            String::from("ctrl+c"),
        ]);
        assert_eq!(path, ["key"]);
        assert_eq!(args, ["ctrl+c"]);
        assert_eq!(flags.keymap, Some(KeymapConfig::macos()));
        assert!(!flags.keymap_invalid);

        let (_, _, _, flags) = parse_cli(&[
            String::from("key"),
            String::from("--keymap=bogus"),
            String::from("ctrl+c"),
        ]);
        assert_eq!(flags.keymap, None);
        assert!(flags.keymap_invalid);

        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["key".to_owned()],
            &[String::from("ctrl+c")],
            &flags,
        );
        assert_eq!(outcome.code, 2);
        assert!(outcome.human.contains("--keymap"), "{}", outcome.human);
    }

    #[test]
    fn pointer_commands_separate_move_press_and_release() {
        let click = pointer_commands(10, 20, true);
        assert_eq!(click.len(), 3);
        let move_events = click[0]["arguments"]["events"].as_array().expect("events");
        assert_eq!(move_events.len(), 2);
        assert_eq!(move_events[0]["data"]["axis"], "x");
        assert_eq!(move_events[1]["data"]["value"], 20);
        assert_eq!(click[1]["arguments"]["events"][0]["data"]["down"], true);
        assert_eq!(click[2]["arguments"]["events"][0]["data"]["down"], false);
        assert_eq!(pointer_commands(10, 20, false).len(), 1);
    }

    #[test]
    fn drag_commands_press_move_and_release_between_the_points() {
        let commands = drag_commands(0, 0, 100, 50);
        // move, press, 16 interpolated moves, release
        assert_eq!(commands.len(), 19);
        assert_eq!(commands[1]["arguments"]["events"][0]["data"]["down"], true);
        assert_eq!(
            commands[18]["arguments"]["events"][0]["data"]["down"],
            false
        );
        let last_move = &commands[17]["arguments"]["events"];
        assert_eq!(last_move[0]["data"]["value"], 100);
        assert_eq!(last_move[1]["data"]["value"], 50);
        let mid_move = &commands[9]["arguments"]["events"];
        assert_eq!(mid_move[0]["data"]["value"], 50);
        assert_eq!(mid_move[1]["data"]["value"], 25);
    }

    #[test]
    fn key_without_chord_is_a_usage_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = execute(
            directory.path(),
            &["key".to_owned()],
            &[],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 2);
    }

    /// Regression `local/069`: a `cmd+c` chord (and a `ctrl+c` under a
    /// macOS keymap saved in `vm.toml`) reaches the fake QMP peer as
    /// exactly `send-key [meta_l, c]` with the 100 ms hold, instead of
    /// the bare `cmd`/`ctrl` spellings QEMU rejects or sends as Ctrl.
    #[test]
    fn fake_qmp_cmd_chord_sends_meta_l_with_hold_time() {
        let _session_lock = crate::qmp::lock_for_test();

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).expect("socket dir");
        }
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        // One cached session normally carries both `key` invocations
        // below; the fake nevertheless accepts successive connections
        // (like QEMU) so a cached session dropped and redialed between
        // invocations — parallel tests invalidate the shared session —
        // still reaches the same handler instead of a refused connect.
        // The handler records every send-key frame in the captured list
        // (the serve loop appends each request before calling it) and
        // replies success to each.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            crate::qmp::serve_fake_qmp_listener(listener, &server_stop, |request, _captured| {
                assert!(
                    matches!(
                        request["execute"].as_str(),
                        Some("send-key" | "qmp_capabilities" | "query-status")
                    ),
                    "unexpected command: {request}"
                );
                if request["execute"] == "send-key" {
                    crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
                } else {
                    crate::qmp::FakeAction::AutoReply
                }
            })
        });

        let outcome = execute(
            root,
            &["key".to_owned()],
            &[String::from("cmd+c")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);

        // The macOS preset saved with the VM turns a later ctrl+c into
        // the same Cmd+C on the wire, with no flag on the command line.
        let vm_dir = root.join("vms").join(reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(
            vm_dir.join("vm.toml"),
            "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
             disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
             audio = true\nverbose = false\nhidpi = \"1x\"\n\
             mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
             [resolution]\nwidth = 1920\nheight = 1080\n\n\
             [keymap]\nctrl = \"meta\"\nalt = \"alt\"\nsuper = \"meta\"\n",
        )
        .expect("vm.toml");
        let outcome = execute(
            root,
            &["key".to_owned()],
            &[String::from("ctrl+c")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);

        // Hang up the cached session, then stop the fake's accept loop
        // with a wake connection so its thread can be joined.
        crate::qmp::invalidate_qmp_session();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::qmp::wake_fake_qmp_listener(&socket).expect("wake fake qmp listener");
        let (all_requests, _connections) = server.join().expect("fake qmp server");
        let captured: Vec<serde_json::Value> = all_requests
            .into_iter()
            .filter(|request| request["execute"] == "send-key")
            .collect();
        assert_eq!(captured.len(), 2, "{captured:?}");
        for request in captured.iter() {
            let keys: Vec<&str> = request["arguments"]["keys"]
                .as_array()
                .expect("keys")
                .iter()
                .map(|key| key["data"].as_str().expect("qcode"))
                .collect();
            assert_eq!(keys, ["meta_l", "c"], "{request}");
            assert_eq!(request["arguments"]["hold-time"], 100, "{request}");
        }
        let _ = std::fs::remove_file(&socket);
    }

    /// A raw `qmp` error reply exits 1 with the reply kept as `data`,
    /// while a `return` reply (even one carrying a nested `error`) exits 0.
    #[test]
    fn fake_qmp_raw_qmp_error_reply_exits_1_with_raw_data() {
        let _session_lock = crate::qmp::lock_for_test();

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).expect("socket dir");
        }
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        // The fake accepts successive connections (like QEMU) so the
        // three round-trips below still land when a parallel test drops
        // the shared cached session and the next `execute` redials.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            crate::qmp::serve_fake_qmp_listener(listener, &server_stop, |request, _captured| {
                match request["execute"].as_str() {
                    Some("qmp_capabilities" | "query-status") => crate::qmp::FakeAction::AutoReply,
                    _ => match request["arguments"]["case"].as_str() {
                        Some("error") => crate::qmp::FakeAction::Reply(
                            serde_json::json!({"error": {"class": "GenericError", "desc": "boom"}}),
                        ),
                        Some("nested") => crate::qmp::FakeAction::Reply(
                            serde_json::json!({"return": {"error": {"desc": "inner"}}}),
                        ),
                        _ => crate::qmp::FakeAction::Reply(
                            serde_json::json!({"return": {"status": "running"}}),
                        ),
                    },
                }
            })
        });

        let error_reply = serde_json::json!({"error": {"class": "GenericError", "desc": "boom"}});
        let outcome = execute(
            root,
            &["qmp".to_owned()],
            &[String::from(
                "{\"execute\":\"query-version\",\"arguments\":{\"case\":\"error\"}}",
            )],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data, error_reply);
        assert!(outcome.human.contains("QMP error:"), "{}", outcome.human);

        let return_reply = serde_json::json!({"return": {"status": "running"}});
        let outcome = execute(
            root,
            &["qmp".to_owned()],
            &[String::from(
                "{\"execute\":\"query-version\",\"arguments\":{\"case\":\"return\"}}",
            )],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data, return_reply);

        let nested_reply = serde_json::json!({"return": {"error": {"desc": "inner"}}});
        let outcome = execute(
            root,
            &["qmp".to_owned()],
            &[String::from(
                "{\"execute\":\"query-version\",\"arguments\":{\"case\":\"nested\"}}",
            )],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data, nested_reply);

        crate::qmp::invalidate_qmp_session();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::qmp::wake_fake_qmp_listener(&socket).expect("wake fake qmp listener");
        let _ = server.join().expect("fake qmp server");
        let _ = std::fs::remove_file(&socket);
    }

    /// `type hello` sends exactly one send-key frame per character, in
    /// order, over a single accepted QMP connection.
    #[test]
    fn fake_qmp_type_sends_each_character_once_on_one_connection() {
        let _session_lock = crate::qmp::lock_for_test();

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).expect("socket dir");
        }
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        // The fake accepts successive connections (like QEMU), but the
        // typed run below must still arrive over a single one; the
        // served-connection count from the accept loop is asserted below.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            crate::qmp::serve_fake_qmp_listener(listener, &server_stop, |request, _captured| {
                assert!(
                    matches!(
                        request["execute"].as_str(),
                        Some("send-key" | "qmp_capabilities" | "query-status")
                    ),
                    "unexpected command: {request}"
                );
                if request["execute"] == "send-key" {
                    crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
                } else {
                    crate::qmp::FakeAction::AutoReply
                }
            })
        });

        let outcome = execute(
            root,
            &["type".to_owned()],
            &[String::from("hello")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["chars_sent"], 5);

        crate::qmp::invalidate_qmp_session();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::qmp::wake_fake_qmp_listener(&socket).expect("wake fake qmp listener");
        let (all_requests, connections) = server.join().expect("fake qmp server");
        assert_eq!(connections, 1, "the typed run used a single QMP connection");
        let captured: Vec<serde_json::Value> = all_requests
            .into_iter()
            .filter(|request| request["execute"] == "send-key")
            .collect();
        assert_eq!(captured.len(), 5, "{captured:?}");
        let keys: Vec<String> = captured
            .iter()
            .map(|request| {
                let frames = request["arguments"]["keys"].as_array().expect("keys");
                assert_eq!(frames.len(), 1, "{request}");
                assert_eq!(request["arguments"]["hold-time"], 100, "{request}");
                frames[0]["data"].as_str().expect("qcode").to_owned()
            })
            .collect();
        assert_eq!(keys, ["h", "e", "l", "l", "o"]);
        let _ = std::fs::remove_file(&socket);
    }

    /// One started fake QMP peer: socket path, stop flag, server thread.
    type FakeQmpPeer = (
        PathBuf,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<(Vec<serde_json::Value>, usize)>,
    );

    /// Starts a fake QMP peer for `vm` on the socket the production
    /// code dials for that VM, accepting successive connections like
    /// QEMU. Returns the socket path, the stop flag and the server
    /// thread (which yields every captured request).
    fn start_fake_qmp_for<F>(root: &std::path::Path, vm: &str, handler: F) -> FakeQmpPeer
    where
        F: FnMut(&serde_json::Value, &mut Vec<serde_json::Value>) -> crate::qmp::FakeAction
            + Send
            + 'static,
    {
        let socket = crate::actions::ctl::qmp_socket_path(root, vm);
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).expect("socket parent dir");
        }
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            crate::qmp::serve_fake_qmp_listener(listener, &server_stop, handler)
        });
        (socket, stop, server)
    }

    /// Stops a fake_QMP peer started by [`start_fake_qmp_for`] and
    /// returns the requests it captured (session commands included —
    /// callers filter by `execute` themselves).
    fn stop_fake_qmp_for(
        socket: &std::path::Path,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        server: std::thread::JoinHandle<(Vec<serde_json::Value>, usize)>,
    ) -> Vec<serde_json::Value> {
        crate::qmp::invalidate_qmp_session();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::qmp::wake_fake_qmp_listener(socket).expect("wake fake qmp listener");
        let (captured, _connections) = server.join().expect("fake qmp server");
        let _ = std::fs::remove_file(socket);
        captured
    }

    /// Two VM folders whose saved keymaps differ (default raw, other
    /// macOS), for the per-VM QMP parity tests.
    fn write_two_vm_keymap_fixture(root: &std::path::Path) {
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        for (name, keymap) in [
            (
                reims_engine_mgr::DEFAULT_VM,
                reims_core::prelude::KeymapConfig::raw(),
            ),
            ("other-vm", reims_core::prelude::KeymapConfig::macos()),
        ] {
            let vm_dir = root.join("vms").join(name);
            std::fs::create_dir_all(&vm_dir).expect("vm dir");
            let mut config = reims_core::prelude::VmConfig::new(name);
            config.keymap = keymap;
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("vm.toml");
        }
    }

    fn input_fake_handler(
        request: &serde_json::Value,
        _captured: &mut Vec<serde_json::Value>,
    ) -> crate::qmp::FakeAction {
        match request["execute"].as_str() {
            Some("send-key" | "input-send-event") => {
                crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
            }
            _ => crate::qmp::FakeAction::AutoReply,
        }
    }

    fn keys_of(request: &serde_json::Value) -> Vec<String> {
        request["arguments"]["keys"]
            .as_array()
            .expect("keys")
            .iter()
            .map(|frame| frame["data"].as_str().expect("qcode").to_owned())
            .collect()
    }

    /// Per-VM parity over two fake QMP sockets: `key`/`type`/`click`
    /// for `other-vm` hit only that VM's socket, and the keymap comes
    /// from that VM's own `vm.toml` (other-vm's macOS preset turns
    /// ctrl+c into Cmd+C; the default VM's raw keymap keeps ctrl+c).
    #[test]
    fn fake_qmp_inputs_hit_only_the_target_vms_socket_and_keymap() {
        let _session_lock = crate::qmp::lock_for_test();

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_two_vm_keymap_fixture(root);
        let (default_socket, default_stop, default_server) =
            start_fake_qmp_for(root, reims_engine_mgr::DEFAULT_VM, input_fake_handler);
        let (other_socket, other_stop, other_server) =
            start_fake_qmp_for(root, "other-vm", input_fake_handler);

        // key on the default VM: raw keymap, ctrl stays ctrl.
        let outcome = execute(
            root,
            &["key".to_owned()],
            &[String::from("ctrl+c")],
            &Flags::default(),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);

        let other_flags = Flags {
            vm: Some(String::from("other-vm")),
            ..Flags::default()
        };

        // key on other-vm: its saved macOS keymap turns ctrl into meta.
        let outcome = execute(
            root,
            &["key".to_owned()],
            &[String::from("ctrl+c")],
            &other_flags,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);

        // type and click on other-vm.
        let outcome = execute(
            root,
            &["type".to_owned()],
            &[String::from("hi")],
            &other_flags,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        let outcome = execute(
            root,
            &["click".to_owned()],
            &[String::from("10"), String::from("20")],
            &other_flags,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);

        let default_captured = stop_fake_qmp_for(&default_socket, &default_stop, default_server);
        let other_captured = stop_fake_qmp_for(&other_socket, &other_stop, other_server);

        let only = |captured: &[serde_json::Value], execute: &str| -> Vec<serde_json::Value> {
            captured
                .iter()
                .filter(|request| request["execute"] == execute)
                .cloned()
                .collect()
        };

        // Default socket: exactly its own one raw ctrl+c, nothing else.
        let default_keys = only(&default_captured, "send-key");
        assert_eq!(default_keys.len(), 1, "{default_keys:?}");
        assert_eq!(keys_of(&default_keys[0]), ["ctrl", "c"]);
        assert!(
            only(&default_captured, "input-send-event").is_empty(),
            "no pointer command may leak to the default VM"
        );

        // Other socket: its own meta+c, the typed h/i, and the click's
        // three input-send-event frames — and nothing from the default.
        let other_keys = only(&other_captured, "send-key");
        assert_eq!(other_keys.len(), 3, "{other_keys:?}");
        assert_eq!(keys_of(&other_keys[0]), ["meta_l", "c"]);
        assert_eq!(keys_of(&other_keys[1]), ["h"]);
        assert_eq!(keys_of(&other_keys[2]), ["i"]);
        assert_eq!(only(&other_captured, "input-send-event").len(), 3);
    }

    /// `shot` for a non-default VM captures through that VM's QMP
    /// socket (and only that socket), writing that VM's frame.
    #[test]
    fn fake_qmp_shot_for_other_vm_writes_that_vms_frame() {
        let _session_lock = crate::qmp::lock_for_test();

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_two_vm_keymap_fixture(root);

        // Distinct PPM frames: default 1x1 red, other 2x1 green/blue.
        let default_ppm = b"P6\n1 1\n255\n\xff\x00\x00".to_vec();
        let other_ppm = b"P6\n2 1\n255\n\x00\xff\x00\x00\x00\xff".to_vec();
        let screendump_handler = |ppm: Vec<u8>| {
            move |request: &serde_json::Value, _captured: &mut Vec<serde_json::Value>| match request
                ["execute"]
                .as_str()
            {
                Some("screendump") => {
                    let filename = request["arguments"]["filename"]
                        .as_str()
                        .expect("screendump filename");
                    // A real reims-ctl start creates the VM's ctl
                    // directory; the fixture only has vms/<name>, so
                    // the handler creates the dump's parent itself.
                    if let Some(parent) = std::path::Path::new(filename).parent() {
                        std::fs::create_dir_all(parent).expect("dump parent dir");
                    }
                    std::fs::write(filename, &ppm).expect("write fake dump");
                    crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
                }
                _ => crate::qmp::FakeAction::AutoReply,
            }
        };
        let (default_socket, default_stop, default_server) = start_fake_qmp_for(
            root,
            reims_engine_mgr::DEFAULT_VM,
            screendump_handler(default_ppm),
        );
        let (other_socket, other_stop, other_server) =
            start_fake_qmp_for(root, "other-vm", screendump_handler(other_ppm));

        let out = root.join("other-shot.png");
        let flags = Flags {
            vm: Some(String::from("other-vm")),
            ..Flags::default()
        };
        let outcome = execute(
            root,
            &["shot".to_owned()],
            &[out.to_string_lossy().into_owned()],
            &flags,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["width"], 2);
        assert_eq!(outcome.data["height"], 1);

        let default_captured = stop_fake_qmp_for(&default_socket, &default_stop, default_server);
        let other_captured = stop_fake_qmp_for(&other_socket, &other_stop, other_server);
        let dumps = |captured: &[serde_json::Value]| {
            captured
                .iter()
                .filter(|request| request["execute"] == "screendump")
                .count()
        };
        assert_eq!(dumps(&default_captured), 0, "default VM must not be shot");
        assert_eq!(dumps(&other_captured), 1, "other VM shot exactly once");

        // The written PNG is other-vm's 2x1 frame, pixel for pixel.
        let bytes = std::fs::read(&out).expect("shot png");
        assert_eq!(bytes[0..8], [137, 80, 78, 71, 13, 10, 26, 10], "PNG magic");
        let decoded = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .expect("png format")
            .decode()
            .expect("decode shot")
            .to_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (2, 1));
        assert_eq!(decoded.get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }
}
