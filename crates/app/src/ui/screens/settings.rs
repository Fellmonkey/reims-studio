//! Settings screen: appearance, host health, engine summary, ports and upkeep.
//!
//! Engine browsing moved to its own page and the Doctor card is explicit: it
//! shows when the background check last ran, what it found and one primary
//! button to run it again. Maintenance actions live at the bottom instead of
//! competing with the primary controls.

use std::time::Instant;

use iced::widget::{column, row};
use iced::{Length, Theme};
use shadcn_iced::Mode;

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::widgets::{enum_tabs, field, masonry, wide};
use crate::ui::{format, tokens};
use crate::{Field, Message, Stage, Studio, catalog, selected};
use reims_platform::Level;
use shadcn_iced::theme::{BaseColor, Radius};

/// Renders the settings screen.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    t::scroll_box(
        column![masonry(
            wide(studio),
            vec![
                (14.0, appearance(studio, theme)),
                (5.0, engine_summary(studio, theme)),
                (12.0, host_checks(studio, theme)),
                (8.0, host_tuning(studio, theme)),
                (9.0, ports(studio, theme)),
                (4.0, maintenance(studio, theme)),
            ],
        ),]
        .spacing(tokens::GAP_LG)
        .width(Length::Fill),
    )
}

/// Theme choice with icons instead of two text buttons.
fn appearance<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let current = match studio.theme.mode {
        Mode::Light => "Light",
        Mode::Dark => "Dark",
    };
    t::card_headed(
        "Preferences",
        "Appearance",
        "ui_settings.toml",
        column![
            t::muted(
                theme,
                "Dark and light use the same shadcn tokens, so the layout never shifts."
            ),
            row![
                t::icon_choice(
                    "sun",
                    "Light theme",
                    !studio.theme.follow_system && studio.theme.mode == Mode::Light,
                    Message::SetTheme(Mode::Light),
                ),
                t::icon_choice(
                    "moon",
                    "Dark theme",
                    !studio.theme.follow_system && studio.theme.mode == Mode::Dark,
                    Message::SetTheme(Mode::Dark),
                ),
                t::icon_choice(
                    "monitor",
                    "System theme",
                    studio.theme.follow_system,
                    Message::SetThemeSystem,
                ),
                t::muted(
                    theme,
                    if studio.theme.follow_system {
                        format!("Following your system ({current}).")
                    } else {
                        format!("Currently {current}.")
                    },
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
            column![
                t::muted(theme, "Base color"),
                enum_tabs(&BASE_LABELS, studio.theme.base, base_at, Message::SetUiBase,),
            ]
            .spacing(tokens::GAP_XS),
            row![
                t::muted(
                    theme,
                    format!(
                        "Accent: {}",
                        studio
                            .theme
                            .accent
                            .map_or_else(|| String::from("none"), |accent| accent.to_string())
                    ),
                ),
                t::secondary("Cycle accent", Message::CycleUiAccent),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
            column![
                t::muted(theme, "Corner radius"),
                enum_tabs(
                    &RADIUS_LABELS,
                    studio.theme.radius,
                    radius_at,
                    Message::SetUiRadius,
                ),
            ]
            .spacing(tokens::GAP_XS),
            row![
                t::muted(theme, "Check for updates automatically"),
                t::secondary(
                    if studio.update.autoupdate {
                        "On"
                    } else {
                        "Off"
                    },
                    Message::SetAutoUpdate(!studio.update.autoupdate),
                ),
                t::muted(
                    theme,
                    "From GitHub releases; installing restarts the launcher."
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            row![
                t::muted(theme, "Minimize to tray when the window closes"),
                t::secondary(
                    if studio.tray.minimize { "On" } else { "Off" },
                    Message::SetTrayMinimize(!studio.tray.minimize),
                ),
                t::muted(
                    theme,
                    "Closing the window keeps the launcher running in the system tray."
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}

/// Base color tab labels, in [`BaseColor::ALL`] order.
const BASE_LABELS: [&str; BaseColor::ALL.len()] = [
    "Neutral", "Stone", "Zinc", "Mauve", "Olive", "Mist", "Taupe",
];

/// Maps a base-color tab index back to its value.
fn base_at(index: usize) -> BaseColor {
    BaseColor::ALL.get(index).copied().unwrap_or_default()
}

/// Corner radius tab labels, in [`Radius::ALL`] order.
const RADIUS_LABELS: [&str; Radius::ALL.len()] = ["Default", "None", "Small", "Medium", "Large"];

/// Maps a radius tab index back to its value.
fn radius_at(index: usize) -> Radius {
    Radius::ALL.get(index).copied().unwrap_or_default()
}

/// One line about the active build; the full browser lives on the Engine page.
fn engine_summary<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let line =
        selected(studio).map_or_else(|| String::from("No engine selected yet."), catalog::line);
    let active = selected(studio).is_some_and(|engine| {
        crate::catalog::engine_is_installed(&studio.portable_root, engine)
            && studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str())
    });
    t::card_headed(
        "Engine",
        "Active build",
        "Browse and install on the Engine page",
        column![
            t::body(theme, line),
            row![
                if active {
                    t::badge("Ready for the VM", Tone::Success)
                } else {
                    t::badge("Not installed", Tone::Warning)
                },
                t::secondary("Manage engines", Message::Stage(Stage::Engine)),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    )
}

/// Explicit Doctor card: status, last run, counts and one primary action.
fn host_checks<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let (verdict, verdict_tone) = if studio.doctor.busy {
        (String::from("Checking this PC…"), Tone::Warning)
    } else {
        format::verdict(studio.doctor.report.as_ref())
    };
    let counts = studio.doctor.report.as_ref().map_or_else(
        || String::from("No report yet."),
        |report| {
            let (blockers, warnings, passed) = report.counts();
            format!("{blockers} blockers · {warnings} warnings · {passed} passed")
        },
    );
    let findings: Ui<'a> = match &studio.doctor.report {
        Some(report) => {
            let actions = |finding: &reims_platform::Finding| -> Option<Ui<'a>> {
                let automatic = studio
                    .doctor
                    .fixes
                    .iter()
                    .find(|fix| fix.code == finding.code && !fix.done);
                if let Some(fix) = automatic {
                    Some(
                        shadcn_iced::button::button(format!("Apply fix: {}", fix.title))
                            .variant(shadcn_iced::button::Variant::Secondary)
                            .on_press(Message::ApplyDoctorFix(finding.code.to_string()))
                            .into(),
                    )
                } else if finding.level != Level::Ok {
                    Some(t::secondary(
                        "How to fix this",
                        Message::ShowFixHelp(finding.code),
                    ))
                } else {
                    None
                }
            };
            // No inner scroll box: the page scrolls, and a Fill-height
            // scroll area inside a grid cell collapses to zero height.
            crate::ui::doctor::panel(theme, report, &actions)
        }
        None if studio.doctor.busy => t::muted(
            theme,
            "Host probes run in the background; the window stays usable.",
        ),
        None => t::muted(
            theme,
            "Host probes run in the background and report here when they finish.",
        ),
    };
    t::card_headed(
        "Diagnostics",
        "Host checks",
        "Runs automatically on every launch",
        column![
            row![
                t::badge(verdict, verdict_tone),
                t::muted(theme, format!("Last run: {}", ago(studio.doctor.ran_at))),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            t::muted(theme, counts),
            row![
                t::primary_enabled(
                    if studio.doctor.busy {
                        "Checking…"
                    } else {
                        "Run host checks"
                    },
                    (!studio.doctor.busy).then_some(Message::RunDoctor),
                ),
                t::muted(
                    theme,
                    "Blockers are always enforced; warnings are advisory."
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            findings,
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}

/// Elevated host fixes probed by the last Doctor run.
fn host_tuning<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let mut fix_items: Vec<Ui<'a>> = Vec::new();
    if studio.doctor.fixes.is_empty() {
        fix_items.push(t::muted(
            theme,
            "No host tweaks were proposed by the last check.",
        ));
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
                    "Fix all possible",
                    (!studio.doctor.fix_busy).then_some(Message::ApplyAllFixes),
                ),
                t::muted(
                    theme,
                    "Applies each quick fix in turn; your OS asks for administrator rights per step.",
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            .into(),
        );
    }
    for (index, fix) in studio.doctor.fixes.iter().enumerate() {
        fix_items.push(
            column![
                row![
                    t::body(theme, fix.title.clone()),
                    t::badge(
                        if fix.done {
                            "Applied"
                        } else {
                            "Needs attention"
                        },
                        if fix.done {
                            Tone::Success
                        } else {
                            Tone::Warning
                        }
                    ),
                ]
                .spacing(tokens::GAP_SM),
                t::muted(theme, fix.detail.clone()),
                format::maybe(
                    (!fix.done).then(|| t::secondary(
                        "Apply with elevation",
                        Message::ApplyHostFix(index)
                    ))
                ),
            ]
            .spacing(tokens::GAP_XS)
            .into(),
        );
    }
    t::card_headed(
        "Host tuning",
        "Optional system changes",
        "Elevation required",
        t::list_tray(
            theme,
            column(fix_items)
                .spacing(tokens::GAP_MD)
                .width(Length::Fill),
        ),
    )
}

/// Ports, GPU selection and the rendered command: the advanced form.
fn ports<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    t::card_headed(
        "Advanced",
        "Ports and GPU",
        "settings.toml",
        column![
            field(
                "Bridge port",
                &studio.form.bridge_port,
                crate::constants::DEFAULT_BRIDGE_PORT,
                |value| Message::Edit(Field::BridgePort, value),
            ),
            field(
                "QMP port",
                &studio.form.qmp_port,
                crate::constants::DEFAULT_QMP_PORT,
                |value| Message::Edit(Field::QmpPort, value),
            ),
            field(
                "Vulkan GPU",
                &studio.gpu.select,
                "10de:2204 (blank = host default)",
                |value| Message::Edit(Field::GpuSelect, value),
            ),
            t::muted(
                theme,
                "Change ports only when another program already owns the default.",
            ),
            row![
                t::primary("Save settings", Message::SaveSettings),
                t::secondary("Render QEMU command", Message::BuildCommand),
            ]
            .spacing(tokens::GAP_MD)
            .wrap(),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}

/// Rare actions, kept together and away from the primary controls.
fn maintenance<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let mut actions = vec![
        t::secondary("Rerun setup", Message::RerunSetup),
        t::secondary(
            "Open portable folder",
            Message::OpenPath(studio.portable_root.display().to_string()),
        ),
    ];
    if cfg!(target_os = "linux") {
        actions.push(t::secondary("Create arm64 VM", Message::CreateArmVm));
    }
    t::card_headed(
        "Maintenance",
        "Setup and folders",
        "Rarely needed",
        column![
            t::muted(
                theme,
                "Rerunning setup walks through the wizard again without deleting the VM."
            ),
            row(actions).spacing(tokens::GAP_SM).wrap(),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}

/// Human-readable age of the last completed Doctor run.
fn ago(instant: Option<Instant>) -> String {
    let Some(instant) = instant else {
        return String::from("not run yet");
    };
    let seconds = instant.elapsed().as_secs();
    if seconds < 60 {
        String::from("just now")
    } else if seconds < 3600 {
        format!("{} min ago", seconds / 60)
    } else {
        format!("{} h ago", seconds / 3600)
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::settings::ago;
    use reims_platform::Level;
    use std::time::Instant;

    #[test]
    fn ages_are_readable_and_never_negative() {
        assert_eq!(ago(None), "not run yet");
        assert_eq!(ago(Some(Instant::now())), "just now");
        assert_eq!(
            ago(Some(Instant::now() - std::time::Duration::from_secs(125))),
            "2 min ago"
        );
        assert_eq!(
            ago(Some(Instant::now() - std::time::Duration::from_secs(7_300))),
            "2 h ago"
        );
    }

    #[test]
    fn finding_levels_are_counted_once() {
        let report = reims_platform::PreflightReport {
            findings: vec![reims_platform::Finding {
                code: "gpu",
                level: Level::Warning,
                message: String::from("warning"),
            }],
            disable_video_decode: false,
            allow_wgpu: true,
            gpu_selection: reims_platform::GpuSelection::Default,
        };
        let (blockers, warnings, passed) = report.counts();
        assert_eq!((blockers, warnings, passed), (0, 1, 0));
    }
}
