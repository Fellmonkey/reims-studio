//! Shared fixtures for the app's unit tests: booted studio state and a dummy
//! suspend record.
//!
//! This module exists so individual test modules stop hand-rolling the same
//! `Studio` boot and fixture literals. It is `#[cfg(test)]`-only (see the
//! declaration in `lib.rs`) and lives inside the app crate because the
//! fixtures are typed by app-crate state, which `reims-testkit` cannot
//! depend on. App-agnostic fixtures (such as the cancelling download reader)
//! belong in `reims-testkit` instead.

use std::path::Path;

use reims_core::prelude::{HostOs, Settings};

use crate::Studio;
use crate::boot_from;

/// Asserts `path` is owner-only (`0600` on Unix): for files carrying bearer
/// tokens or other credentials. No-op off Unix, where there is no portable
/// mode and the containing folder's ACL is the protection.
#[cfg_attr(
    not(unix),
    expect(
        dead_code,
        reason = "off Unix there is no file mode to check; every call site is cfg(unix)"
    )
)]
pub(crate) fn assert_owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .expect("credential metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{} must be owner-only", path.display());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Boots a `Studio` on an existing root directory.
pub(crate) fn boot_with_root(root: &Path) -> Studio {
    let settings = Settings::for_host(HostOs::current());
    let mut studio = boot_from(root.to_path_buf(), settings, None).0;
    // Tests assert English wording; boot resolves the developer machine's
    // system language, which would make them locale-dependent. Tests that
    // exercise localization build translators or set locales explicitly.
    studio.locale.pin(crate::i18n::Locale::ENGLISH);
    studio.sentinel = root.join("ui_booting.flag");
    let _ = std::fs::write(&studio.sentinel, b"booting");
    studio
}

/// A booted studio on a fresh temp root. The temp dir is returned alongside
/// so tests keep the root alive for as long as they use the studio.
pub(crate) fn test_studio() -> (tempfile::TempDir, Studio) {
    let directory = tempfile::tempdir().expect("temp dir");
    let studio = boot_with_root(directory.path());
    (directory, studio)
}

/// A launched, agent-proven studio whose form policy lets files
/// travel host-to-guest (the host-drop handler tests' fixture).
pub(crate) fn host_drop_ready_studio(root: &Path) -> Studio {
    use reims_core::prelude::ClipboardPolicy;

    let mut studio = boot_with_root(root);
    studio.vm.launched = true;
    studio.bridge.agent_active = true;
    studio.form.clipboard = ClipboardPolicy {
        sync_files: true,
        ..ClipboardPolicy::default()
    };
    studio
}

/// A dummy suspended-VM record for `studio`, with one attached disk media.
pub(crate) fn suspended_info(studio: &Studio) -> crate::suspend::SuspendInfo {
    crate::suspend::SuspendInfo {
        schema_version: 1,
        vm_name: studio.vm.name.clone(),
        ram_mib: 8192,
        vcpus: 4,
        resolution: String::from("1920x1080"),
        graphics: String::from("Reims"),
        disk_bus: String::from("Nvme"),
        config_hash: String::from("hash"),
        engine_id: String::new(),
        qemu_revision: String::new(),
        media: vec![String::from("C:/vm/disk.qcow2")],
        created_at_unix: 1_700_000_000,
        vmstate_size: 42,
    }
}
