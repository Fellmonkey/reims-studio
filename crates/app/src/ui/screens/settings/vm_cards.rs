//! Per-VM cards rendered on the Settings screen and on the active VM's card
//! on the Machines page: display, clipboard and machine sizing/devices, plus
//! the shared list editors in `super::vm_editors`.

use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, row, text};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets::{enum_tabs, field};
use crate::{Field, Message, Studio};
use reims_core::prelude::{DiskBus, DiskCache, DiskKind, GraphicsMode};

use super::vm_editors;
use super::{
    disk_cache_windows_warning, drag_in_note, drag_in_supported, fullscreen_hotkey_note,
    fullscreen_hotkey_supported, ime_bridge_note, ime_bridge_supported, toggle_row,
    toggle_row_with_note, toggle_row_with_note_enabled, win32_native_aio_supported,
};

/// The fullscreen-hotkey chord field: [`field`]'s labelled-row layout
/// with the input's enabled state wired through `on_input_maybe`, so
/// the chord text is editable exactly where the hotkey toggle above
/// it is (`enabled` is the same predicate). `widgets::field` takes a
/// plain handler and cannot express the disabled state.
fn hotkey_chord_field<'a>(studio: &'a Studio, enabled: bool) -> Ui<'a> {
    let input: Ui<'a> =
        shadcn_iced::prelude::input("Ctrl+Shift+F", &studio.fullscreen_hotkey.chord_draft)
            .on_input_maybe(enabled.then_some(Message::EditFullscreenHotkeyChord))
            .width(Length::Fill)
            .into();
    let label_text = studio.locale.tr("cfg-fullscreen-hotkey");
    if studio.locale.rtl() {
        let label: Ui<'a> = text(label_text).size(13.0).width(Length::Fill)._boxed();
        return column![label, input].spacing(tokens::GAP_XS)._boxed();
    }
    let label: Ui<'a> = text(label_text)
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        ._boxed();
    row![label, input].spacing(tokens::GAP_SM)._boxed()
}

/// Guest display: aspect lock, auto-resolution (with its optional
/// target display), borderless window, plus the editor for the
/// additional shared folders in `vm.toml` ([`vm_editors`]). The
/// clipboard policy has its own card beside this one
/// ([`clipboard_card`]).
pub(crate) fn display_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-display-eyebrow"),
        tr.tr("settings-display-title"),
        "vm.toml",
        column![
            toggle_row_with_note(
                studio,
                theme,
                "cfg-display-lock-aspect",
                studio.form.lock_aspect_ratio,
                Message::ToggleLockAspect,
                crate::ui::screens::setup::configure::lock_aspect_note(
                    &studio.locale,
                    studio.form.lock_aspect_ratio,
                    studio.vm_config.as_ref().map(|config| config.resolution),
                ),
            ),
            t::divider(),
            column![
                row![
                    t::body(theme, tr.tr("cfg-display-count")),
                    crate::ui::screens::setup::configure::displays_tabs(studio.form.displays),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center),
                t::muted(theme, tr.tr("cfg-display-count-note")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-display-auto-res",
                studio.form.auto_resolution,
                Message::ToggleAutoResolution,
                "cfg-display-auto-res-note",
            ),
            column![
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-display-target"),
                    &studio.form.target_display,
                    tr.tr("settings-display-target-placeholder"),
                    |value| Message::Edit(Field::TargetDisplay, value),
                ),
                row![
                    t::secondary(
                        tr.tr("settings-display-target-save"),
                        Message::SaveTargetDisplay,
                    ),
                    t::muted_inline(theme, tr.tr("settings-display-target-note")),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            // Borderless drives the guest window directly, so it
            // stays visible-but-disabled on a native Wayland session
            // (no guest window to address there), like the tray
            // Fullscreen item and the dashboard button.
            toggle_row_with_note_enabled(
                studio,
                theme,
                "cfg-display-borderless",
                studio.form.borderless,
                crate::tray::fullscreen_guest_window_supported(),
                Message::ToggleBorderless,
                tr.tr("cfg-display-borderless-note"),
            ),
            t::divider(),
            toggle_row_with_note_enabled(
                studio,
                theme,
                "cfg-display-host-drop",
                studio.form.drop_to_guest,
                drag_in_supported(studio),
                Message::ToggleDropToGuest,
                drag_in_note(studio),
            ),
            t::divider(),
            toggle_row_with_note_enabled(
                studio,
                theme,
                "cfg-display-ime-bridge",
                studio.form.ime_bridge,
                ime_bridge_supported(),
                Message::ToggleImeBridge,
                ime_bridge_note(studio),
            ),
            t::divider(),
            column![
                toggle_row_with_note_enabled(
                    studio,
                    theme,
                    "cfg-fullscreen-hotkey",
                    studio.fullscreen_hotkey.enabled,
                    fullscreen_hotkey_supported(),
                    Message::SetFullscreenHotkeyEnabled,
                    fullscreen_hotkey_note(studio),
                ),
                // The chord field follows the toggle's own enabled
                // predicate: where the hotkey service cannot run,
                // the chord text is not editable either (a portable
                // folder carried over from Windows kept it looking
                // editable on Linux while the switch was dead).
                hotkey_chord_field(studio, fullscreen_hotkey_supported()),
                format::maybe(
                    studio
                        .fullscreen_hotkey
                        .invalid
                        .then(|| t::muted(theme, tr.tr("cfg-fullscreen-hotkey-invalid")))
                ),
            ]
            .spacing(tokens::GAP_SM)
            ._boxed(),
            t::divider(),
            vm_editors::shared_folders_section(studio, theme),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Clipboard sync policy: master switch, direction and per-kind toggles.
/// Every control saves the whole policy into `vm.toml` at once (and
/// retunes the running bridge) through the savers in `form.rs`; the
/// wizard mirrors the master switch and kind toggles (see
/// `setup::configure`), the direction tabs live here.
pub(crate) fn clipboard_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let policy = studio.form.clipboard;
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-clipboard-eyebrow"),
        tr.tr("settings-clipboard-title"),
        "vm.toml",
        column![
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-enabled",
                policy.enabled,
                Message::SetClipboardEnabled,
                "cfg-clipboard-enabled-note",
            ),
            t::divider(),
            column![
                t::muted(theme, tr.tr("cfg-clipboard-direction")),
                enum_tabs(
                    vec![
                        tr.tr("cfg-clipboard-direction-bidirectional"),
                        tr.tr("cfg-clipboard-direction-host-to-guest"),
                        tr.tr("cfg-clipboard-direction-guest-to-host"),
                    ],
                    policy.direction,
                    |index| match index {
                        0 => reims_core::prelude::ClipboardDirection::Bidirectional,
                        1 => reims_core::prelude::ClipboardDirection::HostToGuest,
                        _ => reims_core::prelude::ClipboardDirection::GuestToHost,
                    },
                    Message::SetClipboardDirection,
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-text",
                policy.sync_text,
                Message::ToggleClipboardSyncText,
                "cfg-clipboard-text-note",
            ),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-files",
                policy.sync_files,
                Message::ToggleClipboardSyncFiles,
                "cfg-clipboard-files-note",
            ),
            t::divider(),
            toggle_row(
                studio,
                theme,
                "cfg-clipboard-images",
                policy.sync_images,
                Message::ToggleClipboardSyncImages,
                "cfg-clipboard-images-note",
            ),
            t::divider(),
            column![
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-clipboard-limit-text"),
                    &studio.form.clipboard_limit_text_mib,
                    mib_placeholder(reims_core::contracts::DEFAULT_CLIPBOARD_TEXT_BYTES),
                    |value| Message::Edit(Field::ClipboardLimitText, value),
                ),
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-clipboard-limit-image"),
                    &studio.form.clipboard_limit_image_mib,
                    mib_placeholder(reims_core::contracts::DEFAULT_CLIPBOARD_IMAGE_BYTES),
                    |value| Message::Edit(Field::ClipboardLimitImage, value),
                ),
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-clipboard-limit-files"),
                    &studio.form.clipboard_limit_files_mib,
                    mib_placeholder(reims_core::contracts::DEFAULT_CLIPBOARD_FILES_BYTES),
                    |value| Message::Edit(Field::ClipboardLimitFiles, value),
                ),
                t::muted(theme, clipboard_limits_note(studio)),
                t::secondary(
                    tr.tr("settings-clipboard-limits-save"),
                    Message::SaveClipboardLimits,
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// A byte count from the clipboard contract shown in whole MiB (the
/// card's input unit).
fn mib_placeholder(bytes: usize) -> String {
    (bytes / (1024 * 1024)).to_string()
}

/// The clipboard-limits note, with the accepted maxima read from the
/// contract ranges (MiB) so the card never duplicates the numbers the
/// stored policy validates against.
fn clipboard_limits_note(studio: &Studio) -> String {
    const MIB: u64 = 1024 * 1024;
    studio.locale.tr_args(
        "settings-clipboard-limits-max",
        &crate::i18n::make_args([
            (
                "text",
                crate::i18n::num_arg(reims_core::contracts::CLIPBOARD_TEXT_BYTES_RANGE.end() / MIB),
            ),
            (
                "image",
                crate::i18n::num_arg(
                    reims_core::contracts::CLIPBOARD_IMAGE_BYTES_RANGE.end() / MIB,
                ),
            ),
            (
                "files",
                crate::i18n::num_arg(
                    reims_core::contracts::CLIPBOARD_FILES_BYTES_RANGE.end() / MIB,
                ),
            ),
        ]),
    )
}

/// One option of the graphics selector: its mode, label key and
/// whether the user may pick it here.
///
/// `Lavapipe` is deliberately not selectable: it has no `reims-ctl
/// --graphics` value ([`GraphicsMode::ctl_value`] is `None` — a
/// launcher-side diagnostic render for the adapter's `--check`
/// path), and the `reims-ctl start` env does not force
/// `VK_LOADER_DRIVERS_SELECT=lavapipe`, so a VM saved with it starts
/// on the engine's default device regardless. Offering it as a
/// choice would promise a mode the engine never receives. It still
/// gets a (disabled) tab so a saved `graphics = "lavapipe"` reads
/// as lavapipe instead of being masked as the accelerated mode;
/// picking either enabled tab moves the saved mode there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GraphicsOption {
    pub(super) mode: GraphicsMode,
    label_key: &'static str,
    pub(super) selectable: bool,
}

/// The graphics selector's options in tab order: the two modes the
/// engine accepts end to end, then lavapipe as a disabled
/// current-value indicator.
pub(super) const GRAPHICS_OPTIONS: [GraphicsOption; 3] = [
    GraphicsOption {
        mode: GraphicsMode::Reims,
        label_key: "settings-vm-graphics-reims",
        selectable: true,
    },
    GraphicsOption {
        mode: GraphicsMode::SvgaSafe,
        label_key: "settings-vm-graphics-svga",
        selectable: true,
    },
    GraphicsOption {
        mode: GraphicsMode::Lavapipe,
        label_key: "settings-vm-graphics-lavapipe",
        selectable: false,
    },
];

/// The value the selector highlights: the saved mode verbatim —
/// including lavapipe, never masked as another mode's tab.
pub(super) fn graphics_selector_value(current: GraphicsMode) -> GraphicsMode {
    current
}

/// Whether the raw-disk editor holds an unsaved, valid change to write:
/// a different backing kind or device path than `vm.toml` holds, with a
/// raw device path present whenever passthrough is on (the contract
/// refuses a raw kind without one, so Save stays disabled instead of
/// offering a write that cannot land).
fn raw_disk_save_pending(studio: &Studio) -> bool {
    let Some(config) = &studio.vm_config else {
        return false;
    };
    let passthrough = studio.form.raw_disk_passthrough;
    let path = studio.form.raw_disk_path_draft.trim();
    if passthrough {
        reims_core::contracts::is_raw_device_path(path)
            && (config.disk_kind != DiskKind::Raw
                || config.raw_disk_path.as_deref().map(str::trim) != Some(path))
    } else {
        config.disk_kind != DiskKind::Image
    }
}

/// The VM's sizing and devices: RAM/vCPUs, disk controller, graphics,
/// resolution, audio, automatic guest setup, verbose boot, MAC
/// address and USB passthrough. Every control saves
/// into `vm.toml` at once (the savers in `form.rs`) and applies at the
/// next start, where the stale-registration check re-registers what
/// changed; until a VM exists the same form values ride creation.
pub(crate) fn vm_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut resolution_select =
        shadcn_iced::select::select(Some(studio.form.resolution.clone()), |value| {
            Message::SetVmResolution(value)
        })
        .placeholder(tr.tr("cfg-resolution-placeholder"))
        .label(tr.tr("settings-vm-resolution"));
    for width in crate::ui::screens::setup::configure::RESOLUTIONS {
        resolution_select = resolution_select.option(String::from(width), (*width).to_owned());
    }
    // Built directly (not via `enum_tabs`) so the lavapipe tab can
    // be disabled: selectable modes are pressable tabs, lavapipe is
    // a visible-but-unpickable current-value indicator (see
    // `GRAPHICS_OPTIONS`).
    let mut graphics_tabs = shadcn_iced::tabs::tabs(
        graphics_selector_value(studio.form.graphics),
        Message::SetVmGraphics,
    );
    for option in GRAPHICS_OPTIONS {
        graphics_tabs = if option.selectable {
            graphics_tabs.tab(option.mode, tr.tr(option.label_key))
        } else {
            graphics_tabs.disabled_tab(option.mode, tr.tr(option.label_key))
        };
    }
    let graphics_selector: Ui<'a> = graphics_tabs.into();
    let disk_cache_windows_note =
        disk_cache_windows_warning(win32_native_aio_supported(studio), cfg!(windows))
            .then(|| tr.tr("settings-vm-disk-cache-windows"));
    let storage_section: Option<Ui<'a>> = studio
        .vm_config
        .as_ref()
        .filter(|config| config.disk_kind != DiskKind::Raw)
        .map(|config| {
            let path = crate::vm_paths::storage_dir(&studio.portable_root, &studio.vm.name, config);
            let can_move = crate::vm_storage_move::active_move_available(studio, config);
            column![
                t::muted(theme, tr.tr("cfg-storage-label")),
                t::body(theme, path.display().to_string()),
                row![
                    t::secondary_enabled(
                        tr.tr("settings-vm-storage-change"),
                        can_move.then(|| Message::VmListAskMoveStorage(studio.vm.name.clone())),
                    ),
                    t::muted_inline(theme, tr.tr("settings-vm-storage-note")),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed()
        });
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-vm-eyebrow"),
        tr.tr("settings-vm-title"),
        "vm.toml",
        column![
            field(
                studio.locale.rtl(),
                tr.tr("settings-vm-ram"),
                &studio.form.ram,
                "8192",
                |value| Message::Edit(Field::Ram, value),
            ),
            field(
                studio.locale.rtl(),
                tr.tr("settings-vm-vcpus"),
                &studio.form.vcpus,
                "4",
                |value| Message::Edit(Field::Vcpus, value),
            ),
            t::secondary(tr.tr("settings-vm-save-sizing"), Message::SaveVmSizing),
            t::divider(),
            column![
                t::muted(theme, tr.tr("settings-vm-disk-controller")),
                enum_tabs(
                    vec![
                        tr.tr("cfg-disk-controller-nvme"),
                        tr.tr("cfg-disk-controller-ahci"),
                    ],
                    studio.form.disk_bus,
                    |index| match index {
                        0 => DiskBus::Nvme,
                        _ => DiskBus::SataLegacy,
                    },
                    Message::SetVmDiskBus,
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            column![
                t::muted(theme, tr.tr("settings-vm-disk-cache")),
                enum_tabs(
                    vec![
                        tr.tr("cfg-disk-cache-default"),
                        tr.tr("cfg-disk-cache-writeback"),
                        tr.tr("cfg-disk-cache-none"),
                        tr.tr("cfg-disk-cache-unsafe"),
                    ],
                    studio.form.disk_cache,
                    |index| match index {
                        0 => DiskCache::Default,
                        1 => DiskCache::Writeback,
                        2 => DiskCache::None,
                        _ => DiskCache::Unsafe,
                    },
                    Message::SetVmDiskCache,
                ),
                t::muted(theme, tr.tr("cfg-disk-cache-note")),
                format::maybe(
                    disk_cache_windows_note
                        .as_ref()
                        .map(|text| t::muted(theme, text.clone()))
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            format::maybe(storage_section),
            t::divider(),
            // The same raw-disk fields the wizard's ExistingDisk branch
            // offers, saved into vm.toml here: re-pick a moved host device
            // or switch the system disk between the launcher image and raw
            // passthrough. The contract validates the kind/path pair.
            column![
                checkbox(studio.form.raw_disk_passthrough)
                    .label(tr.tr("cfg-raw-disk-toggle"))
                    .on_toggle(Message::ToggleRawDiskPassthrough),
                t::muted(theme, tr.tr("cfg-raw-disk-tip")),
                format::maybe(studio.form.raw_disk_passthrough.then(|| {
                    crate::ui::screens::setup::configure::raw_disk_fields(studio, theme)
                })),
                row![
                    t::secondary_enabled(
                        tr.tr("set-save-settings"),
                        raw_disk_save_pending(studio).then_some(Message::SaveRawDisk),
                    ),
                    t::muted_inline(theme, tr.tr("settings-vm-next-start")),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            column![
                t::muted(theme, tr.tr("settings-vm-graphics")),
                graphics_selector,
                t::muted(theme, tr.tr("settings-vm-graphics-lavapipe-note")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            Ui::from(resolution_select),
            toggle_row(
                studio,
                theme,
                "settings-vm-audio",
                studio.form.audio,
                Message::ToggleVmAudio,
                "settings-vm-audio-note",
            ),
            toggle_row(
                studio,
                theme,
                "settings-vm-verbose",
                studio.form.verbose,
                Message::ToggleVmVerbose,
                "settings-vm-verbose-note",
            ),
            toggle_row(
                studio,
                theme,
                "settings-vm-guest-tools",
                studio.form.guest_tools,
                Message::ToggleGuestTools,
                "settings-vm-guest-tools-note",
            ),
            column![
                field(
                    studio.locale.rtl(),
                    tr.tr("settings-vm-mac"),
                    &studio.form.mac,
                    "52:54:00:11:22:33",
                    |value| Message::Edit(Field::Mac, value),
                ),
                row![
                    t::secondary(tr.tr("settings-vm-save-mac"), Message::SaveVmMac),
                    t::muted_inline(theme, tr.tr("settings-vm-mac-note")),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                .wrap(),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
            vm_editors::usb_devices_section(studio, theme),
            t::muted(theme, tr.tr("settings-vm-next-start")),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}
