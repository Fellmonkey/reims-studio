//! Shared application identity helpers for host integration.
//!
//! The Wayland backend names application surfaces with the same `app_id`
//! that the Linux `.desktop` shortcut file uses as its base name, so the
//! compositor can match a window to its launcher entry. Both callers use
//! [`desktop_app_id`] and [`sanitize_app_id_part`] from this module.

/// Maximum length of one sanitized app-id part in bytes.
pub const MAX_APP_ID_PART_BYTES: usize = 128;

/// Keeps only characters valid in a desktop file id (ASCII alphanumerics,
/// `.`, `-` and `_`), replacing any other run with a single `-`.
#[must_use]
pub fn sanitize_app_id_part(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        } else {
            pending_dash = true;
        }
        if out.len() >= MAX_APP_ID_PART_BYTES {
            break;
        }
    }
    out
}

/// Builds the host desktop `app_id` for an application entry.
///
/// The identifier is `reims-<sanitized bundle>`; windows without a bundle
/// fall back to `reims-app-<sanitized app>` and finally `reims-app`. The
/// same value is the Wayland `app_id`, the `StartupWMClass` and the base
/// name of the Linux `.desktop` file (`<app_id>.desktop`).
#[must_use]
pub fn desktop_app_id(bundle: Option<&str>, app: Option<&str>) -> String {
    let bundle_part = bundle.map(sanitize_app_id_part).unwrap_or_default();
    if !bundle_part.is_empty() {
        return format!("reims-{bundle_part}");
    }
    let app_part = app.map(sanitize_app_id_part).unwrap_or_default();
    if !app_part.is_empty() {
        return format!("reims-app-{app_part}");
    }
    String::from("reims-app")
}

#[cfg(test)]
mod tests {
    use super::{MAX_APP_ID_PART_BYTES, desktop_app_id, sanitize_app_id_part};

    #[test]
    fn shared_sanitizer_matches_the_wayland_contract() {
        assert_eq!(sanitize_app_id_part("com.apple.Safari"), "com.apple.Safari");
        assert_eq!(
            sanitize_app_id_part("com.example.My App!"),
            "com.example.My-App"
        );
        assert_eq!(sanitize_app_id_part("a///b..c"), "a-b..c");
        assert_eq!(sanitize_app_id_part("   "), "");
        assert_eq!(sanitize_app_id_part(""), "");
    }

    #[test]
    fn desktop_app_id_prefers_bundle_then_app_then_fallback() {
        assert_eq!(
            desktop_app_id(Some("com.apple.Safari"), Some("Safari")),
            "reims-com.apple.Safari"
        );
        assert_eq!(
            desktop_app_id(Some(""), Some("Messages")),
            "reims-app-Messages"
        );
        assert_eq!(desktop_app_id(Some(""), Some("")), "reims-app");
        assert_eq!(desktop_app_id(None, None), "reims-app");
        assert_eq!(
            desktop_app_id(Some("   "), Some("Notes")),
            "reims-app-Notes"
        );
        assert_eq!(
            desktop_app_id(Some("com.apple.Safari"), Some("Other")),
            desktop_app_id(Some("com.apple.Safari"), Some("Different")),
            "the bundle decides the id when present"
        );
    }

    #[test]
    fn rtl_unicode_and_special_names_sanitize_to_desktop_safe_parts() {
        assert_eq!(sanitize_app_id_part("مرحبا"), "");
        assert_eq!(sanitize_app_id_part("微信"), "");
        assert_eq!(sanitize_app_id_part("Safari — 浏览器"), "Safari");
        assert_eq!(sanitize_app_id_part("Safari Pro 浏览器"), "Safari-Pro");
        assert_eq!(
            desktop_app_id(Some("مرحبا"), Some("مرحبا")),
            "reims-app",
            "non-ASCII names fall back to the bare app id"
        );
        assert_eq!(
            desktop_app_id(Some("com.example.微信"), Some("微信")),
            "reims-com.example."
        );
        for raw in [
            "../../etc/passwd",
            "/absolute/path",
            r"C:\Windows\System32",
            "..",
            ".",
            "a b\tc",
            "Name=evil\nExec=/bin/sh",
            "icon\r\nExec=/bin/sh",
            "a;rm -rf /",
            "$(id)",
            "`id`",
        ] {
            let part = sanitize_app_id_part(raw);
            assert!(
                part.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')),
                "{raw:?} -> {part:?}"
            );
            assert!(!part.contains('/') && !part.contains('\\'), "{part}");
            let id = desktop_app_id(Some(raw), Some(raw));
            assert!(id.starts_with("reims-"), "{id}");
            assert!(
                id.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_')),
                "{id}"
            );
            assert!(!id.contains('/') && !id.contains('\\') && !id.contains(char::is_control));
        }
    }

    #[test]
    fn long_names_are_capped_at_the_part_limit() {
        let long = "a".repeat(500);
        let part = sanitize_app_id_part(&long);
        assert_eq!(part.len(), MAX_APP_ID_PART_BYTES);
        let mixed = "ab-".repeat(200);
        assert!(sanitize_app_id_part(&mixed).len() <= MAX_APP_ID_PART_BYTES + 1);
        let id = desktop_app_id(Some(&long), None);
        assert!(id.len() <= MAX_APP_ID_PART_BYTES + "reims-".len());
    }
}
