//! Path repair for the generated files that store absolute paths:
//! `reims-ctl` registration `vm.toml` files and sealed suspend
//! metadata. The launcher's own configs never store absolute paths
//! and are never rewritten here.
//!
//! Two entry points: the migration repair, which knows both roots
//! ([`repair_ctl_vm_toml`], [`repair_suspend_json`]), and
//! [`repair_paths_at`] for a future boot-time auto-repair, which knows
//! only the current root and rewrites a stored path only when the
//! file it names exists under that root after the prefix swap. Both
//! are idempotent: running them on already-repaired files changes
//! nothing.

use std::path::{Component, Path, PathBuf};

use super::MigrationError;
use crate::suspend::{META_FILE, SuspendExpectation, SuspendInfo};

/// What a [`repair_paths_at`] pass changed and left alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RepairReport {
    /// Registration files rewritten, as display paths.
    pub repaired_ctl: Vec<String>,
    /// Suspend metadata files rewritten, as display paths.
    pub repaired_suspend: Vec<String>,
    /// Stored paths that no file under the root matches.
    pub warnings: Vec<String>,
}

/// Rewrites every occurrence of the `old_root` prefix in `text` to
/// `new_root`, across both separator spellings and — on Windows, where
/// paths are case-insensitive (the same rule `paths_match` in the ctl
/// registration check applies) — across case variants.
///
/// A match only counts at a path boundary: the character after the
/// prefix must be a separator, a quote, whitespace, a TOML array
/// delimiter, or the end of the text, so `C:/old-root2/...` is never
/// rewritten by an `old_root` of `C:/old-root`.
#[must_use]
pub fn rewrite_path_prefix(text: &str, old_root: &Path, new_root: &Path) -> String {
    let old_slash = normalize_separators(&old_root.display().to_string());
    let new_slash = normalize_separators(&new_root.display().to_string());
    let old_trimmed = old_slash.trim_end_matches('/');
    let new_trimmed = new_slash.trim_end_matches('/');
    if old_trimmed.is_empty() || old_trimmed == new_trimmed {
        return text.to_owned();
    }
    let mut variants: Vec<(String, String)> =
        vec![(old_trimmed.to_owned(), new_trimmed.to_owned())];
    let old_backslash = old_trimmed.replace('/', "\\");
    if old_backslash != old_trimmed {
        variants.push((old_backslash, new_trimmed.replace('/', "\\")));
    }
    let mut result = text.to_owned();
    for (needle, replacement) in &variants {
        result = replace_prefix_at_boundary(&result, needle, replacement, cfg!(windows));
    }
    result
}

/// Whether `value` (a stored path string, either separator spelling)
/// sits under `root`, with the same boundary and case rules as
/// [`rewrite_path_prefix`].
pub(crate) fn path_inside_root(value: &str, root: &Path) -> bool {
    let root_norm = normalize_separators(&root.display().to_string());
    let root_trimmed = root_norm.trim_end_matches('/');
    let value_norm = normalize_separators(value);
    let (value_cmp, root_cmp) = if cfg!(windows) {
        (value_norm.to_lowercase(), root_trimmed.to_lowercase())
    } else {
        (value_norm.clone(), root_trimmed.to_owned())
    };
    value_cmp == root_cmp
        || value_cmp
            .strip_prefix(&root_cmp)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Replaces `needle` with `replacement` wherever the match ends at a
/// path boundary, optionally case-insensitively. The scan works on
/// chars, not bytes, so a non-ASCII path (a Cyrillic user folder, say)
/// can never misalign the offsets the way a lowercased byte copy could.
fn replace_prefix_at_boundary(
    text: &str,
    needle: &str,
    replacement: &str,
    case_insensitive: bool,
) -> String {
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.is_empty() {
        return text.to_owned();
    }
    let text_chars: Vec<char> = text.chars().collect();
    let width = needle_chars.len();
    // `to_lowercase()` iterators compare lazily (no per-char allocation);
    // multi-char lowercases (e.g. U+0130) still compare whole-sequence,
    // exactly like the collected-String comparison did.
    let chars_match = |left: char, right: char| {
        left == right || (case_insensitive && left.to_lowercase().eq(right.to_lowercase()))
    };
    let mut result = String::with_capacity(text.len());
    let mut index = 0_usize;
    while index < text_chars.len() {
        let window_matches = index + width <= text_chars.len()
            && needle_chars
                .iter()
                .zip(&text_chars[index..index + width])
                .all(|(want, got)| chars_match(*got, *want));
        let boundary_ok = text_chars.get(index + width).is_none_or(|ch| {
            ch.is_whitespace() || matches!(ch, '/' | '\\' | '"' | '\'' | ']' | ',' | ')')
        });
        if window_matches && boundary_ok {
            result.push_str(replacement);
            index += width;
        } else {
            result.push(text_chars[index]);
            index += 1;
        }
    }
    result
}

/// Normalizes a path spelling to forward slashes and drops the
/// Windows verbatim prefix (`//?/`, `//?/UNC/`) when present.
fn normalize_separators(text: &str) -> String {
    let slashed = text.replace('\\', "/");
    if let Some(rest) = slashed.strip_prefix("//?/UNC/") {
        return format!("//{rest}");
    }
    if let Some(rest) = slashed.strip_prefix("//?/") {
        return format!("/{rest}");
    }
    slashed
}

/// Rewrites the absolute path values of one `reims-ctl` registration
/// (`disk`, `opencore`, `installer`, the `-L` firmware share inside
/// `extra_args`) from the `old_root` prefix to `new_root`. Lines that
/// cannot hold such a value are left byte-for-byte alone.
///
/// Returns whether the file changed.
///
/// # Errors
///
/// Returns the read/write failure as its message.
pub(crate) fn repair_ctl_vm_toml(
    path: &Path,
    old_root: &Path,
    new_root: &Path,
) -> Result<bool, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut rewrite = |line: &str| rewrite_path_prefix(line, old_root, new_root);
    let (updated, changed) = rewrite_ctl_lines(&text, &mut rewrite);
    if changed {
        crate::fsutil::write_atomic(path, updated.as_bytes())
            .map_err(|error| format!("cannot rewrite {}: {error}", path.display()))?;
    }
    Ok(changed)
}

/// Rewrites every `media[]` entry of one sealed suspend record from
/// the `old_root` prefix to `new_root` and recomputes `config_hash`
/// with the same fingerprint formula sealing uses
/// (`suspend/format.rs`): the eight semantic fields plus the joined
/// media list, SHA-256 of the `|`-joined string.
///
/// Returns whether the file changed.
///
/// # Errors
///
/// Returns an error when the record cannot be read or parsed, or when
/// any medium sits outside `old_root` — a half-rewritten media list
/// would seal a snapshot that no longer matches its files.
pub(crate) fn repair_suspend_json(
    path: &Path,
    old_root: &Path,
    new_root: &Path,
) -> Result<bool, String> {
    let raw =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut info: SuspendInfo = serde_json::from_slice(&raw)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let rewritten = rewrite_media(&info.media, old_root, new_root)?;
    let new_hash = compute_config_hash(&info, &rewritten);
    if rewritten == info.media && new_hash == info.config_hash {
        return Ok(false);
    }
    info.media = rewritten;
    info.config_hash = new_hash;
    let bytes = serde_json::to_vec_pretty(&info)
        .map_err(|error| format!("cannot encode {}: {error}", path.display()))?;
    crate::fsutil::write_atomic(path, &bytes)
        .map_err(|error| format!("cannot rewrite {}: {error}", path.display()))?;
    Ok(true)
}

/// The sealing fingerprint hash for `info` over `media`: delegates to
/// the one formula in `suspend/format.rs` ([`crate::suspend::seal_config_hash`]),
/// fed with `info`'s own semantic fields as the expectation.
fn compute_config_hash(info: &SuspendInfo, media: &[String]) -> String {
    let expected = SuspendExpectation {
        vm_name: info.vm_name.clone(),
        ram_mib: info.ram_mib,
        vcpus: info.vcpus,
        resolution: info.resolution.clone(),
        graphics: info.graphics.clone(),
        disk_bus: info.disk_bus.clone(),
        engine_id: info.engine_id.clone(),
        qemu_revision: info.qemu_revision.clone(),
    };
    crate::suspend::seal_config_hash(&expected, media)
}

/// Rewrites every medium under `old_root` to `new_root`; any medium
/// outside it is an error naming that medium.
fn rewrite_media(
    media: &[String],
    old_root: &Path,
    new_root: &Path,
) -> Result<Vec<String>, String> {
    let old_norm = normalize_separators(&old_root.display().to_string());
    let old_trimmed = old_norm.trim_end_matches('/');
    let new_norm = normalize_separators(&new_root.display().to_string());
    let new_trimmed = new_norm.trim_end_matches('/');
    let mut rewritten = Vec::with_capacity(media.len());
    for entry in media {
        let normalized = normalize_separators(entry);
        let (cmp_value, cmp_old) = if cfg!(windows) {
            (normalized.to_lowercase(), old_trimmed.to_lowercase())
        } else {
            (normalized.clone(), old_trimmed.to_owned())
        };
        let Some(rest) = cmp_value.strip_prefix(&cmp_old) else {
            return Err(format!("suspend media outside the old root: {entry}"));
        };
        if !(rest.is_empty() || rest.starts_with('/')) {
            return Err(format!("suspend media outside the old root: {entry}"));
        }
        rewritten.push(format!("{new_trimmed}{rest}"));
    }
    Ok(rewritten)
}

/// Applies `rewrite` to the lines of a registration that can hold an
/// absolute path value, keeping every other byte (including the
/// trailing newline shape) intact. Returns the new text and whether
/// anything changed.
fn rewrite_ctl_lines(text: &str, rewrite: &mut dyn FnMut(&str) -> String) -> (String, bool) {
    let mut changed = false;
    let mut in_extra_args = false;
    let mut out_lines: Vec<String> = Vec::new();
    for line in text.lines() {
        if ctl_line_can_hold_path(line, &mut in_extra_args) {
            let updated = rewrite(line);
            changed |= updated != line;
            out_lines.push(updated);
        } else {
            out_lines.push(line.to_owned());
        }
    }
    let mut out = out_lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    (out, changed)
}

/// Whether a registration line can hold an absolute path: a
/// `disk`/`opencore`/`installer` scalar, an `extra_args` line (and
/// its continuation lines while the array stays open), or any line
/// carrying a `-L` argument.
fn ctl_line_can_hold_path(line: &str, in_extra_args: &mut bool) -> bool {
    let trimmed = line.trim();
    if *in_extra_args {
        if trimmed.contains(']') {
            *in_extra_args = false;
        }
        return true;
    }
    if trimmed.contains("\"-L\"") || trimmed.contains("'-L'") {
        if let Some((_, value)) = trimmed.split_once('=') {
            let opens = value.contains('[') && !value.contains(']');
            *in_extra_args = opens;
        }
        return true;
    }
    let Some((key, value)) = trimmed.split_once('=') else {
        return false;
    };
    match key.trim().to_ascii_lowercase().as_str() {
        "disk" | "opencore" | "installer" => true,
        "extra_args" => {
            *in_extra_args = value.contains('[') && !value.contains(']');
            true
        }
        _ => false,
    }
}

/// Boot-time auto-repair entry point for a future increment: scans
/// `root/reims-ctl/vms/*/vm.toml` and `suspend.json` files whose
/// stored paths point outside `root`, and rewrites a stored path only
/// when the file exists under `root` after swapping the prefix (found
/// by trying the longest suffix of the stored path that exists under
/// `root`). A suspend record rewrites all-or-nothing: one medium
/// without a target leaves the file unchanged and earns a warning.
/// Idempotent — a second run over repaired files changes nothing.
///
/// # Errors
///
/// Returns [`MigrationError::BadDestination`] only when `root` is not an
/// existing folder.
pub(crate) fn repair_paths_at(root: &Path) -> Result<RepairReport, MigrationError> {
    if !root.is_dir() {
        return Err(MigrationError::BadDestination(format!(
            "data root {} does not exist",
            root.display()
        )));
    }
    let mut report = RepairReport::default();
    for dir in vm_ctl_dirs(root) {
        let registration = dir.join("vm.toml");
        if registration.is_file()
            && let Ok(changed) = repair_ctl_at(&registration, root, &mut report.warnings, false)
            && changed
        {
            report.repaired_ctl.push(registration.display().to_string());
        }
        let suspend = dir.join(META_FILE);
        if suspend.is_file()
            && let Ok(changed) = repair_suspend_at(&suspend, root, &mut report.warnings, false)
            && changed
        {
            report.repaired_suspend.push(suspend.display().to_string());
        }
    }
    Ok(report)
}

/// Read-only twin of [`repair_paths_at`] for Doctor: the generated
/// files under `root` whose stored absolute paths point outside
/// `root` but name a file that exists under `root` after the prefix
/// swap — exactly the files a repair pass would rewrite. Nothing is
/// written; an unreadable or unparseable file simply does not count.
#[must_use]
pub(crate) fn stale_paths_at(root: &Path) -> Vec<PathBuf> {
    if !root.is_dir() {
        return Vec::new();
    }
    let mut stale = Vec::new();
    let mut sink: Vec<String> = Vec::new();
    for dir in vm_ctl_dirs(root) {
        let registration = dir.join("vm.toml");
        if registration.is_file() && repair_ctl_at(&registration, root, &mut sink, true) == Ok(true)
        {
            stale.push(registration);
        }
        let suspend = dir.join(META_FILE);
        if suspend.is_file() && repair_suspend_at(&suspend, root, &mut sink, true) == Ok(true) {
            stale.push(suspend);
        }
    }
    stale
}

/// Every `reims-ctl/vms/<name>` folder under `root`, sorted.
fn vm_ctl_dirs(root: &Path) -> Vec<PathBuf> {
    let vms_root = root.join("reims-ctl").join("vms");
    let Ok(entries) = std::fs::read_dir(&vms_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    dirs
}

/// Infers the under-`root` replacement for one stored absolute path by
/// trying its suffixes from longest to shortest: the first suffix
/// that exists under `root` wins, so `A/vms/vm1/disk.qcow2` maps onto
/// `root/vms/vm1/disk.qcow2` when that file is there.
fn inferred_candidate(stored: &str, root: &Path) -> Option<PathBuf> {
    let components: Vec<String> = Path::new(stored)
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    for start in 0..components.len() {
        let mut candidate = root.to_path_buf();
        for part in &components[start..] {
            candidate.push(part);
        }
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// Whether a stored string spells an absolute path (POSIX root,
/// Windows drive or UNC) rather than a word that happens to contain a
/// separator.
fn looks_absolute(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.starts_with('/') || trimmed.starts_with('\\') || has_windows_drive_prefix(trimmed)
}

/// Whether `value` starts with a Windows drive designator (`C:`).
fn has_windows_drive_prefix(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// The quoted string values of one TOML line, in order.
fn quoted_values(line: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut current: Option<String> = None;
    let mut quote = '"';
    for ch in line.chars() {
        match &mut current {
            None if ch == '"' || ch == '\'' => {
                current = Some(String::new());
                quote = ch;
            }
            Some(text) if ch == quote => {
                values.push(std::mem::take(text));
                current = None;
            }
            Some(text) => text.push(ch),
            None => {}
        }
    }
    values
}

/// [`repair_paths_at`]'s registration leg: rewrites the path values
/// that have a target under `root`, warns about the rest. With `dry`
/// the would-be change is reported but nothing is written (the
/// Doctor probe in [`stale_paths_at`]).
fn repair_ctl_at(
    path: &Path,
    root: &Path,
    warnings: &mut Vec<String>,
    dry: bool,
) -> Result<bool, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let root_display = root.display().to_string();
    let mut rewrite = |line: &str| {
        let mut updated = line.to_owned();
        for value in quoted_values(line) {
            if !looks_absolute(&value) || path_inside_root(&value, root) {
                continue;
            }
            match inferred_candidate(&value, root) {
                Some(candidate) => {
                    let replacement = normalize_separators(&candidate.display().to_string());
                    updated = updated.replacen(&value, &replacement, 1);
                }
                None => warnings.push(format!(
                    "{}: path {value} has no file under {}; left unchanged",
                    path.display(),
                    root_display
                )),
            }
        }
        updated
    };
    let (updated, changed) = rewrite_ctl_lines(&text, &mut rewrite);
    if changed && !dry {
        crate::fsutil::write_atomic(path, updated.as_bytes())
            .map_err(|error| format!("cannot rewrite {}: {error}", path.display()))?;
    }
    Ok(changed)
}

/// [`repair_paths_at`]'s suspend leg: all-or-nothing over `media[]`.
/// With `dry` the would-be change is reported but nothing is written.
fn repair_suspend_at(
    path: &Path,
    root: &Path,
    warnings: &mut Vec<String>,
    dry: bool,
) -> Result<bool, String> {
    let raw =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut info: SuspendInfo = match serde_json::from_slice(&raw) {
        Ok(info) => info,
        Err(error) => {
            warnings.push(format!(
                "{}: suspend metadata cannot be parsed and was left unchanged: {error}",
                path.display()
            ));
            return Ok(false);
        }
    };
    let mut rewritten = info.media.clone();
    let mut missing: Vec<String> = Vec::new();
    for (slot, medium) in info.media.iter().enumerate() {
        if path_inside_root(medium, root) {
            continue;
        }
        match inferred_candidate(medium, root) {
            Some(candidate) => {
                rewritten[slot] = normalize_separators(&candidate.display().to_string());
            }
            None => missing.push(medium.clone()),
        }
    }
    if !missing.is_empty() {
        warnings.push(format!(
            "{}: suspend media {} has no file under {}; suspend left unchanged",
            path.display(),
            missing.join(", "),
            root.display()
        ));
        return Ok(false);
    }
    let new_hash = compute_config_hash(&info, &rewritten);
    if rewritten == info.media && new_hash == info.config_hash {
        return Ok(false);
    }
    if dry {
        return Ok(true);
    }
    info.media = rewritten;
    info.config_hash = new_hash;
    let bytes = serde_json::to_vec_pretty(&info)
        .map_err(|error| format!("cannot encode {}: {error}", path.display()))?;
    crate::fsutil::write_atomic(path, &bytes)
        .map_err(|error| format!("cannot rewrite {}: {error}", path.display()))?;
    Ok(true)
}
