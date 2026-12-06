//! About page: version, installation paths, project links and credits.
//!
//! The launcher is a portable folder, so the most useful "about" information is
//! where that folder is, which engine is active and which build of the app is
//! running. Links to the repository and releases sit next to it.

use iced::widget::{column, row};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio, selected};

/// Public project page used by the links card.
const REPOSITORY: &str = "https://github.com/Fellmonkey/reims-studio";

/// Documentation pages in the repository, as `(label, URL)` pairs.
const DOC_LINKS: [(&str, &str); 6] = [
    (
        "Quick start",
        "https://github.com/Fellmonkey/reims-studio/blob/main/README.md",
    ),
    (
        "Architecture",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ARCHITECTURE.md",
    ),
    (
        "Engine builds",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ENGINE.md",
    ),
    (
        "Troubleshooting",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/TROUBLESHOOTING.md",
    ),
    (
        "UI style",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/UI_STYLE.md",
    ),
    (
        "Changelog",
        "https://github.com/Fellmonkey/reims-studio/blob/main/CHANGELOG.md",
    ),
];

/// Feature highlights, as `(badge, description)` pairs.
const HIGHLIGHTS: [(&str, &str); 5] = [
    (
        "VM lifecycle",
        "Start, stop, suspend and resume through the bundled reims-ctl; the launcher never builds its own QEMU command.",
    ),
    (
        "Snapshots",
        "Internal disk restore points with a dated table, restore confirmation, and in-place QCOW2 compaction.",
    ),
    (
        "Guest tools",
        "Bidirectional clipboard sync and a WebDAV shared folder mounted in macOS at ~/ReimsShare; drop files onto this window to send them.",
    ),
    (
        "Diagnostics",
        "Live QMP screen preview, host checks with guided fixes, and copyable diagnostics for bug reports.",
    ),
    (
        "Portable",
        "No installer and no registry keys: engines, VMs, settings and caches live in this folder and move with it.",
    ),
];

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
        "Reims Studio {}\nhost: {} ({})\nportable root: {}\nengine: {}\nVM: {}\nRAM: {} MiB · vCPUs: {}\nsuspend capable: {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        root,
        engine,
        studio.vm_name,
        studio.form.ram,
        studio.form.vcpus,
        if studio.suspend.supported {
            "yes"
        } else {
            "no"
        },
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
                        t::badge("wgpu renderer", Tone::Info),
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
            widgets::masonry(
                widgets::wide(studio),
                vec![(9.0, t::card_headed(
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
                        "VM state",
                        crate::ui::screens::dashboard::state(studio).0,
                    ),
                    widgets::kv(
                        theme,
                        "Bridge",
                        if studio.bridge.healthy {
                            "healthy"
                        } else if studio.vm.launched {
                            "unreachable"
                        } else {
                            "not running"
                        },
                    ),
                    widgets::kv(
                        theme,
                        "Suspend",
                        if studio.suspend.supported {
                            "supported by this engine"
                        } else {
                            "not supported by this engine"
                        },
                    ),
                    widgets::kv(
                        theme,
                        "Theme",
                        match studio.theme.mode {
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
            )),
            (11.0, t::card_headed(
                "What you can do",
                "Highlights",
                "features",
                t::list_tray(
                    theme,
                    column(HIGHLIGHTS
                        .iter()
                        .copied()
                        .map(|(label, description)| {
                            row![
                                t::badge(label, Tone::Info),
                                t::body(theme, description),
                            ]
                            .spacing(tokens::GAP_SM)
                            .align_y(iced::Alignment::Center)
                            .into()
                        })
                        .collect::<Vec<Ui<'a>>>())
                    .spacing(tokens::GAP_SM)
                    .width(Length::Fill),
                ))),
            (5.0, t::card_headed(
                "Documentation",
                "Guides in this repository",
                "docs",
                column![
                    t::muted(
                        theme,
                        "Quick start, architecture, engine builds and troubleshooting — \
                         the same pages the other screens link to, in one place."
                    ),
                    row(DOC_LINKS
                        .iter()
                        .copied()
                        .map(|(label, url)| {
                            t::secondary(label, Message::OpenDoc(String::from(url)))
                        })
                        .collect::<Vec<Ui<'a>>>())
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                ]
                .spacing(tokens::GAP_SM)
                .into(),
            )),
            (5.0, t::card_headed(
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
            )),
            (7.0, t::card_headed(
                "Credits",
                "Built on open source",
                "upstream",
                column![
                    t::body(
                        theme,
                        "iced 0.14 and shadcn-iced for the interface, QEMU for the emulator, \
                         OpenCore for the boot loader, and the reims-vgpu fork for the virtual GPU."
                    ),
                    t::muted(
                        theme,
                        "Engines are built by this repository's CI from steelbrain/reims-vgpu \
                         (guest drivers and GPU) and steelbrain/qemu-reims-vgpu (the patched \
                         QEMU). The launcher itself never compiles an engine."
                    ),
                    row![
                        t::secondary(
                            "reims-vgpu (drivers)",
                            Message::OpenDoc(
                                "https://github.com/steelbrain/reims-vgpu".to_owned()
                            ),
                        ),
                        t::secondary(
                            "qemu-reims-vgpu (QEMU fork)",
                            Message::OpenDoc(
                                "https://github.com/steelbrain/qemu-reims-vgpu".to_owned()
                            ),
                        ),
                        t::secondary(
                            "Engine pins & build doc",
                            Message::OpenDoc(
                                "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ENGINE.md"
                                    .to_owned()
                            ),
                        ),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                    t::muted(
                        theme,
                        "macOS is a trademark of Apple Inc. Reims Studio ships no Apple software."
                    ),
                ]
                .spacing(tokens::GAP_SM)
                .into(),
            ))]),
        ]
        .spacing(tokens::GAP_LG)
        .width(Length::Fill),
    )
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::about::DOC_LINKS;
    use crate::ui::screens::about::HIGHLIGHTS;
    use crate::ui::screens::about::REPOSITORY;

    #[test]
    fn repository_links_are_https() {
        assert!(REPOSITORY.starts_with("https://"));
        assert!(!REPOSITORY.ends_with('/'));
    }

    #[test]
    fn documentation_links_are_https_and_unique() {
        let mut labels = std::collections::BTreeSet::new();
        for (label, url) in DOC_LINKS {
            assert!(url.starts_with("https://"), "{label} link must be HTTPS");
            assert!(labels.insert(label), "duplicate doc label {label}");
            assert!(!label.is_empty());
        }
        assert!(!HIGHLIGHTS.is_empty());
    }
}
