//! One error type for the launcher's I/O, configuration and tool calls.
//!
//! [`Message`](crate::Message) carries `AppError` directly, so handlers can
//! match on the variant (for example a user cancel) instead of comparing
//! display text. [`fmt::Display`] output is unchanged from the string era:
//! i18n boundaries still call [`AppError::to_string`] for the exact text
//! users already saw.
//!
//! # English at the boundary
//!
//! `AppError` is never translated in place: its [`fmt::Display`] is the
//! English serialization used by the CLI/MCP output and by logs. The GUI's
//! localized path renders a sentence around it (`Notice::key_error` passes
//! the English detail as a Fluent argument), it does not localize the error
//! itself.
//!
//! That is the intended path, not the current state of every GUI call site:
//! several handlers still store the English `Display` text directly in a
//! legacy notice (`Notice::error`), for example the control-plane
//! error text kept by `actions/update/vm.rs` and the Doctor/diagnose paths.
//! Those files sit on the architecture suite's shrink-only legacy-notice
//! baseline (`crates/app/tests/architecture.rs`), so the English detail can
//! reach the screen untranslated until they migrate to `Notice::key_error`.
//!
//! [`AppError::Ctl`] is produced by the control-plane client in
//! `actions/ctl` from `reims-ctl`'s own English output: wire detail, never
//! UI copy (though a legacy notice may still display it verbatim).
//! [`AppError::Cancelled`] keeps its legacy English sentence because GUI
//! boundaries compared against it before the enum existed.
//!
//! [`AppError::Invalid`] and [`AppError::Task`] carry whatever the producer
//! wrote: GUI call sites pass already-localized sentences, while CLI and
//! worker call sites pass English. Consumers must treat them as opaque
//! detail.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reims_core::prelude::ContractError;

/// Result alias used by the launcher's fallible helpers.
pub(crate) type AppResult<T> = Result<T, AppError>;

/// A launcher-side failure with the data needed to explain it.
///
/// `Clone` so `Message` can carry it: the typed sources are shared through
/// [`Arc`] because neither [`std::io::Error`] nor [`ContractError`] is itself
/// `Clone` (their `serde_json::Error` / custom-error payloads cannot be
/// copied), while the `Config` source is captured as display text at
/// construction.
#[derive(Debug, Clone)]
pub(crate) enum AppError {
    /// A filesystem operation failed.
    ///
    /// `path` is empty when the surrounding message already names the file and
    /// adding it again would change the text the user sees.
    Io {
        /// File or folder that failed.
        path: PathBuf,
        /// Underlying I/O failure, shared so clones keep the exact error.
        source: Arc<std::io::Error>,
    },
    /// A TOML or JSON document could not be parsed or serialised.
    Config {
        /// Document that failed; empty when the caller's text names it.
        path: PathBuf,
        /// Display text of the TOML or JSON failure, captured at construction
        /// (the boxed error itself is dropped: it is not `Clone`).
        message: String,
    },
    /// A contract rejected its input, shared so clones keep the exact error.
    Contract(Arc<ContractError>),
    /// `reims-ctl` could not be started or reported a failure.
    ///
    /// Built by the control-plane client from the CLI's English output
    /// (see the module docs); a legacy notice may still display that text
    /// verbatim.
    Ctl(String),
    /// User-editable input did not validate.
    Invalid(String),
    /// A background task did not complete.
    Task(String),
    /// The user cancelled a download mid-stream.
    Cancelled,
}

impl AppError {
    /// Wraps an I/O failure whose message already names the offending file.
    pub(crate) fn io(source: std::io::Error) -> Self {
        Self::io_at(PathBuf::new(), source)
    }

    /// Wraps an I/O failure together with the file it happened on.
    pub(crate) fn io_at(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source: Arc::new(source),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => describe(path, source.as_ref(), formatter),
            Self::Config { path, message } => describe(path, message.as_str(), formatter),
            Self::Contract(error) => write!(formatter, "{error}"),
            Self::Ctl(text) | Self::Invalid(text) | Self::Task(text) => formatter.write_str(text),
            // Legacy cancel text, reproduced verbatim: GUI boundaries
            // compared against this string before `AppError` travelled
            // through `Message` directly.
            Self::Cancelled => formatter.write_str("cancelled by user"),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(&**source),
            // The boxed cause was captured as display text at construction
            // (see the `Config` variant), so there is no error left to chain.
            Self::Config { .. } => None,
            Self::Contract(error) => Some(&**error),
            Self::Ctl(_) | Self::Invalid(_) | Self::Task(_) | Self::Cancelled => None,
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(source: std::io::Error) -> Self {
        Self::io(source)
    }
}

impl From<ContractError> for AppError {
    fn from(source: ContractError) -> Self {
        Self::Contract(Arc::new(source))
    }
}

impl From<toml::de::Error> for AppError {
    fn from(source: toml::de::Error) -> Self {
        Self::Config {
            path: PathBuf::new(),
            message: source.to_string(),
        }
    }
}

impl From<toml::ser::Error> for AppError {
    fn from(source: toml::ser::Error) -> Self {
        Self::Config {
            path: PathBuf::new(),
            message: source.to_string(),
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(source: serde_json::Error) -> Self {
        Self::Config {
            path: PathBuf::new(),
            message: source.to_string(),
        }
    }
}

/// Formats `path: source`, or just `source` when the path is unknown.
fn describe(
    path: &Path,
    source: &(impl fmt::Display + ?Sized),
    formatter: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    if path.as_os_str().is_empty() {
        write!(formatter, "{source}")
    } else {
        write!(formatter, "{}: {source}", path.display())
    }
}

#[cfg(test)]
mod tests {
    use crate::AppError;
    use reims_core::prelude::ContractError;
    use std::error::Error as _;

    fn io_error() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied")
    }

    #[test]
    fn io_errors_read_like_path_colon_source() {
        let error = AppError::io_at("settings.toml", io_error());
        assert_eq!(error.to_string(), "settings.toml: denied");
        assert!(error.source().is_some());
        assert_eq!(error.clone().to_string(), "settings.toml: denied");
    }

    #[test]
    fn io_errors_without_a_path_keep_the_bare_reason() {
        let error: AppError = io_error().into();
        assert_eq!(error.to_string(), "denied");
        assert!(error.source().is_some());
        assert_eq!(error.clone().to_string(), "denied");
    }

    #[test]
    fn contract_errors_keep_their_message_and_cause() {
        let contract = ContractError::require(false, "ram_mib", "out of range")
            .expect_err("rejected contract");
        let error = AppError::from(contract);
        assert_eq!(error.to_string(), "ram_mib: out of range");
        assert!(error.source().is_some());
        assert_eq!(error.clone().to_string(), "ram_mib: out of range");
        assert!(error.clone().source().is_some());
    }

    #[test]
    fn config_errors_keep_the_toml_text_without_a_cause() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("unsupported value"))
            }
        }
        let toml_error = toml::to_string(&Broken).expect_err("not serialisable");
        let error = AppError::from(toml_error);
        assert!(error.to_string().contains("unsupported value"), "{error}");
        // The boxed cause is captured as text at construction so the error
        // stays `Clone` for `Message`; no source chain remains to expose.
        assert!(error.source().is_none());
        assert_eq!(error.clone().to_string(), error.to_string());
    }

    #[test]
    fn tool_and_input_errors_display_their_text_verbatim() {
        assert_eq!(
            AppError::Ctl(String::from("reims-ctl failed: boom")).to_string(),
            "reims-ctl failed: boom"
        );
        assert_eq!(
            AppError::Invalid(String::from("invalid RAM")).to_string(),
            "invalid RAM"
        );
        assert_eq!(
            AppError::Task(String::from("doctor task failed")).to_string(),
            "doctor task failed"
        );
        assert!(AppError::Ctl(String::new()).source().is_none());
    }

    #[test]
    fn cancelled_displays_the_legacy_cancel_message() {
        let error = AppError::Cancelled;
        assert_eq!(error.to_string(), "cancelled by user");
        assert!(error.source().is_none());
        assert_eq!(error.clone().to_string(), "cancelled by user");
    }
}
