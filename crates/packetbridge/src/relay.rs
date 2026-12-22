//! Management-network relay between two AF_UNIX chardevs.
//!
//! Port of Go `guesttools/management.go`, simplified for the MVP: peer
//! authorization is a caller-supplied predicate (the default accepts any
//! connection to the per-VM socket in its closed directory; the full
//! PID/image/pidfile authorization from Go is a follow-up). The relay
//! forwards guest-bound frames from the output chardev to the input
//! chardev after stripping DHCP options that would publish a default
//! route, DNS, search domains or a WPAD proxy on the management link.
//! Frames arriving before the input side connects are buffered (32 max),
//! mirroring the Go startup-race mitigation.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::Error;
use crate::unix_sock::{StreamRead, StreamWrite, UnixListener, UnixStream};

const MAX_EARLY_FRAMES: usize = 32;
const MAX_PENDING: usize = 16;
/// Per-write stall budget toward the management chardev, set once per
/// claimed connection instead of on every packet.
const RELAY_WRITE_TIMEOUT: Duration = Duration::from_secs(3);
/// Receive timeout on every relay connection: a blocking read must return
/// periodically so a shutdown can be observed (a pending Winsock recv is
/// not reliably woken by `shutdown`), and a mid-frame timeout keeps its
/// bytes because `forward` reassembles frames itself.
const RELAY_READ_TIMEOUT: Duration = Duration::from_millis(250);
/// How long `close` waits for the serve threads before detaching them. One
/// deadline covers the whole drain, not each thread: the threads hold their
/// own connection handles and exit as soon as the peer closes, and a stuck
/// Winsock read must not hang VM shutdown.
const SERVE_JOIN_BUDGET: Duration = Duration::from_secs(2);

/// Decides whether a just-accepted peer may use the relay.
pub type PeerAuthorizer = Arc<dyn Fn(&UnixStream) -> bool + Send + Sync>;

/// Default MVP authorization: the socket lives in a per-VM closed
/// directory, so any AF_UNIX peer that can connect is the VM's chardev.
fn accept_any_peer() -> PeerAuthorizer {
    Arc::new(|_| true)
}

struct RelayCore {
    closed: AtomicBool,
    pending: AtomicUsize,
    authorizer: PeerAuthorizer,
    out_conn: Mutex<Option<Arc<UnixStream>>>,
    in_conn: Mutex<Option<Arc<UnixStream>>>,
    early_frames: Mutex<Vec<Vec<u8>>>,
    write_mu: Mutex<()>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl crate::unix_sock::AcceptState for RelayCore {
    fn accept_closed(&self) -> &AtomicBool {
        &self.closed
    }

    fn accept_pending(&self) -> &AtomicUsize {
        &self.pending
    }
}

/// Relay between the QEMU management chardevs (`out` → guest, `in` ← guest).
pub struct ManagementRelay {
    core: Arc<RelayCore>,
    out_listener: Option<Arc<UnixListener>>,
    in_listener: Option<Arc<UnixListener>>,
    accept_handles: Vec<JoinHandle<()>>,
    out_sock: PathBuf,
    in_sock: PathBuf,
    join_on_close: bool,
}

impl ManagementRelay {
    /// Opens a relay with the default (closed-directory) authorization.
    pub fn open(out_sock: &Path, in_sock: &Path) -> Result<Self, Error> {
        Self::open_with_authorizer(out_sock, in_sock, accept_any_peer())
    }

    /// Opens a relay with an explicit peer authorizer.
    pub fn open_with_authorizer(
        out_sock: &Path,
        in_sock: &Path,
        authorizer: PeerAuthorizer,
    ) -> Result<Self, Error> {
        crate::require_unix_endpoint(out_sock, 0)?;
        crate::require_unix_endpoint(in_sock, 0)?;
        if out_sock == in_sock {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "management out/in socket paths must differ",
            )));
        }
        let out_listener = Arc::new(bind_endpoint(out_sock)?);
        let in_listener = Arc::new(bind_endpoint(in_sock)?);
        let core = Arc::new(RelayCore {
            closed: AtomicBool::new(false),
            pending: AtomicUsize::new(0),
            authorizer,
            out_conn: Mutex::new(None),
            in_conn: Mutex::new(None),
            early_frames: Mutex::new(Vec::new()),
            write_mu: Mutex::new(()),
            threads: Mutex::new(Vec::new()),
        });
        let mut relay = Self {
            core: Arc::clone(&core),
            out_listener: Some(out_listener),
            in_listener: Some(in_listener),
            accept_handles: Vec::new(),
            out_sock: out_sock.to_path_buf(),
            in_sock: in_sock.to_path_buf(),
            join_on_close: true,
        };
        relay.spawn_accept_loops()?;
        Ok(relay)
    }

    /// The output socket path.
    pub fn out_sock(&self) -> &Path {
        &self.out_sock
    }

    /// The input socket path.
    pub fn in_sock(&self) -> &Path {
        &self.in_sock
    }

    /// Starts both accept loops. The listeners must be non-blocking first:
    /// a blocking accept would never re-check `closed`, so `close` would
    /// join a thread stuck in `accept` forever. A failure to switch is
    /// therefore propagated, not discarded.
    fn spawn_accept_loops(&mut self) -> Result<(), Error> {
        let (Some(out), Some(inn)) = (
            self.out_listener.as_ref().map(Arc::clone),
            self.in_listener.as_ref().map(Arc::clone),
        ) else {
            return Ok(());
        };
        out.set_nonblocking(true)?;
        inn.set_nonblocking(true)?;
        let core_out = Arc::clone(&self.core);
        self.accept_handles.push(std::thread::spawn(move || {
            accept_loop(&core_out, &out, serve_output);
        }));
        let core_in = Arc::clone(&self.core);
        self.accept_handles.push(std::thread::spawn(move || {
            accept_loop(&core_in, &inn, serve_input);
        }));
        Ok(())
    }

    /// Closes listeners and connections and joins the relay threads.
    pub fn close(&mut self) {
        if !self.join_on_close {
            return;
        }
        self.join_on_close = false;
        self.core.closed.store(true, Ordering::SeqCst);
        // The receive timeout set when the connection was claimed lets the
        // blocked serve reads observe the closed flag; shutdown additionally
        // wakes them where the platform supports it.
        if let Some(stream) = self
            .core
            .out_conn
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned())
        {
            let _ = stream.shutdown_both();
        }
        if let Some(stream) = self
            .core
            .in_conn
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned())
        {
            let _ = stream.shutdown_both();
        }
        self.out_listener.take();
        self.in_listener.take();
        // Join accept loops first: afterwards no new serve threads can be
        // pushed, so draining the serve list terminates. One deadline for
        // the whole drain: the budget bounds close, not each thread (16
        // stuck threads must not cost 16 budgets).
        let deadline = std::time::Instant::now() + SERVE_JOIN_BUDGET;
        for handle in self.accept_handles.drain(..) {
            join_bounded(handle, deadline);
        }
        if let Ok(mut threads) = self.core.threads.lock() {
            for handle in threads.drain(..) {
                join_bounded(handle, deadline);
            }
        }
        if let Ok(mut early) = self.core.early_frames.lock() {
            early.clear();
        }
    }
}

impl Drop for ManagementRelay {
    fn drop(&mut self) {
        self.close();
    }
}

fn bind_endpoint(path: &Path) -> Result<UnixListener, Error> {
    Ok(crate::unix_sock::bind_listener(path)?)
}

type ServeFn = fn(&Arc<RelayCore>, UnixStream);

fn accept_loop(core: &Arc<RelayCore>, listener: &UnixListener, serve: ServeFn) {
    crate::unix_sock::accept_loop(core, listener, MAX_PENDING, &core.threads, serve);
}

fn claim(
    core: &Arc<RelayCore>,
    slot: &Mutex<Option<Arc<UnixStream>>>,
    stream: &UnixStream,
) -> bool {
    let Ok(mut guard) = slot.lock() else {
        return false;
    };
    if core.closed.load(Ordering::SeqCst) || guard.is_some() {
        return false;
    }
    match stream.try_clone() {
        Ok(clone) => {
            // The stall budget belongs to the connection: one setsockopt
            // here instead of one per forwarded packet. The clone is the
            // write handle, so the send timeout goes on it.
            let _ = clone.set_write_timeout(Some(RELAY_WRITE_TIMEOUT));
            // The receive timeout goes on `stream`, the handle the serve
            // loops actually read: it bounds every blocking read so they
            // can observe `close` (Winsock does not reliably wake a pending
            // recv with shutdown); `forward` reassembles frames across
            // timeouts.
            let _ = stream.set_read_timeout(Some(RELAY_READ_TIMEOUT));
            *guard = Some(Arc::new(clone));
            true
        }
        Err(_) => false,
    }
}

fn serve_output(core: &Arc<RelayCore>, conn: UnixStream) {
    if !(core.authorizer)(&conn) {
        return;
    }
    if !claim(core, &core.out_conn, &conn) {
        return;
    }
    forward(core, &conn);
    // The slot can only hold our own claim here: claim() requires an empty
    // slot, so no other serve thread can have replaced it while we ran.
    clear_slot(&core.out_conn);
}

fn serve_input(core: &Arc<RelayCore>, conn: UnixStream) {
    if !(core.authorizer)(&conn) {
        return;
    }
    if !claim(core, &core.in_conn, &conn) {
        return;
    }
    let queued: Vec<Vec<u8>> = core
        .early_frames
        .lock()
        .map(|mut guard| std::mem::take(&mut *guard))
        .unwrap_or_default();
    for packet in &queued {
        if !write_packet(core, &conn, packet) {
            break;
        }
    }
    // The input side only receives; drain whatever arrives until EOF
    // (mirrors io.Copy(io.Discard) in Go). The receive timeout is not an
    // end: keep the chardev connection alive while idle and leave only
    // when the relay closes.
    let mut sink = [0u8; 4096];
    loop {
        match conn.read_some(&mut sink) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if core.closed.load(Ordering::SeqCst) {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    clear_slot(&core.in_conn);
}

fn clear_slot(slot: &Mutex<Option<Arc<UnixStream>>>) {
    if let Ok(mut guard) = slot.lock() {
        *guard = None;
    }
}

/// Joins `handle` unless it has not finished by `deadline`. A detached
/// serve thread is preferable to an unbounded close: it owns its connection
/// handle and exits as soon as the peer closes it.
fn join_bounded(handle: JoinHandle<()>, deadline: std::time::Instant) {
    while !handle.is_finished() {
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = handle.join();
}

fn forward(core: &Arc<RelayCore>, conn: &UnixStream) {
    // Frames are reassembled here instead of by `read_stream_frame_into`:
    // the connection carries a short receive timeout so the loop can
    // observe close, and a timeout in the middle of a frame must keep the
    // bytes already received. `pending` never exceeds one maximal frame.
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        while pending.len() >= 4 {
            let header = [pending[0], pending[1], pending[2], pending[3]];
            let Ok(len) = crate::stream::checked_frame_len(header) else {
                return;
            };
            if pending.len() < 4 + len {
                break;
            }
            let mut packet: Vec<u8> = pending.drain(..4 + len).collect();
            strip_management_routes(&mut packet[4..]);

            let target: Option<Arc<UnixStream>> = core
                .in_conn
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().map(Arc::clone));
            let Some(target) = target else {
                if core.closed.load(Ordering::SeqCst) {
                    continue;
                }
                if let Some((target, packet)) = park_frame(core, packet) {
                    let _ = write_packet(core, &target, &packet);
                }
                continue;
            };
            let _ = write_packet(core, &target, &packet);
        }
        if core.closed.load(Ordering::SeqCst) {
            return;
        }
        match conn.read_some(&mut chunk) {
            Ok(0) => return,
            Ok(read) => pending.extend_from_slice(&chunk[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

/// Parks one frame for the input side, or hands it back with the target
/// when an input peer connected in the meantime.
///
/// The early-buffer lock is held across the re-check: `serve_input` drains
/// the buffer right after claiming `in_conn`, so a frame parked after that
/// drain would sit stranded until the next input connection. Lock order
/// here is early-buffer then `in_conn`; the serve path never holds
/// `in_conn` while taking the early buffer, so the two cannot deadlock.
fn park_frame(core: &RelayCore, packet: Vec<u8>) -> Option<(Arc<UnixStream>, Vec<u8>)> {
    let Ok(mut early) = core.early_frames.lock() else {
        return None;
    };
    let target = core
        .in_conn
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(Arc::clone));
    match target {
        Some(target) => Some((target, packet)),
        None => {
            if early.len() < MAX_EARLY_FRAMES {
                early.push(packet);
            }
            None
        }
    }
}

fn write_packet(core: &Arc<RelayCore>, target: &UnixStream, packet: &[u8]) -> bool {
    let Ok(_guard) = core.write_mu.lock() else {
        return false;
    };
    match target.write_all(packet) {
        Ok(()) => true,
        Err(_) => {
            let _ = target.shutdown_both();
            false
        }
    }
}

/// Removes DHCP routing/discovery options from a DHCP Offer/ACK frame.
///
/// Options 3 (router), 6 (DNS), 15 (domain), 119 (domain search),
/// 121/249 (classless routes) and 252 (WPAD) are zeroed in place; the UDP
/// checksum is zeroed afterwards (IPv4 UDP permits a zero checksum and the
/// lengths do not change). Non-DHCP frames pass through untouched.
pub fn strip_management_routes(frame: &mut [u8]) {
    /// Strip set: router, DNS, domain, search, classless routes, WPAD.
    const STRIP: [u8; 7] = [3, 6, 15, 119, 121, 249, 252];
    if frame.len() < 14 || u16::from_be_bytes([frame[12], frame[13]]) != 0x0800 {
        return;
    }
    let ip = &mut frame[14..];
    if ip.len() < 20 || ip[0] >> 4 != 4 || ip[9] != 17 {
        return;
    }
    let frag = u16::from_be_bytes([ip[6], ip[7]]);
    if frag & 0x3fff != 0 {
        return;
    }
    let header = usize::from(ip[0] & 15) * 4;
    if header < 20 || ip.len() < header + 8 {
        return;
    }
    let udp_len_at = header + 4;
    let length = usize::from(u16::from_be_bytes([ip[udp_len_at], ip[udp_len_at + 1]]));
    if length < 248 || length > ip.len() - header {
        return;
    }
    if u16::from_be_bytes([ip[header], ip[header + 1]]) != 67
        || u16::from_be_bytes([ip[header + 2], ip[header + 3]]) != 68
    {
        return;
    }
    let payload_start = header + 8;
    let payload_end = header + length;
    if ip[payload_start] != 2
        || u32::from_be_bytes([
            ip[payload_start + 236],
            ip[payload_start + 237],
            ip[payload_start + 238],
            ip[payload_start + 239],
        ]) != 0x6382_5363
    {
        return;
    }
    let mut changed = false;
    let mut p = payload_start + 240;
    while p < payload_end {
        let start = p;
        let option = ip[p];
        p += 1;
        if option == 255 {
            break;
        }
        if option == 0 {
            continue;
        }
        if p >= payload_end {
            return;
        }
        let n = usize::from(ip[p]);
        p += 1;
        if p + n > payload_end {
            return;
        }
        if STRIP.contains(&option) {
            ip[start..p + n].fill(0);
            changed = true;
        }
        p += n;
    }
    if changed {
        ip[header + 6] = 0;
        ip[header + 7] = 0;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{read_stream_frame, write_stream_frame};
    use std::io::{self as std_io, Read, Write};

    pub(crate) fn build_dhcp_frame(options: &[u8]) -> Vec<u8> {
        let dhcp_len = 240 + options.len();
        let udp_len = 8 + dhcp_len;
        let ip_len = 20 + udp_len;
        let mut frame = vec![0u8; 14 + ip_len];
        frame[0..6].copy_from_slice(&[0xff; 6]);
        frame[6..12].copy_from_slice(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        let ip = &mut frame[14..];
        ip[0] = 0x45;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "test frame lengths fit u16 by construction"
        )]
        let ip_len_u16 = ip_len as u16;
        ip[2..4].copy_from_slice(&ip_len_u16.to_be_bytes());
        ip[8] = 64;
        ip[9] = 17;
        ip[12..16].copy_from_slice(&[10, 0, 2, 2]);
        ip[16..20].copy_from_slice(&[10, 0, 2, 15]);
        let udp = &mut ip[20..];
        udp[0..2].copy_from_slice(&67u16.to_be_bytes());
        udp[2..4].copy_from_slice(&68u16.to_be_bytes());
        #[expect(
            clippy::cast_possible_truncation,
            reason = "test frame lengths fit u16 by construction"
        )]
        let udp_len_u16 = udp_len as u16;
        udp[4..6].copy_from_slice(&udp_len_u16.to_be_bytes());
        udp[6..8].copy_from_slice(&0x1234u16.to_be_bytes());
        let dhcp = &mut udp[8..];
        dhcp[0] = 2;
        dhcp[1] = 1;
        dhcp[2] = 6;
        dhcp[16..20].copy_from_slice(&[10, 0, 2, 15]);
        dhcp[236..240].copy_from_slice(&[99, 130, 83, 99]);
        dhcp[240..].copy_from_slice(options);
        frame
    }

    fn option_codes(frame: &[u8]) -> Vec<u8> {
        let opts = &frame[14 + 20 + 8 + 240..];
        let mut codes = Vec::new();
        let mut i = 0;
        while i < opts.len() {
            let code = opts[i];
            if code == 0 {
                i += 1;
                continue;
            }
            if code == 255 || i + 1 >= opts.len() {
                break;
            }
            let n = usize::from(opts[i + 1]);
            codes.push(code);
            i += 2 + n;
        }
        codes
    }

    #[test]
    fn strip_offer_options_and_zero_checksum() {
        let options: &[u8] = &[
            53, 1, 5, // ACK (keep)
            1, 4, 255, 255, 255, 0, // mask (keep)
            3, 4, 10, 0, 2, 2, // router (strip)
            6, 4, 10, 0, 2, 3, // DNS (strip)
            15, 4, b't', b'e', b's', b't', // domain (strip)
            51, 4, 0, 0, 14, 16, // lease (keep)
            54, 4, 10, 0, 2, 2, // server id (keep)
            119, 3, 1, b'a', 0, // search (strip)
            121, 5, 0, 10, 0, 2, 2, // classless route (strip)
            249, 5, 0, 10, 0, 2, 2, // MS classless route (strip)
            252, 4, b'h', b't', b't', b'p', // WPAD (strip)
            255,
        ];
        let mut frame = build_dhcp_frame(options);
        let original = frame.clone();
        strip_management_routes(&mut frame);
        assert_ne!(frame, original, "route options must be stripped");
        assert_eq!(option_codes(&frame), vec![53, 1, 51, 54]);
        let udp_checksum = u16::from_be_bytes([frame[14 + 20 + 6], frame[14 + 20 + 7]]);
        assert_eq!(
            udp_checksum, 0,
            "UDP checksum must be zeroed after rewriting"
        );

        let mut short = vec![1u8, 2, 3, 4];
        let short_copy = short.clone();
        strip_management_routes(&mut short);
        assert_eq!(short, short_copy, "short frames pass through unchanged");
    }

    struct Pipe(Mutex<std::io::Cursor<Vec<u8>>>);

    impl StreamRead for Pipe {
        fn read_some(&self, buf: &mut [u8]) -> std_io::Result<usize> {
            let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.read(buf)
        }
    }

    impl StreamWrite for Pipe {
        fn write_some(&self, buf: &[u8]) -> std_io::Result<usize> {
            let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.write(buf)
        }
    }

    #[test]
    fn relay_buffers_early_dhcp_and_rejects_rogue_peer() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let out_sock = dir.path().join("o.sock");
        let in_sock = dir.path().join("i.sock");
        let allow = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&allow);
        let authorizer: PeerAuthorizer = Arc::new(move |_| flag.load(Ordering::SeqCst));
        let mut relay = ManagementRelay::open_with_authorizer(&out_sock, &in_sock, authorizer)
            .unwrap_or_else(|e| panic!("relay open: {e}"));

        // Rogue peer on the out socket is closed without delivering frames.
        let rogue = UnixStream::connect(&out_sock).unwrap_or_else(|e| panic!("{e}"));
        let _ = write_stream_frame(&rogue, b"rogue-frame");
        rogue
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap_or_else(|e| panic!("{e}"));
        let mut probe = [0u8; 1];
        let read = rogue.read_some(&mut probe);
        let closed = read.is_err() || read.as_ref().unwrap_or(&0) == &0;
        assert!(closed, "rogue must be closed, read result was {read:?}");
        drop(rogue);

        // Authorized out peer connects before in peer; early DHCP is buffered.
        allow.store(true, Ordering::SeqCst);
        let out_conn = UnixStream::connect(&out_sock).unwrap_or_else(|e| panic!("{e}"));
        let dhcp = build_dhcp_frame(&[
            53, 1, 2, // OFFER
            1, 4, 255, 255, 255, 0, 3, 4, 10, 0, 2, 2, // router (must be stripped)
            6, 4, 10, 0, 2, 3, // DNS (must be stripped)
            255,
        ]);
        write_stream_frame(&out_conn, &dhcp).unwrap_or_else(|e| panic!("{e}"));
        wait_until("the early frame to be buffered", || {
            relay
                .core
                .early_frames
                .lock()
                .is_ok_and(|early| !early.is_empty())
        });

        // Rogue on the in socket must not steal the buffered frame.
        allow.store(false, Ordering::SeqCst);
        let rogue_in = UnixStream::connect(&in_sock).unwrap_or_else(|e| panic!("{e}"));
        let stolen = read_stream_frame(&rogue_in);
        assert!(
            !matches!(stolen, Ok(Some(_))),
            "rogue in peer must not receive buffered frame: {stolen:?}"
        );
        drop(rogue_in);

        // Authorized in peer receives the buffered, route-stripped frame.
        allow.store(true, Ordering::SeqCst);
        let in_conn = UnixStream::connect(&in_sock).unwrap_or_else(|e| panic!("{e}"));
        in_conn
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap_or_else(|e| panic!("{e}"));
        let got = read_stream_frame(&in_conn).unwrap_or_else(|e| panic!("{e}"));
        let got = got.unwrap_or_else(|| panic!("expected buffered frame"));
        assert_eq!(option_codes(&got), vec![53, 1]);

        drop(in_conn);
        drop(out_conn);
        relay.close();
    }

    #[test]
    fn relay_framing_round_trips_through_pipe() {
        let pipe = Pipe(Mutex::new(std::io::Cursor::new(Vec::new())));
        let payload = b"hello stream!!"; // 14 bytes: the minimum valid frame
        write_stream_frame(&pipe, payload).unwrap_or_else(|e| panic!("{e}"));
        let mut guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.set_position(0);
        drop(guard);
        let back = read_stream_frame(&pipe).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back.as_deref(), Some(payload.as_slice()));
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Frames buffered for an input peer that has not connected yet are
    /// bounded: a guest flooding the relay before QEMU attaches must not
    /// grow the buffer past `MAX_EARLY_FRAMES`.
    #[test]
    fn relay_early_frame_buffer_is_capped() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let out_sock = dir.path().join("o.sock");
        let in_sock = dir.path().join("i.sock");
        let mut relay = ManagementRelay::open(&out_sock, &in_sock)
            .unwrap_or_else(|e| panic!("relay open: {e}"));
        let out_conn = UnixStream::connect(&out_sock).unwrap_or_else(|e| panic!("{e}"));
        let frame = build_dhcp_frame(&[53, 1, 2, 255]);
        for _ in 0..(MAX_EARLY_FRAMES + 8) {
            write_stream_frame(&out_conn, &frame).unwrap_or_else(|e| panic!("{e}"));
        }
        wait_until("the early buffer to fill", || {
            relay
                .core
                .early_frames
                .lock()
                .is_ok_and(|early| early.len() >= MAX_EARLY_FRAMES)
        });
        // Wait for the forward loop to consume the surplus frames: with no
        // cap the buffer would hold all of them.
        wait_until("the early buffer to settle at the cap", || {
            relay
                .core
                .early_frames
                .lock()
                .is_ok_and(|early| early.len() == MAX_EARLY_FRAMES)
        });
        let len = relay
            .core
            .early_frames
            .lock()
            .map(|early| early.len())
            .unwrap_or(0);
        assert_eq!(len, MAX_EARLY_FRAMES, "early frames stay capped");
        relay.close();
    }

    fn test_core() -> Arc<RelayCore> {
        Arc::new(RelayCore {
            closed: AtomicBool::new(false),
            pending: AtomicUsize::new(0),
            authorizer: accept_any_peer(),
            out_conn: Mutex::new(None),
            in_conn: Mutex::new(None),
            early_frames: Mutex::new(Vec::new()),
            write_mu: Mutex::new(()),
            threads: Mutex::new(Vec::new()),
        })
    }

    fn connected_pair(dir: &std::path::Path) -> (UnixStream, UnixStream) {
        let path = dir.join("park.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let connect_path = path.clone();
        let client = std::thread::spawn(move || UnixStream::connect(&connect_path))
            .join()
            .expect("connect thread")
            .expect("connect");
        let server = listener.accept().expect("accept");
        (client, server)
    }

    /// An input peer connecting between the "no target" check and the early
    /// push must get the frame directly: parking it would strand it until
    /// the next input connection.
    #[test]
    fn park_frame_hands_a_frame_to_a_target_that_connected_meanwhile() {
        let core = test_core();
        let early = core.early_frames.lock().unwrap_or_else(|e| e.into_inner());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let parker = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || {
                let _ = ready_tx.send(());
                park_frame(&core, b"frame".to_vec())
            })
        };
        // The parker signals just before trying the lock, then blocks on the
        // held early lock; once signalled we know it is parked.
        ready_rx.recv().expect("parker ready");
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (_client, server) = connected_pair(dir.path());
        *core.in_conn.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(server));
        drop(early);
        let (target, packet) = parker
            .join()
            .expect("parker thread")
            .expect("the frame must go to the new target, not the buffer");
        assert_eq!(packet, b"frame");
        drop(target);
        assert!(
            core.early_frames
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "nothing may stay stranded in the early buffer"
        );
    }

    /// A DHCP option whose length runs past the payload aborts the rewrite:
    /// no strip, no checksum zeroing, and no out-of-bounds fill.
    #[test]
    fn strip_management_routes_stops_at_a_malformed_option_length() {
        // Router (3) claims 250 bytes but the option area ends right after.
        let mut frame = build_dhcp_frame(&[3, 250, 10, 0, 2, 2]);
        let checksum_at = 14 + 20 + 6;
        let before = u16::from_be_bytes([frame[checksum_at], frame[checksum_at + 1]]);
        assert_ne!(before, 0);
        strip_management_routes(&mut frame);
        let after = u16::from_be_bytes([frame[checksum_at], frame[checksum_at + 1]]);
        assert_eq!(
            after, before,
            "a malformed option must not count as a rewrite"
        );
    }

    /// A frame split by the reader's receive timeout is reassembled, not
    /// truncated: the second half arrives after more than two 250 ms
    /// timeouts and the forwarded frame is still intact.
    #[test]
    fn relay_reassembles_a_frame_split_across_read_timeouts() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let out_sock = dir.path().join("o.sock");
        let in_sock = dir.path().join("i.sock");
        let mut relay = ManagementRelay::open(&out_sock, &in_sock)
            .unwrap_or_else(|e| panic!("relay open: {e}"));
        let out_conn = UnixStream::connect(&out_sock).unwrap_or_else(|e| panic!("{e}"));
        let in_conn = UnixStream::connect(&in_sock).unwrap_or_else(|e| panic!("{e}"));
        in_conn
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap_or_else(|e| panic!("{e}"));

        let payload = build_dhcp_frame(&[53, 1, 2, 255]);
        let header = u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes();
        let split = payload.len() / 2;
        out_conn
            .write_all(&header)
            .unwrap_or_else(|e| panic!("{e}"));
        out_conn
            .write_all(&payload[..split])
            .unwrap_or_else(|e| panic!("{e}"));
        // Longer than two receive timeouts: the reader must keep the bytes
        // already received instead of dropping the partial frame.
        std::thread::sleep(Duration::from_millis(650));
        out_conn
            .write_all(&payload[split..])
            .unwrap_or_else(|e| panic!("{e}"));

        let got = read_stream_frame(&in_conn)
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|| panic!("the frame arrives intact"));
        let mut expected = payload;
        strip_management_routes(&mut expected);
        assert_eq!(got, expected, "the frame crosses timeouts intact");
        drop(in_conn);
        drop(out_conn);
        relay.close();
    }

    /// A peer that never reads stalls the relay's forwarding writes; close
    /// must still return within its bounded budget instead of waiting
    /// indefinitely for the peer.
    #[test]
    fn relay_close_is_bounded_with_a_peer_that_never_reads() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let out_sock = dir.path().join("o.sock");
        let in_sock = dir.path().join("i.sock");
        let mut relay = ManagementRelay::open(&out_sock, &in_sock)
            .unwrap_or_else(|e| panic!("relay open: {e}"));
        let out_conn = UnixStream::connect(&out_sock).unwrap_or_else(|e| panic!("{e}"));
        // Never read from this end: the relay's writes toward it fill the
        // kernel buffers and block.
        let in_conn = UnixStream::connect(&in_sock).unwrap_or_else(|e| panic!("{e}"));
        out_conn
            .set_write_timeout(Some(Duration::from_millis(200)))
            .unwrap_or_else(|e| panic!("{e}"));

        let framed = crate::stream::stream_packet(&vec![0x5a; 32 * 1024]);
        let mut written = 0usize;
        while written < 16 * 1024 * 1024 {
            match out_conn.write_some(&framed) {
                Ok(0) => break,
                Ok(n) => written += n,
                Err(_) => break,
            }
        }

        let started = std::time::Instant::now();
        relay.close();
        let elapsed = started.elapsed();
        assert!(
            elapsed < SERVE_JOIN_BUDGET + Duration::from_secs(1),
            "close must stay bounded with a silent peer, took {elapsed:?} after {written} framed bytes"
        );
        drop(in_conn);
        drop(out_conn);
    }

    /// The join budget is one deadline for the whole drain: two stuck serve
    /// threads cost one budget, not two.
    #[test]
    fn relay_close_joins_stuck_serve_threads_under_one_deadline() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let out_sock = dir.path().join("o.sock");
        let in_sock = dir.path().join("i.sock");
        let mut relay = ManagementRelay::open(&out_sock, &in_sock)
            .unwrap_or_else(|e| panic!("relay open: {e}"));
        // Parked threads that ignore shutdown, like a serve thread stuck in
        // an unwakeable Winsock call: they leave only when the gate opens.
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        for _ in 0..2 {
            let gate = Arc::clone(&gate);
            let handle = std::thread::spawn(move || {
                let (lock, cond) = &*gate;
                let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*open {
                    open = cond.wait(open).unwrap_or_else(|e| e.into_inner());
                }
            });
            relay
                .core
                .threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(handle);
        }

        let started = std::time::Instant::now();
        relay.close();
        let elapsed = started.elapsed();
        {
            let (lock, cond) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cond.notify_all();
        }
        assert!(
            elapsed < SERVE_JOIN_BUDGET + Duration::from_secs(1),
            "two stuck threads must share one deadline, close took {elapsed:?}"
        );
    }
}
