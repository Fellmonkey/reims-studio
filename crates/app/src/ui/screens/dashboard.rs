//! Post-setup VM home screen.
//!
//! The layout follows one rule: one primary action for the current VM state,
//! small icon actions for the rare cases, and everything else as information.
//! The preview is a real QMP screen dump when QEMU is running, kept as the last
//! frame when it is not, inside the monitor art bundled with the launcher.
//!
//! Below the machine cards sits the part the competitor got right: the guest
//! tools. The shared folder, the clipboard bootstrap command and the bridge
//! address are one click away, while the launcher log is collapsed until it is
//! actually needed for troubleshooting.

use std::time::Instant;

use iced::widget::{Image, Stack, Svg, checkbox, column, container, row, text};
use iced::{Background, Length, Padding, Theme};
use shadcn_iced::tokens;

use crate::state::EngineUpdateState;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, telemetry, tokens, widgets};
use crate::{Message, Studio, catalog, selected};

/// Monitor art used as the bezel around the live frame.
const MONITOR: &[u8] = include_bytes!("../../../assets/monitor.svg");
/// Rendered size of the square monitor art.
const MONITOR_SIZE: f32 = 344.0;
/// Screen rectangle inside the art's 1024x1024 viewBox.
///
/// The viewBox starts at (-29.667, -122); the display itself is
/// (33.667, 33.667, 847, 480.333). Keeping the numbers here means the overlay
/// cannot drift away from the SVG when the card is resized.
const SCREEN_X: f32 = (33.667 + 29.667) / 1024.0;
const SCREEN_Y: f32 = (33.667 + 122.0) / 1024.0;
const SCREEN_W: f32 = 847.0 / 1024.0;
const SCREEN_H: f32 = 480.333 / 1024.0;

/// Which VM actions the dashboard can offer right now.
///
/// Start and Stop are mutually exclusive, and actions that need a running or
/// stopped VM are disabled rather than left to fail after a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Actions {
    /// QEMU is not running yet and no saved state waits to be resumed.
    pub start: bool,
    /// QEMU is running.
    pub stop: bool,
    /// The QMP socket answers only for a running VM.
    pub status: bool,
    /// `qemu-img snapshot` needs a stopped VM without a suspend snapshot.
    pub snapshot: bool,
    /// The cached `vm.toml` still attaches an installer.
    pub eject: bool,
    /// The running VM can be suspended to disk.
    pub suspend: bool,
    /// A suspended VM can be resumed.
    pub resume: bool,
    /// A suspended VM's saved state can be discarded.
    pub discard: bool,
}

/// Computes the enabled dashboard actions from the cached state.
pub(crate) fn actions(studio: &Studio) -> Actions {
    let suspended = studio.suspend.info.is_some();
    Actions {
        start: !studio.vm.launched && !suspended,
        stop: studio.vm.launched,
        status: studio.vm.launched,
        snapshot: !studio.vm.launched && !suspended,
        eject: !suspended
            && studio
                .vm_config
                .as_ref()
                .is_some_and(|config| config.installer_attached),
        suspend: studio.vm.launched
            && studio.suspend.supported
            && !studio.suspend.busy
            && !suspended,
        resume: suspended && !studio.vm.launched && !studio.suspend.busy,
        discard: suspended && !studio.vm.launched && !studio.suspend.busy,
    }
}

/// Smallest on-disk size that means an installed system almost certainly
/// exists. Fresh disks are about 200 KiB, so 1 GiB keeps the installer-boot
/// warning from firing during a first install.
const INSTALLED_DISK_MIN_BYTES: u64 = 1 << 30;

/// True when starting now would boot the still-attached installer (Recovery)
/// instead of an already installed system: the installer is attached, the VM
/// is stopped with nothing suspended to resume, and the loaded disk report
/// shows at least 1 GiB in use.
pub(crate) fn installer_boot_warning(studio: &Studio) -> bool {
    use crate::state::Load;

    if studio.vm.launched || studio.suspend.info.is_some() {
        return false;
    }
    let attached = studio
        .vm_config
        .as_ref()
        .is_some_and(|config| config.installer_attached);
    attached
        && matches!(
            &studio.snapshots.list,
            Load::Ready(list) if list.disk_actual_bytes >= INSTALLED_DISK_MIN_BYTES
        )
}

/// Status badge shown next to the VM name. Kept pure so UI tests can assert
/// the exact text the dashboard renders after each state change.
pub(crate) fn state(studio: &Studio, tr: &crate::i18n::Translator) -> (String, t::Tone) {
    if let Some(error) = &studio.vm.launch_error {
        (
            tr.format_args(
                "dash-state-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.clone()),
                )])),
            ),
            t::Tone::Error,
        )
    } else if studio.vm.launched {
        (tr.format("dash-state-running"), t::Tone::Success)
    } else if studio.suspend.info.is_some() {
        (tr.format("dash-state-suspended"), t::Tone::Warning)
    } else {
        (tr.format("dash-state-stopped"), t::Tone::Info)
    }
}

/// Log page as an `f32` position for the Latest button; log pages stay
/// far below 2^24, where `f32` is exact.
#[allow(
    clippy::cast_precision_loss,
    reason = "log page counts stay below 2^24"
)]
fn page_position(page: usize) -> f32 {
    page as f32
}

/// Human-readable uptime, clamped to whole minutes after the first hour.
fn uptime(since: Instant, tr: &crate::i18n::Translator) -> String {
    let seconds = since.elapsed().as_secs();
    let num = |key: &str, pairs: &[(&str, u64)]| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args(
                pairs
                    .iter()
                    .map(|(name, value)| (*name, crate::i18n::num_arg(*value)))
                    .collect::<Vec<_>>(),
            )),
        )
    };
    if seconds < 60 {
        num("dash-uptime-s", &[("s", seconds)])
    } else if seconds < 3600 {
        num("dash-uptime-m", &[("m", seconds / 60), ("s", seconds % 60)])
    } else {
        num(
            "dash-uptime-h",
            &[("h", seconds / 3600), ("m", (seconds / 60) % 60)],
        )
    }
}

/// Human-readable age of a snapshot; pure so the snapshot list stays
/// testable.
pub(crate) fn snapshot_age_label(
    created_unix: i64,
    now_unix: i64,
    tr: &crate::i18n::Translator,
) -> String {
    let num = |key: &str, value: u64| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                "n",
                crate::i18n::num_arg(value),
            )])),
        )
    };
    if created_unix <= 0 {
        return tr.format("dash-unknown");
    }
    let diff = (now_unix - created_unix).max(0);
    let diff = u64::try_from(diff).unwrap_or(0);
    if diff < 60 {
        tr.format("snap-age-just-now")
    } else if diff < 3_600 {
        num("snap-age-min", diff / 60)
    } else if diff < 86_400 {
        num("snap-age-hours", diff / 3_600)
    } else {
        let days = diff / 86_400;
        if days == 1 {
            tr.format("snap-age-yesterday")
        } else if days < 30 {
            num("snap-age-days", days)
        } else if days < 365 {
            num("snap-age-months", days / 30)
        } else {
            num("snap-age-years", days / 365)
        }
    }
}

/// Creation date without seconds (`YYYY-MM-DD HH:MM`); falls back to the
/// recorded label when qemu-img reported no usable timestamp. Pure so the
/// snapshot meta line stays testable.
fn snapshot_created_short(created_at_unix: i64, created_label: &str) -> String {
    if created_at_unix <= 0 {
        return created_label.to_owned();
    }
    crate::suspend::format_unix_label(created_at_unix)
        .chars()
        .take(16)
        .collect()
}

/// Renders the VM home screen.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let engine_line = selected(studio).map_or_else(
        || match studio.installed_engine_id.as_deref() {
            Some(id) => tr.tr_args(
                "dash-engine-recorded",
                &crate::i18n::make_args([(
                    "id",
                    crate::i18n::owned_arg(catalog::engine_label_from_id(id, &tr.translator)),
                )]),
            ),
            None => tr.tr("dash-engine-none"),
        },
        |engine| {
            tr.tr_args(
                "dash-engine-channel",
                &crate::i18n::make_args([
                    (
                        "id",
                        crate::i18n::owned_arg(catalog::engine_label(engine, &tr.translator)),
                    ),
                    (
                        "channel",
                        crate::i18n::owned_arg(engine.channel.to_string()),
                    ),
                ]),
            )
        },
    );
    // Machine specs: two-column kv pairs on wide windows, a plain stack on
    // narrow ones, so long values (engine id, suspend note) always fit.
    let specs: Ui<'a> = if widgets::wide(studio) {
        column![
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    "RAM",
                    format!("{} MiB", studio.form.ram)
                ),
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    "vCPUs",
                    studio.form.vcpus.to_string()
                ),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("dash-kv-display"),
                    studio.form.resolution.clone()
                ),
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("dash-kv-suspend"),
                    if studio.suspend.supported {
                        tr.tr("dash-suspend-supported")
                    } else {
                        tr.tr("dash-suspend-needs")
                    },
                ),
            ]
            .spacing(tokens::GAP_LG),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("kv-engine"), engine_line),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    } else {
        column![
            widgets::kv(
                theme,
                studio.locale.rtl(),
                "RAM",
                format!("{} MiB", studio.form.ram)
            ),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                "vCPUs",
                studio.form.vcpus.to_string()
            ),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-display"),
                studio.form.resolution.clone()
            ),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("kv-engine"), engine_line),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-suspend"),
                if studio.suspend.supported {
                    tr.tr("dash-suspend-supported-engine")
                } else {
                    tr.tr("dash-suspend-needs-engine")
                },
            ),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    };
    let (verdict, verdict_tone) =
        format::verdict(studio.doctor.report.as_ref(), &studio.locale.translator);
    let (installer_text, installer_tone) =
        format::badge_for(&studio.installer.state, &studio.locale.translator);
    let enabled = actions(studio);
    let (state_text, state_tone) = state(studio, &tr.translator);
    let machine_card: Ui<'a> = t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-machine-eyebrow"),
        tr.tr("dash-machine-title"),
        "",
        column![
            // Engine update banner first: it is the newest actionable
            // offer, with its own dismiss/collapse state. Absent when
            // the recorded engine is already the newest subscribed build.
            format::maybe(engine_update_banner(studio, theme)),
            // One callout slot: the installer warning and the
            // suspended notice are mutually exclusive (the
            // warning requires no suspended state), so a single
            // `maybe` keeps the absent-state spacing unchanged.
            format::maybe(if installer_boot_warning(studio) {
                Some(
                    column![
                        t::callout(
                            tr.tr("dash-installer-callout-title"),
                            tr.tr("dash-installer-callout-body"),
                            "info",
                        ),
                        row![t::secondary(
                            tr.tr("dash-eject-installer"),
                            Message::EjectInstaller
                        )],
                    ]
                    .spacing(tokens::GAP_XS)
                    .into(),
                )
            } else {
                studio.suspend.info.as_ref().map(|info| {
                    t::callout(
                        tr.tr("dash-suspended-title"),
                        tr.tr_args(
                            "dash-suspended-body",
                            &crate::i18n::make_args([
                                (
                                    "when",
                                    crate::i18n::owned_arg(crate::suspend::format_unix_label(
                                        info.created_at_unix,
                                    )),
                                ),
                                (
                                    "size",
                                    crate::i18n::owned_arg(crate::ui::format::bytes(
                                        info.vmstate_size,
                                    )),
                                ),
                                ("ram", crate::i18n::num_arg(info.ram_mib)),
                                ("vcpus", crate::i18n::num_arg(u64::from(info.vcpus))),
                                ("res", crate::i18n::str_arg(&info.resolution)),
                            ]),
                        ),
                        "pause",
                    )
                })
            }),
            {
                let name_el: Ui<'a> = text(&studio.vm_name).size(20.0).into();
                let badge_el: Ui<'a> = t::badge(state_text, state_tone);
                let items = if studio.locale.rtl() {
                    vec![badge_el, name_el]
                } else {
                    vec![name_el, badge_el]
                };
                row(items)
                    .spacing(tokens::GAP_MD)
                    .align_y(iced::Alignment::Center)
            },
            t::muted(
                theme,
                match studio.vm.started_at {
                    Some(started) if studio.vm.launched => tr.tr_args(
                        "dash-uptime-line",
                        &crate::i18n::make_args([(
                            "time",
                            crate::i18n::owned_arg(uptime(started, &tr.translator)),
                        )]),
                    ),
                    _ if let Some(info) = &studio.suspend.info => tr.tr_args(
                        "dash-saved-line",
                        &crate::i18n::make_args([
                            (
                                "when",
                                crate::i18n::owned_arg(crate::suspend::format_unix_label(
                                    info.created_at_unix,
                                ),)
                            ),
                            (
                                "size",
                                crate::i18n::owned_arg(
                                    crate::ui::format::bytes(info.vmstate_size,)
                                )
                            ),
                        ]),
                    ),
                    _ => tr.tr("dash-start-hint"),
                },
            ),
            t::inset_panel(theme, specs),
            row![
                t::badge(verdict, verdict_tone),
                t::badge(installer_text, installer_tone),
                // The bridge only runs with the VM; a red badge
                // while stopped would read as a fault it is not.
                if studio.vm.launched || studio.bridge.healthy {
                    if studio.bridge.healthy {
                        t::badge(tr.tr("dash-bridge-healthy"), t::Tone::Success)
                    } else {
                        t::badge(tr.tr("dash-bridge-unreachable"), t::Tone::Error)
                    }
                } else {
                    format::maybe(None::<Ui<'a>>)
                },
            ]
            .spacing(tokens::GAP_XS)
            .wrap(),
            row![
                t::primary_icon(
                    if enabled.resume {
                        tr.tr("act-resume-vm")
                    } else if enabled.stop {
                        tr.tr("dash-stop")
                    } else {
                        tr.tr("act-start-vm")
                    },
                    if enabled.stop { "square" } else { "play" },
                    if enabled.resume {
                        Some(Message::ResumeVm)
                    } else if enabled.stop {
                        Some(Message::StopVm)
                    } else if enabled.start {
                        Some(Message::StartVm)
                    } else {
                        None
                    },
                ),
                t::icon_action(
                    "camera",
                    tr.tr("dash-tip-snapshot"),
                    enabled.snapshot.then_some(Message::SnapshotVm),
                ),
                t::secondary_icon(
                    tr.tr("dash-suspend"),
                    "pause",
                    enabled.suspend.then_some(Message::SuspendVm),
                ),
                t::icon_action(
                    "trash-2",
                    tr.tr("dash-tip-discard"),
                    enabled.discard.then_some(Message::DiscardSuspend),
                ),
                t::icon_action(
                    "refresh-cw",
                    tr.tr("dash-tip-qmp"),
                    enabled.status.then_some(Message::VmStatus),
                ),
                t::secondary_icon(
                    tr.tr("dash-eject-installer"),
                    "hard-drive-download",
                    enabled.eject.then_some(Message::EjectInstaller),
                ),
                t::icon_action(
                    "download",
                    tr.tr("dash-tip-prepare-installer"),
                    (!studio.installer.state.ready() && enabled.snapshot)
                        .then_some(Message::PrepareInstaller),
                ),
            ]
            .spacing(tokens::GAP_XS)
            .wrap(),
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    );
    // On extra-wide windows the right column packs cards masonry-style
    // (each column stacks at natural heights); otherwise they stack.
    let paired = widgets::extra_wide(studio);
    let right_items: Vec<Ui<'a>> = if paired {
        vec![widgets::masonry(
            true,
            studio.locale.rtl(),
            vec![
                (34.0, machine_card),
                (85.0, guest_tools(studio, theme)),
                (40.0, snapshots_card(studio, theme, enabled)),
                // Inspector and log travel together in the middle column,
                // inspector above the log: guest tools outgrew its old
                // weight estimate, and packing them separately put the
                // log in the middle column with the inspector under the
                // guest tools instead.
                (
                    23.0 + if studio.show_logs { 14.0 } else { 3.0 },
                    column![inspector_card(studio, theme), log_card(studio, theme),]
                        .spacing(tokens::GAP_MD)
                        .into(),
                ),
            ],
        )]
    } else {
        vec![
            machine_card,
            snapshots_card(studio, theme, enabled),
            guest_tools(studio, theme),
            inspector_card(studio, theme),
            log_card(studio, theme),
        ]
    };
    let base: Ui<'a> = row![
        column![
            preview_card(studio, theme, enabled),
            telemetry::card(studio, theme),
        ]
        .spacing(tokens::GAP_MD)
        .width(Length::Fixed(404.0)),
        t::scroll_box_dir(
            studio.locale.rtl(),
            column(right_items)
                .spacing(tokens::GAP_MD)
                .width(Length::Fill),
        ),
    ]
    .spacing(tokens::GAP_LG)
    .height(Length::Fill)
    .into();
    if studio.snapshots.start_confirm_installer {
        use crate::state::Load;

        let disk_usage = match &studio.snapshots.list {
            Load::Ready(list) => crate::ui::format::bytes(list.disk_actual_bytes),
            _ => tr.tr("dash-already-in-use"),
        };
        return shadcn_iced::alert_dialog::alert_dialog(base, true)
            .title(tr.tr("dash-boot-installer-title"))
            .description(tr.tr_args(
                "dash-boot-installer-desc",
                &crate::i18n::make_args([("usage", crate::i18n::owned_arg(disk_usage))]),
            ))
            // Escape/backdrop also sends the cancel message, so it must only
            // dismiss: ejecting on Escape would surprise. Eject stays one
            // click away on the callout behind this dialog.
            .cancel(tr.tr("dash-not-now"), Message::CancelStartConfirm)
            .action(
                tr.tr("dash-boot-installer-action"),
                Message::ConfirmInstallerBoot,
            )
            .into();
    }
    match &studio.snapshots.confirm {
        Some(crate::SnapshotConfirm::Restore(name)) => {
            shadcn_iced::alert_dialog::alert_dialog(base, true)
                .title(tr.tr_args(
                    "dash-restore-title",
                    &crate::i18n::make_args([("name", crate::i18n::str_arg(name))]),
                ))
                .description(tr.tr("dash-restore-desc"))
                .cancel(tr.tr("update-cancel"), Message::CancelSnapshotConfirm)
                .destructive_action(
                    tr.tr("dash-restore-action"),
                    Message::RestoreSnapshot(name.clone()),
                )
                .into()
        }
        Some(crate::SnapshotConfirm::Delete(name)) => {
            shadcn_iced::alert_dialog::alert_dialog(base, true)
                .title(tr.tr_args(
                    "dash-delete-title",
                    &crate::i18n::make_args([("name", crate::i18n::str_arg(name))]),
                ))
                .description(tr.tr("dash-delete-desc"))
                .cancel(tr.tr("update-cancel"), Message::CancelSnapshotConfirm)
                .destructive_action(
                    tr.tr("dash-delete-action"),
                    Message::DeleteSnapshot(name.clone()),
                )
                .into()
        }
        None => base,
    }
}

/// Dashboard banner for a newer subscribed engine build, mirroring the
/// app update card's offer/dismiss shape. Collapsed it shrinks to one
/// slim row; a downloaded-but-unapplied build shows why applying waits.
fn engine_update_banner<'a>(studio: &'a Studio, theme: &'a Theme) -> Option<Ui<'a>> {
    let tr = &studio.locale;
    let (candidate, current_id, ready) = match &studio.engine_update.state {
        EngineUpdateState::Idle => return None,
        EngineUpdateState::Available {
            candidate,
            current_id,
        } => (candidate, Some(current_id.as_str()), false),
        EngineUpdateState::ReadyToApply { candidate } => (candidate, None, true),
    };
    if !studio.engine_update.banner_open {
        return Some(
            row![
                t::badge(tr.tr("engine-update-available"), t::Tone::Warning),
                text(catalog::engine_label(candidate, &tr.translator)).size(13.0),
                t::icon_action(
                    "chevron-down",
                    tr.tr("engine-update-expand"),
                    Some(Message::ToggleEngineUpdateBanner),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .into(),
        );
    }
    let channel = candidate.channel.to_string();
    let body = if ready {
        tr.tr_args(
            "engine-update-ready-body",
            &crate::i18n::make_args([
                (
                    "new",
                    crate::i18n::owned_arg(catalog::engine_label(candidate, &tr.translator)),
                ),
                ("channel", crate::i18n::owned_arg(channel)),
            ]),
        )
    } else {
        tr.tr_args(
            "engine-update-available-body",
            &crate::i18n::make_args([
                (
                    "current",
                    crate::i18n::owned_arg(catalog::engine_label_from_id(
                        current_id.unwrap_or_default(),
                        &tr.translator,
                    )),
                ),
                (
                    "new",
                    crate::i18n::owned_arg(catalog::engine_label(candidate, &tr.translator)),
                ),
                ("channel", crate::i18n::owned_arg(channel)),
            ]),
        )
    };
    let installing = studio.engine_install.installing;
    let mut buttons: Vec<Ui<'a>> = vec![t::primary_enabled(
        tr.tr(if ready {
            "engine-update-apply"
        } else {
            "engine-update-install"
        }),
        (!installing).then_some(Message::InstallEngineUpdate),
    )];
    if installing {
        buttons.push(t::secondary(
            tr.tr("engine-cancel-download"),
            Message::CancelInstall,
        ));
    }
    buttons.push(t::secondary(
        tr.tr("engine-update-view"),
        Message::ViewEngineUpdate,
    ));
    buttons.push(t::icon_action(
        "x",
        tr.tr("engine-update-dismiss"),
        (!installing).then_some(Message::DismissEngineUpdate),
    ));
    buttons.push(t::icon_action(
        "chevron-down",
        tr.tr("engine-update-collapse"),
        Some(Message::ToggleEngineUpdateBanner),
    ));
    let wait_note = (ready && studio.vm.launched)
        .then(|| tr.tr("engine-update-running-note"))
        .or_else(|| {
            (ready && studio.suspend.info.is_some()).then(|| tr.tr("engine-update-suspended-note"))
        });
    Some(
        column![
            t::callout(tr.tr("engine-update-available"), body, "arrow-up"),
            format::maybe(candidate.built_at.as_deref().map(|built| {
                t::muted(
                    theme,
                    tr.tr_args(
                        "engine-update-meta",
                        &crate::i18n::make_args([
                            (
                                "date",
                                crate::i18n::owned_arg(catalog::human_date(built, &tr.translator)),
                            ),
                            (
                                "size",
                                crate::i18n::owned_arg(format::bytes(candidate.archive_size)),
                            ),
                        ]),
                    ),
                )
            })),
            format::maybe(
                candidate
                    .changelog
                    .as_deref()
                    .and_then(catalog::changelog_summary)
                    .map(|summary| t::muted(theme, summary))
            ),
            format::maybe(wait_note.map(|note| t::muted(theme, note))),
            row(buttons).spacing(tokens::GAP_SM).wrap(),
        ]
        .spacing(tokens::GAP_XS)
        .into(),
    )
}

/// Disk restore points of the stopped VM: take one before a risky change,
/// roll the disk back to it, or delete it when it is no longer needed.
///
/// Restore and delete are disabled while the VM runs because `qemu-img` needs
/// exclusive access to the image; the buttons say so instead of failing late.
fn snapshots_card<'a>(studio: &'a Studio, theme: &'a Theme, enabled: Actions) -> Ui<'a> {
    use crate::state::Load;

    let tr = &studio.locale;
    let busy = studio.snapshots.busy;
    let mut items: Vec<Ui<'a>> = vec![t::muted(theme, tr.tr("dash-snap-intro"))];
    match &studio.snapshots.list {
        Load::Idle => items.push(t::empty_state(
            tr.tr("dash-snap-not-loaded"),
            tr.tr("dash-snap-not-loaded-hint"),
            tr.tr("dash-refresh-list"),
            Message::ListSnapshots,
        )),
        Load::Loading { .. } => {
            items.push(t::skeleton_block(34.0));
            items.push(t::skeleton_block(34.0));
        }
        Load::Failed(error) => items.push(t::callout_destructive(
            tr.tr("dash-snap-list-failed"),
            error.clone(),
            "alert-circle",
        )),
        Load::Ready(list) => {
            items.push(t::muted(
                theme,
                tr.tr_args(
                    "dash-snap-summary",
                    &crate::i18n::make_args([
                        (
                            "used",
                            crate::i18n::owned_arg(crate::ui::format::bytes(
                                list.disk_actual_bytes,
                            )),
                        ),
                        (
                            "total",
                            crate::i18n::owned_arg(crate::ui::format::bytes(
                                list.disk_virtual_bytes,
                            )),
                        ),
                        (
                            "count",
                            crate::i18n::num_arg(
                                u64::try_from(list.snapshots.len()).unwrap_or(u64::MAX),
                            ),
                        ),
                    ]),
                ),
            ));
            if list.snapshots.is_empty() {
                items.push(t::muted(theme, tr.tr("dash-snap-none")));
            } else {
                let can_change = enabled.snapshot && !busy;
                let now_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs() as i64);
                let rtl = studio.locale.rtl();
                // Stacked per-snapshot blocks instead of a fixed-width
                // table: at windowed/fullscreen widths the table's
                // column widths overlapped and clipped, hiding the
                // action buttons. Each block reads as one metadata
                // entry: identity and actions on the first line, a
                // single joined meta line under it.
                for (index, snapshot) in list.snapshots.iter().enumerate() {
                    let restore_btn: Ui<'a> = t::secondary_enabled(
                        tr.tr("dash-restore"),
                        can_change.then(|| Message::AskRestoreSnapshot(snapshot.name.clone())),
                    );
                    let delete_btn: Ui<'a> = t::destructive_enabled(
                        tr.tr("dash-delete"),
                        can_change.then(|| Message::AskDeleteSnapshot(snapshot.name.clone())),
                    );
                    let action_items = if rtl {
                        vec![delete_btn, restore_btn]
                    } else {
                        vec![restore_btn, delete_btn]
                    };
                    // Shrink-wrapped "#id": t::muted is Fill-width and would
                    // claim half the row, pushing the name to mid-line.
                    let id_el: Ui<'a> = text(format!("#{}", snapshot.id))
                        .size(13.0)
                        .color(shadcn_iced::tokens(theme).palette.muted_foreground)
                        .into();
                    let mut line_items: Vec<Ui<'a>> =
                        vec![id_el, t::body(theme, snapshot.name.clone())];
                    if index == 0 {
                        line_items.push(t::badge(tr.tr("dash-snap-latest"), t::Tone::Success));
                    }
                    line_items.push(row(action_items).spacing(tokens::GAP_XS).into());
                    if rtl {
                        line_items.reverse();
                    }
                    let line1: Ui<'a> = row(line_items)
                        .spacing(tokens::GAP_XS)
                        .align_y(iced::Alignment::Center)
                        .into();
                    let vm_state = if snapshot.vm_state_bytes > 0 {
                        tr.tr_args(
                            "dash-snap-with-state",
                            &crate::i18n::make_args([(
                                "size",
                                crate::i18n::owned_arg(crate::ui::format::bytes(
                                    snapshot.vm_state_bytes,
                                )),
                            )]),
                        )
                    } else {
                        tr.tr("dash-snap-disk-only")
                    };
                    let meta = format!(
                        "{} · {} · {}",
                        snapshot_created_short(snapshot.created_at_unix, &snapshot.created_label,),
                        snapshot_age_label(snapshot.created_at_unix, now_unix, &tr.translator),
                        vm_state,
                    );
                    items.push(
                        column![line1, t::muted(theme, meta)]
                            .spacing(tokens::GAP_2XS)
                            .into(),
                    );
                }
            }
        }
    }
    let has_snapshots =
        matches!(&studio.snapshots.list, Load::Ready(list) if !list.snapshots.is_empty());
    if has_snapshots {
        items.push(t::muted(theme, tr.tr("dash-snap-compact-hint")));
    }
    let compactable = enabled.snapshot
        && !busy
        && matches!(&studio.snapshots.list, Load::Ready(list) if list.snapshots.is_empty());
    items.push(
        container(widgets::field(
            studio.locale.rtl(),
            tr.tr("cfg-name"),
            &studio.snapshots.name,
            tr.tr("dash-snap-name-ph"),
            |value| Message::Edit(crate::Field::SnapshotName, value),
        ))
        .width(Length::Fill)
        .into(),
    );
    items.push(
        row![
            t::secondary_enabled(
                tr.tr("dash-snap-take"),
                (enabled.snapshot && !busy).then_some(Message::SnapshotVm),
            ),
            t::secondary_enabled(
                tr.tr("dash-snap-compact"),
                compactable.then_some(Message::CompactDisk),
            ),
            t::secondary_enabled(
                tr.tr("dash-refresh-list"),
                (!busy).then_some(Message::ListSnapshots),
            ),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        .into(),
    );
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-snap-eyebrow"),
        tr.tr("dash-snap-title"),
        "",
        column(items).spacing(tokens::GAP_SM).into(),
    )
}

/// This host's primary LAN address, for showing where a forward that binds
/// every interface can be reached. A UDP socket's local address after
/// connecting (which sends nothing) is the route's source address; none
/// here means no route was found.
fn primary_lan_ipv4() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

/// The name a forward is shown under: the service it is one of the presets
/// for, or custom where the user made it.
fn forward_label(
    forward: &reims_core::prelude::GuestForward,
    tr: &crate::i18n::Translator,
) -> String {
    use reims_core::prelude::{ForwardBind, GuestForward};
    if *forward == GuestForward::ssh_loopback() {
        String::from("SSH")
    } else if *forward == GuestForward::smb_lan() {
        tr.format("dash-fwd-file-sharing")
    } else if *forward == GuestForward::screen_sharing_lan() {
        String::from("Screen Sharing")
    } else if forward.bind == ForwardBind::All {
        tr.format("dash-fwd-custom-net")
    } else {
        tr.format("dash-fwd-custom-pc")
    }
}

/// Forwarded host ports, editable: the configured forwards with what
/// reaches them, one-click presets not yet added, and a small form for a
/// custom one. Every edit saves the VM config at once and applies at the
/// next start (the stale-registration check re-registers then).
fn network_editor<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    use reims_core::prelude::{ForwardBind, GuestForward};
    let forwards: Vec<GuestForward> = studio
        .vm_config
        .as_ref()
        .map(|config| config.forwards.clone())
        .unwrap_or_default();
    let tr = &studio.locale;
    let lan_ip = primary_lan_ipv4();
    let mut rows: Vec<Ui<'a>> = vec![t::muted(theme, tr.tr("dash-net-title"))];
    if forwards.is_empty() {
        rows.push(t::muted(theme, tr.tr("dash-net-none")));
    }
    for (index, forward) in forwards.iter().enumerate() {
        let reachable = match forward.bind {
            ForwardBind::Loopback => format!("127.0.0.1:{}", forward.host_port),
            ForwardBind::All => match &lan_ip {
                Some(ip) => format!("{ip}:{}", forward.host_port),
                None => format!("this PC:{}", forward.host_port),
            },
        };
        let scope = tr.tr(match forward.bind {
            ForwardBind::Loopback => "dash-scope-pc",
            ForwardBind::All => "dash-scope-net",
        });
        rows.push(raised_row(
            theme,
            row![
                t::body(
                    theme,
                    tr.tr_args(
                        "dash-fwd-line",
                        &crate::i18n::make_args([
                            (
                                "label",
                                crate::i18n::owned_arg(forward_label(forward, &tr.translator,))
                            ),
                            ("addr", crate::i18n::owned_arg(reachable)),
                            ("port", crate::i18n::num_arg(u64::from(forward.guest_port))),
                        ]),
                    )
                ),
                t::secondary(scope, Message::CycleForwardBind(index)),
                t::secondary(tr.tr("dash-remove"), Message::RemoveForward(index)),
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            .into(),
        ));
    }
    let presets = [
        (0usize, tr.tr("dash-add-ssh"), GuestForward::ssh_loopback()),
        (1, tr.tr("dash-add-file-sharing"), GuestForward::smb_lan()),
        (
            2,
            tr.tr("dash-add-screen-sharing"),
            GuestForward::screen_sharing_lan(),
        ),
    ];
    let mut preset_buttons: Vec<Ui<'a>> = Vec::new();
    for (kind, label, preset) in presets {
        if !forwards.contains(&preset) {
            preset_buttons.push(t::secondary(label, Message::AddPresetForward(kind)));
        }
    }
    if !preset_buttons.is_empty() {
        rows.push(row(preset_buttons).spacing(tokens::GAP_SM).wrap().into());
    }
    rows.push(widgets::field(
        studio.locale.rtl(),
        tr.tr("dash-host-port"),
        &studio.bridge.forward_draft_host,
        "8080",
        Message::ForwardDraftHost,
    ));
    rows.push(widgets::field(
        studio.locale.rtl(),
        tr.tr("dash-guest-port"),
        &studio.bridge.forward_draft_guest,
        "80",
        Message::ForwardDraftGuest,
    ));
    rows.push(
        row![
            checkbox(studio.bridge.forward_draft_udp)
                .label("UDP")
                .on_toggle(Message::ForwardDraftUdp),
            checkbox(studio.bridge.forward_draft_all)
                .label(tr.tr("dash-every-interface"))
                .on_toggle(Message::ForwardDraftAll),
            t::secondary(tr.tr("dash-add-forward"), Message::AddForward),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        .into(),
    );
    rows.push(t::muted(theme, tr.tr("dash-net-note")));
    if forwards
        .iter()
        .any(|forward| forward.bind == ForwardBind::All)
    {
        rows.push(t::muted(theme, tr.tr("dash-net-firewall-note")));
    }
    t::inset_panel(theme, column(rows).spacing(tokens::GAP_XS))
}

/// One raised plaquette inside a recessed panel: the card surface with
/// the card border, so a configured forward reads as a thing of its own
/// sitting in the panel's groove instead of another line of text.
fn raised_row<'a>(theme: &'a Theme, content: Ui<'a>) -> Ui<'a> {
    let palette = tokens(theme).palette;
    container(content)
        .padding(iced::Padding {
            top: 6.0,
            bottom: 6.0,
            left: 10.0,
            right: 10.0,
        })
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.card)),
            border: iced::Border {
                color: palette.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// Shared folder, clipboard bootstrap and bridge address: the tools a user
/// actually reaches for while macOS is running.
fn guest_tools<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let share = studio.portable_root.join("share").display().to_string();
    let incoming = studio
        .portable_root
        .join("share")
        .join("incoming")
        .display()
        .to_string();
    let bridge_port = studio.form.bridge_port.trim();
    let bridge_url = format!("http://{}:{bridge_port}", crate::constants::SLIRP_GATEWAY);
    let dav_url = format!("{bridge_url}/dav");
    let bootstrap = format!("curl -fsS {bridge_url}/bootstrap | sh");
    let tr = &studio.locale;
    let (bridge_state, bridge_tone) = if studio.vm.launched && studio.bridge.healthy {
        (tr.tr("dash-bridge-running"), t::Tone::Success)
    } else if studio.vm.launched {
        (tr.tr("dash-bridge-unreachable"), t::Tone::Warning)
    } else {
        (tr.tr("dash-bridge-starts"), t::Tone::Info)
    };
    // Clipboard block: what sync needs from the guest, stated plainly.
    // The agent proves itself by pushing guest-originated text
    // (`agent_active`); until then the one-time Terminal setup is shown.
    let clipboard_status: Ui<'a> = if studio.bridge.agent_active {
        row![
            t::badge(tr.tr("dash-clip-active"), t::Tone::Success),
            t::muted(theme, tr.tr("dash-clip-active-hint")),
        ]
        .spacing(tokens::GAP_XS)
        .wrap()
        .into()
    } else if studio.vm.launched && studio.bridge.healthy {
        column![
            t::badge(tr.tr("dash-clip-needs-setup"), t::Tone::Warning),
            t::muted(theme, tr.tr("dash-clip-setup-hint")),
        ]
        .spacing(tokens::GAP_XS)
        .into()
    } else {
        t::muted(theme, tr.tr("dash-clip-stopped-hint"))
    };
    let network = network_editor(studio, theme);
    let body: Ui<'a> = column![
        row![
            t::badge(bridge_state, bridge_tone),
            t::muted(theme, tr.tr("dash-tools-intro")),
        ]
        .spacing(tokens::GAP_XS)
        .wrap(),
        t::muted(theme, tr.tr("dash-tools-clipboard")),
        clipboard_status,
        format::maybe((!studio.bridge.agent_active).then(|| t::code(theme, bootstrap.clone()))),
        format::maybe((!studio.bridge.agent_active).then(|| {
            row![
                t::secondary(
                    tr.tr("dash-copy-command"),
                    Message::CopyText(bootstrap.clone())
                ),
                t::secondary_enabled(
                    tr.tr("dash-type-into-guest"),
                    studio.vm.launched.then_some(Message::TypeGuestSetup),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap()
            .into()
        })),
        network,
        format::maybe(studio.bridge.network_report.as_ref().map(|report| {
            let lines = report.trim().replace('\n', " · ");
            column![
                t::muted(theme, tr.tr("dash-guest-network")),
                t::muted(theme, lines),
            ]
            .spacing(tokens::GAP_XS)
            .into()
        })),
        format::maybe(studio.bridge.guest_activity.as_ref().map(|activity| {
            column![
                format::maybe(activity.frontmost_app.as_ref().map(|app| {
                    widgets::kv(
                        theme,
                        studio.locale.rtl(),
                        tr.tr("dash-kv-frontmost"),
                        app.clone(),
                    )
                })),
                format::maybe(activity.window_count.map(|count| {
                    widgets::kv(
                        theme,
                        studio.locale.rtl(),
                        tr.tr("dash-kv-guest-windows"),
                        count.to_string(),
                    )
                })),
            ]
            .spacing(tokens::GAP_XS)
            .into()
        })),
        t::divider(),
        t::muted(theme, tr.tr("dash-tools-share-title")),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-kv-on-this-pc"),
            share.clone()
        ),
        t::muted(theme, tr.tr("dash-share-mount-note")),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-kv-incoming"),
            incoming.clone()
        ),
        t::muted(theme, tr.tr("dash-share-incoming-note")),
        row![
            t::secondary(tr.tr("dash-open-share"), Message::OpenPath(share)),
            t::secondary(tr.tr("dash-open-incoming"), Message::OpenPath(incoming)),
        ]
        .spacing(tokens::GAP_SM)
        .wrap(),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-kv-guest-url"),
            bridge_url
        ),
        t::muted(theme, tr.tr("dash-bridge-portal-note")),
        widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-dav"), dav_url),
        t::muted(theme, tr.tr("dash-dav-note")),
    ]
    .spacing(tokens::GAP_SM)
    .into();
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-tools-eyebrow"),
        tr.tr("dash-tools-title"),
        "",
        body,
    )
}

/// Session details that are cheap to show and expensive to dig out by hand.
fn inspector_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let graphics = studio.vm_config.as_ref().map_or_else(
        || tr.tr("dash-insp-no-vm-toml"),
        |config| format!("{:?}", config.graphics),
    );
    let disk = studio.vm_config.as_ref().map_or_else(
        || tr.tr("dash-unknown"),
        |config| format!("{:?}", config.disk_bus),
    );
    let cpu = studio.metrics.host.as_ref().map_or_else(
        || tr.tr("dash-insp-not-sampled"),
        |metrics| {
            tr.tr_args(
                "dash-insp-cpu",
                &crate::i18n::make_args([
                    (
                        "l",
                        crate::i18n::num_arg(u64::try_from(metrics.logical_cpus).unwrap_or(0)),
                    ),
                    (
                        "p",
                        crate::i18n::num_arg(
                            u64::try_from(metrics.physical_cpus.unwrap_or(0)).unwrap_or(0),
                        ),
                    ),
                ]),
            )
        },
    );
    let qmp = studio.vm.status.clone().unwrap_or_else(|| {
        if studio.vm.launched {
            tr.tr("dash-insp-qmp-no-reply")
        } else {
            tr.tr("dash-insp-qmp-not-queried")
        }
    });
    let suspended = studio.suspend.info.as_ref().map_or_else(
        || tr.tr("act-no"),
        |info| {
            format!(
                "{} · {}",
                crate::suspend::format_unix_label(info.created_at_unix),
                crate::ui::format::bytes(info.vmstate_size),
            )
        },
    );
    let specs: Ui<'a> = if widgets::wide(studio) {
        column![
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("dash-kv-graphics"),
                    graphics
                ),
                widgets::kv_cell(theme, studio.locale.rtl(), tr.tr("dash-kv-disk"), disk),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(theme, studio.locale.rtl(), tr.tr("dash-kv-cpu"), cpu),
                widgets::kv_cell(theme, studio.locale.rtl(), tr.tr("dash-kv-qmp"), qmp),
            ]
            .spacing(tokens::GAP_LG),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-suspended"),
                suspended
            ),
        ]
        .spacing(tokens::GAP_XS)
        .into()
    } else {
        column![
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-graphics"),
                graphics
            ),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-disk"), disk),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-cpu"), cpu),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-qmp"), qmp),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-suspended"),
                suspended
            ),
        ]
        .spacing(tokens::GAP_XS)
        .into()
    };
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-insp-eyebrow"),
        tr.tr("dash-insp-title"),
        "vm.toml",
        t::inset_panel(theme, specs),
    )
}

/// The launcher log is a troubleshooting tool, not home-screen content: it
/// stays collapsed to one line until the user asks for the full buffer.
fn log_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let toggle = t::icon_action(
        if studio.show_logs {
            "chevron-up"
        } else {
            "chevron-down"
        },
        if studio.show_logs {
            tr.tr("dash-log-hide")
        } else {
            tr.tr("dash-log-show")
        },
        Some(Message::ToggleLogs),
    );
    let summary = if studio.logs.is_empty() {
        tr.tr("dash-log-empty")
    } else {
        studio.logs.page(studio.logs.len() - 1, 1)
    };
    let header: Ui<'a> = row![
        container(t::muted(theme, summary)).width(Length::Fill),
        toggle,
    ]
    .spacing(tokens::GAP_SM)
    .align_y(iced::Alignment::Center)
    .into();
    let mut items: Vec<Ui<'a>> = vec![header];
    if studio.show_logs {
        // The log always shows its last page: earlier pages stay one
        // copy away (CopyLogs copies the whole journal), so a page
        // slider would only let the view drift from the newest lines.
        let last_page = studio.logs.len().saturating_sub(crate::LOG_LINES);
        let log_page = last_page;
        items.push(
            column![
                // Fixed height, not Fill: a Fill-height scroll area inside
                // the masonry column measured against an unbounded parent
                // collapsed the whole column's layout.
                t::list_tray(
                    theme,
                    container(t::scroll_box_dir(
                        studio.locale.rtl(),
                        text(studio.logs.page(log_page, crate::LOG_LINES))
                            .size(12.0)
                            .font(iced::Font::MONOSPACE)
                            .width(Length::Fill)
                            // Log lines are LTR data (commands, paths,
                            // timestamps) even in an RTL locale; left
                            // alignment keeps their bidi order sane.
                            .align_x(iced::alignment::Horizontal::Left),
                    ))
                    .height(Length::Fixed(220.0))
                    .width(Length::Fill),
                ),
                widgets::action_bar(
                    studio.locale.rtl(),
                    Vec::new(),
                    vec![
                        t::secondary(
                            tr.tr(if studio.paused {
                                "dash-log-resume"
                            } else {
                                "dash-log-pause"
                            }),
                            Message::Pause
                        ),
                        t::secondary(
                            tr.tr("dash-log-latest"),
                            Message::LogPage(page_position(last_page)),
                        ),
                        t::secondary(tr.tr("dash-log-copy"), Message::CopyLogs),
                    ],
                ),
            ]
            .spacing(tokens::GAP_SM)
            .into(),
        );
    }
    t::card(
        studio.locale.rtl(),
        tr.tr("dash-log-title"),
        column(items).spacing(tokens::GAP_SM).into(),
    )
}

/// The monitor-art SVG handle, parsed once for the process.
///
/// Minting the handle per frame made the renderer treat the bezel as a
/// new image on every redraw — the same flashing the welcome banner had.
fn monitor_handle() -> iced::widget::svg::Handle {
    static HANDLE: std::sync::OnceLock<iced::widget::svg::Handle> = std::sync::OnceLock::new();
    HANDLE
        .get_or_init(|| iced::widget::svg::Handle::from_memory(MONITOR))
        .clone()
}

/// Monitor art with the live screen layered inside its display rectangle.
fn preview_card<'a>(studio: &'a Studio, theme: &'a Theme, enabled: Actions) -> Ui<'a> {
    let tr = &studio.locale;
    // `t::muted` is a Fill-width, start-aligned text: inside the centered
    // no-frame column it rendered hard left. Build the centered variant
    // locally so the waiting / no-frame lines sit in the frame's middle.
    let centered_muted = |value: String| -> Ui<'a> {
        text(value)
            .size(13.0)
            .color(shadcn_iced::tokens(theme).palette.muted_foreground)
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Center)
            .into()
    };
    let screen: Ui<'_> = match &studio.preview.frame {
        Some(frame) => Image::new(frame.handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        None => {
            let content: Ui<'_> = if studio.vm.launched {
                column![centered_muted(tr.tr("dash-preview-waiting"))]
                    .spacing(tokens::GAP_XS)
                    .align_x(iced::Alignment::Center)
                    .into()
            } else {
                column![
                    t::icon_action(
                        "monitor-off",
                        tr.tr("dash-preview-stopped-tip"),
                        enabled.start.then_some(Message::StartVm),
                    ),
                    centered_muted(tr.tr("dash-preview-no-frame")),
                ]
                .spacing(tokens::GAP_XS)
                .align_x(iced::Alignment::Center)
                .into()
            };
            container(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(iced::Alignment::Center)
                .align_y(iced::Alignment::Center)
                .style(move |theme: &Theme| container::Style {
                    background: Some(Background::Color(t::recessed(theme))),
                    ..container::Style::default()
                })
                .into()
        }
    };
    let screen_width = MONITOR_SIZE * SCREEN_W;
    let screen_height = MONITOR_SIZE * SCREEN_H;
    let bezel = container(
        Svg::new(monitor_handle())
            .width(MONITOR_SIZE)
            .height(MONITOR_SIZE),
    )
    .width(MONITOR_SIZE)
    .height(MONITOR_SIZE);
    let overlay = container(container(screen).width(screen_width).height(screen_height))
        .width(MONITOR_SIZE)
        .height(MONITOR_SIZE)
        .padding(Padding {
            left: MONITOR_SIZE * SCREEN_X,
            top: MONITOR_SIZE * SCREEN_Y,
            ..Padding::ZERO
        });
    let caption = if studio.vm.launched
        && let Some(error) = &studio.preview.error
    {
        t::muted(
            theme,
            tr.tr_args(
                "dash-preview-error",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
            ),
        )
    } else if studio.vm.launched {
        t::muted(theme, tr.tr("dash-preview-live"))
    } else if studio.preview.frame.is_some() {
        t::muted(theme, tr.tr("dash-preview-last"))
    } else {
        t::muted(theme, tr.tr("dash-preview-starts"))
    };
    // Shrink-wrapped: the card's own height is the monitor art plus caption,
    // never the leftover height of the surrounding column.
    container(t::card(
        studio.locale.rtl(),
        tr.tr("dash-preview-title"),
        column![
            container(
                Stack::with_children([bezel.into(), overlay.into()])
                    .width(MONITOR_SIZE)
                    .height(MONITOR_SIZE),
            )
            .width(Length::Fill)
            .align_x(iced::Alignment::Center),
            container(caption)
                .width(Length::Fill)
                .align_x(iced::Alignment::Center),
        ]
        .spacing(tokens::GAP_XS)
        .into(),
    ))
    .width(Length::Fill)
    .height(Length::Shrink)
    .into()
}

#[cfg(test)]
mod tests {
    use crate::Message;
    use crate::Studio;
    use crate::ui::screens::dashboard::MONITOR_SIZE;
    use crate::ui::screens::dashboard::SCREEN_H;
    use crate::ui::screens::dashboard::SCREEN_W;
    use crate::ui::screens::dashboard::SCREEN_X;
    use crate::ui::screens::dashboard::SCREEN_Y;
    use crate::ui::screens::dashboard::installer_boot_warning;
    use crate::ui::screens::dashboard::snapshot_age_label;
    use crate::ui::screens::dashboard::snapshot_created_short;
    use crate::ui::screens::dashboard::uptime;
    use reims_core::prelude::VmConfig;
    use std::time::Instant;

    use crate::ActionKind;
    use crate::state::Load;

    fn installed_studio(root: &std::path::Path) -> Studio {
        let mut studio = crate::test_support::boot_with_root(root);
        let mut config = VmConfig::new(studio.vm_name.clone());
        config.installer_attached = true;
        studio.vm_config = Some(config);
        studio.snapshots.list = Load::Ready(crate::snapshot::SnapshotList {
            snapshots: Vec::new(),
            disk_actual_bytes: 1 << 30,
            disk_virtual_bytes: 128 << 30,
            format: String::from("qcow2"),
        });
        studio
    }

    #[test]
    fn uptime_has_readable_units() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let now = Instant::now();
        assert_eq!(uptime(now, &tr), "0s");
        assert_eq!(
            uptime(now - std::time::Duration::from_secs(75), &tr),
            "1m 15s"
        );
        assert_eq!(
            uptime(now - std::time::Duration::from_secs(3725), &tr),
            "1h 2m"
        );
    }

    #[test]
    fn snapshot_age_labels_are_human_readable() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let now = 1_700_000_000;
        assert_eq!(snapshot_age_label(0, now, &tr), "unknown");
        assert_eq!(snapshot_age_label(now, now, &tr), "just now");
        assert_eq!(snapshot_age_label(now - 300, now, &tr), "5 min ago");
        assert_eq!(snapshot_age_label(now - 7_200, now, &tr), "2 h ago");
        assert_eq!(snapshot_age_label(now - 86_400, now, &tr), "yesterday");
        assert_eq!(snapshot_age_label(now - 10 * 86_400, now, &tr), "10 d ago");
        assert_eq!(snapshot_age_label(now - 90 * 86_400, now, &tr), "3 mo ago");
        assert_eq!(snapshot_age_label(now - 800 * 86_400, now, &tr), "2 y ago");
        assert_eq!(snapshot_age_label(now + 50, now, &tr), "just now");
    }

    #[test]
    fn snapshot_created_short_drops_seconds_and_falls_back() {
        // 1_700_000_000 is 2023-11-14 22:13:20 UTC; seconds drop off.
        assert_eq!(
            snapshot_created_short(1_700_000_000, "ignored"),
            "2023-11-14 22:13"
        );
        // No usable timestamp: the recorded label is shown as-is.
        assert_eq!(
            snapshot_created_short(0, "2026-01-02 03:04:05"),
            "2026-01-02 03:04:05"
        );
        assert_eq!(snapshot_created_short(-5, "recorded"), "recorded");
    }

    #[test]
    fn the_screen_overlay_stays_inside_the_monitor_art() {
        let width = MONITOR_SIZE * SCREEN_W;
        let height = MONITOR_SIZE * SCREEN_H;
        assert!(MONITOR_SIZE * SCREEN_X + width <= MONITOR_SIZE);
        assert!(MONITOR_SIZE * SCREEN_Y + height <= MONITOR_SIZE);
        assert!(width > 200.0 && height > 100.0);
    }

    #[test]
    fn installer_boot_warning_requires_attached_installer_and_installed_disk() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = installed_studio(directory.path());
        assert!(
            installer_boot_warning(&studio),
            "attached installer + 1 GiB disk + stopped VM must warn"
        );

        if let Load::Ready(list) = &mut studio.snapshots.list {
            list.disk_actual_bytes = 200 * 1024;
        }
        assert!(
            !installer_boot_warning(&studio),
            "a fresh ~200 KiB disk is a first install, not an installed system"
        );

        if let Load::Ready(list) = &mut studio.snapshots.list {
            list.disk_actual_bytes = 1 << 30;
        }
        studio
            .vm_config
            .as_mut()
            .expect("installer config")
            .installer_attached = false;
        assert!(
            !installer_boot_warning(&studio),
            "no attached installer means the installed system boots"
        );

        studio
            .vm_config
            .as_mut()
            .expect("installer config")
            .installer_attached = true;
        studio.vm.launched = true;
        assert!(
            !installer_boot_warning(&studio),
            "a launched VM is already booting whatever it booted"
        );

        studio.vm.launched = false;
        let mut suspended = crate::test_support::suspended_info(&studio);
        suspended.media.clear();
        studio.suspend.info = Some(suspended);
        assert!(
            !installer_boot_warning(&studio),
            "a suspended VM resumes its saved state, not a fresh boot"
        );
    }

    #[test]
    fn start_vm_asks_before_booting_installer_over_installed_system() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = installed_studio(directory.path());

        // A plain start is gated: no launch job may be pending yet.
        let _ = crate::update(&mut studio, Message::StartVm);
        assert!(studio.snapshots.start_confirm_installer);
        assert!(studio.pending_action.is_none());

        // Cancelling clears only the confirmation.
        let _ = crate::update(&mut studio, Message::CancelStartConfirm);
        assert!(!studio.snapshots.start_confirm_installer);
        assert!(studio.pending_action.is_none());

        // Ejecting from the dialog clears the flag on the success path.
        let _ = crate::update(&mut studio, Message::StartVm);
        assert!(studio.snapshots.start_confirm_installer);
        let vm_dir = directory.path().join("vms").join(&studio.vm_name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let config = VmConfig::new(studio.vm_name.clone());
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize vm.toml"),
        )
        .expect("write vm.toml");
        let _ = crate::update(&mut studio, Message::EjectInstaller);
        assert!(!studio.snapshots.start_confirm_installer);
        assert!(
            studio
                .vm_config
                .as_ref()
                .is_some_and(|config| !config.installer_attached)
        );

        // Confirming boots the installer: flag cleared, launch job pending.
        studio
            .vm_config
            .as_mut()
            .expect("installer config")
            .installer_attached = true;
        let _ = crate::update(&mut studio, Message::StartVm);
        assert!(studio.snapshots.start_confirm_installer);
        let _ = crate::update(&mut studio, Message::ConfirmInstallerBoot);
        assert!(!studio.snapshots.start_confirm_installer);
        assert_eq!(
            studio.pending_action.as_ref().map(|job| job.kind),
            Some(ActionKind::Launch)
        );
    }
}
