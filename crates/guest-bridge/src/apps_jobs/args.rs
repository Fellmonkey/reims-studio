//! Argument and envelope validation for the app-jobs channels.
//!
//! Every operator argument object is re-validated here before a job can
//! enter a channel queue: the host allowlist and the strict field schemas
//! live on the bridge side of the protocol, so a malformed job never
//! reaches the guest agent.

use serde::Deserialize;
use serde_json::Value;

/// Maximum length of a bundle identifier or app name string.
pub(crate) const MAX_BUNDLE_BYTES: usize = 128;
/// Maximum length of a host path string.
pub(crate) const MAX_PATH_BYTES: usize = 4096;
/// Maximum number of bundle filters in a `list_apps` request.
pub(crate) const MAX_BUNDLE_FILTERS: usize = 64;
/// Maximum number of icons a `list_apps` request may ask for.
pub(crate) const MAX_ICONS_LIMIT: u32 = 48;

/// Validation failure for one job argument object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArgError(pub(crate) String);

impl ArgError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// True when `value` is a non-empty single-line string within `max` bytes.
pub(crate) fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// True for the canonical lowercase UUID v4 shape (`8-4-4-4-12` with the
/// version nibble `4` and the RFC 4122 variant bits).
pub(crate) fn is_uuid_v4_lower(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            14 => {
                if *byte != b'4' {
                    return false;
                }
            }
            19 => {
                if !matches!(*byte, b'8' | b'9' | b'a' | b'b') {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase() {
                    return false;
                }
            }
        }
    }
    true
}

/// True when `value` is a canonical 64-character lowercase SHA-256 hex
/// digest.
pub(crate) fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// True when `name` is a single path segment safe for `.apps-inbox`:
/// non-empty, at most 255 bytes, not `.`/`..`, no separators or control
/// characters.
pub(crate) fn valid_inbox_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

/// Validates the staged inbox path shape `.apps-inbox/<uuid-v4>/<name>`
/// with the extension required by the job kind.
pub(crate) fn valid_inbox_path(path: &str, suffix: &str) -> bool {
    if path.contains('\0') || path.contains('\\') {
        return false;
    }
    let mut parts = path.split('/');
    let Some(root) = parts.next() else {
        return false;
    };
    let Some(uuid) = parts.next() else {
        return false;
    };
    let Some(name) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    root == ".apps-inbox"
        && is_uuid_v4_lower(uuid)
        && valid_inbox_name(name)
        && name.ends_with(suffix)
        && name.len() > suffix.len()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAppsArgs {
    with_icons: bool,
    #[serde(default)]
    icon_size: Option<u32>,
    #[serde(default)]
    max_icons: Option<u32>,
    #[serde(default)]
    bundles: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LaunchArgs {
    #[serde(default)]
    bundle: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallArgs {
    path: String,
    kind: String,
    sha256: String,
    replace: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallPkgArgs {
    path: String,
    sha256: String,
    replace: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UninstallArgs {
    bundle: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RaiseWindowArgs {
    pid: i32,
    #[serde(default)]
    window_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResizeWindowArgs {
    pid: i32,
    window_id: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

fn parse_args<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, ArgError> {
    if !args.is_object() {
        return Err(ArgError::new("args must be an object"));
    }
    serde_json::from_value(args.clone()).map_err(|error| ArgError::new(error.to_string()))
}

/// Validates one argument object against the strict schema of `op`.
pub(crate) fn validate_args(op: crate::AppOp, args: &Value) -> Result<(), ArgError> {
    use crate::AppOp;
    match op {
        AppOp::ListApps => {
            let parsed: ListAppsArgs = parse_args(args)?;
            if let Some(size) = parsed.icon_size
                && size != 256
            {
                return Err(ArgError::new("icon_size must be 256"));
            }
            if let Some(max) = parsed.max_icons
                && max > MAX_ICONS_LIMIT
            {
                return Err(ArgError::new("max_icons must be at most 48"));
            }
            if let Some(bundles) = &parsed.bundles {
                if bundles.len() > MAX_BUNDLE_FILTERS {
                    return Err(ArgError::new("bundles filter must have at most 64 entries"));
                }
                if bundles
                    .iter()
                    .any(|bundle| !valid_text(bundle, MAX_BUNDLE_BYTES))
                {
                    return Err(ArgError::new("bundle filter entry out of limits"));
                }
            }
            let _ = parsed.with_icons;
            Ok(())
        }
        AppOp::Launch => {
            let parsed: LaunchArgs = parse_args(args)?;
            match (&parsed.bundle, &parsed.path) {
                (Some(bundle), None) => {
                    if valid_text(bundle, MAX_BUNDLE_BYTES) {
                        Ok(())
                    } else {
                        Err(ArgError::new("bundle out of limits"))
                    }
                }
                (None, Some(path)) => {
                    if valid_text(path, MAX_PATH_BYTES)
                        && path.starts_with('/')
                        && path.ends_with(".app")
                        && !path.split('/').any(|part| part == "..")
                    {
                        Ok(())
                    } else {
                        Err(ArgError::new(
                            "path must be an absolute .app path without ..",
                        ))
                    }
                }
                _ => Err(ArgError::new("exactly one of bundle or path is required")),
            }
        }
        AppOp::Install => {
            let parsed: InstallArgs = parse_args(args)?;
            let suffix = match parsed.kind.as_str() {
                "dmg" => ".dmg",
                "app" => ".app",
                _ => return Err(ArgError::new("kind must be dmg or app on the user channel")),
            };
            if !valid_inbox_path(&parsed.path, suffix) {
                return Err(ArgError::new("invalid staged path"));
            }
            if !is_sha256_hex(&parsed.sha256) {
                return Err(ArgError::new("sha256 must be 64 lowercase hex characters"));
            }
            let _ = parsed.replace;
            Ok(())
        }
        AppOp::InstallPkg => {
            let parsed: InstallPkgArgs = parse_args(args)?;
            if !valid_inbox_path(&parsed.path, ".pkg") {
                return Err(ArgError::new("invalid staged .pkg path"));
            }
            if !is_sha256_hex(&parsed.sha256) {
                return Err(ArgError::new("sha256 must be 64 lowercase hex characters"));
            }
            let _ = parsed.replace;
            Ok(())
        }
        AppOp::Uninstall => {
            let parsed: UninstallArgs = parse_args(args)?;
            if valid_text(&parsed.bundle, MAX_BUNDLE_BYTES) {
                Ok(())
            } else {
                Err(ArgError::new("bundle out of limits"))
            }
        }
        AppOp::RaiseWindow => {
            let parsed: RaiseWindowArgs = parse_args(args)?;
            if parsed.pid <= 0 {
                return Err(ArgError::new("pid must be positive"));
            }
            if parsed.window_id == Some(0) {
                return Err(ArgError::new("window_id must be positive"));
            }
            Ok(())
        }
        AppOp::ResizeWindow => {
            let parsed: ResizeWindowArgs = parse_args(args)?;
            if parsed.pid <= 0 || parsed.window_id == 0 {
                return Err(ArgError::new("pid and window_id must be positive"));
            }
            if !(64..=8192).contains(&parsed.w) || !(64..=8192).contains(&parsed.h) {
                return Err(ArgError::new("w and h must be in 64..=8192"));
            }
            let _ = (parsed.x, parsed.y);
            Ok(())
        }
        AppOp::ShrinkPreflight | AppOp::Shrink => {
            let _: EmptyArgs = parse_args(args)?;
            Ok(())
        }
    }
}

/// Validates the optional `error.detail` value: it must be a JSON object
/// whose compact serialization is at most [`crate::MAX_APPS_ERROR_DETAIL_BYTES`].
pub(crate) fn validate_error_detail(detail: &Value) -> bool {
    if !detail.is_object() {
        return false;
    }
    serde_json::to_string(detail).is_ok_and(|text| text.len() <= crate::MAX_APPS_ERROR_DETAIL_BYTES)
}

/// Validates one guest error payload's message and detail.
pub(crate) fn validate_error_payload(
    code: crate::AppErrorCode,
    message: &str,
    detail: Option<&Value>,
) -> bool {
    let _ = code;
    if message.is_empty()
        || message.len() > crate::MAX_APPS_ERROR_MESSAGE_BYTES
        || message.chars().any(char::is_control)
    {
        return false;
    }
    detail.is_none_or(validate_error_detail)
}
