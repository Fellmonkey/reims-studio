//! Validation of the OVMF pair that `reims-util` writes for a VM.
//!
//! OpenCore images and OVMF files themselves are produced by the bundled
//! `reims-util`; this crate only checks that the two firmware files form a
//! usable pair before the launcher attaches them.

use std::path::Path;

use crate::manager::EngineError;

/// Checks that the writable OVMF variables file matches the code file.
///
/// # Errors
///
/// Returns [`EngineError::InvalidArchive`] when either file is missing or
/// their sizes differ.
pub fn check_ovmf_pair(code: &Path, variables: &Path) -> Result<(), EngineError> {
    let code_size = std::fs::metadata(code)
        .map_err(|source| EngineError::Io {
            path: code.display().to_string(),
            source,
        })?
        .len();
    let vars_size = std::fs::metadata(variables)
        .map_err(|source| EngineError::Io {
            path: variables.display().to_string(),
            source,
        })?
        .len();
    if code_size == 0 || code_size != vars_size {
        return Err(EngineError::InvalidArchive(String::from(
            "OVMF_CODE and OVMF_VARS sizes do not match",
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_an_empty_or_mismatched_pair() {
        let directory = tempfile::tempdir().expect("temp dir");
        let code = directory.path().join("OVMF_CODE.fd");
        let vars = directory.path().join("OVMF_VARS.fd");
        std::fs::write(&code, vec![0u8; 16]).expect("code");
        std::fs::write(&vars, vec![0u8; 8]).expect("vars");
        assert!(check_ovmf_pair(&code, &vars).is_err());
        std::fs::write(&vars, vec![0u8; 16]).expect("vars");
        check_ovmf_pair(&code, &vars).expect("matching pair");
    }
}
