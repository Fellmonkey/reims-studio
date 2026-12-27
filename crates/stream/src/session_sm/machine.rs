//! Deterministic session state machine.

use crate::types::{DisplayProfile, StreamView};

use super::state::{
    AQUA_SESSION_TIMEOUT_MS, DegradeReason, FailureReason, PauseReason, RFB_RETRY_BASE_MS,
    RFB_RETRY_MAX_MS, SessionEffect, SessionEvent, SessionPhase, SessionStatus, WAKE_MAX_RETRIES,
    WAKE_TIMEOUT_MS,
};

const NOTICE_NO_AQUA: &str = "stream-notice-no-aqua-session";
const NOTICE_AQUA_READY: &str = "stream-notice-aqua-session-ready";
const NOTICE_WINDOWS_STALE: &str = "stream-notice-windows-stale";
const NOTICE_WINDOWS_FRESH: &str = "stream-notice-windows-fresh";

/// Pure stream session state machine.
///
/// Drives [`SessionPhase`] from [`SessionEvent`]s and returns the list of
/// [`SessionEffect`]s the engine must execute. All time comes from the
/// `now_ms` argument; the machine performs no I/O and holds no OS handles.
#[derive(Debug, Clone)]
pub struct SessionMachine {
    phase: SessionPhase,
    view: StreamView,
    // Starting handshake.
    qmp_ready: bool,
    password_installed: bool,
    vnc_listener_ready: bool,
    // RFB connect/retry.
    rfb_attempt: u32,
    retry_due_ms: Option<u64>,
    // Sync progress (mirrored into SessionPhase::Syncing).
    sync_full_frame: bool,
    sync_fresh_windows: bool,
    aqua_ok: bool,
    aqua_wait_since_ms: Option<u64>,
    last_snapshot_seq: u64,
    // Pause/wake bookkeeping.
    pause_seq: u64,
    last_pause_reason: PauseReason,
    wake_resumed: bool,
    wake_full_frame: bool,
    wake_fresh_windows: bool,
    wake_retries: u8,
    wake_attempt_started_ms: u64,
    wake_seq_target: u64,
}

impl Default for SessionMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionMachine {
    /// Creates a machine in [`SessionPhase::Stopped`] with the default
    /// `AppWindows` view.
    #[must_use]
    pub fn new() -> Self {
        Self {
            phase: SessionPhase::Stopped,
            view: StreamView::AppWindows,
            qmp_ready: false,
            password_installed: false,
            vnc_listener_ready: false,
            rfb_attempt: 0,
            retry_due_ms: None,
            sync_full_frame: false,
            sync_fresh_windows: false,
            aqua_ok: false,
            aqua_wait_since_ms: None,
            last_snapshot_seq: 0,
            pause_seq: 0,
            last_pause_reason: PauseReason::User,
            wake_resumed: false,
            wake_full_frame: false,
            wake_fresh_windows: false,
            wake_retries: 0,
            wake_attempt_started_ms: 0,
            wake_seq_target: 0,
        }
    }

    /// Current phase.
    #[must_use]
    pub fn phase(&self) -> &SessionPhase {
        &self.phase
    }

    /// UI-facing status derived from the current phase.
    #[must_use]
    pub fn status(&self) -> SessionStatus {
        match self.phase {
            SessionPhase::Stopped => SessionStatus::Stopped,
            SessionPhase::Starting
            | SessionPhase::Connecting { .. }
            | SessionPhase::Syncing { .. } => SessionStatus::Connecting,
            SessionPhase::Live => SessionStatus::Connected,
            SessionPhase::Degraded { reason } => match reason {
                DegradeReason::RfbDisconnected => SessionStatus::Reconnecting,
                DegradeReason::WindowsStale => SessionStatus::StaleWindows,
                DegradeReason::NoAquaSession => SessionStatus::WaitingForLogin,
            },
            SessionPhase::Paused { .. } => SessionStatus::Paused,
            SessionPhase::Waking => SessionStatus::Waking,
            SessionPhase::Hibernating { .. } => SessionStatus::Hibernating,
            SessionPhase::Hibernated => SessionStatus::Hibernated,
            SessionPhase::Stopping => SessionStatus::Stopping,
            SessionPhase::Failed { .. } => SessionStatus::Failed,
        }
    }

    /// Active presentation view (`AppWindows` by default).
    #[must_use]
    pub fn view(&self) -> StreamView {
        self.view
    }

    /// Applies one event at `now_ms` and returns the effects to execute.
    ///
    /// `now_ms` is authoritative for deadlines; for `Tick` events the larger
    /// of `now_ms` and the tick payload is used. Events that are invalid for
    /// the current phase are ignored and return an empty vector.
    pub fn on_event(&mut self, event: SessionEvent, now_ms: u64) -> Vec<SessionEffect> {
        if let SessionEvent::ViewChanged { view } = event {
            self.view = view;
            return vec![SessionEffect::SetView(view), SessionEffect::PublishSnapshot];
        }
        let tick_now = match &event {
            SessionEvent::Tick { now_ms: tick } => now_ms.max(*tick),
            _ => now_ms,
        };
        match self.phase {
            SessionPhase::Stopped => self.on_stopped(event),
            SessionPhase::Starting => self.on_starting(event, now_ms),
            SessionPhase::Connecting { .. } => self.on_connecting(event, now_ms),
            SessionPhase::Syncing { .. } => self.on_syncing(event, now_ms),
            SessionPhase::Live => self.on_live(event, now_ms),
            SessionPhase::Degraded { reason } => self.on_degraded(reason, event, now_ms, tick_now),
            SessionPhase::Paused { .. } => self.on_paused(event, now_ms),
            SessionPhase::Waking => self.on_waking(event, tick_now),
            SessionPhase::Hibernating { .. } => self.on_hibernating(event),
            SessionPhase::Hibernated => self.on_hibernated(event),
            SessionPhase::Stopping => self.on_stopping(event),
            SessionPhase::Failed { .. } => self.on_failed(event),
        }
    }

    fn on_stopped(&mut self, event: SessionEvent) -> Vec<SessionEffect> {
        match event {
            SessionEvent::StartStream { .. } => self.begin_start(),
            _ => Vec::new(),
        }
    }

    fn on_starting(&mut self, event: SessionEvent, _now_ms: u64) -> Vec<SessionEffect> {
        match event {
            SessionEvent::EngineStarted => Vec::new(),
            SessionEvent::QmpReady => {
                if self.qmp_ready {
                    Vec::new()
                } else {
                    self.qmp_ready = true;
                    vec![SessionEffect::InstallVncPassword]
                }
            }
            SessionEvent::PasswordInstalled => {
                self.password_installed = true;
                self.maybe_connect()
            }
            SessionEvent::VncListenerReady => {
                self.vnc_listener_ready = true;
                self.maybe_connect()
            }
            SessionEvent::RfbFailed { reason } => self.fail_starting(reason),
            SessionEvent::RfbDisconnected => self.fail_starting(FailureReason::VncConnect),
            SessionEvent::StopRequested => self.stop_active(),
            _ => Vec::new(),
        }
    }

    fn on_connecting(&mut self, event: SessionEvent, now_ms: u64) -> Vec<SessionEffect> {
        match event {
            SessionEvent::RfbConnected => Vec::new(),
            SessionEvent::RfbReady { .. } => {
                self.sync_full_frame = false;
                self.aqua_wait_since_ms = None;
                self.rfb_attempt = 0;
                self.retry_due_ms = None;
                self.phase = self.sync_phase();
                vec![
                    SessionEffect::SetRequestsEnabled(true),
                    SessionEffect::RequestFullRefresh,
                ]
            }
            SessionEvent::RfbFailed { reason } if is_terminal_rfb_failure(reason) => {
                self.phase = SessionPhase::Failed { reason };
                vec![SessionEffect::CloseRfb]
            }
            SessionEvent::RfbFailed { .. } | SessionEvent::RfbDisconnected => {
                self.schedule_rfb_retry(now_ms)
            }
            SessionEvent::StopRequested => self.stop_active(),
            _ => Vec::new(),
        }
    }

    fn on_syncing(&mut self, event: SessionEvent, now_ms: u64) -> Vec<SessionEffect> {
        match event {
            SessionEvent::FullFrame { .. } => {
                self.sync_full_frame = true;
                self.mark_aqua_wait(now_ms);
                self.sync_advance()
            }
            SessionEvent::WindowsSnapshot { seq, .. } => {
                self.note_snapshot(seq);
                self.mark_aqua_wait(now_ms);
                self.sync_advance()
            }
            SessionEvent::AquaSessionSeen { .. } => {
                self.aqua_ok = true;
                self.aqua_wait_since_ms = None;
                self.sync_advance()
            }
            SessionEvent::WindowsStale => {
                self.sync_fresh_windows = false;
                self.phase = SessionPhase::Degraded {
                    reason: DegradeReason::WindowsStale,
                };
                vec![SessionEffect::Notice {
                    key: NOTICE_WINDOWS_STALE,
                }]
            }
            SessionEvent::Tick { .. } => self.check_aqua_timeout(now_ms),
            SessionEvent::RfbReady { .. } => self.new_rfb_connection(),
            SessionEvent::RfbFailed { .. } | SessionEvent::RfbDisconnected => {
                self.schedule_rfb_retry(now_ms)
            }
            SessionEvent::StopRequested => self.stop_active(),
            _ => Vec::new(),
        }
    }

    fn on_live(&mut self, event: SessionEvent, now_ms: u64) -> Vec<SessionEffect> {
        match event {
            SessionEvent::WindowsSnapshot { seq, .. } => {
                self.note_snapshot(seq);
                Vec::new()
            }
            SessionEvent::AquaSessionSeen { .. } => {
                self.aqua_ok = true;
                Vec::new()
            }
            SessionEvent::WindowsStale => {
                self.sync_full_frame = true;
                self.sync_fresh_windows = false;
                self.phase = SessionPhase::Degraded {
                    reason: DegradeReason::WindowsStale,
                };
                vec![SessionEffect::Notice {
                    key: NOTICE_WINDOWS_STALE,
                }]
            }
            SessionEvent::RfbReady { .. } => self.new_rfb_connection(),
            SessionEvent::RfbFailed { .. } | SessionEvent::RfbDisconnected => {
                self.schedule_rfb_retry(now_ms)
            }
            SessionEvent::PauseRequested { reason } => {
                self.pause_seq = self.last_snapshot_seq;
                self.last_pause_reason = reason;
                self.phase = SessionPhase::Paused { reason };
                vec![
                    SessionEffect::FlushInputs,
                    SessionEffect::SendQmpStop,
                    SessionEffect::SetRequestsEnabled(false),
                ]
            }
            SessionEvent::HibernateRequested => {
                self.phase = SessionPhase::Hibernating { percent: None };
                vec![
                    SessionEffect::FlushInputs,
                    SessionEffect::SendQmpStop,
                    SessionEffect::RequestHibernate,
                ]
            }
            SessionEvent::StopRequested => self.stop_active(),
            _ => Vec::new(),
        }
    }

    fn on_degraded(
        &mut self,
        reason: DegradeReason,
        event: SessionEvent,
        now_ms: u64,
        tick_now: u64,
    ) -> Vec<SessionEffect> {
        match reason {
            DegradeReason::RfbDisconnected => match event {
                SessionEvent::Tick { .. } => self.retry_tick(tick_now),
                SessionEvent::WindowsSnapshot { seq, .. } => {
                    self.note_snapshot(seq);
                    Vec::new()
                }
                SessionEvent::AquaSessionSeen { .. } => {
                    self.aqua_ok = true;
                    self.aqua_wait_since_ms = None;
                    Vec::new()
                }
                SessionEvent::StopRequested => self.stop_active(),
                _ => Vec::new(),
            },
            DegradeReason::WindowsStale => match event {
                SessionEvent::FullFrame { .. } => {
                    self.sync_full_frame = true;
                    self.mark_aqua_wait(now_ms);
                    Vec::new()
                }
                SessionEvent::WindowsFresh => self.recover_from_stale(),
                SessionEvent::WindowsSnapshot { seq, .. } => {
                    self.note_snapshot(seq);
                    self.recover_from_stale()
                }
                SessionEvent::AquaSessionSeen { .. } => {
                    self.aqua_ok = true;
                    self.aqua_wait_since_ms = None;
                    Vec::new()
                }
                SessionEvent::RfbFailed { .. } | SessionEvent::RfbDisconnected => {
                    self.schedule_rfb_retry(now_ms)
                }
                SessionEvent::StopRequested => self.stop_active(),
                _ => Vec::new(),
            },
            DegradeReason::NoAquaSession => match event {
                SessionEvent::AquaSessionSeen { .. } => {
                    self.aqua_ok = true;
                    self.aqua_wait_since_ms = None;
                    let mut effects = vec![SessionEffect::Notice {
                        key: NOTICE_AQUA_READY,
                    }];
                    effects.extend(self.sync_advance());
                    effects
                }
                SessionEvent::WindowsSnapshot { seq, .. } => {
                    self.note_snapshot(seq);
                    if self.aqua_ok {
                        self.sync_advance()
                    } else {
                        Vec::new()
                    }
                }
                SessionEvent::FullFrame { .. } => {
                    self.sync_full_frame = true;
                    Vec::new()
                }
                SessionEvent::RfbFailed { .. } | SessionEvent::RfbDisconnected => {
                    self.schedule_rfb_retry(now_ms)
                }
                SessionEvent::StopRequested => self.stop_active(),
                _ => Vec::new(),
            },
        }
    }

    fn on_paused(&mut self, event: SessionEvent, now_ms: u64) -> Vec<SessionEffect> {
        match event {
            SessionEvent::Paused => vec![SessionEffect::PublishSnapshot],
            SessionEvent::WakeRequested { .. }
            | SessionEvent::UserInput { .. }
            | SessionEvent::JobStarted { .. } => self.begin_wake(now_ms),
            SessionEvent::HibernateRequested => {
                self.phase = SessionPhase::Hibernating { percent: None };
                vec![SessionEffect::FlushInputs, SessionEffect::RequestHibernate]
            }
            SessionEvent::WindowsSnapshot { seq, .. } => {
                self.last_snapshot_seq = self.last_snapshot_seq.max(seq);
                Vec::new()
            }
            SessionEvent::AquaSessionSeen { .. } => {
                self.aqua_ok = true;
                Vec::new()
            }
            SessionEvent::StopRequested => self.stop_active(),
            _ => Vec::new(),
        }
    }

    fn on_waking(&mut self, event: SessionEvent, tick_now: u64) -> Vec<SessionEffect> {
        match event {
            SessionEvent::Resumed => {
                if self.wake_resumed {
                    Vec::new()
                } else {
                    self.wake_resumed = true;
                    vec![
                        SessionEffect::SetRequestsEnabled(true),
                        SessionEffect::RequestFullRefresh,
                    ]
                }
            }
            SessionEvent::FullFrame { .. } => {
                self.wake_full_frame = true;
                self.check_wake_complete()
            }
            SessionEvent::WindowsSnapshot { seq, .. } => {
                self.last_snapshot_seq = self.last_snapshot_seq.max(seq);
                if seq > self.wake_seq_target {
                    self.wake_fresh_windows = true;
                }
                self.check_wake_complete()
            }
            SessionEvent::AquaSessionSeen { .. } => {
                // A live window-feed message (snapshot, event or heartbeat)
                // after wake proves the feed is fresh even when the merged
                // snapshot sequence did not advance. The full frame is still
                // required before wake completes.
                self.aqua_ok = true;
                self.wake_fresh_windows = true;
                self.check_wake_complete()
            }
            SessionEvent::ResyncComplete => self.check_wake_complete(),
            SessionEvent::Tick { .. } => self.check_wake_timeout(tick_now),
            SessionEvent::RfbFailed { .. } | SessionEvent::RfbDisconnected => {
                self.schedule_rfb_retry(tick_now)
            }
            SessionEvent::StopRequested => self.stop_active(),
            _ => Vec::new(),
        }
    }

    fn on_hibernating(&mut self, event: SessionEvent) -> Vec<SessionEffect> {
        match event {
            SessionEvent::HibernateProgress { percent } => {
                self.phase = SessionPhase::Hibernating { percent };
                Vec::new()
            }
            SessionEvent::Hibernated => {
                self.phase = SessionPhase::Hibernated;
                vec![
                    SessionEffect::CloseRfb,
                    SessionEffect::ShowSurfaces(false),
                    SessionEffect::PublishSnapshot,
                ]
            }
            SessionEvent::HibernateFailed { .. } => {
                self.phase = SessionPhase::Paused {
                    reason: self.last_pause_reason,
                };
                vec![SessionEffect::PublishSnapshot]
            }
            SessionEvent::StopRequested => {
                self.phase = SessionPhase::Stopping;
                vec![
                    SessionEffect::FlushInputs,
                    SessionEffect::CloseRfb,
                    SessionEffect::CancelHibernate,
                    SessionEffect::StopEngine,
                ]
            }
            _ => Vec::new(),
        }
    }

    fn on_hibernated(&mut self, event: SessionEvent) -> Vec<SessionEffect> {
        match event {
            SessionEvent::StartStream { .. } => self.begin_start(),
            SessionEvent::StopRequested => {
                self.phase = SessionPhase::Stopping;
                vec![SessionEffect::StopEngine]
            }
            _ => Vec::new(),
        }
    }

    fn on_stopping(&mut self, event: SessionEvent) -> Vec<SessionEffect> {
        match event {
            SessionEvent::Stopped => self.enter_stopped(),
            _ => Vec::new(),
        }
    }

    fn on_failed(&mut self, event: SessionEvent) -> Vec<SessionEffect> {
        match event {
            SessionEvent::StartStream { .. } => self.begin_start(),
            SessionEvent::StopRequested => {
                self.phase = SessionPhase::Stopping;
                vec![
                    SessionEffect::FlushInputs,
                    SessionEffect::CloseRfb,
                    SessionEffect::StopEngine,
                ]
            }
            SessionEvent::Stopped => self.enter_stopped(),
            _ => Vec::new(),
        }
    }

    fn reset_run(&mut self) {
        self.qmp_ready = false;
        self.password_installed = false;
        self.vnc_listener_ready = false;
        self.rfb_attempt = 0;
        self.retry_due_ms = None;
        self.sync_full_frame = false;
        self.sync_fresh_windows = false;
        self.aqua_ok = false;
        self.aqua_wait_since_ms = None;
        self.last_snapshot_seq = 0;
        self.pause_seq = 0;
        self.last_pause_reason = PauseReason::User;
        self.wake_resumed = false;
        self.wake_full_frame = false;
        self.wake_fresh_windows = false;
        self.wake_retries = 0;
        self.wake_attempt_started_ms = 0;
        self.wake_seq_target = 0;
    }

    fn begin_start(&mut self) -> Vec<SessionEffect> {
        self.reset_run();
        self.phase = SessionPhase::Starting;
        vec![SessionEffect::LaunchEngine {
            profile: DisplayProfile::Stream,
        }]
    }

    fn enter_stopped(&mut self) -> Vec<SessionEffect> {
        self.reset_run();
        self.phase = SessionPhase::Stopped;
        vec![
            SessionEffect::ShowSurfaces(false),
            SessionEffect::SetRequestsEnabled(false),
            SessionEffect::PublishSnapshot,
        ]
    }

    fn stop_active(&mut self) -> Vec<SessionEffect> {
        self.phase = SessionPhase::Stopping;
        vec![
            SessionEffect::FlushInputs,
            SessionEffect::CloseRfb,
            SessionEffect::StopEngine,
        ]
    }

    fn maybe_connect(&mut self) -> Vec<SessionEffect> {
        if self.password_installed && self.vnc_listener_ready {
            self.rfb_attempt = 0;
            self.retry_due_ms = None;
            self.phase = SessionPhase::Connecting { attempt: 0 };
            vec![SessionEffect::ConnectRfb { full: true }]
        } else {
            Vec::new()
        }
    }

    fn fail_starting(&mut self, reason: FailureReason) -> Vec<SessionEffect> {
        let reason = if reason == FailureReason::ResumeProfileMismatch {
            FailureReason::ResumeProfileMismatch
        } else {
            FailureReason::VncConnect
        };
        self.phase = SessionPhase::Failed { reason };
        Vec::new()
    }

    fn schedule_rfb_retry(&mut self, now_ms: u64) -> Vec<SessionEffect> {
        let delay = retry_delay_ms(self.rfb_attempt);
        self.rfb_attempt = self.rfb_attempt.saturating_add(1);
        self.retry_due_ms = Some(now_ms.saturating_add(u64::from(delay)));
        self.phase = SessionPhase::Degraded {
            reason: DegradeReason::RfbDisconnected,
        };
        vec![
            SessionEffect::CloseRfb,
            SessionEffect::RetryAfter { ms: delay },
        ]
    }

    fn retry_tick(&mut self, now_ms: u64) -> Vec<SessionEffect> {
        if self.retry_due_ms.is_some_and(|due| now_ms >= due) {
            self.retry_due_ms = None;
            let attempt = self.rfb_attempt;
            self.phase = SessionPhase::Connecting { attempt };
            vec![SessionEffect::ConnectRfb { full: true }]
        } else {
            Vec::new()
        }
    }

    fn sync_phase(&self) -> SessionPhase {
        SessionPhase::Syncing {
            full_frame: self.sync_full_frame,
            fresh_windows: self.sync_fresh_windows,
        }
    }

    /// Applies the completion rule for Syncing: full frame, fresh window
    /// snapshot and confirmed Aqua session move the session to Live.
    fn sync_advance(&mut self) -> Vec<SessionEffect> {
        if self.sync_full_frame && self.sync_fresh_windows && self.aqua_ok {
            self.phase = SessionPhase::Live;
            self.aqua_wait_since_ms = None;
            vec![
                SessionEffect::ShowSurfaces(true),
                SessionEffect::ResyncComplete,
                SessionEffect::PublishSnapshot,
            ]
        } else {
            if self.aqua_ok {
                self.aqua_wait_since_ms = None;
            }
            self.phase = self.sync_phase();
            Vec::new()
        }
    }

    fn new_rfb_connection(&mut self) -> Vec<SessionEffect> {
        self.sync_full_frame = false;
        self.aqua_wait_since_ms = None;
        self.phase = self.sync_phase();
        vec![
            SessionEffect::SetRequestsEnabled(true),
            SessionEffect::RequestFullRefresh,
        ]
    }

    fn note_snapshot(&mut self, seq: u64) {
        self.last_snapshot_seq = self.last_snapshot_seq.max(seq);
        self.sync_fresh_windows = true;
    }

    fn mark_aqua_wait(&mut self, now_ms: u64) {
        if !self.aqua_ok && self.aqua_wait_since_ms.is_none() {
            self.aqua_wait_since_ms = Some(now_ms);
        }
    }

    fn check_aqua_timeout(&mut self, now_ms: u64) -> Vec<SessionEffect> {
        let timed_out = !self.aqua_ok
            && self
                .aqua_wait_since_ms
                .is_some_and(|since| now_ms.saturating_sub(since) >= AQUA_SESSION_TIMEOUT_MS);
        if !timed_out {
            return Vec::new();
        }
        self.aqua_wait_since_ms = None;
        self.phase = SessionPhase::Degraded {
            reason: DegradeReason::NoAquaSession,
        };
        vec![
            SessionEffect::Notice {
                key: NOTICE_NO_AQUA,
            },
            SessionEffect::PublishSnapshot,
        ]
    }

    fn recover_from_stale(&mut self) -> Vec<SessionEffect> {
        self.sync_fresh_windows = true;
        let complete = self.sync_full_frame && self.sync_fresh_windows && self.aqua_ok;
        if complete {
            self.phase = SessionPhase::Live;
            self.aqua_wait_since_ms = None;
        } else {
            self.phase = self.sync_phase();
        }
        vec![
            SessionEffect::Notice {
                key: NOTICE_WINDOWS_FRESH,
            },
            SessionEffect::PublishSnapshot,
        ]
    }

    fn begin_wake(&mut self, now_ms: u64) -> Vec<SessionEffect> {
        self.phase = SessionPhase::Waking;
        self.wake_resumed = false;
        self.wake_full_frame = false;
        self.wake_fresh_windows = false;
        self.wake_retries = 0;
        self.wake_attempt_started_ms = now_ms;
        self.wake_seq_target = self.pause_seq;
        vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock]
    }

    fn check_wake_complete(&mut self) -> Vec<SessionEffect> {
        if !(self.wake_full_frame && self.wake_fresh_windows) {
            return Vec::new();
        }
        self.sync_full_frame = true;
        self.sync_fresh_windows = true;
        self.phase = SessionPhase::Live;
        let mut effects = Vec::new();
        if !self.wake_resumed {
            self.wake_resumed = true;
            effects.push(SessionEffect::SetRequestsEnabled(true));
        }
        effects.push(SessionEffect::ResyncComplete);
        effects.push(SessionEffect::PublishSnapshot);
        effects
    }

    fn check_wake_timeout(&mut self, now_ms: u64) -> Vec<SessionEffect> {
        if now_ms.saturating_sub(self.wake_attempt_started_ms) < WAKE_TIMEOUT_MS {
            return Vec::new();
        }
        if self.wake_retries < WAKE_MAX_RETRIES {
            self.wake_retries += 1;
            self.wake_attempt_started_ms = now_ms;
            if self.wake_resumed {
                vec![SessionEffect::RequestFullRefresh]
            } else {
                vec![SessionEffect::SendQmpCont, SessionEffect::ResyncGuestClock]
            }
        } else {
            self.phase = SessionPhase::Failed {
                reason: FailureReason::Timeout,
            };
            Vec::new()
        }
    }
}

fn retry_delay_ms(attempt: u32) -> u32 {
    let shift = attempt.min(3);
    (RFB_RETRY_BASE_MS << shift).min(RFB_RETRY_MAX_MS)
}

fn is_terminal_rfb_failure(reason: FailureReason) -> bool {
    matches!(
        reason,
        FailureReason::RfbAuth | FailureReason::RfbProtocol | FailureReason::ResumeProfileMismatch
    )
}

#[cfg(test)]
mod tests;
