use std::path::{Path, PathBuf};

use reims_testkit::temp_root;

use super::app_integration::shortcut::{
    LinuxShortcutPaths, app_shortcut_file_name, apply_linux_shortcut,
    classify_windows_shortcut_probe, desktop_exec_argument, desktop_exec_token,
    desktop_string_escape, expected_shortcut_arguments, linux_shortcut_content_for,
    linux_shortcut_desktop_content, linux_shortcut_paths, parse_windows_shortcut_probe,
    probe_linux_shortcut, revert_linux_shortcut, sanitize_windows_file_part, shortcut_live_matches,
    windows_app_shortcut_path, windows_shortcut_probe_script, windows_shortcut_script,
};
use super::commands::content_fingerprint;
use super::{HostMutationRecord, HostProbe, MutationSpec};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 1];

fn shortcut_spec(root: &Path, install_icon: bool) -> MutationSpec {
    MutationSpec::AppShortcut {
        bundle_id: String::from("com.apple.Safari"),
        app_name: String::from("Safari"),
        launcher_exe: root.join("reims-studio.exe"),
        icon_path: root.join("app.png"),
        install_icon,
    }
}

fn record_for(spec: &MutationSpec, fingerprint: Option<String>) -> HostMutationRecord {
    HostMutationRecord {
        id: spec.id(),
        spec: spec.clone(),
        applied_at_unix: 1,
        fingerprint,
        previous: None,
        last_error: None,
    }
}

fn linux_paths(base: &Path, app_id: &str) -> LinuxShortcutPaths {
    LinuxShortcutPaths {
        desktop: base.join("applications").join(format!("{app_id}.desktop")),
        icon_target: base
            .join("icons")
            .join("hicolor")
            .join("256x256")
            .join("apps")
            .join(format!("{app_id}.png")),
    }
}

#[test]
fn app_shortcut_identifiers_validation_and_steps() {
    let root = temp_root();
    let spec = shortcut_spec(root.path(), true);
    assert_eq!(spec.id(), "app-shortcut:com.apple.Safari");
    assert_eq!(spec.kind(), "app-shortcut");
    assert!(spec.description().contains("Safari"));
    assert!(spec.target().contains("com.apple.Safari"));
    assert!(!spec.apply_steps().is_empty());
    assert!(!spec.remove_steps().is_empty());
    assert!(
        spec.command_preview()
            .contains("--launch-app com.apple.Safari")
    );
    assert_eq!(spec.validate(), Ok(()));
    assert_eq!(spec.validate_stored(), Ok(()));

    let with =
        |bundle: &str, name: &str, launcher: PathBuf, icon: PathBuf| MutationSpec::AppShortcut {
            bundle_id: String::from(bundle),
            app_name: String::from(name),
            launcher_exe: launcher,
            icon_path: icon,
            install_icon: false,
        };
    for bundle in [
        "",
        "no-dot",
        "../com.evil",
        "com..evil",
        "com.evil.app",
        "-com.evil",
        "com.evil\n",
        "com.evil;rm",
    ] {
        let bad = with(
            bundle,
            "Safari",
            root.path().join("reims-studio.exe"),
            root.path().join("app.png"),
        );
        assert!(bad.validate().is_err(), "{bundle:?}");
    }
    for name in ["", "   ", "Bad\nName", "Bad\tName"] {
        let bad = with(
            "com.apple.Safari",
            name,
            root.path().join("reims-studio.exe"),
            root.path().join("app.png"),
        );
        assert!(bad.validate().is_err(), "{name:?}");
    }
    let relative = with(
        "com.apple.Safari",
        "Safari",
        PathBuf::from("relative/reims-studio.exe"),
        root.path().join("app.png"),
    );
    assert!(relative.validate().is_err());
    let traversal = with(
        "com.apple.Safari",
        "Safari",
        root.path().join("..").join("reims-studio.exe"),
        root.path().join("app.png"),
    );
    assert!(traversal.validate().is_err());
    let bad_icon = with(
        "com.apple.Safari",
        "Safari",
        root.path().join("reims-studio.exe"),
        root.path().join("app.exe"),
    );
    assert!(bad_icon.validate().is_err());
    let control_path = with(
        "com.apple.Safari",
        "Safari",
        root.path().join("reims\nstudio.exe"),
        root.path().join("app.png"),
    );
    assert!(control_path.validate().is_err());
    let long_name = with(
        "com.apple.Safari",
        &"a".repeat(201),
        root.path().join("reims-studio.exe"),
        root.path().join("app.png"),
    );
    assert!(long_name.validate().is_err());
}

#[test]
fn windows_shortcut_names_paths_and_collisions_are_deterministic() {
    assert_eq!(sanitize_windows_file_part("Safari"), "Safari");
    assert_eq!(sanitize_windows_file_part("My/App: Pro?"), "My-App-Pro");
    assert_eq!(
        sanitize_windows_file_part("  Trailing dots...  "),
        "Trailing dots"
    );
    assert_eq!(sanitize_windows_file_part("..."), "App");
    assert_eq!(sanitize_windows_file_part("Bad\nName"), "Bad-Name");
    assert_eq!(sanitize_windows_file_part("A   B"), "A B");
    assert_eq!(sanitize_windows_file_part("微信"), "微信");
    let long = sanitize_windows_file_part(&"a".repeat(200));
    assert!(long.chars().count() <= 64);
    assert_eq!(
        app_shortcut_file_name("com.apple.Safari", "Safari"),
        "Safari (com.apple.Safari).lnk"
    );
    assert_ne!(
        app_shortcut_file_name("com.apple.Safari", "Safari"),
        app_shortcut_file_name("com.example.Safari", "Safari"),
        "different bundles never collide even with the same app name"
    );
    assert_eq!(
        sanitize_windows_file_part("My/App: Pro?"),
        "My-App-Pro",
        "same name always maps to the same file component"
    );
    let appdata = Path::new(r"C:\Users\A\AppData\Roaming");
    let path = windows_app_shortcut_path(appdata, "com.apple.Safari", "Safari");
    assert_eq!(
        path,
        appdata
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Reims Studio Apps")
            .join("Safari (com.apple.Safari).lnk")
    );
    assert_eq!(
        path,
        windows_app_shortcut_path(appdata, "com.apple.Safari", "Safari")
    );
}

#[test]
fn windows_shortcut_scripts_quote_paths_and_probe_target() {
    let launcher = Path::new(r"C:\Users\O'Brien\Reims Studio\reims-studio.exe");
    let icon = Path::new(r"C:\Users\O'Brien\Reims Studio\icons\safari.ico");
    let shortcut = Path::new(
        r"C:\Users\O'Brien\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Reims Studio Apps\Safari (com.apple.Safari).lnk",
    );
    let script = windows_shortcut_script(launcher, "com.apple.Safari", "Safari", icon, shortcut);
    assert!(
        script.contains("TargetPath = 'C:\\Users\\O''Brien\\Reims Studio\\reims-studio.exe'"),
        "{script}"
    );
    assert!(
        script.contains("Arguments = '--launch-app com.apple.Safari'"),
        "{script}"
    );
    assert!(script.contains("WorkingDirectory = "), "{script}");
    if cfg!(windows) {
        assert!(
            script.contains("WorkingDirectory = 'C:\\Users\\O''Brien\\Reims Studio'"),
            "{script}"
        );
    }
    assert!(
        script.contains("IconLocation = 'C:\\Users\\O''Brien\\Reims Studio\\icons\\safari.ico,0'"),
        "{script}"
    );
    assert!(script.contains("Description = 'Safari'"), "{script}");
    assert!(script.contains("WScript.Shell"), "{script}");
    assert!(script.contains("CreateShortcut($shortcutPath)"), "{script}");

    let probe = windows_shortcut_probe_script(shortcut);
    assert!(probe.contains("Test-Path -LiteralPath $path"), "{probe}");
    assert!(probe.contains("O''Brien"), "{probe}");
    assert!(
        probe.contains("Write-Output $shortcut.TargetPath"),
        "{probe}"
    );

    assert_eq!(
        expected_shortcut_arguments("com.apple.Safari"),
        "--launch-app com.apple.Safari"
    );
    let parsed = parse_windows_shortcut_probe(
        "C:\\Reims Studio\\reims-studio.exe\r\n--launch-app com.apple.Safari\r\n",
    );
    assert_eq!(
        parsed,
        Some((
            String::from("C:\\Reims Studio\\reims-studio.exe"),
            String::from("--launch-app com.apple.Safari")
        ))
    );
    assert_eq!(
        parse_windows_shortcut_probe("C:\\Reims\\reims-studio.exe\n"),
        Some((String::from("C:\\Reims\\reims-studio.exe"), String::new()))
    );
    assert_eq!(parse_windows_shortcut_probe("\r\n--launch-app x"), None);
    assert_eq!(parse_windows_shortcut_probe(""), None);

    assert!(shortcut_live_matches(
        r"C:\Reims Studio\reims-studio.exe",
        "--launch-app com.apple.Safari",
        Path::new(r"C:\Reims Studio\reims-studio.exe"),
        "com.apple.Safari"
    ));
    assert!(!shortcut_live_matches(
        r"C:\Other\reims-studio.exe",
        "--launch-app com.apple.Safari",
        Path::new(r"C:\Reims Studio\reims-studio.exe"),
        "com.apple.Safari"
    ));
    assert!(!shortcut_live_matches(
        r"C:\Reims Studio\reims-studio.exe",
        "--launch-app com.example.Other",
        Path::new(r"C:\Reims Studio\reims-studio.exe"),
        "com.apple.Safari"
    ));
    if cfg!(windows) {
        assert!(shortcut_live_matches(
            r"c:\reims studio\REIMS-STUDIO.EXE",
            "--launch-app com.apple.Safari",
            Path::new(r"C:\Reims Studio\reims-studio.exe"),
            "com.apple.Safari"
        ));
    }
}

#[test]
fn windows_shortcut_probe_refuses_unowned_and_modified_shortcuts() {
    let launcher = Path::new(r"C:\Reims\reims-studio.exe");
    let bundle = "com.apple.Safari";
    let live = Some((
        r"C:\Reims\reims-studio.exe",
        "--launch-app com.apple.Safari",
    ));
    let record = HostMutationRecord {
        id: String::from("app-shortcut:com.apple.Safari"),
        spec: MutationSpec::AppShortcut {
            bundle_id: String::from(bundle),
            app_name: String::from("Safari"),
            launcher_exe: launcher.to_path_buf(),
            icon_path: PathBuf::from(r"C:\Reims\app.png"),
            install_icon: false,
        },
        applied_at_unix: 1,
        fingerprint: Some(String::from("abc123")),
        previous: None,
        last_error: None,
    };
    assert_eq!(
        classify_windows_shortcut_probe(None, false, None, None, launcher, bundle),
        HostProbe::Absent
    );
    assert_eq!(
        classify_windows_shortcut_probe(None, true, Some("abc123"), live, launcher, bundle),
        HostProbe::Present,
        "a pre-existing shortcut is present but never adopted"
    );
    assert_eq!(
        classify_windows_shortcut_probe(Some(&record), false, None, None, launcher, bundle),
        HostProbe::Absent
    );
    assert!(matches!(
        classify_windows_shortcut_probe(
            Some(&record),
            true,
            Some("changed"),
            live,
            launcher,
            bundle
        ),
        HostProbe::Stale(_)
    ));
    assert!(matches!(
        classify_windows_shortcut_probe(
            Some(&record),
            true,
            Some("abc123"),
            None,
            launcher,
            bundle
        ),
        HostProbe::Stale(_)
    ));
    assert!(matches!(
        classify_windows_shortcut_probe(
            Some(&record),
            true,
            Some("abc123"),
            Some((r"C:\Reims\reims-studio.exe", "--launch-app com.other.App")),
            launcher,
            bundle
        ),
        HostProbe::Stale(_)
    ));
    assert_eq!(
        classify_windows_shortcut_probe(
            Some(&record),
            true,
            Some("abc123"),
            live,
            launcher,
            bundle
        ),
        HostProbe::Owned
    );
    let legacy = HostMutationRecord {
        fingerprint: None,
        ..record
    };
    assert_eq!(
        classify_windows_shortcut_probe(Some(&legacy), true, None, live, launcher, bundle),
        HostProbe::Owned,
        "a record without a fingerprint falls back to the live target check"
    );
    assert_eq!(
        content_fingerprint(b"x").len(),
        32,
        "fingerprint helper is the shared content digest"
    );
}

#[test]
fn linux_desktop_content_uses_the_shared_app_id_and_escapes_values() {
    let spec = MutationSpec::AppShortcut {
        bundle_id: String::from("com.apple.Safari"),
        app_name: String::from("Safari"),
        launcher_exe: PathBuf::from("/home/a b/Reims Studio/reims-studio"),
        icon_path: PathBuf::from("/opt/reims/icons/safari.png"),
        install_icon: false,
    };
    let content =
        linux_shortcut_desktop_content(&spec, "/opt/reims/icons/safari.png").expect("content");
    assert_eq!(
        content,
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Safari\n\
         Comment=Open Safari in Reims Studio\n\
         Exec=\"/home/a b/Reims Studio/reims-studio\" --launch-app com.apple.Safari\n\
         Icon=/opt/reims/icons/safari.png\n\
         Terminal=false\n\
         StartupWMClass=reims-com.apple.Safari\n\
         Categories=Utility;\n"
    );
    assert!(content.contains("StartupWMClass=reims-com.apple.Safari"));
    assert_eq!(
        crate::app_identity::desktop_app_id(Some("com.apple.Safari"), Some("Safari")),
        "reims-com.apple.Safari"
    );

    let root = temp_root();
    let xdg = root.path().join("xdg-data");
    let home = root.path().join("home-a");
    let paths = linux_shortcut_paths(Some(&xdg), Some(&home), &spec).expect("paths");
    assert_eq!(
        paths.desktop,
        xdg.join("applications")
            .join("reims-com.apple.Safari.desktop")
    );
    assert_eq!(
        paths.icon_target,
        xdg.join("icons")
            .join("hicolor")
            .join("256x256")
            .join("apps")
            .join("reims-com.apple.Safari.png")
    );
    let fallback = linux_shortcut_paths(Some(Path::new("relative")), Some(&home), &spec)
        .expect("fallback paths");
    assert_eq!(
        fallback.desktop,
        home.join(".local/share/applications/reims-com.apple.Safari.desktop")
    );
    assert!(linux_shortcut_paths(None, None, &spec).is_none());

    let mut with_icon = spec.clone();
    if let MutationSpec::AppShortcut { install_icon, .. } = &mut with_icon {
        *install_icon = true;
    }
    let installed = linux_shortcut_content_for(&with_icon, &paths).expect("installed icon");
    assert!(
        installed.contains(&format!(
            "Icon={}\n",
            desktop_string_escape(&paths.icon_target.to_string_lossy())
        )),
        "{installed}"
    );

    assert_eq!(
        desktop_exec_argument("/opt/reims-studio"),
        "\"/opt/reims-studio\""
    );
    assert_eq!(desktop_exec_argument("/a b/%f"), "\"/a b/%%f\"");
    assert_eq!(desktop_exec_argument(r"/a\b"), r#""/a\\\\b""#);
    assert_eq!(
        desktop_exec_argument("/a b/$x`y\"z"),
        r#""/a b/\\$x\\`y\\"z""#
    );
    assert_eq!(desktop_string_escape(r"A\B"), r"A\\B");
    assert_eq!(desktop_string_escape("A — B"), "A — B");
    assert_eq!(desktop_exec_token("--launch-app"), "--launch-app");
    assert_eq!(desktop_exec_token("two words"), "\"two words\"");
    assert_eq!(desktop_exec_token("%f"), "\"%%f\"");

    let injected = MutationSpec::AppShortcut {
        bundle_id: String::from("com.apple.Safari"),
        app_name: String::from("Evil\nExec=/bin/sh"),
        launcher_exe: PathBuf::from("/opt/reims-studio"),
        icon_path: PathBuf::from("/opt/icon.png"),
        install_icon: false,
    };
    assert!(injected.validate().is_err());
    let long_bundle = format!("com.{}", "a".repeat(130));
    let too_long = MutationSpec::AppShortcut {
        bundle_id: long_bundle,
        app_name: String::from("Safari"),
        launcher_exe: PathBuf::from("/opt/reims-studio"),
        icon_path: PathBuf::from("/opt/icon.png"),
        install_icon: false,
    };
    assert!(too_long.validate().is_err());
}

#[test]
fn linux_shortcut_files_apply_probe_revert_and_ownership() {
    let root = temp_root();
    let base = root.path().join("xdg");
    let spec = shortcut_spec(root.path(), true);
    let icon_source = root.path().join("app.png");
    std::fs::write(&icon_source, PNG).expect("write source icon");
    let paths = linux_paths(&base, "reims-com.apple.Safari");

    let evidence = apply_linux_shortcut(&spec, &paths).expect("apply shortcut");
    let fingerprint = evidence.fingerprint.expect("fingerprint");
    assert!(fingerprint.contains("desktop="), "{fingerprint}");
    assert!(fingerprint.contains("icon="), "{fingerprint}");
    assert!(paths.desktop.exists());
    assert!(paths.icon_target.exists());
    assert_eq!(
        std::fs::read(&paths.icon_target).expect("installed icon"),
        PNG
    );
    let desktop = std::fs::read_to_string(&paths.desktop).expect("desktop content");
    assert_eq!(
        linux_shortcut_content_for(&spec, &paths).expect("expected content"),
        desktop
    );
    assert_eq!(
        probe_linux_shortcut(&spec, None, &paths),
        HostProbe::Present
    );
    let record = record_for(&spec, Some(fingerprint.clone()));
    assert_eq!(
        probe_linux_shortcut(&spec, Some(&record), &paths),
        HostProbe::Owned
    );

    let second = apply_linux_shortcut(&spec, &paths).expect("idempotent re-apply");
    assert_eq!(second.fingerprint.as_deref(), Some(fingerprint.as_str()));

    std::fs::write(&paths.desktop, "[Desktop Entry]\nExec=/bin/sh\n").expect("tamper desktop");
    assert!(matches!(
        probe_linux_shortcut(&spec, Some(&record), &paths),
        HostProbe::Stale(_)
    ));
    let error =
        revert_linux_shortcut(&spec, Some(&record), &paths).expect_err("tampered desktop is stale");
    assert!(error.to_string().contains("stale"), "{error}");
    assert!(paths.desktop.exists());
    assert!(paths.icon_target.exists());

    std::fs::write(
        &paths.desktop,
        linux_shortcut_content_for(&spec, &paths).expect("content"),
    )
    .expect("restore desktop");
    std::fs::write(&paths.icon_target, b"changed icon").expect("tamper icon");
    assert_eq!(
        probe_linux_shortcut(&spec, Some(&record), &paths),
        HostProbe::Stale(String::from("the app icon changed"))
    );
    let error =
        revert_linux_shortcut(&spec, Some(&record), &paths).expect_err("tampered icon is stale");
    assert!(error.to_string().contains("stale"), "{error}");
    assert!(paths.icon_target.exists());

    std::fs::remove_file(&paths.icon_target).expect("remove icon");
    assert_eq!(
        probe_linux_shortcut(&spec, Some(&record), &paths),
        HostProbe::Stale(String::from("the app icon is missing"))
    );
    std::fs::write(&paths.icon_target, PNG).expect("restore icon");
    revert_linux_shortcut(&spec, Some(&record), &paths).expect("revert owned shortcut");
    assert!(!paths.desktop.exists());
    assert!(!paths.icon_target.exists());
    assert_eq!(
        probe_linux_shortcut(&spec, Some(&record), &paths),
        HostProbe::Absent
    );
    revert_linux_shortcut(&spec, Some(&record), &paths).expect("revert is idempotent");
}

#[test]
fn linux_shortcut_refuses_foreign_targets_and_invalid_icons() {
    let root = temp_root();
    let base = root.path().join("xdg");
    let paths = linux_paths(&base, "reims-com.apple.Safari");
    let spec_without_icon = shortcut_spec(root.path(), false);
    std::fs::create_dir_all(paths.desktop.parent().expect("parent")).expect("desktop dir");
    std::fs::write(&paths.desktop, "foreign entry").expect("foreign desktop");
    assert_eq!(
        probe_linux_shortcut(&spec_without_icon, None, &paths),
        HostProbe::Present
    );
    revert_linux_shortcut(&spec_without_icon, None, &paths).expect("foreign file is left alone");
    assert!(paths.desktop.exists());
    std::fs::remove_file(&paths.desktop).expect("cleanup foreign");

    std::fs::create_dir_all(paths.icon_target.parent().expect("parent")).expect("icon dir");
    std::fs::write(&paths.icon_target, b"foreign icon").expect("foreign icon");
    assert_eq!(
        probe_linux_shortcut(&spec_without_icon, None, &paths),
        HostProbe::Present
    );
    let error = apply_linux_shortcut(&spec_without_icon, &paths)
        .expect_err("existing icon blocks a non-icon install");
    assert!(error.to_string().contains("already exists"), "{error}");
    assert!(!paths.desktop.exists());
    std::fs::remove_file(&paths.icon_target).expect("cleanup foreign icon");

    let with_icon = shortcut_spec(root.path(), true);
    let error = apply_linux_shortcut(&with_icon, &paths).expect_err("missing icon source");
    assert!(error.to_string().contains("application icon"), "{error}");
    let icon_source = root.path().join("app.png");
    std::fs::write(&icon_source, b"not a png").expect("bad png");
    let error = apply_linux_shortcut(&with_icon, &paths).expect_err("not a png");
    assert!(error.to_string().contains("not a PNG"), "{error}");
    assert!(!paths.desktop.exists());

    let no_icon_spec = shortcut_spec(root.path(), false);
    std::fs::write(&icon_source, PNG).expect("valid png");
    let evidence = apply_linux_shortcut(&no_icon_spec, &paths).expect("apply without icon");
    let fingerprint = evidence.fingerprint.expect("fingerprint");
    assert!(!fingerprint.contains("icon="), "{fingerprint}");
    assert!(paths.desktop.exists());
    assert!(!paths.icon_target.exists());
    let record = record_for(&no_icon_spec, Some(fingerprint));
    assert_eq!(
        probe_linux_shortcut(&no_icon_spec, Some(&record), &paths),
        HostProbe::Owned
    );
    revert_linux_shortcut(&no_icon_spec, Some(&record), &paths).expect("revert no-icon shortcut");
    assert!(!paths.desktop.exists());

    std::fs::write(&paths.desktop, "foreign entry").expect("foreign desktop again");
    revert_linux_shortcut(&no_icon_spec, None, &paths).expect("rollback leaves foreign file");
    assert!(paths.desktop.exists());
}
