//! Portable folder layout helpers.
//!
//! Every path is relative to the portable folder so the same tree can move
//! between Windows and Linux without rewriting configuration. Installers,
//! shaders and VM files are laid out by the launcher itself.

use std::path::{Path, PathBuf};

/// Returns the folder of one engine bundle.
pub fn engine_dir(portable_dir: &Path, engine_id: &str) -> PathBuf {
    portable_dir.join("engines").join(engine_id)
}

/// Returns the folder of one VM.
pub fn vm_dir(portable_dir: &Path, name: &str) -> PathBuf {
    portable_dir.join("vms").join(name)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn layout_is_relative_to_the_portable_root() {
        let root = Path::new("ReimsStudio");
        assert_eq!(
            engine_dir(root, "linux64-master-a"),
            root.join("engines/linux64-master-a")
        );
        assert_eq!(vm_dir(root, "macos-tahoe"), root.join("vms/macos-tahoe"));
    }
}
