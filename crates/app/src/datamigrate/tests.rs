//! Migration tests over fake portable roots (tempfile + testkit
//! fixtures, in the shape of the `vm_delete` tests). Host probes are
//! injected through [`MigrationProbes`], so the running gate, the
//! space gate and the filesystem probes never touch the real host.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use reims_core::prelude::{DiskBus, DiskCache, GraphicsMode, VmConfig, load_json, load_toml};
use reims_core::prelude::{EngineManifest, Settings};

use super::plan::{FsVerdict, classify_fs, long_path_warning};
use super::repair::{repair_paths_at, rewrite_path_prefix};
use super::{MARKER_FILE, MigrateOptions, MigrationError, MigrationProbes};

pub(super) const VM: &str = "vm1";
const ENGINE: &str = reims_testkit::ENGINE_ID;

/// Runs a migration with injected liveness/free-space probes.
pub(super) fn run(
    src: &Path,
    dst: &Path,
    opts: &MigrateOptions,
    alive: &dyn Fn(u32) -> bool,
    free: Option<u64>,
) -> Result<super::MigrationReport, MigrationError> {
    let probes = MigrationProbes {
        qemu_alive: alive,
        free_bytes: &move |_| free,
        fs_name: &|_| None,
        is_linux: cfg!(target_os = "linux"),
    };
    super::migrate_data_sync_with_probes(
        src,
        dst,
        opts,
        &|_, _| {},
        &AtomicBool::new(false),
        &probes,
    )
}

/// Writes `contents` at `path`, creating parent folders.
pub(super) fn write_file(path: &Path, contents: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("fixture dir");
    }
    std::fs::write(path, contents).expect("fixture file");
}

/// The `reims-ctl` registration text for `src` (correct prefix, slash
/// spelling), as the tool itself would have written it.
fn ctl_vm_toml(src: &Path) -> String {
    let root = src.display().to_string().replace('\\', "/");
    format!(
        "disk = '{root}/vms/{VM}/disk.qcow2'\n\
         opencore = '{root}/vms/{VM}/OpenCore.qcow2'\n\
         installer = '{root}/vms/{VM}/installer.img'\n\
         extra_args = [\"-L\", \"{root}/engines/{ENGINE}/share/qemu\"]\n\
         resolution = \"1920x1080\"\n"
    )
}

/// A fake but complete portable root under `base/srcdata`. Returns the
/// root and the relative paths of every file created, in creation
/// order, for byte-for-byte assertions.
pub(super) fn fake_root(base: &Path) -> (PathBuf, Vec<PathBuf>) {
    let src = base.join("srcdata");
    let mut files: Vec<PathBuf> = Vec::new();
    let mut put = |rel: &str, contents: &[u8]| {
        write_file(&src.join(rel), contents);
        files.push(PathBuf::from(rel));
    };
    put("settings.toml", reims_testkit::settings_toml().as_bytes());
    put("ui_settings.toml", b"theme = \"dark\"\n");
    put("setup_done.flag", b"");
    put("reims-studio", b"REIMS-EXE");
    put(
        &format!("engines/{ENGINE}/manifest.json"),
        reims_testkit::manifest_json().as_bytes(),
    );
    // The bundle's QEMU binary carries the host OS's file name (`.exe`
    // on Windows) — ask the engine-mgr tool table instead of
    // hardcoding the Windows spelling into a fixture that also runs
    // on Linux.
    put(
        &format!(
            "engines/{ENGINE}/bin/{}",
            reims_engine_mgr::Tool::Qemu.file_name_for(matches!(
                reims_core::prelude::HostOs::current(),
                reims_core::prelude::HostOs::Windows
            ))
        ),
        b"qemu",
    );
    put(&format!("engines/{ENGINE}/share/qemu/bios.bin"), b"bios");
    let vm_toml = toml::to_string(&VmConfig::new(VM)).expect("vm.toml fixture");
    put(&format!("vms/{VM}/vm.toml"), vm_toml.as_bytes());
    put(&format!("vms/{VM}/disk.qcow2"), b"disk-bytes");
    put(&format!("vms/{VM}/OpenCore.qcow2"), b"opencore");
    put(&format!("vms/{VM}/installer.img"), b"installer");
    put(&format!("vms/{VM}/OVMF_VARS.fd"), b"ovmf-vars-vm");
    put(&format!("vms/{VM}/OVMF_CODE.fd"), b"ovmf-code");
    put(
        &format!("vms/{VM}/engine.id"),
        format!("{ENGINE}\n").as_bytes(),
    );
    put(
        &format!("reims-ctl/vms/{VM}/vm.toml"),
        ctl_vm_toml(&src).as_bytes(),
    );
    put(
        &format!("reims-ctl/vms/{VM}/OVMF_VARS.fd"),
        b"ovmf-vars-ctl",
    );
    put("cache/engine.tar.zst", b"cache-bytes");
    put("cache/notes.txt", b"notes");
    put("installers/installer.iso", b"iso");
    put("share/sharefile.txt", b"share");
    put("reports/report.txt", b"report");
    (src, files)
}

/// Byte-for-byte equality of every created file at the destination,
/// except the generated files the repair step rewrites in place
/// (ctl registrations and suspend metadata): those are asserted by
/// their repair tests instead.
fn assert_copied(src: &Path, dst: &Path, files: &[PathBuf]) {
    for rel in files {
        let name = rel.file_name().and_then(|name| name.to_str());
        let repaired_in_place = name == Some("suspend.json")
            || (name == Some("vm.toml") && rel.starts_with("reims-ctl"));
        if repaired_in_place {
            assert!(dst.join(rel).is_file(), "{}", rel.display());
            continue;
        }
        let expected = std::fs::read(src.join(rel)).expect("source file");
        let actual = std::fs::read(dst.join(rel)).expect("destination file");
        assert_eq!(actual, expected, "{}", rel.display());
    }
}

/// The sealing fingerprint over `media` for the suspend fixtures,
/// recomputed with the production formula (eight semantic fields,
/// `|`-joined).
pub(super) fn expected_hash(vm: &str, media: &[String]) -> String {
    let fingerprint = format!(
        "{vm}|8192|4|1920x1080|Reims|Nvme|{ENGINE}|def456|{}",
        media.join(",")
    );
    reims_engine_mgr::sha256_bytes(fingerprint.as_bytes())
}

/// A `SuspendInfo` fixture for `vm` with `media`, hashed the way
/// sealing would hash it.
fn suspend_info(vm: &str, media: Vec<String>, vmstate_size: u64) -> crate::suspend::SuspendInfo {
    crate::suspend::SuspendInfo {
        schema_version: 1,
        vm_name: vm.to_owned(),
        ram_mib: 8192,
        vcpus: 4,
        resolution: String::from("1920x1080"),
        graphics: String::from("Reims"),
        disk_bus: String::from("Nvme"),
        config_hash: expected_hash(vm, &media),
        engine_id: String::from(ENGINE),
        qemu_revision: String::from("def456"),
        media,
        created_at_unix: 1_700_000_000,
        vmstate_size,
        display_profile: None,
    }
}

/// Seals a suspend pair for `VM` under `src` (state bytes + metadata
/// naming `media`).
pub(super) fn add_suspended(src: &Path, media: Vec<String>) {
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(src, VM);
    let state = b"vmstate-bytes";
    write_file(&ctl_dir.join(crate::suspend::STATE_FILE), state);
    let info = suspend_info(VM, media, u64::try_from(state.len()).unwrap_or(0));
    let raw = serde_json::to_vec_pretty(&info).expect("suspend fixture");
    write_file(&ctl_dir.join(crate::suspend::META_FILE), raw);
}

/// Slash-spelled display path, the way stored media strings read.
pub(super) fn slash(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[test]
fn happy_path_copies_the_whole_root_and_commits() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, files) = fake_root(directory.path());
    let dst = directory.path().join("dstdata");

    let report = super::migrate_data_sync(
        &src,
        &dst,
        &MigrateOptions::default(),
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .expect("migration");

    assert_eq!(
        report.copied_files,
        u64::try_from(files.len()).unwrap_or(0),
        "every fixture file copied exactly once"
    );
    assert!(report.copied_bytes > 0);
    assert!(!report.old_root_cleaned, "delete_old was not asked for");
    assert_copied(&src, &dst, &files);
    assert!(!dst.join(MARKER_FILE).exists(), "marker removed at commit");

    // Root configs load and validate at the destination.
    load_toml::<Settings>(&dst.join("settings.toml")).expect("settings validate");
    load_toml::<VmConfig>(&dst.join(format!("vms/{VM}/vm.toml"))).expect("vm.toml validates");
    load_json::<EngineManifest>(&dst.join(format!("engines/{ENGINE}/manifest.json")))
        .expect("manifest validates");

    // The source is untouched without delete_old.
    assert!(src.join("settings.toml").is_file());
    assert!(src.join(format!("vms/{VM}/disk.qcow2")).is_file());
}

#[test]
fn ctl_registration_is_repaired_across_separators_and_case() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    // The same old prefix spelled three ways: upper-case backslashes
    // (disk), lower-case slashes (opencore, -L share), mixed (installer).
    // Case variants are aliases of the same folder only where paths
    // are case-insensitive (Windows): on a case-sensitive host an
    // upper- or lower-cased spelling names a different, nonexistent
    // path, and the repair must not rewrite it — the separator
    // variants there keep the exact register instead. The installer
    // line keeps the display spelling on every host.
    let exact_slash = slash(&src);
    let (disk_prefix, slash_prefix) = if cfg!(windows) {
        (
            exact_slash.to_uppercase().replace('/', "\\"),
            exact_slash.to_lowercase(),
        )
    } else {
        (exact_slash.replace('/', "\\"), exact_slash.clone())
    };
    let mixed = src.display().to_string();
    let nasty = format!(
        "disk = '{disk_prefix}\\vms\\{VM}\\disk.qcow2'\n\
         opencore = \"{slash_prefix}/vms/{VM}/OpenCore.qcow2\"\n\
         installer = '{mixed}/vms/{VM}/installer.img'\n\
         extra_args = [\"-L\", \"{slash_prefix}/engines/{ENGINE}/share/qemu\"]\n\
         resolution = \"1920x1080\"\n"
    );
    let ctl_toml = crate::actions::ctl::ctl_vm_dir(&src, VM).join("vm.toml");
    write_file(&ctl_toml, nasty.as_bytes());
    let dst = directory.path().join("dstdata");

    let report = run(&src, &dst, &MigrateOptions::default(), &|_| false, None).expect("migration");

    let text = std::fs::read_to_string(crate::actions::ctl::ctl_vm_dir(&dst, VM).join("vm.toml"))
        .expect("dst ctl vm.toml");
    let text_lower = text.replace('\\', "/").to_lowercase();
    let old_prefix = slash(&src).to_lowercase();
    assert!(
        !text_lower.contains(&old_prefix),
        "old prefix survives nowhere: {text}"
    );
    // The repair writes the destination root in its canonical
    // spelling; the temp-dir spelling supplied here can differ from
    // it only by an 8.3 alias on CI, so either spelling of the same
    // folder proves the new prefix landed.
    let canonical_dst = reims_platform::paths::normalize_existing_ancestor(&dst);
    assert!(
        text_lower.contains(&slash(&canonical_dst).to_lowercase())
            || text_lower.contains(&slash(&dst).to_lowercase()),
        "new prefix present: {text}"
    );

    // The real staleness check now judges the registration fresh.
    // It is judged under the canonical destination spelling — the
    // one the repair wrote — not the temp-dir spelling above.
    let expected_disk = slash(&canonical_dst.join(format!("vms/{VM}/disk.qcow2")));
    let expectation = crate::actions::ctl::RegistrationExpectation {
        installer_attached: true,
        forwards: &[],
        graphics: GraphicsMode::Reims,
        expected_resolution: "1920x1080",
        expected_displays: 1,
        vcpus: 4,
        ram_mib: 8192,
        audio: true,
        gpu_select: "",
        disk_controller: DiskBus::Nvme,
        disk_cache: DiskCache::Default,
        expected_disk: &expected_disk,
        usb_devices: &[],
        network_mode: reims_core::contracts::NetworkMode::Nat,
        network_mgmt_mac: None,
        network_fragments: "",
    };
    assert!(
        !crate::actions::ctl::ctl_registration_stale(&canonical_dst, VM, ENGINE, &expectation),
        "registration still stale after repair: {text}"
    );

    // The ctl copy of the firmware variables rode along untouched.
    assert_eq!(
        std::fs::read(crate::actions::ctl::ctl_vm_dir(&dst, VM).join("OVMF_VARS.fd"))
            .expect("ctl OVMF_VARS"),
        b"ovmf-vars-ctl"
    );
    assert!(
        report
            .repaired_ctl
            .iter()
            .any(|path| path.contains("vm.toml")),
        "repair reported: {:?}",
        report.repaired_ctl
    );
}

#[test]
fn suspended_vm_media_and_hash_are_rewritten() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    let old_media = slash(&src.join(format!("vms/{VM}/disk.qcow2")));
    add_suspended(&src, vec![old_media]);
    let dst = directory.path().join("dstdata");

    let report = run(&src, &dst, &MigrateOptions::default(), &|_| false, None).expect("migration");

    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&dst, VM);
    let info: crate::suspend::SuspendInfo = serde_json::from_slice(
        &std::fs::read(ctl_dir.join(crate::suspend::META_FILE)).expect("meta"),
    )
    .expect("repaired suspend metadata parses");
    // The rewritten medium carries the destination root's canonical
    // spelling; compare normalized forms so an 8.3 alias in the
    // temp-dir spelling supplied here cannot fail the equality.
    let expected_media = dst.join(format!("vms/{VM}/disk.qcow2"));
    assert_eq!(info.media.len(), 1, "{:?}", info.media);
    assert_eq!(
        reims_platform::paths::normalize_existing_ancestor(Path::new(&info.media[0])),
        reims_platform::paths::normalize_existing_ancestor(&expected_media),
        "media rewritten under the destination: {:?}",
        info.media
    );
    assert_eq!(info.config_hash, expected_hash(VM, &info.media));
    assert_eq!(info.vmstate_size, 13);
    assert_eq!(
        std::fs::read(ctl_dir.join(crate::suspend::STATE_FILE)).expect("state"),
        b"vmstate-bytes"
    );
    assert!(
        report
            .repaired_suspend
            .iter()
            .any(|path| path.contains(crate::suspend::META_FILE)),
        "suspend repair reported: {:?}",
        report.repaired_suspend
    );
}

/// Stored paths spelled through a link alias of the source root —
/// the local stand-in for the 8.3 short-name spelling a CI temp dir
/// carries (`RUNNER~1` vs the canonical `runneradmin`): the folder
/// is the same, the string is not, and canonicalization is what
/// proves it. The suspended gate, the ctl repair and the suspend
/// media rewrite must all see through the alias.
#[test]
fn alias_spelled_src_paths_are_repaired() {
    let directory = tempfile::tempdir().expect("temp dir");
    let real_base = directory.path().join("realbase");
    std::fs::create_dir_all(&real_base).expect("real base");
    let (src, _files) = fake_root(&real_base);
    let alias_base = directory.path().join("aliasbase-link");
    if !reims_testkit::make_symlink(&real_base, &alias_base) {
        // Host refused even a directory link (symlink, or the
        // privilege-free junction fallback on Windows): skip.
        return;
    }
    let alias_src = alias_base.join("srcdata");
    let alias_toml = format!(
        "disk = '{}/vms/{VM}/disk.qcow2'\n\
         opencore = '{}/vms/{VM}/OpenCore.qcow2'\n\
         installer = '{}/vms/{VM}/installer.img'\n\
         extra_args = [\"-L\", \"{}/engines/{ENGINE}/share/qemu\"]\n",
        slash(&alias_src),
        slash(&alias_src),
        slash(&alias_src),
        slash(&alias_src),
    );
    let ctl_toml = crate::actions::ctl::ctl_vm_dir(&src, VM).join("vm.toml");
    write_file(&ctl_toml, alias_toml.as_bytes());
    add_suspended(
        &src,
        vec![slash(&alias_src.join(format!("vms/{VM}/disk.qcow2")))],
    );
    let dst = directory.path().join("dstdata");

    let report = run(&src, &dst, &MigrateOptions::default(), &|_| false, None).expect("migration");

    let text = std::fs::read_to_string(crate::actions::ctl::ctl_vm_dir(&dst, VM).join("vm.toml"))
        .expect("dst ctl vm.toml");
    let text_lower = text.replace('\\', "/").to_lowercase();
    assert!(
        !text_lower.contains(&slash(&alias_src).to_lowercase()),
        "alias prefix survives nowhere: {text}"
    );
    let canonical_dst = reims_platform::paths::normalize_existing_ancestor(&dst);
    assert!(
        text_lower.contains(&slash(&canonical_dst).to_lowercase())
            || text_lower.contains(&slash(&dst).to_lowercase()),
        "destination prefix present: {text}"
    );
    assert!(
        report
            .repaired_ctl
            .iter()
            .any(|path| path.contains("vm.toml")),
        "ctl repair reported: {:?}",
        report.repaired_ctl
    );
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&dst, VM);
    let info: crate::suspend::SuspendInfo = serde_json::from_slice(
        &std::fs::read(ctl_dir.join(crate::suspend::META_FILE)).expect("meta"),
    )
    .expect("repaired suspend metadata parses");
    let expected_media = dst.join(format!("vms/{VM}/disk.qcow2"));
    assert_eq!(info.media.len(), 1, "{:?}", info.media);
    assert_eq!(
        reims_platform::paths::normalize_existing_ancestor(Path::new(&info.media[0])),
        reims_platform::paths::normalize_existing_ancestor(&expected_media),
        "media rewritten under the destination: {:?}",
        info.media
    );
    assert_eq!(info.config_hash, expected_hash(VM, &info.media));
    assert!(
        report
            .repaired_suspend
            .iter()
            .any(|path| path.contains(crate::suspend::META_FILE)),
        "suspend repair reported: {:?}",
        report.repaired_suspend
    );
}

#[test]
fn pending_suspend_marker_refuses_the_migration() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    add_suspended(&src, vec![slash(&src.join(format!("vms/{VM}/disk.qcow2")))]);
    write_file(
        &crate::actions::ctl::ctl_vm_dir(&src, VM).join("suspend.pending.json"),
        b"{}",
    );
    let dst = directory.path().join("dstdata");

    let error = run(&src, &dst, &MigrateOptions::default(), &|_| false, None)
        .expect_err("pending marker must refuse");
    assert!(
        matches!(&error, MigrationError::Refused(message) if message.contains(VM)),
        "{error}"
    );
    assert!(!dst.exists(), "nothing written before the gate");
    assert!(src.join(format!("vms/{VM}/disk.qcow2")).is_file());
}

#[test]
fn running_vm_gate_refuses_and_touches_nothing() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    write_file(
        &crate::actions::ctl::ctl_vm_dir(&src, VM).join("qemu.pid"),
        b"424242",
    );
    let dst = directory.path().join("dstdata");

    let error = run(&src, &dst, &MigrateOptions::default(), &|_| true, None)
        .expect_err("running VM must refuse");
    assert!(
        matches!(&error, MigrationError::RunningVms(names) if names == &vec![VM.to_owned()]),
        "{error}"
    );
    assert!(!dst.exists(), "destination untouched");
    assert!(src.join("settings.toml").is_file(), "source untouched");
    assert!(src.join(format!("vms/{VM}/disk.qcow2")).is_file());
}

#[test]
fn destination_and_space_preflight_refusals() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    let opts = MigrateOptions::default();

    // dst == src.
    let error = run(&src, &src, &opts, &|_| false, None).expect_err("dst == src");
    assert!(
        matches!(error, MigrationError::BadDestination(_)),
        "{error}"
    );

    // dst inside src.
    let inside = src.join("nested-dst");
    let error = run(&src, &inside, &opts, &|_| false, None).expect_err("dst inside src");
    assert!(
        matches!(error, MigrationError::BadDestination(_)),
        "{error}"
    );

    // Non-empty dst: a live root already sits there.
    let occupied = directory.path().join("occupied");
    write_file(&occupied.join("settings.toml"), b"");
    let error = run(&src, &occupied, &opts, &|_| false, None).expect_err("occupied dst");
    assert!(
        matches!(error, MigrationError::BadDestination(_)),
        "{error}"
    );

    // No parent: the parent folder does not exist.
    let orphan = directory.path().join("no-such-parent").join("dst");
    let error = run(&src, &orphan, &opts, &|_| false, None).expect_err("missing parent");
    assert!(
        matches!(error, MigrationError::BadDestination(_)),
        "{error}"
    );

    // No space: injected free-space probe reports nothing free.
    let dst = directory.path().join("dstdata");
    let error = run(&src, &dst, &opts, &|_| false, Some(0)).expect_err("no space");
    assert!(
        matches!(&error, MigrationError::NoSpace { needed, available: 0 } if *needed > 0),
        "{error}"
    );
    assert!(!dst.exists(), "space gate fires before any write");
}

#[test]
fn filesystem_classification_table() {
    let blocker = |fs: &str, big: bool, linux: bool| {
        matches!(classify_fs(fs, big, linux), FsVerdict::Blocker(_))
    };
    let ok = |fs: &str, big: bool, linux: bool| classify_fs(fs, big, linux) == FsVerdict::Ok;

    assert!(blocker("FAT32", true, false), "FAT32 + >4GiB file");
    assert!(blocker("fat32", true, true), "label case does not matter");
    assert!(
        blocker("VFAT", true, false),
        "vfat spelling of the FAT family"
    );
    assert!(ok("FAT32", false, false), "FAT32 without a big file passes");
    assert!(blocker("exFAT", false, true), "exFAT on Linux blocks");
    assert!(
        blocker("exfat", true, true),
        "exFAT on Linux blocks with big files too"
    );
    assert!(ok("exFAT", true, false), "exFAT off Linux passes");
    assert!(ok("NTFS", true, false));
    // Windows volume labels (`GetVolumeInformationW` spellings) take
    // the same path as the Linux mount kinds above.
    assert!(ok("ntfs", true, false), "lowercase NTFS");
    assert!(ok("ReFS", true, false), "ReFS carries large files fine");
    assert!(
        blocker("FAT", true, false),
        "bare FAT (FAT12/16 volumes) caps like FAT32"
    );
    assert!(blocker("  FAT32  ", true, false), "padding is trimmed");
    assert!(ok("exFAT", true, false), "Windows exFAT passes");
    assert!(ok("ext4", true, true));
    assert!(ok("unknown", true, true), "an unknown label never blocks");
    assert!(ok("", true, true));
}

#[test]
fn cancel_aborts_with_marker_and_resume_skips_finished_files() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, files) = fake_root(directory.path());
    let dst = directory.path().join("dstdata");
    let cancel = AtomicBool::new(false);
    let calls = Cell::new(0_u64);
    // Cancel during the second file's chunk report: the first file is
    // fully synced with its mtime set, the second is cut short.
    let progress = |_done: u64, _total: u64| {
        calls.set(calls.get() + 1);
        if calls.get() >= 2 {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    };
    let probes = MigrationProbes {
        qemu_alive: &|_| false,
        free_bytes: &|_| None,
        fs_name: &|_| None,
        is_linux: cfg!(target_os = "linux"),
    };
    let error = super::migrate_data_sync_with_probes(
        &src,
        &dst,
        &MigrateOptions::default(),
        &progress,
        &cancel,
        &probes,
    )
    .expect_err("cancel must abort");
    assert!(matches!(error, MigrationError::Cancelled), "{error}");
    assert!(dst.join(MARKER_FILE).is_file(), "marker stays for resume");
    assert_eq!(
        std::fs::read(src.join("settings.toml")).expect("source settings"),
        reims_testkit::settings_toml().into_bytes(),
        "source untouched by the abort"
    );

    // Resume: the finished first file is skipped, the rest completes.
    cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    let report = super::migrate_data_sync_with_probes(
        &src,
        &dst,
        &MigrateOptions::default(),
        &|_, _| {},
        &cancel,
        &probes,
    )
    .expect("resume completes");
    assert_copied(&src, &dst, &files);
    assert!(!dst.join(MARKER_FILE).exists(), "marker removed at commit");
    assert_eq!(
        report.copied_files,
        u64::try_from(files.len()).unwrap_or(0) - 1,
        "exactly the finished first file was resume-skipped"
    );
}

#[test]
fn repair_paths_at_rewrites_only_when_the_target_exists() {
    let directory = tempfile::tempdir().expect("temp dir");
    let old_root = directory.path().join("old-a");
    let root = directory.path().join("new-b");
    write_file(&root.join(format!("vms/{VM}/disk.qcow2")), b"disk");
    write_file(&root.join(format!("vms/{VM}/OpenCore.qcow2")), b"opencore");
    write_file(&root.join(format!("vms/{VM}/installer.img")), b"installer");
    write_file(
        &root.join(format!("engines/{ENGINE}/share/qemu/bios.bin")),
        b"bios",
    );

    let ctl_dir = root.join("reims-ctl").join("vms").join(VM);
    write_file(&ctl_dir.join("vm.toml"), ctl_vm_toml(&old_root).as_bytes());
    let old_media = slash(&old_root.join(format!("vms/{VM}/disk.qcow2")));
    let info = suspend_info(VM, vec![old_media.clone()], 5);
    write_file(&ctl_dir.join(crate::suspend::STATE_FILE), b"state");
    let suspend_raw = serde_json::to_vec_pretty(&info).expect("suspend fixture");
    write_file(&ctl_dir.join(crate::suspend::META_FILE), &suspend_raw);

    // A second VM whose suspend medium has no target under the root.
    let other = "vm2";
    let other_dir = root.join("reims-ctl").join("vms").join(other);
    let missing_media = slash(&old_root.join(format!("vms/{other}/missing.qcow2")));
    let other_info = suspend_info(other, vec![missing_media], 5);
    write_file(&other_dir.join(crate::suspend::STATE_FILE), b"state");
    let other_raw = serde_json::to_vec_pretty(&other_info).expect("suspend fixture");
    write_file(&other_dir.join(crate::suspend::META_FILE), &other_raw);

    let report = repair_paths_at(&root).expect("repair");

    assert!(
        report.repaired_ctl.iter().any(|path| path.contains(VM)),
        "ctl rewritten: {:?}",
        report.repaired_ctl
    );
    assert!(
        report
            .repaired_suspend
            .iter()
            .any(|path| path.contains(VM) && !path.contains(other)),
        "suspend rewritten: {:?}",
        report.repaired_suspend
    );

    let text = std::fs::read_to_string(ctl_dir.join("vm.toml")).expect("repaired ctl");
    assert!(
        text.replace('\\', "/").contains(&slash(&root)),
        "ctl now names the new root: {text}"
    );
    assert!(
        !text
            .replace('\\', "/")
            .to_lowercase()
            .contains(&slash(&old_root).to_lowercase()),
        "old prefix gone: {text}"
    );

    let repaired: crate::suspend::SuspendInfo = serde_json::from_slice(
        &std::fs::read(ctl_dir.join(crate::suspend::META_FILE)).expect("repaired suspend"),
    )
    .expect("repaired suspend parses");
    assert_eq!(
        repaired.media,
        [slash(&root.join(format!("vms/{VM}/disk.qcow2")))]
    );
    assert_eq!(repaired.config_hash, expected_hash(VM, &repaired.media));

    // The unmappable suspend is byte-for-byte unchanged, with a warning.
    assert_eq!(
        std::fs::read(other_dir.join(crate::suspend::META_FILE)).expect("other suspend"),
        other_raw,
        "unmappable suspend untouched"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains(other)),
        "warning names the vm: {:?}",
        report.warnings
    );

    // Idempotent: a second pass repairs nothing for the first VM again.
    let second = repair_paths_at(&root).expect("second repair");
    assert!(
        !second.repaired_ctl.iter().any(|path| path.contains(VM)),
        "ctl idempotent: {:?}",
        second.repaired_ctl
    );
    assert!(
        !second
            .repaired_suspend
            .iter()
            .any(|path| path.contains(VM) && !path.contains(other)),
        "suspend idempotent: {:?}",
        second.repaired_suspend
    );
}

#[test]
fn symlinked_directories_are_not_followed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let src = directory.path().join("srcdata");
    write_file(
        &src.join("settings.toml"),
        reims_testkit::settings_toml().as_bytes(),
    );
    write_file(&src.join("share/real/file.txt"), b"real-content");
    // Dual-host links through the shared helper: a refused symlink
    // (Windows without Developer Mode/elevation) skips, never fails.
    let dir_linked =
        reims_testkit::make_symlink(&src.join("share/real"), &src.join("share/linkdir"));
    let file_linked = reims_testkit::make_symlink(
        &src.join("share/real/file.txt"),
        &src.join("share/linkfile.txt"),
    );
    if !dir_linked {
        // Host refused even a directory link (symlink, or the
        // privilege-free junction fallback on Windows): skip
        // silently (test output is not a console surface; the
        // architecture ratchet forbids it).
        return;
    }
    let dst = directory.path().join("dstdata");

    let report = run(&src, &dst, &MigrateOptions::default(), &|_| false, None).expect("migration");

    // The symlink *file* copied as a regular file with the target's
    // bytes — only when the host let us create one (a refused file
    // symlink never blocks the directory assertions below).
    if file_linked {
        assert_eq!(
            std::fs::read(dst.join("share/linkfile.txt")).expect("linked file copied"),
            b"real-content"
        );
    }
    // The symlink *directory* was not followed into the destination.
    assert!(
        !dst.join("share/linkdir/file.txt").exists(),
        "symlinked directory contents must not appear through the link"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("linkdir")),
        "skip is reported: {:?}",
        report.warnings
    );
}

#[test]
fn long_paths_over_259_warn() {
    assert!(long_path_warning(Path::new("short/path")).is_none());
    let long = "a/".repeat(140);
    let warning = long_path_warning(Path::new(&long)).expect("over 259 warns");
    assert!(warning.contains("259"), "{warning}");
    let exact = "b".repeat(259);
    assert!(
        long_path_warning(Path::new(&exact)).is_none(),
        "259 itself passes"
    );
}

#[test]
fn prefix_rewrite_respects_boundaries_and_separators() {
    let old = Path::new("C:/old-root");
    let new = Path::new("D:/new-root");
    // A longer sibling name sharing the prefix text is untouched.
    assert_eq!(
        rewrite_path_prefix("disk = 'C:/old-root2/disk.qcow2'", old, new),
        "disk = 'C:/old-root2/disk.qcow2'"
    );
    // Backslash spelling inside a string rewrites (on Windows the
    // case-insensitive arm is the same code path).
    let rewritten = rewrite_path_prefix(r"disk = 'C:\old-root\vms\vm1\disk.qcow2'", old, new);
    assert!(
        rewritten.contains("new-root") && !rewritten.contains("old-root"),
        "{rewritten}"
    );
}

#[test]
fn skip_cache_drops_only_top_level_archives() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    let dst = directory.path().join("dstdata");
    let opts = MigrateOptions {
        skip_cache: true,
        delete_old: false,
    };
    run(&src, &dst, &opts, &|_| false, None).expect("migration");
    assert!(
        !dst.join("cache/engine.tar.zst").exists(),
        "archive skipped"
    );
    assert!(
        dst.join("cache/notes.txt").is_file(),
        "other cache files copy"
    );
}

#[test]
fn delete_old_removes_data_but_keeps_the_executable() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    let dst = directory.path().join("dstdata");
    let opts = MigrateOptions {
        skip_cache: false,
        delete_old: true,
    };
    let report = run(&src, &dst, &opts, &|_| false, None).expect("migration");
    assert!(report.old_root_cleaned, "warnings: {:?}", report.warnings);
    assert!(src.join("reims-studio").is_file(), "executable kept");
    assert!(!src.join("settings.toml").exists(), "root configs removed");
    assert!(!src.join("vms").exists());
    assert!(!src.join("engines").exists());
    assert!(!src.join("reims-ctl").exists());
    assert!(dst.join("settings.toml").is_file(), "destination complete");
}
