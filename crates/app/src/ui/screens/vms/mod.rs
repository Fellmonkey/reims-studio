//! Machines page: every VM folder under `vms/` as a card — the active VM
//! first — with its status, read-only specs, warnings, primary action,
//! overflow menu, a lazily expanding Images section and — on the active
//! card only — the VM settings section moved here from Settings.
//!
//! Non-active entries act through the parameterized `VmList*` messages;
//! the active entry acts through the dashboard's own messages plus a
//! Dashboard shortcut, so both cards share one vocabulary. Layout follows
//! the dashboard patterns: `card_headed` heads each card, rows mirror in
//! RTL through `locale.rtl()` reversals, and hint/callout/badge helpers
//! come from the theme layer.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

use super::dashboard;
use crate::Message;
use crate::Studio;
use crate::catalog;
use crate::state::Load;
use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::vm_inventory::{EngineBinding, VmEntry, VmStatus, VmWarning};

mod storage_move;

/// Which actions one card can offer right now; pure over the scanned entry
/// plus its busy flag, so the whole matrix is unit-testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VmCardActions {
    /// Start the stopped VM (non-active, usable config, installed engine,
    /// boot files present, no attached-but-missing installer).
    pub start: bool,
    /// Stop the running VM (even with a broken config: the status outranks
    /// the config so the process can always be put down).
    pub stop: bool,
    /// Create/restore/delete a disk snapshot.
    pub snapshot: bool,
    /// Compact the system disk.
    pub compact: bool,
    /// Delete the VM (Phase 1: never the active one, never while running,
    /// conflicting or suspended).
    pub delete: bool,
    /// Clone the VM as a CoW overlay (stopped, usable, installed engine,
    /// disk present, no attached installer). Offered on the active card
    /// too: cloning never touches the source.
    pub clone: bool,
    /// Prepare a missing installer image.
    pub prepare_installer: bool,
}

/// Computes the card actions from the entry alone. The active entry offers
/// none of these (its buttons ride the dashboard messages instead).
pub(crate) fn actions_for(entry: &VmEntry, busy: bool) -> VmCardActions {
    // Cloneability is computed before the active early-return: the active
    // card offers no dashboard-foreign actions, but cloning only reads the
    // source, so it is offered there too.
    let installed = entry.engine.installed_id().is_some();
    let has_disk = entry.images.system_disk.is_some();
    let installer_attached = entry
        .config
        .config()
        .is_some_and(|config| config.installer_attached);
    let clone = !busy
        && matches!(entry.status, VmStatus::Stopped)
        && entry.usable_config().is_some()
        && installed
        && has_disk
        && !installer_attached;
    if entry.is_active || busy {
        return VmCardActions {
            start: false,
            stop: false,
            snapshot: false,
            compact: false,
            delete: false,
            clone,
            prepare_installer: false,
        };
    }
    let running = entry.status.is_running();
    let conflict = matches!(entry.status, VmStatus::Conflict);
    let suspended = matches!(entry.status, VmStatus::Suspended);
    let busy_disk = running || conflict || suspended;
    let installer_missing = installer_attached && entry.images.installer.is_none();
    VmCardActions {
        start: matches!(entry.status, VmStatus::Stopped)
            && entry.usable_config().is_some()
            && installed
            && has_disk
            && entry.images.boot.is_some()
            && !installer_missing,
        stop: running && installed,
        snapshot: !busy_disk && installed && has_disk,
        compact: !busy_disk && installed && has_disk,
        delete: !busy_disk,
        clone,
        prepare_installer: !busy_disk && installed && entry.images.installer.is_none(),
    }
}

/// Badge text/tone for an entry's status; a missing contract reads as its
/// own state instead of a syntax failure.
fn status_badge(studio: &Studio, entry: &VmEntry) -> (String, t::Tone) {
    let tr = &studio.locale.translator;
    match &entry.status {
        VmStatus::Running { .. } => (tr.format("dash-state-running"), t::Tone::Success),
        VmStatus::Suspended => (tr.format("dash-state-suspended"), t::Tone::Warning),
        VmStatus::Conflict => (tr.format("vms-running-elsewhere"), t::Tone::Warning),
        VmStatus::Broken { .. } => {
            if matches!(entry.config, crate::vm_inventory::VmConfigLoad::Missing) {
                (tr.format("vms-state-missing-config"), t::Tone::Error)
            } else {
                (tr.format("vms-state-broken"), t::Tone::Error)
            }
        }
        VmStatus::Stopped => (tr.format("dash-state-stopped"), t::Tone::Info),
    }
}

/// Engine label for the specs: the recorded id through the catalog label
/// helper when there is one (it works without a catalog entry), the
/// no-engine sentence when none is recorded, and the garbage warning when
/// the recorded text was not a safe name.
fn engine_label(studio: &Studio, entry: &VmEntry) -> String {
    match &entry.engine {
        EngineBinding::Garbage(_) => studio.locale.tr("vms-warning-engine-garbage"),
        _ => match entry.engine.recorded_id() {
            Some(id) => catalog::engine_label_from_id(id, &studio.locale.translator),
            None => studio.locale.tr("dash-engine-none"),
        },
    }
}

/// Warning lines for one card: scan-computed duplicates and the
/// attached-installer gap, plus the field-derived engine/name warnings.
fn warning_texts(studio: &Studio, entry: &VmEntry) -> Vec<String> {
    let tr = &studio.locale;
    let mut texts: Vec<String> = entry
        .warnings
        .iter()
        .map(|warning| match warning {
            VmWarning::DuplicateMac => tr.tr("vms-warning-mac"),
            VmWarning::DuplicateHostPort(port) => tr.tr_args(
                "vms-warning-port",
                &crate::i18n::make_args([("port", crate::i18n::num_arg(u64::from(*port)))]),
            ),
            VmWarning::InstallerAttachedMissing => tr.tr("vms-warning-installer"),
        })
        .collect();
    if entry.config_name_mismatch {
        texts.push(tr.tr("vms-warning-name-mismatch"));
    }
    match &entry.engine {
        EngineBinding::Missing(_) => texts.push(tr.tr("vms-warning-engine-missing")),
        EngineBinding::CatalogOnly(_) => texts.push(tr.tr("vms-engine-catalog-hint")),
        EngineBinding::Garbage(_) | EngineBinding::Installed(_) | EngineBinding::None => {}
    }
    texts
}

/// Whole-percent progress fraction for a permille counter.
#[expect(
    clippy::cast_precision_loss,
    reason = "progress bar resolution: a permille counter narrowed to f32 is not visible"
)]
fn permille_fraction(permille: u64) -> f32 {
    permille.min(1000) as f32 / 1000.0
}

/// Renders the Machines page, with delete/snapshot confirmations layered
/// over the card list exactly like the dashboard's alert dialogs.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let refresh_enabled = !studio.vms.list.is_busy();
    let header_items: Vec<Ui<'a>> = vec![
        t::secondary_enabled(
            tr.tr("vms-refresh"),
            refresh_enabled.then_some(Message::RefreshVms),
        ),
        t::primary(tr.tr("vms-new-vm"), Message::RerunSetup),
    ];
    let header_items = if rtl {
        let mut reversed = header_items;
        reversed.reverse();
        reversed
    } else {
        header_items
    };
    let summary = match studio.vms.list.ready() {
        Some(entries) => {
            let running = entries
                .iter()
                .filter(|entry| entry.status.is_running())
                .count();
            let total_disk: u64 = entries.iter().fold(0_u64, |sum, entry| {
                sum.saturating_add(entry.images.system_disk.map_or(0, |disk| disk.len))
            });
            tr.tr_args(
                "vms-summary",
                &crate::i18n::make_args([
                    ("count", crate::i18n::num_arg(count_arg(entries.len()))),
                    ("running", crate::i18n::num_arg(count_arg(running))),
                    ("disk", crate::i18n::owned_arg(format::bytes(total_disk))),
                ]),
            )
        }
        None => {
            if studio.vms.list.is_busy() {
                tr.tr("vms-loading")
            } else {
                tr.tr("vms-summary-empty")
            }
        }
    };
    let actions_row: Ui<'a> = row(header_items).spacing(tokens::GAP_XS)._boxed();
    let header: Ui<'a> = if widgets::wide(studio) {
        let summary_el: Ui<'a> = container(t::muted(theme, summary))
            .width(Length::Fill)
            ._boxed();
        let items = if rtl {
            vec![actions_row, summary_el]
        } else {
            vec![summary_el, actions_row]
        };
        row(items)
            .spacing(tokens::GAP_MD)
            .align_y(iced::Alignment::Center)
            ._boxed()
    } else {
        column![t::muted(theme, summary), actions_row]
            .spacing(tokens::GAP_SM)
            ._boxed()
    };
    let mut items: Vec<Ui<'a>> = vec![header];
    match &studio.vms.list {
        Load::Idle | Load::Loading { .. } => {
            items.push(t::skeleton_block(90.0));
            items.push(t::skeleton_block(90.0));
        }
        Load::Failed(error) => {
            items.push(t::callout_destructive(
                tr.tr("vms-scan-failed-title"),
                error.clone(),
                "alert-circle",
            ));
        }
        Load::Ready(entries) => {
            if entries.is_empty() {
                items.push(t::empty_state(
                    tr.tr("vms-empty-title"),
                    tr.tr("vms-empty-hint"),
                    tr.tr("vms-create-first"),
                    Message::RerunSetup,
                ));
            } else {
                for entry in entries {
                    items.push(card(studio, theme, entry));
                }
                if entries.len() == 1 && entries[0].is_active {
                    items.push(t::muted(theme, tr.tr("vms-only-active-hint")));
                }
            }
        }
    }
    let base: Ui<'a> = t::scroll_box_dir(
        rtl,
        column(items).spacing(tokens::GAP_LG).width(Length::Fill),
    );
    if studio.vms.storage_move.is_some() {
        return storage_move::modal(studio, theme, base);
    }
    if let Some(name) = &studio.vms.confirm_delete {
        return shadcn_iced::alert_dialog::alert_dialog(base, true)
            .title(tr.tr("dash-delete-vm-title"))
            .description(tr.tr_args(
                "vms-delete-desc",
                &crate::i18n::make_args([("name", crate::i18n::str_arg(name))]),
            ))
            .cancel(tr.tr("update-cancel"), Message::VmListCancelDelete)
            .destructive_action(tr.tr("dash-delete-vm-action"), Message::VmListConfirmDelete)
            .into();
    }
    if let Some(confirm) = &studio.vms.snapshot_confirm {
        let (title_key, desc_key, action_key, destructive) = snapshot_confirm_keys(confirm.op);
        let op_message = Message::VmListSnapshotOp {
            name: confirm.vm_name.clone(),
            op: confirm.op,
            tag: confirm.tag.clone(),
        };
        let dialog = shadcn_iced::alert_dialog::alert_dialog(base, true)
            .title(tr.tr_args(
                title_key,
                &crate::i18n::make_args([("name", crate::i18n::str_arg(&confirm.tag))]),
            ))
            .description(tr.tr(desc_key))
            .cancel(tr.tr("update-cancel"), Message::VmListCancelSnapshotConfirm);
        let dialog = if destructive {
            dialog.destructive_action(tr.tr(action_key), op_message)
        } else {
            dialog.action(tr.tr(action_key), op_message)
        };
        return dialog.into();
    }
    if let Some(confirm) = &studio.vms.clone {
        // The dashboard resize dialog's shape: a modal whose body carries
        // the text field, with the confirm button disabled while the draft
        // is empty or still names the source. (The alert_dialog above has
        // no content slot or disabled action, so the input needs the modal.)
        let draft = confirm.draft.trim();
        let valid = !draft.is_empty() && !draft.eq_ignore_ascii_case(&confirm.source);
        let body: Ui<'a> = column![
            iced::widget::container(widgets::field(
                rtl,
                tr.tr("vms-clone-name-label"),
                &confirm.draft,
                format!("{}-clone", confirm.source),
                Message::VmListCloneDraft,
            ))
            .width(Length::Fill)
            ._boxed(),
        ]
        .spacing(tokens::GAP_SM)
        ._boxed();
        return widgets::modal(
            rtl,
            base,
            tr.tr_args(
                "vms-clone-title",
                &crate::i18n::make_args([("name", crate::i18n::str_arg(&confirm.source))]),
            ),
            tr.tr_args(
                "vms-clone-desc",
                &crate::i18n::make_args([("name", crate::i18n::str_arg(&confirm.source))]),
            ),
            body,
            vec![
                t::secondary_enabled(tr.tr("update-cancel"), Some(Message::VmListCancelClone)),
                t::primary_enabled(
                    tr.tr("vms-clone-action"),
                    valid.then_some(Message::VmListConfirmClone),
                ),
            ],
            Message::VmListCancelClone,
        );
    }
    if studio.vm.vm_confirm == Some(crate::VmConfirm::DiskCacheUnsafe) {
        return shadcn_iced::alert_dialog::alert_dialog(base, true)
            .title(tr.tr("dash-disk-cache-unsafe-title"))
            .description(tr.tr("dash-disk-cache-unsafe-desc"))
            .cancel(tr.tr("update-cancel"), Message::CancelVmConfirm)
            .destructive_action(
                tr.tr("dash-disk-cache-unsafe-action"),
                Message::SetVmDiskCache(reims_core::prelude::DiskCache::Unsafe),
            )
            .into();
    }
    base
}

/// Lossless-enough count for a Fluent number argument.
fn count_arg(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// One VM card: badges, specs, disk line, warnings, primary action,
/// overflow menu and the Images toggle.
fn card<'a>(studio: &'a Studio, theme: &'a Theme, entry: &'a VmEntry) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let busy = studio.vms.busy.contains_key(&entry.name);
    let actions = actions_for(entry, busy);
    let (status_text, status_tone) = status_badge(studio, entry);
    let mut badge_items: Vec<Ui<'a>> = Vec::new();
    if entry.is_active {
        badge_items.push(t::badge(tr.tr("vms-active"), t::Tone::Success));
    }
    badge_items.push(t::badge(status_text, status_tone));
    let badge_items = if rtl {
        let mut reversed = badge_items;
        reversed.reverse();
        reversed
    } else {
        badge_items
    };
    let mut body: Vec<Ui<'a>> = vec![
        row(badge_items)
            .spacing(tokens::GAP_XS)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
    ];
    if let VmStatus::Running {
        uptime_secs: Some(secs),
        ..
    } = entry.status
    {
        body.push(t::muted(
            theme,
            tr.tr_args(
                "vms-uptime",
                &crate::i18n::make_args([(
                    "time",
                    crate::i18n::owned_arg(studio.locale.digits(&format!("{secs}s"))),
                )]),
            ),
        ));
    }
    if let Some(config) = entry.config.config() {
        let specs: Ui<'a> = if widgets::wide(studio) {
            column![
                row![
                    widgets::kv_cell(theme, rtl, "RAM", format!("{} MiB", config.ram_mib)),
                    widgets::kv_cell(
                        theme,
                        rtl,
                        "vCPUs",
                        studio.locale.digits(&config.vcpus.to_string()),
                    ),
                ]
                .spacing(tokens::GAP_LG),
                row![
                    widgets::kv_cell(
                        theme,
                        rtl,
                        tr.tr("dash-kv-display"),
                        format!("{}x{}", config.resolution.width, config.resolution.height),
                    ),
                    widgets::kv_cell(theme, rtl, tr.tr("kv-engine"), engine_label(studio, entry)),
                ]
                .spacing(tokens::GAP_LG),
            ]
            .spacing(tokens::GAP_SM)
            ._boxed()
        } else {
            column![
                widgets::kv(theme, rtl, "RAM", format!("{} MiB", config.ram_mib)),
                widgets::kv(
                    theme,
                    rtl,
                    "vCPUs",
                    studio.locale.digits(&config.vcpus.to_string()),
                ),
                widgets::kv(
                    theme,
                    rtl,
                    tr.tr("dash-kv-display"),
                    format!("{}x{}", config.resolution.width, config.resolution.height),
                ),
                widgets::kv(theme, rtl, tr.tr("kv-engine"), engine_label(studio, entry)),
            ]
            .spacing(tokens::GAP_SM)
            ._boxed()
        };
        body.push(t::inset_panel(theme, specs));
    } else {
        body.push(t::inset_panel(
            theme,
            widgets::kv(theme, rtl, tr.tr("kv-engine"), engine_label(studio, entry)),
        ));
    }
    if let Some(disk) = entry.images.system_disk {
        let disk_line = match studio.vms.images.get(&entry.name) {
            Some(Load::Ready(info)) => tr.tr_args(
                "vms-disk-line-full",
                &crate::i18n::make_args([
                    ("actual", crate::i18n::owned_arg(format::bytes(disk.len))),
                    (
                        "virtual",
                        crate::i18n::owned_arg(format::bytes(info.virtual_bytes)),
                    ),
                    (
                        "count",
                        crate::i18n::num_arg(count_arg(info.snapshots.len())),
                    ),
                ]),
            ),
            _ => tr.tr_args(
                "vms-disk-line",
                &crate::i18n::make_args([(
                    "actual",
                    crate::i18n::owned_arg(format::bytes(disk.len)),
                )]),
            ),
        };
        body.push(t::muted(theme, disk_line));
    }
    if let Some(reason) = entry.broken_reason() {
        body.push(t::muted(theme, reason));
    }
    let warnings = warning_texts(studio, entry);
    if !warnings.is_empty() {
        let badges: Vec<Ui<'a>> = warnings
            .into_iter()
            .map(|text| t::badge(text, t::Tone::Warning))
            .collect();
        body.push(row(badges).spacing(tokens::GAP_XS).wrap()._boxed());
    }
    if let Some(progress) = studio.vms.progress.get(&entry.name) {
        body.push(t::progress(permille_fraction(
            progress.load(std::sync::atomic::Ordering::Relaxed),
        )));
    }
    if matches!(entry.status, VmStatus::Suspended) && !entry.is_active {
        body.push(t::muted(theme, tr.tr("vms-suspended-hint")));
    }

    let primary: Ui<'a> = if entry.is_active {
        let enabled = dashboard::actions(studio);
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
        )
    } else {
        match &entry.status {
            VmStatus::Running { .. } => t::primary_icon(
                tr.tr("dash-stop"),
                "square",
                actions
                    .stop
                    .then(|| Message::VmListStop(entry.name.clone())),
            ),
            VmStatus::Suspended => t::primary_icon(tr.tr("act-resume-vm"), "play", None),
            VmStatus::Conflict | VmStatus::Broken { .. } => {
                t::primary_icon(tr.tr("act-start-vm"), "play", None)
            }
            VmStatus::Stopped => t::primary_icon(
                tr.tr("act-start-vm"),
                "play",
                actions
                    .start
                    .then(|| Message::VmListStart(entry.name.clone())),
            ),
        }
    };
    let expanded = studio.vms.expanded.contains(&entry.name);
    let images_label = format!(
        "{} {}",
        tr.tr("vms-images"),
        if expanded { "▾" } else { "▸" }
    );
    let mut secondary: Vec<Ui<'a>> = vec![t::secondary(
        images_label,
        Message::ToggleVmImages(entry.name.clone()),
    )];
    if entry.is_active {
        secondary.push(t::secondary(
            tr.tr("action-open-dashboard"),
            Message::Stage(crate::Page::Dashboard),
        ));
        let settings_open = studio.vms.settings_expanded.contains(&entry.name);
        secondary.push(t::secondary(
            format!(
                "{} {}",
                tr.tr("vms-settings"),
                if settings_open { "▾" } else { "▸" }
            ),
            Message::ToggleVmSettings(entry.name.clone()),
        ));
    }
    secondary.push(overflow_menu(studio, entry, actions));
    body.push(widgets::action_bar(rtl, vec![primary], secondary));
    if entry.is_active && studio.vms.settings_expanded.contains(&entry.name) {
        body.push(vm_settings_section(studio, theme));
    }
    if expanded {
        body.push(images_section(studio, theme, entry, actions));
    }
    t::card_headed(
        rtl,
        "",
        entry.name.clone(),
        "",
        column(body).spacing(tokens::GAP_SM)._boxed(),
    )
}

/// The overflow popover: Create snapshot…, Compact, Open folder, a
/// separator, then the destructive Delete… — flat items, no nested
/// submenu. The active VM's items ride the dashboard messages and its
/// delete stays disabled with its Phase-1 note.
fn overflow_menu<'a>(studio: &'a Studio, entry: &'a VmEntry, actions: VmCardActions) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let trigger: Ui<'a> = t::secondary(
        tr.tr("vms-more"),
        Message::ToggleVmOverflow(entry.name.clone()),
    );
    let open = studio.vms.overflow.as_deref() == Some(entry.name.as_str());
    // Canonicalized once at scan time (`VmEntry::canonical_path`):
    // the render reads the field instead of canonicalizing per frame.
    let open_folder: Ui<'a> = t::secondary(
        tr.tr("vms-open-folder"),
        Message::OpenPath(entry.canonical_path.to_string_lossy().into_owned()),
    );
    let move_enabled = !studio.vms.busy.contains_key(&entry.name)
        && crate::vm_storage_move::move_block_reason(studio, entry).is_none();
    let move_storage: Ui<'a> = t::secondary_enabled(
        tr.tr("vms-storage-move-action"),
        move_enabled.then(|| Message::VmListAskMoveStorage(entry.name.clone())),
    );
    let rows: Vec<Ui<'a>> = if entry.is_active {
        let enabled = dashboard::actions(studio);
        vec![
            t::secondary_enabled(
                tr.tr("dash-snap-take"),
                enabled.snapshot.then_some(Message::SnapshotVm),
            ),
            t::secondary_enabled(
                tr.tr("dash-snap-compact"),
                (enabled.snapshot && !studio.snapshots.busy).then_some(Message::CompactDisk),
            ),
            t::secondary_enabled(
                tr.tr("vms-clone"),
                actions
                    .clone
                    .then_some(Message::VmListAskClone(entry.name.clone())),
            ),
            move_storage,
            open_folder,
            t::divider(),
            t::hint(
                t::destructive_enabled(tr.tr("dash-delete-vm"), None),
                tr.tr("vms-active-delete-note"),
            ),
        ]
    } else {
        vec![
            t::secondary_enabled(
                tr.tr("vms-create-snapshot"),
                actions.snapshot.then_some(Message::VmListSnapshotOp {
                    name: entry.name.clone(),
                    op: crate::snapshot::SnapshotOp::Create,
                    tag: String::new(),
                }),
            ),
            t::secondary_enabled(
                tr.tr("dash-snap-compact"),
                actions
                    .compact
                    .then_some(Message::VmListCompact(entry.name.clone())),
            ),
            t::secondary_enabled(
                tr.tr("vms-clone"),
                actions
                    .clone
                    .then_some(Message::VmListAskClone(entry.name.clone())),
            ),
            move_storage,
            open_folder,
            t::divider(),
            t::destructive_enabled(
                tr.tr("dash-delete-vm"),
                actions
                    .delete
                    .then_some(Message::VmListAskDelete(entry.name.clone())),
            ),
        ]
    };
    widgets::overlay_list(
        rtl,
        trigger,
        rows,
        240.0,
        320.0,
        open,
        Message::ToggleVmOverflow(entry.name.clone()),
    )
}

/// The active VM's settings section: the per-VM cards that used to live
/// on the Settings page (sizing/devices, display, clipboard, keymap),
/// rendered by the same components from `screens::settings`. Only the
/// active card shows it — the controls edit the loaded VM's form values.
fn vm_settings_section<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    column![
        t::muted(theme, tr.tr("vms-settings")),
        super::settings::vm_card(studio, theme),
        super::settings::display_card(studio, theme),
        super::settings::clipboard_card(studio, theme),
        super::settings::keymap_card(studio, theme),
    ]
    .spacing(tokens::GAP_MD)
    ._boxed()
}

/// One Images-section row: label over a size (or the missing word), with
/// an optional extra detail line.
fn image_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    label_key: &str,
    file: Option<crate::vm_inventory::ImageFile>,
    extra: Option<String>,
) -> Ui<'a> {
    let tr = &studio.locale;
    let value = file.map_or_else(|| tr.tr("vms-img-missing"), |file| format::bytes(file.len));
    let mut items: Vec<Ui<'a>> = vec![widgets::kv(theme, tr.rtl(), tr.tr(label_key), value)];
    if let Some(extra) = extra {
        items.push(t::muted(theme, extra));
    }
    column(items).spacing(tokens::GAP_2XS)._boxed()
}

/// The expanded Images section: the four attached files with metadata
/// sizes, the system disk's lazy `qemu-img info` details, snapshot rows
/// for a non-active VM, and the Compact/Prepare actions.
fn images_section<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    entry: &'a VmEntry,
    actions: VmCardActions,
) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let mut rows: Vec<Ui<'a>> = Vec::new();
    let info = match studio.vms.images.get(&entry.name) {
        Some(Load::Ready(info)) => Some(info),
        _ => None,
    };
    let disk_extra = match studio.vms.images.get(&entry.name) {
        Some(Load::Ready(info)) => {
            let mut parts: Vec<String> = vec![
                info.format.clone(),
                format::bytes(info.virtual_bytes),
                format!("{}: {}", tr.tr("vms-snapshots"), info.snapshots.len()),
            ];
            if info.backing_file.is_some() {
                parts.push(tr.tr("vms-img-overlay"));
            }
            Some(parts.join(" · "))
        }
        Some(Load::Loading { .. }) => Some(tr.tr("vms-loading")),
        Some(Load::Failed(_)) => Some(tr.tr("vms-img-meta-only")),
        Some(Load::Idle) | None => None,
    };
    rows.push(image_row(
        studio,
        theme,
        "vms-img-system",
        entry.images.system_disk,
        disk_extra,
    ));
    if let Some(info) = info
        && info.backing_file.is_some()
    {
        rows.push(
            row![t::badge(tr.tr("vms-img-overlay"), t::Tone::Warning)]
                .spacing(tokens::GAP_XS)
                ._boxed(),
        );
    }
    rows.push(image_row(
        studio,
        theme,
        "vms-img-installer",
        entry.images.installer,
        None,
    ));
    rows.push(image_row(
        studio,
        theme,
        "vms-img-boot",
        entry.images.boot,
        None,
    ));
    let firmware = entry
        .images
        .firmware_code
        .map_or(entry.images.firmware_vars, Some);
    rows.push(image_row(studio, theme, "vms-img-firmware", firmware, None));

    if !entry.is_active
        && let Some(list) = studio.vms.snapshots.get(&entry.name)
    {
        match list {
            Load::Ready(list) => {
                if list.snapshots.is_empty() {
                    rows.push(t::muted(theme, tr.tr("dash-snap-none")));
                } else {
                    for snapshot in &list.snapshots {
                        let can_change = actions.snapshot;
                        let line: Ui<'a> = row![
                            text(snapshot.name.clone()).size(13.0).width(Length::Fill),
                            t::secondary_enabled(
                                tr.tr("dash-restore"),
                                can_change.then(|| Message::VmListAskSnapshotConfirm {
                                    name: entry.name.clone(),
                                    op: crate::snapshot::SnapshotOp::Restore,
                                    tag: snapshot.name.clone(),
                                }),
                            ),
                            t::destructive_enabled(
                                tr.tr("dash-delete"),
                                can_change.then(|| Message::VmListAskSnapshotConfirm {
                                    name: entry.name.clone(),
                                    op: crate::snapshot::SnapshotOp::Delete,
                                    tag: snapshot.name.clone(),
                                }),
                            ),
                        ]
                        .spacing(tokens::GAP_XS)
                        .align_y(iced::Alignment::Center)
                        ._boxed();
                        rows.push(
                            column![line, t::muted(theme, snapshot.created_label.clone()),]
                                .spacing(tokens::GAP_2XS)
                                ._boxed(),
                        );
                    }
                }
            }
            Load::Loading { .. } => rows.push(t::skeleton_block(34.0)),
            Load::Failed(error) => rows.push(t::muted(theme, error.clone())),
            Load::Idle => {}
        }
    }

    let mut action_items: Vec<Ui<'a>> = Vec::new();
    if entry.is_active {
        let enabled = dashboard::actions(studio);
        action_items.push(t::secondary_enabled(
            tr.tr("dash-snap-compact"),
            (enabled.snapshot && !studio.snapshots.busy).then_some(Message::CompactDisk),
        ));
        if !studio.installer.state.ready() {
            action_items.push(t::secondary(
                tr.tr("vms-prepare-installer"),
                Message::PrepareInstaller,
            ));
        }
        if entry.images.installer.is_some() {
            action_items.push(t::destructive_enabled(
                tr.tr("vms-remove-installer"),
                Some(Message::AskRemoveInstaller),
            ));
        }
    } else {
        action_items.push(t::secondary_enabled(
            tr.tr("dash-snap-compact"),
            actions
                .compact
                .then_some(Message::VmListCompact(entry.name.clone())),
        ));
        if entry.images.installer.is_none() {
            action_items.push(t::secondary_enabled(
                tr.tr("vms-prepare-installer"),
                actions
                    .prepare_installer
                    .then(|| Message::VmListPrepareInstaller(entry.name.clone())),
            ));
        }
    }
    if !action_items.is_empty() {
        if rtl {
            action_items.reverse();
        }
        rows.push(row(action_items).spacing(tokens::GAP_XS).wrap()._boxed());
    }
    t::inset_panel(theme, column(rows).spacing(tokens::GAP_SM)._boxed())
}

/// The confirmation wording of one snapshot operation: `(title, description,
/// action label, destructive)`. Exhaustive over [`SnapshotOp`](crate::snapshot::SnapshotOp)
/// so a new operation cannot silently inherit another's wording or tone.
fn snapshot_confirm_keys(
    op: crate::snapshot::SnapshotOp,
) -> (&'static str, &'static str, &'static str, bool) {
    use crate::snapshot::SnapshotOp;
    match op {
        SnapshotOp::Create => (
            "dash-create-title",
            "dash-create-desc",
            "dash-create-action",
            false,
        ),
        SnapshotOp::Restore => (
            "dash-restore-title",
            "dash-restore-desc",
            "dash-restore-action",
            true,
        ),
        SnapshotOp::Delete => (
            "dash-delete-title",
            "dash-delete-desc",
            "dash-delete-action",
            true,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::VmCardActions;
    use super::actions_for;
    use super::snapshot_confirm_keys;
    use crate::snapshot::SnapshotOp;
    use crate::vm_inventory::{
        EngineBinding, ImageFile, ImagesMeta, VmConfigLoad, VmEntry, VmStatus,
    };
    use reims_core::prelude::VmConfig;
    use std::path::PathBuf;

    /// Every snapshot operation gets its own wording and the right tone:
    /// Create is a plain action, Restore/Delete are destructive.
    #[test]
    fn snapshot_confirm_wording_is_exhaustive_per_operation() {
        let translator = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let mut titles = std::collections::BTreeSet::new();
        for op in [SnapshotOp::Create, SnapshotOp::Restore, SnapshotOp::Delete] {
            let (title, desc, action, destructive) = snapshot_confirm_keys(op);
            assert!(titles.insert(title), "{op:?} shares {title}");
            for key in [title, desc, action] {
                assert!(translator.has(key), "{op:?}: missing bundle key {key}");
            }
            assert_eq!(
                destructive,
                !matches!(op, SnapshotOp::Create),
                "{op:?} tone"
            );
        }
        assert_eq!(
            snapshot_confirm_keys(SnapshotOp::Create).0,
            "dash-create-title"
        );
    }

    fn entry(status: VmStatus) -> VmEntry {
        entry_with(status, true)
    }

    fn entry_with(status: VmStatus, installer_attached: bool) -> VmEntry {
        let mut config = VmConfig::new("vm1");
        config.installer_attached = installer_attached;
        VmEntry {
            name: String::from("vm1"),
            dir_rel: PathBuf::from("vms/vm1"),
            canonical_path: PathBuf::from("vms/vm1"),
            config: VmConfigLoad::Ok(Box::new(config)),
            config_name_mismatch: false,
            engine: EngineBinding::Installed(String::from("eng-1")),
            is_active: false,
            status,
            images: ImagesMeta {
                system_disk: Some(ImageFile {
                    len: 10,
                    modified: None,
                }),
                installer: Some(ImageFile {
                    len: 5,
                    modified: None,
                }),
                boot: Some(ImageFile {
                    len: 1,
                    modified: None,
                }),
                firmware_code: None,
                firmware_vars: None,
            },
            warnings: Vec::new(),
            disk_info: None,
        }
    }

    #[test]
    fn actions_follow_the_entry_matrix() {
        let stopped = actions_for(&entry(VmStatus::Stopped), false);
        assert_eq!(
            stopped,
            VmCardActions {
                start: true,
                stop: false,
                snapshot: true,
                compact: true,
                delete: true,
                // entry() attaches the installer, so cloning is refused here.
                clone: false,
                prepare_installer: false,
            }
        );

        let running = actions_for(
            &entry(VmStatus::Running {
                pid: 7,
                uptime_secs: None,
            }),
            false,
        );
        assert!(running.stop && !running.start && !running.snapshot && !running.delete);

        let suspended = actions_for(&entry(VmStatus::Suspended), false);
        assert!(!suspended.start && !suspended.delete && !suspended.snapshot);

        let conflict = actions_for(&entry(VmStatus::Conflict), false);
        assert!(!conflict.stop && !conflict.delete && !conflict.start);

        // Broken config still stops (status outranks config) but never starts.
        let mut broken = entry(VmStatus::Running {
            pid: 7,
            uptime_secs: None,
        });
        broken.config = VmConfigLoad::Broken(String::from("bad ram_mib"));
        let actions = actions_for(&broken, false);
        assert!(
            actions.stop,
            "a running VM with a broken config must stoppable"
        );

        let broken_stopped = entry(VmStatus::Broken {
            reason: String::from("bad"),
        });
        let actions = actions_for(&broken_stopped, false);
        assert!(!actions.start && actions.delete && actions.snapshot);

        // Attached-but-missing installer blocks the start, offers Prepare.
        let mut missing_installer = entry_with(VmStatus::Stopped, true);
        missing_installer.images.installer = None;
        let actions = actions_for(&missing_installer, false);
        assert!(!actions.start && actions.prepare_installer);

        // No installed engine: catalog-only/missing bindings cannot start,
        // snapshot or prepare, but an already-running VM still cannot be
        // stopped from here (no tool) — delete (manual cleanup) remains.
        let mut no_engine = entry(VmStatus::Stopped);
        no_engine.engine = EngineBinding::CatalogOnly(String::from("eng-1"));
        let actions = actions_for(&no_engine, false);
        assert!(!actions.start && !actions.snapshot && actions.delete);

        // Missing boot image blocks the start only.
        let mut no_boot = entry(VmStatus::Stopped);
        no_boot.images.boot = None;
        let actions = actions_for(&no_boot, false);
        assert!(!actions.start && actions.snapshot);

        // Busy and active entries offer nothing through this matrix.
        assert!(!actions_for(&entry(VmStatus::Stopped), true).start);
        let mut active = entry(VmStatus::Stopped);
        active.is_active = true;
        assert!(!actions_for(&active, false).start);
        assert!(!actions_for(&active, false).delete);

        // Clone matrix: stopped + usable + installed + disk + no installer.
        assert!(
            actions_for(&entry_with(VmStatus::Stopped, false), false).clone,
            "stopped, detached, installed, with disk clones"
        );
        assert!(
            !actions_for(&entry(VmStatus::Stopped), false).clone,
            "installer attached (even with its image present) blocks cloning"
        );
        assert!(
            !actions_for(
                &entry(VmStatus::Running {
                    pid: 7,
                    uptime_secs: None,
                }),
                false,
            )
            .clone
        );
        assert!(!actions_for(&entry(VmStatus::Suspended), false).clone);
        // An attached installer blocks cloning (entry() attaches it in the
        // missing-installer shape below); busy blocks it too.
        assert!(!actions_for(&entry(VmStatus::Stopped), true).clone);
        let mut no_disk = entry(VmStatus::Stopped);
        no_disk.images.system_disk = None;
        assert!(!actions_for(&no_disk, false).clone);
        let attached = entry_with(VmStatus::Stopped, true);
        assert!(attached.usable_config().is_some());
        assert!(
            !actions_for(&attached, false).clone,
            "installer attached blocks cloning"
        );
        let mut no_engine_clone = entry(VmStatus::Stopped);
        no_engine_clone.engine = EngineBinding::CatalogOnly(String::from("eng-1"));
        assert!(!actions_for(&no_engine_clone, false).clone);
        // The active card still offers clone (and nothing else here).
        let mut active = entry_with(VmStatus::Stopped, false);
        active.is_active = true;
        let active_actions = actions_for(&active, false);
        assert!(active_actions.clone, "active VM can be cloned");
        assert!(!active_actions.start && !active_actions.delete);
    }
}
