//! Settings form edits and persistence.
//!
//! [`on_form`] handles the generic field edits and the installer picker
//! itself and routes every other message to the group module that owns
//! it, the same routing-table shape as `actions/update.rs::domain`.
//! Each group matches its own arms and ignores the rest, so an arm
//! moves between groups in one place.

use iced::Task;

#[cfg(target_os = "linux")]
use crate::ui::theme::{Notice, Tone};
use crate::ui::toast::Kind as ToastKind;
use crate::{InstallerKind, Message, Studio, apply_edit};

mod devices;
mod display;
mod keymap;
mod network;
mod save;
mod settings;
mod vm_toggles;

/// Which group module owns a form message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormGroup {
    /// Hardware and boot-setting toggles saved into the VM contract.
    VmToggles,
    /// Display, fullscreen-hotkey and clipboard preferences.
    Display,
    /// Network, raw-disk and DNS editors.
    Network,
    /// Keymap presets, modifier rows and binding drafts.
    Keymap,
    /// Forwards, shared folders and USB passthrough editors.
    Devices,
    /// The whole-settings save.
    Settings,
}

/// Routes one form message to its group. `None` covers the messages
/// [`on_form`] handles itself (generic field edits and the installer
/// picker) and the messages of other domains, which the form ignores.
fn group(message: &Message) -> Option<FormGroup> {
    Some(match message {
        Message::ToggleSshForward(_)
        | Message::ToggleSmbForward(_)
        | Message::ToggleScreenSharingForward(_)
        | Message::ToggleProvision(_)
        | Message::ToggleProvisionSla(_)
        | Message::ToggleGuestTools(_)
        | Message::ToggleVmAudio(_)
        | Message::SetVmGraphics(_)
        | Message::SetVmDiskBus(_)
        | Message::SetVmDiskCache(_)
        | Message::ToggleVmVerbose(_)
        | Message::SaveVmMac
        | Message::SaveVmSizing
        | Message::SetVmResolution(_) => FormGroup::VmToggles,
        Message::SaveTargetDisplay
        | Message::ToggleLockAspect(_)
        | Message::SetDisplays(_)
        | Message::ToggleAutoResolution(_)
        | Message::ToggleBorderless(_)
        | Message::ToggleDropToGuest(_)
        | Message::ToggleImeBridge(_)
        | Message::SetFullscreenHotkeyEnabled(_)
        | Message::EditFullscreenHotkeyChord(_)
        | Message::SetClipboardEnabled(_)
        | Message::SetClipboardDirection(_)
        | Message::ToggleClipboardSyncText(_)
        | Message::ToggleClipboardSyncFiles(_)
        | Message::ToggleClipboardSyncImages(_)
        | Message::SaveClipboardLimits => FormGroup::Display,
        Message::SetVmNetworkMode(_)
        | Message::SetVmNetworkUplink(_)
        | Message::ToggleRawDiskPassthrough(_)
        | Message::ProbeRawDisks
        | Message::RawDisksProbed(_)
        | Message::SelectRawDisk(_)
        | Message::SaveRawDisk
        | Message::SetDnsMode(_)
        | Message::EditDnsEndpoint(_)
        | Message::SaveDnsEndpoint
        | Message::TestDnsLookup
        | Message::DnsLookupFinished(_) => FormGroup::Network,
        Message::SetKeymapPreset(_)
        | Message::SetKeymapMod(..)
        | Message::EditKeymapBindingHost(..)
        | Message::EditKeymapBindingGuest(..)
        | Message::AddKeymapBinding
        | Message::AddKeymapBindingPreset(..)
        | Message::DeleteKeymapBinding(_) => FormGroup::Keymap,
        Message::ForwardDraftHost(_)
        | Message::ForwardDraftGuest(_)
        | Message::ForwardDraftUdp(_)
        | Message::ForwardDraftAll(_)
        | Message::AddPresetForward(_)
        | Message::RemoveForward(_)
        | Message::CycleForwardBind(_)
        | Message::AddForward
        | Message::ToggleSharedFolderWritable(_)
        | Message::AddSharedFolder
        | Message::RemoveSharedFolder(_)
        | Message::AddUsbDevice
        | Message::RemoveUsbDevice(_) => FormGroup::Devices,
        Message::SaveSettings => FormGroup::Settings,
        _ => return None,
    })
}

/// Pops the "applies at the next VM start" toast after a successful
/// next-start save, but only while the VM is running — next to a
/// stopped VM the deferral is obvious and needs no popup. Callers keep
/// the usual saved status/log line; the toast is the popup, following
/// the `SaveSettings` handler's status-plus-toast pattern.
pub(super) fn announce_applies_next_start(studio: &mut Studio) {
    if studio.vm.launched {
        studio.toasts.push(
            crate::ui::notice::NoticeText::key("act-applies-next-start"),
            None,
            ToastKind::Default,
        );
    }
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
        Message::PickStorageDir => {
            pick_storage_dir(studio);
            Task::none()
        }
        message => match group(&message) {
            Some(FormGroup::VmToggles) => vm_toggles::on_vm_toggles(studio, message),
            Some(FormGroup::Display) => display::on_display(studio, message),
            Some(FormGroup::Network) => network::on_network(studio, message),
            Some(FormGroup::Keymap) => keymap::on_keymap(studio, message),
            Some(FormGroup::Devices) => devices::on_devices(studio, message),
            Some(FormGroup::Settings) => settings::on_settings(studio, message),
            None => Task::none(),
        },
    }
}

/// Opens the native file picker for a custom installer image and stores
/// the picked path; cancelling leaves the current source untouched. The
/// native modal blocks the UI thread until the user answers (intentional,
/// standard for pickers); `rfd` works on Windows and Linux.
fn pick_installer_image(studio: &mut Studio) {
    // An existing disk is picked among importable image formats (by
    // detected format at import time, never by this filter alone); a
    // custom installer keeps the wider installer list.
    let filters: &[&str] = if studio.installer.kind == InstallerKind::ExistingDisk {
        &["vmdk", "raw", "qcow2", "img"]
    } else {
        &["dmg", "img", "raw", "qcow2", "iso", "vhd", "vhdx"]
    };
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("cfg-image-browse"))
        .add_filter("Disk image", filters)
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
                studio.status = Notice::key(Tone::Warning, "cfg-custom-note");
                studio.push_log(studio.locale.tr("cfg-custom-note"));
            }
        }
    }
}

/// Opens the native folder picker for the per-VM storage base and stores
/// the picked path; cancelling leaves the field untouched. The text field
/// stays the fallback (and the only path where `rfd` has no backend).
fn pick_storage_dir(studio: &mut Studio) {
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("cfg-storage-browse"))
        .pick_folder();
    match picked {
        Some(path) => studio.form.storage_dir_draft = path.display().to_string(),
        None => {
            // On Linux without an xdg-desktop-portal/zenity/kdialog
            // backend, `rfd` returns None without ever showing a dialog,
            // indistinguishable from Cancel - say so and point at the
            // typeable field instead.
            #[cfg(target_os = "linux")]
            {
                studio.status = Notice::key(Tone::Warning, "cfg-storage-browse-failed");
                studio.push_log(studio.locale.tr("cfg-storage-browse-failed"));
            }
        }
    }
}

#[cfg(test)]
mod routing_tests;
