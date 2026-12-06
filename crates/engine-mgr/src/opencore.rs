//! Validation of the OVMF pair that `reims-util` writes for a VM.
//!
//! `OpenCore` images and OVMF files themselves are produced by the bundled
//! `reims-util`; this crate only checks that the two firmware files form a
//! usable pair before the launcher attaches them.

use std::path::Path;

use crate::manager::EngineError;

/// Checks that both OVMF firmware files of a VM are present and usable.
///
/// `OVMF_CODE` is the executable firmware volume and `OVMF_VARS` is the
/// writable variable store. They are different artifacts and have different
/// sizes by design: a real pair from `reims-util` is 3,653,632 and 540,672
/// bytes. Comparing their sizes for equality rejects every correctly built VM.
///
/// # Errors
///
/// Returns [`EngineError::InvalidArchive`] when either file is missing or
/// empty.
pub fn check_ovmf_pair(code: &Path, variables: &Path) -> Result<(), EngineError> {
    for file in [code, variables] {
        let size = std::fs::metadata(file)
            .map_err(|source| EngineError::io(file, source))?
            .len();
        if size == 0 {
            return Err(EngineError::InvalidArchive(format!(
                "OVMF firmware file is empty: {}",
                file.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use crate::check_ovmf_pair;
    #[test]
    fn rejects_an_empty_or_missing_firmware_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let code = directory.path().join("OVMF_CODE.fd");
        let vars = directory.path().join("OVMF_VARS.fd");
        std::fs::write(&code, vec![0u8; 16]).expect("code");
        std::fs::write(&vars, vec![0u8; 8]).expect("vars");
        check_ovmf_pair(&code, &vars).expect("a smaller variable store is normal");
        std::fs::write(&vars, b"").expect("empty vars");
        assert!(check_ovmf_pair(&code, &vars).is_err());
        std::fs::remove_file(&code).expect("remove code");
        assert!(check_ovmf_pair(&code, &vars).is_err());
    }

    #[test]
    fn a_real_code_and_variable_store_pair_is_accepted() {
        let directory = tempfile::tempdir().expect("temp dir");
        let code = directory.path().join("OVMF_CODE.fd");
        let vars = directory.path().join("OVMF_VARS.fd");
        // Sizes of the pair that `reims-util` writes for macos-tahoe. The old
        // size-equality check rejected this valid pair.
        std::fs::write(&code, vec![0u8; 3_653_632]).expect("code");
        std::fs::write(&vars, vec![0u8; 540_672]).expect("vars");
        check_ovmf_pair(&code, &vars).expect("a real firmware pair must validate");
    }
}
