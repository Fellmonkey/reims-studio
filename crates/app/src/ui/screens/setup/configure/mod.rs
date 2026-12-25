//! Configure step: macOS version, installer source and VM sizing.
//!
//! The recommended values come from the last Doctor run: the RAM slider is
//! bounded by the host's free memory and the vCPU slider by its logical
//! processors. When Doctor has not run yet (or a probe failed), conservative
//! defaults stand in so the step still works.

mod display;
mod guest;
mod network;
mod sizing;
#[cfg(test)]
mod tests;

use crate::state::LocaleState;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{tokens, widgets};
use crate::{Field, InstallerKind, Message, Studio};
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row, text};
use iced::{Background, Border, Length, Theme};
use reims_core::prelude::KeymapPreset;

use display::display_presets;
use guest::guest_presets;
use network::network_presets;
use sizing::{cpu_slider, disk_slider, ram_slider, resolution_picker};

pub(crate) use display::{RESOLUTIONS, displays_tabs, lock_aspect_note};
pub(crate) use network::{bridge_section, forwards_enabled, network_mode_tabs};
pub(crate) use sizing::{CpuBounds, RamBounds, cpu_bounds, disk_slider_bounds, ram_bounds};

/// Renders the guest configuration card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let macos_select = macos_select(studio, theme);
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
    let guest = guest_presets(studio, theme);

    // System: VM identity, macOS version and what feeds the installer.
    let mut system_fields: Vec<Ui<'a>> = vec![field(
        rtl,
        tr.tr("cfg-name"),
        &studio.vm.name,
        tr.tr("cfg-name-placeholder"),
        |value| Message::Edit(Field::VmName, value),
    )];
    if !existing_disk {
        system_fields.push(
            column![t::body(theme, tr.tr("cfg-version-question")), macos_select,]
                .spacing(tokens::GAP_XS)
                ._boxed(),
        );
    }
    system_fields.push(t::body(theme, tr.tr("cfg-installer-source")));
    system_fields.push(installer_tabs);
    system_fields.push(t::muted(
        theme,
        match studio.installer.kind {
            InstallerKind::Online => tr.tr("cfg-online-note"),
            InstallerKind::Offline => tr.tr_args(
                "cfg-offline-note",
                &crate::i18n::make_args([(
                    "version",
                    crate::i18n::str_arg(&studio.form.macos_version),
                )]),
            ),
            InstallerKind::Custom => tr.tr("cfg-custom-note"),
            InstallerKind::ExistingDisk => tr.tr("cfg-existing-note"),
        },
    ));
    if existing_disk {
        system_fields.push(display_row(
            checkbox(studio.form.raw_disk_passthrough)
                .label(tr.tr("cfg-raw-disk-toggle"))
                .on_toggle(Message::ToggleRawDiskPassthrough)
                ._boxed(),
            tr.tr("cfg-raw-disk-tip"),
        ));
        if studio.form.raw_disk_passthrough {
            system_fields.push(raw_disk_fields(studio, theme));
        }
    }
    if studio.installer.kind == InstallerKind::Custom
        || (existing_disk && !studio.form.raw_disk_passthrough)
    {
        system_fields.push(
            row![
                container(field(
                    rtl,
                    tr.tr(if existing_disk {
                        "cfg-existing-path"
                    } else {
                        "cfg-image-path"
                    }),
                    &studio.installer.source,
                    if existing_disk {
                        tr.tr("cfg-existing-path-placeholder")
                    } else {
                        tr.tr("cfg-image-path-placeholder")
                    },
                    |value| Message::Edit(Field::InstallerSource, value),
                ))
                .width(Length::Fill),
                t::secondary(tr.tr("cfg-image-browse"), Message::PickInstallerImage),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
        );
    }
    // A raw passthrough has no launcher-owned disk or installer image to
    // place, so the storage row stays hidden there.
    let raw_passthrough = existing_disk && studio.form.raw_disk_passthrough;
    if !raw_passthrough {
        let storage_path = crate::vm_paths::storage_dir_from_draft(
            &studio.portable_root,
            &studio.vm.name,
            &studio.form.storage_dir_draft,
        );
        system_fields.push(
            column![
                row![
                    container(field(
                        rtl,
                        tr.tr("cfg-storage-label"),
                        &studio.form.storage_dir_draft,
                        tr.tr("cfg-storage-placeholder"),
                        |value| Message::Edit(Field::StorageDir, value),
                    ))
                    .width(Length::Fill),
                    t::secondary(tr.tr("cfg-storage-browse"), Message::PickStorageDir),
                ]
                .spacing(tokens::GAP_SM)
                .align_y(iced::Alignment::Center)
                ._boxed(),
                t::muted(
                    theme,
                    tr.tr_args(
                        "cfg-storage-note",
                        &crate::i18n::make_args([(
                            "path",
                            crate::i18n::owned_arg(storage_path.display().to_string()),
                        )]),
                    ),
                ),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
        );
    }
    let system = section(
        theme,
        rtl,
        tr.tr("cfg-system-title"),
        column(system_fields).spacing(tokens::GAP_SM)._boxed(),
    );

    // Hardware: the sizing sliders plus extended L2.
    let mut hardware_fields: Vec<Ui<'a>> = vec![ram, cpus];
    if !existing_disk {
        hardware_fields.push(disk);
    }
    hardware_fields.push(display_row(
        checkbox(studio.form.disk_extended_l2)
            .label(tr.tr("cfg-disk-extended-l2"))
            .on_toggle(Message::ToggleExtendedL2)
            ._boxed(),
        tr.tr("cfg-disk-extended-l2-tip"),
    ));
    let hardware = section(
        theme,
        rtl,
        tr.tr("cfg-hardware-title"),
        column(hardware_fields).spacing(tokens::GAP_MD)._boxed(),
    );

    let display_section = section(
        theme,
        rtl,
        tr.tr("cfg-display-title"),
        column![resolution, display]
            .spacing(tokens::GAP_MD)
            .width(Length::Fill)
            ._boxed(),
    );
    let network_section = section(theme, rtl, tr.tr("cfg-network-title"), network);
    let guest_section = section(theme, rtl, tr.tr("cfg-guest-title"), guest);
    let keymap_section = section(
        theme,
        rtl,
        tr.tr("cfg-keymap-title"),
        column![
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
        .spacing(tokens::GAP_XS)
        ._boxed(),
    );

    let mut sections: Vec<Ui<'a>> = Vec::new();
    if studio.form.vm_created {
        sections.push(recovery_panel(theme, tr));
    }
    sections.extend([
        system,
        hardware,
        display_section,
        network_section,
        guest_section,
        keymap_section,
    ]);
    let mut body_items: Vec<Ui<'a>> = Vec::new();
    for (index, section) in sections.into_iter().enumerate() {
        if index > 0 {
            body_items.push(t::divider());
        }
        body_items.push(section);
    }
    t::card_headed(
        rtl,
        tr.tr("cfg-eyebrow"),
        tr.tr("cfg-title"),
        tr.tr("cfg-meta"),
        // Scrollable like the Doctor step: the full form (network and
        // display presets included) outgrows the wizard body at the
        // default window size, and the bottom rows must stay reachable.
        t::scroll_box_dir(rtl, column(body_items).spacing(tokens::GAP_LG)),
    )
}

/// One form section: a short primary rule beside the heading, then the
/// group's fields. RTL mirrors the rule to the reading-start side.
fn section<'a>(theme: &Theme, rtl: bool, title: String, content: Ui<'a>) -> Ui<'a> {
    let palette = shadcn_iced::tokens(theme).palette;
    let rule: Ui<'a> = container(text(""))
        .width(Length::Fixed(3.0))
        .height(Length::Fixed(14.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.primary)),
            border: Border {
                radius: 2.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        ._boxed();
    let label: Ui<'a> = text(title)
        .size(15.0)
        .color(palette.foreground)
        .width(Length::Fill)
        ._boxed();
    let heading_parts: Vec<Ui<'a>> = if rtl {
        vec![label, rule]
    } else {
        vec![rule, label]
    };
    column![
        row(heading_parts)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
        content,
    ]
    .spacing(tokens::GAP_SM)
    .width(Length::Fill)
    ._boxed()
}

/// The post-creation Recovery checklist, set apart as a callout so it reads
/// as the next thing to do once the VM exists rather than one more option.
fn recovery_panel<'a>(theme: &Theme, tr: &LocaleState) -> Ui<'a> {
    let palette = shadcn_iced::tokens(theme).palette;
    container(
        column![
            t::body(theme, tr.tr("cfg-created-title")),
            text(tr.tr("recovery-steps"))
                .size(13.0)
                .color(palette.foreground)
                .width(Length::Fill)
                ._boxed(),
            t::muted(theme, tr.tr("recovery-note")),
        ]
        .spacing(tokens::GAP_XS)
        .width(Length::Fill),
    )
    .padding(tokens::GAP_MD)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.muted)),
        border: Border {
            color: palette.primary,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    ._boxed()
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

/// The raw-passthrough branch of the ExistingDisk source: the probed
/// candidate select (when a probe ran), the probe button, and the
/// manual device-path fallback. The typed/picked path is the stored
/// `raw_disk_path`; contract validation judges its spelling. Shared
/// with the Settings VM card's raw-disk editor, so both surfaces offer
/// the same fields.
pub(crate) fn raw_disk_fields<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut items: Vec<Ui<'a>> = Vec::new();
    if !studio.form.raw_disk_candidates.is_empty() {
        let draft = studio.form.raw_disk_path_draft.trim();
        let selected = (!draft.is_empty()).then(|| draft.to_owned());
        let mut select = shadcn_iced::select::select(selected, Message::SelectRawDisk)
            .placeholder(tr.tr("cfg-raw-disk-select"))
            .label(tr.tr("cfg-raw-disk-select"));
        for candidate in &studio.form.raw_disk_candidates {
            let mut label = format!(
                "{} · {} · {}",
                candidate.label,
                candidate.device_path,
                crate::ui::format::bytes(candidate.size_bytes)
            );
            if candidate.is_apfs {
                label.push_str(" · APFS");
            }
            select = select.option(candidate.device_path.clone(), label);
        }
        items.push(Ui::from(select));
    }
    items.push(
        row![
            t::secondary_enabled(
                tr.tr("cfg-raw-disk-probe"),
                (!studio.form.raw_disks_probing).then_some(Message::ProbeRawDisks),
            ),
            t::muted_inline(theme, tr.tr("cfg-raw-disk-note")),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed(),
    );
    items.push(field(
        studio.locale.rtl(),
        tr.tr("cfg-raw-disk-path"),
        &studio.form.raw_disk_path_draft,
        tr.tr("cfg-raw-disk-path-placeholder"),
        |value| Message::Edit(Field::RawDiskPath, value),
    ));
    column(items).spacing(tokens::GAP_XS)._boxed()
}

/// Height of the inline macOS version list while open; rows beyond it
/// scroll inside the dropdown tray.
const MACOS_DROPDOWN_HEIGHT: f32 = 260.0;

/// Whether the version field stacks its label above the input. RTL
/// stacks, mirroring [`crate::ui::widgets::field`], so long Arabic labels
/// never squeeze the version control.
pub(crate) const fn macos_label_stacks(rtl: bool) -> bool {
    rtl
}

/// macOS version suggestions for the bundled installer: the shared model
/// in [`crate::macos_version`] owns the grammar and the installable
/// families, and returns `(value, label)` pairs the inline list renders
/// directly. The labels carry the family number (`tahoe (26)`) while the
/// values stay the raw selectors the engine receives; a selected engine's
/// advertised range never adds or hides an entry.
pub(crate) fn macos_version_options(current: &str) -> Vec<(String, String)> {
    crate::macos_version::offered_versions(current)
}

/// Editable macOS version field with an inline dropdown: accepts any
/// version spelling and offers the installable families (plus the current
/// value when the online installer accepts it), with the recommended range
/// and the form hint underneath. The inline list replaces the old shadcn
/// combobox so decorated labels cannot filter the list down to one row.
fn macos_select<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let current = studio.form.macos_version.as_str();
    let open = studio.theme.open_dropdown == Some(crate::state::Dropdown::MacOsVersion);
    let version_input: Ui<'a> =
        shadcn_iced::prelude::input(tr.tr("cfg-version-placeholder"), current)
            .on_input(|value| Message::Edit(Field::MacVersion, value))
            .width(Length::Fill)
            .into();
    let toggle: Ui<'a> = t::icon_action(
        if open { "chevron-up" } else { "chevron-down" },
        tr.tr("cfg-version-label"),
        Some(Message::ToggleDropdown(
            crate::state::Dropdown::MacOsVersion,
        )),
    );
    let control: Ui<'a> = row![version_input, toggle]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center)
        .width(Length::Fill)
        ._boxed();
    let label = || text(tr.tr("cfg-version-label")).size(13.0);
    let field: Ui<'a> = if macos_label_stacks(rtl) {
        let label: Ui<'a> = label().width(Length::Fill)._boxed();
        column![label, control].spacing(tokens::GAP_XS)._boxed()
    } else {
        let label: Ui<'a> = label().width(Length::Fixed(tokens::LABEL_W))._boxed();
        row![label, control]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed()
    };
    let mut rows: Vec<Ui<'a>> = vec![field];
    if open {
        let choices: Vec<Ui<'a>> = macos_version_options(current)
            .into_iter()
            .map(|(value, option_label)| {
                let selected = value.eq_ignore_ascii_case(current.trim());
                widgets::icon_choice_row(
                    theme,
                    rtl,
                    None,
                    option_label,
                    selected,
                    Message::Edit(Field::MacVersion, value),
                )
            })
            .collect();
        rows.push(widgets::dropdown_list(
            theme,
            choices,
            MACOS_DROPDOWN_HEIGHT,
        ));
    }
    rows.push(t::muted(theme, tr.tr("cfg-version-recommend")));
    rows.push(t::muted(theme, tr.tr("cfg-version-hint")));
    column(rows).spacing(tokens::GAP_XS)._boxed()
}
