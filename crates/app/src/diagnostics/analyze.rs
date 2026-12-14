//! Known log-signature detection for diagnostics bundles.
//!
//! Token tables and the body-wide / per-line scanners that turn raw log
//! text into stable signature codes (plus, for the detailed form, the
//! first matching line after redaction).

use super::redact::redact_text;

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
