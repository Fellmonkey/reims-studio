//! Apps page modal overlays: install dialog (file/bundle pick + package
//! helper gating) and the uninstall confirmation.

use iced::advanced::Widget as _;
use iced::widget::{column, row, text};
use iced::{Length, Theme};

use crate::i18n::{make_args, str_arg};
use crate::state::{InstallKind, InstallModal};
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets;
use crate::{Message, Studio};

/// Wraps `page` in the Apps modal currently open on `studio`, if any.
pub(crate) fn overlay<'a>(page: Ui<'a>, studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    if let Some(modal) = &studio.apps.install_modal {
        return install_dialog(page, studio, theme, modal);
    }
    if let Some(bundle) = &studio.apps.confirm_uninstall {
        return uninstall_dialog(page, studio, theme, bundle);
    }
    page
}

fn helper_enabled(studio: &Studio) -> bool {
    studio
        .vm_config
        .as_ref()
        .map(|config| config.pkg_helper)
        .unwrap_or(false)
}

fn install_dialog<'a>(
    page: Ui<'a>,
    studio: &'a Studio,
    theme: &'a Theme,
    modal: &InstallModal,
) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let mut body: Vec<Ui<'a>> = Vec::new();
    if let Some(selection) = &modal.selection {
        body.push(
            text(selection.name.clone())
                .size(14.0)
                .font(shadcn_iced::font::medium())
                .color(shadcn_iced::tokens(theme).palette.foreground)
                ._boxed(),
        );
        match selection.kind {
            InstallKind::Pkg => {
                if helper_enabled(studio) {
                    body.push(t::muted(theme, tr.tr("apps-install-pkg-note")));
                } else {
                    body.push(t::callout_destructive(
                        tr.tr("apps-install-pkg-helper-off"),
                        tr.tr("set-stream-pkg-helper-note"),
                        "lock",
                    ));
                }
            }
            InstallKind::Dmg | InstallKind::App => {
                body.push(t::muted(theme, tr.tr("apps-install-dmg-note")));
            }
        }
    }
    if let Some(key) = modal.error_key {
        if key == "apps-install-pkg-helper-off" {
            body.push(t::callout_destructive(
                tr.tr("apps-install-pkg-helper-off"),
                tr.tr("set-stream-pkg-helper-note"),
                "lock",
            ));
        } else {
            body.push(t::callout_destructive(
                tr.tr("apps-badge-failed"),
                tr.tr(key),
                "octagon-alert",
            ));
        }
    }
    let needs_helper = modal
        .selection
        .as_ref()
        .is_some_and(|selection| selection.kind.needs_pkg_helper());
    let helper_off = needs_helper && !helper_enabled(studio);
    if helper_off {
        body.push(t::secondary(
            tr.tr("apps-goto-pkg-helper"),
            Message::AppsGotoPkgHelper,
        ));
    }
    let can_start = modal.selection.is_some() && !helper_off;
    let buttons: Vec<Ui<'a>> = vec![
        t::secondary(tr.tr("update-cancel"), Message::AppsInstallCancel),
        t::secondary(
            tr.tr("apps-install-from-file"),
            Message::AppsInstallPickFile,
        ),
        t::secondary(
            tr.tr("apps-install-from-bundle"),
            Message::AppsInstallPickBundle,
        ),
        t::primary_enabled(
            tr.tr("apps-install-start"),
            can_start.then_some(Message::AppsInstallStart),
        ),
    ];
    widgets::modal(
        rtl,
        page,
        tr.tr("apps-install-title"),
        tr.tr("apps-install-body"),
        column(body)
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            ._boxed(),
        buttons,
        Message::AppsInstallCancel,
    )
}

fn uninstall_dialog<'a>(
    page: Ui<'a>,
    studio: &'a Studio,
    theme: &'a Theme,
    bundle: &str,
) -> Ui<'a> {
    let tr = &studio.locale;
    let name = studio
        .apps
        .list
        .ready()
        .and_then(|tiles| tiles.iter().find(|tile| tile.bundle == bundle))
        .map(|tile| tile.name.clone())
        .unwrap_or_else(|| bundle.to_owned());
    let body: Ui<'a> = t::muted(
        theme,
        tr.tr_args(
            "apps-uninstall-confirm",
            &make_args([("app", str_arg(&name))]),
        ),
    );
    let buttons = vec![
        t::secondary(tr.tr("update-cancel"), Message::AppsUninstallCancel),
        t::destructive_enabled(
            tr.tr("apps-uninstall-confirm-action"),
            Some(Message::AppsUninstallConfirm(bundle.to_owned())),
        ),
    ];
    widgets::modal(
        tr.rtl(),
        page,
        tr.tr_args(
            "apps-uninstall-confirm-title",
            &make_args([("app", str_arg(&name))]),
        ),
        tr.tr_args(
            "apps-uninstall-confirm",
            &make_args([("app", str_arg(&name))]),
        ),
        body,
        buttons,
        Message::AppsUninstallCancel,
    )
}

/// Compact card-like banner shown while an install job is in flight.
pub(super) fn install_banner<'a>(studio: &'a Studio, theme: &'a Theme) -> Option<Ui<'a>> {
    let job = studio.apps.active_job.as_ref()?;
    let installing = matches!(job.op.as_str(), "install" | "install_pkg");
    if !installing {
        return None;
    }
    let spinner: Ui<'a> = shadcn_iced::spinner::spinner().size(16.0).into();
    let mut items: Vec<Ui<'a>> = vec![
        spinner,
        text(job.label.clone())
            .size(14.0)
            .color(shadcn_iced::tokens(theme).palette.foreground)
            ._boxed(),
    ];
    if studio.locale.rtl() {
        items.reverse();
    }
    let mut lines: Vec<Ui<'a>> = vec![
        row(items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
    ];
    if job.op == "install_pkg" {
        lines.push(t::muted(theme, studio.locale.tr("apps-tile-pkg-wait")));
    }
    Some(super::card_surface(
        column(lines)
            .spacing(tokens::GAP_XS)
            .width(Length::Fill)
            ._boxed(),
    ))
}

/// Placeholder tile for an install whose bundle is not known yet.
pub(super) fn installing_placeholder_tile<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
) -> Option<Ui<'a>> {
    let name = studio.apps.pending_install_name.as_ref()?;
    let job = studio.apps.active_job.as_ref()?;
    if !matches!(job.op.as_str(), "install" | "install_pkg") {
        return None;
    }
    let spinner: Ui<'a> = shadcn_iced::spinner::spinner().size(16.0).into();
    let label = studio.locale.tr_args(
        "apps-tile-installing-name",
        &make_args([("name", str_arg(name))]),
    );
    let mut header: Vec<Ui<'a>> = vec![spinner, t::body(theme, label)];
    if studio.locale.rtl() {
        header.reverse();
    }
    let mut lines: Vec<Ui<'a>> = vec![
        row(header)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
    ];
    if job.op == "install_pkg" {
        lines.push(t::muted(theme, studio.locale.tr("apps-tile-pkg-wait")));
    }
    Some(super::card_surface(
        column(lines)
            .spacing(tokens::GAP_XS)
            .width(Length::Fill)
            ._boxed(),
    ))
}
