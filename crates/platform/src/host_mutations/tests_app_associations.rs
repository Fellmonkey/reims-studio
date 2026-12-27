use std::path::{Path, PathBuf};

use reims_testkit::temp_root;

use super::app_integration::associations::windows::{
    WINDOWS_APP_VERB_KEY, WINDOWS_APP_VERB_LABEL, WINDOWS_DISKIMAGE_PROGID, WINDOWS_PACKAGE_PROGID,
    WindowsAssociationsState, classify_windows_associations_owned,
    classify_windows_associations_unowned, expected_windows_associations_state,
    parse_windows_associations_state, windows_app_verb_command, windows_association_command,
    windows_associations_apply_script, windows_associations_probe_script,
    windows_associations_revert_script, windows_quote_argument,
};
use super::app_integration::associations::{
    AssociationFilesProbe, AssociationKind, DMG_HANDLER_DESKTOP, LinuxAssociationPaths,
    MAC_DISKIMAGE_MIME, MAC_PACKAGE_MIME, PKG_HANDLER_DESKTOP, apply_linux_association_files,
    classify_linux_defaults, linux_association_desktop_content, linux_association_paths,
    linux_associations_preview, linux_mime_xml_content, probe_linux_association_files,
    remove_mimeapps_handler, revert_linux_association_files, strip_association_handlers,
    xdg_mime_default_args, xdg_mime_query_args,
};
use super::{HostMutationRecord, HostProbe, MutationSpec};

fn associations_spec(root: &Path, args: &[&str]) -> MutationSpec {
    MutationSpec::AppFileAssociations {
        launcher_exe: root.join("reims-studio.exe"),
        install_args: args.iter().map(|arg| (*arg).to_owned()).collect(),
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

fn linux_paths(root: &Path) -> LinuxAssociationPaths {
    linux_association_paths(Some(&root.join("data")), Some(&root.join("config")), None)
        .expect("xdg paths")
}

#[test]
fn association_spec_ids_validation_preview_and_steps() {
    let root = temp_root();
    let spec = associations_spec(root.path(), &["--install-app"]);
    assert_eq!(spec.id(), "app-file-associations");
    assert_eq!(spec.kind(), "app-file-associations");
    assert!(!spec.description().is_empty());
    assert!(spec.target().contains("associations") || spec.target().contains("XDG"));
    assert!(!spec.apply_steps().is_empty());
    assert!(!spec.remove_steps().is_empty());
    assert!(spec.command_preview().contains("--install-app"));
    assert_eq!(spec.validate(), Ok(()));
    assert_eq!(spec.validate_stored(), Ok(()));

    for bad_args in [
        vec![String::new()],
        vec![String::from("--bad\n")],
        vec![String::from("--bad\0")],
        vec![String::from("x").repeat(257)],
        vec![String::from("--x"); 17],
    ] {
        let bad = MutationSpec::AppFileAssociations {
            launcher_exe: root.path().join("reims-studio.exe"),
            install_args: bad_args.clone(),
        };
        assert!(bad.validate().is_err(), "{bad_args:?}");
    }
    for bad_launcher in [
        PathBuf::from("relative/reims-studio.exe"),
        PathBuf::from(""),
        root.path().join("..").join("reims-studio.exe"),
        root.path().join("bad\nname"),
    ] {
        let launcher = root.path().join("reims-studio.exe");
        let mut bad = MutationSpec::AppFileAssociations {
            launcher_exe: launcher,
            install_args: Vec::new(),
        };
        if let MutationSpec::AppFileAssociations { launcher_exe, .. } = &mut bad {
            *launcher_exe = bad_launcher.clone();
        }
        assert!(bad.validate().is_err(), "{bad_launcher:?}");
    }
    let windows_path = PathBuf::from(r"C:\Reims\reims-studio.exe");
    let posix_path = PathBuf::from("/opt/reims/reims-studio");
    for launcher in [windows_path, posix_path] {
        let stored = MutationSpec::AppFileAssociations {
            launcher_exe: launcher,
            install_args: vec![String::from("--install-app")],
        };
        assert_eq!(stored.validate_stored(), Ok(()));
    }
}

#[test]
fn windows_association_commands_quote_paths_and_guard_the_app_folder_verb() {
    let spec = MutationSpec::AppFileAssociations {
        launcher_exe: PathBuf::from(r"C:\Users\O'Brien\Reims Studio\reims-studio.exe"),
        install_args: vec![
            String::from("--install-app"),
            String::from("--from=file path"),
        ],
    };
    assert_eq!(windows_quote_argument(""), "\"\"");
    assert_eq!(windows_quote_argument("--install-app"), "--install-app");
    assert_eq!(windows_quote_argument("a b"), "\"a b\"");
    assert_eq!(windows_quote_argument(r"a b\"), r#""a b\\""#);
    assert_eq!(windows_quote_argument(r#"a"b"#), r#""a\"b""#);
    assert_eq!(
        windows_association_command(&spec),
        r#""C:\Users\O'Brien\Reims Studio\reims-studio.exe" --install-app "--from=file path" "%1""#
    );
    let verb = windows_app_verb_command(&spec);
    assert_eq!(
        verb,
        r#"cmd.exe /d /c for %I in ("%1") do @if /i "%~xI"==".app" ("C:\Users\O'Brien\Reims Studio\reims-studio.exe" --install-app "--from=file path" "%~I")"#
    );
    assert!(verb.contains("==\".app\""), "{verb}");
    assert!(!verb.contains("Software\\Classes\\.app"), "{verb}");

    let apply = windows_associations_apply_script(&spec);
    assert!(apply.contains(r"Software\Classes\.dmg"), "{apply}");
    assert!(apply.contains(r"Software\Classes\.pkg"), "{apply}");
    assert!(apply.contains(WINDOWS_DISKIMAGE_PROGID), "{apply}");
    assert!(apply.contains(WINDOWS_PACKAGE_PROGID), "{apply}");
    assert!(apply.contains(WINDOWS_APP_VERB_KEY), "{apply}");
    assert!(apply.contains(WINDOWS_APP_VERB_LABEL), "{apply}");
    assert!(apply.contains("O''Brien"), "{apply}");
    assert!(apply.contains("--from=file path"), "{apply}");
    assert!(apply.contains("exit 3"), "{apply}");
    assert!(apply.contains("CreateSubKey"), "{apply}");
    assert!(apply.contains("%1"), "{apply}");

    let probe = windows_associations_probe_script();
    assert!(probe.contains("Read-DefaultValue"), "{probe}");
    assert!(probe.contains("dmg_progid_command="), "{probe}");
    assert!(probe.contains("verb_command="), "{probe}");
    assert!(
        probe.contains(r"Software\Classes\ReimsStudio.MacDiskImage"),
        "{probe}"
    );

    let revert = windows_associations_revert_script(&spec);
    assert!(revert.contains("DeleteSubKeyTree"), "{revert}");
    assert!(revert.contains("DeleteValue('', $false)"), "{revert}");
    assert!(revert.contains("stale:"), "{revert}");
    assert!(revert.contains("O''Brien"), "{revert}");
    assert!(revert.contains("exit 4"), "{revert}");
}

#[test]
fn windows_registry_state_parse_and_classification() {
    let spec = MutationSpec::AppFileAssociations {
        launcher_exe: PathBuf::from(r"C:\Reims\reims-studio.exe"),
        install_args: vec![String::from("--install-app")],
    };
    let expected = expected_windows_associations_state(&spec);
    assert_eq!(expected.dmg_default, WINDOWS_DISKIMAGE_PROGID);
    assert_eq!(expected.pkg_default, WINDOWS_PACKAGE_PROGID);
    assert_eq!(expected.verb_default, WINDOWS_APP_VERB_LABEL);
    assert_eq!(
        expected.dmg_progid_command,
        r#""C:\Reims\reims-studio.exe" --install-app "%1""#
    );
    let canonical = expected.canonical_text();
    assert_eq!(parse_windows_associations_state(&canonical), expected);
    assert_eq!(
        parse_windows_associations_state("ignored=value\nverb_command=a=b=c\r\n"),
        WindowsAssociationsState {
            verb_command: String::from("a=b=c"),
            ..WindowsAssociationsState::default()
        }
    );
    assert_eq!(
        parse_windows_associations_state("garbage\n"),
        WindowsAssociationsState::default()
    );

    let empty = WindowsAssociationsState::default();
    assert_eq!(
        classify_windows_associations_unowned(&empty),
        HostProbe::Absent
    );
    assert_eq!(
        classify_windows_associations_unowned(&expected),
        HostProbe::Present,
        "an unowned exact match is still not adopted"
    );
    let foreign_dmg = WindowsAssociationsState {
        dmg_default: String::from("Other.DiskImage"),
        ..WindowsAssociationsState::default()
    };
    match classify_windows_associations_unowned(&foreign_dmg) {
        HostProbe::Stale(reason) => assert!(reason.contains(".dmg"), "{reason}"),
        other => panic!("expected stale, got {other:?}"),
    }
    let foreign_pkg = WindowsAssociationsState {
        pkg_default: String::from("Other.Package"),
        ..WindowsAssociationsState::default()
    };
    match classify_windows_associations_unowned(&foreign_pkg) {
        HostProbe::Stale(reason) => assert!(reason.contains(".pkg"), "{reason}"),
        other => panic!("expected stale, got {other:?}"),
    }
    let leftover = WindowsAssociationsState {
        verb_default: String::from(WINDOWS_APP_VERB_LABEL),
        ..WindowsAssociationsState::default()
    };
    assert_eq!(
        classify_windows_associations_unowned(&leftover),
        HostProbe::Present
    );

    assert_eq!(
        classify_windows_associations_owned(&empty, &expected),
        HostProbe::Absent
    );
    assert_eq!(
        classify_windows_associations_owned(&expected, &expected),
        HostProbe::Owned
    );
    let modified = WindowsAssociationsState {
        dmg_progid_command: String::from("\"C:\\Other\\evil.exe\" \"%1\""),
        ..expected.clone()
    };
    assert!(matches!(
        classify_windows_associations_owned(&modified, &expected),
        HostProbe::Stale(_)
    ));
    let changed_default = WindowsAssociationsState {
        pkg_default: String::from("Other.Package"),
        ..expected.clone()
    };
    assert!(matches!(
        classify_windows_associations_owned(&changed_default, &expected),
        HostProbe::Stale(_)
    ));
}

#[test]
fn linux_association_content_paths_and_preview() {
    assert_eq!(MAC_DISKIMAGE_MIME, "application/x-reims-macos-diskimage");
    assert_eq!(MAC_PACKAGE_MIME, "application/x-reims-macos-package");
    let xml = linux_mime_xml_content();
    assert!(xml.contains("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(xml.contains(&format!("<mime-type type=\"{MAC_DISKIMAGE_MIME}\">")));
    assert!(xml.contains("<glob pattern=\"*.dmg\"/>"));
    assert!(xml.contains(&format!("<mime-type type=\"{MAC_PACKAGE_MIME}\">")));
    assert!(xml.contains("<glob pattern=\"*.pkg\"/>"));
    assert!(xml.contains("</mime-info>"));

    let spec = MutationSpec::AppFileAssociations {
        launcher_exe: PathBuf::from("/home/a b/Reims Studio/reims-studio"),
        install_args: vec![
            String::from("--install-app"),
            String::from("--label=two words"),
            String::from("--percent=%f"),
        ],
    };
    let dmg = linux_association_desktop_content(&spec, AssociationKind::DiskImage).expect("dmg");
    assert!(dmg.contains("Type=Application\n"), "{dmg}");
    assert!(dmg.contains("NoDisplay=true\n"), "{dmg}");
    assert!(
        dmg.contains(&format!("MimeType={MAC_DISKIMAGE_MIME};\n")),
        "{dmg}"
    );
    assert!(
        dmg.contains(
            "Exec=\"/home/a b/Reims Studio/reims-studio\" --install-app \"--label=two words\" \"--percent=%%f\" %f\n"
        ),
        "{dmg}"
    );
    let pkg = linux_association_desktop_content(&spec, AssociationKind::Package).expect("pkg");
    assert!(
        pkg.contains(&format!("MimeType={MAC_PACKAGE_MIME};\n")),
        "{pkg}"
    );
    assert!(
        pkg.contains("Install macOS Package in Reims Studio"),
        "{pkg}"
    );

    let root = temp_root();
    let xdg_data = root.path().join("xdg-data");
    let xdg_config = root.path().join("xdg-config");
    let home = root.path().join("home-a");
    let paths =
        linux_association_paths(Some(&xdg_data), Some(&xdg_config), Some(&home)).expect("paths");
    assert_eq!(
        paths.xml,
        xdg_data
            .join("mime")
            .join("packages")
            .join("reims-studio-macos.xml")
    );
    assert_eq!(paths.mime_dir, xdg_data.join("mime"));
    assert_eq!(
        paths.dmg_desktop,
        xdg_data.join("applications").join(DMG_HANDLER_DESKTOP)
    );
    assert_eq!(
        paths.pkg_desktop,
        xdg_data.join("applications").join(PKG_HANDLER_DESKTOP)
    );
    assert_eq!(paths.config_mimeapps, xdg_config.join("mimeapps.list"));
    assert_eq!(
        paths.data_mimeapps,
        xdg_data.join("applications").join("mimeapps.list")
    );
    let fallback =
        linux_association_paths(Some(Path::new("relative")), None, Some(&home)).expect("fallback");
    assert_eq!(
        fallback.xml,
        home.join(".local/share/mime/packages/reims-studio-macos.xml")
    );
    assert_eq!(fallback.config_mimeapps, home.join(".config/mimeapps.list"));
    assert!(linux_association_paths(None, None, None).is_none());

    assert_eq!(
        xdg_mime_default_args(AssociationKind::DiskImage),
        [
            "default",
            DMG_HANDLER_DESKTOP,
            "application/x-reims-macos-diskimage"
        ]
    );
    assert_eq!(
        xdg_mime_query_args(AssociationKind::Package),
        ["query", "default", "application/x-reims-macos-package"]
    );
    let preview = linux_associations_preview(&spec, &paths);
    assert!(
        preview.contains(&paths.xml.display().to_string()),
        "{preview}"
    );
    assert!(
        preview.contains(&format!(
            "update-mime-database {}",
            paths.mime_dir.display()
        )),
        "{preview}"
    );
    assert!(
        preview.contains(&format!(
            "xdg-mime default {DMG_HANDLER_DESKTOP} {MAC_DISKIMAGE_MIME}"
        )),
        "{preview}"
    );
    assert!(
        preview.contains(&format!(
            "xdg-mime default {PKG_HANDLER_DESKTOP} {MAC_PACKAGE_MIME}"
        )),
        "{preview}"
    );
}

#[test]
fn linux_association_files_apply_probe_update_and_ownership() {
    let root = temp_root();
    let paths = linux_paths(root.path());
    let spec = associations_spec(root.path(), &["--install-app"]);
    let evidence = apply_linux_association_files(&spec, &paths).expect("apply files");
    let fingerprint = evidence.fingerprint.expect("fingerprint");
    assert!(fingerprint.starts_with("xml="), "{fingerprint}");
    assert!(fingerprint.contains(";dmg="), "{fingerprint}");
    assert!(fingerprint.contains(";pkg="), "{fingerprint}");
    assert_eq!(
        std::fs::read_to_string(&paths.xml).expect("xml"),
        linux_mime_xml_content()
    );
    assert_eq!(
        std::fs::read_to_string(&paths.dmg_desktop).expect("dmg"),
        linux_association_desktop_content(&spec, AssociationKind::DiskImage).expect("dmg content")
    );
    assert_eq!(
        probe_linux_association_files(&spec, None, &paths),
        AssociationFilesProbe::Present
    );
    let record = record_for(&spec, Some(fingerprint.clone()));
    assert_eq!(
        probe_linux_association_files(&spec, Some(&record), &paths),
        AssociationFilesProbe::Owned
    );

    let updated = associations_spec(root.path(), &["--install-app", "--quiet"]);
    let evidence = apply_linux_association_files(&updated, &paths).expect("update files");
    let updated_fingerprint = evidence.fingerprint.expect("updated fingerprint");
    assert_ne!(updated_fingerprint, fingerprint);
    assert!(
        std::fs::read_to_string(&paths.dmg_desktop)
            .expect("updated dmg")
            .contains("--install-app --quiet %f")
    );
    let updated_record = record_for(&updated, Some(updated_fingerprint));
    assert_eq!(
        probe_linux_association_files(&updated, Some(&updated_record), &paths),
        AssociationFilesProbe::Owned
    );

    std::fs::write(&paths.xml, "<mime-info/>").expect("tamper xml");
    assert_eq!(
        probe_linux_association_files(&updated, Some(&updated_record), &paths),
        AssociationFilesProbe::Changed(String::from("file association files changed"))
    );
    std::fs::remove_file(&paths.xml).expect("remove xml");
    assert_eq!(
        probe_linux_association_files(&updated, Some(&updated_record), &paths),
        AssociationFilesProbe::Changed(String::from("file association files are incomplete"))
    );
    std::fs::remove_file(&paths.dmg_desktop).expect("remove dmg");
    std::fs::remove_file(&paths.pkg_desktop).expect("remove pkg");
    assert_eq!(
        probe_linux_association_files(&updated, Some(&updated_record), &paths),
        AssociationFilesProbe::Absent
    );
}

#[test]
fn linux_association_files_revert_respects_ownership_and_cleans_mimeapps() {
    let root = temp_root();
    let paths = linux_paths(root.path());
    let spec = associations_spec(root.path(), &["--install-app"]);
    let evidence = apply_linux_association_files(&spec, &paths).expect("apply files");
    let record = record_for(&spec, evidence.fingerprint);
    std::fs::create_dir_all(paths.config_mimeapps.parent().expect("parent")).expect("config dir");
    std::fs::write(
        &paths.config_mimeapps,
        "[Default Applications]\n\
         application/x-reims-macos-diskimage=reims-studio-install-dmg.desktop;\n\
         application/x-reims-macos-package=reims-studio-install-pkg.desktop;other.desktop;\n\
         text/plain=org.gnome.TextEditor.desktop\n\
         [Added Associations]\n\
         text/plain=org.gnome.TextEditor.desktop;\n",
    )
    .expect("write mimeapps");
    std::fs::create_dir_all(paths.data_mimeapps.parent().expect("parent")).expect("data dir");
    std::fs::write(
        &paths.data_mimeapps,
        "[Default Applications]\ntext/plain=org.gnome.TextEditor.desktop\n",
    )
    .expect("write data mimeapps");

    std::fs::write(&paths.dmg_desktop, "tampered").expect("tamper dmg");
    let error = revert_linux_association_files(&spec, Some(&record), &paths)
        .expect_err("tampered file is stale");
    assert!(error.to_string().contains("stale"), "{error}");
    assert!(paths.xml.exists());

    std::fs::write(
        &paths.dmg_desktop,
        linux_association_desktop_content(&spec, AssociationKind::DiskImage).expect("content"),
    )
    .expect("restore dmg");
    revert_linux_association_files(&spec, Some(&record), &paths).expect("revert owned files");
    assert!(!paths.xml.exists());
    assert!(!paths.dmg_desktop.exists());
    assert!(!paths.pkg_desktop.exists());
    let config = std::fs::read_to_string(&paths.config_mimeapps).expect("config mimeapps");
    assert!(
        !config.contains("reims-studio-install-dmg.desktop"),
        "{config}"
    );
    assert!(
        config.contains("application/x-reims-macos-package=other.desktop;\n"),
        "{config}"
    );
    assert!(
        config.contains("text/plain=org.gnome.TextEditor.desktop\n"),
        "{config}"
    );
    assert!(config.contains("[Added Associations]"), "{config}");
    assert_eq!(
        std::fs::read_to_string(&paths.data_mimeapps).expect("data mimeapps"),
        "[Default Applications]\ntext/plain=org.gnome.TextEditor.desktop\n"
    );

    let evidence = apply_linux_association_files(&spec, &paths).expect("apply again");
    let record = record_for(&spec, evidence.fingerprint);
    std::fs::remove_file(&paths.xml).expect("remove xml");
    std::fs::remove_file(&paths.dmg_desktop).expect("remove dmg");
    std::fs::remove_file(&paths.pkg_desktop).expect("remove pkg");
    assert_eq!(
        probe_linux_association_files(&spec, Some(&record), &paths),
        AssociationFilesProbe::Absent
    );
    std::fs::write(
        &paths.config_mimeapps,
        "[Default Applications]\napplication/x-reims-macos-package=reims-studio-install-pkg.desktop;\n",
    )
    .expect("write residual mimeapps");
    revert_linux_association_files(&spec, Some(&record), &paths)
        .expect("absent files still strip residual registrations");
    assert_eq!(
        std::fs::read_to_string(&paths.config_mimeapps).expect("cleaned mimeapps"),
        "[Default Applications]\n"
    );

    std::fs::write(&paths.xml, "foreign xml").expect("foreign xml");
    revert_linux_association_files(&spec, None, &paths).expect("rollback leaves foreign files");
    assert!(paths.xml.exists());
}

#[test]
fn mimeapps_handler_removal_is_scoped() {
    let content = "[Default Applications]\n\
                   application/x-reims-macos-diskimage=reims-studio-install-dmg.desktop;\n\
                   application/x-reims-macos-package=reims-studio-install-pkg.desktop;\n\
                   text/plain=org.gnome.TextEditor.desktop\n";
    let removed = remove_mimeapps_handler(content, MAC_DISKIMAGE_MIME, DMG_HANDLER_DESKTOP)
        .expect("dmg line removed");
    assert!(!removed.contains(MAC_DISKIMAGE_MIME), "{removed}");
    assert!(removed.contains(MAC_PACKAGE_MIME), "{removed}");
    assert!(
        removed.contains("text/plain=org.gnome.TextEditor.desktop"),
        "{removed}"
    );

    let listed = "[Default Applications]\napplication/x-reims-macos-package=reims-studio-install-pkg.desktop;other.desktop\n";
    let removed = remove_mimeapps_handler(listed, MAC_PACKAGE_MIME, PKG_HANDLER_DESKTOP)
        .expect("package token removed");
    assert_eq!(
        removed,
        "[Default Applications]\napplication/x-reims-macos-package=other.desktop;\n"
    );
    assert_eq!(
        remove_mimeapps_handler(listed, MAC_DISKIMAGE_MIME, DMG_HANDLER_DESKTOP),
        None
    );
    let other_section = "[Added Associations]\napplication/x-reims-macos-package=reims-studio-install-pkg.desktop;\n";
    assert_eq!(
        remove_mimeapps_handler(other_section, MAC_PACKAGE_MIME, PKG_HANDLER_DESKTOP),
        None
    );
    assert_eq!(
        remove_mimeapps_handler("", MAC_PACKAGE_MIME, PKG_HANDLER_DESKTOP),
        None
    );

    let both = "[Default Applications]\n\
                application/x-reims-macos-diskimage=reims-studio-install-dmg.desktop;\n\
                application/x-reims-macos-package=reims-studio-install-pkg.desktop;other.desktop;\n\
                text/plain=org.gnome.TextEditor.desktop\n";
    let stripped = strip_association_handlers(both).expect("both entries stripped");
    assert!(!stripped.contains(DMG_HANDLER_DESKTOP), "{stripped}");
    assert!(!stripped.contains(PKG_HANDLER_DESKTOP), "{stripped}");
    assert!(
        stripped.contains("application/x-reims-macos-package=other.desktop;\n"),
        "{stripped}"
    );
    assert!(
        stripped.contains("text/plain=org.gnome.TextEditor.desktop\n"),
        "{stripped}"
    );
    assert_eq!(
        strip_association_handlers("text/plain=org.gnome.TextEditor.desktop\n"),
        None
    );
}

#[test]
fn linux_defaults_classification_covers_conflicts_and_ownership() {
    assert_eq!(
        classify_linux_defaults(
            None,
            AssociationFilesProbe::Absent,
            Ok((String::new(), String::new()))
        ),
        HostProbe::Absent
    );
    assert_eq!(
        classify_linux_defaults(
            None,
            AssociationFilesProbe::Absent,
            Ok((String::from(DMG_HANDLER_DESKTOP), String::new()))
        ),
        HostProbe::Present
    );
    assert_eq!(
        classify_linux_defaults(
            None,
            AssociationFilesProbe::Present,
            Ok((String::new(), String::new()))
        ),
        HostProbe::Present
    );
    match classify_linux_defaults(
        None,
        AssociationFilesProbe::Absent,
        Ok((String::from("other.desktop"), String::new())),
    ) {
        HostProbe::Stale(reason) => {
            assert!(reason.contains("other.desktop"), "{reason}");
            assert!(reason.contains(MAC_DISKIMAGE_MIME), "{reason}");
        }
        other => panic!("expected stale, got {other:?}"),
    }
    assert!(matches!(
        classify_linux_defaults(
            None,
            AssociationFilesProbe::Absent,
            Err(String::from("cannot query default handlers")),
        ),
        HostProbe::Stale(_)
    ));
    assert!(matches!(
        classify_linux_defaults(
            None,
            AssociationFilesProbe::Changed(String::from("changed")),
            Ok((String::new(), String::new())),
        ),
        HostProbe::Stale(_)
    ));

    let root = temp_root();
    let spec = associations_spec(root.path(), &["--install-app"]);
    let record = record_for(&spec, Some(String::from("xml=a;dmg=b;pkg=c")));
    assert_eq!(
        classify_linux_defaults(
            Some(&record),
            AssociationFilesProbe::Absent,
            Ok((
                String::from(DMG_HANDLER_DESKTOP),
                String::from(PKG_HANDLER_DESKTOP)
            ))
        ),
        HostProbe::Absent
    );
    assert_eq!(
        classify_linux_defaults(
            Some(&record),
            AssociationFilesProbe::Owned,
            Ok((
                String::from(DMG_HANDLER_DESKTOP),
                String::from(PKG_HANDLER_DESKTOP)
            ))
        ),
        HostProbe::Owned
    );
    assert!(matches!(
        classify_linux_defaults(
            Some(&record),
            AssociationFilesProbe::Owned,
            Ok((
                String::from(DMG_HANDLER_DESKTOP),
                String::from("other.desktop")
            )),
        ),
        HostProbe::Stale(_)
    ));
    assert!(matches!(
        classify_linux_defaults(
            Some(&record),
            AssociationFilesProbe::Owned,
            Err(String::from("unavailable")),
        ),
        HostProbe::Stale(_)
    ));
    assert!(matches!(
        classify_linux_defaults(
            Some(&record),
            AssociationFilesProbe::Changed(String::from("changed")),
            Ok((
                String::from(DMG_HANDLER_DESKTOP),
                String::from(PKG_HANDLER_DESKTOP)
            )),
        ),
        HostProbe::Stale(_)
    ));
}
