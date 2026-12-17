//! Provision script rendering: the offline Recovery script and the
//! `provision.pkg` postinstall share one template (embedded verbatim from
//! the Reims-Go reference `provision_script.sh`).
//!
//! - Offline (`is_postinstall == false`, Recovery, `$1` = target volume):
//!   never treats live `/` as a target; writes the dslocal user plist
//!   directly onto the target Data volume (binary plist, 0600, root-owned)
//!   and adds the user UUID to `groups/admin.plist`.
//! - Postinstall (`is_postinstall == true`, bootinstalld, `$3` = target):
//!   additionally allows live `/` when *not* in Recovery (no
//!   `/System/Installation/CDIS`) and talks to OpenDirectory through JXA
//!   on a booted system.

use super::{
    PROVISION_SERIAL_READY_MARKER, PROVISION_USER_GID, PROVISION_USER_UID, ProvisionConfig,
};

const TEMPLATE: &str = include_str!("provision_script.sh");

/// Renders the provision script for `cfg` with the pre-derived
/// ShadowHashData (base64) and user UUID.
///
/// `is_postinstall` selects the `$3`/live-root variant described in the
/// module docs; both variants share the embedded template body.
pub(crate) fn render_provision_script(
    cfg: &ProvisionConfig,
    shadow_b64: &str,
    user_uuid: &str,
    is_postinstall: bool,
) -> String {
    let mut preamble = String::new();
    if is_postinstall {
        preamble.push_str("TARGET_ARG=\"${3:-/}\"\n");
        preamble.push_str("SCRIPT_DIR=\"$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\"\n");
        preamble.push_str("GT_SRC=\"$SCRIPT_DIR/guest-tools\"\n");
        preamble.push_str("GT_PREFIX=\"\"\n");
    } else {
        preamble.push_str("TARGET_ARG=\"${1:-}\"\n");
        preamble.push_str("SCRIPT_DIR=\"$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\"\n");
        preamble.push_str("GT_SRC=\"$SCRIPT_DIR\"\n");
        preamble.push_str("GT_PREFIX=\"gt-\"\n");
    }
    preamble.push_str(&format!(
        "ACCOUNT={}\n",
        crate::args::shell_quote_str(&cfg.account_name)
    ));
    preamble.push_str(&format!(
        "FULL_NAME={}\n",
        crate::args::shell_quote_str(&cfg.full_name)
    ));
    preamble.push_str(&format!(
        "APPEARANCE={}\n",
        crate::args::shell_quote_str(cfg.appearance.as_str())
    ));
    preamble.push_str(&format!("USER_UID={PROVISION_USER_UID}\n"));
    preamble.push_str(&format!("USER_GID={PROVISION_USER_GID}\n"));
    preamble.push_str(&format!(
        "USER_UUID={}\n",
        crate::args::shell_quote_str(user_uuid)
    ));
    preamble.push_str(&format!(
        "SHADOW_B64={}\n",
        crate::args::shell_quote_str(shadow_b64)
    ));
    preamble.push_str(&format!(
        "SERIAL_MARKER={}\n",
        crate::args::shell_quote_str(PROVISION_SERIAL_READY_MARKER)
    ));

    let live_root_guard = if is_postinstall {
        "        # Only allow live \"/\" when running inside a booted macOS system (bootinstalld),\n        # never inside macOS Recovery / Installer Base System (which contains /System/Installation/CDIS).\n        if [ \"$cand\" = \"/\" ] && [ ! -d \"/System/Installation/CDIS\" ] && [ -d \"/private/var/db/dslocal/nodes/Default\" ]; then\n            echo \"\"\n            return 0\n        fi\n"
    } else {
        ""
    };
    let user_plist_xml = render_local_user_plist_xml(cfg, shadow_b64, user_uuid);

    // The Go replacer substitutes both placeholders in a single pass; the
    // two inserted texts contain neither placeholder, so sequential
    // replacement is equivalent here.
    let body = TEMPLATE.replace("\r\n", "\n");
    body.replace("__REIMS_PREAMBLE__", &preamble)
        .replace("__REIMS_LIVE_ROOT_GUARD__", live_root_guard)
        .replace("__REIMS_USER_PLIST_XML__", &user_plist_xml)
}

/// Builds the dslocal user plist XML directly (rather than in shell) so
/// special printable-ASCII characters in the full name (`$`, `` ` ``,
/// `\`, `&`, …) are XML-escaped and never subject to shell expansion.
fn render_local_user_plist_xml(cfg: &ProvisionConfig, shadow_b64: &str, user_uuid: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n  \
         <key>ShadowHashData</key>\n  \
         <array>\n    \
         <data>{shadow_b64}</data>\n  \
         </array>\n  \
         <key>authentication_authority</key>\n  \
         <array>\n    \
         <string>;ShadowHash;HASHLIST:&lt;SALTED-SHA512-PBKDF2&gt;</string>\n  \
         </array>\n  \
         <key>generateduid</key>\n  \
         <array>\n    \
         <string>{user_uuid}</string>\n  \
         </array>\n  \
         <key>gid</key>\n  \
         <array>\n    \
         <string>{PROVISION_USER_GID}</string>\n  \
         </array>\n  \
         <key>home</key>\n  \
         <array>\n    \
         <string>/Users/{}</string>\n  \
         </array>\n  \
         <key>name</key>\n  \
         <array>\n    \
         <string>{}</string>\n  \
         </array>\n  \
         <key>passwd</key>\n  \
         <array>\n    \
         <string>********</string>\n  \
         </array>\n  \
         <key>realname</key>\n  \
         <array>\n    \
         <string>{}</string>\n  \
         </array>\n  \
         <key>shell</key>\n  \
         <array>\n    \
         <string>/bin/zsh</string>\n  \
         </array>\n  \
         <key>uid</key>\n  \
         <array>\n    \
         <string>{PROVISION_USER_UID}</string>\n  \
         </array>\n\
         </dict>\n\
         </plist>",
        cfg.account_name,
        cfg.account_name,
        xml_escape_text(&cfg.full_name),
    )
}

/// Escapes text for XML exactly like Go's `xml.EscapeText`: the five
/// markup characters plus tab/LF/CR as numeric references.
fn xml_escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{render_provision_script, xml_escape_text};
    use crate::provision::{ProvisionAppearance, ProvisionConfig};

    fn sample_config() -> ProvisionConfig {
        ProvisionConfig {
            full_name: String::from("Reims Test User"),
            account_name: String::from("reimstest"),
            password: String::from("MyTestPass!99"),
            appearance: ProvisionAppearance::Dark,
            sla_accepted: true,
        }
    }

    const SHADOW_B64: &str = "Ymxpc3QwMA==";
    const UUID: &str = "11111111-2222-4333-8444-555555555555";

    #[test]
    fn offline_variant_targets_data_volume_and_never_live_root() {
        let script = render_provision_script(&sample_config(), SHADOW_B64, UUID, false);
        assert!(script.starts_with("#!/bin/sh\nset -eu\n"));
        assert!(script.contains("TARGET_ARG=\"${1:-}\""));
        assert!(
            !script.contains("[ \"$cand\" = \"/\" ]"),
            "offline script must never treat '/' as a live target"
        );
        assert!(script.contains("diskutil apfs list"));
        assert!(
            script.contains("private/var/db/dslocal/nodes/Default"),
            "offline script locates the Data dslocal node"
        );
        assert!(script.contains("REIMS_PROVISION_ADMIN_FAILED"));
        assert!(script.contains("chmod 600 \"$USER_PLIST\""));
        assert!(script.contains("DidSeeAppearance"));
        assert!(script.contains("DidSeeTrueTone"));
        assert!(script.contains("APPEARANCE='dark'"));
        assert!(script.contains(&format!("<data>{SHADOW_B64}</data>")));
        assert!(!script.contains("MyTestPass!99"), "no plaintext password");
        assert!(!script.contains("__REIMS_"), "placeholders all substituted");
    }

    #[test]
    fn postinstall_variant_allows_live_root_with_jxa() {
        let script = render_provision_script(&sample_config(), SHADOW_B64, UUID, true);
        assert!(script.contains("TARGET_ARG=\"${3:-/}\""));
        assert!(script.contains("[ \"$cand\" = \"/\" ]"));
        assert!(script.contains("/System/Installation/CDIS"));
        assert!(script.contains("ObjC.import('OpenDirectory')"));
        assert!(script.contains("dseditgroup"));
        assert!(script.contains("REIMS_PROVISION_BOOT_OK"));
        assert!(!script.contains("MyTestPass!99"));
        assert!(!script.contains("__REIMS_"));
        // Both variants must not weaken the guest account.
        for forbidden in ["NOPASSWD", "kcpassword", "dscl -f", "/dev/cu.serial"] {
            assert!(
                !script.contains(forbidden),
                "postinstall contains {forbidden}"
            );
        }
    }

    #[test]
    fn special_characters_are_escaped_for_shell_and_xml() {
        let mut config = sample_config();
        config.full_name = String::from("O'Brien $ `x` \\ & <tag>");
        let script = render_provision_script(&config, SHADOW_B64, UUID, false);
        // Shell single-quoting (close-escape-reopen for the apostrophe).
        assert!(script.contains("FULL_NAME='O'\\''Brien $ `x` \\ & <tag>'"));
        // XML escaping inside the embedded user plist.
        assert!(script.contains("O&#39;Brien $ `x` \\ &amp; &lt;tag&gt;"));
    }

    #[test]
    fn xml_escape_matches_go_escape_text() {
        assert_eq!(
            xml_escape_text("<a & \"b\" 'c'>\t\n\r"),
            "&lt;a &amp; &#34;b&#34; &#39;c&#39;&gt;&#x9;&#xA;&#xD;"
        );
        assert_eq!(xml_escape_text("plain"), "plain");
    }
}
