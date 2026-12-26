//! Authenticated HTTP portal and clipboard sync for the guest.
//!
//! The bridge binds to loopback only. The guest reaches it through the
//! VM's networking — the SLIRP gateway `10.0.2.2` in NAT mode, or the
//! management NIC's `guestfwd` link in bridge and off modes (see
//! `docs/BRIDGE.md`) — and authenticates with a bearer token.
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

mod clipboard_meta;
mod clipboard_state;
mod dav;
mod dav_propfind;
mod host_drag;
mod http;
mod server;

#[cfg(test)]
mod clipboard_limits_tests;
#[cfg(test)]
mod clipboard_method_tests;
#[cfg(test)]
mod tests;

pub use clipboard_meta::{ClipboardFileMeta, ClipboardMeta};
pub(crate) use clipboard_state::{ClipOrigin, ClipboardPayload, ClipboardState, parse_seen_id};
pub use dav::percent_encode_segment;
pub use host_drag::{
    DragEffect, DragInCommand, DragInGuestEvent, DragInGuestSink, DragInRelay, HostDragEvent,
    HostDragHandler, HostDragPhase, MAX_DRAG_IN_FILES, MAX_HOST_DRAG_BYTES, MAX_HOST_DRAG_PATHS,
};
pub use http::base64_encode;
pub use reims_core::contracts::{
    MAX_FILE_NAME_BYTES, is_clipboard_name_char, is_valid_clipboard_name,
};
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

/// Maximum number of rotated tokens kept for conf reconciliation.
const MAX_PREVIOUS_TOKENS: usize = 8;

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

/// A fresh opaque epoch for one bridge instance, served additively in the
/// `X-Clip-Policy` header (`epoch=<n>`). Clipboard payload ids restart at 1
/// with every bridge session, so the guest agent keys its id-scoped echo
/// markers by this value instead of assuming ids are unique across
/// restarts. It carries no ordering meaning and is never 0 (the agent reads
/// 0 as "no epoch"): it only has to differ between instances — two bridges
/// in one process differ by the counter, two processes by pid and start
/// time.
pub(crate) fn next_session_epoch() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
        });
    (nanos.rotate_left(17) ^ (u64::from(std::process::id()) << 20) ^ counter).max(1)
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
    /// Bearer token for `POST /host-drag` (live engine drag events). A
    /// separate secret from the guest bridge token — the guest must
    /// never learn it. `None` (the default, or an empty value) disables the
    /// route with `503`; a present-but-unmatched credential answers `401`.
    pub drag_token: Option<String>,
    /// Live drag-in relay: engine drag events go to its handler and guest
    /// drag reports come back through it. `None` disables the live drag routes.
    pub drag_in: Option<DragInRelay>,
    /// Query secret required by `GET /bootstrap` when set. The install
    /// script embeds the bridge bearer token, so a host-local peer that
    /// cannot read the owner-only token file must not fetch it. `None`
    /// (the default, e.g. the standalone binary) keeps the historical
    /// public route; the launcher always sets one.
    pub install_secret: Option<String>,
    /// Directory for the file portal.
    pub share_dir: PathBuf,
    /// Directory serving the guest-tools payload (agent binary, helpers,
    /// version manifest, install scripts, static plist and conf). It must
    /// live outside every served share root: the guest can write the share
    /// (`POST /files`, DAV `PUT`), and it must never be able to replace the
    /// tools it is asked to run. The launcher points this at
    /// `<portable>/guest-tools/<vm>/`; [`serve_on`] refuses a configuration
    /// whose tools directory overlaps a served root.
    pub tools_dir: PathBuf,
    /// Parent of all per-VM tools payloads (`<portable>/guest-tools`), when
    /// the launcher hosts several VMs. A served folder overlapping this root
    /// would expose a sibling VM's payload (including its bearer token), so
    /// it is refused alongside `tools_dir`.
    pub tools_root: Option<PathBuf>,
    /// Whether the guest-tools routes (`/bootstrap`, `/tools/...`) are
    /// served at all. Off stops the automation: both answer `403` and no
    /// payload is served. Files already installed in the guest are never
    /// touched by the host. Mirrored by [`BridgeConfig::guest_tools_handle`]
    /// so the launcher can flip the switch on a running bridge.
    pub guest_tools: bool,
    /// Shared live switch behind [`BridgeConfig::guest_tools_handle`].
    guest_tools_handle: Arc<RwLock<bool>>,
    /// Recently valid bridge tokens kept for conf/manifest reconciliation
    /// after `vms/<name>/bridge.token` changed (see
    /// [`BridgeConfig::with_previous_tokens`]). Never authorize anything
    /// except the version manifest and conf files on `/tools/`.
    pub previous_tokens: Vec<String>,
    /// Extra loopback ports the bridge also listens on, so a guest agent
    /// installed against an older bridge port can still reach the bridge
    /// after the port setting changed (the agent then migrates itself to
    /// the port the served conf names). Bind failures are skipped.
    pub extra_ports: Vec<u16>,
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
            .field("drag_token", &self.drag_token)
            .field("drag_in", &self.drag_in)
            .field("install_secret", &self.install_secret)
            .field("share_dir", &self.share_dir)
            .field("tools_dir", &self.tools_dir)
            .field("guest_tools", &self.guest_tools)
            .field("previous_tokens", &self.previous_tokens.len())
            .field("extra_ports", &self.extra_ports)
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

/// The default tools directory: a `guest-tools` sibling of the share root,
/// never inside it (the share is guest-writable). A root with no parent
/// falls back to the plain relative name.
fn default_tools_dir(share_dir: &std::path::Path) -> PathBuf {
    match share_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("guest-tools"),
        _ => PathBuf::from("guest-tools"),
    }
}

/// True when one path contains the other, compared lexically (`.` dropped,
/// `..` popped) after resolving both as far as they exist: a tools
/// directory inside a served root would be guest-reachable, and a served
/// root inside it would expose the tools through the same portal.
fn paths_overlap(left: &std::path::Path, right: &std::path::Path) -> bool {
    let normalize = |path: &std::path::Path| -> PathBuf {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut out = PathBuf::new();
        for component in resolved.components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    };
    let left = normalize(left);
    let right = normalize(right);
    left.starts_with(&right) || right.starts_with(&left)
}

impl BridgeConfig {
    /// Creates a bridge configuration.
    pub fn new(port: u16, token: impl Into<String>, share_dir: impl Into<PathBuf>) -> Self {
        let share_dir = share_dir.into();
        let tools_dir = default_tools_dir(&share_dir);
        Self {
            port,
            token: token.into(),
            drag_token: None,
            drag_in: None,
            install_secret: None,
            folders: vec![SharedFolderMount {
                id: String::from("share"),
                dir: share_dir.clone(),
                writable: true,
            }],
            share_dir,
            tools_dir,
            tools_root: None,
            guest_tools: true,
            guest_tools_handle: Arc::new(RwLock::new(true)),
            previous_tokens: Vec::new(),
            extra_ports: Vec::new(),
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
        // The guest-tools root must stay outside every served share root:
        // the guest can write those, and a tools file reachable there could
        // be replaced with one the agent is asked to run, or a sibling VM's
        // bearer token could be read through an overlapping DAV mount.
        // `with_folder` already refuses such a mount; this re-check catches
        // `with_tools_dir`/`with_tools_root` called after folders were added.
        if self.guest_tools {
            for folder in &self.folders {
                if self.tools_overlaps(&folder.dir) {
                    return Err(BridgeError::InvalidRequest(format!(
                        "guest-tools directory {} overlaps the served folder {}",
                        self.tools_dir.display(),
                        folder.dir.display()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Whether `dir` overlaps this VM's tools payload or the shared tools
    /// root (which contains every VM's payload).
    fn tools_overlaps(&self, dir: &std::path::Path) -> bool {
        paths_overlap(dir, &self.tools_dir)
            || self
                .tools_root
                .as_ref()
                .is_some_and(|root| paths_overlap(dir, root))
    }

    /// The shared-folder mounts currently registered on this configuration.
    #[must_use]
    pub fn folders(&self) -> &[SharedFolderMount] {
        &self.folders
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
            // A mount overlapping the tools directory or its parent root
            // would expose a VM's payload (or a sibling VM's) as a DAV alias
            // (readable, and writable when the mount is), so it is refused
            // like an invalid id: the tools root must stay unreachable from
            // every share path.
            || self.tools_overlaps(&mount.dir)
        {
            return self;
        }
        self.folders.push(mount);
        self
    }

    /// Sets the guest-tools payload directory (see
    /// [`BridgeConfig::tools_dir`]).
    #[must_use]
    pub fn with_tools_dir(mut self, tools_dir: impl Into<PathBuf>) -> Self {
        self.tools_dir = tools_dir.into();
        self
    }

    /// Sets the shared parent of per-VM tools payloads (see
    /// [`BridgeConfig::tools_root`]). Any share overlapping it is refused,
    /// including the root itself and sibling VM folders.
    #[must_use]
    pub fn with_tools_root(mut self, tools_root: impl Into<PathBuf>) -> Self {
        self.tools_root = Some(tools_root.into());
        self
    }

    /// Turns the guest-tools routes on or off (see
    /// [`BridgeConfig::guest_tools`]). Off answers `/bootstrap` and
    /// `/tools/...` with `403` and serves no payload.
    #[must_use]
    pub fn with_guest_tools(mut self, enabled: bool) -> Self {
        self.guest_tools = enabled;
        *self
            .guest_tools_handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = enabled;
        self
    }

    /// A clone of the shared guest-tools switch, for live updates after this
    /// configuration has been handed to [`serve`].
    #[must_use]
    pub fn guest_tools_handle(&self) -> Arc<RwLock<bool>> {
        Arc::clone(&self.guest_tools_handle)
    }

    /// Records up to `MAX_PREVIOUS_TOKENS` recently valid bridge tokens for
    /// conf reconciliation. They authorize only
    /// `/tools/guest-agent.version`, `/tools/guest-tools.conf` and
    /// `/tools/guest-tools-daemon.conf`: a guest agent or root daemon still
    /// holding a rotated token can fetch the conf naming the current one and
    /// migrate itself, without widening the bearer boundary for any other
    /// route (clipboard, DAV, input or binaries).
    #[must_use]
    pub fn with_previous_tokens(
        mut self,
        tokens: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        for token in tokens {
            let token = token.into();
            let token = token.trim();
            if !token.is_empty()
                && token != self.token
                && !self.previous_tokens.iter().any(|t| t == token)
            {
                self.previous_tokens.push(token.to_owned());
            }
            if self.previous_tokens.len() >= MAX_PREVIOUS_TOKENS {
                self.previous_tokens.truncate(MAX_PREVIOUS_TOKENS);
                break;
            }
        }
        self
    }

    /// Adds loopback ports the bridge also listens on (see
    /// [`BridgeConfig::extra_ports`]); the configured port itself and
    /// duplicates are ignored.
    #[must_use]
    pub fn with_extra_ports(mut self, ports: impl IntoIterator<Item = u16>) -> Self {
        for port in ports {
            if port != 0 && port != self.port && !self.extra_ports.contains(&port) {
                self.extra_ports.push(port);
            }
        }
        self
    }

    /// Installs the `POST /host-drag` bearer token (see
    /// [`BridgeConfig::drag_token`]). `Some("")` is treated as no token
    /// by the route handler comparison — callers pass a generated
    /// secret, never an empty string.
    #[must_use]
    pub fn with_drag_token(mut self, drag_token: Option<String>) -> Self {
        self.drag_token = drag_token;
        self
    }

    /// Installs the live drag-in relay (see [`BridgeConfig::drag_in`]).
    #[must_use]
    pub fn with_drag_in(mut self, drag_in: Option<DragInRelay>) -> Self {
        self.drag_in = drag_in;
        self
    }

    /// Requires `secret` as the `?secret=` query value on `GET /bootstrap`
    /// (see [`BridgeConfig::install_secret`]). `Some("")` is treated as
    /// unset: an empty secret can never be presented meaningfully.
    #[must_use]
    pub fn with_install_secret(mut self, install_secret: Option<String>) -> Self {
        self.install_secret = install_secret.filter(|secret| !secret.is_empty());
        self
    }
}

// Manual equality: the shared policy handle has no `Eq` of its own, and
// two configs are equal when the policies behind their handles are.
impl PartialEq for BridgeConfig {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port
            && self.token == other.token
            && self.drag_token == other.drag_token
            && match (&self.drag_in, &other.drag_in) {
                (None, None) => true,
                (Some(left), Some(right)) => left.ptr_eq(right),
                _ => false,
            }
            && self.install_secret == other.install_secret
            && self.share_dir == other.share_dir
            && self.tools_dir == other.tools_dir
            && self.guest_tools == other.guest_tools
            && *self
                .guest_tools_handle
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                == *other
                    .guest_tools_handle
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            && self.previous_tokens == other.previous_tokens
            && self.extra_ports == other.extra_ports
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
/// overlay journal: `"copy"` for clipboard captures in either
/// direction and `"drag"` for files dragged onto the guest window
/// (older launcher builds; the spelling stays on the wire for
/// compatibility). The field is additive and optional everywhere:
/// payloads posted without it (older peers) carry `None` and render
/// without a method chip, and unknown spellings are ignored rather
/// than failing the payload — but the legacy studio spelling `"drop"`
/// normalizes to [`ClipboardMethod::Drag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClipboardMethod {
    /// The user dragged files onto the guest window (kept for the wire
    /// vocabulary older launcher builds used).
    #[serde(rename = "drag", alias = "drop")]
    Drag,
    /// The payload was captured from a clipboard (either direction).
    #[serde(rename = "copy")]
    Copy,
}

impl ClipboardMethod {
    /// The canonical wire spelling of this method.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drag => "drag",
            Self::Copy => "copy",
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
    /// Clipboard requests refused by policy (503 disabled / 403 kind or
    /// direction), the only failures these counters include.
    pub errors: u64,
    /// Posts refused by slot arbitration: a stale cross-origin post that
    /// would have superseded a newer payload from the other side (409).
    #[serde(default)]
    pub refused: u64,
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
    /// Recently valid tokens accepted only for conf/manifest reconciliation.
    previous_tokens: Vec<String>,
    /// `POST /host-drag` credential; `None` or empty disables the route (`503`).
    drag_token: Option<String>,
    /// Live host-drag / guest drag-in relay; `None` disables its routes.
    drag_in: Option<DragInRelay>,
    /// `?secret=` required by `GET /bootstrap`; `None` keeps it public.
    install_secret: Option<String>,
    share_dir: PathBuf,
    /// Host-only guest-tools payload root (never inside a served share).
    tools_dir: PathBuf,
    /// Live switch for `/bootstrap` and `/tools/...`.
    guest_tools_handle: Arc<RwLock<bool>>,
    folders: Vec<SharedFolderMount>,
    clipboard: Mutex<ClipboardState>,
    /// This bridge instance's opaque session epoch (see
    /// [`next_session_epoch`]): the guest agent keys its id-scoped markers
    /// by it, because payload ids restart at 1 with every bridge session.
    session_epoch: u64,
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

/// The most recently confirmed paste: the one record owning every
/// completion fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PasteDone {
    /// Sequence the host confirmed by pressing the paste chord.
    pub(crate) seq: u64,
    /// Claim token that confirmed it, so a retried
    /// `/input/paste-done` from the same presser stays idempotent while
    /// a different token is refused even after the claim itself
    /// cleared.
    pub(crate) token: String,
    /// Whether `GET /input/paste-pending` may still serve this as the
    /// `done:<seq>` completion marker. Cleared by every newly staged
    /// paste and every newly queued `/input/type`, so a waiter that
    /// starts polling after its own queue-the-text POST can never
    /// mistake a previous paste's completion for its own; the record
    /// itself survives for the confirm-retry idempotency.
    pub(crate) announced: bool,
}

/// Bookkeeping for the staged-paste handshake: the sequence the agent is
/// currently waiting on, and the last paste the host confirmed.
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
    /// The last confirmed paste; `None` until the first confirmation and
    /// again as soon as a new paste is staged (a completion must never
    /// confirm a later paste that reuses its sequence).
    pub(crate) done: Option<PasteDone>,
}
