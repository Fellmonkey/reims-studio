//! About page: version, installation paths, project links and credits.
//!
//! The launcher is a portable folder, so the most useful "about" information is
//! where that folder is, which engine is active and which build of the app is
//! running. Links to the repository and releases sit next to it.

use iced::widget::{column, row};
use iced::{Length, Theme};

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{Ui, tokens, widgets};
use crate::{Message, Studio, selected};

/// Public project page used by the links card.
const REPOSITORY: &str = "https://github.com/Fellmonkey/reims-studio";

/// Renders the about page.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let root = studio.portable_root.display().to_string();
    let settings = studio
        .portable_root
        .join("settings.toml")
        .display()
        .to_string();
    let engine = selected(studio).map_or_else(
        || String::from("No engine selected"),
        |engine| format!("{} · {}", engine.engine_id, engine.channel),
    );
    let diagnostics = format!(
        "Reims Studio {}\nhost: {}\nportable root: {}\nengine: {}\nVM: {}\nRAM: {} MiB · vCPUs: {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        root,
        engine,
        studio.vm_name,
        studio.ram,
        studio.vcpus
    );
    t::scroll_box(
        column![
            t::card_headed(
                "Reims Studio",
                "macOS on Windows and Linux",
                env!("CARGO_PKG_VERSION"),
                column![
                    row![
                        t::badge("Apache-2.0", Tone::Info),
                        t::badge(format!("{} renderer", "tiny-skia"), Tone::Info),
                        t::badge(std::env::consts::OS.to_string(), Tone::Info),
                    ]
                    .spacing(tokens::GAP_XS)
                    .wrap(),
                    t::body(
                        theme,
                        "A portable launcher for running macOS in QEMU with OpenCore, a guest \
                         clipboard bridge and a live screen preview. No installer, no registry \
                         keys: everything lives in the folder next to the executable."
                    ),
                ]
                .spacing(tokens::GAP_SM)
                .into(),
            ),
            t::card_headed(
                "Installation",
                "This portable folder",
                "paths",
                column![
                    widgets::kv(theme, "Root", root.clone()),
                    widgets::kv(theme, "Settings", settings),
                    widgets::kv(theme, "Engine", engine),
                    widgets::kv(theme, "VM", studio.vm_name.clone()),
                    widgets::kv(
                        theme,
                        "Theme",
                        match studio.mode {
                            shadcn_iced::Mode::Light => String::from("Light"),
                            shadcn_iced::Mode::Dark => String::from("Dark"),
                        },
                    ),
                    row![
                        t::secondary("Open portable folder", Message::OpenPath(root)),
                        t::secondary("Copy diagnostics", Message::CopyText(diagnostics)),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                ]
                .spacing(tokens::GAP_XS)
                .into(),
            ),
            t::card_headed(
                "Project",
                "Links and support",
                "GitHub",
                column![
                    t::muted(
                        theme,
                        "Source, release notes and the issue tracker live on GitHub."
                    ),
                    row![
                        t::secondary("Repository", Message::OpenDoc(REPOSITORY.to_owned())),
                        t::secondary(
                            "Releases",
                            Message::OpenDoc(format!("{REPOSITORY}/releases")),
                        ),
                        t::secondary(
                            "Report an issue",
                            Message::OpenDoc(format!("{REPOSITORY}/issues")),
                        ),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                ]
                .spacing(tokens::GAP_SM)
                .into(),
            ),
            t::card_headed(
                "Credits",
                "Built on",
                "open source",
                column![
                    t::body(
                        theme,
                        "iced 0.14 and shadcn-iced for the interface, QEMU for the emulator, \
                         OpenCore for the boot loader, and the reims-vgpu fork for the virtual GPU."
                    ),
                    t::muted(
                        theme,
                        "macOS is a trademark of Apple Inc. Reims Studio ships no Apple software."
                    ),
                ]
                .spacing(tokens::GAP_XS)
                .into(),
            ),
        ]
        .spacing(tokens::GAP_LG)
        .width(Length::Fill),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_links_are_https() {
        assert!(REPOSITORY.starts_with("https://"));
        assert!(!REPOSITORY.ends_with('/'));
    }
}
