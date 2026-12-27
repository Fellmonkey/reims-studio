//! Settings "Shortcuts and file types" card: per-app shortcuts for the
//! active VM's registered apps and global installer file associations, with
//! status badges, conflicts, repair/remove actions and the remove-all
//! confirmation. Every host operation runs on a blocking worker in the Apps
//! shortcut handlers; this renderer is pure state-to-view.

use iced::advanced::Widget as _;
use iced::widget::{column, row};
use iced::{Length, Theme};

use crate::app_integration::{AppShortcutRow, IntegrationState, OverallState, ShortcutSummary};
use crate::i18n::{make_args, num_arg, str_arg};
use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use crate::{Message, Studio};

use super::toggle_row_with_note_enabled;

/// Localized badge key for one integration state.
pub(super) fn state_key(state: IntegrationState) -> &'static str {
    match state {
        IntegrationState::Off => "shortcuts-state-off",
        IntegrationState::Active => "shortcuts-state-active",
        IntegrationState::NeedsRepair => "shortcuts-state-repair",
        IntegrationState::Conflict => "shortcuts-state-conflict",
        IntegrationState::Failed => "shortcuts-state-failed",
        IntegrationState::Unsupported => "shortcuts-state-unsupported",
    }
}

/// Badge tone for one integration state.
pub(super) fn state_tone(state: IntegrationState) -> Tone {
    match state {
        IntegrationState::Off | IntegrationState::Unsupported => Tone::Info,
        IntegrationState::Active => Tone::Success,
        IntegrationState::NeedsRepair | IntegrationState::Conflict => Tone::Warning,
        IntegrationState::Failed => Tone::Error,
    }
}

/// Whether a shortcut row currently counts as enabled for its toggle.
fn shortcuts_active(summary: &ShortcutSummary) -> bool {
    summary.apps.iter().any(|entry| {
        matches!(
            entry.row.state,
            IntegrationState::Active | IntegrationState::NeedsRepair
        )
    })
}

/// Whether installer associations count as enabled for their toggles.
fn associations_active(summary: &ShortcutSummary) -> bool {
    matches!(
        summary.associations.state,
        IntegrationState::Active | IntegrationState::NeedsRepair
    )
}

/// The Settings card for host shortcuts and installer file types.
pub(super) fn shortcuts_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let state = &studio.shortcuts;
    let busy = state.busy();
    let mut body: Vec<Ui<'a>> = Vec::new();
    if !crate::app_integration::host_integration_supported() {
        body.push(t::muted(theme, tr.tr("shortcuts-unavailable")));
    } else {
        body.push(t::muted(theme, tr.tr("shortcuts-note")));
        if state.loading {
            body.push(t::muted(theme, tr.tr("shortcuts-loading")));
        }
        if state.running {
            body.push(t::muted(theme, tr.tr("shortcuts-busy")));
        }
        if let Some(error) = &state.error {
            body.push(t::muted(
                theme,
                tr.tr_args("shortcuts-failed", &make_args([("error", str_arg(error))])),
            ));
        }
        if let Some(summary) = &state.summary {
            body.extend(summary_body(studio, theme, summary, busy));
        }
        body.push(
            row![
                t::secondary_enabled(
                    tr.tr("set-host-integration-refresh"),
                    (!busy).then_some(Message::RefreshShortcuts),
                ),
                format::maybe(
                    state
                        .loading
                        .then(|| { t::muted_inline(theme, tr.tr("shortcuts-loading")) })
                ),
                format::maybe(
                    state
                        .running
                        .then(|| { t::muted_inline(theme, tr.tr("shortcuts-busy")) })
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        );
    }
    t::card_headed(
        tr.rtl(),
        tr.tr("shortcuts-eyebrow"),
        tr.tr("shortcuts-title"),
        tr.tr("shortcuts-meta"),
        column(body)
            .spacing(tokens::GAP_MD)
            .width(Length::Fill)
            ._boxed(),
    )
}

fn summary_body<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    summary: &'a ShortcutSummary,
    busy: bool,
) -> Vec<Ui<'a>> {
    let tr = &studio.locale;
    let mut sections: Vec<Ui<'a>> = Vec::new();
    sections.push(overall_row(studio, theme, summary));
    let shortcuts_on = shortcuts_active(summary);
    let associations_on = associations_active(summary);
    let windows = cfg!(windows);
    let mut toggles: Vec<Ui<'a>> = Vec::new();
    if windows {
        toggles.push(toggle_row_with_note_enabled(
            studio,
            theme,
            "shortcuts-windows-start",
            shortcuts_on,
            !busy,
            Message::ShortcutsSetShortcuts,
            tr.tr("shortcuts-windows-start-note"),
        ));
        toggles.push(toggle_row_with_note_enabled(
            studio,
            theme,
            "shortcuts-windows-filetypes",
            associations_on,
            !busy,
            Message::ShortcutsSetAssociations,
            tr.tr("shortcuts-windows-filetypes-note"),
        ));
        toggles.push(toggle_row_with_note_enabled(
            studio,
            theme,
            "shortcuts-windows-appverb",
            associations_on,
            !busy,
            Message::ShortcutsSetAssociations,
            tr.tr("shortcuts-windows-appverb-note"),
        ));
    } else {
        toggles.push(toggle_row_with_note_enabled(
            studio,
            theme,
            "shortcuts-linux-desktop",
            shortcuts_on,
            !busy,
            Message::ShortcutsSetShortcuts,
            tr.tr("shortcuts-linux-desktop-note"),
        ));
        toggles.push(toggle_row_with_note_enabled(
            studio,
            theme,
            "shortcuts-linux-mime",
            associations_on,
            !busy,
            Message::ShortcutsSetAssociations,
            tr.tr("shortcuts-linux-mime-note"),
        ));
        toggles.push(t::muted(theme, tr.tr("shortcuts-linux-launcher-note")));
    }
    sections.push(
        column(toggles)
            .spacing(tokens::GAP_MD)
            .width(Length::Fill)
            ._boxed(),
    );
    if matches!(
        summary.associations.state,
        IntegrationState::Conflict | IntegrationState::NeedsRepair | IntegrationState::Failed
    ) {
        let detail = if summary.associations.message.is_empty() {
            tr.tr(state_key(summary.associations.state)).to_owned()
        } else {
            format!(
                "{}: {}",
                tr.tr(state_key(summary.associations.state)),
                summary.associations.message
            )
        };
        sections.push(t::muted(theme, detail));
    }
    sections.push(t::divider());
    sections.push(t::muted(
        theme,
        tr.tr_args(
            "shortcuts-per-app-title",
            &make_args([("vm", str_arg(&studio.vm.name))]),
        ),
    ));
    sections.push(apps_panel(studio, theme, summary, busy));
    let actions: Ui<'a> = row![
        t::secondary_enabled(
            tr.tr("shortcuts-repair"),
            (!busy && summary.repairable).then_some(Message::ShortcutsRepair),
        ),
        t::destructive_enabled(
            tr.tr("shortcuts-remove"),
            (!busy && summary.removable > 0).then_some(Message::ShortcutsAskRemoveAll),
        ),
    ]
    .spacing(tokens::GAP_SM)
    .wrap()
    ._boxed();
    sections.push(actions);
    sections
}

/// Wraps `page` in the remove-all confirmation modal while it is open.
pub(crate) fn shortcuts_overlay<'a>(page: Ui<'a>, studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    if !studio.shortcuts.confirming_remove_all {
        return page;
    }
    let tr = &studio.locale;
    let busy = studio.shortcuts.busy();
    let body: Ui<'a> = match &studio.shortcuts.summary {
        Some(summary) => overall_row(studio, theme, summary),
        None => t::muted(theme, tr.tr("shortcuts-status-none")),
    };
    crate::ui::widgets::modal(
        tr.rtl(),
        page,
        tr.tr("shortcuts-remove-title"),
        tr.tr("shortcuts-remove-body"),
        body,
        vec![
            t::secondary(tr.tr("update-cancel"), Message::ShortcutsRemoveAllCancel),
            t::destructive_enabled(
                tr.tr("shortcuts-remove-confirm"),
                (!busy).then_some(Message::ShortcutsRemoveAllConfirm),
            ),
        ],
        Message::ShortcutsRemoveAllCancel,
    )
}

/// Top status row: overall badge and entry count.
fn overall_row<'a>(studio: &'a Studio, _theme: &'a Theme, summary: &'a ShortcutSummary) -> Ui<'a> {
    let tr = &studio.locale;
    let (label, tone) = match &summary.overall {
        OverallState::Unavailable => (tr.tr("shortcuts-unavailable").to_owned(), Tone::Info),
        OverallState::None => (tr.tr("shortcuts-status-none").to_owned(), Tone::Info),
        OverallState::Active { count } => (
            tr.tr_args(
                "shortcuts-status-active",
                &make_args([("count", num_arg(u64::try_from(*count).unwrap_or(u64::MAX)))]),
            ),
            Tone::Success,
        ),
        OverallState::NeedsRepair => (
            tr.tr("shortcuts-status-needs-repair").to_owned(),
            Tone::Warning,
        ),
        OverallState::Failed => (tr.tr("shortcuts-status-failed").to_owned(), Tone::Error),
    };
    row![t::badge(label, tone)]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed()
}

/// Per-app shortcut rows: name, bundle, state badge and create/remove action.
fn apps_panel<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    summary: &'a ShortcutSummary,
    busy: bool,
) -> Ui<'a> {
    let tr = &studio.locale;
    if summary.apps.is_empty() {
        return t::muted(theme, tr.tr("shortcuts-per-app-empty"));
    }
    let mut rows: Vec<Ui<'a>> = Vec::new();
    for (index, entry) in summary.apps.iter().enumerate() {
        if index > 0 {
            rows.push(t::divider());
        }
        rows.push(app_row(studio, theme, entry, busy));
    }
    t::list_tray(
        theme,
        column(rows)
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            ._boxed(),
    )
}

fn app_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    entry: &'a AppShortcutRow,
    busy: bool,
) -> Ui<'a> {
    let tr = &studio.locale;
    let state = entry.row.state;
    let mut lines: Vec<Ui<'a>> = vec![
        row![
            t::body(theme, entry.name.as_str()),
            t::badge(tr.tr(state_key(state)), state_tone(state)),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed(),
        t::muted(theme, entry.bundle.as_str()),
    ];
    if !entry.installed {
        lines.push(t::muted(theme, tr.tr("shortcuts-per-app-not-installed")));
    }
    if matches!(
        state,
        IntegrationState::Conflict | IntegrationState::NeedsRepair | IntegrationState::Failed
    ) && !entry.row.message.is_empty()
    {
        lines.push(t::muted(theme, entry.row.message.as_str()));
    }
    let action: Option<Ui<'a>> = if entry.row.recorded && state != IntegrationState::Unsupported {
        Some(t::secondary_enabled(
            tr.tr("shortcuts-per-app-remove"),
            (!busy).then(|| Message::ShortcutsSetAppShortcut {
                bundle: entry.bundle.clone(),
                create: false,
            }),
        ))
    } else if entry.installed && state == IntegrationState::Off {
        Some(t::secondary_enabled(
            tr.tr("shortcuts-per-app-create"),
            (!busy).then(|| Message::ShortcutsSetAppShortcut {
                bundle: entry.bundle.clone(),
                create: true,
            }),
        ))
    } else {
        None
    };
    lines.push(format::maybe(action));
    column(lines)
        .spacing(tokens::GAP_2XS)
        .width(Length::Fill)
        ._boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_integration::{IntegrationRow, ShortcutSummary};

    fn summary(state: IntegrationState, recorded: bool) -> ShortcutSummary {
        ShortcutSummary {
            platform_supported: true,
            launcher: Some(std::path::PathBuf::from("/opt/reims/reims-studio")),
            apps: vec![AppShortcutRow {
                bundle: String::from("com.example.App"),
                name: String::from("App"),
                installed: true,
                row: IntegrationRow {
                    state,
                    message: String::from("detail"),
                    recorded,
                },
            }],
            associations: IntegrationRow {
                state,
                message: String::from("assoc detail"),
                recorded,
            },
            overall: match state {
                IntegrationState::Off => OverallState::None,
                IntegrationState::Active => OverallState::Active { count: 2 },
                IntegrationState::NeedsRepair => OverallState::NeedsRepair,
                IntegrationState::Failed => OverallState::Failed,
                IntegrationState::Conflict => OverallState::NeedsRepair,
                IntegrationState::Unsupported => OverallState::Unavailable,
            },
            repairable: recorded && state == IntegrationState::NeedsRepair,
            removable: usize::from(recorded),
        }
    }

    #[test]
    fn state_labels_and_tones_cover_every_state() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        for state in [
            IntegrationState::Off,
            IntegrationState::Active,
            IntegrationState::NeedsRepair,
            IntegrationState::Conflict,
            IntegrationState::Failed,
            IntegrationState::Unsupported,
        ] {
            let key = state_key(state);
            assert_ne!(tr.format(key), key, "{key} missing from en.ftl");
            let _ = state_tone(state);
        }
        assert_eq!(state_tone(IntegrationState::Active), Tone::Success);
        assert_eq!(state_tone(IntegrationState::Failed), Tone::Error);
    }

    #[test]
    fn shortcuts_card_renders_loading_empty_conflict_and_confirm_states() {
        let (_root, mut studio) = crate::test_support::test_studio();
        let theme = studio.theme.theme.clone();
        let _ = shortcuts_card(&studio, &theme);
        studio.shortcuts.loading = true;
        let _ = shortcuts_card(&studio, &theme);
        studio.shortcuts.loading = false;
        studio.shortcuts.error = Some(String::from("manifest unreadable"));
        let _ = shortcuts_card(&studio, &theme);
        studio.shortcuts.error = None;
        for state in [
            IntegrationState::Off,
            IntegrationState::Active,
            IntegrationState::NeedsRepair,
            IntegrationState::Conflict,
            IntegrationState::Failed,
            IntegrationState::Unsupported,
        ] {
            studio.shortcuts.summary = Some(summary(state, state != IntegrationState::Off));
            let _ = shortcuts_card(&studio, &theme);
        }
        studio.shortcuts.summary = Some(summary(IntegrationState::NeedsRepair, true));
        studio.shortcuts.confirming_remove_all = true;
        studio.shortcuts.running = true;
        studio.shortcuts.pending_action = Some(crate::state::ShortcutAction::RemoveAll);
        let _ = shortcuts_card(&studio, &theme);
        studio
            .locale
            .pin(crate::i18n::Locale::from_tag("ar").expect("arabic"));
        let _ = shortcuts_card(&studio, &theme);
        studio.locale.pin(crate::i18n::Locale::ENGLISH);
        studio.shortcuts.summary = Some(ShortcutSummary {
            platform_supported: true,
            launcher: None,
            apps: Vec::new(),
            associations: IntegrationRow {
                state: IntegrationState::Off,
                message: String::new(),
                recorded: false,
            },
            overall: OverallState::None,
            repairable: false,
            removable: 0,
        });
        studio.shortcuts.confirming_remove_all = true;
        let _ = shortcuts_card(&studio, &theme);
        let page = t::muted(&theme, String::from("page"));
        let _ = shortcuts_overlay(page, &studio, &theme);
    }
}
