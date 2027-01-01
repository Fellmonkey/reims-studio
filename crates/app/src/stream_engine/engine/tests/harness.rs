//! Test harness: fake QMP server, fake RFB server and fake present backend.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use reims_platform::present::{
    CursorCommand, DragSink, GeometryPolicy, HostGeometry, PresentBackend, PresentChannels,
    PresentCommand, PresentError, PresentEvent, PresentKind, PresentPlan, SurfacePlacement,
};
use reims_stream::types::{
    Rect, Size, StreamView, SurfaceId, WindowInfo, WindowSnapshot, app_surface_id,
};

use crate::stream_engine::engine::{
    EngineEffect, GuestDragHandler, RaiseWindowHandler, RfbEndpoint, RfbTarget, StreamEngine,
    StreamEngineConfig, StreamEngineHandle, StreamUiSnapshot, WindowFeedSender,
    window_feed_channel,
};
use crate::stream_engine::qmp_mux::QmpMux;

#[cfg(unix)]
mod unix_harness {
    use std::io;
    use std::path::Path;

    pub(crate) type Listener = std::os::unix::net::UnixListener;
    pub(crate) type Stream = std::os::unix::net::UnixStream;

    pub(crate) fn bind(path: &Path) -> io::Result<Listener> {
        Listener::bind(path)
    }

    pub(crate) fn wake(path: &Path) {
        let _ = Stream::connect(path);
    }
}

#[cfg(windows)]
mod unix_harness {
    use std::io;
    use std::path::Path;

    pub(crate) type Listener = uds_windows::UnixListener;
    pub(crate) type Stream = uds_windows::UnixStream;

    pub(crate) fn bind(path: &Path) -> io::Result<Listener> {
        Listener::bind(path)
    }

    pub(crate) fn wake(path: &Path) {
        let _ = Stream::connect(path);
    }
}

use unix_harness::Stream;

pub(crate) const PASSWORD: &str = "reims123";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn is_retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

pub(crate) fn host_geometry() -> HostGeometry {
    HostGeometry {
        work_area: Rect::new(0, 0, 1280, 800),
        host_scale: 1.0,
        compositor_managed: false,
    }
}

// ---------------------------------------------------------------------------
// Fake QMP server
// ---------------------------------------------------------------------------

pub(crate) struct FakeQmp {
    socket: PathBuf,
    _dir: Option<tempfile::TempDir>,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<serde_json::Value>>>,
    thread: Option<JoinHandle<()>>,
}

impl FakeQmp {
    pub(crate) fn start() -> Self {
        Self::start_inner(false)
    }

    pub(crate) fn start_rejecting_set_password() -> Self {
        Self::start_inner(true)
    }

    fn start_inner(reject_set_password: bool) -> Self {
        let dir = tempfile::tempdir().expect("fake QMP tempdir");
        let socket = dir.path().join("qmp.sock");
        let listener = unix_harness::bind(&socket).expect("bind fake QMP socket");
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let thread_stop = Arc::clone(&stop);
        let thread_log = Arc::clone(&log);
        let thread = thread::Builder::new()
            .name(String::from("test-fake-qmp"))
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    let Ok((stream, _)) = listener.accept() else {
                        break;
                    };
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = serve_qmp_connection(
                        stream,
                        &thread_stop,
                        &thread_log,
                        reject_set_password,
                    );
                }
            })
            .expect("spawn fake QMP server");
        Self {
            socket,
            _dir: Some(dir),
            stop,
            log,
            thread: Some(thread),
        }
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn commands_named(&self, execute: &str) -> Vec<serde_json::Value> {
        lock(&self.log)
            .iter()
            .filter(|command| command.get("execute").and_then(|v| v.as_str()) == Some(execute))
            .cloned()
            .collect()
    }

    pub(crate) fn wait_for_command(
        &self,
        timeout: Duration,
        execute: &str,
        at_least: usize,
    ) -> bool {
        wait_until(timeout, || self.commands_named(execute).len() >= at_least)
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, Ordering::SeqCst);
            unix_harness::wake(&self.socket);
            let _ = thread.join();
        }
    }
}

impl Drop for FakeQmp {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn serve_qmp_connection(
    mut stream: Stream,
    stop: &AtomicBool,
    log: &Mutex<Vec<serde_json::Value>>,
    reject_set_password: bool,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11}}}}\n")?;
    stream.flush()?;
    let mut buffer = Vec::new();
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut chunk = [0_u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error) if is_retryable(&error) => continue,
            Err(error) => return Err(error),
        }
        while let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=position).collect();
            let text = String::from_utf8_lossy(&line);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(command) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            lock(log).push(command.clone());
            let execute = command
                .get("execute")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let reply = if execute == "set_password" && reject_set_password {
                serde_json::json!({
                    "error": {"class": "GenericError", "desc": "set_password rejected"}
                })
            } else {
                serde_json::json!({"return": {}})
            };
            let mut encoded = serde_json::to_vec(&reply).expect("encode QMP reply");
            encoded.push(b'\n');
            stream.write_all(&encoded)?;
            stream.flush()?;
        }
    }
}

// ---------------------------------------------------------------------------
// Fake RFB server
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FakeRfbAuth {
    VncNoCheck,
    NoneOnly,
    RejectVnc,
    MalformedBanner,
}

type RawRectSpec = (u16, u16, u16, u16, u8);

#[derive(Default)]
struct RfbShared {
    connections: usize,
    full_requests: usize,
    incremental_requests: usize,
    queue: VecDeque<Vec<RawRectSpec>>,
    close_requested: bool,
}

pub(crate) struct FakeRfbServer {
    path: PathBuf,
    _dir: Option<tempfile::TempDir>,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<RfbShared>>,
    thread: Option<JoinHandle<()>>,
}

impl FakeRfbServer {
    pub(crate) fn start(auth: FakeRfbAuth) -> Self {
        Self::start_with(auth, 64, 48, 0x22)
    }

    pub(crate) fn start_with(auth: FakeRfbAuth, width: u16, height: u16, fill: u8) -> Self {
        let dir = tempfile::tempdir().expect("fake RFB tempdir");
        let path = dir.path().join("rfb.sock");
        let listener = unix_harness::bind(&path).expect("bind fake RFB socket");
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(RfbShared::default()));
        let thread_stop = Arc::clone(&stop);
        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name(String::from("test-fake-rfb"))
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    let Ok((stream, _)) = listener.accept() else {
                        break;
                    };
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    lock(&thread_shared).connections += 1;
                    let _ = serve_rfb_connection(
                        stream,
                        auth,
                        width,
                        height,
                        fill,
                        &thread_stop,
                        &thread_shared,
                    );
                }
            })
            .expect("spawn fake RFB server");
        Self {
            path,
            _dir: Some(dir),
            stop,
            shared,
            thread: Some(thread),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn connections(&self) -> usize {
        lock(&self.shared).connections
    }

    pub(crate) fn full_requests(&self) -> usize {
        lock(&self.shared).full_requests
    }

    pub(crate) fn incremental_requests(&self) -> usize {
        lock(&self.shared).incremental_requests
    }

    pub(crate) fn queue_update(&self, x: u16, y: u16, w: u16, h: u16, fill: u8) {
        self.queue_update_rects(&[(x, y, w, h, fill)]);
    }

    pub(crate) fn queue_update_rects(&self, rects: &[RawRectSpec]) {
        lock(&self.shared).queue.push_back(rects.to_vec());
    }

    pub(crate) fn drop_connection(&self) {
        lock(&self.shared).close_requested = true;
    }

    fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, Ordering::SeqCst);
            unix_harness::wake(&self.path);
            let _ = thread.join();
        }
    }
}

impl Drop for FakeRfbServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn read_exact_until(
    stream: &mut Stream,
    buffer: &mut [u8],
    stop: &AtomicBool,
    shared: &Mutex<RfbShared>,
) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        {
            let mut state = lock(shared);
            if state.close_requested {
                state.close_requested = false;
                return Ok(false);
            }
        }
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => return Ok(false),
            Ok(count) => filled += count,
            Err(error) if is_retryable(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn write_bytes(stream: &mut Stream, bytes: &[u8]) -> io::Result<()> {
    stream.write_all(bytes)?;
    stream.flush()
}

fn send_server_init(stream: &mut Stream, width: u16, height: u16) -> io::Result<()> {
    let mut out = Vec::new();
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    let name = b"Fake RFB";
    out.extend_from_slice(&u32::try_from(name.len()).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(name);
    write_bytes(stream, &out)
}

fn send_cursor_update(stream: &mut Stream) -> io::Result<()> {
    let mut out = Vec::new();
    out.push(0);
    out.push(0);
    out.extend_from_slice(&1_u16.to_be_bytes());
    out.extend_from_slice(&1_u16.to_be_bytes());
    out.extend_from_slice(&1_u16.to_be_bytes());
    out.extend_from_slice(&2_u16.to_be_bytes());
    out.extend_from_slice(&2_u16.to_be_bytes());
    out.extend_from_slice(&(-314_i32).to_be_bytes());
    out.extend_from_slice(&0_i32.to_be_bytes());
    for _ in 0..4 {
        out.extend_from_slice(&[0, 0, 255, 255]);
    }
    write_bytes(stream, &out)
}

fn send_raw_update(stream: &mut Stream, rects: &[RawRectSpec]) -> io::Result<()> {
    let mut out = Vec::new();
    out.push(0);
    out.push(0);
    out.extend_from_slice(&u16::try_from(rects.len()).unwrap_or(0).to_be_bytes());
    for &(x, y, w, h, fill) in rects {
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&0_i32.to_be_bytes());
        let pixels = usize::from(w) * usize::from(h) * 4;
        out.resize(out.len() + pixels, fill);
    }
    write_bytes(stream, &out)
}

fn pop_update(shared: &Mutex<RfbShared>) -> Option<Vec<RawRectSpec>> {
    lock(shared).queue.pop_front()
}

fn serve_rfb_connection(
    mut stream: Stream,
    auth: FakeRfbAuth,
    width: u16,
    height: u16,
    fill: u8,
    stop: &AtomicBool,
    shared: &Mutex<RfbShared>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let banner: &[u8] = if auth == FakeRfbAuth::MalformedBanner {
        b"RFB 003.007\n"
    } else {
        b"RFB 003.008\n"
    };
    write_bytes(&mut stream, banner)?;
    if auth == FakeRfbAuth::MalformedBanner {
        return Ok(());
    }
    let mut version = [0_u8; 12];
    if !read_exact_until(&mut stream, &mut version, stop, shared)? {
        return Ok(());
    }
    match auth {
        FakeRfbAuth::NoneOnly => {
            write_bytes(&mut stream, &[1, 1])?;
            let mut choice = [0_u8; 1];
            if !read_exact_until(&mut stream, &mut choice, stop, shared)? || choice[0] != 1 {
                return Ok(());
            }
            write_bytes(&mut stream, &[0, 0, 0, 0])?;
        }
        FakeRfbAuth::VncNoCheck | FakeRfbAuth::RejectVnc => {
            write_bytes(&mut stream, &[1, 2])?;
            let mut choice = [0_u8; 1];
            if !read_exact_until(&mut stream, &mut choice, stop, shared)? || choice[0] != 2 {
                return Ok(());
            }
            let challenge = [0x42_u8; 16];
            write_bytes(&mut stream, &challenge)?;
            let mut response = [0_u8; 16];
            if !read_exact_until(&mut stream, &mut response, stop, shared)? {
                return Ok(());
            }
            if auth == FakeRfbAuth::RejectVnc {
                let reason = b"Authentication failed\0";
                let mut out = 1_u32.to_be_bytes().to_vec();
                out.extend_from_slice(&u32::try_from(reason.len()).unwrap_or(0).to_be_bytes());
                out.extend_from_slice(reason);
                write_bytes(&mut stream, &out)?;
                return Ok(());
            }
            write_bytes(&mut stream, &[0, 0, 0, 0])?;
        }
        FakeRfbAuth::MalformedBanner => return Ok(()),
    }
    let mut client_init = [0_u8; 1];
    if !read_exact_until(&mut stream, &mut client_init, stop, shared)? {
        return Ok(());
    }
    send_server_init(&mut stream, width, height)?;
    send_cursor_update(&mut stream)?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut awaiting_incremental = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if lock(shared).close_requested {
            lock(shared).close_requested = false;
            return Ok(());
        }
        let mut chunk = [0_u8; 8192];
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error) if is_retryable(&error) => {}
            Err(error) => return Err(error),
        }
        while let Some(&kind) = buffer.first() {
            let needed = match kind {
                0 => 20,
                2 => {
                    if buffer.len() < 4 {
                        break;
                    }
                    let count = usize::from(u16::from_be_bytes([buffer[2], buffer[3]]));
                    4 + count * 4
                }
                3 => 10,
                _ => return Ok(()),
            };
            if buffer.len() < needed {
                break;
            }
            let message: Vec<u8> = buffer.drain(..needed).collect();
            if kind != 3 {
                continue;
            }
            let incremental = message[1] != 0;
            if incremental {
                lock(shared).incremental_requests += 1;
                if let Some(rects) = pop_update(shared) {
                    send_raw_update(&mut stream, &rects)?;
                } else {
                    awaiting_incremental = true;
                }
            } else {
                lock(shared).full_requests += 1;
                awaiting_incremental = false;
                send_raw_update(&mut stream, &[(0, 0, width, height, fill)])?;
            }
        }
        if awaiting_incremental && let Some(rects) = pop_update(shared) {
            send_raw_update(&mut stream, &rects)?;
            awaiting_incremental = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Fake present backend
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RecordedCommand {
    Present {
        plan: PresentPlan,
        frame_dims: (u16, u16),
    },
    SetCursor(CursorCommand),
    ShowSurface(SurfaceId),
    HideSurface(SurfaceId),
    CloseSurface(SurfaceId),
    FocusSurface(SurfaceId),
    RaiseSurface {
        surface: SurfaceId,
        above: Option<SurfaceId>,
    },
    SetDropTarget {
        surface: SurfaceId,
        enabled: bool,
    },
    StartDragOut {
        request_id: u64,
    },
    Reconfigure(HostGeometry),
    Shutdown,
    SetDisplay(Size),
    SetTitle {
        surface: SurfaceId,
        title: String,
    },
    SetIcon {
        surface: SurfaceId,
        icon: Option<PathBuf>,
    },
}

struct FakeBackendState {
    commands: Vec<RecordedCommand>,
    host: Option<HostGeometry>,
    drag: Option<DragSink>,
    finished: bool,
}

#[derive(Clone)]
pub(crate) struct FakeBackendHandle {
    state: Arc<Mutex<FakeBackendState>>,
    events_tx: Sender<PresentEvent>,
}

impl FakeBackendHandle {
    pub(crate) fn send_event(&self, event: PresentEvent) -> bool {
        self.events_tx.send(event).is_ok()
    }

    pub(crate) fn last_present(&self) -> Option<PresentPlan> {
        lock(&self.state)
            .commands
            .iter()
            .rev()
            .find_map(|command| match command {
                RecordedCommand::Present { plan, .. } => Some(plan.clone()),
                _ => None,
            })
    }

    pub(crate) fn wait_present(
        &self,
        timeout: Duration,
        predicate: impl Fn(&PresentPlan) -> bool,
    ) -> Option<PresentPlan> {
        let mut found = None;
        let ok = wait_until(timeout, || {
            let state = lock(&self.state);
            for command in &state.commands {
                if let RecordedCommand::Present { plan, .. } = command
                    && predicate(plan)
                {
                    found = Some(plan.clone());
                    return true;
                }
            }
            false
        });
        ok.then_some(found).flatten()
    }

    pub(crate) fn drag_sink(&self) -> Option<DragSink> {
        lock(&self.state).drag.clone()
    }

    pub(crate) fn host_geometry(&self) -> Option<HostGeometry> {
        lock(&self.state).host.clone()
    }

    pub(crate) fn is_finished(&self) -> bool {
        lock(&self.state).finished
    }

    pub(crate) fn wait_command(
        &self,
        timeout: Duration,
        predicate: impl Fn(&RecordedCommand) -> bool,
    ) -> Option<RecordedCommand> {
        let mut found = None;
        let ok = wait_until(timeout, || {
            let state = lock(&self.state);
            for command in &state.commands {
                if predicate(command) {
                    found = Some(command.clone());
                    return true;
                }
            }
            false
        });
        ok.then_some(found).flatten()
    }
}

pub(crate) struct FakeBackend {
    state: Arc<Mutex<FakeBackendState>>,
    events_rx: Option<Receiver<PresentEvent>>,
}

pub(crate) fn fake_backend() -> (FakeBackend, FakeBackendHandle) {
    let (events_tx, events_rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(FakeBackendState {
        commands: Vec::new(),
        host: None,
        drag: None,
        finished: false,
    }));
    (
        FakeBackend {
            state: Arc::clone(&state),
            events_rx: Some(events_rx),
        },
        FakeBackendHandle { state, events_tx },
    )
}

impl PresentBackend for FakeBackend {
    fn kind(&self) -> PresentKind {
        PresentKind::Win32
    }

    fn policy(&self) -> GeometryPolicy {
        GeometryPolicy::Mirror
    }

    fn start(
        &mut self,
        host: HostGeometry,
        drag: DragSink,
    ) -> Result<PresentChannels, PresentError> {
        let events_rx = self.events_rx.take().ok_or(PresentError::AlreadyStarted)?;
        {
            let mut state = lock(&self.state);
            state.host = Some(host);
            state.drag = Some(drag);
        }
        let (commands_tx, commands_rx) = mpsc::channel();
        let state = Arc::clone(&self.state);
        let thread = thread::Builder::new()
            .name(String::from("test-fake-present"))
            .spawn(move || {
                while let Ok(command) = commands_rx.recv() {
                    let recorded = record_command(command);
                    let mut guard = lock(&state);
                    guard.commands.push(recorded);
                    if matches!(guard.commands.last(), Some(RecordedCommand::Shutdown)) {
                        break;
                    }
                }
                lock(&state).finished = true;
            })
            .map_err(PresentError::Thread)?;
        Ok(PresentChannels {
            commands: commands_tx,
            events: events_rx,
            thread,
        })
    }
}

fn record_command(command: PresentCommand) -> RecordedCommand {
    match command {
        PresentCommand::Present { plan, frames } => {
            let dims = {
                let guard = frames
                    .master()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                (guard.width, guard.height)
            };
            RecordedCommand::Present {
                plan,
                frame_dims: dims,
            }
        }
        PresentCommand::SetCursor(command) => RecordedCommand::SetCursor(command),
        PresentCommand::ShowSurface(surface) => RecordedCommand::ShowSurface(surface),
        PresentCommand::HideSurface(surface) => RecordedCommand::HideSurface(surface),
        PresentCommand::CloseSurface(surface) => RecordedCommand::CloseSurface(surface),
        PresentCommand::FocusSurface(surface) => RecordedCommand::FocusSurface(surface),
        PresentCommand::RaiseSurface { surface, above } => {
            RecordedCommand::RaiseSurface { surface, above }
        }
        PresentCommand::SetDropTarget { surface, enabled } => {
            RecordedCommand::SetDropTarget { surface, enabled }
        }
        PresentCommand::StartDragOut { request } => RecordedCommand::StartDragOut {
            request_id: request.request_id,
        },
        PresentCommand::Reconfigure(host) => RecordedCommand::Reconfigure(host),
        PresentCommand::Shutdown => RecordedCommand::Shutdown,
        PresentCommand::SetDisplay(size) => RecordedCommand::SetDisplay(size),
        PresentCommand::SetTitle { surface, title } => RecordedCommand::SetTitle { surface, title },
        PresentCommand::SetIcon { surface, icon } => RecordedCommand::SetIcon { surface, icon },
    }
}

// ---------------------------------------------------------------------------
// Engine test rig
// ---------------------------------------------------------------------------

pub(crate) struct Setup {
    pub(crate) view: StreamView,
    pub(crate) drop_to_guest: bool,
    pub(crate) password: Option<String>,
    pub(crate) drag_handler: Option<GuestDragHandler>,
    pub(crate) reject_set_password: bool,
    pub(crate) raise_handler: Option<RaiseWindowHandler>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            view: StreamView::AppWindows,
            drop_to_guest: true,
            password: Some(String::from(PASSWORD)),
            drag_handler: None,
            reject_set_password: false,
            raise_handler: None,
        }
    }
}

pub(crate) struct Rig {
    pub(crate) engine: StreamEngineHandle,
    pub(crate) qmp: FakeQmp,
    pub(crate) rfb: FakeRfbServer,
    pub(crate) backend: FakeBackendHandle,
    pub(crate) windows: WindowFeedSender,
    root: tempfile::TempDir,
    effects: Mutex<Vec<EngineEffect>>,
}

impl Rig {
    pub(crate) fn start(auth: FakeRfbAuth) -> Self {
        Self::start_with(Setup::default(), auth)
    }

    pub(crate) fn start_with(setup: Setup, auth: FakeRfbAuth) -> Self {
        let root = tempfile::tempdir().expect("engine root tempdir");
        let icon_dir = root.path().join("vms").join("vm").join("app-icons");
        std::fs::create_dir_all(&icon_dir).expect("create icon dir");
        let qmp = if setup.reject_set_password {
            FakeQmp::start_rejecting_set_password()
        } else {
            FakeQmp::start()
        };
        let rfb = FakeRfbServer::start(auth);
        let (sender, source) = window_feed_channel();
        let rfb_target = match setup.password {
            Some(password) => RfbTarget::Direct {
                endpoint: RfbEndpoint::Unix(rfb.path().to_path_buf()),
                password: Some(password),
            },
            None => RfbTarget::Direct {
                endpoint: RfbEndpoint::Unix(rfb.path().to_path_buf()),
                password: None,
            },
        };
        let mut config =
            StreamEngineConfig::new(root.path(), "vm", setup.view, host_geometry(), rfb_target)
                .with_drop_to_guest(setup.drop_to_guest)
                .with_window_source(Box::new(source))
                .with_icon_dir(icon_dir);
        if let Some(handler) = setup.drag_handler {
            config = config.with_drag_handler(handler);
        }
        if let Some(handler) = setup.raise_handler {
            config = config.with_raise_handler(handler);
        }
        let (backend, backend_handle) = fake_backend();
        let mux = QmpMux::spawn(qmp.socket()).expect("spawn QMP mux");
        let engine = StreamEngine::spawn_with_backend(config, mux, Box::new(backend))
            .expect("spawn stream engine");
        Self {
            engine,
            qmp,
            rfb,
            backend: backend_handle,
            windows: sender,
            root,
            effects: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn icon_dir(&self) -> PathBuf {
        self.root.path().join("vms").join("vm").join("app-icons")
    }

    pub(crate) fn snapshot(&self) -> Option<StreamUiSnapshot> {
        self.engine.snapshot()
    }

    pub(crate) fn wait_snapshot(
        &self,
        timeout: Duration,
        predicate: impl Fn(&StreamUiSnapshot) -> bool,
    ) -> Option<StreamUiSnapshot> {
        let mut found = None;
        let ok = wait_until(timeout, || {
            if let Some(snapshot) = self.engine.snapshot()
                && predicate(&snapshot)
            {
                found = Some(snapshot);
                return true;
            }
            false
        });
        ok.then_some(found).flatten()
    }

    pub(crate) fn wait_effect(
        &self,
        timeout: Duration,
        predicate: impl Fn(&EngineEffect) -> bool,
    ) -> Option<EngineEffect> {
        let mut found = None;
        let ok = wait_until(timeout, || {
            let mut collected = lock(&self.effects);
            collected.extend(self.engine.drain_effects());
            if let Some(index) = collected.iter().position(&predicate) {
                found = Some(collected.remove(index));
                return true;
            }
            false
        });
        ok.then_some(found).flatten()
    }

    pub(crate) fn shutdown(&mut self) {
        self.engine.shutdown();
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

pub(crate) fn app_window(id: u32, x: i32, y: i32, w: i32, h: i32) -> WindowInfo {
    WindowInfo {
        id,
        pid: 501,
        layer: 0,
        z: 0,
        bundle: String::from("com.example.App"),
        app: String::from("Demo"),
        title: Some(String::from("Hello")),
        x,
        y,
        w,
        h,
        on_screen: true,
        minimized: false,
    }
}

pub(crate) fn snapshot_with(seq: u64, windows: Vec<WindowInfo>) -> WindowSnapshot {
    WindowSnapshot {
        seq,
        inst: String::from("3fa9c2d1"),
        disp: [1440, 900],
        scale: 2.0,
        front_pid: Some(501),
        menubar: None,
        windows,
        received_at_ms: 0,
    }
}

pub(crate) fn default_snapshot(seq: u64) -> WindowSnapshot {
    snapshot_with(seq, vec![app_window(42, 100, 80, 400, 300)])
}

pub(crate) fn demo_surface() -> SurfaceId {
    app_surface_id(42)
}

pub(crate) fn placements_with_surface(plan: &PresentPlan, surface: SurfaceId) -> bool {
    plan.placements
        .iter()
        .any(|placement| placement.surface == surface)
}

pub(crate) fn placement(plan: &PresentPlan, surface: SurfaceId) -> Option<&SurfacePlacement> {
    plan.placements
        .iter()
        .find(|placement| placement.surface == surface)
}
