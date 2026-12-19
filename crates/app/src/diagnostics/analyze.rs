//! Known log-signature detection for diagnostics bundles.
//!
//! The dictionary is the embedded `signatures.json` document below: a
//! [`SignatureCatalog`] from `reims-core`, decoded and compiled once on
//! first use. The scanners here turn raw log text into stable signature
//! codes; the rules themselves (pattern, matching scope, exclusions and
//! the user sentence) all come from the catalog, not from Rust tables.

use std::path::Path;
use std::sync::OnceLock;

use reims_core::contracts::signatures::{CompiledCatalog, CompiledSignature, Scope};
use reims_core::contracts::{ContractError, SignatureCatalog, parse_json};

use super::redact::redact_text;

/// The launcher's crash-signature dictionary, a `signatures.json`
/// document decoded through [`SignatureCatalog`]: `id` is the finding
/// code, `pattern` the regular expression, `advice` the sentence written
/// to `findings.txt`, `severity` its presentation, and the optional
/// `scope` / `excludes` the matching window and its false-positive guards.
///
/// Patterns match lowercase text: the scanners lowercase log bodies first.
const SIGNATURES_JSON: &str = r#"{
  "schema_version": 1,
  "signatures": [
    {
      "id": "GPU_DEVICE_LOST",
      "pattern": "device lost|vkerror_device_lost|vk_queue_submit2",
      "advice": "The graphics device reported a device-lost error.",
      "severity": "critical"
    },
    {
      "id": "GPU_VULKAN_FLOOR",
      "pattern": "no physical device|incompatible driver|below the floor",
      "advice": "No suitable graphics device or driver met the required floor.",
      "severity": "warning",
      "scope": "line",
      "excludes": ["precision"]
    },
    {
      "id": "WHPX_UNAVAILABLE",
      "pattern": "whpx[\\s\\S]*(not available|failed|0x80070057|invalid parameter)|(not available|failed|0x80070057|invalid parameter)[\\s\\S]*whpx",
      "advice": "Hypervisor acceleration was reported unavailable.",
      "severity": "warning"
    },
    {
      "id": "QMP_CLOSED",
      "pattern": "qmp[\\s\\S]*closed|closed[\\s\\S]*qmp",
      "advice": "The control channel closed while in use.",
      "severity": "warning"
    },
    {
      "id": "HOST_MEMORY_LIMIT",
      "pattern": "limit-hostmemory|bytes of host memory[\\s\\S]*would pass the consumer's limit|would pass the consumer's limit[\\s\\S]*bytes of host memory",
      "advice": "An allocation was refused past the VM's host-memory limit, which is derived from the guest RAM; raising the VM's RAM raises the limit.",
      "severity": "warning"
    },
    {
      "id": "LOW_MEMORY_HINT",
      "pattern": "out of memory|cannot allocate|out-of-host-memory|outofmemory|error_out_of_host_memory|calls answered as when memory runs out",
      "advice": "The logs suggest memory ran out or allocation failed.",
      "severity": "info"
    }
  ]
}"#;

/// The compiled dictionary, decoded from [`SIGNATURES_JSON`] on first use.
static CATALOG: OnceLock<CompiledCatalog> = OnceLock::new();

/// The launcher's compiled signature dictionary.
fn catalog() -> &'static CompiledCatalog {
    CATALOG.get_or_init(embedded_catalog)
}

#[expect(
    clippy::expect_used,
    reason = "the embedded catalog is a constant covered by unit tests"
)]
fn embedded_catalog() -> CompiledCatalog {
    decode_catalog(SIGNATURES_JSON).expect("embedded signatures.json is valid")
}

fn decode_catalog(raw: &str) -> Result<CompiledCatalog, ContractError> {
    parse_json::<SignatureCatalog>(raw, Path::new("signatures.json"))?.compile()
}

/// One known log signature matched in the exported logs: its stable code
/// (one of the six catalog codes) and the first matching log line, already
/// passed through [`redact_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogFinding {
    /// Signature code, for example `GPU_DEVICE_LOST`.
    pub code: &'static str,
    /// First matching log line, redacted; never raw log text.
    pub detail: String,
}

/// Whether one already-lowercased line carries any known failure signature
/// from the catalog. Paired anchors (`whpx` + failure phrase, `qmp` +
/// `closed`, the host-memory display pair) must co-occur on the same line
/// here, unlike [`analyze_logs`]' body-wide pairing.
pub(crate) fn line_has_signature(lower: &str) -> bool {
    line_has_signature_in(catalog(), lower)
}

fn line_has_signature_in(catalog: &'static CompiledCatalog, lower: &str) -> bool {
    catalog.entries().any(|entry| entry.matches(lower))
}

/// Scans log bodies for known failure signatures.
///
/// Returns at most one `CODE: sentence` line per catalog signature,
/// deduplicated by code and ordered by the catalog: device loss, graphics
/// floor, hypervisor availability, control-channel closure, host-memory
/// limit, then memory. Entries with [`Scope::Line`] are matched per line and
/// honour their exclusions (the graphics-floor wording ignores any line
/// containing `precision`); [`Scope::Body`] entries pair anchors across the
/// whole log body.
pub(crate) fn analyze_logs(logs: &[(String, String)]) -> Vec<String> {
    analyze_logs_in(catalog(), logs)
}

fn analyze_logs_in(catalog: &'static CompiledCatalog, logs: &[(String, String)]) -> Vec<String> {
    let bodies = lowercased(logs);
    let mut findings = Vec::new();
    for entry in catalog.entries() {
        if signature_matches(entry, &bodies) {
            findings.push(format!("{}: {}", entry.id(), entry.signature().advice));
        }
    }
    findings
}

fn lowercased(logs: &[(String, String)]) -> Vec<String> {
    logs.iter().map(|(_, body)| body.to_lowercase()).collect()
}

fn signature_matches(entry: &CompiledSignature, bodies: &[String]) -> bool {
    match entry.scope() {
        Scope::Body => bodies.iter().any(|body| entry.matches(body)),
        Scope::Line => bodies
            .iter()
            .any(|body| body.lines().any(|line| entry.matches(line))),
    }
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

/// The line where a body-wide match starts, for entries whose anchors pair
/// across lines (so no single line matches the whole pattern).
fn first_body_match_line<'a>(
    entry: &CompiledSignature,
    logs: &'a [(String, String)],
) -> Option<&'a str> {
    for (_, body) in logs {
        let lower = body.to_lowercase();
        let Some(offset) = entry.find(&lower) else {
            continue;
        };
        let line_index = lower[..offset].matches('\n').count();
        return body.lines().nth(line_index);
    }
    None
}

/// Scans log bodies for the same known signatures as [`analyze_logs`],
/// but returns structured findings: the signature code plus the first
/// matching log line, passed through [`redact_text`] with `roots` — the
/// detail is safe to show in a dialog, never raw log text. Codes, order
/// and matching rules come from the same catalog entries, so the two
/// forms cannot drift.
pub(crate) fn analyze_logs_detailed(
    logs: &[(String, String)],
    roots: &[String],
) -> Vec<LogFinding> {
    analyze_logs_detailed_in(catalog(), logs, roots)
}

fn analyze_logs_detailed_in(
    catalog: &'static CompiledCatalog,
    logs: &[(String, String)],
    roots: &[String],
) -> Vec<LogFinding> {
    let bodies = lowercased(logs);
    let mut findings = Vec::new();
    for entry in catalog.entries() {
        if !signature_matches(entry, &bodies) {
            continue;
        }
        let detail = first_matching_line(logs, &|lower| entry.matches(lower))
            .or_else(|| first_body_match_line(entry, logs));
        if let Some(line) = detail {
            findings.push(LogFinding {
                code: entry.id(),
                detail: redact_text(line, roots),
            });
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiled(raw: &str) -> &'static CompiledCatalog {
        Box::leak(Box::new(decode_catalog(raw).expect("test catalog decodes")))
    }

    fn one_log(body: &str) -> Vec<(String, String)> {
        vec![(String::from("qemu.log"), body.to_owned())]
    }

    #[test]
    fn embedded_catalog_decodes_with_the_six_finding_codes() {
        let codes: Vec<&str> = catalog().entries().map(CompiledSignature::id).collect();
        assert_eq!(
            codes,
            vec![
                "GPU_DEVICE_LOST",
                "GPU_VULKAN_FLOOR",
                "WHPX_UNAVAILABLE",
                "QMP_CLOSED",
                "HOST_MEMORY_LIMIT",
                "LOW_MEMORY_HINT",
            ]
        );
    }

    #[test]
    fn a_catalog_entry_produces_its_finding() {
        let catalog = compiled(
            r#"{"schema_version":1,"signatures":[{"id":"GPU_DEVICE_LOST",
                "pattern":"custom-marker","advice":"Custom advice.",
                "severity":"critical"}]}"#,
        );
        let logs = one_log("prefix CUSTOM-MARKER suffix");
        assert_eq!(
            analyze_logs_in(catalog, &logs),
            vec![String::from("GPU_DEVICE_LOST: Custom advice.")]
        );
        let detailed = analyze_logs_detailed_in(catalog, &logs, &[]);
        assert_eq!(detailed.len(), 1);
        assert_eq!(detailed[0].code, "GPU_DEVICE_LOST");
        assert_eq!(detailed[0].detail, "prefix CUSTOM-MARKER suffix");
    }

    #[test]
    fn without_catalog_entries_nothing_matches() {
        let catalog = compiled(r#"{"schema_version":1,"signatures":[]}"#);
        let logs = one_log(
            "device lost; whpx failed; qmp closed; Limit-HostMemory; \
             out of memory; no physical device",
        );
        assert!(analyze_logs_in(catalog, &logs).is_empty());
        assert!(analyze_logs_detailed_in(catalog, &logs, &[]).is_empty());
        assert!(!line_has_signature_in(catalog, &logs[0].1.to_lowercase()));
    }

    #[test]
    fn body_match_detail_names_the_line_where_the_match_starts() {
        let catalog = compiled(
            r#"{"schema_version":1,"signatures":[{"id":"PAIRED",
                "pattern":"alpha[\\s\\S]*omega","advice":"Paired anchors.",
                "severity":"warning"}]}"#,
        );
        let logs = one_log("preamble\nALPHA opened\nmiddle\nOMEGA closed");
        // No single line carries both anchors, so the detail falls back to
        // the body match: the line where the match starts (line 2), never
        // the first line of the log.
        assert_eq!(
            analyze_logs_in(catalog, &logs),
            vec![String::from("PAIRED: Paired anchors.")]
        );
        let detailed = analyze_logs_detailed_in(catalog, &logs, &[]);
        assert_eq!(detailed.len(), 1);
        assert_eq!(detailed[0].code, "PAIRED");
        assert_eq!(detailed[0].detail, "ALPHA opened");
    }

    #[test]
    fn two_codes_can_fire_on_one_line() {
        let catalog = compiled(
            r#"{"schema_version":1,"signatures":[
                {"id":"FIRST","pattern":"shared marker","advice":"First advice.","severity":"warning"},
                {"id":"SECOND","pattern":"shared marker","advice":"Second advice.","severity":"critical","scope":"line"}]}"#,
        );
        let logs = one_log("prefix SHARED MARKER suffix");
        // One line can satisfy two catalog entries (body scope and line
        // scope alike); both codes are reported, in catalog order.
        assert_eq!(
            analyze_logs_in(catalog, &logs),
            vec![
                String::from("FIRST: First advice."),
                String::from("SECOND: Second advice."),
            ]
        );
        let detailed = analyze_logs_detailed_in(catalog, &logs, &[]);
        assert_eq!(
            detailed
                .iter()
                .map(|finding| finding.code)
                .collect::<Vec<_>>(),
            ["FIRST", "SECOND"]
        );
    }

    #[test]
    fn precision_is_excluded_by_the_catalog_entry() {
        let floor = catalog()
            .entries()
            .find(|entry| entry.id() == "GPU_VULKAN_FLOOR")
            .expect("floor entry");
        let excluded = lowercased(&one_log(
            "precision report: no physical device and below the floor",
        ));
        assert!(!signature_matches(floor, &excluded));
        let included = lowercased(&one_log(
            "precision report: no physical device\nINCOMPATIBLE DRIVER",
        ));
        assert!(signature_matches(floor, &included));
    }
}
