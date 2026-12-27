//! Guest-tools payload carried by the REIMSPROV provisioning image.
//!
//! The provision scripts run as root in Recovery before the guest's first
//! boot, so they can install both halves of the guest tools while no
//! session exists:
//!
//! * the per-user agent and its static LaunchAgent into the new user's
//!   home (`provision-offline.sh`, via the `GT_PREFIX` hook the template
//!   already had), so macOS starts it at login;
//! * the root daemon (`guest-agent --tools-daemon`), its root-only conf
//!   and its LaunchDaemon (`provision-tools.sh`), which then keeps the
//!   user agent installed, verified and loaded at every boot.
//!
//! Both are driven from the Recovery terminal by the launcher's typing, no
//! password involved. The payload is only as honest as the embedded
//! binaries: a dev build without staged macOS artifacts yields `None` and
//! the image stays account-only.

use reims_core::prelude::NetworkMode;

/// HFS+ root name of the agent binary (`${GT_PREFIX}guest-agent`).
pub(crate) const AGENT_FILE: &str = "gt-guest-agent";
/// HFS+ root name of the window-geometry helper.
pub(crate) const WINGEOM_FILE: &str = "gt-wingeom";
/// HFS+ root name of the overlay helper.
pub(crate) const OVERLAYD_FILE: &str = "gt-overlayd";
/// HFS+ root name of the rendered LaunchAgent.
pub(crate) const PLIST_FILE: &str = "gt-reims-clip-agent.plist";
/// HFS+ root name of the served guest-tools conf.
pub(crate) const CONF_FILE: &str = "gt-guest-tools.conf";
/// HFS+ root name of the daemon binary (a second copy: the root daemon owns
/// its own install path).
pub(crate) const ROOT_AGENT_FILE: &str = "gt-tools-guest-agent";
/// HFS+ root name of the daemon's root-only conf.
pub(crate) const ROOT_CONF_FILE: &str = "gt-tools-guest-tools.conf";
/// HFS+ root name of the daemon's LaunchDaemon plist.
pub(crate) const ROOT_PLIST_FILE: &str = "gt-tools-studio.reims.guest-tools.plist";
/// Volume-root name of the tools-only Recovery script.
pub(crate) const TOOLS_SCRIPT_FILE: &str = "provision-tools.sh";
/// The static Recovery script that installs the root daemon.
const TOOLS_SCRIPT: &str = include_str!("provision_tools.sh");
/// The daemon's LaunchDaemon template.
const ROOT_PLIST: &str = include_str!("../../../../guest-agent/studio.reims.guest-tools.plist");

/// One non-executable file at the volume root: mode carries the file type
/// bits (`0o100644`, `0o100600`), as the HFS+ catalog wants them.
pub(crate) struct ProvisionPayloadFile {
    /// Name at the volume root.
    pub(crate) name: &'static str,
    /// Full mode including the regular-file type bits.
    pub(crate) mode: u16,
    /// File bytes.
    pub(crate) data: Vec<u8>,
}

/// Files the provision scripts install into the guest.
pub(crate) struct ProvisionGuestAgent {
    /// `(name at the volume root, executable bytes)`.
    pub(crate) binaries: Vec<(&'static str, &'static [u8])>,
    /// Data files at the volume root (LaunchAgent, conf, root conf,
    /// LaunchDaemon).
    pub(crate) files: Vec<ProvisionPayloadFile>,
    /// The tools-only Recovery script, when the daemon payload is present.
    pub(crate) tools_script: Option<String>,
}

/// Builds the guest-tools payload for one provision image, or `None` when
/// this build has no embedded macOS binaries (a plain dev build) or no
/// bridge token to authenticate with.
///
/// `account_name` is already validated (`^[a-z][a-z0-9_-]{0,31}$`), so the
/// rendered `/Users/<account>/...` path needs no XML escaping.
pub(crate) fn guest_agent_for_provision(
    account_name: &str,
    token: &str,
    bridge_port: u16,
    clipboard_text_max_bytes: u64,
    mode: NetworkMode,
    pkg_helper: bool,
) -> Option<ProvisionGuestAgent> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let agent = crate::vm::GUEST_AGENT_BIN;
    let wingeom = crate::vm::GUEST_WINGEOM_BIN;
    let overlayd = crate::vm::GUEST_OVERLAYD_BIN;
    if agent.is_empty() || wingeom.is_empty() || overlayd.is_empty() {
        return None;
    }
    let install_path = format!(
        "/Users/{account_name}/{}/guest-agent",
        crate::vm::GUEST_AGENT_HOME_DIR
    );
    let plist = crate::vm::render_guest_plist_at(&install_path);
    let host = crate::constants::bridge_host(mode);
    // Neither the user nor the root conf bakes in the guest-tools switch:
    // the bridge refuses `/tools` and `/bootstrap` with 403 while the switch
    // is off, so turning it on later activates the pre-installed files
    // automatically.
    let conf =
        crate::vm::guest_tools_conf(token, host, bridge_port, clipboard_text_max_bytes, true);
    Some(ProvisionGuestAgent {
        binaries: vec![
            (AGENT_FILE, agent),
            (WINGEOM_FILE, wingeom),
            (OVERLAYD_FILE, overlayd),
            (ROOT_AGENT_FILE, agent),
        ],
        files: vec![
            ProvisionPayloadFile {
                name: PLIST_FILE,
                mode: 0o100644,
                data: plist.into_bytes(),
            },
            ProvisionPayloadFile {
                name: CONF_FILE,
                mode: 0o100600,
                data: conf.into_bytes(),
            },
            ProvisionPayloadFile {
                name: ROOT_CONF_FILE,
                mode: 0o100600,
                data: root_conf(token, host, bridge_port, pkg_helper).into_bytes(),
            },
            ProvisionPayloadFile {
                name: ROOT_PLIST_FILE,
                mode: 0o100644,
                data: ROOT_PLIST.replace("\r\n", "\n").into_bytes(),
            },
        ],
        tools_script: Some(TOOLS_SCRIPT.replace("\r\n", "\n")),
    })
}

/// The tools-only payload: the root daemon files and its Recovery script,
/// with no per-user agent and no account. This is the account-free subset
/// staged by autoinstall VMs that have no `[provision]` account settings:
/// the root daemon installs the user agent after the first login instead
/// of needing a manual dashboard bootstrap command.
pub(crate) fn tools_only_for_provision(
    token: &str,
    bridge_port: u16,
    mode: NetworkMode,
    pkg_helper: bool,
) -> Option<ProvisionGuestAgent> {
    let token = token.trim();
    if token.is_empty()
        || crate::vm::GUEST_AGENT_BIN.is_empty()
        || crate::vm::GUEST_WINGEOM_BIN.is_empty()
        || crate::vm::GUEST_OVERLAYD_BIN.is_empty()
    {
        return None;
    }
    let host = crate::constants::bridge_host(mode);
    Some(ProvisionGuestAgent {
        binaries: vec![(ROOT_AGENT_FILE, crate::vm::GUEST_AGENT_BIN)],
        files: vec![
            ProvisionPayloadFile {
                name: ROOT_CONF_FILE,
                mode: 0o100600,
                data: root_conf(token, host, bridge_port, pkg_helper).into_bytes(),
            },
            ProvisionPayloadFile {
                name: ROOT_PLIST_FILE,
                mode: 0o100644,
                data: ROOT_PLIST.replace("\r\n", "\n").into_bytes(),
            },
        ],
        tools_script: Some(TOOLS_SCRIPT.replace("\r\n", "\n")),
    })
}

/// Lowest console uid the root daemon treats as a user: mirrors
/// `reims_guest_agent::tools_daemon::DEFAULT_MIN_UID` (the app embeds the
/// guest binary as an artifact and does not link its crate).
const ROOT_CONF_MIN_UID: u32 = 500;

/// The daemon's root-only conf: bridge address/credential and the
/// console-account resolution floor. It deliberately carries no `enabled=`
/// line: the bridge's 403 enforces the VM switch, so an install made while
/// guest tools are off activates automatically once the switch is turned on.
/// Values are sanitized like the user conf (no control characters can inject
/// a second key).
pub(crate) fn root_conf(token: &str, host: &str, port: u16, pkg_helper: bool) -> String {
    let sanitize = |text: &str| -> String {
        text.chars()
            .filter(|character| !character.is_control())
            .collect()
    };
    format!(
        "host={}\nport={port}\ntoken={}\nmin_uid={ROOT_CONF_MIN_UID}\npkg_helper={}\n",
        sanitize(host.trim()),
        sanitize(token.trim()),
        if pkg_helper { 1 } else { 0 }
    )
}

#[cfg(test)]
mod tests {
    use super::{
        AGENT_FILE, CONF_FILE, OVERLAYD_FILE, PLIST_FILE, ProvisionGuestAgent, ROOT_AGENT_FILE,
        ROOT_CONF_FILE, ROOT_PLIST_FILE, TOOLS_SCRIPT_FILE, WINGEOM_FILE, root_conf,
        tools_only_for_provision,
    };
    use crate::provision::hfs::find_file_in_hfs_plus_image;
    use crate::provision::{
        ProvisionAppearance, ProvisionConfig, build_provision_image, provision_image_path,
    };
    use reims_core::prelude::NetworkMode;

    /// Stand-in payload: the real embedded binaries are Mach-O and
    /// irrelevant to the image format, so the fixture uses recognizable
    /// bytes and a plist with the same shape the builder renders.
    fn fixture_payload() -> ProvisionGuestAgent {
        ProvisionGuestAgent {
            binaries: vec![
                (AGENT_FILE, b"\xcf\xfa\xed\xfeFIXTURE-AGENT"),
                (WINGEOM_FILE, b"FIXTURE-WINGEOM"),
                (OVERLAYD_FILE, b"FIXTURE-OVERLAYD"),
                (ROOT_AGENT_FILE, b"\xcf\xfa\xed\xfeFIXTURE-AGENT"),
            ],
            files: vec![
                super::ProvisionPayloadFile {
                    name: PLIST_FILE,
                    mode: 0o100644,
                    data: b"<?xml version=\"1.0\"?>\n<plist><dict></dict></plist>\n".to_vec(),
                },
                super::ProvisionPayloadFile {
                    name: CONF_FILE,
                    mode: 0o100600,
                    data: b"host=10.0.2.2\nport=8080\ntoken=fixture-token\nenabled=true\n"
                        .to_vec(),
                },
                super::ProvisionPayloadFile {
                    name: ROOT_CONF_FILE,
                    mode: 0o100600,
                    data: b"host=10.0.2.2\nport=8080\ntoken=fixture-token\nenabled=true\nmin_uid=500\n"
                        .to_vec(),
                },
                super::ProvisionPayloadFile {
                    name: ROOT_PLIST_FILE,
                    mode: 0o100644,
                    data: b"<?xml version=\"1.0\"?>\n<plist><dict></dict></plist>\n".to_vec(),
                },
            ],
            tools_script: Some(String::from("#!/bin/sh\necho tools\n")),
        }
    }

    fn fixture_config() -> ProvisionConfig {
        ProvisionConfig {
            full_name: String::from("Reims Test User"),
            account_name: String::from("reimstest"),
            password: String::from("MyTestPass!99"),
            appearance: ProvisionAppearance::Dark,
            sla_accepted: true,
        }
    }

    #[test]
    fn provision_image_carries_the_agent_launchagent_and_install_step() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        let payload = fixture_payload();
        let path =
            build_provision_image(&vm_dir, fixture_config(), Some(&payload)).expect("build image");
        assert_eq!(path, provision_image_path(&vm_dir));
        let image = std::fs::read(&path).expect("read image");

        // Every payload file is in the image's catalog with its exact
        // bytes.
        for (name, data) in &payload.binaries {
            let (offset, size) =
                find_file_in_hfs_plus_image(&image, name).expect("binary inside image");
            assert_eq!(&image[offset..offset + size], *data, "{name}");
        }
        for file in &payload.files {
            let (offset, size) = find_file_in_hfs_plus_image(&image, file.name)
                .unwrap_or_else(|| panic!("{} inside image", file.name));
            assert_eq!(&image[offset..offset + size], file.data, "{}", file.name);
        }
        let (offset, size) = find_file_in_hfs_plus_image(&image, TOOLS_SCRIPT_FILE)
            .expect("tools script inside image");
        let script = std::str::from_utf8(&image[offset..offset + size]).expect("script utf8");
        assert_eq!(Some(script), payload.tools_script.as_deref());

        // The offline script installs the user agent as a login agent.
        let (offset, size) = find_file_in_hfs_plus_image(&image, "provision-offline.sh")
            .expect("offline script inside");
        let offline = std::str::from_utf8(&image[offset..offset + size]).expect("script utf8");
        assert!(offline.contains("GT_PREFIX=\"gt-\""), "{offline}");
        assert!(
            offline.contains("Library/LaunchAgents/reims-clip-agent.plist"),
            "{offline}"
        );
        assert!(offline.contains(".local/share/reims"), "{offline}");
        // No plaintext password and no unsubstituted template marker.
        assert!(!offline.contains("MyTestPass!99"));
        assert!(!offline.contains("__REIMS_"));
    }

    /// Neither the offline provision payload nor the tools-only autoinstall
    /// payload bakes in `enabled=false`: the bridge's 403 enforces the switch
    /// while it is off, so enabling guest tools later activates the installed
    /// root daemon automatically with no manual bootstrap.
    #[test]
    fn provision_payloads_never_bake_the_guest_tools_switch_off() {
        let root_conf = root_conf("tok", "10.0.2.2", 8080, false);
        assert!(!root_conf.contains("enabled="), "{root_conf}");
        assert!(root_conf.contains("token=tok\n"), "{root_conf}");
        if crate::vm::GUEST_AGENT_BIN.is_empty() {
            eprintln!("skipping: no embedded macOS guest binaries in this build");
            return;
        }
        let full = super::guest_agent_for_provision(
            "reimstest",
            "tok",
            8080,
            1024,
            NetworkMode::Nat,
            false,
        )
        .expect("full payload");
        let tools =
            tools_only_for_provision("tok", 8080, NetworkMode::Nat, false).expect("tools payload");
        for payload in [&full, &tools] {
            let conf = payload
                .files
                .iter()
                .find(|file| file.name == ROOT_CONF_FILE)
                .expect("root conf");
            let text = std::str::from_utf8(&conf.data).expect("utf8");
            assert!(!text.contains("enabled="), "{text}");
        }
        let user_conf = full
            .files
            .iter()
            .find(|file| file.name == CONF_FILE)
            .expect("user conf");
        assert!(
            std::str::from_utf8(&user_conf.data)
                .expect("utf8")
                .contains("enabled=true\n")
        );
    }

    #[test]
    fn account_only_image_stays_possible_without_a_payload() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        let path = build_provision_image(&vm_dir, fixture_config(), None).expect("build image");
        let image = std::fs::read(path).expect("read image");
        assert!(find_file_in_hfs_plus_image(&image, AGENT_FILE).is_none());
        assert!(find_file_in_hfs_plus_image(&image, ROOT_AGENT_FILE).is_none());
        let (offset, size) = find_file_in_hfs_plus_image(&image, "provision-offline.sh")
            .expect("offline script inside");
        let script = std::str::from_utf8(&image[offset..offset + size]).expect("script utf8");
        assert!(
            script.contains("if [ -f \"$GT_SRC/${GT_PREFIX}guest-agent\" ]"),
            "the install step is opportunistic: {script}"
        );
    }

    /// The tools-only payload installs the root daemon and its config
    /// without creating any account: the script has no account step, and
    /// the payload carries only the daemon files.
    #[test]
    fn tools_only_payload_installs_the_daemon_without_an_account() {
        if crate::vm::GUEST_AGENT_BIN.is_empty() {
            eprintln!("skipping: this build has no embedded macOS guest binaries");
            return;
        }
        let payload = tools_only_for_provision("tok", 8080, NetworkMode::Nat, false)
            .expect("embedded agent builds the tools payload");
        assert_eq!(payload.binaries.len(), 1);
        assert_eq!(payload.binaries[0].0, ROOT_AGENT_FILE);
        let names: Vec<&str> = payload.files.iter().map(|file| file.name).collect();
        assert_eq!(names, [ROOT_CONF_FILE, ROOT_PLIST_FILE]);
        let script = payload.tools_script.expect("script");
        assert!(
            !script.contains("dslocal") || script.contains("resolve_target"),
            "{script}"
        );
        for account_step in ["dscl", "createhomedir", "sysadminctl", "passwd"] {
            assert!(
                !script.contains(account_step),
                "a tools-only script must create no account ({account_step}): {script}"
            );
        }
        assert!(script.contains("guest-agent"), "{script}");
        let plist = payload
            .files
            .iter()
            .find(|file| file.name == ROOT_PLIST_FILE)
            .expect("root plist");
        let plist = std::str::from_utf8(&plist.data).expect("plist utf8");
        assert!(plist.contains("--tools-daemon"), "{plist}");
        assert!(plist.contains("RunAtLoad"), "{plist}");
        assert!(plist.contains("KeepAlive"), "{plist}");
        // The root conf carries the console-account floor and the token,
        // and never bakes in an off switch (bridge 403 enforces it).
        let conf = root_conf("tok", "10.0.2.2", 8080, true);
        assert!(conf.contains("token=tok\n"), "{conf}");
        assert!(conf.contains("min_uid=500\n"), "{conf}");
        assert!(conf.contains("pkg_helper=1\n"), "{conf}");
        assert!(!conf.contains("enabled="), "{conf}");
        assert!(root_conf("tok", "10.0.2.2", 8080, false).contains("pkg_helper=0\n"));
    }

    /// The assembly path with this build's real embedded binaries: a
    /// payload exists exactly when they are staged, and its plist names
    /// the final account path (never the install-script placeholder).
    /// A dev build without the macOS artifacts skips, like the existing
    /// guest-artefact test in `vm::tests`.
    #[test]
    fn real_payload_uses_the_embedded_binaries_when_staged() {
        use super::guest_agent_for_provision;

        assert!(
            guest_agent_for_provision("reimstest", "", 8080, 0, NetworkMode::Nat, false).is_none()
        );
        if crate::vm::GUEST_AGENT_BIN.is_empty()
            || crate::vm::GUEST_WINGEOM_BIN.is_empty()
            || crate::vm::GUEST_OVERLAYD_BIN.is_empty()
        {
            eprintln!("skipping: this build has no embedded macOS guest binaries");
            return;
        }
        let payload =
            guest_agent_for_provision("reimstest", " tok-123 ", 8080, 0, NetworkMode::Nat, true)
                .expect("staged binaries + token build a payload");
        assert_eq!(payload.binaries.len(), 4);
        assert_eq!(
            payload.binaries[0],
            (AGENT_FILE, crate::vm::GUEST_AGENT_BIN)
        );
        let plist = payload
            .files
            .iter()
            .find(|file| file.name == PLIST_FILE)
            .expect("plist");
        let plist = std::str::from_utf8(&plist.data).expect("plist utf8");
        assert!(plist.contains("<string>/Users/reimstest/.local/share/reims/guest-agent</string>"));
        assert!(!plist.contains("/usr/local/bin/guest-agent"));
        assert!(!plist.contains("tok-123"), "the plist carries no token");
        let conf = payload
            .files
            .iter()
            .find(|file| file.name == CONF_FILE)
            .expect("conf");
        let conf = std::str::from_utf8(&conf.data).expect("conf utf8");
        assert!(conf.contains("token=tok-123\n"), "{conf}");
    }
}
