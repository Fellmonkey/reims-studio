//! Sequential first-run setup screens.
//!
//! [`view`] owns the wizard frame: the step sidebar, the footer controls and
//! the dispatch to one section module per [`SetupStep`]. Every section lives in
//! its own file and only renders its card.

pub(crate) mod configure;
pub(crate) mod doctor;
mod engine;
mod install;
mod rail;
mod welcome;

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, tokens};
use crate::{Message, Page, SetupStep, Studio, can_continue};
use iced::advanced::Widget as _;
use iced::alignment::Vertical;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

/// Label of the primary forward button on the current step.
///
/// Recovery checklist wording lives in the bundles (`recovery-steps`,
/// `recovery-note`); the English bundle is the source its tests assert on.
pub(crate) fn forward_label(
    step: SetupStep,
    vm_created: bool,
    tr: &crate::i18n::Translator,
) -> String {
    let key = match step {
        SetupStep::Welcome => "action-run-checks",
        SetupStep::Doctor | SetupStep::Engine => "action-continue",
        SetupStep::Configure if vm_created => "action-continue-installer",
        SetupStep::Configure => "action-create-vm",
        SetupStep::Install => "action-open-dashboard",
    };
    tr.format(key)
}

/// Renders the current setup step.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme, step: SetupStep) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    let index = step.index();
    let number = index + 1;
    let start_align = if rtl {
        iced::alignment::Horizontal::Right
    } else {
        iced::alignment::Horizontal::Left
    };
    let start_row = |content: Ui<'a>| container(content).width(Length::Fill).align_x(start_align);
    let sidebar = container(
        column![
            start_row(text(studio.locale.tr("setup-title")).size(19.0)._boxed()),
            start_row(t::muted(theme, studio.locale.tr("setup-subtitle"))),
            t::divider(),
            rail::view(index, &studio.locale.translator),
            iced::widget::Space::new().height(Length::Fill),
            t::steps(number, SetupStep::ALL.len()),
            start_row(t::muted(
                theme,
                studio.locale.tr_args(
                    "setup-step-of",
                    &crate::i18n::make_args([
                        ("current", crate::i18n::num_arg(number as u64)),
                        ("total", crate::i18n::num_arg(SetupStep::ALL.len() as u64)),
                    ]),
                ),
            )),
        ]
        .spacing(tokens::GAP_LG),
    )
    .padding(tokens::PAGE_PADDING)
    .width(tokens::SIDEBAR_W)
    .height(Length::Fill)
    .style(t::panel_style);

    let body = match step {
        SetupStep::Welcome => welcome::view(studio, theme),
        SetupStep::Doctor => doctor::view(studio, theme),
        SetupStep::Engine => engine::view(studio, theme),
        SetupStep::Configure => configure::view(studio, theme),
        SetupStep::Install => install::view(studio, theme),
    };

    let body = container(body).width(Length::Fill).height(Length::Fill);

    let (allowed, reason) = can_continue(studio, step);
    let mut controls: Vec<Ui<'a>> = Vec::new();
    // Existing VMs mean setup already happened once: never trap the
    // user in the wizard (e.g. a missing setup_done.flag) — offer the
    // direct door to the dashboard on every step.
    if studio.has_existing_vms {
        controls.push(t::secondary(
            studio.locale.tr("action-skip-setup"),
            Message::ExitSetup,
        ));
    }
    if step.previous().is_some() {
        controls.push(t::secondary(
            studio.locale.tr("action-back"),
            Message::SetupBack,
        ));
    }
    if step == SetupStep::Install {
        controls.push(t::primary_enabled(
            studio.locale.tr("action-open-dashboard"),
            allowed.then_some(Message::FinishSetup),
        ));
        controls.push(t::secondary(
            studio.locale.tr("page-settings"),
            Message::Stage(Page::Settings),
        ));
    } else {
        controls.push(t::primary_enabled(
            forward_label(step, studio.form.vm_created, &studio.locale.translator),
            allowed.then_some(Message::SetupNext),
        ));
    }

    // Progress and one-shot results now live in toasts. The footer only has
    // the controls and the reason why Continue is disabled, left-aligned.
    let busy = studio
        .pending_action
        .as_ref()
        .is_some_and(crate::state::Job::is_busy)
        || studio.doctor.fix_busy
        || matches!(
            studio.installer.state,
            crate::InstallerState::Downloading(_)
        );
    let reason_view: Ui<'a> = format::maybe((!allowed && !busy).then(|| t::muted(theme, reason)));
    // RTL mirrors the footer: the primary action sits at the left (the
    // reading end), Back at the right start, and the disabled-reason
    // fills from the right-aligned start side.
    let footer: Ui<'a> = if rtl {
        controls.reverse();
        row![
            container(reason_view)
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Right),
            row(controls).spacing(tokens::GAP_MD),
        ]
        .spacing(tokens::GAP_XL)
        .align_y(Vertical::Center)
        ._boxed()
    } else {
        row![
            row(controls).spacing(tokens::GAP_MD),
            container(reason_view).width(Length::Fill),
        ]
        .spacing(tokens::GAP_XL)
        .align_y(Vertical::Center)
        ._boxed()
    };

    let main = column![
        container(body).width(Length::Fill).height(Length::Fill),
        t::divider(),
        footer,
    ]
    .spacing(tokens::GAP_LG)
    .height(Length::Fill);
    if rtl {
        row![main, sidebar]
            .spacing(tokens::GAP_XL)
            .height(Length::Fill)
            ._boxed()
    } else {
        row![sidebar, main]
            .spacing(tokens::GAP_XL)
            .height(Length::Fill)
            ._boxed()
    }
}

#[cfg(test)]
mod tests {
    use crate::SetupStep;
    use crate::i18n::{Locale, Translator};
    use crate::ui::screens::setup::forward_label;

    #[test]
    fn forward_labels_follow_the_step_table() {
        let tr = Translator::new(Locale::ENGLISH);
        let cases = [
            (SetupStep::Welcome, "Run checks"),
            (SetupStep::Doctor, "Continue"),
            (SetupStep::Engine, "Continue"),
            (SetupStep::Configure, "Create VM and continue"),
            (SetupStep::Install, "Open dashboard"),
        ];
        for (step, label) in cases {
            assert_eq!(forward_label(step, false, &tr), label, "{step:?}");
        }
        assert_eq!(
            forward_label(SetupStep::Configure, true, &tr),
            "Continue to macOS installer"
        );
        // Only the Configure step reacts to an existing VM; the others are stable.
        for (step, label) in cases {
            if step != SetupStep::Configure {
                assert_eq!(forward_label(step, true, &tr), label, "{step:?}");
            }
        }
    }

    #[test]
    fn recovery_steps_mention_disk_utility() {
        let tr = Translator::new(Locale::ENGLISH);
        let steps = tr.format("recovery-steps");
        for phrase in ["Disk Utility", "APFS", "Reinstall macOS"] {
            assert!(
                steps.contains(phrase),
                "the Recovery checklist no longer mentions {phrase:?}"
            );
        }
        assert!(!steps.is_empty());
        assert!(tr.format("recovery-note").contains("installer"));
    }
}
