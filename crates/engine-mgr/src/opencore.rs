//! Validation of the OVMF pair that `reims-util` writes for a VM.
//!
//! `OpenCore` images and OVMF files themselves are produced by the bundled
//! `reims-util`; this crate only checks that the two firmware files form a
//! usable pair before the launcher attaches them.

use std::io::Read;
use std::path::Path;

use crate::manager::EngineError;

/// Smallest accepted firmware file: one complete firmware-volume header.
const MIN_OVMF_BYTES: u64 = 0x48;
/// Offset of the 64-bit firmware-volume length in the header.
const FV_LENGTH_OFFSET: usize = 0x20;
/// Offset of the `_FVH` signature in the header.
const FV_SIGNATURE_OFFSET: usize = 0x28;
/// Signature that starts every EFI firmware volume.
const FV_SIGNATURE: &[u8; 4] = b"_FVH";
/// Bytes of the header this check needs to read.
const OVMF_HEADER_BYTES: usize = FV_SIGNATURE_OFFSET + FV_SIGNATURE.len();

/// Checks that both OVMF firmware files of a VM are present and usable.
///
/// `OVMF_CODE` is the executable firmware volume and `OVMF_VARS` is the
/// writable variable store. They are different artifacts and have different
/// sizes by design: a real pair from `reims-util` is 3,653,632 and 540,672
/// bytes. Comparing their sizes for equality rejects every correctly built VM.
///
/// A merely non-empty file is not enough either: a truncated download keeps a
/// plausible size but no usable firmware. Each file must carry a firmware
/// volume header whose declared length fits inside the file.
///
/// # Errors
///
/// Returns [`EngineError::InvalidArchive`] when either file is missing,
/// shorter than a firmware-volume header, has no `_FVH` signature, or declares
/// a volume longer than the file.
pub fn check_ovmf_pair(code: &Path, variables: &Path) -> Result<(), EngineError> {
    for file in [code, variables] {
        let size = std::fs::metadata(file)
            .map_err(|source| EngineError::io(file, source))?
            .len();
        if size < MIN_OVMF_BYTES {
            return Err(EngineError::InvalidArchive(format!(
                "OVMF firmware file is too short to hold a firmware volume header: {} ({size} bytes)",
                file.display()
            )));
        }
        let mut header = [0_u8; OVMF_HEADER_BYTES];
        let mut open = std::fs::File::open(file).map_err(|source| EngineError::io(file, source))?;
        open.read_exact(&mut header)
            .map_err(|source| EngineError::io(file, source))?;
        if &header[FV_SIGNATURE_OFFSET..OVMF_HEADER_BYTES] != FV_SIGNATURE {
            return Err(EngineError::InvalidArchive(format!(
                "OVMF firmware file has no firmware-volume header: {}",
                file.display()
            )));
        }
        let mut length = [0_u8; 8];
        length.copy_from_slice(&header[FV_LENGTH_OFFSET..FV_SIGNATURE_OFFSET]);
        let declared = u64::from_le_bytes(length);
        if declared < MIN_OVMF_BYTES || declared > size {
            return Err(EngineError::InvalidArchive(format!(
                "OVMF firmware volume is truncated: declared {declared} bytes, file has {size}: {}",
                file.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use crate::check_ovmf_pair;

    /// One plausible firmware volume: `_FVH` signature and a declared length.
    fn firmware(size: usize, declared: u64) -> Vec<u8> {
        let mut bytes = vec![0_u8; size];
        if size >= 0x28 {
            bytes[0x20..0x28].copy_from_slice(&declared.to_le_bytes());
        }
        if size >= 0x2C {
            bytes[0x28..0x2C].copy_from_slice(b"_FVH");
        }
        bytes
    }

    #[test]
    fn rejects_an_empty_or_missing_firmware_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let code = directory.path().join("OVMF_CODE.fd");
        let vars = directory.path().join("OVMF_VARS.fd");
        std::fs::write(&code, firmware(0x48, 0x48)).expect("code");
        std::fs::write(&vars, firmware(0x48, 0x48)).expect("vars");
        check_ovmf_pair(&code, &vars).expect("two minimal firmware volumes are usable");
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
        // size-equality check rejected this valid pair. OVMF_CODE holds
        // several volumes, so its first declared length is below the file
        // size; OVMF_VARS is exactly one volume.
        std::fs::write(&code, firmware(3_653_632, 3_440_640)).expect("code");
        std::fs::write(&vars, firmware(540_672, 540_672)).expect("vars");
        check_ovmf_pair(&code, &vars).expect("a real firmware pair must validate");
    }

    #[test]
    fn rejects_a_truncated_or_headerless_firmware_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let code = directory.path().join("OVMF_CODE.fd");
        let vars = directory.path().join("OVMF_VARS.fd");
        std::fs::write(&code, firmware(0x48, 0x48)).expect("code");
        // The header is intact but claims more data than the file carries.
        std::fs::write(&vars, firmware(0x48, 0x1000)).expect("truncated vars");
        assert!(check_ovmf_pair(&code, &vars).is_err());
        // A file long enough to pass a size check but without a volume header.
        std::fs::write(&vars, vec![0_u8; 0x1000]).expect("headerless vars");
        assert!(check_ovmf_pair(&code, &vars).is_err());
    }
}
