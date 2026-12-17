use super::{
    GUEST_AGENT_BIN, GuestForward, VmConfig, VmForm, guest_dns_apply_script,
    guest_dns_disable_script, guest_dns_plist, guest_install_script, prepare_guest_agent,
    preset_forwards, render_guest_plist, shell_quote, vm_config, xml_escape,
};
use reims_core::prelude::{KeymapConfig, NetworkMode};

#[test]
fn guest_scripts_use_the_qemu_default_gateway() {
    // The install script and plist are pure renderings (token/port in,
    // text out), so their shapes stay pinned even in dev builds whose
    // embedded guest binaries are empty placeholders; prepare_guest_agent
    // itself refuses those builds (see the embed test below).
    let install = guest_install_script("token-123", 8080, NetworkMode::Nat);
    let plist = render_guest_plist("token-123", 8080, 1_048_576, NetworkMode::Nat);
    // Guest shells choke on CR: a Windows checkout must not leak CRLF through.
    assert!(!install.contains('\r'));
    assert!(!plist.contains('\r'));
    assert!(install.contains("http://10.0.2.2:8080"));
    assert!(plist.contains("<string>10.0.2.2</string>"));
    assert!(
        !plist.contains("REIMS_CLIPBOARD_MAX_BYTES"),
        "the default text cap keeps the historical plist byte-identical"
    );
    assert!(!install.contains("10.222.0.2"));
    assert!(!plist.contains("REPLACE_WITH_SLIRP_GATEWAY"));
    assert!(!plist.contains("REPLACE_WITH_GENERATED_TOKEN"));
    // The plist runs the embedded binary directly; the guest install
    // rewrites the placeholder path to the absolute guest path via sed.
    assert!(plist.contains("<string>/usr/local/bin/guest-agent</string>"));
    assert!(plist.contains("<string>--agent</string>"));
    // Atomic install: the three binaries and the plist download onto .tmp
    // siblings, the agent is smoke-checked, and only then does anything
    // move into place and the LaunchAgent reload.
    assert!(install.contains("-o \"$HOME/.local/share/reims/guest-agent.tmp\""));
    assert!(install.contains("-o \"$HOME/.local/share/reims/wingeom.tmp\""));
    assert!(install.contains("-o \"$HOME/.local/share/reims/overlayd.tmp\""));
    assert!(install.contains("-o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\""));
    assert!(install.contains("\"$HOME/.local/share/reims/guest-agent.tmp\" --version"));
    assert!(install.contains(
        "mv \"$HOME/.local/share/reims/guest-agent.tmp\" \"$HOME/.local/share/reims/guest-agent\""
    ));
    assert!(install.contains(
        "mv \"$HOME/.local/share/reims/wingeom.tmp\" \"$HOME/.local/share/reims/wingeom\""
    ));
    assert!(install.contains(
        "mv \"$HOME/.local/share/reims/overlayd.tmp\" \"$HOME/.local/share/reims/overlayd\""
    ));
    assert!(install.contains(
        "mv \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\""
    ));
    assert!(install.contains("sed -i '' \"s|/usr/local/bin/guest-agent|$agent_bin_escaped|\""));
    // The sed rewrite is guarded on both sides: sed exits 0 when the
    // placeholder is absent, so without the pre/post grep checks a
    // plist missing the placeholder would silently load a LaunchAgent
    // pointing at a nonexistent path.
    assert!(install.contains(
        "if ! grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then"
    ));
    assert!(install.contains(
        "echo \"error: downloaded plist is missing the /usr/local/bin/guest-agent placeholder; installation aborted\" >&2"
    ));
    assert!(install.contains(
        "if grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then"
    ));
    assert!(install.contains(
        "echo \"error: failed to rewrite the /usr/local/bin/guest-agent placeholder in the plist; installation aborted\" >&2"
    ));
    // The smoke gates the reload: `--version` runs before the old job is
    // unloaded, and the unload precedes the load; the sed guards sit
    // between the smoke check and the load.
    let smoke = install.find("--version").expect("smoke");
    let unload = install.find("launchctl unload").expect("unload");
    let sed_guard = install
        .find("failed to rewrite the /usr/local/bin/guest-agent placeholder")
        .expect("sed post-check");
    let load = install.find("launchctl load").expect("load");
    assert!(smoke < unload && unload < sed_guard && sed_guard < load);
    // Stale shell-era artifacts are removed by the install (the rm lines
    // sit between unload and load), and there is no swiftc fallback left.
    assert!(install.contains("rm -f \"$HOME/.local/bin/reims-clip-agent.sh\""));
    assert!(install.contains("\"$HOME/.local/share/reims/sync.lock\""));
    assert!(install.contains("\"$HOME/.local/share/reims/mount.lock\""));
    assert!(!install.contains("swiftc"));
    assert!(install.contains("--connect-timeout 5 --max-time 30 --retry 2 --retry-delay 1"));
    assert!(!install.contains("-o /usr/local/bin"));
    // O4: install seeds overlay.conf defaults, create-if-absent only.
    assert!(install.contains("[ -f \"$HOME/.local/share/reims/overlay.conf\" ] || printf 'position=top-right\\nautohide_secs=6\\nclickthrough=0\\nshow_on_start=1\\n' > \"$HOME/.local/share/reims/overlay.conf\""));
}

/// The guest reaches the launcher's bridge at the address the running
/// network shape actually provides: the main SLIRP gateway under NAT,
/// the management NIC's host alias in bridge/off mode (where the main
/// SLIRP NIC does not exist). Every guest artefact carries the same
/// address, so a bootstrap typed in the guest never points at a subnet
/// that is not there.
#[test]
fn guest_artefacts_use_the_mode_specific_bridge_host() {
    for (mode, host) in [
        (NetworkMode::Nat, "10.0.2.2"),
        (NetworkMode::Bridge, "10.222.0.2"),
        (NetworkMode::Off, "10.222.0.2"),
    ] {
        let install = guest_install_script("token-123", 8080, mode);
        let plist = render_guest_plist("token-123", 8080, 1_048_576, mode);
        let apply = guest_dns_apply_script("token-123", 8080, mode);
        let dns_plist = guest_dns_plist(mode);
        assert!(
            install.contains(&format!("http://{host}:8080")),
            "{mode:?} install.sh:\n{install}"
        );
        assert!(
            plist.contains(&format!("<string>{host}</string>")),
            "{mode:?} plist:\n{plist}"
        );
        assert!(
            apply.contains(&format!("http://{host}:8080")),
            "{mode:?} apply-dns.sh:\n{apply}"
        );
        assert!(
            apply.contains(&format!("host={host}")),
            "{mode:?} apply-dns.sh conf line:\n{apply}"
        );
        assert!(
            dns_plist.contains(&format!("<string>{host}</string>")),
            "{mode:?} dns plist:\n{dns_plist}"
        );
    }
}

/// A hostile bridge token (shell + XML metacharacters) must reach
/// install.sh only single-quoted and the plist only XML-escaped — never
/// bare, where it would break the script or the plist structure.
#[test]
fn guest_agent_escapes_a_hostile_token() {
    let hostile = "tok'en<&>|\\$`x`";
    let install = guest_install_script(hostile, 8080, NetworkMode::Nat);
    let plist = render_guest_plist(hostile, 8080, 1_048_576, NetworkMode::Nat);
    let quoted = shell_quote(hostile);
    assert!(
        install.contains(&format!("token={quoted}")),
        "install.sh must carry the single-quoted token:\n{install}"
    );
    assert!(
        !install.contains(&format!("token={hostile}")),
        "the bare hostile token must not appear in install.sh"
    );
    let escaped = xml_escape(hostile);
    assert!(
        plist.contains(&escaped),
        "plist must carry the XML-escaped token:\n{plist}"
    );
    assert!(
        !plist.contains(hostile),
        "the bare hostile token must not appear in the plist"
    );

    // The DNS apply script carries the token only single-quoted,
    // like install.sh (it lands in the mode-0600 conf file).
    let apply = guest_dns_apply_script(hostile, 8080, NetworkMode::Nat);
    assert!(
        apply.contains(&format!("token={quoted}")),
        "apply-dns.sh must carry the single-quoted token:\n{apply}"
    );
    assert!(
        !apply.contains(&format!("token={hostile}")),
        "the bare hostile token must not appear in apply-dns.sh"
    );
}

/// The DNS guest scripts render in the only safe order: sudo and
/// the port-53 check first, daemon bootstrap and the `dig`
/// self-test next, and the guest DNS switch (one-time snapshot,
/// then `setdnsservers 127.0.0.1`) strictly after the self-test
/// passed — a failure before the switch leaves guest DNS
/// untouched. The plist carries no token at all.
#[test]
fn guest_dns_scripts_render_in_the_safe_order() {
    let apply = guest_dns_apply_script("token-123", 8091, NetworkMode::Nat);
    let position = |needle: &str| {
        apply
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing from apply-dns.sh:\n{apply}"))
    };
    assert!(apply.starts_with("#!/bin/sh"), "{apply}");
    assert!(apply.contains("http://10.0.2.2:8091"), "{apply}");
    assert!(
        position("sudo -v") < position("lsof -nP -i :53"),
        "sudo first, then the port check"
    );
    assert!(
        position("lsof -nP -i :53") < position("launchctl bootstrap"),
        "port 53 checked before the daemon loads"
    );
    assert!(
        position("/files/reims-dns-proxy.plist") < position("launchctl bootstrap"),
        "plist fetched from the bridge before bootstrap"
    );
    assert!(
        position("launchctl bootstrap") < position("dig @127.0.0.1"),
        "self-test only after the daemon is up"
    );
    assert!(
        position("dig @127.0.0.1") < position("previous-dns"),
        "snapshot only after the self-test passed"
    );
    assert!(
        position("previous-dns") < position("-setdnsservers \"$svc\" 127.0.0.1"),
        "DNS switched only after the snapshot"
    );
    assert!(
        apply.contains("[ ! -f \"$dns_dir/previous-dns\" ]"),
        "the snapshot is taken once: {apply}"
    );
    assert!(
        apply.contains("chmod 0600"),
        "conf/snapshot are 0600: {apply}"
    );
    assert!(
        !apply.contains("REPLACE_WITH"),
        "no placeholders left: {apply}"
    );

    let disable = guest_dns_disable_script();
    assert!(
        disable.contains("*127.0.0.1*)"),
        "disable restores only where DNS still points at the proxy: {disable}"
    );
    assert!(disable.contains("launchctl bootout"), "{disable}");
    assert!(disable.contains("rm -rf \"$dns_dir\""), "{disable}");
    assert!(
        !disable.contains("REPLACE_WITH"),
        "no placeholders left: {disable}"
    );

    let plist = guest_dns_plist(NetworkMode::Nat);
    assert!(
        plist.contains("<string>studio.reims.dns-proxy</string>"),
        "{plist}"
    );
    assert!(
        plist.contains("<string>/private/etc/reims-host-dns/guest-agent</string>"),
        "{plist}"
    );
    assert!(plist.contains("<key>KeepAlive</key>"), "{plist}");
    assert!(plist.contains("<string>--dns-proxy</string>"), "{plist}");
    assert!(
        !plist.contains("token-123") && !plist.to_ascii_lowercase().contains("bearer"),
        "no credential rides the plist: {plist}"
    );
    assert!(
        !plist.contains("REPLACE_WITH"),
        "no placeholders left: {plist}"
    );
}

/// A non-default policy text limit reaches the installed guest
/// agent as `REIMS_CLIPBOARD_MAX_BYTES` right after the port entry,
/// in both directions (raised and lowered); the default renders
/// the historical plist with no such entry.
#[test]
fn guest_plist_carries_a_nondefault_text_cap_only() {
    for cap in [2 * 1024 * 1024_u64, 1024] {
        let plist = render_guest_plist("token-123", 8091, cap, NetworkMode::Nat);
        let entry = format!(
            "<string>8091</string>\n    <key>REIMS_CLIPBOARD_MAX_BYTES</key>\n    <string>{cap}</string>"
        );
        assert!(plist.contains(&entry), "plist:\n{plist}");
        assert!(!plist.contains('\r'));
    }
    let default_plist = render_guest_plist("token-123", 8091, 1_048_576, NetworkMode::Nat);
    assert!(!default_plist.contains("REIMS_CLIPBOARD_MAX_BYTES"));
    assert!(default_plist.contains("<string>8091</string>"));
}

/// A build without the embedded guest binaries (plain dev build: the
/// empty placeholders `build.rs` stages when `assets-prebuilt/` has no
/// artifacts) must refuse to prepare a guest with a clear error naming
/// what is missing, instead of serving an empty share. With the binaries
/// staged, prepare writes all three (and no shell-era artifacts).
#[test]
fn prepare_guest_agent_requires_embedded_binaries() {
    let directory = tempfile::tempdir().expect("temp dir");
    let result = prepare_guest_agent(
        directory.path(),
        "token-123",
        "8080",
        1_048_576,
        NetworkMode::Nat,
    );
    if GUEST_AGENT_BIN.is_empty() {
        let error = result.expect_err("empty embed must be refused");
        assert!(
            error.to_string().contains("not bundled"),
            "refusal must be explicit: {error}"
        );
        assert!(!directory.path().join("share").join("guest-agent").exists());
    } else {
        result.expect("embedded binaries");
        let share = directory.path().join("share");
        for name in ["guest-agent", "wingeom", "overlayd"] {
            let bytes = std::fs::read(share.join(name)).expect("binary in share");
            assert!(!bytes.is_empty(), "{name} must be written non-empty");
        }
        assert!(!share.join("clip-agent.sh").exists());
        assert!(share.join("install.sh").is_file());
        assert!(share.join("reims-clip-agent.plist").is_file());
    }
}

fn form_with_disk(disk_size_gib: &str) -> VmForm<'_> {
    VmForm {
        name: "macos-tahoe",
        ram: "8192",
        vcpus: "4",
        disk_size_gib,
        resolution: "1920x1080",
        forwards: &[],
        network: reims_core::contracts::NetworkConfig::nat(),
        auto_guest_setup: false,
        autoinstall: None,
        provision: None,
        lock_aspect_ratio: false,
        displays: 1,
        auto_resolution: false,
        borderless: false,
        drop_to_guest: false,
        ime_bridge: false,
        clipboard: reims_core::prelude::ClipboardPolicy::default(),
        keymap: KeymapConfig::default(),
        existing_disk: false,
        audio: true,
        graphics: reims_core::prelude::GraphicsMode::Reims,
        disk_bus: reims_core::prelude::DiskBus::Nvme,
        disk_extended_l2: false,
        disk_cache: reims_core::prelude::DiskCache::Default,
        disk_kind: reims_core::prelude::DiskKind::Image,
        raw_disk_path: None,
        locale: crate::i18n::Locale::ENGLISH,
    }
}

#[test]
fn form_autoinstall_intent_validates_and_drops_for_existing_disk() {
    use reims_core::contracts::AutoInstallConfig;

    // Off: nothing is stored, exactly as before the field existed.
    let config = form_with_disk("128").config().expect("plain config");
    assert_eq!(config.autoinstall, None);

    // On with the SLA accepted: the intent rides into vm.toml,
    // guest language and all.
    let mut form = form_with_disk("128");
    form.autoinstall = Some(AutoInstallConfig::recovery_only());
    let config = form.config().expect("autoinstall config");
    let intent = config.autoinstall.expect("stored intent");
    assert!(intent.sla_accepted);
    assert_eq!(intent.guest_lang, "en-US");

    let mut form = form_with_disk("128");
    form.autoinstall = Some(AutoInstallConfig {
        guest_lang: String::from("de-DE"),
        ..AutoInstallConfig::recovery_only()
    });
    let config = form.config().expect("localized config");
    assert_eq!(
        config.autoinstall.expect("stored intent").guest_lang,
        "de-DE"
    );

    // On without the SLA: the contract refuses the whole config.
    let mut form = form_with_disk("128");
    form.autoinstall = Some(AutoInstallConfig {
        sla_accepted: false,
        ..AutoInstallConfig::recovery_only()
    });
    let error = form.config().expect_err("SLA-less intent must refuse");
    assert!(
        error.to_string().contains("sla_accepted"),
        "refusal names the SLA: {error}"
    );

    // An existing disk has no installer to boot Recovery from: the
    // intent is dropped rather than stored.
    let mut form = form_with_disk("128");
    form.existing_disk = true;
    form.autoinstall = Some(AutoInstallConfig::recovery_only());
    let config = form.config().expect("existing-disk config");
    assert_eq!(config.autoinstall, None);
}

/// Interface names interpolated into elevated `ip` commands must
/// be kernel-plausible and shell-inert.
#[test]
fn linux_safe_iface_name_accepts_kernel_names_and_rejects_the_rest() {
    for name in [
        "eth0",
        "enp3s0",
        "br0",
        "reimsbr0",
        "reims-maco-4c16",
        "eth0.100",
        "veth0_x",
    ] {
        assert!(super::linux_safe_iface_name(name), "{name:?}");
    }
    for name in [
        "",
        "-eth0",
        "eth0;id",
        "eth 0",
        "eth0$(id)",
        "a/b",
        ".",
        "..",
        "0123456789abcdef", // 16 bytes > IFNAMSIZ usable
        "éth0",
        "eth0\n",
    ] {
        assert!(!super::linux_safe_iface_name(name), "{name:?}");
    }
}

/// The cold-start TAP plan renders the exact elevated sequence —
/// create (owned by the invoking user), claim the uplink for the
/// shared bridge, enslaving and up steps — and its manual form for
/// error messages quotes it as one `pkexec sh -c` line.
#[test]
fn linux_tap_plan_renders_the_cold_start_sequence() {
    use super::LinuxTapPlan;

    let plan = LinuxTapPlan {
        tap: String::from("reims-maco-4c16"),
        bridge: String::from("reimsbr0"),
        uplink: String::from("eth0"),
        user: String::from("alice"),
        create_tap: true,
        attach_uplink: true,
        bridge_up: true,
        attach_tap: true,
        tap_up: true,
    };
    assert_eq!(
        plan.commands(),
        [
            "ip tuntap add dev reims-maco-4c16 mode tap user alice",
            "ip link set eth0 master reimsbr0",
            "ip link set reimsbr0 up",
            "ip link set reims-maco-4c16 master reimsbr0",
            "ip link set reims-maco-4c16 up",
        ]
    );
    assert_eq!(
        plan.manual(),
        "pkexec sh -c 'ip tuntap add dev reims-maco-4c16 mode tap user alice && \
         ip link set eth0 master reimsbr0 && ip link set reimsbr0 up && \
         ip link set reims-maco-4c16 master reimsbr0 && \
         ip link set reims-maco-4c16 up'"
    );

    // A warm attach (everything already in place, uplink already a
    // port of the user's chosen bridge) needs no elevation at all.
    let warm = LinuxTapPlan {
        attach_uplink: false,
        bridge_up: false,
        create_tap: false,
        attach_tap: false,
        tap_up: false,
        user: String::new(),
        ..plan.clone()
    };
    assert!(warm.commands().is_empty());
    assert_eq!(warm.shell(), "");

    // A bridge uplink never claims a physical interface.
    let on_bridge = LinuxTapPlan {
        bridge: String::from("br0"),
        uplink: String::from("br0"),
        attach_uplink: false,
        bridge_up: false,
        ..plan
    };
    assert!(
        on_bridge
            .commands()
            .iter()
            .all(|command| !command.contains("br0 master br0")),
        "{:?}",
        on_bridge.commands()
    );
}

/// The network intent rides into `vm.toml` exactly as the mode
/// asks: NAT stores no section, bridge/off store one (bridge with
/// its uplink snapshot), and bridge without an uplink is refused
/// with the picker's sentence. Forwards survive only under NAT.
#[test]
fn form_network_intent_nat_bridge_off_and_bridge_needs_uplink() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};

    // NAT: no section at all, exactly as before the field existed.
    let config = form_with_disk("128").config().expect("nat config");
    assert_eq!(config.network, None);

    // Bridge with a picked uplink: the section carries the mode
    // and the adapter snapshot; forwards are dropped.
    let forwards = [GuestForward::ssh_loopback()];
    let mut form = form_with_disk("128");
    form.forwards = &forwards;
    form.network = NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
        uplink_name: Some(String::from("Ethernet")),
        mgmt_mac: None,
    };
    let config = form.config().expect("bridge config");
    let stored = config.network.expect("bridge section stored");
    assert_eq!(stored.mode, NetworkMode::Bridge);
    assert_eq!(
        stored.uplink_guid.as_deref(),
        Some("{12345678-9abc-def0-1122-334455667788}")
    );
    assert_eq!(stored.uplink_name.as_deref(), Some("Ethernet"));
    assert!(config.forwards.is_empty(), "hostfwd has no NAT listener");

    // Off: the section stores the mode, forwards drop as well.
    let mut form = form_with_disk("128");
    form.forwards = &forwards;
    form.network = NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: None,
    };
    let config = form.config().expect("off config");
    assert_eq!(
        config.network.expect("off section stored").mode,
        NetworkMode::Off
    );
    assert!(config.forwards.is_empty());

    // Bridge without an uplink: refused before anything is stored.
    let mut form = form_with_disk("128");
    form.network = NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: None,
    };
    let error = form.config().expect_err("uplink-less bridge must refuse");
    assert!(
        error.to_string().contains("uplink"),
        "refusal names the uplink: {error}"
    );
}

/// The network setter validates before writing: bridge without
/// an uplink is refused with the file untouched; a bridged save
/// lands the section, mints a management MAC and drops the
/// NAT-only forwards; back on NAT the forwards can return.
#[test]
fn set_vm_network_refuses_bridge_without_uplink_and_saves_modes() {
    use super::set_vm_network;
    use reims_core::contracts::{NetworkMode, effective_network_config};

    let (_root, mut studio) = crate::test_support::test_studio();
    let root = studio.portable_root.clone();
    let name = studio.vm_name.clone();
    let vm_dir = root.join("vms").join(&name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let mut saved = VmConfig::new(name.clone());
    saved.forwards = vec![GuestForward::ssh_loopback()];
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");
    studio.vm_config = Some(saved.clone());

    let error = set_vm_network(&root, &name, |network| {
        network.mode = NetworkMode::Bridge;
    })
    .expect_err("bridge without an uplink must refuse");
    assert!(
        error.contains("uplink"),
        "refusal names the uplink: {error}"
    );
    let on_disk = crate::vm::read_vm_config(&root, &name).expect("read back");
    assert_eq!(on_disk, saved, "a refused network save writes nothing");

    let config = set_vm_network(&root, &name, |network| {
        network.mode = NetworkMode::Bridge;
        network.uplink_guid = Some(String::from("{12345678-9abc-def0-1122-334455667788}"));
        network.uplink_name = Some(String::from("Ethernet"));
    })
    .expect("bridge save");
    let on_disk = crate::vm::read_vm_config(&root, &name).expect("read back");
    assert_eq!(on_disk, config);
    let stored = effective_network_config(&on_disk);
    assert_eq!(stored.mode, NetworkMode::Bridge);
    assert_eq!(stored.uplink_name.as_deref(), Some("Ethernet"));
    let mgmt = stored.mgmt_mac.expect("management MAC minted at save");
    assert!(mgmt.starts_with("52:54:00:"), "{mgmt}");
    assert_ne!(mgmt, on_disk.mac);
    assert!(on_disk.forwards.is_empty(), "forwards are NAT-only");

    // Off keeps the minted management MAC; NAT keeps it too (a
    // later bridge session reuses the same management identity).
    let config = set_vm_network(&root, &name, |network| {
        network.mode = NetworkMode::Off;
    })
    .expect("off save");
    assert_eq!(
        effective_network_config(&config).mgmt_mac.as_deref(),
        Some(mgmt.as_str())
    );
    let config = set_vm_network(&root, &name, |network| {
        network.mode = NetworkMode::Nat;
    })
    .expect("nat save");
    assert_eq!(
        effective_network_config(&config).mode,
        NetworkMode::Nat,
        "back to NAT"
    );
    assert_eq!(
        effective_network_config(&config).uplink_name.as_deref(),
        Some("Ethernet"),
        "the last uplink pick stays as a snapshot"
    );
}

#[test]
fn shell_quote_neutralizes_hostile_tokens() {
    // Every shell metacharacter stays inert inside single quotes;
    // only `'` itself needs the close-escape-reopen idiom.
    let hostile = "a'b<c>d&e|f\\g$h`i`";
    assert_eq!(shell_quote(hostile), "'a'\\''b<c>d&e|f\\g$h`i`'");
    assert_eq!(shell_quote("plain-token_123"), "'plain-token_123'");
    assert_eq!(shell_quote(""), "''");
    assert_eq!(shell_quote("'"), "''\\'''");
}

#[test]
fn preset_forwards_follows_the_toggles_in_fixed_order() {
    assert!(preset_forwards(false, false, false).is_empty());
    assert_eq!(
        preset_forwards(true, false, false),
        vec![GuestForward::ssh_loopback()]
    );
    assert_eq!(
        preset_forwards(false, true, false),
        vec![GuestForward::smb_lan()]
    );
    assert_eq!(
        preset_forwards(false, false, true),
        vec![GuestForward::screen_sharing_lan()]
    );
    // SSH, then SMB, then Screen Sharing, whatever subset is on.
    assert_eq!(
        preset_forwards(true, true, true),
        vec![
            GuestForward::ssh_loopback(),
            GuestForward::smb_lan(),
            GuestForward::screen_sharing_lan(),
        ]
    );
    assert_eq!(
        preset_forwards(true, false, true),
        vec![
            GuestForward::ssh_loopback(),
            GuestForward::screen_sharing_lan(),
        ]
    );
}

#[test]
fn vm_form_rejects_a_non_numeric_disk_size() {
    let error = form_with_disk("bogus")
        .config()
        .expect_err("a non-numeric disk size must be refused");
    assert!(
        error.to_string().contains("invalid disk size"),
        "unexpected error wording: {error}"
    );
}

#[test]
fn vm_config_carries_the_chosen_disk_size() {
    // The form parser path...
    assert_eq!(
        form_with_disk("64")
            .config()
            .expect("64 GiB form")
            .disk_size_gib,
        64
    );
    // ...and the Studio-level `vm_config()` the wizard gates on.
    let (_root, mut studio) = crate::test_support::test_studio();
    studio.form.disk_size_gib = String::from("64");
    assert_eq!(vm_config(&studio).expect("vm config").disk_size_gib, 64);
}

/// Provision mapping: the form's intent lands in the config as a
/// `[provision]` section in state Staged, with no password field
/// anywhere (the type has none); an SLA-less intent refuses the
/// whole config, like autoinstall's.
#[test]
fn form_provision_intent_maps_to_a_password_less_section() {
    use reims_core::contracts::{ProvisionAppearance, ProvisionState, StoredProvision};

    let plain = form_with_disk("128").config().expect("plain config");
    assert_eq!(plain.provision, None);

    let mut form = form_with_disk("128");
    form.provision = Some(StoredProvision {
        full_name: String::from("Reims Test User"),
        account_name: String::from("reimstest"),
        appearance: ProvisionAppearance::Dark,
        sla_accepted: true,
        state: ProvisionState::Staged,
    });
    let config = form.config().expect("provision config");
    let stored = config.provision.clone().expect("stored provision");
    assert_eq!(stored.state, ProvisionState::Staged);
    assert_eq!(stored.appearance, ProvisionAppearance::Dark);
    let raw = toml::to_string(&config).expect("serialize");
    assert!(raw.contains("[provision]"), "{raw}");
    assert!(!raw.contains("password"), "{raw}");

    let mut form = form_with_disk("128");
    form.provision = Some(StoredProvision {
        sla_accepted: false,
        ..config.provision.clone().expect("provision")
    });
    let error = form.config().expect_err("SLA-less provision must refuse");
    assert!(
        error.to_string().contains("provision.sla_accepted"),
        "refusal names the SLA: {error}"
    );
}

/// Start sync over a fake registration read/write: attach merges
/// (and consumes the staged marker only on the staged-only boot),
/// strip-and-wipe removes the args and the image, and a no-image
/// boot strips stale args without touching anything else.
#[test]
fn sync_provision_args_merges_strips_and_wipes_by_decision() {
    use std::cell::RefCell;

    fn run_sync(
        vm_dir: &std::path::Path,
        installer_attached: bool,
        current: &str,
    ) -> Option<String> {
        let written: RefCell<Option<String>> = RefCell::new(None);
        let result = super::sync_provision_args_with(
            vm_dir,
            installer_attached,
            &|| current.to_owned(),
            &|args| {
                *written.borrow_mut() = Some(args.to_owned());
                Ok(())
            },
            &|| Ok(()),
        );
        result.expect("sync");
        written.into_inner()
    }

    let directory = tempfile::tempdir().expect("temp dir");
    let vm_dir = directory.path().join("vm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let image = crate::provision::provision_image_path(&vm_dir);
    std::fs::write(&image, b"provision-bytes").expect("image");
    let staged_marker = vm_dir.join(crate::provision::PROVISION_STAGED_MARKER_FILENAME);
    std::fs::write(&staged_marker, b"1\n").expect("staged marker");

    // Installer boot: attach, staged marker kept for the
    // post-install boot.
    let written = run_sync(&vm_dir, true, "-L /share/qemu").expect("attach writes");
    assert!(written.contains("-L /share/qemu"), "{written}");
    assert!(written.contains("id=reimsprov,"), "{written}");
    assert!(
        written.contains("usb-storage,id=reimsprov-dev"),
        "{written}"
    );
    assert!(staged_marker.is_file(), "installer attach keeps the marker");

    // First installed-system boot: attach via the staged marker
    // alone, consuming it.
    let written = run_sync(&vm_dir, false, "-L /share/qemu").expect("staged attach");
    assert!(written.contains("id=reimsprov,"), "{written}");
    assert!(
        !staged_marker.exists(),
        "staged-only attach consumes the marker"
    );

    // Later boot, marker consumed and installer gone: strip + wipe.
    let written = run_sync(&vm_dir, false, &written).expect("strip and wipe");
    assert!(!written.contains("reimsprov"), "{written}");
    assert!(written.contains("-L /share/qemu"), "{written}");
    assert!(!image.exists(), "image securely removed");

    // No image but stale args naming one: Noop-path strip.
    let stale = "-L /share/qemu -drive id=reimsprov,if=none,file=/old.img \
                 -device usb-storage,id=reimsprov-dev,drive=reimsprov,bus=xhci.0";
    let written = run_sync(&vm_dir, true, stale).expect("stale strip");
    assert_eq!(written.as_str(), "-L /share/qemu");

    // Nothing to do: no write at all.
    assert_eq!(run_sync(&vm_dir, true, "-L /share/qemu"), None);
}

/// A StripAndWipe boot whose secure remove succeeds rewrites the
/// stored `[provision]` state to `Wiped` through `apply_vm_update`
/// (the same closure the production wrapper passes), so
/// `vm provision --status` no longer reports "staged (image missing)"
/// forever. An Attach boot must not touch the stored state.
#[test]
fn sync_strip_and_wipe_records_the_wiped_state_in_vm_toml() {
    use reims_core::contracts::{ProvisionAppearance, ProvisionState, StoredProvision};
    use std::cell::RefCell;

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let name = "macos-tahoe";
    let vm_dir = root.join("vms").join(name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let mut config = VmConfig::new(name);
    config.provision = Some(StoredProvision {
        full_name: String::from("Reims Test User"),
        account_name: String::from("reimstest"),
        appearance: ProvisionAppearance::Dark,
        sla_accepted: true,
        state: ProvisionState::Staged,
    });
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("saved vm");
    let image = crate::provision::provision_image_path(&vm_dir);
    std::fs::write(&image, b"provision-bytes").expect("image");

    let record_wiped = |root: &std::path::Path, name: &str| {
        super::apply_vm_update(root, name, |config| {
            if let Some(stored) = config.provision.as_mut() {
                stored.state = ProvisionState::Wiped;
            }
        })
        .map(|_| ())
    };

    // Installer boot attaches: the stored state stays Staged.
    let root_attach = root.to_path_buf();
    super::sync_provision_args_with(
        &vm_dir,
        true,
        &|| String::from("-L /share/qemu"),
        &|_| Ok(()),
        &|| record_wiped(&root_attach, name),
    )
    .expect("attach sync");
    let on_disk = crate::vm::read_vm_config(root, name).expect("read back after attach");
    assert_eq!(
        on_disk.provision.expect("provision").state,
        ProvisionState::Staged,
        "attach must not rewrite the stored state"
    );

    // Later boot (no installer, staged marker consumed): strip + wipe
    // succeeds and records Wiped in vm.toml.
    let root_wipe = root.to_path_buf();
    let written: RefCell<Option<String>> = RefCell::new(None);
    super::sync_provision_args_with(
        &vm_dir,
        false,
        &|| {
            String::from(
                "-L /share/qemu -drive id=reimsprov,if=none,file=/old.img \
                 -device usb-storage,id=reimsprov-dev,drive=reimsprov,bus=xhci.0",
            )
        },
        &|args| {
            *written.borrow_mut() = Some(args.to_owned());
            Ok(())
        },
        &|| record_wiped(&root_wipe, name),
    )
    .expect("strip-and-wipe sync");
    assert!(!image.exists(), "image securely removed");
    assert!(
        !written
            .into_inner()
            .expect("strip writes")
            .contains("reimsprov"),
        "provision args stripped"
    );
    let on_disk = crate::vm::read_vm_config(root, name).expect("read back after wipe");
    assert_eq!(
        on_disk.provision.expect("provision").state,
        ProvisionState::Wiped,
        "a successful wipe records Wiped so --status stops lying"
    );
}

/// An existing-disk VM config attaches no installer (the registration
/// must not drag a `--installer` path that does not exist), and the
/// creation job carries the import source.
#[test]
fn existing_disk_config_detaches_the_installer_and_the_job_carries_the_source() {
    let mut form = form_with_disk("128");
    form.existing_disk = true;
    let config = form.config().expect("existing-disk form");
    assert!(
        !config.installer_attached,
        "no installer rides an imported disk"
    );

    let (_root, mut studio) = crate::test_support::test_studio();
    studio.installer.kind = crate::InstallerKind::ExistingDisk;
    studio.installer.source = String::from("C:/disks/old.qcow2");
    studio.installed_engine_id = Some(String::from("win64-test-1"));
    assert!(
        !vm_config(&studio)
            .expect("studio existing-disk config")
            .installer_attached
    );
    let job = crate::vm_create_job(&studio).expect("create job");
    assert_eq!(
        job.disk_import.as_deref(),
        Some(std::path::Path::new("C:/disks/old.qcow2"))
    );

    // A normal kind carries no import source at all.
    studio.installer.kind = crate::InstallerKind::Online;
    let job = crate::vm_create_job(&studio).expect("create job");
    assert_eq!(job.disk_import, None);
}

/// Savers validate the whole saved config: a disk-controller change
/// is refused while the installer is attached, and an out-of-range
/// sizing is refused — both without rewriting `vm.toml`.
#[test]
fn vm_savers_refuse_without_writing_when_the_config_would_not_validate() {
    use super::{set_vm_disk_bus, set_vm_sizing};
    use reims_core::prelude::DiskBus;
    let (_root, mut studio) = crate::test_support::test_studio();
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let mut saved = VmConfig::new(studio.vm_name.clone());
    saved.installer_attached = true;
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");
    studio.vm_config = Some(saved.clone());

    let error = set_vm_disk_bus(&mut studio, DiskBus::SataLegacy)
        .expect_err("the disk bus must not move under an attached installer");
    assert!(
        error.to_string().contains("installer"),
        "refusal names the installer: {error}"
    );
    let on_disk =
        crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
    assert_eq!(on_disk, saved, "a refused disk-bus save writes nothing");

    let error = set_vm_sizing(&mut studio, 1, 4).expect_err("1 MiB of RAM must not validate");
    assert!(!error.to_string().is_empty());
    let on_disk =
        crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
    assert_eq!(on_disk, saved, "a refused sizing save writes nothing");

    // Once no installer is attached the same save goes through.
    let mut detached = saved.clone();
    detached.installer_attached = false;
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &detached).expect("saved vm");
    studio.vm_config = Some(detached);
    set_vm_disk_bus(&mut studio, DiskBus::SataLegacy).expect("sata save");
    let on_disk =
        crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
    assert_eq!(on_disk.disk_bus, DiskBus::SataLegacy);
    set_vm_sizing(&mut studio, 4096, 2).expect("sizing save");
    let on_disk =
        crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
    assert_eq!((on_disk.ram_mib, on_disk.vcpus), (4096, 2));
}

#[test]
fn disk_create_args_carry_extended_l2_only_when_asked() {
    use super::disk_create_args_with_l2;
    use std::path::Path;
    assert_eq!(
        disk_create_args_with_l2(Path::new("disk.qcow2"), 64, false),
        vec![
            String::from("create"),
            String::from("-f"),
            String::from("qcow2"),
            String::from("disk.qcow2"),
            String::from("64G"),
        ]
    );
    assert_eq!(
        disk_create_args_with_l2(Path::new("disk.qcow2"), 64, true),
        vec![
            String::from("create"),
            String::from("-f"),
            String::from("qcow2"),
            String::from("-o"),
            String::from("extended_l2=on"),
            String::from("disk.qcow2"),
            String::from("64G"),
        ]
    );
}

/// The disk-cache saver persists like the disk-bus saver: the new
/// value lands in `vm.toml` (and round-trips through the contract),
/// and the default spells nothing.
#[test]
fn set_vm_disk_cache_saves_and_the_default_writes_nothing() {
    use super::set_vm_disk_cache;
    use reims_core::prelude::DiskCache;
    let (_root, mut studio) = crate::test_support::test_studio();
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let saved = VmConfig::new(studio.vm_name.clone());
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");
    studio.vm_config = Some(saved);

    set_vm_disk_cache(&mut studio, DiskCache::None).expect("none save");
    let on_disk =
        crate::vm::read_vm_config(&studio.portable_root, &studio.vm_name).expect("read back");
    assert_eq!(on_disk.disk_cache, DiskCache::None);
    let raw = std::fs::read_to_string(vm_dir.join("vm.toml")).expect("toml");
    assert!(raw.contains("disk_cache = \"none\""), "{raw}");

    set_vm_disk_cache(&mut studio, DiskCache::Default).expect("default save");
    let raw = std::fs::read_to_string(vm_dir.join("vm.toml")).expect("toml");
    assert!(!raw.contains("disk_cache"), "{raw}");
}

/// A suspended VM refuses a restart before anything is spawned: it must
/// be resumed (or its snapshot discarded), never booted over.
#[test]
fn restart_refuses_a_suspended_vm() {
    use crate::vm::restart_vm_sync;
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "testvm");
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    std::fs::write(ctl_dir.join(crate::suspend::STATE_FILE), b"vmstate").expect("state");
    std::fs::write(ctl_dir.join(crate::suspend::META_FILE), b"{}").expect("meta");
    let job = crate::VmRestartJob {
        start: crate::VmStartJob {
            root: root.to_path_buf(),
            name: String::from("testvm"),
            engine_id: String::from("win64-master-test"),
            installer_kind: crate::InstallerKind::Online,
            gpu_select: String::new(),
            register: false,
        },
    };
    let error = restart_vm_sync(&job).expect_err("suspended restart must refuse");
    assert!(error.suspended, "{error}");
    assert!(!error.was_running && !error.stopped, "{error:?}");
}

/// The management MAC is minted once for bridge/off (never for
/// NAT, never twice, never equal to the guest MAC or a taken one).
#[test]
fn enable_bridge_mac_mints_once_for_bridge_and_off_only() {
    use super::enable_bridge_mac;
    use reims_core::prelude::{NetworkConfig, NetworkMode, Validate, effective_network_config};

    for mode in [NetworkMode::Bridge, NetworkMode::Off] {
        let mut config = VmConfig::new("vm1");
        config.set_network_config(NetworkConfig {
            mode,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: None,
            mgmt_mac: None,
        });
        let taken = vec![config.mac.clone()];
        enable_bridge_mac(&mut config, &taken);
        let minted = effective_network_config(&config)
            .mgmt_mac
            .expect("a management MAC was minted");
        assert!(minted.starts_with("52:54:00:"), "{minted}");
        assert_ne!(minted, config.mac);
        config.validate().expect("minted MAC validates");

        // A second call keeps the minted address stable.
        enable_bridge_mac(&mut config, &[]);
        assert_eq!(
            effective_network_config(&config).mgmt_mac.as_deref(),
            Some(minted.as_str())
        );
    }

    // NAT never grows a management MAC.
    let mut nat = VmConfig::new("vm1");
    enable_bridge_mac(&mut nat, &[]);
    assert_eq!(nat.network, None);
}

#[test]
fn xml_escape_escapes_ampersand_first() {
    let hostile = "a'b<c>d&e";
    assert_eq!(xml_escape(hostile), "a'b&lt;c&gt;d&amp;e");
    // `&` first: a pre-existing entity's ampersand is escaped, not
    // preserved, and escapes introduced afterwards are not doubled.
    assert_eq!(xml_escape("&lt;"), "&amp;lt;");
    assert_eq!(xml_escape("plain"), "plain");
}

/// The arm64 capability is one predicate: the Create button, its
/// handler and the ambrosia firmware check all read this, and it follows
/// the Linux-only `reims-ctl` create-arm path (not the launcher's own
/// CPU architecture).
#[test]
fn arm64_vm_support_follows_the_linux_create_path() {
    assert_eq!(super::arm64_vm_supported(), cfg!(target_os = "linux"));
}
