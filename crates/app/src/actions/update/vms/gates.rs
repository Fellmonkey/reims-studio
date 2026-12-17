//! Pure gates shared by the Machines-page handlers: entry lookup, image
//! cache staleness, and the refusal sentences for start/stop/disk/snapshot
//! operations. Split out of the parent module to keep it under the
//! production line budget; behaviour and call sites are unchanged.

use crate::Studio;
use crate::i18n::{make_args, owned_arg, str_arg};
use crate::state::Load;
use crate::vm_inventory::{VmEntry, VmStatus};

/// Entry for `name` from the last scan, cloned out of the list borrow.
pub(super) fn entry_named(studio: &Studio, name: &str) -> Option<VmEntry> {
    studio
        .vms
        .list
        .ready()
        .and_then(|entries| entries.iter().find(|entry| entry.name == name).cloned())
}

/// Whether the cached images still match the entry's current stamp.
pub(super) fn images_stale(studio: &Studio, entry: &VmEntry) -> bool {
    let current = entry.image_stamp();
    match (current, studio.vms.image_stamps.get(&entry.name)) {
        (None, _) => false,
        (Some(current), Some(loaded)) => &current != loaded,
        (Some(_), None) => !matches!(
            studio.vms.images.get(&entry.name),
            Some(Load::Loading { .. })
        ),
    }
}

/// Refusal text when `entry` cannot be started, or `None` to proceed. The
/// guards read the entry alone: usable contract, installed engine, both
/// boot files present, and no attached-but-missing installer (registration
/// would otherwise pass a nonexistent path to `reims-ctl`).
pub(super) fn start_block_reason(studio: &Studio, entry: &VmEntry) -> Option<String> {
    if entry.is_active {
        return Some(studio.locale.tr("vms-active-manage"));
    }
    match &entry.status {
        VmStatus::Running { .. } => {
            return Some(studio.locale.tr_args(
                "vms-already-running",
                &make_args([("name", str_arg(&entry.name))]),
            ));
        }
        VmStatus::Conflict => {
            return Some(
                studio
                    .locale
                    .tr_args("vms-conflict", &make_args([("name", str_arg(&entry.name))])),
            );
        }
        VmStatus::Suspended => return Some(studio.locale.tr("vms-suspended-hint")),
        VmStatus::Broken { .. } | VmStatus::Stopped => {}
    }
    let Some(config) = entry.usable_config() else {
        return Some(studio.locale.tr_args(
            "vms-start-broken",
            &make_args([
                ("name", str_arg(&entry.name)),
                (
                    "reason",
                    owned_arg(entry.broken_reason().unwrap_or_default()),
                ),
            ]),
        ));
    };
    if entry.engine.installed_id().is_none() {
        return Some(studio.locale.tr_args(
            "vms-start-needs-engine",
            &make_args([("name", str_arg(&entry.name))]),
        ));
    }
    if entry.images.system_disk.is_none() || entry.images.boot.is_none() {
        return Some(studio.locale.tr_args(
            "vms-start-missing-files",
            &make_args([("name", str_arg(&entry.name))]),
        ));
    }
    if config.installer_attached && entry.images.installer.is_none() {
        return Some(studio.locale.tr_args(
            "vms-start-blocked-installer",
            &make_args([("name", str_arg(&entry.name))]),
        ));
    }
    None
}

/// The installed engine id of an entry owner, or the refusal text.
pub(super) fn installed_engine_or_refuse(
    studio: &Studio,
    entry: &VmEntry,
) -> Result<String, String> {
    entry
        .engine
        .installed_id()
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            studio.locale.tr_args(
                "vms-start-needs-engine",
                &make_args([("name", str_arg(&entry.name))]),
            )
        })
}

/// Refusal when a disk-mutating op meets a running/conflicting/suspended
/// VM, using the same sentences as the dashboard's own guards.
pub(super) fn disk_op_block(studio: &Studio, entry: &VmEntry, verb: &str) -> Option<String> {
    match &entry.status {
        VmStatus::Running { .. } => Some(studio.locale.tr(match verb {
            "compact" => "act-stop-vm-compact",
            "snapshot" => "act-stop-vm-snapshots",
            _ => "act-stop-vm-resize",
        })),
        VmStatus::Conflict => Some(
            studio
                .locale
                .tr_args("vms-conflict", &make_args([("name", str_arg(&entry.name))])),
        ),
        VmStatus::Suspended => Some(studio.locale.tr(match verb {
            "compact" => "act-resume-first-compact",
            "snapshot" => "act-resume-first-snapshots",
            _ => "act-resume-first-resize",
        })),
        VmStatus::Broken { .. } | VmStatus::Stopped => None,
    }
}

#[cfg(test)]
mod tests {
    use reims_core::prelude::VmConfig;

    use super::*;
    use crate::test_support::test_studio;
    use crate::vm_inventory::{EngineBinding, ImageFile, ImageStamp, ImagesMeta, VmConfigLoad};

    /// A stopped, usable, engine-backed entry with both boot files and no
    /// attached installer: every guard passes unless a test changes it.
    fn vm_entry(name: &str) -> VmEntry {
        let mut config = VmConfig::new(name);
        config.installer_attached = false;
        VmEntry {
            name: name.to_owned(),
            dir_rel: std::path::PathBuf::from("vms").join(name),
            canonical_path: std::path::PathBuf::from("vms").join(name),
            config: VmConfigLoad::Ok(Box::new(config)),
            config_name_mismatch: false,
            engine: EngineBinding::Installed(String::from("test-engine")),
            is_active: false,
            status: VmStatus::Stopped,
            images: ImagesMeta {
                system_disk: Some(image_file()),
                boot: Some(image_file()),
                ..ImagesMeta::default()
            },
            warnings: Vec::new(),
            disk_info: None,
        }
    }

    fn image_file() -> ImageFile {
        ImageFile {
            len: 1,
            modified: None,
        }
    }

    #[test]
    fn entry_named_reads_only_a_ready_scan() {
        let (_dir, mut studio) = test_studio();
        studio.vms.list = Load::Idle;
        assert!(entry_named(&studio, "vm-a").is_none());
        studio.vms.list = Load::Ready(vec![vm_entry("vm-a"), vm_entry("vm-b")]);
        assert_eq!(
            entry_named(&studio, "vm-a").map(|vm| vm.name),
            Some(String::from("vm-a"))
        );
        assert!(entry_named(&studio, "vm-c").is_none());
    }

    #[test]
    fn images_stale_table() {
        let (_dir, mut studio) = test_studio();
        let mut vm = vm_entry("vm-a");
        let current = vm.image_stamp().expect("engine and disk give a stamp");

        // No current stamp (no disk or no engine): never stale.
        studio
            .vms
            .image_stamps
            .insert(vm.name.clone(), current.clone());
        vm.images.system_disk = None;
        assert!(!images_stale(&studio, &vm));
        vm.images.system_disk = Some(image_file());
        vm.engine = EngineBinding::None;
        assert!(!images_stale(&studio, &vm));
        vm.engine = EngineBinding::Installed(String::from("test-engine"));

        // Same stamp: fresh; moved stamp: stale.
        assert!(!images_stale(&studio, &vm));
        studio.vms.image_stamps.insert(
            vm.name.clone(),
            ImageStamp {
                len: current.len + 1,
                modified: None,
                engine_id: current.engine_id.clone(),
            },
        );
        assert!(images_stale(&studio, &vm));

        // No loaded stamp: stale, except while a load is already in flight.
        studio.vms.image_stamps.remove(&vm.name);
        assert!(images_stale(&studio, &vm));
        studio.vms.images.insert(vm.name.clone(), Load::loading());
        assert!(!images_stale(&studio, &vm));
        studio
            .vms
            .images
            .insert(vm.name.clone(), Load::Failed(String::from("boom")));
        assert!(images_stale(&studio, &vm));
    }

    #[test]
    fn start_block_reason_table() {
        let (_dir, studio) = test_studio();
        let name = "vm-a";
        let named = |key: &str| {
            studio
                .locale
                .tr_args(key, &make_args([("name", str_arg(name))]))
        };

        let mut vm = vm_entry(name);
        assert_eq!(start_block_reason(&studio, &vm), None, "baseline starts");

        vm.is_active = true;
        assert_eq!(
            start_block_reason(&studio, &vm),
            Some(studio.locale.tr("vms-active-manage"))
        );
        vm.is_active = false;

        for (status, expected) in [
            (
                VmStatus::Running {
                    pid: 7,
                    uptime_secs: Some(3),
                },
                named("vms-already-running"),
            ),
            (VmStatus::Conflict, named("vms-conflict")),
            (VmStatus::Suspended, studio.locale.tr("vms-suspended-hint")),
        ] {
            vm.status = status;
            assert_eq!(start_block_reason(&studio, &vm), Some(expected));
        }
        vm.status = VmStatus::Stopped;

        vm.config = VmConfigLoad::Broken(String::from("bad contract"));
        let reason = start_block_reason(&studio, &vm).expect("broken contract blocks");
        assert!(reason.contains("bad contract"), "{reason}");

        vm.config = VmConfigLoad::Ok(Box::new(VmConfig::new(name)));
        vm.config_name_mismatch = true;
        let reason = start_block_reason(&studio, &vm).expect("name mismatch blocks");
        assert!(reason.contains("does not match folder"), "{reason}");
        vm.config_name_mismatch = false;

        vm.engine = EngineBinding::None;
        assert_eq!(
            start_block_reason(&studio, &vm),
            Some(named("vms-start-needs-engine"))
        );

        for missing_system_disk in [true, false] {
            let mut vm = vm_entry(name);
            if missing_system_disk {
                vm.images.system_disk = None;
            } else {
                vm.images.boot = None;
            }
            assert_eq!(
                start_block_reason(&studio, &vm),
                Some(named("vms-start-missing-files"))
            );
        }

        let mut vm = vm_entry(name);
        if let VmConfigLoad::Ok(config) = &mut vm.config {
            config.installer_attached = true;
        }
        assert_eq!(
            start_block_reason(&studio, &vm),
            Some(named("vms-start-blocked-installer"))
        );
        vm.images.installer = Some(image_file());
        assert_eq!(start_block_reason(&studio, &vm), None);
    }

    #[test]
    fn installed_engine_or_refuse_table() {
        let (_dir, studio) = test_studio();
        let mut vm = vm_entry("vm-a");
        assert_eq!(
            installed_engine_or_refuse(&studio, &vm),
            Ok(String::from("test-engine"))
        );
        let refusal = studio.locale.tr_args(
            "vms-start-needs-engine",
            &make_args([("name", str_arg("vm-a"))]),
        );
        for binding in [
            EngineBinding::CatalogOnly(String::from("test-engine")),
            EngineBinding::Missing(String::from("test-engine")),
            EngineBinding::None,
            EngineBinding::Garbage(String::from("../escape")),
        ] {
            vm.engine = binding;
            assert_eq!(
                installed_engine_or_refuse(&studio, &vm),
                Err(refusal.clone())
            );
        }
    }

    #[test]
    fn disk_op_block_table() {
        let (_dir, studio) = test_studio();
        let mut vm = vm_entry("vm-a");
        for status in [
            VmStatus::Stopped,
            VmStatus::Broken {
                reason: String::from("bad contract"),
            },
        ] {
            vm.status = status;
            for verb in ["compact", "snapshot", "resize"] {
                assert_eq!(disk_op_block(&studio, &vm, verb), None);
            }
        }

        vm.status = VmStatus::Running {
            pid: 1,
            uptime_secs: None,
        };
        for (verb, key) in [
            ("compact", "act-stop-vm-compact"),
            ("snapshot", "act-stop-vm-snapshots"),
            ("resize", "act-stop-vm-resize"),
        ] {
            assert_eq!(
                disk_op_block(&studio, &vm, verb),
                Some(studio.locale.tr(key))
            );
        }
        // An unknown verb falls back to the resize sentence.
        assert_eq!(
            disk_op_block(&studio, &vm, "delete"),
            Some(studio.locale.tr("act-stop-vm-resize"))
        );

        vm.status = VmStatus::Suspended;
        for (verb, key) in [
            ("compact", "act-resume-first-compact"),
            ("snapshot", "act-resume-first-snapshots"),
            ("resize", "act-resume-first-resize"),
        ] {
            assert_eq!(
                disk_op_block(&studio, &vm, verb),
                Some(studio.locale.tr(key))
            );
        }

        vm.status = VmStatus::Conflict;
        for verb in ["compact", "snapshot", "resize"] {
            assert_eq!(
                disk_op_block(&studio, &vm, verb),
                Some(
                    studio
                        .locale
                        .tr_args("vms-conflict", &make_args([("name", str_arg("vm-a"))]))
                )
            );
        }
    }
}
