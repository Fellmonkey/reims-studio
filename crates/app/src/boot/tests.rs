use super::{BootArgs, GuiFlags, autostart_vm_message, parse_boot_args};
use crate::test_support::{suspended_info, test_studio};
use crate::{Message, Stage};

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_owned()).collect()
}

/// Creates a VM folder boot can discover (`vms/<name>/vm.toml`).
fn write_vm_folder(root: &std::path::Path, name: &str) {
    let dir = root.join("vms").join(name);
    std::fs::create_dir_all(&dir).expect("vm dir");
    std::fs::write(dir.join("vm.toml"), format!("name = \"{name}\"\n")).expect("vm.toml");
}

fn gui(hidden: bool, start_vm: bool) -> BootArgs {
    BootArgs::Gui(GuiFlags {
        start_hidden: hidden,
        start_vm_once: start_vm,
        launch_app: None,
        install_app: None,
        portable: None,
    })
}

#[test]
fn parses_gui_flags_alone_and_combined() {
    assert_eq!(parse_boot_args(&[]), Ok(BootArgs::Gui(GuiFlags::default())));
    assert_eq!(
        parse_boot_args(&words(&["--background"])),
        Ok(gui(true, false))
    );
    assert_eq!(parse_boot_args(&words(&["--tray"])), Ok(gui(true, false)));
    assert_eq!(
        parse_boot_args(&words(&["--start-vm"])),
        Ok(gui(false, true))
    );
    assert_eq!(
        parse_boot_args(&words(&["--background", "--start-vm"])),
        Ok(gui(true, true))
    );
    assert_eq!(
        parse_boot_args(&words(&["--start-vm", "--background"])),
        Ok(gui(true, true))
    );
    assert_eq!(
        parse_boot_args(&words(&["--tray", "--start-vm"])),
        Ok(gui(true, true))
    );
}

/// `--launch-app` takes a bundle id or absolute `.app` path, optional
/// `--vm` (plus `--background`/`--tray`/`--portable`), and always implies a
/// hidden start.
#[test]
fn parses_launch_app_with_optional_vm() {
    let bundle =
        parse_boot_args(&words(&["--launch-app", "com.apple.Safari"])).expect("bundle id parses");
    assert_eq!(
        bundle,
        BootArgs::Gui(GuiFlags {
            start_hidden: true,
            start_vm_once: false,
            launch_app: Some(crate::launch_app::LaunchIntent {
                vm: None,
                target: String::from("com.apple.Safari"),
            }),
            install_app: None,
            portable: None,
        })
    );

    let with_vm = parse_boot_args(&words(&[
        "--launch-app",
        "com.apple.Safari",
        "--vm",
        "macos-tahoe",
    ]))
    .expect("launch-app with --vm parses");
    assert_eq!(
        with_vm,
        BootArgs::Gui(GuiFlags {
            start_hidden: true,
            start_vm_once: false,
            launch_app: Some(crate::launch_app::LaunchIntent {
                vm: Some(String::from("macos-tahoe")),
                target: String::from("com.apple.Safari"),
            }),
            install_app: None,
            portable: None,
        })
    );

    let path = parse_boot_args(&words(&[
        "--tray",
        "--launch-app=/Applications/Safari.app",
        "--vm=macos-tahoe",
        "--portable",
        "D:/Reims",
    ]))
    .expect("inline forms parse");
    assert_eq!(
        path,
        BootArgs::Gui(GuiFlags {
            start_hidden: true,
            start_vm_once: false,
            launch_app: Some(crate::launch_app::LaunchIntent {
                vm: Some(String::from("macos-tahoe")),
                target: String::from("/Applications/Safari.app"),
            }),
            install_app: None,
            portable: Some(std::path::PathBuf::from("D:/Reims")),
        })
    );
}

/// `--install-app` takes an existing installer file or `.app` directory, an
/// optional `--vm`, implies a hidden start and rejects conflicts.
#[test]
fn parses_install_app_path_and_rejects_bad_values() {
    let directory = tempfile::tempdir().expect("temp dir");
    let dmg = directory.path().join("Foo.dmg");
    std::fs::write(&dmg, b"dmg").expect("dmg");
    let app = directory.path().join("Baz.app");
    std::fs::create_dir_all(&app).expect("app dir");
    let dmg_text = dmg.to_string_lossy().into_owned();
    let app_text = app.to_string_lossy().into_owned();

    let parsed =
        parse_boot_args(&words(&["--install-app", &dmg_text])).expect("absolute dmg parses");
    assert_eq!(
        parsed,
        BootArgs::Gui(GuiFlags {
            start_hidden: true,
            start_vm_once: false,
            launch_app: None,
            install_app: Some(crate::launch_app::InstallIntent {
                vm: None,
                path: dmg_text.clone(),
            }),
            portable: None,
        })
    );
    let inline = parse_boot_args(&words(&[
        "--tray",
        &format!("--install-app={app_text}"),
        "--vm",
        "macos-tahoe",
    ]))
    .expect("inline app bundle parses");
    assert_eq!(
        inline,
        BootArgs::Gui(GuiFlags {
            start_hidden: true,
            start_vm_once: false,
            launch_app: None,
            install_app: Some(crate::launch_app::InstallIntent {
                vm: Some(String::from("macos-tahoe")),
                path: app_text,
            }),
            portable: None,
        })
    );

    let missing = directory.path().join("missing.dmg");
    let missing_text = missing.to_string_lossy().into_owned();
    let text_file = directory.path().join("notes.txt");
    std::fs::write(&text_file, b"text").expect("txt");
    let text_text = text_file.to_string_lossy().into_owned();
    for args in [
        words(&["--install-app"]),
        words(&["--install-app="]),
        words(&["--install-app", &missing_text]),
        words(&["--install-app", &text_text]),
        words(&["--install-app", &dmg_text, "--start-vm"]),
        words(&[
            "--install-app",
            &dmg_text,
            "--launch-app",
            "com.apple.Safari",
        ]),
        words(&["--install-app", &dmg_text, "--install-app", &dmg_text]),
        words(&["--install-app", &dmg_text, "--vm", "../escape"]),
        words(&["--install-app", &dmg_text, "--cli", "vm", "start"]),
    ] {
        assert!(
            parse_boot_args(&args).is_err(),
            "{args:?} must be a usage error"
        );
    }
}

/// Conflicting, incomplete and malformed GUI options are usage errors.
#[test]
fn launch_app_rejects_conflicts_and_bad_values() {
    for args in [
        words(&["--launch-app"]),
        words(&["--launch-app", "--vm", "x"]),
        words(&["--launch-app="]),
        words(&["--vm", "macos-tahoe"]),
        words(&["--launch-app", "a", "--vm"]),
        words(&["--launch-app", "a", "--vm", "../escape"]),
        words(&["--launch-app", "a", "--vm", "b", "--vm", "c"]),
        words(&["--launch-app", "a", "--start-vm"]),
        words(&["--start-vm", "--launch-app", "a"]),
        words(&["--launch-app", "a", "--launch-app", "b"]),
        words(&["--launch-app", "a", "--cli", "vm", "start"]),
        words(&["--launch-app", "a", "--help"]),
        words(&["--tray", "--check"]),
        words(&["--launch-app", "Safari.app"]),
        words(&["--launch-app", "com.apple.Safari", "--bogus"]),
        words(&["--launch-app", "bad target"]),
        words(&["--launch-app", "a\nb"]),
        words(&["--portable"]),
    ] {
        assert!(
            parse_boot_args(&args).is_err(),
            "{args:?} must be a usage error"
        );
    }
}

#[test]
fn gui_flags_reject_exclusive_modes_and_unknown_words() {
    for args in [
        words(&["--background", "--cli", "vm", "start"]),
        words(&["--cli", "vm", "start", "--background"]),
        words(&["--background", "--check"]),
        words(&["--start-vm", "--e2e"]),
        words(&["--background", "--help"]),
        words(&["--background", "--bogus"]),
        words(&["--bogus"]),
    ] {
        assert!(
            parse_boot_args(&args).is_err(),
            "{args:?} must be a usage error"
        );
    }
}

#[test]
fn mcp_mode_collects_its_rest_and_conflicts_with_gui_flags() {
    assert_eq!(
        parse_boot_args(&words(&["--mcp"])),
        Ok(BootArgs::Mcp(Vec::new()))
    );
    assert_eq!(
        parse_boot_args(&words(&["--mcp", "--portable=/tmp/x"])),
        Ok(BootArgs::Mcp(words(&["--portable=/tmp/x"])))
    );
    for args in [
        words(&["--background", "--mcp"]),
        words(&["--mcp", "--start-vm"]),
        words(&["--start-vm", "--mcp", "--portable=/tmp/x"]),
    ] {
        assert!(
            parse_boot_args(&args).is_err(),
            "{args:?} must be a usage error"
        );
    }
}

#[test]
fn tap_create_mode_takes_exactly_one_inf_argument() {
    assert_eq!(
        parse_boot_args(&words(&["--tap-create", "C:/drv/oemvista.inf"])),
        Ok(BootArgs::TapCreate(std::path::PathBuf::from(
            "C:/drv/oemvista.inf"
        )))
    );
    for args in [
        words(&["--tap-create"]),
        words(&["--tap-create", "a.inf", "b.inf"]),
        words(&["--background", "--tap-create", "a.inf"]),
    ] {
        assert!(
            parse_boot_args(&args).is_err(),
            "{args:?} must be a usage error"
        );
    }
}

#[test]
fn headless_modes_keep_their_historical_shape() {
    assert_eq!(parse_boot_args(&words(&["--check"])), Ok(BootArgs::Check));
    assert_eq!(parse_boot_args(&words(&["--e2e"])), Ok(BootArgs::E2e));
    assert_eq!(
        parse_boot_args(&words(&["--cli", "vm", "start"])),
        Ok(BootArgs::Cli(words(&["vm", "start"])))
    );
    assert_eq!(parse_boot_args(&words(&["--help"])), Ok(BootArgs::Help));
    assert_eq!(parse_boot_args(&words(&["-h"])), Ok(BootArgs::Help));
}

#[test]
fn boot_repairs_stale_data_paths_before_adoption() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("newdata");
    let old_root = directory.path().join("olddata");
    let disk = root.join("vms/vm1/disk.qcow2");
    std::fs::create_dir_all(disk.parent().expect("parent")).expect("vm dir");
    std::fs::write(&disk, b"disk").expect("disk");
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&root, "vm1");
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    let old = old_root.display().to_string().replace('\\', "/");
    let registration = ctl_dir.join("vm.toml");
    std::fs::write(
        &registration,
        format!("disk = '{old}/vms/vm1/disk.qcow2'\n"),
    )
    .expect("ctl vm.toml");
    // An incomplete-migration marker in the root must not block
    // the boot or be removed by it.
    std::fs::write(
        root.join(crate::datamigrate::MARKER_FILE),
        b"migration in progress\n",
    )
    .expect("marker");

    let settings = reims_core::prelude::Settings::for_host(reims_core::prelude::HostOs::current());
    let _studio = super::boot_from(root.clone(), settings, None).0;

    let text = std::fs::read_to_string(&registration).expect("repaired ctl");
    let new = root.display().to_string().replace('\\', "/");
    assert!(text.contains(&new), "boot repaired the prefix: {text}");
    assert!(
        crate::datamigrate::stale_paths_at(&root).is_empty(),
        "no stale paths remain after boot repair"
    );
    assert!(
        root.join(crate::datamigrate::MARKER_FILE).is_file(),
        "the marker is left in place"
    );
}

#[test]
fn boot_skips_setup_when_vms_exist_without_flag() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_toml = root.join("vms/demo/vm.toml");
    std::fs::create_dir_all(vm_toml.parent().expect("parent")).expect("vm dir");
    std::fs::write(&vm_toml, b"name = \"demo\"\n").expect("vm.toml");
    assert!(!root.join("setup_done.flag").exists());
    let studio = crate::test_support::boot_with_root(root);
    assert!(studio.has_existing_vms);
    assert_eq!(
        studio.stage,
        Stage::Dashboard,
        "an existing setup must not be trapped in first-run"
    );
}

#[test]
fn boot_binds_the_running_vm_instead_of_the_default() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    for name in ["stopped-vm", "running-vm"] {
        write_vm_folder(root, name);
    }
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "running-vm");
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    let own_pid = std::process::id();
    std::fs::write(ctl_dir.join("qemu.pid"), own_pid.to_string()).expect("pidfile");

    // The real probe also matches the process name; the injected one
    // treats this live test process as the running QEMU.
    let settings = reims_core::prelude::Settings::for_host(reims_core::prelude::HostOs::current());
    let (studio, _task) =
        super::boot_from_with_probe(root.to_path_buf(), settings, None, &|pid| pid == own_pid);

    assert_eq!(studio.vm.name, "running-vm", "a running VM wins at boot");
    assert!(
        studio.vm.launched,
        "the running VM is adopted at boot, so its bridge can start"
    );
}

#[test]
fn boot_keeps_the_remembered_vm_when_nothing_runs() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    write_vm_folder(root, "macos-tahoe");
    write_vm_folder(root, "macos-27");
    crate::ui::save_ui_prefs(
        root,
        &crate::ui::UiPrefs {
            active_vm: Some(String::from("macos-27")),
            ..crate::ui::UiPrefs::default()
        },
    )
    .expect("save prefs");

    let studio = crate::test_support::boot_with_root(root);
    assert_eq!(studio.vm.name, "macos-27");
    assert!(!studio.vm.launched, "nothing is running");
}

#[test]
fn boot_ignores_an_unsafe_remembered_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    // The remembered name is joined into the portable root at boot, so
    // an escaping value from a hand-edited prefs file is dropped.
    crate::ui::save_ui_prefs(
        root,
        &crate::ui::UiPrefs {
            active_vm: Some(String::from("../escape")),
            ..crate::ui::UiPrefs::default()
        },
    )
    .expect("save prefs");

    let studio = crate::test_support::boot_with_root(root);
    assert_eq!(studio.vm.name, reims_engine_mgr::DEFAULT_VM);
}

#[test]
fn autostart_vm_message_gates() {
    let (_directory, mut studio) = test_studio();
    // Setup stage: no autostart.
    assert!(autostart_vm_message(&studio, true).is_none());
    studio.stage = Stage::Dashboard;
    assert!(matches!(
        autostart_vm_message(&studio, true),
        Some(Message::StartVm)
    ));
    assert!(autostart_vm_message(&studio, false).is_none(), "not wanted");

    studio.suspend.info = Some(suspended_info(&studio));
    assert!(matches!(
        autostart_vm_message(&studio, true),
        Some(Message::ResumeVm)
    ));
    studio.suspend.info = None;

    studio.vm.launched = true;
    assert!(
        autostart_vm_message(&studio, true).is_none(),
        "already launched"
    );
    studio.vm.launched = false;

    studio.pending_action = Some(crate::state::Job::start(crate::ActionKind::Launch));
    assert!(
        autostart_vm_message(&studio, true).is_none(),
        "pending action"
    );
    studio.pending_action = None;

    studio.snapshots.start_confirm_installer = true;
    assert!(
        autostart_vm_message(&studio, true).is_none(),
        "pending installer confirm"
    );
}

#[test]
fn parse_serve_bridge_boot_args() {
    use super::{BootArgs, parse_boot_args};
    let words = |items: &[&str]| {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        parse_boot_args(&words(&["--serve-bridge", "demo", "--port", "8090"])),
        Ok(BootArgs::ServeBridge {
            vm_name: String::from("demo"),
            port: 8090
        })
    );
    assert_eq!(
        parse_boot_args(&words(&["--serve-bridge", "demo", "--port=8091"])),
        Ok(BootArgs::ServeBridge {
            vm_name: String::from("demo"),
            port: 8091
        })
    );
    assert!(parse_boot_args(&words(&["--serve-bridge", "demo"])).is_err());
    assert!(
        parse_boot_args(&words(&[
            "--background",
            "--serve-bridge",
            "demo",
            "--port",
            "8090"
        ]))
        .is_err()
    );
}

#[test]
fn headless_commands_keep_their_own_vm_and_flag_words() {
    let cli = words(&["--cli", "stream", "status", "--vm", "macos-tahoe", "--json"]);
    assert_eq!(parse_boot_args(&cli), Ok(BootArgs::Cli(cli[1..].to_vec())));
    let install = words(&["--cli", "app", "install", "demo.dmg", "--vm", "macos-tahoe"]);
    assert_eq!(
        parse_boot_args(&install),
        Ok(BootArgs::Cli(install[1..].to_vec()))
    );
    let mcp = words(&["--mcp", "--vm", "macos-tahoe"]);
    assert_eq!(parse_boot_args(&mcp), Ok(BootArgs::Mcp(mcp[1..].to_vec())));
    assert!(parse_boot_args(&words(&["--background", "--cli", "version"])).is_err());
}
