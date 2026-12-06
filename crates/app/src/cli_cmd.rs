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
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use serde_json::{Value, json};

use reims_core::prelude::{Channel, Settings as StudioSettings, VmConfig, load_toml};
use reims_engine_mgr::{Tool, engine_dir, tool, vm_dir};

/// Flags shared by every command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Flags {
    /// Render machine-readable JSON instead of the human layout.
    pub json: bool,
    /// Confirm a destructive operation (snapshot restore/delete).
    pub yes: bool,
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
    fn ok(data: Value, human: String) -> Self {
        Self {
            code: 0,
            data,
            human,
        }
    }

    fn fail(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            code: 1,
            data: json!({ "error": message }),
            human: message,
        }
    }

    fn usage(message: impl Into<String>) -> Self {
        let message = message.into();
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
    // A live GUI instance owns the VM lifecycle state; ask it first so
    // status/start/stop/suspend agree with the window the user sees.
    let request =
        crate::pipe_server::Request::new(&path_strs(&path), args.clone(), flags.json, flags.yes);
    if let Some(response) = crate::pipe_server::try_request(&root, &request) {
        if response.ok {
            print_outcome(&flags, response.data.unwrap_or(Value::Null), None);
            return 0;
        }
        let message = response
            .error
            .unwrap_or_else(|| String::from("command failed"));
        print_outcome(&flags, json!({ "error": message }), Some(&message));
        return 1;
    }
    let outcome = execute(&root, &path, &args, &flags);
    print_outcome(&flags, outcome.data.clone(), Some(&outcome.human));
    outcome.code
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
/// `--portable <dir>`, `--json` and `--yes` are accepted anywhere;
/// everything else is positional: command words first, then the trailing
/// arguments for the command (see [`split_command`]).
pub(crate) fn parse_cli(arguments: &[String]) -> (PathBuf, Vec<String>, Vec<String>, Flags) {
    let mut root: Option<PathBuf> = None;
    let mut flags = Flags::default();
    let mut path: Vec<String> = Vec::new();
    let mut iter = arguments.iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => flags.json = true,
            "--yes" | "-y" => flags.yes = true,
            "--portable" => {
                if let Some(value) = iter.next() {
                    root = Some(PathBuf::from(value));
                }
            }
            other if other.starts_with("--portable=") => {
                root = Some(PathBuf::from(other.trim_start_matches("--portable=")));
            }
            other => path.push(other.to_owned()),
        }
    }
    let (path, args) = split_command(path);
    (root.unwrap_or_else(crate::portable_root), path, args, flags)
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
        "vm" | "runtime" | "installer" | "snapshot" | "update" | "disk"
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
    let cmd: Vec<&str> = path.iter().map(String::as_str).collect();
    match cmd.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => help_outcome(),
        ["version"] => version_outcome(root),
        ["doctor"] => doctor_outcome(root),
        ["runtime", "list"] => runtime_list_outcome(root),
        ["runtime", "check"] => runtime_check_outcome(root),
        ["vm", "status"] => vm_status_outcome(root),
        ["vm", "start"] => vm_start_outcome(root),
        ["vm", "stop"] => vm_stop_outcome(root),
        ["vm", "suspend"] => vm_suspend_outcome(root, args.is_empty()),
        ["vm", "resume"] => vm_resume_outcome(root),
        ["vm", "discard-suspend"] => vm_discard_suspend_outcome(root),
        ["installer", "eject"] => installer_set_outcome(root, false),
        ["installer", "attach"] => installer_set_outcome(root, true),
        ["snapshot", "list"] => snapshot_list_outcome(root),
        ["snapshot", "create", ..] => snapshot_op_outcome(root, args, flags, SnapshotKind::Create),
        ["snapshot", "restore", ..] => {
            snapshot_op_outcome(root, args, flags, SnapshotKind::Restore)
        }
        ["snapshot", "delete", ..] => snapshot_op_outcome(root, args, flags, SnapshotKind::Delete),
        ["compact"] | ["disk", "compact"] => compact_outcome(root),
        ["shot", ..] => shot_outcome(root, args),
        ["qmp", ..] => qmp_outcome(root, args),
        ["key", ..] => key_outcome(root, args),
        ["type", ..] => type_outcome(root, args),
        ["click", ..] => pointer_outcome(root, args, true),
        ["mouse", ..] => pointer_outcome(root, args, false),
        ["update", "check"] => update_check_outcome(),
        ["focus"] => {
            CmdOutcome::fail("focus only works against a running instance (start the GUI first)")
        }
        _ => CmdOutcome::usage(format!("unknown command: {}\n{}", cmd.join(" "), HELP)),
    }
}

/// Usage text shared by `help` and unknown-command errors.
pub(crate) const HELP: &str = "\
Usage: reims-studio --cli [--json] [--yes] [--portable <dir>] <command>

  version                 name, version, recorded engine and channel
  doctor                  host checks (exit 1 when a blocker is found)
  runtime list            catalog engines and what is installed
  runtime check           verify the recorded/installed engine bundle (--check)
  vm status               launched?, pid, uptime, suspended state, QMP status
  vm start | stop         start or stop the VM (stop is graceful, then QMP quit)
  vm suspend | resume     suspend to disk / resume a sealed snapshot
  vm discard-suspend      delete a sealed suspend snapshot
  installer eject|attach  detach or re-attach the macOS installer image
  snapshot list           disk snapshots and usage
  snapshot create NAME    take a snapshot (NAME optional, auto-generated)
  snapshot restore NAME   roll the disk back (needs --yes)
  snapshot delete NAME    remove a snapshot (needs --yes)
  compact                 rewrite the disk without freed clusters
  shot <path.png>         QMP screendump of the running VM saved as PNG
  qmp <json>              send one raw QMP command line and print the reply
  key <chord>             send a key chord (esc, ctrl+alt+delete), repeatable
  type <text>             type text into the guest, key by key
  click <x> <y>           absolute pointer press/release at (x, y)
  mouse <x> <y>           absolute pointer move to (x, y)
  update check            report whether a newer GitHub release exists

Without --cli the GUI opens; a second launch focuses the running instance
instead. The portable folder comes from --portable, REIMS_PORTABLE_DIR,
or the current directory.";

fn help_outcome() -> CmdOutcome {
    CmdOutcome::ok(
        json!({
            "commands": [
                "version", "doctor", "runtime list", "runtime check",
                "vm status", "vm start", "vm stop", "vm suspend", "vm resume",
                "vm discard-suspend", "installer eject", "installer attach",
                "snapshot list", "snapshot create", "snapshot restore",
                "snapshot delete", "compact", "shot", "qmp", "key", "type", "click",
                "mouse", "update check"
            ]
        }),
        HELP.to_owned(),
    )
}

fn settings(root: &Path) -> Result<StudioSettings, String> {
    load_toml::<StudioSettings>(&root.join("settings.toml"))
        .map_err(|error| format!("cannot read settings.toml: {error}"))
}

/// The engine the VM is recorded to run, falling back to the first installed
/// catalog build on the settings channel (mirrors the GUI boot order).
fn resolve_engine(root: &Path, channel: Channel) -> Option<String> {
    crate::recorded_engine_id(root, reims_engine_mgr::DEFAULT_VM).or_else(|| {
        crate::catalog::load(&root.join("index.json"))
            .ok()
            .and_then(|engines| {
                engines
                    .iter()
                    .find(|engine| {
                        engine.channel == channel && crate::engine_is_installed(root, engine)
                    })
                    .or_else(|| engines.iter().find(|engine| engine.channel == channel))
                    .map(|engine| engine.engine_id.clone())
            })
    })
}

fn vm_config(root: &Path) -> Result<VmConfig, String> {
    load_toml::<VmConfig>(&vm_dir(root, reims_engine_mgr::DEFAULT_VM).join("vm.toml"))
        .map_err(|error| format!("cannot read vm.toml: {error}"))
}

fn version_outcome(root: &Path) -> CmdOutcome {
    let channel = settings(root).ok().map(|s| s.channel.to_string());
    let engine = crate::recorded_engine_id(root, reims_engine_mgr::DEFAULT_VM);
    CmdOutcome::ok(
        json!({
            "name": "Reims Studio",
            "version": env!("CARGO_PKG_VERSION"),
            "engine": engine,
            "channel": channel,
        }),
        format!(
            "Reims Studio {}\nengine: {}\nchannel: {}",
            env!("CARGO_PKG_VERSION"),
            engine.as_deref().unwrap_or("(none recorded)"),
            channel.as_deref().unwrap_or("(unknown)"),
        ),
    )
}

fn doctor_outcome(root: &Path) -> CmdOutcome {
    let ram = vm_config(root).map_or_else(
        |_| String::from("8192"),
        |config| config.ram_mib.to_string(),
    );
    let diagnosis = crate::diagnose(root, &ram);
    let (blockers, warnings, passed) = diagnosis.report.counts();
    let findings: Vec<Value> = diagnosis
        .report
        .findings
        .iter()
        .map(|finding| {
            json!({
                "code": finding.code,
                "level": match finding.level {
                    reims_platform::Level::Ok => "ok",
                    reims_platform::Level::Warning => "warning",
                    reims_platform::Level::Blocker => "blocker",
                },
                "message": finding.message,
            })
        })
        .collect();
    let mut human = format!("{blockers} blockers · {warnings} warnings · {passed} passed\n");
    for finding in &diagnosis.report.findings {
        if finding.level != reims_platform::Level::Ok {
            human.push_str(&format!(
                "[{:>7}] {}: {}\n",
                match finding.level {
                    reims_platform::Level::Blocker => "blocker",
                    reims_platform::Level::Warning => "warning",
                    reims_platform::Level::Ok => "ok",
                },
                finding.code,
                finding.message
            ));
        }
    }
    let mut outcome = CmdOutcome::ok(
        json!({
            "blockers": blockers,
            "warnings": warnings,
            "passed": passed,
            "findings": findings,
        }),
        human.trim_end().to_owned(),
    );
    if blockers > 0 {
        outcome.code = 1;
    }
    outcome
}

fn runtime_list_outcome(root: &Path) -> CmdOutcome {
    let engines = match crate::catalog::load(&root.join("index.json")) {
        Ok(engines) => engines,
        Err(error) => return CmdOutcome::fail(format!("cannot read index.json: {error}")),
    };
    let recorded = crate::recorded_engine_id(root, reims_engine_mgr::DEFAULT_VM);
    let mut human =
        String::from("ENGINE                                  CHANNEL     INSTALLED  AGE\n");
    let items: Vec<Value> = engines
        .iter()
        .map(|engine| {
            let installed = crate::engine_is_installed(root, engine);
            let active = recorded.as_deref() == Some(engine.engine_id.as_str());
            human.push_str(&format!(
                "{:<40}{:<12}{:<11}{}\n",
                engine.engine_id,
                engine.channel.to_string(),
                if installed { "yes" } else { "no" },
                engine
                    .built_at
                    .as_deref()
                    .map(|built| built.get(..10).unwrap_or(built))
                    .unwrap_or("undated"),
            ));
            json!({
                "engine_id": engine.engine_id,
                "channel": engine.channel.to_string(),
                "os": engine.os.to_string(),
                "abi_version": engine.abi_version,
                "archive_size": engine.archive_size,
                "supported_macos_range": engine.supported_macos_range,
                "built_at": engine.built_at,
                "installed": installed,
                "active_for_vm": active,
            })
        })
        .collect();
    CmdOutcome::ok(
        json!({ "engines": items, "recorded_engine": recorded }),
        human.trim_end().to_owned(),
    )
}

fn runtime_check_outcome(root: &Path) -> CmdOutcome {
    match crate::cli::check(root, crate::cli::Mode::Check) {
        Ok(report) => CmdOutcome::ok(
            json!({
                "engine_id": report.engine_id,
                "abi_version": report.abi_version,
                "channel": report.channel.to_string(),
                "qemu": report.program,
                "arguments": report.argument_count,
                "working_dir": report.working_dir,
                "bridge_port": report.bridge_port,
            }),
            format!("{report}\n--check: OK"),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

/// Pid from the pidfile plus process-creation uptime, when QEMU lives.
fn live_pid(root: &Path) -> Option<(u32, Option<u64>)> {
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let pid: u32 = std::fs::read_to_string(dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !reims_platform::qemu_process_is_alive(pid) {
        return None;
    }
    let created = reims_platform::process_created_at(pid);
    let uptime = created.and_then(|created| {
        std::time::SystemTime::now()
            .duration_since(created)
            .ok()
            .map(|elapsed| elapsed.as_secs())
    });
    Some((pid, uptime))
}

fn vm_status_outcome(root: &Path) -> CmdOutcome {
    let live = live_pid(root);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let suspended = crate::suspend::read_suspend_info(&ctl_dir);
    let qmp_status = live.as_ref().and_then(|_| qmp_query_status(root));
    let data = json!({
        "launched": live.is_some(),
        "pid": live.as_ref().map(|(pid, _)| *pid),
        "uptime_secs": live.as_ref().and_then(|(_, uptime)| *uptime),
        "suspended": suspended.is_some(),
        "suspend_info": suspended.as_ref().map(|info| json!({
            "ram_mib": info.ram_mib,
            "vcpus": info.vcpus,
            "resolution": info.resolution,
            "vmstate_size": info.vmstate_size,
            "created_at_unix": info.created_at_unix,
        })),
        "qmp_status": qmp_status,
    });
    let human = if let Some((pid, uptime)) = live {
        format!(
            "running (pid {pid}{}){}",
            uptime.map_or_else(String::new, |secs| format!(", uptime {secs}s")),
            qmp_status.map_or_else(String::new, |status| format!(", QMP {status}")),
        )
    } else if suspended.is_some() {
        String::from("suspended (saved state on disk; use vm resume)")
    } else {
        String::from("stopped")
    };
    CmdOutcome::ok(data, human)
}

fn qmp_query_status(root: &Path) -> Option<String> {
    let socket =
        crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM).join("qmp.sock");
    let mut reader =
        crate::screen::connect_unix(&socket, std::time::Duration::from_secs(2)).ok()?;
    crate::screen::send(
        &mut reader,
        &serde_json::json!({ "execute": "query-status" }),
    )
    .ok()?;
    let reply = crate::screen::read_reply(&mut reader).ok()?;
    reply
        .get("return")
        .and_then(|status| status.get("status"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn ctl_client(root: &Path) -> Result<crate::actions::CtlClient, String> {
    let settings = settings(root)?;
    let engine_id = resolve_engine(root, settings.channel).ok_or_else(|| {
        String::from("no engine selected: open the GUI once or install an engine")
    })?;
    Ok(crate::actions::CtlClient::at(root.to_path_buf(), engine_id))
}

fn vm_start_outcome(root: &Path) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected: open the GUI once or install an engine");
    };
    let job = crate::VmStartJob {
        root: root.to_path_buf(),
        name: String::from(reims_engine_mgr::DEFAULT_VM),
        engine_id,
        installer_kind: crate::InstallerKind::Online,
        gpu_select: settings.gpu_select.clone(),
        register: false,
    };
    match crate::start_vm_sync(&job) {
        Ok(_) => CmdOutcome::ok(json!({ "started": true }), String::from("VM started.")),
        Err(error) => CmdOutcome::fail(error),
    }
}

fn vm_stop_outcome(root: &Path) -> CmdOutcome {
    let client = match ctl_client(root) {
        Ok(client) => client,
        Err(error) => return CmdOutcome::fail(error),
    };
    match client.stop(reims_engine_mgr::DEFAULT_VM) {
        Ok(_) => CmdOutcome::ok(json!({ "stopped": true }), String::from("VM stopped.")),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// The sealed-pair expectation for suspend/resume, from the stored config.
fn expectation(root: &Path) -> Result<crate::suspend::SuspendExpectation, String> {
    let config = vm_config(root)?;
    let settings = settings(root)?;
    let engine_id = resolve_engine(root, settings.channel).unwrap_or_default();
    let qemu_revision =
        load_toml::<crate::EngineManifest>(&engine_dir(root, &engine_id).join("manifest.json"))
            .map(|manifest| manifest.qemu_revision)
            .unwrap_or_default();
    Ok(crate::suspend::SuspendExpectation {
        vm_name: config.name.clone(),
        ram_mib: config.ram_mib,
        vcpus: config.vcpus,
        resolution: format!("{}x{}", config.resolution.width, config.resolution.height),
        graphics: format!("{:?}", config.graphics),
        disk_bus: format!("{:?}", config.disk_bus),
        engine_id,
        qemu_revision,
    })
}

fn vm_suspend_outcome(root: &Path, _no_args: bool) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected");
    };
    if !crate::engine_supports_suspend(root, &engine_id) {
        return CmdOutcome::fail(
            "this engine build does not advertise the vm-suspend capability; \
             suspend is unavailable (see runtime list)",
        );
    }
    let expected = match expectation(root) {
        Ok(expected) => expected,
        Err(error) => return CmdOutcome::fail(error),
    };
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let socket = dir.join("qmp.sock");
    let progress = Arc::new(AtomicU64::new(0));
    match crate::suspend::suspend_to_file(&socket, &dir, &expected, &progress) {
        Ok(info) => CmdOutcome::ok(
            json!({
                "suspended": true,
                "vmstate_size": info.vmstate_size,
                "created_at_unix": info.created_at_unix,
            }),
            format!("VM suspended ({} bytes saved).", info.vmstate_size),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

fn vm_resume_outcome(root: &Path) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected");
    };
    let expected = match expectation(root) {
        Ok(expected) => expected,
        Err(error) => return CmdOutcome::fail(error),
    };
    let job = crate::VmResumeJob {
        root: root.to_path_buf(),
        name: String::from(reims_engine_mgr::DEFAULT_VM),
        engine_id,
        expected,
        progress: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    };
    match crate::resume_vm_sync(&job) {
        Ok(()) => CmdOutcome::ok(
            json!({ "resumed": true }),
            String::from("VM resumed from its saved state."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

fn vm_discard_suspend_outcome(root: &Path) -> CmdOutcome {
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    match crate::suspend::remove_suspend_state(&dir) {
        Ok(()) => CmdOutcome::ok(
            json!({ "discarded": true }),
            String::from("Suspend snapshot discarded."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

fn installer_set_outcome(root: &Path, attached: bool) -> CmdOutcome {
    let vm_dir = vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    if attached && !vm_dir.join("installer.img").is_file() {
        return CmdOutcome::fail("no installer image prepared (installer.img missing)");
    }
    let mut config = match vm_config(root) {
        Ok(config) => config,
        Err(error) => return CmdOutcome::fail(error),
    };
    config.installer_attached = attached;
    if let Err(error) = crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config) {
        return CmdOutcome::fail(format!("cannot write vm.toml: {error}"));
    }
    CmdOutcome::ok(
        json!({ "installer_attached": attached }),
        if attached {
            String::from("Installer attached for the next VM start.")
        } else {
            String::from("Installer ejected for the next VM start.")
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotKind {
    Create,
    Restore,
    Delete,
}

fn snapshot_paths(root: &Path) -> Result<(PathBuf, PathBuf), String> {
    let settings = settings(root)?;
    let engine_id =
        resolve_engine(root, settings.channel).ok_or_else(|| String::from("no engine selected"))?;
    let img = tool(root, &engine_id, Tool::QemuImg);
    let disk = vm_dir(root, reims_engine_mgr::DEFAULT_VM).join("disk.qcow2");
    Ok((img, disk))
}

fn snapshot_list_outcome(root: &Path) -> CmdOutcome {
    let (img, disk) = match snapshot_paths(root) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    match crate::snapshot::list_snapshots(&img, &disk) {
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

fn snapshot_op_outcome(
    root: &Path,
    args: &[String],
    flags: &Flags,
    kind: SnapshotKind,
) -> CmdOutcome {
    let op = match kind {
        SnapshotKind::Create => crate::snapshot::SnapshotOp::Create,
        SnapshotKind::Restore => crate::snapshot::SnapshotOp::Restore,
        SnapshotKind::Delete => crate::snapshot::SnapshotOp::Delete,
    };
    // Usage checks (name, --yes) come before touching config/toolchain, so
    // misuse is reported the same way with or without a readable settings
    // file.
    let tag = match kind {
        SnapshotKind::Create => {
            let name = args.first().cloned().unwrap_or_else(|| {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs());
                format!("cli-{secs}")
            });
            match crate::snapshot::validate_snapshot_name(&name) {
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
            match crate::snapshot::validate_snapshot_name(name) {
                Ok(tag) => tag,
                Err(error) => return CmdOutcome::fail(error),
            }
        }
    };
    let (img, disk) = match snapshot_paths(root) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    match crate::snapshot::run_snapshot_op(&img, &disk, op, &tag) {
        Ok(message) => CmdOutcome::ok(json!({ "snapshot": tag, "op": op.verb() }), message),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

fn compact_outcome(root: &Path) -> CmdOutcome {
    let (img, disk) = match snapshot_paths(root) {
        Ok(paths) => paths,
        Err(error) => return CmdOutcome::fail(error),
    };
    let progress = Arc::new(AtomicU64::new(0));
    match crate::disk::compact_disk(&img, &disk, &progress) {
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

fn shot_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    let Some(target) = args.first() else {
        return CmdOutcome::usage("shot requires an output path: shot <path.png>");
    };
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let socket = dir.join("qmp.sock");
    let ppm = dir.join("cli-shot.ppm");
    let (width, height, pixels) =
        match crate::screen::capture_pixels(Some(&socket), settings.qmp_port, &ppm) {
            Ok(captured) => captured,
            Err(error) => return CmdOutcome::fail(error),
        };
    let Some(image) = image::RgbaImage::from_raw(width, height, pixels) else {
        return CmdOutcome::fail("captured frame has unexpected size");
    };
    let out = PathBuf::from(target);
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return CmdOutcome::fail(format!("cannot create output directory: {error}"));
    }
    match image.save(&out) {
        Ok(()) => CmdOutcome::ok(
            json!({ "path": out.display().to_string(), "width": width, "height": height }),
            format!(
                "Screenshot saved to {} ({}x{}).",
                out.display(),
                width,
                height
            ),
        ),
        Err(error) => CmdOutcome::fail(format!("cannot write PNG: {error}")),
    }
}

/// One QMP round-trip against the running VM. Requires a readable settings
/// file up front so misuse (wrong portable root) fails before touching QEMU;
/// the socket path itself does not need the port.
fn qmp_roundtrip(root: &Path, command: &Value) -> Result<Value, String> {
    let _settings = settings(root)?;
    let socket =
        crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM).join("qmp.sock");
    let mut reader = crate::screen::connect_unix(&socket, std::time::Duration::from_secs(5))?;
    crate::screen::send(&mut reader, command)?;
    crate::screen::read_reply(&mut reader)
}

/// Sends one command, turning a QMP `error` reply into a failure.
fn qmp_send(root: &Path, command: &Value) -> Result<(), String> {
    let reply = qmp_roundtrip(root, command)?;
    if let Some(error) = reply.get("error") {
        return Err(format!("QMP error: {error}"));
    }
    Ok(())
}

fn qmp_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage(
            "qmp requires a JSON command, e.g.: qmp '{\"execute\":\"query-status\"}'",
        );
    }
    let raw = args.join(" ");
    let command: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return CmdOutcome::usage(format!("invalid JSON command: {error}")),
    };
    match qmp_roundtrip(root, &command) {
        Ok(reply) => CmdOutcome::ok(
            reply.clone(),
            serde_json::to_string_pretty(&reply).unwrap_or_default(),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

/// Parses one key chord (`ctrl+alt+delete`) into a QMP `send-key` command.
/// A few friendly aliases map to their QKeyCode names; anything else is
/// passed through for QEMU to judge.
fn key_chord_command(chord: &str) -> Result<Value, String> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        if part.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        let qcode = match part {
            "enter" | "return" => "ret",
            "escape" => "esc",
            "space" => "spc",
            other => other,
        };
        keys.push(json!({ "type": "qcode", "data": qcode }));
    }
    Ok(json!({
        "execute": "send-key",
        "arguments": { "keys": keys },
    }))
}

fn key_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage("key requires a key chord, e.g.: key esc | key ctrl+alt+delete");
    }
    let mut commands = Vec::new();
    for chord in args {
        match key_chord_command(chord) {
            Ok(command) => commands.push(command),
            Err(error) => return CmdOutcome::usage(error),
        }
    }
    for command in &commands {
        if let Err(error) = qmp_send(root, command) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "keys_sent": commands.len() }),
        format!("Sent {} key chord(s).", commands.len()),
    )
}

/// QKeyCode names for `a`-`z` and `0`-`9`, so characters map without leaking.
static LETTERS: &str = "abcdefghijklmnopqrstuvwxyz";
static DIGITS: &str = "0123456789";

/// The QKeyCode(s) for one character: lowercase and digits plain, uppercase
/// and shifted punctuation as shift+key. `None` when the character has no key.
fn char_qcodes(character: char) -> Option<Vec<&'static str>> {
    let (modified, base): (bool, &'static str) = match character {
        'a'..='z' => {
            let index = character as usize - 'a' as usize;
            (false, &LETTERS[index..index + 1])
        }
        'A'..='Z' => {
            let index = character as usize - 'A' as usize;
            (true, &LETTERS[index..index + 1])
        }
        '0'..='9' => {
            let index = character as usize - '0' as usize;
            (false, &DIGITS[index..index + 1])
        }
        ' ' => (false, "spc"),
        '\n' | '\r' => (false, "ret"),
        '\t' => (false, "tab"),
        '-' => (false, "minus"),
        '=' => (false, "equal"),
        '[' => (false, "bracket_left"),
        ']' => (false, "bracket_right"),
        ';' => (false, "semicolon"),
        '\'' => (false, "apostrophe"),
        '`' => (false, "grave_accent"),
        '\\' => (false, "backslash"),
        ',' => (false, "comma"),
        '.' => (false, "dot"),
        '/' => (false, "slash"),
        '!' => (true, "1"),
        '@' => (true, "2"),
        '#' => (true, "3"),
        '$' => (true, "4"),
        '%' => (true, "5"),
        '^' => (true, "6"),
        '&' => (true, "7"),
        '*' => (true, "8"),
        '(' => (true, "9"),
        ')' => (true, "0"),
        '_' => (true, "minus"),
        '+' => (true, "equal"),
        '{' => (true, "bracket_left"),
        '}' => (true, "bracket_right"),
        ':' => (true, "semicolon"),
        '"' => (true, "apostrophe"),
        '~' => (true, "grave_accent"),
        '|' => (true, "backslash"),
        '<' => (true, "comma"),
        '>' => (true, "dot"),
        '?' => (true, "slash"),
        _ => return None,
    };
    let mut keys = Vec::new();
    if modified {
        keys.push("shift");
    }
    keys.push(base);
    Some(keys)
}

/// Builds one `send-key` command per character of `text`.
fn type_commands(text: &str) -> Result<Vec<Value>, String> {
    let mut commands = Vec::new();
    for character in text.chars() {
        let Some(qcodes) = char_qcodes(character) else {
            return Err(format!(
                "no key for character '{character}' (U+{:04X})",
                character as u32
            ));
        };
        commands.push(json!({
            "execute": "send-key",
            "arguments": {
                "keys": qcodes
                    .iter()
                    .map(|qcode| json!({ "type": "qcode", "data": qcode }))
                    .collect::<Vec<_>>(),
            },
        }));
    }
    Ok(commands)
}

fn type_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage("type requires text, e.g.: type hello");
    }
    let text = args.join(" ");
    let commands = match type_commands(&text) {
        Ok(commands) => commands,
        Err(error) => return CmdOutcome::usage(error),
    };
    for command in &commands {
        if let Err(error) = qmp_send(root, command) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "chars_sent": text.chars().count() }),
        format!("Typed {} character(s).", text.chars().count()),
    )
}

/// Builds the `input-send-event` command for an absolute move, plus a left
/// press/release pair when `click` is set. Coordinates are device units (the
/// tablet's absolute range) and pass through untouched.
fn pointer_command(x: u64, y: u64, click: bool) -> Value {
    let mut events = vec![
        json!({ "type": "abs", "data": { "axis": "x", "value": x } }),
        json!({ "type": "abs", "data": { "axis": "y", "value": y } }),
    ];
    if click {
        events.push(json!({ "type": "btn", "data": { "button": "left", "down": true } }));
        events.push(json!({ "type": "btn", "data": { "button": "left", "down": false } }));
    }
    json!({
        "execute": "input-send-event",
        "arguments": { "events": events },
    })
}

fn pointer_outcome(root: &Path, args: &[String], click: bool) -> CmdOutcome {
    let name = if click { "click" } else { "mouse" };
    let (Some(x), Some(y)) = (args.first(), args.get(1)) else {
        return CmdOutcome::usage(format!("{name} requires coordinates: {name} <x> <y>"));
    };
    let (Ok(x), Ok(y)) = (x.parse::<u64>(), y.parse::<u64>()) else {
        return CmdOutcome::usage(format!(
            "{name} coordinates must be non-negative integers: {name} <x> <y>"
        ));
    };
    if let Err(error) = qmp_send(root, &pointer_command(x, y, click)) {
        return CmdOutcome::fail(error);
    }
    CmdOutcome::ok(
        json!({ "x": x, "y": y, "clicked": click }),
        format!(
            "Pointer {} ({x}, {y}).",
            if click { "clicked at" } else { "moved to" }
        ),
    )
}

fn update_check_outcome() -> CmdOutcome {
    match crate::update_check::fetch_latest_candidate(
        std::env::consts::OS,
        env!("CARGO_PKG_VERSION"),
    ) {
        Ok(Some(candidate)) => CmdOutcome::ok(
            json!({
                "update_available": true,
                "version": candidate.version,
                "asset": candidate.asset_name,
                "size": candidate.asset_size,
            }),
            format!(
                "Update available: {} (asset {}). Open the GUI to download it.",
                candidate.version, candidate.asset_name
            ),
        ),
        Ok(None) => CmdOutcome::ok(
            json!({ "update_available": false, "version": env!("CARGO_PKG_VERSION") }),
            String::from("Reims Studio is up to date."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(root, crate::portable_root());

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
        let command = key_chord_command("ctrl+enter").expect("chord");
        let keys: Vec<&str> = command["arguments"]["keys"]
            .as_array()
            .expect("keys")
            .iter()
            .map(|key| key["data"].as_str().expect("qcode"))
            .collect();
        assert_eq!(keys, ["ctrl", "ret"]);
        assert!(key_chord_command("ctrl++alt").is_err());
    }

    #[test]
    fn pointer_command_builds_move_and_click_events() {
        let click = pointer_command(10, 20, true);
        let events = click["arguments"]["events"].as_array().expect("events");
        assert_eq!(events.len(), 4);
        assert_eq!(events[0]["data"]["axis"], "x");
        assert_eq!(events[1]["data"]["value"], 20);
        assert_eq!(events[2]["data"]["down"], true);
        let motion = pointer_command(10, 20, false);
        assert_eq!(
            motion["arguments"]["events"]
                .as_array()
                .expect("events")
                .len(),
            2
        );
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
}
