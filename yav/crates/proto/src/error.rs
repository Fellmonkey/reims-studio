//! Shared validation errors for protocol messages.

use std::fmt;

/// A protocol contract violation detected before or after serialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// The envelope header carries a version other than [`crate::PROTOCOL_VERSION`].
    UnsupportedVersion {
        /// Version found in the envelope.
        found: u32,
        /// Version this crate implements.
        expected: u32,
    },
    /// A required text field was empty.
    EmptyField {
        /// Name of the offending field.
        field: &'static str,
    },
    /// A text or byte field exceeded its contract bound.
    FieldTooLong {
        /// Name of the offending field.
        field: &'static str,
        /// Actual byte length.
        len: usize,
        /// Maximum accepted byte length.
        max: usize,
    },
    /// A numeric field fell outside its contract range.
    FieldOutOfRange {
        /// Name of the offending field.
        field: &'static str,
        /// Actual value.
        value: u64,
        /// Minimum accepted value (inclusive).
        min: u64,
        /// Maximum accepted value (inclusive).
        max: u64,
    },
    /// A field failed a structural check.
    InvalidField {
        /// Name of the offending field.
        field: &'static str,
        /// Short reason the value was rejected.
        reason: &'static str,
    },
    /// A collection exceeded its contract bound.
    TooManyItems {
        /// Name of the offending collection field.
        field: &'static str,
        /// Actual number of items.
        count: usize,
        /// Maximum accepted number of items.
        max: usize,
    },
    /// An encoded envelope exceeded [`crate::MAX_ENVELOPE_BYTES`].
    MessageTooLarge {
        /// Actual encoded size in bytes.
        size: usize,
        /// Maximum accepted encoded size in bytes.
        max: usize,
    },
    /// JSON encoding or decoding failed.
    Json {
        /// Parser or serializer error text.
        message: String,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { found, expected } => {
                write!(
                    f,
                    "unsupported protocol version {found}; expected {expected}"
                )
            }
            Self::EmptyField { field } => write!(f, "{field} must not be empty"),
            Self::FieldTooLong { field, len, max } => {
                write!(f, "{field} is {len} bytes; maximum is {max}")
            }
            Self::FieldOutOfRange {
                field,
                value,
                min,
                max,
            } => write!(f, "{field} value {value} is outside {min}..={max}"),
            Self::InvalidField { field, reason } => write!(f, "{field} is invalid: {reason}"),
            Self::TooManyItems { field, count, max } => {
                write!(f, "{field} has {count} items; maximum is {max}")
            }
            Self::MessageTooLarge { size, max } => {
                write!(f, "encoded envelope is {size} bytes; maximum is {max}")
            }
            Self::Json { message } => write!(f, "JSON error: {message}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

impl From<serde_json::Error> for ProtocolError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json {
            message: error.to_string(),
        }
    }
}

/// Rejects an empty required text field.
pub(crate) fn require_non_empty(field: &'static str, value: &str) -> Result<(), ProtocolError> {
    if value.is_empty() {
        Err(ProtocolError::EmptyField { field })
    } else {
        Ok(())
    }
}

/// Rejects text longer than `max` UTF-8 bytes.
pub(crate) fn check_text_len(
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<(), ProtocolError> {
    check_len(field, value.len(), max)
}

/// Rejects a byte length above `max`.
pub(crate) fn check_len(field: &'static str, len: usize, max: usize) -> Result<(), ProtocolError> {
    if len > max {
        Err(ProtocolError::FieldTooLong { field, len, max })
    } else {
        Ok(())
    }
}

/// Rejects a collection with more than `max` items.
pub(crate) fn check_count(
    field: &'static str,
    count: usize,
    max: usize,
) -> Result<(), ProtocolError> {
    if count > max {
        Err(ProtocolError::TooManyItems { field, count, max })
    } else {
        Ok(())
    }
}
