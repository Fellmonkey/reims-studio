//! One error type for the launcher's I/O, configuration and tool calls.
//!
//! The GUI still speaks plain strings: [`AppError::to_string`] at the message
//! boundary keeps the text users already saw, while the variants keep the
//! path and the underlying cause for logs and tests.

use std::fmt;
use std::path::{Path, PathBuf};

use reims_core::prelude::ContractError;

/// Result alias used by the launcher's fallible helpers.
pub(crate) type AppResult<T> = Result<T, AppError>;

/// A launcher-side failure with the data needed to explain it.
#[derive(Debug)]
pub(crate) enum AppError {
    /// A filesystem operation failed.
    ///
    /// `path` is empty when the surrounding message already names the file and
    /// adding it again would change the text the user sees.
    Io {
        /// File or folder that failed.
        path: PathBuf,
        /// Underlying I/O failure.
        source: std::io::Error,
    },
    /// A TOML or JSON document could not be parsed or serialised.
    Config {
        /// Document that failed; empty when the caller's text names it.
        path: PathBuf,
        /// TOML or JSON failure.
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// A contract rejected its input.
    Contract(ContractError),
    /// `reims-ctl` could not be started or reported a failure.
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
            source,
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => describe(path, source, formatter),
            Self::Config { path, source } => describe(path, source, formatter),
            Self::Contract(error) => error.fmt(formatter),
            Self::Ctl(text) | Self::Invalid(text) | Self::Task(text) => formatter.write_str(text),
            // GUI message boundaries still carry errors as plain strings
            // (`Message` must be `Clone`, `AppError` cannot be: the
            // `Config` variant owns a boxed error), so the legacy cancel
            // text is reproduced verbatim here.
            Self::Cancelled => formatter.write_str("cancelled by user"),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Config { source, .. } => Some(source.as_ref()),
            Self::Contract(error) => Some(error),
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
        Self::Contract(source)
    }
}

impl From<toml::de::Error> for AppError {
    fn from(source: toml::de::Error) -> Self {
        Self::Config {
            path: PathBuf::new(),
            source: Box::new(source),
        }
    }
}

impl From<toml::ser::Error> for AppError {
    fn from(source: toml::ser::Error) -> Self {
        Self::Config {
            path: PathBuf::new(),
            source: Box::new(source),
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(source: serde_json::Error) -> Self {
        Self::Config {
            path: PathBuf::new(),
            source: Box::new(source),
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
    }

    #[test]
    fn io_errors_without_a_path_keep_the_bare_reason() {
        let error: AppError = io_error().into();
        assert_eq!(error.to_string(), "denied");
        assert!(error.source().is_some());
    }

    #[test]
    fn contract_errors_keep_their_message_and_cause() {
        let contract = ContractError::require(false, "ram_mib", "out of range")
            .expect_err("rejected contract");
        let error = AppError::from(contract);
        assert_eq!(error.to_string(), "ram_mib: out of range");
        assert!(error.source().is_some());
    }

    #[test]
    fn config_errors_keep_the_toml_cause() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("unsupported value"))
            }
        }
        let toml_error = toml::to_string(&Broken).expect_err("not serialisable");
        let error = AppError::from(toml_error);
        assert!(error.to_string().contains("unsupported value"), "{error}");
        assert!(error.source().is_some());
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
    }
}
