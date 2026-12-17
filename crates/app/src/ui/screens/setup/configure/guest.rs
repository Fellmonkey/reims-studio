//! Guest extras: guest tools, the unattended installer and first-boot
//! account provisioning.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{tokens, widgets};
use crate::{Field, InstallerKind, Message, Studio};
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, row, text};
use iced::{Length, Theme};

/// Guest extras: automatic guest tools, the unattended installer and the
/// first-boot account provisioning. Grouped apart from networking so the
/// network section stays about reachability.
pub(super) fn guest_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = studio.locale.rtl();
    let existing_disk = studio.installer.kind == InstallerKind::ExistingDisk;
    let mut rows: Vec<Ui<'a>> = vec![t::hint(
        row![
            checkbox(studio.form.auto_guest_setup)
                .label(tr.tr("cfg-auto-tools"))
                .on_toggle(Message::ToggleAutoGuestSetup),
            t::badge(tr.tr("cfg-recommended-badge"), t::Tone::Success),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap(),
        tr.tr("cfg-auto-tools-tip"),
    )];
    if !existing_disk {
        rows.push(t::divider());
        rows.push(
            column![
                t::hint(
                    checkbox(studio.form.autoinstall_enabled)
                        .label(tr.tr("cfg-autoinstall"))
                        .on_toggle(Message::ToggleAutoInstall),
                    tr.tr("cfg-autoinstall-tip"),
                ),
                t::hint(
                    row![
                        checkbox(studio.form.autoinstall_sla_accepted)
                            .label(tr.tr("cfg-autoinstall-sla"))
                            .on_toggle(Message::ToggleAutoInstallSla),
                    ]
                    .spacing(tokens::GAP_SM)
                    .align_y(iced::Alignment::Center)
                    .wrap(),
                    tr.tr("cfg-autoinstall-sla-tip"),
                ),
                field(
                    rtl,
                    tr.tr("cfg-autoinstall-lang"),
                    &studio.form.autoinstall_guest_lang,
                    "en-US",
                    |value| Message::Edit(Field::AutoInstallGuestLang, value),
                ),
                t::muted(theme, tr.tr("cfg-autoinstall-lang-tip")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
        );
        rows.push(t::divider());
        let mut provision_rows: Vec<Ui<'a>> = vec![t::hint(
            checkbox(studio.form.provision_enabled)
                .label(tr.tr("cfg-provision"))
                .on_toggle(Message::ToggleProvision),
            tr.tr("cfg-provision-tip"),
        )];
        if studio.form.provision_enabled {
            let detail: Vec<Ui<'a>> = vec![
                t::muted(theme, tr.tr("cfg-provision-note")),
                field(
                    rtl,
                    tr.tr("cfg-provision-full-name"),
                    &studio.form.provision_full_name,
                    tr.tr("cfg-provision-full-name-placeholder"),
                    |value| Message::Edit(Field::ProvisionFullName, value),
                ),
                field(
                    rtl,
                    tr.tr("cfg-provision-account"),
                    &studio.form.provision_account_name,
                    tr.tr("cfg-provision-account-placeholder"),
                    |value| Message::Edit(Field::ProvisionAccountName, value),
                ),
                provision_password_field(studio),
                t::body(theme, tr.tr("cfg-provision-appearance")),
                widgets::enum_tabs(
                    vec![
                        tr.tr("cfg-provision-appearance-auto"),
                        tr.tr("cfg-provision-appearance-light"),
                        tr.tr("cfg-provision-appearance-dark"),
                    ],
                    studio.form.provision_appearance,
                    |index| match index {
                        0 => reims_core::contracts::ProvisionAppearance::Auto,
                        1 => reims_core::contracts::ProvisionAppearance::Light,
                        _ => reims_core::contracts::ProvisionAppearance::Dark,
                    },
                    provision_appearance_message,
                ),
                t::muted(theme, tr.tr("cfg-provision-appearance-tip")),
                t::hint(
                    row![
                        checkbox(studio.form.provision_sla_accepted)
                            .label(tr.tr("cfg-provision-sla"))
                            .on_toggle(Message::ToggleProvisionSla),
                    ]
                    .spacing(tokens::GAP_SM)
                    .align_y(iced::Alignment::Center)
                    .wrap(),
                    tr.tr("cfg-provision-sla-tip"),
                ),
            ];
            provision_rows.push(t::inset_panel(
                theme,
                column(detail).spacing(tokens::GAP_XS),
            ));
        }
        rows.push(column(provision_rows).spacing(tokens::GAP_XS)._boxed());
    }
    column(rows).spacing(tokens::GAP_SM)._boxed()
}

/// Maps an appearance tab pick onto the generic edit channel (the
/// stored token `auto`/`light`/`dark` parses back in `apply_edit`).
fn provision_appearance_message(appearance: reims_core::contracts::ProvisionAppearance) -> Message {
    Message::Edit(
        Field::ProvisionAppearance,
        String::from(appearance.as_str()),
    )
}

/// The masked guest-password field: the same labelled-row shape as
/// [`field`], but the shadcn input echoes bullets (`secure`) so the
/// password is never shown in plain text on screen. The value itself
/// stays in the form state_edit channel like every other field.
fn provision_password_field<'a>(studio: &'a Studio) -> Ui<'a> {
    let tr = &studio.locale;
    let input: Ui<'a> = shadcn_iced::prelude::input(
        tr.tr("cfg-provision-password-placeholder"),
        &studio.form.provision_password,
    )
    .secure(true)
    .on_input(|value| Message::Edit(Field::ProvisionPassword, value))
    .width(Length::Fill)
    .into();
    if studio.locale.rtl() {
        let label: Ui<'a> = text(tr.tr("cfg-provision-password"))
            .size(13.0)
            .width(Length::Fill)
            ._boxed();
        return column![label, input].spacing(tokens::GAP_XS)._boxed();
    }
    let label: Ui<'a> = text(tr.tr("cfg-provision-password"))
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        ._boxed();
    row![label, input].spacing(tokens::GAP_SM)._boxed()
}
