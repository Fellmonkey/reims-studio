//! Dev-only fixtures, builders and temporary roots for Reims Studio tests.
//!
//! The crate is unpublished and belongs in `dev-dependencies` only. Every
//! builder returns a contract that already passes
//! [`reims_core::contracts::Validate`]; a test mutates public fields to get a
//! variant instead of hand-writing JSON or TOML.
//!
//! ```
//! use reims_core::contracts::Validate;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let root = reims_testkit::temp_root();
//! let manifest = reims_testkit::manifest();
//! manifest.validate()?;
//! let path = root.write("engine/manifest.json", reims_testkit::manifest_json());
//! assert!(path.ends_with("engine/manifest.json"));
//! # Ok(())
//! # }
//! ```

// Fixtures fail loudly: a broken builder must fail the test that uses it,
// and there is no recovery path inside a test binary. `expect_used` fires
// in this crate (`write`, `temp_root`, the serializers); `unwrap_used`
// does not (no `unwrap` anywhere), so only `expect_used` is expected.
#![expect(
    clippy::expect_used,
    reason = "test fixtures fail loudly: a broken builder must fail the test that uses it"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use reims_core::contracts::{
    Channel, EngineIndex, EngineManifest, EngineRelease, HostOs, INDEX_SCHEMA_VERSION,
    MANIFEST_SCHEMA_VERSION, SETTINGS_SCHEMA_VERSION, Settings, VmConfig,
};
use reims_core::units::hex_lower;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Engine folder name used by [`manifest`] and [`release`].
pub const ENGINE_ID: &str = "win64-development-abc123";

/// An isolated portable root that removes itself when dropped.
#[derive(Debug)]
pub struct TempRoot {
    dir: tempfile::TempDir,
}

impl TempRoot {
    /// Returns the absolute path of the root.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Joins `relative` onto the root without creating anything.
    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Writes `contents` to `relative`, creating parent folders.
    ///
    /// # Panics
    ///
    /// Panics if the file cannot be written.
    pub fn write(&self, relative: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.join(relative);
        write_file(&path, contents).expect("write fixture file");
        path
    }

    /// Writes every `(relative path, contents)` pair, creating parent folders.
    ///
    /// # Panics
    ///
    /// Panics if any file in the tree cannot be written.
    pub fn write_tree(&self, spec: &[(&str, &str)]) -> &Path {
        write_tree(self.path(), spec).expect("write fixture tree");
        self.path()
    }
}

impl AsRef<Path> for TempRoot {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

/// Creates an isolated portable root; the folder is removed when dropped.
///
/// # Panics
///
/// Panics if the temporary directory cannot be created.
pub fn temp_root() -> TempRoot {
    TempRoot {
        dir: tempfile::tempdir().expect("create a temporary root"),
    }
}

fn write_file(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)
}

/// Writes every `(relative path, contents)` pair under `root`.
///
/// # Errors
///
/// Returns the first filesystem error while creating folders or files.
pub fn write_tree(root: &Path, spec: &[(&str, &str)]) -> io::Result<()> {
    for (relative, contents) in spec {
        write_file(&root.join(relative), contents)?;
    }
    Ok(())
}

/// Returns the workspace root at or above `manifest_dir`.
///
/// Walks up from `manifest_dir` (usually `env!("CARGO_MANIFEST_DIR")`) to
/// the first directory whose `Cargo.toml` holds a `[workspace]` table.
///
/// # Panics
///
/// Panics if no `Cargo.toml` with a `[workspace]` table exists at or above
/// `manifest_dir`.
pub fn workspace_root(manifest_dir: &str) -> PathBuf {
    for ancestor in Path::new(manifest_dir).ancestors() {
        let manifest = ancestor.join("Cargo.toml");
        let is_workspace = fs::read_to_string(&manifest)
            .is_ok_and(|text| text.lines().any(|line| line.trim() == "[workspace]"));
        if is_workspace {
            return ancestor.to_path_buf();
        }
    }
    panic!("no workspace root (Cargo.toml with [workspace]) at or above {manifest_dir}");
}

/// Returns the lowercase hex SHA-256 digest of `data`.
pub fn sha256(data: impl AsRef<[u8]>) -> String {
    hex_lower(&Sha256::digest(data.as_ref()))
}

// --------------------------------------------------------------------------
// Contract builders.
// --------------------------------------------------------------------------

/// Builds a valid `manifest.json` fixture for `os`, `channel` and
/// `engine_id`, with an empty file map.
///
/// Every other field carries the same defaults as [`manifest`]; a test
/// that needs a variant mutates the public fields afterwards instead of
/// hand-writing the whole literal.
pub fn manifest_for(os: HostOs, channel: Channel, engine_id: &str) -> EngineManifest {
    EngineManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        abi_version: 1,
        engine_id: engine_id.to_owned(),
        os,
        channel,
        source_revision: "abc123".to_owned(),
        qemu_revision: "def456".to_owned(),
        rom_filename: "ReimsGraphics.rom".to_owned(),
        video_prop_name: Some("video-disable".to_owned()),
        ovmf_code_size: 2_097_152,
        supported_macos_range: "26.4+".to_owned(),
        va_driver_name: Some("nvidia".to_owned()),
        va_drivers_relpath: Some("vaapi".to_owned()),
        files: BTreeMap::new(),
        guest_kexts: vec![
            "ReimsGraphics.kext/Contents/Info.plist".to_owned(),
            "RgfxGate.kext/Contents/Info.plist".to_owned(),
        ],
        capabilities: Vec::new(),
        min_launcher_version: None,
    }
}

/// Builds a valid `manifest.json` fixture for the Windows development channel.
///
/// File digests are real SHA-256 values of the relative paths, so the fixture
/// never carries a digest that no deployment could produce.
pub fn manifest() -> EngineManifest {
    let mut manifest = manifest_for(HostOs::Windows, Channel::Development, ENGINE_ID);
    for path in ["bin/qemu-system-x86_64.exe", "firmware/OVMF_CODE.fd"] {
        manifest.files.insert(path.to_owned(), sha256(path));
    }
    manifest
}

fn release_for(engine_id: &str, os: HostOs, channel: Channel) -> EngineRelease {
    EngineRelease {
        engine_id: engine_id.to_owned(),
        os,
        channel,
        abi_version: 1,
        archive_sha256: sha256(engine_id),
        archive_size: 209_715_200,
        url: format!(
            "https://github.com/example/reims-studio/releases/download/engines/{engine_id}.tar.zst"
        ),
        supported_macos_range: "26.4+".to_owned(),
        changelog: None,
        built_at: None,
        source_revision: None,
        qemu_revision: None,
        min_launcher_version: None,
    }
}

/// Builds the Windows development release described by [`manifest`].
pub fn release() -> EngineRelease {
    release_for(ENGINE_ID, HostOs::Windows, Channel::Development)
}

/// Builds a valid `index.json` fixture with one engine per host.
pub fn index() -> EngineIndex {
    EngineIndex {
        schema_version: INDEX_SCHEMA_VERSION,
        engines: vec![
            release(),
            release_for("linux64-master-def456", HostOs::Linux, Channel::Master),
        ],
    }
}

/// Builds a valid `settings.toml` fixture pinned to the development channel.
///
/// The channel is fixed, not host-derived, so fixture output is identical on
/// every CI runner.
pub fn settings() -> Settings {
    Settings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        channel: Channel::Development,
        bridge_port: 8080,
        qmp_port: 4444,
        gpu_select: String::new(),
    }
}

/// Builds a valid `vm.toml` fixture for a fresh `macos-tahoe` VM.
pub fn vm_config() -> VmConfig {
    VmConfig::new("macos-tahoe")
}

/// Serializes [`manifest`] as pretty JSON, matching a real `manifest.json`.
pub fn manifest_json() -> String {
    to_json(&manifest())
}

/// Serializes [`index`] as pretty JSON, matching a real `index.json`.
pub fn index_json() -> String {
    to_json(&index())
}

/// Serializes [`settings`] as TOML.
pub fn settings_toml() -> String {
    to_toml(&settings())
}

/// Serializes [`vm_config`] as TOML.
pub fn vm_toml() -> String {
    to_toml(&vm_config())
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string_pretty(value).expect("contract fixtures serialize to JSON")
}

fn to_toml(value: &impl Serialize) -> String {
    toml::to_string(value).expect("contract fixtures serialize to TOML")
}

/// A reader that serves `data` and sets `cancel` while streaming, the way
/// the UI cancels a download mid-body. The first copy loop iteration writes
/// the chunk, the next one observes the flag and aborts.
pub struct CancellingReader<'a> {
    data: &'a [u8],
    cancel: Arc<AtomicBool>,
}

impl<'a> CancellingReader<'a> {
    /// Creates a reader over `data` that raises `cancel` after the first chunk.
    pub fn new(data: &'a [u8], cancel: Arc<AtomicBool>) -> Self {
        Self { data, cancel }
    }
}

impl Read for CancellingReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.data.is_empty() {
            return Ok(0);
        }
        let read = self.data.len().min(buffer.len());
        buffer[..read].copy_from_slice(&self.data[..read]);
        self.data = &self.data[read..];
        // The UI sets this flag while the body is streaming.
        self.cancel.store(true, Ordering::Relaxed);
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use crate::ENGINE_ID;
    use crate::index;
    use crate::index_json;
    use crate::manifest;
    use crate::manifest_for;
    use crate::manifest_json;
    use crate::settings;
    use crate::settings_toml;
    use crate::sha256;
    use crate::temp_root;
    use crate::vm_config;
    use crate::vm_toml;
    use reims_core::contracts::{
        Channel, EngineIndex, EngineManifest, HostOs, Settings, VM_SCHEMA_VERSION, Validate,
        VmConfig, parse_json, parse_toml,
    };
    use std::fs;
    use std::path::Path;

    #[test]
    fn builders_produce_contracts_that_round_trip() {
        let manifest = manifest();
        manifest.validate().expect("manifest fixture");
        assert_eq!(manifest.engine_id, ENGINE_ID);
        assert_eq!(manifest.files.len(), 2);

        let index = index();
        index.validate().expect("index fixture");
        assert_eq!(index.engines.len(), 2);
        assert_ne!(index.engines[0].os, index.engines[1].os);

        let settings = settings();
        settings.validate().expect("settings fixture");
        assert_eq!(settings.channel, Channel::Development);
        let raw = settings_toml();
        assert_eq!(
            parse_toml::<Settings>(&raw, Path::new("settings.toml")).expect("parse settings"),
            settings
        );

        let vm = vm_config();
        vm.validate().expect("vm fixture");
        assert_eq!(vm.schema_version, VM_SCHEMA_VERSION);
        let raw = vm_toml();
        assert_eq!(
            parse_toml::<VmConfig>(&raw, Path::new("vm.toml")).expect("parse vm"),
            vm
        );

        let raw = manifest_json();
        assert_eq!(
            parse_json::<EngineManifest>(&raw, Path::new("manifest.json")).expect("parse manifest"),
            manifest
        );
        let raw = index_json();
        assert_eq!(
            parse_json::<EngineIndex>(&raw, Path::new("index.json")).expect("parse index"),
            index
        );
    }

    #[test]
    fn manifest_for_matches_manifest_except_for_the_files() {
        let base = manifest_for(HostOs::Windows, Channel::Development, ENGINE_ID);
        base.validate().expect("manifest_for fixture");
        assert!(base.files.is_empty());
        let mut expected = base.clone();
        expected.files = manifest().files;
        assert_eq!(manifest(), expected);
        let linux = manifest_for(HostOs::Linux, Channel::Master, "linux64-master-x");
        assert_eq!(linux.os, HostOs::Linux);
        assert_eq!(linux.channel, Channel::Master);
        assert_eq!(linux.engine_id, "linux64-master-x");
    }

    #[test]
    fn sha256_matches_published_vectors() {
        assert_eq!(
            sha256(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256("The quick brown fox jumps over the lazy dog"),
            "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592"
        );
        assert_eq!(sha256("abc").len(), 64);
    }

    #[test]
    fn temp_roots_are_isolated_and_clean_up() {
        let first = temp_root();
        let second = temp_root();
        assert_ne!(first.path(), second.path());
        first.write_tree(&[("logs/session.log", "one"), ("vm.toml", "two")]);
        assert_eq!(
            fs::read_to_string(first.join("logs/session.log")).expect("read log"),
            "one"
        );
        assert!(!second.join("logs/session.log").exists());

        let path = first.path().to_path_buf();
        drop(first);
        assert!(!path.exists(), "{} survived the drop", path.display());
    }
}
