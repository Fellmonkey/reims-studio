//! Install step: the Recovery checklist and its post-install commands.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens};
use crate::{Message, Studio};
use iced::Theme;
use iced::widget::column;

/// Renders the install checklist card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let host_state = if studio.form.post_install_applied {
        t::badge("Host settings applied automatically", Tone::Success)
    } else {
        t::badge("Host settings pending", Tone::Warning)
    };
    t::card_headed(
        "Guest setup",
        "Install macOS",
        "Checklist",
        column![
            t::body(theme, "Everything below was done automatically:"),
            t::badge("VM created", Tone::Success),
            t::badge("Firmware and disk provisioned", Tone::Success),
            match &studio.installer.state {
                crate::InstallerState::Idle => t::badge("Installer not started", Tone::Warning),
                crate::InstallerState::Downloading(_) => {
                    t::badge("Preparing installer", Tone::Warning)
                }
                crate::InstallerState::Ready => t::badge("Installer attached", Tone::Success),
                crate::InstallerState::Failed(_) => t::badge("Installer failed", Tone::Error),
            },
            format::maybe(
                (matches!(studio.installer.state, crate::InstallerState::Downloading(_))
                    && studio.installer.progress > 0)
                    .then(|| t::bytes(studio.installer.progress, studio.installer.progress_total)),
            ),
            if let crate::InstallerState::Failed(error) = &studio.installer.state {
                t::muted(theme, format!("Installer error: {error}"))
            } else {
                t::muted(
                    theme,
                    match studio.installer.kind {
                        crate::InstallerKind::Online => {
                            "Apple's recovery image is attached as installer.img."
                        }
                        crate::InstallerKind::Offline => {
                            "The downloaded full installer is attached as installer.img."
                        }
                        crate::InstallerKind::Custom => "Your image is attached as installer.img.",
                    },
                )
            },
            host_state,
            if studio.vm.launched {
                t::badge("QEMU running", Tone::Success)
            } else if studio.vm.launch_error.is_some() {
                t::badge("QEMU did not start", Tone::Error)
            } else {
                t::badge("VM not started yet", Tone::Warning)
            },
            if let Some(error) = &studio.vm.launch_error {
                t::muted(theme, format!("Launch error: {error}"))
            } else if studio.installer.state.ready() {
                t::muted(theme, "The macOS installer is running in the VM window.")
            } else {
                t::muted(
                    theme,
                    "The VM starts automatically once the installer is ready.",
                )
            },
            format::maybe(
                matches!(studio.installer.state, crate::InstallerState::Failed(_))
                    .then(|| t::secondary("Retry installer", Message::RetryInstaller))
                    .or_else(|| {
                        studio.vm.launch_error
                            .is_some()
                            .then(|| t::secondary("Start VM", Message::StartVm))
                    }),
            ),
            format::maybe(
                (studio.installer.kind == crate::InstallerKind::Offline).then(|| {
                    t::muted(
                        theme,
                        "Offline installs start with the VM network off; it is restored when you eject the installer.",
                    )
                }),
            ),
            t::muted(
                theme,
                "To enable clipboard sync, once macOS boots, in Terminal:"
            ),
            t::code(
                theme,
                format!(
                    "curl -fsS http://{}:{}/bootstrap | sh",
                    crate::constants::SLIRP_GATEWAY,
                    studio.form.bridge_port
                ),
            ),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}
