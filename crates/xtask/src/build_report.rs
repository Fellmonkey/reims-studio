//! `build-report`: the release/nightly build report generator.
//!
//! A Rust port of the former `scripts/make_build_report.py`. It writes
//! `BUILD_REPORT.json` + `.md`, the GitHub release notes body, and the small
//! per-leg fragments the merge jobs consume:
//!
//! * `--kind leg-fragment` (one release build leg): smoke result and the
//!   files in `dist/`.
//! * `--kind nightly-fragment` (one nightly leg): the nextest JUnit summary
//!   and the leg conclusion.
//! * `--kind release-report` (publish job): verifies the merged
//!   `SHA256SUMS` against `dist/`, merges the leg fragments, and writes the
//!   release report pair.
//! * `--kind release-notes`: the changes + links body used as the GitHub
//!   Release notes.
//! * `--kind nightly-report` (nightly summary job): aggregates the nightly
//!   fragments, writes the report pair and exports `result` to
//!   `$GITHUB_OUTPUT`.
//!
//! Exit codes follow the Python contract: `0` success, `1` runtime failure,
//! `2` bad arguments. The merge half lives in [`crate::report`].

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::json::{self, Value};
use crate::junit::{self, TestSummary};

/// Version of the fragment/report JSON schema.
pub const SCHEMA_VERSION: i64 = 1;
/// File name of the JSON report.
pub const REPORT_JSON: &str = "BUILD_REPORT.json";
/// File name of the Markdown report.
pub const REPORT_MD: &str = "BUILD_REPORT.md";
/// File name of the merged checksum manifest.
pub const CHECKSUMS_FILE: &str = "SHA256SUMS";
/// Delimiter GitHub Actions uses for multi-line step outputs.
const HEREDOC_DELIMITER: &str = "RELEASE_TOOLS_EOF";

/// Command-line synopsis, printed for `--help` and on a usage error.
const USAGE: &str = "usage: xtask build-report --kind <KIND> [options]\n\
     \n\
     Builds the release/nightly build report (BUILD_REPORT.json + .md), the\n\
     GitHub release notes, or one build leg's report fragment.\n\
     \n\
     kinds:\n\
     \x20 leg-fragment      one release leg: smoke result + shipped files\n\
     \x20 nightly-fragment  one nightly leg: JUnit summary + conclusion\n\
     \x20 release-report    merge leg fragments + dist/ into the release report\n\
     \x20 release-notes     render the GitHub Release notes body\n\
     \x20 nightly-report    merge nightly leg fragments into the nightly report\n\
     \n\
     options:\n\
     \x20 --dist <DIR>            release assets dir (dist)\n\
     \x20 --fragments <DIR>       fragment dir (fragments)\n\
     \x20 --suffix <SUFFIX>       leg suffix (for example windows-x64)\n\
     \x20 --os <OS>               runner OS label (defaults to $RUNNER_OS)\n\
     \x20 --smoke-test <RESULT>   smoke result recorded by the leg\n\
     \x20 --conclusion <RESULT>   nightly leg conclusion (step outcome)\n\
     \x20 --junit <FILE>          nextest JUnit XML of the leg\n\
     \x20 --version <VERSION>     release version without leading v\n\
     \x20 --tag <TAG>             release tag (v<version>)\n\
     \x20 --previous-tag <TAG>    previous v* tag, empty if none\n\
     \x20 --commits-file <FILE>   one commit subject per line\n\
     \x20 --changelog <FILE>      curated changelog (CHANGELOG.md)\n\
     \x20 --repo <OWNER/NAME>     web links (defaults to $GITHUB_REPOSITORY)\n\
     \x20 --gates-result <RESULT> CI gates job result for the tag\n\
     \x20 --commit <SHA>          commit SHA (defaults to $GITHUB_SHA)\n\
     \x20 --run-id <ID>           workflow run id (defaults to $GITHUB_RUN_ID)\n\
     \x20 --run-attempt <N>       workflow run attempt\n\
     \x20 --built-at <TIMESTAMP>  UTC build timestamp (defaults to now)\n\
     \x20 --output <FILE>         fragment path (fragment.json)\n\
     \x20 --output-json <FILE>    report JSON path (BUILD_REPORT.json)\n\
     \x20 --output-md <FILE>      report Markdown path (BUILD_REPORT.md)";

/// A failure with the process exit code it maps to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Message printed to stderr.
    pub message: String,
    /// Exit code: 1 for runtime failures, 2 for usage errors.
    pub code: u8,
}

impl Failure {
    /// A runtime failure (exit code 1).
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 1,
        }
    }

    /// A usage error (exit code 2).
    #[must_use]
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 2,
        }
    }
}

/// The environment the tool reads, captured so tests never depend on the
/// process environment.
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// `GITHUB_SHA`
    pub github_sha: String,
    /// `GITHUB_RUN_ID`
    pub github_run_id: String,
    /// `GITHUB_SERVER_URL` (defaults to `https://github.com` when unset)
    pub github_server_url: Option<String>,
    /// `GITHUB_REPOSITORY`
    pub github_repository: String,
    /// `GITHUB_REF_NAME`
    pub github_ref_name: String,
    /// `GITHUB_RUN_ATTEMPT`
    pub github_run_attempt: String,
    /// `GITHUB_WORKFLOW`
    pub github_workflow: String,
    /// `RUNNER_OS`
    pub runner_os: String,
    /// `GITHUB_OUTPUT`
    pub github_output: String,
}

impl Env {
    /// Reads the `GITHUB_*` / `RUNNER_OS` variables of this process.
    #[must_use]
    pub fn from_process() -> Self {
        let variable = |name: &str| std::env::var(name).unwrap_or_default();
        Self {
            github_sha: variable("GITHUB_SHA"),
            github_run_id: variable("GITHUB_RUN_ID"),
            github_server_url: std::env::var("GITHUB_SERVER_URL").ok(),
            github_repository: variable("GITHUB_REPOSITORY"),
            github_ref_name: variable("GITHUB_REF_NAME"),
            github_run_attempt: variable("GITHUB_RUN_ATTEMPT"),
            github_workflow: variable("GITHUB_WORKFLOW"),
            runner_os: variable("RUNNER_OS"),
            github_output: variable("GITHUB_OUTPUT"),
        }
    }
}

/// The report artifact a run produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One release leg's fragment.
    LegFragment,
    /// One nightly leg's fragment.
    NightlyFragment,
    /// The merged release report.
    ReleaseReport,
    /// The GitHub release notes body.
    ReleaseNotes,
    /// The merged nightly report.
    NightlyReport,
}

impl Kind {
    fn parse(raw: &str) -> Result<Self, Failure> {
        match raw {
            "leg-fragment" => Ok(Self::LegFragment),
            "nightly-fragment" => Ok(Self::NightlyFragment),
            "release-report" => Ok(Self::ReleaseReport),
            "release-notes" => Ok(Self::ReleaseNotes),
            "nightly-report" => Ok(Self::NightlyReport),
            other => Err(Failure::usage(format!(
                "argument --kind: invalid choice: {other:?} (choose from 'leg-fragment', \
                 'nightly-fragment', 'release-report', 'release-notes', 'nightly-report')"
            ))),
        }
    }
}

/// Parsed command line, with the Python script's defaults.
#[derive(Debug, Clone)]
pub struct Args {
    /// Which artifact to produce.
    pub kind: Kind,
    /// Release assets directory.
    pub dist: PathBuf,
    /// Fragment directory.
    pub fragments: PathBuf,
    /// Leg suffix.
    pub suffix: String,
    /// Runner OS label.
    pub os: String,
    /// Smoke result recorded by a release leg.
    pub smoke_test: String,
    /// Nightly leg conclusion.
    pub conclusion: String,
    /// Nextest JUnit XML.
    pub junit: Option<PathBuf>,
    /// Release version without the leading `v`.
    pub version: String,
    /// Release tag.
    pub tag: String,
    /// Previous release tag.
    pub previous_tag: String,
    /// One commit subject per line.
    pub commits_file: Option<PathBuf>,
    /// Curated changelog.
    pub changelog: PathBuf,
    /// `owner/name` for web links.
    pub repo: String,
    /// CI gates result.
    pub gates_result: String,
    /// Commit SHA.
    pub commit: String,
    /// Workflow run id.
    pub run_id: String,
    /// Workflow run attempt.
    pub run_attempt: String,
    /// UTC build timestamp.
    pub built_at: String,
    /// Fragment output path.
    pub output: PathBuf,
    /// Report JSON output path.
    pub output_json: PathBuf,
    /// Report Markdown output path.
    pub output_md: PathBuf,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            kind: Kind::LegFragment,
            dist: PathBuf::from("dist"),
            fragments: PathBuf::from("fragments"),
            suffix: String::new(),
            os: String::new(),
            smoke_test: String::new(),
            conclusion: String::new(),
            junit: None,
            version: String::new(),
            tag: String::new(),
            previous_tag: String::new(),
            commits_file: None,
            changelog: PathBuf::from("CHANGELOG.md"),
            repo: String::new(),
            gates_result: String::new(),
            commit: String::new(),
            run_id: String::new(),
            run_attempt: String::new(),
            built_at: String::new(),
            output: PathBuf::from("fragment.json"),
            output_json: PathBuf::from(REPORT_JSON),
            output_md: PathBuf::from(REPORT_MD),
        }
    }
}

/// Entry point for `xtask build-report ...` (`argv` excludes the command).
///
/// `out` receives `--help`; `err` receives warnings. Errors are returned so
/// the caller owns the exit code and the stderr format.
///
/// # Errors
///
/// Returns a [`Failure`] carrying the exit code (2 for usage errors, 1 for
/// runtime failures).
pub fn run(
    argv: &[String],
    env: &Env,
    out: &mut dyn std::io::Write,
    err: &mut dyn std::io::Write,
) -> Result<(), Failure> {
    if argv
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        writeln!(out, "{USAGE}").map_err(|error| Failure::error(error.to_string()))?;
        return Ok(());
    }
    let args = parse_args(argv)?;
    match args.kind {
        Kind::LegFragment => make_leg_fragment(&args),
        Kind::NightlyFragment => make_nightly_fragment(&args, env),
        Kind::ReleaseReport => crate::report::make_release_report(&args, env, err),
        Kind::ReleaseNotes => make_release_notes(&args, env),
        Kind::NightlyReport => crate::report::make_nightly_report(&args, env),
    }
}

/// Parses the flags after `build-report`, mirroring `argparse` (space and
/// `--flag=value` forms, last occurrence wins).
fn parse_args(argv: &[String]) -> Result<Args, Failure> {
    let mut args = Args::default();
    let mut kind: Option<Kind> = None;
    let mut index = 0;
    while index < argv.len() {
        let argument = &argv[index];
        let (flag, inline) = match argument.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (argument.as_str(), None),
        };
        let value = match inline {
            Some(value) => value,
            None => {
                index += 1;
                argv.get(index).cloned().ok_or_else(|| {
                    Failure::usage(format!("argument {flag}: expected one argument"))
                })?
            }
        };
        match flag {
            "--kind" => kind = Some(Kind::parse(&value)?),
            "--dist" => args.dist = PathBuf::from(value),
            "--fragments" => args.fragments = PathBuf::from(value),
            "--suffix" => args.suffix = value,
            "--os" => args.os = value,
            "--smoke-test" => args.smoke_test = value,
            "--conclusion" => args.conclusion = value,
            "--junit" => args.junit = Some(PathBuf::from(value)),
            "--version" => args.version = value,
            "--tag" => args.tag = value,
            "--previous-tag" => args.previous_tag = value,
            "--commits-file" => args.commits_file = Some(PathBuf::from(value)),
            "--changelog" => args.changelog = PathBuf::from(value),
            "--repo" => args.repo = value,
            "--gates-result" => args.gates_result = value,
            "--commit" => args.commit = value,
            "--run-id" => args.run_id = value,
            "--run-attempt" => args.run_attempt = value,
            "--built-at" => args.built_at = value,
            "--output" => args.output = PathBuf::from(value),
            "--output-json" => args.output_json = PathBuf::from(value),
            "--output-md" => args.output_md = PathBuf::from(value),
            other => {
                return Err(Failure::usage(format!(
                    "unrecognized arguments: {other}\n{USAGE}"
                )));
            }
        }
        index += 1;
    }
    args.kind =
        kind.ok_or_else(|| Failure::usage("the following arguments are required: --kind"))?;
    Ok(args)
}

/// Commit/run identity from arguments, falling back to the `GITHUB_*`
/// environment.
#[derive(Debug, Clone)]
pub struct Context {
    /// Commit SHA.
    pub commit: String,
    /// Branch/tag name.
    pub reference: String,
    /// UTC timestamp.
    pub built_at: String,
    /// `owner/name`.
    pub repo: String,
    /// Repository web root (empty outside CI without `--repo`).
    pub base_url: String,
    /// Workflow run identity.
    pub run: Run,
}

/// Workflow run identity.
#[derive(Debug, Clone)]
pub struct Run {
    /// Run id.
    pub id: String,
    /// Run attempt.
    pub attempt: String,
    /// Run web URL.
    pub url: String,
    /// Workflow name.
    pub workflow: String,
}

impl Context {
    /// Collects the context for `args`, reading `env` for what the flags
    /// did not provide.
    pub fn collect(args: &Args, env: &Env) -> Self {
        let commit = if args.commit.is_empty() {
            env.github_sha.clone()
        } else {
            args.commit.clone()
        };
        let run_id = if args.run_id.is_empty() {
            env.github_run_id.clone()
        } else {
            args.run_id.clone()
        };
        let server = env
            .github_server_url
            .clone()
            .unwrap_or_else(|| "https://github.com".to_owned());
        let server = server.trim_end_matches('/').to_owned();
        let repo = if args.repo.is_empty() {
            env.github_repository.clone()
        } else {
            args.repo.clone()
        };
        let run_url = if server.is_empty() || repo.is_empty() || run_id.is_empty() {
            String::new()
        } else {
            format!("{server}/{repo}/actions/runs/{run_id}")
        };
        let base_url = if repo.is_empty() {
            String::new()
        } else {
            format!("{server}/{repo}")
        };
        let attempt = if args.run_attempt.is_empty() {
            env.github_run_attempt.clone()
        } else {
            args.run_attempt.clone()
        };
        let built_at = if args.built_at.is_empty() {
            utc_now()
        } else {
            args.built_at.clone()
        };
        Self {
            commit,
            reference: env.github_ref_name.clone(),
            built_at,
            repo,
            base_url,
            run: Run {
                id: run_id,
                attempt,
                url: run_url,
                workflow: env.github_workflow.clone(),
            },
        }
    }

    /// The context fields in the order the Python report embedded them.
    pub fn entries(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("commit", Value::String(self.commit.clone())),
            ("ref", Value::String(self.reference.clone())),
            ("built_at", Value::String(self.built_at.clone())),
            ("repo", Value::String(self.repo.clone())),
            ("base_url", Value::String(self.base_url.clone())),
            (
                "run",
                Value::object(vec![
                    ("id", Value::String(self.run.id.clone())),
                    ("attempt", Value::String(self.run.attempt.clone())),
                    ("url", Value::String(self.run.url.clone())),
                    ("workflow", Value::String(self.run.workflow.clone())),
                ]),
            ),
        ]
    }
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc_now() -> String {
    let seconds = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    };
    format_utc(seconds)
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
fn format_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let remainder = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = remainder / 3_600;
    let minute = remainder % 3_600 / 60;
    let second = remainder % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Days since 1970-01-01 to `(year, month, day)` (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// The published launcher asset a leg with `suffix` ships.
pub fn expected_main_asset(suffix: &str) -> String {
    let extension = if suffix.starts_with("windows-") {
        ".exe"
    } else {
        ".tar.gz"
    };
    format!("reims-studio-{suffix}{extension}")
}

/// Links a reader needs: changelog at the tag, compare view, previous release.
pub fn release_links(base_url: &str, tag: &str, previous_tag: &str) -> Vec<(String, String)> {
    if base_url.is_empty() {
        return Vec::new();
    }
    let mut links = vec![(
        "changelog".to_owned(),
        format!("{base_url}/blob/{tag}/CHANGELOG.md"),
    )];
    if !previous_tag.is_empty() {
        links.push((
            "compare".to_owned(),
            format!("{base_url}/compare/{previous_tag}...{tag}"),
        ));
        links.push((
            "previous_release".to_owned(),
            format!("{base_url}/releases/tag/{previous_tag}"),
        ));
    }
    links
}

/// Renders the links as a `## Links` section (empty without links).
pub fn render_links(links: &[(String, String)], previous_tag: &str, tag: &str) -> Vec<String> {
    if links.is_empty() {
        return Vec::new();
    }
    let mut lines = vec!["## Links".to_owned(), String::new()];
    for (key, url) in links {
        match key.as_str() {
            "changelog" => lines.push(format!("- [Changelog]({url})")),
            "compare" => lines.push(format!("- [Changes {previous_tag}\u{2026}{tag}]({url})")),
            "previous_release" => {
                lines.push(format!("- [Previous release {previous_tag}]({url})"));
            }
            other => lines.push(format!("- [{other}]({url})")),
        }
    }
    lines.push(String::new());
    lines
}

/// Links bare `#123` references; without a base URL the text is unchanged
/// and references already inside a URL are left alone.
pub fn link_refs(text: &str, base_url: &str) -> String {
    if base_url.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut position = 0;
    while position < text.len() {
        let Some(offset) = text[position..].find('#') else {
            out.push_str(&text[position..]);
            break;
        };
        let hash = position + offset;
        let blocked = text[..hash]
            .chars()
            .next_back()
            .is_some_and(|previous| previous == '/' || is_word(previous));
        if blocked {
            out.push_str(&text[position..=hash]);
            position = hash + 1;
            continue;
        }
        let digits_start = hash + 1;
        let mut end = digits_start;
        while text.as_bytes().get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        let next_is_word = text[end..].chars().next().is_some_and(is_word);
        if end == digits_start || next_is_word {
            out.push_str(&text[position..=hash]);
            position = hash + 1;
            continue;
        }
        let number = &text[digits_start..end];
        out.push_str(&text[position..hash]);
        let _ = write!(out, "[#{number}]({base_url}/issues/{number})");
        position = end;
    }
    out
}

/// Python's `\w`: letters, digits and underscore.
fn is_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Groups commit subjects by their `Area:` prefix, in first-appearance
/// order, with references linked; unprefixed subjects land in `Other`.
pub fn group_commits(subjects: &[String], base_url: &str) -> String {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for raw in subjects {
        let stripped = raw.trim();
        let stripped = stripped.strip_prefix('-').unwrap_or(stripped).trim();
        if stripped.is_empty() {
            continue;
        }
        let (area, text) = split_area(stripped).unwrap_or(("Other", stripped));
        let bullet = format!("- {}", link_refs(text.trim(), base_url));
        match groups.iter_mut().find(|(name, _)| name == area) {
            Some((_, bullets)) => bullets.push(bullet),
            None => groups.push((area.to_owned(), vec![bullet])),
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for (area, bullets) in groups {
        lines.push(format!("### {area}"));
        lines.push(String::new());
        lines.extend(bullets);
        lines.push(String::new());
    }
    lines.join("\n").trim_end().to_owned()
}

/// Splits `Area: text` (the repository title convention) into its parts.
fn split_area(subject: &str) -> Option<(&str, &str)> {
    let first = subject.chars().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = first.len_utf8();
    for character in subject[end..].chars() {
        if character.is_alphanumeric() || character == '_' || character == '-' {
            end += character.len_utf8();
        } else {
            break;
        }
    }
    let rest = subject[end..].strip_prefix(':')?;
    let text = rest.trim_start();
    if text.len() == rest.len() {
        // `\s+` needs at least one whitespace character after the colon.
        return None;
    }
    Some((&subject[..end], text))
}

/// The one-subject-per-line commits file; a missing file reads as empty.
pub fn read_subjects(args: &Args) -> Result<Vec<String>, Failure> {
    match &args.commits_file {
        Some(path) if path.is_file() => {
            let text = std::fs::read_to_string(path).map_err(|error| {
                Failure::error(format!("cannot read {}: {error}", path.display()))
            })?;
            Ok(text.lines().map(str::to_owned).collect())
        }
        _ => Ok(Vec::new()),
    }
}

/// The commits file as the Python error message spelled it (`None` when
/// unset).
pub fn commits_file_display(args: &Args) -> String {
    match &args.commits_file {
        Some(path) => path.display().to_string(),
        None => "None".to_owned(),
    }
}

/// Writes one release leg's fragment (smoke result + shipped file names).
fn make_leg_fragment(args: &Args) -> Result<(), Failure> {
    if args.suffix.is_empty() {
        return Err(Failure::usage(
            "--suffix is required for --kind leg-fragment",
        ));
    }
    let artifacts = crate::report::list_artifacts(&args.dist)?;
    let fragment = Value::object(vec![
        ("schema_version", Value::Int(SCHEMA_VERSION)),
        ("kind", Value::string("leg")),
        ("suffix", Value::String(args.suffix.clone())),
        ("smoke_test", Value::String(args.smoke_test.clone())),
        (
            "artifacts",
            Value::Array(
                artifacts
                    .iter()
                    .map(|artifact| Value::String(artifact.name.clone()))
                    .collect(),
            ),
        ),
    ]);
    atomic_write_json(&args.output, &fragment)?;
    Ok(())
}

/// Writes one nightly leg's fragment (JUnit summary + conclusion).
fn make_nightly_fragment(args: &Args, env: &Env) -> Result<(), Failure> {
    let Some(junit_path) = &args.junit else {
        return Err(Failure::usage(
            "--junit is required for --kind nightly-fragment",
        ));
    };
    let (summary, status) = junit::summarize(junit_path).map_err(Failure::error)?;
    let os = if args.os.is_empty() {
        env.runner_os.clone()
    } else {
        args.os.clone()
    };
    let fragment = Value::object(vec![
        ("schema_version", Value::Int(SCHEMA_VERSION)),
        ("kind", Value::string("nightly-leg")),
        ("os", Value::String(os)),
        ("conclusion", Value::String(args.conclusion.clone())),
        ("junit", Value::String(status.as_str().to_owned())),
        (
            "tests",
            match summary {
                Some(summary) => test_summary_value(&summary),
                None => Value::Null,
            },
        ),
    ]);
    atomic_write_json(&args.output, &fragment)?;
    Ok(())
}

/// The JUnit summary as the fragment records it.
pub fn test_summary_value(summary: &TestSummary) -> Value {
    Value::object(vec![
        ("tests", Value::Int(summary.tests)),
        ("failures", Value::Int(summary.failures)),
        ("errors", Value::Int(summary.errors)),
        ("skipped", Value::Int(summary.skipped)),
        ("time_seconds", Value::Float(summary.time_seconds)),
        (
            "failed_tests",
            Value::Array(
                summary
                    .failed_tests
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        ),
    ])
}

/// The lines under `### <heading>` in a changelog version section.
///
/// The `## [<version>]` section wins; `## [Unreleased]` is only consulted
/// when the version section does not exist. A version section without the
/// heading yields nothing instead of borrowing the Unreleased one.
pub fn changelog_subsection(changelog: &Path, version: &str, heading: &str) -> Vec<String> {
    if !changelog.is_file() {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(changelog) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    for header in [format!("## [{version}]"), "## [Unreleased]".to_owned()] {
        let Some(start) = lines.iter().position(|line| {
            let stripped = line.trim();
            stripped == header || stripped.starts_with(&format!("{header} "))
        }) else {
            continue;
        };
        for index in start + 1..lines.len() {
            if lines[index].starts_with("## ") {
                break;
            }
            if lines[index].trim() == heading {
                let mut body: Vec<String> = Vec::new();
                for line in &lines[index + 1..] {
                    if line.starts_with("##") {
                        break;
                    }
                    body.push((*line).to_owned());
                }
                while body.first().is_some_and(|line| line.trim().is_empty()) {
                    body.remove(0);
                }
                while body.last().is_some_and(|line| line.trim().is_empty()) {
                    body.pop();
                }
                return body;
            }
        }
        return Vec::new();
    }
    Vec::new()
}

/// Writes the GitHub Release notes body.
fn make_release_notes(args: &Args, env: &Env) -> Result<(), Failure> {
    if args.version.is_empty() || args.tag.is_empty() {
        return Err(Failure::usage(
            "--version and --tag are required for --kind release-notes",
        ));
    }
    let context = Context::collect(args, env);
    let subjects = read_subjects(args)?;
    let body = group_commits(&subjects, &context.base_url);
    if body.is_empty() {
        return Err(Failure::error(format!(
            "no commits in {}: release notes would be empty",
            commits_file_display(args)
        )));
    }
    let previous = args.previous_tag.as_str();
    let links = release_links(&context.base_url, &args.tag, previous);
    let mut lines: Vec<String> = Vec::new();
    let highlight: Vec<String> =
        changelog_subsection(&args.changelog, &args.version, "### Highlights")
            .into_iter()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
    if let Some(first) = highlight.first() {
        lines.extend([
            "## Highlights".to_owned(),
            String::new(),
            "> [!IMPORTANT]".to_owned(),
            format!("> {first}"),
            String::new(),
        ]);
    }
    let breaking = changelog_subsection(&args.changelog, &args.version, "### Breaking");
    if !breaking.is_empty() {
        lines.push("## Breaking".to_owned());
        lines.push(String::new());
        lines.extend(breaking);
        lines.push(String::new());
    }
    lines.push(body);
    lines.push(String::new());
    lines.extend(render_links(&links, previous, &args.tag));
    let mut text = lines.join("\n");
    while text.ends_with(char::is_whitespace) {
        text.pop();
    }
    text.push('\n');
    atomic_write_text(&args.output, &text)
}

/// Writes a step output for GitHub Actions to `$GITHUB_OUTPUT`.
pub fn github_output(env: &Env, key: &str, value: &str) -> Result<(), Failure> {
    if key.is_empty() || key.contains('=') || key.contains('\n') || key.contains('\r') {
        return Err(Failure::usage(format!("invalid output key: {key:?}")));
    }
    let raw = env.github_output.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let path = native_path(raw);
    let text = if value.contains('\n') || value.contains('\r') {
        format!("{key}<<{HEREDOC_DELIMITER}\n{value}\n{HEREDOC_DELIMITER}\n")
    } else {
        format!("{key}={value}\n")
    };
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .map_err(|error| Failure::error(format!("cannot write GITHUB_OUTPUT {raw}: {error}")))?;
    file.write_all(text.as_bytes())
        .map_err(|error| Failure::error(format!("cannot write GITHUB_OUTPUT {raw}: {error}")))
}

/// Translates an MSYS2/Cygwin path the way the Python helper did, without
/// shelling out to `cygpath`.
fn native_path(raw: &str) -> PathBuf {
    let direct = PathBuf::from(raw);
    if direct.exists() {
        return direct;
    }
    let rest = raw
        .strip_prefix("/cygdrive/")
        .or_else(|| raw.strip_prefix('/'));
    if let Some(rest) = rest {
        let mut characters = rest.chars();
        if let Some(drive) = characters.next()
            && drive.is_ascii_alphabetic()
            && characters.next() == Some('/')
        {
            let tail: String = characters.collect::<String>().replace('/', "\\");
            let translated = PathBuf::from(format!("{}:\\{tail}", drive.to_ascii_uppercase()));
            if translated.exists() {
                return translated;
            }
        }
    }
    direct
}

/// Writes `value` as pretty JSON (Python `json.dump(..., indent=2)` layout).
pub fn atomic_write_json(path: &Path, value: &Value) -> Result<(), Failure> {
    atomic_write_text(path, &json::to_pretty_string(value))
}

/// Writes `text` through a sibling temporary file and a rename.
pub fn atomic_write_text(path: &Path, text: &str) -> Result<(), Failure> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent)
        .map_err(|error| Failure::error(format!("cannot write {}: {error}", path.display())))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!(".{name}.tmp"));
    let result = std::fs::write(&temporary, text.as_bytes())
        .and_then(|()| std::fs::rename(&temporary, path));
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(Failure::error(format!(
            "cannot write {}: {error}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Args, Context, Env, Failure, Kind, changelog_subsection, format_utc, group_commits,
        link_refs, parse_args, release_links, render_links, split_area, utc_now,
    };
    use crate::json::Value;
    use std::path::PathBuf;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn parses_every_flag_with_python_defaults() {
        let parsed = parse_args(&argv(&[
            "--kind",
            "release-report",
            "--dist",
            "assets",
            "--version=1.2.3",
            "--tag",
            "v1.2.3",
            "--junit",
            "report.xml",
        ]))
        .expect("args");
        assert_eq!(parsed.kind, Kind::ReleaseReport);
        assert_eq!(parsed.dist, PathBuf::from("assets"));
        assert_eq!(parsed.version, "1.2.3");
        assert_eq!(parsed.tag, "v1.2.3");
        assert_eq!(parsed.junit, Some(PathBuf::from("report.xml")));
        assert_eq!(parsed.changelog, PathBuf::from("CHANGELOG.md"));
        assert_eq!(parsed.output_json, PathBuf::from("BUILD_REPORT.json"));
        assert_eq!(parsed.output_md, PathBuf::from("BUILD_REPORT.md"));
        assert_eq!(parsed.output, PathBuf::from("fragment.json"));
        assert!(parsed.commits_file.is_none());
    }

    #[test]
    fn usage_errors_carry_exit_code_two() {
        let missing_kind = parse_args(&argv(&[])).expect_err("kind required");
        assert_eq!(
            missing_kind,
            Failure::usage("the following arguments are required: --kind")
        );
        let bad_kind = parse_args(&argv(&["--kind", "nope"])).expect_err("bad kind");
        assert_eq!(bad_kind.code, 2);
        assert!(
            bad_kind.message.contains("invalid choice"),
            "{}",
            bad_kind.message
        );
        let no_value = parse_args(&argv(&["--kind"])).expect_err("value required");
        assert_eq!(no_value.code, 2);
        assert!(
            no_value.message.contains("expected one argument"),
            "{}",
            no_value.message
        );
        let unknown =
            parse_args(&argv(&["--kind", "release-notes", "--nope=x"])).expect_err("unknown");
        assert_eq!(unknown.code, 2);
        assert!(
            unknown.message.contains("unrecognized arguments"),
            "{}",
            unknown.message
        );
    }

    #[test]
    fn area_prefix_needs_a_colon_and_whitespace() {
        assert_eq!(split_area("Studio: tray"), Some(("Studio", "tray")));
        assert_eq!(split_area("CI:   spaced"), Some(("CI", "spaced")));
        assert_eq!(
            split_area("Other-style: text"),
            Some(("Other-style", "text"))
        );
        assert_eq!(split_area("Studio:tray"), None);
        assert_eq!(split_area("9lives: nope"), None);
        assert_eq!(split_area("plain"), None);
    }

    #[test]
    fn groups_commits_in_first_appearance_order() {
        let subjects = vec![
            "Studio: adds a system tray (#42)".to_owned(),
            "CI: fixes the workflow".to_owned(),
            "plain commit".to_owned(),
            "- dashed: with a dash".to_owned(),
            "Studio: second studio line".to_owned(),
            "   ".to_owned(),
        ];
        let body = group_commits(&subjects, "https://github.com/o/n");
        assert_eq!(
            body,
            "### Studio\n\n\
             - adds a system tray ([#42](https://github.com/o/n/issues/42))\n\
             - second studio line\n\n\
             ### CI\n\n\
             - fixes the workflow\n\n\
             ### Other\n\n\
             - plain commit\n\n\
             ### dashed\n\n\
             - with a dash"
        );
    }

    #[test]
    fn links_only_bare_references() {
        let base = "https://github.com/o/n";
        assert_eq!(
            link_refs("fix #12 and (#3)", base),
            "fix [#12](https://github.com/o/n/issues/12) and ([#3](https://github.com/o/n/issues/3))"
        );
        assert_eq!(link_refs("#12", ""), "#12");
        assert_eq!(
            link_refs("already https://x/issues/#4", base),
            "already https://x/issues/#4"
        );
        assert_eq!(link_refs("word#5", base), "word#5");
        assert_eq!(link_refs("#6x", base), "#6x");
        assert_eq!(link_refs("#", base), "#");
    }

    #[test]
    fn release_links_need_a_repository() {
        assert!(release_links("", "v2", "v1").is_empty());
        let links = release_links("https://github.com/o/n", "v2", "v1");
        assert_eq!(
            links,
            vec![
                (
                    "changelog".to_owned(),
                    "https://github.com/o/n/blob/v2/CHANGELOG.md".to_owned()
                ),
                (
                    "compare".to_owned(),
                    "https://github.com/o/n/compare/v1...v2".to_owned()
                ),
                (
                    "previous_release".to_owned(),
                    "https://github.com/o/n/releases/tag/v1".to_owned()
                ),
            ]
        );
        let first = release_links("https://github.com/o/n", "v2", "");
        assert_eq!(first.len(), 1);
        assert!(render_links(&[], "", "v2").is_empty());
        let rendered = render_links(&links, "v1", "v2");
        assert_eq!(rendered[0], "## Links");
        assert!(
            rendered[3].contains("Changes v1\u{2026}v2"),
            "{}",
            rendered[3]
        );
    }

    #[test]
    fn changelog_sections_do_not_fall_back_from_a_present_version() {
        let dir = std::env::temp_dir().join(format!("xtask-changelog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("CHANGELOG.md");
        std::fs::write(
            &path,
            "# Changelog\n\n## [Unreleased]\n\n### Highlights\n\n- unreleased line\n\n\
             ## [1.2.3] - 2026-12-10\n\n### Changed\n\n- Something.\n\n\
             ### Highlights\n\n- the line\n\n### Breaking\n\n- breaks\n\n\
             ## [1.2.2] - 2026-12-01\n",
        )
        .expect("changelog");
        assert_eq!(
            changelog_subsection(&path, "1.2.3", "### Highlights"),
            vec!["- the line".to_owned()]
        );
        assert_eq!(
            changelog_subsection(&path, "1.2.3", "### Breaking"),
            vec!["- breaks".to_owned()]
        );
        // A version section without the heading never borrows Unreleased.
        assert!(changelog_subsection(&path, "1.2.2", "### Highlights").is_empty());
        // An absent version section falls back to Unreleased.
        assert_eq!(
            changelog_subsection(&path, "9.9.9", "### Highlights"),
            vec!["- unreleased line".to_owned()]
        );
        assert!(
            changelog_subsection(&dir.join("missing.md"), "1.2.3", "### Highlights").is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn context_falls_back_to_the_environment() {
        let args = Args::default();
        let env = Env {
            github_sha: "sha".to_owned(),
            github_run_id: "7".to_owned(),
            github_server_url: Some("https://github.com/".to_owned()),
            github_repository: "o/n".to_owned(),
            github_ref_name: "main".to_owned(),
            github_run_attempt: "2".to_owned(),
            github_workflow: "CI".to_owned(),
            ..Env::default()
        };
        let context = Context::collect(&args, &env);
        assert_eq!(context.commit, "sha");
        assert_eq!(context.base_url, "https://github.com/o/n");
        assert_eq!(context.run.url, "https://github.com/o/n/actions/runs/7");
        let entries = context.entries();
        let keys: Vec<&str> = entries.iter().map(|(key, _)| *key).collect();
        assert_eq!(
            keys,
            ["commit", "ref", "built_at", "repo", "base_url", "run"]
        );
        assert!(matches!(&entries[5].1, Value::Object(_)));
        // Explicit flags win over the environment.
        let args = Args {
            commit: "flag".to_owned(),
            repo: "x/y".to_owned(),
            built_at: "2026-01-01T00:00:00Z".to_owned(),
            run_attempt: "9".to_owned(),
            ..Args::default()
        };
        let context = Context::collect(&args, &env);
        assert_eq!(context.commit, "flag");
        assert_eq!(context.base_url, "https://github.com/x/y");
        assert_eq!(context.built_at, "2026-01-01T00:00:00Z");
        assert_eq!(context.run.attempt, "9");
    }

    #[test]
    fn utc_formatting_matches_the_python_strftime() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_766_000_000), "2025-12-17T19:33:20Z");
        assert_eq!(format_utc(1_767_225_600), "2026-01-01T00:00:00Z");
        let now = utc_now();
        assert_eq!(now.len(), 20, "{now}");
        assert!(now.ends_with('Z'), "{now}");
        assert_eq!(&now[4..5], "-", "{now}");
    }

    #[test]
    fn paths_display_like_python() {
        let args = Args {
            commits_file: Some(PathBuf::from("COMMITS.tmp")),
            ..Args::default()
        };
        assert_eq!(super::commits_file_display(&args), "COMMITS.tmp");
        assert_eq!(super::commits_file_display(&Args::default()), "None");
    }

    const COMMITS: &str = "Studio: adds a system tray (#42)\n\
                           CI: fixes the workflow (resolves #7)\n\
                           plain commit without area\n";

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-notes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_file(dir: &std::path::Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).expect("fixture");
        path
    }

    fn notes_argv(
        dir: &std::path::Path,
        commits: &std::path::Path,
        changelog: &std::path::Path,
    ) -> Vec<String> {
        argv(&[
            "--kind",
            "release-notes",
            "--commits-file",
            &commits.display().to_string(),
            "--changelog",
            &changelog.display().to_string(),
            "--version",
            "1.2.3",
            "--tag",
            "v1.2.3",
            "--previous-tag",
            "v1.2.2",
            "--commit",
            "abc123",
            "--output",
            &dir.join("RELEASE_NOTES.tmp").display().to_string(),
        ])
    }

    fn repo_env() -> Env {
        Env {
            github_repository: "Fellmonkey/reims-studio".to_owned(),
            github_server_url: Some("https://github.com".to_owned()),
            ..Env::default()
        }
    }

    fn run_quiet(argv: &[String], env: &Env) -> Result<(), Failure> {
        super::run(argv, env, &mut std::io::sink(), &mut std::io::sink())
    }

    #[test]
    fn release_notes_group_commits_and_put_links_last() {
        let dir = temp_dir("notes");
        let commits = write_file(&dir, "COMMITS.tmp", COMMITS);
        let changelog = write_file(&dir, "CHANGELOG.md", "# Changelog\n");
        run_quiet(&notes_argv(&dir, &commits, &changelog), &repo_env()).expect("notes");
        let notes = std::fs::read_to_string(dir.join("RELEASE_NOTES.tmp")).expect("notes");
        assert!(notes.contains("### Studio"), "{notes}");
        assert!(notes.contains("- adds a system tray"), "{notes}");
        assert!(
            notes.contains("[#42](https://github.com/Fellmonkey/reims-studio/issues/42)"),
            "{notes}"
        );
        assert!(notes.contains("### CI"), "{notes}");
        assert!(notes.contains("### Other"), "{notes}");
        assert!(notes.contains("- plain commit without area"), "{notes}");
        assert!(notes.contains("blob/v1.2.3/CHANGELOG.md"), "{notes}");
        assert!(notes.contains("compare/v1.2.2...v1.2.3"), "{notes}");
        assert!(notes.contains("releases/tag/v1.2.2"), "{notes}");
        assert!(!notes.contains("[All releases]"), "{notes}");
        assert!(!notes.contains("[Commit]"), "{notes}");
        assert!(notes.find("### Studio") < notes.find("## Links"), "{notes}");
        assert!(notes.ends_with('\n'), "{notes}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_notes_highlight_and_breaking_head_the_body() {
        let dir = temp_dir("highlight");
        let commits = write_file(&dir, "COMMITS.tmp", COMMITS);
        let changelog = write_file(
            &dir,
            "CHANGELOG.md",
            "# Changelog\n\n## [1.2.3] - 2026-12-10\n\n### Highlights\n\n\
             **The headline: highlighted line.**\n\n### Breaking\n\n\
             - The thing that breaks.\n\n| Metric | Before | After |\n\
             | --- | --- | --- |\n| RAM | 100 MB | 10 MB |\n\n\
             ### Changed\n\n- Something.\n\n## [1.2.2] - 2026-12-01\n",
        );
        run_quiet(&notes_argv(&dir, &commits, &changelog), &repo_env()).expect("notes");
        let notes = std::fs::read_to_string(dir.join("RELEASE_NOTES.tmp")).expect("notes");
        assert!(
            notes.starts_with(
                "## Highlights\n\n> [!IMPORTANT]\n> **The headline: highlighted line.**\n"
            ),
            "{notes}"
        );
        assert!(
            notes.contains("## Breaking\n\n- The thing that breaks."),
            "{notes}"
        );
        assert!(notes.contains("| RAM | 100 MB | 10 MB |"), "{notes}");
        assert!(
            notes.find("**The headline") < notes.find("### Studio"),
            "{notes}"
        );
        assert!(
            notes.find("## Breaking") < notes.find("### Studio"),
            "{notes}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_notes_without_highlights_start_with_the_commits() {
        let dir = temp_dir("plain");
        let commits = write_file(&dir, "COMMITS.tmp", COMMITS);
        let changelog = write_file(
            &dir,
            "CHANGELOG.md",
            "# Changelog\n\n## [1.2.3] - 2026-12-10\n\n### Changed\n\n- Something.\n",
        );
        run_quiet(&notes_argv(&dir, &commits, &changelog), &repo_env()).expect("notes");
        let notes = std::fs::read_to_string(dir.join("RELEASE_NOTES.tmp")).expect("notes");
        assert!(notes.starts_with("### Studio"), "{notes}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_notes_keep_refs_plain_without_a_repository() {
        let dir = temp_dir("no-repo");
        let commits = write_file(&dir, "COMMITS.tmp", COMMITS);
        let changelog = write_file(&dir, "CHANGELOG.md", "# Changelog\n");
        run_quiet(&notes_argv(&dir, &commits, &changelog), &Env::default()).expect("notes");
        let notes = std::fs::read_to_string(dir.join("RELEASE_NOTES.tmp")).expect("notes");
        assert!(notes.contains("(#42)"), "{notes}");
        assert!(!notes.contains("issues/42"), "{notes}");
        assert!(!notes.contains("## Links"), "{notes}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_notes_fail_without_commits() {
        let dir = temp_dir("empty-commits");
        let commits = write_file(&dir, "COMMITS.tmp", "");
        let changelog = write_file(&dir, "CHANGELOG.md", "# Changelog\n");
        let error = run_quiet(&notes_argv(&dir, &commits, &changelog), &repo_env())
            .expect_err("empty notes");
        assert_eq!(error.code, 1);
        assert!(error.message.contains("no commits"), "{error:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leg_fragment_lists_dist_files() {
        let dir = temp_dir("leg-fragment");
        let dist = dir.join("dist");
        std::fs::create_dir_all(&dist).expect("dist");
        std::fs::write(dist.join("reims-studio-windows-x64.exe"), b"exe").expect("asset");
        std::fs::write(dist.join("LICENSE"), b"license").expect("asset");
        let output = dir.join("fragment.json");
        let arguments = argv(&[
            "--kind",
            "leg-fragment",
            "--dist",
            &dist.display().to_string(),
            "--suffix",
            "windows-x64",
            "--smoke-test",
            "pass",
            "--output",
            &output.display().to_string(),
        ]);
        run_quiet(&arguments, &Env::default()).expect("fragment");
        let fragment: Value =
            crate::json::parse(&std::fs::read_to_string(&output).expect("fragment")).expect("json");
        assert_eq!(fragment.get("kind").and_then(Value::as_str), Some("leg"));
        assert_eq!(
            fragment.get("smoke_test").and_then(Value::as_str),
            Some("pass")
        );
        assert!(fragment.get("toolchain").is_none());
        let artifacts = fragment
            .get("artifacts")
            .and_then(Value::as_array)
            .expect("artifacts");
        assert!(
            artifacts
                .iter()
                .any(|artifact| artifact.as_str() == Some("reims-studio-windows-x64.exe")),
            "{artifacts:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn help_lists_the_flags() {
        let mut output = Vec::new();
        super::run(
            &argv(&["--help"]),
            &Env::default(),
            &mut output,
            &mut std::io::sink(),
        )
        .expect("help");
        let output = String::from_utf8(output).expect("utf8");
        assert!(output.contains("--kind"), "{output}");
    }
}
