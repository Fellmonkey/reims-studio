//! macOS version selectors accepted by `reims-ctl create --macos`.
//!
//! A selector is one of `latest`, a marketing name (`tahoe`, `big-sur`), a
//! bare major (`26`), a numeric release (`26.4`, `26.4.1`) or an Apple build
//! id (`25G83`, offline only). The parser normalizes spelling once so the
//! CLI, the wizard form and the engine-range predicate all agree on what a
//! valid value is.
//!
//! The bundled `reims-util` (engine 20261203) lists nine families from
//! Tahoe (26) back to High Sierra (10.13). macOS 27 Golden Gate exists, but
//! that bundled installer does not know it yet: `27` and `27.0` are refused
//! with a message saying the bundled installer does not support them yet,
//! never claiming the release does not exist.

use std::fmt;

/// Marketing names listed by `reims-util online-installer list`, in the
/// canonical lowercase hyphenated spelling, newest family first.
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
///
/// This is the engine's advertised guest-support range, not a limit on what
/// the bundled installer can download: the wizard treats it as advisory and
/// validates selectors with `installable_online`/`installable_offline`.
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

/// Whether `reims-util online-installer` accepts `version` as its VERSION
/// argument: `latest`, a marketing name it lists, a bare major of a listed
/// family (`26`) or a numeric release inside one (`26.4`, `15.2`, `10.15`).
///
/// A build id is offline-only (it names one exact image, not a family), and
/// a release outside every listed family (`27.0`, `10.12`) is unknown to
/// the bundled installer. The check is deliberately independent of the
/// engine's `supported_macos_range`: an engine advertising `26.4+` still
/// installs `15.2`, and the range only advises the wizard.
pub fn installable_online(version: &str) -> bool {
    match MacOsVersion::parse(version) {
        Ok(MacOsVersion::Latest | MacOsVersion::Name(_)) => true,
        Ok(MacOsVersion::Major(major)) => known_family(major, 0),
        Ok(MacOsVersion::Release { major, minor, .. }) => known_family(major, minor),
        Ok(MacOsVersion::Build(_)) | Err(_) => false,
    }
}

/// Whether `reims-util offline-installer` accepts `version`: `latest`, a
/// marketing family from macOS 11 up, a numeric release inside one of them
/// (`11` through the newest listed family, `26`) or an Apple build id such
/// as `25G83`, which names one exact image and keeps its case.
///
/// The 10.13-10.15 catalina/mojave/high-sierra line is online-only (the
/// tool's offline help documents macOS 11 to 26). `latest` and names resolve
/// to the newest release of their family, which the tool accepts as well.
pub fn installable_offline(version: &str) -> bool {
    let Some(newest) = newest_family_major() else {
        return matches!(MacOsVersion::parse(version), Ok(MacOsVersion::Build(_)));
    };
    match MacOsVersion::parse(version) {
        Ok(MacOsVersion::Build(_) | MacOsVersion::Latest) => true,
        Ok(MacOsVersion::Name(name)) => {
            release_for_name(&name).is_some_and(|release| (11..=newest).contains(&release.major))
        }
        Ok(MacOsVersion::Major(major) | MacOsVersion::Release { major, .. }) => {
            (11..=newest).contains(&major)
        }
        Err(_) => false,
    }
}

/// Whether `version` names a numeric release newer than every family the
/// bundled installer lists (`27`, `27.0`, `27.5` when Tahoe 26 is newest).
///
/// Such a release is real macOS (`27` is Golden Gate) but the bundled
/// installer does not know it yet, so forms and the CLI refuse it with
/// wording that says the bundled installer does not support it yet.
pub fn newer_than_bundled_supports(version: &str) -> bool {
    let Some(newest) = newest_family_major() else {
        return false;
    };
    match MacOsVersion::parse(version) {
        Ok(MacOsVersion::Major(major) | MacOsVersion::Release { major, .. }) => major > newest,
        _ => false,
    }
}

/// The newest major family the bundled installer lists (`26` for Tahoe).
fn newest_family_major() -> Option<u32> {
    MARKETING_NAMES
        .first()
        .and_then(|name| release_for_name(name))
        .map(|release| release.major)
}

/// The newest family `reims-util` lists, as `name (number)` (`tahoe (26)`),
/// for the form's refusal when a selector names no real family.
pub fn newest_supported_family() -> String {
    MARKETING_NAMES
        .first()
        .and_then(|name| family_label(name))
        .unwrap_or_else(|| String::from("tahoe (26)"))
}

/// Whether a `major.minor` release belongs to one of the listed families.
fn known_family(major: u32, minor: u32) -> bool {
    name_for_release(major, minor).is_some()
}

/// `name (number)` for one family, with the 10.x line keeping its minor
/// (`catalina (10.15)`) because the major alone is ambiguous.
fn family_label(name: &str) -> Option<String> {
    let release = release_for_name(name)?;
    let number = if release.major >= 11 {
        release.major.to_string()
    } else {
        format!("{}.{}", release.major, release.minor)
    };
    Some(format!("{name} ({number})"))
}

/// Suggestions for the wizard's macOS version field, as `(value, label)`.
///
/// The list mirrors what `reims-util online-installer list` prints: every
/// marketing family (newest first) decorated with its number (`tahoe (26)`,
/// ..., `high-sierra (10.13)`), then the current selector when the online
/// installer accepts it (so a saved numeric release still shows). `latest`
/// is not suggested - it resolves to the newest family, which the list names
/// directly - but it stays accepted input. Nothing is fabricated past the
/// newest family: the engine's advertised range says which guests it
/// supports, not which releases Apple shipped, so a derived `27.0` would only
/// reach `reims-util` as an error. The values stay the raw selectors the
/// engine receives; only the labels carry the number.
pub fn offered_versions(current: &str) -> Vec<(String, String)> {
    let mut offered: Vec<(String, String)> = Vec::new();
    for name in MARKETING_NAMES {
        let label = family_label(name).unwrap_or_else(|| (*name).to_owned());
        push_unique(&mut offered, (*name).to_owned(), label);
    }
    let current = current.trim();
    if !current.is_empty()
        && let Ok(parsed) = MacOsVersion::parse(current)
    {
        let value = parsed.to_string();
        if installable_online(&value) {
            let label = value.clone();
            push_unique(&mut offered, value, label);
        }
    }
    offered
}

fn push_unique(offered: &mut Vec<(String, String)>, value: String, label: String) {
    if !offered
        .iter()
        .any(|(existing, _)| existing.eq_ignore_ascii_case(&value))
    {
        offered.push((value, label));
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
mod tests;
