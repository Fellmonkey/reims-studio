//! Guest bridge for a headless CLI process.
//!
//! The iced launcher hosts the bridge in its event loop ([`super::start_bridge`]),
//! but the unattended-install worker also runs from a plain `--cli` process
//! (`vm autoinstall start` with no GUI). That process has no iced loop, so
//! this module serves the same loopback portal on a dedicated thread with a
//! small tokio runtime, and stops it by dropping the returned handle.
//!
//! Only the routes the Recovery-phase worker needs are exercised there
//! (`/reims-install` is public; `/bootstrap` carries the bridge token in
//! `install.sh`, so it is gated behind an unprinted per-process secret);
//! the full policy wiring of the GUI bridge (clipboard/DNS handles,
//! shared folders) stays with [`super::start_bridge`].

use std::path::Path;

/// A guest bridge running on its own thread for a CLI process. Dropping it
/// stops the server and joins the thread.
pub(crate) struct HeadlessBridge {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
    /// The bound port, kept for tests that bind an ephemeral one (the
    /// production caller already knows the port it asked for).
    #[cfg(test)]
    port: u16,
}

#[cfg(test)]
impl HeadlessBridge {
    /// The loopback port the server actually bound.
    fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for HeadlessBridge {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            // The receiver may already be gone if the server failed; its
            // thread exits either way and the join below reaps it.
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// The VM's persistent bridge token: read when valid, else minted, written
/// owner-only and re-read so concurrent processes converge on the file.
fn persistent_bridge_token(vm_dir: &Path) -> String {
    let path = vm_dir.join("bridge.token");
    if let Some(token) = read_bridge_token(&path) {
        return token;
    }
    let token = crate::vm::new_bridge_token();
    let _ = std::fs::create_dir_all(vm_dir);
    let _ = crate::fsutil::write_atomic_private(&path, token.as_bytes());
    read_bridge_token(&path).unwrap_or(token)
}

/// A non-empty trimmed token from `path`, when the file holds one.
fn read_bridge_token(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|token| !token.is_empty())
}

/// Serves the guest bridge on `127.0.0.1:port` for a CLI process without an
/// iced event loop. The VM's persisted bridge token is used, minted and
/// written when the file is absent (exactly like the GUI's fallback) so a
/// later route (or a later run) reads the same secret instead of a token
/// that vanished with this process; the portable `share/` folder is the
/// served directory the worker stages `reims-install.sh` into.
///
/// # Errors
///
/// Returns why the server could not bind (port busy, invalid token) or the
/// thread could not start; `port` 0 binds an ephemeral port (tests).
pub(crate) fn start_headless(
    root: &Path,
    vm_name: &str,
    port: u16,
) -> Result<HeadlessBridge, String> {
    let vm_dir = root.join("vms").join(vm_name);
    let token = persistent_bridge_token(&vm_dir);
    // `/bootstrap` serves install.sh with the persistent bridge token in it.
    // Nothing in a headless run renders that command, so the secret is a
    // fresh unguessable value that is never printed: the route stays closed
    // to every caller (including the guest) while `/reims-install`, which
    // carries no secrets, stays public for Recovery.
    let guest_tools =
        crate::read_vm_config(root, vm_name).map_or(true, |config| config.guest_tools);
    let config = reims_guest_bridge::BridgeConfig::new(port, token, root.join("share"))
        .with_tools_dir(crate::vm::guest_tools_dir(root))
        .with_guest_tools(guest_tools)
        .with_install_secret(Some(crate::vm::new_bridge_token()));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (ready, ready_rx) = std::sync::mpsc::channel::<Result<u16, String>>();
    let join = std::thread::Builder::new()
        .name(String::from("headless-guest-bridge"))
        .spawn(move || serve_on_runtime(port, config, stopped, &ready))
        .map_err(|error| format!("cannot start the guest bridge thread: {error}"))?;
    match ready_rx.recv() {
        // `_bound` is only read by the test-only field: production already
        // knows the port it asked for.
        Ok(Ok(_bound)) => Ok(HeadlessBridge {
            stop: Some(stop),
            join: Some(join),
            #[cfg(test)]
            port: _bound,
        }),
        Ok(Err(error)) => {
            // The thread already returned after reporting; reap it.
            let _ = join.join();
            Err(error)
        }
        Err(_) => {
            let _ = join.join();
            Err(String::from(
                "the guest bridge thread exited before binding",
            ))
        }
    }
}

/// Thread body: one current-thread runtime, one listener, then serve until
/// the stop channel fires or the server fails. The bind failure is reported
/// through `ready` before serving starts.
fn serve_on_runtime(
    port: u16,
    config: reims_guest_bridge::BridgeConfig,
    stopped: tokio::sync::oneshot::Receiver<()>,
    ready: &std::sync::mpsc::Sender<Result<u16, String>>,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        let _ = ready.send(Err(String::from("cannot build the guest bridge runtime")));
        return;
    };
    runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => listener,
            Err(error) => {
                let _ = ready.send(Err(format!(
                    "cannot bind the guest bridge on 127.0.0.1:{port}: {error}"
                )));
                return;
            }
        };
        let bound = listener.local_addr().map_or(port, |address| address.port());
        let _ = ready.send(Ok(bound));
        tokio::select! {
            // The handle was dropped: the process is done with the portal.
            _ = stopped => {}
            result = reims_guest_bridge::serve_on(listener, config) => {
                // A failed server ends this thread; the worker reports its
                // own fetch failures in the guest either way.
                let _ = result;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::start_headless;
    use std::io::{Read, Write};

    /// One raw loopback GET against `port`; the server answers and closes.
    fn get(port: u16, target: &str) -> String {
        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to the bridge");
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .expect("request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("response");
        response
    }

    /// The headless bridge really serves the worker's install script over
    /// loopback, and dropping its handle closes the listener.
    #[test]
    fn the_headless_bridge_serves_the_install_script_until_dropped() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let share = root.join("share");
        std::fs::create_dir_all(&share).expect("share dir");
        std::fs::write(share.join("reims-install.sh"), b"echo headless-install\n")
            .expect("install script");

        // Port 0: the kernel picks one, so parallel tests never race for it.
        let bridge = start_headless(root, "some-vm", 0).expect("headless bridge starts");
        let port = bridge.port();
        let token_path = root.join("vms").join("some-vm").join("bridge.token");
        let token = std::fs::read_to_string(&token_path).expect("the minted token is persisted");
        assert_eq!(token.trim().len(), 32, "a fresh 128-bit token: {token:?}");

        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to the bridge");
        stream
            .write_all(b"GET /reims-install HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .expect("request");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("response");
        assert!(
            response.contains("echo headless-install"),
            "the install script is served: {response}"
        );

        drop(bridge);
        assert!(
            std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
            "the listener closes with the handle"
        );

        // A second run reuses the persisted token instead of minting a new
        // one the guest agent would not know.
        let bridge = start_headless(root, "some-vm", 0).expect("headless bridge restarts");
        assert_eq!(
            std::fs::read_to_string(&token_path).expect("token"),
            token,
            "the token survives the process's bridge"
        );
        drop(bridge);
    }

    /// `/bootstrap` serves `install.sh` with the persistent bridge token, so
    /// the headless bridge must keep it closed: its install secret is a
    /// per-process unguessable value that is never rendered anywhere. The
    /// Recovery script (`/reims-install`) carries no secrets and stays
    /// public for the worker's single typed curl line.
    #[test]
    fn headless_bridge_keeps_bootstrap_closed_but_serves_reims_install() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let share = root.join("share");
        std::fs::create_dir_all(&share).expect("share dir");
        std::fs::write(share.join("install.sh"), b"echo bootstrap-token\n").expect("install.sh");
        std::fs::write(share.join("reims-install.sh"), b"echo recovery\n").expect("reims-install");

        let bridge = start_headless(root, "some-vm", 0).expect("headless bridge starts");
        let port = bridge.port();

        let response = get(port, "/bootstrap");
        assert!(
            response.contains("401 Unauthorized"),
            "bootstrap must be closed without the secret: {response}"
        );
        let response = get(port, "/bootstrap?secret=00000000000000000000000000000000");
        assert!(
            response.contains("401 Unauthorized"),
            "a guessed secret must be refused: {response}"
        );
        let response = get(port, "/reims-install");
        assert!(
            response.contains("echo recovery"),
            "the Recovery script stays public: {response}"
        );
        drop(bridge);
    }

    /// A port already in use is refused with the bind error instead of a
    /// silently dead bridge thread.
    #[test]
    fn a_busy_port_is_reported() {
        let directory = tempfile::tempdir().expect("temp dir");
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("hold a port");
        let port = listener.local_addr().expect("addr").port();
        let error = start_headless(directory.path(), "some-vm", port)
            .err()
            .expect("a busy port must refuse");
        assert!(error.contains("cannot bind the guest bridge"), "{error}");
    }
}
