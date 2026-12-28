//! Session machine integration, QMP lifecycle effects and password install.

use reims_stream::session_sm::{
    DegradeReason, FailureReason, LogTag, SessionEffect, SessionEvent, SessionPhase,
};
use reims_stream::types::StreamView;

use crate::stream_engine::qmp_mux::{QmpMuxError, QmpMuxState, QmpPriority, QmpReply};

use super::rfb_io::RfbCommand;
use super::runtime::Engine;
use super::types::EngineEffect;

/// Maximum number of `set_password` attempts before reporting failure.
const PASSWORD_MAX_ATTEMPTS: u32 = 6;
/// Base and maximum backoff between `set_password` attempts.
const PASSWORD_BACKOFF_BASE_MS: u32 = 250;
/// Maximum backoff between `set_password` attempts.
const PASSWORD_BACKOFF_MAX_MS: u32 = 2_000;

/// Kind of outstanding QMP stop/cont reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplyKind {
    Stop,
    Continue,
}

impl ReplyKind {
    fn command(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Continue => "cont",
        }
    }
}

/// One outstanding QMP lifecycle reply.
pub(super) struct PendingReply {
    pub(super) kind: ReplyKind,
    pub(super) rx: tokio::sync::oneshot::Receiver<Result<QmpReply, QmpMuxError>>,
}

impl Engine {
    /// Feeds one session event, reports phase transitions and executes the
    /// returned effects.
    pub(super) fn feed_session(&mut self, event: SessionEvent, now: u64) {
        let before = *self.session.phase();
        let effects = self.session.on_event(event, now);
        let after = *self.session.phase();
        if before != after {
            self.record_phase_transition(after, now);
        }
        self.execute_effects(effects, now);
    }

    fn record_phase_transition(&mut self, after: SessionPhase, now: u64) {
        self.last_phase = after;
        self.snapshot_dirty = true;
        self.emit(EngineEffect::PhaseChanged {
            phase: after,
            status: self.session.status(),
        });
        match after {
            SessionPhase::Paused { reason } => {
                self.idle_power.on_paused(now);
                self.emit(EngineEffect::PauseRequested { reason });
            }
            SessionPhase::Live => {
                self.idle_power.on_resumed(now);
                self.flush_pending_inputs();
                self.rebuild_tree(now);
                self.mark_redraw_all();
                self.frame_dirty = true;
            }
            SessionPhase::Degraded {
                reason: DegradeReason::NoAquaSession,
            } if self.view == StreamView::AppWindows => {
                self.rebuild_tree(now);
                self.mark_redraw_all();
                self.frame_dirty = true;
            }
            SessionPhase::Failed { reason } => {
                self.emit(EngineEffect::Failed { reason });
            }
            _ => {}
        }
    }

    /// Executes session effects in order. `RequestFullRefresh` is moved ahead
    /// of `SetRequestsEnabled(true)` when both appear so the client sends a
    /// non-incremental request first.
    pub(super) fn execute_effects(&mut self, effects: Vec<SessionEffect>, now: u64) {
        let mut skipped = vec![false; effects.len()];
        for index in 0..effects.len() {
            if skipped[index] {
                continue;
            }
            match &effects[index] {
                SessionEffect::SetRequestsEnabled(true) => {
                    if let Some(next) = (index + 1..effects.len()).find(|&later| {
                        !skipped[later]
                            && matches!(effects[later], SessionEffect::RequestFullRefresh)
                    }) {
                        skipped[next] = true;
                        self.rfb_send(RfbCommand::RequestFullRefresh);
                    }
                    self.rfb_send(RfbCommand::SetRequestsEnabled(true));
                }
                effect => self.execute_effect(effect.clone(), now),
            }
        }
    }

    fn execute_effect(&mut self, effect: SessionEffect, now: u64) {
        match effect {
            SessionEffect::LaunchEngine { .. } => {
                self.emit(EngineEffect::Log(LogTag::StartRequested));
            }
            SessionEffect::InstallVncPassword => {
                self.password_requested = true;
                self.maybe_send_password(now);
            }
            SessionEffect::ConnectRfb { full } => {
                self.rfb_send(RfbCommand::Connect { full });
            }
            SessionEffect::CloseRfb => {
                self.rfb_send(RfbCommand::Disconnect);
                self.reset_cursor();
            }
            SessionEffect::SetRequestsEnabled(enabled) => {
                self.rfb_send(RfbCommand::SetRequestsEnabled(enabled));
            }
            SessionEffect::RequestFullRefresh => {
                self.rfb_send(RfbCommand::RequestFullRefresh);
            }
            SessionEffect::SendQmpStop => self.send_lifecycle(ReplyKind::Stop),
            SessionEffect::SendQmpCont => self.send_lifecycle(ReplyKind::Continue),
            SessionEffect::FlushInputs => self.flush_inputs_now(now),
            SessionEffect::StopEngine => {
                if !self.shutting_down {
                    self.emit(EngineEffect::StopEngineRequested);
                }
            }
            SessionEffect::ResyncGuestClock => {
                // v0 defines no guest clock command for the engine; wake
                // resynchronization relies on QMP `cont` and the full refresh.
            }
            SessionEffect::ResyncComplete => {
                self.emit(EngineEffect::ResyncComplete);
                self.snapshot_dirty = true;
            }
            SessionEffect::RequestHibernate => {
                self.emit(EngineEffect::Error {
                    message: String::from("hibernation is not supported by the stream engine core"),
                });
            }
            SessionEffect::CancelHibernate => {}
            SessionEffect::SetView(view) => self.apply_view(view, now),
            SessionEffect::ShowSurfaces(visible) => self.set_surfaces_visible(visible, now),
            SessionEffect::PublishSnapshot => {
                self.snapshot_dirty = true;
            }
            SessionEffect::Log(tag) => self.emit(EngineEffect::Log(tag)),
            SessionEffect::Notice { key } => {
                self.last_notice = Some(key);
                self.emit(EngineEffect::Notice { key });
                self.snapshot_dirty = true;
            }
            SessionEffect::RetryAfter { .. } => {}
        }
    }

    fn send_lifecycle(&mut self, kind: ReplyKind) {
        let command = serde_json::json!({ "execute": kind.command() });
        let rx = self.qmp.request(QmpPriority::Control, command);
        self.lifecycle_replies.push(PendingReply { kind, rx });
    }

    /// Polls outstanding QMP `stop`/`cont` replies without blocking.
    pub(super) fn poll_lifecycle_replies(&mut self, now: u64) {
        let pending = std::mem::take(&mut self.lifecycle_replies);
        let mut keep = Vec::new();
        let mut completed = Vec::new();
        let mut failures = Vec::new();
        for mut reply in pending {
            match reply.rx.try_recv() {
                Ok(Ok(_)) => completed.push(reply.kind),
                Ok(Err(error)) => {
                    failures.push(format!("QMP {} failed: {error}", reply.kind.command()))
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    failures.push(format!("QMP {} reply channel closed", reply.kind.command()))
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => keep.push(reply),
            }
        }
        self.lifecycle_replies = keep;
        for message in failures {
            self.emit(EngineEffect::Error { message });
        }
        for kind in completed {
            match kind {
                ReplyKind::Stop => self.feed_session(SessionEvent::Paused, now),
                ReplyKind::Continue => self.feed_session(SessionEvent::Resumed, now),
            }
        }
    }

    /// Runs the `set_password` sequence when QMP is ready.
    pub(super) fn maybe_send_password(&mut self, now: u64) {
        if !self.password_requested
            || self.password_done
            || self.password_failed
            || self.password_reply.is_some()
        {
            return;
        }
        if self.rfb_password.is_none() {
            if self.password_missing {
                self.fail_password("stream password is missing or malformed");
            } else {
                // Explicit `None` password: local test server with `None`
                // security; no QMP password to install.
                self.password_done = true;
                self.feed_session(SessionEvent::PasswordInstalled, now);
                self.feed_session(SessionEvent::VncListenerReady, now);
            }
            return;
        }
        if now < self.password_next_ms || self.qmp.state() != QmpMuxState::Ready {
            return;
        }
        let Some(password) = self.rfb_password.clone() else {
            return;
        };
        let command = serde_json::json!({
            "execute": "set_password",
            "arguments": {
                "protocol": "vnc",
                "password": password,
                "connected": "keep",
            },
        });
        let rx = self.qmp.request(QmpPriority::Control, command);
        self.password_reply = Some(rx);
        self.password_attempts = self.password_attempts.saturating_add(1);
    }

    /// Polls the pending `set_password` reply and retries with backoff.
    pub(super) fn poll_password(&mut self, now: u64) {
        enum Outcome {
            Pending,
            Closed,
            Installed,
            Failed { message: String, rejected: bool },
        }
        let outcome = match self.password_reply.as_mut() {
            None => Outcome::Pending,
            Some(reply) => match reply.try_recv() {
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Outcome::Pending,
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Outcome::Closed,
                Ok(Ok(_)) => Outcome::Installed,
                Ok(Err(error)) => Outcome::Failed {
                    rejected: matches!(error, QmpMuxError::Rejected { .. }),
                    message: error.to_string(),
                },
            },
        };
        match outcome {
            Outcome::Pending => {}
            Outcome::Closed => {
                self.password_reply = None;
                self.password_failure(String::from("QMP reply channel closed"), false, now);
            }
            Outcome::Installed => {
                self.password_reply = None;
                self.password_done = true;
                self.emit(EngineEffect::VncPasswordInstalled);
                self.feed_session(SessionEvent::PasswordInstalled, now);
                self.feed_session(SessionEvent::VncListenerReady, now);
            }
            Outcome::Failed { message, rejected } => {
                self.password_reply = None;
                self.password_failure(message, rejected, now);
            }
        }
        if self.password_requested
            && !self.password_done
            && !self.password_failed
            && self.password_reply.is_none()
            && now >= self.password_next_ms
        {
            self.maybe_send_password(now);
        }
    }

    fn password_failure(&mut self, message: String, rejected: bool, now: u64) {
        if rejected || self.password_attempts >= PASSWORD_MAX_ATTEMPTS {
            self.fail_password(&message);
            return;
        }
        let backoff = password_backoff(self.password_attempts);
        self.password_next_ms = now.saturating_add(u64::from(backoff));
        self.emit(EngineEffect::Error {
            message: format!("QMP set_password attempt failed: {message}"),
        });
    }

    fn fail_password(&mut self, message: &str) {
        if self.password_failed {
            return;
        }
        self.password_failed = true;
        self.emit(EngineEffect::VncPasswordFailed {
            message: message.to_owned(),
        });
        let now = self.now_ms();
        self.feed_session(
            SessionEvent::RfbFailed {
                reason: FailureReason::Qmp,
            },
            now,
        );
    }

    pub(super) fn reset_cursor(&mut self) {
        self.cursor = reims_platform::present::CursorCommand::Reset;
        self.present_send(reims_platform::present::PresentCommand::SetCursor(
            reims_platform::present::CursorCommand::Reset,
        ));
    }

    /// Presentation view used by the layout: Mac mode always shows the full
    /// desktop, and App windows falls back to the full desktop login surface
    /// while macOS has no Aqua session so the password can be typed without
    /// switching views. The user's selected view stays unchanged.
    pub(super) fn presentation_view(&self) -> StreamView {
        presentation_view_for(self.view, self.session.phase())
    }

    /// Effective surfaces visibility: hidden until the session reaches Live
    /// or shows the full desktop login screen in `Degraded{NoAquaSession}`.
    pub(super) fn output_enabled(&self) -> bool {
        self.surfaces_visible || self.login_desktop_visible()
    }

    pub(super) fn login_desktop_visible(&self) -> bool {
        matches!(
            self.session.phase(),
            SessionPhase::Degraded {
                reason: DegradeReason::NoAquaSession
            }
        )
    }

    /// True while an input event may be delivered immediately.
    pub(super) fn input_delivery_allowed(&self) -> bool {
        matches!(
            self.session.phase(),
            SessionPhase::Live
                | SessionPhase::Degraded { .. }
                | SessionPhase::Syncing { .. }
                | SessionPhase::Connecting { .. }
                | SessionPhase::Starting
        )
    }
}

fn password_backoff(attempt: u32) -> u32 {
    let shift = attempt.saturating_sub(1).min(3);
    (PASSWORD_BACKOFF_BASE_MS << shift).min(PASSWORD_BACKOFF_MAX_MS)
}

/// Resolves the view whose layout is presented for the current session phase.
pub(super) fn presentation_view_for(view: StreamView, phase: &SessionPhase) -> StreamView {
    if view == StreamView::MacMode
        || matches!(
            phase,
            SessionPhase::Degraded {
                reason: DegradeReason::NoAquaSession
            }
        )
    {
        StreamView::MacMode
    } else {
        view
    }
}
