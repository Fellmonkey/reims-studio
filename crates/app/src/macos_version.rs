//! macOS version selectors accepted by `reims-ctl create --macos`.
//!
//! A selector is one of `latest`, a marketing name (`tahoe`, `big-sur`), a
//! bare major (`26`), a numeric release (`26.4`, `26.4.1`) or an Apple build
//! id (`25G83`). The parser normalizes spelling once so the CLI, the wizard
//! form and the engine range check all agree on what a valid value is.

use std::fmt;

use reims_core::prelude::EngineRelease;

/// Marketing names listed by `reims-util online-installer list`, in the
/// canonical lowercase hyphenated spelling.
const MARKETING_NAMES: &[&str] = &[
    "tahoe",
    "sequoia",
    "sonoma",
    "ventura",
    "monterey",
    "big-sur",
    "catalina",
    "mojave",
    "high-sierra",
];

/// How many minor releases `offered_versions` derives from an open range.
/// Matches the wizard's compact suggestion list: a dozen entries.
const OFFERED_MINOR_LIMIT: usize = 12;

/// A parsed and normalized macOS selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacOsVersion {
    /// Apple's newest recovery image (`latest`).
    Latest,
    /// A marketing name in its canonical lowercase spelling.
    Name(String),
    /// A bare major release (`26`).
    Major(u32),
    /// A numeric release: `X.Y` (`patch: None`) or `X.Y.Z` (`patch: Some`).
    Release {
        /// Major release number (`26` in `26.4`).
        major: u32,
        /// Minor release number (`4` in `26.4`).
        minor: u32,
        /// Patch release number when the input spelled `X.Y.Z`.
        patch: Option<u32>,
    },
    /// An Apple build id such as `25G83`.
    Build(String),
}

impl MacOsVersion {
    /// Parses and normalizes one selector.
    ///
    /// Leading and trailing whitespace is ignored, an optional `macOS`
    /// prefix is forgiven, names are lowercased and numeric releases are
    /// rendered canonically (without leading zeros).
    ///
    /// # Errors
    ///
    /// Returns [`MacOsVersionError`] when the value is not one of the
    /// accepted forms.
    pub fn parse(input: &str) -> Result<Self, MacOsVersionError> {
        let raw = input.trim();
        let error = || MacOsVersionError {
            input: raw.to_owned(),
        };
        let cleaned = strip_macos_prefix(raw);
        if cleaned.is_empty() {
            return Err(error());
        }
        if cleaned.eq_ignore_ascii_case("latest") {
            return Ok(Self::Latest);
        }
        if let Some(version) = parse_numeric(cleaned) {
            return Ok(version);
        }
        if let Some(build) = parse_build(cleaned) {
            return Ok(Self::Build(build.to_owned()));
        }
        let lowered = cleaned.to_ascii_lowercase();
        if MARKETING_NAMES.contains(&lowered.as_str()) {
            return Ok(Self::Name(lowered));
        }
        Err(error())
    }

    /// Parses and renders the canonical spelling of a selector.
    ///
    /// # Errors
    ///
    /// Returns [`MacOsVersionError`] when the value is not one of the
    /// accepted forms.
    pub fn normalize(input: &str) -> Result<String, MacOsVersionError> {
        Self::parse(input).map(|version| version.to_string())
    }

    /// Whether the selector names a range-independent target (`latest`, a
    /// marketing name or a build) rather than a numeric release.
    fn is_opaque(&self) -> bool {
        matches!(self, Self::Latest | Self::Name(_) | Self::Build(_))
    }

    /// The numeric ordering key; `None` for range-independent selectors.
    fn numeric_key(&self) -> Option<NumericRelease> {
        match self {
            Self::Major(major) => Some(NumericRelease {
                major: *major,
                minor: 0,
                patch: 0,
            }),
            Self::Release {
                major,
                minor,
                patch,
            } => Some(NumericRelease {
                major: *major,
                minor: *minor,
                patch: patch.unwrap_or(0),
            }),
            Self::Latest | Self::Name(_) | Self::Build(_) => None,
        }
    }
}

impl fmt::Display for MacOsVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Latest => formatter.write_str("latest"),
            Self::Name(name) => formatter.write_str(name),
            Self::Major(major) => write!(formatter, "{major}"),
            Self::Release {
                major,
                minor,
                patch,
            } => match patch {
                Some(patch) => write!(formatter, "{major}.{minor}.{patch}"),
                None => write!(formatter, "{major}.{minor}"),
            },
            Self::Build(build) => formatter.write_str(build),
        }
    }
}

/// A value that is not one of the accepted macOS selector forms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsVersionError {
    input: String,
}

impl fmt::Display for MacOsVersionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "'{}' is not a macOS version, name, release, build or latest \
             (expected: latest, a name such as tahoe, a major such as 26, \
             a release such as 26.4 or 26.4.1, or a build such as 25G83)",
            self.input
        )
    }
}

impl std::error::Error for MacOsVersionError {}

/// Numeric release ordering key; missing components default to zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct NumericRelease {
    major: u32,
    minor: u32,
    patch: u32,
}

/// Strips an optional `macOS` prefix and surrounding whitespace.
fn strip_macos_prefix(value: &str) -> &str {
    let trimmed = value.trim();
    match trimmed.get(..5) {
        Some(head) if head.eq_ignore_ascii_case("macos") => {
            trimmed.get(5..).map_or(trimmed, str::trim_start).trim()
        }
        _ => trimmed,
    }
}

fn parse_component(part: &str) -> Option<u32> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// Parses `major`, `major.minor` or `major.minor.patch`.
fn parse_numeric(value: &str) -> Option<MacOsVersion> {
    let mut parts = value.split('.');
    let major = parse_component(parts.next()?)?;
    let Some(minor_part) = parts.next() else {
        return Some(MacOsVersion::Major(major));
    };
    let minor = parse_component(minor_part)?;
    let Some(patch_part) = parts.next() else {
        return Some(MacOsVersion::Release {
            major,
            minor,
            patch: None,
        });
    };
    let patch = parse_component(patch_part)?;
    if parts.next().is_some() {
        return None;
    }
    Some(MacOsVersion::Release {
        major,
        minor,
        patch: Some(patch),
    })
}

/// Parses a build id: digits, one or more uppercase ASCII letters, digits.
fn parse_build(value: &str) -> Option<&str> {
    let bytes = value.as_bytes();
    let mut index = 0;
    let first_digits = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    if index == first_digits {
        return None;
    }
    let letters = index;
    while bytes.get(index).is_some_and(u8::is_ascii_uppercase) {
        index += 1;
    }
    if index == letters || index == bytes.len() {
        return None;
    }
    let last_digits = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    (index > last_digits && index == bytes.len()).then_some(value)
}

/// Parses a numeric value into its ordering key.
fn parse_numeric_key(value: &str) -> Option<NumericRelease> {
    match MacOsVersion::parse(value).ok()? {
        MacOsVersion::Major(major) => Some(NumericRelease {
            major,
            minor: 0,
            patch: 0,
        }),
        MacOsVersion::Release {
            major,
            minor,
            patch,
        } => Some(NumericRelease {
            major,
            minor,
            patch: patch.unwrap_or(0),
        }),
        MacOsVersion::Latest | MacOsVersion::Name(_) | MacOsVersion::Build(_) => None,
    }
}

/// Whether `range` is an exact prerelease range such as `26.4-Beta` or
/// `26.4-beta.1`.
fn is_prerelease_range(range: &str) -> bool {
    let Some((base, channel)) = range.split_once('-') else {
        return false;
    };
    // A SemVer prerelease is dot-separated identifiers (`beta.1`,
    // `rc.2.hotfix`), so dots and inner hyphens are part of the channel.
    channel
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic())
        && channel
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
        && parse_numeric_key(base).is_some()
}

/// Checks a selector against an engine's `supported_macos_range`.
///
/// Numeric selectors are compared with the range (inclusive minimum for
/// `X.Y+`, exact spelling otherwise). A marketing name is checked against
/// the release family it belongs to, so `catalina` is refused by a `26.4+`
/// engine instead of failing later in `reims-util`. `latest` and build ids
/// stay accepted unchanged because their concrete release is only resolved
/// at install time.
pub fn supports_macos_range(range: &str, version: &str) -> bool {
    let range = range.trim();
    if range.is_empty() {
        return false;
    }
    let parsed = MacOsVersion::parse(version).ok();
    if let Some(minimum) = range.strip_suffix('+') {
        let Some(minimum) = parse_numeric_key(minimum.trim()) else {
            return false;
        };
        return match parsed {
            Some(MacOsVersion::Name(name)) => {
                release_for_name(&name).is_some_and(|known| name_at_least(known, minimum))
            }
            Some(parsed) if parsed.is_opaque() => true,
            Some(parsed) => parsed.numeric_key().is_some_and(|got| got >= minimum),
            None => false,
        };
    }
    if is_prerelease_range(range) {
        let base = range
            .split_once('-')
            .and_then(|(base, _)| parse_numeric_key(base));
        return match parsed {
            Some(MacOsVersion::Name(name)) => base.is_some_and(|wanted| {
                release_for_name(&name).is_some_and(|known| name_fits_wanted(known, wanted))
            }),
            Some(parsed) => parsed.is_opaque(),
            None => range.eq_ignore_ascii_case(version.trim()),
        };
    }
    let Ok(wanted) = MacOsVersion::parse(range) else {
        return false;
    };
    match parsed {
        Some(MacOsVersion::Name(name)) => wanted.numeric_key().is_some_and(|wanted| {
            release_for_name(&name).is_some_and(|known| name_fits_wanted(known, wanted))
        }),
        Some(parsed) if parsed.is_opaque() => true,
        Some(parsed) => {
            wanted.numeric_key().is_some()
                && parsed.to_string().eq_ignore_ascii_case(&wanted.to_string())
        }
        None => false,
    }
}

/// Suggestions for the wizard's macOS version field, as `(value, label)`.
///
/// The list is deterministic: the engine's advertised minimum, a bounded
/// run of minor releases from that range, `latest`, and finally the current
/// selector when it is not already present (for example a marketing name or
/// a value outside the derived set).
///
/// The label is the value itself. The version field is an editable
/// combobox that filters its list by matching the typed text against the
/// labels, and it does so only while that text differs from the selected
/// option's label. A decorated label (`macOS 26.4`) therefore hides every
/// other suggestion the moment the field holds a version, leaving a
/// one-item list; the plain value keeps the whole set one click away and
/// shows exactly what the field hands to the engine.
pub fn offered_versions(engine: Option<&EngineRelease>, current: &str) -> Vec<(String, String)> {
    let mut values = Vec::new();
    if let Some(engine) = engine {
        extend_offered_from_range(&mut values, engine.supported_macos_range.trim());
    }
    push_unique(&mut values, String::from("latest"));
    let current = current.trim();
    if !current.is_empty() {
        let value = MacOsVersion::normalize(current).unwrap_or_else(|_| current.to_owned());
        push_unique(&mut values, value);
    }
    values
        .into_iter()
        .map(|value| (value.clone(), value))
        .collect()
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&value))
    {
        values.push(value);
    }
}

fn extend_offered_from_range(values: &mut Vec<String>, range: &str) {
    if range.is_empty() {
        return;
    }
    if let Some(minimum) = range.strip_suffix('+') {
        let Some((first, mut major, mut minor)) = minimum_parts(minimum.trim()) else {
            return;
        };
        values.push(first);
        minor += 1;
        if minor > 9 {
            major += 1;
            minor = 0;
        }
        let mut added = 1;
        while added < OFFERED_MINOR_LIMIT {
            values.push(format!("{major}.{minor}"));
            added += 1;
            minor += 1;
            if minor > 9 {
                major += 1;
                minor = 0;
            }
        }
    } else if let Ok(version) = MacOsVersion::parse(range) {
        if version.numeric_key().is_some() {
            values.push(version.to_string());
        }
    } else if is_prerelease_range(range) {
        values.push(range.to_owned());
    }
}

/// Canonical advertised minimum plus the `(major, minor)` to enumerate from.
fn minimum_parts(minimum: &str) -> Option<(String, u32, u32)> {
    match MacOsVersion::parse(minimum).ok()? {
        MacOsVersion::Major(major) => Some((major.to_string(), major, 0)),
        MacOsVersion::Release { major, minor, .. } => {
            let first = MacOsVersion::parse(minimum).ok()?.to_string();
            Some((first, major, minor))
        }
        MacOsVersion::Latest | MacOsVersion::Name(_) | MacOsVersion::Build(_) => None,
    }
}

/// The marketing name a selector resolves to, in the canonical lowercase
/// hyphenated spelling (`tahoe`, `big-sur`).
///
/// A marketing name maps to itself and a numeric release to the name Apple
/// gave that major (`26.4` → `tahoe`, `15` → `sequoia`, `10.15.7` →
/// `catalina`). Selectors whose concrete release is only resolved later
/// (`latest`, a build id) and releases with no name yet (`27.0`) have none.
pub fn marketing_name(version: &str) -> Option<&'static str> {
    match MacOsVersion::parse(version).ok()? {
        MacOsVersion::Name(name) => MARKETING_NAMES.iter().copied().find(|known| *known == name),
        MacOsVersion::Major(major) => name_for_release(major, 0),
        MacOsVersion::Release { major, minor, .. } => name_for_release(major, minor),
        MacOsVersion::Latest | MacOsVersion::Build(_) => None,
    }
}

/// The name Apple gave a `major.minor` release, when it has one.
///
/// Kept in step with [`crate::installer::installer_version`], which maps
/// the same majors to the `reims-util online-installer` slugs; the tests
/// compare the two tables.
fn name_for_release(major: u32, minor: u32) -> Option<&'static str> {
    match (major, minor) {
        (26, _) => Some("tahoe"),
        (15, _) => Some("sequoia"),
        (14, _) => Some("sonoma"),
        (13, _) => Some("ventura"),
        (12, _) => Some("monterey"),
        (11, _) => Some("big-sur"),
        (10, 15) => Some("catalina"),
        (10, 14) => Some("mojave"),
        (10, 13) => Some("high-sierra"),
        _ => None,
    }
}

/// The release family a marketing name belongs to: the inverse of
/// [`name_for_release`], kept beside it so the two cannot drift (a test
/// checks both directions).
fn release_for_name(name: &str) -> Option<NumericRelease> {
    let (major, minor) = match name {
        "tahoe" => (26, 0),
        "sequoia" => (15, 0),
        "sonoma" => (14, 0),
        "ventura" => (13, 0),
        "monterey" => (12, 0),
        "big-sur" => (11, 0),
        "catalina" => (10, 15),
        "mojave" => (10, 14),
        "high-sierra" => (10, 13),
        _ => return None,
    };
    Some(NumericRelease {
        major,
        minor,
        patch: 0,
    })
}

/// Whether a named family can contain the release an exact range asks for.
///
/// From macOS 11 the major alone names the family (`26.4` is Tahoe too); the
/// 10.x line needs the minor (`10.15` is Catalina, `10.14` Mojave), except
/// when the range spells only `10`.
fn name_fits_wanted(known: NumericRelease, wanted: NumericRelease) -> bool {
    if known.major >= 11 {
        known.major == wanted.major
    } else {
        known.major == wanted.major && (wanted.minor == 0 || known.minor == wanted.minor)
    }
}

/// Whether a named family is at or above a `+` range's minimum. The same
/// major counts as supported: the family may include a newer minor than the
/// advertised minimum (`tahoe` against `26.4+`).
fn name_at_least(known: NumericRelease, minimum: NumericRelease) -> bool {
    if known.major >= 11 && minimum.major >= 11 {
        known.major >= minimum.major
    } else {
        (known.major, known.minor) >= (minimum.major, minimum.minor)
    }
}

/// The VM name the wizard derives from a macOS selector: `macos-<name>`
/// when the release has a marketing name (`macos-tahoe` for 26.x) and
/// plain `macos` when it has none (`latest`, a build, an unnamed major).
pub fn default_vm_name(version: &str) -> String {
    marketing_name(version).map_or_else(|| String::from("macos"), |name| format!("macos-{name}"))
}

#[cfg(test)]
mod tests {
    use super::{
        MARKETING_NAMES, MacOsVersion, MacOsVersionError, default_vm_name, marketing_name,
        name_for_release, offered_versions, release_for_name, supports_macos_range,
    };

    #[test]
    fn parses_every_accepted_form_and_normalizes_spelling() {
        let cases = [
            ("latest", "latest"),
            (" LATEST ", "latest"),
            ("tahoe", "tahoe"),
            ("Tahoe", "tahoe"),
            ("  TAhoe  ", "tahoe"),
            ("big-sur", "big-sur"),
            ("BIG-SUR", "big-sur"),
            ("26", "26"),
            (" 26 ", "26"),
            ("026", "26"),
            ("26.4", "26.4"),
            ("26.4.1", "26.4.1"),
            (" 26.04 ", "26.4"),
            ("macOS 26.4", "26.4"),
            ("macos 26.4.1", "26.4.1"),
            ("macOS Tahoe", "tahoe"),
            ("25G83", "25G83"),
            ("26B131", "26B131"),
            ("26AB12", "26AB12"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                MacOsVersion::normalize(input).expect("valid selector"),
                expected,
                "input {input:?}"
            );
        }
    }

    #[test]
    fn build_ids_are_not_confused_with_names_or_releases() {
        assert_eq!(
            MacOsVersion::parse("25G83").expect("build"),
            MacOsVersion::Build(String::from("25G83"))
        );
        assert_eq!(
            MacOsVersion::parse("tahoe").expect("name"),
            MacOsVersion::Name(String::from("tahoe"))
        );
        assert_eq!(
            MacOsVersion::parse("26.4").expect("release"),
            MacOsVersion::Release {
                major: 26,
                minor: 4,
                patch: None,
            }
        );
        assert_eq!(
            MacOsVersion::parse("26.4.1").expect("release"),
            MacOsVersion::Release {
                major: 26,
                minor: 4,
                patch: Some(1),
            }
        );
    }

    #[test]
    fn rejects_malformed_selectors() {
        for input in [
            "",
            "   ",
            "bogus",
            "macos",
            "26.x",
            "26.",
            ".4",
            "26.4.1.2",
            "26-4",
            "26.4+",
            "26.4-Beta",
            "25g83",
            "25G",
            "G83",
            "26G",
            "25G83x",
            "tahoe 26",
            "big sur",
        ] {
            assert!(
                MacOsVersion::parse(input).is_err(),
                "{input:?} must be rejected"
            );
        }
    }

    #[test]
    fn error_names_every_accepted_form() {
        let error = MacOsVersion::parse("bogus").expect_err("invalid");
        let text = error.to_string();
        for form in ["latest", "tahoe", "26", "26.4", "26.4.1", "25G83", "bogus"] {
            assert!(text.contains(form), "{text}");
        }
    }

    #[test]
    fn range_comparison_covers_releases_majors_exact_and_prerelease() {
        let cases = [
            ("26.4+", "26.4", true),
            ("26.4+", "26.4.0", true),
            ("26.4+", "26.4.1", true),
            ("26.4+", "26.3", false),
            ("26.4+", "26", false),
            ("26.4+", "27.1", true),
            ("26.4.1+", "26.4", false),
            ("26.4.1+", "26.4.1", true),
            ("26.4.1+", "26.4.2", true),
            ("26.4", "26.4", true),
            ("26.4", "26.4.1", false),
            ("26.4", "26.4.0", false),
            ("26.4", "26.5", false),
            ("26", "26", true),
            ("26", "26.0", false),
            ("26.4.1", "26.4.1", true),
            ("26.4.1", "26.4", false),
            ("26.4-Beta", "26.4-beta", true),
            ("26.4-Beta", "26.4", false),
            ("26.4-Beta", "26.4.1", false),
            ("26.4-beta.1", "26.4-beta.1", true),
            ("26.4-beta.1", "26.4-beta", false),
            ("26.4-beta.1", "26.4", false),
            ("garbage+", "26.4", false),
            ("garbage", "26.4", false),
            ("garbage", "latest", false),
            ("garbage+", "tahoe", false),
            ("", "latest", false),
            ("26.4+", "garbage", false),
        ];
        for (range, version, expected) in cases {
            assert_eq!(
                supports_macos_range(range, version),
                expected,
                "range {range:?} version {version:?}"
            );
        }
    }

    #[test]
    fn opaque_selectors_pass_through_range_checks() {
        for range in ["26.4+", "26.4", "26.4-Beta"] {
            for version in ["latest", "tahoe", "Tahoe", "25G83"] {
                assert!(
                    supports_macos_range(range, version),
                    "range {range:?} version {version:?}"
                );
            }
        }
    }

    #[test]
    fn a_marketing_name_is_checked_against_its_release_family() {
        let cases = [
            ("26.4+", "tahoe", true),
            ("26.4+", "catalina", false),
            ("26.4+", "sequoia", false),
            ("15+", "tahoe", true),
            ("15+", "sequoia", true),
            ("26.4", "tahoe", true),
            ("26.4", "sequoia", false),
            ("26", "tahoe", true),
            ("10.15", "catalina", true),
            ("10.14", "catalina", false),
            ("10", "catalina", true),
            ("26.4-Beta", "tahoe", true),
            ("26.4-Beta", "big-sur", false),
            ("10.15+", "mojave", false),
            ("10.13+", "catalina", true),
        ];
        for (range, version, expected) in cases {
            assert_eq!(
                supports_macos_range(range, version),
                expected,
                "range {range:?} version {version:?}"
            );
        }
    }

    #[test]
    fn the_name_tables_agree_in_both_directions() {
        for name in MARKETING_NAMES {
            let known = release_for_name(name).unwrap_or_else(|| panic!("{name:?}"));
            assert_eq!(name_for_release(known.major, known.minor), Some(*name));
        }
    }

    fn range_engine(range: &str) -> reims_core::prelude::EngineRelease {
        let mut engine = reims_testkit::release();
        engine.supported_macos_range = range.to_owned();
        engine
    }

    #[test]
    fn catalog_supports_macos_uses_full_x_y_z_comparison() {
        let plus = range_engine("26.4+");
        assert!(crate::catalog::supports_macos(&plus, "26.4"));
        assert!(crate::catalog::supports_macos(&plus, "26.4.1"));
        assert!(crate::catalog::supports_macos(&plus, "27.1"));
        assert!(!crate::catalog::supports_macos(&plus, "26.3"));
        assert!(crate::catalog::supports_macos(&plus, "tahoe"));
        assert!(crate::catalog::supports_macos(&plus, "latest"));
        assert!(crate::catalog::supports_macos(&plus, "25G83"));
        let exact = range_engine("26.4");
        assert!(crate::catalog::supports_macos(&exact, "26.4"));
        assert!(!crate::catalog::supports_macos(&exact, "26.4.1"));
        assert!(!crate::catalog::supports_macos(&exact, "26.5"));
        let prerelease = range_engine("26.4-Beta");
        assert!(crate::catalog::supports_macos(&prerelease, "26.4-beta"));
        assert!(!crate::catalog::supports_macos(&prerelease, "26.4"));
        assert!(!crate::catalog::supports_macos(&prerelease, "garbage"));
    }

    #[test]
    fn offered_versions_are_deterministic_and_bounded() {
        let engine = range_engine("26.4+");
        let offered = offered_versions(Some(&engine), "26.4");
        assert_eq!(offered, offered_versions(Some(&engine), "26.4"));
        assert_eq!(
            offered.first().map(|(value, _)| value.as_str()),
            Some("26.4")
        );
        // Labels repeat the values: a decorated label would make the editable
        // combobox filter out every other suggestion.
        assert!(
            offered
                .iter()
                .all(|(value, label)| !label.is_empty() && value == label),
            "{offered:?}"
        );
        let values: Vec<&str> = offered.iter().map(|(value, _)| value.as_str()).collect();
        assert!(values.contains(&"26.5"), "{values:?}");
        assert!(values.contains(&"27.0"), "{values:?}");
        assert_eq!(values.last().copied(), Some("latest"));
        assert_eq!(values.len(), 13, "{values:?}");
    }

    #[test]
    fn offered_versions_derive_twelve_releases_from_an_open_range() {
        let engine = range_engine("26.4+");
        let offered = offered_versions(Some(&engine), "");
        let values: Vec<&str> = offered.iter().map(|(value, _)| value.as_str()).collect();
        assert_eq!(
            values,
            vec![
                "26.4", "26.5", "26.6", "26.7", "26.8", "26.9", "27.0", "27.1", "27.2", "27.3",
                "27.4", "27.5", "latest"
            ]
        );
        // Every derived release is inside the engine's advertised range.
        for value in &values[..12] {
            assert!(
                supports_macos_range("26.4+", value),
                "{value:?} must satisfy the range"
            );
        }
        // The roll-over from 26.9 to 27.0 keeps the list ordered.
        assert!(supports_macos_range("26.4+", "26.4"));
        assert!(!supports_macos_range("26.4+", "26.3"));
    }

    #[test]
    fn offered_versions_keep_a_current_value_outside_the_derived_set() {
        let engine = range_engine("26.4+");
        let offered = offered_versions(Some(&engine), "tahoe");
        let values: Vec<&str> = offered.iter().map(|(value, _)| value.as_str()).collect();
        assert_eq!(values.iter().filter(|value| **value == "tahoe").count(), 1);
        assert_eq!(values.last().copied(), Some("tahoe"));
        assert_eq!(
            offered.last(),
            Some(&(String::from("tahoe"), String::from("tahoe")))
        );

        let normalized = offered_versions(Some(&engine), "  Tahoe  ");
        assert_eq!(
            normalized.last(),
            Some(&(String::from("tahoe"), String::from("tahoe")))
        );

        let latest = offered_versions(Some(&engine), "latest");
        assert_eq!(
            latest.iter().filter(|(value, _)| value == "latest").count(),
            1
        );

        let build = offered_versions(Some(&engine), "25G83");
        assert_eq!(
            build.last(),
            Some(&(String::from("25G83"), String::from("25G83")))
        );
    }

    #[test]
    fn offered_versions_handle_exact_ranges_and_no_engine() {
        let exact = range_engine("26.4");
        let offered = offered_versions(Some(&exact), "");
        let values: Vec<&str> = offered.iter().map(|(value, _)| value.as_str()).collect();
        assert_eq!(values, vec!["26.4", "latest"]);

        let none = offered_versions(None, "26.6.2");
        let values: Vec<&str> = none.iter().map(|(value, _)| value.as_str()).collect();
        assert_eq!(values, vec!["latest", "26.6.2"]);
        assert_eq!(
            none.last(),
            Some(&(String::from("26.6.2"), String::from("26.6.2")))
        );

        let patched = offered_versions(Some(&range_engine("26.4.1+")), "");
        let values: Vec<&str> = patched.iter().map(|(value, _)| value.as_str()).collect();
        assert_eq!(values.first().copied(), Some("26.4.1"));
        assert_eq!(values.get(1).copied(), Some("26.5"));
        assert_eq!(values.len(), 13, "{values:?}");
    }

    #[test]
    fn form_validation_uses_the_parser_and_engine_range() {
        let engine = range_engine("26.4+");
        for value in ["26.4", "26.4.1", "tahoe", "latest", "25G83"] {
            assert!(
                crate::vm::macos_version_supported(Some(&engine), value),
                "{value:?}"
            );
        }
        for value in ["", "   ", "bogus", "26.3", "25g83"] {
            assert!(
                !crate::vm::macos_version_supported(Some(&engine), value),
                "{value:?}"
            );
        }
        assert!(!crate::vm::macos_version_supported(None, "26.4"));
        let exact = range_engine("26.4");
        assert!(crate::vm::macos_version_supported(Some(&exact), "26.4"));
        assert!(!crate::vm::macos_version_supported(Some(&exact), "26.5"));
    }

    #[test]
    fn marketing_name_maps_releases_names_and_leaves_the_rest_unnamed() {
        let cases = [
            ("26", Some("tahoe")),
            ("26.4", Some("tahoe")),
            ("26.4.1", Some("tahoe")),
            ("macOS 26.6.2", Some("tahoe")),
            ("Tahoe", Some("tahoe")),
            ("15.3", Some("sequoia")),
            ("14", Some("sonoma")),
            ("13.7.1", Some("ventura")),
            ("12.0", Some("monterey")),
            ("11.7.10", Some("big-sur")),
            ("10.15", Some("catalina")),
            ("10.15.7", Some("catalina")),
            ("10.14.6", Some("mojave")),
            ("10.13", Some("high-sierra")),
            ("big-sur", Some("big-sur")),
            ("latest", None),
            ("25G83", None),
            ("27.0", None),
            ("10", None),
            ("10.12", None),
            ("bogus", None),
            ("", None),
        ];
        for (input, expected) in cases {
            assert_eq!(marketing_name(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn marketing_names_agree_with_the_installer_slug_table() {
        // Both tables name the same majors: `installer_version` produces the
        // `reims-util online-installer` slug, `marketing_name` the VM-name
        // suffix, and neither may drift from the other.
        for (version, slug) in [
            ("26.4", "tahoe"),
            ("26.4.1", "tahoe"),
            ("15", "sequoia"),
            ("15.5", "sequoia"),
            ("14.2", "sonoma"),
            ("13.0", "ventura"),
            ("12.1", "monterey"),
            ("11.6", "big-sur"),
            ("10.15", "catalina"),
        ] {
            assert_eq!(crate::installer::installer_version(version), slug);
            assert_eq!(marketing_name(version), Some(slug), "{version:?}");
        }
    }

    #[test]
    fn default_vm_name_follows_the_marketing_name() {
        for (version, expected) in [
            ("26.4", "macos-tahoe"),
            ("26.4.1", "macos-tahoe"),
            ("tahoe", "macos-tahoe"),
            ("15.2", "macos-sequoia"),
            ("14", "macos-sonoma"),
            ("10.15.7", "macos-catalina"),
            ("11", "macos-big-sur"),
            ("27.0", "macos"),
            ("latest", "macos"),
            ("25G83", "macos"),
            ("", "macos"),
            ("bogus", "macos"),
        ] {
            assert_eq!(default_vm_name(version), expected, "version {version:?}");
        }
        // The wizard's seeded version names the same VM the launcher's
        // default points at, so an untouched name reads as the default.
        assert_eq!(default_vm_name("26.4"), reims_engine_mgr::DEFAULT_VM);
    }

    #[test]
    fn default_release_is_canonical() {
        assert_eq!(
            MacOsVersion::normalize("26.4").expect("default release"),
            "26.4"
        );
    }

    #[test]
    fn error_type_is_std_error() {
        fn assert_error<T: std::error::Error + Send + Sync + 'static>() {}
        assert_error::<MacOsVersionError>();
    }
}
