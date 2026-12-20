//! Finder-targeted delivery for host-to-guest files payloads: when
//! Finder is the frontmost application at apply time, downloaded
//! files are copied straight into the folder of Finder's front
//! window (or the Desktop when Finder has no window) instead of
//! being published to the pasteboard as staging-dir references for
//! a follow-up Cmd+V to paste. The drop point's folder is then
//! where the files land — the pasteboard round-trip it replaces
//! could only ever paste into whatever held focus when the chord
//! fired, which is how drops onto a specific Finder window ended
//! up in the staging folder or on the desktop instead. Every
//! failure here (not Finder frontmost, folder unresolvable, copy
//! error) degrades to the pasteboard delivery, never to a lost
//! payload.

use super::*;

use std::ffi::OsStr;

/// The folder a files delivery should land in when Finder is
/// frontmost, or `None` to keep the pasteboard delivery: the
/// frontmost bundle id must name Finder ([`crate::is_finder_bundle_id`]
/// on the trait's frontmost sample), the backend must resolve a
/// folder, and the resolved path must be an existing directory —
/// a stale or scripted-wrong answer falls back like any other
/// resolution failure.
pub(super) fn finder_target_folder(pasteboard: &dyn Pasteboard) -> Option<PathBuf> {
    let bundle_id = pasteboard.frontmost_bundle_id().ok().flatten()?;
    if !crate::is_finder_bundle_id(&bundle_id) {
        return None;
    }
    let folder = pasteboard.finder_frontmost_folder().ok().flatten()?;
    folder.is_dir().then_some(folder)
}

/// The folder a launcher-sent files payload (dashboard send or file
/// picker, never a host drop: those keep the pasteboard for the
/// host's pre-click) should land in, in preference order: Finder's
/// front window folder (or the Desktop when Finder reports no
/// window) while Finder is frontmost; otherwise the user's Desktop,
/// which is where a desktop session expects dropped files. `None`
/// when neither resolves: the caller keeps the pasteboard delivery,
/// and only a failed pasteboard write falls back to the shared
/// folder (see `apply_typed_files_from_host`).
pub(super) fn delivery_target_folder(pasteboard: &dyn Pasteboard, home: &Path) -> Option<PathBuf> {
    if let Some(folder) = finder_target_folder(pasteboard) {
        return Some(folder);
    }
    let desktop = home.join("Desktop");
    desktop.is_dir().then_some(desktop)
}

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
    fn delivery_target_prefers_finder_then_desktop() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("home");
        let finder_folder = dir.path().join("finder-window");
        let desktop = home.join("Desktop");
        let fake = crate::FakePasteboard::new();
        fake.set_frontmost_bundle_id(Some(String::from("com.apple.finder")));
        fake.set_finder_folder(Some(finder_folder.clone()));

        // Finder frontmost with a resolved front window: that folder
        // wins over the Desktop.
        fs::create_dir_all(&finder_folder).expect("finder folder");
        fs::create_dir_all(&desktop).expect("desktop");
        assert_eq!(delivery_target_folder(&fake, &home), Some(finder_folder));

        // Finder not frontmost: the Desktop is the next target.
        fake.set_frontmost_bundle_id(Some(String::from("com.apple.TextEdit")));
        assert_eq!(delivery_target_folder(&fake, &home), Some(desktop.clone()));

        // No desktop session (no Desktop folder): the caller keeps the
        // pasteboard (and only a failed write falls back to the share).
        fs::remove_dir(&desktop).expect("remove desktop");
        assert_eq!(delivery_target_folder(&fake, &home), None);
    }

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
