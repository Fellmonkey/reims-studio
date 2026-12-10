//! Redacted diagnostics-export bundle builder.
//!
//! The caller supplies raw log text, an already serialized configuration
//! value, and precomputed diagnostic lines. This module owns the privacy
//! pass (path, credential, address, and identifier redaction), log
//! truncation, known log-signature detection, and a deterministic stored
//! `ZIP` writer. Keeping those steps here redacts recognized secrets and
//! paths so the bundle is safer to share, and reproducible for the same
//! input.

use serde_json::Value;

const REDACTED: &str = "<redacted>";
const PATH_MARKER: &str = "<path>";
const USER_HOME_MARKER: &str = "<user-home>";
const MAC_MARKER: &str = "<mac>";
const UUID_MARKER: &str = "<uuid>";
const TRUNCATION_MARKER: &str = "[diagnostics: middle truncated]\n";
const MAX_LOG_BYTES: usize = 512 * 1024;
const DOS_DATE_1980_01_01: u16 = 0x0021;
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0u32;
    while index < 256 {
        let mut entry = index;
        let mut bit = 0;
        while bit < 8 {
            entry = if entry & 1 != 0 {
                0xEDB8_8320 ^ (entry >> 1)
            } else {
                entry >> 1
            };
            bit += 1;
        }
        table[index as usize] = entry;
        index += 1;
    }
    table
};

/// One named file to place in a diagnostics bundle: the in-flight entry
/// the stored `ZIP` writer consumes (see [`build_bundle_detailed`] for the
/// post-write metadata form, [`ExportEntry`]).
pub(crate) struct ZipEntry {
    /// Bundle-relative entry name.
    pub name: String,
    /// Entry bytes. Text entries are UTF-8 encoded by [`build_bundle`].
    pub body: Vec<u8>,
}

/// Metadata about one entry of a finished bundle: its bundle-relative name
/// and its size in bytes after tailing and redaction — exactly what
/// [`zip_store`] wrote into the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportEntry {
    /// Bundle-relative entry name (for example `summary.txt` or
    /// `logs/qemu.log`).
    pub name: String,
    /// Entry size in bytes.
    pub size: u64,
}

/// One known log signature matched in the exported logs: its stable code
/// (one of the six [`analyze_logs`] codes) and the first matching log line,
/// already passed through [`redact_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogFinding {
    /// Signature code, for example `GPU_DEVICE_LOST`.
    pub code: &'static str,
    /// First matching log line, redacted; never raw log text.
    pub detail: String,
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

/// Raw inputs for [`build_bundle`].
pub(crate) struct DiagnosticsInput {
    /// Generation time as Unix seconds, recorded in `summary.txt`.
    pub generated_at_unix: i64,
    /// Application version string, recorded in `summary.txt`.
    pub app_version: String,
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

/// Computes the IEEE `CRC-32` used by the stored `ZIP` writer.
///
/// `crc32(b"123456789")` is `0xCBF4_3926`.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        let index = ((crc ^ u32::from(*byte)) & 0xFF) as usize;
        crc = CRC_TABLE[index] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Redacts sensitive material from text in a fixed, predictable order.
///
/// Roots are replaced with `<path>` longest first, including the variant
/// with `/` and `\` exchanged. Drive-letter and `POSIX` user profile
/// prefixes become `<user-home>`. Header credentials, sensitive
/// `key=value` and `key: value` tokens, and serial-like key values become
/// `<redacted>`; colon-separated hardware addresses become `<mac>` and
/// hyphenated identifiers become `<uuid>`. Finally, an uppercase serial
/// quoted in prose (`serial [number] [is] <value>`) becomes `<redacted>`.
/// The known gateway address `10.0.2.2` is not treated as secret by any
/// rule in this function.
pub(crate) fn redact_text(input: &str, roots: &[String]) -> String {
    let mut text = input.to_owned();
    for candidate in root_candidates(roots) {
        if text.contains(&candidate) {
            text = text.replace(&candidate, PATH_MARKER);
        }
    }
    text = scan_replace_patterns(&text, USER_HOME_MARKER, drive_user_home_len);
    text = scan_replace_patterns(&text, USER_HOME_MARKER, posix_user_home_len);
    text = redact_authorization_values(&text);
    text = redact_bearer_tokens(&text);
    // Recognized secret keys redact their value at any length (>= 1):
    // a short token is still a token.
    text = redact_key_values(&text, is_sensitive_key, 1);
    text = scan_replace_patterns(&text, MAC_MARKER, mac_len_at);
    text = scan_replace_patterns(&text, UUID_MARKER, uuid_len_at);
    text = redact_key_values(&text, is_serial_key, 1);
    text = redact_serial_phrase_values(&text);
    text
}

/// The text a "copy summary" action puts on the clipboard: the bundle's
/// summary passed through [`redact_text`] once more, so a summary built
/// under different roots (or a hand-built fixture) cannot leak a path or
/// credential that the current roots would scrub.
pub(crate) fn summary_for_clipboard(text: &str, roots: &[String]) -> String {
    redact_text(text, roots)
}

/// Recursively redacts values under sensitive object keys.
///
/// A key whose lowercase form contains `token`, `secret`, `password`,
/// `passwd`, `serial`, `uuid`, `mac`, `board`, `osk`, `authorization`, or
/// `cookie` has its complete value replaced by the string `"<redacted>"`.
/// This function is key-based only: callers that need path scrubbing inside
/// string values apply [`redact_text`] after serialization, as
/// [`build_bundle`] does.
pub(crate) fn redact_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if is_redacted_json_key(key) {
                    *item = Value::String(REDACTED.to_owned());
                } else {
                    redact_json(item);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json(item);
            }
        }
        _ => {}
    }
}

/// Returns `input` unchanged when it fits, or a whole-line head, the
/// truncation marker, and a whole-line tail when it does not.
///
/// The nominal head budget is one quarter of `max_bytes` and the nominal
/// tail budget is the remaining three quarters. The head end advances to
/// the next line boundary and the tail start retreats to a line start,
/// subject to the hard size bound: the result is at most
/// `max_bytes + TRUNCATION_MARKER.len()` bytes. When the line-boundary
/// cuts would exceed that bound, whole lines are dropped, tail first and
/// then head. A cut never splits a line or a UTF-8 character. Consequently
/// a single line longer than the available budgets can reduce to just the
/// marker line.
pub(crate) fn tail_text(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    if max_bytes == 0 {
        return TRUNCATION_MARKER.to_owned();
    }

    let head_budget = max_bytes / 4;
    let tail_budget = max_bytes - head_budget;
    let nominal_head = floor_boundary(input, head_budget);
    let mut head_end = next_line_end(input, nominal_head);
    let nominal_tail = floor_boundary(input, input.len() - tail_budget);
    let mut tail_start = line_start(input, nominal_tail);

    if head_end > tail_start {
        tail_start = line_start_at_or_after(input, head_end);
    }
    while head_end + (input.len() - tail_start) > max_bytes {
        if tail_start < input.len() {
            tail_start = next_line_end(input, tail_start);
        } else if head_end > 0 {
            head_end = previous_line_end(input, head_end);
        } else {
            break;
        }
    }

    let mut output =
        String::with_capacity(head_end + TRUNCATION_MARKER.len() + (input.len() - tail_start));
    output.push_str(&input[..head_end]);
    output.push_str(TRUNCATION_MARKER);
    output.push_str(&input[tail_start..]);
    output
}

/// Formats doctor findings as `[level] code: message` lines — the one
/// spelling shared by the GUI diagnostics export (from the stored
/// report) and the CLI export (from a fresh diagnosis), so the two
/// bundles cannot drift apart.
pub(crate) fn format_doctor_findings(findings: &[reims_platform::Finding]) -> Vec<String> {
    findings
        .iter()
        .map(|finding| {
            format!(
                "[{}] {}: {}",
                finding.level.label(),
                finding.code,
                finding.message
            )
        })
        .collect()
}

/// `GPU_DEVICE_LOST` substrings (lowercase), shared by [`analyze_logs`]
/// (body-wide) and the log view classifier (per line).
pub(crate) const DEVICE_LOST_TOKENS: &[&str] =
    &["device lost", "vkerror_device_lost", "vk_queue_submit2"];
/// `GPU_VULKAN_FLOOR` substrings (lowercase).
pub(crate) const GRAPHICS_FLOOR_TOKENS: &[&str] = &[
    "no physical device",
    "incompatible driver",
    "below the floor",
];
/// `WHPX_UNAVAILABLE` anchor: the hypervisor token.
pub(crate) const WHPX_TOKEN: &str = "whpx";
/// `WHPX_UNAVAILABLE` failure phrases paired with [`WHPX_TOKEN`].
pub(crate) const WHPX_FAILURE_TOKENS: &[&str] =
    &["not available", "failed", "0x80070057", "invalid parameter"];
/// `QMP_CLOSED` anchors: both must appear.
pub(crate) const QMP_TOKEN: &str = "qmp";
/// `QMP_CLOSED` second anchor.
pub(crate) const QMP_CLOSED_TOKEN: &str = "closed";
/// `HOST_MEMORY_LIMIT` token (detail-line form).
pub(crate) const HOST_MEMORY_TOKENS: &[&str] = &["limit-hostmemory"];
/// `HOST_MEMORY_LIMIT` display-sentence anchors: both must appear.
pub(crate) const HOST_MEMORY_DISPLAY_TOKENS: (&str, &str) =
    ("bytes of host memory", "would pass the consumer's limit");
/// `LOW_MEMORY_HINT` substrings (lowercase).
pub(crate) const LOW_MEMORY_TOKENS: &[&str] = &[
    "out of memory",
    "cannot allocate",
    "out-of-host-memory",
    "outofmemory",
    "error_out_of_host_memory",
    "calls answered as when memory runs out",
];

/// Whether one already-lowercased line carries any known failure signature
/// from the table above. The paired anchors (`whpx` + failure phrase,
/// `qmp` + `closed`, the host-memory display pair) must co-occur on the
/// same line here, unlike [`analyze_logs`]' body-wide pairing.
pub(crate) fn line_has_signature(lower: &str) -> bool {
    DEVICE_LOST_TOKENS.iter().any(|token| lower.contains(token))
        || GRAPHICS_FLOOR_TOKENS
            .iter()
            .any(|token| lower.contains(token))
        || (lower.contains(WHPX_TOKEN)
            && WHPX_FAILURE_TOKENS
                .iter()
                .any(|token| lower.contains(token)))
        || (lower.contains(QMP_TOKEN) && lower.contains(QMP_CLOSED_TOKEN))
        || HOST_MEMORY_TOKENS.iter().any(|token| lower.contains(token))
        || (lower.contains(HOST_MEMORY_DISPLAY_TOKENS.0)
            && lower.contains(HOST_MEMORY_DISPLAY_TOKENS.1))
        || LOW_MEMORY_TOKENS.iter().any(|token| lower.contains(token))
}

/// Scans log bodies for known failure signatures.
///
/// Returns at most one `CODE: sentence` line per signature, deduplicated by
/// code and ordered by the fixed signature list: device loss, graphics
/// floor, hypervisor availability, control-channel closure, host-memory
/// limit, then memory. The graphics-floor check is line-based and ignores
/// any line containing `precision`, which is a known false-positive context
/// for that wording.
pub(crate) fn analyze_logs(logs: &[(String, String)]) -> Vec<String> {
    let bodies: Vec<String> = logs.iter().map(|(_, body)| body.to_lowercase()).collect();
    let mut findings = Vec::new();

    if bodies
        .iter()
        .any(|body| DEVICE_LOST_TOKENS.iter().any(|token| body.contains(token)))
    {
        findings
            .push("GPU_DEVICE_LOST: The graphics device reported a device-lost error.".to_owned());
    }
    if bodies.iter().any(|body| {
        body.lines().any(|line| {
            !line.contains("precision")
                && GRAPHICS_FLOOR_TOKENS
                    .iter()
                    .any(|token| line.contains(token))
        })
    }) {
        findings.push(
            "GPU_VULKAN_FLOOR: No suitable graphics device or driver met the required floor."
                .to_owned(),
        );
    }
    if bodies.iter().any(|body| {
        body.contains(WHPX_TOKEN) && WHPX_FAILURE_TOKENS.iter().any(|token| body.contains(token))
    }) {
        findings
            .push("WHPX_UNAVAILABLE: Hypervisor acceleration was reported unavailable.".to_owned());
    }
    if bodies
        .iter()
        .any(|body| body.contains(QMP_TOKEN) && body.contains(QMP_CLOSED_TOKEN))
    {
        findings.push("QMP_CLOSED: The control channel closed while in use.".to_owned());
    }
    if bodies.iter().any(|body| {
        HOST_MEMORY_TOKENS.iter().any(|token| body.contains(token))
            || (body.contains(HOST_MEMORY_DISPLAY_TOKENS.0)
                && body.contains(HOST_MEMORY_DISPLAY_TOKENS.1))
    }) {
        findings.push(
            "HOST_MEMORY_LIMIT: An allocation was refused past the VM's host-memory limit, \
             which is derived from the guest RAM; raising the VM's RAM raises the limit."
                .to_owned(),
        );
    }
    if bodies
        .iter()
        .any(|body| LOW_MEMORY_TOKENS.iter().any(|token| body.contains(token)))
    {
        findings.push(
            "LOW_MEMORY_HINT: The logs suggest memory ran out or allocation failed.".to_owned(),
        );
    }

    findings
}

/// The first log line whose lowercase form satisfies `matches`, in log
/// order. The original (non-lowercased) line is returned.
fn first_matching_line<'a>(
    logs: &'a [(String, String)],
    matches: &dyn Fn(&str) -> bool,
) -> Option<&'a str> {
    logs.iter()
        .flat_map(|(_, body)| body.lines())
        .find(|line| matches(&line.to_lowercase()))
}

/// Scans log bodies for the same known signatures as [`analyze_logs`],
/// but returns structured findings: the signature code plus the first
/// matching log line, passed through [`redact_text`] with `roots` — the
/// detail is safe to show in a dialog, never raw log text. Codes, order
/// and matching rules (including the paired anchors and the `precision`
/// exclusion) mirror [`analyze_logs`] exactly; `analyze_logs` itself is
/// untouched so `findings.txt` cannot drift.
pub(crate) fn analyze_logs_detailed(
    logs: &[(String, String)],
    roots: &[String],
) -> Vec<LogFinding> {
    let bodies: Vec<String> = logs.iter().map(|(_, body)| body.to_lowercase()).collect();
    let mut findings: Vec<LogFinding> = Vec::new();
    let mut add = |code: &'static str, detail: Option<&str>| {
        if let Some(line) = detail {
            findings.push(LogFinding {
                code,
                detail: redact_text(line, roots),
            });
        }
    };

    if bodies
        .iter()
        .any(|body| DEVICE_LOST_TOKENS.iter().any(|token| body.contains(token)))
    {
        add(
            "GPU_DEVICE_LOST",
            first_matching_line(logs, &|lower| {
                DEVICE_LOST_TOKENS.iter().any(|token| lower.contains(token))
            }),
        );
    }
    if bodies.iter().any(|body| {
        body.lines().any(|line| {
            !line.contains("precision")
                && GRAPHICS_FLOOR_TOKENS
                    .iter()
                    .any(|token| line.contains(token))
        })
    }) {
        add(
            "GPU_VULKAN_FLOOR",
            first_matching_line(logs, &|lower| {
                !lower.contains("precision")
                    && GRAPHICS_FLOOR_TOKENS
                        .iter()
                        .any(|token| lower.contains(token))
            }),
        );
    }
    if bodies.iter().any(|body| {
        body.contains(WHPX_TOKEN) && WHPX_FAILURE_TOKENS.iter().any(|token| body.contains(token))
    }) {
        add(
            "WHPX_UNAVAILABLE",
            first_matching_line(logs, &|lower| lower.contains(WHPX_TOKEN)).or_else(|| {
                first_matching_line(logs, &|lower| {
                    WHPX_FAILURE_TOKENS
                        .iter()
                        .any(|token| lower.contains(token))
                })
            }),
        );
    }
    if bodies
        .iter()
        .any(|body| body.contains(QMP_TOKEN) && body.contains(QMP_CLOSED_TOKEN))
    {
        add(
            "QMP_CLOSED",
            first_matching_line(logs, &|lower| lower.contains(QMP_TOKEN))
                .or_else(|| first_matching_line(logs, &|lower| lower.contains(QMP_CLOSED_TOKEN))),
        );
    }
    if bodies.iter().any(|body| {
        HOST_MEMORY_TOKENS.iter().any(|token| body.contains(token))
            || (body.contains(HOST_MEMORY_DISPLAY_TOKENS.0)
                && body.contains(HOST_MEMORY_DISPLAY_TOKENS.1))
    }) {
        add(
            "HOST_MEMORY_LIMIT",
            first_matching_line(logs, &|lower| {
                HOST_MEMORY_TOKENS.iter().any(|token| lower.contains(token))
            })
            .or_else(|| {
                first_matching_line(logs, &|lower| lower.contains(HOST_MEMORY_DISPLAY_TOKENS.0))
            })
            .or_else(|| {
                first_matching_line(logs, &|lower| lower.contains(HOST_MEMORY_DISPLAY_TOKENS.1))
            }),
        );
    }
    if bodies
        .iter()
        .any(|body| LOW_MEMORY_TOKENS.iter().any(|token| body.contains(token)))
    {
        add(
            "LOW_MEMORY_HINT",
            first_matching_line(logs, &|lower| {
                LOW_MEMORY_TOKENS.iter().any(|token| lower.contains(token))
            }),
        );
    }

    findings
}

/// Builds the complete diagnostics bundle as deterministic stored `ZIP`
/// bytes.
///
/// Entry order is `summary.txt`, `doctor.txt`, `findings.txt`, optional
/// `vm.json`, then each log as `logs/<name>.log`. Log bodies are limited
/// to 512 KiB by [`tail_text`] before redaction. The summary entry count
/// and bundle byte total are computed to a fixed point so the recorded
/// total matches the returned bytes exactly.
#[allow(
    dead_code,
    reason = "pinned bundle-bytes contract; write paths use the detailed builder"
)]
pub(crate) fn build_bundle(input: &DiagnosticsInput) -> Vec<u8> {
    build_bundle_detailed(input).0
}

/// Builds the bundle and also reports its final entries (name and
/// post-processing size, in archive order). The bytes are exactly
/// [`build_bundle`]'s — this only surfaces the entries the finished
/// archive was written from, filtered the way [`zip_store`] filters them.
#[allow(
    dead_code,
    reason = "pinned detailed-entries contract; the write path reads entries from the shared builder"
)]
pub(crate) fn build_bundle_detailed(input: &DiagnosticsInput) -> (Vec<u8>, Vec<ExportEntry>) {
    let (zip, entries) = build_bundle_with_entries(input);
    let infos = entry_infos(&entries);
    (zip, infos)
}

/// The [`ExportEntry`] metadata of the entries [`zip_store`] would write:
/// storable entries only, capped at the format's entry count.
fn entry_infos(entries: &[ZipEntry]) -> Vec<ExportEntry> {
    entries
        .iter()
        .filter(|entry| is_storable_entry(entry))
        .take(usize::from(u16::MAX))
        .map(|entry| ExportEntry {
            name: entry.name.clone(),
            size: u64::try_from(entry.body.len()).unwrap_or(u64::MAX),
        })
        .collect()
}

/// The shared builder behind [`build_bundle`] and
/// [`build_bundle_detailed`]: returns the finished archive bytes together
/// with the final entries (summary first) they were written from.
fn build_bundle_with_entries(input: &DiagnosticsInput) -> (Vec<u8>, Vec<ZipEntry>) {
    // The log-signature findings are identical for every entry and every
    // fixed-point iteration: compute their text once here and pass it
    // into both builders instead of re-scanning the logs per entry.
    let findings_text = findings_text(input);
    let mut bundle_bytes = 0usize;
    let mut zip = Vec::new();
    let mut entries: Vec<ZipEntry> = Vec::new();
    for _ in 0..10 {
        let rest = build_rest(input, &findings_text);
        let accepted_rest = rest.iter().filter(|entry| is_storable_entry(entry)).count();
        let entry_count = (accepted_rest + 1).min(usize::from(u16::MAX));
        let summary = build_summary(input, entry_count, bundle_bytes, &findings_text);
        entries = Vec::with_capacity(entry_count);
        entries.push(summary);
        entries.extend(rest);
        zip = zip_store(&entries);
        if zip.len() == bundle_bytes {
            break;
        }
        bundle_bytes = zip.len();
    }
    (zip, entries)
}

/// Packs entries as a deterministic stored (uncompressed) `ZIP` archive.
///
/// Local headers, the central directory, and the end record are written
/// directly. The DOS timestamp is fixed at `1980-01-01 00:00`, the version
/// fields are `20`, external attributes are `0o644 << 16`, and no data
/// descriptors are emitted. Entries longer than `u32::MAX`, with names
/// longer than `u16::MAX`, or beyond the representable entry count are
/// skipped. The same entry sequence always produces the same bytes.
///
/// This writer is hand-rolled deliberately, not an oversight: bundles are
/// stored-only and bounded far below ZIP64 limits, the output must be
/// byte-identical across runs (and across dependency updates), and the
/// format surface needed here is ~70 lines pinned by tests — including an
/// independent parser in the test module, so reader and writer cannot
/// share a blind spot. Pulling in an archive crate would add its version
/// churn and feature tree (compression backends included by default) for
/// no behavioral gain at this size. Revisit only if bundles ever need
/// compression or ZIP64.
pub(crate) fn zip_store(entries: &[ZipEntry]) -> Vec<u8> {
    let mut prepared = Vec::new();
    for entry in entries {
        let Ok(size) = u32::try_from(entry.body.len()) else {
            continue;
        };
        if !is_storable_entry(entry) || prepared.len() >= usize::from(u16::MAX) {
            continue;
        }
        prepared.push(PreparedEntry {
            entry,
            size,
            crc: crc32(&entry.body),
        });
    }

    let mut output = Vec::new();
    let mut offsets = Vec::with_capacity(prepared.len());
    for item in &prepared {
        let name_len = u16::try_from(item.entry.name.len()).unwrap_or(u16::MAX);
        offsets.push(u32::try_from(output.len()).unwrap_or(u32::MAX));
        push_u32(&mut output, 0x0403_4B50);
        push_u16(&mut output, 20);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, DOS_DATE_1980_01_01);
        push_u32(&mut output, item.crc);
        push_u32(&mut output, item.size);
        push_u32(&mut output, item.size);
        push_u16(&mut output, name_len);
        push_u16(&mut output, 0);
        output.extend_from_slice(item.entry.name.as_bytes());
        output.extend_from_slice(&item.entry.body);
    }

    let central_offset = output.len();
    for (item, offset) in prepared.iter().zip(offsets.iter()) {
        let name_len = u16::try_from(item.entry.name.len()).unwrap_or(u16::MAX);
        push_u32(&mut output, 0x0201_4B50);
        push_u16(&mut output, 20);
        push_u16(&mut output, 20);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, DOS_DATE_1980_01_01);
        push_u32(&mut output, item.crc);
        push_u32(&mut output, item.size);
        push_u32(&mut output, item.size);
        push_u16(&mut output, name_len);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u16(&mut output, 0);
        push_u32(&mut output, 0o644u32 << 16);
        push_u32(&mut output, *offset);
        output.extend_from_slice(item.entry.name.as_bytes());
    }
    let central_size = output.len() - central_offset;

    let entry_count = u16::try_from(prepared.len()).unwrap_or(u16::MAX);
    push_u32(&mut output, 0x0605_4B50);
    push_u16(&mut output, 0);
    push_u16(&mut output, 0);
    push_u16(&mut output, entry_count);
    push_u16(&mut output, entry_count);
    push_u32(&mut output, u32::try_from(central_size).unwrap_or(u32::MAX));
    push_u32(
        &mut output,
        u32::try_from(central_offset).unwrap_or(u32::MAX),
    );
    push_u16(&mut output, 0);
    output
}

struct PreparedEntry<'a> {
    entry: &'a ZipEntry,
    size: u32,
    crc: u32,
}

fn is_storable_entry(entry: &ZipEntry) -> bool {
    u32::try_from(entry.body.len()).is_ok() && u16::try_from(entry.name.len()).is_ok()
}

fn push_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn flip_separators(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '/' => '\\',
            '\\' => '/',
            other => other,
        })
        .collect()
}

fn root_candidates(roots: &[String]) -> Vec<String> {
    let mut candidates = Vec::new();
    for root in roots {
        let core = root.trim_end_matches(['/', '\\']);
        if core.len() <= 1 || (core.len() == 2 && core.ends_with(':')) {
            continue;
        }
        for candidate in [core.to_owned(), flip_separators(core)] {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    candidates.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    candidates
}

fn push_next_char(input: &str, output: &mut String, index: usize) -> usize {
    match input[index..].chars().next() {
        Some(character) => {
            output.push(character);
            character.len_utf8()
        }
        None => 0,
    }
}

fn scan_replace_patterns(
    input: &str,
    marker: &str,
    match_len: fn(&[u8], usize) -> Option<usize>,
) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some(length) = match_len(bytes, index)
            && length > 0
        {
            output.push_str(marker);
            index += length;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn drive_user_home_len(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
        return None;
    }
    if !bytes
        .get(start)
        .is_some_and(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    if bytes.get(start + 1) != Some(&b':') {
        return None;
    }
    if !matches!(bytes.get(start + 2), Some(b'\\') | Some(b'/')) {
        return None;
    }
    let users = bytes.get(start + 3..start + 8)?;
    if !users.eq_ignore_ascii_case(b"Users") {
        return None;
    }
    if !matches!(bytes.get(start + 8), Some(b'\\') | Some(b'/')) {
        return None;
    }
    let name_start = start + 9;
    let mut end = name_start;
    while end < bytes.len()
        && !matches!(
            bytes[end],
            b'\\' | b'/' | b'"' | b'\'' | b'\t' | b'\n' | b'\r'
        )
    {
        end += 1;
    }
    (end > name_start).then_some(end - start)
}

fn posix_user_home_len(bytes: &[u8], start: usize) -> Option<usize> {
    for prefix in ["/Users/", "/home/"] {
        if bytes
            .get(start..start + prefix.len())
            .is_some_and(|window| window == prefix.as_bytes())
        {
            let name_start = start + prefix.len();
            let mut end = name_start;
            while end < bytes.len()
                && bytes[end] != b'/'
                && bytes[end] != b'"'
                && bytes[end] != b'\''
                && bytes[end] != b','
                && bytes[end] != b';'
                && !bytes[end].is_ascii_whitespace()
            {
                end += 1;
            }
            if end > name_start {
                return Some(end - start);
            }
        }
    }
    None
}

fn starts_with_ignore_case(bytes: &[u8], start: usize, prefix: &str) -> bool {
    bytes
        .get(start..start + prefix.len())
        .is_some_and(|window| window.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn has_word_boundary_before(bytes: &[u8], start: usize) -> bool {
    start == 0
        || !(bytes[start - 1].is_ascii_alphanumeric()
            || bytes[start - 1] == b'_'
            || bytes[start - 1] == b'-')
}

fn skip_spaces_tabs(bytes: &[u8], mut index: usize) -> usize {
    while matches!(bytes.get(index), Some(b' ') | Some(b'\t')) {
        index += 1;
    }
    index
}

fn authorization_range(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !has_word_boundary_before(bytes, start)
        || !starts_with_ignore_case(bytes, start, "authorization")
    {
        return None;
    }
    let mut index = skip_spaces_tabs(bytes, start + "authorization".len());
    if matches!(bytes.get(index), Some(b'"') | Some(b'\'')) {
        index = skip_spaces_tabs(bytes, index + 1);
    }
    if bytes.get(index) != Some(&b':') {
        return None;
    }
    let value_start = skip_spaces_tabs(bytes, index + 1);
    if value_start >= bytes.len() {
        return None;
    }
    let mut value_end = value_start;
    while value_end < bytes.len()
        && !matches!(bytes[value_end], b'\n' | b'\r' | b'"' | b'\'' | b';' | b',')
    {
        value_end += 1;
    }
    while value_end > value_start && matches!(bytes[value_end - 1], b' ' | b'\t') {
        value_end -= 1;
    }
    (value_end > value_start).then_some((value_start, value_end))
}

fn redact_authorization_values(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((value_start, value_end)) = authorization_range(bytes, index) {
            output.push_str(&input[index..value_start]);
            output.push_str(REDACTED);
            index = value_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn bearer_range(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !has_word_boundary_before(bytes, start) || !starts_with_ignore_case(bytes, start, "bearer") {
        return None;
    }
    let after_name = skip_spaces_tabs(bytes, start + "bearer".len());
    if after_name == start + "bearer".len() {
        return None;
    }
    let mut token_end = after_name;
    while token_end < bytes.len() && is_token_char(bytes[token_end]) {
        token_end += 1;
    }
    (token_end > after_name).then_some((after_name, token_end))
}

fn redact_bearer_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((token_start, token_end)) = bearer_range(bytes, index) {
            output.push_str(&input[index..token_start]);
            output.push_str(REDACTED);
            index = token_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn has_word_boundary_after(bytes: &[u8], index: usize) -> bool {
    bytes
        .get(index)
        .is_none_or(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-'))
}

fn serial_phrase_range(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !has_word_boundary_before(bytes, start) || !starts_with_ignore_case(bytes, start, "serial") {
        return None;
    }
    let after_serial = start + "serial".len();
    if !has_word_boundary_after(bytes, after_serial) {
        return None;
    }
    let mut index = skip_spaces_tabs(bytes, after_serial);
    if starts_with_ignore_case(bytes, index, "number")
        && has_word_boundary_after(bytes, index + "number".len())
    {
        index = skip_spaces_tabs(bytes, index + "number".len());
    }
    if starts_with_ignore_case(bytes, index, "is")
        && has_word_boundary_after(bytes, index + "is".len())
    {
        index = skip_spaces_tabs(bytes, index + "is".len());
    }
    if matches!(bytes.get(index), Some(b'"') | Some(b'\'')) {
        index += 1;
    }
    let value_start = index;
    let mut value_end = value_start;
    while value_end < bytes.len() && bytes[value_end].is_ascii_alphanumeric() {
        value_end += 1;
    }
    let value = &bytes[value_start..value_end];
    (value.len() >= 8
        && value
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && value.iter().any(|byte| byte.is_ascii_digit()))
    .then_some((value_start, value_end))
}

fn redact_serial_phrase_values(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((value_start, value_end)) = serial_phrase_range(bytes, index) {
            output.push_str(&input[index..value_start]);
            output.push_str(REDACTED);
            index = value_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn is_key_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("passwd")
}

fn is_serial_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if lower.contains("serial")
        || lower.contains("board-id")
        || lower.contains("board_id")
        || lower.contains("boardid")
    {
        return true;
    }
    lower
        .split(['_', '-', '.'])
        .any(|segment| matches!(segment, "mlb" | "rom" | "osk"))
}

fn key_value_range(bytes: &[u8], key_end: usize, minimum_len: usize) -> Option<(usize, usize)> {
    let mut index = skip_spaces_tabs(bytes, key_end);
    if matches!(bytes.get(index), Some(b'"') | Some(b'\'')) {
        index = skip_spaces_tabs(bytes, index + 1);
    }
    if !matches!(bytes.get(index), Some(b'=') | Some(b':')) {
        return None;
    }
    let value_start = skip_spaces_tabs(bytes, index + 1);
    if value_start >= bytes.len() {
        return None;
    }
    if matches!(bytes.get(value_start), Some(b'"') | Some(b'\'')) {
        let quote = bytes[value_start];
        let content_start = value_start + 1;
        let closing = bytes[content_start..]
            .iter()
            .position(|byte| *byte == quote)
            .map(|offset| content_start + offset)?;
        let content = &bytes[content_start..closing];
        if content.len() >= minimum_len && content.iter().all(|byte| is_token_char(*byte)) {
            return Some((content_start, closing));
        }
        return None;
    }
    let mut value_end = value_start;
    while value_end < bytes.len() && is_token_char(bytes[value_end]) {
        value_end += 1;
    }
    (value_end - value_start >= minimum_len).then_some((value_start, value_end))
}

fn redact_key_values(input: &str, is_sensitive: fn(&str) -> bool, minimum_len: usize) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if is_key_char(bytes[index]) && (index == 0 || !is_key_char(bytes[index - 1])) {
            let mut key_end = index;
            while key_end < bytes.len() && is_key_char(bytes[key_end]) {
                key_end += 1;
            }
            if is_sensitive(&input[index..key_end])
                && let Some((value_start, value_end)) = key_value_range(bytes, key_end, minimum_len)
            {
                output.push_str(&input[index..value_start]);
                output.push_str(REDACTED);
                index = value_end;
                continue;
            }
            output.push_str(&input[index..key_end]);
            index = key_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn mac_len_at(bytes: &[u8], start: usize) -> Option<usize> {
    let window = bytes.get(start..start + 17)?;
    if start > 0 && (bytes[start - 1].is_ascii_hexdigit() || bytes[start - 1] == b':') {
        return None;
    }
    if bytes
        .get(start + 17)
        .is_some_and(|byte| byte.is_ascii_hexdigit() || *byte == b':')
    {
        return None;
    }
    for (position, byte) in window.iter().enumerate() {
        if matches!(position, 2 | 5 | 8 | 11 | 14) {
            if *byte != b':' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(17)
}

fn uuid_len_at(bytes: &[u8], start: usize) -> Option<usize> {
    let window = bytes.get(start..start + 36)?;
    if start > 0 && (bytes[start - 1].is_ascii_hexdigit() || bytes[start - 1] == b'-') {
        return None;
    }
    if bytes
        .get(start + 36)
        .is_some_and(|byte| byte.is_ascii_hexdigit() || *byte == b'-')
    {
        return None;
    }
    for (position, byte) in window.iter().enumerate() {
        if matches!(position, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(36)
}

fn is_redacted_json_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "serial",
        "uuid",
        "mac",
        "board",
        "osk",
        "authorization",
        "cookie",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn floor_boundary(input: &str, index: usize) -> usize {
    let mut index = index.min(input.len());
    while index > 0 && !input.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn next_line_end(input: &str, start: usize) -> usize {
    let start = start.min(input.len());
    input.as_bytes()[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(input.len(), |offset| start + offset + 1)
}

fn line_start(input: &str, index: usize) -> usize {
    let index = index.min(input.len());
    input.as_bytes()[..index]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |position| position + 1)
}

fn line_start_at_or_after(input: &str, index: usize) -> usize {
    if index == 0 {
        return 0;
    }
    if index >= input.len() {
        return input.len();
    }
    if input.as_bytes()[index - 1] == b'\n' {
        index
    } else {
        next_line_end(input, index)
    }
}

fn previous_line_end(input: &str, end: usize) -> usize {
    if end == 0 {
        return 0;
    }
    let end = end.min(input.len());
    let limit = if input.as_bytes()[end - 1] == b'\n' {
        end - 1
    } else {
        end
    };
    input.as_bytes()[..limit]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |position| position + 1)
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
/// once per [`build_bundle`] and shared by both entry builders.
fn findings_text(input: &DiagnosticsInput) -> String {
    let findings = analyze_logs(&input.logs);
    if findings.is_empty() {
        "no known signatures matched".to_owned()
    } else {
        findings.join("\n")
    }
}

fn build_rest(input: &DiagnosticsInput, findings_text: &str) -> Vec<ZipEntry> {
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

fn build_summary(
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
        "app_version: {}\ngenerated_at_unix: {}\nentries: {}\nbundle_bytes: {}\nfindings:\n{}\ndoctor:\n{}\n",
        input.app_version,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct ParsedEntry {
        name: String,
        body: Vec<u8>,
        crc: u32,
        offset: usize,
        method: u16,
        version: u16,
        external_attrs: u32,
    }

    fn read_u16(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes(
            bytes[offset..offset + 2]
                .try_into()
                .expect("two-byte zip field in range"),
        )
    }

    fn read_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .expect("four-byte zip field in range"),
        )
    }

    fn parse_zip(bytes: &[u8]) -> Vec<ParsedEntry> {
        let mut entries = Vec::new();
        let mut offset = 0usize;
        while read_u32(bytes, offset) == 0x0403_4B50 {
            let version = read_u16(bytes, offset + 4);
            let method = read_u16(bytes, offset + 8);
            let crc = read_u32(bytes, offset + 14);
            let compressed_size = read_u32(bytes, offset + 18) as usize;
            let stored_size = read_u32(bytes, offset + 22) as usize;
            assert_eq!(
                compressed_size, stored_size,
                "stored entries have equal sizes"
            );
            let name_len = read_u16(bytes, offset + 26) as usize;
            let extra_len = read_u16(bytes, offset + 28) as usize;
            let name_start = offset + 30;
            let body_start = name_start + name_len + extra_len;
            let name =
                String::from_utf8_lossy(&bytes[name_start..name_start + name_len]).into_owned();
            let body = bytes[body_start..body_start + compressed_size].to_vec();
            entries.push(ParsedEntry {
                name,
                body,
                crc,
                offset,
                method,
                version,
                external_attrs: 0,
            });
            offset = body_start + compressed_size;
        }

        let central_offset = offset;
        let eocd_offset = bytes.len() - 22;
        assert_eq!(read_u32(bytes, eocd_offset), 0x0605_4B50);
        assert_eq!(read_u16(bytes, eocd_offset + 8) as usize, entries.len());
        assert_eq!(read_u16(bytes, eocd_offset + 10) as usize, entries.len());
        assert_eq!(
            read_u32(bytes, eocd_offset + 12) as usize,
            eocd_offset - central_offset
        );
        assert_eq!(read_u32(bytes, eocd_offset + 16) as usize, central_offset);
        assert_eq!(read_u16(bytes, eocd_offset + 20), 0);

        let mut central = central_offset;
        for entry in &mut entries {
            assert_eq!(read_u32(bytes, central), 0x0201_4B50);
            assert_eq!(read_u16(bytes, central + 6), 20);
            assert_eq!(read_u32(bytes, central + 16), entry.crc);
            entry.external_attrs = read_u32(bytes, central + 38);
            assert_eq!(read_u32(bytes, central + 42) as usize, entry.offset);
            let name_len = read_u16(bytes, central + 28) as usize;
            let extra_len = read_u16(bytes, central + 30) as usize;
            let comment_len = read_u16(bytes, central + 32) as usize;
            assert_eq!(
                &bytes[central + 46..central + 46 + name_len],
                entry.name.as_bytes()
            );
            central += 46 + name_len + extra_len + comment_len;
        }
        assert_eq!(central, eocd_offset);
        entries
    }

    fn contains_bytes(haystack: &[u8], needle: &str) -> bool {
        !needle.is_empty()
            && haystack
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
    }

    fn entry_names(entries: &[ParsedEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn crc32_matches_known_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn zip_store_round_trips_and_points_central_offsets_at_local_headers() {
        let entries = vec![
            ZipEntry {
                name: "a.txt".to_owned(),
                body: b"hello".to_vec(),
            },
            ZipEntry {
                name: "dir/b.log".to_owned(),
                body: Vec::new(),
            },
            ZipEntry {
                name: "bin.dat".to_owned(),
                body: vec![0, 255, 10],
            },
        ];
        let zip = zip_store(&entries);
        assert_eq!(zip, zip_store(&entries), "zip output must be deterministic");

        let parsed = parse_zip(&zip);
        assert_eq!(parsed.len(), entries.len());
        for (parsed_entry, original) in parsed.iter().zip(entries.iter()) {
            assert_eq!(parsed_entry.name, original.name);
            assert_eq!(parsed_entry.body, original.body);
            assert_eq!(parsed_entry.crc, crc32(&original.body));
            assert_eq!(parsed_entry.method, 0);
            assert_eq!(parsed_entry.version, 20);
            assert_eq!(parsed_entry.external_attrs, 0o644u32 << 16);
        }
    }

    #[test]
    fn redact_text_replaces_roots_longest_first_in_both_separator_styles() {
        let roots = vec![
            "C:\\Users\\alice".to_owned(),
            "C:\\Users\\alice\\app".to_owned(),
        ];
        let input = "C:\\Users\\alice\\app\\log.txt C:/Users/alice/app/log.txt \
                     C:\\Users\\alice\\other.txt";
        assert_eq!(
            redact_text(input, &roots),
            "<path>\\log.txt <path>/log.txt <path>\\other.txt"
        );
    }

    #[test]
    fn redact_text_replaces_user_profiles() {
        assert_eq!(
            redact_text("D:\\Users\\bob\\Docs\\f.txt", &[]),
            "<user-home>\\Docs\\f.txt"
        );
        assert_eq!(
            redact_text("/home/carol/code/x /Users/dave/code/y", &[]),
            "<user-home>/code/x <user-home>/code/y"
        );
    }

    #[test]
    fn redact_text_replaces_header_and_key_credentials() {
        assert_eq!(redact_text("Bearer abcDEF123456", &[]), "Bearer <redacted>");
        assert_eq!(
            redact_text("Authorization: Bearer abcDEF123456", &[]),
            "Authorization: <redacted>"
        );
        let input = "api_token=abcdef1234567890 password: hunter2hunter2 \
                     secret=\"s3cr3tvalue99\" passwd=passwdvalue123";
        let output = redact_text(input, &[]);
        assert_eq!(
            output,
            "api_token=<redacted> password: <redacted> secret=\"<redacted>\" \
             passwd=<redacted>"
        );
        assert!(!output.contains("abcdef1234567890"));
        assert!(!output.contains("hunter2hunter2"));
        assert!(!output.contains("s3cr3tvalue99"));
        assert!(!output.contains("passwdvalue123"));
        // Recognized secret keys redact regardless of value length.
        assert_eq!(redact_text("token=abc123", &[]), "token=<redacted>");
    }

    #[test]
    fn redact_text_replaces_mac_and_uuid_values() {
        assert_eq!(
            redact_text(
                "aa:bb:cc:dd:ee:ff 123e4567-e89b-12d3-a456-426614174000",
                &[]
            ),
            "<mac> <uuid>"
        );
    }

    #[test]
    fn redact_text_replaces_serial_like_values_and_keeps_gateway() {
        let input = "serial=ABC123456 MLB: C02XYZ1234 ROM=ROM12345 \
                     osk=oskvalue123 board-id=BD12345678 from=somewhere123 host=10.0.2.2";
        let output = redact_text(input, &[]);
        assert_eq!(
            output,
            "serial=<redacted> MLB: <redacted> ROM=<redacted> \
             osk=<redacted> board-id=<redacted> from=somewhere123 host=10.0.2.2"
        );
    }

    #[test]
    fn redact_text_replaces_serial_phrase_values() {
        for (input, expected) in [
            ("its serial is C02FDGY9PN5T", "its serial is <redacted>"),
            (
                "serial number is C02FDGY9PN5T",
                "serial number is <redacted>",
            ),
            ("serial number C02FDGY9PN5T", "serial number <redacted>"),
            ("serial is \"C02FDGY9PN5T\"", "serial is \"<redacted>\""),
            ("serial is 'C02FDGY9PN5T'", "serial is '<redacted>'"),
            ("SERIAL IS C02FDGY9PN5T", "SERIAL IS <redacted>"),
            ("serial is ABC12345", "serial is <redacted>"),
        ] {
            assert_eq!(redact_text(input, &[]), expected, "{input}");
        }
        for input in [
            "serial is unavailable",
            "serial is unknown",
            "serial is not set",
            "serial is ABC123",
            "serial is c02fdgy9pn5t",
            "serial is ABCDEFGH",
        ] {
            assert_eq!(redact_text(input, &[]), input, "{input}");
        }
    }

    /// Regression `local/112`: a diagnostics bundle leaked a serial number
    /// written as prose (`its serial is …`) because only `key=value` forms
    /// were redacted.
    #[test]
    fn regression_local_112() {
        let input = DiagnosticsInput {
            generated_at_unix: 1_700_000_000,
            app_version: "9.9.9-test".to_owned(),
            config_json: None,
            doctor_findings: Vec::new(),
            logs: vec![(
                "serial".to_owned(),
                "guest log: its serial is C02FDGY9PN5T\n".to_owned(),
            )],
            roots: Vec::new(),
        };

        let bundle = build_bundle(&input);
        assert!(
            !contains_bytes(&bundle, "C02FDGY9PN5T"),
            "bundle must not contain the serial value"
        );
        let parsed = parse_zip(&bundle);
        let mut found_redacted_phrase = false;
        for entry in &parsed {
            assert!(
                !contains_bytes(&entry.body, "C02FDGY9PN5T"),
                "entry {} must not contain the serial value",
                entry.name
            );
            if String::from_utf8_lossy(&entry.body).contains("its serial is <redacted>") {
                found_redacted_phrase = true;
            }
        }
        assert!(
            found_redacted_phrase,
            "an entry must keep the redacted phrase"
        );
    }

    #[test]
    fn redact_json_replaces_sensitive_keys_recursively() {
        let mut value = serde_json::json!({
            "outer": {
                "api_token": "abc",
                "count": 3,
                "session": {"cookie": "xyz"}
            },
            "list": [
                {"password": "pw"},
                {"nested": {"serial": "sn", "machine": "m1", "keep": "yes"}}
            ],
            "token": {"whole": "value"},
            "name": "keep"
        });
        redact_json(&mut value);
        assert_eq!(value["outer"]["api_token"], "<redacted>");
        assert_eq!(value["outer"]["count"], 3);
        assert_eq!(value["outer"]["session"]["cookie"], "<redacted>");
        assert_eq!(value["list"][0]["password"], "<redacted>");
        assert_eq!(value["list"][1]["nested"]["serial"], "<redacted>");
        assert_eq!(value["list"][1]["nested"]["machine"], "<redacted>");
        assert_eq!(value["list"][1]["nested"]["keep"], "yes");
        assert_eq!(value["token"], "<redacted>");
        assert_eq!(value["name"], "keep");
    }

    #[test]
    fn tail_text_keeps_short_and_exact_inputs() {
        assert_eq!(tail_text("short\n", 100), "short\n");
        assert_eq!(tail_text("12345", 5), "12345");
        assert_eq!(tail_text("", 0), "");
    }

    #[test]
    fn tail_text_truncates_on_line_boundaries_within_size_bound() {
        let mut input = String::new();
        for index in 0..100 {
            input.push_str(&format!("line-{index:03}\n"));
        }
        let max_bytes = 90;
        let output = tail_text(&input, max_bytes);
        assert!(output.len() <= max_bytes + TRUNCATION_MARKER.len());
        assert!(output.contains(TRUNCATION_MARKER));

        let marker_at = output.find(TRUNCATION_MARKER).expect("marker present");
        let head = &output[..marker_at];
        let tail = &output[marker_at + TRUNCATION_MARKER.len()..];
        assert!(!head.is_empty());
        assert!(!tail.is_empty());
        assert!(input.starts_with(head), "head must be a whole-line prefix");
        assert!(input.ends_with(tail), "tail must be a whole-line suffix");
        assert!(head.ends_with('\n'));
        let tail_start = input.len() - tail.len();
        assert!(tail_start == 0 || input.as_bytes()[tail_start - 1] == b'\n');
        assert!(
            head.len() + tail.len() < input.len(),
            "middle must be omitted"
        );
    }

    #[test]
    fn tail_text_handles_long_lines_unicode_and_zero_budget() {
        let long_line = "a".repeat(500);
        assert_eq!(tail_text(&long_line, 100), TRUNCATION_MARKER);
        assert_eq!(tail_text("anything", 0), TRUNCATION_MARKER);

        let mut unicode = String::new();
        for index in 0..80 {
            unicode.push_str(&format!("café line {index}\n"));
        }
        let output = tail_text(&unicode, 100);
        assert!(output.len() <= 100 + TRUNCATION_MARKER.len());
        let marker_at = output.find(TRUNCATION_MARKER).expect("marker present");
        let head = &output[..marker_at];
        let tail = &output[marker_at + TRUNCATION_MARKER.len()..];
        assert!(unicode.starts_with(head));
        assert!(unicode.ends_with(tail));
        assert!(head.is_empty() || head.ends_with('\n'));
    }

    #[test]
    fn analyze_logs_reports_each_code_once_in_fixed_order() {
        let logs = vec![
            (
                "a.log".to_owned(),
                "low: out of memory\nwhpx failed with invalid parameter\n\
                 qmp channel closed\nLimit-HostMemory refused\ncannot allocate again"
                    .to_owned(),
            ),
            (
                "b.log".to_owned(),
                "device lost and vkerror_device_lost again".to_owned(),
            ),
            ("c.log".to_owned(), "No physical device found".to_owned()),
        ];
        let findings = analyze_logs(&logs);
        let codes: Vec<&str> = findings
            .iter()
            .map(|line| line.split(':').next().unwrap_or_default())
            .collect();
        assert_eq!(
            codes,
            vec![
                "GPU_DEVICE_LOST",
                "GPU_VULKAN_FLOOR",
                "WHPX_UNAVAILABLE",
                "QMP_CLOSED",
                "HOST_MEMORY_LIMIT",
                "LOW_MEMORY_HINT"
            ]
        );
        assert!(findings.iter().all(|line| line.contains(": ")));
    }

    #[test]
    fn analyze_logs_reports_host_memory_limit_for_token_and_display_forms() {
        // Detail-line token (`Limit-HostMemory`, `Limit(HostMemory { ... })`
        // in Debug spelling): reported as HOST_MEMORY_LIMIT, on its own.
        let token = vec![(
            "qemu.log".to_owned(),
            "warn: Limit-HostMemory { held: 4096, len: 8192, limit: 16384 }".to_owned(),
        )];
        let findings = analyze_logs(&token);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].starts_with("HOST_MEMORY_LIMIT:"));
        assert!(
            findings[0].contains("guest RAM") && findings[0].contains("raising the VM's RAM"),
            "{}",
            findings[0]
        );

        // The token alongside a low-memory form reports both, in fixed
        // order (host-memory limit first) -- not only LOW_MEMORY_HINT.
        let both = vec![(
            "qemu.log".to_owned(),
            "out-of-host-memory; Limit-HostMemory refused".to_owned(),
        )];
        let findings = analyze_logs(&both);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings[0].starts_with("HOST_MEMORY_LIMIT:"));
        assert!(findings[1].starts_with("LOW_MEMORY_HINT:"));

        // Display sentence: both halves of the refusal wording, no token.
        let display = vec![(
            "qemu.log".to_owned(),
            "the runtime holds 4096 bytes of host memory, and 8192 more \
             would pass the consumer's limit of 16384"
                .to_owned(),
        )];
        let findings = analyze_logs(&display);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].starts_with("HOST_MEMORY_LIMIT:"));
    }

    #[test]
    fn analyze_logs_reports_low_memory_for_os_oom_forms() {
        for trigger in [
            "out-of-host-memory",
            "outofmemory",
            "error_out_of_host_memory",
            "calls answered as when memory runs out",
            "out of memory",
            "cannot allocate",
        ] {
            let logs = vec![("qemu.log".to_owned(), format!("engine: {trigger}"))];
            let findings = analyze_logs(&logs);
            assert_eq!(findings.len(), 1, "{trigger}: {findings:?}");
            assert!(
                findings[0].starts_with("LOW_MEMORY_HINT:"),
                "{trigger}: {}",
                findings[0]
            );
        }
    }

    #[test]
    fn analyze_logs_ignores_counts_telemetry_codes() {
        // Counts telemetry alone is not a failure signature.
        let logs = vec![(
            "qemu.log".to_owned(),
            "rt-host-bytes-most 123\nrt-submit-barriers 4\n\
             rt-idle-frees-host 2\nrt-refused-limit 1"
                .to_owned(),
        )];
        assert!(analyze_logs(&logs).is_empty());
    }

    #[test]
    fn analyze_logs_ignores_precision_lines_for_graphics_floor() {
        let excluded = vec![(
            "x.log".to_owned(),
            "precision report: no physical device and below the floor".to_owned(),
        )];
        assert!(analyze_logs(&excluded).is_empty());

        let included = vec![(
            "x.log".to_owned(),
            "precision report: no physical device\nINCOMPATIBLE DRIVER".to_owned(),
        )];
        let findings = analyze_logs(&included);
        assert_eq!(findings.len(), 1);
        assert!(findings[0].starts_with("GPU_VULKAN_FLOOR:"));
    }

    #[test]
    fn analyze_logs_returns_empty_when_nothing_matches() {
        assert!(analyze_logs(&[]).is_empty());
        let logs = vec![("a.log".to_owned(), "ordinary startup complete".to_owned())];
        assert!(analyze_logs(&logs).is_empty());
    }

    #[test]
    fn build_bundle_contains_expected_entries_without_secrets_or_roots() {
        let root = "C:\\Users\\alice\\PrivateApp".to_owned();
        let input = DiagnosticsInput {
            generated_at_unix: 1_700_000_000,
            app_version: "9.9.9-test".to_owned(),
            config_json: Some(serde_json::json!({
                "api_token": "TOPSECRETVALUE",
                "nested": {
                    "path": "C:\\Users\\alice\\PrivateApp\\vm.json",
                    "serial": "SERIALSECRET"
                },
                "keep": "yes"
            })),
            doctor_findings: vec![format!(
                "doctor saw {root}\\thing and Bearer BEARERSECRET123"
            )],
            logs: vec![(
                "app".to_owned(),
                format!(
                    "device lost at {root}\\vms\\x\nBearer LOGSECRET123456\n\
                     serial=LOGSECRETSERIAL\nplain tail line\n"
                ),
            )],
            roots: vec![root.clone()],
        };

        let bundle = build_bundle(&input);
        // Deterministic: the same input always produces the same bytes.
        assert_eq!(build_bundle(&input), bundle);
        for secret in [
            "TOPSECRETVALUE",
            "SERIALSECRET",
            "BEARERSECRET123",
            "LOGSECRET123456",
            "LOGSECRETSERIAL",
            "alice",
            "PrivateApp",
        ] {
            assert!(
                !contains_bytes(&bundle, secret),
                "bundle must not contain {secret}"
            );
        }
        assert!(!contains_bytes(&bundle, &root.replace('\\', "/")));

        let parsed = parse_zip(&bundle);
        assert_eq!(
            entry_names(&parsed),
            vec![
                "summary.txt",
                "doctor.txt",
                "findings.txt",
                "vm.json",
                "logs/app.log"
            ]
        );

        let summary = String::from_utf8_lossy(&parsed[0].body).into_owned();
        assert!(summary.contains("app_version: 9.9.9-test"));
        assert!(summary.contains("generated_at_unix: 1700000000"));
        assert!(summary.contains("entries: 5"));
        assert!(summary.contains(&format!("bundle_bytes: {}", bundle.len())));
        assert!(summary.contains("GPU_DEVICE_LOST:"));
        assert!(summary.contains("Bearer <redacted>"));
        assert!(summary.contains("<path>"));

        let doctor = String::from_utf8_lossy(&parsed[1].body).into_owned();
        assert!(doctor.contains("Bearer <redacted>"));
        assert!(doctor.contains("<path>"));

        let findings = String::from_utf8_lossy(&parsed[2].body).into_owned();
        assert!(findings.contains("GPU_DEVICE_LOST:"));

        let vm_json = String::from_utf8_lossy(&parsed[3].body).into_owned();
        assert!(vm_json.contains("\"keep\": \"yes\""));
        assert!(vm_json.contains("<redacted>"));
        assert!(vm_json.contains("<path>"));

        let log_body = String::from_utf8_lossy(&parsed[4].body).into_owned();
        assert!(log_body.contains("Bearer <redacted>"));
        assert!(log_body.contains("serial=<redacted>"));
        assert!(log_body.contains("plain tail line"));
    }

    #[test]
    fn write_export_creates_parent_dirs_and_round_trips_through_parse_zip() {
        let directory = tempfile::tempdir().expect("temp dir");
        let target = directory.path().join("nested/deep/bundle.zip");
        let written = write_export(
            directory.path(),
            &target,
            1_700_000_000,
            vec![String::from("finding one")],
            vec![(String::from("qemu"), String::from("log line\n"))],
            Some(serde_json::json!({ "keep": "yes" })),
        )
        .expect("write export");
        let bytes = std::fs::read(&target).expect("read export");
        assert_eq!(written, bytes.len(), "the returned count is the file size");

        let parsed = parse_zip(&bytes);
        assert_eq!(
            entry_names(&parsed),
            vec![
                "summary.txt",
                "doctor.txt",
                "findings.txt",
                "vm.json",
                "logs/qemu.log"
            ]
        );
        let vm_json = String::from_utf8_lossy(&parsed[3].body).into_owned();
        assert!(vm_json.contains("\"keep\": \"yes\""), "{vm_json}");
        let log_body = String::from_utf8_lossy(&parsed[4].body).into_owned();
        assert!(log_body.contains("log line"), "{log_body}");
    }

    #[test]
    fn build_bundle_detailed_entries_match_the_zip_and_stay_deterministic() {
        let input = DiagnosticsInput {
            generated_at_unix: 1_700_000_000,
            app_version: "9.9.9-test".to_owned(),
            config_json: Some(serde_json::json!({ "keep": "yes" })),
            doctor_findings: vec![String::from("[ok] host: fine")],
            logs: vec![(
                "qemu".to_owned(),
                "device lost here\nordinary line\n".to_owned(),
            )],
            roots: vec![String::from("C:\\Users\\alice\\PrivateApp")],
        };

        let (bundle, entries) = build_bundle_detailed(&input);
        // The detailed bytes are the plain builder's bytes, every time.
        assert_eq!(bundle, build_bundle(&input));
        assert_eq!(
            build_bundle_detailed(&input),
            (bundle.clone(), entries.clone())
        );

        let parsed = parse_zip(&bundle);
        assert_eq!(parsed.len(), entries.len());
        for (parsed_entry, info) in parsed.iter().zip(entries.iter()) {
            assert_eq!(parsed_entry.name, info.name);
            assert_eq!(parsed_entry.body.len() as u64, info.size);
        }
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "summary.txt",
                "doctor.txt",
                "findings.txt",
                "vm.json",
                "logs/qemu.log"
            ]
        );
    }

    #[test]
    fn write_export_detailed_outcome_matches_the_written_archive() {
        let directory = tempfile::tempdir().expect("temp dir");
        let target = directory.path().join("reports/bundle.zip");
        let outcome = write_export_detailed(
            directory.path(),
            &target,
            1_700_000_000,
            vec![String::from("finding one")],
            vec![(
                String::from("qemu"),
                String::from("device lost: serial is C02FDGY9PN5T token=TOPSECRETVALUE99\nplain\n"),
            )],
            Some(serde_json::json!({ "keep": "yes" })),
        )
        .expect("write detailed export");

        let bytes = std::fs::read(&target).expect("read export");
        assert_eq!(outcome.path, target);
        assert_eq!(outcome.bytes, bytes.len() as u64);
        // write_export stays a byte-identical thin wrapper.
        let plain_target = directory.path().join("reports/plain.zip");
        let plain_bytes = write_export(
            directory.path(),
            &plain_target,
            1_700_000_000,
            vec![String::from("finding one")],
            vec![(
                String::from("qemu"),
                String::from("device lost: serial is C02FDGY9PN5T token=TOPSECRETVALUE99\nplain\n"),
            )],
            Some(serde_json::json!({ "keep": "yes" })),
        )
        .expect("write plain export");
        assert_eq!(plain_bytes, bytes.len());
        assert_eq!(std::fs::read(&plain_target).expect("read plain"), bytes);

        let parsed = parse_zip(&bytes);
        let zip_names: Vec<&str> = entry_names(&parsed);
        let info_names: Vec<&str> = outcome
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(zip_names, info_names);
        for (parsed_entry, info) in parsed.iter().zip(outcome.entries.iter()) {
            assert_eq!(parsed_entry.body.len() as u64, info.size);
        }

        let summary_in_zip = String::from_utf8_lossy(&parsed[0].body).into_owned();
        assert_eq!(outcome.summary_text, summary_in_zip);
        assert!(outcome.summary_text.contains("entries: 5"));

        // The signature line carried a serial phrase and a token: the
        // finding's detail must show the redactions, never the secrets.
        assert_eq!(outcome.log_findings.len(), 1);
        let finding = &outcome.log_findings[0];
        assert_eq!(finding.code, "GPU_DEVICE_LOST");
        assert!(finding.detail.contains("device lost"), "{}", finding.detail);
        assert!(finding.detail.contains("<redacted>"), "{}", finding.detail);
        assert!(
            !finding.detail.contains("C02FDGY9PN5T"),
            "{}",
            finding.detail
        );
        assert!(
            !finding.detail.contains("TOPSECRETVALUE99"),
            "{}",
            finding.detail
        );
        assert!(!outcome.summary_text.contains("TOPSECRETVALUE99"));
    }

    #[test]
    fn summary_for_clipboard_redacts_secrets_and_roots() {
        let text = "serial is C02FDGY9PN5T token=TOPSECRETVALUE99 \
                    at C:\\Users\\alice\\PrivateApp\\reports\\x.zip";
        let copied = summary_for_clipboard(text, &[String::from("C:\\Users\\alice\\PrivateApp")]);
        assert!(!copied.contains("C02FDGY9PN5T"), "{copied}");
        assert!(!copied.contains("TOPSECRETVALUE99"), "{copied}");
        assert!(!copied.contains("alice"), "{copied}");
        assert!(copied.contains("<redacted>"), "{copied}");
        assert!(copied.contains("<path>"), "{copied}");
    }

    #[test]
    fn build_bundle_without_config_uses_findings_fallback() {
        let input = DiagnosticsInput {
            generated_at_unix: 42,
            app_version: "1.0.0".to_owned(),
            config_json: None,
            doctor_findings: Vec::new(),
            logs: Vec::new(),
            roots: Vec::new(),
        };
        let bundle = build_bundle(&input);
        let parsed = parse_zip(&bundle);
        assert_eq!(
            entry_names(&parsed),
            vec!["summary.txt", "doctor.txt", "findings.txt"]
        );
        let findings = String::from_utf8_lossy(&parsed[2].body).into_owned();
        assert_eq!(findings, "no known signatures matched");
    }

    #[test]
    fn log_paths_match_collect_logs_locations() {
        let root = std::path::Path::new("portable");
        let paths = log_paths(root, "macos-tahoe");
        assert_eq!(
            paths.vm_launch,
            root.join("vms").join("macos-tahoe").join("vm-launch.log")
        );
        assert_eq!(
            paths.qemu,
            root.join("reims-ctl")
                .join("vms")
                .join("macos-tahoe")
                .join("logs")
                .join("qemu.log")
        );
        assert_eq!(
            paths.serial,
            root.join("reims-ctl")
                .join("vms")
                .join("macos-tahoe")
                .join("logs")
                .join("serial.log")
        );
    }

    #[test]
    fn collect_logs_reads_the_logs_segment_in_order() {
        let directory = tempfile::tempdir().expect("temp dir");
        let paths = log_paths(directory.path(), "testvm");
        for (path, text) in [
            (&paths.vm_launch, "launch output"),
            (&paths.qemu, "qemu output"),
            (&paths.serial, "serial output"),
        ] {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("log parent");
            }
            std::fs::write(path, text).expect("seed log");
        }
        let logs = collect_logs(directory.path(), "testvm");
        let names: Vec<&str> = logs.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["vm-launch", "qemu", "serial"]);
        assert_eq!(logs[1].1, "qemu output");
    }

    #[test]
    fn initial_tail_aligns_to_a_line_boundary_and_reads_the_end() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("qemu.log");
        std::fs::write(&path, "first line\nsecond line\nthird\n").expect("seed");
        // Window starts mid-"first line": the partial line is dropped.
        let read = initial_tail(&path, 20);
        assert_eq!(read.file_size, 29);
        assert_eq!(String::from_utf8_lossy(&read.bytes), "second line\nthird\n");
        assert_eq!(read.start + read.bytes.len() as u64, read.file_size);

        let whole = initial_tail(&path, 4096);
        assert_eq!(whole.start, 0);
        assert_eq!(whole.bytes.len(), 29);

        let missing = initial_tail(&directory.path().join("nope.log"), 4096);
        assert_eq!(missing.file_size, 0);
        assert!(missing.bytes.is_empty());
    }

    #[test]
    fn tail_chunk_reads_from_offset_capped_and_reports_size() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("qemu.log");
        std::fs::write(&path, b"abcdefghij").expect("seed");
        let read = tail_chunk(&path, 4, 3);
        assert_eq!(read.bytes, b"efg");
        assert_eq!(read.file_size, 10);
        let past_end = tail_chunk(&path, 10, 3);
        assert!(past_end.bytes.is_empty());
        assert_eq!(past_end.file_size, 10);
        let missing = tail_chunk(&directory.path().join("nope.log"), 5, 3);
        assert_eq!(missing.file_size, 0);
        assert!(missing.bytes.is_empty());
    }
}
