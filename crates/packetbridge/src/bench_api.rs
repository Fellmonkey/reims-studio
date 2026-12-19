//! Bench-only surface (feature `bench-api`): opaque rigs around the
//! crate-private per-frame hot paths, so `tests/perf_ab.rs` can time them
//! without widening the shipped API. Compiled only for
//! `cargo test -p reims-packetbridge --features bench-api`; never part of a
//! normal build.
//!
//! Reproduce (prints the numbers with `--nocapture`):
//!
//! ```text
//! cargo test -p reims-packetbridge --features bench-api --test perf_ab -- --ignored --nocapture
//! ```

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;

use crate::capture::CaptureDevice;
use crate::guest_conn::{ConnHandles, write_loop};
use crate::stream::stream_packet;
use crate::unix_sock::{StreamRead, UnixListener, UnixStream};
use crate::{BridgeConfig, BridgeCore, Error, HostLink, HubInner};

/// A capture that never receives or sends; the hub under measurement only
/// needs one to exist.
struct NullCapture;

impl CaptureDevice for NullCapture {
    fn wait_readable(&self) -> Result<(), Error> {
        Ok(())
    }
    fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
        Ok(None)
    }
    fn write_packet(&self, _frame: &[u8]) -> Result<(), Error> {
        Ok(())
    }
    fn write_host_packet(&self, _frame: &[u8]) -> Result<(), Error> {
        Ok(())
    }
    fn reopen(&self) -> Result<(), Error> {
        Ok(())
    }
    fn signal_close(&self) {}
    fn close(&self) {}
}

fn bench_hub() -> Arc<HubInner> {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let host = HostLink::new(
        host_mac,
        1500,
        Arc::new(|| Ok(Vec::<std::net::IpAddr>::new())),
    );
    HubInner::new(
        "bench-hub".to_string(),
        host_mac,
        1500,
        Arc::new(NullCapture),
        host,
        false,
    )
}

static NEXT_SOCKET: AtomicU64 = AtomicU64::new(0);

fn temp_socket_path() -> PathBuf {
    let n = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("reims-pb-perf-{}-{n}.sock", std::process::id()))
}

fn drain_bytes(stream: &UnixStream, expected: usize) -> io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0usize;
    while got < expected {
        let n = stream.read_some(&mut buf)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed before every byte arrived",
            ));
        }
        got += n;
    }
    Ok(())
}

/// One live guest connection with `write_loop` running against a
/// socketpair, plus pre-built stream packets ready to queue.
pub struct WriteLoopBench {
    core: Arc<BridgeCore>,
    packets: std::vec::IntoIter<Arc<[u8]>>,
    reader: Option<JoinHandle<io::Result<()>>>,
    writer: Option<JoinHandle<()>>,
}

impl WriteLoopBench {
    /// Creates `frames` pre-built stream frames of `frame_len` payload
    /// bytes and starts the draining reader and the write loop.
    pub fn start(frame_len: usize, frames: usize) -> io::Result<Self> {
        let path = temp_socket_path();
        let listener = UnixListener::bind(&path)?;
        let connect_path = path.clone();
        let connector = std::thread::spawn(move || UnixStream::connect(&connect_path));
        let server = listener.accept()?;
        let client = connector
            .join()
            .map_err(|_| io::Error::other("connector thread panicked"))??;
        drop(listener);
        let _ = std::fs::remove_file(&path);

        let cfg = BridgeConfig::new(
            PathBuf::from("bench.sock"),
            [0x52, 0x54, 0, 0, 0, 1],
            String::new(),
            0,
        );
        let (core, rx) = BridgeCore::new(1, cfg, bench_hub(), 1024);
        {
            let mut slot = core
                .conn
                .lock()
                .map_err(|_| io::Error::other("connection lock poisoned"))?;
            *slot = Some(ConnHandles {
                id: 1,
                read: server.try_clone()?,
                write: Arc::new(client.try_clone()?),
            });
        }
        let expected = frames * (4 + frame_len);
        let reader = std::thread::spawn(move || drain_bytes(&server, expected));
        let writer_core = Arc::clone(&core);
        let writer = std::thread::spawn(move || write_loop(writer_core, rx));
        let packets: Vec<Arc<[u8]>> = (0..frames)
            .map(|_| stream_packet(&vec![0x5a; frame_len]))
            .collect();
        Ok(Self {
            core,
            packets: packets.into_iter(),
            reader: Some(reader),
            writer: Some(writer),
        })
    }

    /// Queues the next frame (blocks while the bounded queue is full);
    /// `false` once every frame was sent.
    pub fn send_next(&mut self) -> io::Result<bool> {
        let Some(packet) = self.packets.next() else {
            return Ok(false);
        };
        self.core
            .send_tx
            .send(packet)
            .map_err(|_| io::Error::other("write loop exited early"))?;
        Ok(true)
    }

    /// Joins the draining reader once every byte arrived. Call it before
    /// stopping the clock: [`Self::stop`] waits out the writer's idle poll.
    pub fn wait_drained(&mut self) -> io::Result<()> {
        match self.reader.take() {
            Some(reader) => reader
                .join()
                .map_err(|_| io::Error::other("reader thread panicked"))?,
            None => Ok(()),
        }
    }

    /// Stops the write loop and joins its thread.
    pub fn stop(&mut self) -> io::Result<()> {
        self.core.closed.store(true, Ordering::SeqCst);
        self.core.shutdown_conn();
        match self.writer.take() {
            Some(writer) => writer
                .join()
                .map_err(|_| io::Error::other("writer thread panicked")),
            None => Ok(()),
        }
    }
}

/// A hub with `guests` attached bridges, ready for inbound dispatch.
pub struct DispatchBench {
    hub: Arc<HubInner>,
    // Held so the hub's weak references keep upgrading.
    _bridges: Vec<Arc<BridgeCore>>,
    receivers: Vec<Receiver<Arc<[u8]>>>,
    frame: Vec<u8>,
}

impl DispatchBench {
    /// Attaches `guests` bridges whose queues hold `capacity` frames each
    /// and builds one multicast IPv4 frame of `frame_len` bytes.
    pub fn start(frame_len: usize, capacity: usize, guests: usize) -> Self {
        let hub = bench_hub();
        let mut bridges = Vec::new();
        let mut receivers = Vec::new();
        for index in 0..guests {
            let guest = [0x52, 0x54, 0, 0, 1, u8::try_from(index % 256).unwrap_or(0)];
            let cfg = BridgeConfig::new(PathBuf::from("bench.sock"), guest, String::new(), 0);
            let (bridge, rx) = BridgeCore::new(
                u64::try_from(index).unwrap_or(0) + 1,
                cfg,
                Arc::clone(&hub),
                capacity,
            );
            hub.attach(&bridge);
            bridges.push(bridge);
            receivers.push(rx);
        }
        let mut frame = vec![0u8; frame_len.max(34)];
        frame[0..6].copy_from_slice(&[0x01, 0x00, 0x5e, 0x00, 0x00, 0x01]);
        frame[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 0xf1]);
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        Self {
            hub,
            _bridges: bridges,
            receivers,
            frame,
        }
    }

    /// Dispatches one copy of the multicast frame through the hub.
    pub fn dispatch(&self) {
        self.hub.dispatch_inbound(&self.frame);
    }

    /// Frames queued to each attached guest.
    pub fn received(&self) -> Vec<usize> {
        self.receivers
            .iter()
            .map(|rx| rx.try_iter().count())
            .collect()
    }
}
