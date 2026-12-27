//! Snapshots card: disk restore points of the stopped VM.

use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row, text};
use iced::{Length, Theme};

use super::Actions;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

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
pub(crate) fn snapshot_created_short(created_at_unix: i64, created_label: &str) -> String {
    if created_at_unix <= 0 {
        return created_label.to_owned();
    }
    crate::suspend::format_unix_label(created_at_unix)
        .chars()
        .take(16)
        .collect()
}

/// Human summary of the last guest trim outcome, shown on the card.
pub(crate) fn trim_outcome_label(
    outcome: &crate::disk::TrimOutcome,
    tr: &crate::i18n::Translator,
) -> String {
    use crate::disk::TrimOutcome;
    match outcome {
        TrimOutcome::Trimmed {
            trimmed_bytes,
            free_bytes,
            volume,
            ..
        } => tr.format_args(
            "dash-snap-trim-last",
            Some(&crate::i18n::make_args([
                (
                    "trimmed",
                    crate::i18n::owned_arg(crate::ui::format::bytes(*trimmed_bytes)),
                ),
                (
                    "free",
                    crate::i18n::owned_arg(crate::ui::format::bytes(*free_bytes)),
                ),
                ("volume", crate::i18n::owned_arg(volume.clone())),
            ])),
        ),
        TrimOutcome::Unsupported {
            free_bytes, volume, ..
        } => tr.format_args(
            "dash-snap-trim-last-unsupported",
            Some(&crate::i18n::make_args([
                (
                    "free",
                    crate::i18n::owned_arg(crate::ui::format::bytes(*free_bytes)),
                ),
                ("volume", crate::i18n::owned_arg(volume.clone())),
            ])),
        ),
    }
}

/// Disk restore points of the stopped VM: take one before a risky change,
/// roll the disk back to it, or delete it when it is no longer needed.
///
/// Restore and delete are disabled while the VM runs because `qemu-img` needs
/// exclusive access to the image; the buttons say so instead of failing late.
pub(super) fn snapshots_card<'a>(studio: &'a Studio, theme: &'a Theme, enabled: Actions) -> Ui<'a> {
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
            if let Some(pending) = studio
                .snapshots
                .pending_resize
                .as_ref()
                .filter(|view| view.marker.state == crate::disk::RESIZE_STATE_HOST_DONE)
            {
                let pending_text = tr.tr_args(
                    "dash-resize-pending",
                    &crate::i18n::make_args([
                        (
                            "before",
                            crate::i18n::owned_arg(crate::ui::format::bytes(
                                pending.marker.old_virtual_bytes,
                            )),
                        ),
                        (
                            "after",
                            crate::i18n::owned_arg(crate::ui::format::bytes(
                                pending.marker.new_virtual_bytes,
                            )),
                        ),
                    ]),
                );
                items.push(
                    column![
                        t::callout(pending_text, "", "hard-drive"),
                        row![
                            t::secondary_enabled(
                                tr.tr("dash-resize-copy-cmd"),
                                Some(Message::CopyText(
                                    crate::disk::GUEST_APFS_EXPAND_COMMAND.to_owned(),
                                )),
                            ),
                            t::secondary_enabled(
                                tr.tr("dash-resize-mark-done"),
                                Some(Message::MarkGuestExpanded),
                            ),
                        ]
                        .spacing(tokens::GAP_SM)
                        .wrap()
                        ._boxed(),
                    ]
                    .spacing(tokens::GAP_XS)
                    ._boxed(),
                );
            }
            if list.snapshots.is_empty() {
                items.push(t::muted(theme, tr.tr("dash-snap-none")));
            } else {
                let can_change = enabled.snapshot && !busy;
                let now_unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| {
                        i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
                    });
                let rtl = studio.locale.rtl();
                // Stacked per-snapshot blocks instead of a fixed-width
                // table: at windowed/fullscreen widths the table's
                // column widths overlapped and clipped, hiding the
                // action buttons. Each block reads as one metadata
                // entry: identity and actions on the first line, a
                // single joined meta line under it.
                let mut snapshot_blocks: Vec<Ui<'a>> = Vec::new();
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
                        ._boxed();
                    let mut line_items: Vec<Ui<'a>> =
                        vec![id_el, t::body(theme, snapshot.name.clone())];
                    if index == 0 {
                        line_items.push(t::badge(tr.tr("dash-snap-latest"), t::Tone::Success));
                    }
                    line_items.push(row(action_items).spacing(tokens::GAP_XS)._boxed());
                    if rtl {
                        line_items.reverse();
                    }
                    let line1: Ui<'a> = row(line_items)
                        .spacing(tokens::GAP_XS)
                        .align_y(iced::Alignment::Center)
                        ._boxed();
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
                    snapshot_blocks.push(
                        column![line1, t::muted(theme, meta)]
                            .spacing(tokens::GAP_2XS)
                            ._boxed(),
                    );
                }
                items.push(t::list_tray(
                    theme,
                    column(snapshot_blocks)
                        .spacing(tokens::GAP_SM)
                        .width(Length::Fill),
                ));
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
    let resizable = enabled.snapshot
        && !busy
        && !studio.snapshots.resizing
        && matches!(&studio.snapshots.list, Load::Ready(_));
    // A raw-passthrough VM has no qcow2 image: snapshots, compaction and
    // resize do not apply, and the card says so instead of offering
    // buttons that could only fail.
    let raw_disk = studio
        .vm_config
        .as_ref()
        .is_some_and(|config| config.disk_kind == reims_core::prelude::DiskKind::Raw);
    if raw_disk {
        items.push(t::muted(theme, tr.tr("dash-raw-hint")));
    } else {
        items.push(
            container(widgets::field(
                studio.locale.rtl(),
                tr.tr("cfg-name"),
                &studio.snapshots.name,
                tr.tr("dash-snap-name-ph"),
                |value| Message::Edit(crate::Field::SnapshotName, value),
            ))
            .width(Length::Fill)
            ._boxed(),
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
                    tr.tr("dash-resize-disk"),
                    resizable.then_some(Message::AskResizeDisk),
                ),
                t::secondary_enabled(
                    tr.tr("dash-refresh-list"),
                    (!busy).then_some(Message::ListSnapshots),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap()
            ._boxed(),
        );
        items.push(
            row![
                checkbox(studio.snapshots.extended_l2)
                    .label(tr.tr("dash-snap-extended-l2"))
                    .on_toggle(Message::ToggleExtendedL2)
                    ._boxed(),
                t::muted_inline(theme, tr.tr("dash-snap-extended-l2-note")),
                checkbox(studio.snapshots.compress)
                    .label(tr.tr("dash-snap-compress"))
                    .on_toggle(Message::ToggleCompactCompress)
                    ._boxed(),
                t::muted_inline(theme, tr.tr("dash-snap-compress-note")),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        );
    }
    if studio.vm.launched && !studio.vm.deleting {
        let trim_service = studio
            .bridge
            .vms
            .get(&studio.vm.name)
            .is_some_and(|session| session.apps_jobs.is_some());
        let trim_enabled = trim_service && !studio.snapshots.trim_busy && !busy;
        let mut trim_items: Vec<Ui<'a>> = vec![t::secondary_enabled(
            tr.tr("dash-snap-trim"),
            trim_enabled.then_some(Message::TrimGuestDisk),
        )];
        if studio.snapshots.trim_busy {
            trim_items.push(t::muted_inline(theme, tr.tr("dash-snap-trim-busy")));
        } else if !trim_service {
            trim_items.push(t::muted_inline(theme, tr.tr("dash-snap-trim-unavailable")));
        }
        items.push(t::divider());
        items.push(
            row(trim_items)
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap()
                ._boxed(),
        );
        items.push(t::muted(theme, tr.tr("dash-snap-trim-hint")));
        if let Some((_, outcome)) = studio
            .snapshots
            .trim_last
            .as_ref()
            .filter(|(vm, _)| vm == &studio.vm.name)
        {
            items.push(t::muted(theme, trim_outcome_label(outcome, &tr.translator)));
        }
    }
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-snap-eyebrow"),
        tr.tr("dash-snap-title"),
        "",
        column(items).spacing(tokens::GAP_SM)._boxed(),
    )
}

#[cfg(test)]
mod tests {
    use super::trim_outcome_label;
    use crate::disk::{TrimOutcome, TrimUnsupported};

    #[test]
    fn trim_outcome_label_resolves_trimmed_and_unsupported() {
        let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let trimmed = TrimOutcome::Trimmed {
            trimmed_bytes: 4096,
            free_bytes: 8192,
            volume: String::from("/System/Volumes/Data"),
            method: String::from("apfs_trimspace"),
        };
        let text = trim_outcome_label(&trimmed, &english);
        assert!(text.contains("Last trim:"), "{text}");
        assert!(text.contains("/System/Volumes/Data"), "{text}");
        let unsupported = TrimOutcome::Unsupported {
            free_bytes: 1024,
            volume: String::from("/Volumes/ExFAT"),
            reason: TrimUnsupported::NotApfs,
        };
        let text = trim_outcome_label(&unsupported, &english);
        assert!(text.contains("/Volumes/ExFAT"), "{text}");
        assert!(text.contains("cannot be trimmed"), "{text}");
    }

    #[test]
    fn snapshots_card_renders_running_trim_controls_in_every_locale() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.vm.launched = true;
        studio.snapshots.compress = true;
        studio.snapshots.trim_busy = true;
        let theme = studio.theme.theme.clone();
        for tag in ["en", "de", "es", "fr", "pt-BR", "ru", "ar"] {
            studio
                .locale
                .pin(crate::i18n::Locale::from_tag(tag).expect("locale"));
            let _ = super::snapshots_card(
                &studio,
                &theme,
                crate::ui::screens::dashboard::Actions {
                    start: false,
                    stop: true,
                    status: true,
                    snapshot: false,
                    eject: false,
                    suspend: false,
                    resume: false,
                    discard: false,
                    restart: true,
                    fullscreen: false,
                    force_stop: true,
                    delete: false,
                },
            );
        }
    }
}
