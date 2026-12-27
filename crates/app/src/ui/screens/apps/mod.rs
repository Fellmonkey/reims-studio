//! Apps screen: Stream session status, view controls, gate cards and the
//! app library.
//!
//! The screen is one pure view over `Studio`: the header, view control and
//! status card stay fixed above the single scroll area that holds the library
//! grid (or the one gate card that replaces it).

use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Background, Border, Length, Theme};
use reims_core::prelude::{DefaultViewMode, StreamView, effective_power_config};
use reims_stream::session_sm::{DegradeReason, PauseReason, SessionPhase, SessionStatus};

use crate::i18n::{make_args, num_arg, str_arg};
use crate::state::{
    RunningProfile, profile_key, restart_hint_needed, running_profile, selected_view,
};
use crate::stream_session::{self, StreamStatus};
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use crate::ui::widgets;
use crate::{Message, Stage, Studio};

mod modals;
mod tiles;

#[cfg(test)]
mod tests;

/// Wraps the window content in the Apps modal overlay currently open, if any.
pub(crate) fn overlay_modal<'a>(page: Ui<'a>, studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    modals::overlay(page, studio, theme)
}

/// What replaces the library grid when the page cannot talk to the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppsGate {
    /// The installed engine does not advertise `window-stream`.
    NoCapability,
    /// The VM uses the Window profile and is stopped.
    StartInStream,
    /// The VM runs in the Window profile; switching to Stream restarts it.
    NeedsStream,
    /// A Stream-profile VM is stopped (or hibernated).
    VmStopped {
        /// A suspend snapshot exists to resume instead of starting cold.
        suspended: bool,
    },
    /// A Stream-profile VM runs without an in-process Stream session.
    SessionInactive,
    /// The guest is at the macOS login screen (no Aqua session yet).
    WaitingForLogin,
    /// The display stream terminated with an error.
    StreamFailed,
    /// The guest agent or window feed is not reporting.
    AgentNotReporting,
}

/// Inputs of the gate decision, kept explicit so every case is testable
/// without a booted studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GateInputs {
    /// Engine capability `window-stream` is advertised.
    pub(crate) capable: bool,
    /// The saved preferred view uses the Stream profile.
    pub(crate) profile_stream: bool,
    /// The VM process is running.
    pub(crate) vm_running: bool,
    /// A suspend snapshot exists for the VM.
    pub(crate) suspended: bool,
    /// A Stream session is attached for the VM.
    pub(crate) session_active: bool,
    /// Current session status from the Stream status snapshot.
    pub(crate) status: SessionStatus,
    /// Loading the app list failed.
    pub(crate) list_failed: bool,
    /// The guest window feed is stale.
    pub(crate) windows_stale: bool,
}

/// Picks the gate card that replaces the library, in the contract's priority
/// order, or `None` when the library is available.
pub(crate) fn apps_gate(input: GateInputs) -> Option<AppsGate> {
    if !input.capable {
        return Some(AppsGate::NoCapability);
    }
    if !input.profile_stream {
        return Some(if input.vm_running {
            AppsGate::NeedsStream
        } else {
            AppsGate::StartInStream
        });
    }
    if !input.vm_running {
        return Some(AppsGate::VmStopped {
            suspended: input.suspended,
        });
    }
    if !input.session_active {
        return Some(AppsGate::SessionInactive);
    }
    match input.status {
        SessionStatus::WaitingForLogin => Some(AppsGate::WaitingForLogin),
        SessionStatus::Failed => Some(AppsGate::StreamFailed),
        _ if input.list_failed || input.windows_stale => Some(AppsGate::AgentNotReporting),
        _ => None,
    }
}

/// Localized label key for a Stream session status (the idle pause gets its
/// own label from the phase reason).
pub(crate) fn status_key(status: SessionStatus, phase: SessionPhase) -> &'static str {
    match status {
        SessionStatus::Stopped => "stream-status-stopped",
        SessionStatus::Connecting => "stream-status-connecting",
        SessionStatus::Connected => "stream-status-connected",
        SessionStatus::Paused => match phase {
            SessionPhase::Paused {
                reason: PauseReason::Idle,
            } => "stream-status-paused-idle",
            _ => "stream-status-paused",
        },
        SessionStatus::Waking => "stream-status-waking",
        SessionStatus::Hibernating => "stream-status-hibernating",
        SessionStatus::Hibernated => "stream-status-hibernated",
        SessionStatus::Reconnecting => "stream-status-reconnecting",
        SessionStatus::StaleWindows => "stream-status-stale-windows",
        SessionStatus::WaitingForLogin => "stream-status-waiting-login",
        SessionStatus::Failed => "stream-status-failed",
        SessionStatus::Stopping => "stream-status-stopping",
    }
}

/// Semantic tone for a Stream session status.
pub(crate) fn status_tone(status: SessionStatus) -> Tone {
    match status {
        SessionStatus::Connected => Tone::Success,
        SessionStatus::Hibernated
        | SessionStatus::Reconnecting
        | SessionStatus::StaleWindows
        | SessionStatus::WaitingForLogin => Tone::Warning,
        SessionStatus::Failed => Tone::Error,
        SessionStatus::Stopped
        | SessionStatus::Connecting
        | SessionStatus::Paused
        | SessionStatus::Waking
        | SessionStatus::Hibernating
        | SessionStatus::Stopping => Tone::Info,
    }
}

/// Whether the status line shows a small spinner beside the badge.
pub(crate) fn status_spinner(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Connecting
            | SessionStatus::Waking
            | SessionStatus::Hibernating
            | SessionStatus::Reconnecting
            | SessionStatus::Stopping
    )
}

/// Muted step description shown beside a transitional status.
pub(crate) fn phase_step_key(phase: SessionPhase) -> Option<&'static str> {
    match phase {
        SessionPhase::Starting => Some("stream-step-starting"),
        SessionPhase::Connecting { .. } => Some("stream-step-connecting"),
        SessionPhase::Syncing { .. } => Some("stream-step-syncing"),
        SessionPhase::Hibernating { .. } => Some("stream-step-hibernating"),
        SessionPhase::Waking => Some("stream-step-resuming"),
        SessionPhase::Degraded {
            reason: DegradeReason::NoAquaSession,
        } => Some("stream-step-waiting-login"),
        SessionPhase::Stopped
        | SessionPhase::Live
        | SessionPhase::Degraded { .. }
        | SessionPhase::Paused { .. }
        | SessionPhase::Hibernated
        | SessionPhase::Stopping
        | SessionPhase::Failed { .. } => None,
    }
}

/// Known stream notice keys the screen renders; unknown keys are ignored
/// instead of echoing an untranslated id.
pub(crate) fn notice_key(notice: &str) -> Option<&'static str> {
    const KNOWN: [&str; 11] = [
        "stream-notice-no-aqua-session",
        "stream-notice-aqua-session-ready",
        "stream-notice-paused-idle",
        "stream-notice-reconnecting",
        "stream-notice-reconnected",
        "stream-notice-windows-stale",
        "stream-notice-windows-fresh",
        "stream-notice-hibernating",
        "stream-notice-hibernated",
        "stream-notice-wake-by-input",
        "stream-notice-resumed",
    ];
    KNOWN.iter().copied().find(|known| known == &notice)
}

/// How a Stream status error string is shown: a localized key or the
/// wrapping `stream-error-notice` sentence around raw detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorDisplay<'a> {
    /// The prefix names a translated error sentence.
    Key(&'static str),
    /// Raw detail wrapped by `stream-error-notice`.
    Wrapped {
        /// The raw detail text.
        detail: &'a str,
    },
}

/// Parses the status error string (`"<key>: <detail>"` or a raw message).
pub(crate) fn error_display(error: &str) -> ErrorDisplay<'_> {
    let (prefix, detail) = error
        .split_once(':')
        .map_or((error.trim(), ""), |(prefix, detail)| {
            (prefix.trim(), detail.trim())
        });
    match prefix {
        "stream-error-no-capability"
        | "stream-error-vnc-auth"
        | "stream-error-vnc-protocol"
        | "stream-error-vnc-connect"
        | "stream-error-qmp"
        | "stream-error-engine-start"
        | "stream-error-timeout" => {
            let key = match prefix {
                "stream-error-no-capability" => "stream-error-no-capability",
                "stream-error-vnc-auth" => "stream-error-vnc-auth",
                "stream-error-vnc-protocol" => "stream-error-vnc-protocol",
                "stream-error-vnc-connect" => "stream-error-vnc-connect",
                "stream-error-qmp" => "stream-error-qmp",
                "stream-error-engine-start" => "stream-error-engine-start",
                "stream-error-timeout" => "stream-error-timeout",
                _ => "stream-error-notice",
            };
            ErrorDisplay::Key(key)
        }
        "stream-error-notice" => ErrorDisplay::Wrapped {
            detail: if detail.is_empty() { error } else { detail },
        },
        _ => ErrorDisplay::Wrapped { detail: error },
    }
}

/// Whether app jobs (refresh, install, launch) may run right now: a Stream
/// session is attached and its status is Connected or Paused (ops wake it).
pub(crate) fn live_for_jobs(status: &StreamStatus, session_active: bool) -> bool {
    session_active
        && matches!(
            status.status,
            SessionStatus::Connected | SessionStatus::Paused
        )
}

/// Renders the Apps page.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let status = stream_session::status_for(studio, &studio.vm.name);
    let gate = current_gate(studio, &status);
    let header = header(studio, theme, &status, gate.is_some());
    let mut fixed: Vec<Ui<'a>> = vec![header];
    if gate != Some(AppsGate::NoCapability) {
        fixed.push(view_control(studio, theme, &status));
    }
    fixed.push(status_hero(studio, theme, &status));
    let body: Ui<'a> = match gate {
        Some(gate) => gate_card(studio, theme, gate, &status),
        None => tiles::library(studio, theme, &status),
    };
    let scroll = t::scroll_box_dir(
        rtl,
        column![body]
            .spacing(tokens::GAP_LG)
            .width(Length::Fill)
            ._boxed(),
    );
    column![
        column(fixed)
            .spacing(tokens::GAP_MD)
            .width(Length::Fill)
            ._boxed(),
        scroll,
    ]
    .spacing(tokens::GAP_LG)
    .width(Length::Fill)
    .height(Length::Fill)
    ._boxed()
}

/// The gate for the active VM and its Stream status, when one applies.
fn current_gate(studio: &Studio, status: &StreamStatus) -> Option<AppsGate> {
    let vm = &studio.vm.name;
    let profile_stream = studio
        .vm_config
        .as_ref()
        .is_some_and(|config| config.default_view_mode.stream_view().is_some());
    apps_gate(GateInputs {
        capable: crate::ui::engine_supports(studio, "window-stream"),
        profile_stream,
        vm_running: studio.vm.launched || status.running,
        suspended: studio.suspend.info.is_some(),
        session_active: studio.stream.is_active_for(vm),
        status: status.status,
        list_failed: matches!(&studio.apps.list, crate::state::Load::Failed(_)),
        windows_stale: status.windows_stale,
    })
}

/// Page header: title, VM name, subtitle and the Refresh / Install controls.
fn header<'a>(studio: &'a Studio, theme: &'a Theme, status: &StreamStatus, gated: bool) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let vm = &studio.vm.name;
    let live = live_for_jobs(status, studio.stream.is_active_for(vm)) && !gated;
    let busy = studio.apps.active_job.is_some();
    let refresh_msg = (live && !busy).then_some(Message::AppsRefresh);
    let install_msg = (live && !busy).then_some(Message::AppsPickInstaller);
    let refresh = t::icon_action("refresh-cw", tr.tr("apps-refresh-tooltip"), refresh_msg);
    let install_tip = tr.tr(if live && busy {
        "apps-install-busy"
    } else {
        "apps-install-tooltip"
    });
    let install = t::hint(
        t::primary_icon(tr.tr("apps-install"), "download", install_msg),
        install_tip,
    );
    let mut actions = vec![refresh, install];
    if rtl {
        actions.reverse();
    }
    let titles = column![
        row![
            text(tr.tr("apps-title"))
                .size(18.0)
                .font(shadcn_iced::font::semibold())
                ._boxed(),
            t::muted_inline(theme, vm.clone()),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed(),
        t::muted(theme, tr.tr("apps-subtitle")),
    ]
    .spacing(tokens::GAP_2XS)
    .width(Length::Fill)
    ._boxed();
    let actions_row = row(actions)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed();
    if studio.theme.viewport_w < 760.0 {
        return column![titles, actions_row]
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            ._boxed();
    }
    let mut items = vec![titles, actions_row];
    if rtl {
        items.reverse();
    }
    row(items)
        .spacing(tokens::GAP_MD)
        .align_y(iced::Alignment::Start)
        .width(Length::Fill)
        ._boxed()
}

/// Preferred view control: Window / App windows / Mac mode, with the
/// restart hint when the preferred profile differs from the running one.
fn view_control<'a>(studio: &'a Studio, theme: &'a Theme, status: &StreamStatus) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let preferred = studio
        .vm_config
        .as_ref()
        .map(|config| config.default_view_mode)
        .unwrap_or_default();
    let running = running_profile(
        studio.vm.launched || status.running,
        studio.stream.is_active_for(&studio.vm.name),
    );
    let selected = selected_view(running, preferred, status.view);
    let tabs = widgets::enum_tabs(
        vec![
            tr.tr("view-preferred-window"),
            tr.tr("view-preferred-app-windows"),
            tr.tr("view-preferred-mac-mode"),
        ],
        selected,
        |index| match index {
            0 => DefaultViewMode::Window,
            1 => DefaultViewMode::AppWindows,
            _ => DefaultViewMode::MacMode,
        },
        Message::SetVmDefaultViewMode,
    );
    let tooltip_key = match selected {
        DefaultViewMode::Window => "apps-view-window-tooltip",
        DefaultViewMode::AppWindows => "apps-view-app-windows-tooltip",
        DefaultViewMode::MacMode => "apps-view-mac-mode-tooltip",
    };
    let tabs = t::hint(tabs, tr.tr(tooltip_key));
    let label = t::muted_inline(theme, tr.tr("apps-view-label"));
    let mut row_items = vec![label, tabs];
    if rtl {
        row_items.reverse();
    }
    let mut items: Vec<Ui<'a>> = vec![
        row(row_items)
            .spacing(tokens::GAP_MD)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
    ];
    if restart_hint_needed(running, preferred) {
        let mut hint_items = vec![
            t::muted_inline(theme, tr.tr("view-restart-required")),
            t::secondary(
                tr.tr("view-preferred-restart-now"),
                Message::AskViewSwitchRestart(preferred),
            ),
        ];
        if rtl {
            hint_items.reverse();
        }
        items.push(
            row(hint_items)
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap()
                ._boxed(),
        );
    }
    if matches!(status.status, SessionStatus::Paused) {
        items.push(t::muted(theme, tr.tr("apps-gate-paused-note")));
    }
    if running == (RunningProfile::Stream { session: true }) && selected == DefaultViewMode::MacMode
    {
        items.push(t::muted(theme, tr.tr("apps-gate-mac-mode-note")));
    }
    column(items)
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed()
}

/// Status card for the active VM's Stream session: badge, step, metrics,
/// errors and lifecycle controls.
fn status_hero<'a>(studio: &'a Studio, theme: &'a Theme, status: &StreamStatus) -> Ui<'a> {
    let tr = &studio.locale;
    let vm = studio.vm.name.clone();
    let session_active = studio.stream.is_active_for(&vm);
    let preferred = studio
        .vm_config
        .as_ref()
        .map(|config| config.default_view_mode)
        .unwrap_or_default();
    let mut status_row: Vec<Ui<'a>> = vec![t::badge(
        tr.tr(status_key(status.status, status.phase)),
        status_tone(status.status),
    )];
    if status_spinner(status.status) {
        let spinner: Ui<'a> = shadcn_iced::spinner::spinner().size(12.0).into();
        status_row.push(spinner);
    }
    if let Some(step_key) = phase_step_key(status.phase) {
        status_row.push(t::muted_inline(theme, tr.tr(step_key)));
    }
    let mut lines: Vec<Ui<'a>> = vec![
        row(status_row)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
    ];
    let mut metrics: Vec<Ui<'a>> = Vec::new();
    if status.width > 0 && status.height > 0 {
        metrics.push(t::muted_inline(
            theme,
            tr.tr_args(
                "set-stream-headless-res-option",
                &make_args([
                    ("width", num_arg(u64::from(status.width))),
                    ("height", num_arg(u64::from(status.height))),
                ]),
            ),
        ));
    }
    if status.fps > 0 {
        metrics.push(t::muted_inline(
            theme,
            tr.tr_args(
                "stream-status-fps",
                &make_args([("fps", num_arg(u64::from(status.fps)))]),
            ),
        ));
    }
    if status.window_count > 0 {
        metrics.push(t::muted_inline(
            theme,
            tr.tr_count(
                "stream-status-windows",
                u64::try_from(status.window_count).unwrap_or(u64::MAX),
            ),
        ));
    }
    if !metrics.is_empty() {
        lines.push(
            row(metrics)
                .spacing(tokens::GAP_MD)
                .align_y(iced::Alignment::Center)
                .wrap()
                ._boxed(),
        );
    }
    if let SessionPhase::Paused {
        reason: PauseReason::Idle,
    } = status.phase
    {
        let minutes = studio
            .vm_config
            .as_ref()
            .map(|config| effective_power_config(config).idle_pause_delay_secs / 60)
            .unwrap_or(5);
        lines.push(t::muted(
            theme,
            tr.tr_args(
                "power-paused-idle-hint",
                &make_args([("minutes", num_arg(u64::from(minutes)))]),
            ),
        ));
    }
    if matches!(status.status, SessionStatus::Paused) {
        lines.push(t::muted(theme, tr.tr("stream-notice-wake-by-input")));
    }
    if let Some(error) = &status.error {
        lines.push(t::callout_destructive(
            tr.tr("stream-status-failed"),
            error_text(studio, error),
            "octagon-alert",
        ));
    }
    if let Some(key) = status.notice.as_deref().and_then(notice_key) {
        lines.push(t::muted(theme, tr.tr(key)));
    }
    let actions = hero_actions(studio, status, session_active);
    if !actions.is_empty() {
        lines.push(
            row(actions)
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap()
                ._boxed(),
        );
    }
    t::card_headed(
        tr.rtl(),
        tr.tr("stream-status-session"),
        vm,
        format!(
            "{} · {}",
            tr.tr("view-profile-label"),
            tr.tr(profile_key(preferred))
        ),
        column(lines)
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            ._boxed(),
    )
}

/// Lifecycle buttons for the active VM: Pause/Resume/Retry/Stop for an
/// attached session, Restart/Stop for a running Stream-less VM.
fn hero_actions<'a>(
    studio: &'a Studio,
    status: &StreamStatus,
    session_active: bool,
) -> Vec<Ui<'a>> {
    let tr = &studio.locale;
    let mut actions: Vec<Ui<'a>> = Vec::new();
    let running = studio.vm.launched || status.running;
    let stop = || t::secondary_icon(tr.tr("act-stop-vm"), "square", Some(Message::StopVm));
    let restart = || {
        t::secondary_icon(
            tr.tr("act-restart-vm"),
            "rotate-ccw",
            Some(Message::RestartVm),
        )
    };
    if session_active {
        match status.status {
            SessionStatus::Connected => {
                let pause = t::secondary_icon(
                    tr.tr("stream-status-manual-pause"),
                    "pause",
                    Some(Message::StreamPause),
                );
                actions.push(t::hint(pause, tr.tr("stream-pause-tooltip")));
                actions.push(stop());
            }
            SessionStatus::Paused => {
                actions.push(t::primary_icon(
                    tr.tr("stream-status-resume"),
                    "play",
                    Some(Message::StreamResume),
                ));
                actions.push(stop());
            }
            SessionStatus::Failed => {
                actions.push(t::primary_icon(
                    tr.tr("stream-retry"),
                    "rotate-cw",
                    Some(Message::RestartVm),
                ));
                actions.push(stop());
            }
            SessionStatus::Stopping | SessionStatus::Stopped => {}
            _ => actions.push(stop()),
        }
    } else if running {
        actions.push(restart());
        actions.push(stop());
    }
    if tr.rtl() {
        actions.reverse();
    }
    actions
}

/// The gate card that replaces the library while the app service cannot be
/// reached.
fn gate_card<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    gate: AppsGate,
    status: &StreamStatus,
) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let (icon, title_key, body_key) = match gate {
        AppsGate::NoCapability => (
            "cpu",
            "apps-gate-no-capability-title",
            "apps-gate-no-capability-body",
        ),
        AppsGate::StartInStream => (
            "layout-grid",
            "apps-gate-start-stream-title",
            "apps-gate-start-stream-body",
        ),
        AppsGate::NeedsStream => (
            "monitor",
            "apps-gate-needs-stream-title",
            "apps-gate-needs-stream-body",
        ),
        AppsGate::VmStopped { .. } => (
            "monitor",
            "apps-gate-vm-stopped-title",
            "apps-gate-vm-stopped-body",
        ),
        AppsGate::SessionInactive => (
            "refresh-cw",
            "apps-gate-session-title",
            "apps-gate-session-body",
        ),
        AppsGate::WaitingForLogin => ("lock", "apps-gate-login-title", "apps-gate-login-body"),
        AppsGate::StreamFailed => (
            "octagon-alert",
            "apps-gate-stream-failed-title",
            "apps-gate-stream-failed-body",
        ),
        AppsGate::AgentNotReporting => (
            "refresh-cw",
            "apps-gate-agent-title",
            "apps-gate-agent-body",
        ),
    };
    let mut items: Vec<Ui<'a>> = vec![
        icon_tile(icon, 48.0),
        text(tr.tr(title_key))
            .size(18.0)
            .font(shadcn_iced::font::semibold())
            .color(shadcn_iced::tokens(theme).palette.foreground)
            ._boxed(),
        t::muted(theme, tr.tr(body_key)),
    ];
    match gate {
        AppsGate::NoCapability => items.push(t::primary_icon(
            tr.tr("apps-gate-open-engine"),
            "cpu",
            Some(Message::Stage(Stage::Engine)),
        )),
        AppsGate::StartInStream => items.push(t::primary_icon(
            tr.tr("apps-gate-start-stream"),
            "play",
            Some(Message::AppsStartInStream),
        )),
        AppsGate::NeedsStream => items.push(t::primary_icon(
            tr.tr("apps-gate-switch-stream"),
            "layout-grid",
            Some(Message::AskViewSwitchRestart(DefaultViewMode::AppWindows)),
        )),
        AppsGate::VmStopped { suspended: true } => items.push(t::primary_icon(
            tr.tr("act-resume-vm"),
            "play",
            Some(Message::ResumeVm),
        )),
        AppsGate::VmStopped { suspended: false } => items.push(t::primary_icon(
            tr.tr("act-start-vm"),
            "play",
            Some(Message::StartVm),
        )),
        AppsGate::SessionInactive => items.push(t::primary_icon(
            tr.tr("act-restart-vm"),
            "rotate-ccw",
            Some(Message::RestartVm),
        )),
        AppsGate::WaitingForLogin => {
            items.push(t::primary_icon(
                tr.tr("stream-switch-mac-login"),
                "monitor",
                Some(Message::SetStreamView(StreamView::MacMode)),
            ));
            items.push(t::muted(theme, tr.tr("apps-gate-login-auto-note")));
        }
        AppsGate::StreamFailed => {
            let mut actions = vec![
                t::primary_icon(tr.tr("stream-retry"), "rotate-cw", Some(Message::RestartVm)),
                t::secondary_icon(tr.tr("act-stop-vm"), "square", Some(Message::StopVm)),
            ];
            if rtl {
                actions.reverse();
            }
            items.push(
                row(actions)
                    .spacing(tokens::GAP_SM)
                    .align_y(iced::Alignment::Center)
                    .wrap()
                    ._boxed(),
            );
        }
        AppsGate::AgentNotReporting => {
            if status.windows_stale {
                items.push(t::muted(theme, tr.tr("stream-notice-windows-stale")));
            }
            items.push(t::secondary_icon(
                tr.tr("apps-refresh"),
                "refresh-cw",
                Some(Message::AppsRefresh),
            ));
        }
    }
    card_surface(
        column(items)
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            .align_x(t::align_for(rtl))
            ._boxed(),
    )
}

/// Resolves a Stream status error string for display in the active locale.
fn error_text(studio: &Studio, error: &str) -> String {
    match error_display(error) {
        ErrorDisplay::Key(key) => studio.locale.tr(key),
        ErrorDisplay::Wrapped { detail } => studio.locale.tr_args(
            "stream-error-notice",
            &make_args([("error", str_arg(detail))]),
        ),
    }
}

/// Confirmation dialog before a display-profile switch restarts the VM.
pub(crate) fn restart_profile_dialog<'a>(
    page: Ui<'a>,
    studio: &'a Studio,
    theme: &'a Theme,
    target: DefaultViewMode,
) -> Ui<'a> {
    let tr = &studio.locale;
    let confirm_key = match target.stream_view() {
        Some(_) => "view-switch-restart-to-stream",
        None => "view-switch-restart-to-window",
    };
    let body: Ui<'a> = t::muted(
        theme,
        format!(
            "{}: {}",
            tr.tr("view-profile-label"),
            tr.tr(profile_key(target))
        ),
    );
    widgets::modal(
        tr.rtl(),
        page,
        tr.tr("view-switch-restart-title"),
        tr.tr("view-switch-restart-body"),
        body,
        vec![
            t::secondary(tr.tr("update-cancel"), Message::CancelViewSwitchRestart),
            t::primary(
                tr.tr(confirm_key),
                Message::ConfirmViewSwitchRestart(target),
            ),
        ],
        Message::CancelViewSwitchRestart,
    )
}

/// Card-like surface for gate cards and library tiles (tokens only).
pub(super) fn card_surface<'a>(content: Ui<'a>) -> Ui<'a> {
    container(content)
        .padding(tokens::GAP_MD)
        .width(Length::Fill)
        .style(|theme: &Theme| {
            let palette = shadcn_iced::tokens(theme).palette;
            container::Style {
                background: Some(Background::Color(palette.card)),
                border: Border {
                    color: palette.border,
                    width: 1.0,
                    radius: 12.0.into(),
                },
                ..container::Style::default()
            }
        })
        ._boxed()
}

/// A muted square tile holding a Lucide icon (app placeholder or gate icon).
pub(super) fn icon_tile<'a>(name: &'static str, size: f32) -> Ui<'a> {
    let glyph_size = (size * 0.5).max(12.0);
    let glyph: Ui<'a> = match shadcn_iced::prelude::Icon::from_name(name) {
        Some(icon) => icon.sized(glyph_size)._boxed(),
        None => text(String::new()).size(11.0)._boxed(),
    };
    container(glyph)
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(iced::Alignment::Center)
        .align_y(iced::Alignment::Center)
        .style(|theme: &Theme| {
            let palette = shadcn_iced::tokens(theme).palette;
            container::Style {
                background: Some(Background::Color(palette.muted)),
                border: Border {
                    color: palette.border,
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..container::Style::default()
            }
        })
        ._boxed()
}
