//! Appearance card: theme mode, language, base color and accent pickers,
//! corner radius, auto-update and engine update channels.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row};
use iced::{Length, Theme};
use shadcn_iced::Mode;
use shadcn_iced::theme::{Accent, BaseColor, Radius};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets::language_picker::{PickerOpts, view as language_picker};
use crate::ui::widgets::{dropdown_trigger, enum_tabs, extra_wide, icon_choice_row, overlay_list};
use crate::update_check::UpdateChannel;
use crate::{Message, Studio};
use reims_core::prelude::Channel;

use super::{engine_channel_row, toggle_row};

/// Theme choice with icons instead of two text buttons.
pub(super) fn appearance<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let current = studio.locale.tr(match studio.theme.mode {
        Mode::Light => "appearance-mode-light",
        Mode::Dark => "appearance-mode-dark",
    });
    t::card_headed(
        studio.locale.rtl(),
        studio.locale.tr("settings-appearance-eyebrow"),
        studio.locale.tr("settings-appearance-title"),
        "ui_settings.toml",
        column![
            column![
                t::body(theme, studio.locale.tr("language-title")),
                language_picker(studio, theme, PickerOpts::SETTINGS),
            ]
            .spacing(tokens::GAP_SM),
            t::divider(),
            t::muted(theme, studio.locale.tr("appearance-note")),
            row![
                t::icon_choice(
                    "sun",
                    studio.locale.tr("appearance-light"),
                    !studio.theme.follow_system && studio.theme.mode == Mode::Light,
                    Message::SetTheme(Mode::Light),
                ),
                t::icon_choice(
                    "moon",
                    studio.locale.tr("appearance-dark"),
                    !studio.theme.follow_system && studio.theme.mode == Mode::Dark,
                    Message::SetTheme(Mode::Dark),
                ),
                t::icon_choice(
                    "monitor",
                    studio.locale.tr("appearance-system"),
                    studio.theme.follow_system,
                    Message::SetThemeSystem,
                ),
                t::muted_inline(
                    theme,
                    studio.locale.tr_args(
                        if studio.theme.follow_system {
                            "appearance-following"
                        } else {
                            "appearance-current"
                        },
                        &crate::i18n::make_args([(
                            "mode",
                            crate::i18n::owned_arg(current.clone())
                        )]),
                    ),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            color_columns(studio, theme),
            column![
                t::muted(theme, studio.locale.tr("appearance-radius")),
                enum_tabs(
                    crate::ui::widgets::labels_vec(&RADIUS_LABELS),
                    studio.theme.radius,
                    radius_at,
                    Message::SetUiRadius,
                ),
            ]
            .spacing(tokens::GAP_XS),
            toggle_row(
                studio,
                theme,
                "appearance-autoupdate",
                studio.update.autoupdate,
                Message::SetAutoUpdate,
                "appearance-autoupdate-note",
            ),
            column![
                t::muted(theme, studio.locale.tr("appearance-update-channel")),
                enum_tabs(
                    UPDATE_CHANNEL_TABS
                        .iter()
                        .map(|(_, key)| studio.locale.tr(key))
                        .collect(),
                    studio.update.channel,
                    update_channel_at,
                    Message::SetUpdateChannel,
                ),
                t::muted(theme, studio.locale.tr("appearance-update-channel-note")),
            ]
            .spacing(tokens::GAP_XS),
            t::divider(),
            t::body(theme, studio.locale.tr("engine-updates-title")),
            engine_channel_row(studio, theme, Channel::Master, "engine-channel-master"),
            engine_channel_row(
                studio,
                theme,
                Channel::Development,
                "engine-channel-development",
            ),
            engine_channel_row(studio, theme, Channel::Patched, "engine-channel-patched"),
            t::muted(theme, studio.locale.tr("engine-updates-note")),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Base color and accent overlay selects side by side (the option list
/// opens as a popover, so the card never grows while picking).
fn color_columns<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let base_col: Ui<'a> = container(base_dropdown(studio, theme))
        .width(Length::FillPortion(1))
        ._boxed();
    let accent_col: Ui<'a> = container(accent_dropdown(studio, theme))
        .width(Length::FillPortion(1))
        ._boxed();
    if extra_wide(studio) {
        let items = if studio.locale.rtl() {
            vec![accent_col, base_col]
        } else {
            vec![base_col, accent_col]
        };
        row(items).spacing(tokens::GAP_LG)._boxed()
    } else {
        // Stacked, base first in both directions: the pickers read top to
        // bottom regardless of the horizontal reading direction.
        column![base_col, accent_col]
            .spacing(tokens::GAP_SM)
            ._boxed()
    }
}

/// Representative color of a base preset: its muted tint. The palette
/// background is near-black in dark mode for every base, which made all
/// swatches look identical; the muted surface carries the warm/cool hue
/// that actually distinguishes the presets.
fn base_color_of(studio: &Studio, base: BaseColor) -> iced::Color {
    base.palette(studio.theme.mode).muted
}

/// Primary color of a preset accent over the current base, from a
/// throwaway theme built for the swatch.
fn accent_color_of(studio: &Studio, accent: Accent) -> iced::Color {
    let prefs = crate::ui::UiPrefs {
        mode: studio.theme.mode,
        base: studio.theme.base,
        accent: Some(accent),
        ..crate::ui::UiPrefs::default()
    };
    let theme = crate::ui::theme_for(&prefs);
    shadcn_iced::tokens(&theme).palette.primary
}

/// One color picker: a swatch trigger under a muted label whose list
/// opens as a popover over the card (controlled open state, so
/// picking, Escape and outside clicks all close it through the same
/// toggle message). The base and accent pickers differ only in the
/// `dropdown` they toggle, their label key, the trigger's current
/// label/color, the option rows and the list height — all parameters
/// here.
#[expect(
    clippy::too_many_arguments,
    reason = "the pickers differ in exactly these spellings; bundling them would hide the variant"
)]
fn color_dropdown<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    dropdown: crate::state::Dropdown,
    label_key: &str,
    current_label: String,
    current_color: iced::Color,
    rows: Vec<Ui<'a>>,
    list_height: f32,
) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    let open = studio.theme.open_dropdown == Some(dropdown);
    let trigger = dropdown_trigger(
        rtl,
        open,
        Some(t::swatch(theme, current_color, 16.0)),
        current_label,
        None,
        Message::ToggleDropdown(dropdown),
    );
    let picker = overlay_list(
        rtl,
        trigger,
        rows,
        260.0,
        list_height,
        open,
        Message::ToggleDropdown(dropdown),
    );
    column![t::muted(theme, studio.locale.tr(label_key)), picker]
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed()
}

/// Base color picker: [`color_dropdown`] over [`BaseColor::ALL`].
fn base_dropdown<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    let rows: Vec<Ui<'a>> = BaseColor::ALL
        .iter()
        .map(|base| {
            icon_choice_row(
                theme,
                rtl,
                Some(t::swatch(theme, base_color_of(studio, *base), 16.0)),
                base.to_string(),
                studio.theme.base == *base,
                Message::SetUiBase(*base),
            )
        })
        .collect();
    color_dropdown(
        studio,
        theme,
        crate::state::Dropdown::Base,
        "appearance-base-color",
        studio.theme.base.to_string(),
        base_color_of(studio, studio.theme.base),
        rows,
        320.0,
    )
}

/// Accent picker: [`color_dropdown`] over every `Accent`, plus the
/// `None` entry that follows the base color (its swatch is the
/// current primary).
fn accent_dropdown<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    let current_label = studio.theme.accent.map_or_else(
        || studio.locale.tr("appearance-accent-none"),
        |accent| accent.to_string(),
    );
    let current_color = studio.theme.accent.map_or_else(
        || shadcn_iced::tokens(&studio.theme.theme).palette.primary,
        |accent| accent_color_of(studio, accent),
    );
    let mut rows: Vec<Ui<'a>> = vec![icon_choice_row(
        theme,
        rtl,
        Some(t::swatch(
            theme,
            shadcn_iced::tokens(&studio.theme.theme).palette.primary,
            16.0,
        )),
        studio.locale.tr("appearance-accent-none"),
        studio.theme.accent.is_none(),
        Message::SetUiAccent(None),
    )];
    for accent in Accent::ALL {
        rows.push(icon_choice_row(
            theme,
            rtl,
            Some(t::swatch(theme, accent_color_of(studio, *accent), 16.0)),
            accent.to_string(),
            studio.theme.accent == Some(*accent),
            Message::SetUiAccent(Some(*accent)),
        ));
    }
    color_dropdown(
        studio,
        theme,
        crate::state::Dropdown::Accent,
        "appearance-accent-label",
        current_label,
        current_color,
        rows,
        254.0,
    )
}

/// Corner radius tab labels, in [`Radius::ALL`] order.
const RADIUS_LABELS: [&str; Radius::ALL.len()] = ["Default", "None", "Small", "Medium", "Large"];

/// Maps a radius tab index back to its value.
fn radius_at(index: usize) -> Radius {
    Radius::ALL.get(index).copied().unwrap_or_default()
}

/// Launcher update channels in tab order, with their message keys (one
/// table so the labels and the index mapping cannot drift apart).
const UPDATE_CHANNEL_TABS: [(UpdateChannel, &str); 3] = [
    (UpdateChannel::Stable, "app-update-channel-stable"),
    (UpdateChannel::Alpha, "app-update-channel-alpha"),
    (UpdateChannel::Dev, "app-update-channel-dev"),
];

/// Maps an update-channel tab index back to its value.
fn update_channel_at(index: usize) -> UpdateChannel {
    UPDATE_CHANNEL_TABS
        .get(index)
        .map_or(UpdateChannel::Stable, |(channel, _)| *channel)
}

#[cfg(test)]
mod tests {
    use super::{UPDATE_CHANNEL_TABS, update_channel_at};
    use crate::i18n::{Locale, Translator};
    use crate::update_check::UpdateChannel;

    #[test]
    fn update_channel_tabs_cover_every_channel_and_their_labels_exist() {
        let channels: Vec<UpdateChannel> = UPDATE_CHANNEL_TABS
            .iter()
            .map(|(channel, _)| *channel)
            .collect();
        assert_eq!(
            channels,
            vec![
                UpdateChannel::Stable,
                UpdateChannel::Alpha,
                UpdateChannel::Dev
            ]
        );
        let translator = Translator::new(Locale::ENGLISH);
        for (index, (channel, key)) in UPDATE_CHANNEL_TABS.iter().enumerate() {
            assert_eq!(update_channel_at(index), *channel);
            assert!(translator.has(key), "missing label {key}");
        }
        // An out-of-range index (a stale widget state) settles on the default.
        assert_eq!(
            update_channel_at(UPDATE_CHANNEL_TABS.len()),
            UpdateChannel::Stable
        );
    }
}
