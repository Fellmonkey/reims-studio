//! Network mode/uplink, raw-disk and DNS editors.

use iced::Task;

use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio, current_dns_config};
use reims_core::prelude::Validate as _;

use super::save::{
    SaveTiming, announce_vm_save, apply_dns_config, apply_vm_network, dns_endpoint_for_save,
};

pub(super) fn on_network(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::SetVmNetworkMode(mode) => {
            studio.form.network_mode = mode;
            apply_vm_network(studio);
            Task::none()
        }
        Message::SetVmNetworkUplink(guid) => {
            // The picker's adapter key resolves to its snapshot name
            // from the Doctor enumeration (the key is the unbraced
            // GUID on Windows and the interface name on Linux); an
            // adapter that vanished since keeps the key alone (the
            // contract still validates it, and the start path
            // reports the missing adapter then).
            studio.form.network_uplink_name = studio
                .doctor
                .network_adapters
                .iter()
                .find(|adapter| adapter.key == guid || adapter.guid == guid)
                .map(|adapter| adapter.name.clone());
            studio.form.network_uplink_guid = Some(guid);
            apply_vm_network(studio);
            Task::none()
        }
        Message::ToggleRawDiskPassthrough(on) => {
            studio.form.raw_disk_passthrough = on;
            Task::none()
        }
        Message::ProbeRawDisks => {
            if studio.form.raw_disks_probing {
                return Task::none();
            }
            studio.form.raw_disks_probing = true;
            let root = studio.portable_root.clone();
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || reims_platform::list_raw_disks(&root))
                        .await
                    {
                        Ok(result) => result.map_err(|error| error.to_string()),
                        Err(error) => Err(format!("raw disk probe task failed: {error}")),
                    }
                },
                Message::RawDisksProbed,
            )
        }
        Message::RawDisksProbed(result) => {
            studio.form.raw_disks_probing = false;
            match result {
                Ok(candidates) => {
                    let count = candidates.len();
                    studio.form.raw_disk_candidates = candidates;
                    let found = NoticeText::key_args(
                        "act-raw-disks-found",
                        [(
                            "count",
                            NoticeArg::number(u64::try_from(count).unwrap_or(u64::MAX)),
                        )],
                    );
                    studio.push_log(found.resolve(&studio.locale.translator));
                    studio.status = Notice::localized(Tone::Success, found);
                }
                Err(error) => {
                    studio.status = Notice::key_error("act-raw-disks-probe-failed", &error);
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-raw-disks-probe-failed-log", error),
                    );
                }
            }
            Task::none()
        }
        Message::SelectRawDisk(device) => {
            studio.form.raw_disk_path_draft = device;
            Task::none()
        }
        Message::SaveRawDisk => {
            let passthrough = studio.form.raw_disk_passthrough;
            let path = studio.form.raw_disk_path_draft.trim();
            let path = (!path.is_empty()).then(|| path.to_owned());
            let result = crate::set_vm_raw_disk(studio, passthrough, path);
            announce_vm_save(
                studio,
                result,
                "act-applies-next-start",
                "act-applies-next-start",
                "act-settings-not-saved-status",
                SaveTiming::NextStart,
            );
            Task::none()
        }
        Message::SetDnsMode(mode) => {
            // Switching modes preserves the endpoint: into DoH the
            // drafted (or saved) endpoint rides along, and the draft
            // is re-synced to what is now effective so the field never
            // shows a stale URL after the switch.
            let mut config = current_dns_config(studio);
            config.mode = mode;
            if matches!(mode, reims_core::contracts::DnsMode::Doh) {
                config.endpoint = dns_endpoint_for_save(studio, &config);
                studio.bridge.dns_endpoint_draft = config.endpoint.clone();
            }
            apply_dns_config(studio, config);
            Task::none()
        }
        Message::EditDnsEndpoint(value) => {
            studio.bridge.dns_endpoint_draft = value;
            Task::none()
        }
        Message::SaveDnsEndpoint => {
            let mut config = current_dns_config(studio);
            config.endpoint = dns_endpoint_for_save(studio, &config);
            // UI-level validation before any write: under DoH the
            // endpoint must satisfy the contract (an `https://` URL);
            // a refusal names itself and writes nothing, draft intact.
            let validation = if matches!(config.mode, reims_core::contracts::DnsMode::Doh) {
                config.validate()
            } else {
                Ok(())
            };
            match validation {
                Ok(()) => {
                    studio.bridge.dns_endpoint_draft = config.endpoint.clone();
                    apply_dns_config(studio, config);
                }
                Err(error) => {
                    announce_vm_save(
                        studio,
                        Err(crate::AppError::Invalid(
                            studio
                                .locale
                                .tr_error("dash-dns-endpoint-invalid", error.to_string()),
                        )),
                        "dash-dns-saved",
                        "dash-dns-saved-log",
                        "dash-dns-not-saved",
                        SaveTiming::Immediate,
                    );
                }
            }
            Task::none()
        }
        Message::TestDnsLookup => {
            if studio.bridge.dns_test_pending {
                return Task::none();
            }
            studio.bridge.dns_test_pending = true;
            crate::dns_test_task(current_dns_config(studio), String::from("example.com"))
        }
        Message::DnsLookupFinished(result) => {
            studio.bridge.dns_test_pending = false;
            match result {
                Ok(line) => {
                    studio.toasts.push(line.clone(), None, ToastKind::Success);
                    studio.push_log(line);
                }
                Err(error) => {
                    studio.toasts.push(
                        NoticeText::key_args(
                            "dash-dns-test-failed",
                            [("error", NoticeArg::text(error.to_string()))],
                        ),
                        None,
                        ToastKind::Error,
                    );
                    studio.push_log(studio.locale.tr_error("dash-dns-test-failed", error));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
