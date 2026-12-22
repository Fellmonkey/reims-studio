//! Portable folder layout helpers.
//!
//! Every path is relative to the portable folder so the same tree can move
//! between Windows and Linux without rewriting configuration. Installers,
//! shaders and VM files are laid out by the launcher itself.

use std::path::{Path, PathBuf};

use reims_core::contracts::{has_windows_prefix, is_safe_name};

use crate::manager::EngineError;

/// Name of the VM created by the setup wizard.
pub const DEFAULT_VM: &str = "macos-tahoe";

/// A tool shipped inside an engine bundle's `bin/` folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    /// The patched `qemu-system-x86_64` binary.
    Qemu,
    /// `qemu-img`, used to convert installers and compact disks.
    QemuImg,
    /// `reims-ctl`, the upstream lifecycle CLI.
    ReimsCtl,
    /// `reims-util`, the installer and firmware helper.
    ReimsUtil,
}

impl Tool {
    /// Returns the platform file name, with `.exe` on Windows.
    pub fn file_name(self) -> &'static str {
        self.file_name_for(cfg!(windows))
    }

    /// Returns the file name for an explicit platform: with `.exe` when
    /// `windows` is true, without it otherwise.
    pub fn file_name_for(self, windows: bool) -> &'static str {
        match (self, windows) {
            (Self::Qemu, true) => "qemu-system-x86_64.exe",
            (Self::Qemu, false) => "qemu-system-x86_64",
            (Self::QemuImg, true) => "qemu-img.exe",
            (Self::QemuImg, false) => "qemu-img",
            (Self::ReimsCtl, true) => "reims-ctl.exe",
            (Self::ReimsCtl, false) => "reims-ctl",
            (Self::ReimsUtil, true) => "reims-util.exe",
            (Self::ReimsUtil, false) => "reims-util",
        }
    }
}

/// Returns true when `engine_id` is a safe single folder name on every host.
///
/// [`is_safe_name`] alone is not enough on Windows: a drive-relative name such
/// as `D:evil` has no separator, yet joining it replaces the whole base
/// directory. The drive prefix is therefore rejected on every host, not only
/// where the join would misbehave.
pub fn is_valid_engine_id(engine_id: &str) -> bool {
    is_safe_name(engine_id) && !has_windows_prefix(engine_id)
}

/// Returns the folder of one engine bundle, refusing ids that could escape.
///
/// # Errors
///
/// Returns [`EngineError::UnsafePath`] when `engine_id` is not a safe folder
/// name or the joined path no longer starts with `portable_dir`.
pub fn engine_dir_checked(portable_dir: &Path, engine_id: &str) -> Result<PathBuf, EngineError> {
    if !is_valid_engine_id(engine_id) {
        return Err(EngineError::UnsafePath(engine_id.to_owned()));
    }
    let path = portable_dir.join("engines").join(engine_id);
    if !path.starts_with(portable_dir) {
        return Err(EngineError::UnsafePath(engine_id.to_owned()));
    }
    Ok(path)
}

/// Returns the folder of one engine bundle.
///
/// The id is untrusted text from `index.json` or a VM's `engine.id`: an id
/// that fails [`is_valid_engine_id`] resolves to a placeholder inside
/// `engines/` instead of honouring a drive prefix and replacing the portable
/// folder. Callers that must report the bad id use [`engine_dir_checked`].
pub fn engine_dir(portable_dir: &Path, engine_id: &str) -> PathBuf {
    engine_dir_checked(portable_dir, engine_id)
        .unwrap_or_else(|_| portable_dir.join("engines").join("invalid-engine-id"))
}

/// Returns the path of a tool inside an engine bundle's `bin/` folder.
pub fn tool(portable_dir: &Path, engine_id: &str, tool: Tool) -> PathBuf {
    engine_dir(portable_dir, engine_id)
        .join("bin")
        .join(tool.file_name())
}

/// Returns the folder of one VM.
pub fn vm_dir(portable_dir: &Path, name: &str) -> PathBuf {
    portable_dir.join("vms").join(name)
}

/// Finds OVMF code in either bundle layout: beside the binaries or under `guest/`.
///
/// Returns `None` when neither candidate exists inside the bundle.
pub fn bundle_ovmf_code(bundle: &Path) -> Option<PathBuf> {
    ["firmware/OVMF_CODE.fd", "firmware/guest/OVMF_CODE.fd"]
        .into_iter()
        .map(|relative| bundle.join(relative))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use crate::DEFAULT_VM;
    use crate::EngineError;
    use crate::Tool;
    use crate::engine_dir;
    use crate::engine_dir_checked;
    use crate::is_valid_engine_id;
    use crate::tool;
    use crate::vm_dir;
    use std::path::Path;
    use std::path::PathBuf;

    #[test]
    fn layout_is_relative_to_the_portable_root() {
        let root = Path::new("ReimsStudio");
        assert_eq!(
            engine_dir(root, "linux64-master-a"),
            root.join("engines/linux64-master-a")
        );
        assert_eq!(vm_dir(root, "macos-tahoe"), root.join("vms/macos-tahoe"));
        assert_eq!(vm_dir(root, DEFAULT_VM), root.join("vms/macos-tahoe"));
    }

    #[test]
    fn tools_live_in_the_bundle_bin_folder() {
        let root = Path::new("ReimsStudio");
        assert_eq!(
            tool(root, "linux64-master-a", Tool::Qemu),
            root.join("engines/linux64-master-a/bin")
                .join(if cfg!(windows) {
                    "qemu-system-x86_64.exe"
                } else {
                    "qemu-system-x86_64"
                })
        );
        for (tool, stem) in [
            (Tool::QemuImg, "qemu-img"),
            (Tool::ReimsCtl, "reims-ctl"),
            (Tool::ReimsUtil, "reims-util"),
        ] {
            let path = tool_path(root, tool);
            let name = path.file_name().and_then(|value| value.to_str());
            assert!(
                name.is_some_and(|value| value.starts_with(stem)),
                "unexpected file name for {tool:?}: {name:?}"
            );
        }
    }

    fn tool_path(root: &Path, tool: Tool) -> PathBuf {
        super::tool(root, "linux64-master-a", tool)
    }

    #[test]
    fn file_name_for_covers_every_tool_on_both_platforms() {
        let cases = [
            (Tool::Qemu, true, "qemu-system-x86_64.exe"),
            (Tool::Qemu, false, "qemu-system-x86_64"),
            (Tool::QemuImg, true, "qemu-img.exe"),
            (Tool::QemuImg, false, "qemu-img"),
            (Tool::ReimsCtl, true, "reims-ctl.exe"),
            (Tool::ReimsCtl, false, "reims-ctl"),
            (Tool::ReimsUtil, true, "reims-util.exe"),
            (Tool::ReimsUtil, false, "reims-util"),
        ];
        for (tool, windows, expected) in cases {
            assert_eq!(
                tool.file_name_for(windows),
                expected,
                "{tool:?} windows={windows}"
            );
        }
    }

    #[test]
    fn drive_relative_engine_ids_are_rejected() {
        let root = Path::new("ReimsStudio");
        for engine_id in ["D:evil", "C:", "c:windows", "C:../escape"] {
            assert!(
                !is_valid_engine_id(engine_id),
                "{engine_id:?} must be invalid"
            );
            assert!(
                matches!(
                    engine_dir_checked(root, engine_id),
                    Err(EngineError::UnsafePath(_))
                ),
                "{engine_id:?} must be rejected by the checked join"
            );
            assert!(
                engine_dir(root, engine_id).starts_with(root),
                "{engine_id:?} must stay inside the portable root"
            );
        }
        for engine_id in ["linux64-master-a", "win64-master-20261203T114355Z"] {
            assert!(is_valid_engine_id(engine_id), "{engine_id:?} must be valid");
            assert_eq!(
                engine_dir_checked(root, engine_id).expect("valid id"),
                root.join("engines").join(engine_id)
            );
        }
    }

    #[test]
    fn unsafe_engine_ids_are_rejected() {
        let root = Path::new("ReimsStudio");
        for engine_id in ["", ".", "..", ".hidden", "../escape", "a/b", "a\\b", "a\0b"] {
            assert!(
                !is_valid_engine_id(engine_id),
                "{engine_id:?} must be invalid"
            );
            assert!(
                engine_dir_checked(root, engine_id).is_err(),
                "{engine_id:?} must be rejected"
            );
            assert!(engine_dir(root, engine_id).starts_with(root));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_relative_engine_id_cannot_replace_the_windows_base() {
        let root = Path::new("C:\\portable");
        // `Path::join` with `D:evil` would otherwise discard `C:\portable`.
        assert!(engine_dir_checked(root, "D:evil").is_err());
        assert!(engine_dir(root, "D:evil").starts_with(root));
        assert!(engine_dir_checked(root, "C:\\evil").is_err());
    }
}
