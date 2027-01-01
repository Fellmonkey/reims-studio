//! Stream display profile: ephemeral runtime files, VNC endpoint selection,
//! and the per-start `reims-ctl` fragment.
//!
//! Everything under `vms/<name>/runtime/` is launcher-owned ephemeral state:
//! the per-launch VNC password, the published endpoint, the current Stream
//! view and the stale VNC socket. `apps.json` and `app-icons/` outlive a
//! stop and are left untouched by [`cleanup_stream_runtime`].

use std::io;
use std::path::{Path, PathBuf};

use rand::RngExt as _;
use reims_core::prelude::{
    Resolution, StreamView, VmConfig, effective_headless_max_res, nearest_shape, reduced_ratio,
    shape_step,
};

use crate::actions::ctl::join_tokens;
use crate::fsutil;

/// Per-start environment variable the stream engine reads at launch for the
/// headless display mode (`<width>x<height>`).
pub(crate) const HEADLESS_MODE_ENV: &str = "REIMS_VGPU_HEADLESS_MODE";

/// Width the stream engine accepts in [`HEADLESS_MODE_ENV`], in pixels.
const HEADLESS_MODE_MIN_WIDTH: u32 = 640;
/// Height the stream engine accepts in [`HEADLESS_MODE_ENV`], in pixels.
const HEADLESS_MODE_MIN_HEIGHT: u32 = 360;
/// Largest side the stream engine accepts in [`HEADLESS_MODE_ENV`], in pixels.
const HEADLESS_MODE_MAX_SIDE: u32 = 7680;

/// Published VNC endpoint (`unix:<abs path>` or `tcp:127.0.0.1:<port>`).
pub(crate) const ENDPOINT_FILE: &str = "stream.endpoint";
/// Per-launch VNC password, 8 ASCII `[A-Za-z0-9]` with no newline.
pub(crate) const PASSWORD_FILE: &str = "stream.password";
/// Current Stream view (`app_windows` or `mac_mode` plus a newline).
pub(crate) const SESSION_VIEW_FILE: &str = "session.view";
/// AF_UNIX socket QEMU VNC listens on inside the runtime folder when the
/// path fits `sun_path`.
pub(crate) const VNC_SOCKET_FILE: &str = "vnc.sock";
/// Exact length of a VNC password (the DES key has 8 bytes).
pub(crate) const VNC_PASSWORD_LEN: usize = 8;
/// Lowest TCP port QEMU VNC can bind (`display = 0`).
const VNC_TCP_PORT_MIN: u16 = 5900;

/// A parsed VNC endpoint, as written to `stream.endpoint`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamEndpoint {
    /// `unix:<absolute path>` AF_UNIX socket (the current endpoint on both
    /// hosts; Windows AF_UNIX is supported by the bundled QEMU builds).
    Unix(PathBuf),
    /// `tcp:127.0.0.1:<port>` loopback fallback, kept for a future engine or
    /// host that cannot use a Unix socket. Never binds a non-loopback
    /// interface.
    TcpLoopback {
        /// Actual TCP port (`5900..=65535`), not the QEMU display number.
        port: u16,
    },
}

impl StreamEndpoint {
    /// The Unix-socket endpoint for `path`.
    #[must_use]
    pub(crate) fn unix(path: impl Into<PathBuf>) -> Self {
        Self::Unix(path.into())
    }

    /// Parses one `stream.endpoint` line (a trailing CR/LF is ignored).
    ///
    /// # Errors
    ///
    /// Returns an English reason when the line names neither an absolute
    /// `unix:` path nor the loopback `tcp:` form.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let line = text.trim_end_matches(['\r', '\n']);
        if let Some(path) = line.strip_prefix("unix:") {
            if !is_absolute_socket_path(path) {
                return Err(String::from(
                    "stream endpoint unix path must be absolute and printable",
                ));
            }
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        if let Some(rest) = line.strip_prefix("tcp:") {
            let Some((host, port)) = rest.split_once(':') else {
                return Err(String::from(
                    "stream endpoint tcp form is tcp:127.0.0.1:<port>",
                ));
            };
            if host != "127.0.0.1" {
                return Err(String::from(
                    "stream endpoint tcp form must bind loopback 127.0.0.1",
                ));
            }
            let port: u16 = port
                .parse()
                .map_err(|_| String::from("stream endpoint tcp port is not a number"))?;
            if port < VNC_TCP_PORT_MIN {
                return Err(format!(
                    "stream endpoint tcp port must be at least {VNC_TCP_PORT_MIN}"
                ));
            }
            return Ok(Self::TcpLoopback { port });
        }
        Err(String::from(
            "stream endpoint must start with unix: or tcp:",
        ))
    }

    /// The exact line written to `stream.endpoint` (without the newline).
    #[must_use]
    pub(crate) fn to_line(&self) -> String {
        match self {
            Self::Unix(path) => format!("unix:{}", forward_slashes(path)),
            Self::TcpLoopback { port } => format!("tcp:127.0.0.1:{port}"),
        }
    }

    /// The QEMU `-vnc` option value for this endpoint: `display=gfx` with
    /// VNC authentication, and no host display backend.
    ///
    /// # Errors
    ///
    /// Returns a reason when a TCP endpoint cannot be expressed as a QEMU
    /// display number.
    pub(crate) fn vnc_argument(&self) -> Result<String, String> {
        match self {
            Self::Unix(path) => Ok(format!(
                "unix:{},password=on,display=gfx",
                forward_slashes(path)
            )),
            Self::TcpLoopback { port } => {
                let display = port
                    .checked_sub(VNC_TCP_PORT_MIN)
                    .ok_or_else(|| String::from("stream endpoint tcp port is below 5900"))?;
                Ok(format!(
                    "127.0.0.1:{display},display=gfx,password=on,ipv4=on,ipv6=off"
                ))
            }
        }
    }

    /// The Unix socket path this endpoint names, if any.
    #[must_use]
    pub(crate) fn socket_path(&self) -> Option<&Path> {
        match self {
            Self::Unix(path) => Some(path),
            Self::TcpLoopback { .. } => None,
        }
    }
}

/// The headless display mode for one Stream start: the VM's configured
/// resolution, capped by [`effective_headless_max_res`].
///
/// This is a maximum, never a target: a VM configured smaller than the cap
/// keeps its configured size. When the configured resolution exceeds the cap,
/// [`capped_headless_resolution`] scales it down while preserving its shape,
/// using the contract's shape helpers so the emitted mode is aligned to the
/// engine's accepted steps and stays inside the engine's valid range.
#[must_use]
pub(crate) fn headless_mode_resolution(config: &VmConfig) -> Resolution {
    capped_headless_resolution(config.resolution, effective_headless_max_res(config))
}

/// The pure cap policy behind [`headless_mode_resolution`].
///
/// A configured resolution already within `cap` is returned unchanged. One
/// that exceeds `cap` is fitted to the largest multiple of its nearest
/// supported shape step that fits both the cap and the configured size; if no
/// such aligned shape is inside the engine's accepted range, the result is the
/// per-side minimum of the configured size and the cap instead.
#[must_use]
pub(crate) fn capped_headless_resolution(configured: Resolution, cap: Resolution) -> Resolution {
    let bounded = Resolution {
        width: configured.width.min(cap.width),
        height: configured.height.min(cap.height),
    };
    if configured.width == 0 || configured.height == 0 || cap.width == 0 || cap.height == 0 {
        return bounded;
    }
    if bounded == configured {
        return configured;
    }
    scaled_shape_within_cap(configured, cap).unwrap_or(bounded)
}

/// The configured shape scaled to the largest aligned mode inside `cap`, or
/// `None` when the shape helpers admit no in-range mode.
fn scaled_shape_within_cap(configured: Resolution, cap: Resolution) -> Option<Resolution> {
    let (width, height) = reduced_ratio(configured.width, configured.height);
    let (shape_width, shape_height) = nearest_shape(width, height);
    let (step_width, step_height) = shape_step(shape_width, shape_height);
    if step_width == 0 || step_height == 0 {
        return None;
    }
    let steps = (cap.width / step_width).min(cap.height / step_height);
    if steps == 0 {
        return None;
    }
    let width = step_width.checked_mul(steps)?;
    let height = step_height.checked_mul(steps)?;
    let valid = width <= configured.width
        && height <= configured.height
        && width <= cap.width
        && height <= cap.height
        && width >= HEADLESS_MODE_MIN_WIDTH
        && height >= HEADLESS_MODE_MIN_HEIGHT
        && width <= HEADLESS_MODE_MAX_SIDE
        && height <= HEADLESS_MODE_MAX_SIDE;
    valid.then_some(Resolution { width, height })
}

/// The `KEY=VALUE` pair passed as one `--env` argument for one Stream start.
#[must_use]
pub(crate) fn headless_mode_env(config: &VmConfig) -> String {
    let mode = headless_mode_resolution(config);
    format!("{HEADLESS_MODE_ENV}={mode}")
}

/// The per-start Stream fragment handed to `reims-ctl start`:
/// `--headless --extra-args <extra_args> --env <each env pair>`.
///
/// The fragment is applied per start and never written to `vm.toml` or the
/// registration's persisted `extra_args`. Besides `--headless` itself
/// (which sets the engine's headless window mode), `env` carries the
/// per-start [`HEADLESS_MODE_ENV`] headless size cap as one `--env` pair.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct StreamFragment {
    /// One shell-quoted `--extra-args` value.
    pub(crate) extra_args: String,
    /// `KEY=VALUE` pairs passed as repeated `--env` flags.
    pub(crate) env: Vec<String>,
}

impl StreamFragment {
    /// Builds the Stream fragment for `endpoint` and `config`:
    /// `-vnc <endpoint>,password=on,display=gfx -set drive.disk.detect-zeroes=on`
    /// with [`HEADLESS_MODE_ENV`] in `env`.
    ///
    /// `extra_args` is rendered through the launcher's one token quoter so
    /// a runtime path containing whitespace stays one QEMU token.
    ///
    /// # Errors
    ///
    /// Returns the endpoint formatting failure.
    pub(crate) fn for_endpoint(
        endpoint: &StreamEndpoint,
        config: &VmConfig,
    ) -> Result<Self, String> {
        let vnc = endpoint.vnc_argument()?;
        let tokens = [
            String::from("-vnc"),
            vnc,
            String::from("-set"),
            String::from("drive.disk.detect-zeroes=on"),
        ];
        Ok(Self {
            extra_args: join_tokens(&tokens),
            env: vec![headless_mode_env(config)],
        })
    }
}

/// The runtime paths and geometry of one Stream start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamRuntime {
    /// `vms/<name>/runtime/`.
    pub(crate) runtime_dir: PathBuf,
    /// Socket QEMU's `-vnc unix:` binds (inside `runtime_dir`, or the short
    /// temp fallback when the runtime path exceeds `sun_path`).
    pub(crate) socket_path: PathBuf,
    /// `runtime/stream.endpoint`.
    pub(crate) endpoint_path: PathBuf,
    /// `runtime/stream.password`.
    pub(crate) password_path: PathBuf,
}

impl StreamRuntime {
    /// Prepares the ephemeral files for one Stream start: creates the
    /// private runtime folder, removes a stale VNC socket and stale endpoint,
    /// generates and writes a fresh per-launch password, and records
    /// `view` in `session.view`.
    ///
    /// `stream.endpoint` is deliberately not written here: it is published
    /// only after QMP `set_password` and VNC readiness.
    ///
    /// # Errors
    ///
    /// Returns the folder, removal or private-file write failure.
    pub(crate) fn prepare(root: &Path, name: &str, view: StreamView) -> io::Result<Self> {
        let runtime_dir = crate::vm_paths::runtime_dir(root, name);
        ensure_private_dir(&runtime_dir)?;
        let socket_path = vnc_socket_path(&runtime_dir);
        if let Some(parent) = socket_path.parent()
            && parent != runtime_dir.as_path()
        {
            ensure_private_dir(parent)?;
        }
        remove_if_exists(&socket_path)?;
        let runtime = Self {
            endpoint_path: runtime_dir.join(ENDPOINT_FILE),
            password_path: runtime_dir.join(PASSWORD_FILE),
            socket_path,
            runtime_dir,
        };
        // A crash can leave the previous launch's endpoint behind; it must
        // not let a reader connect before this launch's password is set.
        remove_if_exists(&runtime.endpoint_path)?;
        let password = generate_vnc_password();
        fsutil::write_atomic_private(&runtime.password_path, password.as_bytes())?;
        runtime.write_session_view(view)?;
        Ok(runtime)
    }

    /// The Unix-socket endpoint this runtime prepared.
    #[must_use]
    pub(crate) fn endpoint(&self) -> StreamEndpoint {
        StreamEndpoint::unix(self.socket_path.clone())
    }

    /// Builds the per-start Stream fragment for this runtime and `config`.
    ///
    /// # Errors
    ///
    /// Returns the endpoint formatting failure.
    pub(crate) fn fragment(&self, config: &VmConfig) -> Result<StreamFragment, String> {
        StreamFragment::for_endpoint(&self.endpoint(), config)
    }

    /// The current per-launch VNC password.
    ///
    /// # Errors
    ///
    /// Returns `InvalidData` when the password file is missing or malformed.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "typed runtime accessor kept for the Stream lifecycle API"
        )
    )]
    pub(crate) fn read_password(&self) -> io::Result<String> {
        read_stream_password(&self.runtime_dir).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stream password is missing or malformed",
            )
        })
    }

    /// Atomically publishes the VNC endpoint after QMP `set_password` and
    /// readiness (one line plus `\n`, owner-only).
    ///
    /// # Errors
    ///
    /// Returns the private atomic-write failure.
    pub(crate) fn publish_endpoint(&self, endpoint: &StreamEndpoint) -> io::Result<()> {
        let mut line = endpoint.to_line();
        line.push('\n');
        fsutil::write_atomic_private(&self.endpoint_path, line.as_bytes())
    }

    /// Reads the published endpoint, `None` while it is absent.
    ///
    /// # Errors
    ///
    /// Returns the read failure or `InvalidData` for an unparsable line.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "typed runtime accessor kept for the Stream lifecycle API"
        )
    )]
    pub(crate) fn read_endpoint(&self) -> io::Result<Option<StreamEndpoint>> {
        read_stream_endpoint(&self.runtime_dir)
    }

    /// Updates `session.view` for a live view switch (App windows <-> Mac
    /// mode; no restart).
    ///
    /// # Errors
    ///
    /// Returns the private atomic-write failure.
    pub(crate) fn write_session_view(&self, view: StreamView) -> io::Result<()> {
        write_session_view(&self.runtime_dir, view)
    }
}

/// The Stream view a fresh Stream start opens with: `default_view_mode`'s
/// view, or App windows when the preference is Window or absent (the same
/// fallback a resume uses).
#[must_use]
pub(crate) fn initial_stream_view(config: &VmConfig) -> StreamView {
    config
        .default_view_mode
        .stream_view()
        .unwrap_or(StreamView::AppWindows)
}

/// Generates a fresh 8-character `[A-Za-z0-9]` VNC password from the
/// thread-local CSPRNG (no modulo bias: bytes 248..=255 are rejected).
#[must_use]
pub(crate) fn generate_vnc_password() -> String {
    const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    // 62 * 4 = 248: the largest multiple of the alphabet length below 256.
    const LIMIT: u8 = 248;
    let mut rng = rand::rng();
    let mut password = String::with_capacity(VNC_PASSWORD_LEN);
    while password.len() < VNC_PASSWORD_LEN {
        let byte: u8 = rng.random();
        if byte < LIMIT {
            let index = usize::from(byte % 62);
            password.push(char::from(ALPHABET[index]));
        }
    }
    password
}

/// Reads `runtime/stream.password`, ignoring one trailing newline (writers
/// emit no newline; readers accept one).
#[must_use]
pub(crate) fn read_stream_password(runtime_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(runtime_dir.join(PASSWORD_FILE)).ok()?;
    let text = raw.trim();
    (text.len() == VNC_PASSWORD_LEN && text.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| text.to_owned())
}

/// Writes `runtime/session.view` (`<view>\n`, owner-only, atomically).
///
/// # Errors
///
/// Returns the atomic private-write failure.
pub(crate) fn write_session_view(runtime_dir: &Path, view: StreamView) -> io::Result<()> {
    let text = format!("{}\n", view.as_str());
    fsutil::write_atomic_private(&runtime_dir.join(SESSION_VIEW_FILE), text.as_bytes())
}

/// Reads `runtime/session.view`, `None` when absent or unrecognised.
#[must_use]
pub(crate) fn read_session_view(runtime_dir: &Path) -> Option<StreamView> {
    let text = std::fs::read_to_string(runtime_dir.join(SESSION_VIEW_FILE)).ok()?;
    StreamView::from_name(&text)
}

/// Reads `runtime/stream.endpoint`, `None` when absent.
///
/// # Errors
///
/// Returns the read failure or `InvalidData` for an unparsable endpoint line.
pub(crate) fn read_stream_endpoint(runtime_dir: &Path) -> io::Result<Option<StreamEndpoint>> {
    let path = runtime_dir.join(ENDPOINT_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => StreamEndpoint::parse(&text)
            .map(Some)
            .map_err(|reason| io::Error::new(io::ErrorKind::InvalidData, reason)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The VNC socket path for `runtime_dir`: `runtime/vnc.sock` when it fits
/// the shared `sun_path` bound, else `<temp>/reims-stream/<fnv1a>.sock`
/// (deterministic, so preparation and cleanup agree).
#[must_use]
pub(crate) fn vnc_socket_path(runtime_dir: &Path) -> PathBuf {
    const SOCKET_PATH_MAX: usize = reims_core::units::MAX_UNIX_SOCKET_PATH;
    let candidate = runtime_dir.join(VNC_SOCKET_FILE);
    if candidate.as_os_str().len() <= SOCKET_PATH_MAX {
        return candidate;
    }
    let seed = format!("{}:vnc", runtime_dir.to_string_lossy());
    std::env::temp_dir().join("reims-stream").join(format!(
        "{:016x}.sock",
        reims_core::units::fnv1a(seed.as_bytes())
    ))
}

/// Removes the Stream ephemeral files of `name`: `stream.endpoint`,
/// `stream.password`, `session.view`, the VNC socket (including a published
/// endpoint path and the long-path temp fallback). `apps.json` and
/// `app-icons/` survive, and a missing runtime folder is success.
///
/// # Errors
///
/// Returns the first removal failure other than `NotFound`.
pub(crate) fn cleanup_stream_runtime(root: &Path, name: &str) -> io::Result<()> {
    let runtime_dir = crate::vm_paths::runtime_dir(root, name);
    let published_socket = read_stream_endpoint(&runtime_dir)
        .ok()
        .flatten()
        .and_then(|endpoint| endpoint.socket_path().map(Path::to_path_buf));
    let mut paths = vec![
        runtime_dir.join(ENDPOINT_FILE),
        runtime_dir.join(PASSWORD_FILE),
        runtime_dir.join(SESSION_VIEW_FILE),
        vnc_socket_path(&runtime_dir),
    ];
    if let Some(socket) = published_socket
        && !paths.contains(&socket)
    {
        paths.push(socket);
    }
    let mut first_error: Option<io::Error> = None;
    for path in paths {
        if let Err(error) = remove_if_exists(&path) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Removes one file, treating an absent path as success.
fn remove_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Creates `dir` with owner-only permissions on Unix (`0700`).
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Slash-spelled path for QEMU's `-vnc unix:` and `stream.endpoint`: both
/// Windows AF_UNIX and POSIX take forward slashes, and a forward-slash
/// spelling avoids backslash quoting.
fn forward_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Whether `path` spells an absolute filesystem path on either host (a
/// POSIX root, a Windows drive root, or a UNC prefix), cross-platform like
/// `vm.toml`'s path validation and free of control characters.
fn is_absolute_socket_path(path: &str) -> bool {
    if path.is_empty() || path.chars().any(char::is_control) {
        return false;
    }
    if path.starts_with('/') || path.starts_with("\\\\") {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

#[cfg(test)]
mod tests;
