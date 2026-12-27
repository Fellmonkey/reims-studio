//! Installer staging into the guest share's `.apps-inbox/<uuid>/` folder.
//!
//! Selected `.dmg`/`.pkg` files and `.app` bundles are validated, copied
//! with a `.part` sibling + atomic rename, hashed streamingly (SHA-256) and
//! submitted to the guest as `.apps-inbox/<uuid>/<name>` paths. The guest
//! re-validates the path, its UUID, the symlink boundary and the hash.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest as _, Sha256};

/// Maximum staged file or `.app` bundle size (32 GiB).
pub(crate) const MAX_STAGE_BYTES: u64 = 32 * 1024 * 1024 * 1024;
/// Free-space margin required beside twice the staged size (1 GiB).
pub(crate) const FREE_SPACE_MARGIN: u64 = 1024 * 1024 * 1024;
/// Maximum entries walked inside an `.app` bundle.
pub(crate) const MAX_APP_ENTRIES: usize = 100_000;
/// Maximum directory nesting accepted inside an `.app` bundle.
const MAX_APP_DEPTH: usize = 64;
/// Inbox directory name inside the share root.
pub(crate) const INBOX_DIR: &str = ".apps-inbox";
/// Cleanup age of stale inbox directories at bridge start (24 h).
pub(crate) const STALE_INBOX_MS: u64 = 24 * 60 * 60 * 1000;

/// Installer kind selected by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StagedKind {
    /// `.dmg` disk image (user channel).
    Dmg,
    /// `.pkg` installer package (root channel).
    Pkg,
    /// `.app` application bundle (user channel).
    App,
}

impl StagedKind {
    /// Wire/`install` argument spelling.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Dmg => "dmg",
            Self::Pkg => "pkg",
            Self::App => "app",
        }
    }
}

/// One staged installer ready for an app job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagedInstall {
    /// Generated lowercase UUID v4 directory under `.apps-inbox`.
    pub uuid: String,
    /// Safe single-component name inside the directory.
    pub name: String,
    /// Relative path handed to the guest (`.apps-inbox/<uuid>/<name>`).
    pub path: String,
    /// Installer kind.
    pub kind: StagedKind,
    /// SHA-256 of the staged payload (directory digest for `.app`, unused by
    /// the guest but required by the `install` argument schema).
    pub sha256: String,
    /// Staged payload byte count.
    pub bytes: u64,
    /// Original file or bundle name shown to the user.
    pub source_name: String,
}

/// Local staging failure (no guest job is created for these).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StageError {
    /// The chosen file type is not installable.
    Unsupported(String),
    /// Size, entry count or free-space limits were exceeded.
    TooLarge(String),
    /// The share volume is busy or out of free space.
    Busy(String),
    /// The selected path is missing, a symlink, empty or an invalid bundle.
    InvalidFile(String),
    /// A filesystem operation failed.
    Io(String),
}

impl StageError {
    /// Fluent error key for the banner/toast (`apps-error-*`).
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "apps-error-unsupported",
            Self::TooLarge(_) => "apps-error-too-large",
            Self::Busy(_) => "apps-error-busy",
            Self::InvalidFile(_) => "apps-error-invalid-path",
            Self::Io(_) => "apps-error-failed",
        }
    }

    /// English detail text (the `{ $error }` argument for `apps-error-failed`).
    pub(crate) fn detail(&self) -> &str {
        match self {
            Self::Unsupported(detail)
            | Self::TooLarge(detail)
            | Self::Busy(detail)
            | Self::InvalidFile(detail)
            | Self::Io(detail) => detail,
        }
    }
}

/// Generates a lowercase UUID v4 from the thread RNG.
pub(crate) fn new_uuid_v4() -> String {
    let mut bytes: [u8; 16] = rand::random();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Whether `value` has the canonical lowercase UUID `8-4-4-4-12` shape.
pub(crate) fn is_uuid_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
            }
        })
}

fn valid_portal_char(character: char) -> bool {
    !character.is_control()
        && !matches!(
            character,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        )
        && !character.is_whitespace()
}

/// Turns an original file name into a safe single component for the inbox:
/// replaces separators and invalid host characters, rejects `.`/`..`/leading
/// dots and caps the length while keeping the extension.
pub(crate) fn sanitize_portal_name(original: &str) -> Option<String> {
    let replaced: String = original
        .chars()
        .map(|character| {
            if valid_portal_char(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = replaced.trim_matches(|character| character == ' ' || character == '.');
    let without_leading_dot = trimmed.trim_start_matches('.');
    if without_leading_dot.is_empty() {
        return None;
    }
    let mut name = without_leading_dot.to_owned();
    // Leave room for the `.part` staging suffix within the 255-byte limit.
    if name.len() > 240 {
        let (stem, extension) = match name.rsplit_once('.') {
            Some((stem, extension)) if extension.len() < 32 => (stem, format!(".{extension}")),
            _ => (name.as_str(), String::new()),
        };
        let budget = 240_usize.saturating_sub(extension.len());
        let mut cut = budget.min(stem.len());
        while cut > 0 && !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        name = format!("{}{}", &stem[..cut], extension);
    }
    Some(name)
}

/// The inbox directory for `share_root`.
pub(crate) fn inbox_root(share_root: &Path) -> PathBuf {
    share_root.join(INBOX_DIR)
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn unique_uuid_dir(share_root: &Path) -> Result<(String, PathBuf), StageError> {
    let inbox = inbox_root(share_root);
    create_private_dir(&inbox).map_err(|error| StageError::Io(error.to_string()))?;
    for _ in 0..8 {
        let uuid = new_uuid_v4();
        let dir = inbox.join(&uuid);
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                }
                return Ok((uuid, dir));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(StageError::Io(error.to_string())),
        }
    }
    Err(StageError::Io(String::from(
        "could not allocate a unique inbox folder",
    )))
}

fn remove_dir_quietly(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// Stages `source` into `share_root/.apps-inbox/<uuid>/`.
///
/// `free_bytes` is the injectable free-space probe (defaults to
/// [`reims_platform::free_bytes_at`] at the call site).
///
/// # Errors
///
/// Returns a [`StageError`] for a rejected file type, oversized payload,
/// insufficient free space or filesystem failure.
pub(crate) fn stage_install(
    share_root: &Path,
    source: &Path,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> Result<StagedInstall, StageError> {
    let metadata = std::fs::symlink_metadata(source).map_err(|error| {
        StageError::InvalidFile(format!("cannot read {}: {error}", source.display()))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(StageError::InvalidFile(String::from(
            "the selected installer is a symlink",
        )));
    }
    let original = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| StageError::InvalidFile(String::from("installer has no usable file name")))?
        .to_owned();
    let kind = if metadata.is_dir() {
        if original.len() <= 4 || !original.ends_with(".app") {
            return Err(StageError::Unsupported(String::from(
                "only .dmg, .pkg files and .app bundles can be installed",
            )));
        }
        StagedKind::App
    } else if metadata.is_file() {
        match source
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("dmg") => StagedKind::Dmg,
            Some("pkg") => StagedKind::Pkg,
            _ => {
                return Err(StageError::Unsupported(String::from(
                    "only .dmg, .pkg files and .app bundles can be installed",
                )));
            }
        }
    } else {
        return Err(StageError::InvalidFile(String::from(
            "the selected installer is not a regular file or app bundle",
        )));
    };
    let mut name = sanitize_portal_name(&original)
        .ok_or_else(|| StageError::InvalidFile(String::from("installer name is not safe")))?;
    let expected_extension = match kind {
        StagedKind::Dmg => ".dmg",
        StagedKind::Pkg => ".pkg",
        StagedKind::App => ".app",
    };
    if !name.to_ascii_lowercase().ends_with(expected_extension) {
        return Err(StageError::InvalidFile(String::from(
            "installer name does not end with the expected extension",
        )));
    }
    let stem_len = name.len() - expected_extension.len();
    name.truncate(stem_len);
    name.push_str(expected_extension);
    create_private_dir(share_root).map_err(|error| StageError::Io(error.to_string()))?;
    let (uuid, dir) = unique_uuid_dir(share_root)?;
    let staged = match kind {
        StagedKind::App => stage_app(&dir, &name, source, share_root, free_bytes),
        StagedKind::Dmg | StagedKind::Pkg => {
            stage_file(&dir, &name, source, &metadata, share_root, free_bytes)
        }
    };
    match staged {
        Ok((sha256, bytes)) => Ok(StagedInstall {
            path: format!("{INBOX_DIR}/{uuid}/{name}"),
            uuid,
            name,
            kind,
            sha256,
            bytes,
            source_name: original,
        }),
        Err(error) => {
            remove_dir_quietly(&dir);
            Err(error)
        }
    }
}

fn check_free_space(
    share_root: &Path,
    bytes: u64,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> Result<(), StageError> {
    if let Some(free) = free_bytes(share_root) {
        let required = bytes.saturating_mul(2).saturating_add(FREE_SPACE_MARGIN);
        if free < required {
            return Err(StageError::Busy(String::from(
                "not enough free space on the share volume",
            )));
        }
    }
    Ok(())
}

fn stage_file(
    dir: &Path,
    name: &str,
    source: &Path,
    metadata: &std::fs::Metadata,
    share_root: &Path,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> Result<(String, u64), StageError> {
    let size = metadata.len();
    if size == 0 {
        return Err(StageError::InvalidFile(String::from(
            "the installer file is empty",
        )));
    }
    if size > MAX_STAGE_BYTES {
        return Err(StageError::TooLarge(String::from(
            "installer exceeds the 32 GiB limit",
        )));
    }
    check_free_space(share_root, size, free_bytes)?;
    let part = dir.join(format!("{name}.part"));
    let destination = dir.join(name);
    let mut input =
        File::open(source).map_err(|error| StageError::Io(format!("open installer: {error}")))?;
    let mut output = File::create(&part)
        .map_err(|error| StageError::Io(format!("create staging file: {error}")))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 512 * 1024];
    let mut total = 0_u64;
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| StageError::Io(format!("read installer: {error}")))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > MAX_STAGE_BYTES {
            return Err(StageError::TooLarge(String::from(
                "installer exceeds the 32 GiB limit",
            )));
        }
        hasher.update(&buffer[..read]);
        output
            .write_all(&buffer[..read])
            .map_err(|error| StageError::Io(format!("write staging file: {error}")))?;
    }
    output
        .sync_all()
        .map_err(|error| StageError::Io(format!("sync staging file: {error}")))?;
    drop(output);
    std::fs::rename(&part, &destination)
        .map_err(|error| StageError::Io(format!("finalize staging file: {error}")))?;
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((digest, total))
}

fn normalize_inside(root: &Path, link_parent: &Path, target: &Path) -> Option<PathBuf> {
    if target.is_absolute() {
        return None;
    }
    let mut relative = link_parent
        .strip_prefix(root)
        .ok()?
        .components()
        .collect::<Vec<_>>();
    for component in target.components() {
        match component {
            Component::Normal(part) => relative.push(Component::Normal(part)),
            Component::CurDir => {}
            Component::ParentDir => {
                relative.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    let mut resolved = root.to_path_buf();
    for component in relative {
        resolved.push(component.as_os_str());
    }
    Some(resolved)
}

fn validate_symlink(root: &Path, link: &Path) -> Result<PathBuf, StageError> {
    let target = std::fs::read_link(link)
        .map_err(|error| StageError::InvalidFile(format!("read symlink: {error}")))?;
    let parent = link.parent().unwrap_or(root);
    let lexical = normalize_inside(root, parent, &target).ok_or_else(|| {
        StageError::InvalidFile(String::from("app bundle symlink escapes the bundle"))
    })?;
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|error| StageError::InvalidFile(format!("canonicalize bundle: {error}")))?;
    let canonical_target = std::fs::canonicalize(&lexical)
        .map_err(|error| StageError::InvalidFile(format!("app bundle symlink target: {error}")))?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(StageError::InvalidFile(String::from(
            "app bundle symlink escapes the bundle",
        )));
    }
    Ok(canonical_target)
}

fn walk_app(
    root: &Path,
    current: &Path,
    depth: usize,
    entries: &mut usize,
    bytes: &mut u64,
) -> Result<(), StageError> {
    if depth > MAX_APP_DEPTH {
        return Err(StageError::InvalidFile(String::from(
            "app bundle nesting is too deep",
        )));
    }
    let read = std::fs::read_dir(current)
        .map_err(|error| StageError::InvalidFile(format!("read app bundle: {error}")))?;
    for entry in read {
        let entry =
            entry.map_err(|error| StageError::InvalidFile(format!("read app bundle: {error}")))?;
        *entries += 1;
        if *entries > MAX_APP_ENTRIES {
            return Err(StageError::TooLarge(String::from(
                "app bundle exceeds 100000 entries",
            )));
        }
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|error| StageError::InvalidFile(format!("stat app bundle entry: {error}")))?;
        if metadata.file_type().is_symlink() {
            let target = validate_symlink(root, &path)?;
            let target_meta = std::fs::symlink_metadata(&target).map_err(|error| {
                StageError::InvalidFile(format!("stat symlink target: {error}"))
            })?;
            if target_meta.is_dir() {
                walk_app(root, &target, depth + 1, entries, bytes)?;
            } else {
                *bytes = bytes.saturating_add(target_meta.len());
            }
        } else if metadata.is_dir() {
            walk_app(root, &path, depth + 1, entries, bytes)?;
        } else if metadata.is_file() {
            *bytes = bytes.saturating_add(metadata.len());
        } else {
            return Err(StageError::InvalidFile(String::from(
                "app bundle contains an unsupported entry type",
            )));
        }
    }
    Ok(())
}

struct AppCopy {
    root: PathBuf,
    entries: usize,
    bytes: u64,
    hasher: Sha256,
    active: Vec<PathBuf>,
}

impl AppCopy {
    fn copy_entry(&mut self, source: &Path, dest: &Path, relative: &str) -> Result<(), StageError> {
        let metadata = std::fs::symlink_metadata(source)
            .map_err(|error| StageError::InvalidFile(format!("stat app bundle entry: {error}")))?;
        if metadata.file_type().is_symlink() {
            let target = validate_symlink(&self.root, source)?;
            #[cfg(unix)]
            {
                let link_target = std::fs::read_link(source)
                    .map_err(|error| StageError::InvalidFile(error.to_string()))?;
                std::os::unix::fs::symlink(&link_target, dest)
                    .map_err(|error| StageError::Io(format!("create symlink: {error}")))?;
                return Ok(());
            }
            #[cfg(not(unix))]
            {
                if self.active.iter().any(|active| active == &target) {
                    return Err(StageError::InvalidFile(String::from(
                        "app bundle symlink cycle",
                    )));
                }
                let target_meta = std::fs::symlink_metadata(&target)
                    .map_err(|error| StageError::InvalidFile(error.to_string()))?;
                if target_meta.is_dir() {
                    self.active.push(target.clone());
                    let result = self.copy_dir_contents(&target, dest, relative);
                    self.active.pop();
                    return result;
                }
                return self.copy_file(&target, dest);
            }
        }
        if metadata.is_dir() {
            std::fs::create_dir(dest)
                .map_err(|error| StageError::Io(format!("create app bundle folder: {error}")))?;
            let canonical = std::fs::canonicalize(source)
                .map_err(|error| StageError::InvalidFile(error.to_string()))?;
            if self.active.iter().any(|active| active == &canonical) {
                return Err(StageError::InvalidFile(String::from(
                    "app bundle directory cycle",
                )));
            }
            self.active.push(canonical);
            let result = self.copy_dir_contents(source, dest, relative);
            self.active.pop();
            return result;
        }
        self.copy_file(source, dest)
    }

    fn copy_dir_contents(
        &mut self,
        source: &Path,
        dest: &Path,
        prefix: &str,
    ) -> Result<(), StageError> {
        let read = std::fs::read_dir(source)
            .map_err(|error| StageError::InvalidFile(format!("read app bundle: {error}")))?;
        for entry in read {
            let entry = entry
                .map_err(|error| StageError::InvalidFile(format!("read app bundle: {error}")))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let child_rel = format!("{prefix}/{name}");
            self.entries += 1;
            if self.entries > MAX_APP_ENTRIES {
                return Err(StageError::TooLarge(String::from(
                    "app bundle exceeds 100000 entries",
                )));
            }
            self.copy_entry(&entry.path(), &dest.join(name.as_ref()), &child_rel)?;
        }
        Ok(())
    }

    fn copy_file(&mut self, source: &Path, dest: &Path) -> Result<(), StageError> {
        let mut input = File::open(source)
            .map_err(|error| StageError::Io(format!("open app bundle file: {error}")))?;
        let mut output = File::create(dest)
            .map_err(|error| StageError::Io(format!("create app bundle file: {error}")))?;
        let mut buffer = vec![0_u8; 256 * 1024];
        loop {
            let read = input
                .read(&mut buffer)
                .map_err(|error| StageError::Io(format!("read app bundle file: {error}")))?;
            if read == 0 {
                break;
            }
            self.bytes = self.bytes.saturating_add(read as u64);
            if self.bytes > MAX_STAGE_BYTES {
                return Err(StageError::TooLarge(String::from(
                    "app bundle exceeds the 32 GiB limit",
                )));
            }
            self.hasher.update(&buffer[..read]);
            output
                .write_all(&buffer[..read])
                .map_err(|error| StageError::Io(format!("write app bundle file: {error}")))?;
        }
        Ok(())
    }
}

fn stage_app(
    dir: &Path,
    name: &str,
    source: &Path,
    share_root: &Path,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> Result<(String, u64), StageError> {
    let mut entries = 0_usize;
    let mut bytes = 0_u64;
    walk_app(source, source, 0, &mut entries, &mut bytes)?;
    if bytes > MAX_STAGE_BYTES {
        return Err(StageError::TooLarge(String::from(
            "app bundle exceeds the 32 GiB limit",
        )));
    }
    check_free_space(share_root, bytes, free_bytes)?;
    let part = dir.join(format!("{name}.part"));
    let destination = dir.join(name);
    std::fs::create_dir(&part)
        .map_err(|error| StageError::Io(format!("create staging folder: {error}")))?;
    let canonical_root = std::fs::canonicalize(source)
        .map_err(|error| StageError::InvalidFile(format!("canonicalize bundle: {error}")))?;
    let mut copy = AppCopy {
        root: source.to_path_buf(),
        entries: 0,
        bytes: 0,
        hasher: Sha256::new(),
        active: vec![canonical_root],
    };
    copy.copy_dir_contents(source, &part, "")?;
    std::fs::rename(&part, &destination)
        .map_err(|error| StageError::Io(format!("finalize staging folder: {error}")))?;
    let digest: String = copy
        .hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((digest, copy.bytes))
}

/// Removes one staged `<uuid>` directory after its job finished. Missing is
/// success; symlinks and non-UUID names are refused untouched.
///
/// # Errors
///
/// Returns the removal failure text for the cleanup-failure log.
pub(crate) fn cleanup_staged(share_root: &Path, uuid: &str) -> Result<(), String> {
    if !is_uuid_name(uuid) {
        return Ok(());
    }
    let dir = inbox_root(share_root).join(uuid);
    match std::fs::symlink_metadata(&dir) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            std::fs::remove_dir_all(&dir).map_err(|error| error.to_string())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Removes every UUID-named staging directory under `.apps-inbox` (VM stop
/// cleanup). Only real directories with a UUID name are touched.
pub(crate) fn cleanup_inbox(share_root: &Path) {
    cleanup_inbox_matching(share_root, |_| true);
}

/// Removes UUID-named staging directories older than 24 hours (bridge start
/// cleanup). `now_ms` is Unix milliseconds.
pub(crate) fn cleanup_stale_inbox(share_root: &Path, now_ms: u64) {
    cleanup_inbox_matching(share_root, |modified_ms| {
        now_ms.saturating_sub(modified_ms) >= STALE_INBOX_MS
    });
}

fn cleanup_inbox_matching(share_root: &Path, keep_old: impl Fn(u64) -> bool) {
    let inbox = inbox_root(share_root);
    let Ok(entries) = std::fs::read_dir(&inbox) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_uuid_name(name) {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            continue;
        }
        let modified_ms = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        if keep_old(modified_ms) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_STAGE_BYTES, StageError, StagedKind, cleanup_inbox, cleanup_staged,
        cleanup_stale_inbox, inbox_root, is_uuid_name, new_uuid_v4, sanitize_portal_name,
        stage_install,
    };

    fn always_free(_: &std::path::Path) -> Option<u64> {
        Some(100 * 1024 * 1024 * 1024)
    }

    #[test]
    fn uuid_and_name_sanitizers_are_strict() {
        let uuid = new_uuid_v4();
        assert!(is_uuid_name(&uuid), "{uuid}");
        assert_eq!(uuid.len(), 36);
        assert!(!is_uuid_name("../escape"));
        assert!(!is_uuid_name(&uuid.to_uppercase()));
        assert_eq!(
            sanitize_portal_name("Foo Bar.dmg").as_deref(),
            Some("Foo_Bar.dmg")
        );
        assert_eq!(sanitize_portal_name("..").map(|n| n.contains("..")), None);
        assert_eq!(sanitize_portal_name("").map(|n| n.is_empty()), None);
        assert_eq!(sanitize_portal_name(".hidden").as_deref(), Some("hidden"));
        assert_eq!(
            sanitize_portal_name("a:b?.pkg").as_deref(),
            Some("a_b_.pkg")
        );
        let long = format!("{}.dmg", "x".repeat(300));
        let safe = sanitize_portal_name(&long).expect("long name");
        assert!(safe.len() <= 255 && safe.ends_with(".dmg"), "{safe}");
    }

    #[test]
    fn stage_dmg_copies_hashes_and_cleans_up() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let share = root.join("share");
        let source = root.join("Foo Bar.dmg");
        std::fs::write(&source, b"disk-image-bytes").expect("source");
        let staged = stage_install(&share, &source, &always_free).expect("stage");
        assert_eq!(staged.kind, StagedKind::Dmg);
        assert_eq!(staged.name, "Foo_Bar.dmg");
        assert_eq!(staged.bytes, 16);
        assert_eq!(
            staged.path,
            format!(".apps-inbox/{}/Foo_Bar.dmg", staged.uuid)
        );
        let stored = share.join(&staged.path);
        assert_eq!(std::fs::read(&stored).expect("staged"), b"disk-image-bytes");
        assert_eq!(
            staged.sha256,
            super::super::icons::sha256_hex(b"disk-image-bytes")
        );
        assert!(
            !share
                .join(format!(".apps-inbox/{}/Foo_Bar.dmg.part", staged.uuid))
                .exists()
        );
        cleanup_staged(&share, &staged.uuid).expect("cleanup");
        assert!(!share.join(format!(".apps-inbox/{}", staged.uuid)).exists());
        // Cleanup is idempotent and refuses traversal-shaped names.
        cleanup_staged(&share, &staged.uuid).expect("second cleanup");
        cleanup_staged(&share, "../outside").expect("refused name");
    }

    #[test]
    fn stage_rejects_bad_kinds_size_and_free_space() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let share = root.join("share");
        let text = root.join("notes.txt");
        std::fs::write(&text, b"x").expect("file");
        assert!(matches!(
            stage_install(&share, &text, &always_free),
            Err(StageError::Unsupported(_))
        ));
        let empty = root.join("empty.pkg");
        std::fs::write(&empty, b"").expect("empty");
        assert!(matches!(
            stage_install(&share, &empty, &always_free),
            Err(StageError::InvalidFile(_))
        ));
        let pkg = root.join("Foo.pkg");
        std::fs::write(&pkg, b"pkg-bytes").expect("pkg");
        let no_space = |_: &std::path::Path| Some(1024);
        assert!(matches!(
            stage_install(&share, &pkg, &no_space),
            Err(StageError::Busy(_))
        ));
        let staged = stage_install(&share, &pkg, &always_free).expect("stage pkg");
        assert_eq!(staged.kind, StagedKind::Pkg);
        assert_eq!(staged.name, "Foo.pkg");
        assert!(MAX_STAGE_BYTES > staged.bytes);
    }

    #[test]
    fn stage_app_copies_tree_and_rejects_escape_symlinks() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let share = root.join("share");
        let bundle = root.join("Demo.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).expect("dirs");
        std::fs::write(bundle.join("Contents/Info.plist"), b"plist").expect("plist");
        std::fs::write(bundle.join("Contents/MacOS/Demo"), b"binary").expect("bin");
        let staged = stage_install(&share, &bundle, &always_free).expect("stage app");
        assert_eq!(staged.kind, StagedKind::App);
        assert_eq!(staged.name, "Demo.app");
        assert!(
            share
                .join(&staged.path)
                .join("Contents/Info.plist")
                .is_file()
        );
        assert!(
            share
                .join(&staged.path)
                .join("Contents/MacOS/Demo")
                .is_file()
        );
        assert_eq!(staged.bytes, 11);
        cleanup_inbox(&share);
        assert!(!share.join(&staged.path).exists());

        // A symlink pointing outside the bundle is refused.
        let outside = root.join("outside.txt");
        std::fs::write(&outside, b"secret").expect("outside");
        #[cfg(unix)]
        {
            let escape = root.join("Escape.app");
            std::fs::create_dir_all(escape.join("Contents")).expect("dirs");
            std::os::unix::fs::symlink(&outside, escape.join("Contents/leak")).expect("symlink");
            let result = stage_install(&share, &escape, &always_free);
            assert!(
                matches!(result, Err(StageError::InvalidFile(_))),
                "{result:?}"
            );
            assert!(!inbox_root(&share).join("Escape.app").exists());
        }
        let _ = outside;
    }

    #[test]
    fn stale_inbox_cleanup_only_touches_uuid_directories_older_than_a_day() {
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path();
        let inbox = inbox_root(share);
        let old = inbox.join(new_uuid_v4());
        let fresh = inbox.join(new_uuid_v4());
        let foreign = inbox.join("keep-me");
        std::fs::create_dir_all(&old).expect("old");
        std::fs::create_dir_all(&fresh).expect("fresh");
        std::fs::create_dir_all(&foreign).expect("foreign");
        let now = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis(),
        )
        .unwrap_or(u64::MAX);
        // Treat everything as old now: both uuid dirs are removed, the
        // non-UUID directory stays.
        cleanup_stale_inbox(share, now.saturating_add(48 * 60 * 60 * 1000));
        assert!(!old.exists());
        assert!(!fresh.exists());
        assert!(foreign.exists());
        // A timestamp now keeps fresh directories.
        let fresh2 = inbox.join(new_uuid_v4());
        std::fs::create_dir_all(&fresh2).expect("fresh2");
        cleanup_stale_inbox(share, now);
        assert!(fresh2.exists());
    }
}
