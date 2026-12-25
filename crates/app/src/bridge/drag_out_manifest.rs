//! The guest drag manifest the launcher's drag-ingress watcher parses.
//!
//! The guest agent uploads `reims-drag-manifest.txt` into a portal staging
//! directory before the dragged files. The simple format is `id=<batch>` then
//! `name=<portal upload name>` / `size=<bytes>` pairs for flat files. A drag
//! that carries folders also writes `extended=1`, `item=<top-level name>`,
//! `dir=<relative folder path>` and a `path=<relative file path>` after each
//! file's size, so the watcher can rebuild the tree and ask the engine to
//! drag the top-level items (folders included). Every relative path uses `/`
//! and every segment follows the clipboard-name policy, so nothing in a
//! manifest can leave the staging directory.

use std::collections::HashSet;

/// The most top-level items one drag may list.
pub(super) const ITEMS_MAX: usize = 64;
/// The most files one drag may upload.
pub(super) const FILES_MAX: usize = 1024;
/// The most folders one drag may create.
pub(super) const DIRS_MAX: usize = 2048;
/// The most bytes the manifest's files may declare together: 16 GiB.
pub(super) const BYTES_MAX: u64 = 16 << 30;
/// The longest relative path a manifest may name, in bytes.
const PATH_BYTES_MAX: usize = 1024;

/// One uploaded file the manifest names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ManifestFile {
    /// Flat name the portal stores the bytes under.
    pub(super) upload_name: String,
    /// File size in bytes.
    pub(super) size: u64,
    /// Relative path inside the staged drag, `/` separated.
    pub(super) logical: String,
}

/// A parsed drag manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Manifest {
    /// The guest batch number; also the portal upload id.
    pub(super) batch: u64,
    /// Top-level names (files and folders) the engine drags, in order.
    pub(super) items: Vec<String>,
    /// Every folder path inside the staged drag, top-level folders included.
    pub(super) dirs: Vec<String>,
    /// Every uploaded file, mapped to its logical path.
    pub(super) files: Vec<ManifestFile>,
}

struct CurrentFile {
    name: String,
    size: Option<u64>,
    path: Option<String>,
}

impl CurrentFile {
    fn finish(self, files: &mut Vec<ManifestFile>, extended: bool) -> Option<()> {
        let size = self.size?;
        let logical = if extended {
            self.path?
        } else {
            self.name.clone()
        };
        files.push(ManifestFile {
            upload_name: self.name,
            size,
            logical,
        });
        Some(())
    }
}

/// Parses and validates one manifest body; `None` for anything malformed or
/// outside the policy bounds.
pub(super) fn parse(text: &str) -> Option<Manifest> {
    let mut batch: Option<u64> = None;
    let mut extended: Option<bool> = None;
    let mut items: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<ManifestFile> = Vec::new();
    let mut current: Option<CurrentFile> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("id=") {
            if batch.is_some() {
                return None;
            }
            let id = value.parse().ok()?;
            if id == 0 {
                return None;
            }
            batch = Some(id);
        } else if let Some(value) = line.strip_prefix("extended=") {
            if extended.is_some() || current.is_some() || items.len() + dirs.len() + files.len() > 0
            {
                return None;
            }
            if value != "1" {
                return None;
            }
            extended = Some(true);
        } else if let Some(value) = line.strip_prefix("item=") {
            extended?;
            if items.len() >= ITEMS_MAX || !reims_guest_bridge::is_valid_clipboard_name(value) {
                return None;
            }
            items.push(value.to_owned());
        } else if let Some(value) = line.strip_prefix("dir=") {
            extended?;
            if dirs.len() >= DIRS_MAX || !valid_relative(value) {
                return None;
            }
            dirs.push(value.to_owned());
        } else if let Some(value) = line.strip_prefix("name=") {
            if let Some(previous) = current.take() {
                previous.finish(&mut files, extended.unwrap_or(false))?;
            }
            if files.len() >= FILES_MAX || !reims_guest_bridge::is_valid_clipboard_name(value) {
                return None;
            }
            current = Some(CurrentFile {
                name: value.to_owned(),
                size: None,
                path: None,
            });
        } else if let Some(value) = line.strip_prefix("size=") {
            let file = current.as_mut()?;
            if file.size.is_some() {
                return None;
            }
            file.size = Some(value.parse().ok()?);
        } else {
            let value = line.strip_prefix("path=")?;
            extended?;
            let file = current.as_mut()?;
            if file.path.is_some() || !valid_relative(value) {
                return None;
            }
            file.path = Some(value.to_owned());
        }
    }
    if let Some(last) = current.take() {
        last.finish(&mut files, extended.unwrap_or(false))?;
    }
    let batch = batch?;
    let mut items = if extended.unwrap_or(false) {
        items
    } else {
        files
            .iter()
            .map(|file| file.logical.clone())
            .collect::<Vec<_>>()
    };
    if items.is_empty() || items.len() > ITEMS_MAX || files.is_empty() && dirs.is_empty() {
        return None;
    }
    validate_structure(&items, &dirs, &files)?;
    // Keep top-level order stable, dropping nothing; validate_structure
    // already proved every item is unique.
    items.shrink_to_fit();
    Some(Manifest {
        batch,
        items,
        dirs,
        files,
    })
}

/// Checks the manifest's tree: unique safe names, every path rooted at a
/// listed top-level item, and no path both a folder and a file.
fn validate_structure(items: &[String], dirs: &[String], files: &[ManifestFile]) -> Option<()> {
    let mut item_set: HashSet<&str> = HashSet::new();
    for item in items {
        if !item_set.insert(item.as_str()) {
            return None;
        }
    }
    let mut dir_set: HashSet<&str> = HashSet::new();
    for dir in dirs {
        if !dir_set.insert(dir.as_str()) {
            return None;
        }
        let top = dir.split('/').next()?;
        if !item_set.contains(top) {
            return None;
        }
    }
    let mut file_set: HashSet<&str> = HashSet::new();
    let mut upload_set: HashSet<&str> = HashSet::new();
    let mut total = 0u64;
    for file in files {
        if !file_set.insert(file.logical.as_str()) || !upload_set.insert(file.upload_name.as_str())
        {
            return None;
        }
        if dir_set.contains(file.logical.as_str()) {
            return None;
        }
        let top = file.logical.split('/').next()?;
        if !item_set.contains(top) {
            return None;
        }
        total = total.checked_add(file.size)?;
        if total > BYTES_MAX {
            return None;
        }
    }
    for item in items {
        if !dir_set.contains(item.as_str()) && !file_set.contains(item.as_str()) {
            return None;
        }
    }
    Some(())
}

/// Whether `value` is a plain `/`-separated relative path of safe segments.
fn valid_relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= PATH_BYTES_MAX
        && value
            .split('/')
            .all(reims_guest_bridge::is_valid_clipboard_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flat_format_round_trips() {
        let manifest =
            parse("id=7\nname=a.txt\nsize=3\nname=b.mp4\nsize=13515053\n").expect("manifest");
        assert_eq!(manifest.batch, 7);
        assert_eq!(manifest.items, vec!["a.txt", "b.mp4"]);
        assert!(manifest.dirs.is_empty());
        assert_eq!(
            manifest.files,
            vec![
                ManifestFile {
                    upload_name: "a.txt".to_owned(),
                    size: 3,
                    logical: "a.txt".to_owned(),
                },
                ManifestFile {
                    upload_name: "b.mp4".to_owned(),
                    size: 13515053,
                    logical: "b.mp4".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn an_extended_format_keeps_folders_and_paths() {
        let text = "id=9\nextended=1\nitem=Folder\nitem=top.txt\ndir=Folder\ndir=Folder/empty\nname=u1\nsize=3\npath=Folder/a.txt\nname=u2\nsize=4\npath=Folder/sub/b.txt\nname=u3\nsize=1\npath=top.txt\n";
        let manifest = parse(text).expect("extended manifest");
        assert_eq!(manifest.batch, 9);
        assert_eq!(manifest.items, vec!["Folder", "top.txt"]);
        assert_eq!(manifest.dirs, vec!["Folder", "Folder/empty"]);
        assert_eq!(manifest.files.len(), 3);
        assert_eq!(manifest.files[0].logical, "Folder/a.txt");
        assert_eq!(manifest.files[2].logical, "top.txt");
    }

    #[test]
    fn malformed_or_unsafe_manifests_are_refused() {
        for bad in [
            "",
            "id=0\nname=a.txt\nsize=1\n",
            "id=1\nname=a.txt\n",
            "id=1\nname=../evil\nsize=1\n",
            "id=1\nname=a.txt\nsize=x\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=../escape\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=Folder/../escape\n",
            "id=1\nextended=1\nitem=Folder\ndir=Other\nname=u\nsize=1\npath=Folder/a\n",
            "id=1\nextended=1\nitem=A\nitem=A\ndir=A\n",
            "id=1\nextended=1\nitem=A\ndir=A\nname=u\nsize=1\npath=A\n",
            "id=1\nname=a.txt\nsize=1\nname=a.txt\nsize=1\n",
        ] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }
}
