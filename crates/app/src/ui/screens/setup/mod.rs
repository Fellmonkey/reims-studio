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
use iced::alignment::Vertical;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

pub(crate) const RECOVERY_STEPS: &str = "In macOS Recovery: open Disk Utility, erase the largest QEMU HARDDISK Media (~137 GB) as APFS, quit Disk Utility, then choose Reinstall macOS and select the new Macintosh HD.";
pub(crate) const RECOVERY_NOTE: &str = "The locked 2.5 GB macOS Base System is the installer itself, not the install target; the ~134 MB disk is OpenCore. The launcher cannot format the guest disk: macOS is not running yet.";

/// Label of the primary forward button on the current step.
pub(crate) fn forward_label(step: SetupStep, vm_created: bool) -> &'static str {
    match step {
        SetupStep::Welcome => "Run checks",
        SetupStep::Doctor | SetupStep::Engine => "Continue",
        SetupStep::Configure if vm_created => "Continue to macOS installer",
        SetupStep::Configure => "Create VM and continue",
        SetupStep::Install => "Open dashboard",
    }
}

/// Renders the current setup step.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme, step: SetupStep) -> Ui<'a> {
    let index = step.index();
    let number = index + 1;
    let sidebar = container(
        column![
            text("Set up Reims Studio").size(19.0),
            t::muted(theme, "Portable macOS VM"),
            t::divider(),
            rail::view(index),
            iced::widget::Space::new().height(Length::Fill),
            t::steps(number, SetupStep::ALL.len()),
            t::muted(theme, format!("Step {number} of {}", SetupStep::ALL.len()),),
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
    if step.previous().is_some() {
        controls.push(t::secondary("Back", Message::SetupBack));
    }
    if step == SetupStep::Install {
        controls.push(t::primary_enabled(
            "Open dashboard",
            allowed.then_some(Message::FinishSetup),
        ));
        controls.push(t::secondary("Settings", Message::Stage(Page::Settings)));
    } else {
        controls.push(t::primary_enabled(
            forward_label(step, studio.form.vm_created),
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
    let footer = row![
        row(controls).spacing(tokens::GAP_MD),
        container(reason_view).width(Length::Fill),
    ]
    .spacing(tokens::GAP_XL)
    .align_y(Vertical::Center);

    let main = column![
        container(body).width(Length::Fill).height(Length::Fill),
        t::divider(),
        footer,
    ]
    .spacing(tokens::GAP_LG)
    .height(Length::Fill);
    row![sidebar, main]
        .spacing(tokens::GAP_XL)
        .height(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use crate::SetupStep;
    use crate::ui::screens::setup::RECOVERY_NOTE;
    use crate::ui::screens::setup::RECOVERY_STEPS;
    use crate::ui::screens::setup::forward_label;

    #[test]
    fn forward_labels_follow_the_step_table() {
        let cases = [
            (SetupStep::Welcome, "Run checks"),
            (SetupStep::Doctor, "Continue"),
            (SetupStep::Engine, "Continue"),
            (SetupStep::Configure, "Create VM and continue"),
            (SetupStep::Install, "Open dashboard"),
        ];
        for (step, label) in cases {
            assert_eq!(forward_label(step, false), label, "{step:?}");
        }
        assert_eq!(
            forward_label(SetupStep::Configure, true),
            "Continue to macOS installer"
        );
        // Only the Configure step reacts to an existing VM; the others are stable.
        for (step, label) in cases {
            if step != SetupStep::Configure {
                assert_eq!(forward_label(step, true), label, "{step:?}");
            }
        }
    }

    #[test]
    fn recovery_steps_mention_disk_utility() {
        for phrase in ["Disk Utility", "APFS", "Reinstall macOS"] {
            assert!(
                RECOVERY_STEPS.contains(phrase),
                "the Recovery checklist no longer mentions {phrase:?}"
            );
        }
        assert!(!RECOVERY_STEPS.is_empty());
        assert!(RECOVERY_NOTE.contains("installer"));
    }
}
