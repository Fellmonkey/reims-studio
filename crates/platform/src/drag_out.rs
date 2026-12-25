//! The host's own drag of files: the pure path policy and outcome every host
//! shares, with the Windows OLE source in [`windows`] and no host drag source
//! on other hosts yet. A drop target reads the files as any local file.

use std::path::PathBuf;

/// The most files one drag carries.
pub const DRAG_FILES_MAX: usize = 64;

/// How a host drag ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
    /// A target took the files.
    Dropped,
    /// The drag ended without a drop: escape, a target's refusal, or
    /// input that never came.
    Cancelled,
    /// Nobody was holding the button, so the watchdog cancelled the drag:
    /// there is no dragger to drop anywhere, and the caller should hand
    /// the files over some other way.
    Unheld,
}

/// Whether `paths` can start a host drag: 1 to `DRAG_FILES_MAX` absolute
/// paths that exist.
#[must_use]
pub fn draggable_paths(paths: &[PathBuf]) -> bool {
    !paths.is_empty()
        && paths.len() <= DRAG_FILES_MAX
        && paths.iter().all(|path| path.is_absolute() && path.exists())
}

/// Starts the host's drag of `paths` on this thread, blocking until the drop.
/// An empty list, more than `DRAG_FILES_MAX` files, or a path that is not
/// absolute or does not exist is cancelled; on a host without a drag source
/// (anything but Windows today) the request is [`DragOutcome::Unheld`].
#[must_use]
pub fn drag_files(paths: &[PathBuf]) -> DragOutcome {
    if !draggable_paths(paths) {
        return DragOutcome::Cancelled;
    }
    #[cfg(windows)]
    {
        windows::drag_files(paths)
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        DragOutcome::Unheld
    }
}

#[cfg(windows)]
mod windows;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_needs_absolute_existing_paths_within_the_cap() {
        let directory =
            std::env::temp_dir().join(format!("reims-drag-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("temp dir");
        let existing = directory.join("a.txt");
        std::fs::write(&existing, b"x").expect("file");
        assert!(draggable_paths(std::slice::from_ref(&existing)));
        assert!(!draggable_paths(&[]));
        assert!(!draggable_paths(&[directory.join("missing")]));
        let relative = PathBuf::from("relative.txt");
        assert!(!draggable_paths(std::slice::from_ref(&relative)));
        let too_many = vec![existing; DRAG_FILES_MAX + 1];
        assert!(!draggable_paths(&too_many));
        let _ = std::fs::remove_dir_all(&directory);
    }
}
