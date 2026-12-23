//! Agent configuration and small state-file utilities: the
//! numeric state-file reader, JSON escaping and the name/path
//! validators, the cached clipboard [`ClipPolicy`], and
//! [`AgentConfig`] built from the environment. Split out of the
//! former single-file agent
//! module for the workspace source-files line cap; the parent
//! module (agent/mod.rs) re-exports the public surface, so
//! every crate::agent path is unchanged.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use super::DEFAULT_MAX_BYTES;
use crate::bridge::PolicyHeader;

/// The slirp gateway the guest reaches the host bridge through
/// (QEMU user networking): the `REIMS_BRIDGE_HOST` fallback of the
/// DNS proxy daemon when neither the environment nor its config file
/// names a host. Mirrors the host-side `SLIRP_GATEWAY` by value —
/// this crate deliberately takes no `reims-core` dependency.
pub(crate) const SLIRP_GATEWAY_HOST: &str = "10.0.2.2";
/// Default bridge port on the slirp gateway (see
/// [`SLIRP_GATEWAY_HOST`]): the fallback port of both guest binaries
/// when the environment/plist names none.
pub(crate) const SLIRP_BRIDGE_PORT: u16 = 8080;

/// The digit slice of `text` after stripping the trailing CR/LF run
/// the shell captures tolerate, or `None` when what remains is empty
/// or holds a non-digit. Shared by `read_number_file` and
/// `parse_digits_option` so the two numeric readers can only ever
/// differ in their overflow behaviour, never in validation.
fn digits_slice(text: &str) -> Option<&str> {
    let text = text.trim_end_matches(['\r', '\n']);
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())).then_some(text)
}

/// Parses a digits-only string with the shell validators' shape:
/// one trailing CR/LF run tolerated, empty or non-digit text and
/// overflow read as `None`. The canonical digits parser the pidfile
/// reader (`supervision::read_pidfile`, narrowed to `u32` there) and
/// the staged changeCount parser delegate to.
#[must_use]
pub(super) fn parse_digits_option(text: &str) -> Option<u64> {
    digits_slice(text)?.parse().ok()
}

/// True when a `ps -ww -p <pid> -o command=` capture (already
/// trimmed by the caller, like the shell's command substitution)
/// names exactly the helper binary `bin` — a recycled pid running
/// anything else does not count as the helper. Its only production
/// caller is the unix supervision probe; the predicate itself is
/// platform-free so its unit test runs everywhere.
#[must_use]
#[cfg_attr(
    not(any(unix, test)),
    expect(
        dead_code,
        reason = "only the unix supervision probe calls this in production; the platform-free predicate is unit-tested on every host"
    )
)]
pub(super) fn ps_command_matches(command: &str, bin: &Path) -> bool {
    command == bin.to_string_lossy()
}

/// Reads the numeric contents of a state file: the plain non-negative
/// integer in `path`, or `default` when the file is missing or holds
/// anything else (the shell `read_number_file`). One trailing CR/LF
/// pair is tolerated; every file this agent writes itself is digits
/// with no newline, byte-identical to the shell forms. Overflow
/// saturates (unlike `parse_digits_option`, which reads it as
/// absent): a counter file is only ever incremented by this agent,
/// so a saturating read can never invent a reset.
#[must_use]
pub fn read_number_file(path: &Path, default: u64) -> u64 {
    let Ok(bytes) = fs::read(path) else {
        return default;
    };
    match digits_slice(&String::from_utf8_lossy(&bytes)) {
        Some(digits) => digits.bytes().fold(0u64, |value, byte| {
            value
                .saturating_mul(10)
                .saturating_add(u64::from(byte - b'0'))
        }),
        None => default,
    }
}

/// Escapes one string for embedding in a JSON string exactly like the
/// shell `json_escape`: backslash, quote, tab, CR and LF are escaped;
/// other control characters are stripped; everything else (including
/// non-ASCII) passes through unchanged.
#[must_use]
pub fn json_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\t' => escaped.push_str("\\t"),
            '\r' => escaped.push_str("\\r"),
            '\n' => escaped.push_str("\\n"),
            ch if ch.is_control() => {}
            ch => escaped.push(ch),
        }
    }
    escaped
}

/// Sanitizes an error tag to `[a-z0-9-]` (the shell `tr -dc` filter
/// used for `input_last_error`).
pub(super) fn sanitize_tag(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '-')
        .collect()
}

/// Reads a small state text file the way a shell `$(cat ...)`
/// capture does: trailing CR/LF characters are stripped (command
/// substitution drops trailing newlines) and a missing or unreadable
/// file reads as empty.
pub(super) fn read_state_text(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

/// The final path segment of a probe path string (the shell
/// `${path##*/}`; backslashes are segment separators here too so
/// Windows test paths basename the same way).
pub(super) fn path_basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// True when `path` names a file staged by a host-to-guest files
/// apply (`$HOME/ReimsClipboard-<id>/<name>`, the echo filter): the
/// home-relative prefix plus at least one further segment.
pub(super) fn is_reims_staged_path(home: &Path, path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let home_normalized = home.to_string_lossy().replace('\\', "/");
    let prefix = format!("{home_normalized}/ReimsClipboard-");
    normalized
        .strip_prefix(&prefix)
        .is_some_and(|rest| rest.contains('/'))
}

/// True when `base` may upload/register under its original basename.
/// Mirrors `reims-core`'s `is_valid_clipboard_name` semantics by
/// value (this crate takes no core dependency): non-empty, at most
/// 255 bytes, not `.`/`..` (a leading dot otherwise passes), no
/// leading/trailing space, no trailing dot, and no character that is
/// control (`char::is_control`, so the C1 range U+0080..=U+009F is
/// rejected too) or one of the reserved `/ \ : * ? " < > |`. Unicode
/// and internal spaces pass.
pub(crate) fn guest_clip_name_ok(base: &str) -> bool {
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.starts_with(' ')
        || base.ends_with(' ')
        || base.ends_with('.')
    {
        return false;
    }
    if base.len() > 255 {
        return false;
    }
    !base.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
    })
}

/// The cached clipboard policy from the bridge's `X-Clip-Policy`
/// header. Until the first longpoll answer the defaults allow
/// everything.
#[derive(Debug, Clone)]
pub(super) struct ClipPolicy {
    pub(super) enabled: bool,
    pub(super) direction: String,
    pub(super) text: bool,
    pub(super) files: bool,
    pub(super) images: bool,
}

impl Default for ClipPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            direction: String::from("bidirectional"),
            text: true,
            files: true,
            images: true,
        }
    }
}

impl ClipPolicy {
    pub(super) fn apply(&mut self, header: &PolicyHeader) {
        self.enabled = header.enabled;
        self.direction.clone_from(&header.direction);
        self.text = header.text;
        self.files = header.files;
        self.images = header.images;
    }

    fn syncs(&self, kind: &str) -> bool {
        match kind {
            "text" => self.text,
            "files" => self.files,
            "image" => self.images,
            _ => false,
        }
    }

    /// The shell `guest_upload_allowed`: master switch, a
    /// guest-to-host-capable direction, and the kind's sync bit.
    pub(super) fn guest_upload_allowed(&self, kind: &str) -> bool {
        self.enabled
            && matches!(self.direction.as_str(), "bidirectional" | "guest_to_host")
            && self.syncs(kind)
    }

    /// The shell `host_apply_allowed`: the mirror image.
    pub(super) fn host_apply_allowed(&self, kind: &str) -> bool {
        self.enabled
            && matches!(self.direction.as_str(), "bidirectional" | "host_to_guest")
            && self.syncs(kind)
    }
}

/// Agent configuration: bridge authority/token, the state directory
/// and the legacy-text size cap. The environment surface is
/// `REIMS_BRIDGE_TOKEN` (required), `REIMS_BRIDGE_HOST` /
/// `REIMS_BRIDGE_PORT` (slirp-gateway defaults),
/// `REIMS_CLIPBOARD_MAX_BYTES`, and `REIMS_AGENT_STATE_DIR`
/// overriding the default `~/.local/share/reims` state dir (the
/// test/fixture knob).
#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub(super) authority: String,
    pub(super) token: String,
    state_dir: PathBuf,
    home_dir: PathBuf,
    pub(super) max_bytes: usize,
    pub(super) longpoll_wait_secs: u64,
}

/// The user's home directory from the environment (`HOME`, then
/// `USERPROFILE`), or `.` when neither is set.
fn env_home_dir() -> PathBuf {
    for name in ["HOME", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(".")
}

/// Derives the home directory for a state dir passed to
/// [`AgentConfig::new`]: the production layout keeps state at
/// `$HOME/.local/share/reims`, so the ancestor three levels up is
/// home; test fixtures keep state one level under their root
/// (`<root>/state`), whose parent is the fixture home the
/// `ReimsClipboard-*` staging dirs must share. (`from_env` uses the
/// real `$HOME` outright.)
fn derive_home_dir(state_dir: &Path) -> PathBuf {
    let production_layout = state_dir.file_name().is_some_and(|name| name == "reims")
        && state_dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "share")
        && state_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|name| name == ".local");
    if production_layout
        && let Some(home) = state_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
        && !home.as_os_str().is_empty()
    {
        return home.to_path_buf();
    }
    if let Some(parent) = state_dir.parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    env_home_dir()
}

/// Failures of [`AgentConfig::from_env`].
#[derive(Debug, thiserror::Error)]
pub enum AgentConfigError {
    /// `REIMS_BRIDGE_TOKEN` is unset or empty (the startup
    /// requirement).
    #[error("REIMS_BRIDGE_TOKEN is required")]
    MissingToken,
}

impl AgentConfig {
    /// Builds a config for `authority` (`host:port`) and `token`,
    /// with the shell defaults for cap and longpoll wait.
    #[must_use]
    pub fn new(
        authority: impl Into<String>,
        token: impl Into<String>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        let state_dir = state_dir.into();
        let home_dir = derive_home_dir(&state_dir);
        Self {
            authority: authority.into(),
            token: token.into(),
            state_dir,
            home_dir,
            max_bytes: DEFAULT_MAX_BYTES,
            longpoll_wait_secs: 1,
        }
    }

    /// Builds a config for a loopback `addr` (tests and fixtures).
    #[must_use]
    pub fn loopback(
        addr: SocketAddr,
        token: impl Into<String>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        Self::new(addr.to_string(), token, state_dir)
    }

    /// Reads the configuration at startup: the served
    /// `guest-tools.conf` (bridge host, port, token, clipboard cap) when
    /// present, with the environment as the fallback for everything it
    /// omits.
    ///
    /// # Errors
    ///
    /// Returns [`AgentConfigError::MissingToken`] when neither the conf
    /// nor `REIMS_BRIDGE_TOKEN` provides a non-empty token.
    pub fn from_env() -> Result<Self, AgentConfigError> {
        let non_empty = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let state_dir = match std::env::var_os("REIMS_AGENT_STATE_DIR") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => match std::env::var_os("HOME") {
                Some(home) if !home.is_empty() => PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("reims"),
                _ => PathBuf::from(".local/share/reims"),
            },
        };
        // The static LaunchAgent carries no mutable setting: the conf is
        // where host/port/token/cap come from. A path override lets the
        // daemon tests point at a fixture.
        let conf_path = std::env::var_os("REIMS_GUEST_TOOLS_CONF")
            .filter(|value| !value.is_empty())
            .map_or_else(|| state_dir.join(crate::update::CONF_NAME), PathBuf::from);
        let conf = std::fs::read_to_string(&conf_path)
            .map(|text| crate::update::parse_conf(&text))
            .unwrap_or_default();
        let token = conf
            .token
            .or_else(|| non_empty("REIMS_BRIDGE_TOKEN"))
            .ok_or(AgentConfigError::MissingToken)?;
        let port = conf
            .port
            .map(|port| port.to_string())
            .or_else(|| non_empty("REIMS_BRIDGE_PORT"))
            .unwrap_or_else(|| SLIRP_BRIDGE_PORT.to_string());
        // The host placeholder is rewritten to the slirp gateway by
        // the launcher when it generates the guest plist (the same
        // token substitution the DNS proxy's default documents), so
        // it stays a literal token rather than the gateway value.
        let host = conf
            .host
            .or_else(|| non_empty("REIMS_BRIDGE_HOST"))
            .unwrap_or_else(|| String::from("REPLACE_WITH_SLIRP_GATEWAY"));
        let max_bytes = conf
            .clipboard_max_bytes
            .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
            .or_else(|| {
                non_empty("REIMS_CLIPBOARD_MAX_BYTES").and_then(|value| value.parse::<usize>().ok())
            })
            .unwrap_or(DEFAULT_MAX_BYTES);
        let home_dir = env_home_dir();
        Ok(Self {
            authority: format!("{host}:{port}"),
            token,
            state_dir,
            home_dir,
            max_bytes,
            longpoll_wait_secs: 1,
        })
    }

    /// Overrides the legacy-text size cap in bytes.
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Overrides the longpoll wait in seconds (the shell tick waits
    /// 1 s; tests shorten it).
    #[must_use]
    pub fn with_longpoll_wait_secs(mut self, wait_secs: u64) -> Self {
        self.longpoll_wait_secs = wait_secs;
        self
    }

    /// The state directory every state file lives under.
    #[must_use]
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// The bridge authority (`host:port`) the agent talks to.
    #[must_use]
    pub fn bridge_authority(&self) -> &str {
        &self.authority
    }

    /// The bridge bearer token the agent authenticates with.
    #[must_use]
    pub fn bridge_token(&self) -> &str {
        &self.token
    }

    /// Overrides the home directory the `ReimsClipboard-<id>`
    /// staging dirs live under (derived from the state dir layout;
    /// `$HOME` itself in the production layout).
    #[must_use]
    pub fn with_home_dir(mut self, home_dir: impl Into<PathBuf>) -> Self {
        self.home_dir = home_dir.into();
        self
    }

    /// The home directory every `ReimsClipboard-<id>` staging dir
    /// lives under.
    #[must_use]
    pub fn home_dir(&self) -> &Path {
        &self.home_dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_home_dir_reads_the_layout_not_the_platform() {
        // Production layout: state lives at <home>/.local/share/reims.
        assert_eq!(
            derive_home_dir(Path::new("/home/user/.local/share/reims")),
            PathBuf::from("/home/user")
        );
        // Fixture layout: one level under the fixture root.
        assert_eq!(
            derive_home_dir(Path::new("/tmp/root/state")),
            PathBuf::from("/tmp/root")
        );
        assert_eq!(
            derive_home_dir(Path::new("relative/state")),
            PathBuf::from("relative")
        );
        // A bare directory name has no parent to derive from: the
        // environment home decides.
        assert_eq!(derive_home_dir(Path::new("state")), env_home_dir());
    }

    #[cfg(windows)]
    #[test]
    fn derive_home_dir_understands_windows_separators() {
        assert_eq!(
            derive_home_dir(Path::new(r"C:\Users\me\.local\share\reims")),
            PathBuf::from(r"C:\Users\me")
        );
        assert_eq!(
            derive_home_dir(Path::new(r"C:\root\state")),
            PathBuf::from(r"C:\root")
        );
    }

    #[test]
    fn guest_clip_name_ok_matches_the_core_policy() {
        // Pin the guest mirror to core's shared clipboard-name policy
        // (`reims-core` is a dev-dependency only: the guest binary keeps
        // no production core dependency).
        for name in [
            "a",
            "note.txt",
            "ВМ-1",
            "отчёт (1).pdf",
            "файл 👨‍👩‍👧‍👦.txt",
            ".hidden",
            " lead",
            "trail ",
            "trail.",
            ".",
            "..",
            "",
            "a/b",
            "a\\b",
            "a:b",
            "a*b",
            "a?b",
            "a\"b",
            "a<b",
            "a>b",
            "a|b",
            "tab\there",
            "newline\nhere",
        ] {
            assert_eq!(
                guest_clip_name_ok(name),
                reims_core::contracts::is_valid_clipboard_name(name),
                "{name:?}"
            );
        }
        for long in [
            "a".repeat(255),
            "a".repeat(256),
            "ä".repeat(127),
            "ä".repeat(128),
        ] {
            assert_eq!(
                guest_clip_name_ok(&long),
                reims_core::contracts::is_valid_clipboard_name(&long),
                "length {}",
                long.len()
            );
        }
    }

    #[test]
    fn slirp_gateway_host_matches_the_core_contract() {
        assert_eq!(SLIRP_GATEWAY_HOST, reims_core::contracts::SLIRP_GATEWAY);
    }
}
