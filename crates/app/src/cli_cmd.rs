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

use reims_core::prelude::{Channel, Settings as StudioSettings, VmConfig, load_toml};

mod app;
mod autoinstall;
mod capture;
mod create;
mod datamigrate;
mod doctor;
mod export;
mod guest;
mod host_integration;
mod input;
pub(crate) mod options;
mod provision;
mod runtime;
mod snapshot;
pub(crate) mod stream;
mod vm;
mod windows;

pub(crate) use input::{pointer_commands, release_all_local};
pub(crate) use options::CommandOptions;

/// Flags shared by every command.
///
/// The per-command options live in the single [`CommandOptions`] value (one
/// variant per option group, [`CommandOptions::None`] by default), so a new
/// option flag cannot be silently dropped by the parser, the pipe request or
/// a consumer.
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
    /// Explicit `--vm=<name>` target for the per-VM commands; `None` means
    /// the default VM, so existing scripts are unaffected.
    pub vm: Option<String>,
    /// `--vm` carried a value that is not a safe single path component.
    pub vm_invalid: bool,
    /// The option group of the command being run (see [`CommandOptions`]).
    pub options: CommandOptions,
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
    let outcome = dispatch_for_cli(&root, &path, &args, &flags);
    // A served command carries the instance's human rendering; a command
    // with nothing to print (or an old instance that sent none) stays
    // empty and maps back to `None`. `--json` ignores the human either way.
    let human = (!outcome.human.is_empty()).then_some(outcome.human.as_str());
    print_outcome(&flags, outcome.data.clone(), human);
    outcome.code
}

/// Dispatches one already-parsed command: pipe-first against the running
/// GUI instance when one answers, in-process otherwise.
///
/// `vm list` is a purely local inventory scan, `vm clone` creates new
/// folders, `data migrate` copies the root this process resolved, and
/// `host integration` reads the host-mutation manifest of that root —
/// those execute in-process through the same executor. Every other
/// command, including a non-default `--vm` target (pipe protocol v2
/// carries the VM name), prefers the running instance. A
/// reached-but-silent instance is a failure *without* a local re-run:
/// the instance may still be executing the command, and a second run
/// would open a second QMP session against the same VM.
/// Builds the pipe request for one command from the caller's flags.
///
/// The destructuring has no `..` on purpose: a new flag fails to compile
/// here until it is either carried in [`crate::pipe_proto::Request`] or
/// explicitly listed as local-only, so the pipe can never silently drop it.
fn request_for(path: &[String], args: &[String], flags: &Flags) -> crate::pipe_proto::Request {
    let Flags {
        json,
        yes,
        force,
        keep_files,
        vm,
        // `--vm` is validated before this point; the request carries the name.
        vm_invalid: _,
        options,
    } = flags;
    let mut request = crate::pipe_proto::Request::new(&path_strs(path), args.to_vec(), *json, *yes);
    request.force = *force;
    request.keep_files = *keep_files;
    request.vm = vm.clone();
    request.options = options.clone();
    request
}

/// Rebuilds the executor's flags from a pipe request.
///
/// Like [`request_for`], the destructuring is exhaustive: a request field
/// added without a flag (or the reverse) fails to compile.
pub(crate) fn flags_from_request(request: &crate::pipe_proto::Request) -> Flags {
    let crate::pipe_proto::Request {
        v: _,
        id: _,
        cmd: _,
        args: _,
        json,
        yes,
        force,
        keep_files,
        vm,
        options,
        target: _,
    } = request;
    Flags {
        json: *json,
        yes: *yes,
        force: *force,
        keep_files: *keep_files,
        vm: vm.clone(),
        vm_invalid: false,
        options: options.clone(),
    }
}

pub(crate) fn dispatch(root: &Path, path: &[String], args: &[String], flags: &Flags) -> CmdOutcome {
    // MCP and other programmatic callers read `CmdOutcome::human` as the
    // tool text, so a served reply must not change it: only the `--cli`
    // client opts into the instance's rendering (`dispatch_for_cli`).
    dispatch_with(root, path, args, flags, false)
}

/// [`dispatch`] for the `--cli` client: a served success keeps the
/// instance's human rendering, which [`print_outcome`] prints in text
/// mode (and ignores under `--json`).
pub(crate) fn dispatch_for_cli(
    root: &Path,
    path: &[String],
    args: &[String],
    flags: &Flags,
) -> CmdOutcome {
    dispatch_with(root, path, args, flags, true)
}

fn dispatch_with(
    root: &Path,
    path: &[String],
    args: &[String],
    flags: &Flags,
    surface_pipe_human: bool,
) -> CmdOutcome {
    // An unparseable option value or two conflicting option groups is a
    // usage error before anything runs or is sent to the running instance.
    if let Some(message) = flags.options.usage_error() {
        return CmdOutcome::usage(message);
    }
    if flags.vm_invalid {
        return CmdOutcome::usage("--vm requires a VM folder name (a safe single path component)");
    }
    // Resolve a relative installer argument against the caller's working
    // directory before it is handed to the pipe: the GUI's cwd differs.
    let normalized_args: Vec<String>;
    let args = if path == ["app", "install"] && args.len() == 1 {
        normalized_args = vec![crate::app_integration::absolutize_install_path(&args[0])];
        normalized_args.as_slice()
    } else {
        args
    };
    let local_only = routes_locally(path, args);
    // A live GUI instance owns the VM lifecycle state; ask it first so
    // status/start/stop/suspend agree with the window the user sees.
    let request = request_for(path, args, flags);
    if !local_only {
        match crate::pipe_proto::try_request(root, &request) {
            crate::pipe_proto::PipeAttempt::Answered(response) => {
                if response.ok {
                    // The reply's data is the command's payload either
                    // way; its human rendering is the same text the local
                    // executor would print. An older instance sends none,
                    // which keeps the historical "print nothing" fallback.
                    let human = if surface_pipe_human {
                        response.human.unwrap_or_default()
                    } else {
                        String::new()
                    };
                    return CmdOutcome::ok(response.data.unwrap_or(Value::Null), human);
                }
                let message = response
                    .error
                    .clone()
                    .unwrap_or_else(|| String::from("command failed"));
                // Keep the structured fail data (e.g. `running: true`) when the
                // instance sent it; the bare error is the fallback.
                let code = served_failure_code(&response);
                let data = response
                    .data
                    .unwrap_or_else(|| json!({ "error": message.clone() }));
                return CmdOutcome {
                    code,
                    data,
                    human: message,
                };
            }
            crate::pipe_proto::PipeAttempt::Failed(reason) => {
                return CmdOutcome::fail(unanswered_instance_message(&reason));
            }
            crate::pipe_proto::PipeAttempt::NoInstance => {}
        }
    }
    // Older portable roots have one flat `guest-tools/` payload carrying the
    // active VM's conf. Seed every VM's own payload before port resolution or
    // any listener binds; idempotent and a no-op once migrated.
    if let Err(error) = crate::bridge::migrate::migrate_flat_guest_tools(root) {
        log_bridge_migration(root, &error);
    }
    let mut outcome = execute(root, path, args, flags);
    reconcile_headless_bridge(root, path, args, flags, &mut outcome);
    outcome
}

fn log_bridge_migration(root: &Path, error: &str) {
    let path = root.join("bridge-daemon.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write as _;
        let _ = writeln!(file, "guest-tools migration: {error}");
    }
}

/// One bridge-daemon action implied by a local CLI command's successful outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BridgeAction {
    Ensure(String),
    Stop(String),
}

/// Pure resolution of the daemon action for a local command, so the command
/// table can be unit-tested without spawning anything.
pub(crate) fn bridge_action(
    path: &[String],
    data: &Value,
    flags: &Flags,
    args: &[String],
) -> Option<BridgeAction> {
    let name_from = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let target = || {
        name_from("name")
            .map(str::to_owned)
            .or_else(|| flags.vm.clone())
            .or_else(|| args.iter().find(|arg| !arg.starts_with('-')).cloned())
    };
    match (
        path.first().map(String::as_str),
        path.get(1).map(String::as_str),
    ) {
        (_, Some("start" | "restart" | "resume" | "create" | "import"))
            if data.get("started").and_then(Value::as_bool) == Some(true) =>
        {
            target().map(BridgeAction::Ensure)
        }
        (_, Some("stop" | "force-stop" | "delete" | "suspend")) => target().map(BridgeAction::Stop),
        _ => None,
    }
}

/// Starts or stops the detached per-VM bridge daemon after a local command.
/// Best-effort: a failure is surfaced in `bridge_error` (or `bridge_stop_error`)
/// without turning the already-successful VM command into a failure.
fn reconcile_headless_bridge(
    root: &Path,
    path: &[String],
    args: &[String],
    flags: &Flags,
    outcome: &mut CmdOutcome,
) {
    if outcome.code != 0 {
        return;
    }
    let Some(action) = bridge_action(path, &outcome.data, flags, args) else {
        return;
    };
    let result = match action {
        BridgeAction::Ensure(name) => {
            let port = crate::settings::bridge_port_for(root, &name);
            let result = crate::bridge::service::ensure_for_vm(root, &name, port);
            if result.is_ok()
                && let Some(map) = outcome.data.as_object_mut()
            {
                map.insert(String::from("bridge_started"), json!(true));
                map.insert(String::from("bridge_port"), json!(port));
            }
            result.map(|_| ())
        }
        BridgeAction::Stop(name) => {
            crate::bridge::service::stop_for_vm(root, &name);
            return;
        }
    };
    if let Err(error) = result
        && let Some(map) = outcome.data.as_object_mut()
    {
        map.insert(String::from("bridge_error"), json!(error));
    }
}

/// Whether a command must execute in-process instead of piping to
/// the running GUI instance: pure local inventory (`vm list`), a
/// folder-creating clone, `data migrate` (it copies the root this
/// process resolved — piping it would migrate the instance's folder,
/// not the `--portable` one named here), and `host integration` (it
/// reads and cleans the host-mutation manifest of that same root). A
/// non-default `--vm` target is *not* local-only anymore: pipe protocol
/// v2 carries the VM name to the instance, which re-validates and
/// executes it there.
fn is_local_only(path: &[String]) -> bool {
    path == ["vm", "list"]
        || path == ["vm", "clone"]
        || path == ["data", "migrate"]
        || path == ["host", "integration"]
        || path == ["app", "list"]
        || path == ["windows", "list"]
}

/// [`is_local_only`] plus the argument-dependent local case: `vm provision
/// --password-stdin` reads the *caller's* stdin, while the running
/// instance's stdin is the GUI's (empty, or a worker blocked forever), so
/// the password must be resolved in this process.
fn routes_locally(path: &[String], args: &[String]) -> bool {
    is_local_only(path)
        || (path == ["vm", "provision"] && provision::reads_password_from_stdin(args))
}

/// Exit code of a served failure: the instance's reported code (a usage
/// error stays 2 across the pipe), `1` when an older instance sent none or
/// sent a nonsensical 0 for a failed reply.
fn served_failure_code(response: &crate::pipe_proto::Response) -> i32 {
    response.code.filter(|code| *code != 0).unwrap_or(1)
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

/// The text one outcome prints: pretty JSON under `--json` (the human
/// rendering is ignored there, keeping JSON output byte-identical), else
/// the human rendering when there is one, else nothing.
fn render_outcome(flags: &Flags, data: &Value, human: Option<&str>) -> Option<String> {
    if flags.json {
        Some(serde_json::to_string_pretty(data).unwrap_or_else(|_| String::from("null")))
    } else {
        human.map(str::to_owned)
    }
}

fn print_outcome(flags: &Flags, data: Value, human: Option<&str>) {
    if let Some(text) = render_outcome(flags, &data, human) {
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
/// `--extended-l2`/`--no-extended-l2`, `--compress`, `--keymap <raw|mac>` and
/// `--channel <stable|alpha|dev>` are accepted anywhere; everything else is
/// positional: command words first, then the trailing arguments for the
/// command (see [`split_command`]).
///
/// The per-command flags build one [`CommandOptions`] group: flags of the
/// same group combine (last one wins inside the group), while flags of two
/// *different* groups on one command line become
/// [`CommandOptions::Conflict`] — a usage error naming both instead of a
/// silent last-group-wins. An unparseable `--keymap`/`--channel` value (or a
/// missing one) marks its group invalid instead of failing here, so the
/// caller can answer with the same usage error for both entry points.
pub(crate) fn parse_cli(arguments: &[String]) -> (PathBuf, Vec<String>, Vec<String>, Flags) {
    let mut root: Option<PathBuf> = None;
    let mut flags = Flags::default();
    let mut options = options::OptionsBuilder::default();
    let mut path: Vec<String> = Vec::new();
    let mut iter = arguments.iter().peekable();
    while let Some(arg) = iter.next() {
        // `--flag=value` strips exactly its own prefix. `trim_start_matches`
        // would strip repeated prefixes too (`--channel=--channel=alpha`
        // became `alpha`), silently unwrapping a value the user never wrote.
        if let Some(value) = arg.strip_prefix("--keymap=") {
            options.keymap(Some(value));
        } else if let Some(value) = arg.strip_prefix("--channel=") {
            options.channel(Some(value));
        } else if let Some(value) = arg.strip_prefix("--vm=") {
            apply_vm(&mut flags, value);
        } else if let Some(value) = arg.strip_prefix("--portable=") {
            root = Some(PathBuf::from(value));
        } else {
            match arg.as_str() {
                "--json" => flags.json = true,
                "--yes" | "-y" => flags.yes = true,
                "--force" => flags.force = true,
                "--keep-files" => flags.keep_files = true,
                "--check" => {
                    if let Some(migrate) = options.data_migrate("--check") {
                        migrate.check = true;
                    }
                }
                "--skip-cache" => {
                    if let Some(migrate) = options.data_migrate("--skip-cache") {
                        migrate.skip_cache = true;
                    }
                }
                "--delete-old" => {
                    if let Some(migrate) = options.data_migrate("--delete-old") {
                        migrate.delete_old = true;
                    }
                }
                "--repair-only" => {
                    if let Some(migrate) = options.data_migrate("--repair-only") {
                        migrate.repair_only = true;
                    }
                }
                "--extended-l2" => options.extended_l2(true),
                "--no-extended-l2" => options.extended_l2(false),
                "--compress" => options.compress(),
                "--keymap" => options.keymap(iter.next().map(String::as_str)),
                "--channel" => options.channel(iter.next().map(String::as_str)),
                "--vm" => match iter.next() {
                    Some(value) => apply_vm(&mut flags, value),
                    None => flags.vm_invalid = true,
                },
                "--portable" => {
                    if let Some(value) = iter.next() {
                        root = Some(PathBuf::from(value));
                    }
                }
                other => path.push(other.to_owned()),
            }
        }
    }
    flags.options = options.finish();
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
            | "guest"
            | "stream"
            | "app"
            | "windows"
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
            | "key-down"
            | "key-up"
            | "button-down"
            | "button-up"
            | "release"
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
    execute_with(root, path, args, flags, false)
}

/// [`execute`] for a request served by the running GUI instance: commands
/// that need the live session (a `stream start` VM launch) may run here,
/// while a direct invocation refuses them.
pub(crate) fn execute_served(
    root: &Path,
    path: &[String],
    args: &[String],
    flags: &Flags,
) -> CmdOutcome {
    execute_with(root, path, args, flags, true)
}

fn execute_with(
    root: &Path,
    path: &[String],
    args: &[String],
    flags: &Flags,
    served: bool,
) -> CmdOutcome {
    if let Some(message) = flags.options.usage_error() {
        return CmdOutcome::usage(message);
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
        ["guest", ..] => guest::guest_outcome(root, &path[1..], args, flags),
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
        ["installer", "remove"] => snapshot::installer_remove_outcome(root, flags),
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
        ["host", "integration"] => host_integration::host_integration_outcome(root, args, flags),
        ["app", "list"] => app::app_list_outcome(root, flags),
        ["app", "install"] => app::app_install_outcome(root, args, flags, served),
        ["app", "open"] => app::app_open_outcome(root, args, flags, served),
        ["app", "remove"] => app::app_remove_outcome(root, args, flags, served),
        ["app", "sync"] => app::app_sync_outcome(root, args, flags, served),
        ["windows", "list"] => windows::windows_list_outcome(root, flags),
        ["data", "migrate", ..] => datamigrate::data_migrate_outcome(root, args, flags),
        ["compact"] | ["disk", "compact"] => snapshot::compact_outcome(root, flags),
        ["vm", "resize", ..] | ["disk", "resize", ..] => {
            snapshot::resize_outcome(root, args, flags)
        }
        ["shot", ..] => capture::shot_outcome(root, target_vm(flags), args),
        ["stream", "start", ..] => stream::stream_start_outcome(root, args, flags, served),
        ["stream", "status"] => stream::stream_status_outcome(root, flags),
        ["stream", "view", ..] => stream::stream_control_outcome("view", served),
        ["stream", "pause"] => stream::stream_control_outcome("pause", served),
        ["stream", "resume"] => stream::stream_control_outcome("resume", served),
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
        ["update", "check"] => runtime::update_check_outcome(runtime::update_channel(
            root,
            flags.options.update_channel(),
        )),
        ["focus"] => {
            CmdOutcome::fail("focus only works against a running instance (start the GUI first)")
        }
        _ => CmdOutcome::usage(format!("unknown command: {}\n{}", cmd.join(" "), HELP)),
    }
}

#[cfg(test)]
mod pipe_flag_tests {
    use super::options::DataMigrateOptions;
    use super::{CommandOptions, Flags, flags_from_request, request_for};
    use crate::update_check::UpdateChannel;

    /// Every carried flag and every option group survives the pipe, in both
    /// directions. The destructuring in [`request_for`] and
    /// [`flags_from_request`] has no `..`, so a new flag or option group
    /// cannot be added without a compile error there.
    #[test]
    fn pipe_request_round_trips_every_carried_flag() {
        let groups = [
            CommandOptions::None,
            CommandOptions::Keymap {
                keymap: reims_core::prelude::KeymapConfig::from_preset_name("mac").ok(),
                invalid: true,
            },
            CommandOptions::UpdateCheck {
                channel: Some(UpdateChannel::Alpha),
                invalid: true,
            },
            CommandOptions::Compact {
                extended_l2: Some(false),
                compress: true,
            },
            CommandOptions::DataMigrate(DataMigrateOptions {
                check: true,
                skip_cache: true,
                delete_old: true,
                repair_only: true,
            }),
            CommandOptions::Conflict {
                first: String::from("--keymap"),
                second: String::from("--channel"),
            },
        ];
        for options in groups {
            let flags = Flags {
                json: true,
                yes: true,
                force: true,
                keep_files: true,
                vm: Some(String::from("a-vm")),
                vm_invalid: false,
                options,
            };
            let request = request_for(&[String::from("update")], &[], &flags);
            assert_eq!(flags_from_request(&request), flags, "{request:?}");
        }
    }
}

#[cfg(test)]
mod option_parse_tests {
    use super::parse_cli;
    use crate::update_check::UpdateChannel;

    fn words(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|word| (*word).to_owned()).collect()
    }

    /// `--flag=value` strips exactly one prefix: a value that itself starts
    /// with the flag spelling stays intact (and then fails validation),
    /// instead of being silently unwrapped to the inner value.
    #[test]
    fn repeated_flag_prefixes_are_not_stripped_twice() {
        let (_, _, _, flags) = parse_cli(&words(&["update", "check", "--channel=--channel=alpha"]));
        assert_eq!(
            flags.options.update_channel(),
            None,
            "the inner --channel= must stay part of the (invalid) value"
        );
        assert!(flags.options.usage_error().is_some());

        let (_, _, _, flags) = parse_cli(&words(&["key", "ctrl+c", "--keymap=--keymap=mac"]));
        assert_eq!(flags.options.keymap(), None);
        assert!(flags.options.usage_error().is_some());

        // The single-prefix form keeps working.
        let (_, _, _, flags) = parse_cli(&words(&["update", "check", "--channel=alpha"]));
        assert_eq!(flags.options.update_channel(), Some(UpdateChannel::Alpha));
        assert_eq!(flags.options.usage_error(), None);
    }

    /// The documented last-one-wins rule holds for the invalid marker too:
    /// a valid value after a bad one clears the usage error.
    #[test]
    fn a_later_valid_option_clears_an_earlier_invalid_one() {
        let (_, _, _, flags) = parse_cli(&words(&[
            "update",
            "check",
            "--channel",
            "bogus",
            "--channel",
            "alpha",
        ]));
        assert_eq!(flags.options.update_channel(), Some(UpdateChannel::Alpha));
        assert_eq!(flags.options.usage_error(), None);

        let (_, _, _, flags) =
            parse_cli(&words(&["key", "ctrl+c", "--keymap=bogus", "--keymap=mac"]));
        assert!(flags.options.keymap().is_some());
        assert_eq!(flags.options.usage_error(), None);
    }
}

#[cfg(test)]
mod outcome_render_tests {
    use super::{Flags, render_outcome};
    use serde_json::json;

    /// Text mode prints the human rendering when there is one and nothing
    /// otherwise; `--json` prints the payload and ignores the rendering,
    /// byte-identically to an outcome that carries none.
    #[test]
    fn json_output_ignores_the_human_rendering() {
        let data = json!({ "name": "default", "launched": false });
        let human = Some("default: stopped");
        assert_eq!(
            render_outcome(&Flags::default(), &data, human).as_deref(),
            Some("default: stopped")
        );
        assert_eq!(render_outcome(&Flags::default(), &data, None), None);

        let json_flags = Flags {
            json: true,
            ..Flags::default()
        };
        let with_human = render_outcome(&json_flags, &data, human);
        let without_human = render_outcome(&json_flags, &data, None);
        assert_eq!(
            with_human, without_human,
            "--json output must not depend on the human rendering"
        );
        let expected_json = serde_json::to_string_pretty(&data).expect("data serializes");
        assert_eq!(with_human.as_deref(), Some(expected_json.as_str()));
    }
}

#[cfg(test)]
mod served_reply_tests {
    use super::{routes_locally, served_failure_code};
    use crate::pipe_proto::{PROTOCOL_VERSION, Response};

    fn response(ok: bool, code: Option<i32>) -> Response {
        Response {
            v: PROTOCOL_VERSION,
            id: 1,
            ok,
            data: None,
            error: (!ok).then(|| String::from("failed")),
            code,
            human: None,
        }
    }

    /// The exit code of a served failure: a usage error keeps 2 across the
    /// pipe, an old instance's code-less reply falls back to 1, and a failed
    /// reply can never claim success.
    #[test]
    fn a_served_usage_error_keeps_exit_code_2_and_old_replies_fall_back_to_1() {
        assert_eq!(served_failure_code(&response(false, Some(2))), 2);
        assert_eq!(served_failure_code(&response(false, Some(1))), 1);
        assert_eq!(
            served_failure_code(&response(false, None)),
            1,
            "an older instance sends no code"
        );
        assert_eq!(
            served_failure_code(&response(false, Some(0))),
            1,
            "a failed reply never exits 0"
        );
    }

    /// `vm provision --password-stdin` must not be piped: the instance's
    /// stdin is not the caller's. Every other form keeps its old route.
    #[test]
    fn password_stdin_provision_is_local_only() {
        let path = |words: &[&str]| -> Vec<String> {
            words.iter().map(|word| (*word).to_owned()).collect()
        };
        let args = |words: &[&str]| -> Vec<String> {
            words.iter().map(|word| (*word).to_owned()).collect()
        };
        assert!(routes_locally(
            &path(&["vm", "provision"]),
            &args(&["--password-stdin"])
        ));
        assert!(routes_locally(
            &path(&["vm", "provision"]),
            &args(&["--password-stdin=ignored"])
        ));
        assert!(!routes_locally(
            &path(&["vm", "provision"]),
            &args(&["--status"])
        ));
        assert!(!routes_locally(
            &path(&["vm", "provision"]),
            &args(&["--password", "secret"])
        ));
        // The pre-existing local-only routes are unchanged.
        assert!(routes_locally(&path(&["vm", "list"]), &[]));
        assert!(routes_locally(&path(&["vm", "clone"]), &[]));
        assert!(routes_locally(&path(&["data", "migrate"]), &[]));
        assert!(!routes_locally(&path(&["vm", "status"]), &[]));
    }
}

/// Spawns (or flag-resumes) the unattended-install worker inside the
/// long-lived GUI process. The pipe request handler in the reducer
/// intercepts `vm autoinstall start|resume` and calls this, so the spawn
/// returns at once and no pipe reply budget is spent on the install
/// itself; a direct `--cli` invocation never reaches it (see
/// `cli_cmd::autoinstall`).
pub(crate) fn autoinstall_pipe_spawn(root: &Path, vm_name: &str, resume: bool) -> CmdOutcome {
    autoinstall::pipe_spawn_outcome(root, vm_name, resume)
}

/// First-launch autoinstall automation after a pipe-driven VM start
/// (see `autoinstall::autostart_after_vm_start`); called by the pipe
/// command's completion handler in the reducer.
pub(crate) fn autoinstall_after_vm_start(root: &Path, vm_name: &str) {
    autoinstall::autostart_after_vm_start(root, vm_name);
}

/// Usage text shared by `help` and unknown-command errors.
pub(crate) const HELP: &str = "\
Usage: reims-studio --cli [--json] [--yes] [--force] [--keep-files] [--check] [--skip-cache] [--delete-old] [--repair-only] [--extended-l2|--no-extended-l2] [--compress] [--keymap <raw|mac>] [--vm <name>] [--portable <dir>] <command>

  version                 name, version, recorded engine and channel
  doctor                  host checks (exit 1 when a blocker is found)
  diagnostics export [p]  write a redacted diagnostics bundle (zip) for a bug report
  runtime list            catalog engines and what is installed
  runtime check           verify the recorded/installed engine bundle (--check)
  vm list                 every VM under vms/ (name, status, engine); --vm applies to status/start/stop/force-stop/restart/delete/clone, suspend/resume/fullscreen, snapshot *, compact, resize, installer *, shot, qmp, key, type, click, mouse, drag
  vm status               launched?, pid, uptime, suspended state, QMP status
  vm start | stop         start or stop the VM (stop is graceful, then QMP quit)
  vm restart              stop the VM (when running) and start it again
  vm force-stop           power the VM off at once (same as vm stop --force)
  vm delete               delete the VM (needs --yes; --keep-files leaves vms/<name> in place)
  vm clone [NAME]         clone the VM as a CoW overlay on its disk (NAME optional, auto-generated; --vm picks the source)
  vm create NAME          create a VM (--cpus N --memory SIZE --disk-size SIZE --resolution WxH --displays 1..4
                            --graphics reims|svga-safe --disk-controller nvme|ahci --audio|--no-audio
                            --macos-version latest|NAME|26|26.4|26.4.1|25G83
                            --installer-kind online|offline --installer <path> --skip-installer
                            --storage-dir <path> --forward-ssh|--forward-smb|--forward-screen-sharing
                            --gpu VID:DID --start)
  vm import NAME --disk P import an existing disk image as a new VM (sizing flags like create, no --disk-size)
  vm set                  update settings in vm.toml (--cpus/--memory/--resolution/--displays/--graphics/
                            --disk-controller/--audio|--no-audio; --vm picks the VM; applies at next start)
  vm suspend | resume     suspend to disk / resume a sealed snapshot
  vm discard-suspend      delete a sealed suspend snapshot
  vm fullscreen           toggle the guest window between borderless fullscreen and windowed
  stream start [app_windows|mac_mode]
                          start the VM in the Stream profile (running GUI; --vm picks the VM;
                          one-shot override of default_view_mode; switches view if already active)
  stream status           Stream session phase/status/view/framebuffer/error (--json)
  stream view <app_windows|mac_mode>
                          switch the active Stream session view without restarting the VM
  stream pause | resume   pause the guest with QMP stop / wake it again (running GUI)
  vm autoinstall SUB      unattended install: start|status|pause|resume|stop|preflight
                          (start/resume need the running GUI; status/stop read the checkpoint)
  vm provision [<name>]   stage the offline first-boot provision image (--full-name/--account/
                          --password|--password-stdin --agree-sla; --status reads, --clear wipes)
  guest status            installed/expected agent version, clipboard sync enabled, bridge reachable
  guest reinstall         reinstall the guest agent (running GUI: the dashboard's Reinstall action)
  guest enable|disable    turn the guest agent's clipboard sync on or off (the GUI master switch)
  installer eject|attach  detach or re-attach the macOS installer image
  installer remove        delete installer.img (needs --yes and a stopped VM)
  snapshot list           disk snapshots and usage
  snapshot create NAME    take a snapshot (NAME optional, auto-generated)
  snapshot restore NAME   roll the disk back (needs --yes)
  snapshot delete NAME    remove a snapshot (needs --yes)
  compact | disk compact  rewrite the disk without freed clusters (--compress compresses clusters with zstd; --extended-l2 forces extended L2 on, --no-extended-l2 off; default is the vm.toml preference)
  host raw-disks          list raw host disks available for passthrough
  host integration list   recorded host-side changes outside the portable folder with live status
  host integration status same entries plus counts and manifest/journal summary
  host integration cleanup show what cleanup would remove; pass --yes to remove only manifest-owned entries
  app list                apps recorded for a VM (--vm picks the VM; reads apps.json)
  app install <path>      install a .dmg/.pkg file or .app bundle (running GUI; --vm picks the VM)
  app open <bundle|path>  open an app in App windows (running GUI; --vm picks the VM)
  app remove <bundle>     uninstall a managed app in the guest (running GUI; needs --yes)
  app sync                refresh the app list from the guest (running GUI; --vm picks the VM)
  windows list            guest window snapshot from the bridge /windows feed (local; --vm picks the VM)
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
  click <x> <y>           absolute pointer press/release at (x, y) (QEMU tablet units 0..32767)
  mouse <x> <y>           absolute pointer move to (x, y) (QEMU tablet units 0..32767)
  drag <x1> <y1> <x2> <y2> press at (x1, y1), move to (x2, y2), release (QEMU tablet units 0..32767)
  focus                   focus the running GUI instance (running instance only)
  update check [--channel stable|alpha|dev]
                          report whether a newer GitHub release exists on the
                          launcher release channel (default: the saved one)

Without --cli the GUI opens; a second launch focuses the running instance
instead. --tray starts hidden in the tray, and --launch-app <target> (bundle
id or absolute .app path, optional --vm <name>) opens an app in the guest
through App windows. --install-app <path> (a .dmg/.pkg file or .app bundle,
optional --vm <name>) installs it into the guest the same way and is the
handler registered for file associations. The portable folder comes from --portable, REIMS_PORTABLE_DIR,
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
                "stream start", "stream status", "stream view", "stream pause", "stream resume",
                "guest status", "guest reinstall", "guest enable", "guest disable",
                "installer eject", "installer attach", "installer remove",
                "snapshot list", "snapshot create", "snapshot restore",
                "snapshot delete", "compact", "disk compact", "vm resize", "disk resize",
                "host raw-disks", "host integration", "data migrate",
                "app list", "app install", "app open", "app remove", "app sync",
                "windows list",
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
mod parity_tests;
#[cfg(test)]
mod tests;
