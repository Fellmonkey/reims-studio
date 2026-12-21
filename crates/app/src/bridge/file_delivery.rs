//! Direct destinations for guest-to-host files: the frontmost Explorer
//! folder, the Desktop, or the share's `incoming` as the explicit
//! fallback, with Finder-style collision names and a rollback that never
//! loses a staged payload.
//!
//! The clipboard longpoll downloads a guest files payload into
//! `clipboard-guest/<id>/` first; this module then decides whether it can
//! hand the files to a real folder instead of parking them on the OS
//! clipboard. A folder delivery is a move: every file copies beside its
//! destination as `<dest>.part`, is size-verified, renames into place under
//! a collision-free name, and only a fully delivered batch removes the
//! staging originals. Any failure rolls back and reports `false`, leaving
//! the staging files intact for the clipboard path.

use std::io::Read;
use std::path::{Path, PathBuf};

use reims_platform::FrontmostExplorer;

/// The chosen direct destination for a guest files payload, plus whether
/// the frontmost-Explorer hint was ambiguous. `ambiguous` means an
/// Explorer window was frontmost but its active tab could not be named,
/// so `folder` is the Desktop fallback and the user is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FilesDeliveryTarget {
    /// Folder the payload is delivered into.
    pub(crate) folder: PathBuf,
    /// Whether the Explorer hint was ambiguous (warn the user).
    pub(crate) ambiguous: bool,
}

/// The folder a guest files payload is delivered into directly: the
/// frontmost Explorer folder when it still resolves to a directory, else
/// the Desktop when it exists, else `incoming` (the share's explicit
/// fallback folder, created on delivery). Pure so the preference order is
/// testable without a live shell. The ambiguous flag is carried through
/// but never changes the choice: an unresolvable tab still prefers the
/// Desktop over guessing one.
pub(crate) fn files_delivery_target(
    frontmost: FrontmostExplorer,
    desktop: Option<PathBuf>,
    incoming: &Path,
) -> FilesDeliveryTarget {
    let desktop = desktop.filter(|path| path.is_dir());
    let fallback = |ambiguous| FilesDeliveryTarget {
        folder: desktop.clone().unwrap_or_else(|| incoming.to_path_buf()),
        ambiguous,
    };
    match frontmost {
        FrontmostExplorer::Folder(path) if path.is_dir() => FilesDeliveryTarget {
            folder: path,
            ambiguous: false,
        },
        // A tab closed between the shell query and the delivery: the stale
        // hint falls back silently, exactly like no Explorer at all.
        FrontmostExplorer::Folder(_) | FrontmostExplorer::NoExplorer => fallback(false),
        FrontmostExplorer::Ambiguous => fallback(true),
    }
}

/// The live direct destination for one guest files payload under the
/// portable root `root`: the frontmost Explorer window's folder, else the
/// Desktop, else `<root>/share/incoming`. The Desktop fallback is flagged
/// when the active Explorer tab could not be determined. Blocking (the
/// shell probes are); call on a worker.
pub(crate) fn host_files_delivery_target(root: &Path) -> FilesDeliveryTarget {
    files_delivery_target(
        reims_platform::frontmost_explorer(),
        reims_platform::desktop_folder(),
        &root.join("share").join("incoming"),
    )
}

/// Moves every staged file in `paths` into `folder`, Finder-style: each
/// file copies beside its destination as `<dest>.part`, is size-verified,
/// renames into place under a collision-free name (`name copy.ext`,
/// `name copy 2.ext`, …), and only once the whole batch landed are the
/// staging originals removed. The folder is created when missing (the
/// `incoming` fallback may not exist yet). Returns the destinations that
/// landed, or `None` after rolling back every destination this batch
/// created, leaving the staging files intact for the clipboard fallback.
///
/// Collision handling is content-aware, because a guest-side copy is
/// routinely repeated (the same Finder selection copied again): a
/// candidate that already exists with byte-identical content is reused
/// as the destination instead of minting a `copy` duplicate per copy,
/// while a same-named candidate with different content is skipped for
/// the next collision name — an existing file is never overwritten and
/// a file is never copied onto itself. A reused destination is not
/// owned by the batch, so rollback never deletes it.
pub(crate) fn deliver_files_to_folder(paths: &[PathBuf], folder: &Path) -> Option<Vec<PathBuf>> {
    fn rollback(created: &[PathBuf], part: Option<&Path>) {
        if let Some(part) = part {
            let _ = std::fs::remove_file(part);
        }
        for dest in created {
            let _ = std::fs::remove_file(dest);
        }
    }

    if paths.is_empty() || std::fs::create_dir_all(folder).is_err() {
        return None;
    }
    let mut delivered: Vec<PathBuf> = Vec::with_capacity(paths.len());
    // Destinations this batch actually created; rollback owns only these.
    let mut created: Vec<PathBuf> = Vec::new();
    for src in paths {
        let Some(file_name) = src.file_name() else {
            rollback(&created, None);
            return None;
        };
        // Walk the collision names (`name`, `name copy`, `name copy 2`,
        // …): a free slot is copied into, a slot holding byte-identical
        // content is reused as-is, and a slot with different content is
        // skipped. Occupancy is `symlink_metadata`, so even a dangling
        // symlink counts as taken instead of being replaced by the rename.
        let base = file_name.to_string_lossy();
        let mut chosen: Option<(PathBuf, bool)> = None;
        for counter in 0..10_000u32 {
            let candidate = folder.join(super::drop_files::macos_copy_name(&base, counter));
            if std::fs::symlink_metadata(&candidate).is_err() {
                chosen = Some((candidate, false));
                break;
            }
            if same_content(src, &candidate) {
                chosen = Some((candidate, true));
                break;
            }
        }
        let Some((dest, reuse)) = chosen else {
            rollback(&created, None);
            return None;
        };
        if reuse {
            delivered.push(dest);
            continue;
        }
        let mut part_os = dest.as_os_str().to_owned();
        part_os.push(".part");
        let part = PathBuf::from(part_os);
        let _ = std::fs::remove_file(&part);
        let expected = std::fs::metadata(src).map(|meta| meta.len()).ok();
        let copied = matches!(std::fs::copy(src, &part), Ok(copied) if Some(copied) == expected)
            && std::fs::rename(&part, &dest).is_ok();
        if !copied {
            rollback(&created, Some(&part));
            return None;
        }
        created.push(dest.clone());
        delivered.push(dest);
    }
    // Whole batch landed: the staging originals go away (best effort — a
    // leftover is pruned with the old payload dirs like any other),
    // except a staged file that IS its destination (reuse in place when
    // the delivery folder resolves to the staging dir itself).
    for (src, dest) in paths.iter().zip(&delivered) {
        if src != dest {
            let _ = std::fs::remove_file(src);
        }
    }
    Some(delivered)
}

/// Whether two regular files hold identical bytes, compared by size
/// first and then streamed in chunks (a payload can be hundreds of
/// MiB; it is never loaded whole for a collision check). Any doubt —
/// a missing or unreadable file, a non-regular entry, a diverging
/// read — answers `false`, which only costs a collision name, never a
/// wrong reuse.
fn same_content(left: &Path, right: &Path) -> bool {
    let (Ok(left_meta), Ok(right_meta)) = (std::fs::metadata(left), std::fs::metadata(right))
    else {
        return false;
    };
    if !left_meta.is_file() || !right_meta.is_file() || left_meta.len() != right_meta.len() {
        return false;
    }
    let (Ok(mut left_file), Ok(mut right_file)) =
        (std::fs::File::open(left), std::fs::File::open(right))
    else {
        return false;
    };
    let mut left_buf = [0_u8; 64 * 1024];
    let mut right_buf = [0_u8; 64 * 1024];
    loop {
        let (Ok(left_n), Ok(right_n)) = (
            left_file.read(&mut left_buf),
            right_file.read(&mut right_buf),
        ) else {
            return false;
        };
        if left_n != right_n || left_buf[..left_n] != right_buf[..right_n] {
            return false;
        }
        if left_n == 0 {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FilesDeliveryTarget, deliver_files_to_folder, files_delivery_target};
    use reims_platform::FrontmostExplorer;

    /// Expected target value, spelled once per assertion.
    fn at(folder: std::path::PathBuf, ambiguous: bool) -> FilesDeliveryTarget {
        FilesDeliveryTarget { folder, ambiguous }
    }

    #[test]
    fn target_prefers_frontmost_then_desktop_then_incoming() {
        let directory = tempfile::tempdir().expect("temp dir");
        let frontmost = directory.path().join("frontmost");
        let desktop = directory.path().join("Desktop");
        let incoming = directory.path().join("share/incoming");

        // Nothing exists and no Explorer is frontmost: the incoming
        // fallback is still a target, with nothing to warn about.
        assert_eq!(
            files_delivery_target(FrontmostExplorer::NoExplorer, None, &incoming),
            at(incoming.clone(), false)
        );

        std::fs::create_dir_all(&desktop).expect("desktop");
        // No Explorer frontmost: the Desktop is the expected, silent
        // destination.
        assert_eq!(
            files_delivery_target(
                FrontmostExplorer::NoExplorer,
                Some(desktop.clone()),
                &incoming
            ),
            at(desktop.clone(), false)
        );
        // Ambiguous tab: still the Desktop, but flagged so the user is
        // told the tab could not be identified.
        assert_eq!(
            files_delivery_target(
                FrontmostExplorer::Ambiguous,
                Some(desktop.clone()),
                &incoming
            ),
            at(desktop.clone(), true)
        );
        // Ambiguous without an existing Desktop: incoming, still flagged.
        assert_eq!(
            files_delivery_target(FrontmostExplorer::Ambiguous, None, &incoming),
            at(incoming.clone(), true)
        );

        std::fs::create_dir_all(&frontmost).expect("frontmost");
        assert_eq!(
            files_delivery_target(
                FrontmostExplorer::Folder(frontmost.clone()),
                Some(desktop.clone()),
                &incoming
            ),
            at(frontmost, false),
            "the frontmost Explorer folder wins and never warns"
        );
        // A tab closed between the shell query and the delivery: the
        // stale path falls back to the Desktop silently.
        let stale = directory.path().join("closed");
        assert_eq!(
            files_delivery_target(
                FrontmostExplorer::Folder(stale),
                Some(desktop.clone()),
                &incoming
            ),
            at(desktop, false)
        );
        // No probes at all (headless shell): incoming.
        assert_eq!(
            files_delivery_target(FrontmostExplorer::NoExplorer, None, &incoming),
            at(incoming, false)
        );
    }

    #[test]
    fn delivery_moves_files_with_collision_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        let folder = directory.path().join("target");
        std::fs::create_dir_all(&staging).expect("staging");
        std::fs::create_dir_all(&folder).expect("target");
        // A pre-existing same-named file forces the ` copy` name, and its
        // bytes must survive untouched.
        std::fs::write(folder.join("report.docx"), b"already here").expect("existing");
        let src = staging.join("report.docx");
        std::fs::write(&src, b"docx-bytes").expect("staged");

        let delivered =
            deliver_files_to_folder(std::slice::from_ref(&src), &folder).expect("delivered");
        // The caller seeds the host clipboard with exactly what landed,
        // so the collision name is part of the contract.
        assert_eq!(delivered, vec![folder.join("report copy.docx")]);
        assert_eq!(
            std::fs::read(folder.join("report.docx")).expect("existing kept"),
            b"already here"
        );
        assert_eq!(
            std::fs::read(folder.join("report copy.docx")).expect("delivered"),
            b"docx-bytes"
        );
        assert!(!src.exists(), "staging original moved away");
    }

    #[test]
    fn delivery_creates_a_missing_incoming_folder() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        std::fs::create_dir_all(&staging).expect("staging");
        let src = staging.join("a.txt");
        std::fs::write(&src, b"a").expect("staged");
        let incoming = directory.path().join("share/incoming");

        let delivered = deliver_files_to_folder(std::slice::from_ref(&src), &incoming)
            .expect("delivered into the created incoming folder");
        assert_eq!(delivered, vec![incoming.join("a.txt")]);
        assert_eq!(
            std::fs::read(incoming.join("a.txt")).expect("delivered"),
            b"a"
        );
    }

    /// Re-delivering a file whose destination already holds identical
    /// bytes must reuse that destination instead of minting a
    /// `name copy.ext` duplicate on every guest copy (live: repeated
    /// copies of one guest video filled the Desktop with
    /// `….mp4`, `… copy.mp4`, `… copy 2.mp4`).
    #[test]
    fn delivery_reuses_an_existing_identical_destination() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        let folder = directory.path().join("Desktop");
        std::fs::create_dir_all(&staging).expect("staging");
        std::fs::create_dir_all(&folder).expect("folder");
        let existing = folder.join("report.docx");
        std::fs::write(&existing, b"same bytes").expect("existing");
        let src = staging.join("report.docx");
        std::fs::write(&src, b"same bytes").expect("staged");

        let delivered =
            deliver_files_to_folder(std::slice::from_ref(&src), &folder).expect("delivered");
        assert_eq!(
            delivered,
            vec![existing.clone()],
            "the identical file is reused"
        );
        assert_eq!(
            std::fs::read(&existing).expect("existing kept"),
            b"same bytes"
        );
        assert!(
            !folder.join("report copy.docx").exists(),
            "no duplicate is minted for identical content"
        );
        assert!(!src.exists(), "staging original consumed by the reuse");
    }

    /// A second guest file with the same name but different bytes (the
    /// GUID-named screenshot case) must land beside the first under a
    /// collision name, never over it — even when both files have the
    /// same size, so the decision is by content, not length.
    #[test]
    fn delivery_keeps_both_files_when_a_second_same_named_file_differs() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        let folder = directory.path().join("Desktop");
        std::fs::create_dir_all(&staging).expect("staging");
        std::fs::create_dir_all(&folder).expect("folder");
        let existing = folder.join("89199EAA-358B-4B2D-9193-7AED2A20D520_.png");
        std::fs::write(&existing, b"first!").expect("existing");
        let src = staging.join("89199EAA-358B-4B2D-9193-7AED2A20D520_.png");
        std::fs::write(&src, b"second").expect("staged");

        let delivered =
            deliver_files_to_folder(std::slice::from_ref(&src), &folder).expect("delivered");
        let copy = folder.join("89199EAA-358B-4B2D-9193-7AED2A20D520_ copy.png");
        assert_eq!(delivered, vec![copy.clone()]);
        assert_eq!(
            std::fs::read(&existing).expect("first kept"),
            b"first!",
            "the earlier file is never overwritten"
        );
        assert_eq!(std::fs::read(&copy).expect("second delivered"), b"second");
        assert!(!src.exists(), "staging original moved away");
    }

    /// A reused pre-existing destination is not owned by the batch: when
    /// a later file in the same payload fails, rollback removes only
    /// files this delivery created and leaves the reused file and the
    /// staging originals intact for the clipboard fallback.
    #[test]
    fn delivery_rollback_never_deletes_a_reused_destination() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        let folder = directory.path().join("target");
        std::fs::create_dir_all(&staging).expect("staging");
        std::fs::create_dir_all(&folder).expect("target");
        let existing = folder.join("a.txt");
        std::fs::write(&existing, b"payload").expect("existing");
        let good = staging.join("a.txt");
        std::fs::write(&good, b"payload").expect("staged");
        let missing = staging.join("missing.txt");

        assert_eq!(
            deliver_files_to_folder(&[good.clone(), missing], &folder),
            None
        );
        assert_eq!(
            std::fs::read(&existing).expect("reused destination kept"),
            b"payload",
            "rollback must not delete a file it did not create"
        );
        assert!(good.exists(), "staging original intact for the fallback");
        assert!(
            !folder.join("a copy.txt").exists(),
            "no duplicate left behind by the rolled-back batch"
        );
    }

    /// Delivering into the staging folder itself (a pathological target
    /// resolution) must not copy a file onto itself or rename it away:
    /// the staged file is already the delivery.
    #[test]
    fn delivery_into_the_staging_folder_itself_reuses_the_staged_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        std::fs::create_dir_all(&staging).expect("staging");
        let src = staging.join("a.txt");
        std::fs::write(&src, b"payload").expect("staged");

        let delivered =
            deliver_files_to_folder(std::slice::from_ref(&src), &staging).expect("delivered");
        assert_eq!(delivered, vec![src.clone()]);
        assert_eq!(std::fs::read(&src).expect("staged file kept"), b"payload");
        assert!(
            !staging.join("a copy.txt").exists(),
            "no self-copy sibling is minted"
        );
    }

    #[test]
    fn delivery_rolls_back_on_a_missing_source() {
        let directory = tempfile::tempdir().expect("temp dir");
        let staging = directory.path().join("stage");
        let folder = directory.path().join("target");
        std::fs::create_dir_all(&staging).expect("staging");
        std::fs::create_dir_all(&folder).expect("target");
        let good = staging.join("good.txt");
        std::fs::write(&good, b"good").expect("staged good");
        let missing = staging.join("missing.txt");

        assert_eq!(
            deliver_files_to_folder(&[good.clone(), missing], &folder),
            None
        );
        assert_eq!(
            std::fs::read_dir(&folder).expect("target").count(),
            0,
            "the good file's delivery was rolled back, no .part left"
        );
        assert!(good.exists(), "staging original intact for the fallback");
    }
}
