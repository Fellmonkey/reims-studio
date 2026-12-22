//! Install step: the Recovery checklist and its post-install commands.

use crate::ui::element::Ui;
use crate::ui::screens::dashboard;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens};
use crate::{Message, Studio};
use iced::Length;
use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{column, row, text};
use std::sync::atomic::Ordering;

/// A failure line in the destructive tone, so errors stand out from the
/// muted explanatory notes around them.
fn error_line<'a>(theme: &Theme, message: String) -> Ui<'a> {
    text(message)
        .size(13.0)
        .color(shadcn_iced::tokens(theme).palette.destructive)
        .width(Length::Fill)
        ._boxed()
}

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
    let qemu_state = if studio.vm.launched {
        t::badge(tr.tr("install-qemu-running"), Tone::Success)
    } else if studio.vm.launch_error.is_some() {
        t::badge(tr.tr("install-qemu-failed"), Tone::Error)
    } else {
        t::badge(tr.tr("install-vm-not-started"), Tone::Warning)
    };

    // Progress for whichever preparation is running: a byte bar for the
    // installer download, a percent bar for the existing-disk import.
    let import_running =
        existing_disk && matches!(studio.disk_import.state, crate::DiskImportState::Running);
    let import_pct = studio.disk_import.progress.load(Ordering::Relaxed) / 10;
    let install_downloading = !existing_disk
        && matches!(
            studio.installer.state,
            crate::InstallerState::Downloading(_)
        )
        && studio.installer.progress > 0;
    let progress_view: Ui<'a> = if import_running {
        #[expect(
            clippy::cast_precision_loss,
            reason = "the import counter is per-mille (0..=1000), exactly representable in f32"
        )]
        let fraction =
            (studio.disk_import.progress.load(Ordering::Relaxed) as f32 / 1000.0).clamp(0.0, 1.0);
        column![
            t::progress(fraction),
            t::muted(
                theme,
                tr.tr_args(
                    "install-import-progress",
                    &crate::i18n::make_args([("pct", crate::i18n::num_arg(import_pct))]),
                ),
            ),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else if install_downloading {
        let downloaded = studio.installer.progress;
        let total = studio.installer.progress_total;
        let label = if total > 0 {
            format!("{} / {}", format::bytes(downloaded), format::bytes(total))
        } else {
            format::bytes(downloaded)
        };
        column![t::bytes(downloaded, total), t::muted_inline(theme, label),]
            .spacing(tokens::GAP_XS)
            ._boxed()
    } else {
        format::maybe(None)
    };

    let prepare_detail: Ui<'a> = if existing_disk {
        if let crate::DiskImportState::Failed(error) = &studio.disk_import.state {
            error_line(theme, tr.tr_error("install-error", error.clone()))
        } else {
            t::muted(theme, tr.tr("install-kind-existing"))
        }
    } else if let crate::InstallerState::Failed(error) = &studio.installer.state {
        error_line(theme, tr.tr_error("install-error", error.clone()))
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
    };
    let launch_detail: Ui<'a> = if let Some(error) = &studio.vm.launch_error {
        error_line(theme, tr.tr_error("install-launch-error", error.clone()))
    } else if prepared {
        t::muted(theme, tr.tr("install-running-note"))
    } else {
        t::muted(theme, tr.tr("install-auto-start-note"))
    };

    let status_panel: Ui<'a> = t::inset_panel(
        theme,
        column![
            t::body(theme, tr.tr("install-auto-body")),
            // All step badges on one wrapping strip instead of a vertical
            // badge list; the notes and actions below read as paragraphs.
            row![
                t::badge(tr.tr("install-badge-vm"), Tone::Success),
                t::badge(tr.tr("install-badge-firmware"), Tone::Success),
                prepare_badge,
                host_state,
                qemu_state,
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            ._boxed(),
            progress_view,
            prepare_detail,
            launch_detail,
        ]
        .spacing(tokens::GAP_SM),
    );

    let action = if existing_disk {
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
    };

    t::card_headed(
        studio.locale.rtl(),
        tr.tr("install-eyebrow"),
        tr.tr("install-title"),
        tr.tr("install-meta"),
        column![
            status_panel,
            format::maybe(action),
            // The unattended worker runs here, before the wizard hands off
            // to the dashboard: surface its live status and controls beside
            // the install checklist instead of only after leaving setup.
            format::maybe(
                (!existing_disk && dashboard::autoinstall_configured(studio)).then(|| {
                    t::inset_panel(
                        theme,
                        column![
                            t::body(theme, tr.tr("dash-autoinstall-title")),
                            dashboard::autoinstall_status_and_controls(studio, theme),
                        ]
                        .spacing(tokens::GAP_SM),
                    )
                }),
            ),
            format::maybe(
                (studio.installer.kind == crate::InstallerKind::Offline)
                    .then(|| t::muted(theme, tr.tr("install-offline-note"))),
            ),
            t::divider(),
            t::muted(theme, tr.tr("install-clipboard-note")),
            t::code(
                theme,
                format!(
                    "curl -fsS {}/bootstrap{} | sh",
                    format::bridge_base_url(
                        crate::constants::bridge_host(studio.form.network_mode),
                        &studio.form.bridge_port,
                    ),
                    crate::bridge::bridge_install_secret(studio)
                        .map(|secret| format!("?secret={secret}"))
                        .unwrap_or_default()
                ),
            ),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}
