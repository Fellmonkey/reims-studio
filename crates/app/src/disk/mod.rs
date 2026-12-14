//! QCOW2 disk operations through the bundled `qemu-img`.
//!
//! Compaction rewrites the image without the clusters freed inside the guest,
//! which returns their host space. It refuses linked (CoW overlay) images and
//! images with internal snapshots — compaction would discard those restore
//! points — and checks that the volume can hold a second copy plus a 2 GiB
//! safety margin before writing anything. The rewrite goes to a temporary
//! image, is verified with `qemu-img check`, and is swapped in with a backup
//! rename so a failed swap rolls the original back into place.
//!
//! This module also covers resizing a disk image (with a pending-resize
//! journal beside it until the guest APFS volume is expanded) and importing
//! an existing disk image (vmdk/raw/qcow2) as a fresh qcow2.
//!
//! The work is split by operation: `compact` (compaction, overlay
//! creation), `resize` (growth + pending-resize journal), and `import`
//! (conversion of an existing image).

mod compact;
mod import;
mod resize;

pub(crate) use compact::{
    CompactResult, compact_disk, compact_disk_with_l2, create_overlay, ensure_cloneable,
    root_from_disk_path,
};
pub(crate) use import::{
    ensure_image_disk, ensure_raw_device_accessible, import_disk, import_disk_with_l2,
    is_raw_device_path, vm_disk_path,
};
pub(crate) use resize::{
    GUEST_APFS_EXPAND_COMMAND, GUEST_APFS_EXPAND_COMMAND_RECOVERY, PendingResize,
    RESIZE_STATE_HOST_DONE, ResizeResult, clear_pending_resize, parse_resize_target,
    pending_resize_for_virtual, read_pending_resize, resize_disk,
};

// Names whose only callers are the inline tests below (the qemu-img
// argument builders and preflight gates were private to the flat
// module's tests): cfg(test)-only at the same crate::disk:: paths.
// The flat module's `pub(crate) use crate::qimg::{...}` re-export is
// dropped: no caller anywhere names crate::disk::Qcow2* (everyone
// uses crate::qimg directly), and the submodules import qimg types
// directly now.
#[cfg(test)]
pub(crate) use compact::{build_compact_args, build_overlay_args, ensure_compactable};
#[cfg(test)]
pub(crate) use import::{build_import_args, ensure_importable};
#[cfg(test)]
pub(crate) use resize::{
    RESIZE_STATE_PREPARED, build_resize_args, ensure_resizable, write_pending_resize,
};
// Test-only helpers the inline tests reach through `crate::disk::` (they
// were private fns of the flat module before the split).
#[cfg(test)]
use import::{import_donor_running_with, import_source_is_destination};

#[cfg(test)]
mod tests {
    use crate::disk::build_compact_args;
    use crate::disk::ensure_compactable;
    use crate::qimg::Qcow2CreateOptions;
    use crate::qimg::Qcow2Info;
    use crate::qimg::SnapshotInfo;
    use crate::qimg::progress_permille;
    use std::path::Path;

    fn info(format: &str, backing: Option<&str>, snapshots: usize) -> Qcow2Info {
        Qcow2Info {
            format: format.to_owned(),
            actual_bytes: 10 * 1024 * 1024 * 1024,
            virtual_bytes: 128 * 1024 * 1024 * 1024,
            backing_file: backing.map(str::to_owned),
            snapshots: (0..snapshots)
                .map(|index| SnapshotInfo {
                    id: index.to_string(),
                    name: format!("studio-{index}"),
                    created_at_unix: 0,
                    created_label: String::new(),
                    vm_state_bytes: 0,
                    icount: 0,
                })
                .collect(),
            options: Qcow2CreateOptions {
                compat: String::from("1.1"),
                cluster_size: 65_536,
                lazy_refcounts: Some(false),
                extended_l2: Some(false),
                refcount_bits: 16,
                compression_type: String::from("zlib"),
            },
        }
    }

    #[test]
    fn compact_progress_parses_qemu_img_percent() {
        assert_eq!(progress_permille("(1/2048) 0.05%"), Some(0));
        assert_eq!(progress_permille("(1024/2048) 50.00%"), Some(500));
        assert_eq!(progress_permille("(2048/2048) 100.00%"), Some(1000));
        assert_eq!(progress_permille("no progress yet"), None);
        assert_eq!(progress_permille("10.00%\r(2048/2048) 99.90%"), Some(999));
    }

    #[test]
    fn compact_args_preserve_the_source_options() {
        let arguments = build_compact_args(
            Path::new("disk.qcow2"),
            Path::new("disk.qcow2.compact.tmp"),
            &info("qcow2", None, 0).options,
        );
        assert_eq!(
            arguments,
            [
                "convert",
                "-p",
                "-f",
                "qcow2",
                "-O",
                "qcow2",
                "-o",
                "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16,compression_type=zlib",
                "disk.qcow2",
                "disk.qcow2.compact.tmp",
            ]
        );
    }

    #[test]
    fn overlay_args_create_a_backed_qcow2_with_source_options() {
        use std::ffi::OsString;
        let rendered = |args: Vec<OsString>| {
            args.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let args = crate::disk::build_overlay_args(
            Path::new("../macos-tahoe/disk.qcow2"),
            Path::new("disk.qcow2"),
            &info("qcow2", None, 0).options,
        );
        assert_eq!(
            rendered(args),
            [
                "create",
                "-f",
                "qcow2",
                "-b",
                "../macos-tahoe/disk.qcow2",
                "-F",
                "qcow2",
                "-o",
                "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16,compression_type=zlib",
                "disk.qcow2",
            ]
        );
        // No recorded options: no `-o` at all; the tool default applies.
        let bare = crate::disk::build_overlay_args(
            Path::new("base.qcow2"),
            Path::new("clone/disk.qcow2"),
            &Qcow2CreateOptions::default(),
        );
        assert_eq!(
            rendered(bare),
            [
                "create",
                "-f",
                "qcow2",
                "-b",
                "base.qcow2",
                "-F",
                "qcow2",
                "clone/disk.qcow2",
            ]
        );
    }

    #[test]
    fn cloneable_accepts_only_sized_qcow2() {
        assert!(crate::disk::ensure_cloneable(&info("qcow2", None, 0)).is_ok());
        // A linked overlay is itself cloneable: its own clone backs onto it.
        assert!(crate::disk::ensure_cloneable(&info("qcow2", Some("base.qcow2"), 2)).is_ok());
        for format in ["raw", "vmdk", ""] {
            assert!(
                crate::disk::ensure_cloneable(&info(format, None, 0)).is_err(),
                "format {format:?}"
            );
        }
        let mut zero = info("qcow2", None, 0);
        zero.virtual_bytes = 0;
        assert!(crate::disk::ensure_cloneable(&zero).is_err());
    }

    #[test]
    fn v2_images_skip_v3_only_options() {
        let mut options = Qcow2CreateOptions {
            compat: String::from("0.10"),
            cluster_size: 512,
            lazy_refcounts: Some(true),
            extended_l2: Some(true),
            refcount_bits: 16,
            compression_type: String::from("zlib"),
        };
        assert_eq!(options.option_string(), "compat=0.10,cluster_size=512");
        options.compat = String::from("1.1");
        assert!(options.option_string().contains("extended_l2=on"));
    }

    #[test]
    fn compaction_refuses_overlays_snapshots_and_low_space() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert!(ensure_compactable(&info("raw", None, 0), None, &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", Some("base"), 0), None, &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 2), None, &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 0), Some(1024), &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 0), None, &tr).is_ok());
        assert!(
            ensure_compactable(&info("qcow2", None, 0), Some(64 * 1024 * 1024 * 1024), &tr).is_ok()
        );
    }

    #[test]
    fn import_args_convert_with_source_format_and_options() {
        use std::ffi::OsString;
        let rendered = |args: Vec<OsString>| {
            args.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // A qcow2 source keeps its format-specific creation options.
        let qcow2 = crate::disk::build_import_args(
            Path::new("old.qcow2"),
            "qcow2",
            Path::new("disk.qcow2.import.part"),
            &info("qcow2", None, 0).options,
        );
        assert_eq!(
            rendered(qcow2),
            [
                "convert",
                "-p",
                "-f",
                "qcow2",
                "-O",
                "qcow2",
                "-o",
                "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16,compression_type=zlib",
                "old.qcow2",
                "disk.qcow2.import.part",
            ]
        );
        // A vmdk/raw source converts with the fresh-disk defaults.
        for format in ["vmdk", "raw"] {
            let args = crate::disk::build_import_args(
                Path::new("old.img"),
                format,
                Path::new("disk.qcow2.import.part"),
                &crate::qimg::Qcow2CreateOptions::import_defaults(),
            );
            assert_eq!(
                rendered(args),
                [
                    "convert",
                    "-p",
                    "-f",
                    format,
                    "-O",
                    "qcow2",
                    "-o",
                    "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16",
                    "old.img",
                    "disk.qcow2.import.part",
                ],
                "format={format}"
            );
        }
    }

    #[test]
    fn compact_and_import_args_override_extended_l2_over_source_options() {
        // Compaction: resolving with the toggle on flips the source's
        // extended_l2=off to on (compat stays 1.1, the rest preserved).
        let source = info("qcow2", None, 0).options;
        let resolved = crate::qimg::resolve_extended_l2(&source, true);
        let arguments =
            build_compact_args(Path::new("disk.qcow2"), Path::new("out.qcow2"), &resolved);
        assert!(
            arguments.iter().any(|arg| arg.contains("extended_l2=on")),
            "{arguments:?}"
        );
        // A v2 source resolves to compat 1.1 instead of dropping the bit.
        let mut v2 = source.clone();
        v2.compat = String::from("0.10");
        let resolved = crate::qimg::resolve_extended_l2(&v2, true);
        assert!(
            resolved
                .option_string()
                .starts_with("compat=1.1,cluster_size=65536"),
            "{}",
            resolved.option_string()
        );
        assert!(resolved.option_string().contains("extended_l2=on"));

        // Import: the same override rides over the import defaults.
        let resolved =
            crate::qimg::resolve_extended_l2(&Qcow2CreateOptions::import_defaults(), true);
        let rendered: Vec<String> = crate::disk::build_import_args(
            Path::new("old.vmdk"),
            "vmdk",
            Path::new("disk.qcow2.import.part"),
            &resolved,
        )
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
        assert!(
            rendered.iter().any(|arg| arg.contains("extended_l2=on")),
            "{rendered:?}"
        );
    }

    #[test]
    fn vm_disk_path_and_image_gate_follow_the_disk_kind() {
        use reims_core::prelude::{DiskKind, VmConfig};
        let root = Path::new("C:/reims");
        let image = VmConfig::new("macos-tahoe");
        assert_eq!(
            crate::disk::vm_disk_path(root, "macos-tahoe", &image),
            root.join("vms").join("macos-tahoe").join("disk.qcow2")
        );
        assert!(crate::disk::ensure_image_disk(&image, "nope").is_ok());

        let mut raw = VmConfig::new("macos-tahoe");
        raw.disk_kind = DiskKind::Raw;
        raw.raw_disk_path = Some(String::from(r"\\.\PhysicalDrive2"));
        assert_eq!(
            crate::disk::vm_disk_path(root, "macos-tahoe", &raw),
            Path::new(r"\\.\PhysicalDrive2")
        );
        assert_eq!(
            crate::disk::ensure_image_disk(&raw, "raw disks have no image"),
            Err(String::from("raw disks have no image"))
        );
        // A raw VM whose path was lost falls back to the image path
        // rather than booting an empty device string.
        raw.raw_disk_path = None;
        assert_eq!(
            crate::disk::vm_disk_path(root, "macos-tahoe", &raw),
            root.join("vms").join("macos-tahoe").join("disk.qcow2")
        );
    }

    #[test]
    fn raw_device_paths_are_physical_drives_and_volumes_only() {
        use crate::disk::is_raw_device_path;
        assert!(is_raw_device_path(Path::new(r"\\.\PhysicalDrive0")));
        assert!(is_raw_device_path(Path::new(r"\\.\physicaldrive3")));
        assert!(is_raw_device_path(Path::new(
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\"
        )));
        assert!(is_raw_device_path(Path::new("//./PhysicalDrive1")));
        assert!(is_raw_device_path(Path::new(r"\\.\HarddiskVolume1")));
        assert!(is_raw_device_path(Path::new(r"\\.\Harddisk0Partition2")));
        assert!(is_raw_device_path(Path::new("/dev/sdb")));
        assert!(is_raw_device_path(Path::new("/dev/nvme0n1p2")));
        // Ordinary image files are never devices.
        assert!(!is_raw_device_path(Path::new(
            r"C:\Users\me\disks\old.vmdk"
        )));
        assert!(!is_raw_device_path(Path::new("disk.qcow2")));
        assert!(!is_raw_device_path(Path::new(
            r"C:\PhysicalDrive0-backup\disk.raw"
        )));
    }

    #[test]
    fn import_preflight_refuses_each_unsafe_source_once() {
        use crate::disk::ensure_importable;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        // Every supported format passes with space to spare...
        for format in ["vmdk", "raw", "qcow2"] {
            assert!(
                ensure_importable(&info(format, None, 0), None, false, false, &tr).is_ok(),
                "{format}"
            );
            assert!(
                ensure_importable(
                    &info(format, None, 0),
                    Some(64 * 1024 * 1024 * 1024),
                    false,
                    false,
                    &tr
                )
                .is_ok(),
                "{format} with measured space"
            );
        }
        // ...anything else (detection is by qemu-img format, not extension).
        for format in ["vhd", "vhdx", "dmg", ""] {
            assert!(
                ensure_importable(&info(format, None, 0), None, false, false, &tr).is_err(),
                "format {format:?}"
            );
        }
        // Linked overlays and internal snapshots would lose their base or
        // their restore points; the safety rules refuse both.
        assert!(
            ensure_importable(
                &info("qcow2", Some("base.qcow2"), 0),
                None,
                false,
                false,
                &tr
            )
            .is_err()
        );
        assert!(ensure_importable(&info("qcow2", None, 1), None, false, false, &tr).is_err());
        // The destination's own disk and a running donor VM are refused.
        assert!(ensure_importable(&info("qcow2", None, 0), None, true, false, &tr).is_err());
        assert!(ensure_importable(&info("qcow2", None, 0), None, false, true, &tr).is_err());
        // Measured free space must hold the copy plus the 2 GiB margin; an
        // unmeasured volume (`None`) proceeds, as in compaction.
        assert!(ensure_importable(&info("vmdk", None, 0), Some(1024), false, false, &tr).is_err());
        assert!(ensure_importable(&info("vmdk", None, 0), None, false, false, &tr).is_ok());
    }

    #[test]
    fn donor_detection_reads_the_other_vms_live_pidfile() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let donor = root.join("vms").join("donorvm");
        let mine = root.join("vms").join("mine");
        std::fs::create_dir_all(&donor).expect("donor dir");
        std::fs::create_dir_all(&mine).expect("my dir");
        let src = donor.join("disk.qcow2");
        std::fs::write(&src, b"qcow2").expect("src");

        // No pidfile yet: the donor is not running.
        let alive = |pid: u32| pid == std::process::id();
        assert!(!crate::disk::import_donor_running_with(&src, &mine, alive));
        // A pidfile naming this (live) test process: the donor runs.
        std::fs::write(donor.join("qemu.pid"), std::process::id().to_string()).expect("pidfile");
        assert!(crate::disk::import_donor_running_with(&src, &mine, alive));
        // A pidfile naming a pid the probe calls dead: not running.
        std::fs::write(donor.join("qemu.pid"), "4294967295").expect("pidfile");
        assert!(!crate::disk::import_donor_running_with(&src, &mine, alive));
        // A source inside this VM's own folder is never a donor.
        let own = mine.join("disk.qcow2");
        std::fs::write(&own, b"qcow2").expect("own");
        std::fs::write(mine.join("qemu.pid"), std::process::id().to_string()).expect("own pid");
        assert!(crate::disk::import_source_is_destination(&own, &mine));
        assert!(!crate::disk::import_donor_running_with(&own, &mine, alive));
    }

    fn tr() -> crate::i18n::Translator {
        crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
    }

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn resize_target_parses_absolute_and_delta_sizes() {
        let tr = tr();
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "256G", &tr),
            Ok((256 * GIB, String::from("256G")))
        );
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "+64g", &tr),
            Ok((192 * GIB, String::from("+64G")))
        );
        // An MiB delta grows the disk by MiB, not whole GiB.
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "+512M", &tr),
            Ok((128 * GIB + 512 * 1024 * 1024, String::from("+512M")))
        );
        // The 16 TiB cap itself is allowed.
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "16384G", &tr),
            Ok((16 * 1024 * GIB, String::from("16384G")))
        );
    }

    #[test]
    fn resize_target_refuses_shrink_equal_garbage_and_overflow() {
        let tr = tr();
        for raw in [
            "128G",                     // equal
            "64G",                      // smaller
            "+0G",                      // zero delta
            "0G",                       // zero absolute
            "abc",                      // no unit, no digits
            "",                         // empty
            "G",                        // unit only
            "+",                        // sign only
            "+G",                       // delta without digits
            "256",                      // missing unit
            "12.5G",                    // fractional
            "-256G",                    // negative absolute
            "256T",                     // unsupported unit
            "256€",                     // non-ASCII tail must not panic the parser
            "16385G",                   // one GiB past the cap
            "99999999999999999999999G", // digit overflow
            "18446744073709551615G",    // checked_mul overflow
        ] {
            assert!(
                crate::disk::parse_resize_target(128 * GIB, raw, &tr).is_err(),
                "{raw:?} must be refused"
            );
        }
        // A delta that overflows u64, and one landing past the cap.
        assert!(
            crate::disk::parse_resize_target(u64::MAX - GIB, "+64G", &tr).is_err(),
            "delta overflow must be refused"
        );
        assert!(
            crate::disk::parse_resize_target(16 * 1024 * GIB - GIB, "+64G", &tr).is_err(),
            "delta past the cap must be refused"
        );
        // Zero current is parseable here; ensure_resizable owns that refusal.
        assert!(
            crate::disk::parse_resize_target(0, "256G", &tr).is_ok(),
            "zero current parses; the zero-size guard lives in ensure_resizable"
        );
    }

    #[test]
    fn resize_args_are_resize_disk_arg() {
        assert_eq!(
            crate::disk::build_resize_args(Path::new("disk.qcow2"), "256G"),
            ["resize", "disk.qcow2", "256G"]
        );
        assert_eq!(
            crate::disk::build_resize_args(Path::new("disk.qcow2"), "+64G"),
            ["resize", "disk.qcow2", "+64G"]
        );
    }

    #[test]
    fn resizable_allows_snapshots_but_refuses_raw_overlay_and_zero() {
        let tr = tr();
        // Internal snapshots are allowed for resize (unlike compaction).
        assert!(crate::disk::ensure_resizable(&info("qcow2", None, 2), 256 * GIB, &tr).is_ok());
        assert!(crate::disk::ensure_resizable(&info("raw", None, 0), 256 * GIB, &tr).is_err());
        assert!(
            crate::disk::ensure_resizable(&info("qcow2", Some("base.qcow2"), 0), 256 * GIB, &tr)
                .is_err()
        );
        let mut zero = info("qcow2", None, 0);
        zero.virtual_bytes = 0;
        assert!(crate::disk::ensure_resizable(&zero, 256 * GIB, &tr).is_err());
        // A non-growing target is refused even when parse was bypassed.
        assert!(crate::disk::ensure_resizable(&info("qcow2", None, 0), 128 * GIB, &tr).is_err());
        assert!(crate::disk::ensure_resizable(&info("qcow2", None, 0), 64 * GIB, &tr).is_err());
    }

    #[test]
    fn guest_expand_commands_are_posix_and_expand_the_container() {
        for command in [
            crate::disk::GUEST_APFS_EXPAND_COMMAND,
            crate::disk::GUEST_APFS_EXPAND_COMMAND_RECOVERY,
        ] {
            assert!(!command.contains("[["), "bashism in: {command}");
            assert!(
                command.contains("diskutil info /"),
                "missing container lookup: {command}"
            );
            assert!(
                command.contains("resizeContainer \"$S\" 0"),
                "missing full-size container resize: {command}"
            );
            assert!(
                command.contains("df -h /"),
                "missing self-check output: {command}"
            );
        }
        assert!(crate::disk::GUEST_APFS_EXPAND_COMMAND.contains("sudo diskutil repairDisk"));
        assert!(
            !crate::disk::GUEST_APFS_EXPAND_COMMAND_RECOVERY.contains("sudo"),
            "Recovery runs as root; sudo must not be in the recovery variant"
        );
    }

    fn marker(old: u64, new: u64, state: &str) -> crate::disk::PendingResize {
        crate::disk::PendingResize {
            old_virtual_bytes: old,
            new_virtual_bytes: new,
            state: state.to_owned(),
            created_unix: 1_700_000_000,
        }
    }

    #[test]
    fn pending_resize_marker_round_trips_and_clears() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        assert_eq!(crate::disk::read_pending_resize(&disk), None);

        let prepared = marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_PREPARED);
        crate::disk::write_pending_resize(&disk, &prepared).expect("write prepared");
        let path = directory.path().join("disk-resize.json");
        let raw = std::fs::read_to_string(&path).expect("marker file");
        let parsed: crate::disk::PendingResize = serde_json::from_str(&raw).expect("marker json");
        assert_eq!(parsed, prepared);
        assert_eq!(crate::disk::read_pending_resize(&disk), Some(prepared));

        let done = marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_HOST_DONE);
        crate::disk::write_pending_resize(&disk, &done).expect("write host_done");
        assert_eq!(crate::disk::read_pending_resize(&disk), Some(done));

        crate::disk::clear_pending_resize(&disk);
        assert_eq!(crate::disk::read_pending_resize(&disk), None);
        assert!(!path.exists());
    }

    #[test]
    fn pending_resize_goes_stale_below_the_old_size_and_promotes_at_target() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");

        // Rolled back below the pre-resize size: the marker clears itself.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_HOST_DONE),
        )
        .expect("write");
        assert_eq!(
            crate::disk::pending_resize_for_virtual(&disk, 64 * GIB),
            None,
            "virtual < old is a stale marker"
        );
        assert_eq!(crate::disk::read_pending_resize(&disk), None);

        // Exactly at the old size (restore to the pre-resize snapshot) or at
        // the new size (host resize done): the marker still applies.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_HOST_DONE),
        )
        .expect("write");
        assert!(
            crate::disk::pending_resize_for_virtual(&disk, 128 * GIB).is_some(),
            "virtual == old is not stale"
        );
        assert!(crate::disk::pending_resize_for_virtual(&disk, 256 * GIB).is_some());

        // A prepared marker at the target size means the process died after
        // qemu-img resize but before the host_done update: promote it.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_PREPARED),
        )
        .expect("write");
        let promoted =
            crate::disk::pending_resize_for_virtual(&disk, 256 * GIB).expect("promoted marker");
        assert_eq!(promoted.state, crate::disk::RESIZE_STATE_HOST_DONE);
        assert_eq!(
            crate::disk::read_pending_resize(&disk),
            Some(promoted),
            "promotion must be persisted"
        );

        // A prepared marker still at the old size (resize never ran) stays
        // prepared: no guest expansion is pending yet.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_PREPARED),
        )
        .expect("write");
        let pending =
            crate::disk::pending_resize_for_virtual(&disk, 128 * GIB).expect("prepared marker");
        assert_eq!(pending.state, crate::disk::RESIZE_STATE_PREPARED);
    }

    #[test]
    fn corrupt_pending_resize_marker_reads_as_none() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        std::fs::write(directory.path().join("disk-resize.json"), b"not json").expect("corrupt");
        assert_eq!(crate::disk::read_pending_resize(&disk), None);
        assert_eq!(
            crate::disk::pending_resize_for_virtual(&disk, 128 * GIB),
            None
        );
    }

    /// Writes a fake `qemu-img`: `info` reports 128 GiB until `resize` stores
    /// `resized_virtual` in a `<disk>.resize-size` sidecar, and every call is
    /// appended to `argv.log` beside the shim.
    #[cfg(windows)]
    fn write_qemu_img_shim(dir: &Path, resized_virtual: u64) -> std::path::PathBuf {
        let shim = dir.join("qemu-img.cmd");
        let body = format!(
            "@echo off\r\necho %*>>\"%~dp0argv.log\"\r\nif \"%1\"==\"resize\" goto resize\r\nset V=137438953472\r\nif exist \"%4.resize-size\" set /p V=<%4.resize-size\r\necho {{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":%V%,\"snapshots\":[]}}\r\nexit /b 0\r\n:resize\r\necho {resized_virtual}>\"%2.resize-size\"\r\necho resized\r\nexit /b 0\r\n"
        );
        std::fs::write(&shim, body).expect("shim");
        shim
    }

    #[cfg(unix)]
    fn write_qemu_img_shim(dir: &Path, resized_virtual: u64) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let shim = dir.join("qemu-img");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/argv.log\"\nif [ \"$1\" = \"resize\" ]; then printf '%s' \"{resized_virtual}\" > \"$2.resize-size\"; echo resized; exit 0; fi\nV=137438953472\nif [ -f \"$4.resize-size\" ]; then V=$(cat \"$4.resize-size\"); fi\nprintf '{{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":%s,\"snapshots\":[]}}\\n' \"$V\"\n"
        );
        std::fs::write(&shim, body).expect("shim");
        let mut permissions = std::fs::metadata(&shim).expect("shim meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&shim, permissions).expect("shim mode");
        shim
    }

    #[test]
    fn resize_disk_grows_the_image_and_marks_host_done() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        let img = write_qemu_img_shim(directory.path(), 256 * GIB);

        let result = crate::disk::resize_disk(&img, &disk, "256G", crate::i18n::Locale::ENGLISH)
            .expect("resize through the shim");
        assert_eq!(result.path, disk);
        assert_eq!(result.old_virtual_bytes, 128 * GIB);
        assert_eq!(result.new_virtual_bytes, 256 * GIB);
        assert_eq!(
            result.guest_expand_cmd,
            crate::disk::GUEST_APFS_EXPAND_COMMAND
        );

        let marker = crate::disk::read_pending_resize(&disk).expect("marker after resize");
        assert_eq!(marker.old_virtual_bytes, 128 * GIB);
        assert_eq!(marker.new_virtual_bytes, 256 * GIB);
        assert_eq!(marker.state, crate::disk::RESIZE_STATE_HOST_DONE);

        let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
        let argv_plain = argv.replace('"', "");
        assert!(
            argv_plain.contains(&format!("resize {}", disk.to_string_lossy())),
            "resize must be invoked on the disk path: {argv}"
        );
        assert!(argv.contains("256G"), "resize arg missing: {argv}");
    }

    #[test]
    fn resize_disk_verify_mismatch_keeps_the_prepared_marker() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        // The shim reports a different size than the target after resizing.
        let img = write_qemu_img_shim(directory.path(), 999);

        let error = crate::disk::resize_disk(&img, &disk, "256G", crate::i18n::Locale::ENGLISH)
            .expect_err("mismatched re-info must fail verification");
        assert!(
            error.to_string().contains("256.0 GiB"),
            "verify error names the expected size: {error}"
        );
        let marker = crate::disk::read_pending_resize(&disk).expect("marker stays");
        assert_eq!(marker.state, crate::disk::RESIZE_STATE_PREPARED);
        assert_eq!(marker.new_virtual_bytes, 256 * GIB);
    }

    /// Writes a fake `qemu-img` for import: `info` always reports a 128 GiB
    /// vmdk, `convert` writes progress and creates its destination (the
    /// last argument), `check` passes; every call lands in `argv.log`.
    #[cfg(windows)]
    fn write_import_img_shim(dir: &Path) -> std::path::PathBuf {
        let shim = dir.join("qemu-img.cmd");
        let body = "@echo off\r\necho %*>>\"%~dp0argv.log\"\r\nif \"%1\"==\"convert\" goto convert\r\nif \"%1\"==\"check\" exit /b 0\r\necho {\"format\":\"vmdk\",\"actual-size\":1024,\"virtual-size\":137438953472}\r\nexit /b 0\r\n:convert\r\nfor %%a in (%*) do set \"DST=%%a\"\r\necho (512/1024) 50.00%%\r\necho x>\"%DST%\"\r\nexit /b 0\r\n";
        std::fs::write(&shim, body).expect("shim");
        shim
    }

    #[cfg(unix)]
    fn write_import_img_shim(dir: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let shim = dir.join("qemu-img");
        let body = "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/argv.log\"\nif [ \"$1\" = \"convert\" ]; then echo \"(512/1024) 50.00%\"; for last; do :; done; printf 'x' > \"$last\"; exit 0; fi\nif [ \"$1\" = \"check\" ]; then exit 0; fi\nprintf '{\"format\":\"vmdk\",\"actual-size\":1024,\"virtual-size\":137438953472}\\n'\n";
        std::fs::write(&shim, body).expect("shim");
        let mut permissions = std::fs::metadata(&shim).expect("shim meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&shim, permissions).expect("shim mode");
        shim
    }

    #[test]
    fn import_disk_converts_beside_the_destination_then_renames() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        let directory = tempfile::tempdir().expect("temp dir");
        let src = directory.path().join("old-disk.vmdk");
        std::fs::write(&src, b"vmdk").expect("src");
        let dst_dir = directory.path().join("vms").join("newvm");
        std::fs::create_dir_all(&dst_dir).expect("dst dir");
        let img = write_import_img_shim(directory.path());
        let progress = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        let dst = crate::disk::import_disk(
            &img,
            &src,
            &dst_dir,
            &progress,
            &cancel,
            crate::i18n::Locale::ENGLISH,
        )
        .expect("import through the shim");
        assert_eq!(dst, dst_dir.join("disk.qcow2"));
        assert!(dst.exists(), "the renamed disk is in place");
        assert!(
            !dst_dir.join("disk.qcow2.import.part").exists(),
            "no staging file survives a successful import"
        );
        assert_eq!(progress.load(std::sync::atomic::Ordering::Relaxed), 1000);

        let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
        assert!(
            argv.contains("convert -p -f vmdk -O qcow2"),
            "convert must name the detected format: {argv}"
        );
        assert!(
            argv.contains("compat=1.1,cluster_size=65536"),
            "vmdk imports use the default options: {argv}"
        );
        assert!(argv.contains("check -q"), "the import is checked: {argv}");
    }

    /// Writes a fake `qemu-img` for compaction: `info` reports a 128 GiB
    /// qcow2 (no backing, no snapshots, source options), `convert` writes
    /// progress and stamps its destination (the last argument) with
    /// `compacted` unless `fail_convert`, `check` passes; every call lands
    /// in `argv.log`. Adapted from [`write_import_img_shim`] for the
    /// qcow2→qcow2 compact happy path plus the failing convert.
    #[cfg(windows)]
    fn write_compact_img_shim(dir: &Path, fail_convert: bool) -> std::path::PathBuf {
        let shim = dir.join("qemu-img.cmd");
        let fail_line = if fail_convert {
            "echo convert boom 1>&2\r\nexit /b 1"
        } else {
            "echo compacted>\"%DST%\"\r\nexit /b 0"
        };
        let body = format!(
            "@echo off\r\necho %*>>\"%~dp0argv.log\"\r\nif \"%1\"==\"convert\" goto convert\r\nif \"%1\"==\"check\" exit /b 0\r\necho {{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":137438953472,\"cluster-size\":65536,\"format-specific\":{{\"data\":{{\"compat\":\"1.1\",\"lazy-refcounts\":false,\"extended-l2\":false,\"refcount-bits\":16,\"compression-type\":\"zlib\"}}}},\"snapshots\":[]}}\r\nexit /b 0\r\n:convert\r\nfor %%a in (%*) do set \"DST=%%a\"\r\necho (512/1024) 50.00%%\r\n{fail_line}\r\n"
        );
        std::fs::write(&shim, body).expect("shim");
        shim
    }

    #[cfg(unix)]
    fn write_compact_img_shim(dir: &Path, fail_convert: bool) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let shim = dir.join("qemu-img");
        let fail_line = if fail_convert {
            "echo \"convert boom\" >&2; exit 1"
        } else {
            "printf 'compacted' > \"$last\"; exit 0"
        };
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/argv.log\"\nif [ \"$1\" = \"convert\" ]; then echo \"(512/1024) 50.00%\"; for last; do :; done; {fail_line}; fi\nif [ \"$1\" = \"check\" ]; then exit 0; fi\nprintf '{{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":137438953472,\"cluster-size\":65536,\"format-specific\":{{\"data\":{{\"compat\":\"1.1\",\"lazy-refcounts\":false,\"extended-l2\":false,\"refcount-bits\":16,\"compression-type\":\"zlib\"}}}},\"snapshots\":[]}}\\n'\n"
        );
        std::fs::write(&shim, body).expect("shim");
        let mut permissions = std::fs::metadata(&shim).expect("shim meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&shim, permissions).expect("shim mode");
        shim
    }

    #[test]
    fn compact_disk_rewrites_through_the_tmp_image_and_removes_the_backup() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let directory = tempfile::tempdir().expect("temp dir");
        let vm_dir = directory.path().join("vms").join("testvm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let disk = vm_dir.join("disk.qcow2");
        std::fs::write(&disk, b"original-bytes").expect("disk");
        let img = write_compact_img_shim(directory.path(), false);
        let progress = AtomicU64::new(0);

        let result =
            crate::disk::compact_disk(&img, &disk, &progress, crate::i18n::Locale::ENGLISH)
                .expect("compact through the shim");
        assert_eq!(result.before_bytes, 1024);
        assert!(
            std::fs::read(&disk)
                .expect("compacted disk")
                .starts_with(b"compacted"),
            "the rewritten tmp image replaces the original"
        );
        assert_eq!(progress.load(Ordering::Relaxed), 1000);
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.tmp").exists(),
            "no tmp image survives a successful compact"
        );
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.bak").exists(),
            "no backup survives a successful compact"
        );

        let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
        assert!(
            argv.contains("convert -p -f qcow2 -O qcow2"),
            "convert must name qcow2 to qcow2: {argv}"
        );
        assert!(
            argv.contains("compat=1.1,cluster_size=65536"),
            "source options ride along: {argv}"
        );
        assert!(argv.contains("check -q"), "the image is checked: {argv}");
    }

    #[test]
    fn compact_disk_failing_convert_keeps_the_original_and_cleans_the_tmp() {
        use std::sync::atomic::AtomicU64;
        let directory = tempfile::tempdir().expect("temp dir");
        let vm_dir = directory.path().join("vms").join("testvm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let disk = vm_dir.join("disk.qcow2");
        std::fs::write(&disk, b"original-bytes").expect("disk");
        let img = write_compact_img_shim(directory.path(), true);
        let progress = AtomicU64::new(0);

        let error = crate::disk::compact_disk(&img, &disk, &progress, crate::i18n::Locale::ENGLISH)
            .expect_err("a failing convert must fail the compact");
        assert!(
            error.to_string().contains("convert boom"),
            "convert stderr rides along: {error}"
        );
        assert_eq!(
            std::fs::read(&disk).expect("original disk"),
            b"original-bytes",
            "the original disk is untouched after a failed convert"
        );
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.tmp").exists(),
            "no tmp image survives a failed compact"
        );
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.bak").exists(),
            "no backup is taken after a failed convert"
        );
    }

    #[test]
    fn import_disk_cancel_leaves_no_disk_behind() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        let directory = tempfile::tempdir().expect("temp dir");
        let src = directory.path().join("old-disk.vmdk");
        std::fs::write(&src, b"vmdk").expect("src");
        let dst_dir = directory.path().join("vms").join("newvm");
        std::fs::create_dir_all(&dst_dir).expect("dst dir");
        let img = write_import_img_shim(directory.path());
        let progress = AtomicU64::new(0);
        let cancel = AtomicBool::new(true);

        let error = crate::disk::import_disk(
            &img,
            &src,
            &dst_dir,
            &progress,
            &cancel,
            crate::i18n::Locale::ENGLISH,
        )
        .expect_err("a cancelled import must fail");
        assert!(
            error.to_string().contains("cancelled"),
            "cancel wording: {error}"
        );
        assert!(!dst_dir.join("disk.qcow2").exists(), "no disk after cancel");
        assert!(
            !dst_dir.join("disk.qcow2.import.part").exists(),
            "no staging file after cancel"
        );
    }
}
