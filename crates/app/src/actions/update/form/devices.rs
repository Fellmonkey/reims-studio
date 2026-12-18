//! Forwards, shared folders and USB passthrough editors.

use iced::Task;

use crate::ui::theme::Notice;
use crate::{Message, Studio, set_vm_forwards, set_vm_shared_folders, set_vm_usb_devices};
use reims_core::prelude::{ForwardBind, ForwardProtocol, GuestForward};

use super::announce_applies_next_start;
use super::save::{SaveTiming, announce_vm_save};

/// The forwards the cached VM config currently holds, loading it first
/// when the dashboard reaches the editor before anything else did.
fn current_forwards(studio: &mut Studio) -> Vec<GuestForward> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm.name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.forwards.clone())
        .unwrap_or_default()
}

/// The shared folders the cached VM config currently holds, loading it
/// first when the editor reaches them before anything else did.
fn current_shared_folders(studio: &mut Studio) -> Vec<reims_core::prelude::SharedFolder> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm.name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.shared_folders.clone())
        .unwrap_or_default()
}

/// The USB devices the cached VM config currently holds, loaded first
/// like [`current_shared_folders`] when needed.
fn current_usb_devices(studio: &mut Studio) -> Vec<reims_core::contracts::UsbDevice> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm.name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.usb_devices.clone())
        .unwrap_or_default()
}

/// Saves a new forward set and says, in the status line, what it applies to.
fn apply_forwards(studio: &mut Studio, forwards: Vec<GuestForward>) {
    match set_vm_forwards(studio, forwards) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-forward-saved"));
            studio.push_log(studio.locale.tr("act-forwards-saved-log"));
            announce_applies_next_start(studio);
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
pub(super) fn on_devices(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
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
        Message::ToggleSharedFolderWritable(on) => {
            studio.form.shared_folder_writable_draft = on;
            Task::none()
        }
        Message::AddSharedFolder => {
            let mut folders = current_shared_folders(studio);
            folders.push(reims_core::prelude::SharedFolder {
                id: studio.form.shared_folder_id_draft.trim().to_owned(),
                path: studio.form.shared_folder_path_draft.trim().to_owned(),
                writable: studio.form.shared_folder_writable_draft,
            });
            let result = set_vm_shared_folders(studio, folders);
            let saved = result.is_ok();
            announce_vm_save(
                studio,
                result,
                "act-vm-shared-saved",
                "act-vm-shared-saved-log",
                "act-vm-shared-not-saved",
                SaveTiming::NextStart,
            );
            if saved {
                studio.form.shared_folder_id_draft.clear();
                studio.form.shared_folder_path_draft.clear();
            }
            Task::none()
        }
        Message::RemoveSharedFolder(index) => {
            let mut folders = current_shared_folders(studio);
            if folders.get(index).is_some() {
                folders.remove(index);
                let result = set_vm_shared_folders(studio, folders);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-shared-saved",
                    "act-vm-shared-saved-log",
                    "act-vm-shared-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::AddUsbDevice => {
            // The draft spells `VID:PID`; both halves go to the saver
            // verbatim (trimmed) so the contract's four-hex-digit
            // check stays the one validator — a missing colon yields
            // an empty product id, which it refuses the same way.
            let draft = studio.form.usb_draft.trim().to_owned();
            let (vid, pid) = match draft.split_once(':') {
                Some((vid, pid)) => (vid.trim().to_owned(), pid.trim().to_owned()),
                None => (draft, String::new()),
            };
            let mut devices = current_usb_devices(studio);
            devices.push(reims_core::contracts::UsbDevice { vid, pid });
            let result = set_vm_usb_devices(studio, devices);
            let saved = result.is_ok();
            announce_vm_save(
                studio,
                result,
                "act-vm-usb-saved",
                "act-vm-usb-saved-log",
                "act-vm-usb-not-saved",
                SaveTiming::NextStart,
            );
            if saved {
                studio.form.usb_draft.clear();
            }
            Task::none()
        }
        Message::RemoveUsbDevice(index) => {
            let mut devices = current_usb_devices(studio);
            if devices.get(index).is_some() {
                devices.remove(index);
                let result = set_vm_usb_devices(studio, devices);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-usb-saved",
                    "act-vm-usb-saved-log",
                    "act-vm-usb-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
