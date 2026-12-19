//! `reims-clip-tool` — bundled clipboard helper for Reims Studio.
//!
//! Why this exists: minimal X11 installs (e.g. a stock Xubuntu/Xfce VM)
//! may have **no** `wl-copy`/`wl-paste`/`xclip`/`xsel` at all, which
//! killed host↔guest clipboard transfer there. This helper is shipped
//! next to the launcher binary and implements the X11 side natively
//! (pure-Rust `x11rb`, no C libraries, no subprocess clipboard tool).
//! On Wayland it does not speak the protocol itself: it delegates by
//! re-execing the system's `wl-copy`/`wl-paste` with translated args,
//! preserving wl-clipboard's own daemonization. If neither an X11
//! session nor the wl tools are usable it exits nonzero and the
//! platform caller falls back to the system tools / staging exactly
//! as before this crate existed.
//!
//! # CLI compatibility
//!
//! The argument shapes are exactly the ones `reims-platform`'s Linux
//! clipboard path uses, plus the wl-style spellings. The full help
//! text (printed by `--help` and on usage errors) is the `USAGE`
//! constant in the `args` module; it also documents the `-o`/`-i`
//! precedence and how dash-prefixed option values are consumed.
//! `-selection <name>` (any case) selects the X11 selection; the
//! wl flag `--primary` selects `PRIMARY`, `--clipboard` the clipboard
//! (the default). `-t TARGETS` on a read is the targets listing.
//! Exit codes: `0` success, `1` runtime failure (no session, refused
//! selection, I/O), `2` usage error. Unknown options are errors —
//! silently ignoring a semantics-changing flag would corrupt payloads.
//!
//! # Daemonize protocol (X11 write side)
//!
//! Zero-dependency constraint: no `fork`/`setsid` (that would need
//! libc). Instead the write path is two processes of this same binary:
//!
//! 1. **Parent** creates a unique readiness-file path in the temp dir,
//!    generates a per-invocation nonce (16 bytes from `/dev/urandom`,
//!    hex-encoded; if that read fails, time+pid salting - see the
//!    `daemon` module), unlinks any stale ready file at that path, and
//!    spawns itself as a child with `REIMS_CLIP_TOOL_DAEMON=1`,
//!    `REIMS_CLIP_TOOL_READY=<path>`,
//!    `REIMS_CLIP_TOOL_READY_NONCE=<nonce>`, the canonical args
//!    `-selection <sel> -t <mime>`, stdin piped. It streams its own
//!    stdin into the child's stdin and closes it (the child buffers the
//!    payload it must serve; the parent keeps no second copy).
//! 2. **Child** reads the payload, connects to X11, creates a window,
//!    claims the selection (`SetSelectionOwner`), verifies ownership
//!    (`GetSelectionOwner`), creates the readiness file containing
//!    the nonce (`create_new`, refusing to overwrite), then serves
//!    `SelectionRequest` events until replaced (`SelectionClear` →
//!    exit 0), which is exactly how a new owner replaces the old one.
//! 3. **Parent** polls for the readiness file *containing its nonce*
//!    (bounded 2 s, also watching for early child exit; on timeout it
//!    kills the child). A nonce match means the selection is *already
//!    owned* when the parent exits 0, so a caller that exits
//!    immediately after spawn still leaves a live owner behind. The
//!    parent then exits and the child is orphaned (reparented to
//!    init) and keeps serving. Mere existence of the file proves
//!    nothing: only a child handed the nonce can produce its content.
//!
//! Known limitation of the std-only spawn: the child stays in the
//! parent's session (no `setsid`), so a terminal `SIGHUP` can still
//! reach it. Launched from the GUI app (the intended caller) there is
//! no controlling terminal to deliver that signal.
//!
//! # X11 serving limits (documented, not hidden)
//!
//! * Replies are plain `ChangeProperty` transfers — **no `INCR`**
//!   chunking in either direction. Payloads here (`text/uri-list`,
//!   text, PNG up to a few MB) are served as one property; a payload
//!   larger than the server's maximum request size (commonly 256 KiB
//!   without BIG-REQUESTS) may be rejected by the server, in which
//!   case the request is refused (property `None`) and the platform
//!   falls through to the next tool. Reading a selection whose owner
//!   replies with `INCR` likewise fails cleanly (nonzero, no output).
//! * Reads cap accumulated payload at 64 MiB: a larger reply fails
//!   with `selection payload exceeds 64 MiB cap` instead of buffering
//!   without bound.
//! * `MULTIPLE` requests are not advertised and are refused; clients
//!   check `TARGETS` first and only ask for advertised targets.
//! * `STRING` alias replies carry the payload bytes as-is (UTF-8
//!   assumptions hold for the text types transferred here).
//! * Standalone callers must bound execution externally: the platform
//!   runner kills the helper at its timeouts, while internal X11
//!   replies are otherwise unbounded (no per-reply deadline beyond
//!   the bounded waits for readiness and `SelectionNotify`).
//!
//! # Wayland delegation
//!
//! If `WAYLAND_DISPLAY` is set, the selection is `CLIPBOARD` or
//! `PRIMARY`, and the wl tool for the operation is on `PATH`, this
//! process `exec`s it (same process image, stdin/stdout inherited)
//! with wl-compatible args translated from whatever spelling was
//! received: write → `wl-copy [--primary] --type <mime>`, read →
//! `wl-paste [--primary] -t <mime>`, targets →
//! `wl-paste [--primary] --list-types`. On non-Unix platforms the tool
//! is spawned and waited on instead of `exec`ed. Either way this
//! process exits with the wl tool's own exit code. If the exec itself
//! fails, or no wl tool exists (e.g. XWayland-only), the X11 path is
//! tried on Linux; on other platforms the helper then exits nonzero.

mod args;
mod targets;
mod wayland;

#[cfg(any(target_os = "linux", test))]
mod x11;

use std::io::Write as _;

use args::{Mode, ParsedArgs, USAGE, parse_args};
use wayland::{exec_wayland_tool, find_on_path, is_daemon_child, wayland_delegation};

/// Set on the spawned serving child (see crate docs, "Daemonize protocol").
pub(crate) const DAEMON_ENV: &str = "REIMS_CLIP_TOOL_DAEMON";
/// Readiness-file path handed to the serving child via the environment.
#[cfg(target_os = "linux")]
pub(crate) const READY_ENV: &str = "REIMS_CLIP_TOOL_READY";
/// Per-invocation ready-file nonce handed to the serving child via the
/// environment; the child writes it as the ready file's content and
/// the parent verifies it before trusting readiness.
#[cfg(target_os = "linux")]
pub(crate) const READY_NONCE_ENV: &str = "REIMS_CLIP_TOOL_READY_NONCE";

/// Writes `bytes` to stdout under a lock, returning 0 on success and
/// 1 on failure. Used for `--help`/`--version` instead of `print!`/
/// `println!`, which panic when stdout is a closed pipe (EPIPE).
fn write_stdout(bytes: &[u8]) -> i32 {
    let mut stdout = std::io::stdout().lock();
    match stdout.write_all(bytes).and_then(|()| stdout.flush()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Top-level dispatch after parsing: Wayland delegation first (but
/// never for the daemon child, which exists to serve X11), then the
/// X11 backend on Linux. Returns the process exit code.
fn dispatch_tool(parsed: &ParsedArgs) -> i32 {
    if !is_daemon_child()
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
        && let Some((tool, args)) = wayland_delegation(parsed)
        && let Some(path) = find_on_path(tool)
    {
        match exec_wayland_tool(&path, &args) {
            Ok(code) => return code,
            Err(error) => {
                eprintln!("reims-clip-tool: delegating to {tool} failed ({error}); trying X11");
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        x11::run(parsed)
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!(
            "reims-clip-tool: the native clipboard backend is Linux-only; \
             no Wayland tool was usable on this platform"
        );
        1
    }
}

fn main() {
    let mut argv = std::env::args_os();
    let program = argv
        .next()
        .map(|arg| arg.to_string_lossy().into_owned())
        .unwrap_or_else(|| "reims-clip-tool".to_string());
    let args: Vec<String> = argv.map(|arg| arg.to_string_lossy().into_owned()).collect();
    let parsed = match parse_args(&program, &args) {
        Ok(parsed) => parsed,
        Err(error) => {
            // Best-effort: stderr may be closed; exit code 2 is the
            // signal the caller acts on.
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "reims-clip-tool: {error}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let code = match parsed.mode {
        Mode::Help => write_stdout(USAGE.as_bytes()),
        Mode::Version => {
            write_stdout(format!("reims-clip-tool {}\n", env!("CARGO_PKG_VERSION")).as_bytes())
        }
        _ => dispatch_tool(&parsed),
    };
    std::process::exit(code);
}
