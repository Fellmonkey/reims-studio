use std::path::{Path, PathBuf};

use crate::proc::powershell_single_quoted;

use super::commands::{
    content_fingerprint, desktop_exec_token, linux_autostart_path, linux_desktop_content,
    validated_interface_name, windows_autostart_script, windows_shortcut_path,
};
use super::revert_scripts::{
    bridge_prepare_remove_script, hyperv_remove_command, hyperv_remove_command_for,
    kvm_group_remove_command, kvm_ignore_msrs_remove_script, linux_tap_remove_script,
    max_map_count_remove_script, min_ttl_remove_script, raw_disks_remove_script,
    tap_bridge_remove_command, udmabuf_list_limit_remove_script, udmabuf_remove_script,
    usb_udev_remove_script, whpx_remove_command,
};
use super::{
    BRIDGE_NAME, DISK_UDEV_FILE, DISK_UDEV_RULE, KVM_IGNORE_MSRS_FILE,
    KVM_IGNORE_MSRS_MODPROBE_FILE, MIN_TTL_FILE, MIN_TTL_TMPFILES_FILE, MutationSpec, SYSCTL_FILE,
    UDEV_FILE, UDEV_RULE, UDMABUF_LIST_LIMIT_FILE, UDMABUF_LIST_LIMIT_MODPROBE_FILE,
    UDMABUF_LOAD_FILE, validated_username,
};

#[test]
fn windows_shortcut_lives_in_the_per_user_startup_folder() {
    assert_eq!(
        windows_shortcut_path(Path::new(r"C:\Users\A\AppData\Roaming")),
        Path::new(r"C:\Users\A\AppData\Roaming")
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join("ReimsStudio.lnk")
    );
}

/// Spaces and apostrophes in paths must survive PowerShell single-quoting.
#[test]
fn windows_script_quotes_spaces_and_apostrophes() {
    let script = windows_autostart_script(
        Path::new(r"C:\Users\O'Brien\Reims Studio\reims-studio.exe"),
        Path::new(r"C:\Users\O'Brien\Reims Studio"),
        Path::new(
            r"C:\Users\O'Brien\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\ReimsStudio.lnk",
        ),
    );
    assert!(
        script.contains("TargetPath = 'C:\\Users\\O''Brien\\Reims Studio\\reims-studio.exe'"),
        "{script}"
    );
    assert!(
        script.contains("WorkingDirectory = 'C:\\Users\\O''Brien\\Reims Studio'"),
        "{script}"
    );
    assert!(script.contains("Arguments = '--background'"), "{script}");
    assert!(script.contains("WScript.Shell"), "{script}");
    assert_eq!(powershell_single_quoted("a'b"), "'a''b'");
    assert_eq!(powershell_single_quoted("plain"), "'plain'");
}

/// The desktop `Exec` token is always quoted with reserved characters escaped.
#[test]
fn desktop_exec_token_quotes_and_escapes() {
    assert_eq!(
        desktop_exec_token("/opt/reims-studio"),
        "\"/opt/reims-studio\""
    );
    assert_eq!(
        desktop_exec_token("/home/a b/$weird`tick/bin"),
        "\"/home/a b/\\$weird\\`tick/bin\""
    );
    assert_eq!(
        desktop_exec_token(r#"C:\quote"dir\app.exe"#),
        r#""C:\\quote\"dir\\app.exe""#
    );
    assert_eq!(desktop_exec_token("/a\nb"), "\"/a b\"");
}

#[test]
fn linux_desktop_content_uses_template_and_background() {
    let content = linux_desktop_content(Path::new("/home/a b/reims-studio"));
    assert!(content.starts_with("[Desktop Entry]\n"), "{content}");
    assert!(
        content.contains("Exec=\"/home/a b/reims-studio\" --background\n"),
        "{content}"
    );
    assert!(content.contains("Name=Reims Studio\n"), "{content}");
    assert!(content.contains("Terminal=false\n"), "{content}");
}

/// XDG wins when absolute; relative or missing XDG falls back to `~/.config`.
#[test]
fn linux_autostart_path_prefers_absolute_xdg() {
    let xdg = std::env::temp_dir().join("xdg-test");
    let home = std::env::temp_dir().join("home-u");
    assert_eq!(
        linux_autostart_path(Some(&xdg), Some(&home)),
        Some(xdg.join("autostart").join("reims-studio.desktop"))
    );
    assert_eq!(
        linux_autostart_path(None, Some(&home)),
        Some(
            home.join(".config")
                .join("autostart")
                .join("reims-studio.desktop")
        )
    );
    assert_eq!(
        linux_autostart_path(Some(Path::new("relative")), Some(&home)),
        Some(
            home.join(".config")
                .join("autostart")
                .join("reims-studio.desktop")
        )
    );
    assert_eq!(linux_autostart_path(None, None), None);
}

#[test]
fn linux_apply_commands_match_pinned_strings() {
    assert_eq!(UDEV_FILE, "/etc/udev/rules.d/70-reims-ctl-usb.rules");
    assert_eq!(
        UDEV_RULE,
        "SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{bDeviceClass}!=\"09\", GROUP=\"kvm\", MODE=\"0664\", TAG+=\"uaccess\""
    );
    assert_eq!(DISK_UDEV_FILE, "/etc/udev/rules.d/71-reims-ctl-disk.rules");
    assert_eq!(
        DISK_UDEV_RULE,
        "SUBSYSTEM==\"block\", KERNEL==\"sd*|hd*|nvme*|mmcblk*\", GROUP=\"disk\", MODE=\"0660\", TAG+=\"uaccess\""
    );

    assert_eq!(
        MutationSpec::Udmabuf.command_preview(),
        "modprobe udmabuf && printf 'udmabuf\\n' > /etc/modules-load.d/reims-studio.conf"
    );
    assert_eq!(UDMABUF_LOAD_FILE, "/etc/modules-load.d/reims-studio.conf");

    assert_eq!(
        MutationSpec::UdmabufListLimit { target: 32_768 }.command_preview(),
        "if [ -e /sys/module/udmabuf/parameters/list_limit ]; then printf 32768 > \
         /sys/module/udmabuf/parameters/list_limit; fi && printf 'options udmabuf \
         list_limit=32768\\n' > /etc/modprobe.d/reims-studio-udmabuf.conf"
    );
    assert_eq!(
        UDMABUF_LIST_LIMIT_FILE,
        "/sys/module/udmabuf/parameters/list_limit"
    );
    assert_eq!(
        UDMABUF_LIST_LIMIT_MODPROBE_FILE,
        "/etc/modprobe.d/reims-studio-udmabuf.conf"
    );

    assert_eq!(
        MutationSpec::KvmGroup {
            user: String::from("alice"),
        }
        .command_preview(),
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
         [ -n \"$invoking_user\" ] || invoking_user='alice'; \
         usermod -aG kvm \"$invoking_user\""
    );

    assert_eq!(
        MutationSpec::MaxMapCount { target: 1_048_576 }.command_preview(),
        "sysctl -w vm.max_map_count=1048576 && printf 'vm.max_map_count=1048576\\n' \
         > /etc/sysctl.d/99-reims-studio.conf"
    );
    assert_eq!(SYSCTL_FILE, "/etc/sysctl.d/99-reims-studio.conf");

    assert_eq!(
        MutationSpec::MinTtl.command_preview(),
        "printf 0 > /sys/kernel/mm/lru_gen/min_ttl_ms && \
         printf 'w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0\\n' \
         > /etc/tmpfiles.d/reims-studio-min-ttl.conf"
    );
    assert_eq!(MIN_TTL_FILE, "/sys/kernel/mm/lru_gen/min_ttl_ms");
    assert_eq!(
        MIN_TTL_TMPFILES_FILE,
        "/etc/tmpfiles.d/reims-studio-min-ttl.conf"
    );

    assert_eq!(
        MutationSpec::KvmIgnoreMsrs.command_preview(),
        "printf Y > /sys/module/kvm/parameters/ignore_msrs && \
         printf 'options kvm ignore_msrs=Y\\n' \
         > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
    );
    assert_eq!(
        KVM_IGNORE_MSRS_FILE,
        "/sys/module/kvm/parameters/ignore_msrs"
    );
    assert_eq!(
        KVM_IGNORE_MSRS_MODPROBE_FILE,
        "/etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
    );

    assert_eq!(
        MutationSpec::UsbUdev.command_preview(),
        format!(
            "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
        )
    );

    assert_eq!(
        MutationSpec::RawDisks {
            user: String::from("alice"),
        }
        .command_preview(),
        format!(
            "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
             [ -n \"$invoking_user\" ] || invoking_user='alice'; \
             usermod -aG disk \"$invoking_user\" && \
             printf '# reims-studio: raw disks for VMs\\n%s\\n' '{DISK_UDEV_RULE}' \
             > {DISK_UDEV_FILE} && udevadm control --reload && \
             udevadm trigger --subsystem-match=block"
        )
    );

    assert_eq!(
        MutationSpec::BridgePrepare.command_preview(),
        "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
         ip link set reimsbr0 up"
    );
    assert_eq!(BRIDGE_NAME, "reimsbr0");
}

#[test]
fn windows_apply_commands_match_pinned_fragments() {
    let whpx_inner = "try { Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart -ErrorAction Stop | Out-Null; exit 0 } catch { exit 1 }";
    assert_eq!(
        MutationSpec::Whpx.command_preview(),
        format!(
            "try {{ $p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList '-NoProfile','-Command',{}; if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode }} catch {{ exit 1 }}",
            powershell_single_quoted(whpx_inner)
        )
    );
    let wrapper = MutationSpec::Whpx.command_preview();
    assert!(wrapper.contains("exit $p.ExitCode"), "{wrapper}");
    assert!(wrapper.contains("catch { exit 1 }"), "{wrapper}");

    let hyperv = MutationSpec::HypervHypervisor.command_preview();
    let platform =
        "dism.exe /online /enable-feature /featurename:HypervisorPlatform /all /norestart";
    let hypervisor = "dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart";
    let platform_at = hyperv.find(platform).expect("HypervisorPlatform DISM line");
    let hypervisor_at = hyperv.find(hypervisor).expect("HyperV DISM line");
    assert!(platform_at < hypervisor_at, "{hyperv}");
    assert!(
        hyperv.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "{hyperv}"
    );

    let guid = "{12345678-9ABC-DEF0-1122-334455667788}";
    let bridge = MutationSpec::TapBridge {
        tap_guid: String::from(guid),
    }
    .command_preview();
    assert!(bridge.contains("netsh bridge create"), "{bridge}");
    assert!(bridge.contains("netsh bridge add"), "{bridge}");
    assert!(bridge.contains("netsh bridge show adapter"), "{bridge}");
    assert!(bridge.contains(guid), "{bridge}");
    assert!(
        bridge.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "{bridge}"
    );

    let tap = MutationSpec::TapWindows {
        driver_dir: PathBuf::from("/portable/cache/tap0901"),
        launcher_exe: PathBuf::from("/portable/reims-studio.exe"),
    }
    .command_preview();
    assert!(
        tap.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "{tap}"
    );
    let inner = elevated_inner(&tap);
    assert!(inner.contains("$d = '/portable/cache/tap0901';"), "{inner}");
    assert!(
        inner.contains("pnputil.exe /add-driver \"$d\\oemvista.inf\" /install"),
        "{inner}"
    );
    assert!(
        inner.contains("& '/portable/reims-studio.exe' --tap-create \"$d\\oemvista.inf\";"),
        "{inner}"
    );
    assert!(inner.contains("*TAP-Windows*"), "{inner}");
    assert!(inner.contains("netsh bridge create"), "{inner}");

    let quoted = MutationSpec::TapWindows {
        driver_dir: PathBuf::from("/portable/$(calc) 'quoted'/cache"),
        launcher_exe: PathBuf::from("/portable/$(calc) 'quoted'/reims-studio.exe"),
    }
    .command_preview();
    assert!(
        !quoted.contains("$d = \""),
        "path must never be expandable: {quoted}"
    );
    let inner = elevated_inner(&quoted);
    assert!(
        inner.contains("$d = '/portable/$(calc) ''quoted''/cache';"),
        "{inner}"
    );
    assert!(
        inner.contains("& '/portable/$(calc) ''quoted''/reims-studio.exe' --tap-create"),
        "{inner}"
    );
}

fn elevated_inner(command: &str) -> String {
    let rest = command
        .split_once("'-Command',")
        .expect("elevated runner passes -Command")
        .1
        .strip_suffix("; if ($null -eq $p) { exit 1 }; exit $p.ExitCode } catch { exit 1 }")
        .expect("elevated runner propagates the child exit code");
    assert!(rest.starts_with('\'') && rest.ends_with('\''), "{rest}");
    rest[1..rest.len() - 1].replace("''", "'")
}

#[test]
fn elevated_powershell_propagates_the_child_exit_code() {
    for command in [
        MutationSpec::Whpx.command_preview(),
        MutationSpec::HypervHypervisor.command_preview(),
        MutationSpec::TapBridge {
            tap_guid: String::from("{12345678-9ABC-DEF0-1122-334455667788}"),
        }
        .command_preview(),
    ] {
        assert!(
            command.contains(
                "$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList '-NoProfile','-Command',"
            ),
            "{command}"
        );
        assert!(
            command.contains("if ($null -eq $p) { exit 1 }; exit $p.ExitCode } catch { exit 1 }"),
            "{command}"
        );
        assert!(!command.ends_with("| Out-Null"), "{command}");
    }
}

#[test]
fn linux_tap_plan_renders_commands_in_order() {
    let full = MutationSpec::LinuxTap {
        vm: String::from("tahoe"),
        tap: String::from("tap-tahoe"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::from("alice"),
        create_tap: true,
        attach_uplink: true,
        bridge_up: true,
        attach_tap: true,
        tap_up: true,
    };
    let steps = full.apply_steps();
    assert_eq!(
        steps,
        vec![
            String::from("ip tuntap add dev tap-tahoe mode tap user alice"),
            String::from("ip link set eth0 master reimsbr0"),
            String::from("ip link set reimsbr0 up"),
            String::from("ip link set tap-tahoe master reimsbr0"),
            String::from("ip link set tap-tahoe up"),
        ]
    );
    assert_eq!(full.command_preview(), steps.join(" && "));
    assert!(full.records_ownership());

    let warm = MutationSpec::LinuxTap {
        vm: String::from("tahoe"),
        tap: String::from("tap-tahoe"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::new(),
        create_tap: false,
        attach_uplink: false,
        bridge_up: false,
        attach_tap: true,
        tap_up: false,
    };
    assert_eq!(
        warm.apply_steps(),
        vec![String::from("ip link set tap-tahoe master reimsbr0")]
    );
    assert!(!warm.records_ownership());
    assert_eq!(warm.validate(), Ok(()));

    let noop = MutationSpec::LinuxTap {
        vm: String::from("tahoe"),
        tap: String::from("tap-tahoe"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::new(),
        create_tap: false,
        attach_uplink: false,
        bridge_up: false,
        attach_tap: false,
        tap_up: false,
    };
    assert!(noop.apply_steps().is_empty());
    assert_eq!(noop.command_preview(), "");
    assert_eq!(noop.validate(), Ok(()));
}

#[test]
fn validated_username_matches_login_rules() {
    assert_eq!(
        validated_username(Some("alice")),
        Some(String::from("alice"))
    );
    assert_eq!(
        validated_username(Some("bob_2-x")),
        Some(String::from("bob_2-x"))
    );
    for raw in [
        "",
        "-alice",
        "Alice",
        "a b",
        "a'b",
        "a\"b",
        "a;b",
        "a$(id)",
        "a/b",
        "alice\nroot",
    ] {
        assert_eq!(validated_username(Some(raw)), None, "{raw:?}");
    }
    assert_eq!(validated_username(None), None);
}

#[test]
fn interface_name_validation_rejects_unsafe_names() {
    for valid in ["eth0", "reimsbr0", "tap.tahoe-1_x"] {
        assert!(validated_interface_name(valid), "{valid}");
    }
    assert!(validated_interface_name("abcdefghijklmno"));
    for invalid in [
        "",
        "-eth0",
        ".",
        "..",
        "a b",
        "a/b",
        "eth0;rm",
        "abcdefghijklmnop",
    ] {
        assert!(!validated_interface_name(invalid), "{invalid:?}");
    }
}

#[test]
fn spec_validation_and_identifiers() {
    assert_eq!(MutationSpec::Udmabuf.id(), "udmabuf");
    assert_eq!(MutationSpec::Udmabuf.kind(), "udmabuf");
    assert_eq!(
        MutationSpec::UdmabufListLimit { target: 32_768 }.id(),
        "udmabuf.list_limit"
    );
    assert_eq!(
        MutationSpec::UdmabufListLimit { target: 32_768 }.kind(),
        "udmabuf.list_limit"
    );
    assert_eq!(
        MutationSpec::KvmGroup {
            user: String::from("alice")
        }
        .id(),
        "kvm:alice"
    );
    assert_eq!(
        MutationSpec::MaxMapCount { target: 7 }.id(),
        "vm.max_map_count"
    );
    assert_eq!(MutationSpec::MinTtl.id(), "lru_gen min_ttl_ms");
    assert_eq!(MutationSpec::KvmIgnoreMsrs.id(), "kvm_ignore_msrs");
    assert_eq!(MutationSpec::UsbUdev.id(), "usb");
    assert_eq!(
        MutationSpec::RawDisks {
            user: String::from("alice")
        }
        .id(),
        "raw-disks:alice"
    );
    assert_eq!(MutationSpec::BridgePrepare.id(), "bridge-prepare");
    assert_eq!(
        MutationSpec::TapBridge {
            tap_guid: String::from("{g}")
        }
        .id(),
        "tap-bridge:{g}"
    );
    assert_eq!(MutationSpec::HypervHypervisor.id(), "hyperv_hypervisor");
    assert_eq!(MutationSpec::Whpx.id(), "whpx");
    assert_eq!(
        MutationSpec::TapWindows {
            driver_dir: PathBuf::from("/d"),
            launcher_exe: PathBuf::from("/l"),
        }
        .id(),
        "tap-windows"
    );
    assert_eq!(
        MutationSpec::Autostart {
            exe: PathBuf::from("/a/exe"),
            workdir: PathBuf::from("/a"),
        }
        .id(),
        "autostart"
    );
    assert_eq!(
        MutationSpec::LinuxTap {
            vm: String::from("tahoe"),
            tap: String::from("tap0"),
            bridge: String::from("reimsbr0"),
            uplink: String::from("eth0"),
            user: String::from("alice"),
            create_tap: true,
            attach_uplink: false,
            bridge_up: false,
            attach_tap: false,
            tap_up: false,
        }
        .id(),
        "linux-tap:tahoe"
    );

    assert!(
        MutationSpec::Autostart {
            exe: PathBuf::from("relative/exe"),
            workdir: PathBuf::from("."),
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::TapWindows {
            driver_dir: PathBuf::new(),
            launcher_exe: PathBuf::from("/l"),
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::TapWindows {
            driver_dir: PathBuf::from("/d"),
            launcher_exe: PathBuf::new(),
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::TapBridge {
            tap_guid: String::new()
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::KvmGroup {
            user: String::from("a'b")
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::RawDisks {
            user: String::from("-alice")
        }
        .validate()
        .is_err()
    );
    assert!(MutationSpec::MaxMapCount { target: 0 }.validate().is_err());
    assert!(
        MutationSpec::UdmabufListLimit { target: 0 }
            .validate()
            .is_err()
    );
    assert!(
        MutationSpec::LinuxTap {
            vm: String::from(" "),
            tap: String::from("tap0"),
            bridge: String::from("reimsbr0"),
            uplink: String::from("eth0"),
            user: String::from("alice"),
            create_tap: true,
            attach_uplink: false,
            bridge_up: false,
            attach_tap: false,
            tap_up: false,
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::LinuxTap {
            vm: String::from("tahoe"),
            tap: String::from("-bad"),
            bridge: String::from("reimsbr0"),
            uplink: String::from("eth0"),
            user: String::from("alice"),
            create_tap: true,
            attach_uplink: false,
            bridge_up: false,
            attach_tap: false,
            tap_up: false,
        }
        .validate()
        .is_err()
    );
    assert!(
        MutationSpec::LinuxTap {
            vm: String::from("tahoe"),
            tap: String::from("tap0"),
            bridge: String::from("reimsbr0"),
            uplink: String::from("eth0"),
            user: String::from("bad user"),
            create_tap: true,
            attach_uplink: false,
            bridge_up: false,
            attach_tap: false,
            tap_up: false,
        }
        .validate()
        .is_err()
    );
}

#[test]
fn content_fingerprint_is_deterministic_and_sensitive() {
    assert_eq!(content_fingerprint(b""), "6c62272e07bb014262b821756295c58d");
    assert_eq!(content_fingerprint(b"abc"), content_fingerprint(b"abc"));
    assert_ne!(content_fingerprint(b"abc"), content_fingerprint(b"abd"));
    assert_eq!(content_fingerprint(b"abc").len(), 32);
}

#[test]
fn hyperv_cleanup_disables_only_features_the_apply_enabled() {
    let both_enabled = "HypervisorPlatform=1;Microsoft-Hyper-V-Hypervisor=1";
    assert_eq!(hyperv_remove_command_for(Some(both_enabled)), None);

    let platform_enabled = "HypervisorPlatform=1;Microsoft-Hyper-V-Hypervisor=2";
    let scoped = hyperv_remove_command_for(Some(platform_enabled))
        .expect("the disabled hypervisor feature is still removed");
    let inner = elevated_inner(&scoped);
    assert!(
        inner.contains("foreach ($n in 'Microsoft-Hyper-V-Hypervisor')"),
        "already-enabled HypervisorPlatform stays untouched: {inner}"
    );
    assert!(!inner.contains("'HypervisorPlatform',"), "{inner}");

    let hypervisor_enabled = "HypervisorPlatform=2;Microsoft-Hyper-V-Hypervisor=1";
    let scoped = hyperv_remove_command_for(Some(hypervisor_enabled))
        .expect("the disabled platform feature is still removed");
    let inner = elevated_inner(&scoped);
    assert!(
        inner.contains("foreach ($n in 'HypervisorPlatform')"),
        "already-enabled Hyper-V Hypervisor stays untouched: {inner}"
    );
    assert!(!inner.contains("Microsoft-Hyper-V-Hypervisor"), "{inner}");

    assert_eq!(
        hyperv_remove_command_for(None).as_deref(),
        Some(hyperv_remove_command().as_str()),
        "no captured previous state falls back to the legacy command"
    );
}

#[test]
fn tap_windows_removal_documents_kept_driver_packages() {
    let steps = MutationSpec::TapWindows {
        driver_dir: PathBuf::from("/d"),
        launcher_exe: PathBuf::from("/l"),
    }
    .remove_steps();
    let text = steps.join(" ");
    assert!(text.contains("DriverStore"), "{text}");
    assert!(text.contains("adapter"), "{text}");
}

#[test]
fn revert_scripts_are_idempotent_and_scoped() {
    let whpx = whpx_remove_command();
    assert!(
        whpx.contains("Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform"),
        "{whpx}"
    );
    assert!(whpx.contains("Disable-WindowsOptionalFeature"), "{whpx}");
    assert!(whpx.contains("exit 0"), "{whpx}");

    let hyperv = hyperv_remove_command();
    assert!(hyperv.contains("HypervisorPlatform"), "{hyperv}");
    assert!(hyperv.contains("Microsoft-Hyper-V-Hypervisor"), "{hyperv}");
    assert!(
        hyperv.contains("Disable-WindowsOptionalFeature"),
        "{hyperv}"
    );

    let targeted_outer = super::revert_scripts::tap_windows_target_remove_command(
        "{12345678-9ABC-DEF0-1122-334455667788}",
    );
    let targeted = elevated_inner(&targeted_outer);
    assert!(
        targeted.contains("$_.InterfaceGuid -eq $guid"),
        "targeted removal matches only the recorded adapter: {targeted}"
    );
    assert!(
        targeted.contains("{12345678-9ABC-DEF0-1122-334455667788}"),
        "{targeted}"
    );
    assert!(
        targeted.contains("netsh bridge remove"),
        "bridge membership is detached: {targeted}"
    );
    assert!(!targeted.contains("pnputil"), "{targeted}");

    let bridge = tap_bridge_remove_command("{guid}");
    assert!(bridge.contains("Test-Bridged"), "{bridge}");
    assert!(bridge.contains("netsh bridge show adapter"), "{bridge}");
    assert!(bridge.contains("netsh bridge remove"), "{bridge}");
    assert!(
        bridge.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
        "{bridge}"
    );

    assert_eq!(
        udmabuf_remove_script(),
        "rm -f /etc/modules-load.d/reims-studio.conf && { modprobe -r udmabuf 2>/dev/null || true; }"
    );
    assert_eq!(
        udmabuf_list_limit_remove_script(Some("64")),
        "rm -f /etc/modprobe.d/reims-studio-udmabuf.conf && { printf 64 > /sys/module/udmabuf/parameters/list_limit 2>/dev/null || true; }"
    );
    assert_eq!(
        udmabuf_list_limit_remove_script(None),
        "rm -f /etc/modprobe.d/reims-studio-udmabuf.conf"
    );
    assert_eq!(
        udmabuf_list_limit_remove_script(Some("bogus")),
        "rm -f /etc/modprobe.d/reims-studio-udmabuf.conf"
    );
    assert_eq!(
        kvm_group_remove_command("alice"),
        "if getent group kvm 2>/dev/null | cut -d: -f4 | tr ',' '\\n' | grep -qx 'alice'; then gpasswd -d 'alice' kvm; fi"
    );
    assert_eq!(
        bridge_prepare_remove_script(),
        "if ip link show dev reimsbr0 >/dev/null 2>&1; then ip link del dev reimsbr0; fi"
    );
    let maxmap = max_map_count_remove_script(Some("4096"));
    assert!(
        maxmap.contains("rm -f /etc/sysctl.d/99-reims-studio.conf"),
        "{maxmap}"
    );
    assert!(
        maxmap.contains("sysctl -w vm.max_map_count='4096'"),
        "{maxmap}"
    );
    let bogus = max_map_count_remove_script(Some("bogus"));
    assert!(
        bogus.contains("rm -f /etc/sysctl.d/99-reims-studio.conf"),
        "{bogus}"
    );
    assert!(!bogus.contains("sysctl -w"), "{bogus}");
    assert!(!bogus.contains("bogus"), "{bogus}");
    let min_ttl = min_ttl_remove_script(Some("100"));
    assert!(
        min_ttl.contains("printf 100 > /sys/kernel/mm/lru_gen/min_ttl_ms 2>/dev/null || true"),
        "{min_ttl}"
    );
    assert!(
        min_ttl.contains("rm -f") && min_ttl.contains("&& {"),
        "{min_ttl}"
    );
    assert!(!min_ttl_remove_script(None).contains("printf"));
    let ignore = kvm_ignore_msrs_remove_script();
    assert!(
        ignore.contains("rm -f /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"),
        "{ignore}"
    );
    assert!(
        ignore.contains("printf N > /sys/module/kvm/parameters/ignore_msrs"),
        "{ignore}"
    );
    let usb = usb_udev_remove_script();
    assert!(
        usb.contains("if [ -e /etc/udev/rules.d/70-reims-ctl-usb.rules ]; then rm -f /etc/udev/rules.d/70-reims-ctl-usb.rules"),
        "{usb}"
    );
    assert!(
        usb.contains("udevadm trigger --subsystem-match=usb"),
        "{usb}"
    );
    let raw_member = raw_disks_remove_script("alice", Some("member"));
    assert!(!raw_member.contains("gpasswd"), "{raw_member}");
    let raw_absent = raw_disks_remove_script("alice", Some("absent"));
    assert!(raw_absent.contains("getent group disk"), "{raw_absent}");
    assert!(
        raw_absent.contains("gpasswd -d 'alice' disk"),
        "{raw_absent}"
    );
    assert!(
        !raw_absent.contains("|| true"),
        "group removal failure is not masked: {raw_absent}"
    );
    assert_eq!(
        linux_tap_remove_script("tap0", "eth0", true, false, false),
        "if ip link show dev tap0 >/dev/null 2>&1; then ip link del dev tap0; fi"
    );
    let cleanup = linux_tap_remove_script("tap0", "eth0", true, true, true);
    assert!(
        cleanup
            .contains("if [ -e /sys/class/net/eth0/master ]; then ip link set eth0 nomaster; fi"),
        "{cleanup}"
    );
    assert!(!linux_tap_remove_script("tap0", "eth0", true, true, false).contains("nomaster"));
    assert_eq!(
        linux_tap_remove_script("tap0", "eth0", false, true, true),
        "if [ -e /sys/class/net/eth0/master ]; then ip link set eth0 nomaster; fi"
    );
}

#[test]
fn linux_revert_scripts_propagate_failures_and_are_idempotent() {
    for script in [
        udmabuf_remove_script(),
        kvm_group_remove_command("alice"),
        max_map_count_remove_script(Some("4096")),
        max_map_count_remove_script(None),
        min_ttl_remove_script(Some("100")),
        min_ttl_remove_script(None),
        kvm_ignore_msrs_remove_script(),
        udmabuf_list_limit_remove_script(Some("64")),
        udmabuf_list_limit_remove_script(None),
        usb_udev_remove_script(),
        raw_disks_remove_script("alice", Some("absent")),
        raw_disks_remove_script("alice", Some("member")),
        bridge_prepare_remove_script(),
        linux_tap_remove_script("tap0", "eth0", true, true, true),
    ] {
        assert!(
            script.contains("if [ -e ")
                || script.contains("if ip link show ")
                || script.contains("if getent group ")
                || script.contains("rm -f "),
            "idempotent guard or explicit removal missing: {script}"
        );
    }
    let bridge = bridge_prepare_remove_script();
    assert!(
        !bridge.contains("|| true"),
        "bridge deletion failures must propagate: {bridge}"
    );
    let tap = linux_tap_remove_script("tap0", "eth0", true, true, true);
    assert!(!tap.contains("|| true"), "{tap}");
    assert!(
        tap.contains("if ip link show dev tap0"),
        "absent TAP is idempotent: {tap}"
    );
    let raw = raw_disks_remove_script("alice", Some("absent"));
    assert!(
        raw.contains("|| exit 1"),
        "udev reload failure must fail cleanup: {raw}"
    );
    assert!(
        !raw.contains("gpasswd -d 'alice' disk 2>/dev/null || true"),
        "group removal failure must propagate: {raw}"
    );
}

#[test]
fn linux_tap_removal_describes_cleanup_uplink_detach() {
    let steps = MutationSpec::LinuxTap {
        vm: String::from("tahoe"),
        tap: String::from("tap0"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::from("alice"),
        create_tap: true,
        attach_uplink: true,
        bridge_up: true,
        attach_tap: true,
        tap_up: true,
    }
    .remove_steps();
    let text = steps.join(" ");
    assert!(text.contains("tap0"), "{text}");
    assert!(text.contains("eth0") && text.contains("nomaster"), "{text}");
}
