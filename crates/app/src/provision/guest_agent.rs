//! Guest-agent payload carried by the REIMSPROV provisioning image.
//!
//! The provision script runs as root in Recovery before the guest's first
//! boot, so it can install the agent and its LaunchAgent into the new
//! user's home while no session exists: macOS then starts the agent at
//! login like any other user service, with no bootstrap command typed into
//! a focused window. This module builds the files that ride the HFS+ volume
//! root under the offline script's `gt-` prefix (the same opportunistic
//! `GT_SRC`/`GT_PREFIX` hook the template already had).
//!
//! The payload is only as honest as the embedded binaries: a dev build
//! without staged macOS artifacts yields `None` and the image stays
//! account-only, exactly as before.

use reims_core::prelude::NetworkMode;

/// HFS+ root name of the agent binary (`${GT_PREFIX}guest-agent`).
pub(crate) const AGENT_FILE: &str = "gt-guest-agent";
/// HFS+ root name of the window-geometry helper.
pub(crate) const WINGEOM_FILE: &str = "gt-wingeom";
/// HFS+ root name of the overlay helper.
pub(crate) const OVERLAYD_FILE: &str = "gt-overlayd";
/// HFS+ root name of the rendered LaunchAgent.
pub(crate) const PLIST_FILE: &str = "gt-reims-clip-agent.plist";

/// Files the provision script installs into the guest user's home.
///
/// `binaries` pairs each HFS+ root name with the already-embedded macOS
/// binary; `plist` is the LaunchAgent rendered for the final install path
/// (so no in-guest `sed` rewrite is needed).
pub(crate) struct ProvisionGuestAgent {
    /// `(name at the volume root, executable bytes)`.
    pub(crate) binaries: Vec<(&'static str, &'static [u8])>,
    /// Rendered `reims-clip-agent.plist` LaunchAgent.
    pub(crate) plist: String,
}

/// Builds the guest-agent payload for one provision image, or `None` when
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
    let plist = crate::vm::render_guest_plist_at(
        &install_path,
        token,
        bridge_port,
        clipboard_text_max_bytes,
        mode,
    );
    Some(ProvisionGuestAgent {
        binaries: vec![
            (AGENT_FILE, agent),
            (WINGEOM_FILE, wingeom),
            (OVERLAYD_FILE, overlayd),
        ],
        plist,
    })
}

#[cfg(test)]
mod tests {
    use super::{AGENT_FILE, OVERLAYD_FILE, PLIST_FILE, ProvisionGuestAgent, WINGEOM_FILE};
    use crate::provision::hfs::find_file_in_hfs_plus_image;
    use crate::provision::{
        ProvisionAppearance, ProvisionConfig, build_provision_image, provision_image_path,
    };

    /// Stand-in payload: the real embedded binaries are Mach-O and
    /// irrelevant to the image format, so the fixture uses recognizable
    /// bytes and a plist with the same shape the builder renders.
    fn fixture_payload() -> ProvisionGuestAgent {
        ProvisionGuestAgent {
            binaries: vec![
                (AGENT_FILE, b"\xcf\xfa\xed\xfeFIXTURE-AGENT"),
                (WINGEOM_FILE, b"FIXTURE-WINGEOM"),
                (OVERLAYD_FILE, b"FIXTURE-OVERLAYD"),
            ],
            plist: String::from(
                "<?xml version=\"1.0\"?>\n<plist><dict>\
                 <key>ProgramArguments</key><array>\
                 <string>/Users/reimstest/.local/share/reims/guest-agent</string>\
                 <string>--agent</string></array>\
                 <key>REIMS_BRIDGE_TOKEN</key><string>fixture-token</string>\
                 </dict></plist>\n",
            ),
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
        // bytes and the executable plist is readable as text.
        for (name, data) in &payload.binaries {
            let (offset, size) =
                find_file_in_hfs_plus_image(&image, name).expect("binary inside image");
            assert_eq!(&image[offset..offset + size], *data, "{name}");
        }
        let (offset, size) =
            find_file_in_hfs_plus_image(&image, PLIST_FILE).expect("plist inside image");
        let plist = std::str::from_utf8(&image[offset..offset + size]).expect("plist utf8");
        assert_eq!(plist, payload.plist);

        // The offline script installs them as a login LaunchAgent.
        let (offset, size) = find_file_in_hfs_plus_image(&image, "provision-offline.sh")
            .expect("offline script inside");
        let script = std::str::from_utf8(&image[offset..offset + size]).expect("script utf8");
        assert!(script.contains("GT_PREFIX=\"gt-\""), "{script}");
        assert!(
            script.contains("Library/LaunchAgents/reims-clip-agent.plist"),
            "{script}"
        );
        assert!(script.contains(".local/share/reims"), "{script}");
        // No plaintext password and no unsubstituted template marker.
        assert!(!script.contains("MyTestPass!99"));
        assert!(!script.contains("__REIMS_"));
    }

    #[test]
    fn account_only_image_stays_possible_without_a_payload() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path().join("vm");
        let path = build_provision_image(&vm_dir, fixture_config(), None).expect("build image");
        let image = std::fs::read(path).expect("read image");
        assert!(find_file_in_hfs_plus_image(&image, AGENT_FILE).is_none());
        let (offset, size) = find_file_in_hfs_plus_image(&image, "provision-offline.sh")
            .expect("offline script inside");
        let script = std::str::from_utf8(&image[offset..offset + size]).expect("script utf8");
        assert!(
            script.contains("if [ -f \"$GT_SRC/${GT_PREFIX}guest-agent\" ]"),
            "the install step is opportunistic: {script}"
        );
    }

    /// The assembly path with this build's real embedded binaries: a
    /// payload exists exactly when they are staged, and its plist names the
    /// final account path and token (never the install-script placeholder).
    /// A dev build without the macOS artifacts skips, like the existing
    /// guest-artefact test in `vm::tests`.
    #[test]
    fn real_payload_uses_the_embedded_binaries_when_staged() {
        use super::guest_agent_for_provision;
        use reims_core::prelude::NetworkMode;

        assert!(guest_agent_for_provision("reimstest", "", 8080, 0, NetworkMode::Nat).is_none());
        if crate::vm::GUEST_AGENT_BIN.is_empty()
            || crate::vm::GUEST_WINGEOM_BIN.is_empty()
            || crate::vm::GUEST_OVERLAYD_BIN.is_empty()
        {
            eprintln!("skipping: this build has no embedded macOS guest binaries");
            return;
        }
        let payload =
            guest_agent_for_provision("reimstest", " tok-123 ", 8080, 0, NetworkMode::Nat)
                .expect("staged binaries + token build a payload");
        assert_eq!(payload.binaries.len(), 3);
        assert_eq!(
            payload.binaries[0],
            (AGENT_FILE, crate::vm::GUEST_AGENT_BIN)
        );
        assert!(
            payload
                .plist
                .contains("<string>/Users/reimstest/.local/share/reims/guest-agent</string>")
        );
        assert!(payload.plist.contains("<string>tok-123</string>"));
        assert!(!payload.plist.contains("/usr/local/bin/guest-agent"));
    }
}
