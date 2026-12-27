//! Win32 Surface Host Thread: one message-pump thread owning every surface
//! window, its DIBSections and OLE drop targets.
#![expect(
    unsafe_code,
    reason = "thread startup creates the Win32 message queue and posts wake-up messages; every block carries a SAFETY comment"
)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reims_stream::layout::HostGeometry;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Ole::OleUninitialize;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP,
};

use super::{DragSink, PresentChannels, PresentCommand, PresentError};

mod drop;
mod host;
mod input;
mod surface;
mod system;
mod window;

use host::HostState;

/// Thread message used to wake the Surface Host Thread when commands are
/// queued from another thread.
const WM_APP_WAKE: u32 = WM_APP + 1;

/// Commands waiting for the Surface Host Thread, filled by the forwarding
/// thread so the public command channel stays a plain `Sender`.
pub(super) struct CommandQueue {
    pub(super) queue: Mutex<VecDeque<PresentCommand>>,
    pub(super) closed: AtomicBool,
}

impl CommandQueue {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            closed: AtomicBool::new(false),
        }
    }
}

/// Starts the Surface Host Thread, waits until it is initialized and starts
/// the command forwarder.
pub(super) fn start(host: HostGeometry, drag: DragSink) -> Result<PresentChannels, PresentError> {
    let (events_tx, events_rx) = mpsc::channel();
    let (commands_tx, commands_rx) = mpsc::channel::<PresentCommand>();
    let queue = Arc::new(CommandQueue::new());
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, PresentError>>(1);
    let thread_queue = Arc::clone(&queue);
    let thread_stop = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name(String::from("reims-surface-host"))
        .spawn(move || {
            run_surface_thread(host, drag, events_tx, thread_queue, ready_tx, thread_stop);
        })?;
    let thread_id = match ready_rx.recv() {
        Ok(Ok(thread_id)) => thread_id,
        Ok(Err(error)) => {
            let _ = thread.join();
            return Err(error);
        }
        Err(_) => {
            let _ = thread.join();
            return Err(PresentError::Initialize(String::from(
                "surface host thread stopped before it was ready",
            )));
        }
    };
    let forward_queue = Arc::clone(&queue);
    let forward_stop = Arc::clone(&stop);
    let forwarder = std::thread::Builder::new()
        .name(String::from("reims-surface-commands"))
        .spawn(move || {
            forward_commands(commands_rx, forward_queue, thread_id, forward_stop);
        });
    if let Err(error) = forwarder {
        stop.store(true, Ordering::Relaxed);
        // SAFETY: `thread_id` is the Surface Host Thread's queue, created
        // before it reported readiness; a wake message lets it observe the
        // stop flag and exit.
        let _ = unsafe { PostThreadMessageW(thread_id, WM_APP_WAKE, WPARAM(0), LPARAM(0)) };
        let _ = thread.join();
        return Err(PresentError::Thread(error));
    }
    Ok(PresentChannels {
        commands: commands_tx,
        events: events_rx,
        thread,
    })
}

fn forward_commands(
    commands: Receiver<PresentCommand>,
    queue: Arc<CommandQueue>,
    thread_id: u32,
    stop: Arc<AtomicBool>,
) {
    loop {
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(command) => {
                let shutdown = matches!(command, PresentCommand::Shutdown);
                let mut pending = reims_core::sync::lock_unpoisoned(&queue.queue);
                if pending.len() >= 64
                    && let Some(index) = pending
                        .iter()
                        .position(|queued| matches!(queued, PresentCommand::Present { .. }))
                {
                    pending.remove(index);
                }
                pending.push_back(command);
                drop(pending);
                // SAFETY: `thread_id` belongs to the live Surface Host
                // Thread whose message queue exists; failure means it already
                // exited and the command will never be processed.
                let _ = unsafe { PostThreadMessageW(thread_id, WM_APP_WAKE, WPARAM(0), LPARAM(0)) };
                if shutdown {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                queue.closed.store(true, Ordering::Relaxed);
                // SAFETY: same thread queue as above; wakes the pump so it
                // notices the closed channel and cleans up.
                let _ = unsafe { PostThreadMessageW(thread_id, WM_APP_WAKE, WPARAM(0), LPARAM(0)) };
                break;
            }
        }
    }
}

fn run_surface_thread(
    host: HostGeometry,
    drag: DragSink,
    events: mpsc::Sender<super::PresentEvent>,
    queue: Arc<CommandQueue>,
    ready: mpsc::SyncSender<Result<u32, PresentError>>,
    stop: Arc<AtomicBool>,
) {
    system::enable_dpi_awareness();
    system::set_process_app_user_model_id();
    let init = (|| -> Result<u32, PresentError> {
        system::register_window_class().map_err(PresentError::Initialize)?;
        let mut message = MSG::default();
        // SAFETY: creates this thread's message queue before the forwarder
        // posts thread messages to it; PM_NOREMOVE leaves it empty.
        unsafe {
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        }
        system::initialize_ole().map_err(PresentError::Initialize)?;
        // SAFETY: plain thread-id query for the current thread.
        let thread_id = unsafe { GetCurrentThreadId() };
        Ok(thread_id)
    })();
    let thread_id = match init {
        Ok(thread_id) => thread_id,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let mut state = HostState::new(host, drag, events);
    if ready.send(Ok(thread_id)).is_err() {
        drop(state);
        // SAFETY: balances the successful OleInitialize in this thread.
        unsafe { OleUninitialize() };
        return;
    }
    state.run(&queue);
    drop(state);
    stop.store(true, Ordering::Relaxed);
    // SAFETY: balances the successful OleInitialize in this thread after all
    // windows and OLE drop targets have been destroyed.
    unsafe { OleUninitialize() };
}
