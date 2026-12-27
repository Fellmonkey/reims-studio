#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! Pure-module and core-backend tests for the app-jobs subsystem.

mod apps_support;

use std::path::Path;
use std::sync::Arc;

use apps_support::{
    FakePlatform, UUID_A, envelope_json, job_body, plist_xml, png_signature_256, stage_file,
    test_config, write_app,
};
use reims_guest_agent::apps::backend::AppsBackend;
use reims_guest_agent::apps::cache::RecentResultCache;
use reims_guest_agent::apps::core_backend::{
    CoreBackend, base64_encode, sha256_hex, valid_icon_png,
};
use reims_guest_agent::apps::macho::{
    canonicalize_archs, has_x86_64, parse_lipo_archs, parse_macho_archs,
};
use reims_guest_agent::apps::platform::{
    AxRaiseOutcome, AxResizeOutcome, RunningAppInfo, WindowBounds,
};
use reims_guest_agent::apps::plist::{
    is_binary_plist, parse_info_plist, parse_mount_point, top_level_strings,
};
use reims_guest_agent::apps::protocol::{
    ErrorCode, JobOutcome, LaunchArgs, LaunchTarget, UserJob, decode_root_job, decode_user_job,
    encode_result_envelope, parse_job_envelope,
};
use reims_guest_agent::apps::root::{RootPkgConfig, handle_root_job_body};
use reims_guest_agent::apps::staging::{StagedKind, parse_inbox_path, validate_staged};
use serde_json::{Value, json};

fn parse_and_run(backend: &CoreBackend, op: &str, args: Value) -> JobOutcome {
    let body = job_body(UUID_A, op, args);
    let inbound = parse_job_envelope(&body).expect("job envelope");
    let job = decode_user_job(&inbound).expect("decode job");
    backend.execute(&job)
}

fn expect_ok(outcome: JobOutcome) -> Value {
    match outcome {
        JobOutcome::Success(value) => value,
        JobOutcome::Failure(error) => panic!("expected success, got {:?}", error),
    }
}

fn expect_err(outcome: JobOutcome) -> (ErrorCode, Option<Value>) {
    match outcome {
        JobOutcome::Success(value) => panic!("expected failure, got {value}"),
        JobOutcome::Failure(error) => (error.code, error.detail),
    }
}

fn thin_bytes(cputype: u32, little_endian: bool) -> Vec<u8> {
    let mut bytes = if little_endian {
        vec![0xCF, 0xFA, 0xED, 0xFE]
    } else {
        vec![0xFE, 0xED, 0xFA, 0xCF]
    };
    if little_endian {
        bytes.extend_from_slice(&cputype.to_le_bytes());
    } else {
        bytes.extend_from_slice(&cputype.to_be_bytes());
    }
    bytes.extend_from_slice(&[0_u8; 24]);
    bytes
}

fn fat_bytes(entries: &[u32], fat64: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(if fat64 {
        &[0xCA, 0xFE, 0xBA, 0xBF]
    } else {
        &[0xCA, 0xFE, 0xBA, 0xBE]
    });
    bytes.extend_from_slice(&u32::try_from(entries.len()).unwrap_or(0).to_be_bytes());
    for cputype in entries {
        bytes.extend_from_slice(&cputype.to_be_bytes());
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        if fat64 {
            bytes.extend_from_slice(&0_u64.to_be_bytes());
            bytes.extend_from_slice(&0_u64.to_be_bytes());
            bytes.extend_from_slice(&0_u32.to_be_bytes());
            bytes.extend_from_slice(&0_u32.to_be_bytes());
        } else {
            bytes.extend_from_slice(&0_u32.to_be_bytes());
            bytes.extend_from_slice(&0_u32.to_be_bytes());
            bytes.extend_from_slice(&0_u32.to_be_bytes());
        }
    }
    bytes
}

#[test]
fn macho_parser_handles_thin_fat_and_invalid_headers() {
    assert_eq!(
        parse_macho_archs(&thin_bytes(0x0100_0007, true)),
        vec![String::from("x86_64")]
    );
    assert_eq!(
        parse_macho_archs(&thin_bytes(0x0100_000C, true)),
        vec![String::from("arm64")]
    );
    assert_eq!(
        parse_macho_archs(&thin_bytes(0x0100_0007, false)),
        vec![String::from("x86_64")]
    );
    assert_eq!(
        parse_macho_archs(&thin_bytes(0x0100_000C, false)),
        vec![String::from("arm64")]
    );
    assert_eq!(
        parse_macho_archs(&fat_bytes(&[0x0100_000C, 0x0100_0007], false)),
        vec![String::from("arm64"), String::from("x86_64")]
    );
    assert_eq!(
        parse_macho_archs(&fat_bytes(&[0x0100_0007, 0x0100_0007], true)),
        vec![String::from("x86_64")]
    );
    assert!(parse_macho_archs(&fat_bytes(&[0x0000_0007, 18], false)).is_empty());
    assert!(parse_macho_archs(&fat_bytes(&[], false)).is_empty());
    assert!(parse_macho_archs(&[0, 1, 2, 3, 4, 5]).is_empty());
    assert!(parse_macho_archs(b"#!/bin/sh\n").is_empty());
    let mut truncated = fat_bytes(&[0x0100_000C, 0x0100_0007], false);
    truncated.truncate(20);
    assert!(parse_macho_archs(&truncated).is_empty());
    let thirty_three: Vec<u32> = vec![0x0100_0007; 33];
    assert!(parse_macho_archs(&fat_bytes(&thirty_three, false)).is_empty());
    assert_eq!(
        parse_lipo_archs("x86_64 arm64e\n"),
        vec![String::from("arm64"), String::from("x86_64")]
    );
    assert_eq!(
        canonicalize_archs(vec![
            String::from("x86_64"),
            String::from("ppc"),
            String::from("x86_64")
        ]),
        vec![String::from("x86_64")]
    );
    assert!(has_x86_64(&[String::from("arm64"), String::from("x86_64")]));
    assert!(!has_x86_64(&[String::from("arm64")]));
}

#[test]
fn plist_parser_reads_info_and_mount_point() {
    let xml = plist_xml("com.example.Foo", "Foo", "FooBin", "1.2.3");
    let info = parse_info_plist(&xml).expect("info");
    assert_eq!(info.bundle, "com.example.Foo");
    assert_eq!(info.name.as_deref(), Some("Foo"));
    assert_eq!(info.executable.as_deref(), Some("FooBin"));
    assert_eq!(info.version.as_deref(), Some("1.2.3"));
    let nested = top_level_strings(&xml).expect("top level");
    assert!(!nested.contains_key("CFBundleTypeName"));
    let escaped = "<?xml version=\"1.0\"?><plist><dict><key>CFBundleName</key><string>A &amp; B</string></dict></plist>";
    assert_eq!(
        parse_info_plist(escaped).expect("escaped").name.as_deref(),
        Some("A & B")
    );
    assert!(top_level_strings("<plist><string>x</string></plist>").is_none());
    assert!(is_binary_plist(b"bplist00rest"));
    assert!(!is_binary_plist(b"<?xml"));
    let attach = r#"<?xml version="1.0"?><plist version="1.0"><array><dict><key>dev-entry</key><string>/dev/disk4</string><key>mount-point</key><string>/Volumes/Foo &amp; Bar</string></dict></array></plist>"#;
    assert_eq!(
        parse_mount_point(attach).as_deref(),
        Some("/Volumes/Foo & Bar")
    );
    assert_eq!(parse_mount_point("<plist></plist>"), None);
}

#[test]
fn staging_path_validation_rejects_escapes() {
    let ok = format!(".apps-inbox/{UUID_A}/Foo.dmg");
    let parsed = parse_inbox_path(&ok).expect("valid path");
    assert_eq!(parsed.name, "Foo.dmg");
    for bad in [
        "../escape.dmg",
        ".apps-inbox/not-uuid/Foo.dmg",
        ".apps-inbox/6F1C2A9E-0D4B-4C7A-9F0E-2B3C4D5E6F70/Foo.dmg",
        ".apps-inbox/6f1c2a9e-0d4b-5c7a-9f0e-2b3c4d5e6f70/Foo.dmg",
        ".apps-inbox/00000000-0000-4000-8000-000000000000/..",
        ".apps-inbox/00000000-0000-4000-8000-000000000000/a/b.dmg",
        ".apps-inbox/00000000-0000-4000-8000-000000000000/Foo.dmg/",
        ".apps-inbox\\00000000-0000-4000-8000-000000000000\\Foo.dmg",
        ".apps-inbox/00000000-0000-4000-8000-000000000000/Foo\u{0007}.dmg",
    ] {
        assert!(parse_inbox_path(bad).is_err(), "{bad:?} must be rejected");
    }
    let root = tempfile::tempdir().expect("temp");
    let share = root.path().join("share");
    std::fs::create_dir_all(&share).expect("share");
    let staged = stage_file(&share, UUID_A, "Foo.dmg", b"image");
    let rel = parse_inbox_path(&format!(".apps-inbox/{UUID_A}/Foo.dmg")).expect("rel");
    assert_eq!(
        validate_staged(&share, &rel, StagedKind::Dmg).expect("valid staged"),
        std::fs::canonicalize(&staged).expect("canon")
    );
    assert!(validate_staged(&share, &rel, StagedKind::App).is_err());
    // A symlinked target is refused.
    #[cfg(unix)]
    {
        let link_name = "Link.dmg";
        std::os::unix::fs::symlink(
            &staged,
            share.join(".apps-inbox").join(UUID_A).join(link_name),
        )
        .expect("symlink");
        let link_rel = parse_inbox_path(&format!(".apps-inbox/{UUID_A}/{link_name}")).expect("rel");
        assert!(validate_staged(&share, &link_rel, StagedKind::Dmg).is_err());
    }
    // Missing target is invalid.
    let missing = parse_inbox_path(&format!(".apps-inbox/{UUID_A}/Missing.dmg")).expect("rel");
    assert!(validate_staged(&share, &missing, StagedKind::Dmg).is_err());
}

#[test]
fn cache_retains_bounded_recent_results() {
    let mut cache = RecentResultCache::with_limits(3, 1000);
    cache.insert("a", "body-a", 0);
    cache.insert("b", "body-b", 100);
    assert_eq!(cache.get("a", 200).as_deref(), Some("body-a"));
    assert_eq!(cache.get("a", 1001), None);
    cache.insert("c", "body-c", 300);
    cache.insert("d", "body-d", 400);
    assert_eq!(cache.len(), 3);
    assert_eq!(cache.get("b", 400), Some(String::from("body-b")));
    let json = cache.to_json();
    let mut loaded = RecentResultCache::load_json(&json);
    assert_eq!(loaded.get("d", 500).as_deref(), Some("body-d"));
    assert!(RecentResultCache::load_json("not json").is_empty());
    assert!(RecentResultCache::load_json(r#"{"v":2,"entries":[]}"#).is_empty());
}

#[test]
fn protocol_validates_envelopes_arguments_and_limits() {
    let body = job_body(
        UUID_A,
        "list_apps",
        json!({"with_icons": true, "icon_size": 256, "max_icons": 48}),
    );
    let inbound = parse_job_envelope(&body).expect("valid envelope");
    assert!(decode_user_job(&inbound).is_ok());
    let bad_body =
        br#"{"v":1,"id":"bad","op":"list_apps","args":{},"ttl_ms":1,"lease_ms":1,"created_ms":1}"#;
    assert!(parse_job_envelope(bad_body).is_err());
    let extra = br#"{"v":1,"id":"6f1c2a9e-0d4b-4c7a-9f0e-2b3c4d5e6f70","op":"shrink","args":{},"ttl_ms":1,"lease_ms":1,"created_ms":1,"extra":1}"#;
    assert!(parse_job_envelope(extra).is_err());
    let mut oversized = body.clone();
    oversized.resize(70 * 1024, b' ');
    assert!(parse_job_envelope(&oversized).is_err());
    let decoded = decode_user_job(&parse_job_envelope(&body).expect("env")).expect("job");
    assert_eq!(decoded.op_name(), "list_apps");
    // Unknown and disallowed ops.
    let install_pkg = json!({"path": format!(".apps-inbox/{UUID_A}/Foo.pkg"), "sha256": "b".repeat(64), "replace": false});
    let inbound =
        parse_job_envelope(&job_body(UUID_A, "install_pkg", install_pkg.clone())).expect("env");
    assert_eq!(
        decode_user_job(&inbound).expect_err("unsupported").code,
        ErrorCode::Unsupported
    );
    assert!(decode_root_job(&inbound).is_ok());
    let inbound = parse_job_envelope(&job_body(UUID_A, "list_apps", json!({"with_icons": false})))
        .expect("env");
    assert_eq!(
        decode_root_job(&inbound).expect_err("unsupported").code,
        ErrorCode::Unsupported
    );
    // Invalid arguments.
    for (op, args) in [
        ("list_apps", json!({"with_icons": true, "icon_size": 512})),
        ("list_apps", json!({"with_icons": true, "max_icons": 49})),
        ("launch", json!({})),
        (
            "launch",
            json!({"bundle": "a", "path": "/Applications/A.app"}),
        ),
        ("uninstall", json!({"bundle": ""})),
        (
            "resize_window",
            json!({"pid": 1, "window_id": 2, "x": 0, "y": 0, "w": 63, "h": 600}),
        ),
        ("shrink", json!({"extra": true})),
    ] {
        let inbound = parse_job_envelope(&job_body(UUID_A, op, args)).expect("env");
        assert!(decode_user_job(&inbound).is_err(), "{op} must fail");
    }
    let inbound = parse_job_envelope(&job_body(
        UUID_A,
        "launch",
        json!({"path": "/etc/../Applications/A.app"}),
    ))
    .expect("env");
    assert_eq!(
        decode_user_job(&inbound).expect_err("path").code,
        ErrorCode::InvalidPath
    );
    let inbound = parse_job_envelope(&job_body(
        UUID_A,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Foo.dmg"),
            "kind": "app",
            "sha256": "a".repeat(64),
            "replace": false
        }),
    ))
    .expect("env");
    assert_eq!(
        decode_user_job(&inbound).expect_err("kind mismatch").code,
        ErrorCode::InvalidPath
    );
    // Result envelope sanitizes and enforces limits.
    let ok = encode_result_envelope(UUID_A, "launch", &JobOutcome::Success(json!({"pid": 412})));
    let value: Value = serde_json::from_str(&ok).expect("json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["pid"], 412);
    let bad_msg = format!("line1\n{}", "x".repeat(2000));
    let failed = encode_result_envelope(
        UUID_A,
        "launch",
        &JobOutcome::Failure(reims_guest_agent::apps::protocol::GuestError::new(
            ErrorCode::Failed,
            bad_msg,
        )),
    );
    let value: Value = serde_json::from_str(&failed).expect("json");
    let message = value["error"]["message"].as_str().expect("message");
    assert!(!message.contains('\n'));
    assert!(message.len() <= 1024);
    let huge_small = encode_result_envelope(
        UUID_A,
        "launch",
        &JobOutcome::Success(json!({"blob": "x".repeat(70 * 1024)})),
    );
    assert_eq!(envelope_json(&huge_small)["error"]["code"], "TooLarge");
    let huge_list = encode_result_envelope(
        UUID_A,
        "list_apps",
        &JobOutcome::Success(json!({"blob": "x".repeat(70 * 1024)})),
    );
    assert_eq!(envelope_json(&huge_list)["ok"], true);
}

fn backend_fixture() -> (
    tempfile::TempDir,
    CoreBackend,
    FakePlatform,
    reims_guest_agent::apps::backend::BackendConfig,
) {
    let directory = tempfile::tempdir().expect("temp");
    let config = test_config(directory.path());
    let platform = FakePlatform::new();
    let backend = CoreBackend::new(config.clone(), Arc::new(platform.clone()));
    (directory, backend, platform, config)
}

#[test]
fn list_apps_reports_sorted_metadata_arch_and_icons() {
    let (directory, backend, platform, config) = backend_fixture();
    let foo = write_app(
        &config.applications_dir,
        "Foo.app",
        "com.example.Foo",
        "Foo",
        &["x86_64", "arm64"],
        Some("1.2"),
    );
    write_app(
        &config.applications_dir,
        "Bar.app",
        "com.example.Bar",
        "Bar",
        &["arm64"],
        None,
    );
    std::fs::create_dir_all(&config.user_applications_dir).expect("user apps");
    let local = write_app(
        &config.user_applications_dir,
        "Local.app",
        "com.example.Local",
        "Local",
        &["x86_64"],
        Some("0.1"),
    );
    let png = png_signature_256();
    assert!(valid_icon_png(&png));
    platform.with(|state| {
        state.icons.insert(foo.clone(), png.clone());
        state.icons.insert(local.clone(), png.clone());
    });
    let result = expect_ok(parse_and_run(
        &backend,
        "list_apps",
        json!({"with_icons": true, "icon_size": 256, "max_icons": 48}),
    ));
    assert_eq!(result["guest_arch"], "x86_64");
    let apps = result["apps"].as_array().expect("apps");
    let names: Vec<&str> = apps
        .iter()
        .map(|app| app["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, vec!["Bar", "Foo", "Local"]);
    assert_eq!(apps[0]["arch"], json!(["arm64"]));
    assert_eq!(apps[0]["version"], Value::Null);
    assert_eq!(apps[1]["bundle"], "com.example.Foo");
    assert_eq!(apps[1]["arch"], json!(["arm64", "x86_64"]));
    assert_eq!(apps[1]["version"], "1.2");
    assert!(
        apps[2]["path"]
            .as_str()
            .expect("path")
            .ends_with("Local.app")
    );
    let icons = result["icons"].as_array().expect("icons");
    assert_eq!(icons.len(), 2);
    assert_eq!(icons[0]["bundle"], "com.example.Foo");
    assert_eq!(icons[0]["sha256"], sha256_hex(&png));
    assert_eq!(icons[0]["png"], base64_encode(&png));
    assert_eq!(result["icons_truncated"], false);
    // Filter and icon cap.
    let filtered = expect_ok(parse_and_run(
        &backend,
        "list_apps",
        json!({"with_icons": true, "max_icons": 1, "bundles": ["com.example.Foo", "com.example.Local"]}),
    ));
    assert_eq!(filtered["apps"].as_array().map(Vec::len), Some(2));
    assert_eq!(filtered["icons"].as_array().map(Vec::len), Some(1));
    assert_eq!(filtered["icons_truncated"], true);
    let no_icons = expect_ok(parse_and_run(
        &backend,
        "list_apps",
        json!({"with_icons": false}),
    ));
    assert_eq!(no_icons["icons"].as_array().map(Vec::len), Some(0));
    let _ = directory;
    // Too many apps is TooLarge.
    let (directory, backend, _platform, config) = backend_fixture();
    for index in 0..513 {
        std::fs::create_dir_all(config.applications_dir.join(format!("A{index:03}.app")))
            .expect("app dir");
    }
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "list_apps",
        json!({"with_icons": false}),
    ));
    assert_eq!(code, ErrorCode::TooLarge);
    assert_eq!(detail.expect("detail")["limit"], "apps");
    let _ = directory;
}

#[test]
fn install_app_replaces_validates_arch_and_falls_back_to_user_root() {
    let (directory, backend, platform, config) = backend_fixture();
    let source_dir = directory.path().join("src");
    let app = write_app(
        &source_dir,
        "Foo.app",
        "com.example.Foo",
        "Foo",
        &["x86_64", "arm64"],
        Some("2.0"),
    );
    let staged_dir = config
        .share_root
        .join(".apps-inbox")
        .join(UUID_A)
        .join("Foo.app");
    apps_support::copy_dir(&app, &staged_dir);
    let args = json!({
        "path": format!(".apps-inbox/{UUID_A}/Foo.app"),
        "kind": "app",
        "sha256": "0".repeat(64),
        "replace": false,
    });
    let result = expect_ok(parse_and_run(&backend, "install", args.clone()));
    assert_eq!(result["bundle"], "com.example.Foo");
    assert_eq!(result["name"], "Foo");
    assert_eq!(result["version"], "2.0");
    assert_eq!(result["arch"], json!(["arm64", "x86_64"]));
    assert_eq!(result["replaced"], false);
    let installed = config.applications_dir.join("Foo.app");
    assert!(installed.is_dir());
    assert_eq!(
        Path::new(result["installed_path"].as_str().expect("path")),
        installed.as_path()
    );
    assert!(
        platform
            .command_args("ditto")
            .iter()
            .any(|args| { args[1].ends_with("Foo.app") })
    );
    assert!(
        platform
            .command_args("xattr")
            .iter()
            .any(|args| args.contains(&String::from("com.apple.quarantine")))
    );
    // Second install without replace fails with the conflict path.
    let (code, detail) = expect_err(parse_and_run(&backend, "install", args.clone()));
    assert_eq!(code, ErrorCode::AlreadyExists);
    assert_eq!(
        detail.expect("detail")["path"],
        installed.to_string_lossy().as_ref()
    );
    // Replace moves the old bundle to the Trash and installs again.
    let replace_args = json!({
        "path": format!(".apps-inbox/{UUID_A}/Foo.app"),
        "kind": "app",
        "sha256": "0".repeat(64),
        "replace": true,
    });
    let replaced = expect_ok(parse_and_run(&backend, "install", replace_args));
    assert_eq!(replaced["replaced"], true);
    assert_eq!(platform.with(|state| state.trashed.len()), 1);
    // arm64-only bundle is refused before copying.
    let arm_only_dir = directory.path().join("arm-src");
    let arm_app = write_app(
        &arm_only_dir,
        "Arm.app",
        "com.example.Arm",
        "Arm",
        &["arm64"],
        Some("1.0"),
    );
    let staged_arm = config
        .share_root
        .join(".apps-inbox")
        .join(UUID_A)
        .join("Arm.app");
    apps_support::copy_dir(&arm_app, &staged_arm);
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Arm.app"),
            "kind": "app",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ));
    assert_eq!(code, ErrorCode::UnsupportedArch);
    let detail = detail.expect("detail");
    assert_eq!(detail["arch"], json!(["arm64"]));
    assert_eq!(detail["guest_arch"], "x86_64");
    // Missing Info.plist is InvalidBundle.
    let bad_dir = directory.path().join("bad-src");
    std::fs::create_dir_all(bad_dir.join("Broken.app").join("Contents")).expect("broken");
    let staged_bad = config
        .share_root
        .join(".apps-inbox")
        .join(UUID_A)
        .join("Broken.app");
    apps_support::copy_dir(&bad_dir.join("Broken.app"), &staged_bad);
    let (code, _) = expect_err(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Broken.app"),
            "kind": "app",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ));
    assert_eq!(code, ErrorCode::InvalidBundle);
    // kind pkg is always NeedsElevation on the user channel, before any path check.
    let pkg_inbound = parse_job_envelope(&job_body(
        UUID_A,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Foo.pkg"),
            "kind": "pkg",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ))
    .expect("pkg envelope");
    let error = decode_user_job(&pkg_inbound).expect_err("pkg rejected");
    assert_eq!(error.code, ErrorCode::NeedsElevation);
    assert_eq!(
        error.detail.expect("detail")["reason"],
        "helper_unavailable"
    );
    let pkg_bad_path = parse_job_envelope(&job_body(
        UUID_A,
        "install",
        json!({
            "path": "not-a-staged-path",
            "kind": "pkg",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ))
    .expect("pkg envelope");
    let error = decode_user_job(&pkg_bad_path).expect_err("pkg rejected first");
    assert_eq!(error.code, ErrorCode::NeedsElevation);
    // Fallback to the per-user Applications directory when /Applications is denied.
    let (directory, backend, platform, config) = backend_fixture();
    let source_dir = directory.path().join("src2");
    let app = write_app(
        &source_dir,
        "Fallback.app",
        "com.example.Fallback",
        "Fallback",
        &["x86_64"],
        Some("1.0"),
    );
    let staged = config
        .share_root
        .join(".apps-inbox")
        .join(UUID_A)
        .join("Fallback.app");
    apps_support::copy_dir(&app, &staged);
    platform.with(|state| state.deny_writable.push(config.applications_dir.clone()));
    let result = expect_ok(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Fallback.app"),
            "kind": "app",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ));
    assert!(
        result["installed_path"]
            .as_str()
            .expect("path")
            .contains("home")
    );
    assert!(config.user_applications_dir.join("Fallback.app").is_dir());
    // Both roots denied -> NeedsElevation permission_denied.
    platform.with(|state| {
        state
            .deny_writable
            .push(config.user_applications_dir.clone())
    });
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Fallback.app"),
            "kind": "app",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ));
    assert_eq!(code, ErrorCode::NeedsElevation);
    assert_eq!(detail.expect("detail")["reason"], "permission_denied");
}

#[test]
fn install_dmg_verifies_hash_attaches_installs_and_always_detaches() {
    let (directory, backend, platform, config) = backend_fixture();
    let image_bytes = b"fake disk image bytes";
    let staged = stage_file(&config.share_root, UUID_A, "Foo.dmg", image_bytes);
    let hash = sha256_hex(image_bytes);
    let mount = directory.path().join("mnt");
    write_app(
        &mount,
        "FromDmg.app",
        "com.example.FromDmg",
        "FromDmg",
        &["x86_64"],
        Some("3.1"),
    );
    platform.with(|state| state.hdiutil_mount = Some(mount.clone()));
    // Wrong hash fails before attach.
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Foo.dmg"),
            "kind": "dmg",
            "sha256": "0".repeat(64),
            "replace": false,
        }),
    ));
    assert_eq!(code, ErrorCode::HashMismatch);
    assert_eq!(detail.expect("detail")["expected"], "0".repeat(64));
    assert!(platform.command_args("hdiutil").is_empty());
    let result = expect_ok(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Foo.dmg"),
            "kind": "dmg",
            "sha256": hash,
            "replace": false,
        }),
    ));
    assert_eq!(result["bundle"], "com.example.FromDmg");
    assert_eq!(result["version"], "3.1");
    assert!(config.applications_dir.join("FromDmg.app").is_dir());
    let hdiutil = platform.command_args("hdiutil");
    assert_eq!(hdiutil.len(), 2);
    assert_eq!(hdiutil[0][0], "attach");
    assert!(hdiutil[0].contains(&"-nobrowse".to_owned()));
    assert!(hdiutil[0].contains(&"-readonly".to_owned()));
    assert!(hdiutil[0].contains(&"-noautoopen".to_owned()));
    assert!(hdiutil[0].contains(&"-plist".to_owned()));
    let canonical_staged = std::fs::canonicalize(&staged).expect("canonical staged");
    assert!(hdiutil[0].contains(&canonical_staged.to_string_lossy().into_owned()));
    assert_eq!(hdiutil[1][0], "detach");
    assert!(hdiutil[1].contains(&"-force".to_owned()));
    // Two apps in the image -> InvalidBundle, still detached.
    let (directory2, backend2, platform2, config2) = backend_fixture();
    let staged2 = stage_file(&config2.share_root, UUID_A, "Two.dmg", image_bytes);
    let mount2 = directory2.path().join("mnt2");
    write_app(
        &mount2,
        "One.app",
        "com.example.One",
        "One",
        &["x86_64"],
        Some("1"),
    );
    write_app(
        &mount2,
        "Two.app",
        "com.example.Two",
        "Two",
        &["x86_64"],
        Some("1"),
    );
    platform2.with(|state| state.hdiutil_mount = Some(mount2));
    let (code, _) = expect_err(parse_and_run(
        &backend2,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Two.dmg"),
            "kind": "dmg",
            "sha256": sha256_hex(image_bytes),
            "replace": false,
        }),
    ));
    assert_eq!(code, ErrorCode::InvalidBundle);
    assert_eq!(platform2.command_args("hdiutil").len(), 2);
    assert_eq!(platform2.command_args("hdiutil")[1][0], "detach");
    let _ = staged;
    let _ = staged2;
}

#[test]
fn launch_uninstall_raise_and_resize_window_paths() {
    let (directory, backend, platform, config) = backend_fixture();
    let foo = write_app(
        &config.applications_dir,
        "Foo.app",
        "com.example.Foo",
        "Foo",
        &["x86_64"],
        Some("1"),
    );
    platform.with(|state| {
        state.running.push(RunningAppInfo {
            pid: 412,
            bundle: String::from("com.example.Foo"),
            path: Some(foo.to_string_lossy().into_owned()),
        });
    });
    // Launch by bundle.
    let result = expect_ok(parse_and_run(
        &backend,
        "launch",
        json!({"bundle": "com.example.Foo"}),
    ));
    assert_eq!(result["pid"], 412);
    assert!(
        platform
            .command_args("open")
            .iter()
            .any(|args| args[0] == "-a" && args[1].ends_with("Foo.app"))
    );
    // Launch by path uses the same backend path and containment rules.
    let inbound = parse_job_envelope(&job_body(
        UUID_A,
        "launch",
        json!({"bundle": "com.example.Foo"}),
    ))
    .expect("env");
    let _ = inbound;
    let path_job = decode_user_job(
        &parse_job_envelope(&job_body(
            UUID_A,
            "launch",
            json!({"path": format!("{}/Foo.app", config.applications_dir.display())}),
        ))
        .expect("env"),
    );
    // POSIX '/' validation is in the protocol; on Windows the fixture path is
    // not POSIX-absolute, so use the direct backend target for the path check.
    if let Ok(job) = path_job {
        let result = expect_ok(backend.execute(&job));
        assert_eq!(result["pid"], 412);
    }
    let outside = directory.path().join("Outside.app");
    std::fs::create_dir_all(&outside).expect("outside");
    let outside_target = reims_guest_agent::apps::protocol::LaunchTarget::Path(
        outside.to_string_lossy().into_owned(),
    );
    let job = reims_guest_agent::apps::protocol::UserJob::Launch(
        reims_guest_agent::apps::protocol::LaunchArgs {
            target: outside_target,
        },
    );
    let (code, _) = expect_err(backend.execute(&job));
    assert_eq!(code, ErrorCode::InvalidPath);
    let (code, _) = expect_err(parse_and_run(
        &backend,
        "launch",
        json!({"bundle": "com.example.Missing"}),
    ));
    assert_eq!(code, ErrorCode::NotFound);
    // Open failure maps to Failed{stage:"open"}.
    platform.with(|state| state.open_exit = Some(1));
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "launch",
        json!({"bundle": "com.example.Foo"}),
    ));
    assert_eq!(code, ErrorCode::Failed);
    assert_eq!(detail.expect("detail")["stage"], "open");
    // Raise without AX falls back to activation.
    let result = expect_ok(parse_and_run(
        &backend,
        "raise_window",
        json!({"pid": 412, "window_id": 1042}),
    ));
    assert_eq!(result["activated"], true);
    assert_eq!(result["raised_window"], false);
    assert_eq!(result["method"], "app_activate");
    // Raise with AX uses kAXRaiseAction.
    platform.with(|state| {
        state.ax_trusted = true;
        state.ax_raise_result = AxRaiseOutcome::Raised;
    });
    let result = expect_ok(parse_and_run(&backend, "raise_window", json!({"pid": 412})));
    assert_eq!(result["method"], "ax");
    assert_eq!(result["raised_window"], true);
    // Resize requires AX.
    platform.with(|state| state.ax_trusted = false);
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "resize_window",
        json!({"pid": 412, "window_id": 1042, "x": 10, "y": 20, "w": 900, "h": 600}),
    ));
    assert_eq!(code, ErrorCode::NeedsAccessibility);
    assert_eq!(detail.expect("detail")["pid"], 412);
    platform.with(|state| {
        state.ax_trusted = true;
        state.ax_resize_result = AxResizeOutcome::Applied(WindowBounds {
            x: 12,
            y: 24,
            w: 800,
            h: 500,
        });
    });
    let result = expect_ok(parse_and_run(
        &backend,
        "resize_window",
        json!({"pid": 412, "window_id": 1042, "x": 10, "y": 20, "w": 900, "h": 600}),
    ));
    assert_eq!(
        result,
        json!({"applied": true, "x": 12, "y": 24, "w": 800, "h": 500})
    );
    platform.with(|state| state.ax_resize_result = AxResizeOutcome::WindowNotFound);
    let (code, _) = expect_err(parse_and_run(
        &backend,
        "resize_window",
        json!({"pid": 412, "window_id": 999, "x": 10, "y": 20, "w": 900, "h": 600}),
    ));
    assert_eq!(code, ErrorCode::NotFound);
    // Unknown pid.
    let (code, _) = expect_err(parse_and_run(&backend, "raise_window", json!({"pid": 999})));
    assert_eq!(code, ErrorCode::NotFound);
    // Uninstall moves the bundle to the Trash and reports the original path.
    let result = expect_ok(parse_and_run(
        &backend,
        "uninstall",
        json!({"bundle": "com.example.Foo"}),
    ));
    assert_eq!(result["bundle"], "com.example.Foo");
    assert!(
        result["removed_path"]
            .as_str()
            .expect("path")
            .ends_with("Foo.app")
    );
    assert!(!foo.exists());
    let (code, _) = expect_err(parse_and_run(
        &backend,
        "uninstall",
        json!({"bundle": "com.example.Foo"}),
    ));
    assert_eq!(code, ErrorCode::NotFound);
    // Permission failure maps to NeedsElevation.
    let _ = write_app(
        &config.applications_dir,
        "Bar.app",
        "com.example.Bar",
        "Bar",
        &["x86_64"],
        Some("1"),
    );
    platform.with(|state| state.trash_denied = true);
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "uninstall",
        json!({"bundle": "com.example.Bar"}),
    ));
    assert_eq!(code, ErrorCode::NeedsElevation);
    assert_eq!(detail.expect("detail")["reason"], "permission_denied");
    let _ = directory;
}

#[test]
fn shrink_preflight_and_shrink_report_disk_state() {
    let (_directory, backend, platform, config) = backend_fixture();
    platform.with(|state| {
        state
            .extra_paths
            .insert(std::path::PathBuf::from(&config.diskutil));
    });
    let preflight = expect_ok(parse_and_run(&backend, "shrink_preflight", json!({})));
    assert_eq!(preflight["free_bytes"], 50000_u64 * 1024);
    assert_eq!(preflight["apfs"], true);
    assert_eq!(preflight["trim_supported"], true);
    assert_eq!(
        preflight["volume"],
        config.data_volume.to_string_lossy().as_ref()
    );
    let shrunk = expect_ok(parse_and_run(&backend, "shrink", json!({})));
    assert_eq!(shrunk["method"], "apfs_trimspace");
    assert_eq!(shrunk["supported"], true);
    let trim = platform.command_args("diskutil");
    assert!(
        trim.iter()
            .any(|args| args[0] == "apfs" && args[1] == "trimspace")
    );
    assert_eq!(shrunk["trimmed_bytes"], 4096);
    // Non-APFS volume reports trim unsupported and shrink is a no-op success.
    let (_directory, backend, platform, config) = backend_fixture();
    platform.with(|state| state.diskutil_apfs = false);
    let preflight = expect_ok(parse_and_run(&backend, "shrink_preflight", json!({})));
    assert_eq!(preflight["apfs"], false);
    assert_eq!(preflight["trim_supported"], false);
    let shrunk = expect_ok(parse_and_run(&backend, "shrink", json!({})));
    assert_eq!(
        shrunk,
        json!({"trimmed_bytes": 0, "method": "none", "supported": false})
    );
    let _ = config;
}

#[test]
fn root_install_pkg_validates_runs_installer_and_replays_cache() {
    let directory = tempfile::tempdir().expect("temp");
    let config = test_config(directory.path());
    let platform = FakePlatform::new();
    let pkg_bytes = b"fake pkg payload";
    let pkg_path = stage_file(&config.share_root, UUID_A, "Foo.pkg", pkg_bytes);
    let hash = sha256_hex(pkg_bytes);
    let source_root = directory.path().join("pkg-app");
    let source_app = write_app(
        &source_root,
        "PkgApp.app",
        "com.example.PkgApp",
        "PkgApp",
        &["x86_64"],
        Some("4.2"),
    );
    platform.with(|state| {
        state.installer_app_source = Some(source_app.clone());
        state.applications_dir = Some(config.applications_dir.clone());
    });
    let mut root_config = RootPkgConfig::macos(&config.share_root, Arc::new(platform.clone()));
    root_config.applications_dir = config.applications_dir.clone();
    root_config.installer = config.installer.clone();
    root_config.locate_wait_ms = 0;
    root_config.cache_path = Some(directory.path().join("pkg-results.json"));
    let mut cache = RecentResultCache::new();
    let args =
        json!({"path": format!(".apps-inbox/{UUID_A}/Foo.pkg"), "sha256": hash, "replace": false});
    let body = job_body(UUID_A, "install_pkg", args.clone());
    let response = handle_root_job_body(&body, &root_config, &mut cache, 1000).expect("result");
    let value = envelope_json(&response);
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["bundle"], "com.example.PkgApp");
    assert_eq!(value["result"]["name"], "PkgApp");
    assert_eq!(value["result"]["version"], "4.2");
    assert_eq!(value["result"]["arch"], json!(["x86_64"]));
    assert_eq!(value["result"]["replaced"], false);
    assert_eq!(value["result"]["elevation"], "root_helper");
    assert_eq!(platform.with(|state| state.installer_runs), 1);
    let installer = platform.command_args("installer");
    assert_eq!(installer.len(), 1);
    assert_eq!(installer[0][0], "-pkg");
    let canonical_pkg = std::fs::canonicalize(&pkg_path).expect("canonical pkg");
    assert_eq!(
        Path::new(&installer[0][1]),
        canonical_pkg.as_path(),
        "{installer:?}"
    );
    assert_eq!(installer[0][2], "-target");
    assert_eq!(installer[0][3], "/");
    // Redelivery with the same id replays the result without rerunning installer.
    let replay = handle_root_job_body(&body, &root_config, &mut cache, 1100).expect("replay");
    assert_eq!(replay, response);
    assert_eq!(platform.with(|state| state.installer_runs), 1);
    // Wrong hash never invokes installer.
    let bad_hash = job_body(
        "44444444-4444-4444-8444-444444444444",
        "install_pkg",
        json!({"path": format!(".apps-inbox/{UUID_A}/Foo.pkg"), "sha256": "0".repeat(64), "replace": false}),
    );
    let response =
        handle_root_job_body(&bad_hash, &root_config, &mut cache, 1200).expect("hash result");
    let value = envelope_json(&response);
    assert_eq!(value["error"]["code"], "HashMismatch");
    assert_eq!(platform.with(|state| state.installer_runs), 1);
    // Path traversal and unknown ops are rejected.
    let traversal = job_body(
        "11111111-1111-4111-8111-111111111111",
        "install_pkg",
        json!({"path": "../Foo.pkg", "sha256": "0".repeat(64), "replace": false}),
    );
    let value = envelope_json(
        &handle_root_job_body(&traversal, &root_config, &mut cache, 1300).expect("result"),
    );
    assert_eq!(value["error"]["code"], "InvalidPath");
    let wrong_op = job_body(
        "22222222-2222-4222-8222-222222222222",
        "uninstall",
        json!({"bundle": "x"}),
    );
    let value = envelope_json(
        &handle_root_job_body(&wrong_op, &root_config, &mut cache, 1400).expect("result"),
    );
    assert_eq!(value["error"]["code"], "Unsupported");
    // Installer non-zero exit maps to Failed{stage:"installer", exit}.
    let (directory2, config2) = {
        let directory = tempfile::tempdir().expect("temp2");
        let config = test_config(directory.path());
        (directory, config)
    };
    let platform2 = FakePlatform::new();
    let pkg = stage_file(&config2.share_root, UUID_A, "Bad.pkg", b"bad");
    platform2.with(|state| state.installer_exit = Some(3));
    let mut root_config2 = RootPkgConfig::macos(&config2.share_root, Arc::new(platform2.clone()));
    root_config2.applications_dir = config2.applications_dir.clone();
    root_config2.installer = config2.installer.clone();
    root_config2.locate_wait_ms = 0;
    let body = job_body(
        "33333333-3333-4333-8333-333333333333",
        "install_pkg",
        json!({"path": format!(".apps-inbox/{UUID_A}/Bad.pkg"), "sha256": sha256_hex(b"bad"), "replace": false}),
    );
    let mut cache2 = RecentResultCache::new();
    let value = envelope_json(
        &handle_root_job_body(&body, &root_config2, &mut cache2, 10).expect("result"),
    );
    assert_eq!(value["error"]["code"], "Failed");
    assert_eq!(value["error"]["detail"]["stage"], "installer");
    assert_eq!(value["error"]["detail"]["exit"], 3);
    let _ = pkg;
    let _ = directory2;
}

#[test]
fn system_app_roots_list_dedupe_launch_and_stay_protected() {
    let directory = tempfile::tempdir().expect("temp");
    let mut config = test_config(directory.path());
    let sys_root = directory.path().join("sys-apps");
    let sys_utils = sys_root.join("Utilities");
    let crypt = directory.path().join("cryptex-apps");
    std::fs::create_dir_all(&sys_utils).expect("sys utils");
    std::fs::create_dir_all(&crypt).expect("cryptex root");
    config.system_applications_dirs = vec![sys_root.clone(), sys_utils.clone(), crypt.clone()];
    let platform = FakePlatform::new();
    let backend = CoreBackend::new(config.clone(), Arc::new(platform.clone()));

    let user_notes = write_app(
        &config.applications_dir,
        "Notes.app",
        "com.apple.Notes",
        "Notes",
        &["x86_64"],
        Some("4.0"),
    );
    let system_notes = write_app(
        &sys_root,
        "Notes.app",
        "com.apple.Notes",
        "Notes",
        &["x86_64"],
        Some("4.0"),
    );
    let terminal = write_app(
        &sys_utils,
        "Terminal.app",
        "com.apple.Terminal",
        "Terminal",
        &["x86_64", "arm64"],
        Some("2.14"),
    );
    let safari = write_app(
        &crypt,
        "Safari.app",
        "com.apple.Safari",
        "Safari",
        &["x86_64"],
        Some("26.0"),
    );
    // An `.app` nested inside another bundle must not be listed.
    write_app(
        &terminal.join("Contents").join("Helpers"),
        "Inner.app",
        "com.example.Inner",
        "Inner",
        &["x86_64"],
        Some("1.0"),
    );
    let png = png_signature_256();
    platform.with(|state| {
        state.icons.insert(safari.clone(), png.clone());
        state.icons.insert(terminal.clone(), png.clone());
    });

    let result = expect_ok(parse_and_run(
        &backend,
        "list_apps",
        json!({"with_icons": true, "icon_size": 256, "max_icons": 48}),
    ));
    let apps = result["apps"].as_array().expect("apps");
    let names: Vec<&str> = apps
        .iter()
        .map(|app| app["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, vec!["Notes", "Safari", "Terminal"]);
    let notes = apps
        .iter()
        .find(|app| app["bundle"] == "com.apple.Notes")
        .expect("notes");
    assert_eq!(
        Path::new(notes["path"].as_str().expect("notes path")),
        user_notes.as_path(),
        "user root wins the duplicate bundle id"
    );
    let safari_entry = apps
        .iter()
        .find(|app| app["bundle"] == "com.apple.Safari")
        .expect("safari");
    assert_eq!(
        Path::new(safari_entry["path"].as_str().expect("safari path")),
        safari.as_path()
    );
    let terminal_entry = apps
        .iter()
        .find(|app| app["bundle"] == "com.apple.Terminal")
        .expect("terminal");
    assert_eq!(
        Path::new(terminal_entry["path"].as_str().expect("terminal path")),
        terminal.as_path(),
        "nested Utilities bundle is listed once"
    );
    assert_eq!(terminal_entry["arch"], json!(["arm64", "x86_64"]));
    assert!(
        apps.iter().all(|app| app["bundle"] != "com.example.Inner"),
        "nested bundle inside an .app must not be listed"
    );
    let icons = result["icons"].as_array().expect("icons");
    assert_eq!(icons.len(), 2);
    assert!(
        icons
            .iter()
            .any(|icon| icon["bundle"] == "com.apple.Safari")
    );
    assert!(
        icons
            .iter()
            .any(|icon| icon["bundle"] == "com.apple.Terminal")
    );
    assert_eq!(result["icons_truncated"], false);

    // Bundle-id launch resolves a system app and opens its canonical path.
    platform.with(|state| {
        state.running.push(RunningAppInfo {
            pid: 700,
            bundle: String::from("com.apple.Safari"),
            path: Some(safari.to_string_lossy().into_owned()),
        });
    });
    let launched = expect_ok(parse_and_run(
        &backend,
        "launch",
        json!({"bundle": "com.apple.Safari"}),
    ));
    assert_eq!(launched["pid"], 700);
    assert!(platform.command_args("open").iter().any(|args| {
        args.first().is_some_and(|arg| arg == "-a") && Path::new(&args[1]) == safari.as_path()
    }));
    // Absolute system-root launch paths are accepted by the backend and by
    // the protocol shape check for real POSIX system paths.
    let path_job = UserJob::Launch(LaunchArgs {
        target: LaunchTarget::Path(safari.to_string_lossy().into_owned()),
    });
    let launched = expect_ok(backend.execute(&path_job));
    assert_eq!(launched["pid"], 700);
    let posix_inbound = parse_job_envelope(&job_body(
        UUID_A,
        "launch",
        json!({"path": "/System/Applications/Notes.app"}),
    ))
    .expect("envelope");
    assert!(decode_user_job(&posix_inbound).is_ok());

    // Uninstalling a system app reports InvalidPath with the protected path
    // and never moves it to the Trash.
    let (code, detail) = expect_err(parse_and_run(
        &backend,
        "uninstall",
        json!({"bundle": "com.apple.Safari"}),
    ));
    assert_eq!(code, ErrorCode::InvalidPath);
    assert_eq!(
        Path::new(detail.expect("detail")["path"].as_str().expect("path")),
        safari.as_path()
    );
    assert!(safari.is_dir());
    assert!(platform.with(|state| state.trashed.is_empty()));

    // Installing a user app with the same bundle id does not touch or trash
    // the system copy (install conflicts scan user roots only).
    let source_dir = directory.path().join("safari-source");
    let source = write_app(
        &source_dir,
        "Safari.app",
        "com.apple.Safari",
        "Safari",
        &["x86_64"],
        Some("27.0"),
    );
    let staged = config
        .share_root
        .join(".apps-inbox")
        .join(UUID_A)
        .join("Safari.app");
    apps_support::copy_dir(&source, &staged);
    let installed = expect_ok(parse_and_run(
        &backend,
        "install",
        json!({
            "path": format!(".apps-inbox/{UUID_A}/Safari.app"),
            "kind": "app",
            "sha256": "0".repeat(64),
            "replace": true,
        }),
    ));
    assert_eq!(installed["replaced"], false);
    assert!(config.applications_dir.join("Safari.app").is_dir());
    assert!(safari.is_dir(), "the system Safari bundle stays in place");
    assert!(platform.with(|state| state.trashed.is_empty()));
    let _ = (system_notes, user_notes);
}
