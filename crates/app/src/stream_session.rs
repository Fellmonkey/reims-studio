//! Stream session lifecycle for the Stream display profile.
//!
//! One active Stream session owns the VM's [`StreamEngineHandle`], its
//! [`QmpMuxHandle`] and the ephemeral `vms/<name>/runtime/` files. The module
//! also holds the pure effect mapping ([`apply_effect`]), the start-profile
//! decision helpers shared with the VM start path, and the stop/cleanup
//! helpers every lifecycle transition funnels through.
//!
//! The VM itself is started on a worker (`start_vm_stream`): it gates the
//! engine capability, prepares the runtime files, publishes the VNC endpoint
//! and runs `reims-ctl start --headless`. The engine attach
//! ([`attach_session`]) happens later on the UI thread, once the per-VM guest
//! bridge (the `/windows` feed) is up, and never starts QEMU itself.

use std::path::{Path, PathBuf};
use std::time::Duration;

use iced::Task;
use reims_core::prelude::{StreamView, StreamView as CoreView, VmConfig, effective_power_config};
use reims_guest_bridge::DragInRelay;
use reims_platform::MonitorInfo;
use reims_stream::keymap::{ModifierMap, ModifierTarget, SmartModifierConfig, SmartModifierMode};
use reims_stream::session_sm::{
    PauseReason, PowerConfig as StreamPowerConfig, SessionPhase, SessionStatus, StreamUiSnapshot,
    WakeReason,
};
use reims_stream::types::Rect;
use reims_stream::types::StreamView as EngineView;

use crate::CtlClient;
use crate::actions::ctl::qmp_socket_path;
use crate::bridge::windows::BridgeWindowsFeed;
use crate::stream_engine::engine::{
    BridgeWindowSource, HostGeometry, KeymapConfig as EngineKeymapConfig, RfbTarget, StreamEngine,
    StreamEngineConfig, StreamEngineHandle,
};
use crate::stream_engine::qmp_mux::{
    QmpMux, QmpMuxHandle, register_active_mux, unregister_active_mux,
};
use crate::stream_profile::{
    self, StreamRuntime, cleanup_stream_runtime, read_stream_endpoint, read_stream_password,
    write_session_view,
};
use crate::ui::theme::{Notice, Tone};

mod status;
pub(crate) use status::{EffectOutcome, StreamStatus, apply_effect, phase_name};

/// Maximum accepted `TypeText` payload posted to the local bridge
/// (`POST /input/type`), in bytes.
pub(crate) const MAX_TYPE_TEXT_BYTES: usize = 64 * 1024;

/// Stable refusal text when the installed engine cannot run the Stream
/// display profile (window-stream capability or headless start flags missing).
pub(crate) const STREAM_NO_CAPABILITY: &str = "stream-error-no-capability: the installed engine cannot run the Stream display profile (needs the window-stream capability and reims-ctl start --headless/--extra-args/--env)";

/// Converts the launcher contract's view into the stream crate's view.
#[must_use]
pub(crate) fn engine_view(view: CoreView) -> EngineView {
    match view {
        StreamView::AppWindows => EngineView::AppWindows,
        StreamView::MacMode => EngineView::MacMode,
    }
}

/// Converts the stream crate's view into the launcher contract's view
/// (used by the round-trip tests; the session keeps the contract view).
#[cfg(test)]
#[must_use]
pub(crate) fn core_view(view: EngineView) -> CoreView {
    match view {
        EngineView::AppWindows => StreamView::AppWindows,
        EngineView::MacMode => StreamView::MacMode,
    }
}

/// Parses the optional `stream start` / `stream view` argument.
///
/// # Errors
///
/// Returns a usage message when more than one value is given or the value
/// names no Stream view.
pub(crate) fn parse_view_arg(args: &[String]) -> Result<Option<CoreView>, String> {
    match args {
        [] => Ok(None),
        [one] => StreamView::from_name(one).map(Some).ok_or_else(|| {
            format!("unknown Stream view `{one}`: expected app_windows or mac_mode")
        }),
        _ => Err(String::from(
            "expected at most one Stream view: app_windows or mac_mode",
        )),
    }
}

/// The Stream view a start opens with: the saved preference's view, or
/// App windows when the preference is Window or absent.
#[must_use]
pub(crate) fn initial_view(config: &VmConfig) -> CoreView {
    stream_profile::initial_stream_view(config)
}

/// Whether the installed engine can run the Stream display profile.
///
/// # Errors
///
/// Returns [`STREAM_NO_CAPABILITY`] when the manifest capability or the
/// `reims-ctl start` headless flags are missing; there is no silent fallback
/// to the Window profile.
pub(crate) fn ensure_stream_supported(root: &Path, engine_id: &str) -> Result<(), String> {
    let client = CtlClient::at(root.to_path_buf(), engine_id);
    if client.window_stream_supported() {
        Ok(())
    } else {
        Err(String::from(STREAM_NO_CAPABILITY))
    }
}

/// Prepares the VM's Stream runtime and starts QEMU headless on a worker.
///
/// The endpoint is published before `reims-ctl start`; the engine retries
/// reading it and the session password is installed by the engine over QMP
/// `set_password` before the RFB connection is dialed. The per-start fragment
/// carries the configured headless resolution capped by
/// [`effective_headless_max_res`](reims_core::prelude::effective_headless_max_res).
/// A failed start removes the ephemeral runtime files again.
///
/// # Errors
///
/// Returns the capability refusal, the runtime preparation or endpoint
/// publication failure, or the `reims-ctl start` failure text.
pub(crate) fn start_vm_stream(
    client: &CtlClient,
    root: &Path,
    name: &str,
    config: &VmConfig,
    view: CoreView,
) -> Result<(), String> {
    if !client.window_stream_supported() {
        return Err(String::from(STREAM_NO_CAPABILITY));
    }
    let runtime = StreamRuntime::prepare(root, name, view)
        .map_err(|error| format!("cannot prepare the Stream runtime for {name}: {error}"))?;
    if let Err(error) = runtime.publish_endpoint(&runtime.endpoint()) {
        let _ = cleanup_stream_runtime(root, name);
        return Err(format!(
            "cannot publish the Stream VNC endpoint for {name}: {error}"
        ));
    }
    let fragment = match runtime.fragment(config) {
        Ok(fragment) => fragment,
        Err(error) => {
            let _ = cleanup_stream_runtime(root, name);
            return Err(format!("cannot build the Stream start fragment: {error}"));
        }
    };
    if let Err(error) = client.start_stream(name, &fragment) {
        let _ = cleanup_stream_runtime(root, name);
        return Err(error.to_string());
    }
    Ok(())
}

/// Maps the VM's effective power policy into the engine's millisecond policy.
///
/// Hibernation is disabled in Phase 1 (`hibernate_after_ms: None`): suspend
/// is not verified on Windows and not offered for Stream sessions.
#[must_use]
pub(crate) fn power_from_config(config: &VmConfig) -> StreamPowerConfig {
    let power = effective_power_config(config);
    StreamPowerConfig {
        idle_pause: power.idle_pause,
        idle_pause_delay_ms: u64::from(power.idle_pause_delay_secs).saturating_mul(1000),
        hibernate_after_ms: None,
        wake_on_input: power.wake_on_input,
    }
}

fn modifier_target(target: reims_core::prelude::ModTarget) -> ModifierTarget {
    use reims_core::prelude::ModTarget;
    match target {
        ModTarget::Ctrl => ModifierTarget::Ctrl,
        ModTarget::Alt => ModifierTarget::Alt,
        ModTarget::Meta => ModifierTarget::Meta,
        ModTarget::Shift => ModifierTarget::Shift,
        ModTarget::None => ModifierTarget::None,
    }
}

/// Maps the VM's modifier rows into the engine's keymap configuration.
///
/// The base map follows the saved modifier rows; the smart policy keeps the
/// engine default (Smart: host Ctrl becomes guest Cmd outside terminals).
#[must_use]
pub(crate) fn keymap_from_config(config: &VmConfig) -> EngineKeymapConfig {
    let keymap = &config.keymap;
    let base = ModifierMap {
        ctrl: modifier_target(keymap.ctrl),
        alt: modifier_target(keymap.alt),
        super_key: modifier_target(keymap.super_key),
        shift: modifier_target(keymap.shift),
    };
    let smart = SmartModifierConfig {
        mode: SmartModifierMode::Smart,
        ..SmartModifierConfig::default()
    };
    EngineKeymapConfig { base, smart }
}

/// Builds the engine host geometry from one enumerated monitor.
///
/// `work_area` is converted to the monitor's logical pixels by dividing the
/// reported physical work area (falling back to the full mode when no work
/// area was reported) by the effective scale, rounding to the nearest pixel;
/// `host_scale` is the monitor's scale factor (`scale_percent / 100`);
/// `compositor_managed` is `false` (Mirror policy hosts: Win32 and X11).
#[must_use]
pub(crate) fn host_geometry_from_monitor(monitor: &MonitorInfo) -> HostGeometry {
    let percent = monitor.scale_percent.clamp(25, 800);
    let divisor = u64::from(percent.max(1));
    let scale_number = u16::try_from(percent).unwrap_or(100);
    let scale = f32::from(scale_number) / 100.0;
    let width_phys = if monitor.work_width > 0 {
        monitor.work_width
    } else {
        monitor.width
    };
    let height_phys = if monitor.work_height > 0 {
        monitor.work_height
    } else {
        monitor.height
    };
    let logical = |physical: u32| -> i32 {
        let rounded = (u64::from(physical) * 100 + divisor / 2) / divisor;
        i32::try_from(rounded.max(1)).unwrap_or(i32::MAX)
    };
    let origin = |value: i32| -> i32 {
        let scaled = (i64::from(value) * 100) / i64::try_from(divisor).unwrap_or(1);
        i32::try_from(scaled).unwrap_or(0)
    };
    HostGeometry {
        work_area: Rect::new(
            origin(monitor.x),
            origin(monitor.y),
            logical(width_phys),
            logical(height_phys),
        ),
        host_scale: scale,
        compositor_managed: false,
    }
}

/// The primary monitor's host geometry, or a 1920x1080 at 1.0 fallback when
/// the host reports no monitors.
#[must_use]
pub(crate) fn host_geometry() -> HostGeometry {
    let monitors = reims_platform::enumerate_monitors();
    reims_platform::pick_target_monitor(&monitors, None).map_or_else(
        || HostGeometry {
            work_area: Rect::new(0, 0, 1920, 1080),
            host_scale: 1.0,
            compositor_managed: false,
        },
        |monitor| host_geometry_from_monitor(&monitor),
    )
}

/// One running Stream session owned by the launcher.
pub(crate) struct StreamSession {
    root: PathBuf,
    vm_name: String,
    runtime_dir: PathBuf,
    engine: StreamEngineHandle,
    mux: QmpMuxHandle,
    /// `true` once `shutdown_handles` ran (idempotent teardown).
    stopped: bool,
    status: StreamStatus,
    snapshot: Option<StreamUiSnapshot>,
}

impl StreamSession {
    /// Attaches a Stream engine to an already running Stream-profile VM.
    ///
    /// `feed` is the VM's in-process `/windows` feed; `relay` is the per-VM
    /// drag-in relay when one already exists (a fresh coordinator is started
    /// for a non-active VM whose bridge session carries none).
    ///
    /// # Errors
    ///
    /// Returns a clear reason when the runtime files are missing, the QMP mux
    /// or engine thread cannot start, or the drag relay cannot be created.
    /// Every failure path shuts down whatever it started and removes the
    /// ephemeral runtime files.
    pub(crate) fn start(
        root: &Path,
        vm_name: &str,
        config: &VmConfig,
        view: CoreView,
        feed: BridgeWindowsFeed,
        relay: Option<DragInRelay>,
        apps_jobs: Option<reims_guest_bridge::AppsJobService>,
    ) -> Result<Self, String> {
        let runtime_dir = crate::vm_paths::runtime_dir(root, vm_name);
        if read_stream_endpoint(&runtime_dir)
            .map_err(|error| format!("cannot read the Stream endpoint: {error}"))?
            .is_none()
        {
            return Err(format!(
                "the Stream endpoint for VM {vm_name} is missing; start the VM in the Stream profile"
            ));
        }
        if read_stream_password(&runtime_dir).is_none() {
            return Err(format!(
                "the Stream password for VM {vm_name} is missing; start the VM in the Stream profile"
            ));
        }
        let socket = qmp_socket_path(root, vm_name);
        let mux = match QmpMux::spawn(&socket) {
            Ok(mux) => mux,
            Err(error) => {
                let _ = cleanup_stream_runtime(root, vm_name);
                return Err(format!("cannot start the QMP multiplexer: {error}"));
            }
        };
        let relay = match relay {
            Some(relay) => relay,
            None => match crate::bridge::drag_in::start_drag_in_for(root, vm_name) {
                Ok(relay) => relay,
                Err(error) => {
                    mux.shutdown();
                    let _ = cleanup_stream_runtime(root, vm_name);
                    return Err(format!("cannot start the drag-in coordinator: {error}"));
                }
            },
        };
        let handler = {
            let relay = relay.clone();
            Box::new(move |event| relay.submit_host_event(event, None))
        };
        let mut engine_config = StreamEngineConfig::new(
            root,
            vm_name,
            engine_view(view),
            host_geometry(),
            RfbTarget::runtime_dir(runtime_dir.clone()),
        )
        .with_keymap(keymap_from_config(config))
        .with_drop_to_guest(config.drop_to_guest)
        .with_window_source(Box::new(BridgeWindowSource::from_feed(feed)))
        .with_drag_handler(handler)
        .with_power(power_from_config(config));
        if let Some(service) = apps_jobs {
            engine_config = engine_config
                .with_raise_handler(crate::bridge::apps::raise_window_handler(service));
        }
        let engine = match StreamEngine::spawn(engine_config, mux.clone()) {
            Ok(engine) => engine,
            Err(error) => {
                mux.shutdown();
                let _ = cleanup_stream_runtime(root, vm_name);
                return Err(format!("cannot start the Stream engine: {error}"));
            }
        };
        register_active_mux(&socket, mux.clone());
        let mut status = StreamStatus::stopped(vm_name, view);
        status.active = true;
        status.running = true;
        status.phase = SessionPhase::Starting;
        status.status = SessionStatus::Connecting;
        Ok(Self {
            root: root.to_path_buf(),
            vm_name: vm_name.to_owned(),
            runtime_dir,
            engine,
            mux,
            stopped: false,
            status,
            snapshot: None,
        })
    }

    /// VM folder name this session belongs to.
    #[must_use]
    pub(crate) fn vm_name(&self) -> &str {
        &self.vm_name
    }

    /// Current session status (with the VM's live running flag and the
    /// snapshot metrics refreshed without touching the optimistic phase/view).
    #[must_use]
    pub(crate) fn status(&self) -> StreamStatus {
        let mut status = self.status.clone();
        status.active = !self.engine.is_finished();
        status.running = crate::vm::vm_is_running_for(&self.root, &self.vm_name);
        if let Some(snapshot) = self.engine.snapshot() {
            overlay_metrics(&mut status, &snapshot);
        }
        status
    }

    /// Switches the view without restarting the VM, updating `session.view`.
    ///
    /// # Errors
    ///
    /// Returns a reason when `session.view` cannot be written or the engine
    /// handle is closed.
    pub(crate) fn set_view(&mut self, view: CoreView) -> Result<(), String> {
        write_session_view(&self.runtime_dir, view)
            .map_err(|error| format!("cannot write the Stream session view: {error}"))?;
        if !self.engine.set_view(engine_view(view)) {
            return Err(String::from("the Stream engine is not running"));
        }
        self.status.view = view;
        Ok(())
    }

    /// Pauses the guest with QMP `stop` (user pause).
    ///
    /// # Errors
    ///
    /// Returns a reason when the session is not live or the engine handle is
    /// closed.
    pub(crate) fn pause(&mut self) -> Result<(), String> {
        if self.status.phase != SessionPhase::Live {
            return Err(format!(
                "cannot pause: the Stream session is {} (pause needs a live session)",
                phase_name(self.status.phase)
            ));
        }
        if !self.engine.pause(PauseReason::User) {
            return Err(String::from("the Stream engine is not running"));
        }
        self.status.phase = SessionPhase::Paused {
            reason: PauseReason::User,
        };
        self.status.status = SessionStatus::Paused;
        Ok(())
    }

    /// Resumes a paused guest with QMP `cont` (user wake).
    ///
    /// # Errors
    ///
    /// Returns a reason when the session is not paused or the engine handle
    /// is closed.
    pub(crate) fn resume(&mut self) -> Result<(), String> {
        if !matches!(self.status.phase, SessionPhase::Paused { .. }) {
            return Err(format!(
                "cannot resume: the Stream session is {} (resume needs a paused session)",
                phase_name(self.status.phase)
            ));
        }
        if !self.engine.resume(WakeReason::Tray) {
            return Err(String::from("the Stream engine is not running"));
        }
        self.status.phase = SessionPhase::Waking;
        self.status.status = SessionStatus::Waking;
        Ok(())
    }

    /// Drains engine effects and refreshes the stored snapshot.
    ///
    /// Returns the effect outcomes and whether the engine thread has exited.
    fn refresh(&mut self) -> (Vec<EffectOutcome>, bool) {
        let mut outcomes = Vec::new();
        for effect in self.engine.drain_effects() {
            outcomes.extend(apply_effect(&mut self.status, &effect));
        }
        if let Some(snapshot) = self.engine.snapshot() {
            overlay_snapshot(&mut self.status, &snapshot);
            self.snapshot = Some(snapshot);
        }
        self.status.active = !self.engine.is_finished();
        self.status.running = crate::vm::vm_is_running_for(&self.root, &self.vm_name);
        (outcomes, self.engine.is_finished())
    }

    /// Stops the engine, joins the QMP mux and removes the runtime files.
    fn shutdown_handles(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.engine.shutdown();
        unregister_active_mux(&qmp_socket_path(&self.root, &self.vm_name));
        self.mux.shutdown();
        let _ = cleanup_stream_runtime(&self.root, &self.vm_name);
    }

    /// Clean shutdown: handles joined, runtime removed, status stopped.
    fn shutdown(mut self) -> StreamStatus {
        self.shutdown_handles();
        let mut last = self.status.clone();
        last.active = false;
        last.running = false;
        last.phase = SessionPhase::Stopped;
        last.status = SessionStatus::Stopped;
        last.error = None;
        last
    }
}

impl Drop for StreamSession {
    fn drop(&mut self) {
        // The explicit shutdown paths call `shutdown_handles` first; this is
        // the last-resort safety net (non-blocking engine shutdown plus mux
        // teardown).
        if !self.stopped {
            self.stopped = true;
            self.engine.request_shutdown();
            unregister_active_mux(&qmp_socket_path(&self.root, &self.vm_name));
            self.mux.shutdown();
        }
    }
}

fn overlay_metrics(status: &mut StreamStatus, snapshot: &StreamUiSnapshot) {
    status.width = snapshot.width;
    status.height = snapshot.height;
    status.fps = snapshot.fps;
    status.window_count = snapshot.windows.len();
    status.windows_stale = snapshot.windows_stale;
    if status.error.is_none()
        && let Some(failure) = &snapshot.failure
    {
        status.error = Some(failure.clone());
    }
    if status.notice.is_none()
        && let Some(notice) = &snapshot.notice
    {
        status.notice = Some(notice.clone());
    }
}

fn overlay_snapshot(status: &mut StreamStatus, snapshot: &StreamUiSnapshot) {
    overlay_metrics(status, snapshot);
}

/// Stream session state held on [`crate::Studio`].
#[derive(Default)]
pub(crate) struct StreamUiState {
    session: Option<StreamSession>,
    last: Option<StreamStatus>,
}

impl StreamUiState {
    /// Whether a Stream session is active in this process.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.session.is_some()
    }

    /// Whether the active session belongs to `vm`.
    #[must_use]
    pub(crate) fn is_active_for(&self, vm: &str) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.vm_name == vm)
    }

    /// VM name of the active session, if any.
    #[must_use]
    pub(crate) fn active_vm(&self) -> Option<&str> {
        self.session.as_ref().map(StreamSession::vm_name)
    }

    /// The latest status for `vm`: the live session when it matches, else the
    /// last recorded status for the same VM, else a stopped default.
    #[must_use]
    pub(crate) fn status_for(&self, root: &Path, vm: &str) -> StreamStatus {
        if let Some(session) = self.session.as_ref().filter(|s| s.vm_name == vm) {
            return session.status();
        }
        if let Some(last) = self.last.as_ref().filter(|status| status.vm == vm) {
            return last.clone();
        }
        let view = crate::vm::read_vm_config(root, vm)
            .map(|config| initial_view(&config))
            .unwrap_or(StreamView::AppWindows);
        let mut status = StreamStatus::stopped(vm, view);
        status.running = crate::vm::vm_is_running_for(root, vm);
        status
    }
}

/// Reports a Stream start/attach failure as the status error and a log line.
pub(crate) fn report_start_failure(studio: &mut crate::Studio, error: &str) {
    studio.status = Notice::key_error("act-stream-failed", error);
    studio.push_log(format!("stream: {error}"));
}

/// Stops the VM named by the active (or last) Stream session, if any, and
/// removes the ephemeral runtime files.
///
/// Idempotent: a second call for the same VM only repeats the runtime file
/// cleanup (a missing runtime folder is success).
pub(crate) fn shutdown_for(studio: &mut crate::Studio, vm: &str) {
    let matches = studio.stream.is_active_for(vm);
    if matches && let Some(session) = studio.stream.session.take() {
        let vm_name = session.vm_name().to_owned();
        let last = session.shutdown();
        studio.stream.last = Some(last);
        studio.push_log(format!("stream: {vm_name}: session stopped"));
    }
    if let Err(error) = cleanup_stream_runtime(&studio.portable_root, vm) {
        studio.push_log(format!("stream: {vm}: runtime cleanup failed: {error}"));
    }
}

/// Shuts down the active Stream session (if any) before the app exits; the
/// VM process itself stays alive (only the engine, mux and bridges stop).
pub(crate) fn shutdown(studio: &mut crate::Studio) {
    let vm = studio
        .stream
        .active_vm()
        .map(str::to_owned)
        .unwrap_or_else(|| studio.vm.name.clone());
    shutdown_for(studio, &vm);
}

/// [`shutdown_for`] for the dashboard's active VM.
pub(crate) fn shutdown_active(studio: &mut crate::Studio) {
    let vm = studio.vm.name.clone();
    shutdown_for(studio, &vm);
}

/// Shuts down a session attached to a VM that stopped unexpectedly.
fn close_session(studio: &mut crate::Studio, reason: &str, as_error: bool) {
    let Some(session) = studio.stream.session.take() else {
        return;
    };
    let mut last = session.shutdown();
    if as_error {
        last.status = SessionStatus::Failed;
        last.error = Some(reason.to_owned());
    }
    let vm = last.vm.clone();
    studio.stream.last = Some(last);
    studio.push_log(format!("stream: {vm}: {reason}"));
    if as_error {
        studio.status = Notice::key_error("act-stream-failed", reason);
    }
}

/// Attaches a Stream session for a stopped-or-freshly-started Stream VM.
///
/// Starts the VM's in-process guest bridge when it is not running yet (so the
/// engine gets a live `/windows` feed and drag relay), spawns the QMP mux and
/// the engine, and stores the session on `studio.stream`. On failure the
/// runtime files, mux and engine are cleaned up and no session is stored.
///
/// # Errors
///
/// Returns a reason when another VM already owns the Stream session slot,
/// the guest bridge feed is unavailable, or the session cannot start.
pub(crate) fn attach_session(
    studio: &mut crate::Studio,
    vm_name: &str,
    config: &VmConfig,
    view: CoreView,
) -> Result<Task<crate::Message>, String> {
    if let Some(session) = studio.stream.session.as_ref() {
        if session.vm_name == vm_name {
            return Ok(Task::none());
        }
        return Err(format!(
            "another Stream session is active (VM {}); stop it before starting one for {vm_name}",
            session.vm_name
        ));
    }
    let active = vm_name == studio.vm.name;
    let mut tasks = Vec::new();
    let mut started_bridge = false;
    if crate::bridge::sessions::windows_feed(studio, vm_name).is_none() {
        tasks.push(crate::bridge::sessions::start_for_vm(
            studio, vm_name, active,
        ));
        started_bridge = true;
    }
    let feed = match crate::bridge::sessions::windows_feed(studio, vm_name) {
        Some(feed) => feed,
        None => {
            return Err(format!(
                "the guest bridge for VM {vm_name} did not start; cannot feed guest windows to the Stream engine"
            ));
        }
    };
    let relay = crate::bridge::sessions::drag_in_relay(studio, vm_name);
    let apps_jobs = crate::bridge::sessions::apps_jobs(studio, vm_name);
    let root = studio.portable_root.clone();
    match StreamSession::start(&root, vm_name, config, view, feed, relay, apps_jobs) {
        Ok(session) => {
            studio.stream.session = Some(session);
            if let Some(session) = studio.stream.session.as_ref() {
                studio.stream.last = Some(session.status());
            }
            studio.push_log(format!(
                "stream: {vm_name}: session started (view {})",
                view.as_str()
            ));
            Ok(Task::batch(tasks))
        }
        Err(error) => {
            if started_bridge {
                crate::bridge::sessions::stop_for_vm(studio, vm_name);
            }
            Err(error)
        }
    }
}

/// Reports a failed attach and stops the Stream VM we just launched (it has
/// no visible surface without its engine). Returns the stop task.
pub(crate) fn fail_stream_start(
    studio: &mut crate::Studio,
    vm_name: &str,
    error: &str,
) -> Task<crate::Message> {
    report_start_failure(studio, error);
    if vm_name == studio.vm.name {
        studio.vm.mark_stopped();
        studio.reset_vm_run_state();
        crate::vm::clear_runtime_record(&studio.portable_root, vm_name);
    }
    let engine_id = crate::vm::adoption_engine_id(
        &studio.portable_root,
        vm_name,
        studio.installed_engine_id.as_deref(),
    )
    .unwrap_or_default();
    stop_vm_task(studio.portable_root.clone(), engine_id, vm_name.to_owned())
}

/// Switches the view of the active session for `vm` and returns its status.
///
/// # Errors
///
/// Returns a reason when `vm` has no active session or the switch fails.
pub(crate) fn set_view(
    studio: &mut crate::Studio,
    vm: &str,
    view: CoreView,
) -> Result<StreamStatus, String> {
    let root = studio.portable_root.clone();
    let session = studio
        .stream
        .session
        .as_mut()
        .filter(|session| session.vm_name == vm)
        .ok_or_else(|| format!("no active Stream session for VM {vm}"))?;
    session.set_view(view)?;
    Ok(studio.stream.status_for(&root, vm))
}

/// Pauses the active session for `vm` with QMP `stop`.
///
/// # Errors
///
/// Returns a reason when `vm` has no active session or it is not live.
pub(crate) fn pause(studio: &mut crate::Studio, vm: &str) -> Result<StreamStatus, String> {
    let root = studio.portable_root.clone();
    let session = studio
        .stream
        .session
        .as_mut()
        .filter(|session| session.vm_name == vm)
        .ok_or_else(|| format!("no active Stream session for VM {vm}"))?;
    session.pause()?;
    Ok(studio.stream.status_for(&root, vm))
}

/// Resumes the active session for `vm` with QMP `cont`.
///
/// # Errors
///
/// Returns a reason when `vm` has no active session or it is not paused.
pub(crate) fn resume(studio: &mut crate::Studio, vm: &str) -> Result<StreamStatus, String> {
    let root = studio.portable_root.clone();
    let session = studio
        .stream
        .session
        .as_mut()
        .filter(|session| session.vm_name == vm)
        .ok_or_else(|| format!("no active Stream session for VM {vm}"))?;
    session.resume()?;
    Ok(studio.stream.status_for(&root, vm))
}

/// The Stream status for `vm` (live session, last status, or a disk-derived
/// stopped/running instance when no session lives in this process).
#[must_use]
pub(crate) fn status_for(studio: &crate::Studio, vm: &str) -> StreamStatus {
    studio.stream.status_for(&studio.portable_root, vm)
}

/// Stream status derived from the runtime folder and the VM pidfile, for a
/// `stream status` call without a running GUI instance.
#[must_use]
pub(crate) fn disk_status(root: &Path, vm: &str) -> StreamStatus {
    let runtime_dir = crate::vm_paths::runtime_dir(root, vm);
    let view = stream_profile::read_session_view(&runtime_dir)
        .or_else(|| {
            crate::vm::read_vm_config(root, vm)
                .ok()
                .map(|config| initial_view(&config))
        })
        .unwrap_or(StreamView::AppWindows);
    let mut status = StreamStatus::stopped(vm, view);
    status.running = crate::vm::vm_is_running_for(root, vm);
    status
}

/// Result of a `stream start` prepare on a worker or of a GUI start: the
/// session attach runs on the reducer.
pub(crate) fn complete_pipe_start(
    studio: &mut crate::Studio,
    vm: &str,
    data: &serde_json::Value,
) -> Result<Task<crate::Message>, String> {
    let view = data
        .get("view")
        .and_then(serde_json::Value::as_str)
        .and_then(StreamView::from_name)
        .unwrap_or(StreamView::AppWindows);
    let config = crate::vm::read_vm_config(&studio.portable_root, vm)
        .map_err(|error| format!("cannot read the VM config: {error}"))?;
    let bridge_task = attach_session(studio, vm, &config, view)?;
    if vm == studio.vm.name {
        studio.vm_config = Some(config);
        studio.vm.launched = true;
        studio.vm.started_at = Some(std::time::Instant::now());
        studio.vm.liveness_misses = 0;
        studio.vm.launch_error = None;
        studio.suspend.info = None;
        studio.vm.clear_guest_window_state();
    }
    Ok(bridge_task)
}

/// Drains Stream engine effects and refreshes the session status every tick.
///
/// Returns the tasks spawned for follow-up outcomes (`TypeText` posts and
/// `StopEngineRequested` VM stops); never blocks on the engine.
pub(crate) fn tick(studio: &mut crate::Studio) -> Task<crate::Message> {
    let (outcomes, engine_exited, vm_stopped, root, vm) = {
        let Some(session) = studio.stream.session.as_mut() else {
            return Task::none();
        };
        let (outcomes, engine_exited) = session.refresh();
        let vm_stopped = !crate::vm::vm_is_running_for(&session.root, &session.vm_name);
        (
            outcomes,
            engine_exited,
            vm_stopped,
            session.root.clone(),
            session.vm_name.clone(),
        )
    };
    let mut tasks = Vec::new();
    for outcome in outcomes {
        match outcome {
            EffectOutcome::Log(line) => studio.push_log(line),
            EffectOutcome::Failed(message) => {
                studio.status = Notice::key_error("act-stream-failed", &message);
                studio.push_log(format!("stream: {vm}: {message}"));
            }
            EffectOutcome::WaitingLogin => {
                studio.status = Notice::key(Tone::Warning, "act-stream-waiting-login");
                studio.push_log(format!(
                    "stream: {vm}: waiting for macOS login (no Aqua session yet); switch to Mac mode and sign in"
                ));
            }
            EffectOutcome::StopVm => {
                let engine_id = crate::vm::adoption_engine_id(
                    &root,
                    &vm,
                    studio.installed_engine_id.as_deref(),
                )
                .unwrap_or_default();
                studio.push_log(format!(
                    "stream: {vm}: stop requested by the stream session"
                ));
                tasks.push(stop_vm_task(root.clone(), engine_id, vm.clone()));
            }
            EffectOutcome::PostText(text) => {
                tasks.push(post_text_task(root.clone(), vm.clone(), text));
            }
        }
    }
    if let Some(session) = studio.stream.session.as_ref() {
        studio.stream.last = Some(session.status());
    }
    if engine_exited {
        close_session(studio, "stream engine stopped unexpectedly", !vm_stopped);
    } else if vm_stopped {
        close_session(studio, "the VM stopped; session closed", false);
    }
    Task::batch(tasks)
}

/// Logs the outcome of a background Stream task (typing post or stop).
pub(crate) fn on_task_done(
    studio: &mut crate::Studio,
    action: &str,
    vm: &str,
    result: Result<(), String>,
) {
    match result {
        Ok(()) => {
            if action.starts_with("stop") {
                studio.push_log(format!("stream: {vm}: {action} finished"));
            }
        }
        Err(error) => studio.push_log(format!("stream: {vm}: {action} failed: {error}")),
    }
}

/// Builds the background VM stop task used for Stream failures and
/// `StopEngineRequested`.
fn stop_vm_task(root: PathBuf, engine_id: String, vm: String) -> Task<crate::Message> {
    let task_vm = vm.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                CtlClient::at(root, engine_id).stop_force(&vm)
            })
            .await
            {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(format!("stop task failed: {error}")),
            }
        },
        move |result| crate::Message::StreamTaskDone {
            action: "stop stream VM",
            vm: task_vm.clone(),
            result,
        },
    )
}

/// Builds the background `POST /input/type` task for Unicode text.
fn post_text_task(root: PathBuf, vm: String, text: String) -> Task<crate::Message> {
    let task_vm = vm.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || post_input_type(&root, &vm, &text))
                .await
                .unwrap_or_else(|error| Err(format!("type task failed: {error}")))
        },
        move |result| crate::Message::StreamTaskDone {
            action: "type text",
            vm: task_vm.clone(),
            result,
        },
    )
}

fn post_input_type(root: &Path, vm: &str, text: &str) -> Result<(), String> {
    let port = crate::bridge_port_for(root, vm);
    let token_path = root.join("vms").join(vm).join("bridge.token");
    let token = std::fs::read_to_string(&token_path)
        .map_err(|error| format!("cannot read the bridge token ({error})"))?;
    let agent = crate::http::loopback_agent(Duration::from_secs(3));
    agent
        .post(&format!("http://127.0.0.1:{port}/input/type"))
        .header("Authorization", format!("Bearer {}", token.trim()))
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| format!("guest bridge /input/type failed: {error}"))
}

#[cfg(test)]
mod tests;
