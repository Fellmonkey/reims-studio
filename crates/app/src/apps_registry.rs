//! Per-VM app registry (`vms/<name>/runtime/apps.json`) and icon cache.
//!
//! The registry is the host's merge of the guest's `list_apps` results and
//! the launcher's own installs: `source: listed` entries mirror the guest,
//! `managed: true` entries (installed through the launcher) are the only
//! ones eligible for uninstall. Icons arrive as 256×256 PNGs inside
//! `list_apps`, are validated here, cached under `runtime/app-icons/<sha>.png`
//! for the UI and wrapped as `<bundle>.ico` under `vms/<name>/app-icons/`
//! for the Stream engine's native window icons.

pub(crate) mod icons;
pub(crate) mod staging;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ui::theme::NoticeArg;
use crate::ui::theme::NoticeText;

pub(crate) use icons::{IconUsage, refresh_handles, runtime_icon_dir, store_icon, valid_icon_ref};
pub(crate) use staging::{StageError, StagedInstall, StagedKind};

/// Registry schema version written to `apps.json`.
pub(crate) const REGISTRY_SCHEMA_VERSION: u32 = 1;
/// Default guest architecture when the guest did not report one.
pub(crate) const DEFAULT_GUEST_ARCH: &str = "x86_64";
/// Maximum registry file size on disk.
const MAX_REGISTRY_BYTES: usize = 1024 * 1024;
/// Maximum apps accepted from one `list_apps` result.
const MAX_APPS: usize = 512;
const MAX_BUNDLE_BYTES: usize = 128;
const MAX_NAME_BYTES: usize = 128;
const MAX_PATH_BYTES: usize = 4096;
const MAX_VERSION_BYTES: usize = 128;

/// Where one registry entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AppSource {
    /// Seen in a guest `list_apps` result.
    #[default]
    Listed,
    /// Installed through the launcher's install job.
    Installed,
}

/// One persisted app entry (`apps.json` schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppRecord {
    /// Bundle identifier; empty entries are never persisted.
    pub bundle: String,
    /// Display name.
    pub name: String,
    /// Guest `.app` path (`/Applications/...` or `~/Applications` expanded).
    pub path: String,
    /// Short version string, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Supported guest architectures (`arm64`, `x86_64`), sorted and unique.
    #[serde(default)]
    pub arch: Vec<String>,
    /// Relative icon reference `app-icons/<64hex>.png`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Entry origin.
    pub source: AppSource,
    /// Whether the launcher may uninstall this app.
    pub managed: bool,
    /// Install timestamp for managed entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at_ms: Option<u64>,
}

/// `apps.json` v1 document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppsRegistry {
    /// Schema version (`1`).
    pub schema_version: u32,
    /// Last merge time, Unix milliseconds.
    pub updated_at_ms: u64,
    /// Guest architecture from `list_apps`.
    pub guest_arch: String,
    /// App entries sorted name → bundle → path.
    #[serde(default)]
    pub apps: Vec<AppRecord>,
}

impl Default for AppsRegistry {
    fn default() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            updated_at_ms: 0,
            guest_arch: DEFAULT_GUEST_ARCH.to_owned(),
            apps: Vec::new(),
        }
    }
}

/// Guest `list_apps` result envelope (strict).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAppsResult {
    apps: Vec<AppEntry>,
    #[serde(default = "default_guest_arch")]
    guest_arch: String,
    #[serde(default)]
    icons: Vec<IconEntry>,
    #[serde(default)]
    icons_truncated: bool,
}

fn default_guest_arch() -> String {
    DEFAULT_GUEST_ARCH.to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppEntry {
    bundle: String,
    name: String,
    path: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    arch: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IconEntry {
    bundle: String,
    sha256: String,
    png: String,
}

/// Guest install / install_pkg result (strict; `elevation` appears on root).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallResult {
    bundle: String,
    name: String,
    installed_path: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    arch: Vec<String>,
    #[serde(default)]
    replaced: bool,
    #[serde(default)]
    elevation: Option<String>,
}

/// Parsed install result before registry insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstalledApp {
    /// Bundle id.
    pub bundle: String,
    /// Display name.
    pub name: String,
    /// Installed guest path.
    pub installed_path: String,
    /// Version, when reported.
    pub version: Option<String>,
    /// Canonical architecture list.
    pub arch: Vec<String>,
}

/// Summary of one merged `list_apps` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefreshSummary {
    /// Number of entries in the registry after the merge.
    pub apps: usize,
    /// Whether the guest truncated the icon list (follow-up needed).
    pub icons_truncated: bool,
    /// Bundles returned by the guest without an icon entry.
    pub missing_icons: Vec<String>,
    /// Bundles present in the guest list.
    pub guest_bundles: Vec<String>,
}

/// Path of a VM's `apps.json`.
pub(crate) fn registry_path(root: &Path, vm: &str) -> PathBuf {
    crate::vm_paths::runtime_dir(root, vm).join("apps.json")
}

/// Common shape check for a guest app bundle path: absolute POSIX, `.app`
/// suffix, no `..`/control/backslash and a non-empty bundle name.
fn guest_app_path_shape(path: &str) -> bool {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || !path.starts_with('/')
        || !path.ends_with(".app")
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return false;
    }
    if path.split('/').any(|part| part == "..") {
        return false;
    }
    let trimmed = path.trim_end_matches(".app");
    let component = trimmed.rsplit('/').next().unwrap_or_default();
    !component.is_empty()
}

/// Whether `path` is under the two writable install roots: `/Applications`
/// or a per-user `.../Applications` directory.
fn under_install_roots(path: &str) -> bool {
    let under_user_apps = path
        .strip_prefix("/Users/")
        .and_then(|rest| rest.split_once("/Applications/"))
        .is_some_and(|(user, tail)| {
            !user.is_empty() && !user.contains('/') && tail.ends_with(".app") && tail.len() > 4
        });
    path.starts_with("/Applications/") || under_user_apps
}

/// Whether `path` is under a read-only system applications root.
fn under_system_app_roots(path: &str) -> bool {
    path.starts_with("/System/Applications/")
        || path.starts_with("/System/Cryptexes/App/System/Applications/")
}

/// Whether `path` is a writable guest app bundle destination: `/Applications`
/// or a per-user `.../Applications` directory. Install results and managed
/// (uninstallable) registry entries must use this shape.
pub(crate) fn valid_guest_install_path(path: &str) -> bool {
    guest_app_path_shape(path) && under_install_roots(path)
}

/// Whether `path` is an acceptable guest app bundle path: absolute POSIX,
/// `.app` suffix, no `..`/control/backslash, under a writable install root
/// or a read-only system applications root (`/System/Applications`,
/// `/System/Applications/Utilities`, `/System/Cryptexes/App/System/Applications`).
pub(crate) fn valid_guest_app_path(path: &str) -> bool {
    guest_app_path_shape(path) && (under_install_roots(path) || under_system_app_roots(path))
}

fn valid_bundle_shape(bundle: &str) -> bool {
    bundle.len() <= MAX_BUNDLE_BYTES && !bundle.chars().any(char::is_control)
}

fn valid_text_field(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// Canonicalizes an architecture list: only `arm64` and `x86_64`, sorted,
/// unique; unknown values are dropped.
pub(crate) fn canonical_arch(arch: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in arch {
        if matches!(value.as_str(), "arm64" | "x86_64") && !out.contains(value) {
            out.push(value.clone());
        }
    }
    out.sort();
    out
}

fn sort_records(apps: &mut [AppRecord]) {
    apps.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.bundle.cmp(&right.bundle))
            .then_with(|| left.path.cmp(&right.path))
    });
}

/// Validates and normalizes one persisted record; `None` drops it.
fn sanitize_record(mut record: AppRecord) -> Option<AppRecord> {
    if record.bundle.is_empty() {
        // Bundles without an identifier are not actionable and not persisted.
        return None;
    }
    if !valid_bundle_shape(&record.bundle)
        || !valid_text_field(&record.name, MAX_NAME_BYTES)
        || !valid_guest_app_path(&record.path)
    {
        return None;
    }
    if let Some(version) = &record.version
        && (version.len() > MAX_VERSION_BYTES || version.chars().any(char::is_control))
    {
        record.version = None;
    }
    record.arch = canonical_arch(&record.arch);
    if let Some(icon) = &record.icon
        && !valid_icon_ref(icon)
    {
        record.icon = None;
    }
    if record.managed {
        if record.source != AppSource::Installed
            || record.installed_at_ms.is_none()
            || !record.bundle.contains('.')
            || !valid_guest_install_path(&record.path)
        {
            return None;
        }
    } else {
        record.installed_at_ms = None;
        if record.source == AppSource::Installed {
            record.source = AppSource::Listed;
        }
    }
    Some(record)
}

impl AppsRegistry {
    /// Loads `apps.json` for `vm`. Missing, oversized, corrupt or invalid
    /// files yield an empty registry (rebuilt from the next `list_apps`).
    pub(crate) fn load(root: &Path, vm: &str) -> Self {
        let path = registry_path(root, vm);
        let Ok(metadata) = std::fs::metadata(&path) else {
            return Self::default();
        };
        if metadata.len() > MAX_REGISTRY_BYTES as u64 {
            return Self::default();
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return Self::default();
        };
        let Ok(parsed) = serde_json::from_slice::<AppsRegistry>(&bytes) else {
            return Self::default();
        };
        if parsed.schema_version != REGISTRY_SCHEMA_VERSION {
            return Self::default();
        }
        let guest_arch = if valid_text_field(&parsed.guest_arch, 32) {
            parsed.guest_arch
        } else {
            DEFAULT_GUEST_ARCH.to_owned()
        };
        let mut apps: Vec<AppRecord> = parsed
            .apps
            .into_iter()
            .filter_map(sanitize_record)
            .take(MAX_APPS)
            .collect();
        sort_records(&mut apps);
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            updated_at_ms: parsed.updated_at_ms,
            guest_arch,
            apps,
        }
    }

    /// Writes the registry atomically (0600 on Unix).
    ///
    /// # Errors
    ///
    /// Returns the directory or write failure.
    pub(crate) fn save(&self, root: &Path, vm: &str) -> std::io::Result<()> {
        let runtime = crate::vm_paths::runtime_dir(root, vm);
        std::fs::create_dir_all(&runtime)?;
        let body = serde_json::to_vec_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        crate::fsutil::write_atomic_private(&registry_path(root, vm), &body)
    }

    /// Registry entries as UI tiles.
    pub(crate) fn tiles(&self) -> Vec<crate::state::AppTile> {
        self.apps
            .iter()
            .map(|record| crate::state::AppTile {
                bundle: record.bundle.clone(),
                name: record.name.clone(),
                version: record.version.clone(),
                arch: record.arch.clone(),
                managed: record.managed,
                installed_path: record.path.clone(),
                icon_key: record.icon.clone(),
            })
            .collect()
    }

    /// Looks up the managed entry for `bundle`.
    pub(crate) fn managed(&self, bundle: &str) -> Option<&AppRecord> {
        self.apps
            .iter()
            .find(|record| record.bundle == bundle && record.managed)
    }

    /// Parses and validates an `install`/`install_pkg` result object.
    ///
    /// # Errors
    ///
    /// Returns why the result does not name a valid installed app.
    pub(crate) fn parse_install_result(result: &serde_json::Value) -> Result<InstalledApp, String> {
        let parsed: InstallResult =
            serde_json::from_value(result.clone()).map_err(|error| error.to_string())?;
        let _ = (parsed.replaced, parsed.elevation.as_deref());
        if parsed.bundle.is_empty()
            || !valid_bundle_shape(&parsed.bundle)
            || !valid_text_field(&parsed.name, MAX_NAME_BYTES)
            || !valid_guest_install_path(&parsed.installed_path)
        {
            return Err(String::from("install result failed validation"));
        }
        let version = parsed.version.filter(|version| {
            !version.is_empty()
                && version.len() <= MAX_VERSION_BYTES
                && !version.chars().any(char::is_control)
        });
        Ok(InstalledApp {
            bundle: parsed.bundle,
            name: parsed.name,
            installed_path: parsed.installed_path,
            version,
            arch: canonical_arch(&parsed.arch),
        })
    }

    /// Adds or updates a managed entry from an install result, saves the
    /// registry and syncs icons. Returns the updated record's bundle/name.
    ///
    /// # Errors
    ///
    /// Returns the parse, save or icon-sync failure.
    pub(crate) fn add_installed(
        &mut self,
        root: &Path,
        vm: &str,
        result: &serde_json::Value,
        now_ms: u64,
    ) -> Result<InstalledApp, String> {
        let installed = Self::parse_install_result(result)?;
        let previous_icon = self
            .apps
            .iter()
            .find(|record| record.bundle == installed.bundle)
            .and_then(|record| record.icon.clone())
            .filter(|icon| Self::icon_file_exists(root, vm, icon));
        self.apps.retain(|record| record.bundle != installed.bundle);
        self.apps.push(AppRecord {
            bundle: installed.bundle.clone(),
            name: installed.name.clone(),
            path: installed.installed_path.clone(),
            version: installed.version.clone(),
            arch: installed.arch.clone(),
            icon: previous_icon,
            source: AppSource::Installed,
            managed: true,
            installed_at_ms: Some(now_ms),
        });
        sort_records(&mut self.apps);
        self.updated_at_ms = now_ms;
        self.persist(root, vm).map_err(|error| error.to_string())?;
        Ok(installed)
    }

    /// Removes every entry for `bundle` (managed uninstall), saves and
    /// prunes icons. Returns whether an entry was removed.
    pub(crate) fn remove_bundle(
        &mut self,
        root: &Path,
        vm: &str,
        bundle: &str,
        now_ms: u64,
    ) -> bool {
        let before = self.apps.len();
        self.apps.retain(|record| record.bundle != bundle);
        if self.apps.len() == before {
            return false;
        }
        self.updated_at_ms = now_ms;
        let _ = self.persist(root, vm);
        true
    }

    /// Merges one `list_apps` result: updates listed entries, keeps managed
    /// entries, prunes missing listed entries and syncs the icon caches.
    ///
    /// # Errors
    ///
    /// Returns a malformed result or a registry/icon write failure.
    pub(crate) fn apply_list_result(
        &mut self,
        root: &Path,
        vm: &str,
        result: &serde_json::Value,
        now_ms: u64,
    ) -> Result<RefreshSummary, String> {
        let parsed: ListAppsResult =
            serde_json::from_value(result.clone()).map_err(|error| error.to_string())?;
        if parsed.apps.len() > MAX_APPS {
            return Err(String::from("app list exceeds 512 entries"));
        }
        let mut icon_map: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        for icon in &parsed.icons {
            if icon.bundle.is_empty() || !valid_bundle_shape(&icon.bundle) {
                continue;
            }
            let stored = Self::store_reported_icon(root, vm, icon);
            icon_map.insert(icon.bundle.clone(), stored);
        }
        let guest_arch = if valid_text_field(&parsed.guest_arch, 32) {
            parsed.guest_arch.clone()
        } else {
            DEFAULT_GUEST_ARCH.to_owned()
        };
        let mut existing = std::mem::take(&mut self.apps);
        let mut next: Vec<AppRecord> = Vec::new();
        let mut guest_bundles: Vec<String> = Vec::new();
        let mut missing_icons: Vec<String> = Vec::new();
        for entry in parsed.apps {
            if entry.bundle.is_empty() || !valid_bundle_shape(&entry.bundle) {
                continue;
            }
            if !valid_text_field(&entry.name, MAX_NAME_BYTES) || !valid_guest_app_path(&entry.path)
            {
                continue;
            }
            if guest_bundles.contains(&entry.bundle) {
                continue;
            }
            guest_bundles.push(entry.bundle.clone());
            let version = entry.version.filter(|version| {
                !version.is_empty()
                    && version.len() <= MAX_VERSION_BYTES
                    && !version.chars().any(char::is_control)
            });
            let arch = canonical_arch(&entry.arch);
            let provided = icon_map.get(&entry.bundle);
            if provided.is_none() {
                missing_icons.push(entry.bundle.clone());
            }
            if let Some(index) = existing
                .iter()
                .position(|record| record.bundle == entry.bundle && record.path == entry.path)
            {
                let mut record = existing.remove(index);
                record.name = entry.name;
                record.version = version;
                record.arch = arch;
                match provided {
                    Some(Some(icon)) => record.icon = Some(icon.clone()),
                    Some(None) => record.icon = None,
                    None => {
                        if !record
                            .icon
                            .as_deref()
                            .is_some_and(|icon| Self::icon_file_exists(root, vm, icon))
                        {
                            record.icon = None;
                        }
                    }
                }
                record.path = entry.path;
                next.push(record);
            } else {
                // Same bundle at a new path supersedes the old listed record;
                // a managed record keeps its managed status only when the
                // path matches the installed one.
                existing.retain(|record| record.bundle != entry.bundle);
                next.push(AppRecord {
                    bundle: entry.bundle,
                    name: entry.name,
                    path: entry.path,
                    version,
                    arch,
                    icon: provided.cloned().flatten(),
                    source: AppSource::Listed,
                    managed: false,
                    installed_at_ms: None,
                });
            }
        }
        // Managed entries survive a missing list entry until uninstall; a
        // listed entry absent from the new list is removed.
        for record in existing {
            if record.managed {
                next.push(record);
            }
        }
        sort_records(&mut next);
        self.apps = next;
        self.guest_arch = guest_arch;
        self.updated_at_ms = now_ms;
        self.persist(root, vm).map_err(|error| error.to_string())?;
        Ok(RefreshSummary {
            apps: self.apps.len(),
            icons_truncated: parsed.icons_truncated,
            missing_icons,
            guest_bundles,
        })
    }

    fn store_reported_icon(root: &Path, vm: &str, icon: &IconEntry) -> Option<String> {
        if !icons::is_sha256_hex(&icon.sha256) || icon.png.len() > icons::MAX_ICON_BASE64_BYTES {
            return None;
        }
        let bytes = icons::decode_base64(&icon.png, icons::MAX_ICON_BYTES)?;
        if icons::sha256_hex(&bytes) != icon.sha256 || !icons::valid_icon_png(&bytes) {
            return None;
        }
        store_icon(root, vm, &icon.bundle, &icon.sha256, &bytes).ok()?;
        Some(format!("{}{}.png", icons::ICON_REF_PREFIX, icon.sha256))
    }

    fn icon_file_exists(root: &Path, vm: &str, icon: &str) -> bool {
        let Some(file) = icons::icon_file_name(icon) else {
            return false;
        };
        runtime_icon_dir(root, vm).join(file).is_file()
    }

    /// Saves the registry and prunes unreferenced icon files (PNG and ICO).
    fn persist(&mut self, root: &Path, vm: &str) -> std::io::Result<()> {
        // Drop references whose PNG vanished from the cache.
        for record in &mut self.apps {
            let exists = record
                .icon
                .as_deref()
                .is_none_or(|icon| Self::icon_file_exists(root, vm, icon));
            if !exists {
                record.icon = None;
            }
        }
        let mut usage = IconUsage {
            png_files: std::collections::HashSet::new(),
            ico_bundles: std::collections::HashSet::new(),
        };
        for record in &self.apps {
            if let Some(icon) = &record.icon
                && let Some(file) = icons::icon_file_name(icon)
            {
                usage.png_files.insert(file.to_owned());
                if let Some(sha) = file.strip_suffix(".png")
                    && let Ok(bytes) = std::fs::read(runtime_icon_dir(root, vm).join(file))
                    && let Err(error) = store_icon(root, vm, &record.bundle, sha, &bytes)
                {
                    return Err(error);
                }
                usage.ico_bundles.insert(record.bundle.clone());
            }
        }
        icons::prune_unused(root, vm, &usage);
        self.save(root, vm)
    }
}

/// Builds a typed notice for a guest error code and detail.
pub(crate) fn guest_error_notice(
    code: &str,
    message: &str,
    detail: Option<&serde_json::Value>,
) -> (NoticeText, &'static str) {
    let detail_text = |key: &str| {
        detail
            .and_then(|value| value.get(key))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let (key, args): (&'static str, Vec<(&'static str, NoticeArg)>) = match code {
        "UnsupportedArch" => {
            let arch = detail
                .and_then(|value| value.get("arch"))
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| String::from("arm64"));
            let guest = detail_text("guest_arch");
            let guest_arch = if guest.is_empty() {
                String::from(DEFAULT_GUEST_ARCH)
            } else {
                guest
            };
            (
                "apps-error-unsupported-arch",
                vec![
                    ("arch", NoticeArg::text(arch)),
                    ("guest_arch", NoticeArg::text(guest_arch)),
                ],
            )
        }
        "InvalidPath" => ("apps-error-invalid-path", Vec::new()),
        "InvalidBundle" => ("apps-error-invalid-bundle", Vec::new()),
        "NotFound" => ("apps-error-not-found", Vec::new()),
        "AlreadyExists" => ("apps-error-already-exists", Vec::new()),
        "NotManaged" => ("apps-error-not-managed", Vec::new()),
        "HashMismatch" => ("apps-error-hash-mismatch", Vec::new()),
        "NeedsElevation" => ("apps-error-needs-elevation", Vec::new()),
        "NeedsAccessibility" => ("apps-error-needs-accessibility", Vec::new()),
        "NoAquaSession" => ("apps-error-no-aqua-session", Vec::new()),
        "Timeout" => ("apps-error-timeout", Vec::new()),
        "Busy" => ("apps-error-busy", Vec::new()),
        "TooLarge" => ("apps-error-too-large", Vec::new()),
        "Unsupported" => ("apps-error-unsupported", Vec::new()),
        _ => (
            "apps-error-failed",
            vec![("error", NoticeArg::text(message.to_owned()))],
        ),
    };
    (NoticeText::key_args(key, args), key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn png_fixture() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&256_u32.to_be_bytes());
        bytes.extend_from_slice(&256_u32.to_be_bytes());
        bytes.push(8);
        bytes.push(6);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&[0_u8; 12]);
        bytes
    }

    fn base64_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = chunk.get(1).copied().map_or(0, u32::from);
            let b2 = chunk.get(2).copied().map_or(0, u32::from);
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(char::from(ALPHABET[((n >> 18) & 63) as usize]));
            out.push(char::from(ALPHABET[((n >> 12) & 63) as usize]));
            out.push(if chunk.len() > 1 {
                char::from(ALPHABET[((n >> 6) & 63) as usize])
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                char::from(ALPHABET[(n & 63) as usize])
            } else {
                '='
            });
        }
        out
    }

    #[test]
    fn guest_app_paths_require_applications_roots() {
        assert!(valid_guest_app_path("/Applications/Safari.app"));
        assert!(valid_guest_app_path(
            "/Users/fellmonkey/Applications/Foo.app"
        ));
        assert!(valid_guest_app_path("/System/Applications/Notes.app"));
        assert!(valid_guest_app_path(
            "/System/Applications/Utilities/Terminal.app"
        ));
        assert!(valid_guest_app_path(
            "/System/Cryptexes/App/System/Applications/Safari.app"
        ));
        assert!(valid_guest_install_path("/Applications/Safari.app"));
        assert!(valid_guest_install_path(
            "/Users/fellmonkey/Applications/Foo.app"
        ));
        assert!(!valid_guest_install_path("/System/Applications/Notes.app"));
        assert!(!valid_guest_install_path(
            "/System/Cryptexes/App/System/Applications/Safari.app"
        ));
        assert!(!valid_guest_app_path("/Applications/../etc/Foo.app"));
        assert!(!valid_guest_app_path("/Applications/.app"));
        assert!(!valid_guest_app_path("Applications/Foo.app"));
        assert!(!valid_guest_app_path("/Applications/Foo.App"));
        assert!(!valid_guest_app_path("/System/Applications/.app"));
        assert!(!valid_guest_app_path(
            "/System/Applications/../Applications/Foo.app"
        ));
        assert!(!valid_guest_install_path("/Applications/../etc/Foo.app"));
    }

    #[test]
    fn system_apps_merge_as_unmanaged_and_cannot_be_managed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let result = json!({
            "apps": [
                {"bundle": "com.apple.Notes", "name": "Notes", "path": "/System/Applications/Notes.app", "version": "4.0", "arch": ["x86_64"]},
                {"bundle": "com.apple.Terminal", "name": "Terminal", "path": "/System/Applications/Utilities/Terminal.app", "version": "2.14", "arch": ["arm64", "x86_64"]},
                {"bundle": "com.apple.Safari", "name": "Safari", "path": "/System/Cryptexes/App/System/Applications/Safari.app", "version": "26.0", "arch": ["x86_64"]}
            ],
            "guest_arch": "x86_64",
            "icons": [],
            "icons_truncated": false
        });
        let mut registry = AppsRegistry::default();
        let summary = registry
            .apply_list_result(root, "vm", &result, 1_700_000_000_000)
            .expect("merge");
        assert_eq!(summary.apps, 3);
        assert_eq!(summary.missing_icons.len(), 3);
        assert!(registry.apps.iter().all(|record| !record.managed));
        assert!(registry.managed("com.apple.Notes").is_none());
        // A crafted managed system entry is rejected on load.
        let bad = json!({
            "schema_version": 1,
            "updated_at_ms": 1,
            "guest_arch": "x86_64",
            "apps": [{
                "bundle": "com.apple.Notes",
                "name": "Notes",
                "path": "/System/Applications/Notes.app",
                "arch": ["x86_64"],
                "source": "installed",
                "managed": true,
                "installed_at_ms": 1
            }]
        });
        let runtime = crate::vm_paths::runtime_dir(root, "vm");
        std::fs::create_dir_all(&runtime).expect("runtime");
        std::fs::write(
            registry_path(root, "vm"),
            serde_json::to_vec(&bad).expect("json"),
        )
        .expect("write registry");
        assert!(AppsRegistry::load(root, "vm").apps.is_empty());
        // Install results may only target writable roots.
        let system_result = json!({
            "bundle": "com.apple.Notes",
            "name": "Notes",
            "installed_path": "/System/Applications/Notes.app",
            "arch": ["x86_64"],
            "replaced": false
        });
        assert!(AppsRegistry::parse_install_result(&system_result).is_err());
    }

    #[test]
    fn registry_round_trips_and_drops_invalid_records() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let png = png_fixture();
        let sha = icons::sha256_hex(&png);
        let icon_b64 = base64_encode(&png);
        let result = json!({
            "apps": [
                {"bundle": "com.apple.Safari", "name": "Safari", "path": "/Applications/Safari.app", "version": "17.0", "arch": ["x86_64"]},
                {"bundle": "com.example.Foo", "name": "Foo", "path": "/Applications/Foo.app", "version": null, "arch": ["x86_64", "arm64"]}
            ],
            "guest_arch": "x86_64",
            "icons": [
                {"bundle": "com.apple.Safari", "sha256": sha, "png": icon_b64}
            ],
            "icons_truncated": false
        });
        let mut registry = AppsRegistry::default();
        let summary = registry
            .apply_list_result(root, "vm", &result, 1_700_000_000_000)
            .expect("merge");
        assert_eq!(summary.apps, 2);
        assert_eq!(summary.missing_icons, vec!["com.example.Foo"]);
        assert!(
            runtime_icon_dir(root, "vm")
                .join(format!("{sha}.png"))
                .is_file()
        );
        assert!(
            icons::engine_icon_dir(root, "vm")
                .join("com.apple.Safari.ico")
                .is_file()
        );
        assert!(
            !icons::engine_icon_dir(root, "vm")
                .join("com.example.Foo.ico")
                .exists()
        );
        let loaded = AppsRegistry::load(root, "vm");
        assert_eq!(loaded.apps.len(), 2);
        assert_eq!(loaded.apps[0].name, "Foo");
        assert_eq!(loaded.apps[0].arch, vec!["arm64", "x86_64"]);
        assert_eq!(loaded.apps[1].icon, Some(format!("app-icons/{sha}.png")));

        // An unmanaged entry missing from the next list is removed; the
        // managed one survives.
        let added = registry
            .add_installed(
                root,
                "vm",
                &json!({
                    "bundle": "com.example.Managed",
                    "name": "Managed",
                    "installed_path": "/Applications/Managed.app",
                    "version": "2.0",
                    "arch": ["x86_64"],
                    "replaced": false
                }),
                1_700_000_000_100,
            )
            .expect("add installed");
        assert_eq!(added.bundle, "com.example.Managed");
        assert!(registry.managed("com.example.Managed").is_some());
        let next =
            json!({"apps": [], "guest_arch": "x86_64", "icons": [], "icons_truncated": false});
        registry
            .apply_list_result(root, "vm", &next, 1_700_000_000_200)
            .expect("second merge");
        assert_eq!(registry.apps.len(), 1);
        assert_eq!(registry.apps[0].bundle, "com.example.Managed");
        assert!(registry.apps[0].managed);
        // Removing the bundle prunes its icon references.
        assert!(registry.remove_bundle(root, "vm", "com.example.Managed", 1_700_000_000_300));
        assert!(AppsRegistry::load(root, "vm").apps.is_empty());
    }

    #[test]
    fn corrupt_or_foreign_registry_files_load_empty() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let path = registry_path(root, "vm");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, b"{not json").expect("write");
        assert!(AppsRegistry::load(root, "vm").apps.is_empty());
        std::fs::write(
            &path,
            br#"{"schema_version":2,"updated_at_ms":0,"guest_arch":"x86_64","apps":[]}"#,
        )
        .expect("write");
        assert!(AppsRegistry::load(root, "vm").apps.is_empty());
        std::fs::write(
            &path,
            br#"{"schema_version":1,"updated_at_ms":0,"guest_arch":"x86_64","apps":[{"bundle":"com.x.Y","name":"Y","path":"/etc/Y.app","source":"listed","managed":false}]}"#,
        )
        .expect("write");
        assert!(AppsRegistry::load(root, "vm").apps.is_empty());
    }

    #[test]
    fn guest_error_notices_cover_every_code() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let (notice, key) = guest_error_notice(
            "UnsupportedArch",
            "needs x86_64",
            Some(&json!({"arch": ["arm64"], "guest_arch": "x86_64"})),
        );
        assert_eq!(key, "apps-error-unsupported-arch");
        let rendered = notice.resolve(&tr);
        assert!(
            rendered.contains("arm64") && rendered.contains("x86_64"),
            "{rendered}"
        );
        for code in [
            "InvalidPath",
            "InvalidBundle",
            "NotFound",
            "AlreadyExists",
            "NotManaged",
            "HashMismatch",
            "NeedsElevation",
            "NeedsAccessibility",
            "NoAquaSession",
            "Timeout",
            "Busy",
            "TooLarge",
            "Unsupported",
            "Failed",
        ] {
            let (notice, key) = guest_error_notice(code, "boom", None);
            assert!(key.starts_with("apps-error-"), "{code}");
            assert!(!notice.resolve(&tr).is_empty(), "{code}");
        }
    }
}
