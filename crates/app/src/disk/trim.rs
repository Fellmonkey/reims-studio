//! Guest trim (APFS `trimspace`) contract types and pure result mapping.
//!
//! The guest answers `shrink_preflight` with
//! `{free_bytes, volume, trim_supported, apfs}` and `shrink` with
//! `{supported, method, trimmed_bytes}`. Parsing and the decision to run
//! `shrink` stay pure here so the action layer only moves values.

use serde_json::Value;

/// Parsed `shrink_preflight` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShrinkPreflight {
    /// Free bytes the guest volume reported before trimming.
    pub free_bytes: u64,
    /// Guest volume path, e.g. `/System/Volumes/Data`.
    pub volume: String,
    /// Whether the guest reports trim support for the volume.
    pub trim_supported: bool,
    /// Whether the volume is APFS.
    pub apfs: bool,
}

/// Parsed `shrink` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShrinkResult {
    /// Whether the guest actually trimmed the volume.
    pub supported: bool,
    /// Guest method, e.g. `apfs_trimspace` or `none`.
    pub method: String,
    /// Bytes the guest reports as trimmed.
    pub trimmed_bytes: u64,
}

/// Why a guest volume cannot be trimmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrimUnsupported {
    /// The volume is not APFS.
    NotApfs,
    /// The guest reports that trim is not supported.
    TrimNotSupported,
}

/// What to do after a preflight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrimDecision {
    /// Submit `shrink` and report its result.
    Shrink,
    /// Explain why the volume cannot be trimmed.
    Unsupported(TrimUnsupported),
}

/// Final guest trim outcome carried back to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TrimOutcome {
    /// The guest trimmed free space.
    Trimmed {
        /// Bytes the guest reports trimmed.
        trimmed_bytes: u64,
        /// Free bytes reported before trimming.
        free_bytes: u64,
        /// Guest volume path.
        volume: String,
        /// Method the guest reported.
        method: String,
    },
    /// The guest volume cannot be trimmed.
    Unsupported {
        /// Free bytes reported before trimming.
        free_bytes: u64,
        /// Guest volume path.
        volume: String,
        /// Reason trimming is unavailable.
        reason: TrimUnsupported,
    },
}

/// Parses the JSON result of `shrink_preflight`.
///
/// # Errors
///
/// Returns a message when the result is not an object or lacks a required
/// field, so a malformed guest answer is reported instead of guessed.
pub(crate) fn parse_shrink_preflight(value: &Value) -> Result<ShrinkPreflight, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("shrink_preflight result is not an object"))?;
    let free_bytes = object
        .get("free_bytes")
        .and_then(Value::as_u64)
        .ok_or_else(|| String::from("shrink_preflight result has no free_bytes"))?;
    let trim_supported = object
        .get("trim_supported")
        .and_then(Value::as_bool)
        .ok_or_else(|| String::from("shrink_preflight result has no trim_supported"))?;
    let apfs = object
        .get("apfs")
        .and_then(Value::as_bool)
        .ok_or_else(|| String::from("shrink_preflight result has no apfs"))?;
    let volume = object
        .get("volume")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok(ShrinkPreflight {
        free_bytes,
        volume,
        trim_supported,
        apfs,
    })
}

/// Parses the JSON result of `shrink`.
///
/// # Errors
///
/// Returns a message when the result is not an object or lacks `supported`.
pub(crate) fn parse_shrink_result(value: &Value) -> Result<ShrinkResult, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("shrink result is not an object"))?;
    let supported = object
        .get("supported")
        .and_then(Value::as_bool)
        .ok_or_else(|| String::from("shrink result has no supported flag"))?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_owned();
    let trimmed_bytes = object
        .get("trimmed_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Ok(ShrinkResult {
        supported,
        method,
        trimmed_bytes,
    })
}

/// Decides whether a preflight allows `shrink` or explains why it does not.
pub(crate) fn trim_decision(preflight: &ShrinkPreflight) -> TrimDecision {
    if !preflight.apfs {
        return TrimDecision::Unsupported(TrimUnsupported::NotApfs);
    }
    if !preflight.trim_supported {
        return TrimDecision::Unsupported(TrimUnsupported::TrimNotSupported);
    }
    TrimDecision::Shrink
}

#[cfg(test)]
mod tests {
    use super::{
        TrimDecision, TrimUnsupported, parse_shrink_preflight, parse_shrink_result, trim_decision,
    };
    use serde_json::json;

    #[test]
    fn preflight_parses_contract_shape_and_checks_apfs_and_trim() {
        let apfs = parse_shrink_preflight(&json!({
            "free_bytes": 12345678,
            "volume": "/System/Volumes/Data",
            "trim_supported": true,
            "apfs": true
        }))
        .expect("preflight");
        assert_eq!(apfs.free_bytes, 12_345_678);
        assert_eq!(apfs.volume, "/System/Volumes/Data");
        assert_eq!(trim_decision(&apfs), TrimDecision::Shrink);

        let no_trim = parse_shrink_preflight(&json!({
            "free_bytes": 10,
            "volume": "/System/Volumes/Data",
            "trim_supported": false,
            "apfs": true
        }))
        .expect("preflight");
        assert_eq!(
            trim_decision(&no_trim),
            TrimDecision::Unsupported(TrimUnsupported::TrimNotSupported)
        );

        let not_apfs = parse_shrink_preflight(&json!({
            "free_bytes": 10,
            "volume": "/Volumes/ExFAT",
            "trim_supported": true,
            "apfs": false
        }))
        .expect("preflight");
        assert_eq!(
            trim_decision(&not_apfs),
            TrimDecision::Unsupported(TrimUnsupported::NotApfs)
        );
    }

    #[test]
    fn malformed_preflight_and_shrink_results_are_rejected() {
        assert!(parse_shrink_preflight(&json!([])).is_err());
        assert!(parse_shrink_preflight(&json!({"free_bytes": 1})).is_err());
        assert!(parse_shrink_result(&json!({})).is_err());
        let result = parse_shrink_result(&json!({
            "supported": true,
            "method": "apfs_trimspace",
            "trimmed_bytes": 987654
        }))
        .expect("shrink result");
        assert!(result.supported);
        assert_eq!(result.method, "apfs_trimspace");
        assert_eq!(result.trimmed_bytes, 987_654);
        let none = parse_shrink_result(&json!({
            "supported": false,
            "method": "none",
            "trimmed_bytes": 0
        }))
        .expect("unsupported shrink result");
        assert!(!none.supported);
    }
}
