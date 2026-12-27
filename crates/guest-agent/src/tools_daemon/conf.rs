//! The root-only daemon conf: the same flat `key=value` shape the user copy
//! speaks, read from `/Library/Application Support/Reims/guest-tools/`.

use std::path::Path;

use crate::update::{GuestToolsConf, parse_conf};

/// The daemon's view of the root conf. Every field is optional in the file;
/// the daemon refuses to install anything without host, port and token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DaemonConf {
    /// Bridge host the guest reaches the launcher on.
    pub host: Option<String>,
    /// Bridge port.
    pub port: Option<u16>,
    /// Bridge bearer token (`/tools` and the clipboard routes).
    pub token: Option<String>,
    /// The VM's guest-tools switch; absent reads as on.
    pub enabled: Option<bool>,
    /// Lowest console uid treated as a user.
    pub min_uid: Option<u32>,
    /// Whether the root package helper polls `/apps/root/poll`.
    pub pkg_helper: Option<bool>,
    /// Optional explicit share root of the console user.
    pub share_root: Option<String>,
}

impl DaemonConf {
    /// Parses the flat conf (unknown keys ignored, malformed values
    /// absent).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let GuestToolsConf {
            host,
            port,
            token,
            enabled,
            clipboard_max_bytes: _,
            min_uid,
            pkg_helper,
            share_root,
        } = parse_conf(text);
        Self {
            host,
            port,
            token,
            enabled,
            min_uid,
            pkg_helper,
            share_root,
        }
    }

    /// Reads the conf at `path`; a missing file is `Ok(None)` (the daemon
    /// then idles instead of crashing on a half-installed payload).
    ///
    /// # Errors
    ///
    /// Returns the I/O error for anything but a missing file, and refuses a
    /// conf readable by group/world on Unix (it holds the bearer token).
    pub fn load(path: &Path) -> Result<Option<Self>, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(metadata) = std::fs::metadata(path)
                && metadata.permissions().mode() & 0o077 != 0
            {
                return Err(format!(
                    "{} is not root-only (mode {:o}); refusing to read the token",
                    path.display(),
                    metadata.permissions().mode() & 0o777
                ));
            }
        }
        Ok(Some(Self::parse(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::DaemonConf;

    #[test]
    fn parses_the_root_conf_keys() {
        let conf = DaemonConf::parse(
            "host=10.0.2.2\nport=8080\ntoken=abc\nenabled=false\nmin_uid=501\npkg_helper=1\nshare_root=/Users/me/ReimsShare\n",
        );
        assert_eq!(conf.host.as_deref(), Some("10.0.2.2"));
        assert_eq!(conf.port, Some(8080));
        assert_eq!(conf.token.as_deref(), Some("abc"));
        assert_eq!(conf.enabled, Some(false));
        assert_eq!(conf.min_uid, Some(501));
        assert_eq!(conf.pkg_helper, Some(true));
        assert_eq!(conf.share_root.as_deref(), Some("/Users/me/ReimsShare"));
        assert_eq!(DaemonConf::parse("pkg_helper=0").pkg_helper, Some(false));
        assert_eq!(DaemonConf::parse("pkg_helper=maybe").pkg_helper, None);
        assert_eq!(DaemonConf::parse(""), DaemonConf::default());
    }

    #[test]
    fn a_missing_conf_is_not_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            DaemonConf::load(&dir.path().join("absent.conf")).expect("missing is none"),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_group_readable_conf_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("guest-tools.conf");
        std::fs::write(&path, "token=secret\n").expect("conf");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(DaemonConf::load(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        assert!(DaemonConf::load(&path).expect("root-only").is_some());
    }
}
