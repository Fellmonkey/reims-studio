//! Mount retry stamps: an agent start forgets an earlier process's gate so it
//! tries the WebDAV mount on its first pass instead of waiting out the
//! five-minute backoff from a bridge-unreachable attempt.

use std::fs;
use std::path::Path;

/// Clears persisted mount retry stamps when an agent starts: a fresh
/// process should try the WebDAV mount on its first mount tick instead of
/// waiting out the five-minute gate from an earlier process whose bridge was
/// unreachable.
pub(super) fn clear_mount_attempts(state_dir: &Path) {
    let Ok(entries) = fs::read_dir(state_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("mount-attempt-")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}
