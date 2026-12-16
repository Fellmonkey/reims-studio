//! Install step: the Recovery checklist and its post-install commands.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens};
use crate::{Message, Studio};
use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::column;
use std::sync::atomic::Ordering;

/// Renders the install checklist card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let existing_disk = studio.installer.kind == crate::InstallerKind::ExistingDisk;
    // What prepares the first boot: the installer download normally, the
    // existing-disk import for an imported disk. Badge, progress and
    // retry/cancel all read the one that applies.
    let prepared = if existing_disk {
        studio.disk_import.state.ready()
    } else {
        studio.installer.state.ready()
    };
    let prepare_badge = if existing_disk {
        match &studio.disk_import.state {
            crate::DiskImportState::Idle => t::badge(tr.tr("install-badge-idle"), Tone::Warning),
            crate::DiskImportState::Running => {
                t::badge(tr.tr("install-import-running"), Tone::Warning)
            }
            crate::DiskImportState::Ready => t::badge(tr.tr("install-import-ready"), Tone::Success),
            crate::DiskImportState::Failed(_) => {
                t::badge(tr.tr("install-badge-failed"), Tone::Error)
            }
        }
    } else {
        match &studio.installer.state {
            crate::InstallerState::Idle => t::badge(tr.tr("install-badge-idle"), Tone::Warning),
            crate::InstallerState::Downloading(_) => {
                t::badge(tr.tr("install-badge-preparing"), Tone::Warning)
            }
            crate::InstallerState::Ready => {
                t::badge(tr.tr("install-badge-attached"), Tone::Success)
            }
            crate::InstallerState::Failed(_) => {
                t::badge(tr.tr("install-badge-failed"), Tone::Error)
            }
        }
    };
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
            prepare_badge,
            format::maybe(
                (!existing_disk
                    && matches!(
                        studio.installer.state,
                        crate::InstallerState::Downloading(_)
                    )
                    && studio.installer.progress > 0)
                    .then(|| t::bytes(studio.installer.progress, studio.installer.progress_total)),
            ),
            format::maybe(
                (existing_disk
                    && matches!(studio.disk_import.state, crate::DiskImportState::Running))
                .then(|| {
                    t::muted(
                        theme,
                        tr.tr_args(
                            "install-import-progress",
                            &crate::i18n::make_args([(
                                "pct",
                                crate::i18n::num_arg(
                                    studio.disk_import.progress.load(Ordering::Relaxed) / 10,
                                ),
                            )]),
                        ),
                    )
                }),
            ),
            if existing_disk {
                if let crate::DiskImportState::Failed(error) = &studio.disk_import.state {
                    t::muted(theme, tr.tr_error("install-error", error.clone()))
                } else {
                    t::muted(theme, tr.tr("install-kind-existing"))
                }
            } else if let crate::InstallerState::Failed(error) = &studio.installer.state {
                t::muted(theme, tr.tr_error("install-error", error.clone()))
            } else {
                t::muted(
                    theme,
                    tr.tr(match studio.installer.kind {
                        crate::InstallerKind::Online => "install-kind-online",
                        crate::InstallerKind::Offline => "install-kind-offline",
                        crate::InstallerKind::Custom => "install-kind-custom",
                        crate::InstallerKind::ExistingDisk => "install-kind-existing",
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
                t::muted(theme, tr.tr_error("install-launch-error", error.clone()))
            } else if prepared {
                t::muted(theme, tr.tr("install-running-note"))
            } else {
                t::muted(theme, tr.tr("install-auto-start-note"))
            },
            format::maybe(if existing_disk {
                match &studio.disk_import.state {
                    crate::DiskImportState::Failed(_) => Some(t::secondary(
                        tr.tr("install-import-retry"),
                        Message::RetryDiskImport,
                    )),
                    crate::DiskImportState::Running => Some(t::secondary(
                        tr.tr("install-import-cancel"),
                        Message::CancelDiskImport,
                    )),
                    crate::DiskImportState::Idle | crate::DiskImportState::Ready => None,
                }
            } else if matches!(studio.installer.state, crate::InstallerState::Failed(_)) {
                Some(t::secondary(
                    tr.tr("install-retry"),
                    Message::RetryInstaller,
                ))
            } else {
                studio
                    .vm
                    .launch_error
                    .is_some()
                    .then(|| t::secondary(tr.tr("install-start-vm"), Message::StartVm))
            },),
            format::maybe(
                (studio.installer.kind == crate::InstallerKind::Offline)
                    .then(|| t::muted(theme, tr.tr("install-offline-note"))),
            ),
            t::muted(theme, tr.tr("install-clipboard-note")),
            t::code(
                theme,
                format!(
                    "curl -fsS http://{}:{}/bootstrap | sh",
                    crate::constants::bridge_host(studio.form.network_mode),
                    studio.form.bridge_port
                ),
            ),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}
