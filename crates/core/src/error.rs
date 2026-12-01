//! Shared error constructors.
//!
//! Every crate in the workspace reports a failed filesystem call the same way:
//! an [`IoError`] that prints `path: reason`. The path is formatted when the
//! error is built, so the message survives a `to_string()` at the UI boundary.
//!
//! # Quick start
//!
//! ```
//! use std::path::Path;
//!
//! use reims_core::contracts::ContractError;
//! use reims_core::error;
//!
//! let failure = std::io::Error::other("disk is on fire");
//! let error = error::io(Path::new("vm.toml"), failure);
//! assert!(matches!(error, ContractError::Io(_)));
//! assert!(error.to_string().starts_with("cannot read vm.toml: "));
//! ```

use std::fmt;
use std::path::Path;

use crate::contracts::ContractError;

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
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the underlying I/O failure.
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

/// Builds [`ContractError::Io`] with the printable form of `path`.
pub fn io(path: &Path, source: std::io::Error) -> ContractError {
    ContractError::Io(IoError::new(path, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_offending_path() {
        let error = io(
            Path::new("vms/macos-tahoe/vm.toml"),
            std::io::Error::other("boom"),
        );
        assert_eq!(
            error.to_string(),
            "cannot read vms/macos-tahoe/vm.toml: boom"
        );
    }

    #[test]
    fn shared_error_keeps_the_path_and_the_cause() {
        let error = IoError::new(Path::new("vm.toml"), std::io::Error::other("boom"));
        assert_eq!(error.path(), "vm.toml");
        assert_eq!(error.to_string(), "vm.toml: boom");
        assert_eq!(error.source_error().to_string(), "boom");
        assert!(std::error::Error::source(&error).is_some());
    }
}
