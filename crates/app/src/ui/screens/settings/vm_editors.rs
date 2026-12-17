//! Per-VM list editors for the Settings VM cards: additional shared
//! folders (display card) and USB passthrough devices (machine card).
//!
//! Both follow the dashboard forwards editor's shape: the saved list
//! lives in `vm.toml` (read from the cached config), every add/remove
//! saves at once through the savers in `vm.rs` and applies at the next
//! start, and the small draft form under the list only collects the
//! next entry. Split out of `settings.rs` so the card renderers there
//! stay the size they were.

use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, row, text};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets::field;
use crate::{Field, Message, Studio};

/// Body-sized text that shrinks to its content so a wrapping row can keep
/// its action button beside it instead of pushing it to the next line.
fn inline_body<'a>(theme: &Theme, value: impl Into<String>) -> Ui<'a> {
    text(value.into())
        .size(14.0)
        .color(shadcn_iced::tokens(theme).palette.foreground)
        ._boxed()
}

/// Additional shared folders beyond the default `share`: the saved
/// list with per-entry removal, plus the draft form (id, portable-
/// relative path, guest writability) for the next one. Validation is
/// the contract's (safe id other than `share`, relative path inside
/// the portable folder, unique ids); a refusal surfaces in the status
/// line and writes nothing.
pub(super) fn shared_folders_section<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut items: Vec<Ui<'a>> = vec![t::body(theme, tr.tr("settings-shared-title"))];
    let Some(config) = &studio.vm_config else {
        items.push(t::muted(theme, tr.tr("settings-shared-default")));
        return column(items).spacing(tokens::GAP_SM)._boxed();
    };
    if config.shared_folders.is_empty() {
        items.push(t::muted(theme, tr.tr("settings-shared-default")));
    }
    for (index, folder) in config.shared_folders.iter().enumerate() {
        let label = if folder.writable {
            format!("{} — {}", folder.id, folder.path)
        } else {
            format!(
                "{} — {} ({})",
                folder.id,
                folder.path,
                tr.tr("settings-shared-readonly")
            )
        };
        items.push(
            row![
                inline_body(theme, label),
                t::secondary(tr.tr("dash-remove"), Message::RemoveSharedFolder(index)),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        );
    }
    items.push(field(
        studio.locale.rtl(),
        tr.tr("settings-shared-id"),
        &studio.form.shared_folder_id_draft,
        "docs",
        |value| Message::Edit(Field::SharedFolderId, value),
    ));
    items.push(field(
        studio.locale.rtl(),
        tr.tr("settings-shared-path"),
        &studio.form.shared_folder_path_draft,
        "shared/docs",
        |value| Message::Edit(Field::SharedFolderPath, value),
    ));
    items.push(
        row![
            checkbox(studio.form.shared_folder_writable_draft)
                .label(tr.tr("settings-shared-writable"))
                .on_toggle(Message::ToggleSharedFolderWritable),
            t::secondary(tr.tr("settings-shared-add"), Message::AddSharedFolder),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed(),
    );
    items.push(t::muted(theme, tr.tr("settings-shared-note")));
    column(items).spacing(tokens::GAP_SM)._boxed()
}

/// USB passthrough devices (`usb-host` vendor/product ids): the saved
/// list with per-entry removal, plus the `VID:PID` draft for the next
/// one. The contract's four-hex-digit check validates on save.
pub(super) fn usb_devices_section<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut items: Vec<Ui<'a>> = vec![t::body(theme, tr.tr("settings-vm-usb-title"))];
    let devices: &[reims_core::contracts::UsbDevice] = studio
        .vm_config
        .as_ref()
        .map_or(&[], |config| config.usb_devices.as_slice());
    if devices.is_empty() {
        items.push(t::muted(theme, tr.tr("settings-vm-usb-none")));
    }
    for (index, device) in devices.iter().enumerate() {
        items.push(
            row![
                inline_body(theme, device.canonical_id()),
                t::secondary(tr.tr("dash-remove"), Message::RemoveUsbDevice(index)),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        );
    }
    items.push(field(
        studio.locale.rtl(),
        tr.tr("settings-vm-usb-device"),
        &studio.form.usb_draft,
        "1234:5678",
        |value| Message::Edit(Field::UsbDraft, value),
    ));
    items.push(
        row![t::secondary(
            tr.tr("settings-vm-usb-add"),
            Message::AddUsbDevice
        )]
        .spacing(tokens::GAP_SM)
        ._boxed(),
    );
    items.push(t::muted(theme, tr.tr("settings-vm-usb-note")));
    column(items).spacing(tokens::GAP_SM)._boxed()
}
