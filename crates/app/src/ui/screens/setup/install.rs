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
    let tr = &studio.locale;
    let host_state = if studio.form.post_install_applied {
        t::badge(tr.tr("install-host-applied"), Tone::Success)
    } else {
        t::badge(tr.tr("install-host-pending"), Tone::Warning)
    };
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("install-eyebrow"),
        tr.tr("install-title"),
        tr.tr("install-meta"),
        column![
            t::body(theme, tr.tr("install-auto-body")),
            t::badge(tr.tr("install-badge-vm"), Tone::Success),
            t::badge(tr.tr("install-badge-firmware"), Tone::Success),
            match &studio.installer.state {
                crate::InstallerState::Idle => {
                    t::badge(tr.tr("install-badge-idle"), Tone::Warning)
                }
                crate::InstallerState::Downloading(_) => {
                    t::badge(tr.tr("install-badge-preparing"), Tone::Warning)
                }
                crate::InstallerState::Ready => {
                    t::badge(tr.tr("install-badge-attached"), Tone::Success)
                }
                crate::InstallerState::Failed(_) => {
                    t::badge(tr.tr("install-badge-failed"), Tone::Error)
                }
            },
            format::maybe(
                (matches!(
                    studio.installer.state,
                    crate::InstallerState::Downloading(_)
                ) && studio.installer.progress > 0)
                    .then(|| t::bytes(studio.installer.progress, studio.installer.progress_total)),
            ),
            if let crate::InstallerState::Failed(error) = &studio.installer.state {
                t::muted(
                    theme,
                    tr.tr_args(
                        "install-error",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ),
                )
            } else {
                t::muted(
                    theme,
                    tr.tr(match studio.installer.kind {
                        crate::InstallerKind::Online => "install-kind-online",
                        crate::InstallerKind::Offline => "install-kind-offline",
                        crate::InstallerKind::Custom => "install-kind-custom",
                    }),
                )
            },
            host_state,
            if studio.vm.launched {
                t::badge(tr.tr("install-qemu-running"), Tone::Success)
            } else if studio.vm.launch_error.is_some() {
                t::badge(tr.tr("install-qemu-failed"), Tone::Error)
            } else {
                t::badge(tr.tr("install-vm-not-started"), Tone::Warning)
            },
            if let Some(error) = &studio.vm.launch_error {
                t::muted(
                    theme,
                    tr.tr_args(
                        "install-launch-error",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ),
                )
            } else if studio.installer.state.ready() {
                t::muted(theme, tr.tr("install-running-note"))
            } else {
                t::muted(theme, tr.tr("install-auto-start-note"))
            },
            format::maybe(
                matches!(studio.installer.state, crate::InstallerState::Failed(_))
                    .then(|| t::secondary(tr.tr("install-retry"), Message::RetryInstaller))
                    .or_else(|| {
                        studio
                            .vm
                            .launch_error
                            .is_some()
                            .then(|| t::secondary(tr.tr("install-start-vm"), Message::StartVm))
                    }),
            ),
            format::maybe(
                (studio.installer.kind == crate::InstallerKind::Offline)
                    .then(|| t::muted(theme, tr.tr("install-offline-note"))),
            ),
            t::muted(theme, tr.tr("install-clipboard-note")),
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
