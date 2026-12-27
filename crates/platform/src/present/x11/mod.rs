//! X11 presentation backend: one Surface Host Thread owns a dedicated X11
//! connection, the surface windows, their SHM/`PutImage` pixel buffers, input
//! translation, cursors and XDND version 5 drag-in and drag-out.
//!
//! The thread polls the X11 connection without blocking (roughly every 5 ms
//! while idle) and is woken immediately by the command channel through a
//! condition variable. Pixel buffers use MIT-SHM (`CreateSegment`/`ShmPutImage`)
//! when the server offers shared memory version 1.2 or newer and fall back to
//! core `PutImage` otherwise.

mod pure;

#[cfg(target_os = "linux")]
mod atoms;
#[cfg(target_os = "linux")]
mod cursor;
#[cfg(target_os = "linux")]
mod drag_out;
#[cfg(target_os = "linux")]
mod host;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod shm;
#[cfg(target_os = "linux")]
mod window;
#[cfg(target_os = "linux")]
mod xdnd;

#[cfg(all(test, target_os = "linux"))]
mod live_tests;

#[cfg(target_os = "linux")]
use std::collections::VecDeque;
#[cfg(target_os = "linux")]
use std::sync::mpsc::{self, Receiver, SyncSender};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Condvar, Mutex};
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use reims_stream::layout::HostGeometry;
#[cfg(target_os = "linux")]
use x11rb::connection::Connection as _;
#[cfg(target_os = "linux")]
use x11rb::protocol::shm::ConnectionExt as _;
#[cfg(target_os = "linux")]
use x11rb::protocol::xproto::ImageOrder;
#[cfg(target_os = "linux")]
use x11rb::rust_connection::RustConnection;

#[cfg(target_os = "linux")]
use super::drop_target::DragSink;
#[cfg(target_os = "linux")]
use super::{PresentChannels, PresentCommand, PresentError, PresentEvent};
#[cfg(target_os = "linux")]
use atoms::Atoms;
#[cfg(target_os = "linux")]
use host::HostState;
#[cfg(target_os = "linux")]
use pure::X11BitmapFormat;
#[cfg(target_os = "linux")]
use window::ScreenInfo;

/// Capacity after which a new command evicts the oldest queued `Present`.
#[cfg(target_os = "linux")]
const COMMAND_QUEUE_CAP: usize = 64;

/// Commands waiting for the Surface Host Thread plus the wake-up condition.
#[cfg(target_os = "linux")]
pub(super) struct CommandQueue {
    inner: Mutex<QueueInner>,
    condvar: Condvar,
}

#[cfg(target_os = "linux")]
struct QueueInner {
    pending: VecDeque<PresentCommand>,
    closed: bool,
}

#[cfg(target_os = "linux")]
impl CommandQueue {
    fn new() -> Self {
        Self {
            inner: Mutex::new(QueueInner {
                pending: VecDeque::new(),
                closed: false,
            }),
            condvar: Condvar::new(),
        }
    }

    fn push(&self, command: PresentCommand) {
        {
            let mut inner = reims_core::sync::lock_unpoisoned(&self.inner);
            if inner.pending.len() >= COMMAND_QUEUE_CAP
                && let Some(index) = inner
                    .pending
                    .iter()
                    .position(|queued| matches!(queued, PresentCommand::Present { .. }))
            {
                inner.pending.remove(index);
            }
            inner.pending.push_back(command);
        }
        self.condvar.notify_one();
    }

    fn close(&self) {
        reims_core::sync::lock_unpoisoned(&self.inner).closed = true;
        self.condvar.notify_all();
    }

    /// Pops the next command, coalescing consecutive `Present` entries except
    /// a `Present` that carries clears.
    pub(super) fn pop(&self) -> Option<PresentCommand> {
        let mut inner = reims_core::sync::lock_unpoisoned(&self.inner);
        loop {
            let front_present =
                matches!(inner.pending.front(), Some(PresentCommand::Present { .. }));
            let second_present =
                matches!(inner.pending.get(1), Some(PresentCommand::Present { .. }));
            if front_present && second_present {
                let has_clears = matches!(
                    inner.pending.front(),
                    Some(PresentCommand::Present { plan, .. })
                        if plan.blits.iter().any(|blits| blits.clears)
                );
                if !has_clears {
                    inner.pending.pop_front();
                    continue;
                }
            }
            return inner.pending.pop_front();
        }
    }

    /// Whether the command channel closed and no queued command remains.
    pub(super) fn is_closed_and_empty(&self) -> bool {
        let inner = reims_core::sync::lock_unpoisoned(&self.inner);
        inner.closed && inner.pending.is_empty()
    }

    /// Waits up to `timeout` for a new command or channel close.
    pub(super) fn wait_for_work(&self, timeout: Duration) {
        let inner = reims_core::sync::lock_unpoisoned(&self.inner);
        if inner.pending.is_empty() && !inner.closed {
            let _ = self.condvar.wait_timeout(inner, timeout);
        }
    }
}

/// Starts the X11 Surface Host Thread and the command forwarder.
#[cfg(target_os = "linux")]
pub(super) fn start(host: HostGeometry, drag: DragSink) -> Result<PresentChannels, PresentError> {
    let (events_tx, events_rx) = mpsc::channel::<PresentEvent>();
    let (commands_tx, commands_rx) = mpsc::channel::<PresentCommand>();
    let queue = Arc::new(CommandQueue::new());
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), PresentError>>(1);
    let thread_queue = Arc::clone(&queue);
    let thread = std::thread::Builder::new()
        .name(String::from("reims-x11-surface-host"))
        .spawn(move || {
            run_surface_thread(host, drag, events_tx, thread_queue, ready_tx);
        })?;
    match ready_rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            let _ = thread.join();
            return Err(error);
        }
        Err(_) => {
            let _ = thread.join();
            return Err(PresentError::Initialize(String::from(
                "the X11 surface host thread stopped before it was ready",
            )));
        }
    }
    let forward_queue = Arc::clone(&queue);
    let forwarder = std::thread::Builder::new()
        .name(String::from("reims-x11-commands"))
        .spawn(move || forward_commands(commands_rx, forward_queue));
    if let Err(error) = forwarder {
        queue.close();
        let _ = thread.join();
        return Err(PresentError::Thread(error));
    }
    Ok(PresentChannels {
        commands: commands_tx,
        events: events_rx,
        thread,
    })
}

#[cfg(target_os = "linux")]
fn forward_commands(commands: Receiver<PresentCommand>, queue: Arc<CommandQueue>) {
    while let Ok(command) = commands.recv() {
        let shutdown = matches!(command, PresentCommand::Shutdown);
        queue.push(command);
        if shutdown {
            break;
        }
    }
    queue.close();
}

#[cfg(target_os = "linux")]
fn run_surface_thread(
    host: HostGeometry,
    drag: DragSink,
    events: mpsc::Sender<PresentEvent>,
    queue: Arc<CommandQueue>,
    ready: SyncSender<Result<(), PresentError>>,
) {
    match initialize(host, drag, events) {
        Ok(state) => {
            if ready.send(Ok(())).is_err() {
                return;
            }
            state.run(&queue);
        }
        Err(error) => {
            let _ = ready.send(Err(error));
        }
    }
}

#[cfg(target_os = "linux")]
fn initialize(
    host: HostGeometry,
    drag: DragSink,
    events: mpsc::Sender<PresentEvent>,
) -> Result<HostState, PresentError> {
    let (conn, screen_num) = RustConnection::connect(None)
        .map_err(|error| PresentError::Initialize(format!("X11 connection failed: {error}")))?;
    let screen = conn.setup().roots.get(screen_num).ok_or_else(|| {
        PresentError::Initialize(String::from("X11 display has no default screen"))
    })?;
    let screen_info = ScreenInfo {
        root: screen.root,
        depth: screen.root_depth,
        black: screen.black_pixel,
        white: screen.white_pixel,
    };
    let setup = conn.setup();
    let bitmap_format = X11BitmapFormat {
        bit_order_lsb: setup.bitmap_format_bit_order == ImageOrder::LSB_FIRST,
        image_byte_order_lsb: setup.image_byte_order == ImageOrder::LSB_FIRST,
        scanline_unit: setup.bitmap_format_scanline_unit,
        scanline_pad: setup.bitmap_format_scanline_pad,
    };
    let atoms = Atoms::intern(&conn).map_err(PresentError::Initialize)?;
    let shm_ok = shm_available(&conn);
    Ok(HostState::new(
        conn,
        screen_info,
        atoms,
        bitmap_format,
        shm_ok,
        host,
        drag,
        events,
    ))
}

#[cfg(target_os = "linux")]
fn shm_available(conn: &RustConnection) -> bool {
    let Ok(cookie) = conn.shm_query_version() else {
        return false;
    };
    match cookie.reply() {
        Ok(reply) => reply.major_version >= 1 && reply.minor_version >= 2,
        Err(_) => false,
    }
}
