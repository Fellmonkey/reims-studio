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

use iced::widget::{Image, Stack, Svg, checkbox, column, container, row, slider, text};
use iced::{Background, Length, Padding, Theme};
use shadcn_iced::tokens;

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, telemetry, tokens, widgets};
use crate::{Message, Studio, selected};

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
pub(crate) fn state(studio: &Studio) -> (String, t::Tone) {
    if let Some(error) = &studio.vm.launch_error {
        (format!("failed: {error}"), t::Tone::Error)
    } else if studio.vm.launched {
        (String::from("running"), t::Tone::Success)
    } else if studio.suspend.info.is_some() {
        (String::from("suspended"), t::Tone::Warning)
    } else {
        (String::from("stopped"), t::Tone::Info)
    }
}

/// Log slider position; log pages stay far below 2^24, where `f32` is exact.
#[allow(
    clippy::cast_precision_loss,
    reason = "log page counts stay below 2^24"
)]
fn page_position(page: usize) -> f32 {
    page as f32
}

/// Human-readable uptime, clamped to whole minutes after the first hour.
fn uptime(since: Instant) -> String {
    let seconds = since.elapsed().as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3600, (seconds / 60) % 60)
    }
}

/// Human-readable age of a snapshot; pure so the table stays testable.
pub(crate) fn snapshot_age_label(created_unix: i64, now_unix: i64) -> String {
    if created_unix <= 0 {
        return String::from("unknown");
    }
    let diff = (now_unix - created_unix).max(0);
    if diff < 60 {
        String::from("just now")
    } else if diff < 3_600 {
        format!("{} min ago", diff / 60)
    } else if diff < 86_400 {
        format!("{} h ago", diff / 3_600)
    } else {
        let days = diff / 86_400;
        if days == 1 {
            String::from("yesterday")
        } else if days < 30 {
            format!("{days} d ago")
        } else if days < 365 {
            format!("{} mo ago", days / 30)
        } else {
            format!("{} y ago", days / 365)
        }
    }
}

/// Renders the VM home screen.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let engine_line = selected(studio).map_or_else(
        || match studio.installed_engine_id.as_deref() {
            Some(id) => format!("{id} (recorded for this VM)"),
            None => String::from("No engine selected — open the Engines page."),
        },
        |engine| format!("{} · {} channel", engine.engine_id, engine.channel),
    );
    // Machine specs: two-column kv pairs on wide windows, a plain stack on
    // narrow ones, so long values (engine id, suspend note) always fit.
    let specs: Ui<'a> = if widgets::wide(studio) {
        column![
            row![
                widgets::kv_cell(theme, "RAM", format!("{} MiB", studio.form.ram)),
                widgets::kv_cell(theme, "vCPUs", studio.form.vcpus.to_string()),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(theme, "Display", studio.form.resolution.clone()),
                widgets::kv_cell(
                    theme,
                    "Suspend / resume",
                    if studio.suspend.supported {
                        String::from("supported")
                    } else {
                        String::from("needs vm-suspend engine")
                    },
                ),
            ]
            .spacing(tokens::GAP_LG),
            widgets::kv(theme, "Engine", engine_line),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    } else {
        column![
            widgets::kv(theme, "RAM", format!("{} MiB", studio.form.ram)),
            widgets::kv(theme, "vCPUs", studio.form.vcpus.to_string()),
            widgets::kv(theme, "Display", studio.form.resolution.clone()),
            widgets::kv(theme, "Engine", engine_line),
            widgets::kv(
                theme,
                "Suspend / resume",
                if studio.suspend.supported {
                    String::from("supported by this engine build")
                } else {
                    String::from("needs a vm-suspend capable engine (Engines page)")
                },
            ),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    };
    let (verdict, verdict_tone) = format::verdict(studio.doctor.report.as_ref());
    let (installer_text, installer_tone) = format::badge_for(&studio.installer.state);
    let enabled = actions(studio);
    let (state, state_tone) = state(studio);
    let machine_card: Ui<'a> = t::card_headed(
                    "Machine",
                    "macOS guest",
                    "",
                    column![
                        // One callout slot: the installer warning and the
                        // suspended notice are mutually exclusive (the
                        // warning requires no suspended state), so a single
                        // `maybe` keeps the absent-state spacing unchanged.
                        format::maybe(if installer_boot_warning(studio) {
                            Some(
                                column![
                                    t::callout(
                                        "macOS installer attached",
                                        "This VM will boot the macOS installer (Recovery), not the installed system. Eject the installer to start your Mac.",
                                        "info",
                                    ),
                                    row![t::secondary(
                                        "Eject installer",
                                        Message::EjectInstaller
                                    )],
                                ]
                                .spacing(tokens::GAP_XS)
                                .into(),
                            )
                        } else {
                            studio.suspend.info.as_ref().map(|info| {
                                t::callout(
                                    "VM suspended",
                                    format!(
                                        "Saved {} · {} · {} MiB RAM · {} vCPUs · {}. Resume to continue, or discard the saved state.",
                                        crate::suspend::format_unix_label(info.created_at_unix),
                                        crate::ui::format::bytes(info.vmstate_size),
                                        info.ram_mib,
                                        info.vcpus,
                                        info.resolution,
                                    ),
                                    "pause",
                                )
                            })
                        }),
                        row![
                            text(&studio.vm_name).size(20.0),
                            t::badge(state, state_tone),
                        ]
                        .spacing(tokens::GAP_MD)
                        .align_y(iced::Alignment::Center),
                        t::muted(
                            theme,
                            match studio.vm.started_at {
                                Some(started) if studio.vm.launched => {
                                    format!("Uptime {}", uptime(started))
                                }
                                _ if let Some(info) = &studio.suspend.info => format!(
                                    "Saved {} · {} · resume to continue where you left off",
                                    crate::suspend::format_unix_label(info.created_at_unix),
                                    crate::ui::format::bytes(info.vmstate_size),
                                ),
                                _ => String::from("Start the VM to see its live screen."),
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
                                    t::badge("Bridge healthy", t::Tone::Success)
                                } else {
                                    t::badge("Bridge unreachable", t::Tone::Error)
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
                                    "Resume VM"
                                } else if enabled.stop {
                                    "Stop"
                                } else {
                                    "Start VM"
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
                                "Snapshot (VM must be stopped)",
                                enabled.snapshot.then_some(Message::SnapshotVm),
                            ),
                            t::secondary_icon(
                                "Suspend",
                                "pause",
                                enabled.suspend.then_some(Message::SuspendVm),
                            ),
                            t::icon_action(
                                "trash-2",
                                "Discard suspend state",
                                enabled.discard.then_some(Message::DiscardSuspend),
                            ),
                            t::icon_action(
                                "refresh-cw",
                                "Refresh QMP status",
                                enabled.status.then_some(Message::VmStatus),
                            ),
                            t::secondary_icon(
                                "Eject installer",
                                "hard-drive-download",
                                enabled.eject.then_some(Message::EjectInstaller),
                            ),
                            t::icon_action(
                                "download",
                                "Prepare macOS installer",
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
            vec![
                (34.0, machine_card),
                (85.0, guest_tools(studio, theme)),
                (40.0, snapshots_card(studio, theme, enabled, true)),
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
            snapshots_card(studio, theme, enabled, false),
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
        t::scroll_box(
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
            _ => String::from("already in use"),
        };
        return shadcn_iced::alert_dialog::alert_dialog(base, true)
            .title("Boot the installer instead of your Mac?")
            .description(format!(
                "The installer is still attached and your disk already uses {disk_usage}. Starting now will boot the macOS installer (Recovery), not the installed system."
            ))
            // Escape/backdrop also sends the cancel message, so it must only
            // dismiss: ejecting on Escape would surprise. Eject stays one
            // click away on the callout behind this dialog.
            .cancel("Not now", Message::CancelStartConfirm)
            .action("Boot installer", Message::ConfirmInstallerBoot)
            .into();
    }
    match &studio.snapshots.confirm {
        Some(crate::SnapshotConfirm::Restore(name)) => shadcn_iced::alert_dialog::alert_dialog(
            base,
            true,
        )
        .title(format!("Restore snapshot {name}?"))
        .description(
            "The current disk state will be replaced by this snapshot. Changes made since it was taken will be lost. This cannot be undone.",
        )
        .cancel("Cancel", Message::CancelSnapshotConfirm)
        .destructive_action("Restore disk", Message::RestoreSnapshot(name.clone()))
        .into(),
        Some(crate::SnapshotConfirm::Delete(name)) => shadcn_iced::alert_dialog::alert_dialog(
            base,
            true,
        )
        .title(format!("Delete snapshot {name}?"))
        .description(
            "This restore point will be removed permanently. The live disk does not change.",
        )
        .cancel("Cancel", Message::CancelSnapshotConfirm)
        .destructive_action("Delete snapshot", Message::DeleteSnapshot(name.clone()))
        .into(),
        None => base,
    }
}

/// Disk restore points of the stopped VM: take one before a risky change,
/// roll the disk back to it, or delete it when it is no longer needed.
///
/// Restore and delete are disabled while the VM runs because `qemu-img` needs
/// exclusive access to the image; the buttons say so instead of failing late.
fn snapshots_card<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    enabled: Actions,
    paired: bool,
) -> Ui<'a> {
    use crate::state::Load;

    let busy = studio.snapshots.busy;
    let mut items: Vec<Ui<'a>> = vec![t::muted(
        theme,
        "Restore replaces the current disk state. Snapshots cover disk.qcow2 only.",
    )];
    match &studio.snapshots.list {
        Load::Idle => items.push(t::empty_state(
            "Snapshots not loaded",
            "Refresh to list the restore points of this VM.",
            "Refresh list",
            Message::ListSnapshots,
        )),
        Load::Loading { .. } => {
            items.push(t::skeleton_block(34.0));
            items.push(t::skeleton_block(34.0));
        }
        Load::Failed(error) => items.push(t::callout_destructive(
            "Could not list snapshots",
            error.clone(),
            "alert-circle",
        )),
        Load::Ready(list) => {
            items.push(t::muted(
                theme,
                format!(
                    "{} used of {} · {} snapshot{} · chain order is creation order (#1 oldest)",
                    crate::ui::format::bytes(list.disk_actual_bytes),
                    crate::ui::format::bytes(list.disk_virtual_bytes),
                    list.snapshots.len(),
                    if list.snapshots.len() == 1 { "" } else { "s" },
                ),
            ));
            if list.snapshots.is_empty() {
                items.push(t::muted(theme, "No snapshots yet."));
            } else {
                let can_change = enabled.snapshot && !busy;
                let now_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs() as i64);
                let mut table = shadcn_iced::table::table([
                    "#", "Name", "Created", "Age", "VM state", "Actions",
                ])
                .widths(if paired {
                    [
                        Length::Fixed(30.0),
                        Length::Fill,
                        Length::Fixed(122.0),
                        Length::Fixed(64.0),
                        Length::Fixed(80.0),
                        Length::Fixed(152.0),
                    ]
                } else {
                    [
                        Length::Fixed(36.0),
                        Length::Fill,
                        Length::Fixed(165.0),
                        Length::Fixed(95.0),
                        Length::Fixed(95.0),
                        Length::Fixed(185.0),
                    ]
                })
                .caption("Internal qcow2 snapshots share clusters with the live disk.");
                for (index, snapshot) in list.snapshots.iter().enumerate() {
                    let mut name_items: Vec<Ui<'a>> = vec![t::body(theme, snapshot.name.clone())];
                    if index == 0 {
                        name_items.push(t::badge("Latest", t::Tone::Success));
                    }
                    let name_cell: Ui<'a> = column![
                        row(name_items)
                            .spacing(tokens::GAP_XS)
                            .align_y(iced::Alignment::Center),
                        t::muted(
                            theme,
                            if snapshot.vm_state_bytes > 0 {
                                format!(
                                    "with VM state · {}",
                                    crate::ui::format::bytes(snapshot.vm_state_bytes)
                                )
                            } else {
                                String::from("disk only")
                            },
                        ),
                    ]
                    .spacing(tokens::GAP_2XS)
                    .into();
                    let actions_cell: Ui<'a> = row![
                        t::secondary_enabled(
                            "Restore",
                            can_change.then(|| Message::AskRestoreSnapshot(snapshot.name.clone())),
                        ),
                        t::destructive_enabled(
                            "Delete",
                            can_change.then(|| Message::AskDeleteSnapshot(snapshot.name.clone())),
                        ),
                    ]
                    .spacing(tokens::GAP_XS)
                    .into();
                    table = table.row(vec![
                        shadcn_iced::table::Cell::Text(format!("#{}", snapshot.id)),
                        shadcn_iced::table::Cell::Element(name_cell),
                        shadcn_iced::table::Cell::Text(snapshot.created_label.clone()),
                        shadcn_iced::table::Cell::Text(snapshot_age_label(
                            snapshot.created_at_unix,
                            now_unix,
                        )),
                        shadcn_iced::table::Cell::Text(crate::ui::format::bytes(
                            snapshot.vm_state_bytes,
                        )),
                        shadcn_iced::table::Cell::Element(actions_cell),
                    ]);
                }
                items.push(table.into());
            }
        }
    }
    let has_snapshots =
        matches!(&studio.snapshots.list, Load::Ready(list) if !list.snapshots.is_empty());
    if has_snapshots {
        items.push(t::muted(
            theme,
            "Delete the snapshots above to compact the disk.",
        ));
    }
    let compactable = enabled.snapshot
        && !busy
        && matches!(&studio.snapshots.list, Load::Ready(list) if list.snapshots.is_empty());
    items.push(
        container(widgets::field(
            "Name",
            &studio.snapshots.name,
            "optional name (auto by default)",
            |value| Message::Edit(crate::Field::SnapshotName, value),
        ))
        .width(Length::Fixed(420.0))
        .into(),
    );
    items.push(
        row![
            t::secondary_enabled(
                "Take snapshot",
                (enabled.snapshot && !busy).then_some(Message::SnapshotVm),
            ),
            t::secondary_enabled("Compact disk", compactable.then_some(Message::CompactDisk),),
            t::secondary_enabled("Refresh list", (!busy).then_some(Message::ListSnapshots),),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        .into(),
    );
    t::card_headed(
        "Snapshots",
        "Restore points",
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
fn forward_label(forward: &reims_core::prelude::GuestForward) -> &'static str {
    use reims_core::prelude::{ForwardBind, GuestForward};
    if *forward == GuestForward::ssh_loopback() {
        "SSH"
    } else if *forward == GuestForward::smb_lan() {
        "File sharing"
    } else if *forward == GuestForward::screen_sharing_lan() {
        "Screen Sharing"
    } else if forward.bind == ForwardBind::All {
        "Custom (your network)"
    } else {
        "Custom (this PC)"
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
    let lan_ip = primary_lan_ipv4();
    let mut rows: Vec<Ui<'a>> = vec![t::muted(theme, "Network")];
    if forwards.is_empty() {
        rows.push(t::muted(theme, "No forwarded ports."));
    }
    for (index, forward) in forwards.iter().enumerate() {
        let reachable = match forward.bind {
            ForwardBind::Loopback => format!("127.0.0.1:{}", forward.host_port),
            ForwardBind::All => match &lan_ip {
                Some(ip) => format!("{ip}:{}", forward.host_port),
                None => format!("this PC:{}", forward.host_port),
            },
        };
        let scope = match forward.bind {
            ForwardBind::Loopback => "This PC only",
            ForwardBind::All => "Your network",
        };
        rows.push(raised_row(
            theme,
            row![
                t::body(
                    theme,
                    format!(
                        "{}: {reachable} → guest:{}",
                        forward_label(forward),
                        forward.guest_port
                    )
                ),
                t::secondary(scope, Message::CycleForwardBind(index)),
                t::secondary("Remove", Message::RemoveForward(index)),
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            .into(),
        ));
    }
    let presets = [
        (0usize, "Add SSH", GuestForward::ssh_loopback()),
        (1, "Add file sharing", GuestForward::smb_lan()),
        (2, "Add Screen Sharing", GuestForward::screen_sharing_lan()),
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
        "Host port",
        &studio.bridge.forward_draft_host,
        "8080",
        Message::ForwardDraftHost,
    ));
    rows.push(widgets::field(
        "Guest port",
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
                .label("Every interface")
                .on_toggle(Message::ForwardDraftAll),
            t::secondary("Add forward", Message::AddForward),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        .into(),
    );
    rows.push(t::muted(
        theme,
        "Changes apply at the next start. Forwards on every interface are \
         reachable from any device on your network.",
    ));
    if forwards
        .iter()
        .any(|forward| forward.bind == ForwardBind::All)
    {
        rows.push(t::muted(
            theme,
            "Your firewall may ask to allow QEMU on private networks for \
             these. Allow private only — no forward is needed for this \
             host alone to reach the guest, and none is asked while this \
             section holds no every-interface forward.",
        ));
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
    let (bridge_state, bridge_tone) = if studio.vm.launched && studio.bridge.healthy {
        ("Bridge running", t::Tone::Success)
    } else if studio.vm.launched {
        ("Bridge unreachable", t::Tone::Warning)
    } else {
        ("Starts with the VM", t::Tone::Info)
    };
    // Clipboard block: what sync needs from the guest, stated plainly.
    // The agent proves itself by pushing guest-originated text
    // (`agent_active`); until then the one-time Terminal setup is shown.
    let clipboard_status: Ui<'a> = if studio.bridge.agent_active {
        row![
            t::badge("Clipboard sync active", t::Tone::Success),
            t::muted(theme, "Copy on either side — it appears on the other."),
        ]
        .spacing(tokens::GAP_XS)
        .wrap()
        .into()
    } else if studio.vm.launched && studio.bridge.healthy {
        column![
            t::badge("Clipboard needs one-time guest setup", t::Tone::Warning),
            t::muted(
                theme,
                "Run the command below once in the guest Terminal. After that, copy/paste syncs automatically both ways."
            ),
        ]
        .spacing(tokens::GAP_XS)
        .into()
    } else {
        t::muted(
            theme,
            "Clipboard sync starts with the VM; the one-time guest setup command is below.",
        )
    };
    let network = network_editor(studio, theme);
    let body: Ui<'a> = column![
        row![
            t::badge(bridge_state, bridge_tone),
            t::muted(
                theme,
                "Clipboard sync and file transfer over the guest's private network."
            ),
        ]
        .spacing(tokens::GAP_XS)
        .wrap(),
        t::muted(theme, "Clipboard"),
        clipboard_status,
        format::maybe((!studio.bridge.agent_active).then(|| t::code(theme, bootstrap.clone()))),
        format::maybe((!studio.bridge.agent_active).then(|| {
            row![
                t::secondary("Copy command", Message::CopyText(bootstrap.clone())),
                t::secondary_enabled(
                    "Type into guest automatically",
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
            column![t::muted(theme, "Guest network"), t::muted(theme, lines),]
                .spacing(tokens::GAP_XS)
                .into()
        })),
        t::divider(),
        t::muted(theme, "Shared folder"),
        widgets::kv(theme, "On this PC", share.clone()),
        t::muted(theme, "Mounted in macOS at ~/ReimsShare."),
        widgets::kv(theme, "Incoming", incoming.clone()),
        t::muted(theme, "In macOS they appear in ~/ReimsShare/incoming."),
        row![
            t::secondary("Open shared folder", Message::OpenPath(share)),
            t::secondary("Open incoming folder", Message::OpenPath(incoming)),
        ]
        .spacing(tokens::GAP_SM)
        .wrap(),
        widgets::kv(theme, "Guest URL", bridge_url),
        t::muted(theme, "Bridge portal inside macOS (clipboard and files)."),
        widgets::kv(theme, "WebDAV address in macOS", dav_url),
        t::muted(
            theme,
            "Shared-folder address inside macOS; the guest agent mounts it automatically."
        ),
    ]
    .spacing(tokens::GAP_SM)
    .into();
    t::card_headed("Guest tools", "Files and clipboard", "", body)
}

/// Session details that are cheap to show and expensive to dig out by hand.
fn inspector_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let graphics = studio.vm_config.as_ref().map_or_else(
        || String::from("no vm.toml found"),
        |config| format!("{:?}", config.graphics),
    );
    let disk = studio.vm_config.as_ref().map_or_else(
        || String::from("unknown"),
        |config| format!("{:?}", config.disk_bus),
    );
    let cpu = studio.metrics.host.as_ref().map_or_else(
        || String::from("not sampled yet"),
        |metrics| {
            format!(
                "{} logical / {} physical",
                metrics.logical_cpus,
                metrics.physical_cpus.unwrap_or(0)
            )
        },
    );
    let qmp = studio.vm.status.clone().unwrap_or_else(|| {
        if studio.vm.launched {
            String::from("no reply yet")
        } else {
            String::from("not queried")
        }
    });
    let suspended = studio.suspend.info.as_ref().map_or_else(
        || String::from("no"),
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
                widgets::kv_cell(theme, "Graphics", graphics),
                widgets::kv_cell(theme, "Disk", disk),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(theme, "CPU", cpu),
                widgets::kv_cell(theme, "QMP", qmp),
            ]
            .spacing(tokens::GAP_LG),
            widgets::kv(theme, "Suspended", suspended),
        ]
        .spacing(tokens::GAP_XS)
        .into()
    } else {
        column![
            widgets::kv(theme, "Graphics", graphics),
            widgets::kv(theme, "Disk", disk),
            widgets::kv(theme, "CPU", cpu),
            widgets::kv(theme, "QMP", qmp),
            widgets::kv(theme, "Suspended", suspended),
        ]
        .spacing(tokens::GAP_XS)
        .into()
    };
    t::card_headed(
        "Inspector",
        "Session details",
        "vm.toml",
        t::inset_panel(theme, specs),
    )
}

/// The launcher log is a troubleshooting tool, not home-screen content: it
/// stays collapsed to one line until the user asks for the full buffer.
fn log_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let toggle = t::icon_action(
        if studio.show_logs {
            "chevron-up"
        } else {
            "chevron-down"
        },
        if studio.show_logs {
            "Hide launcher log"
        } else {
            "Show launcher log"
        },
        Some(Message::ToggleLogs),
    );
    let summary = if studio.logs.is_empty() {
        String::from("No entries yet.")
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
        let last_page = studio.logs.len().saturating_sub(crate::LOG_LINES);
        let log_page = studio.log_page.min(last_page);
        items.push(
            column![
                // Fixed height, not Fill: a Fill-height scroll area inside
                // the masonry column measured against an unbounded parent
                // collapsed the whole column's layout.
                t::list_tray(
                    theme,
                    container(t::scroll_box(
                        text(studio.logs.page(log_page, crate::LOG_LINES))
                            .size(12.0)
                            .font(iced::Font::MONOSPACE)
                            .width(Length::Fill),
                    ))
                    .height(Length::Fixed(220.0))
                    .width(Length::Fill),
                ),
                slider(
                    0.0..=page_position(last_page),
                    page_position(log_page),
                    Message::LogPage,
                ),
                widgets::action_bar(
                    Vec::new(),
                    vec![
                        t::secondary(
                            if studio.paused { "Resume" } else { "Pause" },
                            Message::Pause
                        ),
                        t::secondary("Latest", Message::LogPage(page_position(last_page))),
                        t::secondary("Copy page", Message::CopyLogs),
                    ],
                ),
            ]
            .spacing(tokens::GAP_SM)
            .into(),
        );
    }
    t::card("Launcher log", column(items).spacing(tokens::GAP_SM).into())
}

/// Monitor art with the live screen layered inside its display rectangle.
fn preview_card<'a>(studio: &'a Studio, theme: &'a Theme, enabled: Actions) -> Ui<'a> {
    let screen: Ui<'_> = match &studio.preview.frame {
        Some(frame) => Image::new(frame.handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        None => {
            let content: Ui<'_> = if studio.vm.launched {
                column![t::muted(theme, "Waiting for the first live frame…")]
                    .spacing(tokens::GAP_XS)
                    .align_x(iced::Alignment::Center)
                    .into()
            } else {
                column![
                    t::icon_action(
                        "monitor-off",
                        "VM is stopped",
                        enabled.start.then_some(Message::StartVm),
                    ),
                    t::muted(theme, "No live frame yet"),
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
        Svg::new(iced::widget::svg::Handle::from_memory(MONITOR))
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
        t::muted(theme, format!("Preview unavailable: {error}"))
    } else if studio.vm.launched {
        t::muted(theme, "Live preview · QMP screendump")
    } else if studio.preview.frame.is_some() {
        t::muted(theme, "Last frame · kept while the VM is stopped")
    } else {
        t::muted(theme, "Last frame · starts with the VM")
    };
    // Shrink-wrapped: the card's own height is the monitor art plus caption,
    // never the leftover height of the surrounding column.
    container(t::card(
        "Live preview",
        column![
            container(
                Stack::with_children([bezel.into(), overlay.into()])
                    .width(MONITOR_SIZE)
                    .height(MONITOR_SIZE),
            )
            .width(Length::Fill)
            .align_x(iced::Alignment::Center),
            caption,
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
        let now = Instant::now();
        assert_eq!(uptime(now), "0s");
        assert_eq!(uptime(now - std::time::Duration::from_secs(75)), "1m 15s");
        assert_eq!(uptime(now - std::time::Duration::from_secs(3725)), "1h 2m");
    }

    #[test]
    fn snapshot_age_labels_are_human_readable() {
        let now = 1_700_000_000;
        assert_eq!(snapshot_age_label(0, now), "unknown");
        assert_eq!(snapshot_age_label(now, now), "just now");
        assert_eq!(snapshot_age_label(now - 300, now), "5 min ago");
        assert_eq!(snapshot_age_label(now - 7_200, now), "2 h ago");
        assert_eq!(snapshot_age_label(now - 86_400, now), "yesterday");
        assert_eq!(snapshot_age_label(now - 10 * 86_400, now), "10 d ago");
        assert_eq!(snapshot_age_label(now - 90 * 86_400, now), "3 mo ago");
        assert_eq!(snapshot_age_label(now - 800 * 86_400, now), "2 y ago");
        assert_eq!(snapshot_age_label(now + 50, now), "just now");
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
