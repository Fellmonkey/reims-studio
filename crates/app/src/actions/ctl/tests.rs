use crate::CtlClient;
use crate::CtlReplyKind;
use crate::actions::ctl::ctl_vm_dir;
use crate::error::AppError;
use reims_core::prelude::{DiskBus, DiskCache, DiskKind, GraphicsMode, GuestForward, VmConfig};
use reims_engine_mgr::Tool;
use reims_engine_mgr::tool;
use std::path::Path;
use std::process::Command;

fn args_of(command: &Command) -> Vec<String> {
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn create_command_args(
    graphics: GraphicsMode,
    graphics_supported: bool,
) -> Result<Vec<String>, AppError> {
    let client = CtlClient::at(Path::new("C:/ReimsStudio"), "win64-master-test");
    let mut config = VmConfig::new("vm1");
    config.graphics = graphics;
    client
        .create_command(
            &config,
            &config.mac,
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported,
                forwards_supported: true,
                shape_supported: true,
                displays_supported: true,
                disk_controller_supported: true,
                usb_supported: true,
                disk_cache_supported: true,
                disk_cache_set_supported: true,
                stream_supported: true,
            },
        )
        .map(|command| args_of(&command))
}

/// The values passed immediately after each `--graphics`, in order.
fn graphics_values(args: &[String]) -> Vec<&str> {
    args.windows(2)
        .filter(|pair| pair[0].as_str() == "--graphics")
        .map(|pair| pair[1].as_str())
        .collect()
}

fn plan_argv(
    config: &VmConfig,
    mac: &str,
    offline: bool,
    gpu_select: &str,
    graphics_supported: bool,
    forwards_supported: bool,
) -> Result<Vec<String>, AppError> {
    plan_argv_at(
        Path::new("C:/ReimsStudio"),
        config,
        mac,
        offline,
        gpu_select,
        super::CreateFlagSupport {
            graphics_supported,
            forwards_supported,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: true,
            stream_supported: true,
        },
    )
}

/// [`plan_argv`] at an explicit root and flag support; renders the
/// plan's `OsString` argv lossily for exact comparisons.
fn plan_argv_at(
    root: &Path,
    config: &VmConfig,
    mac: &str,
    offline: bool,
    gpu_select: &str,
    flags: super::CreateFlagSupport,
) -> Result<Vec<String>, AppError> {
    super::plan_registration(root, config, mac, offline, gpu_select, flags).map(|plan| {
        plan.argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    })
}

/// A config whose every argv-bound field is pinned here, so the exact
/// expected argv below does not silently follow a default elsewhere.
fn planner_config(graphics: GraphicsMode) -> VmConfig {
    let mut config = VmConfig::new("vm1");
    config.graphics = graphics;
    config.ram_mib = 8192;
    config.vcpus = 4;
    config.resolution.width = 1920;
    config.resolution.height = 1080;
    config.mac = String::from("52:54:00:11:22:33");
    config.installer_attached = true;
    config
}

/// The exact `create` argv expected for [`planner_config`] (online,
/// installer attached, the pinned MAC), in the order `create_command`
/// has always produced it: head flags and paths first, then
/// `--graphics`, then `--displays` (above one display only), then
/// each `--forward`, then `--gpu`, then `--installer` last. Tests
/// pass the literal flag values they pin.
fn expected_create_argv(
    graphics: Option<&str>,
    forward_values: &[&str],
    gpu: Option<&str>,
) -> Vec<String> {
    expected_create_argv_with_displays(graphics, forward_values, gpu, None)
}

/// [`expected_create_argv`] with an explicit `--displays` expectation
/// (Some above one display, mirroring the planner's emission).
fn expected_create_argv_with_displays(
    graphics: Option<&str>,
    forward_values: &[&str],
    gpu: Option<&str>,
    displays: Option<u32>,
) -> Vec<String> {
    let root = Path::new("C:/ReimsStudio");
    let vm_dir = root.join("vms").join("vm1");
    let mut expected = vec![
        String::from("create"),
        String::from("vm1"),
        String::from("--dir"),
        ctl_vm_dir(root, "vm1").to_string_lossy().into_owned(),
        String::from("--disk"),
        vm_dir.join("disk.qcow2").to_string_lossy().into_owned(),
        String::from("--disk-mode"),
        String::from("in-place"),
        String::from("--opencore"),
        vm_dir.join("OpenCore.qcow2").to_string_lossy().into_owned(),
        String::from("--cpus"),
        String::from("4"),
        String::from("--memory"),
        String::from("8192M"),
        String::from("--resolution"),
        String::from("1920x1080"),
        String::from("--audio"),
        String::from("true"),
        String::from("--network"),
        String::from("true"),
        String::from("--mac"),
        String::from("52:54:00:11:22:33"),
    ];
    if let Some(graphics) = graphics {
        expected.push(String::from("--graphics"));
        expected.push(graphics.to_owned());
    }
    if let Some(displays) = displays {
        expected.push(String::from("--displays"));
        expected.push(displays.to_string());
    }
    for value in forward_values {
        expected.push(String::from("--forward"));
        expected.push((*value).to_owned());
    }
    if let Some(gpu) = gpu {
        expected.push(String::from("--gpu"));
        expected.push(gpu.to_owned());
    }
    expected.push(String::from("--installer"));
    expected.push(vm_dir.join("installer.img").to_string_lossy().into_owned());
    expected
}

fn env_of(command: &Command) -> Vec<(String, String)> {
    command
        .get_envs()
        .filter_map(|(key, value)| {
            Some((
                key.to_str()?.to_owned(),
                value?.to_string_lossy().into_owned(),
            ))
        })
        .collect()
}

/// Windows paths are case-insensitive, Linux paths are not: a
/// registration with the wrong case is fresh only on Windows, while
/// separator differences are normalized on both hosts.
#[test]
fn registration_paths_follow_the_host_case_rules() {
    use super::registration::paths_match;

    let registered = r"disk = 'C:\Users\Alice\ReimsStudio\vms\vm1\disk.qcow2'";
    let actual = "C:/Users/Alice/ReimsStudio/vms/vm1/disk.qcow2";
    // Backslash/slash differences never matter.
    assert!(paths_match(registered, actual, false));
    assert!(paths_match(registered, actual, true));
    // A case-only difference is the same path on Windows...
    assert!(paths_match(registered, &actual.to_lowercase(), true));
    // ...but a different path on Linux.
    assert!(!paths_match(registered, &actual.to_lowercase(), false));
    // And a genuinely different path matches nowhere.
    assert!(!paths_match(registered, "C:/Other/vm1/disk.qcow2", true));
    assert!(!paths_match(registered, "C:/Other/vm1/disk.qcow2", false));
}

#[test]
fn the_binary_is_the_bundled_reims_ctl() {
    let root = Path::new("C:/ReimsStudio");
    let client = CtlClient::at(root, "win64-master-test");
    assert_eq!(
        client.bin(),
        tool(root, "win64-master-test", Tool::ReimsCtl)
    );
}

#[test]
fn every_command_carries_the_portable_environment() {
    let root = Path::new("C:/ReimsStudio");
    let client = CtlClient::at(root, "win64-master-test");
    let command = client.command();
    let env = env_of(&command);
    let has = |key: &str, value: &Path| {
        env.iter()
            .any(|(name, actual)| name == key && Path::new(actual) == value)
    };
    assert!(has("HOME", root), "{env:?}");
    assert!(has("XDG_CACHE_HOME", &root.join("cache")), "{env:?}");
    assert!(has("XDG_DATA_HOME", &root.join("reims-ctl")), "{env:?}");
    assert!(
        has(
            "REIMS_CTL_UTIL",
            &tool(root, "win64-master-test", Tool::ReimsUtil)
        ),
        "{env:?}"
    );
    assert!(
        has(
            "REIMS_CTL_QEMU",
            &tool(root, "win64-master-test", Tool::Qemu)
        ),
        "{env:?}"
    );
    assert_eq!(command.get_current_dir(), Some(root));
}

#[test]
fn arm64_creation_uses_its_own_data_directory() {
    let root = Path::new("C:/ReimsStudio");
    let client = CtlClient::at(root, "linux64-master-test");
    let util = root.join("engines/linux64-master-test/bin/reims-util");
    let command = client.arm_command("macos-tahoe-arm64", &util, root);
    let env = env_of(&command);
    assert!(
        env.iter().any(|(key, value)| {
            key == "XDG_DATA_HOME" && Path::new(value) == root.join("reims-ctl-data")
        }),
        "{env:?}"
    );
    assert!(
        env.iter()
            .any(|(key, value)| { key == "REIMS_CTL_UTIL" && Path::new(value) == util }),
        "{env:?}"
    );
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        ["create", "macos-tahoe-arm64", "--ipsw", "latest", "--start"]
    );
}

#[test]
fn hashed_socket_name_is_the_fnv1a_hex_of_the_bytes() {
    assert_eq!(
        super::hashed_socket_name(b"macos-tahoe"),
        "bb01bf05fea94c16.qmp"
    );
    assert_eq!(super::hashed_socket_name(b""), "cbf29ce484222325.qmp");
}

#[test]
fn qmp_socket_prefers_the_made_path_and_falls_back_to_the_old_one() {
    use super::{OWN_QMP_SOCKET, qmp_socket_for_dir, qmp_socket_made};
    let dir = std::env::temp_dir().join(format!(
        "reims-studio-qmp-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |span| span.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("vm dir");
    let made = qmp_socket_made(&dir, "macos-tahoe");
    let earlier = dir.join(OWN_QMP_SOCKET);
    // Neither present: the made path wins.
    assert_eq!(qmp_socket_for_dir(&dir, "macos-tahoe"), made);
    // Only the older in-directory socket present: it wins, so a VM an
    // older reims-ctl started is still reached.
    std::fs::write(&earlier, b"").expect("earlier socket file");
    if made != earlier {
        assert_eq!(qmp_socket_for_dir(&dir, "macos-tahoe"), earlier);
        // Both present: the made path wins again.
        if let Some(parent) = made.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&made, b"").expect("made socket file");
        assert_eq!(qmp_socket_for_dir(&dir, "macos-tahoe"), made);
        let _ = std::fs::remove_file(&made);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn qmp_socket_made_on_windows_is_outside_the_vm_dir() {
    use super::qmp_socket_made;
    let dir = std::env::temp_dir().join("reims-studio-qmp-win-test");
    let made = qmp_socket_made(&dir, "macos-tahoe");
    assert!(
        made.starts_with(std::env::temp_dir().join("reims-ctl")),
        "{made:?}"
    );
    let name = made.file_name().expect("socket name").to_string_lossy();
    assert_eq!(name.len(), "0123456789abcdef.qmp".len(), "{name}");
    assert!(name.ends_with(".qmp"), "{name}");
}

#[cfg(not(windows))]
#[test]
fn runtime_dir_honors_xdg_then_falls_back_to_tmpdir() {
    use super::qmp_runtime_dir_in;
    use std::ffi::OsStr;
    use std::path::PathBuf;

    assert_eq!(
        qmp_runtime_dir_in(
            Some(OsStr::new("/run/user/1000")),
            Some(OsStr::new("/tmp")),
            1000
        ),
        PathBuf::from("/run/user/1000/reims-ctl")
    );
    // A relative XDG value is ignored, like an unset variable.
    assert_eq!(
        qmp_runtime_dir_in(
            Some(OsStr::new("relative")),
            Some(OsStr::new("/var/tmp")),
            7
        ),
        PathBuf::from("/var/tmp/reims-ctl-7")
    );
    // No TMPDIR: the /tmp default, keyed by uid.
    assert_eq!(
        qmp_runtime_dir_in(None, None, 42),
        PathBuf::from("/tmp/reims-ctl-42")
    );
}

#[cfg(not(windows))]
#[test]
fn user_id_parses_the_loginuid_and_defaults_to_zero() {
    use super::parse_user_id;
    assert_eq!(parse_user_id(Some("1000\n")), 1000);
    assert_eq!(parse_user_id(Some(" 0 ")), 0);
    assert_eq!(parse_user_id(Some("not a uid")), 0);
    assert_eq!(parse_user_id(None), 0);
}

#[cfg(not(windows))]
#[test]
fn long_vm_dirs_use_named_then_hashed_runtime_sockets() {
    use super::hashed_socket_name;
    use super::qmp_socket_made_at;
    use std::path::{Path, PathBuf};

    let runtime = Path::new("/run/user/1000/reims-ctl");
    let short_runtime = Path::new("/tmp/reims-ctl-1000");
    // A VM dir long enough that dir/qmp.sock no longer fits.
    let long_dir = PathBuf::from(format!("/tmp/{}", "v".repeat(100)));
    assert_eq!(
        qmp_socket_made_at(&long_dir, "macos-tahoe", runtime, short_runtime),
        runtime.join("macos-tahoe.qmp"),
        "the named socket fits the runtime dir"
    );

    // A runtime dir where the named socket does not fit but the
    // 16-hex-digit hash does.
    let tight = PathBuf::from(format!("/run/user/1000/{}", "r".repeat(65)));
    assert_eq!(tight.as_os_str().len(), 80, "test pins the path length");
    let name = "n".repeat(60);
    assert_eq!(
        qmp_socket_made_at(&long_dir, &name, &tight, short_runtime),
        tight.join(hashed_socket_name(name.as_bytes())),
        "the hashed socket fits the runtime dir"
    );

    // Both too long: the short /tmp runtime dir is the last resort.
    let too_long = PathBuf::from(format!("/run/user/1000/{}", "r".repeat(90)));
    assert_eq!(
        qmp_socket_made_at(&long_dir, &name, &too_long, short_runtime),
        short_runtime.join(hashed_socket_name(name.as_bytes()))
    );

    // A short VM dir keeps the socket inside the VM directory.
    let short_dir = Path::new("/tmp/vm");
    assert_eq!(
        qmp_socket_made_at(short_dir, "macos-tahoe", runtime, short_runtime),
        short_dir.join(super::OWN_QMP_SOCKET)
    );
}

#[test]
fn reply_labels_match_the_previous_status_lines() {
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    assert_eq!(CtlReplyKind::Stop.success_label(&tr), "VM stopped");
    assert_eq!(CtlReplyKind::Stop.label(&tr), "VM stop");
    assert_eq!(CtlReplyKind::Status.label(&tr), "VM status");
    assert_eq!(CtlReplyKind::ArmCreate.label(&tr), "arm64 VM");
}

#[test]
fn flag_support_maps_help_text_to_named_fields() {
    use super::{CreateFlagSupport, flag_support};
    // Named fields: each single-flag case pins its own field, so
    // neither bit can silently take the other's place.
    // A stub-tool registration test (asserting the Safe-Mode refusal
    // never invokes `delete`) is not feasible cheaply: the tool path
    // is derived by `engine_mgr::tool` from root+engine id rather
    // than injected, and on Windows a script cannot stand at the
    // `reims-ctl.exe` path `Command::new` requires. The refusal
    // itself (before anything runs or is unregistered) is pinned by
    // `create_command_refuses_safe_mode_when_the_tool_lacks_the_graphics_flag`.
    // The planner's two refusals and their precedence (graphics before
    // forwards) are pinned by
    // `plan_registration_refuses_safe_mode_graphics_before_forwards_when_both_flags_are_missing`
    // and `plan_registration_refuses_forwards_when_the_tool_lacks_the_forward_flag`;
    // `register` obtains its plan before any deletion step (see the
    // load-bearing ordering comment at that call site).
    assert_eq!(
        flag_support("usage: create [--graphics <mode>] [--forward <rule>]"),
        CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    assert_eq!(
        flag_support("usage: create [--graphics <mode>]"),
        CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    assert_eq!(
        flag_support("usage: create [--forward <rule>]"),
        CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    assert_eq!(
        flag_support("usage: create"),
        CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    assert_eq!(
        flag_support(""),
        CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    // The shape grammar is probed by its `WIDTH:HEIGHT` spelling in
    // the resolution help, like the flags by their names.
    assert_eq!(
        flag_support("usage: create [--resolution WIDTH:HEIGHT]"),
        CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: false,
            shape_supported: true,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    // The display count is probed by its `--displays` flag name.
    assert_eq!(
        flag_support("usage: create [--displays <N>]"),
        CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
    // The disk controller is probed by its `--disk-controller` flag
    // name (in practice read from `set --help`, where the flag lives).
    assert_eq!(
        flag_support("usage: set [--disk-controller <CONTROLLER>]"),
        CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: true,
            // Never derived from a `create --help` text, even one
            // mentioning other subcommands' flags.
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: false,
        }
    );
}

#[test]
fn graphics_flag_is_passed_only_when_the_tool_supports_it() {
    use super::graphics_flag_value;
    assert_eq!(
        graphics_flag_value(GraphicsMode::SvgaSafe, true),
        Some("vmware-svga")
    );
    assert_eq!(
        graphics_flag_value(GraphicsMode::Reims, true),
        Some("reims-vgpu")
    );
    assert_eq!(graphics_flag_value(GraphicsMode::SvgaSafe, false), None);
    assert_eq!(graphics_flag_value(GraphicsMode::Lavapipe, true), None);
    assert_eq!(graphics_flag_value(GraphicsMode::Lavapipe, false), None);
}

#[test]
fn create_command_passes_the_graphics_flag_when_the_tool_supports_it() {
    // Regression 070: registration must actually pass `--graphics` in
    // the create argv, not only compute the right helper value.
    let safe_mode = create_command_args(GraphicsMode::SvgaSafe, true)
        .expect("supported Safe Mode builds a command");
    assert_eq!(safe_mode[0], "create");
    assert_eq!(safe_mode[1], "vm1");
    assert_eq!(graphics_values(&safe_mode), ["vmware-svga"]);

    let accelerated = create_command_args(GraphicsMode::Reims, true)
        .expect("supported accelerated mode builds a command");
    assert_eq!(graphics_values(&accelerated), ["reims-vgpu"]);
}

#[test]
fn create_command_refuses_safe_mode_when_the_tool_lacks_the_graphics_flag() {
    // Building the command is where register() refuses, before any
    // command runs or anything is unregistered: no command is built.
    let error = create_command_args(GraphicsMode::SvgaSafe, false)
        .expect_err("Safe Mode on a tool without --graphics must be refused");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.contains("has no --graphics") && text.contains("Safe Mode")),
        "{error:?}"
    );
}

#[test]
fn create_command_passes_no_graphics_flag_for_lavapipe() {
    for supported in [true, false] {
        let args = create_command_args(GraphicsMode::Lavapipe, supported)
            .expect("Lavapipe is never refused");
        assert!(graphics_values(&args).is_empty(), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "--graphics"), "{args:?}");
    }
}

#[test]
fn create_command_passes_no_graphics_flag_for_the_default_without_support() {
    // The accelerated default on a tool without the flag keeps the
    // tool's own default device; only Safe Mode is refused there.
    let args = create_command_args(GraphicsMode::Reims, false)
        .expect("accelerated default on a tool without --graphics");
    assert!(graphics_values(&args).is_empty(), "{args:?}");
}

#[test]
fn plan_registration_passes_svga_safe_graphics_when_supported() {
    let config = planner_config(GraphicsMode::SvgaSafe);
    let argv = plan_argv(&config, "52:54:00:11:22:33", false, "", true, true)
        .expect("supported Safe Mode plans a registration");
    assert_eq!(argv, expected_create_argv(Some("vmware-svga"), &[], None));
    // Exactly one --graphics, carrying the Safe Mode value.
    assert_eq!(graphics_values(&argv), ["vmware-svga"]);
}

#[test]
fn plan_registration_passes_reims_graphics_when_supported() {
    let config = planner_config(GraphicsMode::Reims);
    let argv = plan_argv(&config, "52:54:00:11:22:33", false, "", true, true)
        .expect("supported accelerated mode plans a registration");
    assert_eq!(argv, expected_create_argv(Some("reims-vgpu"), &[], None));
    assert_eq!(graphics_values(&argv), ["reims-vgpu"]);
}

#[test]
fn plan_registration_passes_no_graphics_for_lavapipe_in_either_support_state() {
    // Lavapipe has no tool value: no --graphics whether or not the
    // tool advertises the flag, and never a refusal.
    for graphics_supported in [true, false] {
        let config = planner_config(GraphicsMode::Lavapipe);
        let argv = plan_argv(
            &config,
            "52:54:00:11:22:33",
            false,
            "",
            graphics_supported,
            true,
        )
        .expect("Lavapipe is never refused");
        assert_eq!(
            argv,
            expected_create_argv(None, &[], None),
            "graphics_supported={graphics_supported}"
        );
        assert!(
            !argv.iter().any(|arg| arg == "--graphics"),
            "graphics_supported={graphics_supported}: {argv:?}"
        );
    }
}

#[test]
fn plan_registration_passes_forwards_after_graphics_when_supported() {
    // The exact sequence pins today's ordering end to end:
    // create <name> ... --mac ... --graphics ... --forward ...
    // --forward ... --gpu ... --installer ..., with each forward's
    // hostfwd value literal and the gpu selection trimmed.
    let mut config = planner_config(GraphicsMode::Reims);
    config.forwards = vec![GuestForward::ssh_loopback(), GuestForward::smb_lan()];
    let argv = plan_argv(&config, "52:54:00:11:22:33", false, " gpu0 ", true, true)
        .expect("supported forwards plan a registration");
    assert_eq!(
        argv,
        expected_create_argv(
            Some("reims-vgpu"),
            &["tcp:127.0.0.1:2222-:22", "tcp:0.0.0.0:1445-:445"],
            Some("gpu0"),
        )
    );
}

/// Static multi-display at registration: `--displays N` is passed
/// only above one display (a single `--resolution` entry, which the
/// tool replicates), and several displays on a tool without the flag
/// are refused — never silently registered as one display.
#[test]
fn plan_registration_passes_displays_only_above_one_and_refuses_without_support() {
    let root = Path::new("C:/ReimsStudio");
    let plan = |config: &VmConfig, displays_supported: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: false,
                displays_supported,
                disk_controller_supported: true,
                usb_supported: true,
                disk_cache_supported: true,
                disk_cache_set_supported: true,
                stream_supported: true,
            },
        )
    };

    // One display: no flag, whether or not the tool supports it.
    let single = planner_config(GraphicsMode::Reims);
    for supported in [true, false] {
        let argv = plan(&single, supported).expect("one display always plans");
        assert_eq!(
            argv,
            expected_create_argv(Some("reims-vgpu"), &[], None),
            "displays_supported={supported}"
        );
        assert!(!argv.iter().any(|arg| arg == "--displays"), "{argv:?}");
    }

    // Several displays on a supporting tool: one `--displays N`,
    // resolution still a single entry.
    let mut multi = planner_config(GraphicsMode::Reims);
    multi.displays = 3;
    let argv = plan(&multi, true).expect("supported multi-display plans");
    assert_eq!(
        argv,
        expected_create_argv_with_displays(Some("reims-vgpu"), &[], None, Some(3))
    );
    assert_eq!(resolution_value(&argv), "1920x1080");

    // Several displays on a tool without the flag: refused.
    let error = plan(&multi, false).expect_err("multi-display without --displays must be refused");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --displays; update the engine or reduce the display count to 1"),
        "{error:?}"
    );
}

#[test]
fn plan_registration_refuses_forwards_when_the_tool_lacks_the_forward_flag() {
    let mut config = planner_config(GraphicsMode::Reims);
    config.forwards = vec![GuestForward::ssh_loopback()];
    let error = plan_argv(&config, "52:54:00:11:22:33", false, "", true, false)
        .expect_err("configured forwards on a tool without --forward must be refused");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --forward; update the engine or remove the forwarded ports from this VM"),
        "{error:?}"
    );
}

#[test]
fn plan_registration_refuses_safe_mode_graphics_before_forwards_when_both_flags_are_missing() {
    // Precedence: with Safe Mode unsupported *and* configured forwards
    // unsupported, the refusal is the graphics one. `register` obtains
    // this plan before any `delete`/`remove_dir_all`, so either refusal
    // leaves the existing registration untouched (see the call-site
    // comment in `register`; a stub-tool test of `register` itself is
    // not feasible on Windows).
    let mut config = planner_config(GraphicsMode::SvgaSafe);
    config.forwards = vec![GuestForward::ssh_loopback()];
    let error = plan_argv(&config, "52:54:00:11:22:33", false, "", false, false)
        .expect_err("Safe Mode on a tool without --graphics must be refused");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --graphics; update the engine to use Safe Mode graphics"),
        "{error:?}"
    );
}

#[test]
fn registration_preflight_reports_planner_refusal_before_port_busy() {
    use std::cell::Cell;
    // (a) Safe Mode without `--graphics` *and* a busy forwarded
    // port: the planner's graphics refusal wins, exactly as
    // `register` orders it today (plan first, port check second),
    // and the port check is not even run.
    let mut config = planner_config(GraphicsMode::SvgaSafe);
    config.forwards = vec![GuestForward::ssh_loopback()];
    let plan_result = super::plan_registration(
        Path::new("C:/ReimsStudio"),
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        super::CreateFlagSupport {
            graphics_supported: false,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: false,
            disk_controller_supported: false,
            usb_supported: false,
            disk_cache_supported: false,
            disk_cache_set_supported: false,
            stream_supported: true,
        },
    );
    let port_check_ran = Cell::new(false);
    let error = super::registration_preflight(plan_result, || {
        port_check_ran.set(true);
        Err(AppError::Ctl(String::from(
            "host port 2222 for the forward to guest port 22 is already in use on this host",
        )))
    })
    .expect_err("planner refusal must win over port-busy");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --graphics; update the engine to use Safe Mode graphics"),
        "{error:?}"
    );
    assert!(
        !port_check_ran.get(),
        "the port check must not run when the plan already refused"
    );

    // Same precedence for the forwards refusal: configured forwards
    // on a tool without `--forward` beat a busy forwarded port.
    let config = {
        let mut config = planner_config(GraphicsMode::Reims);
        config.forwards = vec![GuestForward::ssh_loopback()];
        config
    };
    let plan_result = super::plan_registration(
        Path::new("C:/ReimsStudio"),
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        super::CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: false,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: true,
            stream_supported: true,
        },
    );
    let port_check_ran = Cell::new(false);
    let error = super::registration_preflight(plan_result, || {
        port_check_ran.set(true);
        Err(AppError::Ctl(String::from(
            "host port 2222 for the forward to guest port 22 is already in use on this host",
        )))
    })
    .expect_err("forwards refusal must win over port-busy");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --forward; update the engine or remove the forwarded ports from this VM"),
        "{error:?}"
    );
    assert!(!port_check_ran.get());
}

#[test]
fn registration_preflight_reports_port_busy_when_the_plan_passes() {
    // (b) Plan acceptable, forwarded port busy: the port-busy
    // refusal surfaces verbatim (the exact `check_forward_port_free`
    // text for the ssh_loopback forward).
    let mut config = planner_config(GraphicsMode::Reims);
    config.forwards = vec![GuestForward::ssh_loopback()];
    let plan_result = super::plan_registration(
        Path::new("C:/ReimsStudio"),
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        super::CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: true,
            stream_supported: true,
        },
    );
    let error = super::registration_preflight(plan_result, || {
        Err(AppError::Ctl(String::from(
            "host port 2222 for the forward to guest port 22 is already in use on this host",
        )))
    })
    .expect_err("busy port must refuse a good plan");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "host port 2222 for the forward to guest port 22 is already in use on this host"),
        "{error:?}"
    );
}

#[test]
fn registration_preflight_returns_the_plan_unchanged_when_both_pass() {
    // (c) Plan ok + ports free: the preflight returns the plan
    // itself, byte-for-byte the `plan_registration` result.
    let config = planner_config(GraphicsMode::Reims);
    let flags = super::CreateFlagSupport {
        graphics_supported: true,
        forwards_supported: true,
        shape_supported: false,
        displays_supported: true,
        disk_controller_supported: true,
        usb_supported: true,
        disk_cache_supported: true,
        disk_cache_set_supported: true,
        stream_supported: true,
    };
    let expected = super::plan_registration(
        Path::new("C:/ReimsStudio"),
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        flags,
    )
    .expect("supported plan");
    let plan_result = super::plan_registration(
        Path::new("C:/ReimsStudio"),
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        flags,
    );
    let plan =
        super::registration_preflight(plan_result, || Ok(())).expect("both preflight checks pass");
    assert_eq!(plan, expected);
}

#[test]
fn plan_registration_keeps_a_spaced_root_as_single_argv_elements() {
    // The portable folder may contain spaces (the repo itself lives
    // in one): every path argument must remain exactly one argv
    // element, never shell-split or joined.
    let root = Path::new("C:/Reims Studio");
    let config = planner_config(GraphicsMode::Reims);
    let argv = plan_argv_at(
        root,
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        super::CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: true,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: true,
            stream_supported: true,
        },
    )
    .expect("supported plan");
    let value_after = |flag: &str| {
        argv.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
            .expect("flag present")
    };
    assert_eq!(
        value_after("--dir"),
        ctl_vm_dir(root, "vm1").to_string_lossy()
    );
    let vm_dir = root.join("vms").join("vm1");
    assert_eq!(
        value_after("--disk"),
        vm_dir.join("disk.qcow2").to_string_lossy()
    );
    assert_eq!(
        value_after("--opencore"),
        vm_dir.join("OpenCore.qcow2").to_string_lossy()
    );
    assert_eq!(
        value_after("--installer"),
        vm_dir.join("installer.img").to_string_lossy()
    );
    // Element count matches the spaceless plan: nothing split.
    let plain =
        plan_argv(&config, "52:54:00:11:22:33", false, "", true, true).expect("supported plan");
    assert_eq!(argv.len(), plain.len(), "{argv:?}");
}

#[test]
fn plan_registration_passes_network_false_when_offline() {
    let config = planner_config(GraphicsMode::Reims);
    let argv = plan_argv(&config, "52:54:00:11:22:33", true, "", true, true).expect("offline plan");
    let network = argv
        .windows(2)
        .find(|pair| pair[0] == "--network")
        .map(|pair| pair[1].as_str())
        .expect("--network present");
    assert_eq!(network, "false", "{argv:?}");
    // And the full sequence is otherwise the pinned online argv
    // with only that one value flipped.
    let mut expected = expected_create_argv(Some("reims-vgpu"), &[], None);
    let at = expected
        .windows(2)
        .position(|pair| pair[0] == "--network")
        .expect("network in expected")
        + 1;
    expected[at] = String::from("false");
    assert_eq!(argv, expected);
}

/// A VM saved without sound registers `--audio false`, not the old
/// unconditional `true` (the flag exists on current tools).
#[test]
fn plan_registration_passes_the_configured_audio_choice() {
    let mut config = planner_config(GraphicsMode::Reims);
    config.audio = false;
    let argv =
        plan_argv(&config, "52:54:00:11:22:33", false, "", true, true).expect("no-audio plan");
    let mut expected = expected_create_argv(Some("reims-vgpu"), &[], None);
    let at = expected
        .windows(2)
        .position(|pair| pair[0] == "--audio")
        .expect("audio in expected")
        + 1;
    expected[at] = String::from("false");
    assert_eq!(argv, expected);
}

/// The disk controller is applied by a post-register `set`, so the
/// create plan carries no controller flag either way; a non-default
/// controller on a tool without `set --disk-controller` is refused
/// (last, after graphics/displays/forwards), while the NVMe default
/// is never refused.
#[test]
fn plan_registration_refuses_a_non_default_controller_without_set_support() {
    let root = Path::new("C:/ReimsStudio");
    let plan = |config: &VmConfig, forwards_supported: bool, controller_supported: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: controller_supported,
                usb_supported: true,
                disk_cache_supported: true,
                disk_cache_set_supported: true,
                stream_supported: true,
            },
        )
    };

    // SATA on a supporting tool: plans like the NVMe default (the
    // controller itself rides the post-register `set`).
    let mut sata = planner_config(GraphicsMode::Reims);
    sata.disk_bus = DiskBus::SataLegacy;
    let argv = plan(&sata, true, true).expect("supported SATA plans");
    assert_eq!(argv, expected_create_argv(Some("reims-vgpu"), &[], None));
    assert!(
        !argv.iter().any(|arg| arg == "--disk-controller"),
        "{argv:?}"
    );

    // SATA on a tool whose `set` cannot take it: refused.
    let error = plan(&sata, true, false).expect_err("SATA without --disk-controller must refuse");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --disk-controller; update the engine or switch the disk controller back to NVMe"),
        "{error:?}"
    );

    // The NVMe default needs no `set` and is never refused.
    let nvme = planner_config(GraphicsMode::Reims);
    assert!(
        plan(&nvme, true, false).is_ok(),
        "the default controller always plans"
    );

    // Precedence is pinned after forwards: configured forwards on a
    // tool without `--forward` are refused before the controller.
    let mut sata_forwards = sata.clone();
    sata_forwards.forwards = vec![GuestForward::ssh_loopback()];
    let error = plan(&sata_forwards, false, false)
        .expect_err("forwards refusal must win over the controller refusal");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --forward; update the engine or remove the forwarded ports from this VM"),
        "{error:?}"
    );
}

/// The disk cache: the default passes no flag and is never refused;
/// a non-default cache rides `create --disk-cache` on a supporting
/// tool, plans flagless (for the post-register `set`) on a set-only
/// tool, and is refused — last in the precedence — on a tool
/// offering neither spelling.
#[test]
fn plan_registration_disk_cache_flags_and_refusal_precedence() {
    let root = Path::new("C:/ReimsStudio");
    let plan = |config: &VmConfig, create: bool, set: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: true,
                usb_supported: true,
                disk_cache_supported: create,
                disk_cache_set_supported: set,
                stream_supported: true,
            },
        )
    };
    fn value_after<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
        argv.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    // Default cache: no flag on either tool shape, never refused.
    let plain = planner_config(GraphicsMode::Reims);
    for (create, set) in [(true, true), (false, false)] {
        let argv = plan(&plain, create, set).expect("default cache always plans");
        assert!(!argv.iter().any(|arg| arg == "--disk-cache"), "{argv:?}");
    }

    // cache=none on a create-capable tool rides the flag.
    let mut cached = planner_config(GraphicsMode::Reims);
    cached.disk_cache = DiskCache::None;
    let argv = plan(&cached, true, false).expect("create-capable tool plans");
    assert_eq!(value_after(&argv, "--disk-cache"), Some("none"), "{argv:?}");
    assert_eq!(
        super::disk_cache_set_args(&cached, true),
        None,
        "create already carried it: no post-register set"
    );

    // Set-only tool: plans without the flag; the set args carry it.
    let argv = plan(&cached, false, true).expect("set-only tool plans");
    assert!(!argv.iter().any(|arg| arg == "--disk-cache"), "{argv:?}");
    assert_eq!(
        super::disk_cache_set_args(&cached, false),
        Some(vec![
            String::from("set"),
            String::from("vm1"),
            String::from("--disk-cache"),
            String::from("none"),
        ])
    );
    assert_eq!(super::disk_cache_set_args(&plain, false), None);

    // Neither spelling: refused, with the pinned wording.
    let error = plan(&cached, false, false)
        .expect_err("a non-default cache on a flagless tool must refuse");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no --disk-cache; update the engine or switch the disk cache back to Default"),
        "{error:?}"
    );

    // Precedence is pinned last: Safe Mode without --graphics wins
    // over the cache refusal, and so does the disk controller.
    let mut safe_cached = cached.clone();
    safe_cached.graphics = GraphicsMode::SvgaSafe;
    let argv_at = |config: &VmConfig, graphics: bool, controller: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: graphics,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: controller,
                usb_supported: true,
                disk_cache_supported: false,
                disk_cache_set_supported: false,
                stream_supported: true,
            },
        )
    };
    let error = argv_at(&safe_cached, false, true)
        .expect_err("graphics refusal must win over the cache refusal");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.contains("--graphics")),
        "{error:?}"
    );
    let mut sata_cached = cached.clone();
    sata_cached.disk_bus = DiskBus::SataLegacy;
    let error = argv_at(&sata_cached, true, false)
        .expect_err("controller refusal must win over the cache refusal");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.contains("--disk-controller")),
        "{error:?}"
    );
}

/// A raw-passthrough VM registers its device in-place with no
/// `--disk-size`, and a non-default cache rides along by the same
/// rules as an image-backed VM.
#[test]
fn plan_registration_raw_disk_registers_the_device_in_place() {
    let root = Path::new("C:/ReimsStudio");
    let mut config = planner_config(GraphicsMode::Reims);
    config.disk_kind = DiskKind::Raw;
    config.raw_disk_path = Some(String::from(r"\\.\PhysicalDrive2"));
    config.disk_cache = DiskCache::None;
    let argv = plan_argv_at(
        root,
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        super::CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: false,
            stream_supported: true,
        },
    )
    .expect("raw plan");
    let value_after = |flag: &str| {
        argv.windows(2)
            .find(|pair| pair[0].as_str() == flag)
            .map(|pair| pair[1].as_str())
    };
    assert_eq!(
        value_after("--disk"),
        Some(r"\\.\PhysicalDrive2"),
        "{argv:?}"
    );
    assert_eq!(value_after("--disk-mode"), Some("in-place"), "{argv:?}");
    assert!(!argv.iter().any(|arg| arg == "--disk-size"), "{argv:?}");
    assert_eq!(value_after("--disk-cache"), Some("none"), "{argv:?}");
    assert!(
        !argv.iter().any(|arg| arg.ends_with("disk.qcow2")),
        "no image path rides a raw registration: {argv:?}"
    );

    // A raw VM that lost its device path refuses instead of
    // registering an empty disk.
    config.raw_disk_path = None;
    let error = plan_argv_at(
        root,
        &config,
        "52:54:00:11:22:33",
        false,
        "",
        super::CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: false,
            stream_supported: true,
        },
    )
    .expect_err("a raw VM without a device must refuse");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.contains("raw disk")),
        "{error:?}"
    );
}

#[test]
fn win32_native_aio_gate_refuses_only_windows_without_the_capability() {
    assert!(!super::win32_native_aio_refusal(
        DiskCache::None,
        false,
        false
    ));
    assert!(!super::win32_native_aio_refusal(
        DiskCache::Default,
        true,
        false
    ));
    assert!(!super::win32_native_aio_refusal(
        DiskCache::Unsafe,
        true,
        true
    ));
    assert!(super::win32_native_aio_refusal(
        DiskCache::Unsafe,
        true,
        false
    ));
    assert!(super::win32_native_aio_refusal(
        DiskCache::Writeback,
        true,
        false
    ));
}

#[test]
fn controller_set_args_only_moves_non_default_controllers() {
    let mut config = VmConfig::new("vm1");
    assert_eq!(
        super::controller_set_args(&config),
        None,
        "NVMe is the tool default"
    );
    config.disk_bus = DiskBus::SataLegacy;
    assert_eq!(
        super::controller_set_args(&config),
        Some(vec![
            String::from("set"),
            String::from("vm1"),
            String::from("--disk-controller"),
            String::from("ahci"),
        ])
    );
}

/// USB devices are applied by the post-register `usb --add`, so the
/// create plan carries no USB flag either way; configured devices
/// on a tool without `usb --add` are refused, while a VM with no
/// devices is never refused.
#[test]
fn plan_registration_refuses_usb_devices_when_the_tool_lacks_usb_add() {
    use reims_core::contracts::UsbDevice;

    let root = Path::new("C:/ReimsStudio");
    let plan = |config: &VmConfig, usb_supported: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: true,
                usb_supported,
                disk_cache_supported: true,
                disk_cache_set_supported: true,
                stream_supported: true,
            },
        )
    };

    let mut config = planner_config(GraphicsMode::Reims);
    config.usb_devices = vec![UsbDevice {
        vid: String::from("1234"),
        pid: String::from("5678"),
    }];

    // Supported tool: plans like a VM without devices (the devices
    // ride the post-register `usb` command, never `create`).
    let argv = plan(&config, true).expect("supported USB plans");
    assert_eq!(argv, expected_create_argv(Some("reims-vgpu"), &[], None));
    assert!(!argv.iter().any(|arg| arg == "--add"), "{argv:?}");

    // Unsupported tool: refused before anything is mutated.
    let error = plan(&config, false).expect_err("USB devices without --add must refuse");
    assert!(
        matches!(&error, AppError::Ctl(text) if text.as_str() == "this engine's reims-ctl has no usb passthrough (--add); update the engine or remove the USB devices from this VM"),
        "{error:?}"
    );

    // No devices configured: never refused, whatever the tool offers.
    let bare = planner_config(GraphicsMode::Reims);
    assert!(
        plan(&bare, false).is_ok(),
        "a VM without USB devices always plans"
    );
}

#[test]
fn usb_set_args_adds_each_configured_device_once() {
    use reims_core::contracts::UsbDevice;

    let mut config = VmConfig::new("vm1");
    assert_eq!(super::usb_set_args(&config), None, "no devices, no command");
    config.usb_devices = vec![
        UsbDevice {
            vid: String::from("1234"),
            pid: String::from("5678"),
        },
        UsbDevice {
            vid: String::from("abcd"),
            pid: String::from("ef01"),
        },
    ];
    assert_eq!(
        super::usb_set_args(&config),
        Some(vec![
            String::from("usb"),
            String::from("vm1"),
            String::from("--add"),
            String::from("1234:5678"),
            String::from("--add"),
            String::from("abcd:ef01"),
        ])
    );
}

#[test]
fn a_usb_device_change_makes_the_registration_stale() {
    use super::registration::ctl_usb_stale;
    use reims_core::contracts::UsbDevice;

    let expected = [UsbDevice {
        vid: String::from("1234"),
        pid: String::from("5678"),
    }];

    assert!(
        ctl_usb_stale("disk = 'x'\n", &expected),
        "no [[usb]] while a device is expected is stale"
    );
    assert!(!ctl_usb_stale(
        "[[usb]]\nvid = \"1234\"\npid = \"5678\"\n",
        &expected
    ));
    assert!(!ctl_usb_stale("[[usb]]\nid = \"1234:5678\"\n", &expected));
    assert!(
        ctl_usb_stale(
            "[[usb]]\nvid = \"1234\"\npid = \"5678\"\n[[usb]]\nvid = \"9999\"\npid = \"8888\"\n",
            &expected
        ),
        "an extra registered device is stale"
    );
    assert!(
        !ctl_usb_stale("disk = 'x'\n", &[]),
        "no devices expected and none registered is fresh"
    );
}

/// Sizing/audio/gpu/controller staleness: a present value that
/// disagrees is stale, a matching one is fresh, and an absent key
/// (whose older-tool spelling no fixture pins) is never stale.
#[test]
fn sizing_audio_gpu_and_controller_changes_make_the_registration_stale() {
    use super::registration::{
        ctl_audio_stale, ctl_disk_controller_stale, ctl_gpu_stale, ctl_sizing_stale,
    };

    let bare = "disk = 'x'\nresolution = \"1920x1080\"\n";
    assert!(
        !ctl_sizing_stale(bare, 4, 8192),
        "absent cpus/memory never stale"
    );
    assert!(!ctl_audio_stale(bare, true), "absent audio never stale");
    assert!(!ctl_gpu_stale(bare, "gpu0"), "absent gpu never stale");
    assert!(
        !ctl_disk_controller_stale(bare, DiskBus::SataLegacy),
        "absent disk_controller never stale"
    );

    let full =
        "cpus = 4\nmemory = \"8192M\"\naudio = true\ngpu = \"gpu0\"\ndisk_controller = \"nvme\"\n";
    assert!(!ctl_sizing_stale(full, 4, 8192));
    assert!(!ctl_audio_stale(full, true));
    assert!(!ctl_gpu_stale(full, "gpu0"));
    assert!(!ctl_disk_controller_stale(full, DiskBus::Nvme));

    assert!(ctl_sizing_stale(full, 8, 8192), "a vCPU change is stale");
    assert!(ctl_sizing_stale(full, 4, 4096), "a RAM change is stale");
    assert!(ctl_audio_stale(full, false), "an audio change is stale");
    assert!(ctl_gpu_stale(full, "gpu1"), "a GPU change is stale");
    assert!(
        ctl_disk_controller_stale(full, DiskBus::SataLegacy),
        "a controller change is stale"
    );

    // Memory spellings `create --memory` accepts all read as MiB.
    assert!(!ctl_sizing_stale("memory = \"8G\"\n", 4, 8192));
    assert!(!ctl_sizing_stale("memory = 8192\n", 4, 8192));
    // An automatic (empty) GPU expectation never stales.
    assert!(!ctl_gpu_stale(full, ""));
}

#[test]
fn a_graphics_change_makes_the_registration_stale() {
    use super::registration::ctl_graphics_stale;
    // Legacy registrations carry no graphics key: the accelerated
    // default matches them, Safe Mode does not.
    assert!(!ctl_graphics_stale("disk = 'x'\n", GraphicsMode::Reims));
    assert!(ctl_graphics_stale("disk = 'x'\n", GraphicsMode::SvgaSafe));
    assert!(!ctl_graphics_stale(
        "graphics = \"vmware-svga\"\n",
        GraphicsMode::SvgaSafe
    ));
    assert!(!ctl_graphics_stale(
        "graphics = \"reims-vgpu\"\n",
        GraphicsMode::Reims
    ));
    assert!(ctl_graphics_stale(
        "graphics = \"reims-vgpu\"\n",
        GraphicsMode::SvgaSafe
    ));
    assert!(ctl_graphics_stale(
        "graphics = \"vmware-svga\"\n",
        GraphicsMode::Reims
    ));
}

/// A registered size against an expected shape (and vice versa) is
/// stale both ways; only an exact spelling match is fresh, and a
/// registration with no resolution line proves nothing.
#[test]
fn a_resolution_change_makes_the_registration_stale() {
    use super::registration::ctl_resolution_stale;
    assert!(!ctl_resolution_stale(
        "resolution = \"1920x1080\"\n",
        "1920x1080"
    ));
    assert!(!ctl_resolution_stale("resolution = \"16:9\"\n", "16:9"));
    assert!(ctl_resolution_stale("resolution = \"1920x1080\"\n", "16:9"));
    assert!(ctl_resolution_stale("resolution = \"16:9\"\n", "1920x1080"));
    assert!(ctl_resolution_stale("disk = 'x'\n", "1920x1080"));
    assert!(ctl_resolution_stale("disk = 'x'\n", "16:9"));
}

/// The registered `[display] count` drives staleness: a missing line
/// reads as one (pre-multi-display registrations, which upstream
/// never save the default), an explicit count matches only itself,
/// and a `count` outside the `[display]` section never counts.
#[test]
fn a_display_count_change_makes_the_registration_stale() {
    use super::registration::{ctl_displays_stale, ctl_registered_displays};

    let one = "[display]\ncount = 1\nresolution = \"1920x1080\"\n";
    assert_eq!(ctl_registered_displays(one), 1);
    assert!(!ctl_displays_stale(one, 1));
    assert!(ctl_displays_stale(one, 3));

    let missing = "[display]\nresolution = \"1920x1080\"\n";
    assert_eq!(ctl_registered_displays(missing), 1);
    assert!(!ctl_displays_stale(missing, 1));
    assert!(ctl_displays_stale(missing, 2));

    let three = "[display]\ncount = 3\nresolution = \"1920x1080\"\n";
    assert_eq!(ctl_registered_displays(three), 3);
    assert!(!ctl_displays_stale(three, 3));
    assert!(ctl_displays_stale(three, 2));

    assert_eq!(ctl_registered_displays("count = 4\ndisk = 'x'\n"), 1);
    assert_eq!(
        ctl_registered_displays("[other]\ncount = 4\n[display]\nresolution = \"16:9\"\n"),
        1
    );
}

/// A resume sets the expected resolution only when the registered one
/// differs and the display count is unchanged; a count change (a
/// topology change a suspended machine cannot take) and an unreadable
/// registration leave the resume untouched.
#[test]
fn a_resume_resolution_update_needs_a_difference_and_the_same_count() {
    use super::resume_resolution_update;

    assert_eq!(
        resume_resolution_update(Some("1920x1080"), "16:9", true).as_deref(),
        Some("16:9")
    );
    assert_eq!(
        resume_resolution_update(Some("16:9"), "1920x1080", true).as_deref(),
        Some("1920x1080")
    );
    assert_eq!(resume_resolution_update(Some("16:9"), "16:9", true), None);
    assert_eq!(
        resume_resolution_update(Some("16:9"), "1920x1080", false),
        None
    );
    assert_eq!(resume_resolution_update(None, "16:9", true), None);
}

/// The `--resolution` value in one planned argv.
fn resolution_value(argv: &[String]) -> &str {
    argv.windows(2)
        .find(|pair| pair[0].as_str() == "--resolution")
        .map(|pair| pair[1].as_str())
        .expect("--resolution present")
}

/// Locked planner variants: a shape only for a locked, supported
/// mode against a shape-capable tool; the plain size for a
/// pre-shape tool, Lavapipe, Safe Mode, and a shape past the step
/// bound.
#[test]
fn plan_registration_shapes_the_resolution_only_when_locked_and_supported() {
    let root = Path::new("C:/ReimsStudio");
    let plan = |config: &VmConfig, shape_supported: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported,
                displays_supported: true,
                disk_controller_supported: true,
                usb_supported: true,
                disk_cache_supported: true,
                disk_cache_set_supported: true,
                stream_supported: true,
            },
        )
        .expect("plan")
    };
    let locked = |graphics: GraphicsMode, width: u32, height: u32| {
        let mut config = planner_config(graphics);
        config.lock_aspect_ratio = true;
        config.resolution.width = width;
        config.resolution.height = height;
        config
    };

    assert_eq!(
        resolution_value(&plan(&locked(GraphicsMode::Reims, 1920, 1080), true)),
        "16:9"
    );
    assert_eq!(
        resolution_value(&plan(&locked(GraphicsMode::Reims, 1920, 1080), false)),
        "1920x1080"
    );
    assert_eq!(
        resolution_value(&plan(&locked(GraphicsMode::Lavapipe, 1920, 1080), true)),
        "1920x1080"
    );
    assert_eq!(
        resolution_value(&plan(&locked(GraphicsMode::SvgaSafe, 1920, 1080), true)),
        "1920x1080"
    );
    assert_eq!(
        resolution_value(&plan(&locked(GraphicsMode::Reims, 3440, 1440), true)),
        "3440x1440"
    );
    // Unlocked stays plain even on a shape-capable tool.
    assert_eq!(
        resolution_value(&plan(&planner_config(GraphicsMode::Reims), true)),
        "1920x1080"
    );
}

/// The legacy env is owed only to a pre-shape tool: locked and
/// supported, but not when the tool registers shapes itself, not
/// unlocked, and not on a mode without a lock.
#[test]
fn legacy_aspect_lock_env_is_only_for_pre_shape_tools() {
    use super::legacy_aspect_lock_env;

    let mut config = planner_config(GraphicsMode::Reims);
    config.lock_aspect_ratio = true;
    assert!(legacy_aspect_lock_env(&config, false));
    assert!(!legacy_aspect_lock_env(&config, true));

    let mut unlocked = config.clone();
    unlocked.lock_aspect_ratio = false;
    assert!(!legacy_aspect_lock_env(&unlocked, false));

    let mut safe = config.clone();
    safe.graphics = GraphicsMode::SvgaSafe;
    assert!(!legacy_aspect_lock_env(&safe, false));
}

/// The host-drop env goes out only when a capable engine meets an
/// opted-in VM: either half alone never sets it.
#[test]
fn host_drop_env_requires_capability_and_toggle() {
    use super::host_drop_env_enabled;

    assert!(host_drop_env_enabled(true, true));
    assert!(!host_drop_env_enabled(true, false));
    assert!(!host_drop_env_enabled(false, true));
    assert!(!host_drop_env_enabled(false, false));
}

#[test]
fn vm_launch_log_rotates_before_overwrite() {
    let directory = tempfile::tempdir().expect("temp dir");
    let log = directory.path().join("vm-launch.log");
    let marker = "ROTATED-VM-LAUNCH-MARKER\n";
    let max_bytes = usize::try_from(reims_core::log::MAX_LOG_BYTES)
        .expect("MAX_LOG_BYTES fits usize on the test host");
    let repeats = max_bytes / marker.len() + 1;
    let seeded = marker.repeat(repeats);
    assert!(
        seeded.len() >= max_bytes,
        "seeded log must reach the rotation bound"
    );
    std::fs::write(&log, &seeded).expect("seed vm-launch.log");

    super::write_vm_launch_log(&log, "fresh launch one\n");
    super::write_vm_launch_log(&log, "fresh launch two\n");

    let rotated = std::path::PathBuf::from(format!("{}.1", log.display()));
    let rotated_text = std::fs::read_to_string(&rotated).expect("rotated vm-launch.log.1");
    assert!(
        rotated_text.contains("ROTATED-VM-LAUNCH-MARKER"),
        "the .1 file must hold the seeded marker"
    );
    assert!(
        !rotated_text.contains("fresh launch"),
        "the .1 file must not hold the fresh text"
    );

    let current = std::fs::read_to_string(&log).expect("current vm-launch.log");
    assert_eq!(current, "fresh launch two\n");
    assert!(!current.contains("ROTATED-VM-LAUNCH-MARKER"));

    for entry in std::fs::read_dir(directory.path()).expect("log dir") {
        let entry = entry.expect("log dir entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "vm-launch.log" {
            continue;
        }
        let suffix = name
            .strip_prefix("vm-launch.log.")
            .unwrap_or_else(|| panic!("unexpected file in log dir: {name}"));
        let index: usize = suffix
            .parse()
            .unwrap_or_else(|_| panic!("unexpected rotated file: {name}"));
        assert!(
            (1..=reims_core::log::KEEP_ROTATED).contains(&index),
            "rotated file outside the retention window: {name}"
        );
    }
}

#[test]
fn delete_args_adds_keep_files_only_when_asked() {
    use super::delete_args;
    assert_eq!(delete_args("vm1", false), ["delete", "vm1", "-y"]);
    assert_eq!(
        delete_args("vm1", true),
        ["delete", "vm1", "--keep-files", "-y"]
    );
}

#[test]
fn delete_help_probe_reads_the_keep_files_flag() {
    use super::delete_help_supports_keep_files;
    assert!(delete_help_supports_keep_files(
        "Usage: delete [OPTIONS] <NAME>\n      --keep-files  Leave the VM's directory where it is\n"
    ));
    assert!(!delete_help_supports_keep_files(
        "Usage: delete [OPTIONS] <NAME>\n  -y, --yes  Do not ask\n"
    ));
    assert!(!delete_help_supports_keep_files(""));
}

/// The `stream` bit comes from a `qemu -netdev help` fixture: a real
/// help text listing the stream backend reads supported, one without
/// the backend (and the empty probe result) reads unsupported.
#[test]
fn stream_netdev_probe_reads_qemu_netdev_help() {
    use super::stream_netdev_supported;

    const WITH_STREAM: &str = "Available netdev backend types:\n\
         socket\nuser\ntap\nbridge\nvhost-user\nstream\nl2tpv3\n\
         vmnet-shared\nvmnet-host\n";
    const WITHOUT_STREAM: &str = "Available netdev backend types:\n\
         socket\nuser\ntap\nbridge\nvhost-user\nl2tpv3\n\
         vmnet-shared\nvmnet-host\n";
    assert!(stream_netdev_supported(WITH_STREAM));
    assert!(!stream_netdev_supported(WITHOUT_STREAM));
    assert!(!stream_netdev_supported(""));
}

/// Bridge/off registration: the create argv carries `--network false`
/// (the owned fragments ride the post-register `set`, never this argv),
/// forwards never ride outside NAT, and a QEMU without the stream
/// netdev refuses both modes — while NAT plans regardless.
#[test]
fn plan_registration_bridge_and_off_pass_network_false_and_refuse_without_stream() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};

    let root = Path::new("C:/ReimsStudio");
    let plan = |config: &VmConfig, stream_supported: bool| {
        plan_argv_at(
            root,
            config,
            "52:54:00:11:22:33",
            false,
            "",
            super::CreateFlagSupport {
                graphics_supported: true,
                forwards_supported: true,
                shape_supported: false,
                displays_supported: true,
                disk_controller_supported: true,
                usb_supported: true,
                disk_cache_supported: true,
                disk_cache_set_supported: true,
                stream_supported,
            },
        )
    };
    fn value_after<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
        argv.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    for mode in [NetworkMode::Bridge, NetworkMode::Off] {
        let mut config = planner_config(GraphicsMode::Reims);
        config.set_network_config(NetworkConfig {
            mode,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: Some(String::from("Ethernet")),
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });

        // With stream support: plans like NAT except `--network false`,
        // and no owned fragment sneaks into the create argv.
        let argv = plan(&config, true).expect("bridge/off plan with stream support");
        assert_eq!(value_after(&argv, "--network"), Some("false"), "{argv:?}");
        assert!(
            !argv.iter().any(|arg| arg.contains("reimsbridge0")),
            "owned fragments must not ride create: {argv:?}"
        );
        assert!(
            !argv.iter().any(|arg| arg.contains("reimstools-")),
            "owned fragments must not ride create: {argv:?}"
        );
        assert!(!argv.iter().any(|arg| arg == "--forward"), "{argv:?}");

        // Without stream support: refused before anything is built.
        let error = plan(&config, false).expect_err("bridge/off without stream netdev must refuse");
        assert!(
            matches!(&error, AppError::Ctl(text) if text.contains("engine QEMU lacks stream netdev")),
            "{error:?}"
        );
    }

    // NAT never needs the stream netdev.
    let nat = planner_config(GraphicsMode::Reims);
    let argv = plan(&nat, false).expect("NAT plans without stream support");
    assert_eq!(value_after(&argv, "--network"), Some("true"), "{argv:?}");
}

/// Owned-fragment merge/strip: merging strips the previous owned set
/// (including stale socket paths) before appending the current one, so
/// two merges equal one; NAT owns nothing and strips leftovers; the
/// foreign `-L` arg survives every pass.
#[test]
fn owned_fragments_merge_is_idempotent_and_strip_removes_leftovers() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};
    use std::path::PathBuf;

    let sockets = super::NetworkSockets {
        bridge: PathBuf::from("/tmp/vm/bridge.sock"),
        mgmt_out: PathBuf::from("/tmp/vm/mgmt-out.sock"),
        mgmt_in: PathBuf::from("/tmp/vm/mgmt-in.sock"),
        bridge_port: 8080,
    };
    let mut bridge = planner_config(GraphicsMode::Reims);
    bridge.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });

    let share = "-L \"C:/Reims Studio/engines/e/share/qemu\"";
    let once = super::merge_owned_fragments(share, &bridge, &sockets);
    assert!(once.contains("-L"), "{once}");
    // The main netdev shape is platform-split: Linux registers the
    // kernel TAP netdev, everywhere else the packetbridge stream.
    #[cfg(target_os = "linux")]
    {
        assert!(once.contains("-netdev tap,ifname="), "{once}");
        assert!(once.contains("id=reimsbridge0"), "{once}");
        assert!(!once.contains("stream,id=reimsbridge0"), "{once}");
    }
    #[cfg(not(target_os = "linux"))]
    assert!(once.contains("stream,id=reimsbridge0"), "{once}");
    assert!(once.contains("user,id=reimstools-net,ipv6=off"), "{once}");
    assert!(
        once.contains("guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd"),
        "{once}"
    );
    assert!(once.contains("mac=52:54:00:aa:bb:cc"), "{once}");
    assert!(
        !once.contains("filter-redirector"),
        "no redirector on the management netdev (every wiring starved SLIRP DHCP): {once}"
    );

    // Idempotent: merging the merged result changes nothing.
    let twice = super::merge_owned_fragments(&once, &bridge, &sockets);
    assert_eq!(twice, once);

    // A stale socket path from an older registration is replaced, not
    // kept alongside the current one.
    let stale = format!(
        "{share} -chardev socket,id=reimsbridge0-chardev,path=/old/bridge.sock \
         -netdev stream,id=reimsbridge0,chardev=reimsbridge0-chardev"
    );
    let merged = super::merge_owned_fragments(&stale, &bridge, &sockets);
    assert!(!merged.contains("/old/bridge.sock"), "{merged}");
    #[cfg(target_os = "linux")]
    {
        assert!(!merged.contains("bridge.sock"), "{merged}");
        assert_eq!(
            merged.matches("tap,ifname=").count(),
            1,
            "exactly one main netdev survives: {merged}"
        );
        assert_eq!(merged.matches("id=reimsbridge0").count(), 1, "{merged}");
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert!(merged.contains("/tmp/vm/bridge.sock"), "{merged}");
        assert_eq!(
            merged.matches("id=reimsbridge0,addr").count(),
            1,
            "exactly one main netdev survives: {merged}"
        );
    }

    // NAT owns nothing: merging strips every owned leftover and keeps
    // only the foreign args; stripping is itself idempotent.
    let nat = planner_config(GraphicsMode::Reims);
    let stripped = super::merge_owned_fragments(&once, &nat, &sockets);
    assert!(!stripped.contains("reimsbridge0"), "{stripped}");
    assert!(!stripped.contains("reimstools-"), "{stripped}");
    assert!(stripped.contains("-L"), "{stripped}");
    assert_eq!(super::strip_owned_fragments(&stripped), stripped);
    assert_eq!(super::owned_network_fragments(&nat, &sockets), "");
}

/// The Linux TAP shape of the owned fragments: a `tap` netdev under
/// the same owned id (so strip/stale detection recognizes it), no
/// bridge chardev, and the management pair unchanged. Pure over the
/// tap parameter, so it runs on every host.
#[test]
fn owned_fragments_tap_shape_keeps_the_owned_id() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};
    use std::path::PathBuf;

    let sockets = super::NetworkSockets {
        bridge: PathBuf::from("/tmp/vm/bridge.sock"),
        mgmt_out: PathBuf::from("/tmp/vm/mgmt-out.sock"),
        mgmt_in: PathBuf::from("/tmp/vm/mgmt-in.sock"),
        bridge_port: 8080,
    };
    let mut bridge = planner_config(GraphicsMode::Reims);
    bridge.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("eth0")),
        uplink_name: Some(String::from("eth0")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });

    let tap = super::owned_network_fragments_with_tap(&bridge, &sockets, Some("reims-maco-4c16"));
    assert!(
        tap.contains("-netdev tap,ifname=reims-maco-4c16,script=no,downscript=no,id=reimsbridge0"),
        "{tap}"
    );
    assert!(tap.contains("virtio-net-pci,netdev=reimsbridge0"), "{tap}");
    assert!(tap.contains("user,id=reimstools-net,ipv6=off"), "{tap}");
    assert!(!tap.contains("stream,id=reimsbridge0"), "{tap}");
    assert!(!tap.contains("bridge.sock"), "{tap}");

    // Strip recognizes and removes the TAP shape too (owned id), and a
    // stream registration replaced by the TAP shape leaves one main
    // netdev: the merge is the production entry point, exercised on
    // Linux through `owned_network_fragments` itself.
    assert!(!super::strip_owned_fragments(&tap).contains("reimsbridge0"));

    // Off mode ignores the tap parameter entirely.
    let mut off = bridge.clone();
    off.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    let off_fragments =
        super::owned_network_fragments_with_tap(&off, &sockets, Some("reims-maco-4c16"));
    assert!(
        !off_fragments.contains("reims-maco-4c16"),
        "{off_fragments}"
    );
    assert!(!off_fragments.contains("reimsbridge0"), "{off_fragments}");
}

/// The direct-TAP decision: bridge mode on a TAP uplink with a
/// resolvable alias renders the tap netdev; a physical uplink, a
/// missing/blank alias, or any non-bridge mode keeps the hub stream.
#[test]
fn tap_ifname_decision_renders_only_for_tap_bridge_uplinks() {
    use reims_core::contracts::NetworkMode;

    assert_eq!(
        super::tap_ifname_decision(
            NetworkMode::Bridge,
            true,
            Some(String::from("Local Area Connection"))
        ),
        Some(String::from("Local Area Connection"))
    );
    assert_eq!(
        super::tap_ifname_decision(NetworkMode::Bridge, false, Some(String::from("Ethernet"))),
        None,
        "physical uplinks keep the capture hub"
    );
    assert_eq!(
        super::tap_ifname_decision(NetworkMode::Bridge, true, None),
        None,
        "an unresolvable alias falls back to the hub, never a guessed ifname"
    );
    assert_eq!(
        super::tap_ifname_decision(NetworkMode::Bridge, true, Some(String::from("  "))),
        None
    );
    for mode in [NetworkMode::Nat, NetworkMode::Off] {
        assert_eq!(
            super::tap_ifname_decision(mode, true, Some(String::from("Local Area Connection"))),
            None,
            "{mode:?} never renders the main tap netdev"
        );
    }
}

/// Socket paths: a short VM dir keeps the sockets inside it; a dir
/// longer than the `sun_path` budget falls back to a hashed name in
/// the temp runtime dir, deterministically.
#[test]
fn network_socket_paths_stay_in_the_vm_dir_until_the_sun_path_limit() {
    let short = super::network_socket_paths(Path::new("/tmp/reims"), "vm1");
    assert_eq!(
        short.bridge,
        Path::new("/tmp/reims/reims-ctl/vms/vm1/bridge.sock")
    );
    assert_eq!(
        short.mgmt_out,
        Path::new("/tmp/reims/reims-ctl/vms/vm1/mgmt-out.sock")
    );
    assert_eq!(
        short.mgmt_in,
        Path::new("/tmp/reims/reims-ctl/vms/vm1/mgmt-in.sock")
    );

    let long_root_text = format!("/tmp/{}", "r".repeat(90));
    let long_root = Path::new(&long_root_text);
    let long = super::network_socket_paths(long_root, "vm1");
    for socket in [&long.bridge, &long.mgmt_out, &long.mgmt_in] {
        let text = socket.to_string_lossy();
        assert!(
            text.contains("reims-packetbridge"),
            "long paths fall back to the runtime dir: {text}"
        );
        assert!(text.ends_with(".sock"), "{text}");
    }
    // Deterministic: the same inputs name the same sockets.
    assert_eq!(long, super::network_socket_paths(long_root, "vm1"));
    // The three endpoints never collide.
    assert_ne!(long.bridge, long.mgmt_out);
    assert_ne!(long.mgmt_out, long.mgmt_in);
}

/// A VM with no pidfile is already stopped: force-stop succeeds without
/// spawning the tool (no real QEMU in unit tests).
#[test]
fn force_stop_on_a_stopped_vm_is_already_done() {
    let directory = tempfile::tempdir().expect("temp dir");
    let client = CtlClient::at(directory.path(), "win64-master-test");
    assert!(client.stop_force("vm1").is_ok());
    assert!(super::wait_qemu_dead(
        u32::MAX - 1,
        std::time::Duration::ZERO
    ));
}
