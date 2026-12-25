//! Pure update decisions: version comparison, release-asset selection,
//! checksum parsing, check gating and progress maths. No I/O, no network —
//! everything here is unit-tested directly.

use std::time::Duration;

use reims_core::contracts::is_sha256;
use reims_core::prelude::{HostArch, HostOs};

use super::{BOOT_CHECK_DELAY, CHECK_INTERVAL, UpdateCandidate, UpdateState};

/// Refuse absurdly large release metadata before parsing it.
pub(super) const MAX_RELEASE_BYTES: usize = 1024 * 1024;

/// Weight of the newest chunk sample in the download-speed EMA.
const SPEED_EMA_ALPHA: f64 = 0.2;

/// A parsed release version: dotted numbers plus optional SemVer
/// prerelease identifiers (`0.7.0-alpha.1`).
///
/// Equality is precedence equality, not component equality: `1.0` and
/// `1.0.0` are the same version. `PartialEq` defers to the same
/// [`Version::precedence`] order `Ord` uses, keeping the `Ord`/`Eq`
/// contract that a derived `PartialEq` over the raw components violated.
#[derive(Debug, Clone)]
pub(crate) struct Version {
    numbers: Vec<u64>,
    prerelease: Vec<String>,
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.precedence(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Version {}

impl Version {
    /// SemVer precedence: numeric components first (missing parts are `0`),
    /// then a release outranks its prereleases, then identifiers compare
    /// numerically when both are numbers, numerically before text, and a
    /// shorter equal prefix is lower (`alpha` < `alpha.1`).
    fn precedence(&self, other: &Self) -> std::cmp::Ordering {
        let len = self.numbers.len().max(other.numbers.len());
        for index in 0..len {
            let ordering = self
                .numbers
                .get(index)
                .copied()
                .unwrap_or(0)
                .cmp(&other.numbers.get(index).copied().unwrap_or(0));
            if ordering != std::cmp::Ordering::Equal {
                return ordering;
            }
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => {
                for (left, right) in self.prerelease.iter().zip(&other.prerelease) {
                    let ordering = identifier_cmp(left, right);
                    if ordering != std::cmp::Ordering::Equal {
                        return ordering;
                    }
                }
                self.prerelease.len().cmp(&other.prerelease.len())
            }
        }
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.precedence(other)
    }
}

/// Compares two prerelease identifiers with SemVer rules.
fn identifier_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    match (left.parse::<u64>(), right.parse::<u64>()) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => left.cmp(right),
    }
}

/// Launcher release channel: which GitHub releases the updater considers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UpdateChannel {
    /// Published releases, the default (`releases/latest`).
    #[default]
    Stable,
    /// Prereleases tagged `-alpha…`.
    Alpha,
    /// Prereleases tagged `-dev…`.
    Dev,
}

impl UpdateChannel {
    /// Canonical spelling used in `ui_settings.toml` and CLI output.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Alpha => "alpha",
            Self::Dev => "dev",
        }
    }

    /// Display spelling for UI messages (`Stable`, `Alpha`, `Dev`).
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Alpha => "Alpha",
            Self::Dev => "Dev",
        }
    }

    /// Parses the setting/CLI spelling; `release` and `development` are
    /// accepted aliases, anything else is `None`.
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" | "release" => Some(Self::Stable),
            "alpha" => Some(Self::Alpha),
            "dev" | "development" => Some(Self::Dev),
            _ => None,
        }
    }

    /// Channel a release tag belongs to, or `None` for a suffix no channel
    /// serves (for example `-rc.1`): such releases are never offered.
    pub(crate) fn of_tag(tag: &str) -> Option<Self> {
        let tag = tag.trim().trim_start_matches(['v', 'V']);
        let Some((_, prerelease)) = tag.split_once('-') else {
            return Some(Self::Stable);
        };
        if prerelease.starts_with("alpha") {
            Some(Self::Alpha)
        } else if prerelease.starts_with("dev") {
            Some(Self::Dev)
        } else {
            None
        }
    }

    /// Whether a release tag is offered on this channel.
    pub(crate) fn accepts(self, tag: &str) -> bool {
        Self::of_tag(tag) == Some(self)
    }
}

/// Parses a dotted numeric version, accepting an optional leading `v` and
/// an optional SemVer prerelease/build suffix.
///
/// Returns `None` for empty tags and for any part that is not a plain
/// number, so release tags like `engines-master` are ignored instead of
/// being compared component by component.
pub(crate) fn parse_version(tag: &str) -> Option<Version> {
    let tag = tag.trim();
    let tag = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag);
    if tag.is_empty() {
        return None;
    }
    let tag = tag.split('+').next().unwrap_or(tag);
    let (base, prerelease) = match tag.split_once('-') {
        Some((base, prerelease)) => (base, Some(prerelease)),
        None => (tag, None),
    };
    let numbers = base
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        })
        .collect::<Option<Vec<u64>>>()?;
    let prerelease = match prerelease {
        None => Vec::new(),
        Some(text) => text
            .split('.')
            .map(|part| {
                if part.is_empty()
                    || !part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                {
                    return None;
                }
                Some(part.to_owned())
            })
            .collect::<Option<Vec<String>>>()?,
    };
    Some(Version {
        numbers,
        prerelease,
    })
}

/// Compares two dotted versions numerically, treating missing parts as `0`
/// (`0.1` equals `0.1.0`) and applying SemVer prerelease precedence
/// (`0.7.0-alpha.1` < `0.7.0`). Returns `None` when either side is
/// unparseable.
pub(crate) fn compare_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    Some(parse_version(left)?.precedence(&parse_version(right)?))
}

/// Whether `candidate` is a strictly newer version than `current`.
/// Unparseable tags are never newer.
pub(crate) fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(std::cmp::Ordering::Greater)
}

/// Asset file name published for a host OS and CPU architecture.
///
/// x86_64 keeps the long-published names; arm64 builds are beta assets.
pub(crate) fn asset_name_for_host(os: HostOs, arch: HostArch) -> Option<&'static str> {
    Some(match (os, arch) {
        (HostOs::Windows, HostArch::X86_64) => "reims-studio-windows-x64.exe",
        (HostOs::Linux, HostArch::X86_64) => "reims-studio-linux-x64.tar.gz",
        (HostOs::Windows, HostArch::Aarch64) => "reims-studio-windows-arm64-beta.exe",
        (HostOs::Linux, HostArch::Aarch64) => "reims-studio-linux-arm64-beta.tar.gz",
    })
}

/// Asset file name for the package format the running launcher uses.
///
/// A process started from an AppImage updates the AppImage file itself, so it
/// needs the `.AppImage` asset for its host architecture (both Linux x86_64
/// and ARM64 beta legs publish one); every other format, and every host
/// without an AppImage asset, keeps the portable archive names.
pub(crate) fn asset_name_for_host_format(
    os: HostOs,
    arch: HostArch,
    appimage: bool,
) -> Option<&'static str> {
    if appimage {
        return match (os, arch) {
            (HostOs::Linux, HostArch::X86_64) => Some("reims-studio-linux-x64.AppImage"),
            (HostOs::Linux, HostArch::Aarch64) => Some("reims-studio-linux-arm64-beta.AppImage"),
            _ => None,
        };
    }
    asset_name_for_host(os, arch)
}

/// Checksum asset file name published for a host OS.
/// Releases ship one merged `SHA256SUMS` for every platform (it has been
/// published alongside the per-leg files since v0.1.0, and the per-leg files
/// are no longer uploaded), so both OSes look up the same asset and select
/// their own line from it with [`parse_checksum`].
pub(crate) fn checksum_name_for_os(_os: HostOs) -> &'static str {
    "SHA256SUMS"
}

/// Builds an update candidate from the GitHub `releases/latest` JSON.
///
/// Returns `None` when the tag is unparseable or not newer than `current`,
/// when the OS or architecture is unknown, or when the release has no asset
/// for this host. A release without a checksum asset still yields a
/// candidate (with `checksum_url: None`): the download then fails fast with
/// a clear error instead of streaming an unverifiable binary.
#[cfg(test)]
pub(crate) fn candidate_from_release(
    release: &serde_json::Value,
    os: HostOs,
    arch: HostArch,
    current_version: &str,
) -> Option<UpdateCandidate> {
    candidate_from_release_with(release, os, arch, current_version, false)
}

/// Builds an update candidate for the requested package format (`appimage`
/// picks the `.AppImage` asset when the host has one).
pub(crate) fn candidate_from_release_with(
    release: &serde_json::Value,
    os: HostOs,
    arch: HostArch,
    current_version: &str,
    appimage: bool,
) -> Option<UpdateCandidate> {
    let tag = release.get("tag_name")?.as_str()?.trim();
    if !is_newer(tag, current_version) {
        return None;
    }
    let version = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
        .to_owned();
    let asset_name = asset_name_for_host_format(os, arch, appimage)?;
    let assets = release.get("assets")?.as_array()?;
    let find = |name: &str| {
        assets
            .iter()
            .find(|asset| asset.get("name").and_then(serde_json::Value::as_str) == Some(name))
    };
    let asset = find(asset_name)?;
    let asset_url = asset
        .get("browser_download_url")?
        .as_str()
        .filter(|url| !url.is_empty())?
        .to_owned();
    let asset_size = asset
        .get("size")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let checksum_url = find(checksum_name_for_os(os))
        .and_then(|asset| asset.get("browser_download_url"))
        .and_then(serde_json::Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_owned);
    Some(UpdateCandidate {
        version,
        asset_name: asset_name.to_owned(),
        asset_url,
        asset_size,
        checksum_url,
    })
}

/// Parses the latest-release JSON body into an update candidate.
///
/// # Errors
///
/// Returns a size or JSON error; a merely unparseable/older release is
/// `Ok(None)` and stays quiet.
#[cfg(test)]
pub(crate) fn parse_latest_release(
    raw: &str,
    os: &str,
    arch: &str,
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    parse_latest_release_with(raw, os, arch, current_version, false)
}

/// Parses the latest-release JSON body into an update candidate for the
/// requested package format.
pub(crate) fn parse_latest_release_with(
    raw: &str,
    os: &str,
    arch: &str,
    current_version: &str,
    appimage: bool,
) -> Result<Option<UpdateCandidate>, String> {
    if raw.len() > MAX_RELEASE_BYTES {
        return Err(String::from("release metadata is too large"));
    }
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|error| format!("release metadata is invalid: {error}"))?;
    // The fetch boundary still hands over `std::env::consts` spellings
    // (`fetch_latest_candidate`'s callers); convert once here. An unknown
    // OS or architecture name (macos, riscv64, ...) stays quiet
    // (`Ok(None)`), exactly as the old string match read it.
    let Ok(os) = os.parse::<HostOs>() else {
        return Ok(None);
    };
    let Ok(arch) = arch.parse::<HostArch>() else {
        return Ok(None);
    };
    Ok(candidate_from_release_with(
        &value,
        os,
        arch,
        current_version,
        appimage,
    ))
}

/// Picks the newest release the channel serves from a `releases` list JSON.
///
/// Drafts and tags outside the channel (a stable channel never offers a
/// prerelease, `alpha` only `-alpha…`, `dev` only `-dev…`) are skipped, as
/// are releases without an asset for this host or not newer than
/// `current_version` (all handled by [`candidate_from_release`]).
#[cfg(test)]
pub(crate) fn candidate_from_releases(
    releases: &serde_json::Value,
    channel: UpdateChannel,
    os: HostOs,
    arch: HostArch,
    current_version: &str,
) -> Option<UpdateCandidate> {
    candidate_from_releases_with(releases, channel, os, arch, current_version, false)
}

/// Picks the newest release the channel serves for the requested package
/// format (see `candidate_from_release_with`).
pub(crate) fn candidate_from_releases_with(
    releases: &serde_json::Value,
    channel: UpdateChannel,
    os: HostOs,
    arch: HostArch,
    current_version: &str,
    appimage: bool,
) -> Option<UpdateCandidate> {
    let releases = releases.as_array()?;
    let mut best: Option<(Version, UpdateCandidate)> = None;
    for release in releases {
        if release.get("draft").and_then(serde_json::Value::as_bool) == Some(true) {
            continue;
        }
        let Some(tag) = release.get("tag_name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !channel.accepts(tag) {
            continue;
        }
        let Some(candidate) =
            candidate_from_release_with(release, os, arch, current_version, appimage)
        else {
            continue;
        };
        let Some(version) = parse_version(tag) else {
            continue;
        };
        let newer = best.as_ref().is_none_or(|(best, _)| version > *best);
        if newer {
            best = Some((version, candidate));
        }
    }
    best.map(|(_, candidate)| candidate)
}

/// Parses a GitHub `releases` list body into the newest channel candidate.
///
/// # Errors
///
/// Returns a size or JSON error; an empty list or an older release is
/// `Ok(None)` and stays quiet.
#[cfg(test)]
pub(crate) fn parse_releases(
    raw: &str,
    channel: UpdateChannel,
    os: &str,
    arch: &str,
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    parse_releases_with(raw, channel, os, arch, current_version, false)
}

/// Parses a GitHub `releases` list body into the newest channel candidate for
/// the requested package format.
pub(crate) fn parse_releases_with(
    raw: &str,
    channel: UpdateChannel,
    os: &str,
    arch: &str,
    current_version: &str,
    appimage: bool,
) -> Result<Option<UpdateCandidate>, String> {
    if raw.len() > MAX_RELEASE_BYTES {
        return Err(String::from("release metadata is too large"));
    }
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|error| format!("release metadata is invalid: {error}"))?;
    let Ok(os) = os.parse::<HostOs>() else {
        return Ok(None);
    };
    let Ok(arch) = arch.parse::<HostArch>() else {
        return Ok(None);
    };
    Ok(candidate_from_releases_with(
        &value,
        channel,
        os,
        arch,
        current_version,
        appimage,
    ))
}

/// Whether the `dismissed` version suppresses showing this candidate.
pub(crate) fn is_dismissed(candidate: &UpdateCandidate, dismissed: Option<&str>) -> bool {
    dismissed.is_some_and(|version| version == candidate.version)
}

/// Whether a periodic check is due. Callers combine the persisted
/// autoupdate kill-switch with this gate; the first check waits for
/// [`BOOT_CHECK_DELAY`] so boot-time work settles, later checks wait for
/// [`CHECK_INTERVAL`] since the previous attempt.
pub(crate) fn should_check(
    enabled: bool,
    last_check_age: Option<Duration>,
    since_boot: Duration,
    pending: bool,
    state: &UpdateState,
) -> bool {
    if !enabled || pending || !state.is_checkable() {
        return false;
    }
    match last_check_age {
        None => since_boot >= BOOT_CHECK_DELAY,
        Some(age) => age >= CHECK_INTERVAL,
    }
}

/// Progress fraction for the ring widget, clamped to `0.0..=1.0`.
/// An unknown (zero) total reads as no progress yet.
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "a ring resolves a few hundred positions and the fraction is clamped to 0..=1 before narrowing to f32"
)]
pub(crate) fn ring_fraction(done: u64, total: u64) -> f32 {
    if total == 0 || done == 0 {
        return 0.0;
    }
    let fraction = done as f64 / total as f64;
    if fraction.is_finite() {
        fraction.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

/// Percent label for a ring fraction; the fraction is clamped first.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a clamped 0..=1 fraction becomes 0..=100"
)]
pub(crate) fn ring_percent(fraction: f32) -> u32 {
    (fraction.clamp(0.0, 1.0) * 100.0) as u32
}

/// Updates the smoothed download speed (bytes/second) with one chunk sample.
///
/// The first positive sample seeds the EMA; later samples move it by
/// [`SPEED_EMA_ALPHA`] towards the chunk's instantaneous rate.
#[expect(
    clippy::cast_precision_loss,
    reason = "chunk sizes and rates only feed a display label"
)]
pub(crate) fn ema_speed_bps(previous: f64, chunk_bytes: u64, elapsed: Duration) -> f64 {
    let seconds = elapsed.as_secs_f64();
    if chunk_bytes == 0 || seconds <= 0.0 || !seconds.is_finite() {
        return previous.max(0.0);
    }
    let instant = chunk_bytes as f64 / seconds;
    if previous <= 0.0 || !previous.is_finite() {
        return instant;
    }
    previous * (1.0 - SPEED_EMA_ALPHA) + instant * SPEED_EMA_ALPHA
}

/// Finds the digest for `filename` in a `SHA256SUMS` file.
///
/// Lines look like `<sha256>  <filename>` (binary entries carry a `*`
/// before the name). Returns the digest lowercased, or `None` when the
/// file has no well-formed line for the asset.
pub(crate) fn parse_checksum(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        let (Some(digest), Some(name)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == filename && is_sha256(digest) {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use proptest::prelude::*;

    use super::{compare_versions, parse_version};

    fn version_string(parts: &[u64]) -> String {
        parts
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(".")
    }

    /// Equality follows precedence: `1.0` and `1.0.0` are equal, as `Ord`
    /// already said, so the `Ord`/`Eq` contract holds.
    #[test]
    fn versions_that_differ_only_by_missing_zero_components_are_equal() {
        assert_eq!(parse_version("1.0"), parse_version("1.0.0"));
        assert_eq!(parse_version("v1"), parse_version("1.0.0"));
        assert_ne!(parse_version("1.0"), parse_version("1.0.1"));
        assert_ne!(parse_version("1.0-alpha"), parse_version("1.0"));
    }

    proptest! {
        /// Antisymmetry and reflexivity hold for arbitrary (bounded)
        /// strings: unparseable inputs compare as `None` on both sides,
        /// parseable ones reverse exactly.
        #[test]
        fn compare_is_antisymmetric_and_reflexive_for_arbitrary_strings(
            a in "[0-9A-Za-z. vV-]{0,16}",
            b in "[0-9A-Za-z. vV-]{0,16}",
        ) {
            prop_assert_eq!(
                compare_versions(&b, &a),
                compare_versions(&a, &b).map(Ordering::reverse)
            );
            prop_assert_eq!(
                compare_versions(&a, &a),
                parse_version(&a).map(|_| Ordering::Equal)
            );
            if parse_version(&a).is_none() {
                // Unparseable inputs never compare against a valid version.
                prop_assert_eq!(compare_versions(&a, "1.0"), None);
                prop_assert_eq!(compare_versions("1.0", &a), None);
            }
        }

        /// Equality agrees with precedence for arbitrary version text: the
        /// `Ord`/`Eq` contract that raw component equality used to violate.
        #[test]
        fn version_equality_agrees_with_precedence(
            left in "[0-9vV.\\-+A-Za-z]{0,12}",
            right in "[0-9vV.\\-+A-Za-z]{0,12}",
        ) {
            if let (Some(left), Some(right)) = (parse_version(&left), parse_version(&right)) {
                prop_assert_eq!(left.cmp(&right) == Ordering::Equal, left == right);
            }
        }

        /// Structured versions: trailing `.0` components and a leading
        /// `v` do not change the comparison, and bumping the last
        /// component makes a version strictly newer.
        #[test]
        fn structured_versions_compare_by_numeric_components(
            parts in prop::collection::vec(0..=1000u64, 1..=4),
        ) {
            let base = version_string(&parts);
            let mut extended = parts.clone();
            extended.push(0);
            extended.push(0);
            prop_assert_eq!(
                compare_versions(&base, &version_string(&extended)),
                Some(Ordering::Equal)
            );
            prop_assert_eq!(
                compare_versions(&format!("v{base}"), &base),
                Some(Ordering::Equal)
            );
            let mut bumped = parts.clone();
            if let Some(last) = bumped.last_mut() {
                *last += 1;
            }
            prop_assert_eq!(
                compare_versions(&version_string(&bumped), &base),
                Some(Ordering::Greater)
            );
            prop_assert_eq!(
                compare_versions(&base, &version_string(&bumped)),
                Some(Ordering::Less)
            );
        }
    }
}
