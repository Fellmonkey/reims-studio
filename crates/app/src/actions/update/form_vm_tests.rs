//! Reducer tests for the Settings VM-card fields saved through the
//! form savers: clipboard size limits, target display, verbose boot,
//! MAC address, shared folders and USB passthrough. Each test drives
//! the public `update` reducer and reloads `vm.toml` from disk, the
//! same shape as the display/clipboard saver tests in `tests.rs`.

use crate::test_support::boot_with_root;
use crate::ui::theme::Tone;
use crate::{Field, Message, Studio, fsutil, update};
use reims_core::prelude::{DiskKind, SharedFolder, VmConfig, load_toml};

/// A booted studio whose saved VM contract exists on disk and in
/// memory, the shape every Settings-saver form test needs.
fn studio_with_saved_vm(root: &std::path::Path) -> Studio {
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    studio.vm_config = Some(config);
    studio
}

fn saved_config(studio: &Studio) -> VmConfig {
    load_toml(
        &studio
            .portable_root
            .join("vms")
            .join(&studio.vm.name)
            .join("vm.toml"),
    )
    .expect("rewritten vm.toml")
}

fn next_start_toast_shown(studio: &Studio) -> bool {
    studio
        .toasts
        .items()
        .iter()
        .any(|toast| toast.title == "Applies at the next VM start")
}

#[test]
fn clipboard_limits_round_trip_and_apply_immediately() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());
    studio.vm.launched = true;

    for (field, value) in [
        (Field::ClipboardLimitText, "2"),
        (Field::ClipboardLimitImage, "32"),
        (Field::ClipboardLimitFiles, "256"),
    ] {
        let _ = update(&mut studio, Message::Edit(field, String::from(value)));
    }
    let _ = update(&mut studio, Message::SaveClipboardLimits);

    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        !next_start_toast_shown(&studio),
        "the policy saver retunes the running bridge at once: {:?}",
        studio.toasts.items()
    );
    let saved = saved_config(&studio);
    let limits = reims_core::contracts::effective_clipboard_policy(&saved).limits;
    assert_eq!(limits.max_text_bytes, 2 * 1024 * 1024);
    assert_eq!(limits.max_image_bytes, 32 * 1024 * 1024);
    assert_eq!(limits.max_files_bytes, 256 * 1024 * 1024);
}

#[test]
fn clipboard_limits_out_of_range_are_refused_without_writing() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    // 0 MiB is below every contract minimum; 128 MiB is above the
    // image range; non-numeric input never reaches the saver.
    for (field, value) in [
        (Field::ClipboardLimitText, "0"),
        (Field::ClipboardLimitImage, "128"),
        (Field::ClipboardLimitFiles, "abc"),
    ] {
        let _ = update(&mut studio, Message::Edit(field, String::from(value)));
        let _ = update(&mut studio, Message::SaveClipboardLimits);
        assert_eq!(
            studio.status.tone,
            Tone::Error,
            "{value} must be refused by the form"
        );
        let saved = saved_config(&studio);
        assert_eq!(
            reims_core::contracts::effective_clipboard_policy(&saved).limits,
            reims_core::prelude::ClipboardLimits::default(),
            "a refused limit save writes nothing"
        );
        let _ = update(&mut studio, Message::Edit(field, String::from("1")));
    }
}

#[test]
fn target_display_round_trip_and_empty_unsets() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    let _ = update(
        &mut studio,
        Message::Edit(Field::TargetDisplay, String::from(r"\\.\DISPLAY2")),
    );
    let _ = update(&mut studio, Message::SaveTargetDisplay);
    assert_eq!(studio.status.tone, Tone::Success);
    assert_eq!(
        saved_config(&studio).target_display.as_deref(),
        Some(r"\\.\DISPLAY2")
    );

    // Clearing the field (or leaving only whitespace) stores unset.
    for empty in ["", "   "] {
        let _ = update(
            &mut studio,
            Message::Edit(Field::TargetDisplay, String::from(empty)),
        );
        let _ = update(&mut studio, Message::SaveTargetDisplay);
        assert_eq!(studio.status.tone, Tone::Success);
        assert_eq!(saved_config(&studio).target_display, None);
    }
}

#[test]
fn target_display_over_the_contract_limit_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    let too_long = "x".repeat(256);
    let _ = update(&mut studio, Message::Edit(Field::TargetDisplay, too_long));
    let _ = update(&mut studio, Message::SaveTargetDisplay);

    assert_eq!(studio.status.tone, Tone::Error);
    assert_eq!(saved_config(&studio).target_display, None);
}

#[test]
fn verbose_round_trip_with_next_start_toast() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());
    studio.vm.launched = true;

    let _ = update(&mut studio, Message::ToggleVmVerbose(true));
    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        next_start_toast_shown(&studio),
        "verbose boot is a start-time fact: {:?}",
        studio.toasts.items()
    );
    assert!(saved_config(&studio).verbose);

    let _ = update(&mut studio, Message::ToggleVmVerbose(false));
    assert!(!saved_config(&studio).verbose);
}

#[test]
fn mac_round_trip_and_invalid_input_is_a_form_error() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    let _ = update(
        &mut studio,
        Message::Edit(Field::Mac, String::from("52:54:00:AA:BB:CC")),
    );
    let _ = update(&mut studio, Message::SaveVmMac);
    assert_eq!(studio.status.tone, Tone::Success);
    assert_eq!(saved_config(&studio).mac, "52:54:00:AA:BB:CC");

    // Five byte pairs: the contract refuses, the typed draft stays
    // (no silent rollback to the saved address).
    let _ = update(
        &mut studio,
        Message::Edit(Field::Mac, String::from("52:54:00:11:22")),
    );
    let _ = update(&mut studio, Message::SaveVmMac);
    assert_eq!(studio.status.tone, Tone::Error);
    assert_eq!(saved_config(&studio).mac, "52:54:00:AA:BB:CC");
    assert_eq!(studio.form.mac, "52:54:00:11:22");
}

#[test]
fn shared_folders_add_and_remove_round_trip() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderId, String::from("docs")),
    );
    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderPath, String::from("shared/docs")),
    );
    let _ = update(&mut studio, Message::AddSharedFolder);
    assert_eq!(studio.status.tone, Tone::Success);
    assert_eq!(
        saved_config(&studio).shared_folders,
        vec![SharedFolder {
            id: String::from("docs"),
            path: String::from("shared/docs"),
            writable: true,
        }]
    );

    let _ = update(&mut studio, Message::ToggleSharedFolderWritable(false));
    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderId, String::from("media")),
    );
    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderPath, String::from("shared/media")),
    );
    let _ = update(&mut studio, Message::AddSharedFolder);
    assert_eq!(saved_config(&studio).shared_folders.len(), 2);

    let _ = update(&mut studio, Message::RemoveSharedFolder(0));
    assert_eq!(studio.status.tone, Tone::Success);
    assert_eq!(
        saved_config(&studio).shared_folders,
        vec![SharedFolder {
            id: String::from("media"),
            path: String::from("shared/media"),
            writable: false,
        }]
    );
}

#[test]
fn shared_folder_reserved_id_and_escaping_paths_are_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    for (id, path) in [
        ("share", "shared/docs"),
        ("docs", "C:/abs"),
        ("docs", "../outside"),
        ("docs", "/abs/path"),
    ] {
        let _ = update(
            &mut studio,
            Message::Edit(Field::SharedFolderId, String::from(id)),
        );
        let _ = update(
            &mut studio,
            Message::Edit(Field::SharedFolderPath, String::from(path)),
        );
        let _ = update(&mut studio, Message::AddSharedFolder);
        assert_eq!(
            studio.status.tone,
            Tone::Error,
            "{id} + {path} must be refused by the contract"
        );
        assert!(
            saved_config(&studio).shared_folders.is_empty(),
            "a refused folder writes nothing"
        );
    }
}

#[test]
fn shared_folder_duplicate_id_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderId, String::from("docs")),
    );
    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderPath, String::from("shared/docs")),
    );
    let _ = update(&mut studio, Message::AddSharedFolder);
    assert_eq!(studio.status.tone, Tone::Success);

    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderId, String::from("docs")),
    );
    let _ = update(
        &mut studio,
        Message::Edit(Field::SharedFolderPath, String::from("shared/other")),
    );
    let _ = update(&mut studio, Message::AddSharedFolder);
    assert_eq!(studio.status.tone, Tone::Error);
    assert_eq!(saved_config(&studio).shared_folders.len(), 1);
}

#[test]
fn usb_devices_add_and_remove_round_trip() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    let _ = update(
        &mut studio,
        Message::Edit(Field::UsbDraft, String::from("0bda:8179")),
    );
    let _ = update(&mut studio, Message::AddUsbDevice);
    assert_eq!(studio.status.tone, Tone::Success);
    assert_eq!(
        saved_config(&studio).usb_devices,
        vec![reims_core::contracts::UsbDevice {
            vid: String::from("0bda"),
            pid: String::from("8179"),
        }]
    );
    assert!(studio.form.usb_draft.is_empty(), "a saved draft clears");

    let _ = update(&mut studio, Message::RemoveUsbDevice(0));
    assert_eq!(studio.status.tone, Tone::Success);
    assert!(saved_config(&studio).usb_devices.is_empty());
}

#[test]
fn usb_device_malformed_drafts_are_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    for draft in ["123:5678", "12345:5678", "zzzz:5678", "12345678", ""] {
        let _ = update(
            &mut studio,
            Message::Edit(Field::UsbDraft, String::from(draft)),
        );
        let _ = update(&mut studio, Message::AddUsbDevice);
        assert_eq!(
            studio.status.tone,
            Tone::Error,
            "{draft:?} is not four hex digits, colon, four hex digits"
        );
        assert!(
            saved_config(&studio).usb_devices.is_empty(),
            "a refused device writes nothing"
        );
    }
}

#[test]
fn dns_mode_messages_write_vm_toml_and_retune_the_bridge_handle() {
    use reims_core::contracts::{DnsConfig, DnsMode, effective_dns_config};

    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());
    let handle = std::sync::Arc::new(std::sync::RwLock::new(DnsConfig::off()));
    studio.bridge.dns_policy_handle = Some(handle.clone());

    // Off is the default: saving it writes no [dns] table and retunes
    // the handle to off.
    let _ = update(&mut studio, Message::SetDnsMode(DnsMode::Off));
    assert_eq!(studio.status.tone, Tone::Success);
    assert_eq!(*handle.read().expect("dns lock"), DnsConfig::off());

    // DoH carries the drafted endpoint into the saved config and the
    // live handle at once.
    let _ = update(
        &mut studio,
        Message::EditDnsEndpoint(String::from("https://dns.google/dns-query")),
    );
    let _ = update(&mut studio, Message::SetDnsMode(DnsMode::Doh));
    assert_eq!(studio.status.tone, Tone::Success);
    let saved = saved_config(&studio);
    let effective = effective_dns_config(&saved);
    assert_eq!(effective.mode, DnsMode::Doh);
    assert_eq!(effective.endpoint, "https://dns.google/dns-query");
    assert_eq!(*handle.read().expect("dns lock"), effective);

    // Switching back to System preserves the endpoint.
    let _ = update(&mut studio, Message::SetDnsMode(DnsMode::System));
    let effective = effective_dns_config(&saved_config(&studio));
    assert_eq!(effective.mode, DnsMode::System);
    assert_eq!(effective.endpoint, "https://dns.google/dns-query");
    assert_eq!(*handle.read().expect("dns lock"), effective);
}

#[test]
fn dns_endpoint_save_validates_at_the_ui_level_without_writing() {
    use reims_core::contracts::{DnsMode, effective_dns_config};

    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());
    let _ = update(&mut studio, Message::SetDnsMode(DnsMode::Doh));
    assert_eq!(studio.status.tone, Tone::Success);
    let before = std::fs::read_to_string(
        studio
            .portable_root
            .join("vms")
            .join(&studio.vm.name)
            .join("vm.toml"),
    )
    .expect("vm.toml before the refused save");

    // A plain-http endpoint is refused by the UI-level validation:
    // nothing is written and the draft survives for correction.
    let _ = update(
        &mut studio,
        Message::EditDnsEndpoint(String::from("http://dns.example/dns-query")),
    );
    let _ = update(&mut studio, Message::SaveDnsEndpoint);
    assert_eq!(studio.status.tone, Tone::Error);
    assert_eq!(
        std::fs::read_to_string(
            studio
                .portable_root
                .join("vms")
                .join(&studio.vm.name)
                .join("vm.toml"),
        )
        .expect("vm.toml after the refused save"),
        before,
        "a refused endpoint save writes nothing"
    );
    assert_eq!(
        studio.bridge.dns_endpoint_draft, "http://dns.example/dns-query",
        "the draft is kept so the user can fix it"
    );

    // A valid endpoint then saves under the kept DoH mode.
    let _ = update(
        &mut studio,
        Message::EditDnsEndpoint(String::from("https://dns.alidns.com/dns-query")),
    );
    let _ = update(&mut studio, Message::SaveDnsEndpoint);
    assert_eq!(studio.status.tone, Tone::Success);
    let effective = effective_dns_config(&saved_config(&studio));
    assert_eq!(effective.mode, DnsMode::Doh);
    assert_eq!(effective.endpoint, "https://dns.alidns.com/dns-query");
}

#[test]
fn dns_lookup_finished_maps_to_a_toast_and_clears_pending() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());

    studio.bridge.dns_test_pending = true;
    let _ = update(
        &mut studio,
        Message::DnsLookupFinished(Ok(String::from("example.com → 93.184.216.34"))),
    );
    assert!(!studio.bridge.dns_test_pending);
    assert!(
        studio
            .toasts
            .items()
            .iter()
            .any(|toast| toast.title == "example.com → 93.184.216.34"),
        "the summary line is the toast: {:?}",
        studio.toasts.items()
    );

    let _ = update(
        &mut studio,
        Message::DnsLookupFinished(Err(String::from("dns upstream failed: timeout"))),
    );
    assert!(
        studio
            .toasts
            .items()
            .iter()
            .any(|toast| toast.title.contains("DNS test lookup failed")),
        "a failed lookup toasts the localized failure: {:?}",
        studio.toasts.items()
    );
}

#[test]
fn raw_disk_round_trips_and_an_invalid_device_is_refused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_saved_vm(directory.path());
    studio.vm.launched = true;

    // The toggle plus a device path saves the raw kind and the path.
    let _ = update(&mut studio, Message::ToggleRawDiskPassthrough(true));
    let _ = update(
        &mut studio,
        Message::Edit(Field::RawDiskPath, String::from(r"\\.\PhysicalDrive2")),
    );
    let _ = update(&mut studio, Message::SaveRawDisk);
    assert_eq!(studio.status.tone, Tone::Success);
    let saved = saved_config(&studio);
    assert_eq!(saved.disk_kind, DiskKind::Raw);
    assert_eq!(saved.raw_disk_path.as_deref(), Some(r"\\.\PhysicalDrive2"));

    // A path that spells no device is refused by the contract: the file
    // keeps the old, valid raw device.
    let _ = update(
        &mut studio,
        Message::Edit(Field::RawDiskPath, String::from("not a device")),
    );
    let _ = update(&mut studio, Message::SaveRawDisk);
    assert_eq!(studio.status.tone, Tone::Error);
    let saved = saved_config(&studio);
    assert_eq!(saved.disk_kind, DiskKind::Raw);
    assert_eq!(saved.raw_disk_path.as_deref(), Some(r"\\.\PhysicalDrive2"));

    // Turning passthrough off writes the image kind and drops the path.
    let _ = update(&mut studio, Message::ToggleRawDiskPassthrough(false));
    let _ = update(&mut studio, Message::SaveRawDisk);
    assert_eq!(studio.status.tone, Tone::Success);
    let saved = saved_config(&studio);
    assert_eq!(saved.disk_kind, DiskKind::Image);
    assert_eq!(saved.raw_disk_path, None);
}
