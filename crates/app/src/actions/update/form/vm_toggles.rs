//! VM hardware and boot-setting toggles saved from the settings form.

use iced::Task;

use crate::ui::theme::{Notice, Tone};
use crate::{
    Message, Studio, set_vm_audio, set_vm_auto_guest_setup, set_vm_disk_bus, set_vm_disk_cache,
    set_vm_graphics, set_vm_mac, set_vm_resolution, set_vm_sizing, set_vm_verbose,
};

use super::save::{SaveTiming, announce_vm_save, parse_resolution};

pub(super) fn on_vm_toggles(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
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
        Message::ToggleProvision(on) => {
            // Form-only (wizard): the intent rides the creation job
            // with its in-memory password; a saved VM's provisioning
            // is staged/cleared by the `vm provision` CLI command.
            studio.form.provision_enabled = on;
            Task::none()
        }
        Message::ToggleProvisionSla(on) => {
            studio.form.provision_sla_accepted = on;
            Task::none()
        }
        Message::ToggleAutoGuestSetup(on) => {
            studio.form.auto_guest_setup = on;
            // In the wizard the form value alone rides the creation job;
            // in Settings it persists into the saved VM at once.
            if studio.vm_config.is_some() {
                let result = set_vm_auto_guest_setup(studio, on);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-autosetup-saved",
                    "act-vm-autosetup-saved-log",
                    "act-vm-autosetup-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::ToggleVmAudio(on) => {
            studio.form.audio = on;
            if studio.vm_config.is_some() {
                let result = set_vm_audio(studio, on);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-audio-saved",
                    "act-vm-audio-saved-log",
                    "act-vm-audio-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmGraphics(mode) => {
            studio.form.graphics = mode;
            if studio.vm_config.is_some() {
                let result = set_vm_graphics(studio, mode);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-graphics-saved",
                    "act-vm-graphics-saved-log",
                    "act-vm-graphics-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmDiskBus(bus) => {
            studio.form.disk_bus = bus;
            if studio.vm_config.is_some() {
                let result = set_vm_disk_bus(studio, bus);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-disk-bus-saved",
                    "act-vm-disk-bus-saved-log",
                    "act-vm-disk-bus-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmDiskCache(cache) => {
            // Unsafe skips host-side flushing: the first pick only arms
            // the confirmation dialog (the tab keeps showing the saved
            // value); the dialog's action sends this same message again
            // with the confirm pending, and only then is it saved.
            if cache == reims_core::prelude::DiskCache::Unsafe
                && studio.vm.vm_confirm != Some(crate::VmConfirm::DiskCacheUnsafe)
            {
                studio.vm.vm_confirm = Some(crate::VmConfirm::DiskCacheUnsafe);
                studio.status = Notice::key(Tone::Warning, "act-vm-disk-cache-unsafe-warn");
                return Task::none();
            }
            studio.vm.vm_confirm = None;
            studio.form.disk_cache = cache;
            if studio.vm_config.is_some() {
                let result = set_vm_disk_cache(studio, cache);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-disk-cache-saved",
                    "act-vm-disk-cache-saved-log",
                    "act-vm-disk-cache-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmResolution(value) => {
            studio.form.resolution = value.clone();
            if studio.vm_config.is_some() {
                let result = parse_resolution(studio, &value)
                    .and_then(|resolution| set_vm_resolution(studio, resolution));
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-resolution-saved",
                    "act-vm-resolution-saved-log",
                    "act-vm-resolution-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SaveVmSizing => {
            let result = (|| -> crate::AppResult<()> {
                let ram_mib = studio.form.ram.trim().parse::<u64>().map_err(|error| {
                    crate::AppError::Invalid(
                        studio.locale.tr_error("vm-invalid-ram", error.to_string()),
                    )
                })?;
                let vcpus = studio.form.vcpus.trim().parse::<u32>().map_err(|error| {
                    crate::AppError::Invalid(
                        studio
                            .locale
                            .tr_error("vm-invalid-vcpus", error.to_string()),
                    )
                })?;
                set_vm_sizing(studio, ram_mib, vcpus)
            })();
            announce_vm_save(
                studio,
                result,
                "act-vm-sizing-saved",
                "act-vm-sizing-saved-log",
                "act-vm-sizing-not-saved",
                SaveTiming::NextStart,
            );
            Task::none()
        }
        Message::ToggleVmVerbose(on) => {
            studio.form.verbose = on;
            if studio.vm_config.is_some() {
                let result = set_vm_verbose(studio, on);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-verbose-saved",
                    "act-vm-verbose-saved-log",
                    "act-vm-verbose-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SaveVmMac => {
            let mac = studio.form.mac.trim().to_owned();
            let result = set_vm_mac(studio, mac);
            announce_vm_save(
                studio,
                result,
                "act-vm-mac-saved",
                "act-vm-mac-saved-log",
                "act-vm-mac-not-saved",
                SaveTiming::NextStart,
            );
            Task::none()
        }
        _ => Task::none(),
    }
}
