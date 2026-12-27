//! Pure `--launch-app` flow: target validation and the state machine.
//!
//! No studio state or iced tasks live here: [`LaunchAppState::step`] takes
//! facts and events with an injected `Instant` clock and returns the
//! [`LaunchEffect`]s the reducer must carry out, so every decision is
//! unit-tested without a running VM or GUI.

use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

use reims_core::prelude::StreamView;
use reims_stream::session_sm::{DegradeReason, FailureReason, SessionPhase, SessionStatus};

/// Total budget for one request from `StartStreamVm` through attach and the
/// wait for a `Live` session.
pub(crate) const FLOW_TIMEOUT: Duration = Duration::from_secs(240);
/// Repeated requests for the same target on the same VM inside this window
/// reuse the just-submitted launch instead of spawning a second guest job.
pub(crate) const DEDUP_WINDOW: Duration = Duration::from_secs(3);
/// Requests queued behind the active one before new ones are refused.
const MAX_QUEUED: usize = 4;
/// Length cap for an absolute `.app` target path, in bytes.
const MAX_TARGET_BYTES: usize = 1024;
/// Length cap for a bundle identifier.
const MAX_BUNDLE_BYTES: usize = 128;

/// One launch request: the target app and the optional VM folder name
/// (`None` targets the active VM at dispatch time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchIntent {
    /// VM folder name, or the active VM when omitted.
    pub(crate) vm: Option<String>,
    /// Bundle identifier (`com.apple.Safari`) or absolute `.app` path.
    pub(crate) target: String,
}

/// Validated shape of a launch target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchTarget {
    /// Bundle identifier such as `com.apple.Safari`.
    BundleId(String),
    /// Absolute `.app` path in the guest (`/Applications/Safari.app`).
    AppPath(String),
}

/// Validates a launch target: a bundle id (`[A-Za-z0-9._-]{1,128}` with a
/// dot) or an absolute `.app` path (at most 1024 bytes, no control
/// characters).
///
/// # Errors
///
/// Returns a human-readable reason when the target is neither shape.
pub(crate) fn parse_target(raw: &str) -> Result<LaunchTarget, String> {
    if raw.is_empty() {
        return Err(String::from("app target is empty"));
    }
    if raw.len() > MAX_TARGET_BYTES {
        return Err(format!(
            "app target is longer than {MAX_TARGET_BYTES} bytes"
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(String::from("app target contains control characters"));
    }
    if raw.len() <= MAX_BUNDLE_BYTES
        && raw.contains('.')
        && !raw.to_ascii_lowercase().ends_with(".app")
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Ok(LaunchTarget::BundleId(raw.to_owned()));
    }
    let last_segment = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let absolute = raw.starts_with('/') || Path::new(raw).is_absolute();
    if absolute && last_segment.len() > 4 && last_segment.ends_with(".app") {
        return Ok(LaunchTarget::AppPath(raw.to_owned()));
    }
    Err(format!(
        "`{raw}` is neither a bundle identifier (like com.apple.Safari) nor an absolute .app path"
    ))
}

/// Whether `raw` is a valid launch target.
pub(crate) fn validate_target(raw: &str) -> bool {
    parse_target(raw).is_ok()
}

/// Validates a whole [`LaunchIntent`] from the command line: the target
/// must be a bundle id or absolute `.app` path and `--vm`, when present,
/// must be a safe single path component.
///
/// # Errors
///
/// Returns a usage message naming the offending argument.
pub(crate) fn validate_intent(target: &str, vm: Option<&str>) -> Result<LaunchIntent, String> {
    parse_target(target)?;
    if let Some(vm) = vm
        && !reims_core::contracts::is_safe_name(vm)
    {
        return Err(String::from(
            "--vm requires a VM folder name (a safe single path component)",
        ));
    }
    Ok(LaunchIntent {
        vm: vm.map(str::to_owned),
        target: target.to_owned(),
    })
}

/// What the guest app-job hand-off returned for one launch request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchSinkResult {
    /// The app-job layer accepted the launch (job queued or already open).
    Accepted,
    /// No app registry/job service is connected (legacy stub state, kept
    /// for tests and the flow mapping).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "kept for the flow mapping and tests; the wired hook returns Accepted or Failed"
        )
    )]
    NotWired,
    /// The app-job layer refused the request before queuing it.
    Failed(String),
}

/// Why a launch flow ended without submitting an app launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchFailure {
    /// The target VM folder does not exist.
    UnknownVm {
        /// Requested VM folder name.
        vm: String,
    },
    /// The target is neither a bundle identifier nor an absolute `.app` path.
    InvalidTarget {
        /// The rejected target text.
        target: String,
    },
    /// The engine manifest lacks the `window-stream` capability.
    NoCapability,
    /// The VM is hibernated and cannot wake into the Stream profile.
    Hibernated {
        /// Target VM folder name.
        vm: String,
    },
    /// Too many launch requests are already queued.
    Busy,
    /// The flow exceeded [`FLOW_TIMEOUT`].
    Timeout {
        /// Target VM folder name.
        vm: String,
    },
    /// The VM start worker or the session attach failed.
    VmStart {
        /// Target VM folder name.
        vm: String,
        /// Failure detail.
        error: String,
    },
    /// The active Stream session reported a terminal failure.
    Stream(String),
    /// Switching the live session to App windows failed.
    ViewSwitch(String),
    /// Waking a paused session failed.
    Wake(String),
    /// The app-job layer refused the launch.
    App {
        /// Target app the launch named.
        target: String,
        /// Refusal detail (code or message from the app-job layer).
        detail: String,
    },
}

/// Terminal result of one launch flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchOutcome {
    /// Handed to the app-job layer; success needs no user notification.
    Submitted {
        /// Target VM folder name.
        vm: String,
        /// Target app.
        target: String,
    },
    /// The app registry is not connected yet (temporary stub state).
    NotWired {
        /// Target VM folder name.
        vm: String,
        /// Target app.
        target: String,
    },
    /// Duplicate request inside [`DEDUP_WINDOW`] (no new job).
    Duplicate {
        /// Target VM folder name.
        vm: String,
        /// Target app.
        target: String,
    },
    /// The VM runs in the Window display profile; never restarted silently.
    NeedsStreamProfile {
        /// Target VM folder name.
        vm: String,
    },
    /// The guest sits at the macOS login screen (no Aqua session).
    LoginRequired {
        /// Target VM folder name.
        vm: String,
    },
    /// The launch failed.
    Failed(LaunchFailure),
}

/// Facts about the target VM read from the studio at a decision point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchFacts {
    /// The target VM folder has a readable `vm.toml`.
    pub(crate) vm_exists: bool,
    /// The VM's engine advertises the `window-stream` capability.
    pub(crate) capability: bool,
    /// The VM process is running.
    pub(crate) vm_running: bool,
    /// This process has an attached Stream session for the VM.
    pub(crate) stream_attached: bool,
    /// The VM has sealed suspend state.
    pub(crate) suspended: bool,
    /// Stream session phase.
    pub(crate) phase: SessionPhase,
    /// Stream session status.
    pub(crate) status: SessionStatus,
    /// Active Stream view.
    pub(crate) view: StreamView,
    /// Stream session error text, when failed.
    pub(crate) error: Option<String>,
}

/// Inputs the state machine reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchEvent {
    /// A new request arrived with the facts of its target VM.
    Request {
        /// The request (with the VM resolved to a folder name).
        intent: LaunchIntent,
        /// Facts of the target VM at arrival.
        facts: LaunchFacts,
        /// Injected clock reading.
        now: Instant,
    },
    /// The Stream VM start worker finished (and, on success, the session
    /// was attached).
    VmStarted {
        /// Target VM folder name.
        vm: String,
        /// Worker/attach outcome.
        result: Result<(), String>,
        /// Injected clock reading.
        now: Instant,
    },
    /// Poll of the active flow against fresh Stream facts.
    Status {
        /// Target VM folder name.
        vm: String,
        /// Fresh facts for that VM.
        facts: LaunchFacts,
        /// Injected clock reading.
        now: Instant,
    },
    /// The live view switch finished.
    ViewSwitched {
        /// Target VM folder name.
        vm: String,
        /// Switch outcome.
        result: Result<(), String>,
        /// Injected clock reading.
        now: Instant,
    },
    /// Waking a paused session finished.
    WakeFinished {
        /// Target VM folder name.
        vm: String,
        /// Wake outcome.
        result: Result<(), String>,
        /// Injected clock reading.
        now: Instant,
    },
    /// The guest app-job hand-off answered.
    Submitted {
        /// Target VM folder name.
        vm: String,
        /// Target app.
        target: String,
        /// Hand-off result.
        result: LaunchSinkResult,
        /// Injected clock reading.
        now: Instant,
    },
}

/// Side effects the reducer must carry out for one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchEffect {
    /// Start the stopped VM in the Stream profile (one-shot override).
    StartStreamVm {
        /// Target VM folder name.
        vm: String,
    },
    /// Switch the live Stream session to App windows.
    SwitchView {
        /// Target VM folder name.
        vm: String,
    },
    /// Resume a paused Stream session.
    ResumeSession {
        /// Target VM folder name.
        vm: String,
    },
    /// Hand the launch to the app-job layer.
    Submit {
        /// Target VM folder name.
        vm: String,
        /// Target app.
        target: String,
    },
    /// Terminal outcome: apply notification/log/tray side effects.
    Finished(LaunchOutcome),
    /// Start the next queued request (the reducer rebuilds fresh facts).
    Pump(LaunchIntent),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowStage {
    /// `StartStreamVm` was issued; waiting for the worker/attach event.
    StartingVm,
    /// The Stream session is attached; waiting for `Live`.
    WaitingLive,
    /// The launch was handed to the app-job layer; waiting for its answer.
    Submitting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Flow {
    vm: String,
    target: String,
    deadline: Instant,
    stage: FlowStage,
    view_switched: bool,
    wake_requested: bool,
}

/// `--launch-app` state kept on [`crate::Studio`]: at most one active flow, a small
/// bounded queue behind it, the dedup memory and the tray attention flag.
#[derive(Debug, Default)]
pub(crate) struct LaunchAppState {
    flow: Option<Flow>,
    pub(super) queue: VecDeque<LaunchIntent>,
    pub(super) last_submit: Option<(String, String, Instant)>,
    attention: bool,
}

impl LaunchAppState {
    /// Whether a flow is active or queued.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.flow.is_some() || !self.queue.is_empty()
    }

    /// VM name of the active flow, if any.
    #[must_use]
    pub(crate) fn active_vm(&self) -> Option<&str> {
        self.flow.as_ref().map(|flow| flow.vm.as_str())
    }

    /// Whether the tray icon owes its attention badge.
    #[must_use]
    pub(crate) fn has_attention(&self) -> bool {
        self.attention
    }

    /// Clears the tray attention badge (the user opened the window).
    pub(crate) fn clear_attention(&mut self) {
        self.attention = false;
    }

    /// Raises the tray attention badge for an outcome that needs the user.
    pub(crate) fn raise_attention(&mut self) {
        self.attention = true;
    }

    fn recently_submitted(&self, vm: &str, target: &str, now: Instant) -> bool {
        self.last_submit
            .as_ref()
            .is_some_and(|(last_vm, last_target, at)| {
                last_vm == vm
                    && last_target == target
                    && now.saturating_duration_since(*at) < DEDUP_WINDOW
            })
    }

    /// Ends the active flow with `outcome` and schedules the next queued
    /// request, if any.
    fn finish(&mut self, outcome: LaunchOutcome, _now: Instant) -> Vec<LaunchEffect> {
        self.flow = None;
        match &outcome {
            LaunchOutcome::Failed(_)
            | LaunchOutcome::NeedsStreamProfile { .. }
            | LaunchOutcome::LoginRequired { .. } => self.attention = true,
            LaunchOutcome::Submitted { .. }
            | LaunchOutcome::NotWired { .. }
            | LaunchOutcome::Duplicate { .. } => {}
        }
        let mut effects = vec![LaunchEffect::Finished(outcome)];
        if let Some(next) = self.queue.pop_front() {
            effects.push(LaunchEffect::Pump(next));
        }
        effects
    }

    /// Evaluates a `WaitingLive` flow against fresh Stream facts.
    fn evaluate_waiting(&mut self, facts: &LaunchFacts, now: Instant) -> Vec<LaunchEffect> {
        let Some(flow) = self.flow.as_mut() else {
            return Vec::new();
        };
        let vm = flow.vm.clone();
        let target = flow.target.clone();
        if now >= flow.deadline {
            return self.finish(LaunchOutcome::Failed(LaunchFailure::Timeout { vm }), now);
        }
        if !facts.vm_running || !facts.stream_attached {
            return self.finish(
                LaunchOutcome::Failed(LaunchFailure::Stream(String::from(
                    "the Stream session stopped before it became ready",
                ))),
                now,
            );
        }
        if !flow.view_switched && facts.view == StreamView::MacMode {
            flow.view_switched = true;
            return vec![LaunchEffect::SwitchView { vm }];
        }
        if facts.status == SessionStatus::WaitingForLogin
            || matches!(
                facts.phase,
                SessionPhase::Degraded {
                    reason: DegradeReason::NoAquaSession
                } | SessionPhase::Failed {
                    reason: FailureReason::NoAquaSession
                }
            )
        {
            return self.finish(LaunchOutcome::LoginRequired { vm }, now);
        }
        match facts.phase {
            SessionPhase::Live => {
                flow.stage = FlowStage::Submitting;
                self.last_submit = Some((vm.clone(), target.clone(), now));
                vec![LaunchEffect::Submit { vm, target }]
            }
            SessionPhase::Paused { .. } if !flow.wake_requested => {
                flow.wake_requested = true;
                vec![LaunchEffect::ResumeSession { vm }]
            }
            SessionPhase::Paused { .. }
            | SessionPhase::Waking
            | SessionPhase::Starting
            | SessionPhase::Connecting { .. }
            | SessionPhase::Syncing { .. }
            | SessionPhase::Degraded { .. } => Vec::new(),
            SessionPhase::Failed { .. } => {
                let detail = facts.error.clone().unwrap_or_else(|| {
                    String::from("the Stream session failed before it became ready")
                });
                self.finish(LaunchOutcome::Failed(LaunchFailure::Stream(detail)), now)
            }
            SessionPhase::Stopped
            | SessionPhase::Stopping
            | SessionPhase::Hibernating { .. }
            | SessionPhase::Hibernated => self.finish(
                LaunchOutcome::Failed(LaunchFailure::Stream(String::from(
                    "the Stream session stopped before it became ready",
                ))),
                now,
            ),
        }
    }

    /// Processes one event and returns the effects the reducer must carry
    /// out, in order.
    pub(crate) fn step(&mut self, event: LaunchEvent) -> Vec<LaunchEffect> {
        match event {
            LaunchEvent::Request { intent, facts, now } => {
                let vm = intent.vm.clone().unwrap_or_default();
                if let Some(flow) = &self.flow {
                    if flow.vm == vm && flow.target == intent.target {
                        return Vec::new();
                    }
                    if self.queue.iter().any(|queued| {
                        queued.vm.as_deref() == Some(vm.as_str()) && queued.target == intent.target
                    }) {
                        return Vec::new();
                    }
                    if self.queue.len() >= MAX_QUEUED {
                        return vec![LaunchEffect::Finished(LaunchOutcome::Failed(
                            LaunchFailure::Busy,
                        ))];
                    }
                    self.queue.push_back(intent);
                    return Vec::new();
                }
                if self.recently_submitted(&vm, &intent.target, now) {
                    return self.finish(
                        LaunchOutcome::Duplicate {
                            vm,
                            target: intent.target,
                        },
                        now,
                    );
                }
                if !facts.vm_exists {
                    return self
                        .finish(LaunchOutcome::Failed(LaunchFailure::UnknownVm { vm }), now);
                }
                if !facts.capability {
                    return self.finish(LaunchOutcome::Failed(LaunchFailure::NoCapability), now);
                }
                if facts.suspended && !facts.vm_running {
                    return self
                        .finish(LaunchOutcome::Failed(LaunchFailure::Hibernated { vm }), now);
                }
                if facts.vm_running && !facts.stream_attached {
                    return self.finish(LaunchOutcome::NeedsStreamProfile { vm }, now);
                }
                self.flow = Some(Flow {
                    vm: vm.clone(),
                    target: intent.target,
                    deadline: now + FLOW_TIMEOUT,
                    stage: if facts.vm_running {
                        FlowStage::WaitingLive
                    } else {
                        FlowStage::StartingVm
                    },
                    view_switched: false,
                    wake_requested: false,
                });
                if facts.vm_running {
                    self.evaluate_waiting(&facts, now)
                } else {
                    vec![LaunchEffect::StartStreamVm { vm }]
                }
            }
            LaunchEvent::VmStarted { vm, result, now } => {
                let matches = self
                    .flow
                    .as_ref()
                    .is_some_and(|flow| flow.vm == vm && flow.stage == FlowStage::StartingVm);
                if !matches {
                    return Vec::new();
                }
                match result {
                    Ok(()) => {
                        if let Some(flow) = self.flow.as_mut() {
                            flow.stage = FlowStage::WaitingLive;
                        }
                        Vec::new()
                    }
                    Err(error) => {
                        let outcome = if error.contains("stream-error-no-capability") {
                            LaunchOutcome::Failed(LaunchFailure::NoCapability)
                        } else {
                            LaunchOutcome::Failed(LaunchFailure::VmStart { vm, error })
                        };
                        self.finish(outcome, now)
                    }
                }
            }
            LaunchEvent::Status { vm, facts, now } => {
                let Some(flow) = self.flow.as_ref() else {
                    return Vec::new();
                };
                if flow.vm != vm {
                    return Vec::new();
                }
                if now >= flow.deadline {
                    return self.finish(LaunchOutcome::Failed(LaunchFailure::Timeout { vm }), now);
                }
                match flow.stage {
                    FlowStage::StartingVm | FlowStage::Submitting => Vec::new(),
                    FlowStage::WaitingLive => self.evaluate_waiting(&facts, now),
                }
            }
            LaunchEvent::ViewSwitched { vm, result, now } => {
                if !self.flow.as_ref().is_some_and(|flow| flow.vm == vm) {
                    return Vec::new();
                }
                if let Err(error) = result {
                    return self
                        .finish(LaunchOutcome::Failed(LaunchFailure::ViewSwitch(error)), now);
                }
                Vec::new()
            }
            LaunchEvent::WakeFinished { vm, result, now } => {
                if !self.flow.as_ref().is_some_and(|flow| flow.vm == vm) {
                    return Vec::new();
                }
                if let Err(error) = result {
                    return self.finish(LaunchOutcome::Failed(LaunchFailure::Wake(error)), now);
                }
                Vec::new()
            }
            LaunchEvent::Submitted {
                vm,
                target,
                result,
                now,
            } => {
                let matches = self.flow.as_ref().is_some_and(|flow| {
                    flow.vm == vm && flow.target == target && flow.stage == FlowStage::Submitting
                });
                if !matches {
                    return Vec::new();
                }
                let outcome = match result {
                    LaunchSinkResult::Accepted => LaunchOutcome::Submitted { vm, target },
                    LaunchSinkResult::NotWired => LaunchOutcome::NotWired { vm, target },
                    LaunchSinkResult::Failed(detail) => {
                        LaunchOutcome::Failed(LaunchFailure::App { target, detail })
                    }
                };
                self.finish(outcome, now)
            }
        }
    }
}
