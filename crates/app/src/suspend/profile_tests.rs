use crate::fsutil::sibling_path;
use crate::suspend::{
    SuspendExpectation, SuspendResumeRefusal, check_display_profile, meta_path, read_suspend_info,
    seal_suspend, state_path, validate_suspend,
};

use reims_core::prelude::{DefaultViewMode, DisplayProfile};
use std::path::Path;

fn expectation(_dir: &Path) -> SuspendExpectation {
    SuspendExpectation {
        vm_name: String::from("macos-tahoe"),
        ram_mib: 8192,
        vcpus: 4,
        resolution: String::from("1920x1080"),
        graphics: String::from("Reims"),
        disk_bus: String::from("Nvme"),
        engine_id: String::from("win64-test-engine"),
        qemu_revision: String::from("0123456789abcdef0123456789abcdef01234567"),
        display_profile: DisplayProfile::Window,
    }
}
/// New seals always write `display_profile`; a Window snapshot refuses a
/// Stream resume and a Stream snapshot refuses a Window resume with the
/// contract's message, while the same profile validates.
#[test]
fn suspend_display_profile_seals_and_validates() {
    let directory = tempfile::tempdir().expect("temp dir");
    let dir = directory.path();
    let window = expectation(dir);
    let tmp_state = sibling_path(&state_path(dir), "tmp");
    std::fs::write(&tmp_state, b"vmstate-bytes").expect("state tmp");
    let info =
        seal_suspend(dir, &tmp_state, &["C:/vm/disk.qcow2".to_owned()], &window).expect("seal");
    assert_eq!(info.display_profile, Some(DisplayProfile::Window));
    let raw = std::fs::read_to_string(meta_path(dir)).expect("metadata");
    assert!(raw.contains("\"display_profile\": \"window\""), "{raw}");
    assert!(validate_suspend(dir, &window).is_ok());
    assert_eq!(
        read_suspend_info(dir)
            .expect("info")
            .effective_display_profile(),
        DisplayProfile::Window
    );

    let stream = window.clone().with_display_profile(DisplayProfile::Stream);
    let error = validate_suspend(dir, &stream).expect_err("window snapshot in stream must fail");
    assert_eq!(
        error,
        "suspend snapshot was captured in window profile; the VM is configured for stream"
    );

    // A Stream snapshot validates only against a Stream expectation.
    let stream_dir = tempfile::tempdir().expect("temp dir");
    let stream_root = stream_dir.path();
    let stream_expected = expectation(stream_root).with_display_profile(DisplayProfile::Stream);
    let stream_tmp = sibling_path(&state_path(stream_root), "tmp");
    std::fs::write(&stream_tmp, b"vmstate-bytes").expect("stream state tmp");
    let info = seal_suspend(
        stream_root,
        &stream_tmp,
        &["C:/vm/disk.qcow2".to_owned()],
        &stream_expected,
    )
    .expect("seal stream");
    assert_eq!(info.display_profile, Some(DisplayProfile::Stream));
    let raw = std::fs::read_to_string(meta_path(stream_root)).expect("stream metadata");
    assert!(raw.contains("\"display_profile\": \"stream\""), "{raw}");
    assert!(validate_suspend(stream_root, &stream_expected).is_ok());
    let error = validate_suspend(stream_root, &window).expect_err("stream snapshot in window");
    assert_eq!(
        error,
        "suspend snapshot was captured in stream profile; the VM is configured for window"
    );
}

/// A suspend record written before `display_profile` existed parses and
/// validates as Window; a Stream resume refuses it with the Window sentence.
#[test]
fn legacy_suspend_without_display_profile_reads_as_window() {
    let directory = tempfile::tempdir().expect("temp dir");
    let dir = directory.path();
    let state = b"vmstate-bytes";
    std::fs::write(state_path(dir), state).expect("state");
    let legacy = serde_json::json!({
        "schema_version": 1,
        "vm_name": "macos-tahoe",
        "ram_mib": 8192,
        "vcpus": 4,
        "resolution": "1920x1080",
        "graphics": "Reims",
        "disk_bus": "Nvme",
        "config_hash": "hash",
        "engine_id": "win64-test-engine",
        "qemu_revision": "0123456789abcdef0123456789abcdef01234567",
        "media": ["C:/vm/disk.qcow2"],
        "created_at_unix": 1_700_000_000,
        "vmstate_size": state.len(),
    });
    std::fs::write(
        meta_path(dir),
        serde_json::to_vec_pretty(&legacy).expect("json"),
    )
    .expect("legacy metadata");
    let legacy_info = read_suspend_info(dir).expect("legacy info parses");
    assert_eq!(legacy_info.display_profile, None);
    assert_eq!(
        legacy_info.effective_display_profile(),
        DisplayProfile::Window
    );
    let window = expectation(dir);
    assert!(validate_suspend(dir, &window).is_ok());
    let stream = window.clone().with_display_profile(DisplayProfile::Stream);
    let error = validate_suspend(dir, &stream).expect_err("legacy snapshot is window");
    assert_eq!(
        error,
        "suspend snapshot was captured in window profile; the VM is configured for stream"
    );
    assert_eq!(
        check_display_profile(legacy_info.display_profile, DisplayProfile::Stream),
        Err(SuspendResumeRefusal::ProfileMismatch {
            stored: DisplayProfile::Window,
            current: DisplayProfile::Stream,
        })
    );
    assert!(check_display_profile(None, DisplayProfile::Window).is_ok());
}

/// The preference in `vm.toml` selects the expectation's display profile;
/// App windows and Mac mode both map into the Stream profile.
#[test]
fn expectation_display_profile_follows_default_view_mode() {
    let mut config = reims_core::prelude::VmConfig::new("macos-tahoe");
    let window = SuspendExpectation::from_config(&config, String::from("e"), String::from("r"));
    assert_eq!(window.display_profile, DisplayProfile::Window);
    for (mode, expected) in [
        (DefaultViewMode::AppWindows, DisplayProfile::Stream),
        (DefaultViewMode::MacMode, DisplayProfile::Stream),
        (DefaultViewMode::Window, DisplayProfile::Window),
    ] {
        config.default_view_mode = mode;
        let expectation =
            SuspendExpectation::from_config(&config, String::from("e"), String::from("r"));
        assert_eq!(expectation.display_profile, expected, "{mode:?}");
        assert_eq!(
            expectation
                .with_display_profile(DisplayProfile::Stream)
                .display_profile,
            DisplayProfile::Stream
        );
    }
}
