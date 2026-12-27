//! Stream engine runtime: public API, worker threads and handle.
//!
//! [`StreamEngine::spawn`] starts the Surface Host Thread through the
//! host's default [`reims_platform::present::PresentBackend`], the
//! `reims-stream-rfb` I/O thread and the `reims-stream-engine` main loop,
//! returning a
//! [`StreamEngineHandle`] with commands, UI snapshots and lifecycle effects.

mod input_flow;
mod input_router;
mod present;
mod rfb_io;
mod runtime;
mod session;
mod snapshot;
mod types;
mod window_feed;

#[cfg(test)]
mod tests;

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use reims_platform::present::{self as platform_present, PresentBackend};
use reims_stream::rfb::SharedFrame;
use reims_stream::types::FrameBuffer;

use crate::stream_engine::qmp_mux::QmpMuxHandle;

pub use reims_stream::layout::HostGeometry;
pub use reims_stream::session_sm::{
    FailureReason, LogTag, PauseReason, PowerConfig, SessionPhase, SessionStatus, StreamUiSnapshot,
    WakeReason,
};
pub use reims_stream::types::StreamView;

pub use types::{
    EngineCommand, EngineEffect, GuestDragHandler, KeymapConfig, RfbEndpoint, RfbTarget,
    StreamEngineConfig, StreamEngineError, convert_host_drag_event, drag_sink_from_handler,
};
#[cfg_attr(
    not(test),
    expect(unused_imports, reason = "wrapped by the Stream lifecycle integration")
)]
pub(crate) use window_feed::BridgeWindowSource;
pub use window_feed::{
    ChannelWindowSource, WindowFeedSender, WindowSource, WindowUpdate, window_feed_channel,
};

use rfb_io::{RfbCommand, RfbNotice, RfbThreadConfig, spawn_rfb_thread};
use runtime::{Engine, EngineInput, EngineStartup, join_with_timeout};

/// Upper bound for [`StreamEngineHandle::shutdown`] to wait for threads.
const SHUTDOWN_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for joining the RFB thread when startup aborts.
const STARTUP_ABORT_JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

/// Factory for the Stream engine thread and its worker threads.
pub struct StreamEngine;

impl StreamEngine {
    /// Starts the engine with the host's default present backend.
    ///
    /// # Errors
    ///
    /// Returns [`StreamEngineError::Present`] when the backend cannot start
    /// and [`StreamEngineError::Thread`] when a thread cannot be spawned.
    pub fn spawn(
        config: StreamEngineConfig,
        qmp: QmpMuxHandle,
    ) -> Result<StreamEngineHandle, StreamEngineError> {
        Self::spawn_with_backend(config, qmp, platform_present::backend_for_host())
    }

    /// Starts the engine with an explicit present backend (tests and
    /// embedders).
    ///
    /// # Errors
    ///
    /// Returns [`StreamEngineError::Present`] when `backend.start` fails and
    /// [`StreamEngineError::Thread`] when a thread cannot be spawned.
    pub fn spawn_with_backend(
        mut config: StreamEngineConfig,
        qmp: QmpMuxHandle,
        mut backend: Box<dyn PresentBackend>,
    ) -> Result<StreamEngineHandle, StreamEngineError> {
        let (rfb_password, password_missing) = resolve_password(&config.rfb);
        let frame: SharedFrame = Arc::new(Mutex::new(FrameBuffer::new(0, 0)));
        let (wake_tx, wake_rx) = mpsc::channel::<EngineInput>();
        let (rfb_notice_tx, rfb_notice_rx) = mpsc::channel::<RfbNotice>();
        let rfb_config = RfbThreadConfig {
            target: config.rfb.clone(),
            password: rfb_password.clone(),
            frame: Arc::clone(&frame),
            notices: rfb_notice_tx,
            wake: wake_tx.clone(),
        };
        let (rfb_tx, rfb_thread) =
            spawn_rfb_thread(rfb_config).map_err(StreamEngineError::Thread)?;
        let drag_sink = match config.drag_handler.take() {
            Some(handler) => drag_sink_from_handler(handler),
            None => Arc::new(|_| false),
        };
        let policy = backend.policy();
        let present = match backend.start(config.host.clone(), drag_sink) {
            Ok(channels) => channels,
            Err(error) => {
                let _ = rfb_tx.send(RfbCommand::Shutdown);
                let _ = join_with_timeout(rfb_thread, STARTUP_ABORT_JOIN_TIMEOUT);
                return Err(StreamEngineError::Present(error));
            }
        };
        let (effects_tx, effects_rx) = mpsc::channel();
        let snapshots: Arc<Mutex<Option<StreamUiSnapshot>>> = Arc::new(Mutex::new(None));
        let startup = EngineStartup {
            config,
            qmp,
            present,
            policy,
            frame,
            rfb_tx,
            rfb_thread,
            rfb_notices: rfb_notice_rx,
            inputs: wake_rx,
            effects: effects_tx,
            snapshots: Arc::clone(&snapshots),
            rfb_password,
            password_missing,
        };
        let thread = thread::Builder::new()
            .name(String::from("reims-stream-engine"))
            .spawn(move || {
                Engine::new(startup).run();
            })
            .map_err(StreamEngineError::Thread)?;
        Ok(StreamEngineHandle {
            command_tx: wake_tx,
            snapshots,
            effects: effects_rx,
            thread: Some(thread),
        })
    }
}

fn resolve_password(target: &RfbTarget) -> (Option<String>, bool) {
    match target {
        RfbTarget::Direct { password, .. } => (password.clone(), false),
        RfbTarget::RuntimeDir(dir) => match crate::stream_profile::read_stream_password(dir) {
            Some(password) => (Some(password), false),
            None => (None, true),
        },
    }
}

/// Owner handle of a running stream engine.
///
/// Dropping the handle sends a non-blocking `Shutdown` command; call
/// [`StreamEngineHandle::shutdown`] to wait for every worker thread.
pub struct StreamEngineHandle {
    command_tx: Sender<EngineInput>,
    snapshots: Arc<Mutex<Option<StreamUiSnapshot>>>,
    effects: Receiver<EngineEffect>,
    thread: Option<JoinHandle<()>>,
}

impl StreamEngineHandle {
    /// Returns the latest published UI snapshot, if one exists.
    #[must_use]
    pub fn snapshot(&self) -> Option<StreamUiSnapshot> {
        runtime::lock_unpoisoned(&self.snapshots).clone()
    }

    /// Returns the shared snapshot slot for UI-side polling.
    #[must_use]
    pub fn snapshot_handle(&self) -> Arc<Mutex<Option<StreamUiSnapshot>>> {
        Arc::clone(&self.snapshots)
    }

    /// Sends one control command; returns `false` when the engine stopped.
    pub fn send(&self, command: EngineCommand) -> bool {
        self.command_tx.send(EngineInput::Command(command)).is_ok()
    }

    /// Switches the presentation view.
    pub fn set_view(&self, view: StreamView) -> bool {
        self.send(EngineCommand::SetView(view))
    }

    /// Pauses the guest with QMP `stop`.
    pub fn pause(&self, reason: PauseReason) -> bool {
        self.send(EngineCommand::Pause { reason })
    }

    /// Resumes a paused guest with QMP `cont`.
    pub fn resume(&self, reason: WakeReason) -> bool {
        self.send(EngineCommand::Resume { reason })
    }

    /// Stops the stream session (flushes input, closes RFB and reports
    /// [`EngineEffect::StopEngineRequested`] to the lifecycle).
    pub fn stop(&self) -> bool {
        self.send(EngineCommand::Stop)
    }

    /// Updates the host work area and scale.
    pub fn reconfigure(&self, host: HostGeometry) -> bool {
        self.send(EngineCommand::Reconfigure(host))
    }

    /// Enables or disables drop-to-guest for every live surface.
    pub fn set_drop_to_guest(&self, enabled: bool) -> bool {
        self.send(EngineCommand::SetDropToGuest(enabled))
    }

    /// Requests a non-blocking shutdown without waiting.
    pub fn request_shutdown(&self) -> bool {
        self.send(EngineCommand::Shutdown)
    }

    /// Returns all pending lifecycle effects without blocking.
    #[must_use]
    pub fn drain_effects(&self) -> Vec<EngineEffect> {
        self.effects.try_iter().collect()
    }

    /// Returns one pending effect, if any.
    #[must_use]
    pub fn try_recv_effect(&self) -> Option<EngineEffect> {
        self.effects.try_recv().ok()
    }

    /// Waits up to `timeout` for the next lifecycle effect.
    ///
    /// # Errors
    ///
    /// Returns [`RecvTimeoutError`] on timeout or when the engine stopped.
    pub fn recv_effect_timeout(&self, timeout: Duration) -> Result<EngineEffect, RecvTimeoutError> {
        self.effects.recv_timeout(timeout)
    }

    /// Whether the engine thread has exited.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits up to `timeout` for the engine thread to exit and joins it.
    pub fn join(&mut self, timeout: Duration) -> bool {
        let Some(thread) = self.thread.as_ref() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.thread
            .take()
            .is_some_and(|thread| thread.join().is_ok())
    }

    /// Sends `Shutdown` and waits (bounded) for the engine and workers.
    pub fn shutdown(&mut self) {
        let _ = self.request_shutdown();
        let _ = self.join(SHUTDOWN_JOIN_TIMEOUT);
    }
}

impl Drop for StreamEngineHandle {
    fn drop(&mut self) {
        let _ = self.request_shutdown();
    }
}
