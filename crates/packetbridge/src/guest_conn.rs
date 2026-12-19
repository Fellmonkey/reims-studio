//! Guest chardev connection plumbing: the installed connection's handles,
//! the reader that decodes QEMU stream frames from it, the writer that
//! drains the bridge queue back to it, and the accept loop that admits it.
//!
//! Kept away from the hub/bridge orchestration in `lib.rs` so each file
//! stays reviewable; the types are crate-internal, not part of the API.

use std::io;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::stream::read_stream_frame_into;
use crate::unix_sock::{StreamWrite, UnixListener, UnixStream};
use crate::{BridgeConfig, BridgeCore, WRITE_STALL_TIMEOUT};

/// The installed guest connection.
pub(crate) struct ConnHandles {
    pub(crate) id: u64,
    /// The accepted stream itself, kept solely to wake blocked reads and
    /// writes at shutdown (duplicates share the socket, so one shutdown
    /// covers both directions).
    pub(crate) read: UnixStream,
    /// The write side handed to [`write_loop`]: cloned once when the
    /// connection is installed, with the stall timeout set once on it.
    pub(crate) write: Arc<UnixStream>,
}

/// Simplified MVP peer authorization.
///
/// The per-VM socket lives in a directory the launcher creates for that
/// one VM; any AF_UNIX peer able to connect is therefore that VM's QEMU
/// chardev. The Go implementation's full PID + executable-image + pidfile
/// verification is a documented follow-up for the integration phase.
fn authorize_peer(_stream: &UnixStream, _cfg: &BridgeConfig) -> bool {
    true
}

/// Serves one accepted guest chardev until it disconnects: installs the
/// connection (cloning the write handle and setting its stall timeout
/// once), then reads frames into one reused buffer.
pub(crate) fn serve_guest_conn(core: Arc<BridgeCore>, stream: UnixStream) {
    if !authorize_peer(&stream, &core.cfg) {
        return;
    }
    let write = match stream.try_clone() {
        Ok(handle) => handle,
        Err(_) => return,
    };
    // The stall budget is a property of the connection, not of each frame:
    // set it once on the handle `write_loop` will use.
    let _ = write.set_write_timeout(Some(WRITE_STALL_TIMEOUT));
    let id = core.conn_seq.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let Ok(mut slot) = core.conn.lock() else {
            return;
        };
        if core.closed.load(Ordering::SeqCst) || slot.is_some() {
            return;
        }
        *slot = Some(ConnHandles {
            id,
            read: stream,
            write: Arc::new(write),
        });
    }
    let read_handle = {
        let Ok(slot) = core.conn.lock() else {
            return;
        };
        match slot.as_ref().and_then(|h| h.read.try_clone().ok()) {
            Some(handle) => handle,
            None => return,
        }
    };
    // One buffer for the whole connection: each frame is read into it and
    // handed onward by reference.
    let mut buf = Vec::new();
    while let Ok(true) = read_stream_frame_into(&read_handle, &mut buf) {
        core.handle_guest_frame(&buf);
    }
    if let Ok(mut slot) = core.conn.lock()
        && slot.as_ref().is_some_and(|h| h.id == id)
    {
        *slot = None;
    }
}

/// Maximum guest connections parked in [`serve_guest_conn`] at once;
/// further connects are dropped until a parked one finishes.
const MAX_PENDING_GUEST_CONNS: usize = 16;

pub(crate) fn accept_loop(
    core: Arc<BridgeCore>,
    listener: Arc<UnixListener>,
    serve_threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    crate::unix_sock::accept_loop(
        &core,
        &listener,
        MAX_PENDING_GUEST_CONNS,
        &serve_threads,
        |core, conn| serve_guest_conn(Arc::clone(core), conn),
    );
}

/// Drains the bridge queue to the guest chardev: each queued item already
/// carries its length prefix, so one `write_all` sends a whole frame.
pub(crate) fn write_loop(core: Arc<BridgeCore>, rx: Receiver<Arc<[u8]>>) {
    loop {
        if core.closed.load(Ordering::SeqCst) {
            return;
        }
        let packet = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(packet) => packet,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(handle) = core.write_handle() else {
            continue;
        };
        match handle.write_all(&packet) {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                // The guest stopped reading (QEMU RX backpressure): drop
                // this frame and keep the channel, like Go does.
                core.dropped.fetch_add(1, Ordering::SeqCst);
            }
            Err(_) => {
                core.shutdown_conn();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnHandles, write_loop};
    use crate::stream::stream_packet;
    use crate::unix_sock::{UnixListener, UnixStream};
    use crate::{BridgeCore, read_stream_frame};
    use std::sync::Arc;

    #[test]
    fn write_loop_sends_each_queued_frame_with_its_prefix() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("write-loop.sock");
        let listener = UnixListener::bind(&path).unwrap_or_else(|e| panic!("bind: {e}"));
        let connect_path = path.clone();
        let connector = std::thread::spawn(move || UnixStream::connect(&connect_path));
        let server = listener.accept().unwrap_or_else(|e| panic!("accept: {e}"));
        let client = connector
            .join()
            .unwrap_or_else(|e| panic!("connector: {e:?}"))
            .unwrap_or_else(|e| panic!("connect: {e}"));

        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let (hub, _fake) = crate::tests::test_hub(host_mac);
        let (core, rx) = BridgeCore::new_for_test(1, [0x52, 0x54, 0, 0, 0, 1], hub, 8);
        {
            let mut slot = core.conn.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(ConnHandles {
                id: 1,
                read: server.try_clone().unwrap_or_else(|e| panic!("{e}")),
                write: Arc::new(client.try_clone().unwrap_or_else(|e| panic!("{e}"))),
            });
        }
        let writer_core = Arc::clone(&core);
        let writer = std::thread::spawn(move || write_loop(writer_core, rx));

        let payload = vec![0xab; 64];
        core.enqueue(stream_packet(&payload));
        let got = read_stream_frame(&server).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(got.as_deref(), Some(payload.as_slice()));

        core.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        core.shutdown_conn();
        writer.join().unwrap_or_else(|e| panic!("writer: {e:?}"));
    }
}
