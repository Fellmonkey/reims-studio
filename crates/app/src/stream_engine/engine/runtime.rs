//! Engine thread runtime: state, event loop and shutdown.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use reims_platform::present::{
    CursorCommand, GeometryPolicy, HostGeometry, PresentChannels, PresentCommand, PresentEvent,
    SurfacePlacement,
};
use reims_stream::damage::DamageRegion;
use reims_stream::layout::{
    CacheLimits, Layout, OcclusionCache, SurfaceLimits, SurfaceRegistry, TrafficLights, WindowTree,
};
use reims_stream::rfb::SharedFrame;
use reims_stream::session_sm::{
    IdlePower, PowerConfig, SessionEvent, SessionMachine, SessionPhase, StreamUiSnapshot,
};
use reims_stream::types::{
    FrameBuffer, Rect, Size, StreamView, SurfaceId, WindowEvent, WindowSnapshot,
};

use super::input_router::InputRouter;
use super::rfb_io::{RfbCommand, RfbNotice};
use super::session::PendingReply;
use super::types::{EngineCommand, EngineEffect, RaiseWindowHandler, StreamEngineConfig};
use super::window_feed::WindowSource;

/// Maximum engine loop wait between timer ticks.
const LOOP_TICK: Duration = Duration::from_millis(16);
/// Timeout for joining the RFB thread during shutdown.
const RFB_JOIN_TIMEOUT: Duration = Duration::from_millis(1500);
/// Timeout for joining the Surface Host Thread during shutdown.
const BACKEND_JOIN_TIMEOUT: Duration = Duration::from_millis(1500);

/// Internal wake-up and command message of the engine thread.
#[derive(Debug)]
pub(super) enum EngineInput {
    /// Control command from the owner handle.
    Command(EngineCommand),
    /// Wake-up after an RFB notice was queued.
    RfbWake,
}

/// A guest-driven placement change waiting for bounds to settle and/or a
/// synchronized full frame before it is applied to the host surface.
#[derive(Debug, Clone)]
pub(super) struct PendingGeometry {
    pub(super) target: SurfacePlacement,
    pub(super) changed_at_ms: u64,
}

/// A post-move framebuffer resynchronization waiting for a fresh full frame
/// (or its fallback deadline) and settled geometry.
#[derive(Debug, Clone)]
pub(super) struct PendingResync {
    pub(super) fallback_at: u64,
    pub(super) full_ready: bool,
}

/// A live-resize surface waiting for its bounds to hold and a fresh RFB frame
/// before rebuilding its DIB from the new crop.
#[derive(Debug, Clone)]
pub(super) struct PendingResizeExpose {
    pub(super) target_rect: Rect,
    pub(super) changed_at_ms: u64,
    pub(super) frame_ready: bool,
}

/// Tracks a guest window activation that needs `Cmd+`` cycling because the
/// focused window is not the frontmost window of its application yet.
pub(super) struct FocusCycle {
    pub(super) surface: SurfaceId,
    pub(super) pid: i32,
    pub(super) window_id: u32,
    pub(super) attempts_left: u8,
    pub(super) next_at_ms: u64,
}

/// Input item buffered while the session is paused or waking.
pub(super) enum PendingInput {
    /// Serialized QMP `input-send-event` command.
    Qmp(serde_json::Value),
    /// Unicode text fallback for the local bridge.
    Text(String),
}

/// Everything needed to construct the engine inside its thread.
pub(super) struct EngineStartup {
    pub(super) config: StreamEngineConfig,
    pub(super) qmp: crate::stream_engine::qmp_mux::QmpMuxHandle,
    pub(super) present: PresentChannels,
    pub(super) policy: GeometryPolicy,
    pub(super) frame: SharedFrame,
    pub(super) rfb_tx: Sender<RfbCommand>,
    pub(super) rfb_thread: JoinHandle<()>,
    pub(super) rfb_notices: Receiver<RfbNotice>,
    pub(super) inputs: Receiver<EngineInput>,
    pub(super) effects: Sender<EngineEffect>,
    pub(super) snapshots: Arc<Mutex<Option<StreamUiSnapshot>>>,
    pub(super) rfb_password: Option<String>,
    pub(super) password_missing: bool,
}

/// State of the stream engine thread.
pub(super) struct Engine {
    pub(super) vm_name: String,
    pub(super) icon_dir: PathBuf,
    pub(super) qmp: crate::stream_engine::qmp_mux::QmpMuxHandle,
    pub(super) host: HostGeometry,
    pub(super) policy: GeometryPolicy,
    pub(super) drop_to_guest: bool,
    pub(super) power: Option<PowerConfig>,
    pub(super) snapshot_waker: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) present_tx: Sender<PresentCommand>,
    pub(super) present_rx: Receiver<PresentEvent>,
    pub(super) backend_thread: Option<JoinHandle<()>>,
    pub(super) rfb_tx: Sender<RfbCommand>,
    pub(super) rfb_thread: Option<JoinHandle<()>>,
    pub(super) rfb_notices: Receiver<RfbNotice>,
    pub(super) inputs: Receiver<EngineInput>,
    pub(super) effects: Sender<EngineEffect>,
    pub(super) snapshots: Arc<Mutex<Option<StreamUiSnapshot>>>,
    pub(super) frame: SharedFrame,
    pub(super) rfb_password: Option<String>,
    pub(super) password_missing: bool,
    pub(super) password_requested: bool,
    pub(super) password_attempts: u32,
    pub(super) password_next_ms: u64,
    pub(super) password_done: bool,
    pub(super) password_failed: bool,
    pub(super) password_reply: Option<
        tokio::sync::oneshot::Receiver<
            Result<
                crate::stream_engine::qmp_mux::QmpReply,
                crate::stream_engine::qmp_mux::QmpMuxError,
            >,
        >,
    >,
    pub(super) qmp_ready_sent: bool,
    pub(super) lifecycle_replies: Vec<PendingReply>,
    pub(super) input_replies: Vec<
        tokio::sync::oneshot::Receiver<
            Result<
                crate::stream_engine::qmp_mux::QmpReply,
                crate::stream_engine::qmp_mux::QmpMuxError,
            >,
        >,
    >,
    pub(super) session: SessionMachine,
    pub(super) last_phase: SessionPhase,
    pub(super) view: StreamView,
    pub(super) initial_view: StreamView,
    pub(super) window_source: Option<Box<dyn WindowSource>>,
    pub(super) window_snapshot: Option<Arc<WindowSnapshot>>,
    pub(super) last_activate: Option<WindowEvent>,
    pub(super) tree: WindowTree,
    pub(super) registry: SurfaceRegistry,
    pub(super) layout: Option<Layout>,
    pub(super) settled_placements: BTreeMap<SurfaceId, SurfacePlacement>,
    pub(super) pending_geometry: BTreeMap<SurfaceId, PendingGeometry>,
    pub(super) geometry_immediate: bool,
    pub(super) presented_placements: Vec<SurfacePlacement>,
    pub(super) last_stack_ids: Vec<u32>,
    pub(super) last_stack_geometry: Vec<(u32, bool, Rect)>,
    pub(super) occlusion: OcclusionCache,
    pub(super) list_epoch: u64,
    pub(super) traffic_lights: BTreeMap<SurfaceId, TrafficLights>,
    pub(super) traffic_probe: BTreeSet<SurfaceId>,
    pub(super) visible_regions: BTreeMap<SurfaceId, DamageRegion>,
    pub(super) clean_fill_dirty: BTreeSet<SurfaceId>,
    pub(super) active_resizes: BTreeSet<SurfaceId>,
    pub(super) active_moves: BTreeSet<SurfaceId>,
    pub(super) pending_resize_expose: BTreeMap<SurfaceId, PendingResizeExpose>,
    pub(super) hard_resync: Option<PendingResync>,
    pub(super) resync_live_surface: Option<SurfaceId>,
    pub(super) capture_suppressed: bool,
    pub(super) focus_cycle: Option<FocusCycle>,
    pub(super) resize_reconcile: BTreeMap<SurfaceId, u64>,
    pub(super) force_present: bool,
    pub(super) damage: DamageRegion,
    pub(super) frame_dirty: bool,
    pub(super) redraw_all: bool,
    pub(super) cursor: CursorCommand,
    pub(super) pending_focus_hint: Option<SurfaceId>,
    pub(super) plan_revision: u64,
    pub(super) display_sent: Option<Size>,
    pub(super) drop_targets: BTreeMap<SurfaceId, bool>,
    pub(super) titles: BTreeMap<SurfaceId, String>,
    pub(super) icons: BTreeMap<SurfaceId, Option<PathBuf>>,
    pub(super) visible_surfaces: BTreeSet<SurfaceId>,
    pub(super) surfaces_visible: bool,
    pub(super) focused_surface: Option<SurfaceId>,
    pub(super) raise_handler: Option<RaiseWindowHandler>,
    pub(super) input: InputRouter,
    pub(super) pending_input: VecDeque<PendingInput>,
    pub(super) last_input_ms: Option<u64>,
    pub(super) start: Instant,
    pub(super) last_windows_rx_ms: Option<u64>,
    pub(super) last_rfb_frame_ms: Option<u64>,
    pub(super) frame_seq: u64,
    pub(super) windows_stale: bool,
    pub(super) idle_power: IdlePower,
    pub(super) snapshot_revision: u64,
    pub(super) last_publish_ms: Option<u64>,
    pub(super) snapshot_dirty: bool,
    pub(super) last_notice: Option<&'static str>,
    pub(super) frame_times: VecDeque<u64>,
    pub(super) shutting_down: bool,
}

impl Engine {
    pub(super) fn new(startup: EngineStartup) -> Self {
        let EngineStartup {
            config,
            qmp,
            present,
            policy,
            frame,
            rfb_tx,
            rfb_thread,
            rfb_notices,
            inputs,
            effects,
            snapshots,
            rfb_password,
            password_missing,
        } = startup;
        let icon_dir = config.icon_dir.clone().unwrap_or_else(|| {
            config
                .root
                .join("vms")
                .join(&config.vm_name)
                .join("app-icons")
        });
        let PresentChannels {
            commands,
            events,
            thread,
        } = present;
        Self {
            initial_view: config.view,
            view: StreamView::AppWindows,
            vm_name: config.vm_name,
            icon_dir,
            qmp,
            host: config.host,
            policy,
            drop_to_guest: config.drop_to_guest,
            power: config.power,
            snapshot_waker: config.snapshot_waker,
            present_tx: commands,
            present_rx: events,
            backend_thread: Some(thread),
            rfb_tx,
            rfb_thread: Some(rfb_thread),
            rfb_notices,
            inputs,
            effects,
            snapshots,
            frame,
            rfb_password,
            password_missing,
            password_requested: false,
            password_attempts: 0,
            password_next_ms: 0,
            password_done: false,
            password_failed: false,
            password_reply: None,
            qmp_ready_sent: false,
            lifecycle_replies: Vec::new(),
            input_replies: Vec::new(),
            session: SessionMachine::new(),
            last_phase: SessionPhase::Stopped,
            window_source: config.window_source,
            window_snapshot: None,
            last_activate: None,
            tree: WindowTree::default(),
            registry: SurfaceRegistry::new(SurfaceLimits::default()),
            layout: None,
            settled_placements: BTreeMap::new(),
            pending_geometry: BTreeMap::new(),
            geometry_immediate: false,
            presented_placements: Vec::new(),
            last_stack_ids: Vec::new(),
            last_stack_geometry: Vec::new(),
            occlusion: OcclusionCache::new(CacheLimits::default()),
            list_epoch: 0,
            traffic_lights: BTreeMap::new(),
            traffic_probe: BTreeSet::new(),
            visible_regions: BTreeMap::new(),
            clean_fill_dirty: BTreeSet::new(),
            active_resizes: BTreeSet::new(),
            active_moves: BTreeSet::new(),
            pending_resize_expose: BTreeMap::new(),
            hard_resync: None,
            resync_live_surface: None,
            capture_suppressed: false,
            focus_cycle: None,
            resize_reconcile: BTreeMap::new(),
            force_present: false,
            damage: DamageRegion::empty(),
            frame_dirty: false,
            redraw_all: false,
            cursor: CursorCommand::Reset,
            pending_focus_hint: None,
            plan_revision: 0,
            display_sent: None,
            drop_targets: BTreeMap::new(),
            titles: BTreeMap::new(),
            icons: BTreeMap::new(),
            visible_surfaces: BTreeSet::new(),
            surfaces_visible: false,
            focused_surface: None,
            raise_handler: config.raise_handler,
            input: InputRouter::new(config.keymap),
            pending_input: VecDeque::new(),
            last_input_ms: None,
            start: Instant::now(),
            last_windows_rx_ms: None,
            last_rfb_frame_ms: None,
            frame_seq: 0,
            windows_stale: false,
            idle_power: IdlePower::new(),
            snapshot_revision: 0,
            last_publish_ms: None,
            snapshot_dirty: true,
            last_notice: None,
            frame_times: VecDeque::new(),
            shutting_down: false,
        }
    }

    /// Runs the engine loop until shutdown and releases every resource.
    pub(super) fn run(mut self) {
        self.begin();
        loop {
            let wait = self.wait_duration();
            match self.inputs.recv_timeout(wait) {
                Ok(EngineInput::Command(command)) => self.handle_command(command),
                Ok(EngineInput::RfbWake) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.shutting_down = true;
                }
            }
            loop {
                match self.inputs.try_recv() {
                    Ok(EngineInput::Command(command)) => self.handle_command(command),
                    Ok(EngineInput::RfbWake) => {}
                    Err(_) => break,
                }
            }
            if self.shutting_down {
                break;
            }
            let now = self.now_ms();
            self.tick(now);
            if self.shutting_down {
                break;
            }
        }
        self.finish();
    }

    fn begin(&mut self) {
        let now = self.now_ms();
        if self.initial_view != StreamView::AppWindows {
            let view = self.initial_view;
            self.feed_session(SessionEvent::ViewChanged { view }, now);
        }
        self.snapshot_dirty = true;
        self.feed_session(
            SessionEvent::StartStream {
                resume_from_hibernate: false,
            },
            now,
        );
    }

    fn tick(&mut self, now: u64) {
        self.poll_window_source(now);
        self.drain_rfb_notices(now);
        self.drain_present_events(now);
        self.poll_qmp_ready(now);
        self.poll_password(now);
        self.poll_lifecycle_replies(now);
        self.drain_input_batches(now);
        self.advance_focus_cycle(now);
        self.feed_session(SessionEvent::Tick { now_ms: now }, now);
        self.check_windows_stale(now);
        self.evaluate_idle_power(now);
        self.advance_geometry_settle(now);
        self.maybe_present(now);
        self.publish_snapshot_if_due(now);
        self.prune_input_replies();
    }

    fn handle_command(&mut self, command: EngineCommand) {
        let now = self.now_ms();
        match command {
            EngineCommand::SetView(view) => {
                self.feed_session(SessionEvent::ViewChanged { view }, now);
            }
            EngineCommand::Pause { reason } => {
                self.feed_session(SessionEvent::PauseRequested { reason }, now);
            }
            EngineCommand::Resume { reason } => {
                self.feed_session(SessionEvent::WakeRequested { reason }, now);
            }
            EngineCommand::Stop => {
                self.feed_session(SessionEvent::StopRequested, now);
            }
            EngineCommand::Reconfigure(host) => {
                self.host = host.clone();
                let _ = self.present_tx.send(PresentCommand::Reconfigure(host));
                self.geometry_immediate = true;
                self.mark_redraw_all();
                self.snapshot_dirty = true;
            }
            EngineCommand::SetDropToGuest(enabled) => {
                self.drop_to_guest = enabled;
                self.apply_drop_policy();
            }
            EngineCommand::Shutdown => {
                self.shutting_down = true;
            }
        }
    }

    pub(super) fn poll_qmp_ready(&mut self, now: u64) {
        if !self.qmp_ready_sent
            && self.qmp.state() == crate::stream_engine::qmp_mux::QmpMuxState::Ready
        {
            self.qmp_ready_sent = true;
            self.feed_session(SessionEvent::QmpReady, now);
        }
    }

    fn wait_duration(&self) -> Duration {
        let now = self.now_ms();
        let base = if self.active_resizes.is_empty() && self.active_moves.is_empty() {
            LOOP_TICK
        } else {
            // Native resize/move loops stream pointer steps and frames at
            // window-message rate; poll them promptly while the interaction
            // is active.
            Duration::from_millis(4)
        };
        let mut wait = base;
        if let Some(due) = self.input.next_due_ms() {
            let delta = due.saturating_sub(now);
            wait = wait.min(Duration::from_millis(delta));
        }
        if wait.is_zero() {
            Duration::from_millis(1)
        } else {
            wait
        }
    }

    pub(super) fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(super) fn emit(&self, effect: EngineEffect) {
        let _ = self.effects.send(effect);
    }

    pub(super) fn rfb_send(&self, command: RfbCommand) {
        let _ = self.rfb_tx.send(command);
    }

    pub(super) fn present_send(&self, command: PresentCommand) {
        let _ = self.present_tx.send(command);
    }

    fn prune_input_replies(&mut self) {
        self.input_replies.retain_mut(|reply| {
            matches!(
                reply.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            )
        });
    }

    fn finish(&mut self) {
        self.shutting_down = true;
        let now = self.now_ms();
        let effects = self.session.on_event(SessionEvent::StopRequested, now);
        self.execute_effects(effects, now);
        let effects = self.session.on_event(SessionEvent::Stopped, now);
        self.execute_effects(effects, now);
        self.publish_snapshot(now);
        self.rfb_send(RfbCommand::Shutdown);
        if let Some(thread) = self.rfb_thread.take() {
            let _ = join_with_timeout(thread, RFB_JOIN_TIMEOUT);
        }
        self.present_send(PresentCommand::Shutdown);
        if let Some(thread) = self.backend_thread.take() {
            let _ = join_with_timeout(thread, BACKEND_JOIN_TIMEOUT);
        }
        self.window_snapshot = None;
        self.tree = WindowTree::default();
        self.registry = SurfaceRegistry::new(SurfaceLimits::default());
        self.settled_placements.clear();
        self.pending_geometry.clear();
        self.presented_placements.clear();
        self.last_stack_ids.clear();
        self.last_stack_geometry.clear();
        self.occlusion = OcclusionCache::new(CacheLimits::default());
        self.traffic_lights.clear();
        self.traffic_probe.clear();
        self.visible_regions.clear();
        self.clean_fill_dirty.clear();
        self.active_resizes.clear();
        self.active_moves.clear();
        self.pending_resize_expose.clear();
        self.hard_resync = None;
        self.resync_live_surface = None;
        self.capture_suppressed = false;
        self.focus_cycle = None;
        self.resize_reconcile.clear();
        self.force_present = false;
        self.damage = DamageRegion::empty();
        self.frame_seq = 0;
        self.pending_input.clear();
        self.frame = Arc::new(Mutex::new(FrameBuffer::new(0, 0)));
    }
}

/// Joins `thread` only if it finishes before `timeout`.
pub(super) fn join_with_timeout(thread: JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    thread.join().is_ok()
}

/// Locks the shared master framebuffer, recovering a poisoned mutex.
pub(super) fn lock_frame(frame: &SharedFrame) -> MutexGuard<'_, FrameBuffer> {
    frame
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Locks a mutex, recovering a poisoned lock.
pub(super) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
