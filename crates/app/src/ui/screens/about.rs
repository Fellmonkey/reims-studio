//! About page: version, installation paths, project links and credits.
//!
//! The launcher is a portable folder, so the most useful "about" information is
//! where that folder is, which engine is active and which build of the app is
//! running. Links to the repository and releases sit next to it.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::github_star;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio, selected};

/// Public project page used by the links card.
const REPOSITORY: &str = "https://github.com/Fellmonkey/reims-studio";

/// Documentation pages in the repository, as `(label-key, URL)` pairs.
const DOC_LINKS: [(&str, &str); 6] = [
    (
        "about-doc-quick-start",
        "https://github.com/Fellmonkey/reims-studio/blob/main/README.md",
    ),
    (
        "about-doc-architecture",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ARCHITECTURE.md",
    ),
    (
        "about-doc-engine-builds",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ENGINE.md",
    ),
    (
        "about-doc-troubleshooting",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/TROUBLESHOOTING.md",
    ),
    (
        "about-doc-ui-style",
        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/UI_STYLE.md",
    ),
    (
        "about-doc-changelog",
        "https://github.com/Fellmonkey/reims-studio/blob/main/CHANGELOG.md",
    ),
];

/// Feature highlights, as `(label-key, description-key)` pairs.
const HIGHLIGHTS: [(&str, &str); 5] = [
    ("about-hl-lifecycle", "about-hl-lifecycle-desc"),
    ("about-hl-snapshots", "about-hl-snapshots-desc"),
    ("about-hl-guest-tools", "about-hl-guest-tools-desc"),
    ("about-hl-diagnostics", "about-hl-diagnostics-desc"),
    ("about-hl-portable", "about-hl-portable-desc"),
];

/// The star row of the project card: the action while unstarred, the
/// done indicator once starred. The shell header drops its star button
/// after starring, so this page is where the state stays visible.
fn star_affordance<'a>(studio: &Studio) -> Ui<'a> {
    let affordance = github_star::StarAffordance::for_state(studio.github_star.starred);
    let label = studio.locale.tr(affordance.label_key());
    let inner: Ui<'a> = match affordance {
        github_star::StarAffordance::Action => {
            t::primary_icon(label, "star", Some(Message::StarOnGithub))
        }
        github_star::StarAffordance::Done => t::badge(label, Tone::Info),
    };
    container(inner)
        .width(Length::Fill)
        .align_x(t::align_for(studio.locale.rtl()))
        ._boxed()
}

/// Renders the about page.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let root = studio.portable_root.display().to_string();
    let settings = studio
        .portable_root
        .join("settings.toml")
        .display()
        .to_string();
    let engine = selected(studio).map_or_else(
        || tr.tr("about-no-engine"),
        |engine| format!("{} · {}", engine.engine_id, engine.channel),
    );
    // The copied text ends up in public issue threads: scrub host paths
    // from it the same way the exported bundle is scrubbed. Memoized: the
    // redaction runs once per changed payload, not once per frame.
    let diagnostics = crate::ui::format::memoized_redaction(
        &tr.tr_args(
            "about-diagnostics",
            &crate::i18n::make_args([
                (
                    "version",
                    crate::i18n::owned_arg(env!("CARGO_PKG_VERSION").to_owned()),
                ),
                ("host", crate::i18n::str_arg(std::env::consts::OS)),
                ("arch", crate::i18n::str_arg(std::env::consts::ARCH)),
                ("root", crate::i18n::str_arg(&root)),
                ("engine", crate::i18n::str_arg(&engine)),
                ("vm", crate::i18n::str_arg(&studio.vm.name)),
                ("ram", crate::i18n::str_arg(&studio.form.ram)),
                ("vcpus", crate::i18n::str_arg(&studio.form.vcpus)),
                (
                    "suspend",
                    crate::i18n::owned_arg(tr.tr(if studio.suspend.supported {
                        "act-yes"
                    } else {
                        "act-no"
                    })),
                ),
            ]),
        ),
        &crate::diagnostics::default_roots(&studio.portable_root),
    );
    t::scroll_box_dir(studio.locale.rtl(),
        column![
            t::card_headed(studio.locale.rtl(),
                "Reims Studio",
                tr.tr("about-title"),
                env!("CARGO_PKG_VERSION"),
                column![
                    row![
                        t::badge("Apache-2.0", Tone::Info),
                        t::badge("vello-cpu renderer", Tone::Info),
                        t::badge(std::env::consts::OS.to_string(), Tone::Info),
                    ]
                    .spacing(tokens::GAP_XS)
                    .wrap(),
                    t::body(theme, tr.tr("about-body")),
                ]
                .spacing(tokens::GAP_SM)
                ._boxed(),
            ),
            widgets::masonry(
                widgets::wide(studio),
                studio.locale.rtl(),
                vec![(9.0, t::card_headed(studio.locale.rtl(),
                tr.tr("about-install-eyebrow"),
                tr.tr("about-install-title"),
                tr.tr("about-meta-paths"),
                column![
                    widgets::kv(
                        theme, studio.locale.rtl(), tr.tr("about-kv-root"), root.clone()),
                    widgets::kv(
                        theme, studio.locale.rtl(), tr.tr("about-kv-settings"), settings),
                    widgets::kv(
                        theme, studio.locale.rtl(), tr.tr("kv-engine"), engine),
                    widgets::kv(
                        theme, studio.locale.rtl(), "VM", studio.vm.name.clone()),
                    widgets::kv(
                        theme, studio.locale.rtl(),
                        tr.tr("about-kv-vm-state"),
                        crate::ui::screens::dashboard::state(studio, &tr.translator).0,
                    ),
                    widgets::kv(
                        theme, studio.locale.rtl(),
                        tr.tr("about-kv-bridge"),
                        tr.tr(if studio.bridge.healthy {
                            "about-bridge-healthy"
                        } else if studio.vm.launched {
                            "about-bridge-unreachable"
                        } else {
                            "about-bridge-not-running"
                        }),
                    ),
                    widgets::kv(
                        theme, studio.locale.rtl(),
                        tr.tr("about-kv-suspend"),
                        tr.tr(if studio.suspend.supported {
                            "about-suspend-supported"
                        } else {
                            "about-suspend-not-supported"
                        }),
                    ),
                    widgets::kv(
                        theme, studio.locale.rtl(),
                        tr.tr("about-kv-theme"),
                        tr.tr(match studio.theme.mode {
                            shadcn_iced::Mode::Light => "appearance-mode-light",
                            shadcn_iced::Mode::Dark => "appearance-mode-dark",
                        }),
                    ),
                    row![
                        t::secondary(tr.tr("about-open-folder"), Message::OpenPath(root)),
                        t::secondary(
                            tr.tr("about-copy-diagnostics"),
                            Message::CopyText(diagnostics),
                        ),
                        t::secondary_enabled(
                            tr.tr(if studio.logs_ui.export_in_flight {
                                "diag-export-running"
                            } else {
                                "about-export-diagnostics"
                            }),
                            (!studio.logs_ui.export_in_flight)
                                .then_some(Message::ExportDiagnostics),
                        ),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                ]
                .spacing(tokens::GAP_XS)
                ._boxed(),
            )),
            (11.0, t::card_headed(studio.locale.rtl(),
                // "What you can do" eyebrow stays a literal in both bundles' key:
                tr.tr("about-hl-eyebrow"),
                tr.tr("about-hl-title"),
                tr.tr("about-meta-features"),
                t::list_tray(
                    theme,
                    column(HIGHLIGHTS
                        .iter()
                        .copied()
                        .map(|(label, description)| {
                            let badge_el: Ui<'a> = t::badge(tr.tr(label), Tone::Info);
                            if studio.locale.rtl() {
                                // Badge at the reading-start (right), text
                                // right-aligned beside it. The right inset
                                // absorbs the Arabic draw-vs-measure
                                // overshoot at the tray edge; without the
                                // explicit alignment the last line of a
                                // wrapped paragraph hugged the left edge.
                                let body_text: Ui<'a> = iced::widget::text(tr.tr(description))
                                    .size(14.0)
                                    .color(
                                        shadcn_iced::tokens(theme).palette.foreground,
                                    )
                                    .width(Length::Fill)
                                    .align_x(iced::alignment::Horizontal::Right)
                                    ._boxed();
                                let body_el: Ui<'a> = iced::widget::container(body_text)
                                    .width(Length::Fill)
                                    .padding(iced::Padding {
                                        top: 0.0,
                                        right: tokens::RTL_ROW_INSET,
                                        bottom: 0.0,
                                        left: 0.0,
                                    })
                                    ._boxed();
                                row![body_el, badge_el]
                                    .spacing(tokens::GAP_SM)
                                    .align_y(iced::Alignment::Center)
                                    ._boxed()
                            } else {
                                let body_el: Ui<'a> = t::body(theme, tr.tr(description));
                                row![badge_el, body_el]
                                    .spacing(tokens::GAP_SM)
                                    .align_y(iced::Alignment::Center)
                                    ._boxed()
                            }
                        })
                        .collect::<Vec<Ui<'a>>>())
                    .spacing(tokens::GAP_SM)
                    .width(Length::Fill),
                ))),
            (5.0, t::card_headed(studio.locale.rtl(),
                tr.tr("about-docs-eyebrow"),
                tr.tr("about-docs-title"),
                tr.tr("about-meta-docs"),
                column![
                    t::muted(theme, tr.tr("about-docs-body")),
                    row(DOC_LINKS
                        .iter()
                        .copied()
                        .map(|(label, url)| {
                            t::secondary(
                                tr.tr(label),
                                Message::OpenDoc(String::from(url)),
                            )
                        })
                        .collect::<Vec<Ui<'a>>>())
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                ]
                .spacing(tokens::GAP_SM)
                ._boxed(),
            )),
            (5.0, t::card_headed(studio.locale.rtl(),
                tr.tr("about-project-eyebrow"),
                tr.tr("about-project-title"),
                "GitHub",
                column![
                    t::muted(theme, tr.tr("about-project-body")),
                    row![
                        t::secondary(
                            tr.tr("about-repository"),
                            Message::OpenDoc(REPOSITORY.to_owned()),
                        ),
                        t::secondary(
                            tr.tr("about-releases"),
                            Message::OpenDoc(format!("{REPOSITORY}/releases")),
                        ),
                        t::secondary(
                            tr.tr("about-report-issue"),
                            Message::OpenDoc(format!("{REPOSITORY}/issues")),
                        ),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                    star_affordance(studio),
                ]
                .spacing(tokens::GAP_SM)
                ._boxed(),
            )),
            (7.0, t::card_headed(studio.locale.rtl(),
                tr.tr("about-credits-eyebrow"),
                tr.tr("about-credits-title"),
                tr.tr("about-meta-upstream"),
                column![
                    t::body(theme, tr.tr("about-credits-body")),
                    t::muted(theme, tr.tr("about-credits-body2")),
                    row![
                        t::secondary(
                            tr.tr("about-credit-vgpu"),
                            Message::OpenDoc(
                                "https://github.com/steelbrain/reims-vgpu".to_owned()
                            ),
                        ),
                        t::secondary(
                            tr.tr("about-credit-qemu"),
                            Message::OpenDoc(
                                "https://github.com/steelbrain/qemu-reims-vgpu".to_owned()
                            ),
                        ),
                        t::secondary(
                            tr.tr("about-credit-pins"),
                            Message::OpenDoc(
                                "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ENGINE.md"
                                    .to_owned()
                            ),
                        ),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                    t::muted(theme, tr.tr("about-trademark")),
                ]
                .spacing(tokens::GAP_SM)
                ._boxed(),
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
    fn star_row_builds_in_both_states() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        let theme = iced::Theme::Dark;
        // Unstarred: the action button. Starred: the done badge. Both
        // branches must build; the state decision itself is asserted in
        // github_star's tests.
        let _ = super::view(&studio, &theme);
        studio.github_star.starred = true;
        let _ = super::view(&studio, &theme);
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
