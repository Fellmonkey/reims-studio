//! Reading, parsing and validating contract files.

use std::fmt;
use std::path::Path;

use serde::de::DeserializeOwned;
use thiserror::Error;

/// A filesystem failure together with the path that failed.
///
/// [`fmt::Display`] renders `path: reason`, which is the exact suffix every
/// caller-specific message uses (`cannot read …`, `cannot access …`,
/// `log rotation failed for …`). The underlying [`std::io::Error`] stays
/// reachable through [`std::error::Error::source`].
#[derive(Debug)]
pub struct IoError {
    path: String,
    source: std::io::Error,
}

impl IoError {
    /// Wraps `source` with the printable form of `path`.
    pub fn new(path: &Path, source: std::io::Error) -> Self {
        Self {
            path: path.display().to_string(),
            source,
        }
    }

    /// Returns the path exactly as it was formatted when the error was built.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the underlying I/O failure.
    #[must_use]
    pub fn source_error(&self) -> &std::io::Error {
        &self.source
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path, self.source)
    }
}

impl std::error::Error for IoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Failures while reading, parsing or validating a contract file.
#[derive(Debug, Error)]
pub enum ContractError {
    /// The file could not be read.
    #[error("cannot read {0}")]
    Io(#[from] IoError),
    /// The file is not valid JSON.
    #[error("invalid JSON in {path}: {source}")]
    Json {
        /// Path that failed.
        path: String,
        /// Underlying parse failure.
        #[source]
        source: serde_json::Error,
    },
    /// The file is not valid TOML.
    #[error("invalid TOML in {path}: {source}")]
    Toml {
        /// Path that failed.
        path: String,
        /// Underlying parse failure.
        #[source]
        source: toml::de::Error,
    },
    /// A field has an invalid value.
    #[error("{field}: {reason}")]
    Invalid {
        /// Name of the offending field.
        field: &'static str,
        /// Why the value was rejected.
        reason: String,
    },
    /// A value that must be unique occurs twice.
    #[error("duplicate {field}: {value}")]
    Duplicate {
        /// Name of the field.
        field: &'static str,
        /// Offending value.
        value: String,
    },
    /// A crash signature contains an invalid regular expression.
    #[error("signature {id}: invalid pattern: {source}")]
    Pattern {
        /// Signature identifier.
        id: String,
        /// Regex failure.
        #[source]
        source: regex::Error,
    },
    /// A string does not name any variant of an enumerated field.
    #[error("unknown {field}: {value}")]
    UnknownVariant {
        /// Name of the field.
        field: &'static str,
        /// Offending value.
        value: String,
    },
}

impl ContractError {
    fn invalid(field: &'static str, reason: impl Into<String>) -> Self {
        Self::Invalid {
            field,
            reason: reason.into(),
        }
    }

    /// Returns [`ContractError::Invalid`] unless `condition` holds.
    ///
    /// Validators read as a list of invariants instead of repeated
    /// `if !… { return Err(…) }` blocks.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` and `reason` when
    /// `condition` is false.
    pub fn require(
        condition: bool,
        field: &'static str,
        reason: impl Into<String>,
    ) -> Result<(), Self> {
        if condition {
            Ok(())
        } else {
            Err(Self::invalid(field, reason))
        }
    }

    /// Returns [`ContractError::Invalid`] unless `value` is a safe single path
    /// component, as defined by [`is_safe_name`].
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` and `reason` when
    /// `value` is unsafe.
    pub fn require_name(
        field: &'static str,
        value: &str,
        reason: impl Into<String>,
    ) -> Result<(), Self> {
        Self::require(is_safe_name(value), field, reason)
    }

    /// Returns [`ContractError::Invalid`] when `value` is port 0.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` when `value` is 0.
    pub fn require_port(field: &'static str, value: u16) -> Result<(), Self> {
        Self::require(value != 0, field, "must not be 0")
    }

    /// Returns [`ContractError::Invalid`] unless `value` is a SHA256 digest of
    /// 64 hexadecimal characters.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Invalid`] with `field` and `reason` when
    /// `value` is not a digest.
    pub fn require_sha256(
        field: &'static str,
        value: &str,
        reason: impl Into<String>,
    ) -> Result<(), Self> {
        Self::require(is_sha256(value), field, reason)
    }
}

/// A contract that validates its own invariants after deserialization.
pub trait Validate {
    /// Checks the invariants that serde cannot express.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError`] when a field violates the contract.
    fn validate(&self) -> Result<(), ContractError> {
        Ok(())
    }
}

/// Reads and validates a JSON contract file.
///
/// # Errors
///
/// Returns [`ContractError`] on I/O, JSON or validation failure.
pub fn load_json<T: DeserializeOwned + Validate>(path: &Path) -> Result<T, ContractError> {
    let raw = std::fs::read_to_string(path).map_err(|source| IoError::new(path, source))?;
    parse_json(&raw, path)
}

/// Parses and validates a JSON document.
///
/// # Errors
///
/// Returns [`ContractError`] on JSON or validation failure.
pub fn parse_json<T: DeserializeOwned + Validate>(
    raw: &str,
    path: &Path,
) -> Result<T, ContractError> {
    let value: T = serde_json::from_str(raw).map_err(|source| ContractError::Json {
        path: path.display().to_string(),
        source,
    })?;
    value.validate()?;
    Ok(value)
}

/// Reads and validates a TOML contract file.
///
/// # Errors
///
/// Returns [`ContractError`] on I/O, TOML or validation failure.
pub fn load_toml<T: DeserializeOwned + Validate>(path: &Path) -> Result<T, ContractError> {
    let raw = std::fs::read_to_string(path).map_err(|source| IoError::new(path, source))?;
    parse_toml(&raw, path)
}

/// Parses and validates a TOML document.
///
/// # Errors
///
/// Returns [`ContractError`] on TOML or validation failure.
pub fn parse_toml<T: DeserializeOwned + Validate>(
    raw: &str,
    path: &Path,
) -> Result<T, ContractError> {
    let value: T = toml::from_str(raw).map_err(|source| ContractError::Toml {
        path: path.display().to_string(),
        source,
    })?;
    value.validate()?;
    Ok(value)
}

/// Whether `value` looks like a SHA256 digest: 64 hexadecimal digits.
#[must_use]
pub fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[must_use]
pub(crate) fn is_hex_id(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The 8-byte signature every PNG stream starts with, shared by the
/// platform clipboard reader and the guest bridge so the two spellings
/// cannot drift.
pub const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// True when `bytes` starts with [`PNG_SIGNATURE`] — the one spelling
/// of the check (guest-agent keeps a mirror because it ships to the
/// guest without a prod `reims-core` dependency).
#[must_use]
pub fn has_png_signature(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_SIGNATURE.len() && bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE
}

/// Byte cap of one file-name component in the shared name policies:
/// 255 bytes, the common filesystem component limit.
pub const MAX_FILE_NAME_BYTES: usize = 255;

/// Whether `character` is a bidirectional format control: the marks,
/// embeddings, overrides and isolates that reorder how a name renders (a
/// right-to-left override can display `evil.exe` as `exe.live`). The emoji
/// joiner (ZWJ, U+200D) is not a bidi control and stays allowed.
fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Whether `character` may appear in a clipboard file name: anything but
/// a control character, a bidi format control or one of the characters
/// reserved on Windows (`/ \ : * ? " < > |`). Unicode letters, emoji and
/// internal spaces are welcome, so real guest names round-trip.
///
/// This is the one character class behind [`is_valid_clipboard_name`];
/// producers that sanitize a name (the launcher's host-capture mapper)
/// map through the same predicate instead of re-listing the set.
#[must_use]
pub fn is_clipboard_name_char(character: char) -> bool {
    !character.is_control()
        && !is_bidi_control(character)
        && !matches!(
            character,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        )
}

/// Returns true when `value` is a safe single path component.
///
/// A safe name is non-empty, at most 255 bytes long, is neither `.` nor `..`,
/// does not start with `.`, and contains no `/`, `\`, NUL or other control
/// character. Bidirectional format controls are refused too: they render a
/// name differently than it is stored, so an extension could be spoofed.
/// It never contains a path separator, so it names exactly one component.
///
/// It is not a Windows drive check: `:` is legal in macOS/Linux file names,
/// so `C:foo` passes here, yet `PathBuf::push` on Windows treats it as
/// drive-relative and *replaces* the base directory. Callers that join
/// untrusted names onto a directory on Windows must also reject
/// [`has_windows_prefix`] segments (the guest bridge does) or verify the
/// joined path still starts with the base.
///
/// This is the *permissive* policy (unicode and internal spaces allowed):
/// the guest bridge's `/files/` portal uses it directly. Clipboard file
/// names use the stricter [`is_valid_clipboard_name`] below (reserved
/// characters rejected, no edge spaces); shared-folder ids use the
/// same permissive check here plus the reserved-`share` exclusion in
/// [`super::SharedFolder`]'s validation.
#[must_use]
pub fn is_safe_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FILE_NAME_BYTES
        && value != "."
        && value != ".."
        && !value.starts_with('.')
        && !value
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '\0') || c.is_control() || is_bidi_control(c))
}

/// Whether `value` is a usable clipboard file name: 1..=255 bytes, not
/// `.` or `..`, no leading/trailing space or trailing dot, and no
/// control, bidi-control or reserved (`/ \ : * ? " < > |`) characters.
/// Unicode letters, brackets, `+`, `#`, emoji (ZWJ sequences included) and
/// internal spaces are welcome — real guest file names must round-trip,
/// so the name is validated against the characters invalid on both
/// filesystems rather than restricted to an ASCII set. This is the
/// bridge's gatekeeper predicate, shared here so the bridge, the
/// launcher-side revalidation, and (by mirror) the guest agent cannot
/// drift apart.
#[must_use]
pub fn is_valid_clipboard_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FILE_NAME_BYTES
        && value != "."
        && value != ".."
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.ends_with('.')
        && value.chars().all(is_clipboard_name_char)
}

#[must_use]
pub(crate) fn has_extension(value: &str, extension: &str) -> bool {
    Path::new(value)
        .extension()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(extension))
}

/// Reason reported by both checks that constrain `EngineManifest::rom_filename`.
pub(crate) const ROM_FILENAME_REASON: &str = "must be a relative .rom filename";

/// Whether `value` starts with a Windows drive prefix (`C:...`):
/// shared by the stored-path policy here and the engine archive
/// extractor, which must reject drive-relative entry names on every
/// host.
#[must_use]
pub fn has_windows_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

#[must_use]
pub(crate) fn is_safe_relative_path(value: &str) -> bool {
    !value.is_empty()
        && !has_windows_prefix(value)
        && !value.starts_with(['/', '\\'])
        && !value.contains('\0')
        && !value
            .split(['/', '\\'])
            .any(|part| part.is_empty() || part == "." || part == "..")
}

/// Returns true when `value` is a colon-separated six-byte MAC address.
#[must_use]
pub fn is_mac_address(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    parts.len() == 6 && parts.iter().all(|part| is_hex_id(part, 2))
}

/// Failure to parse a MAC address with [`parse_mac_address`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum MacAddressError {
    /// The text is not six one- or two-digit hexadecimal bytes (after
    /// trimming and folding `-` separators to `:`).
    #[error("invalid MAC address")]
    Invalid,
}

/// Parses a MAC address (`52:54:00:11:22:33` or `52-54-00-11-22-33`):
/// surrounding whitespace is trimmed, `-` separators fold to `:`, and
/// each of the six parts must be one or two ASCII hexadecimal digits --
/// the same alphabet [`is_mac_address`] requires, so a signed spelling
/// such as `+5` (which integer parsing would accept) is refused.
///
/// # Errors
///
/// Returns [`MacAddressError::Invalid`] when the part count is not six,
/// a part is empty or longer than two digits, or a part is not hex.
pub fn parse_mac_address(value: &str) -> Result<[u8; 6], MacAddressError> {
    let normalized = value.trim().replace('-', ":");
    let parts: Vec<&str> = normalized.split(':').collect();
    if parts.len() != 6 {
        return Err(MacAddressError::Invalid);
    }
    let mut mac = [0u8; 6];
    for (slot, part) in mac.iter_mut().zip(parts.iter()) {
        if part.is_empty() || part.len() > 2 || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(MacAddressError::Invalid);
        }
        *slot = u8::from_str_radix(part, 16).map_err(|_| MacAddressError::Invalid)?;
    }
    Ok(mac)
}

pub(crate) fn check_schema(
    value: u32,
    expected: u32,
    field: &'static str,
) -> Result<(), ContractError> {
    if value == expected {
        Ok(())
    } else {
        Err(ContractError::invalid(
            field,
            format!("unsupported version {value}, expected {expected}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use proptest::prelude::*;

    use super::{
        ContractError, MacAddressError, PNG_SIGNATURE, has_png_signature, is_clipboard_name_char,
        is_mac_address, is_safe_name, is_safe_relative_path, is_sha256, is_valid_clipboard_name,
        parse_mac_address,
    };

    fn sha(letter: char) -> String {
        letter.to_string().repeat(64)
    }

    fn assert_invalid(
        result: Result<(), ContractError>,
        expected_field: &'static str,
        expected_reason: &str,
    ) {
        match result {
            Err(ContractError::Invalid { field, reason }) => {
                assert_eq!(field, expected_field);
                assert_eq!(reason, expected_reason);
            }
            other => panic!(
                "expected Invalid {{ field: {expected_field:?}, reason: {expected_reason:?} }}, got {other:?}"
            ),
        }
    }

    #[test]
    fn require_reports_the_field_and_reason() {
        ContractError::require(true, "port", "unused").expect("true passes");
        match ContractError::require(false, "port", "must not be 0") {
            Err(ContractError::Invalid { field, reason }) => {
                assert_eq!(field, "port");
                assert_eq!(reason, "must not be 0");
            }
            other => panic!("expected an Invalid error, got {other:?}"),
        }
    }

    #[test]
    fn require_name_accepts_safe_components() {
        let longest = "a".repeat(255);
        for name in ["a", "macos-tahoe", "ReimsGraphics.rom", "ВМ-1", &longest] {
            ContractError::require_name("engine_id", name, "unsafe folder name")
                .unwrap_or_else(|error| panic!("{name:?} should be safe: {error}"));
        }
    }

    #[test]
    fn require_name_rejects_unsafe_components_and_reports_the_field() {
        let too_long = "a".repeat(256);
        let long_unicode = "я".repeat(128);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "a\0b",
            "bell\u{7}",
            "new\nline",
            too_long.as_str(),
            long_unicode.as_str(),
        ] {
            assert_invalid(
                ContractError::require_name("rom_filename", name, "unsafe folder name"),
                "rom_filename",
                "unsafe folder name",
            );
        }
    }

    #[test]
    fn require_port_accepts_every_non_zero_port() {
        for port in [1_u16, 80, 8080, u16::MAX] {
            ContractError::require_port("bridge_port", port).expect("non-zero port is valid");
        }
    }

    #[test]
    fn require_port_rejects_zero_and_reports_the_field() {
        assert_invalid(
            ContractError::require_port("qmp_port", 0),
            "qmp_port",
            "must not be 0",
        );
    }

    #[test]
    fn require_sha256_accepts_lowercase_and_uppercase_digests() {
        for digest in [sha('a'), sha('0'), sha('f'), sha('A'), sha('F')] {
            ContractError::require_sha256("archive_sha256", &digest, "must be a SHA256 digest")
                .unwrap_or_else(|error| panic!("{digest} should be a digest: {error}"));
        }
    }

    #[test]
    fn require_sha256_rejects_malformed_digests_and_reports_the_field() {
        let short = "a".repeat(63);
        let long = "a".repeat(65);
        let non_hex = format!("{}g", "a".repeat(63));
        let all_non_hex = "x".repeat(64);
        for digest in [
            "",
            short.as_str(),
            long.as_str(),
            non_hex.as_str(),
            all_non_hex.as_str(),
        ] {
            assert_invalid(
                ContractError::require_sha256("archive_sha256", digest, "must be a SHA256 digest"),
                "archive_sha256",
                "must be a SHA256 digest",
            );
        }
    }

    #[test]
    fn require_sha256_keeps_the_reason_of_the_call_site() {
        let path = "firmware/OVMF_CODE.fd";
        assert_invalid(
            ContractError::require_sha256(
                "files",
                "not-a-digest",
                format!("{path} has no SHA256 digest"),
            ),
            "files",
            "firmware/OVMF_CODE.fd has no SHA256 digest",
        );
    }

    #[test]
    fn parse_mac_address_accepts_colon_dash_trim_and_short_parts() {
        let expected = [0x52, 0x54, 0, 0x11, 0x22, 0x33];
        assert_eq!(parse_mac_address("52:54:00:11:22:33"), Ok(expected));
        assert_eq!(parse_mac_address("52-54-00-11-22-33"), Ok(expected));
        assert_eq!(parse_mac_address(" 52:54:00:11:22:33 "), Ok(expected));
        assert_eq!(
            parse_mac_address("5:4:0:1:2:3"),
            Ok([0x05, 0x04, 0, 0x01, 0x02, 0x03])
        );
        for invalid in [
            "52:54:00:11:22",
            "52:54:00:11:22:33:44",
            "zz:54:00:11:22:33",
            "052:54:00:11:22:33",
            "52::00:11:22:33",
            // Integer parsing would take a sign; the parser must not.
            "+5:54:00:11:22:33",
            "52:+4:00:11:22:33",
            "52:-4:00:11:22:33",
            "",
        ] {
            assert_eq!(
                parse_mac_address(invalid),
                Err(MacAddressError::Invalid),
                "{invalid:?}"
            );
        }
    }

    /// The two MAC spellings agree on what a byte part is: one or two
    /// hex digits, never a signed integer spelling.
    #[test]
    fn mac_address_parsers_agree_on_hex_parts() {
        assert!(is_mac_address("52:54:00:11:22:33"));
        assert_eq!(
            parse_mac_address("52:54:00:11:22:33"),
            Ok([0x52, 0x54, 0, 0x11, 0x22, 0x33])
        );
        assert!(!is_mac_address("+2:54:00:11:22:33"));
        assert_eq!(
            parse_mac_address("+2:54:00:11:22:33"),
            Err(MacAddressError::Invalid)
        );
    }

    #[test]
    fn safe_names_accept_ordinary_components() {
        let longest = "a".repeat(255);
        for name in [
            "a",
            "macos-tahoe",
            "ReimsGraphics.rom",
            "ВМ-1",
            "name.with.dots",
            longest.as_str(),
        ] {
            assert!(is_safe_name(name), "{name:?} should be safe");
        }
    }

    /// G-01 characterization: `:` is legal on macOS/Linux, so the permissive
    /// predicate accepts drive-prefixed segments, while a Windows join of one
    /// replaces the base. Pinned so a future semantic change is deliberate;
    /// the guest bridge guards its joins separately.
    #[test]
    fn safe_names_accept_drive_prefixed_segments_that_joiners_must_guard() {
        use super::has_windows_prefix;

        assert!(is_safe_name("C:foo"));
        assert!(is_safe_name("C:"));
        assert!(has_windows_prefix("C:foo"));
        #[cfg(windows)]
        {
            let joined = Path::new(r"C:\share").join("C:foo");
            assert_eq!(joined, Path::new("C:foo"), "push replaces the base");
        }
        #[cfg(not(windows))]
        assert_eq!(
            Path::new("/share").join("C:foo"),
            Path::new("/share/C:foo"),
            "only Windows reads the colon as a drive"
        );
    }

    #[test]
    fn safe_names_reject_dangerous_components() {
        let too_long = "a".repeat(256);
        let long_unicode = "я".repeat(128);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "a\0b",
            "bell\u{7}",
            "new\nline",
            // Bidi format controls reorder the rendered name.
            "evil\u{202E}exe.txt",
            "\u{2066}spoof\u{2069}.txt",
            "mark\u{200F}.txt",
            too_long.as_str(),
            long_unicode.as_str(),
        ] {
            assert!(!is_safe_name(name), "{name:?} should be unsafe");
        }
        // The emoji joiner is not a bidi control: family emoji stay safe.
        assert!(is_safe_name("family 👨‍👩‍👧‍👦.txt"));
    }

    #[test]
    fn png_signature_requires_the_full_eight_bytes() {
        assert!(has_png_signature(&PNG_SIGNATURE));
        let mut with_payload = PNG_SIGNATURE.to_vec();
        with_payload.push(0);
        assert!(
            has_png_signature(&with_payload),
            "a trailing payload is fine"
        );
        assert!(!has_png_signature(&[]));
        assert!(!has_png_signature(&PNG_SIGNATURE[..7]));
        let mut wrong_last = PNG_SIGNATURE;
        wrong_last[7] = 0;
        assert!(!has_png_signature(&wrong_last));
        let mut wrong_first = PNG_SIGNATURE;
        wrong_first[0] = 0;
        assert!(!has_png_signature(&wrong_first));
    }

    #[test]
    fn clipboard_names_accept_real_filenames_and_reject_each_bad_shape() {
        let longest = "a".repeat(255);
        for name in [
            "a",
            "file name.txt",
            "ВМ-1 + notes [draft].txt",
            ".hidden",
            "family 👨‍👩‍👧‍👦.txt",
            longest.as_str(),
        ] {
            assert!(is_valid_clipboard_name(name), "{name:?} should be valid");
        }
        let too_long = "a".repeat(256);
        let mut invalid: Vec<String> = [
            "",
            ".",
            "..",
            " leading",
            "trailing ",
            "trailing.",
            "a\u{7}b",
            "a\nb",
            // Bidi controls can display a different extension than stored.
            "evil\u{202E}exe.txt",
            "\u{2066}spoof\u{2069}.txt",
            too_long.as_str(),
        ]
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
        for reserved in ['/', '\\', ':', '*', '?', '"', '<', '>', '|'] {
            invalid.push(format!("a{reserved}b"));
        }
        for name in &invalid {
            assert!(!is_valid_clipboard_name(name), "{name:?} should be invalid");
        }

        // The per-character predicate is the one character class behind
        // the name check (the launcher's sanitizer maps through it): a
        // name of two plain characters around one probe is valid exactly
        // when the probe passes.
        for character in [
            'a', ' ', '.', '-', '_', 'ä', '中', '😀', '\u{200D}', '/', '\\', ':', '*', '?', '"',
            '<', '>', '|', '\u{7}', '\n', '\u{202E}', '\u{2066}',
        ] {
            let name = format!("a{character}b");
            assert_eq!(
                is_valid_clipboard_name(&name),
                is_clipboard_name_char(character),
                "{character:?}"
            );
        }
    }

    proptest! {
        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn sha256_validator_accepts_hex_strings(value in "[0-9a-f]{64}") {
            prop_assert!(is_sha256(&value));
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn mac_addresses_round_trip(bytes in prop::array::uniform6(any::<u8>())) {
            let text = format!(
                "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
            );
            prop_assert!(is_mac_address(&text));
        }

        /// The validating and parsing spellings agree on what a part is:
        /// `is_mac_address` accepts exactly two hex digits, the parser one
        /// or two, and whatever the parser accepts re-spells as a canonical
        /// address the validator accepts (no signed `+5` part survives).
        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn mac_address_parse_agrees_with_validation_on_generated_parts(parts in prop::array::uniform6("[0-9a-f+]{1,3}")) {
            let text = parts.join(":");
            let hex = |part: &str| part.bytes().all(|byte| byte.is_ascii_hexdigit());
            prop_assert_eq!(
                is_mac_address(&text),
                parts.iter().all(|part| part.len() == 2 && hex(part))
            );
            prop_assert_eq!(
                parse_mac_address(&text).is_ok(),
                parts.iter().all(|part| (1..=2).contains(&part.len()) && hex(part))
            );
            if let Ok(bytes) = parse_mac_address(&text) {
                let canonical = bytes
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(":");
                prop_assert!(is_mac_address(&canonical));
                prop_assert_eq!(parse_mac_address(&canonical), Ok(bytes));
            }
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn safe_names_are_single_normal_components(value in "[A-Za-z0-9_-]{1,255}") {
            prop_assert!(is_safe_name(&value));
            prop_assert!(value.len() <= 255);
            prop_assert!(value != "." && value != "..");
            prop_assert!(!value.starts_with('.'));
            prop_assert!(!value.chars().any(|c| matches!(c, '/' | '\\' | '\0')));
            prop_assert!(!value.chars().any(char::is_control));
            let components: Vec<_> = Path::new(&value).components().collect();
            prop_assert_eq!(components.len(), 1);
            prop_assert!(matches!(components[0], std::path::Component::Normal(_)));
            prop_assert!(!Path::new(&value).is_absolute());
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn safe_names_never_pass_separators_or_hidden_prefixes(
            body in ".*",
            separator in prop::sample::select(vec!['/', '\\', '\0', '\u{7}', '\n']),
        ) {
            let embedded = format!("a{body}{separator}b");
            prop_assert!(!is_safe_name(&embedded));
            let hidden = format!(".{body}");
            prop_assert!(!is_safe_name(&hidden));
        }

        #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
        #[test]
        fn safe_names_and_paths_property(body in ".*") {
            for value in ["", ".", "..", "./x", "a/../b", "a//b", "/x", "\\x", "C:\\x"] {
                prop_assert!(!is_safe_name(value));
                prop_assert!(!is_safe_relative_path(value));
            }
            for separator in ['/', '\\', '\0'] {
                let name = format!("a{body}{separator}b");
                prop_assert!(!is_safe_name(&name));
            }
            let nul_path = format!("a{body}\0b");
            prop_assert!(!is_safe_relative_path(&nul_path));
        }
    }
}
