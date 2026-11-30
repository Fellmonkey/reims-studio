//! macOS step: version choice and installer source.

use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{Ui, format, tokens, widgets};
use crate::{Field, InstallerKind, Message, Studio, catalog};
use iced::Theme;
use iced::widget::column;

/// Renders the guest selection card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let count = studio
        .engines
        .iter()
        .filter(|engine| catalog::supports_macos(engine, studio.macos_version.trim()))
        .count();
    let kind_tabs = widgets::enum_tabs(
        &["Online", "Offline", "Custom image"],
        studio.installer_kind,
        |index| match index {
            0 => InstallerKind::Online,
            1 => InstallerKind::Offline,
            _ => InstallerKind::Custom,
        },
        Message::InstallerKind,
    );
    t::card_headed(
        "Guest",
        "macOS version",
        "Compatibility",
        column![
            t::body(theme, "Which macOS version will you install?"),
            shadcn_iced::select::select(
                Some(studio.macos_version.clone()),
                |value| Message::Edit(Field::MacVersion, value),
            )
            .placeholder("Select macOS version")
            .label("Version")
            .option(String::from("26.4"), "macOS 26.4")
            .option(String::from("26.5"), "macOS 26.5")
            .option(String::from("27.0"), "macOS 27.0")
            .option(String::from("27.1"), "macOS 27.1")
            .option(String::from("27.2"), "macOS 27.2"),
            field("Custom", &studio.macos_version, "e.g. 28.0", |value| {
                Message::Edit(Field::MacVersion, value)
            }),
            t::muted(
                theme,
                format!("{count} compatible build(s) for this version.")
            ),
            t::body(theme, "Installer source"),
            kind_tabs,
            t::muted(
                theme,
                match studio.installer_kind {
                    InstallerKind::Online => String::from(
                        "Downloads Apple's recovery image (~1 GB). The newest macOS release is downloaded during installation.",
                    ),
                    InstallerKind::Offline => format!(
                        "Downloads the FULL installer for macOS {} (13-20 GB) so the VM installs without a network. The image stays in the portable folder.",
                        studio.macos_version
                    ),
                    InstallerKind::Custom => String::from(
                        "Uses an image you already have. Nothing is downloaded: give a DMG or raw image path below.",
                    ),
                }
            ),
            format::maybe((studio.installer_kind == InstallerKind::Custom).then(|| {
                field(
                    "Image path",
                    &studio.installer_source,
                    "C:\\path\\to\\installer.dmg",
                    |value| Message::Edit(Field::InstallerSource, value),
                )
            })),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}
