//! UI snapshot publication and idle power evaluation.

use reims_stream::layout::WindowRole;
use reims_stream::session_sm::{
    DegradeReason, FailureReason, IdleSignals, PowerDecision, SNAPSHOT_HEARTBEAT_MS,
    SNAPSHOT_MIN_INTERVAL_MS, SessionEvent, SessionPhase, StreamUiSnapshot, UiWindow,
};
use reims_stream::types::DisplayProfile;

use super::runtime::{Engine, lock_unpoisoned};

impl Engine {
    /// Evaluates the idle power policy when configured.
    pub(super) fn evaluate_idle_power(&mut self, now: u64) {
        let Some(config) = self.power else {
            return;
        };
        let delay = config.idle_pause_delay_ms.max(1);
        let recent_input = self
            .last_input_ms
            .is_some_and(|at| now.saturating_sub(at) < delay);
        let signals = IdleSignals {
            view: self.view,
            open_app_windows: self.tree.visible_app_count(),
            guest_input_recent: recent_input,
            running_jobs: 0,
            installer_active: false,
            audio_active: false,
            hibernate_supported: false,
            hibernate_verified: false,
        };
        let decision = self.idle_power.evaluate(now, &config, &signals);
        if decision == PowerDecision::RequestPause
            && matches!(*self.session.phase(), SessionPhase::Live)
        {
            self.feed_session(
                SessionEvent::PauseRequested {
                    reason: reims_stream::session_sm::PauseReason::Idle,
                },
                now,
            );
        }
    }

    /// Publishes a UI snapshot when the throttle and dirty/heartbeat rules
    /// allow it (at most 4 Hz, at least 2 Hz while active).
    pub(super) fn publish_snapshot_if_due(&mut self, now: u64) {
        let due = match self.last_publish_ms {
            None => true,
            Some(last) => {
                let elapsed = now.saturating_sub(last);
                elapsed >= SNAPSHOT_MIN_INTERVAL_MS
                    && (self.snapshot_dirty || elapsed >= SNAPSHOT_HEARTBEAT_MS)
            }
        };
        if due {
            self.publish_snapshot(now);
        }
    }

    /// Publishes a snapshot immediately.
    pub(super) fn publish_snapshot(&mut self, now: u64) {
        self.snapshot_revision = self.snapshot_revision.saturating_add(1);
        let snapshot = self.build_snapshot(now);
        *lock_unpoisoned(&self.snapshots) = Some(snapshot);
        if let Some(waker) = &self.snapshot_waker {
            waker();
        }
        self.snapshot_dirty = false;
        self.last_publish_ms = Some(now);
        while self.frame_times.len() > 256 {
            self.frame_times.pop_front();
        }
    }

    fn build_snapshot(&self, now: u64) -> StreamUiSnapshot {
        let phase = *self.session.phase();
        let (width, height) = {
            let guard = super::runtime::lock_frame(&self.frame);
            (guard.width, guard.height)
        };
        let windows: Vec<UiWindow> = self
            .tree
            .nodes
            .iter()
            .filter(|node| matches!(node.role, WindowRole::App))
            .map(|node| UiWindow {
                id: node.key.window_id,
                app: node.key.app.clone(),
                bundle: node.key.bundle.clone(),
                title: node.title.clone().unwrap_or_else(|| node.key.app.clone()),
                visible: node.visible,
                minimized: node.minimized,
            })
            .collect();
        let front_pid = self.front_app().map(|front| front.pid);
        let quiet_ms = self.idle_power.quiet_for_ms(now);
        let auto_pause_in_ms = match (&self.power, quiet_ms) {
            (Some(config), Some(quiet)) if config.idle_pause => {
                Some(config.idle_pause_delay_ms.saturating_sub(quiet))
            }
            _ => None,
        };
        let failure = match phase {
            SessionPhase::Failed { reason } => Some(failure_key(reason).to_owned()),
            _ => None,
        };
        let hidden_phase = matches!(
            phase,
            SessionPhase::Stopping
                | SessionPhase::Stopped
                | SessionPhase::Hibernating { .. }
                | SessionPhase::Hibernated
        );
        let surfaces_visible =
            !hidden_phase && (self.surfaces_visible || self.login_desktop_visible());
        StreamUiSnapshot {
            revision: self.snapshot_revision,
            updated_at_ms: now,
            vm: self.vm_name.clone(),
            profile: DisplayProfile::Stream,
            status: self.session.status(),
            view: Some(self.view),
            width,
            height,
            fps: self.compute_fps(now),
            windows,
            front_pid,
            windows_stale: self.windows_stale
                || matches!(
                    phase,
                    SessionPhase::Degraded {
                        reason: DegradeReason::WindowsStale
                    }
                ),
            quiet_ms,
            auto_pause_in_ms,
            jobs: Vec::new(),
            failure,
            notice: self.last_notice.map(str::to_owned),
            surfaces_visible,
        }
    }

    fn compute_fps(&self, now: u64) -> u16 {
        let count = self
            .frame_times
            .iter()
            .filter(|at| now.saturating_sub(**at) <= 2_000)
            .count();
        u16::try_from(count / 2).unwrap_or(u16::MAX)
    }
}

fn failure_key(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::RfbAuth => "stream-error-rfb-auth",
        FailureReason::RfbProtocol => "stream-error-rfb-protocol",
        FailureReason::VncConnect => "stream-error-vnc-connect",
        FailureReason::Qmp => "stream-error-qmp",
        FailureReason::EngineStart => "stream-error-engine-start",
        FailureReason::ResumeProfileMismatch => "stream-error-resume-profile-mismatch",
        FailureReason::Timeout => "stream-error-timeout",
        FailureReason::NoAquaSession => "stream-error-no-aqua-session",
        FailureReason::Stopped => "stream-error-stopped",
    }
}
