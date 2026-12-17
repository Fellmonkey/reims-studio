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

/// Parses a dotted numeric version, accepting an optional leading `v`.
///
/// Returns `None` for empty tags and for any part that is not a plain
/// number, so release tags like `engines-master` are ignored instead of
/// being compared component by component.
pub(crate) fn parse_version(tag: &str) -> Option<Vec<u64>> {
    let tag = tag.trim();
    let tag = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag);
    if tag.is_empty() {
        return None;
    }
    tag.split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        })
        .collect()
}

/// Compares two dotted versions numerically, treating missing parts as `0`
/// (`0.1` equals `0.1.0`). Returns `None` when either side is unparseable.
pub(crate) fn compare_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    let left = parse_version(left)?;
    let right = parse_version(right)?;
    let len = left.len().max(right.len());
    for index in 0..len {
        let ordering = left
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&right.get(index).copied().unwrap_or(0));
        if ordering != std::cmp::Ordering::Equal {
            return Some(ordering);
        }
    }
    Some(std::cmp::Ordering::Equal)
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
pub(crate) fn candidate_from_release(
    release: &serde_json::Value,
    os: HostOs,
    arch: HostArch,
    current_version: &str,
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
    let asset_name = asset_name_for_host(os, arch)?;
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
pub(crate) fn parse_latest_release(
    raw: &str,
    os: &str,
    arch: &str,
    current_version: &str,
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
    Ok(candidate_from_release(&value, os, arch, current_version))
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
