//! Validation of host-staged `.apps-inbox/<uuid>/<name>` paths.
//!
//! The shared folder is guest-writable, so both executors re-check every
//! path component: exactly `.apps-inbox/<uuid-v4>/<name>`, no symlink in
//! the path, the canonical target inside the uuid directory, the object
//! type matching the install kind and no `.app` symlink escaping the
//! bundle root.

use std::path::{Component, Path, PathBuf};

use serde_json::json;

use crate::apps::protocol::{ErrorCode, GuestError, is_uuid_v4_lower};

/// Maximum entries walked inside one staged `.app` bundle.
pub const MAX_STAGED_APP_ENTRIES: usize = 100_000;

/// Parsed relative inbox path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedRelPath {
    /// UUID directory name.
    pub uuid: String,
    /// Single file/directory name inside the uuid directory.
    pub name: String,
}

/// What kind of object the job expects inside the inbox directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagedKind {
    /// A `.dmg` disk image file.
    Dmg,
    /// An `.app` bundle directory.
    App,
    /// A `.pkg` installer file.
    Pkg,
}

impl StagedKind {
    /// Required file suffix of the staged object.
    #[must_use]
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Dmg => ".dmg",
            Self::App => ".app",
            Self::Pkg => ".pkg",
        }
    }

    /// Whether the staged object must be a directory.
    #[must_use]
    pub fn is_directory(self) -> bool {
        self == Self::App
    }
}

fn invalid_path(path: &str) -> GuestError {
    GuestError::new(
        ErrorCode::InvalidPath,
        "staged path is not a safe inbox path",
    )
    .with_detail(json!({"path": path}))
}

/// Parses and validates the relative inbox path string.
///
/// # Errors
///
/// Returns `InvalidPath` for any shape other than
/// `.apps-inbox/<uuid-v4>/<safe-name>`.
pub fn parse_inbox_path(path: &str) -> Result<StagedRelPath, GuestError> {
    if path.len() > 512
        || path.contains('\0')
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return Err(invalid_path(path));
    }
    let mut parts = path.split('/');
    let root = parts.next();
    let uuid = parts.next();
    let name = parts.next();
    if root != Some(".apps-inbox") || parts.next().is_some() {
        return Err(invalid_path(path));
    }
    let (Some(uuid), Some(name)) = (uuid, name) else {
        return Err(invalid_path(path));
    };
    if !is_uuid_v4_lower(uuid) || !safe_single_name(name) {
        return Err(invalid_path(path));
    }
    Ok(StagedRelPath {
        uuid: uuid.to_owned(),
        name: name.to_owned(),
    })
}

/// True when `name` is a safe single path component.
#[must_use]
pub fn safe_single_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

/// Validates the staged object under `share_root` and returns its
/// canonical absolute path.
///
/// # Errors
///
/// Returns `InvalidPath` when a path component is a symlink, the object
/// type does not match `kind`, the suffix does not match, the target
/// escapes the uuid directory, or a staged `.app` contains a symlink
/// escaping the bundle; `TooLarge` when the `.app` walk exceeds the
/// entry limit.
pub fn validate_staged(
    share_root: &Path,
    rel: &StagedRelPath,
    kind: StagedKind,
) -> Result<PathBuf, GuestError> {
    let raw = format!(".apps-inbox/{}/{}", rel.uuid, rel.name);
    if !rel.name.ends_with(kind.suffix()) || rel.name.len() <= kind.suffix().len() {
        return Err(invalid_path(&raw));
    }
    let root = std::fs::canonicalize(share_root).map_err(|_| invalid_path(&raw))?;
    let root_meta = std::fs::symlink_metadata(&root).map_err(|_| invalid_path(&raw))?;
    if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
        return Err(invalid_path(&raw));
    }
    let inbox = root.join(".apps-inbox");
    let inbox_meta = std::fs::symlink_metadata(&inbox).map_err(|_| invalid_path(&raw))?;
    if !inbox_meta.is_dir() || inbox_meta.file_type().is_symlink() {
        return Err(invalid_path(&raw));
    }
    let inbox_canon = std::fs::canonicalize(&inbox).map_err(|_| invalid_path(&raw))?;
    if inbox_canon != inbox {
        return Err(invalid_path(&raw));
    }
    let dir = inbox.join(&rel.uuid);
    let dir_meta = std::fs::symlink_metadata(&dir).map_err(|_| invalid_path(&raw))?;
    if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() {
        return Err(invalid_path(&raw));
    }
    let dir_canon = std::fs::canonicalize(&dir).map_err(|_| invalid_path(&raw))?;
    if dir_canon != dir {
        return Err(invalid_path(&raw));
    }
    let target = dir.join(&rel.name);
    let meta = std::fs::symlink_metadata(&target).map_err(|_| invalid_path(&raw))?;
    if meta.file_type().is_symlink() {
        return Err(invalid_path(&raw));
    }
    if kind.is_directory() {
        if !meta.is_dir() {
            return Err(invalid_path(&raw));
        }
    } else if !meta.is_file() {
        return Err(invalid_path(&raw));
    }
    let canon = std::fs::canonicalize(&target).map_err(|_| invalid_path(&raw))?;
    if canon.parent() != Some(dir_canon.as_path()) || canon.file_name() != target.file_name() {
        return Err(invalid_path(&raw));
    }
    if kind == StagedKind::App {
        verify_app_tree_symlinks(&canon, &raw)?;
    }
    Ok(canon)
}

/// Verifies that every symlink inside a staged `.app` resolves inside
/// that same bundle.
fn verify_app_tree_symlinks(app_root: &Path, raw: &str) -> Result<(), GuestError> {
    let root = std::fs::canonicalize(app_root).map_err(|_| invalid_path(raw))?;
    let mut stack = vec![root.clone()];
    let mut visited = 0_usize;
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|_| invalid_path(raw))?;
        for entry in entries.flatten() {
            visited = visited.saturating_add(1);
            if visited > MAX_STAGED_APP_ENTRIES {
                return Err(GuestError::new(
                    ErrorCode::TooLarge,
                    "staged app bundle has too many entries",
                )
                .with_detail(json!({"limit": "entries"})));
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                return Err(invalid_path(raw));
            };
            if meta.file_type().is_symlink() {
                let Ok(link_target) = std::fs::read_link(&path) else {
                    return Err(invalid_path(raw));
                };
                if !symlink_stays_inside(&root, &path, &link_target) {
                    return Err(invalid_path(raw));
                }
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(())
}

/// Lexically resolves `link_target` relative to the symlink's parent and
/// checks containment in `root` (so even a dangling internal link is
/// accepted while any absolute or `..` escape is refused).
fn symlink_stays_inside(root: &Path, link_path: &Path, link_target: &Path) -> bool {
    if link_target.is_absolute() {
        return false;
    }
    let Some(parent) = link_path.parent() else {
        return false;
    };
    let Some(relative_parent) = parent.strip_prefix(root).ok() else {
        return false;
    };
    let mut parts: Vec<std::ffi::OsString> = relative_parent
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_os_string()),
            _ => None,
        })
        .collect();
    for component in link_target.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}
