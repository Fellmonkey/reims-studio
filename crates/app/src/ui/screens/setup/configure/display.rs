//! Display and clipboard presets, also used by the Settings VM card.

use super::display_row;
use crate::state::LocaleState;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};
use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, row};
use reims_core::contracts::Resolution;
use reims_core::prelude::{SHAPE_STEP_MAX, nearest_shape, reduced_ratio, shape_step};

/// Standard guest resolutions, newest first in display order. Shared by
/// the Configure picker and the Settings VM card's resolution picker.
pub(crate) const RESOLUTIONS: [&str; 5] = [
    "3840x2160",
    "2560x1440",
    "1920x1080",
    "1366x768",
    "1280x720",
];

pub(super) const DEFAULT_RESOLUTION: &str = "1920x1080";

/// Display and clipboard preferences, saved into `vm.toml` with the VM.
/// A fresh install starts with aspect lock, auto-resolution and clipboard
/// file sync on (the helpful trio); borderless stays off. Each row carries
/// an info icon whose tooltip says what the option does and when it helps.
pub(super) fn display_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    column![
        display_row(
            row![
                t::body(theme, tr.tr("cfg-display-count")),
                displays_tabs(studio.form.displays),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
            tr.tr("cfg-display-count-note"),
        ),
        display_row(
            checkbox(studio.form.lock_aspect_ratio)
                .label(tr.tr("cfg-display-lock-aspect"))
                .on_toggle(Message::ToggleLockAspect)
                ._boxed(),
            lock_aspect_note(
                tr,
                studio.form.lock_aspect_ratio,
                parse_resolution(&studio.form.resolution),
            ),
        ),
        display_row(
            checkbox(studio.form.auto_resolution)
                .label(tr.tr("cfg-display-auto-res"))
                .on_toggle(Message::ToggleAutoResolution)
                ._boxed(),
            tr.tr("cfg-display-auto-res-note"),
        ),
        display_row(
            checkbox(studio.form.borderless)
                .label(tr.tr("cfg-display-borderless"))
                .on_toggle(Message::ToggleBorderless)
                ._boxed(),
            tr.tr("cfg-display-borderless-note"),
        ),
        // Clipboard policy, compact: master switch and per-kind toggles.
        // The direction tabs live in Settings (the wizard has no room
        // for a second tab row beside the display count).
        display_row(
            checkbox(studio.form.clipboard.enabled)
                .label(tr.tr("cfg-clipboard-enabled"))
                .on_toggle(Message::SetClipboardEnabled)
                ._boxed(),
            tr.tr("cfg-clipboard-enabled-note"),
        ),
        display_row(
            checkbox(studio.form.clipboard.sync_text)
                .label(tr.tr("cfg-clipboard-text"))
                .on_toggle(Message::ToggleClipboardSyncText)
                ._boxed(),
            tr.tr("cfg-clipboard-text-note"),
        ),
        display_row(
            checkbox(studio.form.clipboard.sync_files)
                .label(tr.tr("cfg-clipboard-files"))
                .on_toggle(Message::ToggleClipboardSyncFiles)
                ._boxed(),
            tr.tr("cfg-clipboard-files-note"),
        ),
        display_row(
            checkbox(studio.form.clipboard.sync_images)
                .label(tr.tr("cfg-clipboard-images"))
                .on_toggle(Message::ToggleClipboardSyncImages)
                ._boxed(),
            tr.tr("cfg-clipboard-images-note"),
        ),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed()
}

/// The display-count tabs (1 to 4), shared by the Configure step and
/// the Settings display card: a pick is a [`Message::SetDisplays`], which
/// persists into `vm.toml` when a VM already exists and otherwise rides
/// the creation job. Every display uses the one stored resolution for
/// now (see the `cfg-display-count-note` copy beside each picker).
pub(crate) fn displays_tabs<'a>(displays: u32) -> Ui<'a> {
    widgets::enum_tabs(
        vec![
            String::from("1"),
            String::from("2"),
            String::from("3"),
            String::from("4"),
        ],
        displays,
        |index| match index {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => 4,
        },
        Message::SetDisplays,
    )
}

/// The aspect-lock row's note: the shared explanation, plus — while the
/// lock is on for a resolution whose shape step exceeds the engine's
/// bound and so registers as a plain size — the nearest shape that
/// works, so the fallback is visible where the setting is chosen. The
/// resolution is the caller's to name (the wizard's picker value on the
/// Configure step, the saved config in Settings).
pub(crate) fn lock_aspect_note(
    locale: &LocaleState,
    lock_aspect_ratio: bool,
    resolution: Option<Resolution>,
) -> String {
    let base = locale.tr("cfg-display-lock-aspect-note");
    let Some(resolution) = resolution else {
        return base;
    };
    if !lock_aspect_ratio {
        return base;
    }
    let (a, b) = reduced_ratio(resolution.width, resolution.height);
    let (step_w, step_h) = shape_step(a, b);
    if a > 0 && b > 0 && step_w <= SHAPE_STEP_MAX && step_h <= SHAPE_STEP_MAX {
        return base;
    }
    let (p, q) = nearest_shape(a, b);
    format!(
        "{base} {}",
        locale.tr_args(
            "cfg-display-lock-aspect-fallback",
            &crate::i18n::make_args([("shape", crate::i18n::owned_arg(format!("{p}:{q}")))]),
        )
    )
}

/// Parses a `WIDTHxHEIGHT` form value; `None` for anything else (the
/// note then stays the plain explanation).
fn parse_resolution(value: &str) -> Option<Resolution> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    Some(Resolution {
        width: width.trim().parse().ok()?,
        height: height.trim().parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_RESOLUTION, RESOLUTIONS};

    #[test]
    fn default_resolution_is_a_standard_one() {
        assert!(RESOLUTIONS.contains(&DEFAULT_RESOLUTION));
    }
}
