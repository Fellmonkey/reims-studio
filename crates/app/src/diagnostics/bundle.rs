//! Bundle entry texts, export IO, and log discovery.
//!
//! Owns the shared bundle types, the `summary.txt` / `doctor.txt` /
//! `findings.txt` / `vm.json` / log-entry builders, writing the finished
//! archive to disk, and reading the on-disk logs and tail windows a
//! bundle is collected from.

use serde_json::Value;

use super::analyze::{LogFinding, analyze_logs, analyze_logs_detailed};
use super::redact::{MAX_LOG_BYTES, redact_json, redact_text, tail_text};
use super::zip::{build_bundle_with_entries, entry_infos};

/// One named file to place in a diagnostics bundle: the in-flight entry
/// the stored `ZIP` writer consumes (see [`crate::diagnostics::build_bundle_detailed`] for the
/// post-write metadata form, [`ExportEntry`]).
pub(crate) struct ZipEntry {
    /// Bundle-relative entry name.
    pub name: String,
    /// Entry bytes. Text entries are UTF-8 encoded by [`crate::diagnostics::build_bundle`].
    pub body: Vec<u8>,
}

/// Metadata about one entry of a finished bundle: its bundle-relative name
/// and its size in bytes after tailing and redaction — exactly what
/// [`crate::diagnostics::zip_store`] wrote into the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportEntry {
    /// Bundle-relative entry name (for example `summary.txt` or
    /// `logs/qemu.log`).
    pub name: String,
    /// Entry size in bytes.
    pub size: u64,
}

/// The outcome of a diagnostics export: where the archive landed, how big
/// it is, what it contains, and the texts the post-export dialog shows.
/// Doctor findings are deliberately not part of this core outcome — the
/// handler attaches them for the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportOutcome {
    /// Archive path written by [`write_export_detailed`].
    pub path: std::path::PathBuf,
    /// Archive size in bytes (the file size).
    pub bytes: u64,
    /// Final entries after tailing/redaction, in archive order.
    pub entries: Vec<ExportEntry>,
    /// The finished bundle's `summary.txt` text.
    pub summary_text: String,
    /// Known log signatures matched in the exported logs, redacted.
    pub log_findings: Vec<LogFinding>,
}

/// Host facts recorded in `summary.txt`: OS, architecture, display
/// session, monitor count and interface locale. All non-personal, so a
/// Linux-only bug can be told apart from a Windows one in the bundle
/// alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostSummary {
    /// `std::env::consts::OS` (`windows`, `linux`).
    pub os: String,
    /// `std::env::consts::ARCH` (`x86_64`, `aarch64`).
    pub arch: String,
    /// Display session: `wayland` (native), `x11` (X11 or XWayland) or
    /// `none`.
    pub session: String,
    /// Monitors the platform enumeration found.
    pub monitors: usize,
    /// Interface language from `ui_settings.toml`, or `auto` when it
    /// follows the system.
    pub locale: String,
}

impl HostSummary {
    /// Probes the live host: cheap environment facts plus the saved
    /// language preference.
    pub(crate) fn probe(root: &std::path::Path) -> Self {
        let session = if reims_platform::guest_window_session_is_wayland_live() {
            "wayland"
        } else if std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()) {
            "x11"
        } else {
            "none"
        };
        Self {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            session: session.to_owned(),
            monitors: reims_platform::enumerate_monitors().len(),
            locale: crate::ui::load_ui_prefs(root)
                .language
                .map_or_else(|| String::from("auto"), |locale| locale.tag().to_owned()),
        }
    }
}

impl Default for HostSummary {
    /// The unknown host, for tests that only exercise text assembly.
    fn default() -> Self {
        Self {
            os: String::from("unknown"),
            arch: String::from("unknown"),
            session: String::from("none"),
            monitors: 0,
            locale: String::from("auto"),
        }
    }
}

/// Raw inputs for [`crate::diagnostics::build_bundle`].
pub(crate) struct DiagnosticsInput {
    /// Generation time as Unix seconds, recorded in `summary.txt`.
    pub generated_at_unix: i64,
    /// Application version string, recorded in `summary.txt`.
    pub app_version: String,
    /// Host facts recorded in `summary.txt`.
    pub host: HostSummary,
    /// Already serialized configuration value to redact and place in
    /// `vm.json`. `None` omits that entry.
    pub config_json: Option<Value>,
    /// Diagnostic lines for `doctor.txt`; they are redacted again here.
    pub doctor_findings: Vec<String>,
    /// Log pairs of entry basename and raw log text.
    pub logs: Vec<(String, String)>,
    /// Absolute path roots to scrub from generated text, such as an install
    /// directory, a home directory, or a per-user data directory.
    pub roots: Vec<String>,
}

fn redacted_doctor_text(input: &DiagnosticsInput) -> String {
    redact_text(&input.doctor_findings.join("\n"), &input.roots)
}

fn redact_json_strings(value: &mut Value, roots: &[String]) {
    match value {
        Value::Object(map) => {
            let old_map = std::mem::take(map);
            let mut redacted_map = serde_json::Map::new();
            for (key, mut item) in old_map {
                redact_json_strings(&mut item, roots);
                redacted_map.insert(redact_text(&key, roots), item);
            }
            *map = redacted_map;
        }
        Value::Array(items) => {
            for item in items {
                redact_json_strings(item, roots);
            }
        }
        Value::String(text) => {
            *text = redact_text(text, roots);
        }
        _ => {}
    }
}

fn sanitize_log_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = base.strip_suffix(".log").unwrap_or(base);
    if stem.is_empty() || stem == "." || stem == ".." {
        "log".to_owned()
    } else {
        stem.to_owned()
    }
}

/// The `findings.txt` body: one `CODE: sentence` line per matched log
/// signature, or the fallback sentence when nothing matched. Computed
/// once per [`crate::diagnostics::build_bundle`] and shared by both entry builders.
pub(super) fn findings_text(input: &DiagnosticsInput) -> String {
    let findings = analyze_logs(&input.logs);
    if findings.is_empty() {
        "no known signatures matched".to_owned()
    } else {
        findings.join("\n")
    }
}

pub(super) fn build_rest(input: &DiagnosticsInput, findings_text: &str) -> Vec<ZipEntry> {
    let mut entries = Vec::new();

    entries.push(ZipEntry {
        name: "doctor.txt".to_owned(),
        body: redacted_doctor_text(input).into_bytes(),
    });

    entries.push(ZipEntry {
        name: "findings.txt".to_owned(),
        body: findings_text.as_bytes().to_vec(),
    });

    if let Some(config) = &input.config_json {
        let mut value = config.clone();
        redact_json(&mut value);
        redact_json_strings(&mut value, &input.roots);
        let serialized = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned());
        entries.push(ZipEntry {
            name: "vm.json".to_owned(),
            body: redact_text(&serialized, &input.roots).into_bytes(),
        });
    }

    for (name, body) in &input.logs {
        let tailed = tail_text(body, MAX_LOG_BYTES);
        entries.push(ZipEntry {
            name: format!("logs/{}.log", sanitize_log_name(name)),
            body: redact_text(&tailed, &input.roots).into_bytes(),
        });
    }

    entries
}

pub(super) fn build_summary(
    input: &DiagnosticsInput,
    entry_count: usize,
    bundle_bytes: usize,
    findings_text: &str,
) -> ZipEntry {
    let doctor_text = redacted_doctor_text(input);
    let doctor_section = if doctor_text.is_empty() {
        "(none)".to_owned()
    } else {
        doctor_text
    };
    let body = format!(
        "app_version: {}\nhost_os: {}\nhost_arch: {}\nsession: {}\nmonitors: {}\nlocale: {}\ngenerated_at_unix: {}\nentries: {}\nbundle_bytes: {}\nfindings:\n{}\ndoctor:\n{}\n",
        input.app_version,
        input.host.os,
        input.host.arch,
        input.host.session,
        input.host.monitors,
        input.host.locale,
        input.generated_at_unix,
        entry_count,
        bundle_bytes,
        findings_text,
        doctor_section
    );
    ZipEntry {
        name: "summary.txt".to_owned(),
        body: body.into_bytes(),
    }
}

/// Path roots scrubbed from every bundle: the portable folder and the
/// user's home directory, when one is known.
pub(crate) fn default_roots(root: &std::path::Path) -> Vec<String> {
    let mut roots = vec![root.to_string_lossy().into_owned()];
    for variable in ["USERPROFILE", "HOME"] {
        if let Ok(home) = std::env::var(variable)
            && !home.is_empty()
        {
            roots.push(home);
            break;
        }
    }
    roots
}

/// Builds a bundle from collected parts and writes it to `target`
/// (creating parent folders), returning the bytes written.
pub(crate) fn write_export(
    root: &std::path::Path,
    target: &std::path::Path,
    generated_at_unix: i64,
    doctor_findings: Vec<String>,
    logs: Vec<(String, String)>,
    config_json: Option<Value>,
) -> Result<usize, String> {
    let outcome = write_export_detailed(
        root,
        target,
        generated_at_unix,
        doctor_findings,
        logs,
        config_json,
    )?;
    Ok(usize::try_from(outcome.bytes).unwrap_or(usize::MAX))
}

/// Like [`write_export`], but returns the full [`ExportOutcome`]: the
/// archive path and size, the final entries, the finished `summary.txt`
/// text (taken from the entries actually written, not rebuilt), and the
/// redacted log findings. The written bytes are identical to
/// [`write_export`]'s.
pub(crate) fn write_export_detailed(
    root: &std::path::Path,
    target: &std::path::Path,
    generated_at_unix: i64,
    doctor_findings: Vec<String>,
    logs: Vec<(String, String)>,
    config_json: Option<Value>,
) -> Result<ExportOutcome, String> {
    let roots = default_roots(root);
    let log_findings = analyze_logs_detailed(&logs, &roots);
    let input = DiagnosticsInput {
        generated_at_unix,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        host: HostSummary::probe(root),
        config_json,
        doctor_findings,
        logs,
        roots,
    };
    let (bundle, entries) = build_bundle_with_entries(&input);
    let summary_text = entries
        .iter()
        .find(|entry| entry.name == "summary.txt")
        .map_or_else(String::new, |entry| {
            String::from_utf8_lossy(&entry.body).into_owned()
        });
    let infos = entry_infos(&entries);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(target, &bundle)
        .map_err(|error| format!("cannot write {}: {error}", target.display()))?;
    Ok(ExportOutcome {
        path: target.to_path_buf(),
        bytes: u64::try_from(bundle.len()).unwrap_or(u64::MAX),
        entries: infos,
        summary_text,
        log_findings,
    })
}

/// The default export path inside a portable folder:
/// `<root>/reports/reims-diagnostics-<unix>.zip`.
pub(crate) fn default_export_path(
    root: &std::path::Path,
    generated_at_unix: i64,
) -> std::path::PathBuf {
    root.join("reports")
        .join(format!("reims-diagnostics-{generated_at_unix}.zip"))
}

/// Reads the tail of a log file for inclusion, returning an empty text
/// when it does not exist (a fresh install has no launch log yet). Only
/// the last [`MAX_LOG_BYTES`] plus a line of slack are read — a runaway
/// QEMU log must not become an unbounded allocation here; `tail_text`
/// trims to a line boundary afterwards.
pub(crate) fn read_log_file(path: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let start = file.metadata().map_or(0, |meta| {
        meta.len().saturating_sub(MAX_LOG_BYTES as u64 + 4096)
    });
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = (&mut file)
        .take(MAX_LOG_BYTES as u64 + 8192)
        .read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The three on-disk log paths of one VM: the launcher's own start-attempt
/// log under `vms/<name>/`, and the `reims-ctl` QEMU/serial logs under
/// `reims-ctl/vms/<name>/logs/` (that `logs/` segment is where the live
/// writer appends; without it the tail reads nothing). The single source
/// both [`collect_logs`] and the dashboard log tabs read through.
pub(crate) struct LogPaths {
    /// `vms/<name>/vm-launch.log`.
    pub vm_launch: std::path::PathBuf,
    /// `reims-ctl/vms/<name>/logs/qemu.log`.
    pub qemu: std::path::PathBuf,
    /// `reims-ctl/vms/<name>/logs/serial.log`.
    pub serial: std::path::PathBuf,
}

/// Resolves [`LogPaths`] for `vm_name` under `root`.
pub(crate) fn log_paths(root: &std::path::Path, vm_name: &str) -> LogPaths {
    let ctl_logs = crate::actions::ctl::ctl_vm_dir(root, vm_name).join("logs");
    LogPaths {
        vm_launch: root.join("vms").join(vm_name).join("vm-launch.log"),
        qemu: ctl_logs.join("qemu.log"),
        serial: ctl_logs.join("serial.log"),
    }
}

/// Collects the on-disk logs of one VM (`vm-launch`, `qemu`, `serial`) as
/// `(name, text)` pairs, skipping logs that are missing or empty.
pub(crate) fn collect_logs(root: &std::path::Path, vm_name: &str) -> Vec<(String, String)> {
    let paths = log_paths(root, vm_name);
    let mut logs: Vec<(String, String)> = Vec::new();
    for (name, path) in [
        ("vm-launch", &paths.vm_launch),
        ("qemu", &paths.qemu),
        ("serial", &paths.serial),
    ] {
        let text = read_log_file(path);
        if !text.is_empty() {
            logs.push((name.to_owned(), text));
        }
    }
    logs
}

/// Bytes read for one tail-follow poll window.
pub(crate) const INITIAL_TAIL_WINDOW_BYTES: u64 = 1024 * 1024;
/// Cap on bytes read per follow poll chunk.
pub(crate) const TAIL_CHUNK_CAP_BYTES: u64 = 256 * 1024;

/// One seek-based tail read: the bytes read (starting at some byte offset),
/// the file size observed, and whether the window start was aligned to a
/// line boundary (initial reads) or the file shrank below the read offset
/// (follow reads never set this — the accumulator resets on shrink).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TailRead {
    /// Offset of the first byte returned, in the file.
    pub start: u64,
    /// Bytes read, starting at `start`.
    pub bytes: Vec<u8>,
    /// File size when read.
    pub file_size: u64,
}

/// Reads the last `window_bytes` of `path`, aligned forward to the next
/// line boundary after the window start (a partial first line is dropped
/// by starting after its newline rather than mid-line). A missing file
/// reads as empty at size 0.
pub(crate) fn initial_tail(path: &std::path::Path, window_bytes: u64) -> TailRead {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(path) else {
        return TailRead {
            start: 0,
            bytes: Vec::new(),
            file_size: 0,
        };
    };
    let file_size = file.metadata().map_or(0, |meta| meta.len());
    let mut start = file_size.saturating_sub(window_bytes);
    if start > 0
        && file.seek(SeekFrom::Start(start)).is_ok()
        && let Some(aligned) = align_to_line_start(&mut file, start)
    {
        start = aligned;
    } else if start > 0 {
        let _ = file.seek(SeekFrom::Start(start));
    }
    let mut bytes = Vec::new();
    if start < file_size {
        let _ = (&mut file).take(file_size - start).read_to_end(&mut bytes);
    }
    TailRead {
        start,
        bytes,
        file_size,
    }
}

/// After seeking to `start` (mid-file), reads forward to just past the
/// next `\n` and returns that offset — or `start` itself when the next
/// newline is beyond a small probe budget, so alignment never scans a
/// runaway single line. The file cursor is left at the returned offset.
fn align_to_line_start(file: &mut std::fs::File, start: u64) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};

    const PROBE_CAP: u64 = 64 * 1024;
    let mut probe = Vec::new();
    let _ = (&mut *file).take(PROBE_CAP).read_to_end(&mut probe);
    let offset = probe.iter().position(|byte| *byte == b'\n')?;
    let aligned = start + offset as u64 + 1;
    let _ = file.seek(SeekFrom::Start(aligned));
    Some(aligned)
}

/// Reads up to `cap` bytes of `path` starting at `offset`. A missing file
/// or an offset past EOF reads as empty at the observed size (0 when
/// missing), so the caller can detect shrink (`file_size < offset`).
pub(crate) fn tail_chunk(path: &std::path::Path, offset: u64, cap: u64) -> TailRead {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(path) else {
        return TailRead {
            start: offset,
            bytes: Vec::new(),
            file_size: 0,
        };
    };
    let file_size = file.metadata().map_or(0, |meta| meta.len());
    if offset >= file_size {
        return TailRead {
            start: offset,
            bytes: Vec::new(),
            file_size,
        };
    }
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return TailRead {
            start: offset,
            bytes: Vec::new(),
            file_size,
        };
    }
    let mut bytes = Vec::new();
    let _ = (&mut file).take(cap).read_to_end(&mut bytes);
    TailRead {
        start: offset,
        bytes,
        file_size,
    }
}
