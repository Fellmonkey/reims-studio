//! File-association helpers: XDG MIME files, `mimeapps.list` edits and
//! Windows per-user registry scripts.

pub(crate) mod windows;

pub(crate) use windows::{
    classify_windows_associations_owned, classify_windows_associations_unowned,
    expected_windows_associations_state, parse_windows_associations_state,
    windows_associations_apply_script, windows_associations_probe_script,
    windows_associations_revert_script,
};

use std::path::{Path, PathBuf};

use super::super::commands::content_fingerprint;
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, HostProbe, RunnerError, RunnerEvidence};
use super::shortcut::{desktop_exec_argument, desktop_exec_token};
use super::{combine_fingerprints, fingerprint_part};

/// Custom MIME type registered for `.dmg` disk images.
pub(crate) const MAC_DISKIMAGE_MIME: &str = "application/x-reims-macos-diskimage";
/// Custom MIME type registered for `.pkg` installer packages.
pub(crate) const MAC_PACKAGE_MIME: &str = "application/x-reims-macos-package";
/// File name of the XDG MIME package XML.
pub(crate) const MIME_XML_FILE_NAME: &str = "reims-studio-macos.xml";
/// Desktop entry that handles `.dmg` files.
pub(crate) const DMG_HANDLER_DESKTOP: &str = "reims-studio-install-dmg.desktop";
/// Desktop entry that handles `.pkg` files.
pub(crate) const PKG_HANDLER_DESKTOP: &str = "reims-studio-install-pkg.desktop";
/// Tool refreshing the XDG MIME database.
pub(crate) const UPDATE_MIME_DATABASE_PROGRAM: &str = "update-mime-database";
/// Tool registering default handlers.
pub(crate) const XDG_MIME_PROGRAM: &str = "xdg-mime";

const KEY_XML: &str = "xml";
const KEY_DMG: &str = "dmg";
const KEY_PKG: &str = "pkg";

/// One Linux `xdg-mime` associated file kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssociationKind {
    /// `.dmg` disk images.
    DiskImage,
    /// `.pkg` installer packages.
    Package,
}

impl AssociationKind {
    /// Custom MIME type handled by the entry.
    #[must_use]
    pub(crate) fn mime(self) -> &'static str {
        match self {
            Self::DiskImage => MAC_DISKIMAGE_MIME,
            Self::Package => MAC_PACKAGE_MIME,
        }
    }

    /// Installed handler desktop file name.
    #[must_use]
    pub(crate) fn handler(self) -> &'static str {
        match self {
            Self::DiskImage => DMG_HANDLER_DESKTOP,
            Self::Package => PKG_HANDLER_DESKTOP,
        }
    }
}

/// Resolved XDG paths owned by the file-association mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinuxAssociationPaths {
    /// `$XDG_DATA_HOME/mime/packages/reims-studio-macos.xml`.
    pub(crate) xml: PathBuf,
    /// `$XDG_DATA_HOME/mime` passed to `update-mime-database`.
    pub(crate) mime_dir: PathBuf,
    /// `$XDG_DATA_HOME/applications/reims-studio-install-dmg.desktop`.
    pub(crate) dmg_desktop: PathBuf,
    /// `$XDG_DATA_HOME/applications/reims-studio-install-pkg.desktop`.
    pub(crate) pkg_desktop: PathBuf,
    /// `$XDG_CONFIG_HOME/mimeapps.list`.
    pub(crate) config_mimeapps: PathBuf,
    /// `$XDG_DATA_HOME/applications/mimeapps.list`.
    pub(crate) data_mimeapps: PathBuf,
}

/// Computes the Linux association paths under explicit XDG/home roots.
#[must_use]
pub(crate) fn linux_association_paths(
    xdg_data_home: Option<&Path>,
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<LinuxAssociationPaths> {
    let data = match xdg_data_home.filter(|path| path.is_absolute()) {
        Some(path) => path.to_path_buf(),
        None => home?.join(".local").join("share"),
    };
    let config = match xdg_config_home.filter(|path| path.is_absolute()) {
        Some(path) => path.to_path_buf(),
        None => home?.join(".config"),
    };
    let mime_dir = data.join("mime");
    Some(LinuxAssociationPaths {
        xml: mime_dir.join("packages").join(MIME_XML_FILE_NAME),
        mime_dir,
        dmg_desktop: data.join("applications").join(DMG_HANDLER_DESKTOP),
        pkg_desktop: data.join("applications").join(PKG_HANDLER_DESKTOP),
        data_mimeapps: data.join("applications").join("mimeapps.list"),
        config_mimeapps: config.join("mimeapps.list"),
    })
}

/// Resolves the association paths from the process environment.
pub(crate) fn linux_association_paths_from_env() -> Result<LinuxAssociationPaths, String> {
    let xdg_data = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    linux_association_paths(xdg_data.as_deref(), xdg_config.as_deref(), home.as_deref())
        .ok_or_else(|| String::from("neither XDG_DATA_HOME nor HOME is set"))
}

/// Preview paths that fall back to a readable placeholder.
#[must_use]
pub(crate) fn linux_association_preview_paths() -> LinuxAssociationPaths {
    let xdg_data = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    linux_association_paths(
        xdg_data.as_deref(),
        xdg_config.as_deref(),
        Some(home.as_deref().unwrap_or_else(|| Path::new("~"))),
    )
    .unwrap_or_else(|| LinuxAssociationPaths {
        xml: PathBuf::from("~/.local/share/mime/packages/reims-studio-macos.xml"),
        mime_dir: PathBuf::from("~/.local/share/mime"),
        dmg_desktop: PathBuf::from("~/.local/share/applications/reims-studio-install-dmg.desktop"),
        pkg_desktop: PathBuf::from("~/.local/share/applications/reims-studio-install-pkg.desktop"),
        config_mimeapps: PathBuf::from("~/.config/mimeapps.list"),
        data_mimeapps: PathBuf::from("~/.local/share/applications/mimeapps.list"),
    })
}

/// Shared MIME-info XML declaring the `.dmg` and `.pkg` types.
#[must_use]
pub(crate) fn linux_mime_xml_content() -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n\
         \x20 <mime-type type=\"{MAC_DISKIMAGE_MIME}\">\n\
         \x20   <comment>macOS disk image</comment>\n\
         \x20   <glob pattern=\"*.dmg\"/>\n\
         \x20 </mime-type>\n\
         \x20 <mime-type type=\"{MAC_PACKAGE_MIME}\">\n\
         \x20   <comment>macOS installer package</comment>\n\
         \x20   <glob pattern=\"*.pkg\"/>\n\
         \x20 </mime-type>\n\
         </mime-info>\n"
    )
}

/// Desktop entry content for one handler kind.
#[must_use]
pub(crate) fn linux_association_desktop_content(
    spec: &MutationSpec,
    kind: AssociationKind,
) -> Option<String> {
    let MutationSpec::AppFileAssociations {
        launcher_exe,
        install_args,
    } = spec
    else {
        return None;
    };
    let (name, comment) = match kind {
        AssociationKind::DiskImage => (
            "Install macOS Disk Image in Reims Studio",
            "Install a macOS disk image in Reims Studio",
        ),
        AssociationKind::Package => (
            "Install macOS Package in Reims Studio",
            "Install a macOS package in Reims Studio",
        ),
    };
    let mut exec = desktop_exec_argument(&launcher_exe.to_string_lossy());
    for arg in install_args {
        exec.push(' ');
        exec.push_str(&desktop_exec_token(arg));
    }
    exec.push_str(" %f");
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Comment={comment}\n\
         Exec={exec}\n\
         Terminal=false\n\
         NoDisplay=true\n\
         MimeType={};\n",
        kind.mime()
    ))
}

/// Expected file contents keyed by fingerprint part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssociationContents {
    /// XDG MIME XML content.
    pub(crate) xml: String,
    /// `.dmg` handler desktop entry content.
    pub(crate) dmg: String,
    /// `.pkg` handler desktop entry content.
    pub(crate) pkg: String,
}

/// Builds all three Linux association file contents for `spec`.
#[must_use]
pub(crate) fn association_contents(spec: &MutationSpec) -> Option<AssociationContents> {
    Some(AssociationContents {
        xml: linux_mime_xml_content(),
        dmg: linux_association_desktop_content(spec, AssociationKind::DiskImage)?,
        pkg: linux_association_desktop_content(spec, AssociationKind::Package)?,
    })
}

/// Arguments for `xdg-mime default <handler> <mime>`.
#[must_use]
pub(crate) fn xdg_mime_default_args(kind: AssociationKind) -> [&'static str; 3] {
    ["default", kind.handler(), kind.mime()]
}

/// Arguments for `xdg-mime query default <mime>`.
#[must_use]
pub(crate) fn xdg_mime_query_args(kind: AssociationKind) -> [&'static str; 3] {
    ["query", "default", kind.mime()]
}

/// Human-readable preview of the Linux association files and commands.
#[must_use]
pub(crate) fn linux_associations_preview(
    spec: &MutationSpec,
    paths: &LinuxAssociationPaths,
) -> String {
    let Some(contents) = association_contents(spec) else {
        return String::new();
    };
    format!(
        "write {}\n{}\nwrite {}\n{}\nwrite {}\n{}\n{UPDATE_MIME_DATABASE_PROGRAM} {}\n\
         {XDG_MIME_PROGRAM} default {DMG_HANDLER_DESKTOP} {MAC_DISKIMAGE_MIME}\n\
         {XDG_MIME_PROGRAM} default {PKG_HANDLER_DESKTOP} {MAC_PACKAGE_MIME}\n",
        paths.xml.display(),
        contents.xml,
        paths.dmg_desktop.display(),
        contents.dmg,
        paths.pkg_desktop.display(),
        contents.pkg,
        paths.mime_dir.display(),
    )
}

fn association_files<'a>(
    paths: &'a LinuxAssociationPaths,
    contents: &'a AssociationContents,
) -> [(&'a Path, &'a str, &'static str); 3] {
    [
        (paths.xml.as_path(), contents.xml.as_str(), KEY_XML),
        (paths.dmg_desktop.as_path(), contents.dmg.as_str(), KEY_DMG),
        (paths.pkg_desktop.as_path(), contents.pkg.as_str(), KEY_PKG),
    ]
}

/// Classification of the association files on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AssociationFilesProbe {
    /// No owned file exists.
    Absent,
    /// At least one file exists and none is owned by a record.
    Present,
    /// Every file exists and matches the recorded fingerprint.
    Owned,
    /// Files are incomplete or changed on disk.
    Changed(String),
}

/// Writes the Linux association files and returns their combined fingerprint.
pub(crate) fn apply_linux_association_files(
    spec: &MutationSpec,
    paths: &LinuxAssociationPaths,
) -> Result<RunnerEvidence, RunnerError> {
    let contents = association_contents(spec)
        .ok_or_else(|| RunnerError(String::from("invalid file associations spec")))?;
    let files = association_files(paths, &contents);
    let mut created: Vec<&Path> = Vec::new();
    for (path, content, _) in files {
        let existed = path.exists();
        if let Some(parent) = path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            for done in &created {
                let _ = std::fs::remove_file(done);
            }
            return Err(RunnerError(format!(
                "cannot create the directory {}: {error}",
                parent.display()
            )));
        }
        if let Err(error) = reims_core::fsutil::write_atomic(path, content.as_bytes()) {
            for done in &created {
                let _ = std::fs::remove_file(done);
            }
            return Err(RunnerError(format!(
                "cannot install the association file {}: {error}",
                path.display()
            )));
        }
        if !existed {
            created.push(path);
        }
    }
    let mut fingerprints = Vec::with_capacity(files.len());
    for (path, _, _) in files {
        let bytes = std::fs::read(path).map_err(|error| {
            RunnerError(format!(
                "cannot verify the association file {}: {error}",
                path.display()
            ))
        })?;
        fingerprints.push(content_fingerprint(&bytes));
    }
    let parts = [
        (KEY_XML, fingerprints[0].as_str()),
        (KEY_DMG, fingerprints[1].as_str()),
        (KEY_PKG, fingerprints[2].as_str()),
    ];
    Ok(RunnerEvidence {
        fingerprint: Some(combine_fingerprints(&parts)),
        previous: None,
    })
}

/// Classifies the Linux association files against an optional record.
#[must_use]
pub(crate) fn probe_linux_association_files(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
    paths: &LinuxAssociationPaths,
) -> AssociationFilesProbe {
    let Some(contents) = association_contents(spec) else {
        return AssociationFilesProbe::Changed(String::from("invalid file associations spec"));
    };
    let files = association_files(paths, &contents);
    let Some(record) = record else {
        let any = files
            .iter()
            .any(|(path, _, _)| std::fs::metadata(path).is_ok());
        return if any {
            AssociationFilesProbe::Present
        } else {
            AssociationFilesProbe::Absent
        };
    };
    let mut present = 0usize;
    for (path, expected, key) in files {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return AssociationFilesProbe::Changed(format!("cannot read {}", path.display()));
            }
        };
        present += 1;
        let matches = match record.fingerprint.as_deref() {
            Some(fingerprint) => fingerprint_part(fingerprint, key)
                .is_some_and(|part| content_fingerprint(&bytes) == part),
            None => bytes == expected.as_bytes(),
        };
        if !matches {
            return AssociationFilesProbe::Changed(String::from("file association files changed"));
        }
    }
    if present == 0 {
        AssociationFilesProbe::Absent
    } else if present == 3 {
        AssociationFilesProbe::Owned
    } else {
        AssociationFilesProbe::Changed(String::from("file association files are incomplete"))
    }
}

/// Removes the association files that still match the record and strips our
/// handler entries from the user's `mimeapps.list` files.
pub(crate) fn revert_linux_association_files(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
    paths: &LinuxAssociationPaths,
) -> Result<(), RunnerError> {
    let contents = association_contents(spec)
        .ok_or_else(|| RunnerError(String::from("invalid file associations spec")))?;
    let mut owned_files: Vec<&Path> = Vec::new();
    for (path, expected, key) in association_files(paths, &contents) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let owned = match record {
                    Some(record) => match record.fingerprint.as_deref() {
                        Some(fingerprint) => fingerprint_part(fingerprint, key)
                            .is_some_and(|part| content_fingerprint(&bytes) == part),
                        None => bytes == expected.as_bytes(),
                    },
                    None => bytes == expected.as_bytes(),
                };
                if owned {
                    owned_files.push(path);
                } else if record.is_some() {
                    return Err(RunnerError(format!(
                        "stale: {} changed since it was recorded",
                        path.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(RunnerError(format!(
                    "cannot read {}: {error}",
                    path.display()
                )));
            }
        }
    }
    for path in owned_files {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(RunnerError(format!(
                    "cannot remove {}: {error}",
                    path.display()
                )));
            }
        }
    }
    strip_handlers_from_mimeapps_file(&paths.config_mimeapps)?;
    strip_handlers_from_mimeapps_file(&paths.data_mimeapps)?;
    Ok(())
}

/// Removes our handler from one `[Default Applications]` entry of a
/// `mimeapps.list` text. Returns `None` when nothing changed.
#[must_use]
pub(crate) fn remove_mimeapps_handler(content: &str, mime: &str, handler: &str) -> Option<String> {
    let had_trailing_newline = content.ends_with('\n');
    let mut out_lines: Vec<String> = Vec::new();
    let mut section = String::new();
    let mut changed = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed.to_owned();
            out_lines.push(line.to_owned());
            continue;
        }
        if section == "[Default Applications]"
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == mime
        {
            let tokens: Vec<&str> = value
                .split(';')
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .collect();
            if tokens.contains(&handler) {
                changed = true;
                let remaining: Vec<&str> = tokens
                    .into_iter()
                    .filter(|token| *token != handler)
                    .collect();
                if remaining.is_empty() {
                    continue;
                }
                out_lines.push(format!("{}={};", key.trim(), remaining.join(";")));
                continue;
            }
        }
        out_lines.push(line.to_owned());
    }
    if !changed {
        return None;
    }
    let mut result = out_lines.join("\n");
    if had_trailing_newline || !result.is_empty() {
        result.push('\n');
    }
    Some(result)
}

/// Removes both of our handler entries from a `mimeapps.list` text.
#[must_use]
pub(crate) fn strip_association_handlers(content: &str) -> Option<String> {
    let mut text = content.to_owned();
    let mut changed = false;
    for (mime, handler) in [
        (MAC_DISKIMAGE_MIME, DMG_HANDLER_DESKTOP),
        (MAC_PACKAGE_MIME, PKG_HANDLER_DESKTOP),
    ] {
        if let Some(next) = remove_mimeapps_handler(&text, mime, handler) {
            text = next;
            changed = true;
        }
    }
    changed.then_some(text)
}

fn strip_handlers_from_mimeapps_file(path: &Path) -> Result<(), RunnerError> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(RunnerError(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    let Some(updated) = strip_association_handlers(&content) else {
        return Ok(());
    };
    reims_core::fsutil::write_atomic(path, updated.as_bytes())
        .map_err(|error| RunnerError(format!("cannot update {}: {error}", path.display())))
}

/// Checks whether both Linux default handlers currently resolve to ours.
#[must_use]
pub(crate) fn classify_linux_defaults(
    record: Option<&HostMutationRecord>,
    files: AssociationFilesProbe,
    defaults: Result<(String, String), String>,
) -> HostProbe {
    match record {
        None => match files {
            AssociationFilesProbe::Present => HostProbe::Present,
            AssociationFilesProbe::Changed(reason) => HostProbe::Stale(reason),
            AssociationFilesProbe::Owned => HostProbe::Present,
            AssociationFilesProbe::Absent => match defaults {
                Ok((dmg, pkg)) => {
                    let foreign = [
                        (AssociationKind::DiskImage, dmg.as_str()),
                        (AssociationKind::Package, pkg.as_str()),
                    ]
                    .into_iter()
                    .find(|(kind, handler)| !handler.is_empty() && *handler != kind.handler());
                    if let Some((kind, handler)) = foreign {
                        HostProbe::Stale(format!(
                            "existing default handler {handler} for {}",
                            kind.mime()
                        ))
                    } else if dmg.is_empty() && pkg.is_empty() {
                        HostProbe::Absent
                    } else {
                        HostProbe::Present
                    }
                }
                Err(reason) => HostProbe::Stale(reason),
            },
        },
        Some(_) => match files {
            AssociationFilesProbe::Absent => HostProbe::Absent,
            AssociationFilesProbe::Changed(reason) => HostProbe::Stale(reason),
            AssociationFilesProbe::Owned => match defaults {
                Ok((dmg, pkg)) => {
                    if dmg == DMG_HANDLER_DESKTOP && pkg == PKG_HANDLER_DESKTOP {
                        HostProbe::Owned
                    } else {
                        HostProbe::Stale(String::from("the default handler changed"))
                    }
                }
                Err(reason) => HostProbe::Stale(reason),
            },
            AssociationFilesProbe::Present => {
                HostProbe::Stale(String::from("file association files are not owned"))
            }
        },
    }
}
