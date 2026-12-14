//! Settings screen: appearance, host health, engine summary, ports and upkeep.
//! Per-VM settings (sizing/devices, display, clipboard, keymap) live on the
//! active VM's card on the Machines page; the renderers stay here and are
//! reused from `screens::vms`.
//!
//! Engine browsing moved to its own page and the Doctor card is explicit: it
//! shows when the background check last ran, what it found and one primary
//! button to run it again. Maintenance actions live at the bottom instead of
//! competing with the primary controls.

use iced::advanced::Widget as _;
use std::time::Instant;

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::Mode;

use crate::state::KeyMod;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::widgets::language_picker::{PickerOpts, view as language_picker};
use crate::ui::widgets::{
    dropdown_trigger, enum_tabs, field, icon_choice_row, masonry, overlay_list, wide,
};
use crate::ui::{format, tokens};
use crate::{Field, Message, Stage, Studio, catalog, selected};
use reims_core::prelude::Channel;
use reims_core::prelude::DiskBus;
use reims_core::prelude::DiskCache;
use reims_core::prelude::GraphicsMode;
use reims_core::prelude::KeymapConfig;
use reims_core::prelude::KeymapPreset;
use reims_core::prelude::ModTarget;
use shadcn_iced::theme::{Accent, BaseColor, Radius};

mod vm_editors;

/// Renders the settings screen.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    t::scroll_box_dir(
        studio.locale.rtl(),
        column![masonry(
            wide(studio),
            studio.locale.rtl(),
            vec![
                (14.0, appearance(studio, theme)),
                (6.0, shell_card(studio, theme)),
                (5.0, engine_summary(studio, theme)),
                (12.0, host_checks(studio, theme)),
                (8.0, host_tuning(studio, theme)),
                (9.0, ports(studio, theme)),
                (4.0, maintenance(studio, theme)),
                (7.0, data_folder_card(studio, theme)),
            ],
        ),]
        .spacing(tokens::GAP_LG)
        .width(Length::Fill),
    )
}

/// Theme choice with icons instead of two text buttons.
fn appearance<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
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
                t::muted(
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
            .align_y(iced::Alignment::Center),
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

/// Shell behaviour: hiding to the tray on window close, launch at
/// login (hidden), and starting the VM when the app launches. Moved
/// out of Appearance: these are window/shell lifecycle settings, not
/// appearance ones.
fn shell_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    t::card_headed(
        tr.rtl(),
        tr.tr("cfg-shell-eyebrow"),
        tr.tr("cfg-shell-title"),
        "ui_settings.toml",
        column![
            toggle_row(
                studio,
                theme,
                "appearance-tray",
                studio.tray.hide,
                Message::SetHideToTray,
                "appearance-tray-note",
            ),
            // Without a tray icon (any OS): there is nothing to hide
            // to, so closing minimizes to the taskbar instead — say
            // so instead of leaving the setting looking broken. The
            // Linux wording names the StatusNotifier host that
            // provides the icon there; other systems get the generic
            // sentence.
            format::maybe((!studio.tray.available).then(|| {
                t::muted(
                    theme,
                    tr.tr(if cfg!(target_os = "linux") {
                        "act-settings-tray-unavailable-hint"
                    } else {
                        "act-settings-tray-unavailable-hint-generic"
                    }),
                )
            })),
            t::divider(),
            toggle_row_with_note(
                studio,
                theme,
                "cfg-autostart-app",
                studio.tray.autostart_app,
                Message::SetAutostartApp,
                autostart_app_note(studio),
            ),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-autostart-vm",
                studio.tray.autostart_vm,
                Message::SetAutostartVm,
                "cfg-autostart-vm-note",
            ),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// One labelled on/off setting: label at the reading start, a switch at
/// the end edge on one line, the explanatory note wrapped underneath (a
/// single row overflowed in RTL).
fn toggle_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    label_key: &'static str,
    on: bool,
    on_toggle: fn(bool) -> Message,
    note_key: &'static str,
) -> Ui<'a> {
    let note = studio.locale.tr(note_key);
    toggle_row_with_note(studio, theme, label_key, on, on_toggle, note)
}

/// [`toggle_row`] with a note the caller composed (the aspect-lock row,
/// whose explanation gains a fallback sentence for the saved
/// resolution), instead of a plain message key.
fn toggle_row_with_note<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    label_key: &'static str,
    on: bool,
    on_toggle: fn(bool) -> Message,
    note: String,
) -> Ui<'a> {
    toggle_row_with_note_enabled(studio, theme, label_key, on, true, on_toggle, note)
}

/// [`toggle_row_with_note`] with the switch's enabled state: a
/// platform-gated setting stays visible but cannot be flipped where
/// it cannot work.
fn toggle_row_with_note_enabled<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    label_key: &'static str,
    on: bool,
    enabled: bool,
    on_toggle: fn(bool) -> Message,
    note: String,
) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    // The label carries the remaining row width itself (Fill text inside a
    // Fill container), so long labels wrap inside the card instead of
    // running single-line under the switch and past its edge. Foreground
    // (not muted) so the label reads apart from the note under it.
    let label: Ui<'a> = container(
        text(studio.locale.tr(label_key))
            .size(13.0)
            .color(shadcn_iced::tokens(theme).palette.foreground)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    ._boxed();
    let switch: Ui<'a> = shadcn_iced::switch::switch(on)
        .on_toggle(on_toggle)
        .disabled(!enabled)
        .into();
    let items = if rtl {
        vec![switch, label]
    } else {
        vec![label, switch]
    };
    column![
        row(items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
        t::muted(theme, note),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed()
}

/// Whether the active engine bundle advertises host-drop reporting:
/// the toggle stays visible but disabled (with the unsupported note)
/// on engines that cannot report drops. Read from the bundle manifest
/// at render, like the suspend capability read at boot.
fn host_drop_supported(studio: &Studio) -> bool {
    studio
        .engine_id()
        .is_some_and(|engine_id| crate::engine_supports_host_drop(&studio.portable_root, engine_id))
}

/// The host-drop row's note: the plain explanation plus, on an engine
/// without the capability, the unsupported sentence.
fn host_drop_note(studio: &Studio) -> String {
    let mut note = studio.locale.tr("cfg-display-host-drop-note");
    if !host_drop_supported(studio) {
        note.push(' ');
        note.push_str(&studio.locale.tr("cfg-display-host-drop-unsupported"));
    }
    note
}

/// Whether the platform IME bridge hook can run at all: the
/// platform capability const, shared with the bridge gate in
/// `bridge::ime` so toggle, note, and gate can never disagree.
fn ime_bridge_supported() -> bool {
    reims_platform::IME_BRIDGE_SUPPORTED
}

/// Whether the platform fullscreen hotkey service can run at all:
/// the platform capability const, like [`ime_bridge_supported`].
fn fullscreen_hotkey_supported() -> bool {
    reims_platform::FULLSCREEN_HOTKEY_SUPPORTED
}

/// The IME-bridge row's note: the plain explanation plus, off
/// Windows, the Windows-only sentence where the switch is disabled.
fn ime_bridge_note(studio: &Studio) -> String {
    let mut note = studio.locale.tr("cfg-display-ime-bridge-note");
    if !ime_bridge_supported() {
        note.push(' ');
        note.push_str(&studio.locale.tr("cfg-display-ime-bridge-windows-only"));
    }
    note
}

/// Whether the active engine bundle advertises Windows native-AIO
/// support (the capability `host_drop_supported` mirrors for
/// host-drop): without it, a non-default disk cache on Windows has
/// no engine path to honor it.
fn win32_native_aio_supported(studio: &Studio) -> bool {
    studio.engine_id().is_some_and(|engine_id| {
        crate::vm::engine_supports_win32_native_aio(&studio.portable_root, engine_id)
    })
}

/// Whether the disk-cache section must warn that only the Default
/// mode works: on Windows with an engine lacking `win32-native-aio`.
fn disk_cache_windows_warning(supported: bool, is_windows: bool) -> bool {
    is_windows && !supported
}

/// The fullscreen-hotkey row's note: the plain explanation plus,
/// off Windows, the Windows-only sentence where the switch is
/// disabled (the IME row's pattern).
fn fullscreen_hotkey_note(studio: &Studio) -> String {
    let mut note = studio.locale.tr("cfg-fullscreen-hotkey-note");
    if !fullscreen_hotkey_supported() {
        note.push(' ');
        note.push_str(&studio.locale.tr("cfg-fullscreen-hotkey-windows-only"));
    }
    note
}

/// The autostart row's note: the plain explanation plus, when no
/// tray icon is available or the platform cannot true-hide the
/// window, the sentence that the window then stays visible instead
/// of hiding in the tray (the `--background` promise is conditional
/// on both, like the IME row's Windows-only sentence).
fn autostart_app_note(studio: &Studio) -> String {
    let mut note = studio.locale.tr("cfg-autostart-app-note");
    if !studio.tray.available || !reims_platform::main_window_hide_supported() {
        note.push(' ');
        note.push_str(&studio.locale.tr("cfg-autostart-app-note-no-tray"));
    }
    note
}

/// One engine-update channel subscription row: channel name at the
/// reading start, a switch at the end edge, without the per-row note
/// [`toggle_row`] carries (the three channels share the single
/// explanatory note under the group).
fn engine_channel_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    channel: Channel,
    label_key: &'static str,
) -> Ui<'a> {
    let on = studio.engine_update.subscribes(channel);
    let label: Ui<'a> = container(
        text(studio.locale.tr(label_key))
            .size(13.0)
            .color(shadcn_iced::tokens(theme).palette.foreground)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    ._boxed();
    let switch: Ui<'a> = shadcn_iced::switch::switch(on)
        .on_toggle(move |value| Message::SetEngineUpdateChannel(channel, value))
        .into();
    let items = if studio.locale.rtl() {
        vec![switch, label]
    } else {
        vec![label, switch]
    };
    row(items)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        ._boxed()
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
    let items = if studio.locale.rtl() {
        vec![accent_col, base_col]
    } else {
        vec![base_col, accent_col]
    };
    row(items).spacing(tokens::GAP_LG)._boxed()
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
#[allow(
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

/// One line about the active build; the full browser lives on the Engine page.
fn engine_summary<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let line = selected(studio).map_or_else(
        || tr.tr("set-engine-none-line"),
        |engine| catalog::line(engine, &tr.translator),
    );
    let active = selected(studio).is_some_and(|engine| {
        crate::catalog::engine_is_installed(&studio.portable_root, engine)
            && studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str())
    });
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("page-engine"),
        tr.tr("set-engine-title"),
        tr.tr("set-engine-meta"),
        column![
            t::body(theme, line),
            row![
                if active {
                    t::badge(tr.tr("set-ready-vm"), Tone::Success)
                } else {
                    t::badge(tr.tr("ep-not-installed"), Tone::Warning)
                },
                t::secondary(tr.tr("set-manage-engines"), Message::Stage(Stage::Engine),),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
        ]
        .spacing(tokens::GAP_SM)
        ._boxed(),
    )
}

/// Explicit Doctor card: status, last run, counts and one primary action.
fn host_checks<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let (verdict, verdict_tone) = if studio.doctor.busy {
        (tr.tr("doctor-checking"), Tone::Warning)
    } else {
        format::verdict(studio.doctor.report.as_ref(), &tr.translator)
    };
    let counts = studio.doctor.report.as_ref().map_or_else(
        || tr.tr("set-no-report"),
        |report| {
            let (blockers, warnings, passed) = report.counts();
            format!(
                "{} · {} · {}",
                tr.translator.format_count(
                    "doctor-blockers",
                    u64::try_from(blockers).unwrap_or(u64::MAX)
                ),
                tr.translator.format_count(
                    "doctor-warnings",
                    u64::try_from(warnings).unwrap_or(u64::MAX)
                ),
                tr.translator
                    .format_count("doctor-passed", u64::try_from(passed).unwrap_or(u64::MAX))
            )
        },
    );
    let findings: Ui<'a> = match &studio.doctor.report {
        Some(report) => {
            // Settings localizes the fix title, unlike the setup wizard,
            // which passes the raw producer title (widgets::doctor_fix_action).
            let actions = |finding: &reims_platform::Finding| -> Option<Ui<'a>> {
                let automatic = studio
                    .doctor
                    .fixes
                    .iter()
                    .find(|fix| fix.code == finding.code && !fix.done);
                let title = automatic
                    .map(|fix| crate::ui::doctor::localized_fix_title(fix, &tr.translator));
                crate::ui::widgets::doctor_fix_action(studio, finding, title.as_deref())
            };
            // No inner scroll box: the page scrolls, and a Fill-height
            // scroll area inside a grid cell collapses to zero height.
            crate::ui::doctor::panel(theme, &studio.locale.translator, report, &actions)
        }
        None if studio.doctor.busy => t::muted(theme, tr.tr("set-probes-busy")),
        None => t::muted(theme, tr.tr("set-probes-pending")),
    };
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("doctor-eyebrow"),
        tr.tr("doctor-title"),
        tr.tr("set-checks-meta"),
        column![
            row![
                t::badge(verdict, verdict_tone),
                t::muted(
                    theme,
                    tr.tr_args(
                        "set-last-run",
                        &crate::i18n::make_args([(
                            "when",
                            crate::i18n::owned_arg(ago(studio.doctor.ran_at, &tr.translator))
                        )]),
                    ),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            t::muted(theme, counts),
            row![
                t::primary_enabled(
                    tr.tr(if studio.doctor.busy {
                        "set-checking"
                    } else {
                        "set-run-checks"
                    }),
                    (!studio.doctor.busy).then_some(Message::RunDoctor),
                ),
                t::muted(theme, tr.tr("set-blockers-note")),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            findings,
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Elevated host fixes probed by the last Doctor run.
fn host_tuning<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut fix_items: Vec<Ui<'a>> = Vec::new();
    if studio.doctor.fixes.is_empty() {
        fix_items.push(t::muted(theme, tr.tr("set-no-tweaks")));
    }
    // "Fix all possible" applies every quick fix (no restart needed) in one
    // queue. It only shows when more than one is pending: a single fix has
    // its own button, and restart-required changes stay manual.
    let quick_pending = studio
        .doctor
        .fixes
        .iter()
        .filter(|fix| !fix.done && !fix.restart)
        .count();
    if quick_pending > 1 {
        fix_items.push(
            row![
                t::primary_enabled(
                    tr.tr("set-fix-all"),
                    (!studio.doctor.fix_busy).then_some(Message::ApplyAllFixes),
                ),
                t::muted(theme, tr.tr("set-fix-all-note")),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        );
    }
    for (index, fix) in studio.doctor.fixes.iter().enumerate() {
        fix_items.push(
            column![
                row![
                    t::body(
                        theme,
                        crate::ui::doctor::localized_fix_title(fix, &tr.translator)
                    ),
                    t::badge(
                        tr.tr(if fix.done {
                            "set-applied"
                        } else {
                            "set-needs-attention"
                        }),
                        if fix.done {
                            Tone::Success
                        } else {
                            Tone::Warning
                        }
                    ),
                ]
                .spacing(tokens::GAP_SM),
                t::muted(
                    theme,
                    crate::ui::doctor::localized_fix_detail(fix, &tr.translator)
                ),
                format::maybe((!fix.done && !fix.command.is_empty()).then(|| {
                    t::secondary(tr.tr("set-apply-elevation"), Message::ApplyHostFix(index))
                })),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
        );
    }
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("set-tuning-eyebrow"),
        tr.tr("set-tuning-title"),
        tr.tr("set-tuning-meta"),
        t::list_tray(
            theme,
            column(fix_items)
                .spacing(tokens::GAP_MD)
                .width(Length::Fill),
        ),
    )
}

/// The keymap the settings controls show: the saved VM's when one is
/// loaded, else the wizard form's (the same choice the form handler
/// makes), so the card never disagrees with what a row edit starts from.
fn shown_keymap(studio: &Studio) -> KeymapConfig {
    studio.vm_config.as_ref().map_or_else(
        || studio.form.keymap.clone(),
        |config| config.keymap.clone(),
    )
}

/// [`Message::SetKeymapMod`] constructors, one per row, so each row's tabs
/// can name its row with a plain function pointer for `enum_tabs`.
fn set_keymap_ctrl(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Ctrl, target)
}

fn set_keymap_alt(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Alt, target)
}

fn set_keymap_super(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Super, target)
}

fn set_keymap_shift(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Shift, target)
}

/// One labelled modifier row: a muted label over its target tabs.
fn keymap_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    label_key: &'static str,
    selected: ModTarget,
    options: &[(ModTarget, &'static str)],
    on: fn(ModTarget) -> Message,
) -> Ui<'a> {
    let labels: Vec<String> = options
        .iter()
        .map(|(_, label_key)| studio.locale.tr(label_key))
        .collect();
    // `enum_tabs` takes a plain fn pointer, but each row's index->target
    // mapping depends on this row's options, so build the tabs directly.
    let mut tabs = shadcn_iced::tabs::tabs(selected, on);
    for ((target, _), label) in options.iter().zip(labels) {
        tabs = tabs.tab(*target, label);
    }
    let tabs: Ui<'_> = tabs.into();
    column![t::muted(theme, studio.locale.tr(label_key)), tabs]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// The guest-side name of one qcode in the live preview.
fn guest_key_name(qcode: &str) -> String {
    match qcode {
        "meta_l" | "meta_r" => String::from("⌘ Cmd"),
        "ctrl" | "ctrl_r" => String::from("Ctrl"),
        "alt" | "alt_r" => String::from("Option"),
        "shift" | "shift_r" => String::from("Shift"),
        "spc" => String::from("Space"),
        "ret" => String::from("Return"),
        "esc" => String::from("Esc"),
        other => other.to_owned(),
    }
}

/// The line under one binding row: the error for a started-but-invalid
/// row, or the literal guest result it would send.
fn binding_row_line(studio: &Studio, host: &str, guest: &str) -> Option<String> {
    if crate::qmp::validate_key_binding(host, guest).is_err() {
        if host.trim().is_empty() && guest.trim().is_empty() {
            return None;
        }
        return Some(studio.locale.tr("settings-keymap-binding-error"));
    }
    match crate::qmp::parse_key_chord_mods(guest, &KeymapConfig::raw()) {
        Ok(keys) => {
            let to = keys
                .iter()
                .map(|key| guest_key_name(key))
                .collect::<Vec<_>>()
                .join("+");
            Some(studio.locale.tr_args(
                "settings-keymap-preview",
                &crate::i18n::make_args([
                    ("from", crate::i18n::str_arg(host)),
                    ("to", crate::i18n::owned_arg(to)),
                ]),
            ))
        }
        Err(_) => Some(studio.locale.tr("settings-keymap-binding-error")),
    }
}

/// One chord text input in a binding row.
fn binding_input<'a>(
    placeholder: String,
    value: &str,
    on_input: impl Fn(String) -> Message + Clone + 'a,
) -> Ui<'a> {
    shadcn_iced::prelude::input(placeholder, value.to_owned())
        .on_input(on_input)
        .width(Length::FillPortion(2))
        .into()
}

/// One binding editor row: host input, arrow, guest input, delete
/// button, plus its preview/error line underneath.
fn binding_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    index: usize,
    host: &str,
    guest: &str,
) -> Ui<'a> {
    let tr = &studio.locale;
    let mut column_items: Vec<Ui<'a>> = vec![
        row![
            binding_input(tr.tr("settings-keymap-binding-host"), host, move |value| {
                Message::EditKeymapBindingHost(index, value)
            },),
            text("→").size(13.0),
            binding_input(
                tr.tr("settings-keymap-binding-guest"),
                guest,
                move |value| Message::EditKeymapBindingGuest(index, value),
            ),
            t::icon_action(
                "x",
                tr.tr("settings-keymap-binding-delete"),
                Some(Message::DeleteKeymapBinding(index)),
            ),
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center)
        ._boxed(),
    ];
    if let Some(line) = binding_row_line(studio, host, guest) {
        column_items.push(t::muted(theme, line));
    }
    column(column_items).spacing(tokens::GAP_XS)._boxed()
}

/// The per-VM bindings editor: exact chord reassignments stored in
/// `vm.toml`, with quick-add chips and an add button.
fn keymap_bindings_section<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let drafts = &studio.form.keymap_binding_drafts;
    let mut items: Vec<Ui<'a>> = vec![t::body(theme, tr.tr("settings-keymap-bindings-vm"))];
    if drafts.is_empty() {
        items.push(t::muted(theme, tr.tr("settings-keymap-bindings-empty-vm")));
    }
    for (index, (host, guest)) in drafts.iter().enumerate() {
        items.push(binding_row(studio, theme, index, host, guest));
    }
    let mut chips: Vec<Ui<'a>> = vec![
        t::secondary(
            tr.tr("settings-keymap-chip-alt-space"),
            Message::AddKeymapBindingPreset("alt+space", "cmd+space"),
        ),
        t::secondary(
            tr.tr("settings-keymap-chip-alt-tab"),
            Message::AddKeymapBindingPreset("alt+tab", "cmd+tab"),
        ),
        t::secondary(
            tr.tr("settings-keymap-binding-add"),
            Message::AddKeymapBinding,
        ),
    ];
    items.push(row(chips.drain(..)).spacing(tokens::GAP_XS).wrap()._boxed());
    column(items).spacing(tokens::GAP_SM)._boxed()
}

/// One preview line: the typed chord and what the current keymap sends
/// for it, through the full resolution pipeline (exact bindings, then
/// the modifier mapping) exactly as the CLI `key` command resolves it
/// — a matching binding visibly changes the result.
fn keymap_preview(studio: &Studio, chord: &str, from: &str) -> String {
    let keymap = shown_keymap(studio);
    let to = match crate::qmp::parse_key_chord(chord, &keymap) {
        Ok(keys) => keys
            .iter()
            .map(|key| guest_key_name(key))
            .collect::<Vec<_>>()
            .join("+"),
        Err(_) => String::from("—"),
    };
    studio.locale.tr_args(
        "settings-keymap-preview",
        &crate::i18n::make_args([
            ("from", crate::i18n::str_arg(from)),
            ("to", crate::i18n::owned_arg(to)),
        ]),
    )
}

/// Every modifier row offers the same uniform target set.
const ALL_TARGETS: [(ModTarget, &str); 5] = [
    (ModTarget::Ctrl, "settings-keymap-target-ctrl"),
    (ModTarget::Alt, "settings-keymap-target-alt"),
    (ModTarget::Meta, "settings-keymap-target-meta"),
    (ModTarget::Shift, "settings-keymap-target-shift"),
    (ModTarget::None, "settings-keymap-target-none"),
];

/// Keyboard shortcuts: the VM's per-modifier keymap for chords sent to
/// the guest (CLI `key` and the guest-setup typer). A preset sets every
/// row; touching one row flips the preset label to Custom.
pub(crate) fn keymap_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let keymap = shown_keymap(studio);
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-keymap-eyebrow"),
        tr.tr("settings-keymap-title"),
        "vm.toml",
        column![
            column![
                t::muted(theme, tr.tr("settings-keymap-preset")),
                enum_tabs(
                    vec![
                        tr.tr("settings-keymap-preset-raw"),
                        tr.tr("settings-keymap-preset-mac"),
                        tr.tr("settings-keymap-preset-custom"),
                    ],
                    if studio.form.keymap_custom_forced {
                        KeymapPreset::Custom
                    } else {
                        keymap.preset()
                    },
                    |index| match index {
                        0 => KeymapPreset::Raw,
                        1 => KeymapPreset::Mac,
                        _ => KeymapPreset::Custom,
                    },
                    Message::SetKeymapPreset,
                ),
            ]
            .spacing(tokens::GAP_XS),
            keymap_row(
                studio,
                theme,
                "settings-keymap-ctrl",
                keymap.ctrl,
                &ALL_TARGETS,
                set_keymap_ctrl,
            ),
            keymap_row(
                studio,
                theme,
                "settings-keymap-alt",
                keymap.alt,
                &ALL_TARGETS,
                set_keymap_alt,
            ),
            keymap_row(
                studio,
                theme,
                "settings-keymap-super",
                keymap.super_key,
                &ALL_TARGETS,
                set_keymap_super,
            ),
            keymap_row(
                studio,
                theme,
                "settings-keymap-shift",
                keymap.shift,
                &ALL_TARGETS,
                set_keymap_shift,
            ),
            t::muted(theme, keymap_preview(studio, "ctrl+c", "Ctrl+C")),
            t::muted(theme, keymap_preview(studio, "alt+space", "Alt+Space")),
            keymap_bindings_section(studio, theme),
            t::muted(theme, tr.tr("settings-keymap-note")),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Ports, GPU selection and the rendered command: the advanced form.
fn ports<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("set-ports-eyebrow"),
        tr.tr("set-ports-title"),
        "settings.toml",
        column![
            field(
                studio.locale.rtl(),
                tr.tr("set-bridge-port"),
                &studio.form.bridge_port,
                crate::constants::DEFAULT_BRIDGE_PORT,
                |value| Message::Edit(Field::BridgePort, value),
            ),
            field(
                studio.locale.rtl(),
                tr.tr("set-qmp-port"),
                &studio.form.qmp_port,
                crate::constants::DEFAULT_QMP_PORT,
                |value| Message::Edit(Field::QmpPort, value),
            ),
            field(
                studio.locale.rtl(),
                tr.tr("set-vulkan-gpu"),
                &studio.gpu.select,
                tr.tr("set-gpu-placeholder"),
                |value| Message::Edit(Field::GpuSelect, value),
            ),
            t::muted(theme, tr.tr("set-ports-note")),
            row![
                t::primary(tr.tr("set-save-settings"), Message::SaveSettings),
                t::secondary(tr.tr("set-render-command"), Message::BuildCommand),
            ]
            .spacing(tokens::GAP_MD)
            .wrap(),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// The fullscreen-hotkey chord field: [`field`]'s labelled-row layout
/// with the input's enabled state wired through `on_input_maybe`, so
/// the chord text is editable exactly where the hotkey toggle above
/// it is (`enabled` is the same predicate). `widgets::field` takes a
/// plain handler and cannot express the disabled state.
fn hotkey_chord_field<'a>(studio: &'a Studio, enabled: bool) -> Ui<'a> {
    let input: Ui<'a> =
        shadcn_iced::prelude::input("Ctrl+Shift+F", &studio.fullscreen_hotkey.chord_draft)
            .on_input_maybe(enabled.then_some(Message::EditFullscreenHotkeyChord))
            .width(Length::Fill)
            .into();
    let label_text = studio.locale.tr("cfg-fullscreen-hotkey");
    if studio.locale.rtl() {
        let label: Ui<'a> = text(label_text).size(13.0).width(Length::Fill)._boxed();
        return column![label, input].spacing(tokens::GAP_XS)._boxed();
    }
    let label: Ui<'a> = text(label_text)
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        ._boxed();
    row![label, input].spacing(tokens::GAP_SM)._boxed()
}

/// Guest display: aspect lock, auto-resolution (with its optional
/// target display), borderless window, plus the editor for the
/// additional shared folders in `vm.toml` ([`vm_editors`]). The
/// clipboard policy has its own card beside this one
/// ([`clipboard_card`]).
pub(crate) fn display_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-display-eyebrow"),
        tr.tr("settings-display-title"),
        "vm.toml",
        column![
            toggle_row_with_note(
                studio,
                theme,
                "cfg-display-lock-aspect",
                studio.form.lock_aspect_ratio,
                Message::ToggleLockAspect,
                crate::ui::screens::setup::configure::lock_aspect_note(
                    &studio.locale,
                    studio.form.lock_aspect_ratio,
                    studio.vm_config.as_ref().map(|config| config.resolution),
                ),
            ),
            t::divider(),
            column![
                row![
                    t::body(theme, tr.tr("cfg-display-count")),
                    crate::ui::screens::setup::configure::displays_tabs(studio.form.displays),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center),
                t::muted(theme, tr.tr("cfg-display-count-note")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-display-auto-res",
                studio.form.auto_resolution,
                Message::ToggleAutoResolution,
                "cfg-display-auto-res-note",
            ),
            column![
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-display-target"),
                    &studio.form.target_display,
                    tr.tr("settings-display-target-placeholder"),
                    |value| Message::Edit(Field::TargetDisplay, value),
                ),
                row![
                    t::secondary(
                        tr.tr("settings-display-target-save"),
                        Message::SaveTargetDisplay,
                    ),
                    t::muted(theme, tr.tr("settings-display-target-note")),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            // Borderless drives the guest window directly, so it
            // stays visible-but-disabled on a native Wayland session
            // (no guest window to address there), like the tray
            // Fullscreen item and the dashboard button.
            toggle_row_with_note_enabled(
                studio,
                theme,
                "cfg-display-borderless",
                studio.form.borderless,
                crate::tray::fullscreen_guest_window_supported(),
                Message::ToggleBorderless,
                tr.tr("cfg-display-borderless-note"),
            ),
            t::divider(),
            toggle_row_with_note_enabled(
                studio,
                theme,
                "cfg-display-host-drop",
                studio.form.drop_to_guest,
                host_drop_supported(studio),
                Message::ToggleDropToGuest,
                host_drop_note(studio),
            ),
            t::divider(),
            toggle_row_with_note_enabled(
                studio,
                theme,
                "cfg-display-ime-bridge",
                studio.form.ime_bridge,
                ime_bridge_supported(),
                Message::ToggleImeBridge,
                ime_bridge_note(studio),
            ),
            t::divider(),
            column![
                toggle_row_with_note_enabled(
                    studio,
                    theme,
                    "cfg-fullscreen-hotkey",
                    studio.fullscreen_hotkey.enabled,
                    fullscreen_hotkey_supported(),
                    Message::SetFullscreenHotkeyEnabled,
                    fullscreen_hotkey_note(studio),
                ),
                // The chord field follows the toggle's own enabled
                // predicate: where the hotkey service cannot run,
                // the chord text is not editable either (a portable
                // folder carried over from Windows kept it looking
                // editable on Linux while the switch was dead).
                hotkey_chord_field(studio, fullscreen_hotkey_supported()),
                format::maybe(
                    studio
                        .fullscreen_hotkey
                        .invalid
                        .then(|| t::muted(theme, tr.tr("cfg-fullscreen-hotkey-invalid")))
                ),
            ]
            .spacing(tokens::GAP_SM)
            ._boxed(),
            t::divider(),
            vm_editors::shared_folders_section(studio, theme),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Clipboard sync policy: master switch, direction and per-kind toggles.
/// Every control saves the whole policy into `vm.toml` at once (and
/// retunes the running bridge) through the savers in `form.rs`; the
/// wizard mirrors the master switch and kind toggles (see
/// `setup::configure`), the direction tabs live here.
pub(crate) fn clipboard_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let policy = studio.form.clipboard;
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-clipboard-eyebrow"),
        tr.tr("settings-clipboard-title"),
        "vm.toml",
        column![
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-enabled",
                policy.enabled,
                Message::SetClipboardEnabled,
                "cfg-clipboard-enabled-note",
            ),
            t::divider(),
            column![
                t::muted(theme, tr.tr("cfg-clipboard-direction")),
                enum_tabs(
                    vec![
                        tr.tr("cfg-clipboard-direction-bidirectional"),
                        tr.tr("cfg-clipboard-direction-host-to-guest"),
                        tr.tr("cfg-clipboard-direction-guest-to-host"),
                    ],
                    policy.direction,
                    |index| match index {
                        0 => reims_core::prelude::ClipboardDirection::Bidirectional,
                        1 => reims_core::prelude::ClipboardDirection::HostToGuest,
                        _ => reims_core::prelude::ClipboardDirection::GuestToHost,
                    },
                    Message::SetClipboardDirection,
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-text",
                policy.sync_text,
                Message::ToggleClipboardSyncText,
                "cfg-clipboard-text-note",
            ),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-files",
                policy.sync_files,
                Message::ToggleClipboardSyncFiles,
                "cfg-clipboard-files-note",
            ),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-images",
                policy.sync_images,
                Message::ToggleClipboardSyncImages,
                "cfg-clipboard-images-note",
            ),
            t::divider(),
            column![
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-clipboard-limit-text"),
                    &studio.form.clipboard_limit_text_mib,
                    mib_placeholder(reims_core::contracts::DEFAULT_CLIPBOARD_TEXT_BYTES),
                    |value| Message::Edit(Field::ClipboardLimitText, value),
                ),
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-clipboard-limit-image"),
                    &studio.form.clipboard_limit_image_mib,
                    mib_placeholder(reims_core::contracts::DEFAULT_CLIPBOARD_IMAGE_BYTES),
                    |value| Message::Edit(Field::ClipboardLimitImage, value),
                ),
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-clipboard-limit-files"),
                    &studio.form.clipboard_limit_files_mib,
                    mib_placeholder(reims_core::contracts::DEFAULT_CLIPBOARD_FILES_BYTES),
                    |value| Message::Edit(Field::ClipboardLimitFiles, value),
                ),
                t::muted(theme, clipboard_limits_note(studio)),
                t::secondary(
                    tr.tr("settings-clipboard-limits-save"),
                    Message::SaveClipboardLimits,
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// A byte count from the clipboard contract shown in whole MiB (the
/// card's input unit).
fn mib_placeholder(bytes: usize) -> String {
    (bytes / (1024 * 1024)).to_string()
}

/// The clipboard-limits note, with the accepted maxima read from the
/// contract ranges (MiB) so the card never duplicates the numbers the
/// stored policy validates against.
fn clipboard_limits_note(studio: &Studio) -> String {
    const MIB: u64 = 1024 * 1024;
    studio.locale.tr_args(
        "settings-clipboard-limits-max",
        &crate::i18n::make_args([
            (
                "text",
                crate::i18n::num_arg(reims_core::contracts::CLIPBOARD_TEXT_BYTES_RANGE.end() / MIB),
            ),
            (
                "image",
                crate::i18n::num_arg(
                    reims_core::contracts::CLIPBOARD_IMAGE_BYTES_RANGE.end() / MIB,
                ),
            ),
            (
                "files",
                crate::i18n::num_arg(
                    reims_core::contracts::CLIPBOARD_FILES_BYTES_RANGE.end() / MIB,
                ),
            ),
        ]),
    )
}

/// One option of the graphics selector: its mode, label key and
/// whether the user may pick it here.
///
/// `Lavapipe` is deliberately not selectable: it has no `reims-ctl
/// --graphics` value ([`GraphicsMode::ctl_value`] is `None` — a
/// launcher-side diagnostic render for the adapter's `--check`
/// path), and the `reims-ctl start` env does not force
/// `VK_LOADER_DRIVERS_SELECT=lavapipe`, so a VM saved with it starts
/// on the engine's default device regardless. Offering it as a
/// choice would promise a mode the engine never receives. It still
/// gets a (disabled) tab so a saved `graphics = "lavapipe"` reads
/// as lavapipe instead of being masked as the accelerated mode;
/// picking either enabled tab moves the saved mode there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GraphicsOption {
    mode: GraphicsMode,
    label_key: &'static str,
    selectable: bool,
}

/// The graphics selector's options in tab order: the two modes the
/// engine accepts end to end, then lavapipe as a disabled
/// current-value indicator.
const GRAPHICS_OPTIONS: [GraphicsOption; 3] = [
    GraphicsOption {
        mode: GraphicsMode::Reims,
        label_key: "settings-vm-graphics-reims",
        selectable: true,
    },
    GraphicsOption {
        mode: GraphicsMode::SvgaSafe,
        label_key: "settings-vm-graphics-svga",
        selectable: true,
    },
    GraphicsOption {
        mode: GraphicsMode::Lavapipe,
        label_key: "settings-vm-graphics-lavapipe",
        selectable: false,
    },
];

/// The value the selector highlights: the saved mode verbatim —
/// including lavapipe, never masked as another mode's tab.
fn graphics_selector_value(current: GraphicsMode) -> GraphicsMode {
    current
}

/// The VM's sizing and devices: RAM/vCPUs, disk controller, graphics,
/// resolution, audio, automatic guest setup, verbose boot, MAC
/// address and USB passthrough. Every control saves
/// into `vm.toml` at once (the savers in `form.rs`) and applies at the
/// next start, where the stale-registration check re-registers what
/// changed; until a VM exists the same form values ride creation.
pub(crate) fn vm_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut resolution_select =
        shadcn_iced::select::select(Some(studio.form.resolution.clone()), |value| {
            Message::SetVmResolution(value)
        })
        .placeholder(tr.tr("cfg-resolution-placeholder"))
        .label(tr.tr("settings-vm-resolution"));
    for width in crate::ui::screens::setup::configure::RESOLUTIONS {
        resolution_select = resolution_select.option(String::from(width), (*width).to_owned());
    }
    // Built directly (not via `enum_tabs`) so the lavapipe tab can
    // be disabled: selectable modes are pressable tabs, lavapipe is
    // a visible-but-unpickable current-value indicator (see
    // `GRAPHICS_OPTIONS`).
    let mut graphics_tabs = shadcn_iced::tabs::tabs(
        graphics_selector_value(studio.form.graphics),
        Message::SetVmGraphics,
    );
    for option in GRAPHICS_OPTIONS {
        graphics_tabs = if option.selectable {
            graphics_tabs.tab(option.mode, tr.tr(option.label_key))
        } else {
            graphics_tabs.disabled_tab(option.mode, tr.tr(option.label_key))
        };
    }
    let graphics_selector: Ui<'a> = graphics_tabs.into();
    let disk_cache_windows_note =
        disk_cache_windows_warning(win32_native_aio_supported(studio), cfg!(windows))
            .then(|| tr.tr("settings-vm-disk-cache-windows"));
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-vm-eyebrow"),
        tr.tr("settings-vm-title"),
        "vm.toml",
        column![
            field(
                studio.locale.rtl(),
                tr.tr("settings-vm-ram"),
                &studio.form.ram,
                "8192",
                |value| Message::Edit(Field::Ram, value),
            ),
            field(
                studio.locale.rtl(),
                tr.tr("settings-vm-vcpus"),
                &studio.form.vcpus,
                "4",
                |value| Message::Edit(Field::Vcpus, value),
            ),
            t::secondary(tr.tr("settings-vm-save-sizing"), Message::SaveVmSizing),
            t::divider(),
            column![
                t::muted(theme, tr.tr("settings-vm-disk-controller")),
                enum_tabs(
                    vec![
                        tr.tr("cfg-disk-controller-nvme"),
                        tr.tr("cfg-disk-controller-ahci"),
                    ],
                    studio.form.disk_bus,
                    |index| match index {
                        0 => DiskBus::Nvme,
                        _ => DiskBus::SataLegacy,
                    },
                    Message::SetVmDiskBus,
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            column![
                t::muted(theme, tr.tr("settings-vm-disk-cache")),
                enum_tabs(
                    vec![
                        tr.tr("cfg-disk-cache-default"),
                        tr.tr("cfg-disk-cache-writeback"),
                        tr.tr("cfg-disk-cache-none"),
                        tr.tr("cfg-disk-cache-unsafe"),
                    ],
                    studio.form.disk_cache,
                    |index| match index {
                        0 => DiskCache::Default,
                        1 => DiskCache::Writeback,
                        2 => DiskCache::None,
                        _ => DiskCache::Unsafe,
                    },
                    Message::SetVmDiskCache,
                ),
                t::muted(theme, tr.tr("cfg-disk-cache-note")),
                format::maybe(
                    disk_cache_windows_note
                        .as_ref()
                        .map(|text| t::muted(theme, text.clone()))
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            column![
                t::muted(theme, tr.tr("settings-vm-graphics")),
                graphics_selector,
                t::muted(theme, tr.tr("settings-vm-graphics-lavapipe-note")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            Ui::from(resolution_select),
            toggle_row(
                studio,
                theme,
                "settings-vm-audio",
                studio.form.audio,
                Message::ToggleVmAudio,
                "settings-vm-audio-note",
            ),
            toggle_row(
                studio,
                theme,
                "cfg-auto-tools",
                studio.form.auto_guest_setup,
                Message::ToggleAutoGuestSetup,
                "settings-vm-auto-setup-note",
            ),
            toggle_row(
                studio,
                theme,
                "settings-vm-verbose",
                studio.form.verbose,
                Message::ToggleVmVerbose,
                "settings-vm-verbose-note",
            ),
            column![
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-vm-mac"),
                    &studio.form.mac,
                    "52:54:00:11:22:33",
                    |value| Message::Edit(Field::Mac, value),
                ),
                row![
                    t::secondary(tr.tr("settings-vm-save-mac"), Message::SaveVmMac),
                    t::muted(theme, tr.tr("settings-vm-mac-note")),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            vm_editors::usb_devices_section(studio, theme),
            t::muted(theme, tr.tr("settings-vm-next-start")),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Rare actions, kept together and away from the primary controls.
fn maintenance<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut actions = vec![
        t::secondary(tr.tr("set-rerun-setup"), Message::RerunSetup),
        t::secondary(
            tr.tr("about-open-folder"),
            Message::OpenPath(studio.portable_root.display().to_string()),
        ),
    ];
    // The arm64 button is always visible (parking it on Linux hid
    // the feature entirely elsewhere): off Linux it renders
    // disabled with the needs-host note — the handler's own refusal
    // names the same requirement.
    actions.push(t::secondary_enabled(
        tr.tr("set-create-arm"),
        cfg!(target_os = "linux").then_some(Message::CreateArmVm),
    ));
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("set-maint-eyebrow"),
        tr.tr("set-maint-title"),
        tr.tr("set-maint-meta"),
        column![
            t::muted(theme, tr.tr("set-maint-body")),
            row(actions).spacing(tokens::GAP_SM).wrap(),
            format::maybe(
                (!cfg!(target_os = "linux")).then(|| t::muted(theme, tr.tr("act-arm-needs-host")))
            ),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Number of VM folders for the data-folder card's summary line:
/// the cached inventory scan's entry count — the same value the
/// Machines rail badge shows, refreshed when the scan lands —
/// never a directory listing per render. Zero until the first
/// scan completes.
fn vm_folder_count(studio: &Studio) -> usize {
    studio.vms.list.ready().map_or(0, |entries| entries.len())
}

/// Data folder: where the portable root lives, how many VM folders
/// it holds, and the move to a new folder (destination field plus
/// picker, optional delete-old behind its confirmation, progress
/// while copying, and the done panel afterwards). The total size
/// is deliberately not walked here — rendering must stay cheap;
/// `data migrate --check` reports sizes on demand.
fn data_folder_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let state = &studio.data_migrate;
    let running = state.running;
    let copied = state.copied.load(std::sync::atomic::Ordering::Relaxed);
    let total = state.total.load(std::sync::atomic::Ordering::Relaxed);
    let confirm_row: Ui<'a> = if state.delete_old_confirm {
        column![
            t::muted(theme, tr.tr("set-data-delete-old-confirm")),
            row![
                t::secondary(
                    tr.tr("set-data-delete-old-no"),
                    Message::CancelDeleteOldData
                ),
                t::primary(
                    tr.tr("set-data-delete-old-yes"),
                    Message::ConfirmDeleteOldData
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else {
        crate::ui::widgets::placeholder()
    };
    let progress_row: Ui<'a> = if running {
        column![
            t::muted(
                theme,
                tr.tr_args(
                    "set-data-running",
                    &crate::i18n::make_args([
                        ("done", crate::i18n::owned_arg(format::bytes(copied))),
                        ("total", crate::i18n::owned_arg(format::bytes(total))),
                    ]),
                ),
            ),
            row![t::secondary(
                tr.tr("set-data-cancel"),
                Message::CancelDataMigration
            )]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else {
        crate::ui::widgets::placeholder()
    };
    let done_panel: Ui<'a> = match (&state.report, &state.done_dst) {
        (Some(report), Some(dst)) => {
            let mut lines: Vec<Ui<'a>> = vec![t::body(
                theme,
                tr.tr_args(
                    "set-data-done",
                    &crate::i18n::make_args([(
                        "path",
                        crate::i18n::owned_arg(dst.display().to_string()),
                    )]),
                ),
            )];
            if report.old_root_cleaned {
                lines.push(t::muted(theme, tr.tr("set-data-done-cleaned")));
            }
            if !report.warnings.is_empty() {
                lines.push(t::muted(
                    theme,
                    tr.tr_args(
                        "set-data-done-warnings",
                        &crate::i18n::make_args([(
                            "count",
                            crate::i18n::num_arg(
                                u64::try_from(report.warnings.len()).unwrap_or(u64::MAX),
                            ),
                        )]),
                    ),
                ));
            }
            column(lines).spacing(tokens::GAP_XS)._boxed()
        }
        _ => match &state.error {
            Some(error) => t::muted(theme, error.clone()),
            None => crate::ui::widgets::placeholder(),
        },
    };
    t::card_headed(
        tr.rtl(),
        tr.tr("set-data-eyebrow"),
        tr.tr("set-data-title"),
        tr.tr("set-data-meta"),
        column![
            t::body(
                theme,
                tr.tr_args(
                    "set-data-current",
                    &crate::i18n::make_args([(
                        "path",
                        crate::i18n::owned_arg(studio.portable_root.display().to_string()),
                    )]),
                ),
            ),
            t::muted(
                theme,
                tr.tr_args(
                    "set-data-vms",
                    &crate::i18n::make_args([(
                        "count",
                        crate::i18n::num_arg(
                            u64::try_from(vm_folder_count(studio)).unwrap_or(u64::MAX),
                        ),
                    )]),
                ),
            ),
            t::muted(theme, tr.tr("set-data-note")),
            t::divider(),
            field(
                tr.rtl(),
                tr.tr("set-data-dest-label"),
                &state.dest_text,
                tr.tr("set-data-dest-placeholder"),
                Message::DataDestEdited,
            ),
            row![
                t::primary_enabled(
                    tr.tr("set-data-move"),
                    (!running).then_some(Message::StartDataMigration),
                ),
                t::secondary_enabled(
                    tr.tr("set-data-browse"),
                    (!running).then_some(Message::PickDataDest),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
            progress_row,
            toggle_row_with_note_enabled(
                studio,
                theme,
                "set-data-delete-old",
                state.delete_old,
                !running,
                |on| {
                    if on {
                        Message::AskDeleteOldData
                    } else {
                        Message::ToggleDeleteOldData(false)
                    }
                },
                tr.tr("set-data-delete-old-note"),
            ),
            confirm_row,
            done_panel,
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Human-readable age of the last completed Doctor run.
fn ago(instant: Option<Instant>, tr: &crate::i18n::Translator) -> String {
    let Some(instant) = instant else {
        return tr.format("ago-not-run");
    };
    let seconds = instant.elapsed().as_secs();
    let num = |key: &str, value: u64| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                "n",
                crate::i18n::num_arg(value),
            )])),
        )
    };
    if seconds < 60 {
        tr.format("snap-age-just-now")
    } else if seconds < 3600 {
        num("snap-age-min", seconds / 60)
    } else {
        num("snap-age-hours", seconds / 3600)
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::settings::ago;
    use crate::ui::screens::settings::{GRAPHICS_OPTIONS, GraphicsOption, graphics_selector_value};
    use reims_core::prelude::GraphicsMode;
    use reims_platform::Level;
    use std::time::Instant;

    #[test]
    fn disk_cache_windows_warning_fires_only_on_windows_without_native_aio() {
        use crate::ui::screens::settings::disk_cache_windows_warning;

        assert!(disk_cache_windows_warning(false, true));
        assert!(!disk_cache_windows_warning(true, true));
        assert!(!disk_cache_windows_warning(false, false));
        assert!(!disk_cache_windows_warning(true, false));
    }

    #[test]
    fn ages_are_readable_and_never_negative() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(ago(None, &tr), "not run yet");
        assert_eq!(ago(Some(Instant::now()), &tr), "just now");
        assert_eq!(
            ago(
                Some(Instant::now() - std::time::Duration::from_secs(125)),
                &tr
            ),
            "2 min ago"
        );
        assert_eq!(
            ago(
                Some(Instant::now() - std::time::Duration::from_secs(7_300)),
                &tr
            ),
            "2 h ago"
        );
    }

    #[test]
    fn finding_levels_are_counted_once() {
        let report = reims_platform::PreflightReport {
            findings: vec![reims_platform::Finding {
                code: "gpu",
                level: Level::Warning,
                variant: "",
                params: Vec::new(),
                message: String::from("warning"),
            }],
            disable_video_decode: false,
            allow_wgpu: true,
            gpu_selection: reims_platform::GpuSelection::Default,
        };
        let (blockers, warnings, passed) = report.counts();
        assert_eq!((blockers, warnings, passed), (0, 1, 0));
    }

    #[test]
    fn graphics_selector_never_masks_lavapipe_as_reims() {
        // The highlighted value is the saved mode verbatim: a saved
        // lavapipe highlights the lavapipe tab, not Reims.
        for mode in [
            GraphicsMode::Reims,
            GraphicsMode::SvgaSafe,
            GraphicsMode::Lavapipe,
        ] {
            assert_eq!(graphics_selector_value(mode), mode, "{mode:?}");
        }
    }

    #[test]
    fn graphics_options_offer_only_the_modes_the_engine_accepts() {
        let modes: Vec<GraphicsMode> = GRAPHICS_OPTIONS
            .iter()
            .map(|option: &GraphicsOption| option.mode)
            .collect();
        assert_eq!(
            modes,
            vec![
                GraphicsMode::Reims,
                GraphicsMode::SvgaSafe,
                GraphicsMode::Lavapipe
            ]
        );
        // Exactly the two modes with a `reims-ctl --graphics` value
        // are selectable; lavapipe (no ctl value) is indicator-only.
        let selectable: Vec<GraphicsMode> = GRAPHICS_OPTIONS
            .iter()
            .filter(|option| option.selectable)
            .map(|option| option.mode)
            .collect();
        assert_eq!(
            selectable,
            vec![GraphicsMode::Reims, GraphicsMode::SvgaSafe]
        );
        for option in &GRAPHICS_OPTIONS {
            assert_eq!(
                option.selectable,
                option.mode.ctl_value().is_some(),
                "{:?} selectable iff the engine accepts it end to end",
                option.mode
            );
        }
    }
}
