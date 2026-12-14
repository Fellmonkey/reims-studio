//! Streaming copy of a [`MigrationPlan`] into the destination, and
//! verification of the copy against the source before any repair.
//!
//! Copy order is the plan's (data directories, then root files), under
//! the [`MARKER_FILE`] marker the caller removes at commit. Files copy
//! in 8 MiB chunks with `sync_all`, then take the source's mtime (and,
//! on Unix, its permission bits). Resume: a destination file whose
//! size and modification time already match the plan is skipped, so a
//! cancelled run picks up where it stopped. Cancellation is checked
//! between chunks and between files; the source is only ever read.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use reims_core::contracts::ContractError;
use reims_core::prelude::{
    EngineManifest, Settings, SmbiosConfig, Validate, VmConfig, load_json, load_toml,
};

use super::plan::MigrationPlan;
use super::{MARKER_FILE, MigrationError};

/// Streaming chunk size (8 MiB): large enough that disk images move at
/// device speed, small enough that progress and cancellation stay
/// responsive.
const CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// What one copy run actually transferred.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CopyOutcome {
    /// Files copied by this run (resume-skipped files excluded).
    pub copied_files: u64,
    /// Bytes copied by this run (resume-skipped files excluded).
    pub copied_bytes: u64,
}

/// The [`MigrationError::CopyFailed`] mapping for one destination
/// path — the one closure every copy step's `map_err` shares.
fn copy_failed(path: PathBuf) -> impl Fn(std::io::Error) -> MigrationError {
    move |source| MigrationError::CopyFailed {
        path: path.clone(),
        source,
    }
}

/// Copies every planned file into `dst_root` under the incomplete
/// marker.
///
/// # Errors
///
/// Returns [`MigrationError::Cancelled`] when `cancel` is set (the
/// marker and any partial file stay in place for a resume) and
/// [`MigrationError::CopyFailed`] for the first I/O failure.
pub(crate) fn copy_plan(
    plan: &MigrationPlan,
    dst_root: &Path,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<CopyOutcome, MigrationError> {
    std::fs::create_dir_all(dst_root).map_err(copy_failed(dst_root.to_path_buf()))?;
    let marker = dst_root.join(MARKER_FILE);
    crate::fsutil::write_atomic(&marker, b"migration in progress\n")
        .map_err(copy_failed(marker.clone()))?;

    let total = plan.total_bytes;
    let mut done: u64 = 0;
    let mut outcome = CopyOutcome::default();
    for file in &plan.files {
        if cancel.load(Ordering::SeqCst) {
            return Err(MigrationError::Cancelled);
        }
        if is_resume_skip(file) {
            done = done.saturating_add(file.size);
            progress(done, total);
            continue;
        }
        if let Some(parent) = file.dst.parent() {
            std::fs::create_dir_all(parent).map_err(copy_failed(parent.to_path_buf()))?;
        }
        let written = copy_one(file, total, &mut done, progress, cancel)?;
        outcome.copied_files = outcome.copied_files.saturating_add(1);
        outcome.copied_bytes = outcome.copied_bytes.saturating_add(written);
    }
    progress(done, total);
    Ok(outcome)
}

/// Whether the destination file already holds this file's contents,
/// judged by the plan's size + mtime (the copy sets both, so a match
/// means a previous run finished this file).
fn is_resume_skip(file: &super::plan::PlannedFile) -> bool {
    let Ok(meta) = std::fs::metadata(&file.dst) else {
        return false;
    };
    meta.is_file()
        && meta.len() == file.size
        && file.modified.is_some()
        && meta.modified().ok() == file.modified
}

/// Copies one file, streaming chunks and reporting progress per chunk.
fn copy_one(
    file: &super::plan::PlannedFile,
    total: u64,
    done: &mut u64,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<u64, MigrationError> {
    let mut reader = std::fs::File::open(&file.src).map_err(copy_failed(file.src.clone()))?;
    let mut writer = std::fs::File::create(&file.dst).map_err(copy_failed(file.dst.clone()))?;
    let mut buffer = vec![0_u8; CHUNK_BYTES];
    let mut written: u64 = 0;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(copy_failed(file.src.clone()))?;
        if read == 0 {
            break;
        }
        writer
            .write_all(&buffer[..read])
            .map_err(copy_failed(file.dst.clone()))?;
        written = written.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        *done = done.saturating_add(written_delta(read));
        progress(*done, total);
        if cancel.load(Ordering::SeqCst) {
            return Err(MigrationError::Cancelled);
        }
    }
    writer.sync_all().map_err(copy_failed(file.dst.clone()))?;
    if let Some(modified) = file.modified {
        writer
            .set_modified(modified)
            .map_err(copy_failed(file.dst.clone()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Ok(meta) = std::fs::metadata(&file.src) {
            let permissions = std::fs::Permissions::from_mode(meta.mode());
            std::fs::set_permissions(&file.dst, permissions)
                .map_err(copy_failed(file.dst.clone()))?;
        }
    }
    Ok(written)
}

/// `read` widened to the progress counter's width.
fn written_delta(read: usize) -> u64 {
    u64::try_from(read).unwrap_or(u64::MAX)
}

/// Verifies the destination against the plan before repair: per-file
/// sizes, per-directory counts and bytes, SHA-256 of the critical
/// files (root and per-VM configs, engine manifests, both
/// `OVMF_VARS.fd` copies, `engine.id`), and contract validation of
/// the configs — a config already invalid at the source stays invalid
/// at the destination and only warns (a broken VM copies as-is), but
/// a config the copy broke is a hard failure. `suspend.vmstate` is
/// checked by size only; its bytes are the guest's RAM image.
///
/// # Errors
///
/// Returns [`MigrationError::VerificationFailed`] on the first mismatch
/// that the copy itself caused.
pub(crate) fn verify_plan(
    plan: &MigrationPlan,
    dst_root: &Path,
) -> Result<Vec<String>, MigrationError> {
    let mut warnings: Vec<String> = Vec::new();
    let fail = |text: String| MigrationError::VerificationFailed(text);

    // Per-file sizes, grouped by top-level component for the
    // per-directory count/byte comparison below.
    let mut expected: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for file in &plan.files {
        let meta = std::fs::metadata(&file.dst).map_err(|source| {
            fail(format!(
                "copied file {} is missing at the destination: {source}",
                file.dst.display()
            ))
        })?;
        if !meta.is_file() || meta.len() != file.size {
            return Err(fail(format!(
                "copied file {} has {} bytes, expected {}",
                file.dst.display(),
                meta.len(),
                file.size
            )));
        }
        // Root files group under "" (the folder itself); files in a
        // data directory group under that directory's name.
        let mut components = file.rel.components();
        let first = components.next();
        let top = match (first, components.next()) {
            (Some(component), Some(_)) => component.as_os_str().to_string_lossy().into_owned(),
            _ => String::new(),
        };
        let group = expected.entry(top).or_default();
        group.0 = group.0.saturating_add(1);
        group.1 = group.1.saturating_add(file.size);
    }

    // Per-directory totals against what actually landed, marker
    // excluded. Extra foreign files (a reused destination) warn here
    // instead of failing: only planned files are judged above.
    for (top, (count, bytes)) in &expected {
        let dir = if top.is_empty() {
            dst_root.to_path_buf()
        } else {
            dst_root.join(top)
        };
        let (actual_count, actual_bytes) = count_regular_files(&dir, top.is_empty());
        if actual_count != *count || actual_bytes != *bytes {
            warnings.push(format!(
                "destination {} holds {actual_count} files ({actual_bytes} bytes), \
                 the plan put {count} files ({bytes} bytes) there",
                dir.display()
            ));
        }
    }

    // SHA-256 over the critical files, source against destination.
    for file in &plan.files {
        if !is_critical_hash_file(&file.rel) {
            continue;
        }
        let source_hash = reims_engine_mgr::sha256_file(&file.src).map_err(|error| {
            fail(format!(
                "cannot hash source {}: {error}",
                file.src.display()
            ))
        })?;
        let dest_hash = reims_engine_mgr::sha256_file(&file.dst).map_err(|error| {
            fail(format!(
                "cannot hash destination {}: {error}",
                file.dst.display()
            ))
        })?;
        if source_hash != dest_hash {
            return Err(fail(format!(
                "SHA-256 mismatch for {} (source {source_hash}, destination {dest_hash})",
                file.rel.display()
            )));
        }
    }

    // Contracts load + validate at the destination.
    for file in &plan.files {
        let Some(kind) = config_kind(&file.rel) else {
            continue;
        };
        let source_result = validate_config(&file.src, kind);
        let dest_result = validate_config(&file.dst, kind);
        match (source_result, dest_result) {
            (Ok(()), Ok(())) => {}
            (Err(source_error), Err(_)) => warnings.push(format!(
                "config {} was already invalid at the source and copied as-is: {source_error}",
                file.rel.display()
            )),
            (Ok(()), Err(dest_error)) => {
                return Err(fail(format!(
                    "config {} is invalid at the destination: {dest_error}",
                    file.rel.display()
                )));
            }
            (Err(source_error), Ok(())) => warnings.push(format!(
                "config {} validates at the destination but not at the source: {source_error}",
                file.rel.display()
            )),
        }
    }
    Ok(warnings)
}

/// Counts the regular files under `dir` (top-level files only when
/// `files_only`). Symlinks are not followed.
fn count_regular_files(dir: &Path, files_only: bool) -> (u64, u64) {
    let mut count: u64 = 0;
    let mut bytes: u64 = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut stack: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            // The incomplete marker is bookkeeping, not payload.
            path.file_name().and_then(|name| name.to_str()) != Some(MARKER_FILE)
        })
        .collect();
    while let Some(path) = stack.pop() {
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.file_type().is_dir() {
            if !files_only && let Ok(inner) = std::fs::read_dir(&path) {
                stack.extend(
                    inner
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|inner_path| {
                            inner_path.file_name().and_then(|name| name.to_str())
                                != Some(MARKER_FILE)
                        }),
                );
            }
        } else if meta.is_file() {
            count = count.saturating_add(1);
            bytes = bytes.saturating_add(meta.len());
        }
    }
    (count, bytes)
}

/// Files whose bytes must survive the copy exactly, by file name:
/// every config, the engine manifests, both `OVMF_VARS.fd` copies and
/// `engine.id`. `suspend.vmstate` is deliberately absent (size only).
fn is_critical_hash_file(rel: &Path) -> bool {
    matches!(
        rel.file_name().and_then(|name| name.to_str()),
        Some(
            "settings.toml"
                | "ui_settings.toml"
                | "vm.toml"
                | "smbios.toml"
                | "manifest.json"
                | "OVMF_VARS.fd"
                | "engine.id"
        )
    )
}

/// Which contract a planned file must validate as, when any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigKind {
    /// Launcher `settings.toml`.
    Settings,
    /// A launcher-side `vms/<name>/vm.toml`.
    VmConfigContract,
    /// An engine `manifest.json`.
    EngineManifestContract,
    /// A per-VM `smbios.toml`.
    Smbios,
    /// A file that only has to parse as TOML (UI prefs, ctl copies).
    TomlText,
}

/// The validation a planned file undergoes at the destination.
fn config_kind(rel: &Path) -> Option<ConfigKind> {
    let name = rel.file_name().and_then(|name| name.to_str())?;
    let top = rel
        .components()
        .next()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(match name {
        "settings.toml" => ConfigKind::Settings,
        "manifest.json" => ConfigKind::EngineManifestContract,
        "smbios.toml" => ConfigKind::Smbios,
        "vm.toml" if top == "vms" => ConfigKind::VmConfigContract,
        "vm.toml" | "ui_settings.toml" => ConfigKind::TomlText,
        _ => return None,
    })
}

/// Loads one contract file at `path` through `load` and folds a
/// successful load to `()` — the one shape the four contract arms of
/// [`validate_config`] share (a load failure is the validation
/// failure text).
fn validate_with<T>(path: &Path, load: fn(&Path) -> Result<T, ContractError>) -> Result<(), String>
where
    T: serde::de::DeserializeOwned + Validate,
{
    load(path).map(|_| ()).map_err(|e| e.to_string())
}

/// Loads and validates one config file at `path`.
fn validate_config(path: &Path, kind: ConfigKind) -> Result<(), String> {
    match kind {
        ConfigKind::Settings => validate_with(path, load_toml::<Settings>),
        ConfigKind::VmConfigContract => validate_with(path, load_toml::<VmConfig>),
        ConfigKind::EngineManifestContract => validate_with(path, load_json::<EngineManifest>),
        ConfigKind::Smbios => validate_with(path, load_toml::<SmbiosConfig>),
        ConfigKind::TomlText => {
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            toml::from_str::<toml::Value>(&text)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}
