//! Developer task runner: Rust replacements for the release helper scripts.
//!
//! This crate is a dev tool (`publish = false`, no library API). It exists so
//! repository automation that used to be Python can live in the same
//! language and toolchain as the product, with typed argument handling and
//! normal Rust tests.
//!
//! Usage:
//!
//! ```text
//! cargo run -p xtask -- release-notes --changelogs <DIR> --output <FILE>
//! cargo run -p xtask -- build-report --kind <KIND> [options]
//! ```
//!
//! `release-notes` aggregates the per-build `CHANGELOG-<build-id>.md` assets
//! into the one-line-per-build timeline used as the GitHub release notes.
//! `build-report` generates the release/nightly build report, the GitHub
//! release notes body and the per-leg report fragments.

// Test fixtures fail loudly: a broken directory or write must fail the test.
#![cfg_attr(test, allow(clippy::expect_used, reason = "test fixtures fail loudly"))]

mod build_report;
mod json;
mod junit;
mod report;
mod sha256;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Command-line synopsis, printed for `help` and on a usage error.
const USAGE: &str = "usage: xtask <command> [options]\n\
     \n\
     commands:\n\
     \x20 release-notes --changelogs <DIR> --output <FILE>\n\
     \x20     aggregate CHANGELOG-<build-id>.md files into a release timeline\n\
     \x20 build-report --kind <KIND> [options]\n\
     \x20     build the release/nightly report, release notes or a leg fragment\n\
     \x20     (run `xtask build-report --help` for the flags)";

/// Only the first lines of a changelog carry the machine-readable header.
const METADATA_MAX_LINES: usize = 12;

/// One engine build's changelog summary.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BuildSummary {
    /// Build id from the file name (`CHANGELOG-<build-id>.md`).
    build_id: String,
    /// `Generated:` value (empty when the header omits it).
    generated: String,
    /// `Range:` value (empty when the header omits it).
    commit_range: String,
    /// Number of `## <sha> · <date>` commit sections.
    commits: usize,
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err((message, code)) => {
            eprintln!("xtask: {message}");
            ExitCode::from(code)
        }
    }
}

/// Runs one command; `Err` is the message printed to stderr and its exit code.
fn run(args: Vec<String>) -> Result<(), (String, u8)> {
    let Some((command, rest)) = args.split_first() else {
        return Err((USAGE.to_owned(), 1));
    };
    match command.as_str() {
        "release-notes" => release_notes(rest).map_err(|message| (message, 1)),
        "build-report" => {
            let env = build_report::Env::from_process();
            let mut out = std::io::stdout();
            let mut err = std::io::stderr();
            build_report::run(rest, &env, &mut out, &mut err)
                .map_err(|failure| (failure.message, failure.code))
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err((format!("unknown command {other:?}\n{USAGE}"), 1)),
    }
}

/// Parses `--changelogs <DIR> --output <FILE>` and writes the timeline.
fn release_notes(args: &[String]) -> Result<(), String> {
    let mut changelogs: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut iter = args.iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--changelogs" => {
                changelogs = Some(PathBuf::from(
                    iter.next().ok_or("--changelogs needs a directory")?,
                ));
            }
            "--output" => {
                output = Some(PathBuf::from(iter.next().ok_or("--output needs a path")?));
            }
            other => return Err(format!("unexpected argument {other:?}\n{USAGE}")),
        }
    }
    let changelogs = changelogs.ok_or("--changelogs is required")?;
    let output = output.ok_or("--output is required")?;
    let entries = collect(&changelogs)?;
    write_atomic(&output, &render(&entries))?;
    println!(
        "aggregated {} build changelog(s) into {}",
        entries.len(),
        output.display()
    );
    Ok(())
}

/// Reads `(build id, generated, range, commit count)` from one changelog.
///
/// Only the header and the count of commit sections are used; commit bodies
/// stay in the asset and are never copied into the release notes.
fn summary(path: &Path) -> Result<BuildSummary, String> {
    let build_id = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default()
        .strip_prefix("CHANGELOG-")
        .and_then(|name| name.strip_suffix(".md"))
        .unwrap_or_default()
        .to_owned();
    if build_id.is_empty() {
        return Err(format!("empty build id in {}", path.display()));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if text.is_empty() {
        return Err(format!("changelog is empty: {}", path.display()));
    }
    let mut summary = BuildSummary {
        build_id,
        generated: String::new(),
        commit_range: String::new(),
        commits: 0,
    };
    for (index, line) in text.lines().enumerate() {
        let stripped = line.trim();
        if index < METADATA_MAX_LINES {
            if let Some(value) = stripped.strip_prefix("Range:") {
                summary.commit_range = value.trim().to_owned();
            }
            if let Some(value) = stripped.strip_prefix("Generated:") {
                summary.generated = value.trim().to_owned();
            }
        }
        if is_commit_section(stripped) {
            summary.commits += 1;
        }
    }
    Ok(summary)
}

/// Whether the line is a `## <12 hex> · <date>` commit section heading.
fn is_commit_section(line: &str) -> bool {
    line.strip_prefix("## ")
        .and_then(|rest| rest.split_at_checked(12))
        .is_some_and(|(sha, tail)| {
            sha.bytes().all(|byte| byte.is_ascii_hexdigit()) && tail.starts_with(" · ")
        })
}

/// Every per-build changelog summary, newest build id first.
fn collect(changelogs: &Path) -> Result<Vec<BuildSummary>, String> {
    let mut entries = Vec::new();
    if changelogs.is_dir() {
        let mut paths = Vec::new();
        let read = std::fs::read_dir(changelogs)
            .map_err(|error| format!("cannot list {}: {error}", changelogs.display()))?;
        for entry in read {
            let path = entry
                .map_err(|error| format!("cannot list {}: {error}", changelogs.display()))?
                .path();
            let name = path
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or_default();
            if name.starts_with("CHANGELOG-") && name.ends_with(".md") {
                paths.push(path);
            }
        }
        paths.sort();
        for path in paths {
            entries.push(summary(&path)?);
        }
    }
    if entries.is_empty() {
        return Err(format!(
            "no per-build changelogs in {}",
            changelogs.display()
        ));
    }
    entries.sort_by(|left, right| right.build_id.cmp(&left.build_id));
    Ok(entries)
}

/// Formats the one-line-per-build timeline.
fn render(entries: &[BuildSummary]) -> String {
    let mut text = String::from("# Engine release timeline\n\n");
    for entry in entries {
        let _ = write!(text, "- {} — build `{}`", entry.generated, entry.build_id);
        if entry.commits > 0 {
            let plural = if entry.commits == 1 { "" } else { "s" };
            let _ = write!(
                text,
                " ({} engine commit{plural}, {})",
                entry.commits, entry.commit_range
            );
        } else if !entry.commit_range.is_empty() {
            let _ = write!(text, " ({})", entry.commit_range);
        }
        text.push('\n');
    }
    text.push('\n');
    text
}

/// Writes `text` through a synced sibling temporary and a rename.
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write as _;
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let temporary = path.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
    let result = (|| {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("cannot write {}: {error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{BuildSummary, collect, is_commit_section, render};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn changelog(dir: &std::path::Path, build: &str, generated: &str) -> std::path::PathBuf {
        let path = dir.join(format!("CHANGELOG-{build}.md"));
        std::fs::write(
            &path,
            format!(
                "# Engine changelog\nGenerated: {generated}\nRange: aaa..bbb\n\n\
                 ## abc123456789 · 2026-12-02T10:00:00Z\n### A\nBody\n\n\
                 ## def456789abc · 2026-12-02T11:00:00Z\n### B\nBody\n"
            ),
        )
        .expect("write changelog");
        path
    }

    #[test]
    fn commit_sections_need_a_short_hex_sha_and_separator() {
        assert!(is_commit_section("## abc123456789 · 2026-12-02T10:00:00Z"));
        assert!(!is_commit_section("## abc123 · date"));
        assert!(!is_commit_section("## zzz123456789 · date"));
        assert!(!is_commit_section("### abc123456789 · date"));
    }

    #[test]
    fn collect_orders_newest_build_first_and_counts_commits() {
        let dir = temp_dir("collect");
        changelog(&dir, "20261201T120000Z", "2026-12-01T12:00:00Z");
        changelog(&dir, "20261202T180000Z", "2026-12-02T18:00:00Z");
        let entries = collect(&dir).expect("summaries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].build_id, "20261202T180000Z");
        assert_eq!(entries[0].commits, 2);
        assert_eq!(entries[0].commit_range, "aaa..bbb");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_fails_without_changelogs() {
        let dir = temp_dir("empty");
        let error = collect(&dir).expect_err("no changelogs");
        assert!(error.contains("no per-build changelogs"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_is_one_line_per_build_without_commit_bodies() {
        let entries = vec![
            BuildSummary {
                build_id: "b".to_owned(),
                generated: "now".to_owned(),
                commit_range: "a..b".to_owned(),
                commits: 1,
            },
            BuildSummary {
                build_id: "a".to_owned(),
                generated: "then".to_owned(),
                commit_range: String::new(),
                commits: 0,
            },
        ];
        let text = render(&entries);
        assert!(text.starts_with("# Engine release timeline\n\n"), "{text}");
        assert!(
            text.contains("- now — build `b` (1 engine commit, a..b)"),
            "{text}"
        );
        assert!(text.contains("- then — build `a`\n"), "{text}");
        assert_eq!(text.matches("\n- ").count(), 2, "{text}");
    }
}
