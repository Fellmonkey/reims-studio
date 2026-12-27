//! Settings cards for the Stream display profile: App windows defaults and
//! the idle power policy. Every control saves into `vm.toml` at once through
//! the savers in `vm/settings.rs`; validation refuses without writing.

use iced::advanced::Widget as _;
use iced::widget::{column, row};
use iced::{Length, Theme};
use reims_core::prelude::{
    DefaultViewMode, Resolution, effective_headless_max_res, effective_power_config,
};

use crate::i18n::{make_args, num_arg, str_arg};
use crate::state::{restart_hint_needed, running_profile};
use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use crate::ui::widgets::enum_tabs;
use crate::{Message, Studio};

use super::{toggle_row, toggle_row_with_note_enabled};

/// Maximum headless resolution choices offered in Settings (the contract
/// caps the guest display at 5120 × 2160).
pub(crate) const HEADLESS_RES_OPTIONS: [Resolution; 5] = [
    Resolution {
        width: 1280,
        height: 720,
    },
    Resolution {
        width: 1600,
        height: 900,
    },
    Resolution {
        width: 1920,
        height: 1080,
    },
    Resolution {
        width: 2560,
        height: 1440,
    },
    Resolution {
        width: 3840,
        height: 2160,
    },
];

/// Idle pause delay choices in minutes.
pub(crate) const POWER_DELAY_MINUTES: [u32; 5] = [1, 5, 10, 30, 60];

/// Card for the App windows defaults: preferred view at start and maximum
/// headless resolution, plus the engine capability line.
pub(super) fn stream_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let Some(config) = &studio.vm_config else {
        return t::card_headed(
            rtl,
            tr.tr("set-stream-eyebrow"),
            tr.tr("set-stream-title"),
            "vm.toml",
            t::muted(theme, tr.tr("set-stream-no-vm")),
        );
    };
    let preferred = config.default_view_mode;
    let running = running_profile(
        studio.vm.launched,
        studio.stream.is_active_for(&studio.vm.name),
    );
    let running_hint = restart_hint_needed(running, preferred).then(|| {
        let mut items = vec![
            t::muted_inline(theme, tr.tr("view-preferred-note-running")),
            t::secondary(
                tr.tr("view-preferred-restart-now"),
                Message::AskViewSwitchRestart(preferred),
            ),
        ];
        if rtl {
            items.reverse();
        }
        row(items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed()
    });
    let view_tabs = enum_tabs(
        vec![
            tr.tr("view-preferred-window"),
            tr.tr("view-preferred-app-windows"),
            tr.tr("view-preferred-mac-mode"),
        ],
        preferred,
        |index| match index {
            0 => DefaultViewMode::Window,
            1 => DefaultViewMode::AppWindows,
            _ => DefaultViewMode::MacMode,
        },
        Message::SetVmDefaultViewMode,
    );
    let headless = effective_headless_max_res(config);
    let mut options = HEADLESS_RES_OPTIONS.to_vec();
    if !options.contains(&headless) {
        options.push(headless);
    }
    let mut headless_select =
        shadcn_iced::select::select(Some(headless.to_string()), Message::SetVmHeadlessRes);
    for option in options {
        let label = tr.tr_args(
            "set-stream-headless-res-option",
            &make_args([
                ("width", num_arg(u64::from(option.width))),
                ("height", num_arg(u64::from(option.height))),
            ]),
        );
        headless_select = headless_select.option(option.to_string(), label);
    }
    let headless_select: Ui<'a> = headless_select.into();
    let supported = crate::ui::engine_supports(studio, "window-stream");
    let capability_state = tr.tr(if supported {
        "stream-capability-supported"
    } else {
        "stream-capability-absent"
    });
    let capability_row = row![
        t::muted_inline(
            theme,
            tr.tr_args(
                "set-stream-capability",
                &make_args([("state", str_arg(&capability_state))]),
            ),
        ),
        t::badge(
            capability_state,
            if supported {
                Tone::Success
            } else {
                Tone::Warning
            }
        ),
    ]
    .spacing(tokens::GAP_SM)
    .align_y(iced::Alignment::Center)
    .wrap()
    ._boxed();
    let helper_on = config.pkg_helper;
    let helper_status = row![
        toggle_row(
            studio,
            theme,
            "set-stream-pkg-helper",
            helper_on,
            Message::SetVmPkgHelper,
            "set-stream-pkg-helper-note",
        ),
        t::badge(
            tr.tr(if helper_on {
                "set-stream-pkg-helper-status-on"
            } else {
                "set-stream-pkg-helper-status-off"
            }),
            if helper_on { Tone::Success } else { Tone::Info },
        ),
    ]
    .spacing(tokens::GAP_SM)
    .align_y(iced::Alignment::Start)
    .wrap()
    ._boxed();
    t::card_headed(
        rtl,
        tr.tr("set-stream-eyebrow"),
        tr.tr("set-stream-title"),
        "vm.toml",
        column![
            column![
                t::muted(theme, tr.tr("view-preferred-label")),
                view_tabs,
                format::maybe(running_hint),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            column![
                t::muted(theme, tr.tr("set-stream-headless-res")),
                headless_select,
                t::muted(theme, tr.tr("set-stream-headless-res-note")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            capability_row,
            t::divider(),
            helper_status,
        ]
        .spacing(tokens::GAP_MD)
        .width(Length::Fill)
        ._boxed(),
    )
}

/// Card for the idle power policy (`[power]` in `vm.toml`): pause when idle,
/// the idle delay and the always-on wake-on-input explanation.
pub(super) fn power_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let Some(config) = &studio.vm_config else {
        return t::card_headed(
            rtl,
            tr.tr("set-power-eyebrow"),
            tr.tr("set-power-title"),
            "vm.toml",
            t::muted(theme, tr.tr("set-stream-no-vm")),
        );
    };
    let power = effective_power_config(config);
    let delay_minutes = (power.idle_pause_delay_secs / 60).max(1);
    let mut delay_options = POWER_DELAY_MINUTES.to_vec();
    if !delay_options.contains(&delay_minutes) {
        delay_options.push(delay_minutes);
    }
    let mut delay_select =
        shadcn_iced::select::select(Some(delay_minutes.to_string()), |value: String| {
            let minutes = value.parse::<u32>().unwrap_or(5);
            Message::SetVmIdlePauseDelay(minutes.saturating_mul(60))
        })
        .disabled(!power.idle_pause);
    for minutes in delay_options {
        let label = tr.tr_args(
            "set-power-delay-option",
            &make_args([("minutes", num_arg(u64::from(minutes)))]),
        );
        delay_select = delay_select.option(minutes.to_string(), label);
    }
    let delay_select: Ui<'a> = delay_select.into();
    t::card_headed(
        rtl,
        tr.tr("set-power-eyebrow"),
        tr.tr("set-power-title"),
        "vm.toml",
        column![
            toggle_row(
                studio,
                theme,
                "set-power-idle-pause",
                power.idle_pause,
                Message::SetVmIdlePause,
                "set-power-idle-pause-note",
            ),
            column![t::muted(theme, tr.tr("set-power-delay")), delay_select,]
                .spacing(tokens::GAP_XS)
                ._boxed(),
            t::divider(),
            toggle_row_with_note_enabled(
                studio,
                theme,
                "set-power-wake",
                true,
                false,
                Message::SetVmIdlePause,
                tr.tr("set-power-wake-note"),
            ),
            t::muted(theme, tr.tr("set-power-scope-note")),
        ]
        .spacing(tokens::GAP_MD)
        .width(Length::Fill)
        ._boxed(),
    )
}
