//! Wire types and strict validation for the app-jobs protocol.
//!
//! Mirrors the host bridge schemas without sharing code: inbound job
//! envelopes are re-validated, operator arguments decoded into typed
//! requests, and outbound result envelopes sanitized and size-checked
//! before posting.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::apps::staging;

/// Maximum accepted job body from a poll.
pub const MAX_JOB_BYTES: usize = 64 * 1024;
/// Maximum result envelope body accepted by the bridge.
pub const MAX_RESULT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum serialized result object for operations other than `list_apps`.
pub const MAX_SMALL_RESULT_BYTES: usize = 64 * 1024;
/// Maximum byte length of an error message.
pub const MAX_ERROR_MESSAGE_BYTES: usize = 1024;
/// Maximum compact byte length of an error detail object.
pub const MAX_ERROR_DETAIL_BYTES: usize = 8 * 1024;
/// Maximum app entries in a `list_apps` result.
pub const MAX_APPS: usize = 512;
/// Maximum icons returned by one `list_apps` call.
pub const MAX_ICONS: usize = 48;
/// Maximum encoded PNG icon size.
pub const MAX_ICON_BYTES: usize = 65_536;
/// Maximum base64 length of a 64 KiB icon.
pub const MAX_ICON_BASE64_BYTES: usize = 87_384;
/// Maximum bundle identifier / app name bytes.
pub const MAX_BUNDLE_BYTES: usize = 128;
/// Maximum path bytes.
pub const MAX_PATH_BYTES: usize = 4096;
/// Maximum bundle filter entries.
pub const MAX_BUNDLE_FILTERS: usize = 64;

/// Protocol error codes from the app-jobs contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// No x86_64 slice in the app executable.
    UnsupportedArch,
    /// A path failed validation.
    InvalidPath,
    /// Staged file hash mismatch.
    HashMismatch,
    /// Invalid bundle or disk image contents.
    InvalidBundle,
    /// App, window or file not found.
    NotFound,
    /// App already installed with `replace=false`.
    AlreadyExists,
    /// Uninstall target not managed.
    NotManaged,
    /// Administrator rights or helper required.
    NeedsElevation,
    /// Accessibility permission required.
    NeedsAccessibility,
    /// No Aqua session.
    NoAquaSession,
    /// Guest-side operation timeout.
    Timeout,
    /// Resource busy.
    Busy,
    /// Size limit exceeded.
    TooLarge,
    /// Operation unsupported.
    Unsupported,
    /// Other failure.
    Failed,
}

impl ErrorCode {
    /// Wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedArch => "UnsupportedArch",
            Self::InvalidPath => "InvalidPath",
            Self::HashMismatch => "HashMismatch",
            Self::InvalidBundle => "InvalidBundle",
            Self::NotFound => "NotFound",
            Self::AlreadyExists => "AlreadyExists",
            Self::NotManaged => "NotManaged",
            Self::NeedsElevation => "NeedsElevation",
            Self::NeedsAccessibility => "NeedsAccessibility",
            Self::NoAquaSession => "NoAquaSession",
            Self::Timeout => "Timeout",
            Self::Busy => "Busy",
            Self::TooLarge => "TooLarge",
            Self::Unsupported => "Unsupported",
            Self::Failed => "Failed",
        }
    }
}

/// Structured guest error before envelope encoding.
#[derive(Debug, Clone, PartialEq)]
pub struct GuestError {
    /// Protocol error code.
    pub code: ErrorCode,
    /// English message (sanitized on encoding).
    pub message: String,
    /// Optional detail object.
    pub detail: Option<Value>,
}

impl GuestError {
    /// Creates an error without detail.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    /// Adds a detail object.
    #[must_use]
    pub fn with_detail(mut self, detail: Value) -> Self {
        self.detail = Some(detail);
        self
    }

    /// `InvalidPath` with the offending path.
    #[must_use]
    pub fn invalid_path(path: &str) -> Self {
        Self::new(ErrorCode::InvalidPath, "staged or target path is invalid")
            .with_detail(json!({"path": path}))
    }

    /// `NeedsElevation` for a `.pkg` on the user channel.
    #[must_use]
    pub fn helper_unavailable() -> Self {
        Self::new(
            ErrorCode::NeedsElevation,
            "package installation needs the guest package helper",
        )
        .with_detail(json!({"reason": "helper_unavailable", "helper": "studio.reims.guest-tools"}))
    }

    /// `Unsupported` for an operation outside the channel allowlist.
    #[must_use]
    pub fn unsupported(op: &str) -> Self {
        Self::new(
            ErrorCode::Unsupported,
            "operation is not supported by this guest channel",
        )
        .with_detail(json!({"op": sanitize_text(op, 64)}))
    }

    /// `NeedsAccessibility` carrying the pid.
    #[must_use]
    pub fn needs_accessibility(pid: i32) -> Self {
        Self::new(
            ErrorCode::NeedsAccessibility,
            "Accessibility permission is required to control that window",
        )
        .with_detail(json!({"pid": pid}))
    }

    /// `NotFound` carrying the requested bundle.
    #[must_use]
    pub fn not_found_bundle(bundle: &str) -> Self {
        Self::new(
            ErrorCode::NotFound,
            "application was not found in the guest",
        )
        .with_detail(json!({"bundle": bundle}))
    }

    /// `Busy` for a contended guest resource.
    #[must_use]
    pub fn busy(op: &str) -> Self {
        Self::new(ErrorCode::Busy, "the guest is busy with another operation")
            .with_detail(json!({"op": op}))
    }

    /// `Failed` with a short stage tag.
    #[must_use]
    pub fn failed(stage: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Failed, message).with_detail(json!({"stage": stage}))
    }
}

fn args_error(message: impl Into<String>) -> GuestError {
    GuestError::new(ErrorCode::Failed, "invalid job arguments")
        .with_detail(json!({"stage": "args", "reason": sanitize_text(&message.into(), 200)}))
}

/// Removes control characters and truncates to at most `max_bytes` on a
/// UTF-8 boundary.
#[must_use]
pub fn sanitize_text(value: &str, max_bytes: usize) -> String {
    let filtered: String = value.chars().filter(|ch| !ch.is_control()).collect();
    if filtered.len() <= max_bytes {
        return filtered;
    }
    let mut end = max_bytes;
    while end > 0 && !filtered.is_char_boundary(end) {
        end -= 1;
    }
    filtered[..end].to_owned()
}

/// True for a canonical lowercase UUID v4.
#[must_use]
pub fn is_uuid_v4_lower(value: &str) -> bool {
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

/// True for a 64-character lowercase SHA-256 hex digest.
#[must_use]
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// Inbound envelope fields shared by both channels.
#[derive(Debug, Clone, PartialEq)]
pub struct InboundJob {
    /// Job id.
    pub id: String,
    /// Operation name as received.
    pub op: String,
    /// Argument object as received.
    pub args: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJobEnvelope {
    v: u32,
    id: String,
    op: String,
    args: Value,
    ttl_ms: u64,
    lease_ms: u64,
    created_ms: u64,
}

/// Parses and validates a poll response body. Rejects oversized bodies,
/// unknown fields, the wrong schema version, malformed job ids and
/// non-object arguments.
///
/// # Errors
///
/// Returns a short static reason when the body is not a valid job.
pub fn parse_job_envelope(body: &[u8]) -> Result<InboundJob, &'static str> {
    if body.len() > MAX_JOB_BYTES {
        return Err("job body too large");
    }
    let raw: RawJobEnvelope = serde_json::from_slice(body).map_err(|_| "bad job json")?;
    if raw.v != 1 {
        return Err("bad job version");
    }
    if !is_uuid_v4_lower(&raw.id) {
        return Err("bad job id");
    }
    if !valid_text(&raw.op, 64) {
        return Err("bad job op");
    }
    if !raw.args.is_object() {
        return Err("job args must be an object");
    }
    if raw.ttl_ms == 0 || raw.lease_ms == 0 || raw.lease_ms > raw.ttl_ms {
        return Err("bad job timing");
    }
    let _ = raw.created_ms;
    Ok(InboundJob {
        id: raw.id,
        op: raw.op,
        args: raw.args,
    })
}

/// Decoded `list_apps` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListAppsArgs {
    /// Whether to extract icons.
    pub with_icons: bool,
    /// Maximum number of icons to return.
    pub max_icons: u32,
    /// Optional bundle identifier filter.
    pub bundles: Option<Vec<String>>,
}

/// Decoded `launch` target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchTarget {
    /// Launch by bundle identifier.
    Bundle(String),
    /// Launch by absolute `.app` path.
    Path(String),
}

/// Decoded `launch` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchArgs {
    /// What to launch.
    pub target: LaunchTarget,
}

/// Install kind on the user channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    /// Disk image.
    Dmg,
    /// Staged app bundle directory.
    App,
    /// Package installer (must be answered with `NeedsElevation`).
    Pkg,
}

impl InstallKind {
    /// Expected staged suffix.
    #[must_use]
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Dmg => ".dmg",
            Self::App => ".app",
            Self::Pkg => ".pkg",
        }
    }
}

/// Decoded `install` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallArgs {
    /// Relative staged path.
    pub path: String,
    /// Install kind.
    pub kind: InstallKind,
    /// Expected SHA-256 of the staged file.
    pub sha256: String,
    /// Whether to replace an existing app.
    pub replace: bool,
}

/// Decoded `uninstall` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallArgs {
    /// Bundle identifier to remove.
    pub bundle: String,
}

/// Decoded `raise_window` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaiseWindowArgs {
    /// Target process id.
    pub pid: i32,
    /// Optional window id.
    pub window_id: Option<u32>,
}

/// Decoded `resize_window` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResizeWindowArgs {
    /// Target process id.
    pub pid: i32,
    /// Required window id.
    pub window_id: u32,
    /// Target left edge in points.
    pub x: i32,
    /// Target top edge in points.
    pub y: i32,
    /// Target width in points.
    pub w: i32,
    /// Target height in points.
    pub h: i32,
}

/// Decoded user-channel job.
#[derive(Debug, Clone, PartialEq)]
pub enum UserJob {
    /// Enumerate installed apps.
    ListApps(ListAppsArgs),
    /// Launch an app.
    Launch(LaunchArgs),
    /// Install a staged `.dmg`/`.app`.
    Install(InstallArgs),
    /// Move a managed bundle to the Trash.
    Uninstall(UninstallArgs),
    /// Raise an app window.
    RaiseWindow(RaiseWindowArgs),
    /// Resize an app window.
    ResizeWindow(ResizeWindowArgs),
    /// Report disk/APFS trim state.
    ShrinkPreflight,
    /// Trim free APFS blocks.
    Shrink,
}

impl UserJob {
    /// Wire op name.
    #[must_use]
    pub fn op_name(&self) -> &'static str {
        match self {
            Self::ListApps(_) => "list_apps",
            Self::Launch(_) => "launch",
            Self::Install(_) => "install",
            Self::Uninstall(_) => "uninstall",
            Self::RaiseWindow(_) => "raise_window",
            Self::ResizeWindow(_) => "resize_window",
            Self::ShrinkPreflight => "shrink_preflight",
            Self::Shrink => "shrink",
        }
    }
}

/// Decoded root-channel package arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPkgArgs {
    /// Relative staged `.pkg` path.
    pub path: String,
    /// Expected SHA-256.
    pub sha256: String,
    /// Whether to replace an existing bundle.
    pub replace: bool,
}

/// Decoded root-channel job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootJob {
    /// Install a staged `.pkg` with the system installer.
    InstallPkg(InstallPkgArgs),
}

impl RootJob {
    /// Wire op name.
    #[must_use]
    pub fn op_name(&self) -> &'static str {
        match self {
            Self::InstallPkg(_) => "install_pkg",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawListApps {
    #[serde(default)]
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
struct RawLaunch {
    #[serde(default)]
    bundle: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInstall {
    path: String,
    kind: String,
    sha256: String,
    replace: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInstallPkg {
    path: String,
    sha256: String,
    replace: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUninstall {
    bundle: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRaise {
    pid: i32,
    #[serde(default)]
    window_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResize {
    pid: i32,
    window_id: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEmpty {}

fn decode<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, GuestError> {
    if !args.is_object() {
        return Err(args_error("args must be an object"));
    }
    serde_json::from_value(args.clone()).map_err(|error| args_error(error.to_string()))
}

fn validate_install_path(path: &str, suffix: &str) -> Result<(), GuestError> {
    let parsed = staging::parse_inbox_path(path).map_err(|_| GuestError::invalid_path(path))?;
    if !parsed.name.ends_with(suffix) || parsed.name.len() <= suffix.len() {
        return Err(GuestError::invalid_path(path));
    }
    Ok(())
}

/// Decodes one user-channel job with the channel allowlist and arg schemas.
///
/// # Errors
///
/// Returns `Unsupported` for an operation outside the allowlist and the
/// appropriate protocol error for invalid arguments.
pub fn decode_user_job(inbound: &InboundJob) -> Result<UserJob, GuestError> {
    match inbound.op.as_str() {
        "list_apps" => {
            let raw: RawListApps = decode(&inbound.args)?;
            if let Some(size) = raw.icon_size
                && size != 256
            {
                return Err(args_error("icon_size must be 256"));
            }
            let max_icons_limit = u32::try_from(MAX_ICONS).unwrap_or(u32::MAX);
            let max_icons = raw.max_icons.unwrap_or(max_icons_limit);
            if max_icons > max_icons_limit {
                return Err(args_error("max_icons must be at most 48"));
            }
            if let Some(bundles) = &raw.bundles {
                if bundles.len() > MAX_BUNDLE_FILTERS {
                    return Err(args_error("bundles filter must have at most 64 entries"));
                }
                if bundles
                    .iter()
                    .any(|bundle| !valid_text(bundle, MAX_BUNDLE_BYTES))
                {
                    return Err(args_error("bundle filter entry out of limits"));
                }
            }
            Ok(UserJob::ListApps(ListAppsArgs {
                with_icons: raw.with_icons,
                max_icons,
                bundles: raw.bundles,
            }))
        }
        "launch" => {
            let raw: RawLaunch = decode(&inbound.args)?;
            let target = match (raw.bundle, raw.path) {
                (Some(bundle), None) => {
                    if valid_text(&bundle, MAX_BUNDLE_BYTES) {
                        LaunchTarget::Bundle(bundle)
                    } else {
                        return Err(args_error("bundle out of limits"));
                    }
                }
                (None, Some(path)) => {
                    if !valid_text(&path, MAX_PATH_BYTES)
                        || !path.starts_with('/')
                        || !path.ends_with(".app")
                        || path.split('/').any(|part| part == "..")
                    {
                        return Err(GuestError::invalid_path(&path));
                    }
                    LaunchTarget::Path(path)
                }
                _ => return Err(args_error("exactly one of bundle or path is required")),
            };
            Ok(UserJob::Launch(LaunchArgs { target }))
        }
        "install" => {
            let raw: RawInstall = decode(&inbound.args)?;
            let kind = match raw.kind.as_str() {
                "dmg" => InstallKind::Dmg,
                "app" => InstallKind::App,
                "pkg" => return Err(GuestError::helper_unavailable()),
                _ => return Err(args_error("kind must be dmg, app or pkg")),
            };
            validate_install_path(&raw.path, kind.suffix())?;
            if !is_sha256_hex(&raw.sha256) {
                return Err(args_error("sha256 must be 64 lowercase hex characters"));
            }
            Ok(UserJob::Install(InstallArgs {
                path: raw.path,
                kind,
                sha256: raw.sha256,
                replace: raw.replace,
            }))
        }
        "uninstall" => {
            let raw: RawUninstall = decode(&inbound.args)?;
            if !valid_text(&raw.bundle, MAX_BUNDLE_BYTES) {
                return Err(args_error("bundle out of limits"));
            }
            Ok(UserJob::Uninstall(UninstallArgs { bundle: raw.bundle }))
        }
        "raise_window" => {
            let raw: RawRaise = decode(&inbound.args)?;
            if raw.pid <= 0 || raw.window_id == Some(0) {
                return Err(args_error("pid and window_id must be positive"));
            }
            Ok(UserJob::RaiseWindow(RaiseWindowArgs {
                pid: raw.pid,
                window_id: raw.window_id,
            }))
        }
        "resize_window" => {
            let raw: RawResize = decode(&inbound.args)?;
            if raw.pid <= 0 || raw.window_id == 0 {
                return Err(args_error("pid and window_id must be positive"));
            }
            if !(64..=8192).contains(&raw.w) || !(64..=8192).contains(&raw.h) {
                return Err(args_error("w and h must be in 64..=8192"));
            }
            Ok(UserJob::ResizeWindow(ResizeWindowArgs {
                pid: raw.pid,
                window_id: raw.window_id,
                x: raw.x,
                y: raw.y,
                w: raw.w,
                h: raw.h,
            }))
        }
        "shrink_preflight" => {
            let _: RawEmpty = decode(&inbound.args)?;
            Ok(UserJob::ShrinkPreflight)
        }
        "shrink" => {
            let _: RawEmpty = decode(&inbound.args)?;
            Ok(UserJob::Shrink)
        }
        other => Err(GuestError::unsupported(other)),
    }
}

/// Decodes one root-channel job; only `install_pkg` is allowed.
///
/// # Errors
///
/// Returns `Unsupported` for any other operation and `InvalidPath` or
/// `Failed` for invalid arguments.
pub fn decode_root_job(inbound: &InboundJob) -> Result<RootJob, GuestError> {
    if inbound.op != "install_pkg" {
        return Err(GuestError::unsupported(&inbound.op));
    }
    let raw: RawInstallPkg = decode(&inbound.args)?;
    validate_install_path(&raw.path, ".pkg")?;
    if !is_sha256_hex(&raw.sha256) {
        return Err(args_error("sha256 must be 64 lowercase hex characters"));
    }
    Ok(RootJob::InstallPkg(InstallPkgArgs {
        path: raw.path,
        sha256: raw.sha256,
        replace: raw.replace,
    }))
}

/// Outcome of one executed job.
#[derive(Debug, Clone, PartialEq)]
pub enum JobOutcome {
    /// Success carrying a JSON object.
    Success(Value),
    /// Failure carrying a protocol error.
    Failure(GuestError),
}

impl JobOutcome {
    /// `Success` constructor.
    #[must_use]
    pub fn success(result: Value) -> Self {
        Self::Success(result)
    }

    /// `Failure` constructor.
    #[must_use]
    pub fn failure(error: GuestError) -> Self {
        Self::Failure(error)
    }
}

/// Maximum serialized result object size for `op`.
#[must_use]
pub fn result_size_limit(op: &str) -> usize {
    if op == "list_apps" {
        MAX_RESULT_BYTES - 256
    } else {
        MAX_SMALL_RESULT_BYTES
    }
}

fn sanitize_detail(detail: &Value) -> Option<Value> {
    if !detail.is_object() {
        return None;
    }
    let text = serde_json::to_string(detail).ok()?;
    (text.len() <= MAX_ERROR_DETAIL_BYTES).then(|| detail.clone())
}

/// Encodes the result envelope for `id`, enforcing message/detail and
/// result-size limits. A result that violates its limit becomes a
/// `TooLarge` or `Failed` failure envelope, so the caller always has a
/// valid body to post.
#[must_use]
pub fn encode_result_envelope(id: &str, op: &str, outcome: &JobOutcome) -> String {
    let outcome = match outcome {
        JobOutcome::Success(result) => {
            let size_ok = result.is_object()
                && serde_json::to_vec(result)
                    .is_ok_and(|bytes| bytes.len() <= result_size_limit(op));
            if size_ok {
                Some(outcome.clone())
            } else if result.is_object() {
                Some(JobOutcome::Failure(
                    GuestError::new(ErrorCode::TooLarge, "result exceeds the size limit")
                        .with_detail(json!({"limit": "result"})),
                ))
            } else {
                Some(JobOutcome::Failure(GuestError::failed(
                    "result",
                    "result must be a JSON object",
                )))
            }
        }
        JobOutcome::Failure(_) => Some(outcome.clone()),
    };
    let outcome = outcome.unwrap_or_else(|| {
        JobOutcome::Failure(GuestError::new(ErrorCode::Failed, "operation failed"))
    });
    let value = match &outcome {
        JobOutcome::Success(result) => json!({
            "v": 1,
            "id": id,
            "ok": true,
            "result": result,
        }),
        JobOutcome::Failure(error) => {
            let mut message = sanitize_text(&error.message, MAX_ERROR_MESSAGE_BYTES);
            if message.trim().is_empty() {
                message = String::from("operation failed");
            }
            let mut error_value = json!({
                "code": error.code.as_str(),
                "message": message,
            });
            if let Some(detail) = error.detail.as_ref().and_then(sanitize_detail)
                && let Some(object) = error_value.as_object_mut()
            {
                object.insert(String::from("detail"), detail);
            }
            json!({
                "v": 1,
                "id": id,
                "ok": false,
                "error": error_value,
            })
        }
    };
    serde_json::to_string(&value).unwrap_or_default()
}
