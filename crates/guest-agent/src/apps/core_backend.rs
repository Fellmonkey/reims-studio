//! Platform-free core of the app-jobs backend.
//!
//! All filesystem inspection and orchestration live here; the only OS
//! interactions are the bounded commands, AppKit icon extraction,
//! Trash move, application activation and Accessibility calls routed
//! through [`Platform`]. Tests inject a fake platform and temporary
//! roots, so the full list/install/uninstall/launch/window/shrink logic
//! runs on any host.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use crate::apps::backend::{AppsBackend, BackendConfig};
use crate::apps::macho::{MAX_MACHO_HEADER_BYTES, parse_lipo_archs, parse_macho_archs};
use crate::apps::platform::Platform;
use crate::apps::plist::{AppInfo, is_binary_plist, parse_info_plist};
use crate::apps::protocol::{
    ErrorCode, GuestError, JobOutcome, MAX_BUNDLE_BYTES, MAX_PATH_BYTES, UserJob, sanitize_text,
};

#[derive(Debug, Clone)]
pub(crate) struct AppBundle {
    pub(crate) path: PathBuf,
    pub(crate) path_string: String,
    pub(crate) bundle: String,
    pub(crate) name: String,
    pub(crate) version: Option<String>,
    pub(crate) arch: Vec<String>,
}

pub(crate) struct BusyGuard {
    flag: Arc<AtomicBool>,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// The core backend over one platform seam.
pub struct CoreBackend {
    pub(crate) config: BackendConfig,
    pub(crate) platform: Arc<dyn Platform>,
    pub(crate) busy: Arc<AtomicBool>,
}

impl CoreBackend {
    /// Creates a backend over `config` and `platform`.
    #[must_use]
    pub fn new(config: BackendConfig, platform: Arc<dyn Platform>) -> Self {
        Self {
            config,
            platform,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn acquire_busy(&self) -> Option<BusyGuard> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(BusyGuard {
                flag: Arc::clone(&self.busy),
            })
        } else {
            None
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
}

impl AppsBackend for CoreBackend {
    fn execute(&self, job: &UserJob) -> JobOutcome {
        let result = match job {
            UserJob::ListApps(args) => self.list_apps(args),
            UserJob::Launch(args) => self.launch(args),
            UserJob::Install(args) => self.install(args),
            UserJob::Uninstall(args) => self.uninstall(args),
            UserJob::RaiseWindow(args) => self.raise_window(args),
            UserJob::ResizeWindow(args) => self.resize_window(args),
            UserJob::ShrinkPreflight => self.shrink_preflight(),
            UserJob::Shrink => self.shrink(),
        };
        match result {
            Ok(value) => JobOutcome::Success(value),
            Err(error) => JobOutcome::Failure(error),
        }
    }
}

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Lowercase hex SHA-256 of a file, streamed in 64 KiB chunks.
///
/// # Errors
///
/// Returns the file-read error.
pub fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Standard base64 with padding.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(ALPHABET[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(ALPHABET[((triple >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(ALPHABET[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(ALPHABET[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

/// True when `bytes` is a structurally valid 256x256 PNG within the icon
/// size cap.
#[must_use]
pub fn valid_icon_png(bytes: &[u8]) -> bool {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    bytes.len() >= 33
        && bytes.len() <= crate::apps::protocol::MAX_ICON_BYTES
        && &bytes[..8] == SIGNATURE
        && &bytes[12..16] == b"IHDR"
        && bytes[16..20] == [0, 0, 1, 0]
        && bytes[20..24] == [0, 0, 1, 0]
}

pub(crate) fn clean(value: &str, max: usize) -> String {
    sanitize_text(value.trim(), max)
}

/// Valid `CFBundleExecutable`: one plain path component.
pub(crate) fn valid_executable_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

/// Reads and parses `Contents/Info.plist`, converting binary plists via
/// `plutil` when needed.
pub(crate) fn read_info_plist(
    platform: &dyn Platform,
    config: &BackendConfig,
    app_dir: &Path,
) -> Option<AppInfo> {
    let plist_path = app_dir.join("Contents").join("Info.plist");
    let bytes = std::fs::read(&plist_path).ok()?;
    if !is_binary_plist(&bytes)
        && let Ok(text) = std::str::from_utf8(&bytes)
        && let Some(info) = parse_info_plist(text)
    {
        return Some(info);
    }
    let outcome = platform.run(
        &config.plutil,
        &["-convert", "xml1", "-o", "-", &plist_path.to_string_lossy()],
        5_000,
    );
    if !outcome.success() {
        return None;
    }
    parse_info_plist(&outcome.stdout)
}

/// Architecture list of the bundle's main executable, using the Rust
/// Mach-O/FAT parser first and the CLT `lipo` only as a fallback when
/// the parser found nothing and the CLT binary exists.
pub(crate) fn bundle_archs(
    platform: &dyn Platform,
    config: &BackendConfig,
    app_dir: &Path,
    info: &AppInfo,
) -> Vec<String> {
    let Some(executable) = info.executable.as_deref() else {
        return Vec::new();
    };
    if !valid_executable_name(executable) {
        return Vec::new();
    }
    let exe_path = app_dir.join("Contents").join("MacOS").join(executable);
    let mut archs = std::fs::File::open(&exe_path)
        .ok()
        .and_then(|mut file| {
            let mut buffer = vec![0_u8; MAX_MACHO_HEADER_BYTES];
            let mut filled = 0;
            while filled < buffer.len() {
                let read = file.read(&mut buffer[filled..]).ok()?;
                if read == 0 {
                    break;
                }
                filled += read;
            }
            buffer.truncate(filled);
            Some(parse_macho_archs(&buffer))
        })
        .unwrap_or_default();
    if archs.is_empty() && platform.path_exists(Path::new(&config.lipo_fallback)) {
        let outcome = platform.run(
            &config.lipo_fallback,
            &["-archs", &exe_path.to_string_lossy()],
            5_000,
        );
        if outcome.success() {
            archs = parse_lipo_archs(&outcome.stdout);
        }
    }
    archs
}

/// User-writable application roots in priority order.
pub(crate) fn user_app_roots(config: &BackendConfig) -> Vec<PathBuf> {
    let mut roots = vec![config.applications_dir.clone()];
    if config.user_applications_dir != config.applications_dir {
        roots.push(config.user_applications_dir.clone());
    }
    roots
}

/// Read-only system application roots in configured order.
pub(crate) fn system_app_roots(config: &BackendConfig) -> Vec<PathBuf> {
    config.system_applications_dirs.clone()
}

/// Every list/launch search root: user roots first, then system roots.
pub(crate) fn app_roots(config: &BackendConfig) -> Vec<PathBuf> {
    let mut roots = user_app_roots(config);
    for root in system_app_roots(config) {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

fn make_bundle(
    platform: &dyn Platform,
    config: &BackendConfig,
    path: PathBuf,
    name: &str,
) -> AppBundle {
    let info = read_info_plist(platform, config, &path).unwrap_or_default();
    let bundle = clean(&info.bundle, MAX_BUNDLE_BYTES);
    let stem = name.strip_suffix(".app").unwrap_or(name);
    let mut resolved_name = info
        .name
        .as_deref()
        .map(|value| clean(value, MAX_BUNDLE_BYTES))
        .unwrap_or_default();
    if resolved_name.is_empty() {
        resolved_name = clean(stem, MAX_BUNDLE_BYTES);
    }
    if resolved_name.is_empty() {
        resolved_name = String::from("App");
    }
    let version = info
        .version
        .as_deref()
        .map(|value| clean(value, MAX_BUNDLE_BYTES))
        .filter(|value| !value.is_empty());
    let arch = bundle_archs(platform, config, &path, &info);
    let path_string = clean(&path.to_string_lossy(), MAX_PATH_BYTES);
    AppBundle {
        path,
        path_string,
        bundle,
        name: resolved_name,
        version,
        arch,
    }
}

/// Collects `.app` bundles under `dir`. System roots may descend one level
/// into plain subdirectories (for example `Utilities`); `.app` bundles are
/// never descended into.
fn collect_bundles(
    platform: &dyn Platform,
    config: &BackendConfig,
    dir: &Path,
    nested_depth: u8,
    out: &mut Vec<AppBundle>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        if name.ends_with(".app") {
            if name.len() > 4 {
                out.push(make_bundle(platform, config, path, &name));
            }
            continue;
        }
        if nested_depth > 0 {
            collect_bundles(platform, config, &path, nested_depth - 1, out);
        }
    }
}

/// Raw bundles from the user-writable roots (top level only), in priority
/// order and without deduplication. Used for install conflicts and
/// uninstall, where system roots must never be touched.
pub(crate) fn scan_user_bundles(platform: &dyn Platform, config: &BackendConfig) -> Vec<AppBundle> {
    let mut bundles = Vec::new();
    for root in user_app_roots(config) {
        collect_bundles(platform, config, &root, 0, &mut bundles);
    }
    bundles
}

/// Raw bundles from the read-only system roots (one nested directory
/// level, e.g. `Utilities`), without deduplication.
pub(crate) fn scan_system_bundles(
    platform: &dyn Platform,
    config: &BackendConfig,
) -> Vec<AppBundle> {
    let mut bundles = Vec::new();
    for root in system_app_roots(config) {
        collect_bundles(platform, config, &root, 1, &mut bundles);
    }
    bundles
}

/// Lists deduplicated `.app` bundles from user and system roots. User
/// roots win on duplicate bundle ids or paths; system entries are
/// read-only (list/launch only).
pub(crate) fn scan_bundles(platform: &dyn Platform, config: &BackendConfig) -> Vec<AppBundle> {
    let mut bundles = scan_user_bundles(platform, config);
    bundles.extend(scan_system_bundles(platform, config));
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_bundles: HashSet<String> = HashSet::new();
    bundles.retain(|app| {
        if !seen_paths.insert(app.path_string.clone()) {
            return false;
        }
        if !app.bundle.is_empty() && !seen_bundles.insert(app.bundle.clone()) {
            return false;
        }
        true
    });
    bundles
}

pub(crate) fn sort_bundles(bundles: &mut [AppBundle]) {
    bundles.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.bundle.cmp(&right.bundle))
            .then_with(|| left.path_string.cmp(&right.path_string))
    });
}

pub(crate) fn too_large(limit: &str) -> GuestError {
    GuestError::new(ErrorCode::TooLarge, "result or file exceeds a size limit")
        .with_detail(serde_json::json!({"limit": limit}))
}
