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
use crate::ui::{format, tokens, widgets};
use crate::{Message, Studio};

/// Whether autoinstall is enabled for the active VM: the live form toggle
/// or a saved `[autoinstall]` intent in `vm.toml`.
pub(crate) fn autoinstall_configured(studio: &Studio) -> bool {
    studio.form.autoinstall_enabled
        || studio
            .vm_config
            .as_ref()
            .is_some_and(|config| config.autoinstall.is_some())
}

/// The adopted snapshot, only when it belongs to the active VM. A switch
/// of VM leaves the previous VM's state behind; rendering it under the
/// new VM's name would show another guest's stage and controls.
fn current_snapshot(studio: &Studio) -> Option<&crate::autoinstall::StatusView> {
    studio
        .autoinstall
        .snapshot
        .as_ref()
        .filter(|_| studio.autoinstall.vm_name == studio.vm.name)
}

/// Whether the dashboard should render the automatic-installation panel.
///
/// A checkpoint left on disk is history: with the VM stopped nothing the
/// controls offer can act on a guest, so the panel stays hidden instead
/// of showing a stale "paused"/"running" record with disabled buttons.
/// The panel appears only while a worker is live for the active VM, or
/// while that VM is launched and the panel is current (autoinstall is
/// configured, or a checkpoint is paused/failed and asks for the user).
pub(crate) fn should_show_autoinstall_panel(studio: &Studio) -> bool {
    use crate::autoinstall::RunStatus;

    // A worker registered for the active VM is live regardless of the
    // last adopted snapshot or the cached launch flag.
    if crate::autoinstall::worker(&studio.vm.name).is_some() {
        return true;
    }
    // A snapshot adopted for another VM (or seeded before a VM switch)
    // never belongs on this dashboard.
    if studio.autoinstall.vm_name != studio.vm.name {
        return false;
    }
    // Nothing can drive a stopped or suspended guest.
    if !studio.vm.launched || studio.suspend.info.is_some() {
        return false;
    }
    autoinstall_configured(studio)
        || current_snapshot(studio)
            .is_some_and(|view| matches!(view.status, RunStatus::Paused | RunStatus::Failed))
}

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

    let configured = autoinstall_configured(studio);
    let sla_ok = studio.form.autoinstall_sla_accepted;
    let launched = studio.vm.launched && studio.suspend.info.is_none();
    let snapshot = current_snapshot(studio);
    let (status, stage) =
        snapshot.map_or((None, None), |view| (Some(view.status), Some(view.stage)));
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

/// Status badge, message and checkpoint details (stage, pause reason,
/// last update). Shared by the dashboard panel and the setup Install step.
fn status_details<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let snapshot = current_snapshot(studio);
    let status_row: Ui<'a> = row![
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
    .wrap()
    ._boxed();
    let Some(view) = snapshot else {
        return status_row;
    };
    let mut details: Vec<Ui<'a>> = vec![
        status_row,
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-autoinstall-stage-label"),
            view.stage.as_str().to_owned(),
        ),
    ];
    if let Some(reason) = &view.pause_reason {
        details.push(t::muted(
            theme,
            tr.tr_args(
                "dash-autoinstall-pause-reason",
                &crate::i18n::make_args([("reason", crate::i18n::owned_arg(reason.clone()))]),
            ),
        ));
    }
    if !view.updated_at.is_empty() {
        details.push(widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-autoinstall-updated-label"),
            view.updated_at.clone(),
        ));
    }
    column(details).spacing(tokens::GAP_XS)._boxed()
}

/// Why Start/Resume is unavailable, or nothing when the controls are
/// ready to run.
fn readiness_hint<'a>(studio: &'a Studio, theme: &'a Theme) -> Option<Ui<'a>> {
    let tr = &studio.locale;
    let configured = autoinstall_configured(studio);
    let text = if !configured {
        Some(tr.tr("dash-autoinstall-not-configured"))
    } else if !studio.form.autoinstall_sla_accepted {
        Some(tr.tr("act-autoinstall-sla-required"))
    } else if !studio.vm.launched {
        Some(tr.tr("act-autoinstall-vm-stopped"))
    } else {
        None
    };
    text.map(|text| t::muted(theme, text))
}

/// Start / Pause / Resume / Stop, in that order with the enabled state
/// taken from [`autoinstall_buttons`].
fn action_row<'a>(studio: &'a Studio) -> Ui<'a> {
    let tr = &studio.locale;
    let buttons = autoinstall_buttons(studio);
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
    .wrap()
    ._boxed()
}

/// Compact worker status plus its controls, for the setup Install step:
/// the same live state the dashboard shows, without the intent toggles
/// (those belong to the Configure step).
pub(crate) fn autoinstall_status_and_controls<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    column![
        status_details(studio, theme),
        format::maybe(readiness_hint(studio, theme)),
        action_row(studio),
    ]
    .spacing(tokens::GAP_SM)
    ._boxed()
}

/// The automatic-installation card (status, toggles, controls).
pub(super) fn autoinstall_panel<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let guest_lang = if studio.form.autoinstall_guest_lang.trim().is_empty() {
        reims_core::contracts::DEFAULT_GUEST_LANG.to_owned()
    } else {
        studio.form.autoinstall_guest_lang.trim().to_owned()
    };
    let body: Ui<'a> = column![
        status_details(studio, theme),
        format::maybe(readiness_hint(studio, theme)),
        action_row(studio),
        t::divider(),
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
    ]
    .spacing(tokens::GAP_SM)
    ._boxed();
    // The title already names the feature; passing an eyebrow too would
    // read "Automatic installation · Automatic installation (Recovery)".
    t::card_headed(
        studio.locale.rtl(),
        "",
        tr.tr("dash-autoinstall-title"),
        "",
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::{autoinstall_buttons, should_show_autoinstall_panel};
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
        let mut config = VmConfig::new(studio.vm.name.clone());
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
        let name = studio.vm.name.clone();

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
        studio.vm_config = Some(VmConfig::new(studio.vm.name.clone()));
        assert!(
            !autoinstall_buttons(&studio).start,
            "not configured, no start"
        );
    }

    #[test]
    fn panel_is_hidden_for_a_stopped_vm_with_a_stale_checkpoint() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path());
        let name = studio.vm.name.clone();
        studio.vm.launched = false;

        // The screenshot case: configured and stopped, with a
        // paused-for-user record left in the checkpoint.
        studio
            .autoinstall
            .apply_view(name.clone(), view(RunStatus::Paused, Stage::PausedForUser));
        assert!(!should_show_autoinstall_panel(&studio));

        // A seeded `running` record (busy from boot) is history too.
        studio
            .autoinstall
            .apply_view(name, view(RunStatus::Running, Stage::InstallWait));
        assert!(studio.autoinstall.busy, "seed kept busy");
        assert!(
            !should_show_autoinstall_panel(&studio),
            "a stopped guest shows no worker panel"
        );
    }

    #[test]
    fn panel_is_shown_when_a_launched_vm_makes_it_current() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path());
        let name = studio.vm.name.clone();

        // Launched + configured with no snapshot yet: Start is offered.
        assert!(should_show_autoinstall_panel(&studio));

        // Launched + configured with a paused checkpoint: Resume/Stop.
        studio
            .autoinstall
            .apply_view(name.clone(), view(RunStatus::Paused, Stage::PausedForUser));
        assert!(should_show_autoinstall_panel(&studio));

        // Launched without an intent and no checkpoint: nothing to show.
        studio.vm_config = Some(VmConfig::new(name.clone()));
        studio.form.autoinstall_enabled = false;
        studio.autoinstall.snapshot = None;
        studio.autoinstall.busy = false;
        assert!(!should_show_autoinstall_panel(&studio));

        // A paused-for-user checkpoint still asks for attention.
        studio
            .autoinstall
            .apply_view(name, view(RunStatus::Paused, Stage::PausedForUser));
        assert!(should_show_autoinstall_panel(&studio));
    }

    #[test]
    fn panel_ignores_snapshots_adopted_for_another_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path());
        studio
            .autoinstall
            .apply_view("another-vm", view(RunStatus::Running, Stage::InstallWait));

        assert!(!should_show_autoinstall_panel(&studio));
        assert!(
            !autoinstall_buttons(&studio).pause,
            "another VM's running snapshot must not enable Pause"
        );
        assert!(
            autoinstall_buttons(&studio).start,
            "Start still follows the active VM's own state"
        );
    }
}
