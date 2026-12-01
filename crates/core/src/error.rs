//! Shared error constructors.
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
//! assert!(matches!(error, ContractError::Io { .. }));
//! assert!(error.to_string().starts_with("cannot read vm.toml: "));
//! ```

use std::path::Path;

use crate::contracts::ContractError;

/// Builds [`ContractError::Io`] with the printable form of `path`.
pub fn io(path: &Path, source: std::io::Error) -> ContractError {
    ContractError::Io {
        path: path.display().to_string(),
        source,
    }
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
}
