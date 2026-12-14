//! Authenticated HTTP portal and clipboard sync for the guest.
//!
//! QEMU user networking exposes the host as `10.0.2.2`; the guest agent
//! connects to `http://10.0.2.2:<bridge_port>` with a bearer token. The
//! bridge itself binds to loopback only and uses no `guestfwd`.
//!
//! # Quick start
//!
//! ```no_run
//! use std::path::PathBuf;
//!
//! use reims_guest_bridge::{serve, BridgeConfig};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let config = BridgeConfig::new(8080, String::from("secret"), PathBuf::from("share"));
//! serve(config).await?;
//! # Ok(())
//! # }
//! ```

mod dav;
mod http;
mod server;

#[cfg(test)]
mod clipboard_limits_tests;
#[cfg(test)]
mod clipboard_method_tests;
#[cfg(test)]
mod host_drop_tests;
#[cfg(test)]
mod tests;

pub use dav::percent_encode_segment;
pub use http::base64_encode;
pub use reims_core::contracts::SLIRP_GATEWAY;
pub use server::dns::{DnsError, DnsResolver};
pub use server::{serve, serve_on};

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use reims_core::contracts::{ClipboardLimits, ClipboardPolicy, DnsConfig};
use thiserror::Error;
use tokio::sync::Mutex;

/// Slack over the largest encoded clipboard payload the buffered-body
/// gate accepts: covers the JSON envelope and entry names around the
/// base64 body (see [`MAX_BODY_BYTES`]).
const BODY_ENVELOPE_SLACK_BYTES: usize = 8 * 1024 * 1024;

/// Maximum accepted request body for buffered (non-DAV) uploads at the
/// default clipboard policy limits: the
/// `/files` portal and the clipboard routes share this one cap with the
/// clipboard files payload, so a file that fits the clipboard cap can
/// always travel through the portal (previously the portal stopped at
/// 64 MiB while clipboard files allowed 128 MiB, silently stranding
/// files in between). The cap is sized for the *encoded* clipboard
/// files body, not the decoded one: a full-cap files payload posts as
/// base64 JSON (`ceil(N/3)*4` chars, plus per-entry JSON overhead), so
/// capping the buffered body at the decoded cap rejected every payload
/// over ~3/4 of it at the read gate with a 413 before the handler's own
/// decoded-size checks ever ran — the launcher's capture legitimately
/// posts up to the full decoded cap. The 8 MiB slack covers the JSON
/// envelope and entry names; the handlers' decoded caps stay
/// authoritative. The runtime gate derives its cap from the live
/// policy through [`buffered_body_cap`], which returns exactly this
/// value at the default limits.
pub const MAX_BODY_BYTES: usize =
    MAX_CLIPBOARD_FILES_BYTES.div_ceil(3) * 4 + BODY_ENVELOPE_SLACK_BYTES;
/// Maximum kept length of the guest agent's network report, in characters.
pub const MAX_NETWORK_REPORT_CHARS: usize = 8192;
/// Default clipboard text payload cap, in bytes, at the default policy
/// limits. Larger text is rejected with `413`, never truncated; the
/// handlers enforce the live policy's `max_text_bytes`, which equals
/// this value at the defaults.
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = reims_core::contracts::DEFAULT_CLIPBOARD_TEXT_BYTES;
/// Default clipboard image (PNG) payload cap, in bytes after decoding,
/// at the default policy limits (the handlers enforce the live
/// policy's `max_image_bytes`).
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = reims_core::contracts::DEFAULT_CLIPBOARD_IMAGE_BYTES;
/// Default total decoded clipboard files payload cap, in bytes, at the
/// default policy limits (the handlers enforce the live policy's
/// `max_files_bytes`).
pub const MAX_CLIPBOARD_FILES_BYTES: usize = reims_core::contracts::DEFAULT_CLIPBOARD_FILES_BYTES;

/// A policy byte cap as `usize`, saturating at `usize::MAX` where the
/// cap does not fit: validated policy ranges keep real caps far below
/// that on every supported target, and saturation keeps a hand-built
/// out-of-range policy from wrapping to a deceptively small cap.
pub(crate) fn cap_to_usize(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// The buffered-body cap for one set of policy limits: the largest
/// encoded clipboard payload the limits admit — base64 files and image
/// bodies (`ceil(N/3)*4`) and the raw text body — plus the envelope
/// slack, so any payload a handler would accept at these limits also
/// passes the read gate (a raised limit must not die there first),
/// while a lowered limit tightens the gate with it. At the default
/// limits this is exactly [`MAX_BODY_BYTES`]: the files encoding
/// dominates the other two, and the slack is the same.
#[must_use]
pub fn buffered_body_cap(limits: &ClipboardLimits) -> usize {
    let encoded = |value: u64| cap_to_usize(value).div_ceil(3).saturating_mul(4);
    encoded(limits.max_files_bytes)
        .max(encoded(limits.max_image_bytes))
        .max(cap_to_usize(limits.max_text_bytes))
        .saturating_add(BODY_ENVELOPE_SLACK_BYTES)
}
/// Maximum text queued for guest-side typing (`/input/type`), in bytes.
pub const MAX_INPUT_TEXT_BYTES: usize = 64 * 1024;
/// Maximum queued typing entries awaiting the guest agent's next drain.
pub const MAX_INPUT_QUEUE: usize = 64;
/// Maximum accepted active-window report (one JSON line from the guest).
pub const MAX_ACTIVE_WINDOW_BYTES: usize = 16 * 1024;
/// Maximum accepted `POST /host-drop` body (one engine drop report).
pub const MAX_HOST_DROP_BYTES: usize = 256 * 1024;
/// Maximum drop reports buffered for the host tick to drain. Older
/// reports are dropped past the cap: the poll is frequent, so a full
/// queue means the host stopped draining, not a burst worth keeping.
pub const MAX_HOST_DROP_QUEUE: usize = 32;
/// Maximum file paths in one host-drop report.
pub const MAX_HOST_DROP_PATHS: usize = 64;
/// How long a staged-paste request waits for the host to press the paste
/// chord before the guest agent gives up and restores its clipboard.
pub(crate) const PASTE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum accepted WebDAV upload, streamed to disk instead of buffered.
pub const MAX_DAV_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum accepted header size.
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
/// Maximum accepted DNS query on `POST /dns-query`, in bytes (a DNS
/// message over UDP fits 4096 with EDNS headroom; anything larger is
/// not a query this proxy forwards).
pub const MAX_DNS_QUERY_BYTES: usize = 4096;
/// Maximum accepted DNS response from a resolver, in bytes (the DNS
/// wire ceiling: a 16-bit length world).
pub const MAX_DNS_RESPONSE_BYTES: usize = 65535;
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Failures of the guest bridge.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// sockets or file I/O failed.
    #[error("bridge I/O failure: {0}")]
    Io(#[from] std::io::Error),
    /// The request exceeded a size or time limit.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// A connection timed out.
    #[error("request timed out")]
    Timeout,
}

/// Header carrying the guest upload-batch id on `/files` portal POSTs
/// (case-insensitive, like every header read here). A POST carrying a
/// valid id (a positive decimal) is staged under
/// `<share>/.portal-uploads/<id>/<name>` instead of the flat share
/// root, and the `/clipboard/from-files` registration whose `id=` line
/// carries the same batch id reads its files back from that staging
/// dir (falling back to the flat root per file) and removes it once
/// the payload is registered. The name outside stays the guest's
/// original basename: isolation between batches is the staging dir,
/// not a name prefix. A POST without the header keeps the legacy flat
/// storage (host-served portal files and older agents).
pub const PORTAL_UPLOAD_ID_HEADER: &str = "x-reims-upload-id";

/// Name of the per-batch portal staging directory inside the share.
pub(crate) const PORTAL_UPLOADS_DIRNAME: &str = ".portal-uploads";

/// The staging directory of one portal upload batch inside `share_dir`.
pub(crate) fn portal_upload_dir(share_dir: &std::path::Path, upload_id: u64) -> PathBuf {
    share_dir
        .join(PORTAL_UPLOADS_DIRNAME)
        .join(upload_id.to_string())
}

/// Parses a portal upload-batch id header value: a positive decimal
/// that fits `u64` (the canonical `to_string` form keys the staging
/// dir, so spellings like `007` land in the same dir as `7`).
pub(crate) fn parse_portal_upload_id(value: &str) -> Option<u64> {
    let id: u64 = value.trim().parse().ok()?;
    (id > 0).then_some(id)
}

/// Returns true for a safe single segment (a shared-folder mount id):
/// ASCII letters/digits and `._-`, 1 to 128 bytes, and neither `.` nor
/// `..`. Clipboard file basenames use [`is_valid_clipboard_name`].
pub(crate) fn is_valid_safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Returns true for a safe clipboard file basename: a single path
/// segment of 1 to 255 bytes (the file-portal segment cap, and the
/// common filesystem component limit on both sides), neither `.` nor
/// `..`, with no leading or trailing space and no trailing dot (the
/// line-based guest protocols and Windows path handling would not
/// preserve those), and no control characters or separator/reserved
/// characters (`/`, `\`, `:`, `*`, `?`, `"`, `<`, `>`, `|`). Unicode
/// letters, brackets, `+`, `#` and internal spaces are all welcome —
/// real guest file names (`отчёт (1).pdf`) must round-trip, so the
/// name is validated against the characters that are invalid on BOTH
/// filesystems rather than restricted to an ASCII safe set. `pub`
/// because the launcher re-validates guest-supplied names with this
/// same predicate before writing them to disk, so the bridge and host
/// policies cannot drift apart.
pub fn is_valid_clipboard_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value != "."
        && value != ".."
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.ends_with('.')
        && value.chars().all(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
}

/// One shared folder exposed over WebDAV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolderMount {
    /// Mount id used in `/davf/<id>/...` paths. Must be a safe segment
    /// (ASCII letters/digits and `._-`, 1 to 128 bytes, not `.` or `..`);
    /// [`BridgeConfig::with_folder`] ignores mounts whose id is not.
    pub id: String,
    /// Directory the mount serves.
    pub dir: PathBuf,
    /// Whether PUT/DELETE/MKCOL are allowed in this folder.
    pub writable: bool,
}

/// Configuration of one bridge instance.
#[derive(Clone)]
pub struct BridgeConfig {
    /// TCP port on loopback, reachable from the guest via `10.0.2.2`.
    pub port: u16,
    /// Bearer token shared with the guest agent.
    pub token: String,
    /// Bearer token for `POST /host-drop` (engine drop reports). A
    /// separate secret from the guest bridge token — the guest must
    /// never learn it. `None` (the default) disables the route with
    /// `503`; a present-but-unmatched credential answers `401`.
    pub drop_token: Option<String>,
    /// Directory for the file portal.
    pub share_dir: PathBuf,
    /// Shared folders served over WebDAV. [`BridgeConfig::new`] seeds this
    /// with one writable mount, `{ id: "share", dir: share_dir }`, which is
    /// also the target of the legacy `/dav/...` paths. Private so mounts
    /// can only enter through [`BridgeConfig::with_folder`], which enforces
    /// the id-validity and first-registration-wins guards; read them back
    /// through [`BridgeConfig::folders`].
    folders: Vec<SharedFolderMount>,
    /// Live clipboard policy, shared with the running bridge behind one
    /// `Arc` so the launcher can retune it without a restart. A standalone
    /// bridge defaults to allowing every kind in both directions (the
    /// pre-policy behaviour); the launcher installs the VM's effective
    /// policy through [`BridgeConfig::with_clipboard_policy`].
    pub clipboard_policy: Arc<RwLock<ClipboardPolicy>>,
    /// Live host-DNS policy for `POST /dns-query`, shared with the
    /// running bridge behind one `Arc` like the clipboard policy.
    /// Defaults to off; the launcher installs the VM's effective
    /// [`DnsConfig`] through [`BridgeConfig::with_dns_policy`].
    pub dns_policy: Arc<RwLock<DnsConfig>>,
    /// Host resolver behind `POST /dns-query`. `None` (the standalone
    /// binary and any embedder that never injects one) answers the
    /// route `503`; the launcher injects its system/DoH resolver
    /// through [`BridgeConfig::with_dns_resolver`].
    pub dns_resolver: Option<Arc<dyn DnsResolver>>,
}

// Manual `Debug`: a trait-object resolver has no `Debug` spelling of
// its own, so the field renders as presence only.
impl std::fmt::Debug for BridgeConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BridgeConfig")
            .field("port", &self.port)
            .field("token", &self.token)
            .field("drop_token", &self.drop_token)
            .field("share_dir", &self.share_dir)
            .field("folders", &self.folders)
            .field("clipboard_policy", &self.clipboard_policy)
            .field("dns_policy", &self.dns_policy)
            .field(
                "dns_resolver",
                &self.dns_resolver.as_ref().map_or("none", |_| "some"),
            )
            .finish()
    }
}

impl BridgeConfig {
    /// Creates a bridge configuration.
    pub fn new(port: u16, token: impl Into<String>, share_dir: impl Into<PathBuf>) -> Self {
        let share_dir = share_dir.into();
        Self {
            port,
            token: token.into(),
            drop_token: None,
            folders: vec![SharedFolderMount {
                id: String::from("share"),
                dir: share_dir.clone(),
                writable: true,
            }],
            share_dir,
            clipboard_policy: Arc::new(RwLock::new(ClipboardPolicy {
                sync_files: true,
                sync_images: true,
                ..ClipboardPolicy::default()
            })),
            dns_policy: Arc::new(RwLock::new(DnsConfig::off())),
            dns_resolver: None,
        }
    }

    /// Installs `policy` as the bridge's clipboard policy, replacing the
    /// handle [`BridgeConfig::new`] created. The returned configuration
    /// shares that one handle with the running bridge; keep a clone from
    /// [`BridgeConfig::clipboard_policy_handle`] (taken before serving) to
    /// retune the policy live.
    #[must_use]
    pub fn with_clipboard_policy(mut self, policy: ClipboardPolicy) -> Self {
        self.clipboard_policy = Arc::new(RwLock::new(policy));
        self
    }

    /// A clone of the shared policy handle, for live updates after this
    /// configuration has been handed to [`serve`].
    #[must_use]
    pub fn clipboard_policy_handle(&self) -> Arc<RwLock<ClipboardPolicy>> {
        Arc::clone(&self.clipboard_policy)
    }

    /// Replaces the policy behind the shared handle; a running bridge
    /// sees the new policy on its next clipboard request.
    pub fn set_clipboard_policy(&self, policy: ClipboardPolicy) {
        *self
            .clipboard_policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }

    /// Installs `config` as the bridge's host-DNS policy, replacing the
    /// handle [`BridgeConfig::new`] created. Keep a clone from
    /// [`BridgeConfig::dns_policy_handle`] (taken before serving) to
    /// retune the policy live.
    #[must_use]
    pub fn with_dns_policy(mut self, config: DnsConfig) -> Self {
        self.dns_policy = Arc::new(RwLock::new(config));
        self
    }

    /// A clone of the shared DNS-policy handle, for live updates after
    /// this configuration has been handed to [`serve`].
    #[must_use]
    pub fn dns_policy_handle(&self) -> Arc<RwLock<DnsConfig>> {
        Arc::clone(&self.dns_policy)
    }

    /// Replaces the DNS policy behind the shared handle; a running
    /// bridge sees the new policy on its next `/dns-query` request.
    pub fn set_dns_policy(&self, config: DnsConfig) {
        *self
            .dns_policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = config;
    }

    /// Injects the host resolver behind `POST /dns-query`. Without one
    /// the route answers `503` (see [`BridgeConfig::dns_resolver`]).
    #[must_use]
    pub fn with_dns_resolver(mut self, resolver: Arc<dyn DnsResolver>) -> Self {
        self.dns_resolver = Some(resolver);
        self
    }

    /// Installs the `POST /host-drop` bearer token (see
    /// [`BridgeConfig::drop_token`]). `Some("")` is treated as no token
    /// by the route handler comparison — callers pass a generated
    /// secret, never an empty string.
    #[must_use]
    pub fn with_drop_token(mut self, drop_token: Option<String>) -> Self {
        self.drop_token = drop_token;
        self
    }

    /// The shared-folder mounts served over WebDAV, in registration order
    /// (the seeded `share` mount first).
    pub fn folders(&self) -> &[SharedFolderMount] {
        &self.folders
    }

    /// Validates this configuration at the serve boundary. An empty (or
    /// whitespace-only) bearer token is always refused: the bridge is
    /// token-authenticated, so an empty credential would accept a bare
    /// `Bearer ` header. When `port_must_be_bindable` is set (the
    /// [`serve`] entry point, which binds `port` itself) port 0 is also
    /// refused; [`serve_on`] passes `false` because its listener is
    /// already bound and the configured port is never consulted there.
    pub(crate) fn validate_for_serve(
        &self,
        port_must_be_bindable: bool,
    ) -> Result<(), BridgeError> {
        if port_must_be_bindable && self.port == 0 {
            return Err(BridgeError::InvalidRequest(String::from(
                "bridge port must not be 0",
            )));
        }
        if self.token.trim().is_empty() {
            return Err(BridgeError::InvalidRequest(String::from(
                "bridge token must not be empty",
            )));
        }
        Ok(())
    }

    /// Adds a shared-folder mount served under `/davf/<mount.id>/...`.
    ///
    /// The mount is ignored (this configuration is returned unchanged) when
    /// its id is not a safe segment — ASCII letters/digits and `._-`, 1 to
    /// 128 bytes, not `.` or `..` — or when a mount with the same id already
    /// exists. Duplicate handling is therefore "first registration wins":
    /// in particular the reserved default mount `share` created by
    /// [`BridgeConfig::new`] can never be replaced through this builder;
    /// pass a different directory to `new` to move the default folder.
    /// This keeps the legacy `/dav/...` paths, the `/files/...` portal, and
    /// `/davf/share/...` pointing at the same directory.
    pub fn with_folder(mut self, mount: SharedFolderMount) -> Self {
        if !is_valid_safe_segment(&mount.id)
            || self.folders.iter().any(|folder| folder.id == mount.id)
        {
            return self;
        }
        self.folders.push(mount);
        self
    }
}

// Manual equality: the shared policy handle has no `Eq` of its own, and
// two configs are equal when the policies behind their handles are.
impl PartialEq for BridgeConfig {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port
            && self.token == other.token
            && self.drop_token == other.drop_token
            && self.share_dir == other.share_dir
            && self.folders == other.folders
            && *self
                .clipboard_policy
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                == *other
                    .clipboard_policy
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            && *self
                .dns_policy
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                == *other
                    .dns_policy
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            && match (&self.dns_resolver, &other.dns_resolver) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            }
    }
}

impl Eq for BridgeConfig {}

/// Kind of a typed clipboard payload, as named on the wire: the `kind`
/// field of `GET`/`POST /clipboard.json` and the `kind=` line of
/// `GET /clipboard/meta`. The serde renames pin the wire spellings
/// (`"text"` / `"files"` / `"image"`), which predate this enum and are
/// also what the guest agent speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClipboardKind {
    /// Plain text.
    #[serde(rename = "text")]
    Text,
    /// One or more files copied as files.
    #[serde(rename = "files")]
    Files,
    /// A PNG image.
    #[serde(rename = "image")]
    Image,
}

impl ClipboardKind {
    /// The wire spelling of this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Files => "files",
            Self::Image => "image",
        }
    }
}

impl std::fmt::Display for ClipboardKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How a typed clipboard payload reached the bridge, as named on the
/// wire (`method=` line of `GET /clipboard/meta`, `"method"` field of
/// `GET`/`POST /clipboard.json`). Pure display metadata for the guest
/// overlay journal: `"drag"` for host drops onto the engine window,
/// `"copy"` for clipboard captures in either direction, `"typing"`
/// for queued guest typing. The field is additive and optional
/// everywhere: payloads posted without it (older peers) carry
/// `None` and render without a method chip, and unknown spellings are
/// ignored rather than failing the payload — but the legacy studio
/// spelling `"drop"` normalizes to [`ClipboardMethod::Drag`], so a
/// producer that names the host-drop kick "drop" still reads as a drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClipboardMethod {
    /// The user dragged files onto the guest window (host drop).
    #[serde(rename = "drag", alias = "drop")]
    Drag,
    /// The payload was captured from a clipboard (either direction).
    #[serde(rename = "copy")]
    Copy,
    /// Queued text typed into the guest by the host (IME/input queue).
    #[serde(rename = "typing")]
    Typing,
}

impl ClipboardMethod {
    /// The canonical wire spelling of this method.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drag => "drag",
            Self::Copy => "copy",
            Self::Typing => "typing",
        }
    }

    /// Parses one wire spelling, mapping the legacy `"drop"` alias to
    /// [`ClipboardMethod::Drag`]; anything else reads as `None`
    /// (method is display-only metadata, never a reason to refuse a
    /// payload).
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim() {
            "drag" | "drop" => Some(Self::Drag),
            "copy" => Some(Self::Copy),
            "typing" => Some(Self::Typing),
            _ => None,
        }
    }
}

impl std::fmt::Display for ClipboardMethod {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl ClipboardKind {
    /// The same kind in the core policy vocabulary ([`ClipKind`](reims_core::contracts::ClipKind)).
    pub(crate) fn core_kind(self) -> reims_core::contracts::ClipKind {
        match self {
            Self::Text => reims_core::contracts::ClipKind::Text,
            Self::Files => reims_core::contracts::ClipKind::Files,
            Self::Image => reims_core::contracts::ClipKind::Image,
        }
    }
}

/// Bridge clipboard counters, served at `GET /clipboard/stats` as JSON.
/// Counts only: payload bytes and names never leave the bridge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardStats {
    /// Accepted host-to-guest text posts.
    pub h2g_text: u64,
    /// Accepted host-to-guest files posts.
    pub h2g_files: u64,
    /// Accepted host-to-guest image posts.
    pub h2g_image: u64,
    /// Accepted guest-to-host text posts.
    pub g2h_text: u64,
    /// Accepted guest-to-host files posts.
    pub g2h_files: u64,
    /// Accepted guest-to-host image posts.
    pub g2h_image: u64,
    /// Accepted `/clipboard/ack` posts.
    pub acks: u64,
    /// Clipboard requests refused by policy (503 disabled / 403 kind or
    /// direction), the only failures these counters include.
    pub errors: u64,
}

impl ClipboardStats {
    /// Records one accepted clipboard post in `host_to_guest` direction.
    pub(crate) fn inc_post(&mut self, host_to_guest: bool, kind: ClipboardKind) {
        let counter = match (host_to_guest, kind) {
            (true, ClipboardKind::Text) => &mut self.h2g_text,
            (true, ClipboardKind::Files) => &mut self.h2g_files,
            (true, ClipboardKind::Image) => &mut self.h2g_image,
            (false, ClipboardKind::Text) => &mut self.g2h_text,
            (false, ClipboardKind::Files) => &mut self.g2h_files,
            (false, ClipboardKind::Image) => &mut self.g2h_image,
        };
        *counter = counter.saturating_add(1);
    }

    /// Total accepted host-to-guest posts across kinds.
    #[must_use]
    pub fn host_to_guest_total(&self) -> u64 {
        self.h2g_text
            .saturating_add(self.h2g_files)
            .saturating_add(self.h2g_image)
    }

    /// Total accepted guest-to-host posts across kinds.
    #[must_use]
    pub fn guest_to_host_total(&self) -> u64 {
        self.g2h_text
            .saturating_add(self.g2h_files)
            .saturating_add(self.g2h_image)
    }
}

/// The current typed clipboard payload. File entries are
/// `(safe basename, bytes)` pairs, already validated against the caps.
#[derive(Debug, Clone)]
pub(crate) enum ClipboardPayload {
    /// Plain text, mirrored to the legacy `/clipboard` endpoint.
    Text {
        /// Monotonic payload id (0 only for the never-changed initial value).
        id: u64,
        /// The text itself.
        text: String,
        /// How the payload arrived, when the poster named one.
        method: Option<ClipboardMethod>,
    },
    /// One or more files copied as files.
    Files {
        /// Monotonic payload id.
        id: u64,
        /// `(safe basename, decoded bytes)` pairs, at most the posting
        /// policy's files cap in total (the default is
        /// [`MAX_CLIPBOARD_FILES_BYTES`]).
        entries: Vec<(String, Vec<u8>)>,
        /// How the payload arrived, when the poster named one.
        method: Option<ClipboardMethod>,
    },
    /// A PNG image.
    Image {
        /// Monotonic payload id.
        id: u64,
        /// PNG bytes (signature already checked), at most the posting
        /// policy's image cap (the default is
        /// [`MAX_CLIPBOARD_IMAGE_BYTES`]).
        png: Vec<u8>,
        /// How the payload arrived, when the poster named one.
        method: Option<ClipboardMethod>,
    },
}

impl ClipboardPayload {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Text { id, .. } | Self::Files { id, .. } | Self::Image { id, .. } => *id,
        }
    }

    /// How this payload arrived, when the poster named one (`None`
    /// for payloads posted by peers that predate the method field).
    pub(crate) fn method(&self) -> Option<ClipboardMethod> {
        match self {
            Self::Text { method, .. } | Self::Files { method, .. } | Self::Image { method, .. } => {
                *method
            }
        }
    }

    /// True only for the never-changed initial slot: empty text with
    /// id 0. The invariant making `id == 0` mean "never set" is that
    /// [`ClipboardState::default`] starts `next_id` at 1 and every
    /// `set_*` assigns through `assign_id`, and
    /// even a revoke assigns a fresh id — so id 0 can never reappear
    /// once anything has been posted, and a deliberately posted empty
    /// text carries id ≥ 1 and is NOT this slot. Longpoll treats the
    /// initial slot as "unchanged" for every `since` (see
    /// `handle_clipboard_meta_like`), never as a payload to deliver.
    pub(crate) fn is_initial_empty(&self) -> bool {
        matches!(self, Self::Text { id: 0, text, .. } if text.is_empty())
    }

    pub(crate) fn kind(&self) -> ClipboardKind {
        match self {
            Self::Text { .. } => ClipboardKind::Text,
            Self::Files { .. } => ClipboardKind::Files,
            Self::Image { .. } => ClipboardKind::Image,
        }
    }

    /// The wire metadata for this payload (`GET /clipboard.json`).
    pub(crate) fn meta(&self) -> ClipboardMeta {
        match self {
            Self::Text { id, text, method } => ClipboardMeta {
                kind: self.kind(),
                id: *id,
                text: Some(text.clone()),
                files: Vec::new(),
                size: None,
                mime: None,
                method: *method,
            },
            Self::Files {
                id,
                entries,
                method,
            } => ClipboardMeta {
                kind: self.kind(),
                id: *id,
                text: None,
                files: entries
                    .iter()
                    .map(|(name, bytes)| ClipboardFileMeta {
                        name: name.clone(),
                        size: bytes.len() as u64,
                    })
                    .collect(),
                size: None,
                mime: None,
                method: *method,
            },
            Self::Image { id, png, method } => ClipboardMeta {
                kind: self.kind(),
                id: *id,
                text: None,
                files: Vec::new(),
                size: Some(png.len() as u64),
                mime: Some(String::from("image/png")),
                method: *method,
            },
        }
    }
}

/// Wire shape of `GET /clipboard.json`: the typed counterpart of the
/// bridge's internal clipboard payload, shared by the bridge serializer
/// and the launcher's parser so the two cannot drift apart.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardMeta {
    /// Payload kind; serialized with its wire spelling (`"text"`,
    /// `"files"` or `"image"` — see [`ClipboardKind`]).
    pub kind: ClipboardKind,
    /// Monotonic payload id.
    pub id: u64,
    /// Present for [`ClipboardKind::Text`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Present for [`ClipboardKind::Files`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ClipboardFileMeta>,
    /// Present for [`ClipboardKind::Image`]: PNG byte length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Present for [`ClipboardKind::Image`]: always `"image/png"` today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// How the payload arrived (`"drag"` / `"copy"` / `"typing"`):
    /// additive display metadata for the guest overlay journal.
    /// Absent (the field omitted entirely) for payloads posted by
    /// peers that predate it, so older bodies still parse here and
    /// older readers ignore the field there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<ClipboardMethod>,
}

/// One file entry of a `files` clipboard payload, as advertised by
/// [`ClipboardMeta`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardFileMeta {
    /// Safe basename.
    pub name: String,
    /// Byte length.
    pub size: u64,
}

/// One engine host-drop report (`POST /host-drop`): files the user
/// dropped onto the engine window, with the normalized position inside
/// the display image and which display it landed on. The launcher
/// stages copies of `paths` (absolute host paths) and pastes them into
/// the guest; `GET /host-drop-events` drains the buffered reports.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropEvent {
    /// Index of the display the drop landed on.
    pub display_index: u32,
    /// Drop x position inside the display image, `0.0..=1.0`.
    pub norm_x: f64,
    /// Drop y position inside the display image, `0.0..=1.0`.
    pub norm_y: f64,
    /// Whether the drop point is inside the guest display image.
    pub in_image: bool,
    /// Absolute host paths of the dropped files, 1 to
    /// [`MAX_HOST_DROP_PATHS`] non-empty entries.
    pub paths: Vec<String>,
}

impl DropEvent {
    /// Validates the report semantics serde cannot express: normalized
    /// coordinates finite and in `0.0..=1.0` (an overflowing JSON number
    /// such as `1e999` parses to an infinite `f64`), and 1 to
    /// [`MAX_HOST_DROP_PATHS`] non-empty paths.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        fn unit(value: f64) -> bool {
            value.is_finite() && (0.0..=1.0).contains(&value)
        }
        unit(self.norm_x)
            && unit(self.norm_y)
            && !self.paths.is_empty()
            && self.paths.len() <= MAX_HOST_DROP_PATHS
            && self.paths.iter().all(|path| !path.is_empty())
    }
}

/// Clipboard payload plus its bookkeeping: the next monotonic id to assign
/// (starting at 1, so the first change made through any endpoint gets id 1)
/// and the last id the guest reported as applied via `/clipboard/ack`.
#[derive(Debug)]
pub(crate) struct ClipboardState {
    payload: ClipboardPayload,
    next_id: u64,
    last_acked_id: u64,
    /// Current payload id, broadcast on every `set_*` (and every revoke)
    /// while the state lock is held, so longpoll waiters wake under the
    /// same critical section that changed the payload.
    changed: tokio::sync::watch::Sender<u64>,
}

impl Default for ClipboardState {
    fn default() -> Self {
        let (changed, _initial) = tokio::sync::watch::channel(0);
        Self {
            payload: ClipboardPayload::Text {
                id: 0,
                text: String::new(),
                method: None,
            },
            next_id: 1,
            last_acked_id: 0,
            changed,
        }
    }
}

impl ClipboardState {
    fn assign_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    pub(crate) fn payload(&self) -> &ClipboardPayload {
        &self.payload
    }

    pub(crate) fn last_acked_id(&self) -> u64 {
        self.last_acked_id
    }

    pub(crate) fn set_last_acked_id(&mut self, id: u64) {
        self.last_acked_id = id;
    }

    /// A receiver on the payload-id watch, for longpoll waits. Subscribe
    /// before checking the current id so no change slips between the
    /// check and the wait.
    pub(crate) fn subscribe_changed(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Revoke-analog: when the current payload's kind is switched off in
    /// `policy` entirely (its sync toggle is false), replace the slot
    /// with empty text under a fresh id. A kind allowed in at least one
    /// direction is left alone — reads are not direction-gated, and the
    /// payload may legitimately be in flight toward the allowed side.
    pub(crate) fn revoke_if_forbidden(&mut self, policy: &ClipboardPolicy) {
        let forbidden = match self.payload {
            ClipboardPayload::Text { .. } => !policy.sync_text,
            ClipboardPayload::Files { .. } => !policy.sync_files,
            ClipboardPayload::Image { .. } => !policy.sync_images,
        };
        if forbidden {
            let id = self.assign_id();
            self.payload = ClipboardPayload::Text {
                id,
                text: String::new(),
                method: None,
            };
            let _ = self.changed.send(id);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_text(&mut self, text: String) -> u64 {
        self.set_text_with_method(text, None)
    }

    /// [`Self::set_text`] keeping the poster's transfer method for
    /// the meta the guest overlay renders.
    pub(crate) fn set_text_with_method(
        &mut self,
        text: String,
        method: Option<ClipboardMethod>,
    ) -> u64 {
        let id = self.assign_id();
        self.payload = ClipboardPayload::Text { id, text, method };
        let _ = self.changed.send(id);
        id
    }

    /// Sets a files payload under a fresh monotonic id. The id is
    /// always server-assigned (including for `/clipboard/from-files`
    /// guest uploads, whose caller-chosen id line is accepted for wire
    /// compatibility but ignored): guest-chosen ids lived in the same
    /// space as the monotonic counter, so a collision made the host
    /// mistake a fresh payload for an already-applied echo.
    /// Sets a files payload keeping the poster's transfer method.
    pub(crate) fn set_files_with_method(
        &mut self,
        entries: Vec<(String, Vec<u8>)>,
        method: Option<ClipboardMethod>,
    ) -> u64 {
        let id = self.assign_id();
        self.payload = ClipboardPayload::Files {
            id,
            entries,
            method,
        };
        let _ = self.changed.send(id);
        id
    }

    pub(crate) fn set_image(&mut self, png: Vec<u8>) -> u64 {
        self.set_image_with_method(png, None)
    }

    /// [`Self::set_image`] keeping the poster's transfer method.
    pub(crate) fn set_image_with_method(
        &mut self,
        png: Vec<u8>,
        method: Option<ClipboardMethod>,
    ) -> u64 {
        let id = self.assign_id();
        self.payload = ClipboardPayload::Image { id, png, method };
        let _ = self.changed.send(id);
        id
    }
}

/// One exclusive WebDAV write lock, held in memory until it expires or is
/// unlocked. Locks are per bridge process: a launcher restart forgets
/// them, which matches the mount's short-lived nature.
#[derive(Debug)]
pub(crate) struct DavLock {
    /// Opaque lock token (`opaquelocktoken:…`) clients present to unlock
    /// or to write under the lock.
    pub(crate) token: String,
    /// Owner href from the LOCK request body, echoed in lockdiscovery.
    pub(crate) owner: String,
    /// Expiry instant; expired locks are purged on every lock operation.
    pub(crate) expires: std::time::Instant,
}

struct State {
    token: String,
    /// `POST /host-drop` credential; `None` disables the route (`503`).
    drop_token: Option<String>,
    /// Engine drop reports buffered for the host tick's
    /// `GET /host-drop-events` drain, oldest first, capped at
    /// [`MAX_HOST_DROP_QUEUE`] (oldest dropped past the cap).
    host_drop_queue: Mutex<std::collections::VecDeque<DropEvent>>,
    share_dir: PathBuf,
    folders: Vec<SharedFolderMount>,
    clipboard: Mutex<ClipboardState>,
    /// Exclusive write locks keyed by `(folder root, /joined/segments)`.
    dav_locks: Mutex<std::collections::HashMap<(PathBuf, String), DavLock>>,
    /// Whether each share root's filesystem is case-insensitive, probed once
    /// when the bridge starts (see `dav::case_insensitive_root`). Lock keys
    /// fold ASCII case only where the filesystem itself does. A root missing
    /// from the map falls back to the host OS default.
    dav_case_insensitive: std::collections::HashMap<PathBuf, bool>,
    /// Texts queued by the host for the guest agent to type (unicode input
    /// the QMP key path cannot express). Drained by the agent each loop.
    input_queue: Mutex<Vec<String>>,
    /// The guest agent's last network report: its interface addresses and
    /// default gateway, as text lines.
    network_report: Mutex<String>,
    /// A pasteboard the agent staged for a paste it is waiting on the host
    /// to trigger (the agent posts `/input/paste` and holds the connection;
    /// the launcher presses the paste chord over QMP and posts
    /// `/input/paste-done`). Only one paste can be outstanding: the agent
    /// stages one item at a time.
    paste: Mutex<PasteState>,
    /// The guest agent's latest active-window report (one JSON line), when
    /// it has reported one.
    active_window: Mutex<Option<String>>,
    /// Live clipboard policy, the same handle `BridgeConfig` carried in.
    clipboard_policy: Arc<RwLock<ClipboardPolicy>>,
    /// Clipboard traffic counters (counts only, never payload content).
    clipboard_stats: Mutex<ClipboardStats>,
    /// Live host-DNS policy, the same handle `BridgeConfig` carried in.
    dns_policy: Arc<RwLock<DnsConfig>>,
    /// Host resolver behind `POST /dns-query`; `None` answers `503`.
    dns_resolver: Option<Arc<dyn DnsResolver>>,
}

impl State {
    /// A snapshot of the live clipboard policy behind the shared
    /// handle: handlers copy it once per request and enforce that one
    /// generation (direction, kind toggles and byte limits alike), so
    /// a live retune mid-request cannot mix two policies.
    pub(crate) fn clipboard_policy_snapshot(&self) -> ClipboardPolicy {
        *self
            .clipboard_policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A snapshot of the live DNS policy behind the shared handle: the
    /// `/dns-query` handler copies it once per request and resolves
    /// under that one generation.
    pub(crate) fn dns_policy_snapshot(&self) -> DnsConfig {
        self.dns_policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Bookkeeping for the staged-paste handshake: the sequence the agent is
/// currently waiting on, and the last sequence the host confirmed.
///
/// The host-side claim is token-bound: each press attempt generates an
/// opaque claim token and presents it as `<seq>:<token>` to both
/// `/input/paste-claim` and `/input/paste-done`. Only the presser holding
/// the stored `(seq, token)` may claim (idempotent retries with the same
/// token succeed; a different token is refused) or confirm the paste, so
/// a paste is never pressed twice when the GUI tick and a CLI invocation
/// are both alive. The guest agent only posts the plain `/input/paste`
/// signal and is unaffected by the claim/done wire format.
#[derive(Debug, Default)]
pub(crate) struct PasteState {
    /// Sequence of the paste the agent is waiting for, if any.
    pub(crate) pending: Option<u64>,
    /// `(seq, claim token)` a host-side presser claimed (GUI tick or CLI
    /// invocation); only that exact pair may press and confirm.
    pub(crate) claimed: Option<(u64, String)>,
    /// Last sequence the host confirmed by pressing the paste chord.
    /// Kept for the agent's wait loop and the idempotent confirm retry;
    /// unlike [`Self::last_done_seq`] it is not cleared by new work.
    pub(crate) done_seq: u64,
    /// Claim token of the last confirmed paste, so a retried
    /// `/input/paste-done` from the same presser stays idempotent while a
    /// different token is refused even after the claim itself cleared.
    pub(crate) done_token: Option<String>,
    /// Sequence of the most recently completed paste, served by
    /// `GET /input/paste-pending` as the `done:<seq>` completion marker
    /// while nothing is pending. Separate from `done_seq` so it can be
    /// cleared aggressively without disturbing the agent wait or the
    /// confirm-retry idempotency: a newly staged paste and a newly
    /// queued `/input/type` both clear it, so a waiter that starts
    /// polling after its own queue-the-text POST can never mistake a
    /// previous paste's completion for its own.
    pub(crate) last_done_seq: Option<u64>,
}
