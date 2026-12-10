//! Settings form edits and persistence.

use iced::Task;

use crate::state::KeyMod;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    Message, Studio, apply_edit, save_settings, set_vm_display_settings, set_vm_forwards,
    set_vm_keymap,
};
use reims_core::contracts::DISPLAYS_RANGE;
use reims_core::prelude::{
    ForwardBind, ForwardProtocol, GuestForward, KeyBinding, KeymapConfig, KeymapPreset,
};

/// The forwards the cached VM config currently holds, loading it first
/// when the dashboard reaches the editor before anything else did.
fn current_forwards(studio: &mut Studio) -> Vec<GuestForward> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm_name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.forwards.clone())
        .unwrap_or_default()
}

/// Saves a new forward set and says, in the status line, what it applies to.
fn apply_forwards(studio: &mut Studio, forwards: Vec<GuestForward>) {
    match set_vm_forwards(studio, forwards) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-forward-saved"));
            studio.push_log(studio.locale.tr("act-forwards-saved-log"));
        }
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-forward-not-saved", error.to_string()),
            );
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-forwards-save-failed-log", error.to_string()),
            );
        }
    }
}

/// The keymap the UI is showing: the saved VM's when one is loaded (the
/// form boots at the raw default even for a VM saved with another
/// keymap), else the wizard form's.
fn current_keymap(studio: &Studio) -> KeymapConfig {
    studio.vm_config.as_ref().map_or_else(
        || studio.form.keymap.clone(),
        |config| config.keymap.clone(),
    )
}

/// Applies a keymap choice to the form and, when a VM contract already
/// exists (the Settings page), writes it into `vm.toml` at once — the
/// CLI `key` command reads the saved keymap per invocation. In the
/// wizard there is no contract yet, so the form value alone rides the
/// creation job, exactly like `auto_guest_setup`. `announce` is false
/// for per-keystroke binding edits, where a success line per character
/// would bury the log; write failures always surface.
fn apply_keymap(studio: &mut Studio, keymap: KeymapConfig, announce: bool) {
    studio.form.keymap = keymap.clone();
    if studio.vm_config.is_none() {
        return;
    }
    match set_vm_keymap(studio, keymap) {
        Ok(()) if announce => {
            studio.status = Notice::success(studio.locale.tr("act-keymap-saved"));
            studio.push_log(studio.locale.tr("act-keymap-saved-log"));
        }
        Ok(()) => {}
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-keymap-not-saved", error.to_string()),
            );
            studio.push_log(studio.locale.tr("act-keymap-save-failed-log"));
        }
    }
}

/// Persists the display/clipboard toggles into an existing VM contract, as
/// [`apply_keymap`] persists the keymap. In the wizard there is no contract
/// yet, so the form values alone ride the creation job.
fn apply_display_settings(studio: &mut Studio) {
    if studio.vm_config.is_none() {
        return;
    }
    match set_vm_display_settings(studio) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-display-saved"));
            studio.push_log(studio.locale.tr("act-display-saved-log"));
        }
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-display-not-saved", error.to_string()),
            );
            studio.push_log(studio.locale.tr("act-display-save-failed-log"));
        }
    }
}

/// Opens the native file picker for a custom installer image and stores
/// the picked path; cancelling leaves the current source untouched. The
/// native modal blocks the UI thread until the user answers (intentional,
/// standard for pickers); `rfd` works on Windows and Linux.
fn pick_installer_image(studio: &mut Studio) {
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("cfg-image-browse"))
        .add_filter(
            "Disk image",
            &["dmg", "img", "raw", "qcow2", "iso", "vhd", "vhdx"],
        )
        .pick_file();
    match picked {
        Some(path) => studio.installer.source = path.display().to_string(),
        None => {
            // On Linux without an xdg-desktop-portal/zenity/kdialog
            // backend, `rfd` returns None without ever showing a dialog,
            // indistinguishable from Cancel — Browse would look dead.
            // Say so and point at the typeable path field instead (the
            // existing `cfg-custom-note` text already describes it).
            #[cfg(target_os = "linux")]
            {
                let text = studio.locale.tr("cfg-custom-note");
                studio.status = Notice::warning(text.clone());
                studio.push_log(text);
            }
        }
    }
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

/// Settings form edits and persistence.
pub(super) fn on_form(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Edit(field, value) => {
            apply_edit(studio, field, value);
            Task::none()
        }
        Message::PickInstallerImage => {
            pick_installer_image(studio);
            Task::none()
        }
        Message::ToggleSshForward(on) => {
            studio.form.forward_ssh = on;
            Task::none()
        }
        Message::ToggleSmbForward(on) => {
            studio.form.forward_smb = on;
            Task::none()
        }
        Message::ToggleScreenSharingForward(on) => {
            studio.form.forward_screen_sharing = on;
            Task::none()
        }
        Message::ToggleAutoGuestSetup(on) => {
            studio.form.auto_guest_setup = on;
            Task::none()
        }
        Message::ToggleLockAspect(on) => {
            studio.form.lock_aspect_ratio = on;
            apply_display_settings(studio);
            Task::none()
        }
        Message::SetDisplays(count) => {
            studio.form.displays = count.clamp(*DISPLAYS_RANGE.start(), *DISPLAYS_RANGE.end());
            apply_display_settings(studio);
            Task::none()
        }
        Message::ToggleAutoResolution(on) => {
            studio.form.auto_resolution = on;
            apply_display_settings(studio);
            Task::none()
        }
        Message::ToggleBorderless(on) => {
            studio.form.borderless = on;
            apply_display_settings(studio);
            Task::none()
        }
        Message::ToggleClipboardFiles(on) => {
            studio.form.clipboard_files = on;
            apply_display_settings(studio);
            Task::none()
        }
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

        Message::ForwardDraftHost(value) => {
            studio.bridge.forward_draft_host = value;
            Task::none()
        }
        Message::ForwardDraftGuest(value) => {
            studio.bridge.forward_draft_guest = value;
            Task::none()
        }
        Message::ForwardDraftUdp(on) => {
            studio.bridge.forward_draft_udp = on;
            Task::none()
        }
        Message::ForwardDraftAll(on) => {
            studio.bridge.forward_draft_all = on;
            Task::none()
        }
        Message::AddPresetForward(kind) => {
            let preset = match kind {
                0 => GuestForward::ssh_loopback(),
                1 => GuestForward::smb_lan(),
                _ => GuestForward::screen_sharing_lan(),
            };
            let mut forwards = current_forwards(studio);
            if forwards
                .iter()
                .any(|forward| forward.hostfwd() == preset.hostfwd())
            {
                studio.status = Notice::info(studio.locale.tr("act-forward-exists"));
            } else {
                forwards.push(preset);
                apply_forwards(studio, forwards);
            }
            Task::none()
        }
        Message::RemoveForward(index) => {
            let mut forwards = current_forwards(studio);
            if forwards.get(index).is_some() {
                let removed = forwards.remove(index);
                studio.push_log(studio.locale.tr_args(
                    "act-remove-forward-log",
                    &crate::i18n::make_args([(
                        "hostfwd",
                        crate::i18n::owned_arg(removed.hostfwd()),
                    )]),
                ));
                apply_forwards(studio, forwards);
            }
            Task::none()
        }
        Message::CycleForwardBind(index) => {
            let mut forwards = current_forwards(studio);
            if let Some(forward) = forwards.get_mut(index) {
                forward.bind = match forward.bind {
                    ForwardBind::Loopback => ForwardBind::All,
                    ForwardBind::All => ForwardBind::Loopback,
                };
                apply_forwards(studio, forwards);
            }
            Task::none()
        }
        Message::AddForward => {
            let parse = |value: &str| value.trim().parse::<u16>();
            match (
                parse(&studio.bridge.forward_draft_host.clone()),
                parse(&studio.bridge.forward_draft_guest.clone()),
            ) {
                (Ok(host_port), Ok(guest_port)) if host_port != 0 && guest_port != 0 => {
                    let protocol = if studio.bridge.forward_draft_udp {
                        ForwardProtocol::Udp
                    } else {
                        ForwardProtocol::Tcp
                    };
                    let bind = if studio.bridge.forward_draft_all {
                        ForwardBind::All
                    } else {
                        ForwardBind::Loopback
                    };
                    let mut forwards = current_forwards(studio);
                    forwards.push(GuestForward::new(protocol, bind, host_port, guest_port));
                    apply_forwards(studio, forwards);
                }
                _ => {
                    studio.status = Notice::error(studio.locale.tr("act-forward-ports-invalid"));
                }
            }
            Task::none()
        }
        Message::SaveSettings => {
            match save_settings(studio) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-settings-saved-status"));
                    studio.push_log(studio.locale.tr("act-settings-saved-log"));
                    studio.toasts.push(
                        studio.locale.tr("act-settings-saved-title"),
                        None,
                        ToastKind::Success,
                    );
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-settings-not-saved-status",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                    studio.toasts.push(
                        studio.locale.tr("act-settings-not-saved-title"),
                        Some(error.to_string()),
                        ToastKind::Error,
                    );
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
