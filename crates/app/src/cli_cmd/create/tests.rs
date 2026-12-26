use super::{
    CreateArgs, GIB_BYTES, HostDefaults, ImportArgs, SET_USAGE, SetArgs, host_defaults_from,
    parse_create_args, parse_disk_size_gib, parse_graphics, parse_import_args, parse_memory_mib,
    parse_set_args,
};
use reims_core::prelude::{DiskBus, GraphicsMode};
use std::path::{Path, PathBuf};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

fn defaults() -> HostDefaults {
    host_defaults_from(16 * 1024, 8, 4, Some(512 * 1024 * 1024 * 1024))
}

#[test]
fn create_parses_both_flag_forms_anywhere_in_args() {
    let parsed = parse_create_args(&args(&[
        "--cpus=2",
        "my-vm",
        "--memory",
        "8G",
        "--resolution=1280x720",
        "--displays",
        "2",
        "--start",
    ]))
    .expect("create args");
    assert_eq!(parsed.name.as_deref(), Some("my-vm"));
    assert_eq!(parsed.cpus, Some(2));
    assert_eq!(parsed.memory_mib, Some(8192));
    assert_eq!(
        parsed.resolution.map(|r| (r.width, r.height)),
        Some((1280, 720))
    );
    assert_eq!(parsed.displays, Some(2));
    assert!(parsed.start);
}

#[test]
fn create_duplicate_singleton_flags_are_last_wins() {
    let parsed: CreateArgs = parse_create_args(&args(&[
        "vm1",
        "--cpus",
        "2",
        "--cpus=6",
        "--memory",
        "4G",
        "--memory=8192M",
    ]))
    .expect("create args");
    assert_eq!(parsed.cpus, Some(6));
    assert_eq!(parsed.memory_mib, Some(8192));
}

#[test]
fn create_rejects_unknown_missing_and_audio_conflict() {
    for (words, needle) in [
        (&["vm1", "--bogus"][..], "unknown flag"),
        (&["vm1", "--cpus"][..], "missing value"),
        (&["vm1", "--cpus="][..], "missing value"),
        (&["vm1", "--cpus", "--start"][..], "missing value"),
        (&["vm1", "--audio", "--no-audio"][..], "conflicts"),
        (&["vm1", "--start=true"][..], "takes no value"),
    ] {
        let error = parse_create_args(&args(words)).expect_err("usage");
        assert!(error.contains(needle), "{words:?}: {error}");
    }
}

#[test]
fn create_rejects_unsafe_names_and_extra_positionals() {
    for words in [
        &["../escape"][..],
        &["a/b"][..],
        &[""][..],
        &["one", "two"][..],
    ] {
        assert!(parse_create_args(&args(words)).is_err(), "{words:?}");
    }
}

#[test]
fn create_installer_plan_conflicts_are_usage_errors() {
    for words in [
        &["vm1", "--skip-installer", "--installer", "x.dmg"][..],
        &["vm1", "--skip-installer", "--installer-kind", "online"][..],
        &["vm1", "--installer", "x.dmg", "--installer-kind", "online"][..],
        &["vm1", "--installer-kind", "custom"][..],
        &["vm1", "--installer-kind", "bogus"][..],
    ] {
        assert!(parse_create_args(&args(words)).is_err(), "{words:?}");
    }
    let custom = parse_create_args(&args(&["vm1", "--installer", "x.dmg"])).expect("custom");
    assert_eq!(custom.installer_plan.kind_label(), "custom");
    let offline = parse_create_args(&args(&["vm1", "--installer-kind=offline"])).expect("offline");
    assert_eq!(offline.installer_plan.kind_label(), "offline");
    let skip = parse_create_args(&args(&["vm1", "--skip-installer"])).expect("skip");
    assert_eq!(skip.installer_plan.kind_label(), "skip");
}

#[test]
fn memory_and_disk_size_suffixes_and_overflow() {
    assert_eq!(parse_memory_mib("8192").expect("mib"), 8192);
    assert_eq!(parse_memory_mib("8192M").expect("mib"), 8192);
    assert_eq!(parse_memory_mib("8G").expect("mib"), 8192);
    assert_eq!(parse_memory_mib("8GB").expect("mib"), 8192);
    assert!(parse_memory_mib("99999999999999999999999G").is_err());
    assert!(
        parse_memory_mib("18446744073709551615G").is_err(),
        "checked mul"
    );
    assert!(parse_memory_mib("8X").is_err());
    assert!(parse_memory_mib("").is_err());
    assert_eq!(parse_disk_size_gib("128").expect("gib"), 128);
    assert_eq!(parse_disk_size_gib("128G").expect("gib"), 128);
    assert_eq!(parse_disk_size_gib("131072M").expect("gib"), 128);
    assert_eq!(parse_disk_size_gib("1025M").expect("gib"), 2);
    assert_eq!(parse_disk_size_gib("2T").expect("gib"), 2048);
}

#[test]
fn graphics_spellings_cover_launcher_and_ctl_words() {
    for (word, expected) in [
        ("reims", GraphicsMode::Reims),
        ("reims-vgpu", GraphicsMode::Reims),
        ("svga-safe", GraphicsMode::SvgaSafe),
        ("svga_safe", GraphicsMode::SvgaSafe),
        ("vmware-svga", GraphicsMode::SvgaSafe),
    ] {
        assert_eq!(parse_graphics(word).expect("graphics"), expected, "{word}");
    }
    assert!(parse_graphics("lavapipe").is_err());
    assert_eq!(
        super::parse_disk_bus("ahci").expect("bus"),
        DiskBus::SataLegacy
    );
    assert_eq!(
        super::parse_disk_bus("sata_legacy").expect("bus"),
        DiskBus::SataLegacy
    );
    assert_eq!(super::parse_disk_bus("NVME").expect("bus"), DiskBus::Nvme);
}

#[test]
fn resolution_format_and_cpus_zero_are_rejected_downstream() {
    for words in [
        &["vm1", "--resolution", "1920"][..],
        &["vm1", "--resolution", "axb"][..],
        &["vm1", "--resolution", "1920x"][..],
    ] {
        assert!(parse_create_args(&args(words)).is_err(), "{words:?}");
    }
    // `0` parses, then the contract range refuses it (usage at the
    // handler level, nothing created).
    let parsed = parse_create_args(&args(&["vm1", "--cpus", "0"])).expect("zero parses");
    let sizing = super::resolve_sizing(&parsed.sizing_flags(), None, &defaults());
    assert!(super::validate_sizing("vm1", &sizing).is_err());
}

#[test]
fn host_defaults_follow_the_bounds_table() {
    // (available MiB, logical, physical) -> (ram max, ram rec, cpus rec)
    for (available, logical, physical, max, rec, cpu_rec) in [
        (32 * 1024_u64, 16_usize, 8_usize, 30 * 1024, 8192, 8),
        (16 * 1024, 8, 4, 14 * 1024, 8192, 4),
        (8 * 1024, 4, 4, 6 * 1024, 6 * 1024, 4),
        (4 * 1024, 2, 2, 2 * 1024, 2 * 1024, 2),
        (0, 0, 0, 2 * 1024, 2 * 1024, 2),
    ] {
        let d = host_defaults_from(available, logical, physical, None);
        assert_eq!(d.ram.max_mib, max, "available={available}");
        assert_eq!(d.ram.recommended_mib, rec, "available={available}");
        assert_eq!(d.cpus.recommended_cpus, cpu_rec, "logical={logical}");
        assert_eq!(d.disk_size_gib, 128);
    }
    // logical=0 falls back to 4 (the wizard's no-probe value).
    assert_eq!(host_defaults_from(8192, 0, 0, None).cpus.logical, 4);
    // free=0 and free=None both read as the 512 GiB slider floor,
    // whose recommendation stays 128 GiB.
    assert_eq!(host_defaults_from(8192, 4, 4, Some(0)).disk_size_gib, 128);
    assert_eq!(host_defaults_from(8192, 4, 4, None).disk_size_gib, 128);
}

#[test]
fn explicit_values_above_the_host_limit_fail_with_both_sides() {
    let d = host_defaults_from(8 * 1024, 4, 4, None);
    let mem = super::host_limit_failure(Some(8192), None, &d).expect("memory limit");
    assert_eq!(mem.code, 1);
    assert_eq!(mem.data["requested"], 8192);
    assert_eq!(mem.data["available"], 6 * 1024);
    let cpus = super::host_limit_failure(None, Some(9), &d).expect("cpu limit");
    assert_eq!(cpus.data["requested"], 9);
    assert_eq!(cpus.data["available"], 4);
    assert!(super::host_limit_failure(Some(4096), Some(4), &d).is_none());
}

#[test]
fn disk_over_free_space_is_a_warning_not_a_block() {
    let d = host_defaults_from(16 * 1024, 8, 4, Some(64 * GIB_BYTES));
    let sizing = super::resolve_sizing(&super::SizingFlags::default(), Some(128), &d);
    let warning = super::disk_space_warning(&sizing, &d).expect("warning");
    assert!(warning.contains("exceeds free space"), "{warning}");
    let small = super::resolve_sizing(&super::SizingFlags::default(), Some(32), &d);
    assert!(super::disk_space_warning(&small, &d).is_none());
    let unknown = host_defaults_from(16 * 1024, 8, 4, None);
    assert!(super::disk_space_warning(&sizing, &unknown).is_none());
}

#[test]
fn create_accepts_every_macos_selector_form_and_normalizes_it() {
    let cases = [
        ("latest", "latest"),
        ("Tahoe", "tahoe"),
        ("big-sur", "big-sur"),
        ("26", "26"),
        ("26.4", "26.4"),
        ("26.4.1", "26.4.1"),
        ("25G83", "25G83"),
        ("macOS 26.4", "26.4"),
        (" 26.4.1 ", "26.4.1"),
    ];
    for (input, expected) in cases {
        let parsed = parse_create_args(&args(&["vm1", "--macos-version", input]))
            .unwrap_or_else(|error| panic!("{input:?}: {error}"));
        assert_eq!(
            parsed.macos_version.as_deref(),
            Some(expected),
            "input {input:?}"
        );
    }
}

#[test]
fn create_rejects_invalid_macos_selectors_naming_the_accepted_forms() {
    for input in ["bogus", "", "26.x", "26.4.1.2", "25g83"] {
        let error = parse_create_args(&args(&["vm1", "--macos-version", input]))
            .expect_err("invalid selector");
        assert!(
            error.contains("invalid --macos-version"),
            "{input:?}: {error}"
        );
        for form in ["latest", "tahoe", "26.4.1", "25G83"] {
            assert!(error.contains(form), "{input:?}: {error}");
        }
    }
}

#[test]
fn macos_installability_check_accepts_real_families_and_refuses_unknown_ones() {
    use super::args::InstallerPlan;
    let online = InstallerPlan::Online;
    for version in [
        "26.4", "26.4.1", "26.3", "15.2", "latest", "tahoe", "sequoia", "10.15",
    ] {
        assert!(
            super::sizing::check_macos_installable(&online, version).is_ok(),
            "{version}"
        );
    }
    // macOS 27 exists (Golden Gate) but runs only on Apple Silicon: never
    // say the release does not exist.
    for version in ["27.0", "27.5", "27"] {
        let error = super::sizing::check_macos_installable(&online, version)
            .expect_err("newer than bundled installer");
        assert!(
            error.contains(&format!("macOS {version} runs only on Apple Silicon")),
            "{error}"
        );
        assert!(
            error.contains("tahoe (26)"),
            "error must name the newest family: {error}"
        );
        assert!(!error.contains("does not exist"), "{error}");
    }
    for version in ["10.12", "25", "10"] {
        let error = super::sizing::check_macos_installable(&online, version)
            .expect_err("unsupported release");
        assert!(
            error.contains(&format!(
                "macOS {version} cannot be installed by the bundled installer"
            )),
            "{error}"
        );
        assert!(
            error.contains("tahoe (26)"),
            "error must name the newest family: {error}"
        );
    }
    let build_error =
        super::sizing::check_macos_installable(&online, "25G83").expect_err("online build id");
    assert!(build_error.contains("25G83"), "{build_error}");
    assert!(build_error.contains("offline"), "{build_error}");
    assert!(build_error.contains("tahoe (26)"), "{build_error}");

    let offline = InstallerPlan::Offline;
    for version in ["25G83", "11", "15.2", "26", "26.4"] {
        assert!(
            super::sizing::check_macos_installable(&offline, version).is_ok(),
            "{version}"
        );
    }
    for version in ["tahoe", "sequoia", "latest"] {
        assert!(
            super::sizing::check_macos_installable(&offline, version).is_ok(),
            "offline resolves names inside 11-26: {version}"
        );
    }
    for version in ["10.15", "10.13"] {
        assert!(
            super::sizing::check_macos_installable(&offline, version).is_err(),
            "the 10.x line is online-only: {version}"
        );
    }
    let offline_27 =
        super::sizing::check_macos_installable(&offline, "27.0").expect_err("offline 27.0");
    assert!(
        offline_27.contains("macOS 27.0 runs only on Apple Silicon"),
        "{offline_27}"
    );
    assert!(offline_27.contains("tahoe (26)"), "{offline_27}");
    // A custom image takes any parsed selector.
    let custom = InstallerPlan::Custom(std::path::PathBuf::from("custom.dmg"));
    assert!(super::sizing::check_macos_installable(&custom, "27.0").is_ok());
}

#[test]
fn import_parses_disk_and_rejects_create_only_flags() {
    let parsed: ImportArgs =
        parse_import_args(&args(&["vm1", "--disk", "src.qcow2", "--cpus=2"])).expect("import");
    assert_eq!(parsed.name.as_deref(), Some("vm1"));
    assert_eq!(parsed.cpus, Some(2));
    for words in [
        &["vm1", "--disk", "x", "--disk-size", "128G"][..],
        &["vm1", "--disk", "x", "--installer", "y.dmg"][..],
        &["vm1", "--disk", "x", "--macos-version", "26.4"][..],
        &["vm1", "--skip-installer"][..],
    ] {
        assert!(parse_import_args(&args(words)).is_err(), "{words:?}");
    }
}

#[test]
fn create_and_import_parse_storage_dir() {
    let create = parse_create_args(&args(&["vm1", "--storage-dir", "/fast/vms"]))
        .expect("create storage dir");
    assert_eq!(create.storage_dir.as_deref(), Some("/fast/vms"));
    let import: ImportArgs = parse_import_args(&args(&[
        "vm1",
        "--disk",
        "src.qcow2",
        "--storage-dir=/fast/vms",
    ]))
    .expect("import storage dir");
    assert_eq!(import.storage_dir.as_deref(), Some("/fast/vms"));
    let default = parse_create_args(&args(&["vm1"])).expect("no storage dir");
    assert_eq!(default.storage_dir, None);
}

/// `--no-guest-tools` is the per-VM switch: create and import parse it,
/// and the default stays on so release users do nothing.
#[test]
fn no_guest_tools_flag_turns_the_vm_switch_off() {
    assert!(
        parse_create_args(&args(&["vm1"]))
            .expect("create default")
            .guest_tools
    );
    assert!(
        !parse_create_args(&args(&["vm1", "--no-guest-tools"]))
            .expect("create off")
            .guest_tools
    );
    assert!(
        parse_import_args(&args(&["vm1", "--disk", "x"]))
            .expect("import default")
            .guest_tools
    );
    assert!(
        !parse_import_args(&args(&["vm1", "--disk", "x", "--no-guest-tools"]))
            .expect("import off")
            .guest_tools
    );
}

#[test]
fn set_parses_fields_and_audio_conflict() {
    let parsed: SetArgs =
        parse_set_args(&args(&["--cpus", "8", "--memory=16G", "--no-audio"])).expect("set");
    assert!(parsed.has_any_field());
    assert!(parsed.has_non_resolution_field());
    assert_eq!(parsed.audio, Some(false));
    let resolution_only =
        parse_set_args(&args(&["--resolution", "1280x720"])).expect("resolution set");
    assert!(resolution_only.has_any_field());
    assert!(!resolution_only.has_non_resolution_field());
    assert!(
        parse_set_args(&args(&["--audio", "--no-audio"])).is_err(),
        "audio conflict"
    );
    assert!(SET_USAGE.contains("vm set"));
}

#[test]
fn build_job_maps_forwards_and_existing_disk() {
    let sizing = super::resolve_sizing(
        &super::SizingFlags {
            cpus: Some(2),
            memory_mib: Some(4096),
            displays: Some(1),
            graphics: Some(GraphicsMode::SvgaSafe),
            disk_bus: Some(DiskBus::SataLegacy),
            audio: Some(false),
            ..super::SizingFlags::default()
        },
        Some(64),
        &defaults(),
    );
    let job = super::build_create_job(
        Path::new("/tmp/root"),
        "vm1",
        &sizing,
        (true, true, false),
        8080,
        Some(PathBuf::from("src.qcow2")),
        "eng-1",
        true,
        Some(String::from("/fast/vms")),
    );
    assert_eq!(job.storage_dir.as_deref(), Some("/fast/vms"));
    assert_eq!(job.forwards.len(), 2);
    assert_eq!(job.forwards[0].host_port, 2222);
    assert_eq!(job.forwards[1].host_port, 1445);
    assert_eq!(job.ram, "4096");
    assert_eq!(job.vcpus, "2");
    assert_eq!(job.disk_size_gib, "64");
    assert_eq!(job.displays, 1);
    assert_eq!(job.graphics, GraphicsMode::SvgaSafe);
    assert!(!job.audio);
    // The existing-disk import carries no installer attachment.
    let config = crate::vm::VmForm {
        name: &job.name,
        ram: &job.ram,
        vcpus: &job.vcpus,
        disk_size_gib: &job.disk_size_gib,
        resolution: &job.resolution,
        forwards: &job.forwards,
        network: job.network.clone(),
        autoinstall: job.autoinstall.clone(),
        provision: job.provision.clone(),
        lock_aspect_ratio: job.lock_aspect_ratio,
        displays: job.displays,
        auto_resolution: job.auto_resolution,
        borderless: job.borderless,
        drop_to_guest: job.drop_to_guest,
        ime_bridge: job.ime_bridge,
        guest_tools: job.guest_tools,
        clipboard: job.clipboard,
        keymap: job.keymap.clone(),
        existing_disk: job.disk_import.is_some(),
        audio: job.audio,
        graphics: job.graphics,
        disk_bus: job.disk_bus,
        disk_extended_l2: job.disk_extended_l2,
        disk_cache: job.disk_cache,
        disk_kind: job.disk_kind,
        raw_disk_path: job.raw_disk_path.clone(),
        storage_dir: job.storage_dir.clone(),
        locale: job.locale,
    }
    .config()
    .expect("job config");
    assert!(!config.installer_attached);
}

// -----------------------------------------------------------------
// Integration over temp roots
// -----------------------------------------------------------------

/// A `create_vm` stand-in for the chain tests: the wizard's
/// `VmForm::config` plus the skeleton writes, without the guest-agent
/// staging a dev build cannot satisfy (real `create_vm` is exercised
/// by the firmware-bundle test below).
fn fake_create_vm(job: &crate::VmCreateJob) -> crate::AppResult<reims_core::prelude::VmConfig> {
    let config = crate::vm::VmForm {
        name: &job.name,
        ram: &job.ram,
        vcpus: &job.vcpus,
        disk_size_gib: &job.disk_size_gib,
        resolution: &job.resolution,
        forwards: &job.forwards,
        network: job.network.clone(),
        autoinstall: job.autoinstall.clone(),
        provision: job.provision.clone(),
        lock_aspect_ratio: job.lock_aspect_ratio,
        displays: job.displays,
        auto_resolution: job.auto_resolution,
        borderless: job.borderless,
        drop_to_guest: job.drop_to_guest,
        ime_bridge: job.ime_bridge,
        guest_tools: job.guest_tools,
        clipboard: job.clipboard,
        keymap: job.keymap.clone(),
        existing_disk: job.disk_import.is_some(),
        audio: job.audio,
        graphics: job.graphics,
        disk_bus: job.disk_bus,
        disk_extended_l2: job.disk_extended_l2,
        disk_cache: job.disk_cache,
        disk_kind: job.disk_kind,
        raw_disk_path: job.raw_disk_path.clone(),
        storage_dir: job.storage_dir.clone(),
        locale: job.locale,
    }
    .config()?;
    let vm_dir = job.root.join("vms").join(&config.name);
    std::fs::create_dir_all(&vm_dir).map_err(crate::AppError::io)?;
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config)?;
    std::fs::write(vm_dir.join("bridge.token"), job.token.as_bytes())
        .map_err(crate::AppError::io)?;
    std::fs::write(vm_dir.join("engine.id"), &job.engine_id).map_err(crate::AppError::io)?;
    let storage_dir = crate::vm_paths::storage_dir(&job.root, &config.name, &config);
    if storage_dir != vm_dir {
        std::fs::create_dir_all(&storage_dir).map_err(crate::AppError::io)?;
    }
    if job.disk_import.is_none() {
        std::fs::write(storage_dir.join("disk.qcow2"), b"disk").map_err(crate::AppError::io)?;
    }
    Ok(config)
}

const FAKE_ENGINE: &str = if cfg!(windows) {
    "win64-master-fake"
} else {
    "linux64-master-fake"
};

/// Settings plus a fake installed bundle: dummy `qemu-img`/`reims-ctl`
/// (and optionally `reims-util`) files and firmware, recorded by the
/// default VM so `installed_engine_id` resolves it without a catalog.
fn write_engine_fixture(root: &std::path::Path, with_util: bool) {
    std::fs::write(
        root.join("settings.toml"),
        "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
    )
    .expect("settings");
    let bundle = root.join("engines").join(FAKE_ENGINE);
    std::fs::create_dir_all(bundle.join("bin")).expect("bin");
    std::fs::create_dir_all(bundle.join("firmware")).expect("firmware");
    std::fs::write(bundle.join("manifest.json"), "{}").expect("manifest");
    std::fs::write(bundle.join("firmware").join("OpenCore.qcow2"), b"oc").expect("opencore");
    std::fs::write(bundle.join("firmware").join("OVMF_VARS.fd"), b"vars").expect("vars");
    for tool_name in [
        reims_engine_mgr::Tool::QemuImg.file_name(),
        reims_engine_mgr::Tool::ReimsCtl.file_name(),
    ] {
        std::fs::write(bundle.join("bin").join(tool_name), b"").expect("tool");
    }
    if with_util {
        std::fs::write(
            bundle
                .join("bin")
                .join(reims_engine_mgr::Tool::ReimsUtil.file_name()),
            b"",
        )
        .expect("util");
    }
    let default_vm = root.join("vms").join(reims_engine_mgr::DEFAULT_VM);
    std::fs::create_dir_all(&default_vm).expect("default vm");
    std::fs::write(default_vm.join("engine.id"), FAKE_ENGINE).expect("engine.id");
}

#[test]
fn create_without_an_engine_fails_before_creating_a_folder() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    std::fs::write(
        root.join("settings.toml"),
        "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
    )
    .expect("settings");

    let outcome = super::vm_create_outcome_inner(
        root,
        &args(&[
            "new-vm",
            "--skip-installer",
            "--memory",
            "4096",
            "--cpus",
            "2",
        ]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        crate::create_vm,
    );
    assert_eq!(outcome.code, 1, "{}", outcome.human);
    assert_eq!(outcome.data["created"], false);
    assert_eq!(outcome.data["stage"], "preflight");
    assert!(
        !root.join("vms").join("new-vm").exists(),
        "no folder before engine preflight"
    );
    assert!(
        outcome.human.contains("engine catalog"),
        "the refusal names the unreadable catalog instead of a phantom empty one: {}",
        outcome.human
    );
}

#[test]
fn create_over_a_firmware_only_bundle_leaves_the_skeleton() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // Firmware present, no reims-util: the real `create_vm` takes the
    // firmware-fallback provisioning branch and then fails on the
    // dummy qemu-img (or the missing guest binaries) — the skeleton
    // `vm.toml` it wrote first must survive.
    write_engine_fixture(root, false);

    let outcome = super::vm_create_outcome_inner(
        root,
        &args(&[
            "new-vm",
            "--skip-installer",
            "--memory",
            "4096",
            "--cpus",
            "2",
        ]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        crate::create_vm,
    );
    assert_eq!(outcome.code, 1, "{}", outcome.human);
    assert_eq!(outcome.data["created"], true, "{}", outcome.data);
    assert_eq!(outcome.data["stage"], "create");
    assert_eq!(outcome.data["registered"], false);
    let toml_path = root.join("vms").join("new-vm").join("vm.toml");
    let config: reims_core::prelude::VmConfig =
        reims_core::contracts::load_toml(&toml_path).expect("skeleton vm.toml");
    assert_eq!(config.name, "new-vm");
    assert_eq!(config.ram_mib, 4096);
    assert_eq!(config.vcpus, 2);
}

#[test]
fn create_installer_failure_detaches_the_installer_and_stops() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    write_engine_fixture(root, false);
    let missing = root.join("nope.dmg");

    let outcome = super::vm_create_outcome_inner(
        root,
        &args(&[
            "new-vm",
            "--installer",
            &missing.to_string_lossy(),
            "--memory",
            "4096",
        ]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        fake_create_vm,
    );
    assert_eq!(outcome.code, 1, "{}", outcome.human);
    assert_eq!(outcome.data["stage"], "installer", "{}", outcome.data);
    assert_eq!(outcome.data["registered"], false);
    let config: reims_core::prelude::VmConfig =
        reims_core::contracts::load_toml(&root.join("vms").join("new-vm").join("vm.toml"))
            .expect("vm.toml");
    assert!(!config.installer_attached, "no dangling attach flag");
}

#[test]
fn create_explicit_memory_over_the_host_limit_fails_first() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    write_engine_fixture(root, true);
    let small_host = host_defaults_from(8 * 1024, 4, 4, None);

    let outcome = super::vm_create_outcome_inner(
        root,
        &args(&["new-vm", "--memory", "8192"]),
        &crate::cli_cmd::Flags::default(),
        small_host,
        fake_create_vm,
    );
    assert_eq!(outcome.code, 1, "{}", outcome.human);
    assert_eq!(outcome.data["requested"], 8192);
    assert_eq!(outcome.data["available"], 6 * 1024);
    assert!(!root.join("vms").join("new-vm").exists());
}

#[test]
fn import_preflight_refuses_raw_devices_and_missing_sources() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();

    let raw = super::vm_import_outcome_inner(
        root,
        &args(&["imp-vm", "--disk", r"\\.\PhysicalDrive0"]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        fake_create_vm,
        super::ImportTools::production(),
    );
    assert_eq!(raw.code, 2, "{}", raw.human);

    let missing = super::vm_import_outcome_inner(
        root,
        &args(&["imp-vm", "--disk", "nope.qcow2"]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        fake_create_vm,
        super::ImportTools::production(),
    );
    assert_eq!(missing.code, 1, "{}", missing.human);
    assert_eq!(missing.data["stage"], "preflight");
    assert!(!root.join("vms").join("imp-vm").exists());
}

/// The full import over scripted `qemu-img`/`reims-ctl` shims: info
/// reports a 64 GiB disk, convert creates the destination, and the
/// stored size follows the imported virtual size.
///
/// Dual-host through the import seam ([`super::ImportTools`]):
/// production resolves `bin/qemu-img.exe`/`reims-ctl.exe` on
/// Windows, where no `.cmd` batch shim can occupy an `.exe` name,
/// so the resolver is pointed at the testkit shims (`.cmd` on
/// Windows, shell script elsewhere) and the register closure
/// drives the resolved `reims-ctl` shim the way the real
/// registration drives the bundled binary. `disk::import_disk`
/// already took its `qemu-img` path explicitly; this seam carries
/// the same injection up to the outcome.
/// `vm import --storage-dir` converts the image into the custom storage
/// folder and records `storage_dir` in the VM contract.
#[test]
fn import_into_custom_storage_converts_to_the_chosen_folder() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let custom = directory.path().join("fast-storage");
    write_engine_fixture(root, false);
    let bin = root.join("engines").join(FAKE_ENGINE).join("bin");
    let img_shim = reims_testkit::write_executable(
        &bin,
        "qemu-img",
        "@echo off\r\n\
             if \"%1\"==\"convert\" goto convert\r\n\
             if \"%1\"==\"check\" exit /b 0\r\n\
             echo {\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":68719476736,\"snapshots\":[]}\r\n\
             exit /b 0\r\n\
             :convert\r\n\
             for %%a in (%*) do set \"DST=%%a\"\r\n\
             echo x>\"%DST%\"\r\n\
             exit /b 0\r\n",
        "#!/bin/sh\n\
             case \"$1\" in\n\
             info) echo '{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":68719476736,\"snapshots\":[]}' ;;\n\
             convert) for a in \"$@\"; do last=\"$a\"; done; : > \"$last\" ;;\n\
             check) exit 0 ;;\n\
             esac\n\
             exit 0\n",
    );
    let img_for_resolver = img_shim.clone();
    let resolve_tool =
        move |root: &Path, engine_id: &str, tool_kind: reims_engine_mgr::Tool| match tool_kind {
            reims_engine_mgr::Tool::QemuImg => img_for_resolver.clone(),
            other => reims_engine_mgr::tool(root, engine_id, other),
        };
    let register = |_root: &Path, _name: &str, _engine: &str, _offline: bool, _gpu: &str| Ok(());
    let tools = super::ImportTools {
        resolve_tool: &resolve_tool,
        register: &register,
    };
    let source = root.join("src.qcow2");
    std::fs::write(&source, b"src").expect("source disk");
    let outcome = super::vm_import_outcome_inner(
        root,
        &args(&[
            "imp-custom",
            "--disk",
            &source.to_string_lossy(),
            "--storage-dir",
            &custom.to_string_lossy(),
        ]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        fake_create_vm,
        tools,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.human);
    let vm_dir = root.join("vms").join("imp-custom");
    let heavy = custom.join("imp-custom");
    assert!(
        heavy.join("disk.qcow2").is_file(),
        "converted into custom storage"
    );
    assert!(
        !vm_dir.join("disk.qcow2").exists(),
        "no disk in the root VM folder"
    );
    let config: reims_core::prelude::VmConfig =
        reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm.toml");
    assert_eq!(
        config.storage_dir.as_deref(),
        Some(custom.to_string_lossy().as_ref())
    );
}

#[test]
fn import_with_a_fake_qemu_img_converts_and_registers() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    write_engine_fixture(root, false);
    let bin = root.join("engines").join(FAKE_ENGINE).join("bin");

    let img_shim = reims_testkit::write_executable(
        &bin,
        "qemu-img",
        "@echo off\r\n\
             if \"%1\"==\"convert\" goto convert\r\n\
             if \"%1\"==\"check\" exit /b 0\r\n\
             echo {\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":68719476736,\"snapshots\":[]}\r\n\
             exit /b 0\r\n\
             :convert\r\n\
             for %%a in (%*) do set \"DST=%%a\"\r\n\
             echo x>\"%DST%\"\r\n\
             exit /b 0\r\n",
        "#!/bin/sh\n\
             case \"$1\" in\n\
             info) echo '{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":68719476736,\"snapshots\":[]}' ;;\n\
             convert) for a in \"$@\"; do last=\"$a\"; done; : > \"$last\" ;;\n\
             check) exit 0 ;;\n\
             esac\n\
             exit 0\n",
    );
    let ctl_shim = reims_testkit::write_executable(
        &bin,
        "reims-ctl",
        "@echo off\r\necho %*>>\"%~dp0ctl-argv.log\"\r\nexit /b 0\r\n",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/ctl-argv.log\"\nexit 0\n",
    );

    // The resolver seam: preflight and the convert/info calls see
    // the shims; every other tool keeps the bundle resolution (the
    // fixture's firmware fallback covers the missing reims-util).
    let img_for_resolver = img_shim.clone();
    let ctl_for_resolver = ctl_shim.clone();
    let resolve_tool =
        move |root: &Path, engine_id: &str, tool_kind: reims_engine_mgr::Tool| match tool_kind {
            reims_engine_mgr::Tool::QemuImg => img_for_resolver.clone(),
            reims_engine_mgr::Tool::ReimsCtl => ctl_for_resolver.clone(),
            other => reims_engine_mgr::tool(root, engine_id, other),
        };
    // The register seam: spawn the resolved `reims-ctl` shim's
    // `create` (the one spawn the real registration starts with)
    // and leave the registration the real tool would have written.
    let ctl_for_register = ctl_shim.clone();
    let register = move |root: &Path,
                         name: &str,
                         _engine_id: &str,
                         _offline: bool,
                         _gpu_select: &str|
          -> Result<(), String> {
        let status = std::process::Command::new(&ctl_for_register)
            .arg("create")
            .arg(name)
            .status()
            .map_err(|error| format!("cannot run reims-ctl shim: {error}"))?;
        if !status.success() {
            return Err(format!("reims-ctl shim create failed: {status}"));
        }
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
        std::fs::create_dir_all(&ctl_dir).map_err(|error| error.to_string())?;
        std::fs::copy(
            root.join("vms").join(name).join("vm.toml"),
            ctl_dir.join("vm.toml"),
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    };
    let tools = super::ImportTools {
        resolve_tool: &resolve_tool,
        register: &register,
    };

    let source = root.join("src.qcow2");
    std::fs::write(&source, b"src").expect("source disk");
    let outcome = super::vm_import_outcome_inner(
        root,
        &args(&[
            "imp-vm",
            "--disk",
            &source.to_string_lossy(),
            "--cpus",
            "2",
            "--memory",
            "4096",
        ]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        fake_create_vm,
        tools,
    );
    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["imported"], true, "{}", outcome.data);
    assert_eq!(outcome.data["registered"], true, "{}", outcome.data);
    assert_eq!(outcome.data["disk_size_gib"], 64);
    let vm_dir = root.join("vms").join("imp-vm");
    assert!(
        vm_dir.join("disk.qcow2").is_file(),
        "converted disk in place"
    );
    // The register closure really drove the resolved reims-ctl shim.
    let ctl_argv = std::fs::read_to_string(bin.join("ctl-argv.log")).expect("ctl argv log");
    assert!(
        ctl_argv.contains("create imp-vm"),
        "reims-ctl shim must register the import: {ctl_argv}"
    );
    assert!(
        crate::actions::ctl::ctl_vm_dir(root, "imp-vm")
            .join("vm.toml")
            .is_file(),
        "registration left beside the VM"
    );
    let config: reims_core::prelude::VmConfig =
        reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm.toml");
    assert_eq!(config.disk_size_gib, 64);
    assert!(!config.installer_attached);
    assert_eq!(config.vcpus, 2);
}

#[test]
fn cli_create_and_import_refuse_an_existing_vm_folder() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    write_engine_fixture(root, false);
    let vm_dir = root.join("vms/existing-vm");
    std::fs::create_dir_all(&vm_dir).expect("existing folder");
    std::fs::write(vm_dir.join("vm.toml"), b"existing").expect("vm.toml");
    std::fs::write(vm_dir.join("autoinstall.json"), b"{}").expect("checkpoint");
    let source = root.join("source.img");
    std::fs::write(&source, b"disk").expect("source disk");

    let create = super::vm_create_outcome_inner(
        root,
        &args(&["existing-vm", "--skip-installer"]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        crate::create_vm,
    );
    assert_eq!(create.code, 1, "{}", create.human);
    assert_eq!(create.data["created"], false);
    assert!(
        create
            .human
            .contains("a VM named existing-vm already exists (vms/existing-vm)")
    );

    let import = super::vm_import_outcome_inner(
        root,
        &args(&["existing-vm", "--disk", &source.to_string_lossy()]),
        &crate::cli_cmd::Flags::default(),
        defaults(),
        crate::create_vm,
        super::ImportTools::production(),
    );
    assert_eq!(import.code, 1, "{}", import.human);
    assert_eq!(import.data["created"], false);
    assert!(
        import
            .human
            .contains("a VM named existing-vm already exists (vms/existing-vm)")
    );
    assert_eq!(
        std::fs::read(vm_dir.join("vm.toml")).expect("vm.toml"),
        b"existing"
    );
    assert_eq!(
        std::fs::read(vm_dir.join("autoinstall.json")).expect("checkpoint"),
        b"{}"
    );
}
