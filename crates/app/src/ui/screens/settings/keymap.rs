//! Keymap card: preset, per-modifier target rows, chord previews and the
//! per-VM chord binding editor.

use iced::advanced::Widget as _;
use iced::widget::{column, row, text};
use iced::{Length, Theme};

use crate::state::KeyMod;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets::enum_tabs;
use crate::{Message, Studio};
use reims_core::prelude::{KeymapConfig, KeymapPreset, ModTarget};

/// The keymap the settings controls show: the saved VM's when one is
/// loaded, else the wizard form's (the same choice the form handler
/// makes), so the card never disagrees with what a row edit starts from.
fn shown_keymap(studio: &Studio) -> KeymapConfig {
    studio.vm_config.as_ref().map_or_else(
        || studio.form.keymap.clone(),
        |config| config.keymap.clone(),
    )
}

/// [`Message::SetKeymapMod`] constructors, one per row, so each row's tabs
/// can name its row with a plain function pointer for `enum_tabs`.
fn set_keymap_ctrl(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Ctrl, target)
}

fn set_keymap_alt(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Alt, target)
}

fn set_keymap_super(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Super, target)
}

fn set_keymap_shift(target: ModTarget) -> Message {
    Message::SetKeymapMod(KeyMod::Shift, target)
}

/// One labelled modifier row: a muted label over its target tabs.
fn keymap_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    label_key: &'static str,
    selected: ModTarget,
    options: &[(ModTarget, &'static str)],
    on: fn(ModTarget) -> Message,
) -> Ui<'a> {
    let labels: Vec<String> = options
        .iter()
        .map(|(_, label_key)| studio.locale.tr(label_key))
        .collect();
    // `enum_tabs` takes a plain fn pointer, but each row's index->target
    // mapping depends on this row's options, so build the tabs directly.
    let mut tabs = shadcn_iced::tabs::tabs(selected, on);
    for ((target, _), label) in options.iter().zip(labels) {
        tabs = tabs.tab(*target, label);
    }
    let tabs: Ui<'_> = tabs.into();
    column![t::muted(theme, studio.locale.tr(label_key)), tabs]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// The guest-side name of one qcode in the live preview.
fn guest_key_name(qcode: &str) -> String {
    match qcode {
        "meta_l" | "meta_r" => String::from("⌘ Cmd"),
        "ctrl" | "ctrl_r" => String::from("Ctrl"),
        "alt" | "alt_r" => String::from("Option"),
        "shift" | "shift_r" => String::from("Shift"),
        "spc" => String::from("Space"),
        "ret" => String::from("Return"),
        "esc" => String::from("Esc"),
        other => other.to_owned(),
    }
}

/// The line under one binding row: the error for a started-but-invalid
/// row, or the literal guest result it would send.
fn binding_row_line(studio: &Studio, host: &str, guest: &str) -> Option<String> {
    if crate::qmp::validate_key_binding(host, guest).is_err() {
        if host.trim().is_empty() && guest.trim().is_empty() {
            return None;
        }
        return Some(studio.locale.tr("settings-keymap-binding-error"));
    }
    match crate::qmp::parse_key_chord_mods(guest, &KeymapConfig::raw()) {
        Ok(keys) => {
            let to = keys
                .iter()
                .map(|key| guest_key_name(key))
                .collect::<Vec<_>>()
                .join("+");
            Some(studio.locale.tr_args(
                "settings-keymap-preview",
                &crate::i18n::make_args([
                    ("from", crate::i18n::str_arg(host)),
                    ("to", crate::i18n::owned_arg(to)),
                ]),
            ))
        }
        Err(_) => Some(studio.locale.tr("settings-keymap-binding-error")),
    }
}

/// One chord text input in a binding row.
fn binding_input<'a>(
    placeholder: String,
    value: &str,
    on_input: impl Fn(String) -> Message + Clone + 'a,
) -> Ui<'a> {
    shadcn_iced::prelude::input(placeholder, value.to_owned())
        .on_input(on_input)
        .width(Length::FillPortion(2))
        .into()
}

/// One binding editor row: host input, arrow, guest input, delete
/// button, plus its preview/error line underneath.
fn binding_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    index: usize,
    host: &str,
    guest: &str,
) -> Ui<'a> {
    let tr = &studio.locale;
    let mut column_items: Vec<Ui<'a>> = vec![
        row![
            binding_input(tr.tr("settings-keymap-binding-host"), host, move |value| {
                Message::EditKeymapBindingHost(index, value)
            },),
            text("→").size(13.0),
            binding_input(
                tr.tr("settings-keymap-binding-guest"),
                guest,
                move |value| Message::EditKeymapBindingGuest(index, value),
            ),
            t::icon_action(
                "x",
                tr.tr("settings-keymap-binding-delete"),
                Some(Message::DeleteKeymapBinding(index)),
            ),
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center)
        ._boxed(),
    ];
    if let Some(line) = binding_row_line(studio, host, guest) {
        column_items.push(t::muted(theme, line));
    }
    column(column_items).spacing(tokens::GAP_XS)._boxed()
}

/// The per-VM bindings editor: exact chord reassignments stored in
/// `vm.toml`, with quick-add chips and an add button.
fn keymap_bindings_section<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let drafts = &studio.form.keymap_binding_drafts;
    let mut items: Vec<Ui<'a>> = vec![t::body(theme, tr.tr("settings-keymap-bindings-vm"))];
    if drafts.is_empty() {
        items.push(t::muted(theme, tr.tr("settings-keymap-bindings-empty-vm")));
    }
    for (index, (host, guest)) in drafts.iter().enumerate() {
        items.push(binding_row(studio, theme, index, host, guest));
    }
    let chips: Vec<Ui<'a>> = vec![
        t::secondary(
            tr.tr("settings-keymap-chip-alt-space"),
            Message::AddKeymapBindingPreset("alt+space", "cmd+space"),
        ),
        t::secondary(
            tr.tr("settings-keymap-chip-alt-tab"),
            Message::AddKeymapBindingPreset("alt+tab", "cmd+tab"),
        ),
        t::secondary(
            tr.tr("settings-keymap-binding-add"),
            Message::AddKeymapBinding,
        ),
    ];
    items.push(row(chips).spacing(tokens::GAP_XS).wrap()._boxed());
    column(items).spacing(tokens::GAP_SM)._boxed()
}

/// One preview line: the typed chord and what the current keymap sends
/// for it, through the full resolution pipeline (exact bindings, then
/// the modifier mapping) exactly as the CLI `key` command resolves it
/// — a matching binding visibly changes the result.
fn keymap_preview(studio: &Studio, chord: &str, from: &str) -> String {
    let keymap = shown_keymap(studio);
    let to = match crate::qmp::parse_key_chord(chord, &keymap) {
        Ok(keys) => keys
            .iter()
            .map(|key| guest_key_name(key))
            .collect::<Vec<_>>()
            .join("+"),
        Err(_) => String::from("—"),
    };
    studio.locale.tr_args(
        "settings-keymap-preview",
        &crate::i18n::make_args([
            ("from", crate::i18n::str_arg(from)),
            ("to", crate::i18n::owned_arg(to)),
        ]),
    )
}

/// Every modifier row offers the same uniform target set.
const ALL_TARGETS: [(ModTarget, &str); 5] = [
    (ModTarget::Ctrl, "settings-keymap-target-ctrl"),
    (ModTarget::Alt, "settings-keymap-target-alt"),
    (ModTarget::Meta, "settings-keymap-target-meta"),
    (ModTarget::Shift, "settings-keymap-target-shift"),
    (ModTarget::None, "settings-keymap-target-none"),
];

/// Keyboard shortcuts: the VM's per-modifier keymap for chords sent to
/// the guest (CLI `key`, guest paste and autoinstall typing). A preset
/// sets every row; touching one row flips the preset label to Custom.
pub(crate) fn keymap_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let keymap = shown_keymap(studio);
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("settings-keymap-eyebrow"),
        tr.tr("settings-keymap-title"),
        "vm.toml",
        column![
            column![
                t::muted(theme, tr.tr("settings-keymap-preset")),
                enum_tabs(
                    vec![
                        tr.tr("settings-keymap-preset-raw"),
                        tr.tr("settings-keymap-preset-mac"),
                        tr.tr("settings-keymap-preset-custom"),
                    ],
                    if studio.form.keymap_custom_forced {
                        KeymapPreset::Custom
                    } else {
                        keymap.preset()
                    },
                    |index| match index {
                        0 => KeymapPreset::Raw,
                        1 => KeymapPreset::Mac,
                        _ => KeymapPreset::Custom,
                    },
                    Message::SetKeymapPreset,
                ),
            ]
            .spacing(tokens::GAP_XS),
            keymap_row(
                studio,
                theme,
                "settings-keymap-ctrl",
                keymap.ctrl,
                &ALL_TARGETS,
                set_keymap_ctrl,
            ),
            keymap_row(
                studio,
                theme,
                "settings-keymap-alt",
                keymap.alt,
                &ALL_TARGETS,
                set_keymap_alt,
            ),
            keymap_row(
                studio,
                theme,
                "settings-keymap-super",
                keymap.super_key,
                &ALL_TARGETS,
                set_keymap_super,
            ),
            keymap_row(
                studio,
                theme,
                "settings-keymap-shift",
                keymap.shift,
                &ALL_TARGETS,
                set_keymap_shift,
            ),
            t::muted(theme, keymap_preview(studio, "ctrl+c", "Ctrl+C")),
            t::muted(theme, keymap_preview(studio, "alt+space", "Alt+Space")),
            keymap_bindings_section(studio, theme),
            t::muted(theme, tr.tr("settings-keymap-note")),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}
