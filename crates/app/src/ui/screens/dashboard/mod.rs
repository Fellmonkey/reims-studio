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

mod autoinstall;
mod engine_update;
mod guest_tools;
mod inspector;
mod network;
mod preview;
mod snapshots;

use iced::advanced::Widget as _;
use std::time::Instant;

use iced::widget::{column, row, text};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, telemetry, tokens, widgets};
use crate::{Message, Studio, catalog, selected};

pub(crate) use autoinstall::{autoinstall_configured, autoinstall_status_and_controls};
use autoinstall::{autoinstall_panel, should_show_autoinstall_panel};
use engine_update::engine_update_banner;
pub(crate) use guest_tools::bootstrap_command;
use guest_tools::guest_tools;
use inspector::{inspector_card, log_card};
use preview::preview_card;
use snapshots::snapshots_card;

#[cfg(test)]
pub(crate) use preview::{MONITOR_SIZE, SCREEN_H, SCREEN_W, SCREEN_X, SCREEN_Y};
#[cfg(test)]
pub(crate) use snapshots::{snapshot_age_label, snapshot_created_short};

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
    /// The running VM can be stopped and started again.
    pub restart: bool,
    /// The running VM's guest window can go fullscreen.
    pub fullscreen: bool,
    /// The running VM can be powered off at once.
    pub force_stop: bool,
    /// The stopped VM can be deleted (a suspend snapshot does not block).
    pub delete: bool,
}

/// Whether fullscreen can be offered in a display session:
/// native Wayland exposes no window to fullscreen, so the button stays
/// disabled there; XWayland and every non-Linux session keep it.
/// Delegates the decision to the one platform spelling of the
/// native-Wayland predicate (empty values already count as unset).
fn fullscreen_session_supported(wayland_display: bool, x11_display: bool) -> bool {
    !reims_platform::guest_window_session_is_wayland(wayland_display, x11_display)
}

/// Computes the enabled dashboard actions from the cached state.
pub(crate) fn actions(studio: &Studio) -> Actions {
    let suspended = studio.suspend.info.is_some();
    // Work already in flight: a launch/restart job, a deletion, or a
    // snapshot/suspend migration. Restart and delete refuse to pile onto
    // it; force-stop stays offered while launched (it is the escape hatch
    // for a wedged guest).
    let busy = studio.snapshots.busy
        || studio.suspend.busy
        || studio.vm.deleting
        || studio.pending_action.as_ref().is_some_and(|job| {
            matches!(
                job.kind,
                crate::ActionKind::Launch | crate::ActionKind::Restart
            )
        });
    // A VM being deleted accepts no lifecycle action at all: the deletion
    // owns its disk and registration, so start/stop/snapshot/eject/suspend
    // would race it (the start handler has its own guard; the rest do not).
    let deleting = studio.vm.deleting;
    Actions {
        start: !deleting && !studio.vm.launched && !suspended,
        stop: !deleting && studio.vm.launched,
        status: !deleting && studio.vm.launched,
        snapshot: !deleting && !studio.vm.launched && !suspended,
        eject: !deleting
            && !suspended
            && studio
                .vm_config
                .as_ref()
                .is_some_and(|config| config.installer_attached),
        suspend: !deleting
            && studio.vm.launched
            && studio.suspend.supported
            && !studio.suspend.busy
            && !suspended,
        resume: !deleting && suspended && !studio.vm.launched && !studio.suspend.busy,
        discard: !deleting && suspended && !studio.vm.launched && !studio.suspend.busy,
        restart: !deleting && studio.vm.launched && !busy,
        fullscreen: !deleting
            && studio.vm.launched
            && (!cfg!(target_os = "linux")
                // Empty display variables count as unset — the one
                // platform session spelling (guest_window_session_is_wayland).
                || fullscreen_session_supported(
                    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()),
                    std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
                )),
        force_stop: !deleting && studio.vm.launched,
        delete: !deleting && !studio.vm.launched && !busy,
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
                        crate::i18n::owned_arg(crate::ui::screens::engine::channel_label(
                            tr,
                            engine.channel,
                        )),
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
        ._boxed()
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
        ._boxed()
    };
    let (verdict, verdict_tone) =
        format::verdict(studio.doctor.report.as_ref(), &studio.locale.translator);
    let (installer_text, installer_tone) =
        format::badge_for(&studio.installer.state, &studio.locale.translator);
    let enabled = actions(studio);
    let (state_text, state_tone) = state(studio, &tr.translator);
    // Danger row under the action bar: deleting the VM is the one
    // destructive machine operation, kept apart from the lifecycle buttons
    // with its keep-files switch beside it.
    let keep_switch: Ui<'a> = shadcn_iced::switch::switch(studio.vm.delete_keep_files)
        .on_toggle(Message::ToggleDeleteKeepFiles)
        .into();
    let danger_row: Ui<'a> = row![
        row![
            t::muted_inline(theme, tr.tr("dash-keep-files")),
            keep_switch,
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center),
        t::destructive_enabled(
            tr.tr("dash-delete-vm"),
            enabled.delete.then_some(Message::AskDeleteVm),
        ),
    ]
    .spacing(tokens::GAP_MD)
    .align_y(iced::Alignment::Center)
    .wrap()
    ._boxed();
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
                    ._boxed(),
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
                let name_el: Ui<'a> = text(&studio.vm.name).size(20.0)._boxed();
                let badge_el: Ui<'a> = t::badge(state_text, state_tone);
                let items = if studio.locale.rtl() {
                    vec![badge_el, name_el]
                } else {
                    vec![name_el, badge_el]
                };
                row(items)
                    .spacing(tokens::GAP_MD)
                    .align_y(iced::Alignment::Center)
                    .wrap()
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
            // Lifecycle row: one primary start/stop/resume next to the
            // running-VM controls, kept apart from the utility icons below.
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
                t::secondary_icon(
                    tr.tr("dash-suspend"),
                    "pause",
                    enabled.suspend.then_some(Message::SuspendVm),
                ),
                t::secondary_icon(
                    tr.tr("act-restart-vm"),
                    "rotate-ccw",
                    enabled.restart.then_some(Message::RestartVm),
                ),
                t::secondary_icon(
                    tr.tr("act-fullscreen-vm"),
                    "maximize",
                    enabled.fullscreen.then_some(Message::ToggleFullscreen),
                ),
                t::secondary_icon(
                    tr.tr("act-force-stop-vm"),
                    "octagon-alert",
                    enabled.force_stop.then_some(Message::AskForceStopVm),
                ),
            ]
            .spacing(tokens::GAP_XS)
            .wrap(),
            // Utilities: disk snapshot, saved-state discard, status
            // refresh, installer eject/prepare.
            row![
                t::icon_action(
                    "camera",
                    tr.tr("dash-tip-snapshot"),
                    enabled.snapshot.then_some(Message::SnapshotVm),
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
            danger_row,
        ]
        .spacing(tokens::GAP_SM)
        ._boxed(),
    );
    // On extra-wide windows the right column packs cards masonry-style
    // (each column stacks at natural heights); otherwise they stack.
    // The preview column is a fixed 404px, so keep it side by side with the
    // cards from the normal two-column width (1024px) upward; only narrower
    // windows stack everything into one scroll column. Masonry pairing of
    // the cards themselves still waits for the extra-wide width.
    let paired = widgets::extra_wide(studio);
    let side_by_side = widgets::wide(studio);
    let right_items: Vec<Ui<'a>> = if paired {
        let mut cards: Vec<(f32, Ui<'a>)> = vec![
            (34.0, machine_card),
            (85.0, guest_tools(studio, theme)),
            (40.0, snapshots_card(studio, theme, enabled)),
        ];
        if should_show_autoinstall_panel(studio) {
            cards.push((30.0, autoinstall_panel(studio, theme)));
        }
        // Inspector and log travel together in the middle column,
        // inspector above the log: guest tools outgrew its old
        // weight estimate, and packing them separately put the
        // log in the middle column with the inspector under the
        // guest tools instead.
        cards.push((
            23.0 + if studio.logs_ui.show_logs {
                8.0 + studio.logs_ui.height_px / 24.0
            } else {
                3.0
            },
            column![inspector_card(studio, theme), log_card(studio, theme),]
                .spacing(tokens::GAP_MD)
                ._boxed(),
        ));
        vec![widgets::masonry(true, studio.locale.rtl(), cards)]
    } else {
        let mut cards: Vec<Ui<'a>> = vec![
            machine_card,
            snapshots_card(studio, theme, enabled),
            guest_tools(studio, theme),
        ];
        if should_show_autoinstall_panel(studio) {
            cards.push(autoinstall_panel(studio, theme));
        }
        cards.push(inspector_card(studio, theme));
        cards.push(log_card(studio, theme));
        cards
    };
    let base: Ui<'a> = if side_by_side {
        row![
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
        ._boxed()
    } else {
        // Below the two-column width: stack the preview and telemetry over
        // the cards in one scroll area instead of squeezing the cards into
        // the strip beside a fixed-width preview column.
        let mut stacked: Vec<Ui<'a>> = vec![
            preview_card(studio, theme, enabled),
            telemetry::card(studio, theme),
        ];
        stacked.extend(right_items);
        t::scroll_box_dir(
            studio.locale.rtl(),
            column(stacked).spacing(tokens::GAP_MD).width(Length::Fill),
        )
    };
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
    if let Some(confirm) = &studio.vm.vm_confirm {
        return match confirm {
            crate::VmConfirm::Delete => shadcn_iced::alert_dialog::alert_dialog(base, true)
                .title(tr.tr("dash-delete-vm-title"))
                .description(tr.tr(if studio.vm.delete_keep_files {
                    "dash-delete-vm-desc-keep"
                } else {
                    "dash-delete-vm-desc"
                }))
                .cancel(tr.tr("update-cancel"), Message::CancelVmConfirm)
                .destructive_action(tr.tr("dash-delete-vm-action"), Message::ConfirmDeleteVm)
                .into(),
            crate::VmConfirm::ForceStop => shadcn_iced::alert_dialog::alert_dialog(base, true)
                .title(tr.tr("dash-force-stop-title"))
                .description(tr.tr("dash-force-stop-desc"))
                .cancel(tr.tr("update-cancel"), Message::CancelVmConfirm)
                .action(tr.tr("dash-force-stop-action"), Message::ConfirmForceStopVm)
                .into(),
            crate::VmConfirm::DiskCacheUnsafe => {
                shadcn_iced::alert_dialog::alert_dialog(base, true)
                    .title(tr.tr("dash-disk-cache-unsafe-title"))
                    .description(tr.tr("dash-disk-cache-unsafe-desc"))
                    .cancel(tr.tr("update-cancel"), Message::CancelVmConfirm)
                    .destructive_action(
                        tr.tr("dash-disk-cache-unsafe-action"),
                        Message::SetVmDiskCache(reims_core::prelude::DiskCache::Unsafe),
                    )
                    .into()
            }
        };
    }
    if studio.snapshots.resize_open {
        use crate::state::Load;

        let current_bytes = match &studio.snapshots.list {
            Load::Ready(list) => list.disk_virtual_bytes,
            _ => 0,
        };
        let draft = studio.snapshots.resize_draft.trim();
        let parsed = if draft.is_empty() || current_bytes == 0 {
            None
        } else {
            Some(crate::disk::parse_resize_target(
                current_bytes,
                draft,
                &tr.translator,
            ))
        };
        let preview: Ui<'a> = match &parsed {
            Some(Ok((new_bytes, _))) => t::muted(
                theme,
                tr.tr_args(
                    "dash-resize-preview",
                    &crate::i18n::make_args([
                        (
                            "current",
                            crate::i18n::owned_arg(crate::ui::format::bytes(current_bytes)),
                        ),
                        (
                            "new",
                            crate::i18n::owned_arg(crate::ui::format::bytes(*new_bytes)),
                        ),
                        (
                            "delta",
                            crate::i18n::owned_arg(crate::ui::format::bytes(
                                new_bytes.saturating_sub(current_bytes),
                            )),
                        ),
                    ]),
                ),
            ),
            Some(Err(error)) => t::muted(theme, error.clone()),
            None => widgets::placeholder(),
        };
        let valid = matches!(parsed, Some(Ok(_)));
        let chip = |label: &'static str, spec: &'static str| {
            t::secondary(
                label,
                Message::Edit(crate::Field::ResizeSize, spec.to_owned()),
            )
        };
        let body: Ui<'a> = column![
            row![
                chip("+32 GiB", "+32G"),
                chip("+64 GiB", "+64G"),
                chip("+128 GiB", "+128G"),
                chip("256 GiB", "256G"),
                chip("512 GiB", "512G"),
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            ._boxed(),
            iced::widget::container(widgets::field(
                studio.locale.rtl(),
                tr.tr("dash-resize-new-size"),
                &studio.snapshots.resize_draft,
                "256G",
                |value| Message::Edit(crate::Field::ResizeSize, value),
            ))
            .width(Length::Fill)
            ._boxed(),
            preview,
            t::muted(theme, tr.tr("dash-resize-warning")),
        ]
        .spacing(tokens::GAP_SM)
        ._boxed();
        return widgets::modal(
            studio.locale.rtl(),
            base,
            tr.tr("dash-resize-title"),
            tr.tr_args(
                "dash-resize-current",
                &crate::i18n::make_args([(
                    "size",
                    crate::i18n::owned_arg(crate::ui::format::bytes(current_bytes)),
                )]),
            ),
            body,
            vec![
                t::secondary_enabled(tr.tr("update-cancel"), Some(Message::CancelResizeDisk)),
                t::primary_enabled(
                    tr.tr("dash-resize-confirm"),
                    valid.then_some(Message::ResizeDiskConfirmed),
                ),
            ],
            Message::CancelResizeDisk,
        );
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
        let mut config = VmConfig::new(studio.vm.name.clone());
        config.installer_attached = true;
        studio.vm_config = Some(config);
        studio.snapshots.list = Load::Ready(crate::snapshot::SnapshotList {
            snapshots: Vec::new(),
            disk_actual_bytes: 1 << 30,
            disk_virtual_bytes: 128 << 30,
            format: String::from("qcow2"),
            pending_resize: None,
            extended_l2: None,
        });
        studio
    }

    #[test]
    fn fullscreen_is_offered_except_on_native_wayland() {
        use crate::ui::screens::dashboard::fullscreen_session_supported;

        assert!(!fullscreen_session_supported(true, false));
        assert!(
            fullscreen_session_supported(true, true),
            "XWayland keeps it"
        );
        assert!(fullscreen_session_supported(false, false));
        assert!(fullscreen_session_supported(false, true));
    }

    /// Every lifecycle action is gated on the deletion state, not just
    /// restart/delete: a deletion owns the VM's disk and registration.
    #[test]
    fn deletion_disables_every_lifecycle_action() {
        use crate::ui::screens::dashboard::actions;

        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = installed_studio(directory.path());
        let normal = actions(&studio);
        assert!(normal.start && normal.snapshot && normal.eject && normal.delete);

        studio.vm.deleting = true;
        let deleting = actions(&studio);
        for (name, enabled) in [
            ("start", deleting.start),
            ("stop", deleting.stop),
            ("status", deleting.status),
            ("snapshot", deleting.snapshot),
            ("eject", deleting.eject),
            ("suspend", deleting.suspend),
            ("resume", deleting.resume),
            ("discard", deleting.discard),
            ("restart", deleting.restart),
            ("fullscreen", deleting.fullscreen),
            ("force_stop", deleting.force_stop),
            ("delete", deleting.delete),
        ] {
            assert!(!enabled, "{name} must be disabled while deleting");
        }

        // Same matrix with a running VM.
        studio.vm.deleting = false;
        studio.vm.launched = true;
        let running = actions(&studio);
        assert!(running.stop && running.force_stop);
        studio.vm.deleting = true;
        let deleting = actions(&studio);
        assert!(!deleting.stop && !deleting.force_stop && !deleting.fullscreen);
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
        let vm_dir = directory.path().join("vms").join(&studio.vm.name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let config = VmConfig::new(studio.vm.name.clone());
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
