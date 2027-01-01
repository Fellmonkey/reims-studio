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

mod drag;
mod drop;
mod host;
mod input;
mod paint;
mod resize;
mod surface;
mod system;
mod titlebar;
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

/// Adds one command to the pending queue without dropping incremental
/// `Present` commands.
pub(super) fn enqueue_command(pending: &mut VecDeque<PresentCommand>, command: PresentCommand) {
    pending.push_back(command);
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
                enqueue_command(&mut pending, command);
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
    let state = Box::new(HostState::new(host, drag, events));
    let state_ptr = Box::into_raw(state);
    host::install_pump(state_ptr, &queue);
    if ready.send(Ok(thread_id)).is_err() {
        host::clear_pump();
        // SAFETY: `state_ptr` came from `Box::into_raw` and no pump runs.
        drop(unsafe { Box::from_raw(state_ptr) });
        // SAFETY: balances the successful OleInitialize in this thread.
        unsafe { OleUninitialize() };
        return;
    }
    // SAFETY: `state_ptr` is a live allocation on this thread and the pump
    // pointer is cleared before reclaiming it.
    unsafe { HostState::run_at(state_ptr, &queue) };
    host::clear_pump();
    // SAFETY: `run_at` returned, so nested callbacks can no longer run.
    drop(unsafe { Box::from_raw(state_ptr) });
    stop.store(true, Ordering::Relaxed);
    // SAFETY: balances the successful OleInitialize in this thread after all
    // windows and OLE drop targets have been destroyed.
    unsafe { OleUninitialize() };
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use reims_stream::blit::{BlitOp, BlitSource, FrameSet, SurfaceBlits};
    use reims_stream::rfb::SharedFrame;
    use reims_stream::types::{FrameBuffer, Rect, StreamView};

    use super::super::{CursorCommand, PresentCommand, PresentPlan};
    use super::host::apply_ops_to_buffer;
    use super::{CommandQueue, enqueue_command};

    fn master_frame() -> SharedFrame {
        let mut frame = FrameBuffer::new(4, 2);
        for y in 0..2_u16 {
            for x in 0..4_u16 {
                let offset = (usize::from(y) * 16) + (usize::from(x) * 4);
                let value = if x < 2 { 0x11 } else { 0x22 };
                frame.pixels_mut()[offset..offset + 4].fill(value);
            }
        }
        Arc::new(Mutex::new(frame))
    }

    fn incremental_plan(revision: u64, src_x: i32, dst_x: u32) -> PresentPlan {
        let op = BlitOp {
            source: BlitSource::Master,
            src_offset: usize::try_from(src_x).unwrap() * 4,
            src_stride: 16,
            src: Rect::new(src_x, 0, 2, 2),
            dst_x,
            dst_y: 0,
            dst_stride: 16,
            rows: 2,
            row_bytes: 8,
            corners: None,
        };
        PresentPlan {
            revision,
            frame_seq: revision,
            geometry_seq: Some(revision),
            view: StreamView::AppWindows,
            placements: Vec::new(),
            blits: vec![SurfaceBlits {
                surface: 100,
                ops: vec![op],
                clears: false,
            }],
            cursor: CursorCommand::Reset,
            focus_hint: None,
        }
    }

    #[test]
    fn queue_keeps_every_incremental_present_even_past_its_capacity() {
        let mut pending = std::collections::VecDeque::new();
        for _ in 0..70 {
            enqueue_command(
                &mut pending,
                PresentCommand::SetCursor(CursorCommand::Reset),
            );
        }
        let shared = master_frame();
        let first = incremental_plan(1, 0, 0);
        let second = incremental_plan(2, 2, 2);
        enqueue_command(
            &mut pending,
            PresentCommand::Present {
                plan: first.clone(),
                frames: FrameSet::new(Arc::clone(&shared), Vec::new()),
            },
        );
        enqueue_command(
            &mut pending,
            PresentCommand::Present {
                plan: second.clone(),
                frames: FrameSet::new(Arc::clone(&shared), Vec::new()),
            },
        );
        let presents: Vec<PresentPlan> = pending
            .into_iter()
            .filter_map(|command| match command {
                PresentCommand::Present { plan, .. } => Some(plan),
                _ => None,
            })
            .collect();
        assert_eq!(presents, vec![first, second]);
    }

    #[test]
    fn two_consecutive_incremental_presents_both_reach_the_dib() {
        let shared = master_frame();
        let frames = FrameSet::new(Arc::clone(&shared), Vec::new());
        let first = incremental_plan(1, 0, 0);
        let second = incremental_plan(2, 2, 2);
        let queue = CommandQueue::new();
        {
            let mut pending = queue.queue.lock().unwrap();
            enqueue_command(
                &mut pending,
                PresentCommand::Present {
                    plan: first,
                    frames: frames.clone(),
                },
            );
            enqueue_command(
                &mut pending,
                PresentCommand::Present {
                    plan: second,
                    frames: frames.clone(),
                },
            );
        }
        // Apply both plans in dequeue order to one DIB-like buffer.
        let mut dib = vec![0_u8; 4 * 2 * 4];
        let mut applied = Vec::new();
        while let Some(command) = {
            let mut pending = queue.queue.lock().unwrap();
            pending.pop_front()
        } {
            if let PresentCommand::Present { plan, frames } = command {
                for blits in &plan.blits {
                    let dirty = apply_ops_to_buffer(&mut dib, 16, &blits.ops, &frames);
                    assert!(!dirty.is_empty());
                    applied.push(plan.revision);
                }
            }
        }
        assert_eq!(applied, vec![1, 2]);
        // First write covers columns 0..2 with 0x11; second covers columns
        // 2..4 with 0x22. Neither incremental present is lost.
        for row in 0..2_usize {
            for x in 0..2_usize {
                let offset = row * 16 + x * 4;
                assert_eq!(dib[offset], 0x11);
            }
            for x in 2..4_usize {
                let offset = row * 16 + x * 4;
                assert_eq!(dib[offset], 0x22);
            }
        }
    }
}
