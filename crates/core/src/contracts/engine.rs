//! Engine bundle and release-index contracts.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::io::{
    ContractError, ROM_FILENAME_REASON, Validate, check_schema, has_extension, has_windows_prefix,
    is_safe_name, is_safe_relative_path, is_sha256,
};
use super::{INDEX_SCHEMA_VERSION, MANIFEST_SCHEMA_VERSION};

/// Supported host operating systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostOs {
    /// Windows 10/11 x64.
    Windows,
    /// Linux x86-64.
    Linux,
}

impl HostOs {
    /// Returns the host this binary was built for.
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

impl fmt::Display for HostOs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Windows => formatter.write_str("windows"),
            Self::Linux => formatter.write_str("linux"),
        }
    }
}

impl FromStr for HostOs {
    type Err = ContractError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            other => Err(ContractError::UnknownVariant {
                field: "os",
                value: other.to_owned(),
            }),
        }
    }
}

/// Supported host CPU architectures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum HostArch {
    /// 64-bit x86, the only architecture shipped before ARM support.
    #[default]
    #[serde(rename = "x86_64")]
    X86_64,
    /// 64-bit ARM.
    #[serde(rename = "aarch64")]
    Aarch64,
}

impl HostArch {
    /// Returns the architecture this binary was built for.
    pub fn current() -> Self {
        if cfg!(target_arch = "aarch64") {
            Self::Aarch64
        } else {
            Self::X86_64
        }
    }
}

impl fmt::Display for HostArch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::X86_64 => formatter.write_str("x86_64"),
            Self::Aarch64 => formatter.write_str("aarch64"),
        }
    }
}

impl FromStr for HostArch {
    type Err = ContractError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "x86_64" => Ok(Self::X86_64),
            "aarch64" => Ok(Self::Aarch64),
            other => Err(ContractError::UnknownVariant {
                field: "arch",
                value: other.to_owned(),
            }),
        }
    }
}

/// Engine release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Stable upstream revision, the default on every host.
    Master,
    /// Latest WHPX and iGPU fixes (opt-in).
    Development,
    /// Reviewed local patches applied with `git apply --check` in CI.
    Patched,
}

impl Channel {
    /// Returns the default channel for a host.
    ///
    /// Only `engines-master` is published today, so every host defaults to it.
    pub fn for_host(_os: HostOs) -> Self {
        Self::Master
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Master => formatter.write_str("master"),
            Self::Development => formatter.write_str("development"),
            Self::Patched => formatter.write_str("patched"),
        }
    }
}

impl FromStr for Channel {
    type Err = ContractError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "master" => Ok(Self::Master),
            "development" => Ok(Self::Development),
            "patched" => Ok(Self::Patched),
            other => Err(ContractError::UnknownVariant {
                field: "channel",
                value: other.to_owned(),
            }),
        }
    }
}

/// Contract of one immutable engine bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct EngineManifest {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Version of the `manifest.abi_version -> QEMU CLI args` mapper.
    pub abi_version: u32,
    /// Folder name of the engine, for example `win64-development-<sha>`.
    pub engine_id: String,
    /// Host the bundle was built for.
    pub os: HostOs,
    /// Host CPU architecture the bundle was built for. Absent means
    /// x86_64: every bundle published before ARM support is x86_64.
    ///
    /// Publish-timing caveat: older launchers use `deny_unknown_fields`
    /// and reject the whole manifest over this field, so bundles carrying
    /// it must not be published to the shared index until every supported
    /// launcher understands it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<HostArch>,
    /// Release channel of the bundle.
    pub channel: Channel,
    /// Pinned `reims-vgpu` revision.
    pub source_revision: String,
    /// Pinned `qemu-reims-vgpu` revision.
    pub qemu_revision: String,
    /// Option ROM filename inside `firmware/`, discovered by CI.
    pub rom_filename: String,
    /// Name of the video-disable device property, discovered by CI. `None`
    /// when the engine has no such property (newer upstream revisions removed
    /// the video-disabling switch entirely).
    pub video_prop_name: Option<String>,
    /// Size of `OVMF_CODE.fd`, used for the OVMF pair check.
    pub ovmf_code_size: u64,
    /// macOS versions supported by this bundle.
    pub supported_macos_range: String,
    /// VA-API driver name, present when the bundle ships a video driver.
    pub va_driver_name: Option<String>,
    /// Path of the VA-API driver files relative to the bundle.
    pub va_drivers_relpath: Option<String>,
    /// SHA256 digest of every bundled file, keyed by relative path.
    pub files: BTreeMap<String, String>,
    /// Kext paths from `guest/prebuilt/set.toml`, discovered by CI.
    pub guest_kexts: Vec<String>,
    /// Optional capabilities this build advertises, for example `vm-suspend`
    /// for live migration. Absent in older manifests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// Lowest launcher version able to use this bundle, as a dotted-numeric
    /// version without a `v` prefix, for example `0.6.0`. Absent (the form
    /// every bundle published before this field existed carries) means the
    /// bundle is compatible with every launcher version. Note the fail-safe
    /// asymmetry: launchers older than this field reject the whole manifest
    /// for its unknown field instead of merely refusing the bundle, which
    /// is why engines carrying it must only be published once a launcher
    /// that understands it has been released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_launcher_version: Option<String>,
}

/// Longest accepted manifest name, in bytes (the same component limit
/// every stored file name uses).
const MANIFEST_NAME_MAX: usize = 255;

/// Whether `value` is a QEMU device property name: ASCII letters, digits,
/// `_` and `-`, at least one character, no leading `-`. The name is
/// appended after a comma into the `-device` option string, so it must
/// not read as another option or smuggle extra options in.
fn is_property_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MANIFEST_NAME_MAX
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Whether `value` is a single-line driver name (a `LIBVA_DRIVER_NAME`
/// value): ASCII letters, digits, `-`, `_` and `.`, at most 255 bytes.
fn is_driver_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MANIFEST_NAME_MAX
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Whether `value` is a safe engine folder name: a safe single path
/// component with no Windows drive prefix and no colon.
///
/// [`is_safe_name`] allows ':' because it is legal on macOS/Linux, but
/// engine ids are joined onto the engines (and cache) folders: on Windows
/// `PathBuf::push` treats `D:evil` as drive-relative and replaces the base
/// directory, so the launcher would resolve and spawn QEMU elsewhere.
fn is_safe_engine_id(value: &str) -> bool {
    is_safe_name(value) && !has_windows_prefix(value) && !value.contains(':')
}

impl EngineManifest {
    /// Returns true when this bundle targets `os` and `arch`.
    ///
    /// An absent [`arch`](Self::arch) counts as x86_64.
    #[must_use]
    pub fn runs_on(&self, os: HostOs, arch: HostArch) -> bool {
        self.os == os && self.arch.unwrap_or_default() == arch
    }

    /// Returns true when this bundle requires a newer launcher than
    /// `app_version`.
    ///
    /// An absent `min_launcher_version` is compatible with every launcher;
    /// an unparseable `app_version` (or a malformed stored field) refuses,
    /// fail-safe. The launcher version itself is owned by the app crate,
    /// which passes its own `CARGO_PKG_VERSION` here — core never bakes a
    /// version in.
    #[must_use]
    pub fn launcher_too_old(&self, app_version: &str) -> bool {
        launcher_too_old(self.min_launcher_version.as_deref(), app_version)
    }
}

impl Validate for EngineManifest {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            MANIFEST_SCHEMA_VERSION,
            "schema_version",
        )?;
        ContractError::require(self.abi_version != 0, "abi_version", "must be at least 1")?;
        ContractError::require(
            is_safe_engine_id(&self.engine_id),
            "engine_id",
            "unsafe folder name",
        )?;
        ContractError::require_name("rom_filename", &self.rom_filename, ROM_FILENAME_REASON)?;
        ContractError::require(
            has_extension(&self.rom_filename, "rom"),
            "rom_filename",
            ROM_FILENAME_REASON,
        )?;
        if let Some(prop) = &self.video_prop_name {
            ContractError::require(
                is_property_name(prop),
                "video_prop_name",
                "must be a property name ([A-Za-z0-9_-]+, no leading '-')",
            )?;
        }
        ContractError::require(
            self.ovmf_code_size != 0,
            "ovmf_code_size",
            "must be positive",
        )?;
        ContractError::require(
            !self.supported_macos_range.is_empty(),
            "supported_macos_range",
            "must not be empty",
        )?;
        ContractError::require(
            self.va_driver_name.is_some() == self.va_drivers_relpath.is_some(),
            "va_driver_name",
            "va_driver_name and va_drivers_relpath must be both set or both absent",
        )?;
        // Both values are handed to the engine process: the name becomes
        // LIBVA_DRIVER_NAME and the path is joined under the engine folder
        // for LIBVA_DRIVERS_PATH, so an unvalidated `..` or an absolute
        // path would point the loader outside the bundle.
        if let Some(name) = &self.va_driver_name {
            ContractError::require(
                is_driver_name(name),
                "va_driver_name",
                "must be a single-line name ([A-Za-z0-9._-]+, at most 255 bytes)",
            )?;
        }
        if let Some(relpath) = &self.va_drivers_relpath {
            ContractError::require(
                is_safe_relative_path(relpath),
                "va_drivers_relpath",
                "must be a relative path inside the bundle",
            )?;
        }
        // Each loop tests its predicate first: the reason (which names the
        // offending entry) is formatted only on the failing path.
        for (path, digest) in &self.files {
            if !is_safe_relative_path(path) {
                return Err(ContractError::Invalid {
                    field: "files",
                    reason: format!("unsafe path: {path}"),
                });
            }
            if !is_sha256(digest) {
                return Err(ContractError::Invalid {
                    field: "files",
                    reason: format!("{path} has no SHA256 digest"),
                });
            }
        }
        for kext in &self.guest_kexts {
            if !is_safe_relative_path(kext) {
                return Err(ContractError::Invalid {
                    field: "guest_kexts",
                    reason: format!("unsafe path: {kext}"),
                });
            }
        }
        for capability in &self.capabilities {
            let safe = !capability.is_empty()
                && capability
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if !safe {
                return Err(ContractError::Invalid {
                    field: "capabilities",
                    reason: format!("unsafe capability name: {capability}"),
                });
            }
        }
        if let Some(minimum) = &self.min_launcher_version {
            ContractError::require(
                is_valid_min_launcher_version(minimum),
                "min_launcher_version",
                "must be a dotted-numeric version without a 'v' prefix",
            )?;
        }
        Ok(())
    }
}

/// One downloadable engine in the release index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct EngineRelease {
    /// Folder name of the engine archive.
    pub engine_id: String,
    /// Host the bundle was built for.
    pub os: HostOs,
    /// Host CPU architecture the bundle was built for. Absent means
    /// x86_64: every bundle published before ARM support is x86_64.
    ///
    /// Publish-timing caveat: older launchers use `deny_unknown_fields`
    /// and reject the whole index over this field, so bundles carrying
    /// it must not be published to the shared index until every supported
    /// launcher understands it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<HostArch>,
    /// Release channel of the bundle.
    pub channel: Channel,
    /// ABI version declared by the bundle.
    pub abi_version: u32,
    /// SHA256 digest of the `.tar.zst` archive.
    pub archive_sha256: String,
    /// Archive size in bytes.
    pub archive_size: u64,
    /// HTTPS URL of the release asset.
    pub url: String,
    /// macOS versions supported by this bundle.
    pub supported_macos_range: String,
    /// Commit summaries since the previous engine build, if published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
    /// UTC timestamp of this engine build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_at: Option<String>,
    /// Pinned `reims-vgpu` revision recorded in the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    /// Pinned QEMU fork revision recorded in the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qemu_revision: Option<String>,
    /// Lowest launcher version able to use this bundle, as a dotted-numeric
    /// version without a `v` prefix, for example `0.6.0`. Absent means the
    /// bundle is compatible with every launcher version (see
    /// [`EngineManifest::min_launcher_version`] for the publish-timing
    /// caveat: older launchers reject the whole index over this field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_launcher_version: Option<String>,
}

impl EngineRelease {
    /// Returns true when this bundle targets `os` and `arch`.
    ///
    /// An absent [`arch`](Self::arch) counts as x86_64.
    #[must_use]
    pub fn runs_on(&self, os: HostOs, arch: HostArch) -> bool {
        self.os == os && self.arch.unwrap_or_default() == arch
    }

    /// Returns true when this bundle requires a newer launcher than
    /// `app_version`. Same contract as
    /// [`EngineManifest::launcher_too_old`].
    #[must_use]
    pub fn launcher_too_old(&self, app_version: &str) -> bool {
        launcher_too_old(self.min_launcher_version.as_deref(), app_version)
    }
}

/// Parses a dotted-numeric version into four components, padding missing
/// components with 0 (`0.6` parses as `0.6.0.0`).
///
/// Accepts 1..=4 components, each a non-empty run of ASCII digits that fits
/// in a `u32` (overflow is rejected). With `allow_v_prefix` a single leading
/// `v`/`V` and surrounding whitespace are tolerated — that form is reserved
/// for the running launcher's own version, never for the stored
/// `min_launcher_version`, whose canonical form carries no prefix.
fn parse_dotted_version(value: &str, allow_v_prefix: bool) -> Option<[u32; 4]> {
    let value = if allow_v_prefix {
        let trimmed = value.trim();
        trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed)
    } else {
        value
    };
    let mut parts = [0_u32; 4];
    let mut components = value.split('.');
    for part in &mut parts {
        let Some(component) = components.next() else {
            break;
        };
        if component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *part = component.parse().ok()?;
    }
    // A fifth component makes the version malformed, not merely longer.
    if components.next().is_some() {
        return None;
    }
    Some(parts)
}

/// Whether `value` is a well-formed stored `min_launcher_version`: a
/// dotted-numeric version in canonical (prefix-free) form.
fn is_valid_min_launcher_version(value: &str) -> bool {
    parse_dotted_version(value, false).is_some()
}

/// Shared comparison behind both `launcher_too_old` methods: absent minimum
/// never refuses; any other unparseable side refuses (fail-safe).
fn launcher_too_old(minimum: Option<&str>, app_version: &str) -> bool {
    let Some(minimum) = minimum else {
        return false;
    };
    let (Some(minimum), Some(app)) = (
        parse_dotted_version(minimum, false),
        parse_dotted_version(app_version, true),
    ) else {
        return true;
    };
    app < minimum
}

impl Validate for EngineRelease {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require(
            is_safe_engine_id(&self.engine_id),
            "engine_id",
            "unsafe folder name",
        )?;
        ContractError::require_sha256(
            "archive_sha256",
            &self.archive_sha256,
            "must be a SHA256 digest",
        )?;
        ContractError::require(self.archive_size != 0, "archive_size", "must be positive")?;
        ContractError::require(self.url.starts_with("https://"), "url", "must use HTTPS")?;
        ContractError::require(
            !self.supported_macos_range.is_empty(),
            "supported_macos_range",
            "must not be empty",
        )?;
        ContractError::require(self.abi_version != 0, "abi_version", "must be at least 1")?;
        if let Some(minimum) = &self.min_launcher_version {
            ContractError::require(
                is_valid_min_launcher_version(minimum),
                "min_launcher_version",
                "must be a dotted-numeric version without a 'v' prefix",
            )?;
        }
        Ok(())
    }
}

/// Release index published next to the engine archives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct EngineIndex {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Available engine bundles.
    pub engines: Vec<EngineRelease>,
}

impl Validate for EngineIndex {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(self.schema_version, INDEX_SCHEMA_VERSION, "schema_version")?;
        let mut seen = std::collections::BTreeSet::new();
        for engine in &self.engines {
            engine.validate()?;
            if !seen.insert(&engine.engine_id) {
                return Err(ContractError::Duplicate {
                    field: "engine_id",
                    value: engine.engine_id.clone(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::contracts::{
        Channel, ContractError, EngineIndex, EngineManifest, EngineRelease, HostArch, HostOs,
        INDEX_SCHEMA_VERSION, MANIFEST_SCHEMA_VERSION, Validate,
    };

    fn sha(letter: char) -> String {
        letter.to_string().repeat(64)
    }

    fn fixture_manifest() -> EngineManifest {
        EngineManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            abi_version: 1,
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            arch: None,
            channel: Channel::Master,
            source_revision: String::from("abc"),
            qemu_revision: String::from("def"),
            rom_filename: String::from("ReimsGraphics.rom"),
            video_prop_name: Some(String::from("disable-video")),
            ovmf_code_size: 2_097_152,
            supported_macos_range: String::from("26.4+"),
            va_driver_name: None,
            va_drivers_relpath: None,
            files: BTreeMap::new(),
            guest_kexts: Vec::new(),
            capabilities: Vec::new(),
            min_launcher_version: None,
        }
    }

    #[test]
    fn manifest_rejects_unsafe_rom_name() {
        let mut manifest = fixture_manifest();
        manifest.rom_filename = String::from("../escape.rom");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn manifest_requires_paired_va_api_fields() {
        let mut manifest = fixture_manifest();
        manifest.va_driver_name = Some(String::from("nvidia"));
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn manifest_rejects_an_unsafe_va_driver_path_or_name() {
        let mut manifest = fixture_manifest();
        manifest.va_driver_name = Some(String::from("nvidia"));
        manifest.va_drivers_relpath = Some(String::from("vaapi/lib/dri"));
        manifest
            .validate()
            .expect("a relative driver path is valid");

        for relpath in ["../escape", "/abs", "C:/abs", "a/../b", "a//b", ""] {
            manifest.va_drivers_relpath = Some(String::from(relpath));
            assert!(
                manifest.validate().is_err(),
                "{relpath:?} must be rejected as a driver path"
            );
        }
        manifest.va_drivers_relpath = Some(String::from("vaapi"));
        for name in ["", "nvidia\n", "nvi dia", "nvidia;rm", "nv\"idia"] {
            manifest.va_driver_name = Some(String::from(name));
            assert!(
                manifest.validate().is_err(),
                "{name:?} must be rejected as a driver name"
            );
        }
    }

    #[test]
    fn manifest_rejects_a_video_property_that_is_not_a_name() {
        let mut manifest = fixture_manifest();
        for prop in [
            "",
            "-video-disable",
            "video disable",
            "video=off",
            "video,disable",
            "video\ndisable",
        ] {
            manifest.video_prop_name = Some(String::from(prop));
            assert!(
                manifest.validate().is_err(),
                "{prop:?} must be rejected as a property"
            );
        }
        for prop in ["video-disable", "video_disable", "x-video-disable2"] {
            manifest.video_prop_name = Some(String::from(prop));
            manifest
                .validate()
                .unwrap_or_else(|error| panic!("{prop:?} should be a property name: {error}"));
        }
        manifest.video_prop_name = Some("a".repeat(256));
        assert!(
            manifest.validate().is_err(),
            "a property name is bounded like every stored name"
        );
    }

    #[test]
    fn index_rejects_duplicate_engine_ids() {
        let release = EngineRelease {
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            arch: None,
            channel: Channel::Master,
            abi_version: 1,
            archive_sha256: sha('a'),
            archive_size: 1,
            url: String::from("https://example.invalid/engine.tar.zst"),
            supported_macos_range: String::from("26.4+"),
            changelog: None,
            built_at: None,
            source_revision: None,
            qemu_revision: None,
            min_launcher_version: None,
        };
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![release.clone(), release],
        };
        assert!(index.validate().is_err());
    }

    #[test]
    fn manifest_accepts_a_case_insensitive_rom_extension() {
        let mut manifest = fixture_manifest();
        manifest.rom_filename = String::from("ReimsGraphics.ROM");
        manifest.validate().expect("uppercase extension");
        manifest.rom_filename = String::from("ReimsGraphics.rom.exe");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn enumeration_parsing_uses_contract_errors() {
        assert_eq!("windows".parse::<HostOs>().expect("host"), HostOs::Windows);
        assert_eq!("linux".parse::<HostOs>().expect("host"), HostOs::Linux);
        assert_eq!(
            "patched".parse::<Channel>().expect("channel"),
            Channel::Patched
        );
        assert_eq!(
            "x86_64".parse::<HostArch>().expect("arch"),
            HostArch::X86_64
        );
        assert_eq!(
            "aarch64".parse::<HostArch>().expect("arch"),
            HostArch::Aarch64
        );
        assert_eq!(HostArch::default(), HostArch::X86_64);
        assert_eq!(HostArch::X86_64.to_string(), "x86_64");
        assert_eq!(HostArch::Aarch64.to_string(), "aarch64");
        // `current` always names a variant its own parser accepts.
        let current = HostArch::current();
        assert_eq!(
            current
                .to_string()
                .parse::<HostArch>()
                .expect("current arch"),
            current
        );
        // On this target `current` is the compiled-for architecture, not
        // merely the enum default (the two coincide on x86_64).
        #[cfg(target_arch = "aarch64")]
        assert_eq!(current, HostArch::Aarch64);
        #[cfg(not(target_arch = "aarch64"))]
        assert_eq!(current, HostArch::X86_64);
        assert!(matches!(
            "macos".parse::<HostOs>(),
            Err(ContractError::UnknownVariant { field: "os", .. })
        ));
        assert!(matches!(
            "arm64".parse::<HostArch>(),
            Err(ContractError::UnknownVariant { field: "arch", .. })
        ));
        assert!(matches!(
            "nightly".parse::<Channel>(),
            Err(ContractError::UnknownVariant {
                field: "channel",
                ..
            })
        ));
    }

    #[test]
    fn arch_is_optional_and_round_trips() {
        // An absent arch serializes away, so an x86_64 bundle stays
        // byte-identical to the pre-ARM format and older launchers keep
        // parsing it.
        let manifest = fixture_manifest();
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(!raw.contains("\"arch\":"), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.arch, None);

        let release = fixture_release();
        let raw = serde_json::to_string(&release).expect("serialize");
        assert!(!raw.contains("\"arch\":"), "{raw}");
        let parsed: EngineRelease = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.arch, None);

        // aarch64 round-trips through its explicit rename.
        let mut manifest = fixture_manifest();
        manifest.arch = Some(HostArch::Aarch64);
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(raw.contains("\"arch\":\"aarch64\""), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.arch, Some(HostArch::Aarch64));

        let mut release = fixture_release();
        release.arch = Some(HostArch::Aarch64);
        let raw = serde_json::to_string(&release).expect("serialize");
        assert!(raw.contains("\"arch\":\"aarch64\""), "{raw}");
        let parsed: EngineRelease = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.arch, Some(HostArch::Aarch64));
    }

    #[test]
    fn runs_on_treats_absent_arch_as_x86_64() {
        let manifest = fixture_manifest();
        assert!(manifest.runs_on(HostOs::Linux, HostArch::X86_64));
        assert!(!manifest.runs_on(HostOs::Linux, HostArch::Aarch64));
        assert!(!manifest.runs_on(HostOs::Windows, HostArch::X86_64));

        let mut release = fixture_release();
        release.arch = Some(HostArch::Aarch64);
        assert!(release.runs_on(HostOs::Linux, HostArch::Aarch64));
        assert!(!release.runs_on(HostOs::Linux, HostArch::X86_64));
        assert!(!release.runs_on(HostOs::Windows, HostArch::Aarch64));
    }

    #[test]
    fn manifest_capabilities_are_optional_and_validated() {
        let mut manifest = fixture_manifest();
        manifest.validate().expect("no capabilities is valid");
        manifest.capabilities = vec![String::from("vm-suspend")];
        manifest.validate().expect("vm-suspend is valid");
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(raw.contains("\"vm-suspend\""), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.capabilities, vec![String::from("vm-suspend")]);

        manifest.capabilities = vec![String::from("Not A Capability!")];
        assert!(manifest.validate().is_err());
    }

    fn fixture_release() -> EngineRelease {
        EngineRelease {
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            arch: None,
            channel: Channel::Master,
            abi_version: 1,
            archive_sha256: sha('a'),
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
    fn manifest_min_launcher_version_is_optional_and_validated() {
        // Absent is valid and serializes away, so older fixtures and
        // already-published bundles keep parsing unchanged.
        let mut manifest = fixture_manifest();
        manifest.validate().expect("absent minimum is valid");
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(!raw.contains("min_launcher_version"), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.min_launcher_version, None);

        // Present and well-formed round-trips.
        manifest.min_launcher_version = Some(String::from("0.6.0"));
        manifest.validate().expect("0.6.0 is valid");
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(raw.contains("\"min_launcher_version\":\"0.6.0\""), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.min_launcher_version.as_deref(), Some("0.6.0"));

        for malformed in [
            "",
            "v0.6.0",
            "0.6.0.0.0",
            "0..6",
            "0.6.",
            ".6",
            "0.6.x",
            "0.6.0 ",
            " 0.6.0",
            "4294967296.0",
        ] {
            manifest.min_launcher_version = Some(String::from(malformed));
            assert!(
                manifest.validate().is_err(),
                "{malformed:?} must be rejected"
            );
        }
        for valid in ["0", "0.6", "0.6.0", "0.6.0.1", "10.20.30"] {
            manifest.min_launcher_version = Some(String::from(valid));
            manifest
                .validate()
                .unwrap_or_else(|error| panic!("{valid:?} must be valid: {error}"));
        }
    }

    #[test]
    fn release_min_launcher_version_is_optional_and_validated() {
        let mut release = fixture_release();
        release.validate().expect("absent minimum is valid");
        let raw = serde_json::to_string(&release).expect("serialize");
        assert!(!raw.contains("min_launcher_version"), "{raw}");
        let parsed: EngineRelease = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.min_launcher_version, None);

        release.min_launcher_version = Some(String::from("0.6.0"));
        release.validate().expect("0.6.0 is valid");
        let raw = serde_json::to_string(&release).expect("serialize");
        assert!(raw.contains("\"min_launcher_version\":\"0.6.0\""), "{raw}");
        let parsed: EngineRelease = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.min_launcher_version.as_deref(), Some("0.6.0"));

        for malformed in ["", "v1.0", "1..0", "1.2.3.4.5", "latest", "4294967296"] {
            release.min_launcher_version = Some(String::from(malformed));
            assert!(
                release.validate().is_err(),
                "{malformed:?} must be rejected"
            );
        }
    }

    #[test]
    fn release_requires_abi_version_at_least_one() {
        let mut release = fixture_release();
        release.abi_version = 0;
        assert!(release.validate().is_err(), "abi 0 must be rejected");
        release.abi_version = 1;
        release.validate().expect("abi 1 is valid");
    }

    #[test]
    fn engine_ids_reject_a_windows_prefix_or_colon() {
        // `D:evil` passes `is_safe_name`, yet `PathBuf::push` on Windows
        // replaces the base directory with it: the launcher would resolve
        // and spawn QEMU outside the engines folder. Both contracts carry
        // the same engine_id.
        for engine_id in ["D:evil", "C:", "c:relative", "win64:master"] {
            let mut release = fixture_release();
            release.engine_id = String::from(engine_id);
            assert!(
                release.validate().is_err(),
                "release {engine_id:?} must be rejected as an engine id"
            );
            let mut manifest = fixture_manifest();
            manifest.engine_id = String::from(engine_id);
            assert!(
                manifest.validate().is_err(),
                "manifest {engine_id:?} must be rejected as an engine id"
            );
        }
        for engine_id in ["linux64-master-abc", "win64-development-deadbeef"] {
            let mut release = fixture_release();
            release.engine_id = String::from(engine_id);
            release
                .validate()
                .unwrap_or_else(|error| panic!("release {engine_id:?} must stay valid: {error}"));
            let mut manifest = fixture_manifest();
            manifest.engine_id = String::from(engine_id);
            manifest
                .validate()
                .unwrap_or_else(|error| panic!("manifest {engine_id:?} must stay valid: {error}"));
        }
    }

    #[test]
    fn launcher_too_old_compares_dotted_versions_with_zero_padding() {
        // (stored minimum, app version, too old?)
        let cases: &[(&str, &str, bool)] = &[
            ("0.6.0", "0.6.0", false),  // equal is compatible
            ("0.6.0", "0.6.1", false),  // newer launcher
            ("0.6.0", "0.7", false),    // missing parts pad with 0
            ("0.6.0", "0.5.9", true),   // older launcher
            ("0.6", "0.6.0", false),    // stored side pads too
            ("0.6.0.1", "0.6.0", true), // fourth component counts
            ("1", "0.9.9", true),
            ("1", "1", false),
            ("0.10.0", "0.9.0", true),  // numeric, not lexicographic
            ("0.6.0", "v0.6.0", false), // a v-prefixed running version parses
            ("0.6.0", "V0.5.0", true),
            ("0.6.0", "garbage", true), // unparseable app version refuses
            ("0.6.0", "", true),
            ("0.6.0", "0.6.x", true),
            ("0.6.0", "0.6.0.0.0", true),
            ("v0.6.0", "9.9.9", true), // malformed stored field refuses
        ];
        for (minimum, app_version, expected) in cases {
            let mut manifest = fixture_manifest();
            manifest.min_launcher_version = Some(String::from(*minimum));
            assert_eq!(
                manifest.launcher_too_old(app_version),
                *expected,
                "manifest minimum {minimum:?} vs app {app_version:?}"
            );
            let mut release = fixture_release();
            release.min_launcher_version = Some(String::from(*minimum));
            assert_eq!(
                release.launcher_too_old(app_version),
                *expected,
                "release minimum {minimum:?} vs app {app_version:?}"
            );
        }
        // Absent minimum never refuses, whatever the running version is.
        let manifest = fixture_manifest();
        assert!(!manifest.launcher_too_old("0.0.1"));
        assert!(!manifest.launcher_too_old("garbage"));
        let release = fixture_release();
        assert!(!release.launcher_too_old("0.0.1"));
        assert!(!release.launcher_too_old("garbage"));
    }
}
