//! Settings form edits and persistence.

use iced::Task;

use crate::state::KeyMod;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio, apply_edit, save_settings, set_vm_forwards, set_vm_keymap};
use reims_core::prelude::{ForwardBind, ForwardProtocol, GuestForward, KeymapConfig, KeymapPreset};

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
            studio.status = Notice::error(studio.locale.tr_args(
                "act-forward-not-saved",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
            ));
            studio.push_log(studio.locale.tr_args(
                "act-forwards-save-failed-log",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
            ));
        }
    }
}

/// The keymap the UI is showing: the saved VM's when one is loaded (the
/// form boots at the raw default even for a VM saved with another
/// keymap), else the wizard form's.
fn current_keymap(studio: &Studio) -> KeymapConfig {
    studio
        .vm_config
        .as_ref()
        .map_or(studio.form.keymap, |config| config.keymap)
}

/// Applies a keymap choice to the form and, when a VM contract already
/// exists (the Settings page), writes it into `vm.toml` at once — the
/// CLI `key` command reads the saved keymap per invocation. In the
/// wizard there is no contract yet, so the form value alone rides the
/// creation job, exactly like `auto_guest_setup`.
fn apply_keymap(studio: &mut Studio, keymap: KeymapConfig) {
    studio.form.keymap = keymap;
    if studio.vm_config.is_none() {
        return;
    }
    match set_vm_keymap(studio, keymap) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-keymap-saved"));
            studio.push_log(studio.locale.tr("act-keymap-saved-log"));
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_args(
                "act-keymap-not-saved",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
            ));
            studio.push_log(studio.locale.tr("act-keymap-save-failed-log"));
        }
    }
}

/// Settings form edits and persistence.
pub(super) fn on_form(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Edit(field, value) => {
            apply_edit(studio, field, value);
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
        Message::SetKeymapPreset(preset) => {
            let keymap = match preset {
                KeymapPreset::Raw => KeymapConfig::raw(),
                KeymapPreset::Mac => KeymapConfig::macos(),
                // Custom is a label for a diverged keymap, not a choice:
                // picking its tab changes no row.
                KeymapPreset::Custom => current_keymap(studio),
            };
            apply_keymap(studio, keymap);
            Task::none()
        }
        Message::SetKeymapMod(kind, target) => {
            let mut keymap = current_keymap(studio);
            match kind {
                KeyMod::Ctrl => keymap.ctrl = target,
                KeyMod::Alt => keymap.alt = target,
                KeyMod::Super => keymap.super_key = target,
            }
            apply_keymap(studio, keymap);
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
