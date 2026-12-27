//! Root-channel `install_pkg` execution.
//!
//! The root tools daemon polls `/apps/root/poll` only when its root-only
//! conf enables the package helper. Every job is re-validated here: only
//! `install_pkg` is allowed, the staged path must stay inside the
//! `.apps-inbox` staging area under the user's share root, and the file
//! SHA-256 must match the hash the host recorded. The system installer
//! runs through a fixed argv vector without a shell.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::apps::backend::BackendConfig;
use crate::apps::cache::RecentResultCache;
use crate::apps::core_backend::{bundle_archs, clean, read_info_plist, sha256_file, sha256_hex};
use crate::apps::platform::{CommandOutcome, Platform};
use crate::apps::protocol::{
    ErrorCode, GuestError, InstallPkgArgs, JobOutcome, MAX_BUNDLE_BYTES, MAX_PATH_BYTES, RootJob,
    decode_root_job, encode_result_envelope, parse_job_envelope, sanitize_text,
};
use crate::apps::staging::{StagedKind, parse_inbox_path, validate_staged};

/// Configuration of the root package executor.
#[derive(Clone)]
pub struct RootPkgConfig {
    /// Resolved share root of the console user (`/Users/<user>/ReimsShare`).
    pub share_root: PathBuf,
    /// Destination applications directory (`/Applications`).
    pub applications_dir: PathBuf,
    /// `installer` path.
    pub installer: String,
    /// `plutil` path.
    pub plutil: String,
    /// Optional CLT `lipo` fallback path.
    pub lipo_fallback: String,
    /// OS platform seam.
    pub platform: Arc<dyn Platform>,
    /// Optional persisted result-cache path.
    pub cache_path: Option<PathBuf>,
    /// How long to wait for a newly installed bundle to appear.
    pub locate_wait_ms: u64,
}

impl RootPkgConfig {
    /// Production paths for the root daemon.
    #[must_use]
    pub fn macos(share_root: impl Into<PathBuf>, platform: Arc<dyn Platform>) -> Self {
        let defaults = BackendConfig::macos("/var/root", share_root.into());
        Self {
            share_root: defaults.share_root.clone(),
            applications_dir: defaults.applications_dir.clone(),
            installer: defaults.installer,
            plutil: defaults.plutil,
            lipo_fallback: defaults.lipo_fallback,
            platform,
            cache_path: None,
            locate_wait_ms: 5_000,
        }
    }

    fn backend_config(&self) -> BackendConfig {
        BackendConfig {
            share_root: self.share_root.clone(),
            applications_dir: self.applications_dir.clone(),
            plutil: self.plutil.clone(),
            lipo_fallback: self.lipo_fallback.clone(),
            ..BackendConfig::macos("/var/root", self.share_root.clone())
        }
    }
}

/// Loads a persisted result cache or starts empty.
#[must_use]
pub fn load_cache(path: &Path) -> RecentResultCache {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| RecentResultCache::load_json(&text))
        .unwrap_or_default()
}

/// Persists the result cache best-effort with owner-only permissions.
pub fn save_cache(cache: &RecentResultCache, path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    if std::fs::write(&tmp, cache.to_json()).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn hash_mismatch(expected: &str, actual: &str) -> GuestError {
    GuestError::new(ErrorCode::HashMismatch, "staged file hash does not match")
        .with_detail(json!({"expected": expected, "actual": actual}))
}

fn failed_with_exit(stage: &str, outcome: &CommandOutcome) -> GuestError {
    if outcome.timed_out {
        return GuestError::new(ErrorCode::Timeout, "installer timed out")
            .with_detail(json!({"stage": stage}));
    }
    let mut detail = json!({"stage": stage});
    if let Some(code) = outcome.code
        && let Some(object) = detail.as_object_mut()
    {
        object.insert(String::from("exit"), json!(code));
    }
    GuestError::new(ErrorCode::Failed, "installer failed").with_detail(detail)
}

fn bundle_fingerprint(app_dir: &Path) -> String {
    let plist = std::fs::read(app_dir.join("Contents").join("Info.plist"))
        .map(|bytes| sha256_hex(&bytes))
        .unwrap_or_default();
    let mtime = std::fs::metadata(app_dir)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        });
    format!("{plist}:{mtime}")
}

fn snapshot_apps(dir: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".app") || name.len() <= 4 {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            map.insert(name, bundle_fingerprint(&path));
        }
    }
    map
}

fn execute_install_pkg(args: &InstallPkgArgs, config: &RootPkgConfig) -> JobOutcome {
    let rel = match parse_inbox_path(&args.path) {
        Ok(rel) => rel,
        Err(error) => return JobOutcome::Failure(error),
    };
    let staged = match validate_staged(&config.share_root, &rel, StagedKind::Pkg) {
        Ok(path) => path,
        Err(error) => return JobOutcome::Failure(error),
    };
    let actual = match sha256_file(&staged) {
        Ok(actual) => actual,
        Err(_) => return JobOutcome::Failure(GuestError::invalid_path(&args.path)),
    };
    if actual != args.sha256 {
        return JobOutcome::Failure(hash_mismatch(&args.sha256, &actual));
    }
    let before = snapshot_apps(&config.applications_dir);
    let staged_string = staged.to_string_lossy().into_owned();
    let outcome = config.platform.run(
        &config.installer,
        &["-pkg", &staged_string, "-target", "/"],
        300_000,
    );
    if !outcome.success() {
        return JobOutcome::Failure(failed_with_exit("installer", &outcome));
    }
    let deadline = Instant::now() + Duration::from_millis(config.locate_wait_ms);
    loop {
        let after = snapshot_apps(&config.applications_dir);
        if let Some((name, _fingerprint)) = after
            .iter()
            .find(|(name, fingerprint)| before.get(*name) != Some(*fingerprint))
        {
            let app_path = config.applications_dir.join(name);
            let backend_config = config.backend_config();
            let Some(info) = read_info_plist(config.platform.as_ref(), &backend_config, &app_path)
            else {
                if Instant::now() >= deadline {
                    return JobOutcome::Failure(
                        GuestError::new(ErrorCode::Failed, "installed application is unreadable")
                            .with_detail(json!({"stage": "locate_app"})),
                    );
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let bundle = clean(&info.bundle, MAX_BUNDLE_BYTES);
            let arch = bundle_archs(config.platform.as_ref(), &backend_config, &app_path, &info);
            let stem = name.strip_suffix(".app").unwrap_or(name);
            let mut app_name = info
                .name
                .as_deref()
                .map(|value| clean(value, MAX_BUNDLE_BYTES))
                .unwrap_or_default();
            if app_name.is_empty() {
                app_name = clean(stem, MAX_BUNDLE_BYTES);
            }
            let version = info
                .version
                .as_deref()
                .map(|value| clean(value, MAX_BUNDLE_BYTES))
                .filter(|value| !value.is_empty());
            let installed_path = clean(&app_path.to_string_lossy(), MAX_PATH_BYTES);
            return JobOutcome::Success(json!({
                "bundle": bundle,
                "name": app_name,
                "installed_path": installed_path,
                "version": version,
                "arch": arch,
                "replaced": before.contains_key(name),
                "elevation": "root_helper",
            }));
        }
        if Instant::now() >= deadline {
            return JobOutcome::Failure(
                GuestError::new(ErrorCode::Failed, "installed application was not found")
                    .with_detail(json!({"stage": "locate_app"})),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Processes one polled root job body. Returns the result envelope to
/// post, or `None` when the body is not a parseable job envelope.
pub fn handle_root_job_body(
    body: &[u8],
    config: &RootPkgConfig,
    cache: &mut RecentResultCache,
    now_ms: u64,
) -> Option<String> {
    let inbound = parse_job_envelope(body).ok()?;
    if let Some(cached) = cache.get(&inbound.id, now_ms) {
        return Some(cached);
    }
    let outcome = match decode_root_job(&inbound) {
        Ok(RootJob::InstallPkg(args)) => execute_install_pkg(&args, config),
        Err(error) => JobOutcome::Failure(error),
    };
    let encoded = encode_result_envelope(&inbound.id, "install_pkg", &outcome);
    cache.insert(inbound.id, encoded.clone(), now_ms);
    if let Some(path) = &config.cache_path {
        save_cache(cache, path);
    }
    Some(encoded)
}

/// Validates and normalizes a share-root override from the root conf.
#[must_use]
pub fn share_root_override(value: &str) -> Option<PathBuf> {
    let trimmed = sanitize_text(value.trim(), MAX_PATH_BYTES);
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(&trimmed);
    let absolute = trimmed.starts_with('/') || path.is_absolute();
    let has_parent = path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir));
    (absolute && !has_parent).then_some(PathBuf::from(trimmed))
}
