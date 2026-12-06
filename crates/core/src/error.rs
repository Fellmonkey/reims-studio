//! Shared error constructor.
//!
//! Every crate in the workspace reports a failed filesystem call the same way:
//! an [`IoError`] wrapped in [`ContractError::Io`] that prints `path: reason`.
//! The path is formatted when the error is built, so the message survives a
//! `to_string()` at the UI boundary. [`IoError`] itself lives in
//! [`crate::contracts`] next to the error enum it feeds; this module keeps
//! the [`io`] constructor callers already use.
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

use std::path::Path;

use crate::contracts::ContractError;

pub use crate::contracts::IoError;

/// Builds [`ContractError::Io`] with the printable form of `path`.
pub fn io(path: &Path, source: std::io::Error) -> ContractError {
    ContractError::Io(IoError::new(path, source))
}

#[cfg(test)]
mod tests {

    use crate::IoError;
    use crate::error::io;
    use std::path::Path;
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
