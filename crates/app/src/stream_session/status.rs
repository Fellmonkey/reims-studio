//! Serializable Stream status, machine labels and pure engine-effect mapping.

use reims_core::prelude::StreamView as CoreView;
use reims_stream::session_sm::{FailureReason, LogTag, PauseReason, SessionPhase, SessionStatus};

use crate::stream_engine::engine::EngineEffect;

use super::MAX_TYPE_TEXT_BYTES;

/// Serializable snapshot of one Stream session's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamStatus {
    /// VM folder name.
    pub(crate) vm: String,
    /// Whether an engine session is attached in this process.
    pub(crate) active: bool,
    /// Whether the VM's QEMU process is alive.
    pub(crate) running: bool,
    /// Session machine phase.
    pub(crate) phase: SessionPhase,
    /// UI-facing status derived from the phase.
    pub(crate) status: SessionStatus,
    /// Active Stream view (contract enum).
    pub(crate) view: CoreView,
    /// RFB framebuffer width in pixels (`0` before the first frame).
    pub(crate) width: u16,
    /// RFB framebuffer height in pixels (`0` before the first frame).
    pub(crate) height: u16,
    /// Frames per second over the engine's two-second window.
    pub(crate) fps: u16,
    /// Number of guest windows in the last snapshot.
    pub(crate) window_count: usize,
    /// Whether the guest window list is stale.
    pub(crate) windows_stale: bool,
    /// Last terminal or runtime error, if any.
    pub(crate) error: Option<String>,
    /// Last UX notice key reported by the engine, if any.
    pub(crate) notice: Option<String>,
}

impl StreamStatus {
    /// A stopped status for `vm` in `view`.
    #[must_use]
    pub(crate) fn stopped(vm: &str, view: CoreView) -> Self {
        Self {
            vm: vm.to_owned(),
            active: false,
            running: false,
            phase: SessionPhase::Stopped,
            status: SessionStatus::Stopped,
            view,
            width: 0,
            height: 0,
            fps: 0,
            window_count: 0,
            windows_stale: false,
            error: None,
            notice: None,
        }
    }

    /// The status as JSON (the `stream status --json` payload).
    #[must_use]
    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "vm": self.vm,
            "active": self.active,
            "running": self.running,
            "phase": phase_name(self.phase),
            "status": status_name(self.status),
            "view": self.view.as_str(),
            "width": self.width,
            "height": self.height,
            "fps": self.fps,
            "windows": self.window_count,
            "windows_stale": self.windows_stale,
            "error": self.error,
            "notice": self.notice,
        })
    }

    /// One-line human rendering for the CLI.
    #[must_use]
    pub(crate) fn human(&self) -> String {
        if self.active {
            let mut parts = vec![
                format!("phase {}", phase_name(self.phase)),
                format!("status {}", status_name(self.status)),
                format!("view {}", self.view.as_str()),
            ];
            if self.width > 0 && self.height > 0 {
                parts.push(format!("rfb {}x{}", self.width, self.height));
            }
            if self.fps > 0 {
                parts.push(format!("{} fps", self.fps));
            }
            if self.window_count > 0 {
                parts.push(format!("{} window(s)", self.window_count));
            }
            if self.windows_stale {
                parts.push(String::from("windows stale"));
            }
            if let Some(error) = &self.error {
                parts.push(format!("error: {error}"));
            }
            format!("{}: {}", self.vm, parts.join(", "))
        } else if self.running {
            format!(
                "{}: running without an active Stream session (view {})",
                self.vm,
                self.view.as_str()
            )
        } else {
            format!("{}: stopped (view {})", self.vm, self.view.as_str())
        }
    }
}

/// Lower-case machine name of a session phase.
#[must_use]
pub(crate) fn phase_name(phase: SessionPhase) -> String {
    match phase {
        SessionPhase::Stopped => String::from("stopped"),
        SessionPhase::Starting => String::from("starting"),
        SessionPhase::Connecting { .. } => String::from("connecting"),
        SessionPhase::Syncing { .. } => String::from("syncing"),
        SessionPhase::Live => String::from("live"),
        SessionPhase::Degraded { reason } => format!("degraded:{}", degrade_reason_name(reason)),
        SessionPhase::Paused { reason } => format!("paused:{}", pause_reason_name(reason)),
        SessionPhase::Waking => String::from("waking"),
        SessionPhase::Hibernating { .. } => String::from("hibernating"),
        SessionPhase::Hibernated => String::from("hibernated"),
        SessionPhase::Stopping => String::from("stopping"),
        SessionPhase::Failed { reason } => format!("failed:{}", failure_code(reason)),
    }
}

/// Lower-case machine name of a session status.
#[must_use]
pub(crate) fn status_name(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Stopped => "stopped",
        SessionStatus::Connecting => "connecting",
        SessionStatus::Connected => "connected",
        SessionStatus::Paused => "paused",
        SessionStatus::Waking => "waking",
        SessionStatus::Hibernating => "hibernating",
        SessionStatus::Hibernated => "hibernated",
        SessionStatus::Reconnecting => "reconnecting",
        SessionStatus::StaleWindows => "stale_windows",
        SessionStatus::WaitingForLogin => "waiting_for_login",
        SessionStatus::Failed => "failed",
        SessionStatus::Stopping => "stopping",
    }
}

fn degrade_reason_name(reason: reims_stream::session_sm::DegradeReason) -> &'static str {
    use reims_stream::session_sm::DegradeReason;
    match reason {
        DegradeReason::RfbDisconnected => "rfb_disconnected",
        DegradeReason::WindowsStale => "windows_stale",
        DegradeReason::NoAquaSession => "no_aqua_session",
    }
}

fn pause_reason_name(reason: PauseReason) -> &'static str {
    match reason {
        PauseReason::User => "user",
        PauseReason::Idle => "idle",
    }
}

fn failure_code(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::RfbAuth => "rfb_auth",
        FailureReason::RfbProtocol => "rfb_protocol",
        FailureReason::VncConnect => "vnc_connect",
        FailureReason::Qmp => "qmp",
        FailureReason::EngineStart => "engine_start",
        FailureReason::ResumeProfileMismatch => "resume_profile_mismatch",
        FailureReason::Timeout => "timeout",
        FailureReason::NoAquaSession => "no_aqua_session",
        FailureReason::Stopped => "stopped",
    }
}

/// UX error key for a terminal failure reason (see the Stream UX keys).
#[must_use]
pub(crate) fn failure_reason_key(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::RfbAuth => "stream-error-vnc-auth",
        FailureReason::RfbProtocol => "stream-error-vnc-protocol",
        FailureReason::VncConnect => "stream-error-vnc-connect",
        FailureReason::Qmp => "stream-error-qmp",
        FailureReason::EngineStart => "stream-error-engine-start",
        FailureReason::ResumeProfileMismatch => "view-resume-profile-mismatch",
        FailureReason::Timeout => "stream-error-timeout",
        FailureReason::NoAquaSession | FailureReason::Stopped => "stream-error-notice",
    }
}

fn failure_reason_text(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::RfbAuth => "VNC authentication failed",
        FailureReason::RfbProtocol => "RFB protocol violation",
        FailureReason::VncConnect => "could not connect to the VNC listener",
        FailureReason::Qmp => "QMP handshake or command failed",
        FailureReason::EngineStart => "the engine process failed to start",
        FailureReason::ResumeProfileMismatch => {
            "the suspend snapshot belongs to another display profile"
        }
        FailureReason::Timeout => "the operation timed out",
        FailureReason::NoAquaSession => "no Aqua session in the guest",
        FailureReason::Stopped => "the VM or engine stopped unexpectedly",
    }
}

fn log_tag_text(tag: LogTag) -> &'static str {
    match tag {
        LogTag::StartRequested => "stream start requested",
        LogTag::QmpReady => "QMP ready",
        LogTag::RfbConnecting => "RFB connecting",
        LogTag::RfbReady => "RFB ready",
        LogTag::RfbFailed => "RFB failed",
        LogTag::RfbRetryScheduled => "RFB retry scheduled",
        LogTag::Live => "stream live",
        LogTag::WindowsStale => "guest window feed stale",
        LogTag::WindowsFresh => "guest window feed fresh",
        LogTag::NoAquaSession => "no Aqua session",
        LogTag::AquaSessionSeen => "Aqua session seen",
        LogTag::PauseRequested => "pause requested",
        LogTag::WakeRequested => "wake requested",
        LogTag::Resumed => "guest resumed",
        LogTag::WakeRetry => "wake retry scheduled",
        LogTag::Hibernating => "hibernating",
        LogTag::Hibernated => "hibernated",
        LogTag::HibernateFailed => "hibernation failed",
        LogTag::StopRequested => "stop requested",
        LogTag::Stopped => "stopped",
        LogTag::Failed => "failed",
        LogTag::ViewChanged => "view changed",
    }
}

/// Side effect the app must perform for one engine effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EffectOutcome {
    /// Append one log line.
    Log(String),
    /// Terminal error: set the error status notice and log it.
    Failed(String),
    /// Guest is at the login screen: set the waiting-for-login status.
    WaitingLogin,
    /// Stop the VM process.
    StopVm,
    /// Post Unicode text to the local bridge `POST /input/type`.
    PostText(String),
}

/// Applies one engine effect to `status` and returns the app follow-ups.
///
/// Pure: the status fields and the returned outcomes are the complete
/// mapping, so the lifecycle behavior is testable without a real engine.
pub(crate) fn apply_effect(status: &mut StreamStatus, effect: &EngineEffect) -> Vec<EffectOutcome> {
    match effect {
        EngineEffect::PhaseChanged {
            phase,
            status: new_status,
        } => {
            status.phase = *phase;
            status.status = *new_status;
            vec![EffectOutcome::Log(format!(
                "stream: {}: phase {} ({})",
                status.vm,
                phase_name(*phase),
                status_name(*new_status)
            ))]
        }
        EngineEffect::Failed { reason } => {
            let error = status.error.clone().unwrap_or_else(|| {
                format!(
                    "{}: {}",
                    failure_reason_key(*reason),
                    failure_reason_text(*reason)
                )
            });
            status.error = Some(error.clone());
            status.status = SessionStatus::Failed;
            vec![EffectOutcome::Failed(error)]
        }
        EngineEffect::RfbConnected => vec![EffectOutcome::Log(format!(
            "stream: {}: RFB connected",
            status.vm
        ))],
        EngineEffect::RfbReady { width, height } => {
            status.width = *width;
            status.height = *height;
            vec![EffectOutcome::Log(format!(
                "stream: {}: RFB ready ({width}x{height})",
                status.vm
            ))]
        }
        EngineEffect::RfbDisconnected { message } => vec![EffectOutcome::Log(match message {
            Some(detail) => format!("stream: {}: RFB disconnected: {detail}", status.vm),
            None => format!("stream: {}: RFB disconnected", status.vm),
        })],
        EngineEffect::RfbAuthFailed { message } => {
            let error = format!("stream-error-vnc-auth: {message}");
            status.error = Some(error.clone());
            vec![EffectOutcome::Failed(error)]
        }
        EngineEffect::RfbProtocolFailed { message } => {
            let error = format!("stream-error-vnc-protocol: {message}");
            status.error = Some(error.clone());
            vec![EffectOutcome::Failed(error)]
        }
        EngineEffect::VncPasswordInstalled => vec![EffectOutcome::Log(format!(
            "stream: {}: VNC password installed",
            status.vm
        ))],
        EngineEffect::VncPasswordFailed { message } => {
            let error = format!("stream-error-qmp: {message}");
            status.error = Some(error.clone());
            vec![EffectOutcome::Failed(error)]
        }
        EngineEffect::ResyncComplete => vec![EffectOutcome::Log(format!(
            "stream: {}: resynchronized",
            status.vm
        ))],
        EngineEffect::StopEngineRequested => {
            vec![EffectOutcome::StopVm]
        }
        EngineEffect::PauseRequested { reason } => vec![EffectOutcome::Log(format!(
            "stream: {}: pause requested ({})",
            status.vm,
            pause_reason_name(*reason)
        ))],
        EngineEffect::Notice { key } => {
            status.notice = Some((*key).to_owned());
            match *key {
                "stream-notice-no-aqua-session" => vec![EffectOutcome::WaitingLogin],
                "stream-notice-aqua-session-ready" => vec![EffectOutcome::Log(format!(
                    "stream: {}: Aqua session detected",
                    status.vm
                ))],
                "stream-notice-windows-stale" => vec![EffectOutcome::Log(format!(
                    "stream: {}: guest window feed stale",
                    status.vm
                ))],
                "stream-notice-windows-fresh" => vec![EffectOutcome::Log(format!(
                    "stream: {}: guest window feed fresh",
                    status.vm
                ))],
                other => vec![EffectOutcome::Log(format!(
                    "stream: {}: notice {other}",
                    status.vm
                ))],
            }
        }
        EngineEffect::Log(tag) => vec![EffectOutcome::Log(format!(
            "stream: {}: {}",
            status.vm,
            log_tag_text(*tag)
        ))],
        EngineEffect::Fault(fault) => vec![EffectOutcome::Log(format!(
            "stream: {}: present backend fault: {fault:?}",
            status.vm
        ))],
        EngineEffect::DragOutFinished {
            request_id,
            outcome,
        } => vec![EffectOutcome::Log(format!(
            "stream: {}: drag-out {request_id} finished: {outcome:?}",
            status.vm
        ))],
        EngineEffect::ClosedByUser { surface } => vec![EffectOutcome::Log(format!(
            "stream: {}: surface {surface} closed by user",
            status.vm
        ))],
        EngineEffect::GeometryChangedByUser { surface } => vec![EffectOutcome::Log(format!(
            "stream: {}: surface {surface} geometry changed by user",
            status.vm
        ))],
        EngineEffect::RaiseWindow {
            surface,
            pid,
            window_id,
        } => vec![EffectOutcome::Log(format!(
            "stream: {}: surface {surface} activated guest window {window_id} (pid {pid})",
            status.vm
        ))],
        EngineEffect::TypeText { text } => {
            if text.is_empty() {
                Vec::new()
            } else if text.len() > MAX_TYPE_TEXT_BYTES {
                vec![EffectOutcome::Log(format!(
                    "stream: {}: dropped type text ({} bytes exceeds {} bytes)",
                    status.vm,
                    text.len(),
                    MAX_TYPE_TEXT_BYTES
                ))]
            } else {
                vec![EffectOutcome::PostText(text.clone())]
            }
        }
        EngineEffect::Bell => vec![EffectOutcome::Log(format!(
            "stream: {}: guest bell",
            status.vm
        ))],
        EngineEffect::CutText { text } => vec![EffectOutcome::Log(format!(
            "stream: {}: guest clipboard text received ({} bytes)",
            status.vm,
            text.len()
        ))],
        EngineEffect::Error { message } => vec![EffectOutcome::Log(format!(
            "stream: {}: engine error: {message}",
            status.vm
        ))],
    }
}
