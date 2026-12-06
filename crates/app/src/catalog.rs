//! Reading and presenting the engine catalog shown in the launcher.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::fsutil;
use reims_core::prelude::{
    Channel, EngineIndex, EngineManifest, EngineRelease, HostOs, MONTH_ABBR, Validate, load_json,
    parse_json, size,
};
use reims_engine_mgr::{DEFAULT_VM, engine_dir, unpack_tar_zst, verify_archive, vm_dir};

/// Release download root; each channel publishes `engines-<channel>/index.json`.
const INDEX_BASE: &str = "https://github.com/Fellmonkey/reims-studio/releases/download";
/// Refuse absurdly large indexes before parsing them.
const MAX_INDEX_BYTES: usize = 1024 * 1024;

/// Loads engines for the current host from a local `index.json`, newest first.
///
/// # Errors
///
/// Returns the contract error when the index is missing or invalid.
pub fn load(path: &Path) -> Result<Vec<EngineRelease>, String> {
    let index: EngineIndex = load_json(path).map_err(|error| error.to_string())?;
    host_engines(index)
}

/// Returns true when an engine bundle is present with a matching manifest.
pub(crate) fn engine_is_installed(root: &Path, engine: &EngineRelease) -> bool {
    let path = engine_dir(root, &engine.engine_id).join("manifest.json");
    load_json::<EngineManifest>(&path).is_ok_and(|manifest| manifest.engine_id == engine.engine_id)
}

/// The engine a VM is recorded to use, from its `engine.id` file.
///
/// The catalog alone is not authoritative: a VM switched to a development
/// build has no entry in the master-channel catalog loaded at startup, and
/// forgetting its engine made every Start fail with an empty engine id.
/// The recorded id counts only while its bundle is present on disk.
pub(crate) fn recorded_engine_id(root: &Path, vm_name: &str) -> Option<String> {
    let recorded = std::fs::read_to_string(vm_dir(root, vm_name).join("engine.id")).ok()?;
    let engine_id = recorded.trim().to_owned();
    if engine_id.is_empty() {
        return None;
    }
    let manifest = engine_dir(root, &engine_id).join("manifest.json");
    manifest.is_file().then_some(engine_id)
}

/// Index the UI should preselect: the first unpacked build on `channel`, else
/// the first build on `channel`. Boot and the CLI share this preference so
/// both surfaces start from the same engine.
pub(crate) fn preferred_engine_index(
    engines: &[EngineRelease],
    root: &Path,
    channel: Channel,
) -> Option<usize> {
    engines
        .iter()
        .position(|engine| engine.channel == channel && engine_is_installed(root, engine))
        .or_else(|| engines.iter().position(|engine| engine.channel == channel))
}

/// The installed engine to act on: the VM's recorded engine when its bundle
/// is present, else the first unpacked build on `channel`.
pub(crate) fn installed_engine_id(
    root: &Path,
    channel: Channel,
    engines: &[EngineRelease],
) -> Option<String> {
    recorded_engine_id(root, DEFAULT_VM).or_else(|| {
        engines
            .iter()
            .find(|engine| engine.channel == channel && engine_is_installed(root, engine))
            .map(|engine| engine.engine_id.clone())
    })
}

/// The engine a headless command should target: [`installed_engine_id`],
/// falling back to the first catalog build on `channel` even before it is
/// unpacked (the caller then reports the missing bundle itself).
pub(crate) fn resolve_engine_id(
    root: &Path,
    channel: Channel,
    engines: &[EngineRelease],
) -> Option<String> {
    installed_engine_id(root, channel, engines).or_else(|| {
        engines
            .iter()
            .find(|engine| engine.channel == channel)
            .map(|engine| engine.engine_id.clone())
    })
}

/// Downloads the release index, caches it locally and returns host engines.
///
/// # Errors
///
/// Returns a network, size or contract error; callers fall back to [`load`].
pub fn fetch(root: &Path, channel: Channel) -> Result<Vec<EngineRelease>, String> {
    let url = index_url(channel);
    let raw = match crate::http::get_with_retry(&url, crate::constants::INDEX_TIMEOUT) {
        Ok(raw) => raw,
        Err(error) => match master_fallback(channel, &error) {
            Some(fallback) => {
                crate::http::get_with_retry(&fallback, crate::constants::INDEX_TIMEOUT).map_err(
                    |fallback_error| {
                        format!(
                            "{channel} catalog unavailable ({error}); {fallback} also failed: {fallback_error}"
                        )
                    },
                )?
            }
            None => return Err(format!("{url}: {error}")),
        },
    };
    let index = parse_index(&raw)?;
    cache(root, raw.as_bytes())?;
    host_engines(index)
}

/// Only `engines-master` is published today. A 404 from another channel means
/// its release was never created, not that the network is down; retry master.
fn master_fallback(channel: Channel, error: &str) -> Option<String> {
    (channel != Channel::Master && error.contains("404")).then(|| index_url(Channel::Master))
}

/// Rejects an implausibly large body before parsing the release index contract.
fn parse_index(raw: &str) -> Result<EngineIndex, String> {
    if raw.len() > MAX_INDEX_BYTES {
        return Err(String::from("release index is too large"));
    }
    parse_json(raw, Path::new("release/index.json")).map_err(|error| error.to_string())
}

/// Release asset for a channel; tags are published as `engines-<channel>`.
fn index_url(channel: Channel) -> String {
    format!("{INDEX_BASE}/engines-{channel}/index.json")
}

/// Writes the downloaded index to the portable folder atomically.
fn cache(root: &Path, raw: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
    fsutil::write_atomic(&root.join("index.json"), raw).map_err(|error| error.to_string())
}

/// Downloads, verifies and unpacks an engine archive into the portable folder.
///
/// `downloaded` is updated as bytes arrive so the UI can show real progress.
///
/// # Errors
///
/// Returns a network, hash or archive error and leaves the partial download
/// in a `.part` file so a retry does not claim the archive is installed.
pub fn install_with_cancel(
    root: &Path,
    engine: &EngineRelease,
    downloaded: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> Result<(), String> {
    let cache = root.join("cache");
    std::fs::create_dir_all(&cache).map_err(|error| error.to_string())?;
    let partial = cache.join(format!("{}.tar.zst.part", engine.engine_id));
    let archive = cache.join(format!("{}.tar.zst", engine.engine_id));

    let agent = crate::http::agent(crate::constants::ARCHIVE_TIMEOUT);
    let mut response = agent
        .get(&engine.url)
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    let mut file = File::create(&partial).map_err(|error| error.to_string())?;
    let mut reader = response.body_mut().as_reader();
    downloaded.store(0, Ordering::Relaxed);
    crate::http::copy_body(&mut reader, &mut file, &downloaded, &cancel, |_| {})?;
    drop(file);

    verify_archive(&partial, &engine.archive_sha256).map_err(|error| error.to_string())?;
    std::fs::rename(&partial, &archive).map_err(|error| error.to_string())?;
    let destination = engine_dir(root, &engine.engine_id);
    unpack_tar_zst(&archive, &destination).map_err(|error| error.to_string())?;
    Ok(())
}

/// Filters an index to the current host and sorts newest build first.
///
/// `built_at` is a UTC timestamp and sorts chronologically; older indexes may
/// lack it, so fall back to ``` engine_id (which sorted correctly when every id
/// was the same shape).
fn host_engines(index: EngineIndex) -> Result<Vec<EngineRelease>, String> {
    index.validate().map_err(|error| error.to_string())?;
    let host = HostOs::current();
    let mut engines: Vec<EngineRelease> = index
        .engines
        .into_iter()
        .filter(|engine| engine.os == host)
        .collect();
    engines.sort_by(|left, right| match (&right.built_at, &left.built_at) {
        (Some(a), Some(b)) => a.cmp(b),
        _ => right.engine_id.cmp(&left.engine_id),
    });
    Ok(engines)
}

/// Human label for the current host OS, shown in engine picker lines.
fn host_os_label() -> &'static str {
    match HostOs::current() {
        HostOs::Windows => "Windows x64",
        HostOs::Linux => "Linux x64",
    }
}

/// Returns the compact one-line label used by the engine picker.
pub fn line(engine: &EngineRelease) -> String {
    format!(
        "{}  ·  {}  ·  {}  ·  {}  ·  macOS {}",
        engine.engine_id,
        host_os_label(),
        engine.channel,
        size(engine.archive_size),
        engine.supported_macos_range
    )
}

/// Formats an ISO-8601 timestamp into a short human date: `2026-11-27T...`
/// becomes `27 Nov 2026`. Unparseable input is returned unchanged.
pub fn human_date(iso: &str) -> String {
    let date = iso.split('T').next().unwrap_or(iso);
    let mut parts = date.split('-');
    let year = parts.next().unwrap_or("");
    let month = parts.next().unwrap_or("");
    let day = parts.next().unwrap_or("");
    match month.parse::<usize>() {
        Ok(index) if (1..=12).contains(&index) => {
            format!("{} {} {}", day, MONTH_ABBR[index - 1], year)
        }
        _ => date.to_owned(),
    }
}

/// Shortens a commit SHA for display: the first eight characters plus an
/// ellipsis, matching the compact copy chips of the engine detail card.
pub fn short_sha(sha: &str) -> String {
    let count = sha.chars().count();
    if count <= 8 {
        sha.to_owned()
    } else {
        let head: String = sha.chars().take(8).collect();
        format!("{head}…")
    }
}

/// One commit entry parsed from the generated changelog Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitEntry {
    /// Short commit SHA.
    pub sha: String,
    /// Author date as published by GitHub.
    pub date: String,
    /// First line of the commit message.
    pub subject: String,
    /// Remaining commit message lines.
    pub body: String,
}

/// Parses `## <sha> · <date>` sections into accordion entries.
pub fn parse_changelog(raw: &str) -> Vec<CommitEntry> {
    let mut entries = Vec::new();
    let mut current: Option<CommitEntry> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            let (sha, date) = rest.split_once(" · ").unwrap_or((rest, ""));
            current = Some(CommitEntry {
                sha: sha.trim().to_string(),
                date: date.trim().to_string(),
                subject: String::new(),
                body: String::new(),
            });
        } else if let Some(entry) = current.as_mut() {
            if let Some(subject) = line.strip_prefix("### ") {
                entry.subject = subject.trim().to_string();
            } else if entry.subject.is_empty() && line.trim().is_empty() {
                continue;
            } else {
                if !entry.body.is_empty() {
                    entry.body.push('\n');
                }
                entry.body.push_str(line);
            }
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    entries.retain(|entry| !entry.sha.is_empty() && !entry.sha.starts_with('#'));
    entries
}

/// Returns the prepared AI summary at the top of a generated changelog.
///
/// The rest of the file is `## sha · date` sections, which the accordion
/// renders separately; the summary must stay above them.
pub fn changelog_summary(raw: &str) -> Option<String> {
    let head = raw.split("\n## ").next().unwrap_or(raw);
    let text = head
        .lines()
        .filter(|line| {
            let line = line.trim();
            !line.is_empty() && !line.starts_with('#') && !line.starts_with("Range:")
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

/// Returns the release page for an engine's download URL.
pub fn release_url(engine: &EngineRelease) -> Option<String> {
    let marker = "/releases/download/";
    let (prefix, rest) = engine.url.split_once(marker)?;
    let tag = rest.split('/').next()?;
    if tag.is_empty() {
        return None;
    }
    Some(format!("{prefix}/releases/tag/{tag}"))
}

/// Returns true when an engine build advertises support for a macOS version.
pub fn supports_macos(engine: &EngineRelease, version: &str) -> bool {
    let range = engine.supported_macos_range.trim();
    if let Some(minimum) = range.strip_suffix('+') {
        let parse = |value: &str| -> Option<(u32, u32)> {
            let mut parts = value.trim().split('.');
            let major = parts.next()?.parse().ok()?;
            let minor = parts.next().unwrap_or("0").parse().ok()?;
            Some((major, minor))
        };
        match (parse(minimum), parse(version)) {
            (Some(min), Some(got)) => got >= min,
            _ => false,
        }
    } else {
        range.eq_ignore_ascii_case(version.trim())
    }
}

#[cfg(test)]
mod tests {
    use crate::catalog::MAX_INDEX_BYTES;
    use crate::catalog::changelog_summary;
    use crate::catalog::fetch;
    use crate::catalog::host_engines;
    use crate::catalog::index_url;
    use crate::catalog::install_with_cancel;
    use crate::catalog::load;
    use crate::catalog::master_fallback;
    use crate::catalog::parse_changelog;
    use crate::catalog::parse_index;
    use crate::catalog::preferred_engine_index;
    use crate::catalog::release_url;
    use crate::catalog::resolve_engine_id;
    use crate::catalog::supports_macos;
    use reims_core::prelude::Channel;
    use reims_core::prelude::EngineIndex;
    use reims_core::prelude::EngineRelease;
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
            Some(String::from("One big change.\nMore detail."))
        );
        assert_eq!(parse_changelog(raw).len(), 1);
    }

    #[test]
    fn unpublished_channels_fall_back_to_master_index() {
        let not_found = "download failed: http status: 404";
        for channel in [Channel::Development, Channel::Patched] {
            assert_eq!(
                master_fallback(channel, not_found),
                Some(String::from(
                    "https://github.com/Fellmonkey/reims-studio/releases/download/engines-master/index.json"
                )),
                "{channel}"
            );
        }
        assert!(master_fallback(Channel::Master, not_found).is_none());
        assert!(master_fallback(Channel::Development, "download failed: dns error").is_none());
    }

    #[test]
    fn every_channel_has_its_own_release_asset() {
        assert_eq!(
            index_url(Channel::Master),
            "https://github.com/Fellmonkey/reims-studio/releases/download/engines-master/index.json"
        );
        assert!(index_url(Channel::Patched).contains("/engines-patched/"));
        assert!(index_url(Channel::Development).contains("/engines-development/"));
    }

    #[test]
    #[ignore = "requires network access to the published release"]
    fn fetches_the_real_release_index() {
        let directory = tempfile::tempdir().expect("temp dir");
        let engines = fetch(directory.path(), Channel::Master).expect("fetch release index");
        assert!(!engines.is_empty());
        assert!(directory.path().join("index.json").exists());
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
        install_with_cancel(
            directory.path(),
            &engine,
            counter.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("install engine");
        assert!(counter.load(Ordering::Relaxed) > 0);
        let bundle = reims_engine_mgr::engine_dir(directory.path(), &engine.engine_id);
        assert!(bundle.join("manifest.json").exists());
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
        engine.url = String::from(
            "https://github.com/owner/repo/releases/download/engines-master/a.tar.zst",
        );
        assert_eq!(
            release_url(&engine).as_deref(),
            Some("https://github.com/owner/repo/releases/tag/engines-master")
        );
    }

    #[test]
    fn macos_range_filters_builds() {
        let mut engine = engine("win64-master-a", HostOs::Windows);
        assert!(supports_macos(&engine, "26.4"));
        assert!(supports_macos(&engine, "27.1"));
        assert!(!supports_macos(&engine, "26.3"));
        engine.supported_macos_range = String::from("26.4");
        assert!(supports_macos(&engine, "26.4"));
        assert!(!supports_macos(&engine, "26.5"));
    }

    fn engine(id: &str, os: HostOs) -> EngineRelease {
        let mut engine = reims_testkit::release();
        engine.engine_id = String::from(id);
        engine.os = os;
        engine.channel = Channel::Master;
        engine.archive_sha256 = "a".repeat(64);
        engine.archive_size = 1;
        engine.url = String::from("https://example.invalid/a.tar.zst");
        engine
    }

    #[test]
    fn host_engines_filters_and_sorts_newest_first() {
        let host = HostOs::current();
        let other = if host == HostOs::Windows {
            HostOs::Linux
        } else {
            HostOs::Windows
        };
        let index = EngineIndex {
            schema_version: 1,
            engines: vec![
                engine("host-master-aaa", host),
                engine("host-master-zzz", host),
                engine("host-development-mmm", host),
                engine("other-master-bbb", other),
            ],
        };
        let engines = host_engines(index).expect("host engines");
        let ids: Vec<&str> = engines.iter().map(|e| e.engine_id.as_str()).collect();
        assert_eq!(
            ids,
            ["host-master-zzz", "host-master-aaa", "host-development-mmm"]
        );
        assert!(engines.iter().all(|engine| engine.os == host));
        let mut descending = ids.clone();
        descending.sort_by(|left, right| right.cmp(left));
        assert_eq!(ids, descending);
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
        manifest.files =
            std::collections::BTreeMap::from([(String::from("bin/qemu"), "a".repeat(64))]);
        manifest.guest_kexts = Vec::new();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).expect("manifest json"),
        )
        .expect("write manifest");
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
        assert!(error.contains("too large"), "{error}");
        let boundary = "x".repeat(MAX_INDEX_BYTES);
        let error = parse_index(&boundary).expect_err("garbage index at the size limit");
        assert!(!error.contains("too large"), "{error}");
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
        let error = crate::http::copy_body(&mut reader, &mut file, &downloaded, &cancel, |_| {})
            .expect_err("cancel must stop the copy");
        assert_eq!(error, "cancelled by user");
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
                supports_macos(&release, version),
                expected,
                "range {range:?} version {version:?}"
            );
        }
    }
}
