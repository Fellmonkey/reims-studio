//! Configure step: macOS version, installer source and VM sizing.
//!
//! The recommended values come from the last Doctor run: the RAM slider is
//! bounded by the host's free memory and the vCPU slider by its logical
//! processors. When Doctor has not run yet (or a probe failed), conservative
//! defaults stand in so the step still works.

use crate::state::LocaleState;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{format, tokens, widgets};
use crate::{Field, InstallerKind, Message, Studio, catalog, selected};
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row, slider, text};
use iced::{Length, Theme};
use reims_core::contracts::Resolution;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::KeymapPreset;
use reims_core::prelude::{SHAPE_STEP_MAX, nearest_shape, reduced_ratio, shape_step};

/// Minimum guest RAM, in MiB; below this macOS refuses to feel usable.
const MIN_RAM_MIB: u64 = 2048;
/// Headroom kept for the host when the RAM slider hits its maximum.
const RAM_HEADROOM_MIB: u64 = 2048;
/// Recommended guest RAM: macOS stays comfortable at 8 GiB with headroom.
const RECOMMENDED_RAM_MIB: u64 = 8 * 1024;
/// Share of the available memory recommended when the host has under 8 GiB.
const LOW_MEMORY_NUMERATOR: u64 = 3;
const LOW_MEMORY_DENOMINATOR: u64 = 4;
/// Standard vCPU recommendation cap, in physical cores.
const RECOMMENDED_VCPUS_CAP: usize = 8;
/// Fallback logical processors when no Doctor probe ran yet.
const FALLBACK_LOGICAL_CPUS: usize = 4;
/// Fallback physical cores when no Doctor probe ran yet.
const FALLBACK_PHYSICAL_CPUS: usize = 2;
/// Fallback free host memory when no Doctor probe ran yet.
const FALLBACK_AVAILABLE_MIB: u64 = 16 * 1024;
/// Minimum system disk size, in GiB (the contract's `DISK_SIZE_GIB_RANGE` start).
const MIN_DISK_SIZE_GIB: u64 = 32;
/// Recommended system disk size for a new VM, in GiB (the contract default).
const RECOMMENDED_DISK_SIZE_GIB: u64 = 128;
/// Free-space floor/assumption for the disk slider, in GiB: the slider top is
/// at least this even when the portable volume reports less (a thin qcow2
/// needs little host space up front), and it stands in when no volume free
/// space has been sampled yet.
const FALLBACK_FREE_DISK_GIB: u64 = 512;
/// Top of the disk slider, in GiB; larger sizes stay available in the
/// contract but are not offered as slider stops.
const DISK_SLIDER_MAX_GIB: u64 = 4096;
/// Disk slider step, in GiB.
const DISK_SLIDER_STEP_GIB: f32 = 32.0;
const GIB_BYTES: u64 = 1024 * 1024 * 1024;

/// Standard guest resolutions, newest first in display order. Shared by
/// the Configure picker and the Settings VM card's resolution picker.
pub(crate) const RESOLUTIONS: [&str; 5] = [
    "3840x2160",
    "2560x1440",
    "1920x1080",
    "1366x768",
    "1280x720",
];

const DEFAULT_RESOLUTION: &str = "1920x1080";

/// Renders the guest configuration card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let engine = selected(studio);
    let macos_select = macos_select(studio, engine, theme);
    let kind_labels = vec![
        tr.tr("cfg-kind-online"),
        tr.tr("cfg-kind-offline"),
        tr.tr("cfg-kind-custom"),
        tr.tr("cfg-kind-existing"),
    ];
    let installer_tabs = widgets::enum_tabs(
        kind_labels,
        studio.installer.kind,
        |index| match index {
            0 => InstallerKind::Online,
            1 => InstallerKind::Offline,
            2 => InstallerKind::Custom,
            _ => InstallerKind::ExistingDisk,
        },
        Message::InstallerKind,
    );
    // An existing disk asks for no macOS version and sizes no new disk:
    // both rows hide (the import source and its note take their place).
    let existing_disk = studio.installer.kind == InstallerKind::ExistingDisk;
    let ram = ram_slider(studio, theme);
    let cpus = cpu_slider(studio, theme);
    let disk = disk_slider(studio, theme);
    let resolution = resolution_picker(studio, theme);
    let display = display_presets(studio, theme);
    let network = network_presets(studio, theme);

    let mut body = column![
        field(
            studio.locale.rtl(),
            tr.tr("cfg-name"),
            &studio.vm_name,
            tr.tr("cfg-name-placeholder"),
            |value| { Message::Edit(Field::VmName, value) }
        ),
        format::maybe((!existing_disk).then(|| t::body(theme, tr.tr("cfg-version-question"))),),
        format::maybe((!existing_disk).then_some(macos_select)),
        t::body(theme, tr.tr("cfg-installer-source")),
        installer_tabs,
        t::muted(
            theme,
            match studio.installer.kind {
                InstallerKind::Online => tr.tr("cfg-online-note"),
                InstallerKind::Offline => tr.tr_args(
                    "cfg-offline-note",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::str_arg(&studio.form.macos_version)
                    )]),
                ),
                InstallerKind::Custom => tr.tr("cfg-custom-note"),
                InstallerKind::ExistingDisk => tr.tr("cfg-existing-note"),
            }
        ),
        format::maybe(
            (studio.installer.kind == InstallerKind::Custom || existing_disk).then(|| {
                row![
                    container(field(
                        studio.locale.rtl(),
                        tr.tr(if existing_disk {
                            "cfg-existing-path"
                        } else {
                            "cfg-image-path"
                        }),
                        &studio.installer.source,
                        if existing_disk {
                            "C:\\path\\to\\disk.qcow2"
                        } else {
                            "C:\\path\\to\\installer.dmg"
                        },
                        |value| Message::Edit(Field::InstallerSource, value),
                    ))
                    .width(Length::Fill),
                    t::secondary(tr.tr("cfg-image-browse"), Message::PickInstallerImage),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                ._boxed()
            }),
        ),
        t::divider(),
        ram,
        cpus,
        format::maybe((!existing_disk).then_some(disk)),
        resolution,
        display,
        network,
    ]
    .spacing(tokens::GAP_MD);

    if studio.form.vm_created {
        body = body
            .push(t::body(theme, tr.tr("cfg-created-title")))
            .push(t::body(theme, tr.tr("recovery-steps")))
            .push(t::muted(theme, tr.tr("recovery-note")));
    }
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("cfg-eyebrow"),
        tr.tr("cfg-title"),
        tr.tr("cfg-meta"),
        // Scrollable like the Doctor step: the full form (network and
        // display presets included) outgrows the wizard body at the
        // default window size, and the bottom rows must stay reachable.
        t::scroll_box_dir(studio.locale.rtl(), body),
    )
}

/// Reachable guest services: the three preset forwards. SSH stays on this
/// host alone; file sharing and Screen Sharing bind every interface, so any
/// device on the host's network can reach them at the forwarded port.
fn network_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    column![
        t::body(theme, tr.tr("cfg-network-title")),
        t::hint(
            row![
                checkbox(studio.form.forward_ssh)
                    .label(tr.tr("cfg-fwd-ssh"))
                    .on_toggle(Message::ToggleSshForward),
                t::badge(tr.tr("dash-scope-pc"), t::Tone::Info),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-fwd-ssh-tip"),
        ),
        t::hint(
            row![
                checkbox(studio.form.forward_smb)
                    .label(tr.tr("cfg-fwd-smb"))
                    .on_toggle(Message::ToggleSmbForward),
                t::badge(tr.tr("dash-scope-net"), t::Tone::Warning),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-fwd-smb-tip"),
        ),
        t::hint(
            row![
                checkbox(studio.form.forward_screen_sharing)
                    .label(tr.tr("cfg-fwd-screen"))
                    .on_toggle(Message::ToggleScreenSharingForward),
                t::badge(tr.tr("dash-scope-net"), t::Tone::Warning),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-fwd-screen-tip"),
        ),
        t::hint(
            row![
                checkbox(studio.form.auto_guest_setup)
                    .label(tr.tr("cfg-auto-tools"))
                    .on_toggle(Message::ToggleAutoGuestSetup),
                t::badge(tr.tr("cfg-recommended-badge"), t::Tone::Success),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-auto-tools-tip"),
        ),
        column![
            t::body(theme, tr.tr("cfg-keymap-title")),
            widgets::enum_tabs(
                vec![tr.tr("cfg-keymap-raw"), tr.tr("cfg-keymap-mac")],
                match studio.form.keymap.preset() {
                    KeymapPreset::Mac => KeymapPreset::Mac,
                    _ => KeymapPreset::Raw,
                },
                |index| match index {
                    0 => KeymapPreset::Raw,
                    _ => KeymapPreset::Mac,
                },
                Message::SetKeymapPreset,
            ),
            t::muted(theme, tr.tr("cfg-keymap-note")),
        ]
        .spacing(tokens::GAP_XS),
        t::muted(theme, tr.tr("cfg-network-note")),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed()
}

/// Display and clipboard preferences, saved into `vm.toml` with the VM.
/// A fresh install starts with aspect lock, auto-resolution and clipboard
/// file sync on (the helpful trio); borderless stays off. Each row carries
/// an info icon whose tooltip says what the option does and when it helps.
fn display_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    column![
        t::body(theme, tr.tr("cfg-display-title")),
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

/// One display-preset row: the checkbox plus an info icon whose tooltip
/// (the setting's explanation note, shared with the Settings card) says
/// what the option does and when it helps.
fn display_row<'a>(control: Ui<'a>, tip: String) -> Ui<'a> {
    let glyph: Ui<'a> = match shadcn_iced::prelude::Icon::from_name("info") {
        Some(icon) => icon.sized(14)._boxed(),
        None => text("i").size(12.0)._boxed(),
    };
    row![control, t::hint(glyph, tip)]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed()
}

/// macOS version select whose options come from the selected engine.
fn macos_select<'a>(
    studio: &'a Studio,
    engine: Option<&EngineRelease>,
    theme: &'a Theme,
) -> Ui<'a> {
    let tr = &studio.locale;
    let mut select =
        shadcn_iced::select::select(Some(studio.form.macos_version.clone()), |value| {
            Message::Edit(Field::MacVersion, value)
        })
        .placeholder(tr.tr("cfg-version-placeholder"))
        .label(tr.tr("cfg-version-label"));
    let mut added = 0;
    for version in ["26.4", "26.5", "27.0", "27.1", "27.2"] {
        if engine.is_none_or(|engine| catalog::supports_macos(engine, version)) {
            select = select.option(String::from(version), format!("macOS {version}"));
            added += 1;
        }
    }
    // An engine without any listed match still needs at least one supported
    // option; fall back to its advertised minimum.
    if added == 0
        && let Some(engine) = engine
    {
        let base = engine.supported_macos_range.trim().trim_end_matches('+');
        if !base.is_empty() {
            select = select.option(String::from(base), format!("macOS {base}"));
        }
    }
    column![Ui::from(select), t::muted(theme, tr.tr("cfg-version-hint"))]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// RAM slider from 2 GiB up to the host's free memory minus headroom.
fn ram_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let available = studio
        .metrics
        .host_available_mib
        .unwrap_or(FALLBACK_AVAILABLE_MIB);
    let max = (available.saturating_sub(RAM_HEADROOM_MIB)).max(MIN_RAM_MIB);
    // 8 GiB is plenty for macOS; below that, recommend 3/4 of the free memory.
    let recommended = if available >= RECOMMENDED_RAM_MIB {
        RECOMMENDED_RAM_MIB
    } else {
        (available * LOW_MEMORY_NUMERATOR / LOW_MEMORY_DENOMINATOR).max(MIN_RAM_MIB)
    };
    let recommended = recommended.clamp(MIN_RAM_MIB, max);
    let current = studio
        .form
        .ram
        .trim()
        .parse::<u64>()
        .unwrap_or(MIN_RAM_MIB)
        .clamp(MIN_RAM_MIB, max);

    #[expect(
        clippy::cast_precision_loss,
        reason = "host memory in MiB stays far below 2^24 (16 TiB), so the slider endpoints are exact in f32"
    )]
    let range = MIN_RAM_MIB as f32..=max as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "current is clamped into the same MiB range, exact in f32"
    )]
    let value = current as f32;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the slider emits only values inside MIN_RAM_MIB..=max, non-negative MiB counts"
    )]
    let control: Ui<'a> = slider(range, value, |value| {
        Message::Edit(Field::Ram, format!("{}", value.round() as u64))
    })
    .step(512.0_f32)
    .width(Length::Fill)
    ._boxed();

    let tr = &studio.locale;
    slider_block(
        studio,
        theme,
        tr.tr("cfg-ram"),
        tr.tr_args(
            "cfg-gib",
            &crate::i18n::make_args([("n", crate::i18n::num_arg(human_gib(current)))]),
        ),
        control,
        tr.tr_args(
            "cfg-ram-hint",
            &crate::i18n::make_args([
                ("free", crate::i18n::num_arg(human_gib(available))),
                ("rec", crate::i18n::num_arg(human_gib(recommended))),
            ]),
        ),
        current == recommended,
    )
}

/// vCPU slider from 1 up to the host's logical processors.
fn cpu_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let logical = if studio.metrics.cpu_logical > 0 {
        studio.metrics.cpu_logical
    } else {
        FALLBACK_LOGICAL_CPUS
    };
    let physical = if studio.metrics.cpu_physical > 0 {
        studio.metrics.cpu_physical
    } else {
        FALLBACK_PHYSICAL_CPUS
    };
    let recommended_cpus = physical.clamp(1, RECOMMENDED_VCPUS_CAP);
    let current = studio
        .form
        .vcpus
        .trim()
        .parse::<u32>()
        .unwrap_or(1)
        .clamp(1, u32::try_from(logical).unwrap_or(u32::MAX));

    #[expect(
        clippy::cast_precision_loss,
        reason = "logical CPU counts stay far below 2^24, so the slider endpoint is exact in f32"
    )]
    let range = 1.0..=logical as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "current is clamped into 1..=logical, exact in f32"
    )]
    let value = current as f32;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the slider emits only values inside 1..=logical CPUs, a small positive range"
    )]
    let control: Ui<'a> = slider(range, value, |value| {
        Message::Edit(Field::Vcpus, format!("{}", value.round() as u32))
    })
    .step(1.0_f32)
    .width(Length::Fill)
    ._boxed();

    let tr = &studio.locale;
    slider_block(
        studio,
        theme,
        tr.tr("cfg-vcpus"),
        current.to_string(),
        control,
        tr.tr_args(
            "cfg-vcpus-hint",
            &crate::i18n::make_args([
                ("logical", crate::i18n::num_arg(logical as u64)),
                ("physical", crate::i18n::num_arg(physical as u64)),
                ("rec", crate::i18n::num_arg(recommended_cpus as u64)),
            ]),
        ),
        current as usize == recommended_cpus,
    )
}

/// The disk slider's derived bounds for one sampled free-space value
/// (in GiB): the slider top, the recommended pick, and the effective free
/// space the hint and the low-space warning judge against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskSliderBounds {
    max_gib: u64,
    recommended_gib: u64,
    free_gib: u64,
}

/// Pure disk-slider math: `max = clamp(max(512, free), 32, 4096)`, with the
/// effective free space falling back to 512 GiB when no sample exists yet
/// (`None`) or the sample read zero (an unmeasured volume). The recommended
/// pick is the 128 GiB contract default, clamped into the slider range.
fn disk_slider_bounds(free_gib: Option<u64>) -> DiskSliderBounds {
    let free_gib = match free_gib {
        Some(free) if free > 0 => free,
        _ => FALLBACK_FREE_DISK_GIB,
    };
    let max_gib = free_gib
        .max(FALLBACK_FREE_DISK_GIB)
        .clamp(MIN_DISK_SIZE_GIB, DISK_SLIDER_MAX_GIB);
    DiskSliderBounds {
        max_gib,
        recommended_gib: RECOMMENDED_DISK_SIZE_GIB.clamp(MIN_DISK_SIZE_GIB, max_gib),
        free_gib,
    }
}

/// Whether the chosen size exceeds the effective free space. A thin qcow2
/// grows on demand, so this is a soft warning only — it never blocks the
/// choice.
fn disk_exceeds_free(current_gib: u64, bounds: &DiskSliderBounds) -> bool {
    current_gib > bounds.free_gib
}

/// System disk slider from 32 GiB up to the portable volume's free space
/// (floored and capped as [`disk_slider_bounds`] derives). Once the VM is
/// created the form stays visible, but the disk already exists at its
/// chosen size, so the slider collapses to its read-only value instead of
/// an active control.
fn disk_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let free_gib = studio.metrics.host.as_ref().and_then(|host| {
        // A zero sample means the volume could not be measured (see
        // `HostMetrics::volume_free_bytes`): no free figure to offer.
        (host.volume_free_bytes > 0).then(|| host.volume_free_bytes.div_ceil(GIB_BYTES))
    });
    let bounds = disk_slider_bounds(free_gib);
    let parsed = studio
        .form
        .disk_size_gib
        .trim()
        .parse::<u64>()
        .unwrap_or(RECOMMENDED_DISK_SIZE_GIB);
    let current = if studio.form.vm_created {
        // The created disk keeps its exact size; the slider top must not
        // rewrite the value the form is only displaying.
        parsed.max(MIN_DISK_SIZE_GIB)
    } else {
        parsed.clamp(MIN_DISK_SIZE_GIB, bounds.max_gib)
    };

    let tr = &studio.locale;
    let control: Ui<'a> = if studio.form.vm_created {
        widgets::placeholder()
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "disk sizes stay within 32..=4096 GiB, exact in f32"
        )]
        let range = MIN_DISK_SIZE_GIB as f32..=bounds.max_gib as f32;
        #[expect(
            clippy::cast_precision_loss,
            reason = "current is clamped into the same GiB range, exact in f32"
        )]
        let value = current as f32;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the slider emits only values inside 32..=max GiB, non-negative counts"
        )]
        let control: Ui<'a> = slider(range, value, |value| {
            Message::Edit(Field::DiskSize, format!("{}", value.round() as u64))
        })
        .step(DISK_SLIDER_STEP_GIB)
        .width(Length::Fill)
        ._boxed();
        control
    };

    let block = slider_block(
        studio,
        theme,
        tr.tr("cfg-disk"),
        tr.tr_args(
            "cfg-gib",
            &crate::i18n::make_args([("n", crate::i18n::num_arg(current))]),
        ),
        control,
        tr.tr_args(
            "cfg-disk-hint",
            &crate::i18n::make_args([
                ("free", crate::i18n::num_arg(bounds.free_gib)),
                ("rec", crate::i18n::num_arg(bounds.recommended_gib)),
            ]),
        ),
        current == bounds.recommended_gib,
    );
    if disk_exceeds_free(current, &bounds) {
        column![block, t::muted(theme, tr.tr("cfg-disk-low-space"))]
            .spacing(tokens::GAP_XS)
            ._boxed()
    } else {
        block
    }
}

/// Resolution dropdown; a non-standard value reveals the custom text field.
fn resolution_picker<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let native = studio
        .metrics
        .screen_native
        .map(|(w, h)| format!("{w}x{h}"));
    let recommended = native.as_deref().unwrap_or(DEFAULT_RESOLUTION);
    let tr = &studio.locale;
    let mut select = shadcn_iced::select::select(Some(studio.form.resolution.clone()), |value| {
        Message::Edit(Field::Resolution, value)
    })
    .placeholder(tr.tr("cfg-resolution-placeholder"))
    .label(tr.tr("cfg-resolution-label"));
    for width in RESOLUTIONS {
        let label = if width == recommended {
            tr.tr_args(
                "cfg-resolution-recommended",
                &crate::i18n::make_args([("res", crate::i18n::str_arg(width))]),
            )
        } else {
            width.to_owned()
        };
        select = select.option(String::from(width), label);
    }
    let is_standard = RESOLUTIONS.contains(&studio.form.resolution.as_str());
    let mut items: Vec<Ui<'a>> = vec![select.into()];
    if !is_standard {
        items.push(field(
            studio.locale.rtl(),
            tr.tr("cfg-custom"),
            &studio.form.resolution,
            "1920x1080",
            |value| Message::Edit(Field::Resolution, value),
        ));
    }
    items.push(t::muted(
        theme,
        match &native {
            Some(native) => tr.tr_args(
                "cfg-native-hint",
                &crate::i18n::make_args([("res", crate::i18n::str_arg(native))]),
            ),
            None => tr.tr("cfg-default-hint"),
        },
    ));
    // The engine's shape opening (at most 1080px high) surprises next to a
    // 3840x2160 pick, so it is spelled out where the size is chosen, not
    // only under the lock toggle below.
    items.push(t::muted(theme, tr.tr("cfg-resolution-shape-note")));
    column(items).spacing(tokens::GAP_XS)._boxed()
}

/// A labelled slider with its current value and a hint line.
fn slider_block<'a>(
    studio: &Studio,
    theme: &'a Theme,
    label: impl Into<String>,
    value: String,
    control: Ui<'a>,
    hint: String,
    recommended: bool,
) -> Ui<'a> {
    let value_row = row![
        text(label.into())
            .size(13.0)
            .width(Length::Fixed(tokens::LABEL_W)),
        text(value).size(13.0),
        if recommended {
            t::badge(studio.locale.tr("cfg-recommended-badge"), t::Tone::Success)
        } else {
            widgets::placeholder()
        },
    ]
    .spacing(tokens::GAP_SM)
    .align_y(iced::Alignment::Center);
    column![value_row, control, t::muted(theme, hint)]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// MiB rounded to a readable GiB number.
fn human_gib(mib: u64) -> u64 {
    mib / 1024
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::setup::configure::DEFAULT_RESOLUTION;
    use crate::ui::screens::setup::configure::LOW_MEMORY_DENOMINATOR;
    use crate::ui::screens::setup::configure::LOW_MEMORY_NUMERATOR;
    use crate::ui::screens::setup::configure::MIN_RAM_MIB;
    use crate::ui::screens::setup::configure::RAM_HEADROOM_MIB;
    use crate::ui::screens::setup::configure::RECOMMENDED_RAM_MIB;
    use crate::ui::screens::setup::configure::RECOMMENDED_VCPUS_CAP;
    use crate::ui::screens::setup::configure::RESOLUTIONS;

    #[test]
    fn ram_slider_math_stays_within_bounds() {
        // 8 GiB free: max = 6 GiB, recommended = 8 GiB clamped to max.
        // 16/32 GiB free: recommended capped at 8 GiB.
        // Under 8 GiB free: recommend 3/4 of available (floor at 2 GiB).
        for (available, expected_max, expected_rec) in [
            (8 * 1024u64, 6 * 1024, 6 * 1024),
            (10 * 1024, 8 * 1024, 8 * 1024),
            (16 * 1024, 14 * 1024, 8 * 1024),
            (32 * 1024, 30 * 1024, 8 * 1024),
            (4 * 1024, 2 * 1024, 2 * 1024),
            (0, 2 * 1024, 2 * 1024),
        ] {
            let max = available.saturating_sub(RAM_HEADROOM_MIB).max(MIN_RAM_MIB);
            let base = if available >= RECOMMENDED_RAM_MIB {
                RECOMMENDED_RAM_MIB
            } else {
                available * LOW_MEMORY_NUMERATOR / LOW_MEMORY_DENOMINATOR
            };
            let recommended = base.clamp(MIN_RAM_MIB, max);
            assert_eq!(max, expected_max, "available={available}");
            assert_eq!(recommended, expected_rec, "available={available}");
        }
    }

    #[test]
    fn disk_slider_math_floors_caps_and_warns() {
        use crate::ui::screens::setup::configure::{
            DiskSliderBounds, disk_exceeds_free, disk_slider_bounds,
        };

        // (sampled free GiB, effective free, slider max, recommended)
        for (sampled, free, max, recommended) in [
            (None, 512, 512, 128),
            (Some(0), 512, 512, 128),
            (Some(20), 20, 512, 128),
            (Some(64), 64, 512, 128),
            (Some(128), 128, 512, 128),
            (Some(2048), 2048, 2048, 128),
            (Some(8192), 8192, 4096, 128),
        ] {
            assert_eq!(
                disk_slider_bounds(sampled),
                DiskSliderBounds {
                    max_gib: max,
                    recommended_gib: recommended,
                    free_gib: free,
                },
                "free={sampled:?}"
            );
        }

        // At the recommended 128 GiB pick, the soft warning fires only
        // when the effective free space is smaller than the choice; the
        // 512 GiB floor keeps the slider usable on near-full volumes.
        for (sampled, warns) in [
            (None, false),
            (Some(0), false),
            (Some(20), true),
            (Some(64), true),
            (Some(128), false),
            (Some(2048), false),
        ] {
            let bounds = disk_slider_bounds(sampled);
            assert_eq!(disk_exceeds_free(128, &bounds), warns, "free={sampled:?}");
            assert!(!disk_exceeds_free(bounds.free_gib, &bounds));
            assert!(disk_exceeds_free(bounds.free_gib + 1, &bounds));
        }
    }

    #[test]
    fn vcpu_recommendation_is_capped() {
        let cap = RECOMMENDED_VCPUS_CAP;
        assert_eq!(16usize.min(cap), 8);
        assert_eq!(4usize.min(cap), 4);
    }

    #[test]
    fn default_resolution_is_a_standard_one() {
        assert!(RESOLUTIONS.contains(&DEFAULT_RESOLUTION));
    }
}
