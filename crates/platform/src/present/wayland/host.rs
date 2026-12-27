//! Wayland Surface Host Thread: calloop event loop, command queue and
//! command dispatch.
//!
//! One thread owns the `wl_display` connection, every surface window, its
//! shared-memory buffers, the cursor and both drag directions. The stream
//! engine talks to it through a bounded latest-wins command queue woken by a
//! calloop ping.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use calloop::ping::Ping;
use calloop::{EventLoop, LoopHandle};
use reims_stream::layout::HostGeometry;
use reims_stream::types::{Size, SurfaceId};
use smithay_client_toolkit::activation::ActivationState;
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::data_device_manager::data_device::DataDevice;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shm::Shm;
use wayland_client::globals::{GlobalList, registry_queue_init};
use wayland_client::protocol::{
    wl_keyboard::WlKeyboard, wl_pointer::WlPointer, wl_seat::WlSeat, wl_surface::WlSurface,
};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::super::{
    CursorCommand, DragSink, PresentChannels, PresentCommand, PresentError, PresentEvent,
    PresentFault, PresentKind, PresentPlan,
};
use super::drag::{DragInSession, DragOutState, PendingWrite};
use super::model::{self, CursorArgb};
use super::surface::{CursorResources, SurfaceState};

/// Command queue capacity; excess `Present` commands evict the oldest one.
const COMMAND_QUEUE_CAP: usize = 64;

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

/// One seat and the capability objects created for it.
pub(super) struct SeatEntry {
    pub(super) seat: WlSeat,
    pub(super) keyboard: Option<WlKeyboard>,
    pub(super) pointer: Option<WlPointer>,
    pub(super) data_device: Option<DataDevice>,
    pub(super) shape_device: Option<
        wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    >,
}

/// Pointer focus used to apply the cursor and route input.
#[derive(Clone)]
pub(super) struct PointerFocus {
    pub(super) surface: SurfaceId,
    pub(super) pointer: WlPointer,
    pub(super) seat_index: usize,
    pub(super) serial: u32,
}

/// Cursor mode currently selected by the engine.
pub(super) enum CursorMode {
    /// Host default cursor.
    Reset,
    /// Guest-supplied premultiplied cursor image.
    Custom(CursorArgb),
}

/// State living on the Surface Host Thread.
pub(super) struct HostState {
    pub(super) registry_state: RegistryState,
    pub(super) compositor: CompositorState,
    pub(super) xdg_shell: XdgShell,
    pub(super) shm: Shm,
    pub(super) seat_state: SeatState,
    pub(super) output_state: OutputState,
    pub(super) activation: Option<ActivationState>,
    pub(super) data_device_manager: Option<DataDeviceManagerState>,
    pub(super) cursor_shape_manager: Option<CursorShapeManager>,
    pub(super) viewporter: Option<WpViewporter>,
    pub(super) fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    pub(super) qh: QueueHandle<HostState>,
    pub(super) loop_handle: LoopHandle<'static, HostState>,
    pub(super) events: Sender<PresentEvent>,
    pub(super) sink: DragSink,
    pub(super) host_scale: f32,
    pub(super) display_size: Size,
    pub(super) surfaces: HashMap<SurfaceId, SurfaceState>,
    pub(super) seats: Vec<SeatEntry>,
    pub(super) pending_titles: HashMap<SurfaceId, String>,
    pub(super) drop_enabled: HashMap<SurfaceId, bool>,
    pub(super) last_focus_hint: Option<SurfaceId>,
    pub(super) focused_surface: Option<SurfaceId>,
    pub(super) pointer_focus: Option<PointerFocus>,
    pub(super) last_input_serial: Option<(WlSeat, u32)>,
    pub(super) cursor_command: CursorCommand,
    pub(super) cursor_mode: CursorMode,
    pub(super) cursor_surface: Option<WlSurface>,
    pub(super) active_cursor: Option<CursorResources>,
    pub(super) retired_cursors: Vec<CursorResources>,
    pub(super) fallback_cursor: Option<CursorArgb>,
    pub(super) drag_in: Option<DragInSession>,
    pub(super) drag_out: Option<DragOutState>,
    pub(super) writes: Vec<PendingWrite>,
    pub(super) next_write_id: u64,
    pub(super) next_read_id: u64,
    pub(super) quit: bool,
}

/// No-event user data for protocol objects without events.
pub(super) struct NoEvents;

impl Dispatch2<WpViewporter, HostState> for NoEvents {
    fn event(
        &self,
        _state: &mut HostState,
        _proxy: &WpViewporter,
        _event: <WpViewporter as wayland_client::Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<HostState>,
    ) {
    }
}

impl Dispatch2<wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport, HostState>
    for NoEvents
{
    fn event(
        &self,
        _state: &mut HostState,
        _proxy: &wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport,
        _event: <wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport as wayland_client::Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<HostState>,
    ) {
    }
}

impl Dispatch2<WpFractionalScaleManagerV1, HostState> for NoEvents {
    fn event(
        &self,
        _state: &mut HostState,
        _proxy: &WpFractionalScaleManagerV1,
        _event: <WpFractionalScaleManagerV1 as wayland_client::Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<HostState>,
    ) {
    }
}

/// Event data for a fractional scale object; the MVP renders at scale 1 and
/// only tracks the compositor's preference.
pub(super) struct FractionalScaleData;

impl Dispatch2<WpFractionalScaleV1, HostState> for FractionalScaleData {
    fn event(
        &self,
        state: &mut HostState,
        _proxy: &WpFractionalScaleV1,
        event: <WpFractionalScaleV1 as wayland_client::Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<HostState>,
    ) {
        if let wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.on_preferred_scale(scale);
        }
    }
}

/// Starts the Surface Host Thread, waits until it is initialized and starts
/// the command forwarder.
pub(super) fn start(host: HostGeometry, drag: DragSink) -> Result<PresentChannels, PresentError> {
    let wayland_env = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some();
    if !wayland_env {
        return Err(PresentError::Unsupported {
            kind: PresentKind::Wayland,
        });
    }
    let (events_tx, events_rx) = mpsc::channel();
    let (commands_tx, commands_rx) = mpsc::channel::<PresentCommand>();
    let queue = Arc::new(CommandQueue::new());
    let stop = Arc::new(AtomicBool::new(false));
    let (ping, ping_source) = calloop::ping::make_ping().map_err(|error| {
        PresentError::Initialize(format!(
            "could not create the event-loop wake source: {error}"
        ))
    })?;
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), PresentError>>(1);
    let thread_queue = Arc::clone(&queue);
    let thread_stop = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name(String::from("reims-surface-host"))
        .spawn(move || {
            run_surface_thread(
                host,
                drag,
                events_tx,
                thread_queue,
                ready_tx,
                thread_stop,
                ping_source,
            );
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
                "surface host thread stopped before it was ready",
            )));
        }
    }
    let forward_queue = Arc::clone(&queue);
    let forward_stop = Arc::clone(&stop);
    let forwarder = std::thread::Builder::new()
        .name(String::from("reims-surface-commands"))
        .spawn(move || {
            forward_commands(commands_rx, forward_queue, ping, forward_stop);
        });
    if let Err(error) = forwarder {
        stop.store(true, Ordering::Relaxed);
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
    ping: Ping,
    stop: Arc<AtomicBool>,
) {
    loop {
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(command) => {
                let shutdown = matches!(command, PresentCommand::Shutdown);
                let mut pending = reims_core::sync::lock_unpoisoned(&queue.queue);
                if pending.len() >= COMMAND_QUEUE_CAP
                    && let Some(index) = pending
                        .iter()
                        .position(|queued| matches!(queued, PresentCommand::Present { .. }))
                {
                    pending.remove(index);
                }
                pending.push_back(command);
                drop(pending);
                ping.ping();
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
                ping.ping();
                break;
            }
        }
    }
}

struct BoundGlobals {
    registry_state: RegistryState,
    compositor: CompositorState,
    xdg_shell: XdgShell,
    shm: Shm,
    seat_state: SeatState,
    output_state: OutputState,
    activation: Option<ActivationState>,
    data_device_manager: Option<DataDeviceManagerState>,
    cursor_shape_manager: Option<CursorShapeManager>,
    viewporter: Option<WpViewporter>,
    fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
}

fn bind_globals(
    globals: &GlobalList,
    qh: &QueueHandle<HostState>,
) -> Result<BoundGlobals, PresentError> {
    let compositor = CompositorState::bind(globals, qh).map_err(|error| {
        PresentError::Initialize(format!("wl_compositor is not available: {error}"))
    })?;
    let xdg_shell = XdgShell::bind(globals, qh).map_err(|error| {
        PresentError::Initialize(format!("xdg_wm_base is not available: {error}"))
    })?;
    let shm = Shm::bind(globals, qh)
        .map_err(|error| PresentError::Initialize(format!("wl_shm is not available: {error}")))?;
    let registry_state = RegistryState::new(globals);
    let seat_state = SeatState::new(globals, qh);
    let output_state = OutputState::new(globals, qh);
    let activation = ActivationState::bind(globals, qh).ok();
    let data_device_manager = DataDeviceManagerState::bind(globals, qh).ok();
    let cursor_shape_manager = CursorShapeManager::bind(globals, qh).ok();
    let viewporter: Option<WpViewporter> = globals.bind(qh, 1..=1, NoEvents).ok();
    let fractional_scale_manager: Option<WpFractionalScaleManagerV1> =
        globals.bind(qh, 1..=1, NoEvents).ok();
    Ok(BoundGlobals {
        registry_state,
        compositor,
        xdg_shell,
        shm,
        seat_state,
        output_state,
        activation,
        data_device_manager,
        cursor_shape_manager,
        viewporter,
        fractional_scale_manager,
    })
}

fn run_surface_thread(
    host: HostGeometry,
    drag: DragSink,
    events: Sender<PresentEvent>,
    queue: Arc<CommandQueue>,
    ready: mpsc::SyncSender<Result<(), PresentError>>,
    stop: Arc<AtomicBool>,
    ping_source: calloop::ping::PingSource,
) {
    let init = (|| -> Result<(EventLoop<HostState>, HostState), PresentError> {
        let connection = Connection::connect_to_env().map_err(|error| {
            PresentError::Initialize(format!(
                "could not connect to the Wayland compositor: {error}"
            ))
        })?;
        let (globals, event_queue) =
            registry_queue_init::<HostState>(&connection).map_err(|error| {
                PresentError::Initialize(format!("could not enumerate Wayland globals: {error}"))
            })?;
        let qh = event_queue.handle();
        let bound = bind_globals(&globals, &qh)?;
        let event_loop: EventLoop<HostState> = EventLoop::try_new().map_err(|error| {
            PresentError::Initialize(format!("could not start the event loop: {error}"))
        })?;
        let loop_handle = event_loop.handle();
        smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource::new(
            connection.clone(),
            event_queue,
        )
        .insert(loop_handle.clone())
        .map_err(|error| {
            PresentError::Initialize(format!("could not watch the Wayland connection: {error}"))
        })?;
        let ping_queue = Arc::clone(&queue);
        loop_handle
            .insert_source(ping_source, move |(), &mut (), state: &mut HostState| {
                state.process_queue(&ping_queue);
            })
            .map_err(|error| {
                PresentError::Initialize(format!("could not register the wake source: {error}"))
            })?;
        let state = HostState {
            registry_state: bound.registry_state,
            compositor: bound.compositor,
            xdg_shell: bound.xdg_shell,
            shm: bound.shm,
            seat_state: bound.seat_state,
            output_state: bound.output_state,
            activation: bound.activation,
            data_device_manager: bound.data_device_manager,
            cursor_shape_manager: bound.cursor_shape_manager,
            viewporter: bound.viewporter,
            fractional_scale_manager: bound.fractional_scale_manager,
            qh,
            loop_handle,
            events,
            sink: drag,
            host_scale: model::sanitize_host_scale(host.host_scale),
            display_size: Size::default(),
            surfaces: HashMap::new(),
            seats: Vec::new(),
            pending_titles: HashMap::new(),
            drop_enabled: HashMap::new(),
            last_focus_hint: None,
            focused_surface: None,
            pointer_focus: None,
            last_input_serial: None,
            cursor_command: CursorCommand::Reset,
            cursor_mode: CursorMode::Reset,
            cursor_surface: None,
            active_cursor: None,
            retired_cursors: Vec::new(),
            fallback_cursor: None,
            drag_in: None,
            drag_out: None,
            writes: Vec::new(),
            next_write_id: 1,
            next_read_id: 1,
            quit: false,
        };
        Ok((event_loop, state))
    })();
    let (mut event_loop, mut state) = match init {
        Ok(pair) => pair,
        Err(error) => {
            let _ = ready.send(Err(error));
            stop.store(true, Ordering::Relaxed);
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        state.shutdown();
        stop.store(true, Ordering::Relaxed);
        return;
    }
    while !state.quit {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match event_loop.dispatch(Some(Duration::from_millis(100)), &mut state) {
            Ok(()) => {}
            Err(_) => {
                state.compositor_lost();
                break;
            }
        }
        state.tick();
    }
    state.shutdown();
    stop.store(true, Ordering::Relaxed);
}

impl HostState {
    fn process_queue(&mut self, queue: &CommandQueue) {
        loop {
            if self.quit {
                return;
            }
            let next = {
                let mut pending = reims_core::sync::lock_unpoisoned(&queue.queue);
                loop {
                    let front_present =
                        matches!(pending.front(), Some(PresentCommand::Present { .. }));
                    let next_present =
                        matches!(pending.get(1), Some(PresentCommand::Present { .. }));
                    if front_present && next_present {
                        let has_clears = matches!(
                            pending.front(),
                            Some(PresentCommand::Present { plan, .. })
                                if plan.blits.iter().any(|blits| blits.clears)
                        );
                        if !has_clears {
                            pending.pop_front();
                            continue;
                        }
                    }
                    break pending.pop_front();
                }
            };
            let Some(command) = next else {
                if queue.closed.load(Ordering::Relaxed) {
                    self.quit = true;
                }
                return;
            };
            match command {
                PresentCommand::Shutdown => {
                    self.quit = true;
                    return;
                }
                other => self.handle_command(other),
            }
        }
    }

    fn handle_command(&mut self, command: PresentCommand) {
        match command {
            PresentCommand::Present { plan, frames } => self.apply_present(plan, frames),
            PresentCommand::SetCursor(command) => self.apply_cursor(command),
            PresentCommand::ShowSurface(surface) => self.show_surface(surface),
            PresentCommand::HideSurface(surface) => self.hide_surface(surface),
            PresentCommand::CloseSurface(surface) => self.close_surface(surface),
            PresentCommand::FocusSurface(surface) => self.focus_surface(surface),
            PresentCommand::RaiseSurface { surface, above } => {
                self.raise_surface(surface, above);
            }
            PresentCommand::SetDropTarget { surface, enabled } => {
                self.drop_enabled.insert(surface, enabled);
                if !enabled {
                    self.cancel_drag_in_for_surface(surface);
                }
            }
            PresentCommand::StartDragOut { request } => self.start_drag_out(request),
            PresentCommand::Reconfigure(host) => {
                self.host_scale = model::sanitize_host_scale(host.host_scale);
            }
            PresentCommand::SetDisplay(display) => {
                self.display_size = display;
            }
            PresentCommand::SetTitle { surface, title } => self.set_title(surface, title),
            PresentCommand::SetIcon { .. } => {
                // Wayland compositors resolve window icons from the .desktop
                // file matched by app_id; there is no per-surface icon request.
            }
            PresentCommand::Shutdown => self.quit = true,
        }
    }

    fn apply_present(&mut self, plan: PresentPlan, frames: reims_stream::blit::FrameSet) {
        let PresentPlan {
            placements,
            blits,
            cursor,
            focus_hint,
            ..
        } = plan;
        for pass in [false, true] {
            for placement in &placements {
                let owned = matches!(
                    placement.role,
                    reims_stream::layout::WindowRole::Sheet { .. }
                        | reims_stream::layout::WindowRole::Popup { .. }
                );
                if owned != pass {
                    continue;
                }
                let _ = self.ensure_placement(placement);
            }
        }
        for surface_blits in &blits {
            self.present_surface(surface_blits, &frames);
        }
        self.apply_cursor(cursor);
        if focus_hint != self.last_focus_hint {
            self.last_focus_hint = focus_hint;
            if let Some(surface) = focus_hint {
                self.focus_surface(surface);
            }
        }
    }

    fn set_title(&mut self, surface: SurfaceId, title: String) {
        if let Some(state) = self.surfaces.get_mut(&surface) {
            state.apply_title(&title, true);
        } else {
            self.pending_titles.insert(surface, title);
        }
    }

    fn tick(&mut self) {
        self.expire_drag_sessions();
    }

    pub(super) fn emit(&self, event: PresentEvent) {
        let _ = self.events.send(event);
    }

    fn compositor_lost(&mut self) {
        self.emit(PresentEvent::Fault(PresentFault::CompositorGone));
        self.quit = true;
    }

    fn shutdown(&mut self) {
        self.cleanup_drag_on_shutdown();
        self.cleanup_cursor();
        let ids: Vec<SurfaceId> = self.surfaces.keys().copied().collect();
        for surface in ids {
            self.destroy_surface(surface);
        }
        self.pending_titles.clear();
        self.drop_enabled.clear();
        self.seats.clear();
    }
}
