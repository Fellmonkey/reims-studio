//! Guest drag collection: expands the drag pasteboard's paths into the flat
//! files uploaded to the portal and the logical tree the launcher rebuilds.
//!
//! A folder is walked recursively, keeping folders (empty ones too) and
//! regular files; links and special files are skipped. Each uploaded file has
//! a flat, unique portal name plus its logical `/`-separated path inside the
//! drag, so the host can recreate folders after the flat portal uploads.
//! The manifest shows that tree only when a batch carries folders (or a
//! renamed top-level file), keeping the older flat format for simple drags.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::*;

/// The most files one drag uploads (the manifest/engine bounds match).
pub(super) const MAX_UPLOADS: usize = 1024;
/// The most folders one drag creates.
const MAX_DIRS: usize = 2048;
/// The longest logical path in a manifest, in bytes.
const PATH_MAX_BYTES: usize = 1024;

/// One dragged regular file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DragUpload {
    /// Absolute source path in the guest.
    pub source: String,
    /// Byte length.
    pub size: u64,
    /// Basename shown in the overlay.
    pub display: String,
    /// Flat portal upload name.
    pub upload_name: String,
    /// Logical `/`-separated path inside the staged drag.
    pub logical: String,
}

/// A whole drag batch after folder expansion.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct DragBatch {
    /// Top-level files and folders in pasteboard order.
    pub items: Vec<String>,
    /// Every folder path, top-level folders included.
    pub dirs: Vec<String>,
    /// Regular files to upload.
    pub files: Vec<DragUpload>,
    /// Files/folders refused before upload: `(name, bytes, reason)`.
    pub rejected: Vec<(String, u64, &'static str)>,
    /// Files and folders together exceeded a bound; the batch is refused.
    pub overflow: bool,
    /// Files and folders total bytes.
    pub total_bytes: u64,
    /// First non-echo basename, for overlays and tests.
    pub first_name: String,
    /// Every top-level path was our own staged payload (nothing to upload).
    pub all_echo: bool,
    /// Stable signature parts for change detection.
    pub sig_parts: Vec<String>,
    /// Whether the extended manifest tree is needed.
    pub extended: bool,
}

impl DragBatch {
    fn reject(&mut self, name: impl Into<String>, bytes: u64, tag: &'static str) {
        self.rejected.push((name.into(), bytes, tag));
    }
}

fn mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_secs())
}

/// Collects the pasteboard's paths for one drag, walking folders recursively.
pub(super) fn collect(paths: &[String], home: &Path) -> DragBatch {
    let mut batch = DragBatch {
        all_echo: true,
        ..DragBatch::default()
    };
    let mut used_top: Vec<String> = Vec::new();
    let mut used_upload: Vec<String> = Vec::new();
    for path_text in paths {
        if path_text.is_empty() {
            continue;
        }
        if is_reims_staged_path(home, path_text) {
            continue;
        }
        let base = path_basename(path_text).to_owned();
        batch.all_echo = false;
        if batch.first_name.is_empty() {
            batch.first_name.clone_from(&base);
        }
        let meta = match fs::metadata(path_text) {
            Ok(meta) => meta,
            Err(_) => {
                batch.sig_parts.push(format!("{path_text}|missing"));
                batch.reject(base, 0, "missing");
                continue;
            }
        };
        if meta.is_file() {
            let size = meta.len();
            let mtime = mtime_secs(&meta);
            batch.sig_parts.push(format!("{path_text}|{size}|{mtime}"));
            batch.total_bytes = batch.total_bytes.saturating_add(size);
            if batch.items.len() >= GUEST_FILES_MAX_COUNT {
                batch.overflow = true;
                return batch;
            }
            if !guest_clip_name_ok(&base) {
                batch.reject(base, size, "bad-name");
                continue;
            }
            let logical = unique_macos_name(&base, &mut used_top);
            if !guest_clip_name_ok(&logical) {
                used_top.pop();
                batch.reject(base, size, "bad-name");
                continue;
            }
            let upload_name = unique_macos_name(&base, &mut used_upload);
            if upload_name.len() > 255 || !guest_clip_name_ok(&upload_name) {
                used_upload.pop();
                used_top.pop();
                batch.reject(base, size, "bad-name");
                continue;
            }
            if upload_name != logical {
                batch.extended = true;
            }
            batch.items.push(logical.clone());
            batch.files.push(DragUpload {
                source: path_text.clone(),
                size,
                display: base,
                upload_name,
                logical,
            });
        } else if meta.is_dir() {
            batch.extended = true;
            batch.sig_parts.push(format!("{path_text}|dir"));
            if batch.items.len() >= GUEST_FILES_MAX_COUNT {
                batch.overflow = true;
                return batch;
            }
            if !guest_clip_name_ok(&base) {
                batch.reject(base, 0, "bad-name");
                continue;
            }
            let root = unique_macos_name(&base, &mut used_top);
            if !guest_clip_name_ok(&root) {
                used_top.pop();
                batch.reject(base, 0, "bad-name");
                continue;
            }
            batch.items.push(root.clone());
            batch.dirs.push(root.clone());
            if !collect_folder(
                &PathBuf::from(path_text),
                &root,
                &mut batch,
                &mut used_upload,
            ) {
                return batch;
            }
        } else {
            batch.sig_parts.push(format!("{path_text}|missing"));
            batch.reject(base, 0, "missing");
        }
    }
    batch
}

/// Walks one top-level folder into `batch`; false when a bound overflowed.
fn collect_folder(
    root: &Path,
    logical_root: &str,
    batch: &mut DragBatch,
    used_upload: &mut Vec<String>,
) -> bool {
    let mut stack = vec![(root.to_path_buf(), logical_root.to_owned())];
    while let Some((dir, logical)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                batch.reject(format!("{logical}/?"), 0, "bad-name");
                continue;
            };
            if meta.file_type().is_symlink() {
                batch.reject(format!("{logical}/{name}"), 0, "is-link");
                continue;
            }
            if !guest_clip_name_ok(&name) {
                batch.reject(format!("{logical}/{name}"), 0, "bad-name");
                continue;
            }
            let child = format!("{logical}/{name}");
            if child.len() > PATH_MAX_BYTES {
                batch.reject(child, 0, "bad-name");
                continue;
            }
            let source = entry.path().to_string_lossy().into_owned();
            if meta.is_dir() {
                if batch.dirs.len() >= MAX_DIRS {
                    batch.overflow = true;
                    return false;
                }
                batch.sig_parts.push(format!("{source}|dir"));
                batch.dirs.push(child.clone());
                stack.push((entry.path(), child));
            } else if meta.is_file() {
                let size = meta.len();
                let mtime = mtime_secs(&meta);
                batch.sig_parts.push(format!("{source}|{size}|{mtime}"));
                batch.total_bytes = batch.total_bytes.saturating_add(size);
                if batch.files.len() >= MAX_UPLOADS {
                    batch.overflow = true;
                    return false;
                }
                let upload_name = unique_macos_name(&name, used_upload);
                if upload_name.len() > 255 || !guest_clip_name_ok(&upload_name) {
                    used_upload.pop();
                    batch.reject(format!("{logical}/{name}"), size, "bad-name");
                    continue;
                }
                batch.files.push(DragUpload {
                    source,
                    size,
                    display: name,
                    upload_name,
                    logical: child,
                });
            }
        }
    }
    true
}

/// Renders the portal manifest for `batch_id`: the flat format for plain
/// files, or the extended tree format for folders and renamed paths.
pub(super) fn render_manifest(batch_id: u64, batch: &DragBatch) -> String {
    let mut out = format!("id={batch_id}\n");
    if batch.extended {
        out.push_str("extended=1\n");
        for item in &batch.items {
            out.push_str(&format!("item={item}\n"));
        }
        for dir in &batch.dirs {
            out.push_str(&format!("dir={dir}\n"));
        }
        for file in &batch.files {
            out.push_str(&format!(
                "name={}\nsize={}\npath={}\n",
                file.upload_name, file.size, file.logical
            ));
        }
    } else {
        for file in &batch.files {
            out.push_str(&format!("name={}\nsize={}\n", file.upload_name, file.size));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("guest-drag-files-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp");
        dir
    }

    #[test]
    fn flat_files_keep_the_old_manifest() {
        let dir = temp("flat");
        let file = dir.join("note.txt");
        fs::write(&file, b"hello").expect("file");
        let batch = collect(&[file.to_string_lossy().into_owned()], &dir);
        assert!(!batch.extended, "plain files use the flat manifest");
        assert_eq!(batch.items, vec!["note.txt"]);
        assert_eq!(render_manifest(3, &batch), "id=3\nname=note.txt\nsize=5\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_collects_its_tree_empty_folders_and_renders_paths() {
        let dir = temp("tree");
        let folder = dir.join("Folder");
        fs::create_dir_all(folder.join("empty")).expect("empty");
        fs::create_dir_all(folder.join("sub")).expect("sub");
        fs::write(folder.join("a.txt"), b"one").expect("a");
        fs::write(folder.join("sub/b.txt"), b"two").expect("b");
        let top = dir.join("top.txt");
        fs::write(&top, b"top").expect("top");
        let paths = vec![
            folder.to_string_lossy().into_owned(),
            top.to_string_lossy().into_owned(),
        ];
        let batch = collect(&paths, &dir);
        assert!(batch.extended);
        assert_eq!(batch.items, vec!["Folder", "top.txt"]);
        assert_eq!(batch.dirs, vec!["Folder", "Folder/empty", "Folder/sub"]);
        assert_eq!(batch.files.len(), 3);
        let manifest = render_manifest(9, &batch);
        assert!(manifest.starts_with("id=9\nextended=1\n"));
        assert!(manifest.contains("item=Folder\nitem=top.txt\n"));
        assert!(manifest.contains("dir=Folder\ndir=Folder/empty\ndir=Folder/sub\n"));
        assert!(manifest.contains("path=Folder/a.txt\n"));
        assert!(manifest.contains("path=Folder/sub/b.txt\n"));
        assert!(manifest.contains("path=top.txt\n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_a_folder_are_left_out() {
        let dir = temp("links");
        let folder = dir.join("Folder");
        fs::create_dir_all(&folder).expect("folder");
        let inner = folder.join("inside.txt");
        fs::write(&inner, b"x").expect("file");
        let outside = dir.join("outside.txt");
        fs::write(&outside, b"y").expect("outside");
        std::os::unix::fs::symlink(&outside, folder.join("link.txt")).expect("link");
        let batch = collect(&[folder.to_string_lossy().into_owned()], &dir);
        assert_eq!(batch.files.len(), 1);
        assert_eq!(batch.files[0].logical, "Folder/inside.txt");
        assert!(batch.rejected.iter().any(|(_, _, tag)| *tag == "is-link"));
        let _ = fs::remove_dir_all(&dir);
    }
}
