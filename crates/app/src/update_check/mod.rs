//! GitHub-release autoupdate for the launcher itself.
//!
//! The flow is split into pure decisions and I/O. Pure pieces — version
//! comparison, asset selection, checksum parsing, check gating, the
//! progress-ring fraction, the download-speed EMA and both install-script
//! builders — live in [`pure`] and [`install`] so they can be unit-tested
//! without a network, a window or a real `current_exe`. The I/O pieces in
//! [`fetch`] fetch the latest release from the GitHub API, stream the
//! platform asset into `cache/update/`, verify it against the release
//! `SHA256SUMS` asset and stage the replacement next to the running
//! executable.

mod fetch;
mod install;
mod pure;

use std::path::PathBuf;
use std::time::Duration;

pub(crate) use fetch::{download_update, fetch_candidate};
pub(crate) use install::{cache_update_dir, prepare_install};
pub(crate) use pure::{UpdateChannel, is_dismissed, ring_fraction, ring_percent, should_check};

/// Whether the process was started from an AppImage: the AppImage runtime
/// exports the absolute `.AppImage` file path in `APPIMAGE`, and the mounted
/// executable under `/tmp/.mount_*` is a temporary read-only copy.
pub(crate) fn running_as_appimage() -> bool {
    cfg!(target_os = "linux") && crate::fsutil::appimage_path().is_some()
}

/// Endpoint returning the newest published release, checksums included.
pub(crate) const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Fellmonkey/reims-studio/releases/latest";

/// Endpoint listing recent releases for the prerelease channels: the
/// `latest` endpoint never returns a prerelease, so `alpha`/`dev` filter
/// this list by tag suffix instead. Only the newest page is read: a
/// channel tracks recent builds by design, so an older prerelease beyond
/// the page is not offered.
pub(crate) const RELEASES_URL: &str =
    "https://api.github.com/repos/Fellmonkey/reims-studio/releases?per_page=30";

/// How often a background check may run once the first one has happened.
pub(crate) const CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// How long to wait after boot before the first check: long enough for the
/// window and boot-time host checks to settle. Time-based (not tick-count)
/// because the tick cadence slows down while the launcher is idle.
pub(crate) const BOOT_CHECK_DELAY: Duration = Duration::from_secs(10);

/// One downloadable update: a newer release plus the assets needed to fetch
/// and verify it. Built by [`candidate_from_release`] from API JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateCandidate {
    /// Version from the release tag with any leading `v` stripped, e.g. `0.1.2`.
    pub version: String,
    /// File name of the platform asset, e.g. `reims-studio-windows-x64.exe`.
    pub asset_name: String,
    /// Download URL of the platform asset.
    pub asset_url: String,
    /// Size of the platform asset in bytes, or `0` when the release omits it.
    pub asset_size: u64,
    /// Download URL of the `SHA256SUMS` asset, or `None` when the release
    /// ships none. The download refuses to start without checksums.
    pub checksum_url: Option<String>,
}

/// State of the floating update card, mirrored into the app state. The card
/// renders for every variant except [`UpdateState::Idle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdateState {
    /// No update is on offer (up to date, dismissed, or not checked yet).
    Idle,
    /// A newer release was found and verified nothing yet.
    Available {
        /// The release that can be downloaded.
        candidate: UpdateCandidate,
    },
    /// The candidate asset is streaming to the cache directory.
    Downloading {
        /// The release being downloaded.
        candidate: UpdateCandidate,
    },
    /// The asset downloaded and passed checksum verification; installing is
    /// a separate, explicit step.
    Ready {
        /// The release that was downloaded.
        candidate: UpdateCandidate,
        /// Downloaded (and verified) file inside `cache/update/`.
        path: PathBuf,
    },
    /// The last download or install attempt failed; the card stays visible
    /// with the reason and a retry action. The candidate rides along so
    /// Retry needs no second source of truth in the app state.
    Failed {
        /// Why the attempt failed, shown on the card.
        message: String,
        /// Release that can be retried, when the failure had one.
        candidate: Option<UpdateCandidate>,
    },
}

impl UpdateState {
    /// Version currently on offer, when any variant carries one.
    pub(crate) fn version(&self) -> Option<&str> {
        self.candidate().map(|candidate| candidate.version.as_str())
    }

    /// Release currently on offer, including one kept for Retry after a
    /// failed download.
    pub(crate) fn candidate(&self) -> Option<&UpdateCandidate> {
        match self {
            Self::Idle => None,
            Self::Available { candidate } | Self::Downloading { candidate } => Some(candidate),
            Self::Ready { candidate, .. } => Some(candidate),
            Self::Failed { candidate, .. } => candidate.as_ref(),
        }
    }

    /// Whether an update download is streaming right now.
    pub(crate) fn is_downloading(&self) -> bool {
        matches!(self, Self::Downloading { .. })
    }

    /// Whether a fresh background check may replace this state. Only `Idle`
    /// is replaceable: an offered, downloading or ready update must not be
    /// clobbered by a periodic re-check, and dismissing returns to `Idle`.
    pub(crate) fn is_checkable(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    use super::fetch::copy_update_body;
    use super::install::{
        find_update_binary, linux_install_script, ps_quote, sh_quote, staged_path,
        windows_install_script,
    };
    use super::pure::{
        MAX_RELEASE_BYTES, asset_name_for_host, asset_name_for_host_format, candidate_from_release,
        candidate_from_release_with, checksum_name_for_os, compare_versions, ema_speed_bps,
        is_dismissed, is_newer, parse_checksum, parse_latest_release, parse_latest_release_with,
        parse_version, ring_fraction, ring_percent, should_check,
    };
    use reims_core::prelude::{HostArch, HostOs};

    use super::{
        BOOT_CHECK_DELAY, CHECK_INTERVAL, UpdateCandidate, UpdateState, cache_update_dir,
        download_update,
    };

    fn candidate(version: &str) -> UpdateCandidate {
        UpdateCandidate {
            version: version.to_owned(),
            asset_name: String::from("reims-studio-windows-x64.exe"),
            asset_url: String::from("https://example.invalid/reims-studio-windows-x64.exe"),
            asset_size: 42,
            checksum_url: Some(String::from("https://example.invalid/SHA256SUMS")),
        }
    }

    fn release(tag: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                {
                    "name": "reims-studio-windows-x64.exe",
                    "browser_download_url": "https://example.invalid/reims-studio-windows-x64.exe",
                    "size": 42
                },
                {
                    "name": "reims-studio-linux-x64.tar.gz",
                    "browser_download_url": "https://example.invalid/reims-studio-linux-x64.tar.gz",
                    "size": 43
                },
                {
                    "name": "reims-studio-linux-x64.AppImage",
                    "browser_download_url": "https://example.invalid/reims-studio-linux-x64.AppImage",
                    "size": 46
                },
                {
                    "name": "reims-studio-windows-arm64-beta.exe",
                    "browser_download_url": "https://example.invalid/reims-studio-windows-arm64-beta.exe",
                    "size": 44
                },
                {
                    "name": "reims-studio-linux-arm64-beta.tar.gz",
                    "browser_download_url": "https://example.invalid/reims-studio-linux-arm64-beta.tar.gz",
                    "size": 45
                },
                {
                    "name": "reims-studio-linux-arm64-beta.AppImage",
                    "browser_download_url": "https://example.invalid/reims-studio-linux-arm64-beta.AppImage",
                    "size": 47
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": "https://example.invalid/SHA256SUMS",
                    "size": 200
                },
                {
                    "name": "index.json",
                    "browser_download_url": "https://example.invalid/index.json",
                    "size": 10
                }
            ]
        })
    }

    #[test]
    fn version_compare_ignores_unparseable_and_missing_parts() {
        assert_eq!(
            compare_versions("v0.1.2", "0.1.2"),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(
            compare_versions("0.1", "0.1.0"),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(
            compare_versions("v1.0", "0.9.9"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_versions("0.9.9", "v1.0"),
            Some(std::cmp::Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.10.0", "0.9.9"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_versions("  v2  ", "1.9"),
            Some(std::cmp::Ordering::Greater)
        );
        for garbage in [
            "",
            "v",
            "engines-master",
            "0.1.x",
            "0..1",
            "0.1-",
            ".1",
            "1.",
        ] {
            assert_eq!(parse_version(garbage), None, "{garbage:?}");
            assert_eq!(compare_versions(garbage, "0.1.0"), None, "{garbage:?}");
            assert!(!is_newer(garbage, "0.1.0"), "{garbage:?}");
        }
        assert!(is_newer("v0.2.0", "0.1.1"));
        assert!(!is_newer("v0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
    }

    #[test]
    fn asset_selection_picks_the_published_names_per_host() {
        // x86_64 names are the long-published ones and must stay EXACTLY
        // unchanged.
        assert_eq!(
            asset_name_for_host(HostOs::Windows, HostArch::X86_64),
            Some("reims-studio-windows-x64.exe")
        );
        assert_eq!(
            asset_name_for_host(HostOs::Linux, HostArch::X86_64),
            Some("reims-studio-linux-x64.tar.gz")
        );
        // arm64 builds are published as beta assets.
        assert_eq!(
            asset_name_for_host(HostOs::Windows, HostArch::Aarch64),
            Some("reims-studio-windows-arm64-beta.exe")
        );
        assert_eq!(
            asset_name_for_host(HostOs::Linux, HostArch::Aarch64),
            Some("reims-studio-linux-arm64-beta.tar.gz")
        );
        // One merged SHA256SUMS for every platform; each OS selects its own
        // line from it by asset name (see parse_checksum tests).
        assert_eq!(checksum_name_for_os(HostOs::Windows), "SHA256SUMS");
        assert_eq!(checksum_name_for_os(HostOs::Linux), "SHA256SUMS");
        // An AppImage build updates the `.AppImage` asset on x86_64 Linux and
        // has no AppImage asset anywhere else.
        assert_eq!(
            asset_name_for_host_format(HostOs::Linux, HostArch::X86_64, true),
            Some("reims-studio-linux-x64.AppImage")
        );
        assert_eq!(
            asset_name_for_host_format(HostOs::Linux, HostArch::X86_64, false),
            Some("reims-studio-linux-x64.tar.gz")
        );
        assert_eq!(
            asset_name_for_host_format(HostOs::Windows, HostArch::X86_64, true),
            None
        );
        assert_eq!(
            asset_name_for_host_format(HostOs::Linux, HostArch::Aarch64, true),
            Some("reims-studio-linux-arm64-beta.AppImage")
        );
        assert_eq!(
            asset_name_for_host_format(HostOs::Linux, HostArch::Aarch64, false),
            Some("reims-studio-linux-arm64-beta.tar.gz")
        );
        // An OS name with no HostOs spelling stays quiet at the
        // string boundary (`parse_latest_release` converts it).
        assert!(
            parse_latest_release(&release("v0.2.0").to_string(), "macos", "x86_64", "0.1.1")
                .is_ok_and(|found| found.is_none())
        );
        // An unknown architecture is quiet too: no candidate, no error.
        assert!(
            parse_latest_release(
                &release("v0.2.0").to_string(),
                "windows",
                "riscv64",
                "0.1.1"
            )
            .is_ok_and(|found| found.is_none())
        );

        let windows = candidate_from_release(
            &release("v0.2.0"),
            HostOs::Windows,
            HostArch::X86_64,
            "0.1.1",
        )
        .expect("windows candidate");
        assert_eq!(windows.version, "0.2.0");
        assert_eq!(windows.asset_name, "reims-studio-windows-x64.exe");
        assert_eq!(windows.asset_size, 42);
        assert_eq!(
            windows.checksum_url.as_deref(),
            Some("https://example.invalid/SHA256SUMS")
        );

        let linux =
            candidate_from_release(&release("v0.2.0"), HostOs::Linux, HostArch::X86_64, "0.1.1")
                .expect("linux candidate");
        assert_eq!(linux.asset_name, "reims-studio-linux-x64.tar.gz");
        assert_eq!(linux.asset_size, 43);
        assert_eq!(
            linux.checksum_url.as_deref(),
            Some("https://example.invalid/SHA256SUMS")
        );

        let windows_arm = candidate_from_release(
            &release("v0.2.0"),
            HostOs::Windows,
            HostArch::Aarch64,
            "0.1.1",
        )
        .expect("windows arm64 candidate");
        assert_eq!(
            windows_arm.asset_name,
            "reims-studio-windows-arm64-beta.exe"
        );
        assert_eq!(windows_arm.asset_size, 44);
        let linux_arm = candidate_from_release(
            &release("v0.2.0"),
            HostOs::Linux,
            HostArch::Aarch64,
            "0.1.1",
        )
        .expect("linux arm64 candidate");
        assert_eq!(linux_arm.asset_name, "reims-studio-linux-arm64-beta.tar.gz");
        assert_eq!(linux_arm.asset_size, 45);

        assert!(
            candidate_from_release(
                &release("v0.1.1"),
                HostOs::Windows,
                HostArch::X86_64,
                "0.1.1"
            )
            .is_none()
        );
        assert!(
            candidate_from_release(
                &release("v0.1.0"),
                HostOs::Windows,
                HostArch::X86_64,
                "0.1.1"
            )
            .is_none()
        );
        assert!(
            candidate_from_release(
                &release("nightly"),
                HostOs::Windows,
                HostArch::X86_64,
                "0.1.1"
            )
            .is_none()
        );

        let appimage = candidate_from_release_with(
            &release("v0.2.0"),
            HostOs::Linux,
            HostArch::X86_64,
            "0.1.1",
            true,
        )
        .expect("AppImage candidate");
        assert_eq!(appimage.asset_name, "reims-studio-linux-x64.AppImage");
        assert_eq!(appimage.asset_size, 46);
        let arm_appimage = candidate_from_release_with(
            &release("v0.2.0"),
            HostOs::Linux,
            HostArch::Aarch64,
            "0.1.1",
            true,
        )
        .expect("ARM64 AppImage candidate");
        assert_eq!(
            arm_appimage.asset_name,
            "reims-studio-linux-arm64-beta.AppImage"
        );
        assert_eq!(arm_appimage.asset_size, 47);
        assert_eq!(
            parse_latest_release_with(
                &release("v0.2.0").to_string(),
                "linux",
                "x86_64",
                "0.1.1",
                true,
            )
            .expect("valid body")
            .expect("candidate")
            .asset_name,
            "reims-studio-linux-x64.AppImage"
        );
        let mut no_appimage = release("v0.2.0");
        no_appimage["assets"]
            .as_array_mut()
            .expect("assets")
            .retain(|asset| asset["name"] != "reims-studio-linux-x64.AppImage");
        assert!(
            candidate_from_release_with(
                &no_appimage,
                HostOs::Linux,
                HostArch::X86_64,
                "0.1.1",
                true
            )
            .is_none(),
            "an AppImage build never falls back to the tarball updater"
        );
    }

    #[test]
    fn candidate_without_platform_asset_or_checksums_is_handled() {
        let mut no_asset = release("v0.2.0");
        no_asset["assets"]
            .as_array_mut()
            .expect("assets")
            .retain(|asset| asset["name"] != "reims-studio-windows-x64.exe");
        assert!(
            candidate_from_release(&no_asset, HostOs::Windows, HostArch::X86_64, "0.1.1").is_none()
        );

        // Missing checksums still produce a candidate; the download fails
        // fast instead of streaming an unverifiable binary.
        let mut no_sums = release("v0.2.0");
        no_sums["assets"]
            .as_array_mut()
            .expect("assets")
            .retain(|asset| asset["name"] != "SHA256SUMS");
        let candidate =
            candidate_from_release(&no_sums, HostOs::Windows, HostArch::X86_64, "0.1.1")
                .expect("candidate without checksums");
        assert_eq!(candidate.checksum_url, None);

        let no_url = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [{"name": "reims-studio-windows-x64.exe", "size": 1}]
        });
        assert!(
            candidate_from_release(&no_url, HostOs::Windows, HostArch::X86_64, "0.1.1").is_none()
        );
    }

    #[test]
    fn parse_latest_release_rejects_oversized_and_invalid_bodies() {
        let found =
            parse_latest_release(&release("v0.2.0").to_string(), "windows", "x86_64", "0.1.1")
                .expect("valid body")
                .expect("candidate");
        assert_eq!(found.version, "0.2.0");
        assert!(parse_latest_release("not json", "windows", "x86_64", "0.1.1").is_err());
        let oversized = "x".repeat(MAX_RELEASE_BYTES + 1);
        let error = parse_latest_release(&oversized, "windows", "x86_64", "0.1.1")
            .expect_err("oversized body");
        assert!(error.contains("too large"), "{error}");
    }

    #[test]
    fn checksum_parse_finds_the_named_line_only() {
        let text = "A".repeat(64)
            + "  reims-studio-windows-x64.exe\n"
            + &"b".repeat(64)
            + " *reims-studio-linux-x64.tar.gz\n"
            + "not-a-digest  reims-studio.exe\n"
            + &"c".repeat(63)
            + "  short.exe\n";
        assert_eq!(
            parse_checksum(&text, "reims-studio-windows-x64.exe").as_deref(),
            Some("a".repeat(64).as_str())
        );
        assert_eq!(
            parse_checksum(&text, "reims-studio-linux-x64.tar.gz").as_deref(),
            Some("b".repeat(64).as_str())
        );
        assert_eq!(parse_checksum(&text, "reims-studio.exe"), None);
        assert_eq!(parse_checksum(&text, "short.exe"), None);
        assert_eq!(parse_checksum(&text, "missing.exe"), None);
        assert_eq!(parse_checksum("", "reims-studio-windows-x64.exe"), None);
    }

    #[test]
    fn check_gating_respects_boot_delay_interval_and_state() {
        let idle = UpdateState::Idle;
        let downloading = UpdateState::Downloading {
            candidate: candidate("0.2.0"),
        };
        let booted = Duration::from_secs(3600);
        // Disabled, pending or mid-download: never due.
        assert!(!should_check(false, None, booted, false, &idle));
        assert!(!should_check(true, None, booted, true, &idle));
        assert!(!should_check(
            true,
            Some(CHECK_INTERVAL),
            booted,
            false,
            &downloading
        ));
        // First check waits for the boot delay.
        assert!(!should_check(
            true,
            None,
            BOOT_CHECK_DELAY - Duration::from_secs(1),
            false,
            &idle
        ));
        assert!(should_check(true, None, BOOT_CHECK_DELAY, false, &idle));
        // Later checks wait a full interval since the previous attempt.
        assert!(!should_check(
            true,
            Some(CHECK_INTERVAL - Duration::from_secs(1)),
            booted,
            false,
            &idle
        ));
        assert!(should_check(
            true,
            Some(CHECK_INTERVAL),
            booted,
            false,
            &idle
        ));
        // A dismissed version stays hidden until a newer one is checked.
        assert!(is_dismissed(&candidate("0.2.0"), Some("0.2.0")));
        assert!(!is_dismissed(&candidate("0.3.0"), Some("0.2.0")));
        assert!(!is_dismissed(&candidate("0.2.0"), None));
    }

    #[test]
    fn ring_fraction_clamps_and_guards_a_zero_total() {
        assert_eq!(ring_fraction(0, 0), 0.0);
        assert_eq!(ring_fraction(5, 0), 0.0);
        assert_eq!(ring_fraction(0, 4), 0.0);
        assert_eq!(ring_fraction(4, 4), 1.0);
        assert_eq!(ring_fraction(9, 4), 1.0);
        assert!((ring_fraction(1, 3) - 1.0 / 3.0).abs() < 0.001);
        assert_eq!(ring_percent(0.0), 0);
        assert_eq!(ring_percent(0.456), 45);
        assert_eq!(ring_percent(1.0), 100);
        assert_eq!(ring_percent(2.5), 100);
        assert_eq!(ring_percent(-1.0), 0);
    }

    #[test]
    fn ema_speed_seeds_then_smooths_towards_each_chunk() {
        // 1024 bytes in 1 s seeds at 1024 B/s.
        assert!((ema_speed_bps(0.0, 1024, Duration::from_secs(1)) - 1024.0).abs() < 0.001);
        // Zero elapsed or an empty chunk keep the previous estimate.
        assert_eq!(ema_speed_bps(500.0, 1024, Duration::ZERO), 500.0);
        assert_eq!(ema_speed_bps(500.0, 0, Duration::from_secs(1)), 500.0);
        assert_eq!(ema_speed_bps(-5.0, 0, Duration::from_secs(1)), 0.0);
        // 2048 B/s sample against a 1024 B/s estimate moves 20% of the gap.
        let smoothed = ema_speed_bps(1024.0, 2048, Duration::from_secs(1));
        assert!(
            (smoothed - (1024.0 * 0.8 + 2048.0 * 0.2)).abs() < 0.001,
            "{smoothed}"
        );
    }

    #[test]
    fn staged_path_appends_new_next_to_the_exe() {
        let staged = staged_path(Path::new("reims-studio.exe"));
        assert!(
            staged.to_string_lossy().ends_with("reims-studio.exe.new"),
            "{staged:?}"
        );
        let nested = staged_path(Path::new("folder/reims-studio"));
        assert!(
            nested.to_string_lossy().ends_with("reims-studio.new"),
            "{nested:?}"
        );
        assert_eq!(
            cache_update_dir(Path::new("root")).join("reims-studio-windows-x64.exe"),
            Path::new("root/cache/update/reims-studio-windows-x64.exe")
        );
    }

    #[test]
    fn windows_script_waits_moves_relaunches_and_self_deletes() {
        let staged = PathBuf::from("C:/Reims/reims-studio.exe.new");
        let exe = PathBuf::from("C:/Reims/reims-studio.exe");
        let script = windows_install_script(4321, &staged, &exe);
        assert!(script.contains("Wait-Process -Id 4321"), "{script}");
        assert!(script.contains("Move-Item -Force -LiteralPath"), "{script}");
        assert!(script.contains("Start-Process -FilePath"), "{script}");
        assert!(script.contains("$PSCommandPath"), "{script}");
        // Apostrophes in paths are doubled for PowerShell single quotes.
        let quoted = ps_quote(Path::new("C:/it's here/app.exe"));
        assert_eq!(quoted, "'C:/it''s here/app.exe'");
    }

    #[test]
    fn linux_script_waits_moves_and_relaunches_detached() {
        let staged = PathBuf::from("/opt/reims/reims-studio.new");
        let exe = PathBuf::from("/opt/reims/reims-studio");
        let script = linux_install_script(987, &staged, &exe);
        assert!(script.contains("kill -0 987"), "{script}");
        assert!(script.contains("mv -f --"), "{script}");
        assert!(script.contains("rm -f -- \"$0\""), "{script}");
        assert!(script.contains("nohup"), "{script}");
        assert_eq!(sh_quote(Path::new("/opt/it's/app")), "'/opt/it'\\''s/app'");
    }

    #[test]
    fn find_update_binary_prefers_the_exact_name_nested_in_the_archive() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let nested = root.join("reims-studio-linux-x64");
        std::fs::create_dir_all(&nested).expect("nested dir");
        std::fs::write(nested.join("README"), b"docs").expect("readme");
        std::fs::write(nested.join("reims-studio"), b"binary").expect("binary");
        std::fs::write(root.join("reims-studio-linux-x64.tar.gz"), b"archive").expect("archive");
        let found = find_update_binary(root).expect("binary in archive");
        assert_eq!(found, nested.join("reims-studio"));
    }

    #[test]
    fn copy_body_counts_bytes_and_honours_cancel() {
        let directory = tempfile::tempdir().expect("temp dir");
        let partial = directory.path().join("update.exe.part");
        let cancel = Arc::new(AtomicBool::new(false));
        let downloaded = Arc::new(AtomicU64::new(0));
        let speed = Arc::new(AtomicU64::new(0));
        let mut file = File::create(&partial).expect("create part");
        let mut reader = reims_testkit::CancellingReader::new(b"update-bytes", Arc::clone(&cancel));
        let error = copy_update_body(&mut reader, &mut file, &downloaded, &speed, &cancel)
            .expect_err("cancel must stop the copy");
        assert!(
            matches!(error, crate::error::AppError::Cancelled),
            "cancel must surface the typed variant, got {error:?}"
        );
        drop(file);
        assert_eq!(
            downloaded.load(Ordering::Relaxed),
            b"update-bytes".len() as u64
        );
        assert_eq!(std::fs::read(&partial).expect("read part"), b"update-bytes");
    }

    #[test]
    fn download_without_checksums_fails_before_streaming() {
        let mut unusable = candidate("0.2.0");
        unusable.checksum_url = None;
        let directory = tempfile::tempdir().expect("temp dir");
        let error = download_update(
            &unusable,
            &cache_update_dir(directory.path()),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        )
        .expect_err("missing checksums must fail");
        assert!(error.to_string().contains("SHA256SUMS"), "{error}");
    }
}

#[cfg(test)]
mod channel_tests;
