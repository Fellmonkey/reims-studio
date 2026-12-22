//! Release selection and SHA256 verification.
//!
//! # Quick start
//!
//! ```
//! use reims_core::contracts::{Channel, EngineIndex, HostArch, HostOs};
//! use reims_engine_mgr::select_release;
//!
//! let index = EngineIndex { schema_version: 1, engines: Vec::new() };
//! assert!(
//!     select_release(&index, HostOs::Linux, HostArch::X86_64, Channel::Master).is_none()
//! );
//! ```

use std::io::Read;
use std::path::Path;

use reims_core::contracts::{Channel, EngineIndex, EngineRelease, HostArch, HostOs};
use reims_core::error::IoError;
use reims_core::units::hex_lower;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Failures of engine selection, verification and installation.
#[derive(Debug, Error)]
pub enum EngineError {
    /// A versioned contract failed validation.
    #[error(transparent)]
    Contract(#[from] reims_core::contracts::ContractError),
    /// A file operation failed.
    #[error("cannot access {0}")]
    Io(#[from] IoError),
    /// The archive digest does not match the release index.
    #[error("SHA256 mismatch: expected {expected}, got {actual}")]
    HashMismatch {
        /// Digest from `index.json`.
        expected: String,
        /// Digest computed from the file.
        actual: String,
    },
    /// The archive contains an unsafe path.
    #[error("unsafe archive path: {0}")]
    UnsafePath(String),
    /// The archive format is invalid.
    #[error("invalid engine archive: {0}")]
    InvalidArchive(String),
}

impl EngineError {
    pub(crate) fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io(IoError::new(path, source))
    }
}

/// Returns the first release matching host OS, architecture and channel.
///
/// A release without an [`arch`](EngineRelease::arch) field counts as
/// x86_64. `index.json` is curated by release automation; its order defines
/// priority. Returns `None` when the index has no release for `os`, `arch`
/// and `channel`. The index is assumed to be validated by
/// [`reims_core::contracts::Validate::validate`].
pub fn select_release(
    index: &EngineIndex,
    os: HostOs,
    arch: HostArch,
    channel: Channel,
) -> Option<&EngineRelease> {
    index
        .engines
        .iter()
        .find(|release| release.runs_on(os, arch) && release.channel == channel)
}

/// Computes the lowercase SHA256 digest of in-memory bytes.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

/// Read buffer for hashing a file: one MiB keeps the syscall count low on
/// multi-hundred-megabyte engine bundles without holding the archive in RAM.
const HASH_BUFFER_BYTES: usize = 1024 * 1024;

/// Computes the lowercase SHA256 digest of a file.
///
/// # Errors
///
/// Returns [`EngineError::Io`] when the file cannot be read.
pub fn sha256_file(path: &Path) -> Result<String, EngineError> {
    let mut file = std::fs::File::open(path).map_err(|source| EngineError::io(path, source))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; HASH_BUFFER_BYTES];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| EngineError::io(path, source))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Verifies a downloaded archive against `index.json` before unpacking.
///
/// For an install prefer [`crate::unpack_verified_tar_zst`], which verifies and
/// unpacks in one pass: a separate check followed by an unpack re-reads the
/// file and leaves a time-of-check/time-of-use gap.
///
/// # Errors
///
/// Returns [`EngineError::HashMismatch`] for a corrupted or replaced asset.
pub fn verify_archive(path: &Path, expected: &str) -> Result<(), EngineError> {
    let actual = sha256_file(path)?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(EngineError::HashMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::EngineError;
    use crate::select_release;
    use crate::sha256_file;
    use crate::verify_archive;
    use std::io::Write as _;

    use reims_core::contracts::{
        Channel, EngineIndex, EngineRelease, HostArch, HostOs, INDEX_SCHEMA_VERSION, Validate,
    };

    fn release(
        engine_id: &str,
        os: HostOs,
        arch: Option<HostArch>,
        channel: Channel,
    ) -> EngineRelease {
        EngineRelease {
            engine_id: String::from(engine_id),
            os,
            arch,
            channel,
            abi_version: 1,
            archive_sha256: String::new(),
            archive_size: 1,
            url: String::from("https://example.invalid/engine.tar.zst"),
            supported_macos_range: String::from("26.4+"),
            changelog: None,
            built_at: None,
            source_revision: None,
            qemu_revision: None,
            min_launcher_version: None,
        }
    }

    #[test]
    fn selects_the_first_matching_release() {
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![
                release(
                    "win64-development-a",
                    HostOs::Windows,
                    None,
                    Channel::Development,
                ),
                release("linux64-master-b", HostOs::Linux, None, Channel::Master),
            ],
        };
        let selected = select_release(
            &index,
            HostOs::Windows,
            HostArch::X86_64,
            Channel::Development,
        )
        .expect("windows development release");
        assert_eq!(selected.engine_id, "win64-development-a");
        assert!(
            select_release(&index, HostOs::Linux, HostArch::X86_64, Channel::Patched).is_none()
        );
    }

    #[test]
    fn legacy_release_without_arch_is_selected_only_on_x86_64() {
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![release(
                "linux64-master-legacy",
                HostOs::Linux,
                None,
                Channel::Master,
            )],
        };
        let selected = select_release(&index, HostOs::Linux, HostArch::X86_64, Channel::Master)
            .expect("a legacy entry is an x86_64 release");
        assert_eq!(selected.engine_id, "linux64-master-legacy");
        assert!(
            select_release(&index, HostOs::Linux, HostArch::Aarch64, Channel::Master).is_none(),
            "a legacy entry must not be offered on ARM"
        );
    }

    #[test]
    fn arm_release_is_selected_only_on_aarch64() {
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![release(
                "linuxarm64-master-arm",
                HostOs::Linux,
                Some(HostArch::Aarch64),
                Channel::Master,
            )],
        };
        let selected = select_release(&index, HostOs::Linux, HostArch::Aarch64, Channel::Master)
            .expect("an aarch64 release is selected on ARM");
        assert_eq!(selected.engine_id, "linuxarm64-master-arm");
        assert!(
            select_release(&index, HostOs::Linux, HostArch::X86_64, Channel::Master).is_none(),
            "an aarch64 entry must not be offered on x86_64"
        );
    }

    #[test]
    fn sha256_matches_a_known_vector() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("payload.bin");
        let mut file = std::fs::File::create(&path).expect("create file");
        file.write_all(b"abc").expect("write file");
        drop(file);
        let digest = sha256_file(&path).expect("digest");
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        verify_archive(&path, &digest).expect("verified");
        assert!(matches!(
            verify_archive(&path, &"0".repeat(64)),
            Err(EngineError::HashMismatch { .. })
        ));
    }

    #[test]
    fn verify_rejects_corrupted_and_accepts_uppercase_digest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("engine.tar.zst");
        std::fs::write(&path, b"engine payload").expect("write archive");
        let digest = sha256_file(&path).expect("digest");
        let upper = digest.to_ascii_uppercase();

        verify_archive(&path, &upper).expect("uppercase digest is accepted");

        std::fs::write(&path, b"engine payloae").expect("corrupt archive");
        for expected in [digest.as_str(), upper.as_str()] {
            assert!(matches!(
                verify_archive(&path, expected),
                Err(EngineError::HashMismatch { .. })
            ));
        }
    }

    #[test]
    fn manifest_fixture_still_validates() {
        let mut manifest =
            reims_testkit::manifest_for(HostOs::Linux, Channel::Master, "linux64-master-a");
        manifest.source_revision = String::from("a");
        manifest.qemu_revision = String::from("b");
        manifest.rom_filename = String::from("Test.rom");
        manifest.ovmf_code_size = 1;
        manifest.va_driver_name = None;
        manifest.va_drivers_relpath = None;
        manifest.guest_kexts = Vec::new();
        manifest.validate().expect("valid manifest");
    }
}
