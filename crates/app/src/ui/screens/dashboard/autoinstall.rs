//! Automatic-installation card: the unattended worker's adopted status
//! plus its Start/Pause/Resume/Stop controls and the enable/SLA
//! toggles (the same `[autoinstall]` intent the wizard's Configure
//! step asks for, persisted here at once).
//!
//! Which buttons are enabled is a pure function of the adopted
//! snapshot and the form/config facts ([`autoinstall_buttons`]), kept
//! apart from the widgets so the state table is unit-testable: a
//! running install offers Pause/Stop, a paused one Resume/Stop, and
//! Start is offered only from a resting state — and only with the
//! SLA accepted and the VM launched (the handler and the runner's
//! Preflight refuse dishonestly-timed starts the same way).

use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, row};

use crate::autoinstall::Stage;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

/// Which autoinstall controls the dashboard can offer right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AutoinstallButtons {
    /// Start (or restart) the worker from a resting state.
    pub start: bool,
    /// Pause the running worker at its next gate.
    pub pause: bool,
    /// Resume a paused worker (gate-parked or paused-for-user).
    pub resume: bool,
    /// Ask the worker to cancel.
    pub stop: bool,
}

/// Computes the enabled autoinstall controls from the adopted snapshot
/// and the enable/SLA facts. Pure, so UI tests can assert the table.
pub(crate) fn autoinstall_buttons(studio: &Studio) -> AutoinstallButtons {
    use crate::autoinstall::RunStatus;

    let configured = studio.form.autoinstall_enabled
        || studio
            .vm_config
            .as_ref()
            .is_some_and(|config| config.autoinstall.is_some());
    let sla_ok = studio.form.autoinstall_sla_accepted;
    let launched = studio.vm.launched && studio.suspend.info.is_none();
    let (status, stage) = studio.autoinstall.snapshot.as_ref().map_or_else(
        || (None, None),
        |view| (Some(view.status), Some(view.stage)),
    );
    AutoinstallButtons {
        start: configured
            && sla_ok
            && launched
            && matches!(
                status,
                None | Some(
                    RunStatus::Idle | RunStatus::Completed | RunStatus::Failed | RunStatus::Stopped
                )
            ),
        pause: status == Some(RunStatus::Running),
        // The Setup Assistant boundary is the finish, not a pause to
        // resume from: a respawn there would only pause again.
        resume: configured
            && sla_ok
            && launched
            && status == Some(RunStatus::Paused)
            && stage != Some(Stage::SetupAssistant),
        stop: matches!(status, Some(RunStatus::Running | RunStatus::Paused)),
    }
}

/// The localized status word and badge tone for one snapshot status.
fn status_badge(studio: &Studio, status: crate::autoinstall::RunStatus) -> (String, t::Tone) {
    use crate::autoinstall::RunStatus;

    let tr = &studio.locale;
    match status {
        RunStatus::Idle => (tr.tr("dash-autoinstall-status-idle"), t::Tone::Info),
        RunStatus::Running => (tr.tr("dash-autoinstall-status-running"), t::Tone::Success),
        RunStatus::Paused => (tr.tr("dash-autoinstall-status-paused"), t::Tone::Warning),
        RunStatus::Completed => (tr.tr("dash-autoinstall-status-completed"), t::Tone::Success),
        RunStatus::Failed => (tr.tr("dash-autoinstall-status-failed"), t::Tone::Error),
        RunStatus::Stopped => (tr.tr("dash-autoinstall-status-stopped"), t::Tone::Info),
    }
}

/// The automatic-installation card (status, toggles, controls).
pub(super) fn autoinstall_panel<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let buttons = autoinstall_buttons(studio);
    let configured = studio.form.autoinstall_enabled
        || studio
            .vm_config
            .as_ref()
            .is_some_and(|config| config.autoinstall.is_some());
    let snapshot = studio.autoinstall.snapshot.as_ref();
    let guest_lang = if studio.form.autoinstall_guest_lang.trim().is_empty() {
        reims_core::contracts::DEFAULT_GUEST_LANG.to_owned()
    } else {
        studio.form.autoinstall_guest_lang.trim().to_owned()
    };
    let body: Ui<'a> = column![
        row![
            match snapshot {
                Some(view) => {
                    let (text, tone) = status_badge(studio, view.status);
                    t::badge(text, tone)
                }
                None => t::badge(tr.tr("dash-autoinstall-status-idle"), t::Tone::Info),
            },
            t::muted(
                theme,
                match snapshot {
                    Some(view) if !view.message.is_empty() => view.message.clone(),
                    _ => tr.tr("dash-autoinstall-not-started"),
                },
            ),
        ]
        .spacing(tokens::GAP_XS)
        .wrap(),
        match snapshot {
            Some(view) => widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-autoinstall-stage-label"),
                view.stage.as_str().to_owned(),
            ),
            None => widgets::placeholder(),
        },
        match snapshot.and_then(|view| view.pause_reason.as_ref()) {
            Some(reason) => t::muted(
                theme,
                tr.tr_args(
                    "dash-autoinstall-pause-reason",
                    &crate::i18n::make_args([("reason", crate::i18n::owned_arg(reason.clone()))]),
                ),
            ),
            None => widgets::placeholder(),
        },
        match snapshot {
            Some(view) if !view.updated_at.is_empty() => widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-autoinstall-updated-label"),
                view.updated_at.clone(),
            ),
            _ => widgets::placeholder(),
        },
        checkbox(studio.form.autoinstall_enabled)
            .label(tr.tr("cfg-autoinstall"))
            .on_toggle(Message::ToggleAutoInstall)
            ._boxed(),
        checkbox(studio.form.autoinstall_sla_accepted)
            .label(tr.tr("cfg-autoinstall-sla"))
            .on_toggle(Message::ToggleAutoInstallSla)
            ._boxed(),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("cfg-autoinstall-lang"),
            guest_lang,
        ),
        t::muted(theme, tr.tr("cfg-autoinstall-tip")),
        match configured {
            false => t::muted(theme, tr.tr("dash-autoinstall-not-configured")),
            true if !studio.form.autoinstall_sla_accepted => {
                t::muted(theme, tr.tr("act-autoinstall-sla-required"))
            }
            true if !studio.vm.launched => {
                t::muted(theme, tr.tr("act-autoinstall-vm-stopped"))
            }
            true => widgets::placeholder(),
        },
        row![
            t::primary_enabled(
                tr.tr("dash-autoinstall-start"),
                buttons.start.then_some(Message::AutoInstallStart),
            ),
            t::secondary_enabled(
                tr.tr("dash-autoinstall-pause"),
                buttons.pause.then_some(Message::AutoInstallPause),
            ),
            t::secondary_enabled(
                tr.tr("dash-autoinstall-resume"),
                buttons.resume.then_some(Message::AutoInstallResume),
            ),
            t::secondary_enabled(
                tr.tr("dash-autoinstall-stop"),
                buttons.stop.then_some(Message::AutoInstallStop),
            ),
        ]
        .spacing(tokens::GAP_XS)
        .wrap(),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed();
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-autoinstall-eyebrow"),
        tr.tr("dash-autoinstall-title"),
        "",
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::autoinstall_buttons;
    use crate::autoinstall::{RunStatus, Stage, StatusView};
    use reims_core::contracts::AutoInstallConfig;
    use reims_core::prelude::VmConfig;

    fn view(status: RunStatus, stage: Stage) -> StatusView {
        StatusView {
            stage,
            status,
            message: String::from("m"),
            pause_reason: None,
            finish_done: false,
            updated_at: String::from("2026-12-13T10:00:00Z"),
        }
    }

    /// A configured, SLA-accepted, launched studio — the Start fixture.
    fn ready_studio(root: &std::path::Path) -> crate::Studio {
        let mut studio = crate::test_support::boot_with_root(root);
        let mut config = VmConfig::new(studio.vm_name.clone());
        config.autoinstall = Some(AutoInstallConfig::recovery_only());
        studio.vm_config = Some(config);
        studio.form.autoinstall_enabled = true;
        studio.form.autoinstall_sla_accepted = true;
        studio.vm.launched = true;
        studio
    }

    #[test]
    fn buttons_follow_the_snapshot_state_table() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path());
        let name = studio.vm_name.clone();

        // No snapshot yet: Start only.
        let buttons = autoinstall_buttons(&studio);
        assert!(buttons.start && !buttons.pause && !buttons.resume && !buttons.stop);

        // Running: Pause/Stop.
        studio
            .autoinstall
            .apply_view(&name, view(RunStatus::Running, Stage::InstallWait));
        let buttons = autoinstall_buttons(&studio);
        assert!(!buttons.start && buttons.pause && !buttons.resume && buttons.stop);

        // Gate-paused: Resume/Stop.
        studio
            .autoinstall
            .apply_view(&name, view(RunStatus::Paused, Stage::InstallWait));
        let buttons = autoinstall_buttons(&studio);
        assert!(!buttons.start && !buttons.pause && buttons.resume && buttons.stop);

        // Setup Assistant is the finish: nothing to resume, Start may
        // offer a fresh run from Completed instead.
        studio
            .autoinstall
            .apply_view(name.clone(), view(RunStatus::Paused, Stage::SetupAssistant));
        let buttons = autoinstall_buttons(&studio);
        assert!(!buttons.resume, "Setup Assistant never resumes");
        assert!(buttons.stop, "paused still offers stop per the table");

        // Completed: Start again.
        studio
            .autoinstall
            .apply_view(name, view(RunStatus::Completed, Stage::Completed));
        let buttons = autoinstall_buttons(&studio);
        assert!(buttons.start && !buttons.pause && !buttons.resume && !buttons.stop);
    }

    #[test]
    fn start_is_disabled_without_sla_or_a_launched_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path());

        studio.form.autoinstall_sla_accepted = false;
        assert!(!autoinstall_buttons(&studio).start, "no SLA, no start");

        studio.form.autoinstall_sla_accepted = true;
        studio.vm.launched = false;
        assert!(!autoinstall_buttons(&studio).start, "stopped VM, no start");

        studio.vm.launched = true;
        studio.form.autoinstall_enabled = false;
        studio.vm_config = Some(VmConfig::new(studio.vm_name.clone()));
        assert!(
            !autoinstall_buttons(&studio).start,
            "not configured, no start"
        );
    }
}
