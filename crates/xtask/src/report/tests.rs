use super::{
    Artifact, make_nightly_report, make_release_report, parse_sums, python_list_repr,
    python_truthy, verify_checksums,
};
use crate::build_report::{Args, Env, Failure};
use crate::json::{self, Value};
use crate::sha256;
use std::path::{Path, PathBuf};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("xtask-build-report-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write_checksums(dist: &Path, names: &[&str], target: &str) {
    let mut lines = Vec::new();
    for name in names {
        let digest = sha256::file(&dist.join(name)).expect("hash");
        lines.push(format!("{digest}  {name}"));
    }
    std::fs::write(dist.join(target), lines.join("\n") + "\n").expect("checksums");
}

fn dist_fixture(root: &Path) -> PathBuf {
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).expect("dist");
    std::fs::write(dist.join("reims-studio-windows-x64.exe"), b"windows binary").expect("asset");
    std::fs::write(dist.join("VkLayer_reims_gpu_select.dll"), b"layer").expect("asset");
    std::fs::write(dist.join("reims-studio-linux-x64.tar.gz"), b"linux archive").expect("asset");
    std::fs::write(
        dist.join("reims-studio-linux-x64.AppImage"),
        b"linux appimage",
    )
    .expect("asset");
    std::fs::write(dist.join("LICENSE"), b"license").expect("asset");
    write_checksums(
        &dist,
        &[
            "reims-studio-windows-x64.exe",
            "VkLayer_reims_gpu_select.dll",
            "reims-studio-linux-x64.tar.gz",
            "reims-studio-linux-x64.AppImage",
            "LICENSE",
        ],
        "SHA256SUMS",
    );
    write_checksums(
        &dist,
        &[
            "reims-studio-windows-x64.exe",
            "VkLayer_reims_gpu_select.dll",
            "LICENSE",
        ],
        "SHA256SUMS-windows-x64",
    );
    write_checksums(
        &dist,
        &[
            "reims-studio-linux-x64.tar.gz",
            "reims-studio-linux-x64.AppImage",
        ],
        "SHA256SUMS-linux-x64",
    );
    dist
}

fn write_fragment(directory: &Path, name: &str, payload: &Value) {
    std::fs::create_dir_all(directory).expect("fragments");
    std::fs::write(directory.join(name), json::to_pretty_string(payload)).expect("fragment");
}

fn leg_fragment(suffix: &str) -> Value {
    Value::object(vec![
        ("schema_version", Value::Int(1)),
        ("kind", Value::string("leg")),
        ("suffix", Value::string(suffix)),
        ("smoke_test", Value::string("pass")),
        ("artifacts", Value::Array(Vec::new())),
    ])
}

fn fragments_fixture(root: &Path) -> PathBuf {
    let fragments = root.join("fragments");
    for suffix in ["windows-x64", "linux-x64"] {
        write_fragment(
            &fragments,
            &format!("build-report-{suffix}.json"),
            &leg_fragment(suffix),
        );
    }
    fragments
}

fn commits_file(root: &Path) -> PathBuf {
    let path = root.join("COMMITS.tmp");
    std::fs::write(
            &path,
            "Studio: adds a system tray (#42)\nCI: fixes the workflow (resolves #7)\nplain commit without area\n",
        )
        .expect("commits");
    path
}

fn release_args(root: &Path, dist: &Path, fragments: &Path) -> Args {
    Args {
        kind: crate::build_report::Kind::ReleaseReport,
        dist: dist.to_path_buf(),
        fragments: fragments.to_path_buf(),
        commits_file: Some(commits_file(root)),
        version: "1.2.3".to_owned(),
        tag: "v1.2.3".to_owned(),
        previous_tag: "v1.2.2".to_owned(),
        gates_result: "success".to_owned(),
        commit: "abc123".to_owned(),
        built_at: "2026-12-06T04:00:00Z".to_owned(),
        output_json: root.join("BUILD_REPORT.json"),
        output_md: root.join("BUILD_REPORT.md"),
        ..Args::default()
    }
}

fn repo_env() -> Env {
    Env {
        github_repository: "Fellmonkey/reims-studio".to_owned(),
        github_server_url: Some("https://github.com".to_owned()),
        ..Env::default()
    }
}

fn read_report(path: &Path) -> Value {
    json::parse(&std::fs::read_to_string(path).expect("report")).expect("json")
}

fn no_warnings() -> std::io::Sink {
    std::io::sink()
}

#[test]
fn merges_legs_and_verifies_checksums() {
    let temp = TempDir::new("release");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    let args = release_args(&temp.path, &dist, &fragments);
    make_release_report(&args, &repo_env(), &mut no_warnings()).expect("report");
    let report = read_report(&temp.path.join("BUILD_REPORT.json"));
    assert_eq!(report.get("kind").and_then(Value::as_str), Some("release"));
    assert_eq!(report.get("version").and_then(Value::as_str), Some("1.2.3"));
    assert_eq!(
        report.get("previous_tag").and_then(Value::as_str),
        Some("v1.2.2")
    );
    assert_eq!(report.get("gates").and_then(Value::as_str), Some("success"));
    assert!(report.get("changelog_source").is_none());
    let links = report.get("links").expect("links");
    assert_eq!(
        links.get("compare").and_then(Value::as_str),
        Some("https://github.com/Fellmonkey/reims-studio/compare/v1.2.2...v1.2.3")
    );
    match links {
        Value::Object(entries) => {
            let keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(keys, ["changelog", "compare", "previous_release"]);
        }
        other => panic!("links is not an object: {other:?}"),
    }
    let legs = report.get("legs").and_then(Value::as_array).expect("legs");
    let suffixes: Vec<&str> = legs
        .iter()
        .filter_map(|leg| leg.get("suffix").and_then(Value::as_str))
        .collect();
    assert_eq!(suffixes, ["linux-x64", "windows-x64"]);
    assert_eq!(
        legs[1].get("smoke_test").and_then(Value::as_str),
        Some("pass")
    );
    assert!(legs[0].get("toolchain").is_none());
    let artifacts = report
        .get("artifacts")
        .and_then(Value::as_array)
        .expect("artifacts");
    let exe = artifacts
        .iter()
        .find(|artifact| {
            artifact
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.ends_with(".exe"))
        })
        .expect("exe artifact");
    assert_eq!(
        exe.get("sha256").and_then(Value::as_str),
        Some("6cfe3112ad2ec3522962089ae28742a8e71491b77a460fe1b083477a5892be46")
    );
    assert_eq!(
        report
            .get("checksums")
            .and_then(|checksums| checksums.get("verified")),
        Some(&Value::Bool(true))
    );
    assert_eq!(
        report
            .get("checksums")
            .and_then(|checksums| checksums.get("entries")),
        Some(&Value::Int(5))
    );
    let markdown = std::fs::read_to_string(temp.path.join("BUILD_REPORT.md")).expect("markdown");
    assert!(markdown.contains("### Studio"), "{markdown}");
    assert!(
        markdown.contains(
            "- adds a system tray ([#42](https://github.com/Fellmonkey/reims-studio/issues/42))"
        ),
        "{markdown}"
    );
    assert!(
        markdown.contains("- plain commit without area"),
        "{markdown}"
    );
    assert!(markdown.contains("blob/v1.2.3/CHANGELOG.md"), "{markdown}");
    assert!(markdown.contains("Previous release v1.2.2"), "{markdown}");
    for absent in [
        "## Verification",
        "Smoke tests",
        "[All releases]",
        "[Commit]",
        "Build legs",
        "rustc",
        "x86_64-pc-windows-msvc",
    ] {
        assert!(
            !markdown.contains(absent),
            "{absent} leaked into {markdown}"
        );
    }
}

#[test]
fn tampered_artifact_fails() {
    let temp = TempDir::new("tampered");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    std::fs::write(dist.join("LICENSE"), b"tampered").expect("tamper");
    let error = make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect_err("tampered");
    assert_eq!(error.code, 1);
    assert!(error.message.contains("mismatch"), "{error:?}");
}

#[test]
fn uncovered_artifact_fails() {
    let temp = TempDir::new("uncovered");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    std::fs::write(dist.join("unexpected.bin"), b"extra").expect("extra");
    let error = make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect_err("uncovered");
    assert_eq!(error.code, 1);
    assert!(error.message.contains("does not cover"), "{error:?}");
}

#[test]
fn diverging_per_leg_checksums_fail() {
    let temp = TempDir::new("diverging");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    std::fs::write(
        dist.join("SHA256SUMS-windows-x64"),
        "0".repeat(64) + "  reims-studio-windows-x64.exe\n",
    )
    .expect("manifest");
    let error = make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect_err("diverging");
    assert_eq!(error.code, 1);
    assert!(
        error.message.contains("disagrees with SHA256SUMS"),
        "{error:?}"
    );
}

#[test]
fn missing_appimage_asset_fails() {
    let temp = TempDir::new("missing-appimage");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    std::fs::remove_file(dist.join("reims-studio-linux-x64.AppImage")).expect("remove");
    let mut sums = std::fs::read_to_string(dist.join("SHA256SUMS")).expect("sums");
    sums = sums
        .lines()
        .filter(|line| !line.ends_with("  reims-studio-linux-x64.AppImage"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(dist.join("SHA256SUMS"), sums).expect("sums");
    write_checksums(
        &dist,
        &["reims-studio-linux-x64.tar.gz"],
        "SHA256SUMS-linux-x64",
    );
    let error = make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect_err("missing AppImage");
    assert_eq!(error.code, 1);
    assert!(
        error
            .message
            .contains("leg linux-x64 did not ship reims-studio-linux-x64.AppImage"),
        "{error:?}"
    );
}

#[test]
fn missing_leg_fragment_fails() {
    let temp = TempDir::new("missing-leg");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    std::fs::remove_file(fragments.join("build-report-linux-x64.json")).expect("remove");
    let error = make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect_err("missing leg");
    assert_eq!(error.code, 1);
    assert!(error.message.contains("linux-x64"), "{error:?}");
    assert!(
        error
            .message
            .contains("missing the fragments for ['linux-x64']"),
        "{error:?}"
    );
}

#[test]
fn beta_legs_are_optional_and_merged_when_present() {
    let temp = TempDir::new("beta");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect("x64 release");

    for (suffix, assets) in [
        (
            "windows-arm64-beta",
            &["reims-studio-windows-arm64-beta.exe"][..],
        ),
        (
            "linux-arm64-beta",
            &[
                "reims-studio-linux-arm64-beta.tar.gz",
                "reims-studio-linux-arm64-beta.AppImage",
            ][..],
        ),
    ] {
        for asset in assets {
            std::fs::write(dist.join(asset), b"beta").expect("beta asset");
            let digest = sha256::file(&dist.join(asset)).expect("hash");
            let mut merged = std::fs::read_to_string(dist.join("SHA256SUMS")).expect("merged");
            merged.push_str(&format!("{digest}  {asset}\n"));
            std::fs::write(dist.join("SHA256SUMS"), merged).expect("merged");
        }
        write_checksums(&dist, assets, &format!("SHA256SUMS-{suffix}"));
        write_fragment(
            &fragments,
            &format!("build-report-{suffix}.json"),
            &leg_fragment(suffix),
        );
    }
    make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut no_warnings(),
    )
    .expect("all legs");
    let report = read_report(&temp.path.join("BUILD_REPORT.json"));
    let suffixes: Vec<&str> = report
        .get("legs")
        .and_then(Value::as_array)
        .expect("legs")
        .iter()
        .filter_map(|leg| leg.get("suffix").and_then(Value::as_str))
        .collect();
    assert_eq!(
        suffixes,
        [
            "linux-arm64-beta",
            "linux-x64",
            "windows-arm64-beta",
            "windows-x64"
        ]
    );
}

#[test]
fn beta_fragment_without_asset_is_dropped_with_a_warning() {
    let temp = TempDir::new("beta-drop");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    write_fragment(
        &fragments,
        "build-report-windows-arm64-beta.json",
        &leg_fragment("windows-arm64-beta"),
    );
    let mut warnings = Vec::new();
    make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut warnings,
    )
    .expect("release");
    let warnings = String::from_utf8(warnings).expect("utf8");
    assert!(
        warnings.contains("dropping optional leg windows-arm64-beta"),
        "{warnings}"
    );
    let report = read_report(&temp.path.join("BUILD_REPORT.json"));
    let suffixes: Vec<&str> = report
        .get("legs")
        .and_then(Value::as_array)
        .expect("legs")
        .iter()
        .filter_map(|leg| leg.get("suffix").and_then(Value::as_str))
        .collect();
    assert_eq!(suffixes, ["linux-x64", "windows-x64"]);
}

#[test]
fn arm_beta_leg_without_appimage_is_dropped_with_a_warning() {
    let temp = TempDir::new("arm-beta-drop");
    let dist = dist_fixture(&temp.path);
    let fragments = fragments_fixture(&temp.path);
    let asset = "reims-studio-linux-arm64-beta.tar.gz";
    std::fs::write(dist.join(asset), b"beta archive").expect("beta asset");
    let digest = sha256::file(&dist.join(asset)).expect("hash");
    let mut merged = std::fs::read_to_string(dist.join("SHA256SUMS")).expect("merged");
    merged.push_str(&format!("{digest}  {asset}\n"));
    std::fs::write(dist.join("SHA256SUMS"), merged).expect("merged");
    write_checksums(&dist, &[asset], "SHA256SUMS-linux-arm64-beta");
    write_fragment(
        &fragments,
        "build-report-linux-arm64-beta.json",
        &leg_fragment("linux-arm64-beta"),
    );
    let mut warnings = Vec::new();
    make_release_report(
        &release_args(&temp.path, &dist, &fragments),
        &repo_env(),
        &mut warnings,
    )
    .expect("release");
    let warnings = String::from_utf8(warnings).expect("utf8");
    assert!(
        warnings.contains(
            "dropping optional leg linux-arm64-beta: reims-studio-linux-arm64-beta.AppImage is missing"
        ),
        "{warnings}"
    );
    let report = read_report(&temp.path.join("BUILD_REPORT.json"));
    let suffixes: Vec<&str> = report
        .get("legs")
        .and_then(Value::as_array)
        .expect("legs")
        .iter()
        .filter_map(|leg| leg.get("suffix").and_then(Value::as_str))
        .collect();
    assert_eq!(suffixes, ["linux-x64", "windows-x64"]);
}

#[test]
fn legacy_manifest_parsing_keeps_first_position_for_duplicates() {
    let temp = TempDir::new("sums");
    let path = temp.path.join("SHA256SUMS");
    std::fs::write(&path, "aa  a\nbb  b\naa  *a\n").expect("sums");
    let entries = parse_sums(&path).expect("parse");
    assert_eq!(
        entries,
        vec![
            ("a".to_owned(), "aa".to_owned()),
            ("b".to_owned(), "bb".to_owned()),
        ]
    );
    assert!(verify_checksums(&temp.path, &[]).is_err());
}

#[test]
fn artifacts_with_bad_digests_are_rejected() {
    let temp = TempDir::new("bad-digest");
    let dist = temp.path.join("dist");
    std::fs::create_dir_all(&dist).expect("dist");
    std::fs::write(dist.join("a"), b"a").expect("asset");
    std::fs::write(dist.join("SHA256SUMS"), "00  a\n").expect("sums");
    let artifacts = vec![Artifact {
        name: "a".to_owned(),
        size: 1,
        sha256: sha256::file(&dist.join("a")).expect("hash"),
    }];
    let error = verify_checksums(&dist, &artifacts).expect_err("mismatch");
    assert!(error.message.contains("mismatch"), "{error:?}");
}

#[test]
fn python_compat_helpers() {
    assert_eq!(
        python_list_repr(&["linux-x64".to_owned(), "windows-x64".to_owned()]),
        "['linux-x64', 'windows-x64']"
    );
    assert!(!python_truthy(&Value::Null));
    assert!(!python_truthy(&Value::Object(Vec::new())));
    assert!(python_truthy(&Value::String("x".to_owned())));
    assert!(python_truthy(&Value::Int(-1)));
}

const JUNIT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="reims-studio" tests="3" failures="1" errors="0" skipped="1" time="1.5">
    <testcase classname="gpu" name="probe_ok" time="0.1"/>
    <testcase classname="gpu" name="probe_bad" time="0.2">
      <failure message="boom">trace</failure>
    </testcase>
    <testcase classname="net" name="fetch" time="0.0"><skipped/></testcase>
  </testsuite>
</testsuites>
"#;

fn nightly_fragment(root: &Path, os_name: &str, conclusion: &str, with_junit: bool) -> PathBuf {
    let junit = root.join(format!("junit-{os_name}.xml"));
    if with_junit {
        std::fs::write(&junit, JUNIT).expect("junit");
    }
    let output = root.join(format!("nightly-fragment-{os_name}.json"));
    let argv = vec![
        "--kind".to_owned(),
        "nightly-fragment".to_owned(),
        "--os".to_owned(),
        os_name.to_owned(),
        "--conclusion".to_owned(),
        conclusion.to_owned(),
        "--junit".to_owned(),
        junit.display().to_string(),
        "--output".to_owned(),
        output.display().to_string(),
    ];
    crate::build_report::run(
        &argv,
        &Env::default(),
        &mut std::io::sink(),
        &mut std::io::sink(),
    )
    .expect("fragment");
    output
}

#[test]
fn nightly_fragment_parses_junit() {
    let temp = TempDir::new("nightly-fragment");
    let fragment = read_report(&nightly_fragment(&temp.path, "Linux", "success", true));
    assert_eq!(
        fragment.get("junit").and_then(Value::as_str),
        Some("parsed")
    );
    let tests = fragment.get("tests").expect("tests");
    assert_eq!(tests.get("tests"), Some(&Value::Int(3)));
    assert_eq!(tests.get("failures"), Some(&Value::Int(1)));
    assert_eq!(tests.get("skipped"), Some(&Value::Int(1)));
    assert_eq!(
        tests.get("failed_tests"),
        Some(&Value::Array(vec![Value::string("gpu.probe_bad")]))
    );
    assert_eq!(tests.get("time_seconds"), Some(&Value::Float(0.3)));
    assert!(fragment.get("toolchain").is_none());
}

#[test]
fn nightly_fragment_tolerates_missing_junit() {
    let temp = TempDir::new("nightly-missing");
    let fragment = read_report(&nightly_fragment(&temp.path, "Windows", "failure", false));
    assert_eq!(
        fragment.get("junit").and_then(Value::as_str),
        Some("missing")
    );
    assert_eq!(fragment.get("tests"), Some(&Value::Null));
    assert_eq!(
        fragment.get("conclusion").and_then(Value::as_str),
        Some("failure")
    );
}

#[test]
fn nightly_merge_aggregates_and_reports_failure() {
    let temp = TempDir::new("nightly-merge");
    let linux = nightly_fragment(&temp.path, "Linux", "success", true);
    let windows = nightly_fragment(&temp.path, "Windows", "failure", true);
    let fragments = temp.path.join("fragments");
    std::fs::create_dir_all(&fragments).expect("fragments");
    std::fs::rename(linux, fragments.join("nightly-fragment-Linux.json")).expect("move fragment");
    std::fs::rename(windows, fragments.join("nightly-fragment-Windows.json"))
        .expect("move fragment");
    let github_output = temp.path.join("github-output");
    let env = Env {
        github_output: github_output.display().to_string(),
        ..Env::default()
    };
    let args = Args {
        kind: crate::build_report::Kind::NightlyReport,
        fragments,
        commit: "abc123".to_owned(),
        output_json: temp.path.join("BUILD_REPORT.json"),
        output_md: temp.path.join("BUILD_REPORT.md"),
        ..Args::default()
    };
    make_nightly_report(&args, &env).expect("nightly report");
    let report = read_report(&temp.path.join("BUILD_REPORT.json"));
    assert_eq!(
        report.get("result").and_then(Value::as_str),
        Some("failure")
    );
    let totals = report.get("totals").expect("totals");
    assert_eq!(totals.get("tests"), Some(&Value::Int(6)));
    assert_eq!(totals.get("legs_with_results"), Some(&Value::Int(2)));
    assert_eq!(
        std::fs::read_to_string(&github_output).expect("output"),
        "result=failure\n"
    );
    let markdown = std::fs::read_to_string(temp.path.join("BUILD_REPORT.md")).expect("markdown");
    assert!(markdown.contains("gpu.probe_bad"), "{markdown}");
    assert!(!markdown.contains("skip themselves"), "{markdown}");
}

#[test]
fn nightly_report_needs_fragments() {
    let temp = TempDir::new("nightly-empty");
    let args = Args {
        fragments: temp.path.join("fragments"),
        output_json: temp.path.join("out.json"),
        output_md: temp.path.join("out.md"),
        ..Args::default()
    };
    let error = make_nightly_report(&args, &Env::default()).expect_err("empty");
    assert_eq!(
        error,
        Failure::error(format!(
            "no nightly-leg fragments in {}",
            args.fragments.display()
        ))
    );
}
