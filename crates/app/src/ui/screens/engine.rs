//! Engine page: browse published builds, install one and make it the VM engine.
//!
//! The wizard's engine step stays a single card because it is one step of a
//! fixed flow. This page is the permanent home for the same data, with room for
//! provenance, changelog and the actions a returning user needs.

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens, widgets};
use crate::{CatalogState, Message, Studio, catalog, selected};
use reims_core::prelude::{Channel, EngineRelease};

/// Engine channels in tab order; the tab index is an index into this list.
pub(crate) const CHANNELS: [Channel; 3] = [Channel::Master, Channel::Development, Channel::Patched];
/// Tab labels, in the same order as [`CHANNELS`].
pub(crate) const CHANNEL_LABELS: [&str; CHANNELS.len()] = ["master", "development", "patched"];

/// One-line descriptions of each channel live in the bundles
/// (`channel-help-master` etc.); this module only orders the tabs.
///
/// Shortens a revision for display; canonical hashes stay copyable in full.
/// Deliberately unlike `catalog::short_sha` (8 chars plus an ellipsis for
/// commit entries): revisions here are truncated bare at nine characters.
fn short_revision(revision: &str) -> String {
    revision.chars().take(9).collect()
}

/// Maps a tab index back to its channel.
pub(crate) fn channel_at(index: usize) -> Channel {
    CHANNELS.get(index).copied().unwrap_or(Channel::Patched)
}

/// Renders the engine page.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    if studio.engines.is_empty() {
        return t::scroll_box_dir(
            studio.locale.rtl(),
            t::empty_state(
                tr.tr("engine-empty-title"),
                tr.tr("engine-empty-hint"),
                tr.tr("engine-refresh"),
                Message::RefreshCatalog,
            ),
        );
    }
    let builds = build_list(studio, theme);
    let detail = detail(studio, theme);
    // Wide windows keep the list/detail row; narrow ones stack them so the
    // detail card keeps a readable width instead of being squeezed.
    let body: Ui<'a> = if widgets::wide(studio) {
        row![
            column![builds].width(Length::Fixed(380.0)),
            column![detail].width(Length::Fill),
        ]
        .spacing(tokens::GAP_LG)
        .into()
    } else {
        column![builds, detail]
            .spacing(tokens::GAP_LG)
            .width(Length::Fill)
            .into()
    };
    t::scroll_box_dir(
        studio.locale.rtl(),
        column![summary(studio, theme), body,]
            .spacing(tokens::GAP_LG)
            .width(Length::Fill),
    )
}

/// Top strip: which engine the VM runs now, where engines come from, and what
/// the channels mean — the context the old page made users infer.
fn summary<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let active = studio.installed_engine_id.as_deref().map_or_else(
        || tr.tr("ep-no-engine"),
        |id| {
            studio
                .engines
                .iter()
                .find(|engine| engine.engine_id.as_str() == id)
                .map_or_else(
                    || catalog::engine_label_from_id(id, &tr.translator),
                    |engine| catalog::engine_label(engine, &tr.translator),
                )
        },
    );
    let installed = studio
        .engines
        .iter()
        .filter(|engine| crate::catalog::engine_is_installed(&studio.portable_root, engine))
        .count();
    let source = tr.tr(match studio.catalog_state {
        CatalogState::Remote => "ep-src-remote",
        CatalogState::Cached => "ep-src-cached",
        CatalogState::Empty => "ep-src-empty",
    });
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("page-engine"),
        tr.tr("ep-summary-title"),
        tr.tr("ep-summary-meta"),
        column![
            row![
                widgets::kv(theme, studio.locale.rtl(), tr.tr("ep-kv-active"), active),
                widgets::kv(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("kv-channel"),
                    studio.channel.to_string()
                ),
                widgets::kv(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("ep-kv-installed-here"),
                    format!("{installed}")
                ),
                widgets::kv(theme, studio.locale.rtl(), tr.tr("ep-kv-catalog"), source),
            ]
            .spacing(tokens::GAP_LG)
            .wrap(),
            t::muted(theme, tr.tr("ep-summary-body")),
            row![
                t::secondary(tr.tr("engine-refresh"), Message::RefreshCatalog),
                t::secondary(
                    tr.tr("ep-build-docs"),
                    Message::OpenDoc(
                        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ENGINE.md"
                            .to_owned(),
                    ),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    )
}

/// Left column: channel tabs, catalog source and one row per build.
fn build_list<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let channel_tabs = widgets::enum_tabs(
        widgets::labels_vec(&CHANNEL_LABELS),
        studio.channel,
        channel_at,
        Message::Channel,
    );
    let source = tr.tr(match studio.catalog_state {
        CatalogState::Remote => "engine-source-remote",
        CatalogState::Cached => "engine-source-cached",
        CatalogState::Empty => "engine-source-none",
    });
    let rows: Vec<Ui<'a>> = studio
        .engines
        .iter()
        .enumerate()
        .filter(|(_, engine)| engine.channel == studio.channel)
        .map(|(index, engine)| build_row(studio, theme, index, engine))
        .collect();
    let rows: Ui<'a> = if rows.is_empty() {
        t::muted(theme, tr.tr("engine-none-channel"))
    } else {
        let list = t::list_tray(
            theme,
            column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
        );
        shadcn_iced::scroll_area::scroll_area(list)
            .width(Length::Fill)
            .height(Length::Fixed(300.0))
            .into()
    };
    let channel_help = tr.tr(match studio.channel {
        Channel::Master => "channel-help-master",
        Channel::Development => "channel-help-development",
        Channel::Patched => "channel-help-patched",
    });
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("page-engine"),
        tr.tr("ep-builds-title"),
        tr.tr("engine-meta"),
        column![
            channel_tabs,
            t::muted(theme, channel_help),
            rows,
            row![
                t::secondary(tr.tr("engine-refresh"), Message::RefreshCatalog),
                t::muted(theme, source),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}

/// One selectable build, with its install state visible without opening it.
fn build_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    index: usize,
    engine: &'a EngineRelease,
) -> Ui<'a> {
    let installed = crate::catalog::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let tr = &studio.locale;
    let mut badges: Vec<Ui<'a>> = Vec::new();
    if active {
        badges.push(t::badge(tr.tr("ep-badge-active"), Tone::Success));
    } else if installed {
        badges.push(t::badge(tr.tr("engine-installed"), Tone::Info));
    }
    if studio
        .engine_update
        .state
        .candidate()
        .is_some_and(|candidate| candidate.engine_id == engine.engine_id)
    {
        badges.push(t::badge(tr.tr("ep-badge-newer"), Tone::Warning));
    }
    let content: Ui<'a> = column![
        row![
            text(catalog::engine_label(engine, &tr.translator))
                .size(14.0)
                .width(Length::Fill),
            row(badges).spacing(tokens::GAP_XS),
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center),
        t::muted(
            theme,
            tr.tr_args(
                "ep-row-meta",
                &crate::i18n::make_args([
                    (
                        "size",
                        crate::i18n::owned_arg(format::bytes(engine.archive_size))
                    ),
                    ("range", crate::i18n::str_arg(&engine.supported_macos_range)),
                ]),
            ),
        ),
    ]
    .spacing(2)
    .into();
    t::selectable_row(
        theme,
        studio.selected_engine == Some(index),
        content,
        Message::SelectEngine(index),
    )
}

/// Right column: everything about the selected build.
fn detail<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let Some(engine) = selected(studio) else {
        return t::card_headed(
            studio.locale.rtl(),
            tr.tr("page-engine"),
            tr.tr("ep-none-title"),
            tr.tr("engine-meta"),
            t::empty_state(
                tr.tr("ep-detail-empty-title"),
                tr.tr("ep-detail-empty-hint"),
                tr.tr("engine-refresh"),
                Message::RefreshCatalog,
            ),
        );
    };
    let installed = crate::catalog::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let mut badges: Vec<Ui<'a>> = vec![t::badge(engine.channel.to_string(), Tone::Info)];
    if active {
        badges.push(t::badge(tr.tr("ep-active-vm"), Tone::Success));
    } else if installed {
        badges.push(t::badge(tr.tr("engine-installed"), Tone::Success));
    } else {
        badges.push(t::badge(tr.tr("ep-not-installed"), Tone::Warning));
    }
    if studio
        .engine_update
        .state
        .candidate()
        .is_some_and(|candidate| candidate.engine_id == engine.engine_id)
    {
        badges.push(t::badge(tr.tr("ep-badge-newer"), Tone::Warning));
    }

    let install_control: Ui<'a> = if studio.engine_install.installing {
        column![
            t::bytes(
                studio.engine_install.downloaded,
                studio.engine_install.total
            ),
            t::secondary(tr.tr("engine-cancel-download"), Message::CancelInstall),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    } else if studio.engine_install.failed {
        column![
            t::badge(tr.tr("engine-download-failed"), Tone::Error),
            t::primary(tr.tr("engine-retry-install"), Message::RetryInstall),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    } else if installed {
        t::badge(tr.tr("ep-ready"), Tone::Success)
    } else {
        t::primary(tr.tr("engine-download-install"), Message::InstallEngine)
    };

    let use_for_vm = t::primary_enabled(
        tr.tr("ep-use-for-vm"),
        (installed && !active).then_some(Message::ApplyEngine),
    );

    let entries = engine
        .changelog
        .as_deref()
        .map(catalog::parse_changelog)
        .unwrap_or_default();
    let summary_view = engine
        .changelog
        .as_deref()
        .and_then(catalog::changelog_summary)
        .map(|summary| {
            column![
                t::badge(tr.tr("engine-ai-summary"), Tone::Success),
                container(t::scroll_box_dir(
                    studio.locale.rtl(),
                    text(summary).size(12.0).width(Length::Fill)
                ))
                .height(tokens::LOG_VIEW_H),
            ]
            .spacing(tokens::GAP_XS)
            .into()
        });
    // Fixed height, like the summary above: a Fill-height scroll area inside
    // this column collapses the card's measured height and clips the rows
    // above it (the actions were unreachable).
    let changelog_view: Ui<'a> = if entries.is_empty() {
        match engine.changelog.as_deref() {
            Some(raw) => container(text(raw).size(12.0).width(Length::Fill))
                .height(tokens::LOG_VIEW_H)
                .into(),
            None => t::muted(theme, tr.tr("engine-no-changelog")),
        }
    } else {
        let mut accordion = shadcn_iced::accordion::accordion().bordered(true);
        for entry in entries {
            accordion = accordion.item(
                format!(
                    "{} · {}",
                    catalog::short_sha(&entry.sha),
                    catalog::human_date(&entry.date, &tr.translator)
                ),
                column![
                    text(entry.subject).size(13.0).width(Length::Fill),
                    text(entry.body).size(12.0).width(Length::Fill)
                ]
                .spacing(tokens::GAP_XS),
            );
        }
        container(t::scroll_box_dir(studio.locale.rtl(), accordion))
            .height(tokens::LOG_VIEW_H)
            .into()
    };

    // Offer callout: on the active build it points at the newer candidate;
    // on the candidate itself (ready to apply) it offers the apply action
    // the install control below does not have.
    let update_callout: Option<Ui<'a>> = match &studio.engine_update.state {
        crate::state::EngineUpdateState::Available {
            candidate,
            current_id,
        } if active && candidate.engine_id != engine.engine_id => Some(
            column![
                t::callout(
                    tr.tr("engine-update-available"),
                    tr.tr_args(
                        "engine-update-available-body",
                        &crate::i18n::make_args([
                            (
                                "current",
                                crate::i18n::owned_arg(catalog::engine_label_from_id(
                                    current_id,
                                    &tr.translator,
                                )),
                            ),
                            (
                                "new",
                                crate::i18n::owned_arg(catalog::engine_label(
                                    candidate,
                                    &tr.translator,
                                )),
                            ),
                            (
                                "channel",
                                crate::i18n::owned_arg(candidate.channel.to_string()),
                            ),
                        ]),
                    ),
                    "arrow-up",
                ),
                row![
                    t::primary_enabled(
                        tr.tr("engine-update-install"),
                        (!studio.engine_install.installing).then_some(Message::InstallEngineUpdate),
                    ),
                    t::secondary(tr.tr("engine-update-view"), Message::ViewEngineUpdate),
                ]
                .spacing(tokens::GAP_SM)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            .into(),
        ),
        crate::state::EngineUpdateState::ReadyToApply { candidate }
            if candidate.engine_id == engine.engine_id =>
        {
            Some(
                column![
                    t::callout(
                        tr.tr("engine-update-available"),
                        tr.tr_args(
                            "engine-update-ready-body",
                            &crate::i18n::make_args([
                                (
                                    "new",
                                    crate::i18n::owned_arg(catalog::engine_label(
                                        candidate,
                                        &tr.translator,
                                    )),
                                ),
                                (
                                    "channel",
                                    crate::i18n::owned_arg(candidate.channel.to_string()),
                                ),
                            ]),
                        ),
                        "arrow-up",
                    ),
                    row![t::primary(
                        tr.tr("engine-update-apply"),
                        Message::InstallEngineUpdate
                    )]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                ]
                .spacing(tokens::GAP_XS)
                .into(),
            )
        }
        _ => None,
    };

    t::card_headed(
        studio.locale.rtl(),
        tr.tr("page-engine"),
        tr.tr("ep-detail-title"),
        tr.tr("ep-detail-meta"),
        column![
            row![
                text(catalog::engine_label(engine, &tr.translator))
                    .size(18.0)
                    .width(Length::Fill),
                row(badges).spacing(tokens::GAP_XS)
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            text(&engine.engine_id)
                .size(11.0)
                .font(iced::Font::MONOSPACE)
                .color(shadcn_iced::tokens(theme).palette.muted_foreground)
                .width(Length::Fill),
            t::muted(theme, tr.tr("ep-provenance")),
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("kv-host"),
                    engine.os.to_string()
                ),
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    "ABI",
                    engine.abi_version.to_string()
                ),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    "macOS",
                    engine.supported_macos_range.clone()
                ),
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("ep-kv-archive"),
                    format::bytes(engine.archive_size),
                ),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("kv-built"),
                    engine
                        .built_at
                        .as_deref()
                        .map(|built| catalog::human_datetime(built, &tr.translator))
                        .unwrap_or_else(|| tr.tr("dash-unknown")),
                ),
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    "reims-vgpu",
                    engine
                        .source_revision
                        .as_deref()
                        .map(short_revision)
                        .unwrap_or_else(|| tr.tr("dash-unknown")),
                ),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("ep-kv-qemu-fork"),
                    engine
                        .qemu_revision
                        .as_deref()
                        .map(short_revision)
                        .unwrap_or_else(|| tr.tr("dash-unknown")),
                ),
                container(
                    row![
                        container(widgets::kv(
                            theme,
                            studio.locale.rtl(),
                            "SHA-256",
                            engine.archive_sha256.chars().take(16).collect::<String>(),
                        ))
                        .width(Length::FillPortion(1)),
                        t::secondary(
                            tr.tr("action-copy"),
                            Message::CopyText(engine.archive_sha256.clone()),
                        ),
                    ]
                    .spacing(tokens::GAP_SM)
                    .wrap(),
                )
                .width(Length::FillPortion(1)),
            ]
            .spacing(tokens::GAP_LG),
            row![
                install_control,
                use_for_vm,
                t::icon_action(
                    "copy",
                    tr.tr("engine-copy-url"),
                    Some(Message::CopyEngineUrl),
                ),
                t::secondary(tr.tr("ep-release-page"), Message::OpenRelease),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
            format::maybe(update_callout),
            format::maybe(summary_view),
            t::muted(theme, tr.tr("engine-history")),
            changelog_view,
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::engine::CHANNEL_LABELS;
    use crate::ui::screens::engine::CHANNELS;
    use crate::ui::screens::engine::channel_at;
    use crate::ui::screens::engine::short_revision;
    use reims_core::prelude::Channel;

    #[test]
    fn short_revision_truncates_long_revisions_only() {
        assert_eq!(
            short_revision("2d9abe049b8c4fc7717fabd8cb6893d875b9c7b1"),
            "2d9abe049"
        );
        assert_eq!(short_revision("abc"), "abc");
    }

    #[test]
    fn channel_tabs_have_one_source_of_truth() {
        for (index, channel) in CHANNELS.iter().enumerate() {
            assert_eq!(CHANNEL_LABELS[index], channel.to_string(), "{channel:?}");
            assert_eq!(channel_at(index), *channel, "tab {index}");
        }
        assert_eq!(channel_at(CHANNELS.len()), Channel::Patched);
    }
}
