//! Release selection and SHA256 verification.
//!
//! # Quick start
//!
//! ```
//! use reims_core::contracts::{Channel, EngineIndex, HostOs};
//! use reims_engine_mgr::select_release;
//!
//! let index = EngineIndex { schema_version: 1, engines: Vec::new() };
//! assert!(select_release(&index, HostOs::Linux, Channel::Master).is_none());
//! ```

use std::io::Read;
use std::path::Path;

use reims_core::contracts::{Channel, EngineIndex, EngineRelease, HostOs};
use reims_core::error::IoError;
use sha2::{Digest, Sha256};
use thiserror::Error;

const HEX: &[u8; 16] = b"0123456789abcdef";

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

/// Returns the first release matching host and channel.
///
/// `index.json` is curated by release automation; its order defines priority.
///
/// # Returns
///
/// `None` when the index has no release for `os` and `channel`. The index is
/// assumed to be validated by
/// [`reims_core::contracts::Validate::validate`].
pub fn select_release(index: &EngineIndex, os: HostOs, channel: Channel) -> Option<&EngineRelease> {
    index
        .engines
        .iter()
        .find(|release| release.os == os && release.channel == channel)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

/// Computes the lowercase SHA256 digest of in-memory bytes.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

/// Computes the lowercase SHA256 digest of a file.
///
/// # Errors
///
/// Returns [`EngineError::Io`] when the file cannot be read.
pub fn sha256_file(path: &Path) -> Result<String, EngineError> {
    let mut file = std::fs::File::open(path).map_err(|source| EngineError::io(path, source))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|source| EngineError::io(path, source))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

/// Verifies a downloaded archive against `index.json` before unpacking.
///
/// # Errors
///
/// Returns [`EngineError::HashMismatch`] for a corrupted or replaced asset.
pub fn verify_archive(path: &Path, expected: &str) -> Result<(), EngineError> {
    let actual = sha256_file(path)?;
    if actual != expected.to_ascii_lowercase() {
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
    use std::collections::BTreeMap;
    use std::io::Write as _;

    use reims_core::contracts::{
        Channel, EngineIndex, EngineManifest, EngineRelease, HostOs, INDEX_SCHEMA_VERSION,
        MANIFEST_SCHEMA_VERSION, Validate,
    };

    #[test]
    fn selects_the_first_matching_release() {
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![
                EngineRelease {
                    engine_id: String::from("win64-development-a"),
                    os: HostOs::Windows,
                    channel: Channel::Development,
                    abi_version: 1,
                    archive_sha256: String::new(),
                    archive_size: 1,
                    url: String::from("https://example.invalid/a"),
                    supported_macos_range: String::from("26.4+"),
                    changelog: None,
                    built_at: None,
                    source_revision: None,
                    qemu_revision: None,
                },
                EngineRelease {
                    engine_id: String::from("linux64-master-b"),
                    os: HostOs::Linux,
                    channel: Channel::Master,
                    abi_version: 1,
                    archive_sha256: String::new(),
                    archive_size: 1,
                    url: String::from("https://example.invalid/b"),
                    supported_macos_range: String::from("26.4+"),
                    changelog: None,
                    built_at: None,
                    source_revision: None,
                    qemu_revision: None,
                },
            ],
        };
        let selected = select_release(&index, HostOs::Windows, Channel::Development)
            .expect("windows development release");
        assert_eq!(selected.engine_id, "win64-development-a");
        assert!(select_release(&index, HostOs::Linux, Channel::Patched).is_none());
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
        let manifest = EngineManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            abi_version: 1,
            engine_id: String::from("linux64-master-a"),
            os: HostOs::Linux,
            channel: Channel::Master,
            source_revision: String::from("a"),
            qemu_revision: String::from("b"),
            rom_filename: String::from("Test.rom"),
            video_prop_name: Some(String::from("video-disable")),
            ovmf_code_size: 1,
            supported_macos_range: String::from("26.4+"),
            va_driver_name: None,
            va_drivers_relpath: None,
            files: BTreeMap::new(),
            guest_kexts: Vec::new(),
            capabilities: Vec::new(),
        };
        manifest.validate().expect("valid manifest");
    }
}
