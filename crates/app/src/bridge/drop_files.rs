use std::path::{Path, PathBuf};

/// Copies one dropped file or folder into `<share>/incoming` under its
/// original name. Repeated drops of the same name never overwrite each
/// other: later arrivals take the macOS collision names (`name copy.ext`,
/// `name copy 2.ext`, …) — the only renaming a drop ever sees, and only
/// on an actual conflict.
///
/// The copy is staged *outside* the served share tree (in a
/// `.drop-staging` sibling of the share directory) and renamed into
/// `incoming` only on full success, so the guest never sees a partial
/// drop — and a failed drop leaves neither a staging dir nor a
/// destination behind.
///
/// # Errors
///
/// Returns a human-readable reason when the source is missing or cannot be
/// copied.
pub(crate) fn copy_dropped_file(
    source: &Path,
    share_dir: &Path,
    tr: &crate::i18n::Translator,
) -> Result<String, String> {
    if !source.exists() {
        return Err(tr.format_args(
            "act-drop-gone",
            Some(&crate::i18n::make_args([(
                "path",
                crate::i18n::owned_arg(source.display().to_string()),
            )])),
        ));
    }
    let incoming = share_dir.join("incoming");
    let create_err = |error: std::io::Error| {
        tr.format_args(
            "act-drop-create-folder",
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(error.to_string()),
            )])),
        )
    };
    std::fs::create_dir_all(&incoming).map_err(create_err)?;
    let file_name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("dropped"));
    let copied_message = |count: u64| tr.format_count("act-files-copied", count);
    // Metadata pre-flight (same walk, validate-only mode): entry-count and
    // byte caps are checked over the whole drop before anything is
    // copied, so an oversize folder never starts a doomed copy.
    let preflight_count = walk_drop(source, None, tr, &mut DropBudget::default(), true)?;
    // A root that walks to zero files (a symlink, a special file, or a
    // folder holding only those) is a clean no-op drop, not a staged
    // move of a tree that was never created.
    if preflight_count == 0 {
        return Ok(copied_message(0));
    }
    // Stage outside the served tree: a `.drop-staging` sibling of the
    // share directory (i.e. under the portable root). Only the finished
    // rename into `incoming` becomes visible to the guest.
    //
    // Two concurrent drops (spawn_blocking workers) must never share a
    // staging or destination path. Staging names are therefore *reserved*
    // with `create_dir` in a retry loop (pid + process counter),
    // never an exists()-check: the directory this call successfully
    // creates is the only staging path its cleanup may remove. The
    // reserved dir is removed again before the walk so a single-file
    // drop can rename its staged file onto that (now free, but uniquely
    // ours) path; the destination is reserved the same way, by rename,
    // after staging completes. The root itself is shared by every
    // concurrent drop and is never removed: a finishing drop deleting
    // it would pull the parent out from under a concurrent drop that
    // has created the root but not yet reserved its staging entry (or
    // has freed its reservation but not yet written its `.part` file),
    // failing that drop with "path not found". An empty root is simply
    // reused by the next drop.
    let staging_root = share_dir
        .parent()
        .unwrap_or(share_dir)
        .join(".drop-staging");
    std::fs::create_dir_all(&staging_root).map_err(create_err)?;
    let staging = {
        use std::sync::atomic::{AtomicU64, Ordering};

        static STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);
        let mut reserved: Option<PathBuf> = None;
        let mut last_error: Option<std::io::Error> = None;
        for _ in 0..100 {
            let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate =
                staging_root.join(format!("{}-{counter}-{file_name}", std::process::id()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    reserved = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_error = Some(error);
                }
                // The shared root vanished under us (never removed by a
                // drop any more — see above — so this is an outside
                // actor): recreate it and retry the reservation.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    last_error = Some(error);
                    if std::fs::create_dir_all(&staging_root).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    last_error = Some(error);
                    break;
                }
            }
        }
        match reserved {
            Some(path) => path,
            None => {
                return Err(create_err(last_error.unwrap_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::AlreadyExists, "staging collision")
                })));
            }
        }
    };
    // Tracked staging path: cleanup below removes only this path.
    let cleanup_staging = |staging: &Path| {
        remove_staging(staging);
    };
    // Free the reserved name for the walk (see above); a failure here is
    // fatal and cleans up the dir this call created.
    if std::fs::remove_dir(&staging).is_err() {
        cleanup_staging(&staging);
        return Err(create_err(std::io::Error::other(
            "cannot prepare the staging dir",
        )));
    }
    let count = match walk_drop(source, Some(&staging), tr, &mut DropBudget::default(), true) {
        Ok(count) => count,
        Err(error) => {
            cleanup_staging(&staging);
            return Err(error);
        }
    };
    // Belt-and-braces for a source swapped between the walks: a
    // zero-count copy that created no staging tree is the same clean
    // no-op as the pre-flight case above.
    if count == 0 && std::fs::symlink_metadata(&staging).is_err() {
        return Ok(copied_message(0));
    }
    // Reserve the destination by renaming the finished staging tree into
    // place, under the source's original name. A concurrent drop (or an
    // earlier drop in the same multi-path host drop) may have landed on
    // that name meanwhile, so pick the next macOS collision name
    // (`name copy.ext`, `name copy 2.ext`, …) and retry, bounded.
    // Occupancy is tested with `symlink_metadata`, so even a dangling
    // symlink at a candidate name counts as taken instead of looking
    // free. Directories reserve by rename right after that check
    // (renaming onto an existing directory fails on every platform; a
    // residual race remains only against a destination created in the
    // instant between the check and the rename, and rename onto a
    // just-created empty directory would replace it). Single files
    // reserve by hard link: `rename` onto an existing file *replaces*
    // it on Windows and POSIX, which would silently overwrite the
    // winning drop, while a hard link atomically fails when the
    // destination already exists — staging and incoming live on the
    // same volume by construction, so the link takes. Only when the
    // hard link itself is unavailable (an exotic filesystem) and the
    // destination is still free do we fall back to one rename attempt;
    // that fallback honestly carries rename's replace semantics, so in
    // that one race a late rename can overwrite a same-named drop
    // installed in the same instant (last-writer-wins).
    let staging_is_dir = staging.is_dir();
    let occupied = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    let mut destination = incoming.join(&file_name);
    let mut collision: u32 = 1;
    let mut rename_error: Option<std::io::Error> = None;
    let mut placed = false;
    for _ in 0..10_000 {
        if occupied(&destination) {
            destination = incoming.join(macos_copy_name(&file_name, collision));
            collision = collision.saturating_add(1);
            continue;
        }
        let attempt = if staging_is_dir {
            std::fs::rename(&staging, &destination)
        } else {
            match std::fs::hard_link(&staging, &destination) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&staging);
                    Ok(())
                }
                // Hard link unavailable (exotic filesystem): one rename
                // attempt, only while the destination is still absent
                // (see the residual-race note above).
                Err(error) if !occupied(&destination) => {
                    let _ = error;
                    std::fs::rename(&staging, &destination)
                }
                Err(error) => Err(error),
            }
        };
        match attempt {
            Ok(()) => {
                placed = true;
                break;
            }
            Err(error) => {
                if occupied(&destination) {
                    // Lost the race for this name; try the next suffix.
                    rename_error = Some(error);
                    destination = incoming.join(macos_copy_name(&file_name, collision));
                    collision = collision.saturating_add(1);
                    continue;
                }
                rename_error = Some(error);
                break;
            }
        }
    }
    if !placed {
        cleanup_staging(&staging);
        let error = rename_error.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AlreadyExists, "destination collision")
        });
        return Err(tr.format_args(
            "act-drop-copy",
            Some(&crate::i18n::make_args([
                ("path", crate::i18n::owned_arg(source.display().to_string())),
                (
                    "error",
                    crate::i18n::owned_arg(format!(
                        "cannot move the staged drop into place: {error}"
                    )),
                ),
            ])),
        ));
    }
    // The shared staging root stays for the next drop (see above).
    Ok(copied_message(count))
}

/// One dropped path that staging could not deliver: its display
/// name (for the user's warning) and the localized copy failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DroppedFileFailure {
    /// File name of the dropped path (the raw path when it has none).
    pub name: String,
    /// Why staging failed, already localized by the copy worker.
    pub error: String,
}

/// Outcome of staging one multi-path drop: the files that made it
/// into the stage dir's `incoming` tree, plus one failure entry per
/// path that did not. A partial failure is data, not a silent drop:
/// the caller delivers `files` as usual and reports `failures`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct StagedDrop {
    /// Staged files under `<stage_dir>/incoming`, in walk order.
    pub files: Vec<PathBuf>,
    /// Per-path staging failures, in drop order.
    pub failures: Vec<DroppedFileFailure>,
}

/// Stages every path of one host drop into `stage_dir` (the same
/// per-path [`copy_dropped_file`] the single-file drop uses),
/// collecting each failure instead of aborting on the first one:
/// one vanished file must not strand the rest of the batch, and
/// must not disappear silently either.
pub(crate) fn stage_dropped_files(
    paths: &[String],
    stage_dir: &Path,
    tr: &crate::i18n::Translator,
) -> StagedDrop {
    let mut failures = Vec::new();
    for raw in paths {
        let source = Path::new(raw);
        if let Err(error) = copy_dropped_file(source, stage_dir, tr) {
            failures.push(DroppedFileFailure {
                name: source
                    .file_name()
                    .map_or_else(|| raw.clone(), |name| name.to_string_lossy().into_owned()),
                error,
            });
        }
    }
    StagedDrop {
        files: collect_incoming_files(&stage_dir.join("incoming")),
        failures,
    }
}

/// The macOS collision name for `file_name` at collision `counter`
/// (1-based: `name copy.ext`, then `name copy 2.ext`, …), with the
/// suffix inserted before the final extension — the same convention
/// the guest's Finder delivery uses. Counter 0 is the name itself.
pub(super) fn macos_copy_name(file_name: &str, counter: u32) -> String {
    if counter == 0 {
        return file_name.to_owned();
    }
    let path = Path::new(file_name);
    let stem = path.file_stem().map_or_else(
        || file_name.to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let extension = path
        .extension()
        .map_or_else(String::new, |ext| format!(".{}", ext.to_string_lossy()));
    if counter == 1 {
        format!("{stem} copy{extension}")
    } else {
        format!("{stem} copy {counter}{extension}")
    }
}

/// Bounds for one drop onto the launcher window: a dropped folder must not
/// become an unbounded copy. Symlinks are skipped, never followed, so a
/// drop cannot escape the folder the user picked.
pub(super) const MAX_DROP_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(super) const MAX_DROP_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub(super) const MAX_DROP_ENTRIES: u64 = 256;

/// Why a [`DropBudget`] rejected an entry; `walk_drop` maps each variant
/// onto its existing ftl message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropRejection {
    /// More than [`MAX_DROP_ENTRIES`] entries in one drop.
    TooManyEntries,
    /// One file over [`MAX_DROP_FILE_BYTES`].
    FileTooLarge,
    /// Cumulative file bytes over [`MAX_DROP_TOTAL_BYTES`].
    TotalTooLarge,
}

/// Pure accounting for one drop: entry count plus charged file bytes,
/// checked with saturating arithmetic so no sequence of lengths can wrap
/// past a cap. Checks precede mutation — a rejected entry leaves the
/// budget unchanged.
#[derive(Default)]
pub(super) struct DropBudget {
    pub(super) total_bytes: u64,
    pub(super) entries: u64,
}

impl DropBudget {
    /// Records one non-root entry of length `len`. Every entry counts
    /// toward [`MAX_DROP_ENTRIES`]; files additionally charge `len`
    /// bytes, directories charge none (a directory's metadata length is
    /// not file data). Symlinks and special files never reach here:
    /// `walk_drop` skips them before budgeting, so they count toward
    /// neither entries nor bytes.
    pub(super) fn observe(&mut self, len: u64, is_file: bool) -> Result<(), DropRejection> {
        if self.entries.saturating_add(1) > MAX_DROP_ENTRIES {
            return Err(DropRejection::TooManyEntries);
        }
        if is_file {
            self.add_file_bytes(len)?;
        }
        self.entries = self.entries.saturating_add(1);
        Ok(())
    }

    /// Charges one dropped root *file*'s bytes: the root itself is not
    /// counted as an entry (a folder holding exactly
    /// [`MAX_DROP_ENTRIES`] entries must pass), but a single dropped
    /// file still obeys both byte caps.
    pub(super) fn observe_root_file(&mut self, len: u64) -> Result<(), DropRejection> {
        self.add_file_bytes(len)
    }

    fn add_file_bytes(&mut self, len: u64) -> Result<(), DropRejection> {
        if len > MAX_DROP_FILE_BYTES {
            return Err(DropRejection::FileTooLarge);
        }
        let total = self.total_bytes.saturating_add(len);
        if total > MAX_DROP_TOTAL_BYTES {
            return Err(DropRejection::TotalTooLarge);
        }
        self.total_bytes = total;
        Ok(())
    }
}

/// Every regular file under `incoming`, recursively, in a stable sorted
/// order (each directory's entries sorted by name before descending).
///
/// Dropped folders keep their tree under `incoming`, but the host clipboard
/// (and the typed capture that reads it) only carries files, never folders,
/// so the frontmost-app send flattens the tree: every file found anywhere
/// below `incoming` is listed, and the capture's basename de-duplication
/// keeps same-named files from different subfolders apart. Symlinks and
/// special files are skipped, never followed, exactly like the drop walk.
/// A missing `incoming` folder yields an empty list.
pub(crate) fn collect_incoming_files(incoming: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                walk(&path, out);
            } else if metadata.is_file() {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(incoming, &mut files);
    files
}

/// The files in `after` that were not already in `before`, preserving
/// `after`'s order. The file-picker send snapshots `incoming` before its
/// copies land and sends only what the pick actually added, so picking
/// files never re-sends everything dropped earlier.
pub(crate) fn new_incoming_files(before: &[PathBuf], after: &[PathBuf]) -> Vec<PathBuf> {
    after
        .iter()
        .filter(|path| !before.contains(path))
        .cloned()
        .collect()
}

fn remove_staging(staging: &Path) {
    if staging.is_dir() {
        let _ = std::fs::remove_dir_all(staging);
    } else {
        let _ = std::fs::remove_file(staging);
    }
}

/// The one drop walk, parameterized by mode: `destination: None` is the
/// metadata-only pre-flight (caps checked, nothing written); `Some(dest)`
/// copies into the staging tree at `dest` (each file staged as
/// `<dest>.part` and renamed into place, so the guest never sees a
/// half-copied file). Entry-count, per-file and total-byte budget checks
/// live in [`DropBudget`] and apply identically in both modes. Returns
/// the number of files copied (or, in validate mode, that would be).
/// Symlinks are skipped, never followed.
fn walk_drop(
    source: &Path,
    destination: Option<&Path>,
    tr: &crate::i18n::Translator,
    budget: &mut DropBudget,
    is_root: bool,
) -> Result<u64, String> {
    let path_err = |key: &str, path: &Path, error: std::io::Error| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([
                ("path", crate::i18n::owned_arg(path.display().to_string())),
                ("error", crate::i18n::owned_arg(error.to_string())),
            ])),
        )
    };
    let metadata = std::fs::symlink_metadata(source)
        .map_err(|error| path_err("act-drop-read", source, error))?;
    if metadata.file_type().is_symlink() {
        return Ok(0);
    }
    // Special files (FIFO, device, socket) are skipped exactly like
    // symlinks and count for nothing: they have no copyable bytes, and
    // opening one with `fs::copy` could block the drop worker forever.
    if !metadata.is_dir() && !metadata.is_file() {
        return Ok(0);
    }
    // Budget accounting lives in DropBudget; this walk only maps its
    // rejections onto the ftl wording. The dropped root itself is not
    // counted as an entry (a folder holding exactly MAX_DROP_ENTRIES
    // entries must pass), but a single dropped file still obeys the
    // byte caps.
    let rejection = if is_root {
        if metadata.is_file() {
            budget.observe_root_file(metadata.len())
        } else {
            Ok(())
        }
    } else {
        budget.observe(metadata.len(), metadata.is_file())
    };
    if let Err(rejection) = rejection {
        return Err(match rejection {
            DropRejection::TooManyEntries => tr.format_args(
                "act-drop-too-many",
                Some(&crate::i18n::make_args([(
                    "limit",
                    crate::i18n::num_arg(MAX_DROP_ENTRIES),
                )])),
            ),
            DropRejection::FileTooLarge | DropRejection::TotalTooLarge => tr.format_args(
                "act-drop-too-large",
                Some(&crate::i18n::make_args([(
                    "path",
                    crate::i18n::owned_arg(source.display().to_string()),
                )])),
            ),
        });
    }
    if metadata.is_dir() {
        if let Some(destination) = destination {
            std::fs::create_dir_all(destination)
                .map_err(|error| path_err("act-drop-create", destination, error))?;
        }
        let mut count = 0;
        let entries =
            std::fs::read_dir(source).map_err(|error| path_err("act-drop-list", source, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                tr.format_args(
                    "act-drop-list-folder",
                    Some(&crate::i18n::make_args([(
                        "error",
                        crate::i18n::owned_arg(error.to_string()),
                    )])),
                )
            })?;
            let child_destination = destination.map(|dest| dest.join(entry.file_name()));
            count += walk_drop(
                &entry.path(),
                child_destination.as_deref(),
                tr,
                budget,
                false,
            )?;
        }
        Ok(count)
    } else {
        // Byte budget was already charged by the observe call above.
        let Some(destination) = destination else {
            // Validate-only mode: the budget checks above are the whole job.
            return Ok(1);
        };
        // Copy beside the destination and rename into place, so the guest
        // never sees a half-copied file.
        let staged = Path::new(&format!("{}.part", destination.display())).to_path_buf();
        match std::fs::copy(source, &staged) {
            Ok(_) => std::fs::rename(&staged, destination)
                .map(|()| 1)
                .map_err(|error| {
                    let _ = std::fs::remove_file(&staged);
                    path_err("act-drop-copy", source, error)
                }),
            Err(error) => {
                let _ = std::fs::remove_file(&staged);
                Err(path_err("act-drop-copy", source, error))
            }
        }
    }
}
