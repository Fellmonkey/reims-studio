//! The launcher UI, built on shadcn-iced components and tokens.

mod appearance;
pub mod doctor;
pub mod element;
mod engine_cache;
pub mod format;
pub mod github_star;
pub mod help;
pub mod notice;
mod prefs;
pub mod screens;
pub mod shell;
pub mod telemetry;
pub mod theme;
pub mod toast;
pub mod tokens;
mod update_card;
pub mod widgets;

#[cfg(test)]
mod liveness_tests;

pub use appearance::detect_system_mode;
use iced::advanced::Widget as _;
pub(crate) use prefs::ENGINE_UPDATE_CHANNEL_ORDER;
pub use prefs::{
    LOG_HEIGHT_DEFAULT, UiPrefs, clamp_log_height, load_ui_prefs, save_ui_prefs, theme_for,
};

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;

use crate::state::Page;
use crate::ui::element::Ui;
use crate::ui::update_card::update_card_overlay;
use crate::{Message, Modal, Studio};

/// Whether the active engine bundle advertises `capability` in its manifest
/// (the cached query used by views and click handlers; never hits the disk
/// once the manifest identity is unchanged).
pub(crate) fn engine_supports(studio: &Studio, capability: &str) -> bool {
    studio.engine_id().is_some_and(|engine_id| {
        engine_cache::has_capability(&studio.portable_root, engine_id, capability)
    })
}

/// Renders the whole window.
pub fn view(studio: &Studio) -> Ui<'_> {
    let theme = &studio.theme.theme;
    let content = match studio.stage {
        Page::Setup(step) => screens::setup::view(studio, theme, step),
        Page::Dashboard => shell::frame(studio, theme, screens::dashboard::view(studio, theme)),
        Page::Vms => shell::frame(studio, theme, screens::vms::view(studio, theme)),
        Page::Apps => shell::frame(studio, theme, screens::apps::view(studio, theme)),
        Page::Engine => shell::frame(studio, theme, screens::engine::view(studio, theme)),
        Page::Settings => shell::frame(studio, theme, screens::settings::view(studio, theme)),
        Page::About => shell::frame(studio, theme, screens::about::view(studio, theme)),
    };
    let page: Ui<'_> = container(content)
        .padding(tokens::PAGE_PADDING)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::page_style)
        ._boxed();
    // One modal slot means precedence is a plain `match`, not a pair of flags
    // whose combination decides what is visible.
    let modal: Ui<'_> = match studio.form.modal {
        None => page,
        Some(Modal::FixHelp { help }) => fix_help(page, studio, theme, help),
        Some(Modal::LargeLogCopy) => large_log_copy(page, studio, theme),
        Some(Modal::DiagnosticsExport) => screens::diagnostics_dialog::view(page, studio, theme),
        Some(Modal::ViewSwitchRestart { target }) => {
            screens::apps::restart_profile_dialog(page, studio, theme, target)
        }
        Some(Modal::RemoveInstaller { size_bytes }) => {
            shadcn_iced::alert_dialog::alert_dialog(page, true)
                .title(studio.locale.tr("dash-remove-installer-title"))
                .description(studio.locale.tr_args(
                    "dash-remove-installer-desc",
                    &crate::i18n::make_args([(
                        "size",
                        crate::i18n::owned_arg(crate::ui::format::bytes(size_bytes)),
                    )]),
                ))
                .cancel(
                    studio.locale.tr("update-cancel"),
                    Message::CancelRemoveInstaller,
                )
                .destructive_action(
                    studio.locale.tr("dash-remove-installer-action"),
                    Message::ConfirmRemoveInstaller,
                )
                .into()
        }
    };
    let modal = screens::apps::overlay_modal(modal, studio, theme);
    let modal = screens::settings::shortcuts_overlay(modal, studio, theme);
    let modal = update_card_overlay(modal, studio, theme);
    let modal = github_star::overlay(modal, studio, theme);
    let dismiss_toast = studio.locale.tr("toast-dismiss");
    toast::toaster(
        modal,
        &studio.toasts,
        Message::DismissToast,
        theme,
        studio.locale.rtl(),
        &dismiss_toast,
        &studio.locale.translator,
    )
}

/// Copying a large log text needs one explicit confirmation: copy it
/// anyway, export diagnostics instead, or cancel.
fn large_log_copy<'a>(page: Ui<'a>, studio: &Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let pending = studio.logs_ui.large_copy_pending.as_deref().unwrap_or("");
    let lines = crate::log_view::count_lines(pending);
    let preview: Ui<'a> = theme::code(theme, pending.lines().next().unwrap_or("").to_owned());
    let body: Ui<'a> = column![preview].spacing(tokens::GAP_SM)._boxed();
    widgets::modal(
        tr.rtl(),
        page,
        tr.tr("dash-log-large-copy-title"),
        tr.tr_count("dash-log-large-copy-body", lines as u64),
        body,
        vec![
            theme::secondary(tr.tr("update-cancel"), Message::CloseLargeCopy),
            theme::secondary_enabled(
                tr.tr(if studio.logs_ui.export_in_flight {
                    "diag-export-running"
                } else {
                    "dash-log-export"
                }),
                (!studio.logs_ui.export_in_flight).then_some(Message::ExportDiagnostics),
            ),
            theme::primary(
                tr.tr("dash-log-large-copy-anyway"),
                Message::CopyLargeAnyway,
            ),
        ],
        Message::CloseLargeCopy,
    )
}

/// A Doctor finding's step-by-step explanation.
fn fix_help<'a>(
    page: Ui<'a>,
    studio: &Studio,
    theme: &'a Theme,
    help: &'static crate::ui::help::HelpEntry,
) -> Ui<'a> {
    let steps: Vec<Ui<'a>> = help
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let number =
                theme::muted_inline(theme, studio.locale.digits(&format!("{}.", index + 1)));
            let body: Ui<'a> = text(studio.locale.tr(step))
                .size(14.0)
                .width(Length::Fill)
                .align_x(studio.locale.start_align())
                ._boxed();
            let items = if studio.locale.rtl() {
                vec![body, number]
            } else {
                vec![number, body]
            };
            row(items)
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Start)
                ._boxed()
        })
        .collect();
    let mut buttons: Vec<Ui<'a>> = vec![theme::secondary(
        studio.locale.tr("help-close"),
        Message::CloseFixHelp,
    )];
    for (label, url) in help.docs {
        buttons.push(
            si_button::button(studio.locale.tr(label))
                .variant(si_button::Variant::Ghost)
                .on_press(Message::OpenDoc((*url).to_owned()))
                .into(),
        );
    }
    let body: Ui<'a> = column![
        theme::muted_inline(theme, studio.locale.tr("help-steps")),
        theme::list_tray(
            theme,
            column(steps).spacing(tokens::GAP_SM).width(Length::Fill),
        ),
        theme::muted_inline(theme, studio.locale.tr("help-docs")),
    ]
    .spacing(tokens::GAP_MD)
    ._boxed();
    widgets::modal(
        studio.locale.rtl(),
        page,
        studio.locale.tr(help.title_key),
        studio.locale.tr(help.description_key),
        body,
        buttons,
        Message::CloseFixHelp,
    )
}

#[cfg(test)]
mod tests {
    use crate::i18n::Locale;
    use crate::ui::notice::{NoticeText, Tone};

    /// Builds the real window view after a locale switch: the footer
    /// (`feedback_line`) and the toaster resolve the stored status and the
    /// stored toast through the new translator. The rendered text itself is
    /// pinned by the `feedback_text` and `resolved_title` tests.
    #[test]
    fn the_window_view_builds_after_a_language_switch() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        studio.status = crate::ui::notice::Notice::key(Tone::Success, "act-keymap-saved");
        studio
            .toasts
            .busy(NoticeText::key("act-checking-title"), None);
        studio.locale.pin(Locale::RUSSIAN);
        let _ = super::view(&studio);
    }
}
