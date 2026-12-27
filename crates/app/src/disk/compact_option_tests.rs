//! Compressed compaction tests split out of `disk/tests.rs` to stay within
//! the per-file line budget.

use crate::disk::build_compact_args;
use crate::qimg::{Qcow2CreateOptions, Qcow2Info};
use std::path::Path;

fn info() -> Qcow2Info {
    Qcow2Info {
        format: String::from("qcow2"),
        actual_bytes: 10 * 1024 * 1024 * 1024,
        virtual_bytes: 128 * 1024 * 1024 * 1024,
        backing_file: None,
        snapshots: Vec::new(),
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
fn compact_args_compress_adds_dash_c_and_replaces_zlib_with_zstd() {
    use crate::qimg::{resolve_compression, resolve_extended_l2};
    let source = info().options;
    let plain = build_compact_args(Path::new("disk.qcow2"), Path::new("out.qcow2"), &source);
    assert!(plain.iter().all(|arg| arg != "-c"), "{plain:?}");
    assert!(
        plain
            .iter()
            .any(|arg| arg.contains("compression_type=zlib"))
    );

    let compressed_options = resolve_compression(&source, true);
    let compressed = crate::disk::build_compact_convert_args(
        Path::new("disk.qcow2"),
        Path::new("out.qcow2"),
        &compressed_options,
        true,
    );
    assert_eq!(
        &compressed[..7],
        ["convert", "-p", "-f", "qcow2", "-O", "qcow2", "-c"],
        "{compressed:?}"
    );
    let option_string = compressed
        .iter()
        .find(|arg| arg.contains("compression_type="))
        .expect("option string");
    assert!(
        option_string.contains("compression_type=zstd"),
        "{option_string}"
    );
    assert!(!option_string.contains("zlib"), "{option_string}");
    assert_eq!(
        option_string.matches("compression_type=").count(),
        1,
        "{option_string}"
    );

    // Combining extended L2 with compression keeps both resolved options.
    let combined = resolve_compression(&resolve_extended_l2(&source, true), true);
    let option_string = combined.option_string();
    assert!(option_string.contains("extended_l2=on"), "{option_string}");
    assert!(
        option_string.contains("compression_type=zstd"),
        "{option_string}"
    );

    // A v2 source is upgraded so zstd is actually emitted, never dropped.
    let mut v2 = source.clone();
    v2.compat = String::from("0.10");
    v2.cluster_size = 0;
    let upgraded = resolve_compression(&v2, true);
    let option_string = upgraded.option_string();
    assert!(
        option_string.starts_with("compat=1.1,cluster_size=65536"),
        "{option_string}"
    );
    assert!(
        option_string.contains("compression_type=zstd"),
        "{option_string}"
    );
    assert_eq!(resolve_compression(&source, false), source);
}

#[test]
fn compact_disk_compress_rewrites_through_the_shim_with_zstd() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let directory = tempfile::tempdir().expect("temp dir");
    let vm_dir = directory.path().join("vms").join("testvm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let disk = vm_dir.join("disk.qcow2");
    std::fs::write(&disk, b"original-bytes").expect("disk");
    let img = super::tests::write_compact_img_shim(directory.path(), false);
    let progress = AtomicU64::new(0);

    let result = crate::disk::compact_disk_with_options_in(
        directory.path(),
        &img,
        &disk,
        &progress,
        crate::disk::CompactOptions {
            extended_l2: false,
            compress: true,
        },
        crate::i18n::Locale::ENGLISH,
    )
    .expect("compressed compact through the shim");
    assert!(result.compressed);
    assert!(!result.extended_l2_enabled);
    assert_eq!(progress.load(Ordering::Relaxed), 1000);
    let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
    assert!(
        argv.contains("convert -p -f qcow2 -O qcow2 -c"),
        "compress must add -c after -O qcow2: {argv}"
    );
    assert!(argv.contains("compression_type=zstd"), "{argv}");
    assert!(!argv.contains("compression_type=zlib"), "{argv}");
    assert!(
        argv.contains("check -q"),
        "the compressed image is checked: {argv}"
    );
}

#[test]
fn compact_disk_compress_still_refuses_low_space_before_converting() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let directory = tempfile::tempdir().expect("temp dir");
    let vm_dir = directory.path().join("vms").join("testvm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let disk = vm_dir.join("disk.qcow2");
    std::fs::write(&disk, b"original-bytes").expect("disk");
    let img = super::tests::write_compact_img_shim(directory.path(), false);
    let progress = AtomicU64::new(0);

    let error = crate::disk::compact_disk_with_options_and_free_in(
        directory.path(),
        &img,
        &disk,
        &progress,
        crate::disk::CompactOptions {
            extended_l2: false,
            compress: true,
        },
        crate::i18n::Locale::ENGLISH,
        Some(1024),
    )
    .expect_err("low free space must refuse compressed compaction too");
    assert!(
        error.to_string().contains("not enough free space"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&disk).expect("original disk"),
        b"original-bytes"
    );
    let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
    assert!(!argv.contains("convert"), "no convert may start: {argv}");
    assert_eq!(progress.load(Ordering::Relaxed), 0);
}
