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

/// Returns true when `value` is a safe single path component.
///
/// A safe name is non-empty, at most 255 bytes long, is neither `.` nor `..`,
/// does not start with `.`, and contains no `/`, `\`, NUL or other control
/// character. It can be joined onto a directory without escaping it.
///
/// This is the *permissive* policy (unicode and internal spaces allowed):
/// the guest bridge's `/files/` portal uses it directly. Clipboard file
/// names are stricter (ASCII, 128 bytes, no edge spaces) and live in the
/// guest bridge as `is_valid_clipboard_name`; shared-folder ids use the
/// same permissive check here plus the reserved-`share` exclusion in
/// [`super::SharedFolder`]'s validation.
#[must_use]
pub fn is_safe_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value != "."
        && value != ".."
        && !value.starts_with('.')
        && !value
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '\0') || c.is_control())
}

#[must_use]
pub(crate) fn has_extension(value: &str, extension: &str) -> bool {
    Path::new(value)
        .extension()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(extension))
}

/// Reason reported by both checks that constrain `EngineManifest::rom_filename`.
pub(crate) const ROM_FILENAME_REASON: &str = "must be a relative .rom filename";

#[must_use]
fn has_windows_prefix(value: &str) -> bool {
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
