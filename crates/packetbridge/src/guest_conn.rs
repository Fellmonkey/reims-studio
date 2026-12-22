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

/// Clears the installed connection slot on drop, but only while it still
/// holds this serve path's connection. A reader that ends (EOF, read
/// error, failed handle clone, panic) must not leave the slot occupied:
/// `is_connected()` would stay true, the write loop would write to a dead
/// stream, and every reconnect would be refused until the bridge closes.
struct ConnSlotGuard<'a> {
    core: &'a BridgeCore,
    id: u64,
}

impl Drop for ConnSlotGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.core.conn.lock()
            && slot.as_ref().is_some_and(|handles| handles.id == self.id)
        {
            *slot = None;
        }
    }
}

/// Test-only seam: when set, makes the installed read-handle clone step fail,
/// so a serve path takes its early-exit cleanup (the same exit a real failed
/// clone would take) deterministically in a test.
#[cfg(test)]
static FAIL_READ_CLONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
/// once), then reads frames into one reused buffer. The slot guard clears
/// the installed connection however this returns.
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
    // From here the slot is ours: every exit below releases it.
    let _slot = ConnSlotGuard { core: &core, id };
    let read_handle = {
        #[cfg(test)]
        if FAIL_READ_CLONE.load(Ordering::SeqCst) {
            return;
        }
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

/// What became of one queued frame write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameWrite {
    /// Every byte of the frame reached the guest.
    Written,
    /// The write timed out before any byte of this frame: the frame is
    /// dropped and the connection kept (QEMU RX backpressure).
    Dropped,
    /// The write timed out after a partial frame: the guest stream is now
    /// desynchronized (a truncated frame in front of the next length
    /// prefix), so the connection must be shut down.
    Desynced,
    /// A hard error (or a zero-length write): the connection must be shut
    /// down.
    Failed,
}

/// Writes one whole queued frame, reporting whether the stream stays
/// usable. `write_all` is not enough: it hides how many bytes went out
/// before a timeout, and a partial frame can never be followed by another.
fn write_frame<W: StreamWrite>(handle: &W, packet: &[u8]) -> FrameWrite {
    let mut written = 0usize;
    while written < packet.len() {
        match handle.write_some(&packet[written..]) {
            Ok(0) => return FrameWrite::Failed,
            Ok(n) => written += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return if written == 0 {
                    FrameWrite::Dropped
                } else {
                    FrameWrite::Desynced
                };
            }
            Err(_) => return FrameWrite::Failed,
        }
    }
    FrameWrite::Written
}

/// Drains the bridge queue to the guest chardev: each queued item already
/// carries its length prefix, so it is written as one whole frame.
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
        match write_frame(&*handle, &packet) {
            FrameWrite::Written => {}
            FrameWrite::Dropped => {
                core.dropped.fetch_add(1, Ordering::SeqCst);
            }
            FrameWrite::Desynced | FrameWrite::Failed => core.shutdown_conn(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ConnHandles, ConnSlotGuard, FrameWrite, serve_guest_conn, write_frame, write_loop,
    };
    use crate::stream::stream_packet;
    use crate::unix_sock::{StreamWrite, UnixListener, UnixStream};
    use crate::{BridgeCore, read_stream_frame};
    use std::collections::VecDeque;
    use std::io;
    use std::sync::{Arc, Mutex};

    /// A writer that replays canned `write_some` outcomes, for the
    /// write-progress decision the real socket path cannot force.
    struct StepWriter {
        steps: Mutex<VecDeque<io::Result<usize>>>,
    }

    impl StepWriter {
        fn new(steps: Vec<io::Result<usize>>) -> Self {
            Self {
                steps: Mutex::new(steps.into()),
            }
        }
    }

    impl StreamWrite for StepWriter {
        fn write_some(&self, _buf: &[u8]) -> io::Result<usize> {
            self.steps
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::BrokenPipe)))
        }
    }

    fn connected_pair(dir: &std::path::Path, name: &str) -> (UnixStream, UnixStream) {
        let path = dir.join(name);
        let listener = UnixListener::bind(&path).unwrap_or_else(|e| panic!("bind: {e}"));
        let connect_path = path.clone();
        let connector = std::thread::spawn(move || UnixStream::connect(&connect_path));
        let server = listener.accept().unwrap_or_else(|e| panic!("accept: {e}"));
        let client = connector
            .join()
            .unwrap_or_else(|e| panic!("connector: {e:?}"))
            .unwrap_or_else(|e| panic!("connect: {e}"));
        (client, server)
    }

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

    /// The write-progress decision: a timeout before any byte keeps the
    /// connection (the frame is dropped), a timeout after a partial frame
    /// desynchronizes it, and hard errors always end it.
    #[test]
    fn write_frame_distinguishes_full_partial_and_zero_progress() {
        let timeout = || io::Error::from(io::ErrorKind::TimedOut);
        let would_block = || io::Error::from(io::ErrorKind::WouldBlock);
        let frame = [0x5a; 8];
        for (steps, expected) in [
            (vec![Ok(8)], FrameWrite::Written),
            (vec![Ok(3), Ok(5)], FrameWrite::Written),
            (
                vec![
                    Ok(3),
                    Err(io::Error::from(io::ErrorKind::Interrupted)),
                    Ok(5),
                ],
                FrameWrite::Written,
            ),
            (vec![Err(would_block())], FrameWrite::Dropped),
            (vec![Err(timeout())], FrameWrite::Dropped),
            (vec![Ok(3), Err(would_block())], FrameWrite::Desynced),
            (vec![Ok(7), Err(timeout())], FrameWrite::Desynced),
            (
                vec![Err(io::Error::from(io::ErrorKind::BrokenPipe))],
                FrameWrite::Failed,
            ),
            (vec![Ok(0)], FrameWrite::Failed),
        ] {
            let writer = StepWriter::new(steps);
            assert_eq!(
                write_frame(&writer, &frame),
                expected,
                "wrong decision for the canned write sequence"
            );
        }
    }

    /// The slot guard only releases its own connection: a later connection
    /// installed in the slot survives an older serve path ending.
    #[test]
    fn conn_slot_guard_clears_only_its_own_connection() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (client, server) = connected_pair(dir.path(), "guard.sock");
        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let (hub, _fake) = crate::tests::test_hub(host_mac);
        let (core, _rx) = BridgeCore::new_for_test(1, [0x52, 0x54, 0, 0, 0, 1], hub, 8);
        {
            let mut slot = core.conn.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(ConnHandles {
                id: 7,
                read: server,
                write: Arc::new(client),
            });
        }
        drop(ConnSlotGuard { core: &core, id: 8 });
        assert!(
            core.is_connected(),
            "a guard for another connection must not clear the slot"
        );
        drop(ConnSlotGuard { core: &core, id: 7 });
        assert!(
            !core.is_connected(),
            "the owner's guard clears the installed connection"
        );
    }

    /// The serve path releases the slot when the guest disconnects, so the
    /// next chardev connect is admitted.
    #[test]
    fn serve_guest_conn_clears_the_slot_when_the_guest_disconnects() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (client, server) = connected_pair(dir.path(), "serve.sock");
        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let (hub, _fake) = crate::tests::test_hub(host_mac);
        let (core, _rx) = BridgeCore::new_for_test(1, [0x52, 0x54, 0, 0, 0, 1], hub, 8);
        let serving = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || serve_guest_conn(core, server))
        };
        drop(client);
        serving.join().unwrap_or_else(|e| panic!("serve: {e:?}"));
        assert!(
            !core.is_connected(),
            "the slot must be free after the guest disconnects"
        );
    }

    /// The slot guard's real purpose: an *early* exit of the serve path
    /// (here a forced read-clone failure) clears the installed connection too,
    /// even though the guest never reached the normal read-loop end.
    #[test]
    fn serve_guest_conn_clears_the_slot_on_an_early_exit() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (client, server) = connected_pair(dir.path(), "early.sock");
        let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
        let (hub, _fake) = crate::tests::test_hub(host_mac);
        let (core, _rx) = BridgeCore::new_for_test(1, [0x52, 0x54, 0, 0, 0, 1], hub, 8);
        super::FAIL_READ_CLONE.store(true, std::sync::atomic::Ordering::SeqCst);
        let serving = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || serve_guest_conn(core, server))
        };
        serving.join().unwrap_or_else(|e| panic!("serve: {e:?}"));
        super::FAIL_READ_CLONE.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(
            !core.is_connected(),
            "an early exit must clear the installed connection"
        );
        drop(client);
    }
}
