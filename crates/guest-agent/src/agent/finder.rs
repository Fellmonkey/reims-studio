//! Folder-delivery helpers for host-to-guest files payloads: moving a
//! downloaded batch into a folder with Finder-style collision names,
//! and resolving the mounted share. The Finder front-window delivery
//! is gone: a clipboard copy only ever puts file URLs on the pasteboard
//! (the user pastes where they want), and a host drop keeps the
//! pasteboard for the host's pre-click + paste chord. The share stays
//! the last resort when the guest has no usable pasteboard at all, so a
//! launcher send still reaches the host instead of being lost.

use super::*;

use std::ffi::OsStr;

/// The mounted shared folder (`~/ReimsShare`), when it exists: the
/// last-resort delivery for a guest with no usable pasteboard
/// (no desktop session), so a launcher send still reaches the host.
pub(super) fn share_folder(home: &Path) -> Option<PathBuf> {
    let share = home.join("ReimsShare");
    share.is_dir().then_some(share)
}

/// Moves every downloaded staging file into `folder`, Finder-style:
/// each file copies beside its destination as `<dest>.part`, is
/// size-verified, renames into place under a collision-free name
/// (`name copy.ext`, `name copy 2.ext`, … — the names a Finder
/// paste of the same file would produce), and only once the whole
/// batch landed are the staging originals removed. Any failure
/// rolls back the destinations already delivered and returns
/// `false`, leaving the staging files intact for the caller's
/// pasteboard fallback.
pub(super) fn deliver_files_to_folder(paths: &[PathBuf], folder: &Path) -> bool {
    fn rollback(delivered: &[PathBuf], part: Option<&Path>) {
        if let Some(part) = part {
            let _ = fs::remove_file(part);
        }
        for dest in delivered {
            let _ = fs::remove_file(dest);
        }
    }

    let mut delivered: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for src in paths {
        let Some(file_name) = src.file_name() else {
            rollback(&delivered, None);
            return false;
        };
        let dest = unique_destination(folder, file_name);
        let mut part_os = dest.as_os_str().to_owned();
        part_os.push(".part");
        let part = PathBuf::from(part_os);
        let _ = fs::remove_file(&part);
        let expected = fs::metadata(src).map(|meta| meta.len()).ok();
        let copied = matches!(fs::copy(src, &part), Ok(copied) if Some(copied) == expected)
            && fs::rename(&part, &dest).is_ok();
        if !copied {
            rollback(&delivered, Some(&part));
            return false;
        }
        delivered.push(dest);
    }
    // Whole batch landed: the staging originals go away (best
    // effort — a leftover is pruned with the old staging dirs like
    // any other past payload).
    for src in paths {
        let _ = fs::remove_file(src);
    }
    true
}

/// The first free destination for `file_name` inside `folder`:
/// the name itself, then Finder-paste-style ` copy` suffixes (the
/// shared `macos_copy_name` scheme — only the occupancy source
/// differs from the in-memory guest-upload naming: `symlink_metadata`
/// on disk, so even a dangling symlink counts as taken instead of
/// being replaced by the rename).
fn unique_destination(folder: &Path, file_name: &OsStr) -> PathBuf {
    let occupied = |path: &Path| fs::symlink_metadata(path).is_ok();
    let base = file_name.to_string_lossy();
    for counter in 0..10_000u32 {
        let candidate = folder.join(macos_copy_name(&base, counter));
        if !occupied(&candidate) {
            return candidate;
        }
    }
    folder.join(file_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_moves_files_with_finder_collision_names() {
        let dir = tempfile::tempdir().expect("temp dir");
        let staging = dir.path().join("stage");
        let folder = dir.path().join("target");
        fs::create_dir_all(&staging).expect("staging dir");
        fs::create_dir_all(&folder).expect("target dir");
        // A pre-existing same-named file forces the ` copy` name,
        // and its bytes must survive untouched.
        fs::write(folder.join("report.docx"), b"already here").expect("existing");
        let src = staging.join("report.docx");
        fs::write(&src, b"docx-bytes").expect("staged");

        assert!(deliver_files_to_folder(std::slice::from_ref(&src), &folder));
        assert_eq!(
            fs::read(folder.join("report.docx")).expect("existing kept"),
            b"already here"
        );
        assert_eq!(
            fs::read(folder.join("report copy.docx")).expect("delivered"),
            b"docx-bytes"
        );
        assert!(!src.exists(), "staging original moved away");
    }

    #[test]
    fn delivery_rolls_back_on_a_missing_source() {
        let dir = tempfile::tempdir().expect("temp dir");
        let staging = dir.path().join("stage");
        let folder = dir.path().join("target");
        fs::create_dir_all(&staging).expect("staging dir");
        fs::create_dir_all(&folder).expect("target dir");
        let good = staging.join("good.txt");
        fs::write(&good, b"good").expect("staged good");
        let missing = staging.join("missing.txt");

        assert!(!deliver_files_to_folder(&[good.clone(), missing], &folder));
        assert_eq!(
            fs::read_dir(&folder).expect("target").count(),
            0,
            "the good file's delivery was rolled back, no .part left"
        );
        assert!(good.exists(), "staging original intact for the fallback");
    }
}
