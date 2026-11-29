//! Sequential first-run setup screens.

use crate::ui::theme::{self as t, Tone};
use crate::ui::widgets::field;
use crate::{InstallerKind, Message, POST_INSTALL_COMMAND, SetupStep, Studio, can_continue};
use crate::{catalog, selected, warning_signature};
use iced::alignment::Vertical;
use iced::widget::{checkbox, column, container, row, text};
use iced::{Element, Length, Theme};
use reims_platform::preflight::Level;
use shadcn_iced::item::{self, item};

pub(crate) const RECOVERY_STEPS: &str = "In macOS Recovery: open Disk Utility, erase the largest QEMU HARDDISK Media (~137 GB) as APFS, quit Disk Utility, then choose Reinstall macOS and select the new Macintosh HD.";
pub(crate) const RECOVERY_NOTE: &str = "The locked 2.5 GB macOS Base System is the installer itself, not the install target; the ~134 MB disk is OpenCore. The launcher cannot format the guest disk: macOS is not running yet.";

/// Labels of the pinned navigation bar, used by tests.
#[cfg(test)]
pub(crate) fn nav_labels(step: SetupStep) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if step.previous().is_some() {
        labels.push("Back");
    }
    if step == SetupStep::Summary {
        labels.push("Open dashboard");
        labels.push("Settings");
    } else {
        labels.push(match step {
            SetupStep::Welcome => "Run checks",
            SetupStep::Doctor | SetupStep::Engine | SetupStep::MacOs => "Continue",
            SetupStep::Vm => "Create VM and continue",
            SetupStep::Install => "Review summary",
            SetupStep::Summary => unreachable!(),
        });
    }
    labels
}

/// Renders the current setup step.
pub fn view<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    step: SetupStep,
) -> Element<'a, Message, Theme> {
    let index = step.index();
    let number = index + 1;
    let mut rail: Vec<Element<'_, Message, Theme>> = Vec::new();
    for (position, title) in SetupStep::TITLES.iter().enumerate() {
        let (tone, marker) = if position < index {
            (Tone::Success, String::from("✓"))
        } else if position == index {
            (Tone::Warning, format!("{}", position + 1))
        } else {
            (Tone::Info, format!("{}", position + 1))
        };
        let caption = if position < index {
            "Done"
        } else if position == index {
            "In progress"
        } else {
            "Pending"
        };
        rail.push(
            item(*title)
                .description(caption)
                .media(t::badge(marker, tone))
                .variant(if position == index {
                    item::Variant::Muted
                } else {
                    item::Variant::Default
                })
                .into(),
        );
    }
    let sidebar = container(
        column![
            text("Set up Reims Studio").size(19.0),
            t::muted(theme, "Portable macOS VM"),
            t::divider(),
            column(rail).spacing(4),
            iced::widget::Space::new().height(Length::Fill),
            t::steps(number, SetupStep::ALL.len()),
            t::muted(theme, format!("Step {number} of 7")),
        ]
        .spacing(12),
    )
    .padding(16)
    .width(220)
    .height(Length::Fill)
    .style(t::panel_style);

    let body = match step {
        SetupStep::Welcome => welcome(theme),
        SetupStep::Doctor => doctor(studio, theme),
        SetupStep::Engine => engine(studio, theme),
        SetupStep::MacOs => macos(studio, theme),
        SetupStep::Vm => vm(studio, theme),
        SetupStep::Install => install(studio, theme),
        SetupStep::Summary => summary(studio, theme),
    };

    let body = container(body).width(Length::Fill).height(Length::Fill);

    let (allowed, reason) = can_continue(studio, step);
    let mut controls: Vec<Element<'_, Message, Theme>> = Vec::new();
    if step.previous().is_some() {
        controls.push(t::secondary("Back", Message::SetupBack));
    }
    if step == SetupStep::Summary {
        controls.push(t::primary("Open dashboard", Message::FinishSetup));
        controls.push(t::secondary(
            "Settings",
            Message::Stage(crate::Stage::Settings),
        ));
    } else {
        let label = match step {
            SetupStep::Welcome => "Run checks",
            SetupStep::Doctor => "Continue",
            SetupStep::Engine => "Continue",
            SetupStep::MacOs => "Continue",
            SetupStep::Vm if studio.vm_created => "Continue to macOS installer",
            SetupStep::Vm => "Create VM and continue",
            SetupStep::Install => "Review summary",
            SetupStep::Summary => unreachable!(),
        };
        controls.push(t::primary_enabled(
            label,
            allowed.then_some(Message::SetupNext),
        ));
    }

    // Progress and one-shot results now live in toasts. The footer only has
    // the controls and the reason why Continue is disabled, left-aligned.
    let busy = studio.pending_action.is_some()
        || studio.fix_busy
        || matches!(studio.installer, crate::InstallerState::Downloading(_));
    let reason_view: Element<'_, Message, Theme> = if !allowed && !busy {
        t::muted(theme, reason)
    } else {
        iced::widget::Space::new().into()
    };
    let footer = row![
        row(controls).spacing(10),
        container(reason_view).width(Length::Fill),
    ]
    .spacing(16)
    .align_y(Vertical::Center);

    let main = column![
        container(body).width(Length::Fill).height(Length::Fill),
        t::divider(),
        footer,
    ]
    .spacing(12)
    .height(Length::Fill);
    row![sidebar, main].spacing(16).height(Length::Fill).into()
}

fn welcome<'a>(theme: &'a Theme) -> Element<'a, Message, Theme> {
    t::card(
        "Welcome",
        column![
            t::body(
                theme,
                "This wizard sets up a portable macOS VM in four short stages."
            ),
            t::body(theme, "1 · Check this PC for blockers."),
            t::body(
                theme,
                "2 · Pick an engine build from the published release."
            ),
            t::body(theme, "3 · Choose macOS and size the VM."),
            t::body(
                theme,
                "4 · Follow the install checklist and review the result."
            ),
            t::muted(theme, "Nothing is downloaded until you choose an engine."),
        ]
        .spacing(10)
        .into(),
    )
}

fn doctor<'a>(studio: &'a Studio, theme: &'a Theme) -> Element<'a, Message, Theme> {
    let body: Element<'_, Message, Theme> = match &studio.preflight {
        None => column![
            t::body(theme, "Checks have not run yet."),
            t::muted(theme, "Press Run checks on the previous step."),
        ]
        .spacing(8)
        .into(),
        Some(report) => {
            let blockers = report
                .findings
                .iter()
                .filter(|f| f.level == Level::Blocker)
                .count();
            let warnings = report
                .findings
                .iter()
                .filter(|f| f.level == Level::Warning)
                .count();
            let passed = report
                .findings
                .iter()
                .filter(|f| f.level == Level::Ok)
                .count();
            let mut items: Vec<Element<'_, Message, Theme>> = vec![
                row![
                    t::badge(format!("{blockers} blockers"), Tone::Error),
                    t::badge(format!("{warnings} warnings"), Tone::Warning),
                    t::badge(format!("{passed} passed"), Tone::Success),
                ]
                .spacing(8)
                .into(),
            ];
            for finding in &report.findings {
                let tone = match finding.level {
                    Level::Ok => Tone::Success,
                    Level::Warning => Tone::Warning,
                    Level::Blocker => Tone::Error,
                };
                items.push(
                    row![
                        t::badge(finding.code, tone),
                        t::body(theme, finding.message.clone())
                    ]
                    .spacing(10)
                    .into(),
                );
                let automatic = studio
                    .host_fixes
                    .iter()
                    .find(|fix| fix.code == finding.code && !fix.done);
                if let Some(fix) = automatic {
                    items.push(
                        shadcn_iced::button::button(format!("Apply fix: {}", fix.title))
                            .variant(shadcn_iced::button::Variant::Secondary)
                            .on_press(Message::ApplyDoctorFix(finding.code.to_string()))
                            .into(),
                    );
                } else if finding.level != reims_platform::preflight::Level::Ok {
                    items.push(t::secondary(
                        "How to fix this",
                        Message::ShowFixHelp(finding.code),
                    ));
                }
            }
            if studio.restart_pending || studio.whpx_pending_reboot {
                items.push(
                    shadcn_iced::button::button(if studio.restart_confirm {
                        "Click again to confirm restart"
                    } else {
                        "Restart PC"
                    })
                    .variant(shadcn_iced::button::Variant::Secondary)
                    .on_press(Message::RestartHost)
                    .into(),
                );
            }
            if let Some(signature) = warning_signature(report) {
                let acknowledged = studio.warning_signature.as_deref() == Some(signature.as_str());
                items.push(
                    checkbox(studio.warning_signature.is_some())
                        .label("I understand the advisory findings")
                        .on_toggle(Message::AckWarnings)
                        .into(),
                );
                let _ = acknowledged;
            }
            items.push(t::muted(
                theme,
                "Some host facts are best-effort; blockers are always enforced.",
            ));
            t::scroll_box(column(items).spacing(8))
        }
    };
    t::card_headed(
        "Diagnostics",
        "Host checks",
        "Real host probes",
        column![
            if studio.preflight.is_some() {
                t::badge("Checks complete", Tone::Success)
            } else {
                t::badge("Checks not run", Tone::Warning)
            },
            body,
            t::secondary("Re-run checks", Message::RunDoctor)
        ]
        .spacing(12)
        .into(),
    )
}

fn engine<'a>(studio: &'a Studio, theme: &'a Theme) -> Element<'a, Message, Theme> {
    if studio.engines.is_empty() {
        return t::empty_state(
            "No engine builds yet",
            "Download the published index from GitHub, then pick a build for this host.",
            "Download from GitHub",
            Message::RefreshCatalog,
        );
    }
    let mut items: Vec<Element<'_, Message, Theme>> = Vec::new();
    for (index, engine) in studio.engines.iter().enumerate() {
        let label = format!(
            "{} · {} · {} · macOS {}",
            engine.engine_id,
            engine.channel,
            catalog::size(engine.archive_size),
            engine.supported_macos_range
        );
        items.push(
            shadcn_iced::button::button(label)
                .variant(if studio.selected_engine == Some(index) {
                    shadcn_iced::button::Variant::Secondary
                } else {
                    shadcn_iced::button::Variant::Ghost
                })
                .on_press(Message::SelectEngine(index))
                .into(),
        );
    }
    let detail: Element<'_, Message, Theme> = match selected(studio) {
        Some(engine) => {
            let installed = crate::engine_is_installed(&studio.portable_root, engine);
            let install_control: Element<'_, Message, Theme> = if studio.installing {
                column![
                    t::muted(
                        theme,
                        format!(
                            "Downloading {}/{} MiB",
                            studio.install_progress / (1024 * 1024),
                            studio.install_total / (1024 * 1024)
                        )
                    ),
                    t::bytes(studio.install_progress, studio.install_total),
                    t::secondary("Cancel download", Message::CancelInstall),
                ]
                .spacing(8)
                .into()
            } else if studio.install_failed {
                column![
                    t::badge("Download failed", Tone::Error),
                    t::primary("Retry install", Message::RetryInstall),
                ]
                .spacing(8)
                .into()
            } else if installed {
                t::badge("Installed", Tone::Success)
            } else {
                t::primary("Download and install", Message::InstallEngine)
            };
            let changelog = engine
                .changelog
                .as_deref()
                .unwrap_or("No changelog published yet.");
            let entries = catalog::parse_changelog(changelog);
            let summary_view = catalog::changelog_summary(changelog).map(|summary| {
                column![
                    t::badge("AI summary", Tone::Success),
                    container(t::scroll_box(text(summary).size(12.0))).height(120),
                ]
                .spacing(6)
                .into()
            });
            let changelog_view: Element<'_, Message, Theme> = if entries.is_empty() {
                t::scroll_box(text(changelog).size(12.0).width(Length::Fill))
            } else {
                let mut accordion = shadcn_iced::accordion::accordion();
                for entry in entries {
                    accordion = accordion.item(
                        format!("{} · {}", entry.sha, entry.date),
                        column![text(entry.subject).size(13.0), text(entry.body).size(12.0)]
                            .spacing(6),
                    );
                }
                t::scroll_box(accordion)
            };
            column![
                text(&engine.engine_id).size(15.0),
                t::muted(
                    theme,
                    format!(
                        "ABI {} · macOS {} · {}",
                        engine.abi_version,
                        engine.supported_macos_range,
                        catalog::size(engine.archive_size)
                    )
                ),
                t::muted(
                    theme,
                    format!(
                        "Built {} · source {} · QEMU {}",
                        engine.built_at.as_deref().unwrap_or("unknown"),
                        engine.source_revision.as_deref().unwrap_or("unknown"),
                        engine.qemu_revision.as_deref().unwrap_or("unknown")
                    )
                ),
                if let Some(summary) = summary_view {
                    summary
                } else {
                    iced::Element::from(iced::widget::Space::new())
                },
                t::muted(theme, "Commit history"),
                changelog_view,
                row![
                    install_control,
                    t::secondary("Copy download URL", Message::CopyEngineUrl),
                    t::secondary("Open release page", Message::OpenRelease),
                ]
                .spacing(8),
            ]
            .spacing(8)
            .into()
        }
        None => t::muted(theme, "Select a build to see its details."),
    };
    t::card_headed(
        "Engine selection",
        "Choose an engine",
        "GitHub release",
        column![
            column(items).spacing(6),
            detail,
            row![
                t::secondary("Refresh from GitHub", Message::RefreshCatalog),
                t::muted(
                    theme,
                    match studio.catalog_state {
                        crate::CatalogState::Remote => "Source: GitHub release",
                        crate::CatalogState::Cached => "Source: local cache",
                        crate::CatalogState::Empty => "Source: none",
                    }
                ),
            ]
            .spacing(10),
        ]
        .spacing(12)
        .into(),
    )
}

fn macos<'a>(studio: &'a Studio, theme: &'a Theme) -> Element<'a, Message, Theme> {
    let count = studio
        .engines
        .iter()
        .filter(|engine| catalog::supports_macos(engine, studio.macos_version.trim()))
        .count();
    let kind_index = match studio.installer_kind {
        InstallerKind::Online => 0,
        InstallerKind::Offline => 1,
        InstallerKind::Custom => 2,
    };
    let kind_tabs: Element<'_, Message, Theme> = shadcn_iced::tabs::tabs(kind_index, |index| {
        Message::InstallerKind(match index {
            0 => InstallerKind::Online,
            1 => InstallerKind::Offline,
            _ => InstallerKind::Custom,
        })
    })
    .tab(0, "Online")
    .tab(1, "Offline")
    .tab(2, "Custom image")
    .into();
    t::card_headed(
        "Guest",
        "macOS version",
        "Compatibility",
        column![
            t::body(theme, "Which macOS version will you install?"),
            shadcn_iced::select::select(Some(studio.macos_version.clone()), Message::MacVersion,)
                .placeholder("Select macOS version")
                .label("Version")
                .option(String::from("26.4"), "macOS 26.4")
                .option(String::from("26.5"), "macOS 26.5")
                .option(String::from("27.0"), "macOS 27.0")
                .option(String::from("27.1"), "macOS 27.1")
                .option(String::from("27.2"), "macOS 27.2"),
            field(
                "Custom",
                &studio.macos_version,
                "e.g. 28.0",
                Message::MacVersion
            ),
            t::muted(
                theme,
                format!("{count} compatible build(s) for this version.")
            ),
            t::body(theme, "Installer source"),
            kind_tabs,
            t::muted(
                theme,
                match studio.installer_kind {
                    InstallerKind::Online => String::from(
                        "Downloads Apple's recovery image (~1 GB). The newest macOS release is downloaded during installation.",
                    ),
                    InstallerKind::Offline => format!(
                        "Downloads the FULL installer for macOS {} (13-20 GB) so the VM installs without a network. The image stays in the portable folder.",
                        studio.macos_version
                    ),
                    InstallerKind::Custom => String::from(
                        "Uses an image you already have. Nothing is downloaded: give a DMG or raw image path below.",
                    ),
                }
            ),
            if studio.installer_kind == InstallerKind::Custom {
                field(
                    "Image path",
                    &studio.installer_source,
                    "C:\\path\\to\\installer.dmg",
                    Message::InstallerSource,
                )
            } else {
                iced::Element::from(iced::widget::Space::new())
            },
        ]
        .spacing(10)
        .into(),
    )
}

fn vm<'a>(studio: &'a Studio, theme: &'a Theme) -> Element<'a, Message, Theme> {
    let mut body = column![
        field("Name", &studio.vm_name, "vm name", Message::VmName),
        field("RAM MiB", &studio.ram, "8192", Message::Ram),
        field("vCPUs", &studio.vcpus, "4", Message::Vcpus),
        field(
            "Resolution",
            &studio.resolution,
            "1920x1080",
            Message::Resolution
        ),
    ]
    .spacing(10);
    if studio.vm_created {
        body = body
            .push(t::body(theme, "VM created. What to do in macOS Recovery:"))
            .push(t::body(theme, RECOVERY_STEPS))
            .push(t::muted(theme, RECOVERY_NOTE));
    }
    t::card_headed(
        "Virtual machine",
        "VM settings",
        "Defaults work",
        body.into(),
    )
}

fn install<'a>(studio: &'a Studio, theme: &'a Theme) -> Element<'a, Message, Theme> {
    let host_state = if studio.post_install_applied {
        t::badge("Host settings applied automatically", Tone::Success)
    } else {
        t::badge("Host settings pending", Tone::Warning)
    };
    t::card_headed(
        "Guest setup",
        "Install macOS",
        "Checklist",
        column![
            t::body(theme, "Everything below was done automatically:"),
            t::badge("VM created", Tone::Success),
            t::badge("Firmware and disk provisioned", Tone::Success),
            match &studio.installer {
                crate::InstallerState::Idle => t::badge("Installer not started", Tone::Warning),
                crate::InstallerState::Downloading(_) => {
                    t::badge("Preparing installer", Tone::Warning)
                }
                crate::InstallerState::Ready => t::badge("Installer attached", Tone::Success),
                crate::InstallerState::Failed(_) => t::badge("Installer failed", Tone::Error),
            },
            if matches!(studio.installer, crate::InstallerState::Downloading(_))
                && studio.installer_progress > 0
            {
                t::bytes(studio.installer_progress, studio.installer_total_value)
            } else {
                iced::Element::from(iced::widget::Space::new())
            },
            if let crate::InstallerState::Failed(error) = &studio.installer {
                t::muted(theme, format!("Installer error: {error}"))
            } else {
                t::muted(
                    theme,
                    match studio.installer_kind {
                        crate::InstallerKind::Online => {
                            "Apple's recovery image is attached as installer.img."
                        }
                        crate::InstallerKind::Offline => {
                            "The downloaded full installer is attached as installer.img."
                        }
                        crate::InstallerKind::Custom => "Your image is attached as installer.img.",
                    },
                )
            },
            host_state,
            if studio.vm_launched {
                t::badge("QEMU running", Tone::Success)
            } else if studio.vm_launch_error.is_some() {
                t::badge("QEMU did not start", Tone::Error)
            } else {
                t::badge("VM not started yet", Tone::Warning)
            },
            if let Some(error) = &studio.vm_launch_error {
                t::muted(theme, format!("Launch error: {error}"))
            } else if studio.installer.ready() {
                t::muted(theme, "The macOS installer is running in the VM window.")
            } else {
                t::muted(
                    theme,
                    "The VM starts automatically once the installer is ready.",
                )
            },
            if matches!(studio.installer, crate::InstallerState::Failed(_)) {
                t::secondary("Retry installer", Message::RetryInstaller)
            } else if studio.vm_launch_error.is_some() {
                t::secondary("Start VM", Message::StartVm)
            } else {
                iced::Element::from(iced::widget::Space::new())
            },
            t::body(theme, RECOVERY_STEPS),
            t::muted(theme, RECOVERY_NOTE),
            t::muted(
                theme,
                match studio.installer_kind {
                    crate::InstallerKind::Offline => "For the offline image, run this in Recovery Terminal instead of Reinstall macOS:",
                    _ => "Inside the guest's macOS Recovery Terminal, if needed:",
                }
            ),
            text(if studio.installer_kind == crate::InstallerKind::Offline {
                "sh /Volumes/Installer/install-macos.sh"
            } else {
                POST_INSTALL_COMMAND
            })
            .size(12.0),
            if studio.installer_kind == crate::InstallerKind::Offline {
                t::muted(
                    theme,
                    "Offline installs start with the VM network off; it is restored when you eject the installer.",
                )
            } else {
                iced::Element::from(iced::widget::Space::new())
            },
            t::muted(
                theme,
                "To enable clipboard sync, once macOS boots, in Terminal:"
            ),
            text(format!(
                "curl -fsS http://10.222.0.2:{}/bootstrap | sh",
                studio.bridge_port
            ))
            .size(12.0),
        ]
        .spacing(10)
        .into(),
    )
}

fn summary<'a>(studio: &'a Studio, theme: &'a Theme) -> Element<'a, Message, Theme> {
    let engine = selected(studio).map_or_else(
        || String::from("none"),
        |engine| {
            format!(
                "{} ({}, ABI {})",
                engine.engine_id, engine.channel, engine.abi_version
            )
        },
    );
    let verdict = studio.preflight.as_ref().map_or_else(
        || String::from("not run"),
        |report| {
            format!(
                "{} blockers · {} warnings · {} passed",
                report
                    .findings
                    .iter()
                    .filter(|f| f.level == Level::Blocker)
                    .count(),
                report
                    .findings
                    .iter()
                    .filter(|f| f.level == Level::Warning)
                    .count(),
                report
                    .findings
                    .iter()
                    .filter(|f| f.level == Level::Ok)
                    .count(),
            )
        },
    );
    let mut rows: Vec<Element<'_, Message, Theme>> = vec![
        row![t::muted(theme, "Engine"), t::body(theme, engine)]
            .spacing(12)
            .into(),
        row![
            t::muted(theme, "macOS"),
            t::body(theme, studio.macos_version.clone())
        ]
        .spacing(12)
        .into(),
        row![
            t::muted(theme, "VM"),
            t::body(theme, studio.vm_name.clone())
        ]
        .spacing(12)
        .into(),
        row![
            t::muted(theme, "Installer"),
            match &studio.installer {
                crate::InstallerState::Ready => t::badge("attached", Tone::Success),
                crate::InstallerState::Failed(error) => {
                    t::badge(error.clone(), Tone::Error)
                }
                crate::InstallerState::Downloading(_) => {
                    t::badge("Preparing installer", Tone::Warning)
                }
                crate::InstallerState::Idle => t::badge("not prepared", Tone::Warning),
            }
        ]
        .spacing(12)
        .into(),
        row![
            t::muted(theme, "QEMU"),
            if studio.vm_launched {
                t::badge("running", Tone::Success)
            } else {
                t::badge(
                    studio.vm_launch_error.as_deref().unwrap_or("not started"),
                    Tone::Error,
                )
            }
        ]
        .spacing(12)
        .into(),
        row![t::muted(theme, "Host checks"), t::body(theme, verdict)]
            .spacing(12)
            .into(),
        row![
            t::muted(theme, "Ports"),
            t::body(
                theme,
                format!("bridge {} · QMP {}", studio.bridge_port, studio.qmp_port)
            )
        ]
        .spacing(12)
        .into(),
        row![
            t::muted(theme, "Portable folder"),
            t::body(theme, studio.portable_root.display().to_string())
        ]
        .spacing(12)
        .into(),
    ];
    rows.insert(
        0,
        if crate::setup_succeeded(studio) {
            t::badge("Setup complete", Tone::Success)
        } else {
            t::badge(
                "Setup not complete: fix the VM or installer above",
                Tone::Error,
            )
        },
    );
    t::card("Summary", column(rows).spacing(8).into())
}
