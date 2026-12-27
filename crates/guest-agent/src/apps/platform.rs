//! Operating-system seam of the app-jobs backend.
//!
//! The backend logic is platform-free and testable on any host; every
//! OS interaction goes through one [`Platform::call`] method. On macOS
//! the implementation runs bounded subprocesses, reads icons through
//! AppKit, moves bundles to the Trash through `NSFileManager` and talks
//! to the Accessibility API. Off macOS an unavailable implementation
//! answers every call with a failure, which keeps the agent buildable
//! and testable everywhere.

use std::path::Path;
use std::sync::Arc;

/// Result of one bounded subprocess run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutcome {
    /// Exit code when the process exited normally.
    pub code: Option<i32>,
    /// True when the timeout expired and the process was killed.
    pub timed_out: bool,
    /// Spawn failure description, when the process never started.
    pub spawn_error: Option<String>,
    /// Captured stdout, lossily decoded as UTF-8.
    pub stdout: String,
    /// Captured stderr, lossily decoded as UTF-8.
    pub stderr: String,
}

impl CommandOutcome {
    /// True only for a normal zero exit inside the timeout.
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0) && !self.timed_out && self.spawn_error.is_none()
    }

    /// A failed outcome with a spawn error description.
    #[must_use]
    pub fn spawn_failed(message: impl Into<String>) -> Self {
        Self {
            spawn_error: Some(message.into()),
            ..Self::default()
        }
    }
}

/// One running application reported by the window server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunningAppInfo {
    /// Process id.
    pub pid: i32,
    /// Bundle identifier, empty when unknown.
    pub bundle: String,
    /// Bundle path when the running application exposes one.
    pub path: Option<String>,
}

/// Window bounds in guest display points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowBounds {
    /// Left edge in display points.
    pub x: i32,
    /// Top edge in display points.
    pub y: i32,
    /// Width in display points.
    pub w: i32,
    /// Height in display points.
    pub h: i32,
}

/// Why moving a bundle to the Trash failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashFailure {
    /// The user is not allowed to remove the bundle.
    PermissionDenied,
    /// Any other failure.
    Failed(String),
}

/// Result of an AX raise attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxRaiseOutcome {
    /// The application and its window were raised.
    Raised,
    /// No AX window matched the requested id.
    WindowNotFound,
    /// The AX call itself failed.
    Failed(String),
}

/// Result of an AX resize attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxResizeOutcome {
    /// The window was resized; the reply carries the actual bounds.
    Applied(WindowBounds),
    /// No AX window matched the requested id.
    WindowNotFound,
    /// The AX call itself failed.
    Failed(String),
}

/// One platform request. Every request is self-contained so the
/// implementation stays a single dispatch function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformCall {
    /// Run `program args...` without a shell under a timeout.
    Run {
        /// Absolute program path.
        program: String,
        /// Argument vector (never a shell string).
        args: Vec<String>,
        /// Timeout in milliseconds.
        timeout_ms: u64,
    },
    /// Whether a file or directory exists at `path`.
    PathExists {
        /// Absolute path to probe.
        path: String,
    },
    /// Whether the current user can create files inside `path`.
    DirWritable {
        /// Absolute directory path to probe.
        path: String,
    },
    /// Extract a 256x256 PNG icon for an app bundle.
    IconPng {
        /// Bundle path passed to `NSWorkspace`.
        path: String,
    },
    /// Move a bundle to the user's Trash.
    TrashItem {
        /// Absolute bundle path.
        path: String,
    },
    /// List currently running applications.
    RunningApplications,
    /// Activate a running application by pid.
    Activate {
        /// Process id to activate.
        pid: i32,
    },
    /// Whether the process has Accessibility permission.
    AxTrusted,
    /// Activate `pid` and raise its window through AX.
    AxRaise {
        /// Process id.
        pid: i32,
        /// Optional CG window id to match.
        window_id: Option<u32>,
    },
    /// Resize/reposition an AX window of `pid`.
    AxResize {
        /// Process id.
        pid: i32,
        /// CG window id to match.
        window_id: u32,
        /// Target bounds in display points.
        bounds: WindowBounds,
    },
    /// Resolve an installed application path by bundle identifier.
    BundlePath {
        /// Bundle identifier.
        bundle: String,
    },
}

/// Platform reply mirrored to the request variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformReply {
    /// Reply to [`PlatformCall::Run`].
    Command(CommandOutcome),
    /// Reply to `PathExists`, `DirWritable`, `Activate`, `AxTrusted`.
    Bool(bool),
    /// Reply to [`PlatformCall::IconPng`].
    Icon(Option<Vec<u8>>),
    /// Reply to [`PlatformCall::TrashItem`].
    Trash(Result<(), TrashFailure>),
    /// Reply to [`PlatformCall::RunningApplications`].
    Running(Vec<RunningAppInfo>),
    /// Reply to [`PlatformCall::AxRaise`].
    Raised(AxRaiseOutcome),
    /// Reply to [`PlatformCall::AxResize`].
    Resized(AxResizeOutcome),
    /// Reply to [`PlatformCall::BundlePath`].
    Path(Option<String>),
    /// Variant mismatch fallback.
    None,
}

/// The single OS seam of the app backend.
pub trait Platform: Send + Sync {
    /// Executes one platform request.
    fn call(&self, call: PlatformCall) -> PlatformReply;

    /// Runs a command without a shell.
    fn run(&self, program: &str, args: &[&str], timeout_ms: u64) -> CommandOutcome {
        match self.call(PlatformCall::Run {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            timeout_ms,
        }) {
            PlatformReply::Command(outcome) => outcome,
            _ => CommandOutcome::spawn_failed("platform reply mismatch"),
        }
    }

    /// Whether `path` exists.
    fn path_exists(&self, path: &Path) -> bool {
        matches!(
            self.call(PlatformCall::PathExists {
                path: path.to_string_lossy().into_owned(),
            }),
            PlatformReply::Bool(true)
        )
    }

    /// Whether the user can write inside `path`.
    fn dir_writable(&self, path: &Path) -> bool {
        matches!(
            self.call(PlatformCall::DirWritable {
                path: path.to_string_lossy().into_owned(),
            }),
            PlatformReply::Bool(true)
        )
    }

    /// Extracts a 256x256 PNG icon for the bundle at `path`.
    fn icon_png(&self, path: &Path) -> Option<Vec<u8>> {
        match self.call(PlatformCall::IconPng {
            path: path.to_string_lossy().into_owned(),
        }) {
            PlatformReply::Icon(icon) => icon,
            _ => None,
        }
    }

    /// Moves `path` to the Trash.
    fn trash_item(&self, path: &Path) -> Result<(), TrashFailure> {
        match self.call(PlatformCall::TrashItem {
            path: path.to_string_lossy().into_owned(),
        }) {
            PlatformReply::Trash(result) => result,
            _ => Err(TrashFailure::Failed(String::from(
                "platform reply mismatch",
            ))),
        }
    }

    /// Lists running applications.
    fn running_applications(&self) -> Vec<RunningAppInfo> {
        match self.call(PlatformCall::RunningApplications) {
            PlatformReply::Running(apps) => apps,
            _ => Vec::new(),
        }
    }

    /// Activates a running application by pid.
    fn activate(&self, pid: i32) -> bool {
        matches!(
            self.call(PlatformCall::Activate { pid }),
            PlatformReply::Bool(true)
        )
    }

    /// Whether Accessibility permission is granted.
    fn ax_trusted(&self) -> bool {
        matches!(
            self.call(PlatformCall::AxTrusted),
            PlatformReply::Bool(true)
        )
    }

    /// Raises an application window through AX.
    fn ax_raise(&self, pid: i32, window_id: Option<u32>) -> AxRaiseOutcome {
        match self.call(PlatformCall::AxRaise { pid, window_id }) {
            PlatformReply::Raised(outcome) => outcome,
            _ => AxRaiseOutcome::Failed(String::from("platform reply mismatch")),
        }
    }

    /// Resizes an application window through AX.
    fn ax_resize(&self, pid: i32, window_id: u32, bounds: WindowBounds) -> AxResizeOutcome {
        match self.call(PlatformCall::AxResize {
            pid,
            window_id,
            bounds,
        }) {
            PlatformReply::Resized(outcome) => outcome,
            _ => AxResizeOutcome::Failed(String::from("platform reply mismatch")),
        }
    }

    /// Resolves an application bundle path by bundle identifier.
    fn bundle_path(&self, bundle: &str) -> Option<String> {
        match self.call(PlatformCall::BundlePath {
            bundle: bundle.to_owned(),
        }) {
            PlatformReply::Path(path) => path,
            _ => None,
        }
    }
}

/// Platform implementation used off macOS and in tests that only need
/// pure validation: every OS request fails or reports nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailablePlatform;

impl Platform for UnavailablePlatform {
    fn call(&self, call: PlatformCall) -> PlatformReply {
        match call {
            PlatformCall::Run { .. } => {
                PlatformReply::Command(CommandOutcome::spawn_failed("platform unavailable"))
            }
            PlatformCall::PathExists { .. }
            | PlatformCall::DirWritable { .. }
            | PlatformCall::Activate { .. }
            | PlatformCall::AxTrusted => PlatformReply::Bool(false),
            PlatformCall::IconPng { .. } => PlatformReply::Icon(None),
            PlatformCall::TrashItem { .. } => PlatformReply::Trash(Err(TrashFailure::Failed(
                String::from("platform unavailable"),
            ))),
            PlatformCall::RunningApplications => PlatformReply::Running(Vec::new()),
            PlatformCall::AxRaise { .. } => {
                PlatformReply::Raised(AxRaiseOutcome::Failed(String::from("platform unavailable")))
            }
            PlatformCall::AxResize { .. } => PlatformReply::Resized(AxResizeOutcome::Failed(
                String::from("platform unavailable"),
            )),
            PlatformCall::BundlePath { .. } => PlatformReply::Path(None),
        }
    }
}

/// The OS platform of this build.
#[must_use]
pub fn system_platform() -> Arc<dyn Platform> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::apps::mac::MacPlatform)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(UnavailablePlatform)
    }
}
