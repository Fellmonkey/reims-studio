//! `--launch-app` reducer half: open an app in a VM in App windows mode.
//!
//! The pure state machine lives in the private `flow` submodule; this file
//! turns its effects into iced tasks, reuses the existing Stream
//! start/attach path, and reports terminal outcomes through localized
//! notices, logs and the tray attention badge.
//!
//! The actual guest launch is deliberately behind one narrow hand-off,
//! [`request_app_open`]: until the app registry/job service is wired this
//! build returns [`LaunchSinkResult::NotWired`] and says so in the status
//! line. Wiring the registry replaces only that function body.

pub(crate) mod flow;

pub(crate) use flow::{
    InstallIntent, LaunchAppState, LaunchIntent, LaunchSinkResult, RequestKind,
    validate_install_intent, validate_install_target, validate_intent, validate_target,
};
use flow::{LaunchEffect, LaunchEvent, LaunchFacts, LaunchFailure, LaunchOutcome};

use std::collections::VecDeque;
use std::path::Path;
use std::time::Instant;

use iced::Task;
use reims_core::prelude::StreamView;

use crate::i18n::{make_args, owned_arg, str_arg};
use crate::pipe_proto::{PipeAttempt, Request, try_request};
use crate::state::Stage;
use crate::stream_session;
use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::{Message, Studio};

/// Sends a launch request to the instance already serving `root`.
pub(crate) fn send_to_existing(root: &Path, intent: &LaunchIntent) -> PipeAttempt {
    let mut request = Request::new(&["launch_app"], Vec::new(), false, false);
    request.vm = intent.vm.clone();
    request.target = Some(intent.target.clone());
    try_request(root, &request)
}

/// Sends an install request to the instance already serving `root`.
pub(crate) fn send_install_to_existing(root: &Path, intent: &InstallIntent) -> PipeAttempt {
    let mut request = Request::new(&["install_app"], vec![intent.path.clone()], false, false);
    request.vm = intent.vm.clone();
    try_request(root, &request)
}

/// The narrow hand-off for the actual guest launch.
///
/// The orchestrator calls this once the target VM is live in App windows
/// view. The target is parsed (`bundle` or `path`) and a `launch` job is
/// enqueued synchronously on the VM's app-jobs service; the asynchronous
/// result is waited for by the Apps job phase and failures are reported
/// through [`report_app_open_failure`].
pub(crate) fn request_app_open(studio: &mut Studio, vm: &str, target: &str) -> LaunchSinkResult {
    match crate::actions::enqueue_launch_target(studio, vm, target) {
        Ok(()) => LaunchSinkResult::Accepted,
        Err(detail) => LaunchSinkResult::Failed(detail),
    }
}

/// The narrow hand-off for a guest install: once the target VM is live in
/// App windows, queues the local installer staging; the Apps tick spawns the
/// staging worker and the existing install job pipeline reports progress and
/// failures.
pub(crate) fn request_app_install(studio: &mut Studio, vm: &str, path: &str) -> LaunchSinkResult {
    match crate::actions::start_external_install(studio, vm, path) {
        Ok(()) => LaunchSinkResult::Accepted,
        Err(detail) => LaunchSinkResult::Failed(detail),
    }
}

/// Reports an asynchronous `launch` job failure for a `--launch-app`
/// request: localized status notice, log, tray attention badge, using the
/// same keys as the synchronous hand-off failures.
pub(crate) fn report_app_open_failure(studio: &mut Studio, target: &str, code: &str, detail: &str) {
    let notice = if code == "NotFound" {
        NoticeText::key_args(
            "stream-launch-app-not-found",
            [("target", NoticeArg::text(target))],
        )
    } else {
        NoticeText::key_args(
            "stream-launch-app-failed",
            [
                ("target", NoticeArg::text(target)),
                ("error", NoticeArg::text(detail)),
            ],
        )
    };
    apply_failure_notice(studio, notice);
}

fn engine_for_vm(studio: &Studio, vm: &str) -> Option<String> {
    crate::vm::adoption_engine_id(
        &studio.portable_root,
        vm,
        studio.installed_engine_id.as_deref(),
    )
    .or_else(|| studio.engine_id().map(str::to_owned))
}

/// Reads the facts the state machine decides on for `vm`.
pub(crate) fn facts_for(studio: &Studio, vm: &str) -> LaunchFacts {
    let root = &studio.portable_root;
    let status = stream_session::status_for(studio, vm);
    let engine_id = engine_for_vm(studio, vm);
    LaunchFacts {
        vm_exists: crate::read_vm_config(root, vm).is_ok(),
        capability: engine_id
            .as_deref()
            .is_some_and(|engine_id| crate::engine_supports_window_stream(root, engine_id)),
        vm_running: status.running,
        stream_attached: status.active,
        suspended: crate::suspend::has_suspend_state(&crate::actions::ctl::ctl_vm_dir(root, vm)),
        phase: status.phase,
        status: status.status,
        view: status.view,
        error: status.error,
    }
}

/// Resolves the requested VM name (`None` = active VM) and starts one launch
/// request. Returns the task for the flow's first effect, if any.
pub(crate) fn start(studio: &mut Studio, intent: LaunchIntent) -> Task<Message> {
    let now = Instant::now();
    if !validate_target(&intent.target) {
        let outcome = LaunchOutcome::Failed(LaunchFailure::InvalidTarget {
            target: intent.target,
        });
        return apply_outcome(studio, outcome);
    }
    let vm = intent.vm.clone().unwrap_or_else(|| studio.vm.name.clone());
    if !reims_core::contracts::is_safe_name(&vm) {
        let outcome = LaunchOutcome::Failed(LaunchFailure::UnknownVm { vm });
        return apply_outcome(studio, outcome);
    }
    let resolved = LaunchIntent {
        vm: Some(vm.clone()),
        target: intent.target,
    };
    let facts = facts_for(studio, &vm);
    run_event(
        studio,
        LaunchEvent::Request {
            intent: resolved,
            facts,
            now,
        },
        now,
    )
}

/// Resolves the requested VM name (`None` = active VM) and starts one
/// install request through the same VM readiness flow as `--launch-app`.
pub(crate) fn start_install(studio: &mut Studio, intent: InstallIntent) -> Task<Message> {
    let now = Instant::now();
    if !validate_install_target(&intent.path) {
        let outcome = LaunchOutcome::Failed(LaunchFailure::InvalidInstall { path: intent.path });
        return apply_outcome(studio, outcome);
    }
    let vm = intent.vm.clone().unwrap_or_else(|| studio.vm.name.clone());
    if !reims_core::contracts::is_safe_name(&vm) {
        let outcome = LaunchOutcome::Failed(LaunchFailure::UnknownVm { vm });
        return apply_outcome(studio, outcome);
    }
    let resolved = InstallIntent {
        vm: Some(vm.clone()),
        path: intent.path,
    };
    let facts = facts_for(studio, &vm);
    run_event(
        studio,
        LaunchEvent::InstallRequest {
            intent: resolved,
            facts,
            now,
        },
        now,
    )
}

/// Polls the active flow against fresh facts (called from the tick).
pub(crate) fn tick(studio: &mut Studio) -> Task<Message> {
    let Some(vm) = studio.launch_app.active_vm().map(str::to_owned) else {
        return Task::none();
    };
    let now = Instant::now();
    let facts = facts_for(studio, &vm);
    run_event(studio, LaunchEvent::Status { vm, facts, now }, now)
}

/// Routes the launch-app messages.
pub(crate) fn on_message(studio: &mut Studio, message: Message) -> Task<Message> {
    let now = Instant::now();
    match message {
        Message::LaunchApp(intent) => start(studio, intent),
        Message::InstallApp(intent) => start_install(studio, intent),
        Message::LaunchAppVmStarted { vm, result } => {
            let mut tasks = Vec::new();
            let result = match result {
                Ok(()) => {
                    match stream_session::complete_pipe_start(
                        studio,
                        &vm,
                        &serde_json::json!({ "view": StreamView::AppWindows.as_str() }),
                    ) {
                        Ok(task) => {
                            tasks.push(task);
                            Ok(())
                        }
                        Err(error) => {
                            tasks.push(stream_session::fail_stream_start(studio, &vm, &error));
                            Err(error)
                        }
                    }
                }
                Err(error) => Err(error),
            };
            tasks.push(run_event(
                studio,
                LaunchEvent::VmStarted { vm, result, now },
                now,
            ));
            // Attach leaves the session in its starting phase; one immediate
            // poll also lets a live session (or a view switch/wake) proceed
            // without waiting for the next tick.
            if let Some(vm) = studio.launch_app.active_vm().map(str::to_owned) {
                let facts = facts_for(studio, &vm);
                tasks.push(run_event(
                    studio,
                    LaunchEvent::Status { vm, facts, now },
                    now,
                ));
            }
            Task::batch(tasks)
        }
        _ => Task::none(),
    }
}

/// Drives one event to completion: every emitted effect is executed in
/// order, and inline effects (view switch, wake, submit) feed their
/// completion straight back into the machine.
fn run_event(studio: &mut Studio, event: LaunchEvent, now: Instant) -> Task<Message> {
    let mut tasks = Vec::new();
    let mut pending = VecDeque::from([event]);
    while let Some(event) = pending.pop_front() {
        for effect in studio.launch_app.step(event) {
            match effect {
                LaunchEffect::StartStreamVm { vm } => {
                    tasks.push(start_stream_vm_task(studio, &vm));
                }
                LaunchEffect::SwitchView { vm } => {
                    let result =
                        stream_session::set_view(studio, &vm, StreamView::AppWindows).map(|_| ());
                    pending.push_back(LaunchEvent::ViewSwitched { vm, result, now });
                }
                LaunchEffect::ResumeSession { vm } => {
                    let result = stream_session::resume(studio, &vm).map(|_| ());
                    pending.push_back(LaunchEvent::WakeFinished { vm, result, now });
                }
                LaunchEffect::Submit { vm, target } => {
                    let result = request_app_open(studio, &vm, &target);
                    pending.push_back(LaunchEvent::Submitted {
                        vm,
                        target,
                        result,
                        now,
                    });
                }
                LaunchEffect::SubmitInstall { vm, path } => {
                    let result = request_app_install(studio, &vm, &path);
                    pending.push_back(LaunchEvent::InstallSubmitted {
                        vm,
                        path,
                        result,
                        now,
                    });
                }
                LaunchEffect::Finished(outcome) => {
                    tasks.push(apply_outcome(studio, outcome));
                }
                LaunchEffect::Pump(request) => {
                    let vm = request
                        .vm()
                        .map(str::to_owned)
                        .unwrap_or_else(|| studio.vm.name.clone());
                    let resolved = request.with_vm(&vm);
                    let facts = facts_for(studio, &vm);
                    let event = match resolved {
                        RequestKind::Open(intent) => LaunchEvent::Request { intent, facts, now },
                        RequestKind::Install(intent) => {
                            LaunchEvent::InstallRequest { intent, facts, now }
                        }
                    };
                    pending.push_back(event);
                }
            }
        }
    }
    Task::batch(tasks)
}

/// Builds the worker task that starts the VM in the Stream profile (one-shot
/// `AppWindows` override; `vm.toml` is never rewritten).
fn start_stream_vm_task(studio: &Studio, vm: &str) -> Task<Message> {
    let root = studio.portable_root.clone();
    let engine_id = engine_for_vm(studio, vm).unwrap_or_default();
    let gpu_select = studio.gpu.select.clone();
    let job = if vm == studio.vm.name {
        crate::VmStartJob {
            root,
            name: vm.to_owned(),
            engine_id,
            installer_kind: crate::InstallerKind::Online,
            gpu_select,
            register: false,
        }
    } else {
        crate::vm_start_job_for_entry(&root, vm, &engine_id, &gpu_select)
    };
    let locale = studio.locale.active;
    let vm = vm.to_owned();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::vm::start_vm_stream_sync(&job, StreamView::AppWindows)
            })
            .await
            {
                Ok(result) => result.map(|_config| ()),
                Err(error) => Err(crate::i18n::Translator::new(locale).format_args(
                    "act-vm-start-task-failed",
                    Some(&make_args([("error", owned_arg(error.to_string()))])),
                )),
            }
        },
        move |result| Message::LaunchAppVmStarted {
            vm: vm.clone(),
            result,
        },
    )
}

/// Resolves a `stream-error-*` key prefix in `detail` through the active
/// translator, leaving unknown English detail as is.
fn localize_detail(studio: &Studio, detail: &str) -> String {
    let key = detail.split([':', ' ']).next().unwrap_or_default();
    if key.starts_with("stream-error-") && key.len() <= 48 {
        let rest = detail[key.len()..].trim_start_matches([':', ' ']);
        let translated = studio.locale.tr(key);
        if translated != key {
            return if rest.is_empty() {
                translated
            } else {
                format!("{translated}: {rest}")
            };
        }
    }
    detail.to_owned()
}

fn is_no_capability(error: &str) -> bool {
    error.contains("stream-error-no-capability")
}

/// Applies one terminal `--launch-app` outcome: status notice, localized log
/// line, tray attention flag and (for the Window-profile mismatch) bringing
/// the window to the Apps page.
fn apply_outcome(studio: &mut Studio, outcome: LaunchOutcome) -> Task<Message> {
    match outcome {
        LaunchOutcome::Submitted { vm, target } => {
            studio.push_log(format!("launch-app: submitted {target} for VM {vm}"));
            Task::none()
        }
        LaunchOutcome::InstallSubmitted { vm, path } => {
            studio.push_log(format!("install-app: accepted {path} for VM {vm}"));
            Task::none()
        }
        LaunchOutcome::NotWired { vm, target } => {
            let notice = NoticeText::key_args(
                "stream-launch-app-not-wired",
                [("target", NoticeArg::text(target))],
            );
            let line = notice.resolve(&studio.locale.translator);
            studio.status = Notice::localized(Tone::Info, notice);
            studio.push_log(format!("launch-app: {vm}: {line}"));
            Task::none()
        }
        LaunchOutcome::Duplicate { vm, target } => {
            studio.push_log(format!(
                "launch-app: duplicate request for {target} on {vm} ignored"
            ));
            Task::none()
        }
        LaunchOutcome::NeedsStreamProfile { vm } => {
            let title = studio.locale.tr("tray-notify-stream-profile-title");
            let body = NoticeText::key_args(
                "tray-notify-stream-profile-body",
                [("vm", NoticeArg::text(vm.clone()))],
            );
            let body_line = body.resolve(&studio.locale.translator);
            studio.status = Notice::key(Tone::Warning, "stream-launch-needs-stream-profile");
            studio.push_log(format!("{title}: {body_line}"));
            studio.launch_app.raise_attention();
            let open = crate::tray::tray_open_task(studio);
            if vm == studio.vm.name && !matches!(studio.stage, Stage::Setup(_)) {
                Task::batch([open, Task::done(Message::Stage(Stage::Apps))])
            } else {
                open
            }
        }
        LaunchOutcome::LoginRequired { vm } => {
            let title = studio.locale.tr("tray-notify-login-required-title");
            let body = NoticeText::key_args(
                "tray-notify-login-required-body",
                [("vm", NoticeArg::text(vm))],
            );
            let body_line = body.resolve(&studio.locale.translator);
            studio.status = Notice::localized(Tone::Warning, body);
            studio.push_log(format!("{title}: {body_line}"));
            studio.launch_app.raise_attention();
            Task::none()
        }
        LaunchOutcome::Failed(failure) => {
            apply_failure(studio, failure);
            Task::none()
        }
    }
}

fn apply_failure(studio: &mut Studio, failure: LaunchFailure) {
    let no_capability = |studio: &mut Studio| {
        let notice = NoticeText::key("tray-notify-no-capability-body");
        let line = notice.resolve(&studio.locale.translator);
        studio.status = Notice::localized(Tone::Error, notice);
        studio.push_log(format!(
            "{}: {line}",
            studio.locale.tr("tray-notify-no-capability-title")
        ));
    };
    match failure {
        LaunchFailure::NoCapability => no_capability(studio),
        LaunchFailure::VmStart { error, .. } if is_no_capability(&error) => no_capability(studio),
        LaunchFailure::Stream(error) if is_no_capability(&error) => no_capability(studio),
        LaunchFailure::Stream(error) => apply_failure_notice(
            studio,
            NoticeText::key_args(
                "act-stream-failed",
                [("error", NoticeArg::text(localize_detail(studio, &error)))],
            ),
        ),
        LaunchFailure::VmStart { vm, error } => {
            apply_failure_notice(
                studio,
                NoticeText::key_args(
                    "stream-launch-vm-start-failed",
                    [
                        ("vm", NoticeArg::text(vm)),
                        ("error", NoticeArg::text(localize_detail(studio, &error))),
                    ],
                ),
            );
        }
        LaunchFailure::ViewSwitch(error) | LaunchFailure::Wake(error) => {
            apply_failure_notice(
                studio,
                NoticeText::key_args(
                    "act-stream-failed",
                    [("error", NoticeArg::text(localize_detail(studio, &error)))],
                ),
            );
        }
        LaunchFailure::InvalidTarget { target } => apply_failure_notice(
            studio,
            NoticeText::key_args(
                "stream-launch-invalid-target",
                [("target", NoticeArg::text(target))],
            ),
        ),
        LaunchFailure::InvalidInstall { path } => apply_failure_notice(
            studio,
            NoticeText::key_args(
                "stream-install-invalid",
                [("target", NoticeArg::text(path))],
            ),
        ),
        LaunchFailure::Install { path, detail } => {
            let notice = match detail.as_str() {
                "Busy" => NoticeText::key("apps-install-busy"),
                "PkgHelperOff" => NoticeText::key("apps-install-pkg-helper-off"),
                other => NoticeText::key_args(
                    "stream-install-failed",
                    [
                        ("target", NoticeArg::text(path)),
                        (
                            "error",
                            NoticeArg::text(localize_detail(
                                studio,
                                other.strip_prefix("Failed: ").unwrap_or(other),
                            )),
                        ),
                    ],
                ),
            };
            apply_failure_notice(studio, notice);
        }
        LaunchFailure::UnknownVm { vm } => apply_failure_notice(
            studio,
            NoticeText::key_args("stream-launch-vm-not-found", [("vm", NoticeArg::text(vm))]),
        ),
        LaunchFailure::Hibernated { vm } => apply_failure_notice(
            studio,
            NoticeText::key_args("stream-launch-hibernated", [("vm", NoticeArg::text(vm))]),
        ),
        LaunchFailure::Busy => apply_failure_notice(studio, NoticeText::key("stream-launch-busy")),
        LaunchFailure::Timeout { .. } => {
            apply_failure_notice(studio, NoticeText::key("stream-launch-timeout"));
        }
        LaunchFailure::App { target, detail } => {
            let notice = if detail == "NotFound" {
                NoticeText::key_args(
                    "stream-launch-app-not-found",
                    [("target", NoticeArg::text(target))],
                )
            } else {
                NoticeText::key_args(
                    "stream-launch-app-failed",
                    [
                        ("target", NoticeArg::text(target)),
                        ("error", NoticeArg::text(localize_detail(studio, &detail))),
                    ],
                )
            };
            apply_failure_notice(studio, notice);
        }
    }
}

/// Logs and raises the tray attention badge for an externally requested
/// install/remove failure whose error notice the Apps layer already showed.
pub(crate) fn report_external_app_failure(studio: &mut Studio, vm: &str, inner: NoticeText) {
    let inner_line = inner.resolve(&studio.locale.translator);
    let title = studio.locale.tr("tray-notify-launch-failed-title");
    let body = studio.locale.tr_args(
        "tray-notify-launch-failed-body",
        &make_args([("error", str_arg(&inner_line))]),
    );
    studio.push_log(format!("{title}: apps: {vm}: {body}"));
    studio.launch_app.raise_attention();
}

fn apply_failure_notice(studio: &mut Studio, inner: NoticeText) {
    let inner_line = inner.resolve(&studio.locale.translator);
    let title = studio.locale.tr("tray-notify-launch-failed-title");
    let body = studio.locale.tr_args(
        "tray-notify-launch-failed-body",
        &make_args([("error", str_arg(&inner_line))]),
    );
    studio.status = Notice::localized(Tone::Error, inner);
    studio.push_log(format!("{title}: {body}"));
    studio.launch_app.raise_attention();
}

#[cfg(test)]
mod install_tests;
#[cfg(test)]
mod tests;
