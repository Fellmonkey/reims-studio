//! Keymap presets, modifier rows and per-VM binding drafts.

use iced::Task;

use crate::state::KeyMod;
use crate::{Message, Studio};
use reims_core::prelude::{KeyBinding, KeymapConfig, KeymapPreset};

use super::save::apply_keymap;
/// The keymap the UI is showing: the saved VM's when one is loaded (the
/// form boots at the raw default even for a VM saved with another
/// keymap), else the wizard form's.
pub(super) fn current_keymap(studio: &Studio) -> KeymapConfig {
    studio.vm_config.as_ref().map_or_else(
        || studio.form.keymap.clone(),
        |config| config.keymap.clone(),
    )
}

/// Whether two rules collide for duplicate handling: same canonical
/// host spelling.
fn same_rule(a: &KeyBinding, b: &KeyBinding) -> bool {
    crate::qmp::canonical_host_chord(&a.host).ok() == crate::qmp::canonical_host_chord(&b.host).ok()
}

/// The persistable bindings for a draft list: every non-pristine row
/// must validate, or nothing persists (`None`). A row whose canonical
/// host already exists replaces that earlier row's guest side instead
/// of duplicating.
fn validated_bindings(drafts: &[(String, String)]) -> Option<Vec<KeyBinding>> {
    let mut bindings: Vec<KeyBinding> = Vec::new();
    for (host, guest) in drafts {
        if host.trim().is_empty() && guest.trim().is_empty() {
            continue;
        }
        crate::qmp::validate_key_binding(host, guest).ok()?;
        let candidate = KeyBinding {
            host: host.clone(),
            guest: guest.clone(),
        };
        if let Some(existing) = bindings.iter_mut().find(|b| same_rule(b, &candidate)) {
            existing.guest = candidate.guest;
        } else {
            bindings.push(candidate);
        }
    }
    Some(bindings)
}

/// Persists the per-VM binding drafts when every started row validates;
/// invalid rows stay drafts-only (the view shows their error) and the
/// saved bindings are untouched.
fn persist_vm_binding_drafts(studio: &mut Studio, announce: bool) {
    studio.form.keymap_custom_forced = true;
    let Some(bindings) = validated_bindings(&studio.form.keymap_binding_drafts) else {
        return;
    };
    let mut keymap = current_keymap(studio);
    keymap.bindings = bindings;
    apply_keymap(studio, keymap, announce);
}

/// Adds a complete binding to a draft list (quick-add chips), replacing
/// the guest side of an existing row with the same canonical host
/// instead of appending a duplicate.
fn add_binding_preset(drafts: &mut Vec<(String, String)>, host: &str, guest: &str) {
    let candidate = KeyBinding {
        host: String::from(host),
        guest: String::from(guest),
    };
    for row in drafts.iter_mut() {
        let existing = KeyBinding {
            host: row.0.clone(),
            guest: row.1.clone(),
        };
        if same_rule(&existing, &candidate) {
            row.1 = String::from(guest);
            return;
        }
    }
    drafts.push((String::from(host), String::from(guest)));
}
pub(super) fn on_keymap(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::SetKeymapPreset(preset) => {
            match preset {
                KeymapPreset::Custom => {
                    // The tab is functional: it selects the custom layer
                    // (session flag only — nothing persisted changes).
                    studio.form.keymap_custom_forced = true;
                    studio.form.keymap = current_keymap(studio);
                }
                KeymapPreset::Raw | KeymapPreset::Mac => {
                    studio.form.keymap_custom_forced = false;
                    let preset = if preset == KeymapPreset::Raw {
                        KeymapConfig::raw()
                    } else {
                        KeymapConfig::macos()
                    };
                    // A preset sets the modifier rows only; bindings
                    // (and the Custom label they imply) survive it.
                    let mut keymap = current_keymap(studio);
                    keymap.ctrl = preset.ctrl;
                    keymap.alt = preset.alt;
                    keymap.super_key = preset.super_key;
                    keymap.shift = preset.shift;
                    apply_keymap(studio, keymap, true);
                }
            }
            Task::none()
        }
        Message::SetKeymapMod(kind, target) => {
            let mut keymap = current_keymap(studio);
            match kind {
                KeyMod::Ctrl => keymap.ctrl = target,
                KeyMod::Alt => keymap.alt = target,
                KeyMod::Super => keymap.super_key = target,
                KeyMod::Shift => keymap.shift = target,
            }
            apply_keymap(studio, keymap, true);
            Task::none()
        }
        Message::EditKeymapBindingHost(index, value) => {
            if let Some(row) = studio.form.keymap_binding_drafts.get_mut(index) {
                row.0 = value;
            }
            persist_vm_binding_drafts(studio, false);
            Task::none()
        }
        Message::EditKeymapBindingGuest(index, value) => {
            if let Some(row) = studio.form.keymap_binding_drafts.get_mut(index) {
                row.1 = value;
            }
            persist_vm_binding_drafts(studio, false);
            Task::none()
        }
        Message::AddKeymapBinding => {
            studio
                .form
                .keymap_binding_drafts
                .push((String::new(), String::new()));
            persist_vm_binding_drafts(studio, true);
            Task::none()
        }
        Message::AddKeymapBindingPreset(host, guest) => {
            add_binding_preset(&mut studio.form.keymap_binding_drafts, host, guest);
            persist_vm_binding_drafts(studio, true);
            Task::none()
        }
        Message::DeleteKeymapBinding(index) => {
            if index < studio.form.keymap_binding_drafts.len() {
                studio.form.keymap_binding_drafts.remove(index);
            }
            persist_vm_binding_drafts(studio, true);
            Task::none()
        }
        _ => Task::none(),
    }
}
