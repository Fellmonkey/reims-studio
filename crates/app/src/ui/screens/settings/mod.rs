//! Settings screen: appearance, host health, engine summary, ports and upkeep.
//! Per-VM settings (sizing/devices, display, clipboard, keymap) live on the
//! active VM's card on the Machines page; the renderers stay here and are
//! reused from `screens::vms`.
//!
//! Engine browsing moved to its own page and the Doctor card is explicit: it
//! shows when the background check last ran, what it found and one primary
//! button to run it again. Maintenance actions live at the bottom instead of
//! competing with the primary controls.
//!
//! The cards are split by family into submodules: `appearance` (theme and
//! color pickers), `keymap` (the keymap editor), `vm_cards` (the per-VM
//! display, clipboard and machine cards reused by `screens::vms`),
//! `data_folder` (the upkeep cards: ports, maintenance and the data-folder
//! migration) and `host_integration` (recorded host-side changes and cleanup).

use iced::advanced::Widget as _;
use std::time::Instant;

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::widgets::{masonry, wide};
use crate::ui::{format, tokens};
use crate::{Message, Stage, Studio, catalog, selected};
use reims_core::prelude::Channel;

mod appearance;
mod data_folder;
mod host_integration;
mod keymap;
mod shortcuts;
mod stream;
mod vm_cards;
mod vm_editors;

#[cfg(test)]
mod tests;

pub(crate) use keymap::keymap_card;
pub(crate) use shortcuts::shortcuts_overlay;
pub(crate) use vm_cards::{clipboard_card, display_card, vm_card};

/// Renders the settings screen.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    t::scroll_box_dir(
        studio.locale.rtl(),
        column![masonry(
            wide(studio),
            studio.locale.rtl(),
            vec![
                (14.0, appearance::appearance(studio, theme)),
                (6.0, shell_card(studio, theme)),
                (5.0, engine_summary(studio, theme)),
                (12.0, host_checks(studio, theme)),
                (8.0, host_tuning(studio, theme)),
                (10.0, stream::stream_card(studio, theme)),
                (9.0, stream::power_card(studio, theme)),
                (9.0, shortcuts::shortcuts_card(studio, theme)),
                (9.0, data_folder::ports(studio, theme)),
                (4.0, data_folder::maintenance(studio, theme)),
                (7.0, data_folder::data_folder_card(studio, theme)),
                (7.0, host_integration::host_integration_card(studio, theme)),
            ],
        ),]
        .spacing(tokens::GAP_LG)
        .width(Length::Fill),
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

/// Whether the active engine bundle advertises host drag-in: the toggle
/// stays visible but disabled (with the unsupported note) on engines that
/// cannot run live host drags. Read from the bundle manifest at render, like
/// the suspend capability read at boot.
fn drag_in_supported(studio: &Studio) -> bool {
    studio.engine_id().is_some_and(|engine_id| {
        crate::ui::engine_cache::has_capability(&studio.portable_root, engine_id, "host-drop")
    })
}

/// The drag-in row's note: the plain explanation plus, on an engine
/// without the capability, the unsupported sentence.
fn drag_in_note(studio: &Studio) -> String {
    let mut note = studio.locale.tr("cfg-display-host-drop-note");
    if !drag_in_supported(studio) {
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
/// support: without it, a non-default disk cache on Windows has
/// no engine path to honor it.
fn win32_native_aio_supported(studio: &Studio) -> bool {
    studio.engine_id().is_some_and(|engine_id| {
        crate::ui::engine_cache::has_capability(
            &studio.portable_root,
            engine_id,
            "win32-native-aio",
        )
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

/// One line about the active build; the full browser lives on the Engine page.
fn engine_summary<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let line = selected(studio).map_or_else(
        || tr.tr("set-engine-none-line"),
        |engine| catalog::line(engine, &tr.translator),
    );
    let active = selected(studio).is_some_and(|engine| {
        crate::ui::engine_cache::is_installed(&studio.portable_root, &engine.engine_id)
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
                t::muted_inline(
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
            row![
                t::primary_enabled(
                    tr.tr(if studio.doctor.busy {
                        "set-checking"
                    } else {
                        "set-run-checks"
                    }),
                    (!studio.doctor.busy).then_some(Message::RunDoctor),
                ),
                t::muted_inline(theme, tr.tr("set-blockers-note")),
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
                t::muted_inline(theme, tr.tr("set-fix-all-note")),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        );
    }
    for (index, fix) in studio.doctor.fixes.iter().enumerate() {
        if index > 0 || quick_pending > 1 {
            fix_items.push(t::divider());
        }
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
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center),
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
