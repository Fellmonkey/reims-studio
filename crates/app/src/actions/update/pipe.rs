//! Single-instance pipe requests: the one command layer for `--cli`.
//!
//! A request arrives as [`Message::PipeCommand`] from the request stream
//! (`crate::pipe_bridge`), exactly like a GUI action arrives from a widget.
//! The reducer validates it, answers the interactive commands (focus, ping,
//! autoinstall spawn) inline and runs everything else on a blocking worker;
//! the worker's outcome comes back as [`Message::PipeCommandFinished`],
//! which applies the GUI-side state effects and sends the response to the
//! waiting connection. No command ever mutates [`crate::Studio`] off the
//! reducer, and the reply is sent only after the state effects applied, so
//! a client that sees its answer also sees the GUI's half done.

use std::path::PathBuf;

use iced::Task;
use serde_json::json;

use crate::cli_cmd::CmdOutcome;
use crate::pipe_bridge::{PipeRequest, ReplySender};
use crate::pipe_proto::{Request, Response};
use crate::ui::theme::Tone;
use crate::{Message, Studio};

/// A VM lifecycle operation arriving over the pipe, by command words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VmPipeOp {
    Delete,
    Start,
    Restart,
    Resume,
    ForceStop,
    Create,
    Import,
    Set,
    StreamStart,
}

/// The lifecycle operation a request asks for, if any: `vm delete`,
/// `vm start` / `vm restart` / `vm resume` (the completion makes the GUI
/// adopt the just-launched VM and start its guest bridge), `vm
/// force-stop`, `vm stop` carrying `--force`, or a `vm create` / `vm
/// import` / `vm set`. Lifecycle operations hold the in-flight counter for
/// their whole run, which keeps the liveness watchdog from mistaking the
/// briefly missing QEMU pid for a crash.
fn vm_pipe_op(cmd: &[String], force: bool) -> Option<VmPipeOp> {
    match cmd {
        [verb, sub] if verb == "vm" && sub == "delete" => Some(VmPipeOp::Delete),
        [verb, sub] if verb == "vm" && sub == "start" => Some(VmPipeOp::Start),
        [verb, sub] if verb == "vm" && sub == "restart" => Some(VmPipeOp::Restart),
        [verb, sub] if verb == "vm" && sub == "resume" => Some(VmPipeOp::Resume),
        [verb, sub] if verb == "vm" && sub == "force-stop" => Some(VmPipeOp::ForceStop),
        [verb, sub] if verb == "vm" && sub == "stop" && force => Some(VmPipeOp::ForceStop),
        [verb, sub] if verb == "vm" && sub == "create" => Some(VmPipeOp::Create),
        [verb, sub] if verb == "vm" && sub == "import" => Some(VmPipeOp::Import),
        [verb, sub] if verb == "vm" && sub == "set" => Some(VmPipeOp::Set),
        [verb, sub] if verb == "stream" && sub == "start" => Some(VmPipeOp::StreamStart),
        _ => None,
    }
}

fn reply_outcome(request: &Request, reply: &ReplySender, outcome: &CmdOutcome) {
    let _ = reply.send(response_for(request, outcome));
}

/// Stream subcommands answered inline by the reducer: status, view, pause,
/// resume and `start` when no VM launch is needed (already active, running
/// without a session, suspended, or another session owns the slot). Returns
/// `None` only when `stream start` must launch a stopped VM on the worker.
fn stream_pipe_inline(
    studio: &mut Studio,
    request: &Request,
    reply: &ReplySender,
) -> Option<Task<Message>> {
    let vm = request
        .vm
        .as_deref()
        .unwrap_or(reims_engine_mgr::DEFAULT_VM)
        .to_owned();
    let outcome = match request.cmd.as_slice() {
        [verb, sub] if verb == "stream" => match sub.as_str() {
            "status" => Some(crate::cli_cmd::stream::status_outcome(studio, &vm)),
            "view" => Some(crate::cli_cmd::stream::view_outcome(
                studio,
                &vm,
                &request.args,
            )),
            "pause" => Some(crate::cli_cmd::stream::pause_outcome(studio, &vm)),
            "resume" => Some(crate::cli_cmd::stream::resume_outcome(studio, &vm)),
            "start" => crate::cli_cmd::stream::start_inline_outcome(studio, &vm, &request.args),
            other => Some(CmdOutcome::usage(format!(
                "unknown stream command: stream {other}\n{}",
                crate::cli_cmd::HELP
            ))),
        },
        _ => Some(CmdOutcome::usage(format!(
            "unknown stream command: {}\n{}",
            request.cmd.join(" "),
            crate::cli_cmd::HELP
        ))),
    };
    match outcome {
        Some(outcome) => {
            reply_outcome(request, reply, &outcome);
            Some(Task::none())
        }
        None => None,
    }
}

/// Refuses `vm suspend` while the named VM's Stream session is active; the
/// QMP socket belongs to the stream engine and suspend is not supported in
/// the Stream profile.
fn guard_pipe_vm_suspend(
    studio: &Studio,
    request: &Request,
    reply: &ReplySender,
) -> Option<Task<Message>> {
    if request.cmd.as_slice() != ["vm", "suspend"] {
        return None;
    }
    let vm = request
        .vm
        .as_deref()
        .unwrap_or(reims_engine_mgr::DEFAULT_VM);
    if !studio.stream.is_active_for(vm) {
        return None;
    }
    let message =
        format!("cannot suspend VM {vm} while its Stream session is active; stop the VM first");
    let outcome = CmdOutcome::fail_with(
        json!({ "error": message, "suspended": false, "vm": vm }),
        message,
    );
    reply_outcome(request, reply, &outcome);
    Some(Task::none())
}

/// Stream sessions are torn down before a VM lifecycle worker touches QMP
/// or the VM folder.
fn shutdown_stream_before_pipe(studio: &mut Studio, request: &Request) {
    let touches_vm = matches!(
        request.cmd.as_slice(),
        [verb, sub]
            if verb == "vm" && matches!(sub.as_str(), "stop" | "force-stop" | "restart" | "delete")
    );
    if !touches_vm {
        return;
    }
    let vm = request
        .vm
        .as_deref()
        .unwrap_or(reims_engine_mgr::DEFAULT_VM);
    crate::stream_session::shutdown_for(studio, vm);
}

/// Routes one pipe-domain message.
pub(super) fn on_pipe(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::PipeCommand(pipe_request) => on_pipe_command(studio, pipe_request),
        Message::PipeCommandFinished {
            request,
            outcome,
            reply,
        } => on_pipe_command_finished(studio, request, outcome, reply),
        _ => Task::none(),
    }
}

/// Answers the commands that are pure UI work inline and hands everything
/// else to the shared CLI executor on a blocking worker.
fn on_pipe_command(studio: &mut Studio, pipe_request: PipeRequest) -> Task<Message> {
    let PipeRequest { request, reply } = pipe_request;
    // Re-validate the v2 VM target here: the client validates its own
    // `--vm` flag, but a hand-crafted request must never reach a path
    // join. An unsafe name is a usage error in the reply, not a silent
    // run against some default.
    if let Some(vm) = &request.vm
        && !reims_core::contracts::is_safe_name(vm)
    {
        let _ = reply.send(Response {
            v: request.v,
            id: request.id,
            ok: false,
            data: None,
            error: Some(String::from(
                "--vm requires a VM folder name (a safe single path component)",
            )),
            // Usage error, same code a local run would return.
            code: Some(2),
            human: None,
        });
        return Task::none();
    }
    if request.cmd.as_slice() == ["focus"] {
        let _ = reply.send(ok_response(&request, json!({ "focused": true })));
        // The same task the tray's Open item returns: bring the window back.
        return crate::tray::tray_open_task(studio);
    }
    // Liveness ping for `--background`/`--start-vm` second launches: answer
    // ok without focusing, so a background relaunch exits silently in the
    // newcomer and never steals focus here.
    if request.cmd.as_slice() == ["ping"] {
        let _ = reply.send(ok_response(&request, json!({ "pong": true })));
        return Task::none();
    }
    if request.cmd.as_slice() == ["launch_app"] {
        return on_pipe_launch_app(studio, request, &reply);
    }
    if request.cmd.as_slice() == ["install_app"] {
        return super::apps::pipe::on_pipe_install_app(studio, request, &reply);
    }
    if request.cmd.as_slice() == ["app", "install"] {
        return super::apps::pipe::on_pipe_install_app(studio, request, &reply);
    }
    if request.cmd.as_slice() == ["app", "open"] {
        return super::apps::pipe::on_pipe_app_open(studio, request, &reply);
    }
    if request.cmd.as_slice() == ["app", "remove"] {
        return super::apps::pipe::on_pipe_app_remove(studio, request, &reply);
    }
    if request.cmd.as_slice() == ["app", "sync"] {
        return super::apps::pipe::on_pipe_app_sync(studio, request, &reply);
    }
    // `vm autoinstall start|resume`: the worker thread must live in this
    // (the GUI) process, so spawn it here and answer at once — the direct
    // execution path refuses GUI-less starts honestly. The spawn itself
    // returns immediately; the install runs on its own worker.
    if request.cmd.len() == 2
        && request.cmd[0] == "vm"
        && request.cmd[1] == "autoinstall"
        && matches!(
            request.args.first().map(String::as_str),
            Some("start" | "resume")
        )
    {
        let resume = request.args.first().map(String::as_str) == Some("resume");
        let target_vm = request
            .vm
            .clone()
            .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
        let outcome =
            crate::cli_cmd::autoinstall_pipe_spawn(&studio.portable_root, &target_vm, resume);
        let _ = reply.send(response_for(&request, &outcome));
        return Task::none();
    }
    // `guest reinstall` and `guest enable|disable` are GUI actions, not
    // standalone CLI work: run the exact Message the dashboard controls
    // send (see [`guest_pipe_message`]) instead of a second implementation.
    if request.cmd.first().map(String::as_str) == Some("guest")
        && let Some(task) = guest_pipe_message(studio, &request, &reply)
    {
        return task;
    }
    if request.cmd.first().map(String::as_str) == Some("stream") {
        if let Some(task) = stream_pipe_inline(studio, &request, &reply) {
            return task;
        }
        studio.pipe.op_inflight = studio.pipe.op_inflight.saturating_add(1);
        return Task::future(run_pipe_command(
            studio.portable_root.clone(),
            request,
            reply,
        ));
    }
    if let Some(task) = guard_pipe_vm_suspend(studio, &request, &reply) {
        return task;
    }
    shutdown_stream_before_pipe(studio, &request);
    if vm_pipe_op(&request.cmd, request.force).is_some() {
        studio.pipe.op_inflight = studio.pipe.op_inflight.saturating_add(1);
    }
    Task::future(run_pipe_command(
        studio.portable_root.clone(),
        request,
        reply,
    ))
}

/// `launch_app` (pipe protocol v4): validates the target and the target VM,
/// answers `ok` as soon as the request is accepted (the VM start / wake /
/// launch flow itself runs asynchronously in [`crate::launch_app`]) so the
/// client process can exit while the GUI keeps working.
fn on_pipe_launch_app(studio: &mut Studio, request: Request, reply: &ReplySender) -> Task<Message> {
    let vm = request.vm.clone().unwrap_or_else(|| studio.vm.name.clone());
    let target = request
        .target
        .clone()
        .or_else(|| match request.args.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        });
    let Some(target) = target.filter(|target| crate::launch_app::validate_target(target)) else {
        let message = String::from(
            "launch_app needs a target: a bundle id (com.apple.Safari) or an absolute .app path",
        );
        let _ = reply.send(Response {
            v: request.v,
            id: request.id,
            ok: false,
            data: Some(json!({ "error": message })),
            error: Some(message),
            code: Some(2),
            human: None,
        });
        return Task::none();
    };
    if crate::read_vm_config(&studio.portable_root, &vm).is_err() {
        let message = format!("no virtual machine named {vm}");
        let _ = reply.send(Response {
            v: request.v,
            id: request.id,
            ok: false,
            data: Some(json!({ "error": message, "vm": vm })),
            error: Some(message.clone()),
            code: Some(1),
            human: None,
        });
        return Task::none();
    }
    let _ = reply.send(Response {
        v: request.v,
        id: request.id,
        ok: true,
        data: Some(json!({ "accepted": true, "vm": vm.clone(), "target": target.clone() })),
        error: None,
        code: None,
        human: Some(format!("Opening {target} in VM {vm}")),
    });
    crate::launch_app::start(
        studio,
        crate::launch_app::LaunchIntent {
            vm: Some(vm),
            target,
        },
    )
}

/// Drives a `guest` pipe request through its GUI message and answers it.
///
/// Returns the message handler's task when the request was served here,
/// `None` when the shared executor owns it (`guest status`, and
/// `guest enable|disable` for another VM, which is a pure config write).
/// Applying the message before replying keeps the pipe contract: a client
/// that sees its answer also sees the GUI's half done.
fn guest_pipe_message(
    studio: &mut Studio,
    request: &Request,
    reply: &ReplySender,
) -> Option<Task<Message>> {
    let verb = request.cmd.get(1).map(String::as_str)?;
    let target = request.vm.as_deref().unwrap_or(&studio.vm.name);
    let message = match verb {
        // The reinstall acts on this instance's bridge, so a `--vm` naming
        // another VM is refused instead of applied to the wrong one.
        "reinstall" if target != studio.vm.name => {
            let message = format!(
                "guest reinstall acts on the running VM ({}), not {target}; start {target} first",
                studio.vm.name
            );
            let outcome = CmdOutcome::fail_with(
                json!({ "vm": target, "reinstalled": false, "error": message }),
                message,
            );
            let _ = reply.send(response_for(request, &outcome));
            return Some(Task::none());
        }
        "reinstall" => Message::ReinstallGuestAgent,
        // The switch edits the active VM's form (and retunes its running
        // bridge); another VM's policy is saved by the executor instead.
        "enable" if target == studio.vm.name && studio.vm_config.is_some() => {
            Message::SetClipboardEnabled(true)
        }
        "disable" if target == studio.vm.name && studio.vm_config.is_some() => {
            Message::SetClipboardEnabled(false)
        }
        // The shared executor saves another VM's `vm.toml`; retune that
        // VM's live bridge handle here so the change takes effect without
        // restarting its bridge.
        "enable" | "disable" if target != studio.vm.name => {
            if let Ok(config) = crate::read_vm_config(&studio.portable_root, target) {
                let mut policy = reims_core::prelude::effective_clipboard_policy(&config);
                policy.enabled = verb == "enable";
                crate::bridge::sessions::retune_vm_handles(
                    studio,
                    target,
                    None,
                    Some(policy),
                    None,
                );
            }
            return None;
        }
        _ => return None,
    };
    let before = studio.form.clipboard.enabled;
    let task = super::update(studio, message);
    let outcome = if verb == "reinstall" {
        reinstall_pipe_outcome(studio)
    } else {
        clipboard_switch_pipe_outcome(studio, before)
    };
    let _ = reply.send(response_for(request, &outcome));
    Some(task)
}

/// English rendering of a stored notice: CLI output stays English by
/// decision (docs/I18N.md), whatever the GUI's locale is.
fn english_notice(studio: &Studio) -> String {
    studio
        .status
        .resolve(&crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH))
}

/// The reply for a served reinstall: the message's own status decides
/// success (`ReinstallGuestAgent` always sets it).
fn reinstall_pipe_outcome(studio: &Studio) -> CmdOutcome {
    let text = english_notice(studio);
    if studio.status.tone == Tone::Error {
        CmdOutcome::fail_with(
            json!({ "vm": studio.vm.name, "reinstalled": false, "error": text }),
            text,
        )
    } else {
        CmdOutcome::ok(json!({ "vm": studio.vm.name, "reinstalled": true }), text)
    }
}

/// The reply for the served clipboard master switch, read back from the
/// cached config the GUI save updated (the form value on a failed save).
fn clipboard_switch_pipe_outcome(studio: &Studio, before: bool) -> CmdOutcome {
    let now = studio
        .vm_config
        .as_ref()
        .map(|config| reims_core::prelude::effective_clipboard_policy(config).enabled)
        .unwrap_or(studio.form.clipboard.enabled);
    if studio.status.tone == Tone::Error {
        let text = english_notice(studio);
        return CmdOutcome::fail_with(
            json!({ "vm": studio.vm.name, "enabled": now, "error": text }),
            text,
        );
    }
    CmdOutcome::ok(
        json!({ "vm": studio.vm.name, "enabled": now, "changed": now != before }),
        format!(
            "Clipboard sync {} for VM {}.",
            if now { "enabled" } else { "disabled" },
            studio.vm.name
        ),
    )
}

/// The blocking half of a pipe command, on a worker: runs the shared CLI
/// executor and reports its outcome as the completion message.
///
/// Kept as a plain future (not inlined into the [`Task`]) so tests can run
/// exactly the work the iced executor would run and feed the produced
/// message back through the reducer.
pub(crate) async fn run_pipe_command(
    root: PathBuf,
    request: Request,
    reply: ReplySender,
) -> Message {
    let flags = crate::cli_cmd::flags_from_request(&request);
    let worker = request.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        crate::cli_cmd::execute_served(&root, &worker.cmd, &worker.args, &flags)
    })
    .await
    .unwrap_or_else(|error| CmdOutcome::fail(format!("pipe command worker failed: {error}")));
    Message::PipeCommandFinished {
        request,
        outcome,
        reply,
    }
}

/// Applies the GUI-side effects of a finished pipe command, then answers it.
fn on_pipe_command_finished(
    studio: &mut Studio,
    request: Request,
    mut outcome: CmdOutcome,
    reply: ReplySender,
) -> Task<Message> {
    let flags = crate::cli_cmd::flags_from_request(&request);
    let op = vm_pipe_op(&request.cmd, request.force);
    // Only the finishing lifecycle op may release its hold: a status request
    // completing alongside it (or a second overlapping lifecycle op) must
    // leave the suppression in place for the operations still running.
    if op.is_some() {
        studio.pipe.op_inflight = studio.pipe.op_inflight.saturating_sub(1);
    }
    let target = flags.vm.as_deref().unwrap_or(reims_engine_mgr::DEFAULT_VM);
    let mut task = Task::none();
    if request.cmd.as_slice() == ["stream", "start"] {
        if outcome.code == 0 {
            match crate::stream_session::complete_pipe_start(studio, target, &outcome.data) {
                Ok(bridge_task) => {
                    crate::cli_cmd::stream::merge_status(&mut outcome, studio, target);
                    task = bridge_task;
                }
                Err(error) => {
                    let message =
                        format!("VM {target} started but the Stream engine failed: {error}");
                    let stop = crate::stream_session::fail_stream_start(studio, target, &error);
                    outcome = CmdOutcome::fail_with(
                        json!({ "error": message, "name": target, "started": false }),
                        message,
                    );
                    task = stop;
                }
            }
        }
        reply_outcome(&request, &reply, &outcome);
        return task;
    }
    if outcome.code == 0 {
        // First-launch automation: a successful pipe-driven start of a VM
        // whose saved config carries an accepted autoinstall intent (and
        // which was never started) spawns its worker in the GUI process.
        if request.cmd.first().map(String::as_str) == Some("vm")
            && matches!(
                request.cmd.get(1).map(String::as_str),
                Some("start" | "restart")
            )
        {
            crate::cli_cmd::autoinstall_after_vm_start(&studio.portable_root, target);
        }
        // Reconcile the GUI with the VM the command just changed, but only
        // when it is the VM this studio shows: a `--vm other-vm` command
        // must never rewrite the active VM's state.
        if target == studio.vm.name {
            match op {
                Some(VmPipeOp::Delete) => {
                    task = super::vm::apply_vm_deleted(studio, request.keep_files);
                }
                Some(VmPipeOp::Start | VmPipeOp::Restart | VmPipeOp::Resume) => {
                    // Same engine source as the boot and tick adoption doors.
                    let engine = crate::vm::adoption_engine_id(
                        &studio.portable_root,
                        &studio.vm.name,
                        studio.installed_engine_id.as_deref(),
                    );
                    let adoption = crate::adopted_vm_started_at(
                        &studio.portable_root,
                        &studio.vm.name,
                        engine.as_deref(),
                    );
                    if let Some(notice) = adoption.notice {
                        studio.push_log(notice);
                    }
                    let started = adoption.started_at.unwrap_or_else(std::time::Instant::now);
                    task = super::vm::adopt_running_vm(studio, started);
                    if matches!(op, Some(VmPipeOp::Start | VmPipeOp::Restart))
                        && let Ok(config) =
                            crate::vm::read_vm_config(&studio.portable_root, &studio.vm.name)
                        && let Some(view) = config.default_view_mode.stream_view()
                    {
                        let vm_name = studio.vm.name.clone();
                        match crate::stream_session::attach_session(studio, &vm_name, &config, view)
                        {
                            Ok(bridge_task) => task = Task::batch([task, bridge_task]),
                            Err(error) => {
                                let stop = crate::stream_session::fail_stream_start(
                                    studio, &vm_name, &error,
                                );
                                outcome = CmdOutcome::fail_with(
                                    json!({
                                        "error": error,
                                        "name": vm_name,
                                        "started": false,
                                    }),
                                    error,
                                );
                                task = Task::batch([task, stop]);
                            }
                        }
                    }
                }
                Some(VmPipeOp::Create | VmPipeOp::Import | VmPipeOp::Set) => {
                    // The command rewrote vm.toml under the cached state:
                    // reload it so the dashboard shows what the CLI saved.
                    studio.vm_config =
                        crate::load_vm_config(&studio.portable_root, &studio.vm.name);
                }
                Some(VmPipeOp::ForceStop | VmPipeOp::StreamStart) | None => {}
            }
        }
    }
    let _ = reply.send(response_for(&request, &outcome));
    task
}

/// An ok response carrying `data`.
fn ok_response(request: &Request, data: serde_json::Value) -> Response {
    Response {
        v: request.v,
        id: request.id,
        ok: true,
        data: Some(data),
        error: None,
        code: None,
        human: None,
    }
}

/// The connection-facing response for one executor outcome.
///
/// `data` is the command's structured payload, unchanged; `human` is the
/// same terminal rendering the local executor would print, so a text-mode
/// `--cli` client of the running instance sees what an in-process run
/// shows. Machine consumers keep reading `data` (and `error`).
fn response_for(request: &Request, outcome: &CmdOutcome) -> Response {
    Response {
        v: request.v,
        id: request.id,
        ok: outcome.code == 0,
        data: Some(outcome.data.clone()),
        error: (outcome.code != 0).then(|| outcome.human.clone()),
        // Carries the reason a failure failed: without it a served usage
        // error flattened to exit 1 instead of the local 2.
        code: (outcome.code != 0).then_some(outcome.code),
        human: (!outcome.human.is_empty()).then(|| outcome.human.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use reims_core::prelude::{VmConfig, load_toml};

    use super::{VmPipeOp, vm_pipe_op};
    use crate::pipe_bridge::{PipeRequest, ReplySender};
    use crate::pipe_proto::{Request, Response};
    use crate::{Field, Message, Studio, test_support::boot_with_root, update};

    /// Writes the active VM's `vm.toml` (plus a settings file, which the
    /// lifecycle commands read) and returns the VM config path.
    fn vm_fixture(studio: &Studio) -> PathBuf {
        let settings = studio.portable_root.join("settings.toml");
        if !settings.exists() {
            std::fs::write(
                &settings,
                "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
            )
            .expect("settings");
        }
        let vm_dir = studio.portable_root.join("vms").join(&studio.vm.name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let path = vm_dir.join("vm.toml");
        let config = VmConfig::new(studio.vm.name.clone());
        crate::fsutil::write_toml(&path, &config).expect("vm.toml");
        path
    }

    fn saved(path: &Path) -> VmConfig {
        load_toml(path).expect("vm.toml")
    }

    /// Drives one worker request exactly as the event loop would: the
    /// request message through `update`, then the worker future the spawned
    /// task runs, then its completion message through `update`.
    async fn drive(studio: &mut Studio, request: Request) -> Response {
        let (reply, reply_rx) = std::sync::mpsc::channel();
        let _task = update(
            studio,
            Message::PipeCommand(PipeRequest {
                request: request.clone(),
                reply: reply.clone(),
            }),
        );
        let completion =
            super::run_pipe_command(studio.portable_root.clone(), request, reply).await;
        let _task = update(studio, completion);
        reply_rx.recv().expect("the reducer answers the request")
    }

    /// Drives a request the reducer answers without a worker; returns the
    /// handler task's units and the response.
    fn drive_inline(studio: &mut Studio, request: Request) -> (usize, Response) {
        let (reply, reply_rx) = std::sync::mpsc::channel();
        let task = update(studio, Message::PipeCommand(PipeRequest { request, reply }));
        let units = task.units();
        drop(task);
        (
            units,
            reply_rx.recv().expect("the reducer answers the request"),
        )
    }

    /// The `vm set --cpus N` request for the active VM, driven to completion.
    async fn drive_pipe_set(studio: &mut Studio, cpus: &str) -> Response {
        let mut request = Request::new(
            &["vm", "set"],
            vec![String::from("--cpus"), cpus.to_owned()],
            true,
            false,
        );
        request.vm = Some(studio.vm.name.clone());
        let response = drive(studio, request).await;
        assert_eq!(studio.pipe.op_inflight, 0, "the completion releases the op");
        response
    }

    #[tokio::test]
    async fn a_pipe_vm_set_through_update_reaches_disk_and_the_cached_config() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let path = vm_fixture(&studio);
        studio.vm_config = crate::load_vm_config(directory.path(), &studio.vm.name);

        let response = drive_pipe_set(&mut studio, "2").await;

        assert!(response.ok, "{response:?}");
        assert_eq!(saved(&path).vcpus, 2);
        assert_eq!(
            studio.vm_config.as_ref().expect("cached config").vcpus,
            2,
            "the completion reloads the cached config from disk"
        );
    }

    /// The defined order between a GUI edit and a pipe command on the same
    /// VM is their message order: each runs to completion before the next
    /// is delivered, so the later one wins both on disk and in the cache.
    #[tokio::test]
    async fn a_gui_edit_and_a_pipe_command_touch_the_same_vm_in_message_order() {
        // GUI first, pipe last.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let path = vm_fixture(&studio);
        studio.vm_config = crate::load_vm_config(directory.path(), &studio.vm.name);
        let _task = update(&mut studio, Message::Edit(Field::Vcpus, String::from("8")));
        let _task = update(&mut studio, Message::SaveVmSizing);
        assert_eq!(saved(&path).vcpus, 8);
        let response = drive_pipe_set(&mut studio, "2").await;
        assert!(response.ok, "{response:?}");
        assert_eq!(saved(&path).vcpus, 2, "the later pipe command wins on disk");
        assert_eq!(
            studio.vm_config.as_ref().expect("cached").vcpus,
            2,
            "and in the cached config"
        );

        // Pipe first, GUI last.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let path = vm_fixture(&studio);
        studio.vm_config = crate::load_vm_config(directory.path(), &studio.vm.name);
        let response = drive_pipe_set(&mut studio, "2").await;
        assert!(response.ok, "{response:?}");
        let _task = update(&mut studio, Message::Edit(Field::Vcpus, String::from("8")));
        let _task = update(&mut studio, Message::SaveVmSizing);
        assert_eq!(saved(&path).vcpus, 8, "the later GUI edit wins on disk");
        assert_eq!(
            studio.vm_config.as_ref().expect("cached").vcpus,
            8,
            "and in the cached config"
        );
    }

    /// A ping answers ok but schedules no UI work: a `--background`
    /// second launch must exit silently without stealing focus.
    #[test]
    fn a_ping_answers_without_a_focus_task() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.tray.hidden = true;
        let (units, response) = drive_inline(
            &mut studio,
            Request::new(&["ping"], Vec::new(), false, false),
        );
        assert_eq!(units, 0, "ping schedules no UI work");
        assert!(studio.tray.hidden, "ping never touches the window");
        assert_eq!(response.data.expect("data")["pong"], true);
    }

    /// Focus is a UI action now: the reducer brings the window back
    /// directly instead of flagging an atomic for the next tick.
    #[test]
    fn a_focus_request_restores_the_window_in_the_reducer() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.tray.hidden = true;
        let (units, response) = drive_inline(
            &mut studio,
            Request::new(&["focus"], Vec::new(), false, false),
        );
        assert!(units > 0, "focus schedules the window restore");
        assert!(!studio.tray.hidden, "the window state flipped inline");
        assert_eq!(response.data.expect("data")["focused"], true);
    }

    /// A hand-crafted request must never reach a path join: the reducer
    /// refuses an unsafe `--vm` target without executing anything.
    #[test]
    fn an_unsafe_vm_target_is_refused_without_running() {
        let (_root, mut studio) = crate::test_support::test_studio();
        let mut request = Request::new(&["vm", "status"], Vec::new(), true, false);
        request.vm = Some(String::from("../escape"));
        let (units, response) = drive_inline(&mut studio, request);
        assert_eq!(units, 0, "an unsafe target is never executed");
        assert!(!response.ok);
        assert!(
            response
                .error
                .expect("error")
                .contains("--vm requires a VM folder name")
        );
    }

    /// A pipe delete applies the same GUI reset as the dashboard's own
    /// deletion, and only after the command succeeded.
    #[tokio::test]
    async fn a_pipe_delete_through_update_resets_the_gui_vm_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let path = vm_fixture(&studio);
        studio.vm_config = crate::load_vm_config(directory.path(), &studio.vm.name);
        studio.vm.launched = true;
        let mut request = Request::new(&["vm", "delete"], Vec::new(), true, true);
        request.vm = Some(studio.vm.name.clone());

        let response = drive(&mut studio, request).await;

        assert!(response.ok, "{response:?}");
        assert!(!studio.vm.launched);
        assert!(
            studio.vm_config.is_none(),
            "the deleted VM's cached config is dropped"
        );
        assert!(!path.exists(), "the VM folder is gone");
    }

    /// `--keep-files` keeps the VM folder and its cached config; the event
    /// codes are gone, so the completion itself carries the distinction.
    #[tokio::test]
    async fn a_keep_files_pipe_delete_keeps_the_cached_config() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let path = vm_fixture(&studio);
        studio.vm_config = crate::load_vm_config(directory.path(), &studio.vm.name);
        let mut request = Request::new(&["vm", "delete"], Vec::new(), true, true);
        request.vm = Some(studio.vm.name.clone());
        request.keep_files = true;

        let response = drive(&mut studio, request).await;

        assert!(response.ok, "{response:?}");
        assert!(
            studio.vm_config.is_some(),
            "keep-files keeps the cached config"
        );
        assert!(path.exists(), "keep-files keeps the VM folder itself");
    }

    /// Per-command option groups cross the pipe and are rebuilt for the
    /// executor: an invalid value or a conflict is a usage error in the
    /// reply, never a silently ignored flag.
    #[tokio::test]
    async fn per_command_option_errors_answer_the_request() {
        use crate::cli_cmd::CommandOptions;

        let cases = [
            (
                {
                    let mut request =
                        Request::new(&["key"], vec![String::from("esc")], false, false);
                    request.options = CommandOptions::Keymap {
                        keymap: None,
                        invalid: true,
                    };
                    request
                },
                "--keymap requires a value",
            ),
            (
                {
                    let mut request = Request::new(&["update", "check"], Vec::new(), false, false);
                    request.options = CommandOptions::UpdateCheck {
                        channel: None,
                        invalid: true,
                    };
                    request
                },
                "--channel expects one of",
            ),
            (
                {
                    let mut request = Request::new(&["vm", "start"], Vec::new(), false, false);
                    request.options = CommandOptions::Conflict {
                        first: String::from("--keymap"),
                        second: String::from("--channel"),
                    };
                    request
                },
                "cannot be combined",
            ),
        ];
        for (request, expected) in cases {
            let directory = tempfile::tempdir().expect("temp dir");
            let mut studio = boot_with_root(directory.path());
            let response = drive(&mut studio, request).await;
            assert!(!response.ok);
            let error = response.error.expect("usage error reply");
            assert!(error.contains(expected), "{error}");
        }
    }

    /// A reply channel whose receiver is dropped: the send result is
    /// ignored, exactly like a client that already went away.
    fn detached_reply() -> ReplySender {
        std::sync::mpsc::channel().0
    }

    /// A non-lifecycle completion must not release the liveness hold: a
    /// `vm status` finishing while `vm force-stop` runs keeps the counter
    /// pending, so the watchdog still suppresses misses.
    #[test]
    fn a_status_completion_keeps_a_lifecycle_op_pending() {
        let (_root, mut studio) = crate::test_support::test_studio();
        let lifecycle = Request::new(&["vm", "force-stop"], Vec::new(), false, false);
        let _task = update(
            &mut studio,
            Message::PipeCommand(PipeRequest {
                request: lifecycle.clone(),
                reply: detached_reply(),
            }),
        );
        assert_eq!(studio.pipe.op_inflight, 1, "the lifecycle op holds it");

        let _task = update(
            &mut studio,
            Message::PipeCommandFinished {
                request: Request::new(&["vm", "status"], Vec::new(), false, false),
                outcome: crate::cli_cmd::CmdOutcome::fail("status failed"),
                reply: detached_reply(),
            },
        );
        assert_eq!(
            studio.pipe.op_inflight, 1,
            "a status completion must not clear the lifecycle hold"
        );

        let _task = update(
            &mut studio,
            Message::PipeCommandFinished {
                request: lifecycle,
                outcome: crate::cli_cmd::CmdOutcome::fail("stop failed"),
                reply: detached_reply(),
            },
        );
        assert_eq!(
            studio.pipe.op_inflight, 0,
            "the lifecycle answer releases it"
        );
    }

    /// Two overlapping lifecycle requests hold the counter until both
    /// answer: the first completion must not re-enable liveness misses
    /// while the second op still runs.
    #[test]
    fn overlapping_lifecycle_ops_stay_pending_until_both_finish() {
        let (_root, mut studio) = crate::test_support::test_studio();
        let first = Request::new(&["vm", "force-stop"], Vec::new(), false, false);
        let second = Request::new(&["vm", "restart"], Vec::new(), false, false);
        for request in [first.clone(), second.clone()] {
            let _task = update(
                &mut studio,
                Message::PipeCommand(PipeRequest {
                    request,
                    reply: detached_reply(),
                }),
            );
        }
        assert_eq!(studio.pipe.op_inflight, 2);

        let _task = update(
            &mut studio,
            Message::PipeCommandFinished {
                request: first,
                outcome: crate::cli_cmd::CmdOutcome::fail("first failed"),
                reply: detached_reply(),
            },
        );
        assert_eq!(studio.pipe.op_inflight, 1, "the second op still holds it");

        let _task = update(
            &mut studio,
            Message::PipeCommandFinished {
                request: second,
                outcome: crate::cli_cmd::CmdOutcome::fail("second failed"),
                reply: detached_reply(),
            },
        );
        assert_eq!(studio.pipe.op_inflight, 0, "both lifecycle ops finished");
    }

    /// `guest reinstall` is served by the reducer itself: it runs the
    /// dashboard's `Message::ReinstallGuestAgent`, whose own status is the
    /// reply (an invalid bridge port refuses with the GUI's exact wording).
    #[test]
    fn a_pipe_guest_reinstall_runs_the_dashboard_message() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.form.bridge_port = String::from("not-a-port");

        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["guest", "reinstall"], Vec::new(), true, false),
        );

        assert!(!response.ok, "{response:?}");
        assert!(
            response
                .error
                .expect("error")
                .contains("Bridge port is invalid"),
            "the reply carries the dashboard handler's own error"
        );
        assert_eq!(studio.status.tone, crate::ui::theme::Tone::Error);
        assert!(studio.status.text.contains("Bridge port is invalid"));
    }

    /// The success half of the same path: with a valid port the message
    /// refreshes the staged agent files (the share copy the guest pulls).
    /// A dev build without the embedded binaries refuses instead, which the
    /// existing prepare tests cover.
    #[test]
    fn a_pipe_guest_reinstall_prepares_the_share_when_binaries_are_bundled() {
        if crate::vm::GUEST_AGENT_BIN.is_empty() {
            return;
        }
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.form.bridge_port = String::from("8080");

        let (units, response) = drive_inline(
            &mut studio,
            Request::new(&["guest", "reinstall"], Vec::new(), true, false),
        );

        assert!(response.ok, "{response:?}");
        assert!(units > 0, "the clipboard write task is scheduled");
        assert!(
            studio
                .portable_root
                .join("guest-tools")
                .join(&studio.vm.name)
                .join("reims-clip-agent.plist")
                .is_file(),
            "the message refreshed the staged agent files"
        );
    }

    /// `guest disable|enable` is the clipboard card's master switch: the
    /// pipe drives the GUI message, so the form flips and the policy lands
    /// in vm.toml exactly like a click on the toggle.
    #[test]
    fn a_pipe_guest_disable_flips_the_gui_switch_and_saves_the_policy() {
        use reims_core::prelude::effective_clipboard_policy;

        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let path = vm_fixture(&studio);
        studio.vm_config = crate::load_vm_config(directory.path(), &studio.vm.name);
        assert!(studio.form.clipboard.enabled);

        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["guest", "disable"], Vec::new(), true, false),
        );

        assert!(response.ok, "{response:?}");
        assert_eq!(response.data.expect("data")["enabled"], false);
        assert!(!studio.form.clipboard.enabled, "the GUI switch is off");
        assert!(
            !effective_clipboard_policy(&saved(&path)).enabled,
            "the policy is saved"
        );

        // The same request in the other direction switches it back.
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["guest", "enable"], Vec::new(), true, false),
        );
        assert!(response.ok, "{response:?}");
        assert_eq!(response.data.expect("data")["enabled"], true);
        assert!(studio.form.clipboard.enabled);
        assert!(effective_clipboard_policy(&saved(&path)).enabled);
    }

    /// `guest status` stays on the shared executor: the reply is the CLI's
    /// status JSON, here against a closed bridge port.
    #[tokio::test]
    async fn a_pipe_guest_status_answers_with_the_status_json() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        vm_fixture(&studio);
        std::fs::write(
            directory.path().join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 1\nqmp_port = 4444\n",
        )
        .expect("settings");

        let response = drive(
            &mut studio,
            Request::new(&["guest", "status"], Vec::new(), true, false),
        )
        .await;

        assert!(response.ok, "{response:?}");
        let data = response.data.expect("data");
        assert_eq!(data["vm"], reims_engine_mgr::DEFAULT_VM);
        assert_eq!(data["enabled"], true);
        assert_eq!(
            data["expected_version"],
            crate::vm::GUEST_AGENT_EXPECTED_VERSION
        );
        assert!(data["installed_version"].is_null());
        assert_eq!(data["agent"], "unknown");
        assert_eq!(data["bridge"]["port"], 1);
        assert_eq!(data["bridge"]["reachable"], false);
    }

    /// `launch_app` (pipe v4): a valid request is accepted at once and the
    /// asynchronous flow reports its terminal failure through the status,
    /// log and tray attention channel.
    #[test]
    fn a_pipe_launch_app_request_is_accepted_and_failures_are_reported() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        vm_fixture(&studio);
        let mut request = Request::new(&["launch_app"], Vec::new(), false, false);
        request.vm = Some(studio.vm.name.clone());
        request.target = Some(String::from("com.apple.Safari"));
        let (units, response) = drive_inline(&mut studio, request);
        assert_eq!(units, 0, "acceptance is answered inline");
        assert!(response.ok, "{response:?}");
        let data = response.data.expect("data");
        assert_eq!(data["accepted"], true);
        assert_eq!(data["target"], "com.apple.Safari");
        assert_eq!(studio.status.tone, crate::ui::theme::Tone::Error);
        assert!(studio.launch_app.has_attention());
        assert!(!studio.launch_app.is_active(), "no orphan pending flow");
        let log = studio.logs.page(0, studio.logs.len());
        assert!(log.contains("App windows need a newer engine"), "{log}");
    }

    /// `launch_app` validates its target and VM before accepting.
    #[test]
    fn a_pipe_launch_app_rejects_bad_targets_and_unknown_vms() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        vm_fixture(&studio);

        let mut bad_target = Request::new(&["launch_app"], Vec::new(), false, false);
        bad_target.target = Some(String::from("not a target"));
        let (units, response) = drive_inline(&mut studio, bad_target);
        assert_eq!(units, 0);
        assert!(!response.ok);
        assert_eq!(response.code, Some(2));
        assert!(!studio.launch_app.has_attention());

        let mut unknown_vm = Request::new(&["launch_app"], Vec::new(), false, false);
        unknown_vm.vm = Some(String::from("ghost"));
        unknown_vm.target = Some(String::from("com.apple.Safari"));
        let (units, response) = drive_inline(&mut studio, unknown_vm);
        assert_eq!(units, 0);
        assert!(!response.ok);
        assert_eq!(response.code, Some(1));
        assert!(
            response
                .error
                .expect("error")
                .contains("no virtual machine named ghost")
        );
        assert!(!studio.launch_app.is_active());
    }

    #[test]
    fn vm_pipe_op_classifies_only_lifecycle_commands() {
        let cmd = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "delete"]), false),
            Some(VmPipeOp::Delete)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "start"]), false),
            Some(VmPipeOp::Start)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "restart"]), false),
            Some(VmPipeOp::Restart)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "resume"]), false),
            Some(VmPipeOp::Resume)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "force-stop"]), false),
            Some(VmPipeOp::ForceStop)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "stop"]), true),
            Some(VmPipeOp::ForceStop)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "create"]), false),
            Some(VmPipeOp::Create)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "import"]), false),
            Some(VmPipeOp::Import)
        );
        assert_eq!(vm_pipe_op(&cmd(&["vm", "set"]), false), Some(VmPipeOp::Set));
        assert_eq!(vm_pipe_op(&cmd(&["vm", "stop"]), false), None);
        assert_eq!(vm_pipe_op(&cmd(&["vm", "status"]), true), None);
        assert_eq!(vm_pipe_op(&cmd(&["focus"]), true), None);
    }
}
