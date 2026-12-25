//! The merge half of `build-report`: release and nightly report assembly,
//! Markdown rendering, artifact listing and checksum verification.
//!
//! Split from [`crate::build_report`] so no source file outgrows the
//! repository's per-file line budget. The behaviour mirrors the former
//! `scripts/make_build_report.py` branch for branch.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::build_report::{
    Args, CHECKSUMS_FILE, Context, Env, Failure, REPORT_JSON, REPORT_MD, SCHEMA_VERSION,
    expected_main_asset, github_output, group_commits, read_subjects, release_links, render_links,
};
use crate::json::{self, Value};
use crate::sha256;

/// Legs every release must contain. Extra legs (the ARM beta legs, which are
/// allowed to fail) are optional: a missing fragment drops them from the
/// report instead of failing the release.
const REQUIRED_LEG_SUFFIXES: [&str; 2] = ["windows-x64", "linux-x64"];

/// Extra published file a leg must ship beside its main asset
/// (`expected_main_asset`): both Linux legs also publish an AppImage for
/// their architecture. A beta leg missing its AppImage is dropped like one
/// missing its main asset.
fn required_extra_assets(suffix: &str) -> &'static [&'static str] {
    match suffix {
        "linux-x64" => &["reims-studio-linux-x64.AppImage"],
        "linux-arm64-beta" => &["reims-studio-linux-arm64-beta.AppImage"],
        _ => &[],
    }
}

/// One file in the release `dist/` directory.
pub struct Artifact {
    /// File name.
    pub name: String,
    /// Size in bytes.
    size: u64,
    /// Lowercase hexadecimal SHA-256.
    sha256: String,
}

impl Artifact {
    fn to_json(&self) -> Value {
        Value::object(vec![
            ("name", Value::String(self.name.clone())),
            (
                "size",
                Value::Int(i64::try_from(self.size).unwrap_or(i64::MAX)),
            ),
            ("sha256", Value::String(self.sha256.clone())),
        ])
    }
}

/// Every file in `dist` as `(name, size, path)`, sorted by name.
///
/// Callers that only need the shipped file names (the leg fragment) skip
/// hashing entirely; [`list_artifacts`] adds the digests.
///
/// # Errors
///
/// Fails when `dist` does not exist or a file's metadata cannot be read.
pub fn list_entries(dist: &Path) -> Result<Vec<(String, u64, PathBuf)>, Failure> {
    if !dist.is_dir() {
        return Err(Failure::error(format!(
            "dist directory does not exist: {}",
            dist.display()
        )));
    }
    let entries = std::fs::read_dir(dist)
        .map_err(|error| Failure::error(format!("cannot list {}: {error}", dist.display())))?;
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| Failure::error(format!("cannot list {}: {error}", dist.display())))?
            .path();
        if path.is_file() {
            paths.push(path);
        }
    }
    paths.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let mut listed = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let size = path
            .metadata()
            .map(|meta| meta.len())
            .map_err(|error| Failure::error(format!("cannot read {}: {error}", path.display())))?;
        listed.push((name, size, path));
    }
    Ok(listed)
}

/// `{name, size, sha256}` for every file in `dist`, sorted by name.
///
/// # Errors
///
/// Fails when `dist` does not exist or a file cannot be hashed.
pub fn list_artifacts(dist: &Path) -> Result<Vec<Artifact>, Failure> {
    let entries = list_entries(dist)?;
    let mut artifacts = Vec::with_capacity(entries.len());
    for (name, size, path) in entries {
        let digest = sha256::file(&path)
            .map_err(|error| Failure::error(format!("cannot hash {}: {error}", path.display())))?;
        artifacts.push(Artifact {
            name,
            size,
            sha256: digest,
        });
    }
    Ok(artifacts)
}

/// Reads every `*.json` fragment in `directory`, sorted by path.
fn load_fragments(directory: &Path) -> Result<Vec<Value>, Failure> {
    let mut fragments = Vec::new();
    if !directory.is_dir() {
        return Ok(fragments);
    }
    let entries = std::fs::read_dir(directory)
        .map_err(|error| Failure::error(format!("cannot list {}: {error}", directory.display())))?;
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| {
                Failure::error(format!("cannot list {}: {error}", directory.display()))
            })?
            .path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.ends_with(".json") {
            paths.push(path);
        }
    }
    paths.sort_by_key(|path| path.to_string_lossy().into_owned());
    for path in paths {
        let text = std::fs::read_to_string(&path).map_err(|error| {
            Failure::error(format!("cannot read fragment {}: {error}", path.display()))
        })?;
        let payload = json::parse(&text).map_err(|error| {
            Failure::error(format!("cannot read fragment {}: {error}", path.display()))
        })?;
        if !payload.is_object() {
            return Err(Failure::error(format!(
                "fragment {} is not a JSON object",
                path.display()
            )));
        }
        fragments.push(payload);
    }
    Ok(fragments)
}

/// Reads a `SHA256SUMS`-format file into ordered `{name: digest}` pairs.
fn parse_sums(path: &Path) -> Result<Vec<(String, String)>, Failure> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Failure::error(format!("{}: {error}", path.display())))?;
    let mut entries: Vec<(String, String)> = Vec::new();
    // First-seen position per name: a duplicate line updates its digest in
    // place instead of moving the entry.
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 {
            let name = parts[1].trim_start_matches('*').to_owned();
            let digest = parts[0].to_lowercase();
            match positions.get(&name) {
                Some(&index) => entries[index].1 = digest,
                None => {
                    positions.insert(name.clone(), entries.len());
                    entries.push((name, digest));
                }
            }
        }
    }
    Ok(entries)
}

/// Whether `name` is a checksum manifest rather than a shipped asset.
fn is_checksum_file(name: &str) -> bool {
    name == CHECKSUMS_FILE || name.starts_with(&format!("{CHECKSUMS_FILE}-"))
}

/// Whether `name` is one of the report files (which never list themselves).
fn is_report_name(name: &str) -> bool {
    name == REPORT_JSON || name == REPORT_MD
}

/// Every `SHA256SUMS-*` path in `dist`, sorted.
fn checksum_manifests(dist: &Path) -> Result<Vec<PathBuf>, Failure> {
    let entries = std::fs::read_dir(dist)
        .map_err(|error| Failure::error(format!("cannot list {}: {error}", dist.display())))?;
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| Failure::error(format!("cannot list {}: {error}", dist.display())))?
            .path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with(&format!("{CHECKSUMS_FILE}-")) {
            paths.push(path);
        }
    }
    paths.sort_by_key(|path| path.to_string_lossy().into_owned());
    Ok(paths)
}

/// Checks the merged `SHA256SUMS` against the files on disk and returns the
/// number of verified entries.
///
/// Every entry must match the recomputed digest, every per-leg manifest must
/// agree with the merged file, and every shipped file except the checksum
/// manifests and the reports must be covered.
fn verify_checksums(dist: &Path, artifacts: &[Artifact]) -> Result<usize, Failure> {
    let sums_path = dist.join(CHECKSUMS_FILE);
    if !sums_path.is_file() {
        return Err(Failure::error(format!(
            "{CHECKSUMS_FILE} is missing in {}",
            dist.display()
        )));
    }
    let merged = parse_sums(&sums_path)?;
    let merged_by_name: BTreeMap<&str, &str> = merged
        .iter()
        .map(|(name, digest)| (name.as_str(), digest.as_str()))
        .collect();
    let artifacts_by_name: BTreeMap<&str, &Artifact> = artifacts
        .iter()
        .map(|artifact| (artifact.name.as_str(), artifact))
        .collect();
    for (name, digest) in &merged {
        let Some(artifact) = artifacts_by_name.get(name.as_str()) else {
            return Err(Failure::error(format!(
                "{CHECKSUMS_FILE} lists {name}, which is not in dist/"
            )));
        };
        if &artifact.sha256 != digest {
            return Err(Failure::error(format!(
                "{CHECKSUMS_FILE} checksum mismatch for {name}"
            )));
        }
    }
    for path in checksum_manifests(dist)? {
        if !path.is_file() {
            continue;
        }
        for (name, digest) in parse_sums(&path)? {
            let merged_digest = merged_by_name.get(name.as_str()).copied();
            if merged_digest != Some(digest.as_str()) {
                return Err(Failure::error(format!(
                    "{} disagrees with {CHECKSUMS_FILE} on {name}",
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )));
            }
        }
    }
    let mut uncovered: Vec<&str> = artifacts
        .iter()
        .map(|artifact| artifact.name.as_str())
        .filter(|name| {
            !merged_by_name.contains_key(*name) && !is_checksum_file(name) && !is_report_name(name)
        })
        .collect();
    uncovered.sort_unstable();
    if !uncovered.is_empty() {
        return Err(Failure::error(format!(
            "{CHECKSUMS_FILE} does not cover: {}",
            uncovered.join(", ")
        )));
    }
    Ok(merged.len())
}

/// One release leg merged into the report.
struct MergedLeg {
    suffix: String,
    smoke_test: Value,
    main_asset: String,
}

impl MergedLeg {
    fn to_json(&self) -> Value {
        Value::object(vec![
            ("suffix", Value::String(self.suffix.clone())),
            ("smoke_test", self.smoke_test.clone()),
            ("main_asset", Value::String(self.main_asset.clone())),
        ])
    }
}

/// The release report (JSON) and its inputs for the Markdown twin.
struct ReleaseReport {
    context: Context,
    version: String,
    tag: String,
    previous_tag: Option<String>,
    gates: String,
    links: Vec<(String, String)>,
    legs: Vec<MergedLeg>,
    artifacts: Vec<Artifact>,
    checksum_entries: usize,
}

impl ReleaseReport {
    fn to_json(&self) -> Value {
        let mut entries = vec![
            ("schema_version", Value::Int(SCHEMA_VERSION)),
            ("kind", Value::string("release")),
        ];
        entries.extend(self.context.entries());
        entries.push(("version", Value::String(self.version.clone())));
        entries.push(("tag", Value::String(self.tag.clone())));
        entries.push((
            "previous_tag",
            match &self.previous_tag {
                Some(tag) => Value::String(tag.clone()),
                None => Value::Null,
            },
        ));
        entries.push(("gates", Value::String(self.gates.clone())));
        entries.push((
            "links",
            Value::Object(
                self.links
                    .iter()
                    .map(|(key, url)| (key.clone(), Value::String(url.clone())))
                    .collect(),
            ),
        ));
        entries.push((
            "legs",
            Value::Array(self.legs.iter().map(MergedLeg::to_json).collect()),
        ));
        entries.push((
            "artifacts",
            Value::Array(
                self.artifacts
                    .iter()
                    .filter(|artifact| !is_report_name(&artifact.name))
                    .map(Artifact::to_json)
                    .collect(),
            ),
        ));
        entries.push((
            "checksums",
            Value::object(vec![
                ("file", Value::string(CHECKSUMS_FILE)),
                ("verified", Value::Bool(true)),
                (
                    "entries",
                    Value::Int(i64::try_from(self.checksum_entries).unwrap_or(i64::MAX)),
                ),
            ]),
        ));
        entries.push((
            "attestation",
            Value::string("build-provenance over dist/* (actions/attest-build-provenance)"),
        ));
        Value::object(entries)
    }

    /// What changed and where to read more; sizes and digests stay in
    /// `SHA256SUMS`, verification results in the JSON report.
    fn to_markdown(&self, changes_body: &str) -> String {
        let tag = if self.tag.is_empty() {
            &self.version
        } else {
            &self.tag
        };
        let day: String = self.context.built_at.chars().take(10).collect();
        let mut lines = vec![
            format!("# Reims Studio {tag} \u{2014} {day}"),
            String::new(),
        ];
        lines.push(if changes_body.is_empty() {
            "_No changes recorded._".to_owned()
        } else {
            changes_body.to_owned()
        });
        lines.push(String::new());
        lines.extend(render_links(
            &self.links,
            self.previous_tag.as_deref().unwrap_or(""),
            tag,
        ));
        lines.join("\n")
    }
}

/// Merges leg fragments + `dist/` into the release build report.
///
/// # Errors
///
/// Fails on missing required legs, checksum mismatches and unreadable input.
pub fn make_release_report(
    args: &Args,
    env: &Env,
    err: &mut dyn std::io::Write,
) -> Result<(), Failure> {
    if args.version.is_empty() || args.tag.is_empty() {
        return Err(Failure::usage(
            "--version and --tag are required for --kind release-report",
        ));
    }
    let fragments = load_fragments(&args.fragments)?;
    let mut by_suffix: BTreeMap<String, &Value> = BTreeMap::new();
    for fragment in fragments
        .iter()
        .filter(|fragment| fragment.get("kind").and_then(Value::as_str) == Some("leg"))
    {
        let suffix = python_str(fragment.get("suffix").unwrap_or(&Value::Null));
        by_suffix.insert(suffix, fragment);
    }
    let missing: Vec<String> = REQUIRED_LEG_SUFFIXES
        .iter()
        .filter(|suffix| !by_suffix.contains_key(**suffix))
        .map(|suffix| (*suffix).to_owned())
        .collect();
    if !missing.is_empty() {
        return Err(Failure::error(format!(
            "release report is missing the fragments for {}; got {}",
            python_list_repr(&missing),
            python_list_repr(&by_suffix.keys().cloned().collect::<Vec<_>>()),
        )));
    }
    let artifacts = list_artifacts(&args.dist)?;
    let checksum_entries = verify_checksums(&args.dist, &artifacts)?;
    let mut merged_legs = Vec::new();
    for (suffix, fragment) in &by_suffix {
        let main_asset = expected_main_asset(suffix);
        if !artifacts.iter().any(|artifact| artifact.name == main_asset) {
            if REQUIRED_LEG_SUFFIXES.contains(&suffix.as_str()) {
                return Err(Failure::error(format!(
                    "leg {suffix} did not ship {main_asset}"
                )));
            }
            // An optional (beta) leg may upload its fragment and then fail
            // before its assets: dropping it keeps that failure from
            // blocking the x64 release.
            writeln!(
                err,
                "dropping optional leg {suffix}: {main_asset} is missing"
            )
            .map_err(|error| Failure::error(error.to_string()))?;
            continue;
        }
        let mut dropped_optional = false;
        for extra in required_extra_assets(suffix) {
            if !artifacts.iter().any(|artifact| artifact.name == *extra) {
                if REQUIRED_LEG_SUFFIXES.contains(&suffix.as_str()) {
                    return Err(Failure::error(format!("leg {suffix} did not ship {extra}")));
                }
                // An optional (beta) leg that uploaded a fragment but not its
                // AppImage is dropped the same way as one missing its main
                // asset instead of failing the x64 release.
                writeln!(err, "dropping optional leg {suffix}: {extra} is missing")
                    .map_err(|error| Failure::error(error.to_string()))?;
                dropped_optional = true;
                break;
            }
        }
        if dropped_optional {
            continue;
        }
        merged_legs.push(MergedLeg {
            suffix: suffix.clone(),
            smoke_test: fragment
                .get("smoke_test")
                .cloned()
                .unwrap_or_else(|| Value::string("")),
            main_asset,
        });
    }
    let context = Context::collect(args, env);
    let previous = args.previous_tag.as_str();
    let links = release_links(&context.base_url, &args.tag, previous);
    let changes_body = group_commits(&read_subjects(args)?, &context.base_url);
    let report = ReleaseReport {
        context,
        version: args.version.clone(),
        tag: args.tag.clone(),
        previous_tag: (!previous.is_empty()).then(|| previous.to_owned()),
        gates: if args.gates_result.is_empty() {
            "unknown".to_owned()
        } else {
            args.gates_result.clone()
        },
        links,
        legs: merged_legs,
        artifacts,
        checksum_entries,
    };
    crate::build_report::atomic_write_json(&args.output_json, &report.to_json())?;
    crate::build_report::atomic_write_text(&args.output_md, &report.to_markdown(&changes_body))?;
    Ok(())
}

/// One nightly leg merged into the report (raw fragment values, like the
/// Python dict it came from).
struct NightlyLeg {
    os: Value,
    conclusion: Value,
    junit: Value,
    tests: Option<Value>,
}

/// Aggregated test counts.
struct Totals {
    tests: i64,
    failures: i64,
    errors: i64,
    skipped: i64,
    legs: usize,
    legs_with_results: usize,
}

/// The nightly report (JSON) and its Markdown twin.
struct NightlyReport {
    context: Context,
    result: String,
    legs: Vec<NightlyLeg>,
    totals: Totals,
}

impl NightlyReport {
    fn to_json(&self) -> Value {
        let mut entries = vec![
            ("schema_version", Value::Int(SCHEMA_VERSION)),
            ("kind", Value::string("nightly")),
        ];
        entries.extend(self.context.entries());
        entries.push(("result", Value::String(self.result.clone())));
        entries.push((
            "legs",
            Value::Array(
                self.legs
                    .iter()
                    .map(|leg| {
                        Value::object(vec![
                            ("os", leg.os.clone()),
                            ("conclusion", leg.conclusion.clone()),
                            ("junit", leg.junit.clone()),
                            ("tests", leg.tests.clone().unwrap_or(Value::Null)),
                        ])
                    })
                    .collect(),
            ),
        ));
        entries.push((
            "totals",
            Value::object(vec![
                ("tests", Value::Int(self.totals.tests)),
                ("failures", Value::Int(self.totals.failures)),
                ("errors", Value::Int(self.totals.errors)),
                ("skipped", Value::Int(self.totals.skipped)),
                (
                    "legs",
                    Value::Int(i64::try_from(self.totals.legs).unwrap_or(i64::MAX)),
                ),
                (
                    "legs_with_results",
                    Value::Int(i64::try_from(self.totals.legs_with_results).unwrap_or(i64::MAX)),
                ),
            ]),
        ));
        Value::object(entries)
    }

    /// The result, per-OS counts and the failing tests.
    fn to_markdown(&self) -> Result<String, Failure> {
        let headline = if self.result == "success" {
            "pass"
        } else {
            "fail"
        };
        let base_url = &self.context.base_url;
        let commit = &self.context.commit;
        let commit_text = if !base_url.is_empty() && !commit.is_empty() {
            format!(
                "[`{}`]({base_url}/commit/{commit})",
                commit.chars().take(12).collect::<String>()
            )
        } else {
            format!("`{commit}`")
        };
        let mut lines = vec![
            format!("# Nightly report \u{2014} {headline}"),
            String::new(),
            "| | |".to_owned(),
            "|---|---|".to_owned(),
            format!("| Commit | {commit_text} |"),
            format!("| Built at | {} |", self.context.built_at),
            format!("| Workflow run | {} |", self.context.run.url),
            format!(
                "| Tests ({}/{} legs) | {} run, {} failed, {} errors, {} skipped |",
                self.totals.legs_with_results,
                self.totals.legs,
                self.totals.tests,
                self.totals.failures,
                self.totals.errors,
                self.totals.skipped
            ),
            String::new(),
            "## Per OS".to_owned(),
            String::new(),
            "| OS | Conclusion | Tests | Failed | Skipped | Time |".to_owned(),
            "|---|---|---|---|---|---|".to_owned(),
        ];
        for leg in &self.legs {
            let os = python_str(&leg.os);
            let conclusion = python_str(&leg.conclusion);
            match &leg.tests {
                None => lines.push(format!(
                    "| {os} | {conclusion} | no JUnit report ({}) | \u{2014} | \u{2014} | \u{2014} |",
                    python_str(&leg.junit)
                )),
                Some(tests) => {
                    let count = int_like(required(tests, "tests")?)?;
                    let failures = int_like(required(tests, "failures")?)?;
                    let errors = int_like(required(tests, "errors")?)?;
                    let skipped = int_like(required(tests, "skipped")?)?;
                    let time = python_str(required(tests, "time_seconds")?);
                    lines.push(format!(
                        "| {os} | {conclusion} | {count} | {} | {skipped} | {time}s |",
                        failures + errors
                    ));
                }
            }
        }
        let mut failed_names: Vec<(String, String)> = Vec::new();
        for leg in &self.legs {
            let Some(tests) = &leg.tests else {
                continue;
            };
            if !python_truthy(tests) {
                continue;
            }
            let names = required(tests, "failed_tests")?;
            let Some(names) = names.as_array() else {
                return Err(Failure::error(
                    "fragment tests.failed_tests is not an array",
                ));
            };
            for name in names {
                failed_names.push((python_str(&leg.os), python_str(name)));
            }
        }
        if !failed_names.is_empty() {
            lines.push(String::new());
            lines.push("## Failed tests".to_owned());
            lines.push(String::new());
            for (os, name) in failed_names {
                lines.push(format!("- `{os}`: `{name}`"));
            }
        }
        lines.push(String::new());
        Ok(lines.join("\n"))
    }
}

/// Merges nightly leg fragments into the nightly build report.
///
/// # Errors
///
/// Fails without fragments and on malformed counts.
pub fn make_nightly_report(args: &Args, env: &Env) -> Result<(), Failure> {
    let fragments = load_fragments(&args.fragments)?;
    let mut legs: Vec<NightlyLeg> = fragments
        .iter()
        .filter(|fragment| fragment.get("kind").and_then(Value::as_str) == Some("nightly-leg"))
        .map(|fragment| NightlyLeg {
            os: fragment
                .get("os")
                .cloned()
                .unwrap_or_else(|| Value::string("")),
            conclusion: fragment
                .get("conclusion")
                .cloned()
                .unwrap_or_else(|| Value::string("")),
            junit: fragment
                .get("junit")
                .cloned()
                .unwrap_or_else(|| Value::string("")),
            tests: fragment.get("tests").cloned(),
        })
        .collect();
    if legs.is_empty() {
        return Err(Failure::error(format!(
            "no nightly-leg fragments in {}",
            args.fragments.display()
        )));
    }
    legs.sort_by_key(|leg| python_str(&leg.os));
    let mut totals = Totals {
        tests: 0,
        failures: 0,
        errors: 0,
        skipped: 0,
        legs: legs.len(),
        legs_with_results: 0,
    };
    for leg in &legs {
        let Some(tests) = &leg.tests else {
            continue;
        };
        if !tests.is_object() {
            continue;
        }
        totals.legs_with_results += 1;
        totals.tests += int_like(tests.get("tests").unwrap_or(&Value::Int(0)))?;
        totals.failures += int_like(tests.get("failures").unwrap_or(&Value::Int(0)))?;
        totals.errors += int_like(tests.get("errors").unwrap_or(&Value::Int(0)))?;
        totals.skipped += int_like(tests.get("skipped").unwrap_or(&Value::Int(0)))?;
    }
    let result = if legs
        .iter()
        .all(|leg| leg.conclusion.as_str() == Some("success"))
    {
        "success"
    } else {
        "failure"
    };
    let report = NightlyReport {
        context: Context::collect(args, env),
        result: result.to_owned(),
        legs,
        totals,
    };
    crate::build_report::atomic_write_json(&args.output_json, &report.to_json())?;
    crate::build_report::atomic_write_text(&args.output_md, &report.to_markdown()?)?;
    // Lets the workflow fail its summary job after the report artifact was
    // uploaded, without the merge step masking the legs' own failure.
    github_output(env, "result", result)?;
    Ok(())
}

/// A required key of a fragment's tests object (Python raised `KeyError`).
fn required<'a>(tests: &'a Value, key: &str) -> Result<&'a Value, Failure> {
    tests
        .get(key)
        .ok_or_else(|| Failure::error(format!("fragment tests object has no {key:?} key")))
}

/// Python's `int(value)`.
fn int_like(value: &Value) -> Result<i64, Failure> {
    match value {
        Value::Int(integer) => Ok(*integer),
        Value::Bool(flag) => Ok(i64::from(*flag)),
        Value::Float(float) if float.is_finite() => Ok(float_to_int(*float)),
        Value::String(text) => parse_python_int(text)
            .ok_or_else(|| Failure::error(format!("invalid literal for int(): {text:?}"))),
        other => Err(Failure::error(format!(
            "cannot convert {} to int",
            python_repr(other)
        ))),
    }
}

/// Python's `int(float)` truncates toward zero.
#[expect(
    clippy::cast_possible_truncation,
    reason = "Python int() truncates the fraction; report counts are small"
)]
fn float_to_int(value: f64) -> i64 {
    value.trunc() as i64
}

/// Python's `int(text)` for a JSON string.
fn parse_python_int(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut cleaned = String::with_capacity(digits.len());
    let mut previous_underscore = true;
    for character in digits.chars() {
        if character == '_' {
            if previous_underscore {
                return None;
            }
            previous_underscore = true;
        } else if character.is_ascii_digit() {
            cleaned.push(character);
            previous_underscore = false;
        } else {
            return None;
        }
    }
    if previous_underscore {
        return None;
    }
    let magnitude = cleaned.parse::<i128>().ok()?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).ok()
}

/// Python's `str(value)` for the fragment values the report prints.
fn python_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
        Value::Int(integer) => integer.to_string(),
        Value::Float(float) => json::format_python_float(*float),
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => python_repr(value),
    }
}

/// Python's `repr(value)` for the fragment values the report prints.
fn python_repr(value: &Value) -> String {
    match value {
        Value::String(text) => python_repr_string(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, item)| format!("{}: {}", python_repr_string(key), python_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => python_str(other),
    }
}

/// Python's `repr(str)`.
fn python_repr_string(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character == quote => {
                out.push('\\');
                out.push(character);
            }
            character if character.is_control() => {
                let code = u32::from(character);
                if code <= 0xff {
                    let _ = write!(out, "\\x{code:02x}");
                } else {
                    let _ = write!(out, "\\u{code:04x}");
                }
            }
            character => out.push(character),
        }
    }
    out.push(quote);
    out
}

/// Python's `repr(list[str])`.
fn python_list_repr(items: &[String]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|item| python_repr_string(item))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Python truthiness.
fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Int(integer) => *integer != 0,
        Value::Float(float) => *float != 0.0,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

#[cfg(test)]
mod tests;
