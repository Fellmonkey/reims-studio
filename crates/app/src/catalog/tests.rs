use crate::catalog::MAX_INDEX_BYTES;
use crate::catalog::cache_path_for;
use crate::catalog::changelog_summary;
use crate::catalog::fetch;
use crate::catalog::fetch_index;
use crate::catalog::host_engines;
use crate::catalog::index_url;
use crate::catalog::install_with_cancel;
use crate::catalog::installed_engine_id;
use crate::catalog::load;
use crate::catalog::master_fallback;
use crate::catalog::parse_changelog;
use crate::catalog::parse_index;
use crate::catalog::preferred_engine_index;
use crate::catalog::release_url;
use crate::catalog::resolve_engine_id;
use crate::macos_version::supports_macos_range;
use reims_core::prelude::Channel;
use reims_core::prelude::EngineIndex;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::HostArch;
use reims_core::prelude::HostOs;
use reims_engine_mgr::DEFAULT_VM;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

#[test]
fn changelog_summary_is_split_from_commit_sections() {
    let raw = "# Engine build — AI summary\n\nRange: `a` → HEAD\n\n### Summary\n\nOne big change.\n\nMore detail.\n\n## abc1234 · 2026-11-28\n\n### A commit\n\nBody.\n";
    assert_eq!(
        changelog_summary(raw),
        Some(String::from("One big change.\n\nMore detail."))
    );
    assert_eq!(parse_changelog(raw).len(), 1);
}

#[test]
fn generated_header_is_not_a_summary() {
    // The automatic generator's header must not leak into the summary
    // box: without an explicit ### Summary section there is none.
    let raw = "# Engine changelog\nGenerated: 2026-11-28T00:00:00+00:00\nBuild: 20261128T000000Z\nRange: a..b\nRepository: owner/repo\n\n_Engine commits since abc123_\n\n## abc123 · 2026-11-27T12:00:00Z\n### Fix\n";
    assert_eq!(changelog_summary(raw), None);
    // Summary after the first commit section does not count either.
    let late = format!("{raw}\n### Summary\n\nToo late.\n");
    assert_eq!(changelog_summary(&late), None);
    // An empty range with only the no-commits line has no summary.
    assert_eq!(
        changelog_summary("# Engine changelog\n\nNo engine commits in this range.\n"),
        None
    );
}

const NOT_FOUND: &str = "download failed: http status: 404";

#[test]
fn x64_index_url_and_cache_keep_the_existing_names() {
    let root = Path::new("/portable");
    assert_eq!(
        index_url(Channel::Master, HostArch::X86_64),
        "https://github.com/Fellmonkey/reims-studio/releases/download/engines-master/index.json"
    );
    assert!(cache_path_for(root, Channel::Master, HostArch::X86_64).ends_with("index-master.json"));
}

#[test]
fn aarch64_index_url_and_cache_use_the_arm_tag() {
    let root = Path::new("/portable");
    assert_eq!(
        index_url(Channel::Master, HostArch::Aarch64),
        "https://github.com/Fellmonkey/reims-studio/releases/download/engines-arm-master/index.json"
    );
    let path = cache_path_for(root, Channel::Master, HostArch::Aarch64);
    assert!(path.ends_with("index-master-aarch64.json"));
}

#[test]
fn unpublished_channels_fall_back_to_master_index() {
    for channel in [Channel::Development, Channel::Patched] {
        assert_eq!(
            master_fallback(channel, NOT_FOUND, HostArch::X86_64),
            Some(index_url(Channel::Master, HostArch::X86_64)),
            "{channel}"
        );
    }
    assert!(master_fallback(Channel::Master, NOT_FOUND, HostArch::X86_64).is_none());
    assert!(master_fallback(Channel::Development, "dns error", HostArch::X86_64).is_none());
}
#[test]
fn arm_master_fallback_never_points_at_the_x64_master() {
    for channel in [Channel::Development, Channel::Patched] {
        assert_eq!(
            master_fallback(channel, NOT_FOUND, HostArch::Aarch64),
            Some(index_url(Channel::Master, HostArch::Aarch64)),
            "{channel}"
        );
    }
    assert!(master_fallback(Channel::Master, NOT_FOUND, HostArch::Aarch64).is_none());
}
#[test]
fn arm_master_404_yields_an_empty_catalog() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    for channel in [Channel::Master, Channel::Development] {
        let engines = fetch_index(root, channel, HostArch::Aarch64, |_| {
            Err(String::from(NOT_FOUND))
        })
        .expect("a missing ARM master index is an empty catalog, not an error");
        assert!(engines.is_empty(), "{channel}");
    }
    // Nothing was cached: the next refresh must hit the network again.
    assert!(!root.join("index-master-aarch64.json").exists());
    assert!(!root.join("index-development-aarch64.json").exists());
}
#[test]
fn x64_master_404_stays_an_error() {
    let directory = tempfile::tempdir().expect("temp dir");
    let error = fetch_index(directory.path(), Channel::Master, HostArch::X86_64, |_| {
        Err(String::from(NOT_FOUND))
    })
    .expect_err("x64 keeps the hard catalog error");
    assert!(error.to_string().contains("engines-master"), "{error}");
}

#[test]
fn every_channel_has_its_own_release_asset() {
    for channel in [Channel::Master, Channel::Development, Channel::Patched] {
        assert!(index_url(channel, HostArch::X86_64).contains(&format!("/engines-{channel}/")));
        let cache = cache_path_for(Path::new("/portable"), channel, HostArch::X86_64);
        assert!(cache.ends_with(format!("index-{channel}.json")));
    }
}

#[test]
#[ignore = "requires network access to the published release"]
fn fetches_the_real_release_index() {
    let directory = tempfile::tempdir().expect("temp dir");
    let engines = fetch(directory.path(), Channel::Master).expect("fetch release index");
    assert!(!engines.is_empty());
    assert!(crate::catalog::cache_path(directory.path(), Channel::Master).exists());
}

#[test]
#[ignore = "requires network and downloads a real engine archive"]
fn installs_a_real_engine_archive() {
    let directory = tempfile::tempdir().expect("temp dir");
    let engines = fetch(directory.path(), Channel::Master).expect("fetch index");
    let engine = engines
        .into_iter()
        .find(|engine| engine.os == HostOs::current())
        .expect("host engine");
    let counter = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    install_with_cancel(directory.path(), &engine, counter.clone(), cancel)
        .expect("install engine");
    assert!(counter.load(Ordering::Relaxed) > 0);
    let bundle = reims_engine_mgr::engine_dir(directory.path(), &engine.engine_id);
    assert!(bundle.join("manifest.json").exists());
    // On Unix the archive's executable bits must survive the unpack or
    // every bundled tool fails to spawn with EACCES. The unit-level
    // fixture in reims-engine-mgr's unpack tests pins the exact modes;
    // here we only require any bundled tool present to be executable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut checked = false;
        for tool in [
            reims_engine_mgr::Tool::Qemu,
            reims_engine_mgr::Tool::QemuImg,
            reims_engine_mgr::Tool::ReimsCtl,
            reims_engine_mgr::Tool::ReimsUtil,
        ] {
            let path = bundle.join("bin").join(tool.file_name());
            if let Ok(metadata) = std::fs::metadata(&path) {
                checked = true;
                assert_ne!(
                    metadata.permissions().mode() & 0o111,
                    0,
                    "{} must be executable after unpack",
                    path.display()
                );
            }
        }
        assert!(checked, "real engine archive shipped no bin tools");
    }
}

#[test]
fn changelog_sections_become_commit_entries() {
    let raw = "# Engine changelog\nGenerated: 2026-11-28T00:00:00+00:00\n\n## abc123 · 2026-11-27T12:00:00Z\n### Fix video decode\n\nBody line one.\nBody line two.\n\n## def456 · 2026-11-26T12:00:00Z\n### Update QEMU\n";
    let entries = parse_changelog(raw);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].sha, "abc123");
    assert_eq!(entries[0].subject, "Fix video decode");
    assert_eq!(entries[0].body, "Body line one.\nBody line two.\n");
    assert_eq!(entries[1].subject, "Update QEMU");
}

#[test]
fn release_url_points_to_the_tag_page() {
    let mut engine = engine("win64-master-a", HostOs::Windows);
    engine.url =
        String::from("https://github.com/owner/repo/releases/download/engines-master/a.tar.zst");
    assert_eq!(
        release_url(&engine).as_deref(),
        Some("https://github.com/owner/repo/releases/tag/engines-master")
    );
}

#[test]
fn macos_range_filters_builds() {
    let mut engine = engine("win64-master-a", HostOs::Windows);
    assert!(supports_macos_range(&engine.supported_macos_range, "26.4"));
    assert!(supports_macos_range(&engine.supported_macos_range, "27.1"));
    assert!(!supports_macos_range(&engine.supported_macos_range, "26.3"));
    engine.supported_macos_range = String::from("26.4");
    assert!(supports_macos_range(&engine.supported_macos_range, "26.4"));
    assert!(!supports_macos_range(&engine.supported_macos_range, "26.5"));
}

fn engine(id: &str, os: HostOs) -> EngineRelease {
    let mut engine = reims_testkit::release();
    engine.engine_id = String::from(id);
    engine.os = os;
    // Fixtures target this host's architecture unless a test overrides
    // it: an absent arch counts as x86_64.
    engine.arch = Some(HostArch::current());
    engine.channel = Channel::Master;
    engine.archive_sha256 = "a".repeat(64);
    engine.archive_size = 1;
    engine.url = String::from("https://example.invalid/a.tar.zst");
    engine
}

fn engine_at(id: &str, channel: Channel, built_at: Option<&str>) -> EngineRelease {
    let mut engine = engine(id, HostOs::current());
    engine.channel = channel;
    engine.built_at = built_at.map(ToOwned::to_owned);
    engine
}

#[test]
fn engine_labels_read_as_name_from_date_per_locale() {
    let engine = engine_at(
        "win64-master-20261208T113654Z",
        Channel::Master,
        Some("2026-12-08T11:36:54Z"),
    );
    let russian = crate::i18n::Translator::new(crate::i18n::Locale::RUSSIAN);
    assert_eq!(
        crate::catalog::engine_label(&engine, &russian),
        "win64-master от 08.12.2026, 11:36"
    );
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    assert_eq!(
        crate::catalog::engine_label(&engine, &english),
        "win64-master from Dec 8, 2026, 11:36"
    );
    // A bare recorded id carries the same label (stamp parsed from id).
    assert_eq!(
        crate::catalog::engine_label_from_id("win64-master-20261208T113654Z", &russian),
        "win64-master от 08.12.2026, 11:36"
    );
    // Arabic keeps ISO order with Eastern Arabic digits.
    let arabic = crate::i18n::Translator::new(crate::i18n::Locale::from_tag("ar").expect("arabic"));
    assert_eq!(
        crate::catalog::human_datetime("2026-12-08T11:36:54Z", &arabic),
        "٢٠٢٦-١٢-٠٨ ١١:٣٦"
    );
    // No parseable stamp: the raw id survives untouched.
    assert_eq!(
        crate::catalog::engine_label_from_id("win64-master-test", &russian),
        "win64-master-test"
    );
    // Date-only input falls back unchanged, like human_date.
    assert_eq!(
        crate::catalog::human_datetime("2026-12-08", &russian),
        "2026-12-08"
    );
}

#[test]
fn engine_update_offers_only_subscribed_channels_newest_first() {
    let recorded = engine_at(
        "win64-development-20261201T000000Z",
        Channel::Development,
        Some("2026-12-01T00:00:00Z"),
    );
    let master_newer = engine_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        Some("2026-12-03T00:00:00Z"),
    );
    let dev_newer = engine_at(
        "win64-development-20261202T000000Z",
        Channel::Development,
        Some("2026-12-02T00:00:00Z"),
    );
    let engines = vec![recorded.clone(), master_newer, dev_newer.clone()];
    // Master-only subscription offers the master build even though the
    // recorded build is development: the filter is the subscription.
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some("win64-master-20261203T000000Z".to_owned())
    );
    // Development-only must not be handed the master build (master
    // fallback trap): the newest *development* build wins instead.
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Development],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some(dev_newer.engine_id.clone())
    );
    // Both subscribed: the overall newest across channels.
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master, Channel::Development],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some("win64-master-20261203T000000Z".to_owned())
    );
    // Unsubscribed from everything: no offers.
    assert!(
        crate::catalog::latest_engine_update(&engines, &recorded.engine_id, &[], "0.6.0").is_none()
    );
    // Patched-only subscription with no patched builds: no offers.
    assert!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Patched],
            "0.6.0",
        )
        .is_none()
    );
}

#[test]
fn engine_update_never_offers_a_downgrade_or_the_recorded_build() {
    let recorded = engine_at(
        "win64-master-20261205T000000Z",
        Channel::Master,
        Some("2026-12-05T00:00:00Z"),
    );
    let older = engine_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        Some("2026-12-01T00:00:00Z"),
    );
    let engines = vec![recorded.clone(), older];
    assert!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0"
        )
        .is_none(),
        "an older build is never an update"
    );
    assert!(
        crate::catalog::latest_engine_update(
            std::slice::from_ref(&recorded),
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .is_none(),
        "the recorded build itself is not an update"
    );
}

#[test]
fn engine_update_falls_back_to_id_timestamps_when_recorded_is_absent() {
    let newer = engine_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        Some("2026-12-03T00:00:00Z"),
    );
    let engines = vec![newer];
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            "win64-master-20261201T000000Z",
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some("win64-master-20261203T000000Z".to_owned())
    );
    assert!(
        crate::catalog::latest_engine_update(
            &engines,
            "win64-master-20261209T000000Z",
            &[Channel::Master],
            "0.6.0",
        )
        .is_none(),
        "a recorded build newer than every candidate is not downgraded"
    );
    assert!(
        crate::catalog::latest_engine_update(
            &engines,
            "win64-master-test",
            &[Channel::Master],
            "0.6.0"
        )
        .is_none(),
        "an unorderable recorded id never produces a guessed update"
    );
}

#[test]
fn engine_update_uses_id_order_without_built_at() {
    let recorded = engine_at("win64-master-20261201T000000Z", Channel::Master, None);
    let newer = engine_at("win64-master-20261204T000000Z", Channel::Master, None);
    let engines = vec![recorded.clone(), newer];
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0"
        )
        .map(|e| e.engine_id),
        Some("win64-master-20261204T000000Z".to_owned())
    );
}

#[test]
fn engine_update_skips_incompatible_newest_and_offers_next_compatible() {
    let recorded = engine_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        Some("2026-12-01T00:00:00Z"),
    );
    // Boundary: a minimum exactly equal to the launcher version is
    // compatible and must be offered.
    let mut compatible_next = engine_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        Some("2026-12-02T00:00:00Z"),
    );
    compatible_next.min_launcher_version = Some(String::from("0.6.0"));
    let mut incompatible_newest = engine_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        Some("2026-12-03T00:00:00Z"),
    );
    incompatible_newest.min_launcher_version = Some(String::from("0.7.0"));
    let engines = vec![
        recorded.clone(),
        compatible_next.clone(),
        incompatible_newest.clone(),
    ];
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some(compatible_next.engine_id.clone()),
        "the newest compatible build is offered, not the incompatible newest"
    );
    assert_eq!(
        crate::catalog::skipped_incompatible_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some(incompatible_newest.engine_id.clone()),
        "the skipped newest build is reported for the log line"
    );
    // A launcher new enough for the newest build offers it and skips
    // nothing.
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.7.0",
        )
        .map(|e| e.engine_id),
        Some(incompatible_newest.engine_id.clone())
    );
    assert!(
        crate::catalog::skipped_incompatible_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.7.0",
        )
        .is_none()
    );
}

#[test]
fn engine_update_all_incompatible_offers_nothing() {
    let recorded = engine_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        Some("2026-12-01T00:00:00Z"),
    );
    let mut newer = engine_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        Some("2026-12-02T00:00:00Z"),
    );
    newer.min_launcher_version = Some(String::from("99.0.0"));
    let engines = vec![recorded.clone(), newer.clone()];
    assert!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .is_none(),
        "no compatible newer build means no offer"
    );
    assert_eq!(
        crate::catalog::skipped_incompatible_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some(newer.engine_id)
    );
}

#[test]
fn engine_update_skips_abi_out_of_range() {
    let recorded = engine_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        Some("2026-12-01T00:00:00Z"),
    );
    let compatible_next = engine_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        Some("2026-12-02T00:00:00Z"),
    );
    let mut future_abi = engine_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        Some("2026-12-03T00:00:00Z"),
    );
    future_abi.abi_version = reims_platform::adapter::LATEST_ABI + 1;
    let engines = vec![
        recorded.clone(),
        compatible_next.clone(),
        future_abi.clone(),
    ];
    assert_eq!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some(compatible_next.engine_id.clone())
    );
    assert_eq!(
        crate::catalog::skipped_incompatible_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .map(|e| e.engine_id),
        Some(future_abi.engine_id.clone())
    );
    // ABI 0 is below the supported range too.
    let mut legacy_abi = compatible_next.clone();
    legacy_abi.abi_version = 0;
    let engines = vec![recorded.clone(), legacy_abi];
    assert!(
        crate::catalog::latest_engine_update(
            &engines,
            &recorded.engine_id,
            &[Channel::Master],
            "0.6.0",
        )
        .is_none()
    );
}

#[test]
fn host_engines_filters_and_sorts_newest_first() {
    let host = HostOs::current();
    let arch = HostArch::current();
    let other = if host == HostOs::Windows {
        HostOs::Linux
    } else {
        HostOs::Windows
    };
    let foreign_arch = if arch == HostArch::X86_64 {
        HostArch::Aarch64
    } else {
        HostArch::X86_64
    };
    let mut foreign = engine("host-master-foreign-arch", host);
    foreign.arch = Some(foreign_arch);
    let index = EngineIndex {
        schema_version: 1,
        engines: vec![
            engine("host-master-aaa", host),
            engine("host-master-zzz", host),
            engine("host-development-mmm", host),
            engine("other-master-bbb", other),
            foreign,
        ],
    };
    let engines = host_engines(index).expect("host engines");
    let ids: Vec<&str> = engines.iter().map(|e| e.engine_id.as_str()).collect();
    assert_eq!(
        ids,
        ["host-master-zzz", "host-master-aaa", "host-development-mmm"]
    );
    assert!(engines.iter().all(|engine| engine.runs_on(host, arch)));
    let mut descending = ids.clone();
    descending.sort_by(|left, right| right.cmp(left));
    assert_eq!(ids, descending);
}

#[test]
fn incompatibility_messages_name_the_bundle_and_host_arch() {
    let host_arch = HostArch::current();
    let foreign = if host_arch == HostArch::X86_64 {
        HostArch::Aarch64
    } else {
        HostArch::X86_64
    };

    let mut release = engine("win64-master-arch", HostOs::current());
    release.arch = Some(foreign);
    let reason = crate::catalog::release_incompatibility(&release, "0.6.0")
        .expect("an arch-mismatched release is incompatible");
    assert!(reason.contains("win64-master-arch"), "{reason}");
    assert!(reason.contains(&foreign.to_string()), "{reason}");
    assert!(reason.contains(&host_arch.to_string()), "{reason}");

    let mut manifest = bundle_manifest("win64-master-arch");
    manifest.arch = Some(foreign);
    let reason = crate::catalog::manifest_incompatibility(&manifest, "0.6.0")
        .expect("an arch-mismatched manifest is incompatible");
    assert!(reason.contains(&foreign.to_string()), "{reason}");
    assert!(reason.contains(&host_arch.to_string()), "{reason}");

    // An absent arch counts as x86_64: compatible exactly on an x86_64 host.
    manifest.arch = None;
    assert_eq!(
        crate::catalog::manifest_incompatibility(&manifest, "0.6.0").is_none(),
        host_arch == HostArch::X86_64
    );
}

fn write_installed_bundle(root: &Path, engine_id: &str) {
    let dir = root.join("engines").join(engine_id);
    std::fs::create_dir_all(&dir).expect("bundle dir");
    let mut manifest = reims_testkit::manifest();
    manifest.engine_id = String::from(engine_id);
    manifest.channel = Channel::Master;
    manifest.video_prop_name = None;
    manifest.ovmf_code_size = 1;
    manifest.va_driver_name = None;
    manifest.va_drivers_relpath = None;
    manifest.files = std::collections::BTreeMap::from([(String::from("bin/qemu"), "a".repeat(64))]);
    manifest.guest_kexts = Vec::new();
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
}

fn write_bundle_manifest(root: &Path, manifest: &reims_core::prelude::EngineManifest) {
    let dir = root.join("engines").join(&manifest.engine_id);
    std::fs::create_dir_all(&dir).expect("bundle dir");
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string(manifest).expect("manifest json"),
    )
    .expect("write manifest");
}

fn bundle_manifest(engine_id: &str) -> reims_core::prelude::EngineManifest {
    let mut manifest = reims_testkit::manifest();
    manifest.engine_id = String::from(engine_id);
    // The bundle must be usable by this host: the catalog rejects another
    // architecture (an absent arch counts as x86_64).
    manifest.arch = Some(HostArch::current());
    manifest.channel = Channel::Master;
    manifest.video_prop_name = None;
    manifest.ovmf_code_size = 1;
    manifest.va_driver_name = None;
    manifest.va_drivers_relpath = None;
    manifest.files = std::collections::BTreeMap::from([(String::from("bin/qemu"), "a".repeat(64))]);
    manifest.guest_kexts = Vec::new();
    manifest
}

#[test]
fn verify_unpacked_manifest_accepts_a_matching_compatible_bundle() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let release = engine("win64-master-20261202T000000Z", HostOs::current());
    let mut manifest = bundle_manifest(&release.engine_id);
    manifest.min_launcher_version = Some(String::from("0.6.0"));
    write_bundle_manifest(root, &manifest);
    let destination = root.join("engines").join(&release.engine_id);
    crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
        .expect("matching bundle at the boundary version verifies");
}

#[test]
fn verify_unpacked_manifest_refuses_mismatched_or_incompatible_bundles() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let release = engine("win64-master-20261202T000000Z", HostOs::current());
    let destination = root.join("engines").join(&release.engine_id);

    // The catalog entry is compatible, the manifest inside the archive
    // is not: this is the post-unpack mismatch install must refuse.
    let mut manifest = bundle_manifest(&release.engine_id);
    manifest.min_launcher_version = Some(String::from("99.0.0"));
    write_bundle_manifest(root, &manifest);
    let error = crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
        .expect_err("manifest requiring launcher 99 must be refused");
    assert!(
        error.to_string().contains("requires launcher >= 99.0.0"),
        "{error}"
    );

    // A manifest naming a different engine is refused.
    let other = bundle_manifest("win64-master-different");
    write_bundle_manifest(root, &other);
    // Write it where the release's bundle would be unpacked.
    std::fs::create_dir_all(&destination).expect("bundle dir");
    std::fs::write(
        destination.join("manifest.json"),
        serde_json::to_string(&other).expect("manifest json"),
    )
    .expect("write manifest");
    let error = crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
        .expect_err("a foreign manifest must be refused");
    assert!(error.to_string().contains("engine_id"), "{error}");

    // A manifest disagreeing with the catalog on ABI is refused.
    let mut manifest = bundle_manifest(&release.engine_id);
    manifest.abi_version = reims_platform::adapter::LATEST_ABI + 1;
    write_bundle_manifest(root, &manifest);
    let error = crate::catalog::verify_unpacked_manifest(&destination, &release, "0.6.0")
        .expect_err("an ABI mismatch must be refused");
    assert!(error.to_string().contains("abi_version"), "{error}");

    // A missing manifest is refused, not treated as compatible.
    let empty = root.join("engines").join("win64-master-empty");
    std::fs::create_dir_all(&empty).expect("bundle dir");
    let mut missing = release.clone();
    missing.engine_id = String::from("win64-master-empty");
    let error = crate::catalog::verify_unpacked_manifest(&empty, &missing, "0.6.0")
        .expect_err("a missing manifest must be refused");
    assert!(error.to_string().contains("manifest"), "{error}");
}

#[test]
fn rejected_unpack_cleanup_keeps_a_forged_second_tree() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let release = engine("win64-master-20261202T000000Z", HostOs::current());
    let destination = root.join("engines").join(&release.engine_id);

    // The tree this unpack wrote, with the manifest identity recorded
    // before verification runs.
    let mut rejected = bundle_manifest(&release.engine_id);
    rejected.min_launcher_version = Some(String::from("99.0.0"));
    write_bundle_manifest(root, &rejected);
    let recorded = crate::catalog::manifest_identity(&destination);
    assert!(recorded.is_some(), "fixture manifest must be readable");

    // A concurrent install commits a good tree at the same destination
    // after the install lock was released. Cleanup must not delete it.
    let mut forged = bundle_manifest(&release.engine_id);
    forged.min_launcher_version = Some(String::from("0.1.0"));
    std::fs::write(
        destination.join("manifest.json"),
        serde_json::to_string(&forged).expect("manifest json"),
    )
    .expect("forge manifest");
    std::fs::write(destination.join("forged.marker"), b"other install").expect("marker");
    crate::catalog::discard_rejected_unpack(&destination, recorded);
    assert!(
        destination.exists(),
        "a tree a concurrent install committed must survive cleanup"
    );
    assert!(destination.join("forged.marker").exists());

    // Its own unchanged tree is still removed.
    let recorded = crate::catalog::manifest_identity(&destination);
    crate::catalog::discard_rejected_unpack(&destination, recorded);
    assert!(!destination.exists(), "the recorded tree is removed");

    // A manifest missing from the start is never a concurrent install's, so
    // a failed unpack with no recorded identity is cleaned up as well.
    std::fs::create_dir_all(&destination).expect("dir");
    std::fs::write(destination.join("qemu.bin"), b"partial").expect("unpacked file");
    crate::catalog::discard_rejected_unpack(&destination, None);
    assert!(
        !destination.exists(),
        "a manifest-less failed unpack is cleaned up"
    );
}

/// A genuinely failed unpack that produced no (or an unreadable) manifest is
/// cleaned up even though there is no recorded identity to compare: nothing a
/// concurrent install could have replaced existed, so the tree is certainly
/// the failed unpack's own.
#[test]
fn a_manifest_less_failed_unpack_is_cleaned_up() {
    let directory = tempfile::tempdir().expect("temp dir");
    let destination = directory.path().join("engines").join("win64-master-broken");
    std::fs::create_dir_all(&destination).expect("bundle dir");
    std::fs::write(destination.join("qemu.bin"), b"partial").expect("unpacked file");
    crate::catalog::discard_rejected_unpack(&destination, None);
    assert!(
        !destination.exists(),
        "a manifest-less failed unpack is cleaned up"
    );
}

/// A refused unpack whose manifest identity still matches at cleanup time is
/// removed; a replaced or vanished manifest (another install's tree) keeps it.
#[test]
fn rejected_unpack_cleanup_is_guarded_by_the_recorded_manifest_identity() {
    let directory = tempfile::tempdir().expect("temp dir");
    let destination = directory.path().join("engines").join("win64-master-id");
    std::fs::create_dir_all(&destination).expect("bundle dir");
    std::fs::write(destination.join("manifest.json"), b"{\"engine_id\":\"a\"}").expect("manifest");
    let recorded = crate::catalog::manifest_identity(&destination).expect("snapshot identity");

    // The manifest is replaced by a concurrent install: the tree survives.
    std::fs::write(destination.join("manifest.json"), b"{\"engine_id\":\"b\"}").expect("replaced");
    crate::catalog::discard_rejected_unpack(&destination, Some(recorded));
    assert!(
        destination.exists(),
        "a replaced tree belongs to another install"
    );

    // An unchanged manifest is still removed.
    std::fs::write(destination.join("manifest.json"), b"{\"engine_id\":\"b\"}").expect("manifest");
    let recorded = crate::catalog::manifest_identity(&destination).expect("snapshot identity");
    crate::catalog::discard_rejected_unpack(&destination, Some(recorded));
    assert!(!destination.exists(), "the recorded tree is removed");
}

#[test]
fn install_refuses_incompatible_release_before_downloading() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();

    let mut future = engine("win64-master-future", HostOs::current());
    future.min_launcher_version = Some(String::from("99.0.0"));
    let error = install_with_cancel(
        root,
        &future,
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .expect_err("a too-new minimum must refuse before any download");
    assert!(
        error.to_string().contains("requires launcher >= 99.0.0"),
        "{error}"
    );
    assert!(
        !root
            .join("cache")
            .join("win64-master-future.tar.zst.part")
            .exists(),
        "nothing was downloaded"
    );

    let mut future_abi = engine("win64-master-future-abi", HostOs::current());
    future_abi.abi_version = reims_platform::adapter::LATEST_ABI + 1;
    let error = install_with_cancel(
        root,
        &future_abi,
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
    )
    .expect_err("an out-of-range ABI must refuse before any download");
    assert!(error.to_string().contains("abi_version"), "{error}");
}

#[test]
fn resolve_prefers_recorded_then_installed_then_any_channel_build() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let host = HostOs::current();
    let mut plain = engine("win64-master-plain", host);
    let installed = engine("win64-master-installed", host);
    let mut dev = engine("win64-development-new", host);
    dev.channel = Channel::Development;
    plain.channel = Channel::Master;
    let engines = vec![plain, installed, dev];
    write_installed_bundle(root, "win64-master-installed");

    // preference: installed build on the channel beats the earlier plain one
    assert_eq!(
        preferred_engine_index(&engines, root, Channel::Master),
        Some(1)
    );
    assert_eq!(
        resolve_engine_id(root, Channel::Master, &engines).as_deref(),
        Some("win64-master-installed")
    );
    // nothing installed/requested on Development falls back to its first build
    assert_eq!(
        resolve_engine_id(root, Channel::Development, &engines).as_deref(),
        Some("win64-development-new")
    );

    // a recorded engine (bundle present) wins over every catalog entry,
    // even with an empty catalog slice
    let vm_dir = root.join("vms").join(DEFAULT_VM);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("engine.id"), "win64-master-installed\n").expect("engine.id");
    assert_eq!(
        resolve_engine_id(root, Channel::Master, &[]).as_deref(),
        Some("win64-master-installed")
    );

    // The recorded engine follows the named VM, not the default one:
    // boot can bind to another running VM and must act through its engine.
    write_installed_bundle(root, "win64-master-other");
    let other_dir = root.join("vms").join("other-vm");
    std::fs::create_dir_all(&other_dir).expect("vm dir");
    std::fs::write(other_dir.join("engine.id"), "win64-master-other\n").expect("engine.id");
    assert_eq!(
        installed_engine_id(root, "other-vm", Channel::Master, &[]).as_deref(),
        Some("win64-master-other")
    );
    assert_eq!(
        installed_engine_id(root, DEFAULT_VM, Channel::Master, &[]).as_deref(),
        Some("win64-master-installed")
    );
}

#[test]
fn load_rejects_broken_index() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("index.json");
    assert!(load(&path).is_err(), "missing index must fail");
    std::fs::write(&path, b"{ not json").expect("write index");
    assert!(load(&path).is_err(), "truncated index must fail");
    std::fs::write(
        &path,
        br#"{"schema_version":1,"engines":[{"engine_id":"nope","os":"windows","channel":"master","abi_version":1,"archive_sha256":"short","archive_size":1,"url":"http://insecure","supported_macos_range":"26.4+"}]}"#,
    )
    .expect("write index");
    assert!(load(&path).is_err(), "invalid contract must fail");
}

#[test]
fn fetch_rejects_oversized_index() {
    let oversized = "x".repeat(MAX_INDEX_BYTES + 1);
    let error = parse_index(&oversized).expect_err("oversized index");
    assert!(error.to_string().contains("too large"), "{error}");
    let boundary = "x".repeat(MAX_INDEX_BYTES);
    let error = parse_index(&boundary).expect_err("garbage index at the size limit");
    assert!(!error.to_string().contains("too large"), "{error}");
    assert!(parse_index(r#"{"schema_version":1,"engines":[]}"#).is_ok());
}

#[test]
fn install_cancel_leaves_part_file_and_reports() {
    let directory = tempfile::tempdir().expect("temp dir");
    let partial = directory.path().join("win64-master-a.tar.zst.part");
    let cancel = Arc::new(AtomicBool::new(false));
    let downloaded = Arc::new(AtomicU64::new(0));
    let mut file = File::create(&partial).expect("create part");
    let mut reader =
        reims_testkit::CancellingReader::new(b"engine-archive-bytes", Arc::clone(&cancel));
    let error = crate::http::copy_body(&mut reader, &mut file, &downloaded, 0, &cancel, |_| {})
        .expect_err("cancel must stop the copy");
    assert!(
        matches!(error, crate::error::AppError::Cancelled),
        "cancel must surface the typed variant, got {error:?}"
    );
    assert_eq!(error.to_string(), "cancelled by user");
    drop(file);
    assert_eq!(
        downloaded.load(Ordering::Relaxed),
        b"engine-archive-bytes".len() as u64
    );
    assert_eq!(
        std::fs::read(&partial).expect("read part"),
        b"engine-archive-bytes"
    );
}

#[test]
fn changelog_parser_property() {
    let fragments = [
        "",
        "# Engine changelog",
        "Range: `a` → HEAD",
        "### Summary",
        "## ",
        "## x",
        "## a · b",
        "## · ",
        "##  ·  ",
        "body · line",
        "\u{1F600}",
        "###",
    ];
    for left in fragments {
        for right in fragments {
            let raw = format!("{left}\n{right}");
            let _ = parse_changelog(&raw);
            let _ = changelog_summary(&raw);
        }
    }
    for index in 0..64_u32 {
        let sha = format!("sha{index:02}");
        let raw = format!(
            "# Engine changelog\n\n## {sha} · 2026-11-{:02}T12:00:00Z\n\n### Subject {index}\n\nBody {index}.\n",
            index % 28 + 1
        );
        let entries = parse_changelog(&raw);
        assert_eq!(entries.len(), 1, "{raw}");
        assert_eq!(entries[0].sha, sha);
        assert_eq!(entries[0].subject, format!("Subject {index}"));
        assert_eq!(entries[0].body, format!("Body {index}."));
        assert!(entries[0].date.starts_with("2026-11-"));
    }
}

#[test]
fn supports_macos_table() {
    let cases = [
        ("26", "26", true),
        ("26", "26.0", false),
        ("26.4.1", "26.4.1", true),
        ("26.4.1", "26.4", false),
        ("26.4+", "26.4", true),
        ("26.4+", "26.4.1", true),
        ("26.4+", "27.1", true),
        ("26.4+", "26.3", false),
        ("26.4+", "garbage", false),
        ("garbage+", "26.4", false),
        ("26.4-Beta", "26.4-beta", true),
        ("26.4-Beta", "26.4", false),
    ];
    for (range, version, expected) in cases {
        let mut release = engine("host-master-aaa", HostOs::current());
        release.supported_macos_range = String::from(range);
        assert_eq!(
            supports_macos_range(&release.supported_macos_range, version),
            expected,
            "range {range:?} version {version:?}"
        );
    }
}
