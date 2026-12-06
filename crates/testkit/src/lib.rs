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
//! let root = reims_testkit::temp_root();
//! let manifest = reims_testkit::manifest();
//! manifest.validate().expect("builder output is valid");
//! let path = root.write("engine/manifest.json", reims_testkit::manifest_json());
//! assert!(path.ends_with("engine/manifest.json"));
//! ```

// Fixtures fail loudly: a broken builder must fail the test that uses it,
// and there is no recovery path inside a test binary.
#![allow(clippy::expect_used, clippy::unwrap_used)]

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
use serde::Serialize;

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
    pub fn write(&self, relative: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.join(relative);
        write_file(&path, contents).expect("write fixture file");
        path
    }

    /// Writes every `(relative path, contents)` pair, creating parent folders.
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

// --------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), kept in std so the crate needs no crypto dependency.
// --------------------------------------------------------------------------

const ROUND_CONSTANTS: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

const INITIAL_STATE: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

fn compress(state: &mut [u32; 8], block: &[u8]) {
    let mut schedule = [0u32; 64];
    for (slot, chunk) in schedule.iter_mut().zip(block.as_chunks::<4>().0) {
        *slot = u32::from_be_bytes(*chunk);
    }
    for index in 16..64 {
        let s0 = schedule[index - 15].rotate_right(7)
            ^ schedule[index - 15].rotate_right(18)
            ^ (schedule[index - 15] >> 3);
        let s1 = schedule[index - 2].rotate_right(17)
            ^ schedule[index - 2].rotate_right(19)
            ^ (schedule[index - 2] >> 10);
        schedule[index] = schedule[index - 16]
            .wrapping_add(s0)
            .wrapping_add(schedule[index - 7])
            .wrapping_add(s1);
    }

    let mut working = *state;
    for (round, constant) in ROUND_CONSTANTS.iter().enumerate() {
        let s1 =
            working[4].rotate_right(6) ^ working[4].rotate_right(11) ^ working[4].rotate_right(25);
        let choose = (working[4] & working[5]) ^ (!working[4] & working[6]);
        let temp1 = working[7]
            .wrapping_add(s1)
            .wrapping_add(choose)
            .wrapping_add(*constant)
            .wrapping_add(schedule[round]);
        let s0 =
            working[0].rotate_right(2) ^ working[0].rotate_right(13) ^ working[0].rotate_right(22);
        let majority =
            (working[0] & working[1]) ^ (working[0] & working[2]) ^ (working[1] & working[2]);
        let temp2 = s0.wrapping_add(majority);

        working[7] = working[6];
        working[6] = working[5];
        working[5] = working[4];
        working[4] = working[3].wrapping_add(temp1);
        working[3] = working[2];
        working[2] = working[1];
        working[1] = working[0];
        working[0] = temp1.wrapping_add(temp2);
    }

    for (slot, delta) in state.iter_mut().zip(working.iter()) {
        *slot = slot.wrapping_add(*delta);
    }
}

/// Returns the lowercase hex SHA-256 digest of `data`.
pub fn sha256(data: impl AsRef<[u8]>) -> String {
    let data = data.as_ref();
    let mut state = INITIAL_STATE;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&(data.len() as u64).wrapping_mul(8).to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        compress(&mut state, block);
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

// --------------------------------------------------------------------------
// Contract builders.
// --------------------------------------------------------------------------

/// Builds a valid `manifest.json` fixture for the Windows development channel.
///
/// File digests are real SHA-256 values of the relative paths, so the fixture
/// never carries a digest that no deployment could produce.
pub fn manifest() -> EngineManifest {
    let mut files = BTreeMap::new();
    for path in ["bin/qemu-system-x86_64.exe", "firmware/OVMF_CODE.fd"] {
        files.insert(path.to_owned(), sha256(path));
    }
    EngineManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        abi_version: 1,
        engine_id: ENGINE_ID.to_owned(),
        os: HostOs::Windows,
        channel: Channel::Development,
        source_revision: "abc123".to_owned(),
        qemu_revision: "def456".to_owned(),
        rom_filename: "ReimsGraphics.rom".to_owned(),
        video_prop_name: Some("video-disable".to_owned()),
        ovmf_code_size: 2_097_152,
        supported_macos_range: "26.4+".to_owned(),
        va_driver_name: Some("nvidia".to_owned()),
        va_drivers_relpath: Some("vaapi".to_owned()),
        files,
        guest_kexts: vec![
            "ReimsGraphics.kext/Contents/Info.plist".to_owned(),
            "RgfxGate.kext/Contents/Info.plist".to_owned(),
        ],
        capabilities: Vec::new(),
    }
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
    use crate::manifest_json;
    use crate::settings;
    use crate::settings_toml;
    use crate::sha256;
    use crate::temp_root;
    use crate::vm_config;
    use crate::vm_toml;
    use reims_core::contracts::{
        Channel, EngineIndex, EngineManifest, Settings, VM_SCHEMA_VERSION, Validate, VmConfig,
        parse_json, parse_toml,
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
