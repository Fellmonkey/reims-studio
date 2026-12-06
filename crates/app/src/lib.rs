//! Reims Studio launcher GUI on iced 0.14.
//!
//! First launch is a sequential setup flow: welcome, host checks, engine,
//! macOS version, VM settings, installation and a final summary. After setup
//! the app opens a compact dashboard; advanced controls live in Settings.
//!
//! The binary is a thin wrapper around [`run`]; the launcher itself lives here
//! so its pure UI pieces can be exercised as a library.

// SAFETY scope: one environment variable is set on the main thread before any
// window or runtime thread exists; see `run`.
#![allow(unsafe_code, reason = "select the iced backend before window init")]

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use iced::{Size, Subscription, Task, Theme};

use crate::ui::load::{Job, Load};
use crate::ui::toast::Store;
use reims_core::prelude::{
    Channel, EngineManifest, EngineRelease, HostOs, LogBuffer, Settings as StudioSettings,
    Validate, VmConfig, load_json, load_toml, size,
};
use reims_engine_mgr::{DEFAULT_VM, Tool, engine_dir, tool};
use reims_platform::{
    AudioInput, Finding, GpuInput, HostInput, HostMetrics, Level, LinuxInput, PreflightDoctor,
    PreflightInput, PreflightReport, VulkanInput, WhpxState, available_memory_mib,
};
use shadcn_iced::prelude::{ApplicationExt, Mode};
use shadcn_iced::theme::{Accent, BaseColor, Radius};

use ui::theme::{Notice, Tone};

const TICKS_TO_CLEAR_SENTINEL: u64 = 12;
const LOG_LINES: usize = 72;
const DEFAULT_RAM_MIB: u64 = 8192;

mod actions;
mod catalog;
mod cli;
mod cli_cmd;
mod console;
mod constants;
mod disk;
mod error;
mod fsutil;
mod gpu_probe;
mod host_facts;
mod host_setup;
mod http;
mod output;
mod pipe_server;
mod screen;
mod snapshot;
mod suspend;
mod tray;
mod ui;
mod update_check;

pub use crate::ui::toast::{Kind, Toast};

use crate::actions::ctl::set_portable_env;
use crate::actions::{CtlClient, CtlReplyKind, update};
use crate::error::{AppError, AppResult};
use crate::ui::help::HelpEntry;

/// Starts the launcher with the command line it was given.
///
/// `--check` and `--e2e` run the headless engine checks; `--help` prints the
/// usage; no arguments open the GUI. The Windows binary is a thin wrapper
/// around this entry point.
///
/// # Errors
///
/// Returns the iced error when the event loop cannot start. Headless failures
/// exit the process directly so scripts can rely on the exit code.
///
/// # Panics
///
/// Panics only if iced itself panics while creating the window.
pub fn run() -> iced::Result {
    let mut arguments = std::env::args().skip(1);
    match arguments.next().as_deref() {
        Some("--check") => {
            console::attach_for_cli();
            return headless("--check", cli::Mode::Check);
        }
        Some("--e2e") => {
            console::attach_for_cli();
            return headless("--e2e", cli::Mode::Install);
        }
        Some("--cli") => {
            console::attach_for_cli();
            let rest: Vec<String> = arguments.collect();
            std::process::exit(cli_cmd::run_cli(&rest));
        }
        Some("--help") | Some("-h") => {
            console::attach_for_cli();
            println!("Usage: reims-studio [--cli <command> | --check | --e2e | --help]");
            println!("  --cli    headless commands: doctor, runtime, vm, installer,");
            println!("           snapshot, compact, shot, qmp, update (--cli help)");
            println!("  --check  verify that a built engine is visible to the launcher");
            println!("  --e2e    also verify the engine archive SHA256");
            return Ok(());
        }
        Some(other) => {
            console::attach_for_cli();
            eprintln!("Unknown option: {other}");
            eprintln!("Usage: reims-studio [--cli <command> | --check | --e2e | --help]");
            std::process::exit(2);
        }
        None => {
            // Single-instance handoff: a second GUI launch just asks the
            // running instance to come forward instead of opening twice.
            if pipe_server::try_focus_existing(&portable_root()) {
                return Ok(());
            }
        }
    }
    launch_gui()
}

fn headless(mode: &str, check: cli::Mode) -> iced::Result {
    match cli::check(&portable_root(), check) {
        Ok(report) => {
            println!("{report}");
            println!("{mode}: OK");
            Ok(())
        }
        Err(error) => {
            eprintln!("{mode}: FAIL: {error}");
            std::process::exit(1);
        }
    }
}

fn portable_root() -> PathBuf {
    std::env::var_os(constants::PORTABLE_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn launch_gui() -> iced::Result {
    // SAFETY: this runs once on the main thread before iced creates any window
    // or executor thread, so no concurrent reader can observe the change.
    // GPU rendering (wgpu) keeps scrolling at the display refresh rate; the
    // software tiny-skia backend stays compiled in as the automatic
    // fallback when no GPU adapter initializes.
    unsafe { std::env::set_var("ICED_BACKEND", "wgpu") };
    iced::application(boot, update, ui::view)
        .title(|_: &Studio| String::from("Reims Studio"))
        .theme(|state: &Studio| state.ui_theme.clone())
        .window(window_settings())
        .subscription(subscription)
        .shadcn_iced()
        .run()
}

fn window_settings() -> iced::window::Settings {
    let mut settings = iced::window::Settings {
        size: Size::new(1120.0, 760.0),
        // Close requests are delivered to the subscription instead of
        // exiting here, so `Message::WindowCloseRequested` can minimize
        // to the tray when the preference is on (and exit for real when
        // it is off). True window hiding is not offered by iced 0.14;
        // minimizing to the taskbar/tray is the shipped behaviour.
        exit_on_close_request: false,
        ..iced::window::Settings::default()
    };
    if let Ok(icon) = app_icon() {
        settings.icon = Some(icon);
    }
    settings
}

/// The brand icon for the window, decoded from the embedded PNG.
///
/// The icon is applied at runtime instead of link-time resources, so the same
/// binary carries it on every platform without touching `rc.exe`. 256 pixels is
/// the ceiling worth embedding: Windows scales it down for the title bar and
/// the taskbar, and a bigger source only costs memory once decoded.
fn app_icon() -> Result<iced::window::Icon, String> {
    const ICON_PNG: &[u8] = include_bytes!("../assets/reims-studio.png");
    iced::window::icon::from_file_data(ICON_PNG, None).map_err(|error| format!("{error:?}"))
}

/// Top-level screen, owned by the UI shell so rendering and navigation agree.
pub(crate) use crate::ui::shell::{Page, Stage};

/// One step of the setup flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupStep {
    /// Explain what will happen.
    Welcome,
    /// Host and bundle checks.
    Doctor,
    /// Pick a published engine build.
    Engine,
    /// macOS version, installer source and VM sizing.
    Configure,
    /// Installation status and launch.
    Install,
}

impl SetupStep {
    /// All steps in order.
    const ALL: [Self; 5] = [
        Self::Welcome,
        Self::Doctor,
        Self::Engine,
        Self::Configure,
        Self::Install,
    ];
    /// Short titles shown above the progress bar.
    const TITLES: [&'static str; 5] = [
        "Welcome",
        "Check this PC",
        "Choose an engine",
        "Configure guest",
        "Install macOS",
    ];

    fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::Doctor => 1,
            Self::Engine => 2,
            Self::Configure => 3,
            Self::Install => 4,
        }
    }

    fn previous(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Doctor => Some(Self::Welcome),
            Self::Engine => Some(Self::Doctor),
            Self::Configure => Some(Self::Engine),
            Self::Install => Some(Self::Configure),
        }
    }

    /// The following step in the fixed wizard order.
    ///
    /// Whether the user may actually advance is decided by
    /// [`can_continue`] and by the work each step still needs.
    fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Doctor),
            Self::Doctor => Some(Self::Engine),
            Self::Engine => Some(Self::Configure),
            Self::Configure => Some(Self::Install),
            Self::Install => None,
        }
    }
}

/// Where the current catalog came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogState {
    /// Not loaded yet.
    Empty,
    /// Loaded from the portable folder.
    Cached,
    /// Downloaded from the GitHub release.
    Remote,
}

/// Actions whose completion time is shown in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionKind {
    /// Host checks.
    Doctor,
    /// Engine catalog refresh.
    Catalog,
    /// Engine download, verification and unpack.
    Install,
    /// VM creation.
    Vm,
    /// Emulator launch.
    Launch,
}

impl ActionKind {
    /// Label used in the completion badge.
    const fn label(self) -> &'static str {
        match self {
            Self::Doctor => "Host checks",
            Self::Catalog => "Catalog refresh",
            Self::Install => "Engine install",
            Self::Vm => "VM creation",
            Self::Launch => "VM launch",
        }
    }
}

/// Inputs needed to create a VM on a background task.
#[derive(Debug, Clone)]
struct VmCreateJob {
    root: PathBuf,
    name: String,
    ram: String,
    vcpus: String,
    resolution: String,
    token: String,
    bridge_port: String,
    engine_id: String,
}

/// Everything the background Doctor run learned about this host.
#[derive(Debug, Clone)]
struct Diagnosis {
    report: PreflightReport,
    gpus: Vec<gpu_probe::Gpu>,
    auto_gpu: Option<gpu_probe::GpuChoice>,
    gpu_probe_ok: bool,
    fixes: Vec<host_setup::HostFix>,
    whpx_pending_reboot: bool,
    available_memory_mib: u64,
    logical_cpus: usize,
    physical_cpus: usize,
    screen_resolution: Option<(u32, u32)>,
}

/// Where the macOS installer image comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallerKind {
    /// Apple's recovery image, which downloads the newest macOS (~1 GB).
    Online,
    /// An exact release, fully offline (13-20 GB).
    Offline,
    /// An image the user already has.
    Custom,
}

/// Progress of the automatic macOS installer preparation.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InstallerState {
    /// No installer has been requested.
    Idle,
    /// `reims-util` is downloading Apple's recovery image.
    Downloading(String),
    /// `installer.img` is attached to the VM.
    Ready,
    /// The download or DMG conversion failed.
    Failed(String),
}

impl InstallerState {
    const fn ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// The first-run wizard may only finish when the VM really boots.
fn setup_succeeded(studio: &Studio) -> bool {
    studio.installer.ready() && studio.vm_launched && studio.vm_launch_error.is_none()
}

/// Whether a finished action should be reported as succeeded or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionResult {
    /// The action completed and its result toast is informational.
    Succeeded,
    /// The action failed and its result toast carries the failure.
    Failed,
}

impl ActionResult {
    fn of<T, E>(result: &Result<T, E>) -> Self {
        if result.is_ok() {
            Self::Succeeded
        } else {
            Self::Failed
        }
    }
}

/// Last completed action and how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ActionFeedback {
    /// Which action completed.
    kind: ActionKind,
    /// Wall-clock duration in milliseconds.
    elapsed_ms: u128,
    /// Whether the action succeeded.
    ok: bool,
}

/// Application state.
struct Studio {
    portable_root: PathBuf,
    sentinel: PathBuf,
    ticks: u64,
    /// When this launcher session booted; gates time-based periodic work
    /// whose cadence must not depend on the (adaptive) tick rate.
    booted_at: std::time::Instant,
    channel: Channel,
    bridge_token: String,
    stage: Stage,
    engines: Vec<EngineRelease>,
    selected_engine: Option<usize>,
    catalog_state: CatalogState,
    preflight: Option<PreflightReport>,
    warning_signature: Option<String>,
    pending_action: Option<Job<()>>,
    last_action: Option<ActionFeedback>,
    macos_version: String,
    vm_name: String,
    ram: String,
    vcpus: String,
    resolution: String,
    bridge_port: String,
    qmp_port: String,
    post_install_applied: bool,
    /// The VM exists; the user still has to perform the Recovery steps.
    vm_created: bool,
    /// At most one blocking overlay, so its precedence is never implicit.
    modal: Option<Modal>,
    vm_launched: bool,
    vm_launch_error: Option<String>,
    /// Last QMP status reply for the running VM.
    vm_status: Option<String>,
    /// Wall-clock time of the last successful VM start, for the uptime label.
    vm_started_at: Option<std::time::Instant>,
    /// Consecutive liveness checks that found no QEMU process. A single missed
    /// probe must never flip the badge while the guest is actually running.
    vm_liveness_misses: u8,
    /// Test seam: forces the liveness probe without spawning a real guest.
    #[cfg(test)]
    vm_liveness_override: Option<bool>,
    /// Internal disk snapshots of the stopped VM, newest first once loaded.
    snapshots: Load<snapshot::SnapshotList>,
    /// Optional user-chosen name for the next snapshot.
    snapshot_name: String,
    /// Restore/delete awaiting confirmation in the dashboard dialog.
    snapshot_confirm: Option<SnapshotConfirm>,
    /// Starting would boot the attached installer over an installed system;
    /// the dashboard dialog is waiting for the user's choice.
    start_confirm_installer: bool,
    /// A create/restore/delete operation is running.
    snapshot_busy: bool,
    /// Sealed live state of a suspended VM, when one waits to be resumed.
    suspended: Option<suspend::SuspendInfo>,
    /// A suspend or resume migration is running.
    suspend_busy: bool,
    /// Migration progress in permille, polled into the busy toast by ticks.
    suspend_progress: Arc<AtomicU64>,
    /// Whether the selected engine advertises live migration (`vm-suspend`).
    suspend_supported: bool,
    /// A disk compaction is running.
    compacting: bool,
    /// Compaction progress in permille, polled into the busy toast by ticks.
    compact_progress: Arc<AtomicU64>,
    /// Last QMP screen dump, kept while stopped so the preview stays useful.
    preview: Option<screen::Frame>,
    /// Whether a screen capture is already running.
    screen_busy: bool,
    /// Why the last screen capture failed, shown as a quiet hint.
    screen_error: Option<String>,
    /// State of the automatic macOS installer download and conversion.
    installer: InstallerState,
    installer_kind: InstallerKind,
    installer_source: String,
    installer_done: Arc<AtomicU64>,
    installer_total: Arc<AtomicU64>,
    installer_progress: u64,
    installer_total_value: u64,
    /// Sender that stops the in-process guest bridge with the VM.
    bridge_stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Whether the bridge answered its last loopback health probe.
    bridge_healthy: bool,
    /// One health probe at a time.
    bridge_health_pending: bool,
    /// Last host clipboard text pushed to the bridge.
    clipboard_local: String,
    /// Last bridge clipboard text pulled to the host.
    clipboard_remote: String,
    /// One clipboard read at a time; prevents a read/write feedback loop.
    clipboard_pending: bool,
    /// A fix that succeeded needs a restart; the user must confirm it.
    restart_pending: bool,
    /// Second click on Restart PC, so a restart is never a single accident.
    restart_confirm: bool,
    /// Vulkan GPU handed to the guest, as `VID:DID`, or empty.
    gpu_select: String,
    /// GPUs found by the bundled `reims-ctl __vulkan-probe`.
    gpus: Vec<gpu_probe::Gpu>,
    /// Best GPU picked automatically, unless the user overrides it.
    auto_gpu: Option<gpu_probe::GpuChoice>,
    /// Whether the ICD probe actually answered.
    gpu_probe_ok: bool,
    /// Host fixes probed once by Doctor, never during rendering.
    host_fixes: Vec<host_setup::HostFix>,
    whpx_pending_reboot: bool,
    /// An elevated fix is running off the UI thread.
    fix_busy: bool,
    /// Whether "Fix all" is applying the queue of quick fixes; cleared when the
    /// queue is empty or a restart-required fix stops it.
    fix_all_pending: bool,
    installed_engine_id: Option<String>,
    installing: bool,
    install_failed: bool,
    install_cancel: Arc<AtomicBool>,
    install_counter: Arc<AtomicU64>,
    install_progress: u64,
    install_total: u64,
    status: Notice,
    toasts: Store,
    logs: LogBuffer,
    log_page: usize,
    paused: bool,
    /// Host memory available to VMs, measured by the last Doctor run.
    host_available_mib: Option<u64>,
    /// Logical processors (threads), from the last Doctor run.
    cpu_logical: usize,
    /// Physical CPU cores, from the last Doctor run.
    cpu_physical: usize,
    /// Native desktop resolution, when the last Doctor run could read it.
    screen_native: Option<(u32, u32)>,
    /// Periodic host sample behind the dashboard resource meters.
    host_metrics: Option<HostMetrics>,
    /// Whether a host sample is already running.
    metrics_busy: bool,
    /// Live sample of the VM's QEMU process (real usage while running).
    vm_metrics: Option<reims_platform::VmMetrics>,
    /// Whether a VM process sample is already running.
    vm_procs_busy: bool,
    /// Time of the last completed Doctor run, for the Settings card.
    doctor_ran_at: Option<std::time::Instant>,
    /// Whether the background host check is running right now.
    doctor_busy: bool,
    /// The launcher log starts collapsed: guest tools own the home screen.
    show_logs: bool,
    /// Cached `vm.toml` so rendering never touches the disk.
    vm_config: Option<VmConfig>,
    /// Appearance chosen in Settings and persisted in `ui_settings.toml`.
    mode: Mode,
    /// Current shadcn theme, cloned into iced's theme closure.
    ui_theme: Theme,
    /// Base color preset chosen in Settings.
    ui_base: BaseColor,
    /// Accent preset chosen in Settings; `None` follows the base color.
    ui_accent: Option<Accent>,
    /// Corner radius preset chosen in Settings.
    ui_radius: Radius,
    /// Whether the theme follows the OS appearance (no stored choice yet).
    ui_follow_system: bool,
    /// GitHub-release autoupdate state shown by the floating update card.
    update_state: update_check::UpdateState,
    /// Whether the floating update card is expanded (versus the pill).
    update_card_open: bool,
    /// Version the user dismissed; suppressed until a newer one is checked.
    update_dismissed_version: Option<String>,
    /// Candidate kept for Retry after a failed download, whose state variant
    /// carries only the failure message.
    update_candidate: Option<update_check::UpdateCandidate>,
    /// When the last update check started, gating the 15-minute re-check.
    update_last_check: Option<std::time::Instant>,
    /// Whether a release check is already in flight.
    update_check_pending: bool,
    /// Kill-switch from `ui_settings.toml`: check for updates automatically.
    update_autoupdate: bool,
    /// Minimize to the tray instead of quitting when the window closes,
    /// from `ui_settings.toml`.
    tray_minimize: bool,
    /// Signature of the tray menu model last pushed to the platform tray,
    /// so the tick handler rebuilds the menu only when it changes.
    tray_menu_signature: String,
    /// Whether the platform tray icon was created at boot.
    tray_available: bool,
    /// Set by the pipe server thread when a `--cli focus` (or a second GUI
    /// launch) asks this instance to come forward; consumed on tick.
    pipe_focus: Arc<AtomicBool>,
    /// Update download progress in bytes, shared with the download task.
    update_downloaded: Arc<AtomicU64>,
    /// Expected update size in bytes (0 when the release did not say).
    update_total: Arc<AtomicU64>,
    /// Smoothed update download speed in bytes per second.
    update_speed: Arc<AtomicU64>,
    /// Set to stop the update download at the next chunk.
    update_cancel: Arc<AtomicBool>,
}

/// The single blocking overlay the launcher can show.
///
/// One slot makes precedence explicit instead of a combination of flags.
#[derive(Debug, Clone, Copy)]
enum Modal {
    /// A Doctor finding's "How to fix this" explanation.
    FixHelp {
        /// Entry being rendered.
        help: &'static HelpEntry,
    },
}

/// A snapshot operation waiting for confirmation in the dashboard dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SnapshotConfirm {
    /// Roll the disk back to this snapshot.
    Restore(String),
    /// Delete this snapshot.
    Delete(String),
}

/// One editable field of the settings form.
///
/// Every text widget reports `Message::Edit(field, value)`, so validation and
/// persistence never need to know which widget produced the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    /// Target macOS version.
    MacVersion,
    /// VM name.
    VmName,
    /// Guest RAM in MiB.
    Ram,
    /// vCPU count.
    Vcpus,
    /// Guest resolution as `WIDTHxHEIGHT`.
    Resolution,
    /// Guest bridge port.
    BridgePort,
    /// Local QMP port.
    QmpPort,
    /// Vulkan GPU selection passed to QEMU.
    GpuSelect,
    /// Path of a user-supplied installer image.
    InstallerSource,
    /// Optional name for the next disk snapshot.
    SnapshotName,
}

/// Applies one form edit to the field it belongs to.
///
/// This is the single mapping point for [`Message::Edit`]: widgets send a
/// [`Field`] and a string, nothing else.
fn apply_edit(studio: &mut Studio, field: Field, value: String) {
    match field {
        Field::MacVersion => studio.macos_version = value,
        Field::VmName => studio.vm_name = value,
        Field::Ram => studio.ram = value,
        Field::Vcpus => studio.vcpus = value,
        Field::Resolution => studio.resolution = value,
        Field::BridgePort => studio.bridge_port = value,
        Field::QmpPort => studio.qmp_port = value,
        Field::GpuSelect => studio.gpu_select = value,
        Field::InstallerSource => studio.installer_source = value,
        Field::SnapshotName => studio.snapshot_name = value,
    }
}
/// Messages produced by widgets and subscriptions.
#[derive(Debug, Clone)]
enum Message {
    /// Periodic timer tick.
    Tick,
    /// Redraw driver for the toast spinner (no app state changes).
    AnimationTick,
    /// Dismiss a toast by id.
    DismissToast(u64),
    /// Change the visible screen.
    Stage(Stage),
    /// Switch between dark and light appearance.
    SetTheme(Mode),
    /// Follow the OS light/dark appearance.
    SetThemeSystem,
    /// Switch the base color preset.
    SetUiBase(BaseColor),
    /// Cycle to the next accent preset (wrapping through none).
    CycleUiAccent,
    /// Switch the corner radius preset.
    SetUiRadius(Radius),
    /// Advance in the setup flow.
    SetupNext,
    /// Go back one setup step.
    SetupBack,
    /// Finish setup and open the dashboard.
    FinishSetup,
    /// Reopen the setup flow.
    RerunSetup,
    /// Run host checks.
    RunDoctor,
    /// Result of the periodic host resource sample.
    MetricsFetched(HostMetrics),
    /// Result of the periodic VM process sample.
    VmMetricsFetched(Option<reims_platform::VmMetrics>),
    /// Result of applying CPU affinity / EcoQoS / memory priority to QEMU.
    VmTuningDone(Result<String, String>),
    /// Result of the background host checks.
    DoctorFinished(Result<Diagnosis, String>),
    /// Acknowledge advisory findings.
    AckWarnings(bool),
    /// Result of a catalog download.
    CatalogFetched(Result<Vec<EngineRelease>, String>),
    /// Reload the catalog from the GitHub release.
    RefreshCatalog,
    /// Pick an engine from the catalog.
    SelectEngine(usize),
    /// Reprovision the existing VM with the selected engine build.
    ApplyEngine,
    /// Select an engine channel.
    Channel(Channel),
    /// Copy the selected engine's download URL.
    CopyEngineUrl,
    /// Open the selected engine's release page in a browser.
    OpenRelease,
    /// Download Apple's recovery image and attach it as the VM's installer.
    PrepareInstaller,
    /// Delete a bad installer image and try again.
    RetryInstaller,
    /// Choose where the installer image comes from.
    InstallerKind(InstallerKind),
    /// Result of the automatic installer preparation.
    InstallerPrepared(Result<(), String>),
    /// Result of creating the VM on a background task: the config and the
    /// host-side OpenCore settings error, when that follow-up write failed.
    VmCreated(Result<(VmConfig, Option<String>), String>),
    /// Result of registering and starting the VM on a background task.
    VmStarted(Result<VmConfig, String>),
    /// Detach the macOS installer after installation.
    EjectInstaller,
    /// Apply one elevated host-side fix from the Doctor advice.
    ApplyHostFix(usize),
    /// Result of an elevated fix running on a background task.
    FixApplied {
        label: String,
        result: Result<String, String>,
        restart: bool,
    },
    /// Apply the fix attached to a Doctor finding, right where it is shown.
    ApplyDoctorFix(String),
    /// Apply every remaining quick fix (non-restart) in one queue.
    ApplyAllFixes,
    /// Open the step-by-step explanation for a finding.
    ShowFixHelp(&'static str),
    /// Close the explanation modal.
    CloseFixHelp,
    /// Open an official instruction page in the browser.
    OpenDoc(String),
    /// Restart the PC, with a second click as confirmation.
    RestartHost,
    /// Gracefully stop the VM through QMP (reims-ctl stop).
    StopVm,
    /// Ask QMP for the VM's current state (reims-ctl status).
    VmStatus,
    /// Result of a QMP screen dump for the live preview.
    ScreenCaptured(Result<screen::Frame, String>),
    /// The in-process guest bridge stopped, cleanly or with an error.
    BridgeExited(Result<(), String>),
    /// Result of a loopback health probe of the guest bridge.
    BridgeHealth(bool),
    /// Current host clipboard text, read for the host-to-guest direction.
    HostClipboardRead(Option<String>),
    /// Result of pushing host clipboard text to the bridge.
    ClipboardPosted(Result<(), String>),
    /// Current bridge clipboard text, read for the guest-to-host direction.
    GuestClipboardRead(Result<String, String>),
    /// The guest clipboard text was written to the host clipboard.
    ClipboardWritten,
    /// A file was dropped onto the launcher window.
    FileDropped(PathBuf),
    /// Result of copying a dropped file into the shared folder.
    FilesDropped(Result<String, String>),
    /// Take a disk snapshot of the stopped VM (`qemu-img snapshot -c`).
    SnapshotVm,
    /// List the disk snapshots of the stopped VM.
    ListSnapshots,
    /// Result of listing disk snapshots.
    SnapshotsListed(Result<snapshot::SnapshotList, String>),
    /// Ask to confirm restoring the named snapshot.
    AskRestoreSnapshot(String),
    /// Ask to confirm deleting the named snapshot.
    AskDeleteSnapshot(String),
    /// Dismiss the snapshot confirmation dialog.
    CancelSnapshotConfirm,
    /// Roll the disk back to the named snapshot (`qemu-img snapshot -a`).
    RestoreSnapshot(String),
    /// Delete the named snapshot (`qemu-img snapshot -d`).
    DeleteSnapshot(String),
    /// Result of a snapshot create/restore/delete operation.
    SnapshotFinished {
        /// Which operation finished.
        op: snapshot::SnapshotOp,
        /// Snapshot tag the operation named.
        name: String,
        /// One-line summary on success, the tool failure otherwise.
        result: Result<String, String>,
    },
    /// Save the running VM's live state to disk and close QEMU.
    SuspendVm,
    /// Result of a suspend migration.
    SuspendFinished(Result<suspend::SuspendInfo, String>),
    /// Restore a suspended VM from its saved live state.
    ResumeVm,
    /// Result of a resume migration.
    ResumeFinished(Result<(), String>),
    /// Delete a suspended VM's saved state without resuming it.
    DiscardSuspend,
    /// Compact the stopped VM's disk, returning freed host space.
    CompactDisk,
    /// Result of a disk compaction.
    CompactFinished(Result<disk::CompactResult, String>),
    /// Result of a QMP or snapshot command.
    VmCommandDone {
        /// Which command produced the reply.
        kind: CtlReplyKind,
        /// Reply or error.
        result: Result<String, String>,
    },
    /// Create an arm64 VM with the bundled reims-ctl (Linux only).
    CreateArmVm,
    /// Download, verify and unpack the selected engine.
    InstallEngine,
    /// Stop the running download at the next read.
    CancelInstall,
    /// Try the selected engine again after a failure or cancel.
    RetryInstall,
    /// Result of an engine installation for a captured engine id.
    EngineInstalled {
        /// Engine selected when the download started.
        engine_id: String,
        /// Installation result.
        result: Result<(), String>,
    },
    /// Edit one field of the settings form.
    Edit(Field, String),
    /// Render the QEMU command for diagnostics.
    BuildCommand,
    /// Start the emulator for the configured VM.
    StartVm,
    /// Boot the attached installer even though an installed system exists.
    ConfirmInstallerBoot,
    /// Stay put instead of booting the installer over the installed system.
    /// A plain dismiss that neither ejects nor boots; also the dialog's
    /// Escape/backdrop message.
    CancelStartConfirm,
    /// Persist settings.toml.
    SaveSettings,
    /// Copy the visible log page to the clipboard.
    CopyLogs,
    /// Copy any guest-tool command or path to the clipboard.
    CopyText(String),
    /// Open a local file or folder in the host's file manager.
    OpenPath(String),
    /// Show or hide the collapsible launcher log on the dashboard.
    ToggleLogs,
    /// Move the log page slider.
    LogPage(f32),
    /// Pause or resume log updates.
    Pause,
    /// Close the window.
    Exit,
    /// Result of the periodic GitHub release check: a candidate when a newer
    /// release exists for this OS, `None` when up to date.
    UpdateCheckFinished(Result<Option<update_check::UpdateCandidate>, String>),
    /// Result of the update download: the verified file in the update cache.
    UpdateDownloadFinished(Result<PathBuf, String>),
    /// Start downloading the available update.
    DownloadUpdate,
    /// Stage the downloaded update, spawn the install helper and quit.
    InstallUpdate,
    /// Stop the update download at the next chunk.
    CancelUpdateDownload,
    /// Hide the update card until a newer version is found.
    DismissUpdate,
    /// Expand or collapse the floating update card.
    ToggleUpdateCard,
    /// Enable or disable the periodic update check.
    SetAutoUpdate(bool),
    /// Show/focus the main window (tray Open item or tray icon click).
    TrayOpen,
    /// The window's close button was requested; intercepted so the
    /// tray-minimize preference can keep the launcher running instead.
    WindowCloseRequested(iced::window::Id),
    /// Enable or disable minimizing to the tray on window close.
    SetTrayMinimize(bool),
}

/// Loads settings, creating a valid default file on first launch.
///
/// A corrupt file is preserved as `settings.toml.bak` instead of being
/// silently overwritten, and the caller is told about it.
fn bootstrap_settings(root: &Path) -> (StudioSettings, Option<Notice>) {
    let path = root.join("settings.toml");
    if path.exists() {
        match load_toml::<StudioSettings>(&path) {
            Ok(settings) => return (settings, None),
            Err(_) => {
                let backup = root.join("settings.toml.bak");
                // Best effort: even when the backup cannot be kept, the file is
                // recreated below, so the warning text stays truthful enough.
                let _ = std::fs::rename(&path, &backup);
                let settings = StudioSettings::for_host(HostOs::current());
                if let Err(error) = fsutil::write_toml(&path, &settings) {
                    return (
                        settings,
                        Some(Notice::error(format!(
                            "settings.toml could not be recreated: {error}"
                        ))),
                    );
                }
                return (
                    settings,
                    Some(Notice::warning(format!(
                        "settings.toml was invalid; backup kept at {}",
                        backup.display()
                    ))),
                );
            }
        }
    }
    let settings = StudioSettings::for_host(HostOs::current());
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return (
            settings,
            Some(Notice::error(format!(
                "portable folder unavailable: {error}"
            ))),
        );
    }
    match fsutil::write_toml(&path, &settings) {
        Ok(()) => (settings, None),
        Err(error) => (
            settings,
            Some(Notice::error(format!("settings.toml not written: {error}"))),
        ),
    }
}

fn boot() -> (Studio, Task<Message>) {
    let root = portable_root();
    let (settings, notice) = bootstrap_settings(&root);
    let (mut studio, task) = boot_from(root, settings, notice);
    // System tray, created on this (the future event-loop) thread before
    // the window opens. Failure is silent: no tray icon appears, while
    // the close-to-tray preference still minimizes to the taskbar.
    // Tests go through `boot_from` directly and never create a real tray.
    let tray_model = tray::tray_menu_model(&studio);
    studio.tray_available = tray::init_tray(&tray_model);
    if studio.tray_available {
        studio.tray_menu_signature = tray::tray_menu_signature(&tray_model);
    }
    // Single-instance pipe: `--cli` invocations and second GUI launches
    // hand off to this instance instead of competing with it. A bind
    // failure just means no handoff channel (commands still run direct).
    let pipe_root = studio.portable_root.clone();
    let _ = pipe_server::serve(pipe_root, studio.pipe_focus.clone());
    // Host checks run on every launch, off the UI thread. The window opens
    // immediately; the settings card reports progress and the result.
    let doctor = if studio.stage == Stage::Dashboard {
        run_doctor(&mut studio)
    } else {
        Task::none()
    };
    let snapshots = if studio.stage == Stage::Dashboard {
        crate::actions::list_snapshots_task(&mut studio)
    } else {
        Task::none()
    };
    // An adopted VM (launcher restarted mid-run) gets its guest bridge back
    // immediately instead of waiting for the next manual start.
    let bridge = if studio.vm_launched {
        start_bridge(&mut studio)
    } else {
        Task::none()
    };
    (studio, Task::batch([task, doctor, snapshots, bridge]))
}

/// Builds initial state from explicit inputs so tests never write to the repo.
fn boot_from(
    portable_root: PathBuf,
    settings: StudioSettings,
    settings_notice: Option<Notice>,
) -> (Studio, Task<Message>) {
    let sentinel = portable_root.join("ui_booting.flag");
    if let Some(parent) = sentinel.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        // Diagnostic marker only: the timer clears it, and a failed write just
        // means there is nothing to clear.
        let _ = std::fs::write(&sentinel, b"booting");
    }
    let setup_done = portable_root.join("setup_done.flag").exists();
    let bridge_token = format!("{:032x}", rand::random::<u128>());
    let mut logs = LogBuffer::new(256);
    logs.push(format!(
        "Reims Studio started on {}",
        std::env::var("ICED_BACKEND").unwrap_or_else(|_| String::from("default"))
    ));
    logs.push(format!("engine channel: {}", settings.channel));
    if settings_notice.is_none() {
        logs.push("default settings.toml is present");
    }
    if let Some(notice) = &settings_notice {
        logs.push(notice.text.clone());
    }
    let (engines, catalog_state, status) = match catalog::load(&portable_root.join("index.json")) {
        Ok(list) => {
            logs.push(format!("{} engine build(s) available locally", list.len()));
            let state = if list.is_empty() {
                CatalogState::Empty
            } else {
                CatalogState::Cached
            };
            (list, state, Notice::info("Local engine catalog loaded."))
        }
        Err(error) => {
            logs.push(format!("local catalog unavailable: {error}"));
            (
                Vec::new(),
                CatalogState::Empty,
                Notice::info("No local catalog yet. Choose an engine to download it."),
            )
        }
    };
    // Prefer a build whose bundle is already unpacked so the first launch
    // starts with a usable engine when one is present on disk.
    let selected_engine = engines
        .iter()
        .position(|engine| {
            engine.channel == settings.channel && engine_is_installed(&portable_root, engine)
        })
        .or_else(|| {
            engines
                .iter()
                .position(|engine| engine.channel == settings.channel)
        });
    let installed_engine_id = recorded_engine_id(&portable_root, DEFAULT_VM).or_else(|| {
        selected_engine.and_then(|index| {
            engine_is_installed(&portable_root, &engines[index])
                .then(|| engines[index].engine_id.clone())
        })
    });
    let status = settings_notice.unwrap_or(status);
    let prefs = ui::load_ui_prefs(&portable_root);
    let mode = prefs.mode;
    let ui_theme = ui::theme_for(&prefs);
    let vm_config = load_vm_config(&portable_root, DEFAULT_VM);
    // An installer already attached to the VM is ready on boot. Deriving the
    // badge from the stored VM state instead of leaving it Idle keeps the
    // dashboard honest for an existing, prepared machine.
    let installer = if vm_config
        .as_ref()
        .is_some_and(|config| config.installer_attached)
    {
        InstallerState::Ready
    } else {
        InstallerState::Idle
    };
    let suspend_supported = installed_engine_id
        .as_deref()
        .is_some_and(|engine_id| engine_supports_suspend(&portable_root, engine_id));
    // A sealed suspend pair survives launcher restarts. An unreadable record
    // still counts as present so it can be discarded explicitly instead of
    // being silently ignored by a fresh start.
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&portable_root, DEFAULT_VM);
    // A QEMU that outlived the launcher (closed mid-run, crash) is adopted:
    // the pidfile plus the OS process creation time restore the running
    // state and the real uptime instead of claiming the VM is stopped.
    let adopted_started_at = adopted_vm_started_at(&ctl_dir);
    let suspended = if adopted_started_at.is_some() {
        None
    } else {
        suspend::read_suspend_info(&ctl_dir).or_else(|| {
            suspend::has_suspend_state(&ctl_dir).then(|| suspend::SuspendInfo {
                schema_version: 0,
                vm_name: String::from(DEFAULT_VM),
                ram_mib: 0,
                vcpus: 0,
                resolution: String::new(),
                graphics: String::new(),
                disk_bus: String::new(),
                config_hash: String::new(),
                engine_id: String::new(),
                qemu_revision: String::new(),
                media: Vec::new(),
                created_at_unix: 0,
                vmstate_size: 0,
            })
        })
    };
    (
        Studio {
            portable_root,
            sentinel,
            ticks: 0,
            booted_at: std::time::Instant::now(),
            channel: settings.channel,
            bridge_token,
            stage: if setup_done {
                Stage::Dashboard
            } else {
                Stage::Setup(SetupStep::Welcome)
            },
            engines,
            selected_engine,
            catalog_state,
            preflight: None,
            warning_signature: None,
            pending_action: None,
            last_action: None,
            macos_version: String::from("26.4"),
            vm_name: String::from(DEFAULT_VM),
            ram: DEFAULT_RAM_MIB.to_string(),
            vcpus: String::from("4"),
            resolution: String::from("1920x1080"),
            bridge_port: settings.bridge_port.to_string(),
            qmp_port: settings.qmp_port.to_string(),
            post_install_applied: false,
            vm_created: false,
            modal: None,
            vm_launched: adopted_started_at.is_some(),
            vm_launch_error: None,
            vm_status: None,
            vm_started_at: adopted_started_at,
            vm_liveness_misses: 0,
            #[cfg(test)]
            vm_liveness_override: None,
            snapshots: Load::Idle,
            snapshot_name: String::new(),
            snapshot_confirm: None,
            start_confirm_installer: false,
            snapshot_busy: false,
            suspended,
            suspend_busy: false,
            suspend_progress: Arc::new(AtomicU64::new(0)),
            suspend_supported,
            compacting: false,
            compact_progress: Arc::new(AtomicU64::new(0)),
            preview: None,
            screen_busy: false,
            screen_error: None,
            installer,
            installer_kind: InstallerKind::Online,
            installer_source: String::new(),
            installer_done: Arc::new(AtomicU64::new(0)),
            installer_total: Arc::new(AtomicU64::new(0)),
            installer_progress: 0,
            installer_total_value: 0,
            bridge_stop: None,
            bridge_healthy: false,
            bridge_health_pending: false,
            clipboard_local: String::new(),
            clipboard_remote: String::new(),
            clipboard_pending: false,
            restart_pending: false,
            restart_confirm: false,
            gpu_select: settings.gpu_select.clone(),
            gpus: Vec::new(),
            auto_gpu: None,
            gpu_probe_ok: false,
            host_fixes: Vec::new(),
            whpx_pending_reboot: false,
            fix_busy: false,
            fix_all_pending: false,
            installed_engine_id,
            installing: false,
            install_failed: false,
            install_cancel: Arc::new(AtomicBool::new(false)),
            install_counter: Arc::new(AtomicU64::new(0)),
            install_progress: 0,
            install_total: 0,
            status,
            toasts: Store::default(),
            logs,
            log_page: 0,
            paused: false,
            host_available_mib: None,
            cpu_logical: 0,
            cpu_physical: 0,
            screen_native: None,
            host_metrics: None,
            metrics_busy: false,
            vm_metrics: None,
            vm_procs_busy: false,
            doctor_ran_at: None,
            doctor_busy: false,
            show_logs: false,
            vm_config,
            mode,
            ui_theme,
            ui_base: prefs.base,
            ui_accent: prefs.accent,
            ui_radius: prefs.radius,
            ui_follow_system: prefs.follow_system,
            update_state: update_check::UpdateState::Idle,
            update_card_open: false,
            update_dismissed_version: None,
            update_candidate: None,
            update_last_check: None,
            update_check_pending: false,
            update_autoupdate: prefs.autoupdate,
            tray_minimize: prefs.tray_minimize,
            tray_menu_signature: String::new(),
            tray_available: false,
            pipe_focus: Arc::new(AtomicBool::new(false)),
            update_downloaded: Arc::new(AtomicU64::new(0)),
            update_total: Arc::new(AtomicU64::new(0)),
            update_speed: Arc::new(AtomicU64::new(0)),
            update_cancel: Arc::new(AtomicBool::new(false)),
        },
        Task::none(),
    )
}

/// Runs the Doctor on a background task: the real host probes (PowerShell on
/// Windows, vulkaninfo on Linux) can take seconds and must not freeze the UI.
fn run_doctor(studio: &mut Studio) -> Task<Message> {
    studio.pending_action = Some(Job::start(ActionKind::Doctor));
    studio.doctor_busy = true;
    studio.status = Notice::info("Checking this PC...");
    studio.toasts.busy(
        "Checking this PC",
        Some(String::from("Probing the host, GPU and installed tools")),
    );
    let root = studio.portable_root.clone();
    let ram = studio.ram.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || diagnose(&root, &ram)).await {
                Ok(report) => Ok(report),
                Err(error) => Err(format!("doctor task failed: {error}")),
            }
        },
        Message::DoctorFinished,
    )
}

#[cfg(test)]
fn diagnose_into(studio: &mut Studio) {
    studio.pending_action = Some(Job::start(ActionKind::Doctor));
    let diagnosis = diagnose(&studio.portable_root, &studio.ram);
    finish_doctor(studio, Ok(diagnosis));
}

fn finish_doctor(studio: &mut Studio, result: Result<Diagnosis, String>) {
    studio.doctor_busy = false;
    match result {
        Ok(diagnosis) => {
            // Keep the advisory acknowledgment when the findings did not
            // change; a different set must be acknowledged again.
            let signature = warning_signature(&diagnosis.report);
            studio.warning_signature = match signature {
                Some(signature)
                    if studio.warning_signature.as_deref() == Some(signature.as_str()) =>
                {
                    studio.warning_signature.clone()
                }
                _ => None,
            };
            studio.doctor_ran_at = Some(std::time::Instant::now());
            studio.preflight = Some(diagnosis.report);
            studio.gpus = diagnosis.gpus;
            studio.auto_gpu = diagnosis.auto_gpu;
            studio.gpu_probe_ok = diagnosis.gpu_probe_ok;
            studio.host_fixes = diagnosis.fixes;
            studio.whpx_pending_reboot = diagnosis.whpx_pending_reboot;
            studio.host_available_mib = Some(diagnosis.available_memory_mib);
            studio.cpu_logical = diagnosis.logical_cpus;
            studio.cpu_physical = diagnosis.physical_cpus;
            studio.screen_native = diagnosis.screen_resolution;
            studio
                .logs
                .push("Pre-Flight checks completed with host probes");
            finish_action(studio, ActionKind::Doctor, ActionResult::Succeeded);
            studio.status = Notice::info("Host checks complete. Review the results below.");
        }
        Err(error) => {
            studio.preflight = None;
            studio.warning_signature = None;
            finish_action(studio, ActionKind::Doctor, ActionResult::Failed);
            studio.status = Notice::error(error);
        }
    }
}

/// Builds the Pre-Flight input from facts that were already probed.
///
/// Kept apart from [`diagnose`] so the mapping is a pure transformation: the
/// probes stay in one place and the translation into [`PreflightInput`] can be
/// checked without touching the host.
fn preflight_input(
    os: HostOs,
    facts: &host_facts::Facts,
    gpu: &gpu_probe::Probe,
    planned_memory: Option<u64>,
    available_memory_mib: u64,
    windowed_vms: usize,
) -> PreflightInput {
    let nvidia = facts.nvidia
        || gpu
            .gpus
            .iter()
            .any(|device| device.label.to_ascii_lowercase().contains("nvidia"));
    PreflightInput {
        host: HostInput {
            os,
            filesystem: facts.filesystem.clone(),
            available_memory_mib,
            virtualization_enabled: facts.virtualization_enabled,
            hyperv_hypervisor_enabled: facts.hyperv_hypervisor_enabled,
            whpx: facts.whpx,
            color_depth: facts.color_depth,
            elevated: facts.elevated,
            cpu_vendor: facts.cpu_vendor,
            desktop_session: facts.desktop_session,
            windowed_vms,
            hybrid_cpu: None,
            whpx_reset_partition: None,
        },
        linux: LinuxInput {
            kernel_release: facts.kernel_release.clone(),
            kvm_accessible: facts.kvm_accessible,
            udmabuf_accessible: facts.udmabuf_accessible,
            vm_max_map_count: facts.vm_max_map_count,
            min_ttl_ms: facts.min_ttl_ms,
            udev_rule_present: facts.udev_rule_present,
            usb_devices_usable: facts.usb_devices_usable,
            amd_debug_kernel: facts
                .kernel_release
                .as_deref()
                .is_some_and(|release| release.contains("debug")),
        },
        vulkan: VulkanInput {
            gpu_count: if facts.vulkan_probed {
                // Direct ash enumeration is authoritative; an empty result here
                // really means no visible physical device.
                facts.gpu_count
            } else if gpu.answered {
                gpu.gpus.len()
            } else {
                facts.gpu_count
            },
            identical_gpu_ids: if gpu.answered {
                gpu.identical_ids
            } else {
                facts.identical_gpu_ids
            },
            old_vulkan_loader: facts.old_vulkan_loader || gpu.old_loader,
            vulkan_loader: facts.vulkan_loader || gpu.answered,
            vulkan_probed: gpu.answered || facts.vulkan_probed,
            vulkan_ge_13: facts.vulkan_ge_13,
            vulkan_min_version: facts.vulkan_min_version,
        },
        gpu: GpuInput {
            nvidia_gpu: nvidia,
            planned_memory_mib: planned_memory.unwrap_or(0),
            wayland_nvidia: nvidia && std::env::var_os("WAYLAND_DISPLAY").is_some(),
        },
        audio: AudioInput {
            audio_enabled: true,
            sound_output: facts.sound_output,
            sound_input: facts.sound_input,
        },
    }
}

/// Collects real host facts, probes every ICD manifest, then adds the
/// bundle's own checks. Returns the GPU choice along with the report.
fn diagnose(root: &Path, ram: &str) -> Diagnosis {
    let os = HostOs::current();
    let engine = cli::check(root, cli::Mode::Check);
    let tools = engine.as_ref().ok().map(|value| value.engine_id.clone());
    let ctl = tools.as_ref().map(|id| tool(root, id, Tool::ReimsCtl));
    let gpu = gpu_probe::probe(ctl.as_deref());
    let facts = host_facts::collect(root);
    // On Windows this probes WHPX through PowerShell: do it once here, not
    // on every rendered frame. Calling it from `view()` froze the app.
    let planned_memory = ram.trim().parse::<u64>().ok();
    let fixes = host_setup::fixes(os, planned_memory.unwrap_or(DEFAULT_RAM_MIB));
    let auto_gpu = gpu.best();
    let available_memory_mib = available_memory_mib();
    let input = preflight_input(
        os,
        &facts,
        &gpu,
        planned_memory,
        available_memory_mib,
        count_windowed_vms(root),
    );
    let mut report = PreflightDoctor.check(&input);
    if gpu.answered
        && let Some(finding) = report
            .findings
            .iter_mut()
            .find(|finding| finding.code == "gpu")
    {
        finding.message = if gpu.gpus.is_empty() {
            String::from("The ICD probe found no physical GPU.")
        } else {
            format!(
                "{} · best for the guest: {}",
                gpu.gpus
                    .iter()
                    .map(|device| device.label.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                auto_gpu
                    .as_ref()
                    .map_or_else(|| "none".to_owned(), |choice| choice.driver_file.clone())
            )
        };
        if gpu.gpus.is_empty() {
            finding.level = Level::Warning;
        }
    }
    if let Some(finding) = report
        .findings
        .iter_mut()
        .find(|finding| finding.code == "udmabuf")
        && !facts.udmabuf_accessible
        && let Some(group) = &facts.udmabuf_group
    {
        finding.message.push_str(" It belongs to group ");
        finding.message.push_str(group);
        finding.message.push('.');
    }
    report.findings.push(Finding {
        code: "engine",
        level: if engine.is_ok() {
            Level::Ok
        } else {
            Level::Warning
        },
        message: match &engine {
            Ok(value) => format!("Engine bundle {} is usable.", value.engine_id),
            Err(error) => format!("Engine bundle not ready yet: {error}"),
        },
    });
    if let Some(engine_id) = &tools {
        if let Some(version) = tool_version(&tool(root, engine_id, Tool::Qemu)) {
            report.findings.push(Finding {
                code: "qemu",
                level: Level::Ok,
                message: format!("{version} from the installed bundle."),
            });
        }
        let util = tool(root, engine_id, Tool::ReimsUtil);
        report.findings.push(Finding {
            code: "reims-util",
            level: if util.is_file() {
                Level::Ok
            } else {
                Level::Warning
            },
            message: tool_version(&util).unwrap_or_else(|| {
                if util.is_file() {
                    String::from("Bundled, but --version did not answer.")
                } else {
                    String::from("Missing: the macOS installer cannot be prepared.")
                }
            }),
        });
    }
    let ambrosia = root
        .join("reims-ctl-data")
        .join("ambrosia")
        .join("ambrosia-0.1.3.bin");
    report.findings.push(Finding {
        code: "ambrosia",
        level: if ambrosia.is_file() {
            Level::Ok
        } else {
            Level::Warning
        },
        message: if ambrosia.is_file() {
            String::from("arm64 firmware is cached; arm64 VMs start offline.")
        } else {
            String::from("arm64 firmware is not cached; an arm64 VM's first start downloads it.")
        },
    });
    if planned_memory.is_none() {
        report.findings.push(Finding {
            code: "vm-memory",
            level: Level::Warning,
            message: format!(
                "VM memory '{ram}' is not a number; advice assumes {DEFAULT_RAM_MIB} MiB."
            ),
        });
    }
    Diagnosis {
        report,
        gpus: gpu.gpus,
        auto_gpu,
        gpu_probe_ok: gpu.answered,
        fixes,
        whpx_pending_reboot: facts.whpx == WhpxState::PendingReboot,
        available_memory_mib,
        logical_cpus: facts.logical_cpus,
        physical_cpus: facts.physical_cpus,
        screen_resolution: facts.screen_resolution,
    }
}

/// Inputs needed to register and start the VM on a worker thread.
#[derive(Debug, Clone)]
struct VmStartJob {
    root: PathBuf,
    name: String,
    engine_id: String,
    installer_kind: InstallerKind,
    gpu_select: String,
    /// Register the VM in reims-ctl before starting it; a VM started from the
    /// dashboard is already registered.
    register: bool,
}

/// Registers the VM in reims-ctl and starts QEMU, off the UI thread.
///
/// Registration runs `reims-ctl` subprocesses and the launch spawns QEMU, so
/// both must never run inside an `update` tick on the UI thread.
fn start_vm_sync(job: &VmStartJob) -> Result<VmConfig, String> {
    let client = CtlClient::at(&job.root, &job.engine_id);
    let config = read_vm_config(&job.root, &job.name).map_err(|error| error.to_string())?;
    // A portable folder that moved, or an engine that changed since the VM
    // was registered, leaves absolute paths in reims-ctl's vm.toml pointing
    // at the old location; recreate the registration instead of failing.
    let register = job.register
        || crate::actions::ctl::ctl_registration_stale(
            &job.root,
            &job.name,
            &job.engine_id,
            config.installer_attached,
        );
    if register {
        client
            .register(
                &config,
                job.installer_kind == InstallerKind::Offline,
                &job.gpu_select,
            )
            .map_err(|error| error.to_string())?;
    }
    client.start(&job.name).map_err(|error| error.to_string())?;
    Ok(config)
}

/// Starts the VM lifecycle on a background task; the window stays responsive.
fn start_vm_task(studio: &Studio, register: bool) -> Task<Message> {
    let job = VmStartJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        engine_id: studio
            .installed_engine_id
            .clone()
            .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
            .unwrap_or_default(),
        installer_kind: studio.installer_kind,
        gpu_select: studio.gpu_select.clone(),
        register,
    };
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || start_vm_sync(&job)).await {
                Ok(result) => result,
                Err(error) => Err(format!("VM start task failed: {error}")),
            }
        },
        Message::VmStarted,
    )
}

/// When a still-running QEMU from a previous launcher session started, for
/// adoption at boot: the pidfile names the process and the OS reports its
/// creation time, restoring real uptime instead of claiming "just started".
fn adopted_vm_started_at(ctl_dir: &Path) -> Option<std::time::Instant> {
    let pid: u32 = std::fs::read_to_string(ctl_dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !reims_platform::qemu_process_is_alive(pid) {
        return None;
    }
    let started = reims_platform::process_created_at(pid)
        .and_then(|created| std::time::SystemTime::now().duration_since(created).ok())
        .and_then(|elapsed| std::time::Instant::now().checked_sub(elapsed))
        .unwrap_or_else(std::time::Instant::now);
    Some(started)
}

/// The engine a VM is recorded to use, from its `engine.id` file.
///
/// The catalog alone is not authoritative: a VM switched to a development
/// build has no entry in the master-channel catalog loaded at startup, and
/// forgetting its engine made every Start fail with an empty engine id.
/// The recorded id counts only while its bundle is present on disk.
fn recorded_engine_id(root: &Path, vm_name: &str) -> Option<String> {
    let dir = reims_engine_mgr::vm_dir(root, vm_name);
    let recorded = std::fs::read_to_string(dir.join("engine.id")).ok()?;
    let engine_id = recorded.trim().to_owned();
    if engine_id.is_empty() {
        return None;
    }
    let manifest = reims_engine_mgr::engine_dir(root, &engine_id).join("manifest.json");
    manifest.is_file().then_some(engine_id)
}

/// Whether an engine bundle advertises live migration in its manifest.
///
/// Current engine builds block migration in the graphics device; only builds
/// carrying the `vm-suspend` capability can save and restore guest state.
fn engine_supports_suspend(root: &Path, engine_id: &str) -> bool {
    let manifest = engine_dir(root, engine_id).join("manifest.json");
    let Ok(raw) = std::fs::read(&manifest) else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    value
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|capabilities| {
            capabilities
                .iter()
                .any(|capability| capability.as_str() == Some("vm-suspend"))
        })
}

/// Hardware fingerprint of the current VM for suspend sealing and validation.
fn suspend_expectation(studio: &Studio) -> suspend::SuspendExpectation {
    let (engine_id, qemu_revision) = studio
        .installed_engine_id
        .as_deref()
        .map(|id| {
            let manifest_path =
                reims_engine_mgr::engine_dir(&studio.portable_root, id).join("manifest.json");
            let revision = load_json::<EngineManifest>(&manifest_path)
                .map(|manifest| manifest.qemu_revision)
                .unwrap_or_default();
            (id.to_owned(), revision)
        })
        .unwrap_or_default();
    suspend::SuspendExpectation {
        vm_name: studio.vm_name.clone(),
        ram_mib: studio.ram.trim().parse().unwrap_or(0),
        vcpus: studio.vcpus.trim().parse().unwrap_or(0),
        resolution: studio.resolution.clone(),
        graphics: studio.vm_config.as_ref().map_or_else(
            || String::from("unknown"),
            |config| format!("{:?}", config.graphics),
        ),
        disk_bus: studio.vm_config.as_ref().map_or_else(
            || String::from("unknown"),
            |config| format!("{:?}", config.disk_bus),
        ),
        engine_id,
        qemu_revision,
    }
}

/// Ensures an extra-args string carries the `-L` firmware share path,
/// restoring it when a previous round-trip dropped it.
fn with_share_path(args: &str, bios: &Path) -> String {
    if args.contains("share/qemu") {
        return args.to_owned();
    }
    let quoted = format!("-L \"{}\"", bios.to_string_lossy().replace('\\', "/"));
    if args.is_empty() {
        quoted
    } else {
        format!("{quoted} {args}")
    }
}

/// Reads the `extra_args` of a `reims-ctl` VM configuration as one
/// shell-split string.
///
/// Current `reims-ctl` writes an array (`["-L", "D:/portable macOS/..."]`);
/// older records used a plain string. Reading only the string form silently
/// dropped the `-L` firmware path on resume, and QEMU then exited failing
/// to find its ROM files.
fn read_extra_args(config_path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(config_path) else {
        return String::new();
    };
    let Ok(value) = text.parse::<toml::Table>() else {
        return String::new();
    };
    match value.get("extra_args") {
        Some(toml::Value::String(args)) => args.clone(),
        Some(toml::Value::Array(items)) => {
            let tokens: Vec<String> = items
                .iter()
                .filter_map(toml::Value::as_str)
                .map(ToOwned::to_owned)
                .collect();
            suspend::join_args(&tokens)
        }
        _ => String::new(),
    }
}

/// Inputs needed to resume a suspended VM on a worker thread.
#[derive(Debug, Clone)]
struct VmResumeJob {
    root: PathBuf,
    name: String,
    engine_id: String,
    expected: suspend::SuspendExpectation,
    progress: Arc<AtomicU64>,
}

fn stop_failed_incoming(client: &CtlClient, name: &str, socket: &Path) {
    if suspend::quit_vm(socket).is_err() {
        let _ = client.stop(name);
    }
}

/// Restores a suspended VM: validates the sealed pair, starts QEMU paused
/// with `-incoming defer`, restores the original extra arguments, migrates
/// the saved state in over QMP and continues the guest, off the UI thread.
///
/// The snapshot files are consumed only after the guest runs again, so a
/// failed resume can be retried.
fn resume_vm_sync(job: &VmResumeJob) -> Result<(), String> {
    let client = CtlClient::at(&job.root, &job.engine_id);
    let dir = crate::actions::ctl::ctl_vm_dir(&job.root, &job.name);
    let (state, media) = suspend::validate_suspend(&dir, &job.expected)?;
    let mut original_args = read_extra_args(&dir.join("vm.toml"));
    // A registration that lost its `-L` firmware path (an earlier resume
    // round-trip used to drop it) would exit QEMU failing to find ROM
    // files; restore it here so the incoming start can find them. The
    // repaired string is also what gets restored after the start.
    let bios = reims_engine_mgr::engine_dir(&job.root, &job.engine_id)
        .join("share")
        .join("qemu");
    if bios.is_dir() {
        original_args = with_share_path(&original_args, &bios);
    }
    let incoming_args = suspend::merge_incoming_defer(&original_args);
    client
        .set_extra_args(&job.name, &incoming_args)
        .map_err(|error| error.to_string())?;
    let start_result = client.start(&job.name);
    let restore_result = client.set_extra_args(&job.name, &original_args);
    let socket = dir.join("qmp.sock");
    if let Err(error) = start_result {
        stop_failed_incoming(&client, &job.name, &socket);
        return Err(format!("start incoming VM failed: {error}"));
    }
    if let Err(error) = restore_result {
        stop_failed_incoming(&client, &job.name, &socket);
        return Err(format!("restore VM start arguments failed: {error}"));
    }
    if let Err(error) = suspend::resume_from_file(&socket, &dir, &state, &media, &job.progress) {
        stop_failed_incoming(&client, &job.name, &socket);
        return Err(error);
    }
    // The state is consumed now; a leftover pair would resurrect the same
    // guest at the next boot, so removal failures are worth a log line but
    // must not fail a resume that already succeeded.
    let _ = suspend::remove_suspend_state(&dir);
    Ok(())
}

/// Number of configured VMs whose graphics would open a reims-vgpu window.
fn count_windowed_vms(root: &Path) -> usize {
    let Ok(directories) = std::fs::read_dir(root.join("vms")) else {
        return 0;
    };
    directories
        .flatten()
        .filter_map(|entry| load_toml::<VmConfig>(&entry.path().join("vm.toml")).ok())
        .filter(|config| config.graphics != reims_core::contracts::GraphicsMode::SvgaSafe)
        .count()
}

fn tool_version(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let mut command = Command::new(path);
    command.arg("--version");
    host_setup::no_console_window(&mut command);
    let output = command.output().ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    })
}

fn apply_catalog(studio: &mut Studio, result: Result<Vec<EngineRelease>, String>) {
    match result {
        Ok(engines) => {
            studio.selected_engine = engines
                .iter()
                .position(|engine| engine.channel == studio.channel)
                .or(if engines.is_empty() { None } else { Some(0) });
            studio.catalog_state = CatalogState::Remote;
            studio.status = Notice::success(format!(
                "Loaded {} engine build(s) from GitHub release.",
                engines.len()
            ));
            studio
                .logs
                .push(format!("catalog: {} build(s)", engines.len()));
            studio.engines = engines;
        }
        Err(error) => {
            let fallback = catalog::load(&studio.portable_root.join("index.json"));
            match fallback {
                Ok(list) => {
                    studio.engines = list;
                    studio.selected_engine = if studio.engines.is_empty() {
                        None
                    } else {
                        Some(0)
                    };
                    studio.catalog_state = CatalogState::Cached;
                    studio.status =
                        Notice::warning(format!("Offline — showing cached catalog. {error}"));
                }
                Err(_) => {
                    studio.status = Notice::error(format!("Catalog unavailable: {error}"));
                }
            }
            studio.push_log(format!("catalog refresh failed: {error}"));
        }
    }
}

fn start_install(studio: &mut Studio) -> Task<Message> {
    let Some(engine) = selected(studio).cloned() else {
        studio.status = Notice::error("Select an engine before installing it.");
        return Task::none();
    };
    let counter = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    studio.install_counter = counter.clone();
    studio.install_cancel = cancel.clone();
    studio.install_progress = 0;
    studio.install_total = engine.archive_size;
    studio.installing = true;
    studio.install_failed = false;
    studio.pending_action = Some(Job::start(ActionKind::Install));
    studio.status = Notice::info(format!("Downloading {}...", engine.engine_id));
    studio.toasts.busy(
        "Installing engine",
        Some(format!("Downloading {}", engine.engine_id)),
    );
    let root = studio.portable_root.clone();
    let engine_id = engine.engine_id.clone();
    Task::perform(
        async move {
            let result = match tokio::task::spawn_blocking(move || {
                catalog::install_with_cancel(&root, &engine, counter, cancel)
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(format!("install task failed: {error}")),
            };
            (engine_id, result)
        },
        |(engine_id, result)| Message::EngineInstalled { engine_id, result },
    )
}

fn selected(studio: &Studio) -> Option<&EngineRelease> {
    studio
        .selected_engine
        .and_then(|index| studio.engines.get(index))
}

/// Opens a URL in the host's default browser.
fn open_url(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    let result = Command::new("explorer.exe").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let result = Command::new("xdg-open").arg(url).spawn();
    #[cfg(not(any(windows, target_os = "linux")))]
    let result = Command::new("open").arg(url).spawn();
    result.map(|_| ()).map_err(|error| error.to_string())
}

/// Returns true when an engine bundle is present with a matching manifest.
fn engine_is_installed(root: &Path, engine: &EngineRelease) -> bool {
    let path = reims_engine_mgr::engine_dir(root, &engine.engine_id).join("manifest.json");
    load_json::<EngineManifest>(&path).is_ok_and(|manifest| manifest.engine_id == engine.engine_id)
}

/// Returns true when the selected engine is fully installed and usable.
fn engine_ready(studio: &Studio) -> bool {
    !studio.installing
        && selected(studio).is_some_and(|engine| {
            studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str())
                && engine_is_installed(&studio.portable_root, engine)
        })
}

/// Whether this VM's QEMU process is still alive.
///
/// `reims-ctl` owns the VM and does not expose a TCP QMP port: it starts QEMU
/// with `-qmp unix:<vm dir>/qmp.sock,...` and records the spawned pid in
/// `<vm dir>/qemu.pid`. The pidfile is the VM-specific liveness signal; the
/// legacy TCP probe stays as a fallback for engines that still publish QMP on
/// the port from `settings.toml`. Replacing a running engine's binaries
/// underneath it would corrupt the session, as upstream's `reims-ctl update`
/// also refuses to do.
fn vm_is_running(studio: &Studio) -> bool {
    #[cfg(test)]
    if let Some(result) = studio.vm_liveness_override {
        return result;
    }
    let vm_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
    if let Ok(raw) = std::fs::read_to_string(vm_dir.join("qemu.pid"))
        && let Ok(pid) = raw.trim().parse::<u32>()
        && reims_platform::qemu_process_is_alive(pid)
    {
        return true;
    }
    let Ok(port) = studio.qmp_port.trim().parse::<u16>() else {
        return false;
    };
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        constants::VM_STATUS_TIMEOUT,
    )
    .is_ok()
}

/// Path of the QMP socket `reims-ctl` gives this VM's QEMU process.
fn vm_qmp_socket(studio: &Studio) -> PathBuf {
    crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name).join("qmp.sock")
}

/// Stable signature of all non-passing Doctor findings.
fn warning_signature(report: &PreflightReport) -> Option<String> {
    let mut codes: Vec<String> = report
        .findings
        .iter()
        .filter(|finding| finding.level != Level::Ok)
        .map(|finding| format!("{}:{}", finding.code, finding.message))
        .collect();
    if codes.is_empty() {
        return None;
    }
    codes.sort();
    Some(codes.join("|"))
}

/// Records the duration of the most recent action of a given kind and returns
/// the id of its completion toast, so callers can retitle it with a better
/// result message.
fn finish_action(studio: &mut Studio, kind: ActionKind, outcome: ActionResult) -> u64 {
    let elapsed_ms = match studio.pending_action.take() {
        Some(job) if job.kind == kind => job.elapsed_ms(),
        // An idle load measures nothing, and another action's job is not this
        // action's clock, so both record zero.
        _ => Load::<()>::Idle
            .elapsed()
            .map_or(0, |elapsed| elapsed.as_millis()),
    };
    studio.last_action = Some(ActionFeedback {
        kind,
        elapsed_ms,
        ok: outcome == ActionResult::Succeeded,
    });
    let load = match outcome {
        ActionResult::Succeeded => Load::Ready(format!("Completed in {elapsed_ms} ms")),
        ActionResult::Failed => Load::Failed(studio.status.text.clone()),
    };
    studio.toasts.finish(load, kind.label())
}

/// Returns whether a setup step may advance and why it may not.
fn can_continue(studio: &Studio, step: SetupStep) -> (bool, &'static str) {
    match step {
        SetupStep::Welcome => (true, ""),
        SetupStep::Doctor
            if studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == ActionKind::Doctor) =>
        {
            (false, "Host checks are still running.")
        }
        SetupStep::Doctor => match &studio.preflight {
            None => (false, "Run the host checks first."),
            Some(report) if report.has_blocker() => (false, "Fix the blocking checks first."),
            Some(report) => match warning_signature(report) {
                Some(signature)
                    if studio.warning_signature.as_deref() != Some(signature.as_str()) =>
                {
                    (false, "Acknowledge the advisory findings to continue.")
                }
                _ => (true, ""),
            },
        },
        SetupStep::Engine => {
            if engine_ready(studio) {
                (true, "")
            } else {
                (false, "Download and install the selected engine first.")
            }
        }
        SetupStep::Configure => {
            if studio.vm_created {
                (true, "")
            } else if studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == ActionKind::Vm)
            {
                (false, "Creating the VM...")
            } else {
                let version = studio.macos_version.trim();
                let version_ok = !version.is_empty()
                    && selected(studio)
                        .is_some_and(|engine| catalog::supports_macos(engine, version));
                if version_ok && vm_config(studio).is_ok() {
                    (true, "")
                } else {
                    (false, "Finish the guest settings before continuing.")
                }
            }
        }
        SetupStep::Install => {
            if matches!(studio.installer, InstallerState::Downloading(_)) {
                (false, "Preparing the macOS installer...")
            } else if studio.pending_action.is_some() {
                (false, "Starting the VM...")
            } else if !studio.installer.ready() {
                (
                    false,
                    "Installer failed. Press Retry installer to try again.",
                )
            } else if !studio.vm_launched {
                (false, "Waiting for QEMU to start...")
            } else if studio.vm_launch_error.is_some() {
                (
                    false,
                    "The VM failed to start. Press Start VM to try again.",
                )
            } else {
                (true, "")
            }
        }
    }
}

/// The VM text fields of the wizard, parsed into a validated [`VmConfig`].
///
/// `vm_config`, the background creation job and the inspector all read the
/// same four fields, so the parsing lives here once.
struct VmForm<'a> {
    name: &'a str,
    ram: &'a str,
    vcpus: &'a str,
    resolution: &'a str,
}

impl VmForm<'_> {
    /// Parses and validates the form without touching the disk.
    fn config(&self) -> AppResult<VmConfig> {
        let ram = self
            .ram
            .parse::<u64>()
            .map_err(|error| AppError::Invalid(format!("invalid RAM: {error}")))?;
        let vcpus = self
            .vcpus
            .parse::<u32>()
            .map_err(|error| AppError::Invalid(format!("invalid vCPU count: {error}")))?;
        let (width, height) = self
            .resolution
            .split_once('x')
            .ok_or_else(|| AppError::Invalid(String::from("resolution must be WIDTHxHEIGHT")))?;
        let mut config = VmConfig::new(self.name.to_owned());
        config.ram_mib = ram;
        config.vcpus = vcpus;
        config.resolution.width = width
            .parse()
            .map_err(|_| AppError::Invalid(String::from("invalid width")))?;
        config.resolution.height = height
            .parse()
            .map_err(|_| AppError::Invalid(String::from("invalid height")))?;
        config.validate()?;
        Ok(config)
    }
}

/// Builds a validated VM config without writing anything to disk.
fn vm_config(studio: &Studio) -> AppResult<VmConfig> {
    VmForm {
        name: &studio.vm_name,
        ram: &studio.ram,
        vcpus: &studio.vcpus,
        resolution: &studio.resolution,
    }
    .config()
}

impl Studio {
    /// Replaces the status line and appends the same text to the log.
    ///
    /// `push_log` respects the paused state, so a paused log keeps its lines
    /// while the footer still shows the new status.
    fn notify(&mut self, tone: Tone, text: impl Into<String>) {
        let text = text.into();
        self.status = Notice::with_tone(tone, text.clone());
        self.push_log(text);
    }

    /// Appends a log line unless the user paused the live view.
    fn push_log(&mut self, line: impl Into<String>) {
        if !self.paused {
            self.logs.push(line);
        }
    }
}

/// The two local TCP ports the launcher parses from the settings form.
///
/// Only the numeric form lives here; the form keeps the raw strings so a typo
/// stays visible in its field instead of being replaced by a default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ports {
    bridge: u16,
    qmp: u16,
}

impl Ports {
    /// Parses both fields, keeping the messages shown next to the form.
    fn parse(bridge: &str, qmp: &str) -> AppResult<Self> {
        let bridge = bridge
            .parse::<u16>()
            .map_err(|_| AppError::Invalid(String::from("bridge port must be a number")))?;
        let qmp = qmp
            .parse::<u16>()
            .map_err(|_| AppError::Invalid(String::from("QMP port must be a number")))?;
        Ok(Self { bridge, qmp })
    }
}

fn save_settings(studio: &Studio) -> AppResult<()> {
    let ports = Ports::parse(&studio.bridge_port, &studio.qmp_port)?;
    let mut settings = StudioSettings::for_host(HostOs::current());
    settings.channel = studio.channel;
    settings.bridge_port = ports.bridge;
    settings.qmp_port = ports.qmp;
    settings.gpu_select = studio.gpu_select.trim().to_owned();
    settings.validate()?;
    fsutil::write_toml(&studio.portable_root.join("settings.toml"), &settings)
}

/// Human progress line for a toast, e.g. `42% · 1 MiB / 3 MiB`.
fn progress_detail(done: u64, total: u64) -> String {
    done.saturating_mul(100).checked_div(total).map_or_else(
        || format!("{} downloaded", size(done)),
        |percent| format!("{percent}% · {} / {}", size(done), size(total)),
    )
}

/// Finds OVMF code in either bundle layout: beside the binaries or under `guest/`.
pub(crate) fn bundle_ovmf_code(bundle: &Path) -> Option<PathBuf> {
    ["firmware/OVMF_CODE.fd", "firmware/guest/OVMF_CODE.fd"]
        .into_iter()
        .map(|relative| bundle.join(relative))
        .find(|path| path.is_file())
}

/// Path of a VM's contract file.
fn vm_toml(root: &Path, name: &str) -> PathBuf {
    root.join("vms").join(name).join("vm.toml")
}

/// Reads a VM contract from disk; boot, save and the catalog actions all go
/// through this one conversion.
fn read_vm_config(root: &Path, name: &str) -> AppResult<VmConfig> {
    Ok(load_toml(&vm_toml(root, name))?)
}

/// Reads `vms/<name>/vm.toml` for the inspector, or `None` when absent.
fn load_vm_config(root: &Path, name: &str) -> Option<VmConfig> {
    read_vm_config(root, name).ok()
}

/// Whether the toast store currently wants ~60 fps redraws.
///
/// Kept separate from [`subscription`] so the rule is testable without an iced
/// runtime: animation frames are only useful while a spinner is on screen.
fn animation_frames_needed(store: &Store) -> bool {
    store.needs_animation()
}

/// Whether periodic work needs the fast (250 ms) tick right now.
///
/// Every tick rebuilds the whole view and, on the tiny-skia software
/// renderer, re-rasters the entire window — at 4 fps idle that measurably
/// janks scrolling and burns CPU for nothing. While the VM runs (clipboard
/// sync, live meters, preview) or any progress is in flight the fast tick
/// stays; otherwise the tick relaxes to one second and the periodic gates
/// in the tick handler divide by a smaller factor to keep their cadence.
pub(crate) fn needs_fast_tick(studio: &Studio) -> bool {
    studio.vm_launched
        || studio.installing
        || matches!(studio.installer, InstallerState::Downloading(_))
        || studio.suspend_busy
        || studio.compacting
        || studio.update_state.is_downloading()
        || studio.pending_action.is_some()
}

fn subscription(studio: &Studio) -> Subscription<Message> {
    // The tick drives toast expiry and live progress. Its cadence adapts:
    // fast while anything is live, relaxed while idle (see needs_fast_tick).
    let interval = if needs_fast_tick(studio) {
        constants::TICK
    } else {
        std::time::Duration::from_secs(1)
    };
    let tick = iced::time::every(interval).map(|_| Message::Tick);
    // Files dropped on the window land in the guest's shared folder.
    let drops = iced::window::events().filter_map(|(_id, event)| match event {
        iced::window::Event::FileDropped(path) => Some(Message::FileDropped(path)),
        _ => None,
    });
    // The window closes only through this message (see `window_settings`):
    // the handler minimizes to the tray or exits for real.
    let closes = iced::window::close_requests().map(Message::WindowCloseRequested);
    let mut subscriptions = vec![tick, drops, closes];
    // ~60 fps: the toast's canvas spinner follows these full redraws, so the
    // stream only exists while a toast actually animates — or while the
    // update card's progress ring is downloading.
    if animation_frames_needed(&studio.toasts) || studio.update_state.is_downloading() {
        subscriptions
            .push(iced::time::every(constants::ANIMATION_TICK).map(|_| Message::AnimationTick));
    }
    Subscription::batch(subscriptions)
}

/// Captures the UI state a VM creation needs before moving to a worker task.
fn vm_create_job(studio: &Studio) -> AppResult<VmCreateJob> {
    let engine_id = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
        .ok_or_else(|| AppError::Invalid(String::from("no installed engine selected")))?;
    Ok(VmCreateJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        ram: studio.ram.clone(),
        vcpus: studio.vcpus.clone(),
        resolution: studio.resolution.clone(),
        token: studio.bridge_token.clone(),
        bridge_port: studio.bridge_port.clone(),
        engine_id,
    })
}

fn create_vm(job: &VmCreateJob) -> AppResult<VmConfig> {
    let config = VmForm {
        name: &job.name,
        ram: &job.ram,
        vcpus: &job.vcpus,
        resolution: &job.resolution,
    }
    .config()?;

    let vm_dir = job.root.join("vms").join(&config.name);
    std::fs::create_dir_all(&vm_dir).map_err(AppError::io)?;
    fsutil::write_toml(&vm_dir.join("vm.toml"), &config)?;
    // The bridge token is written here so the install step can inject it into
    // the guest LaunchAgent later.
    std::fs::write(vm_dir.join("bridge.token"), job.token.as_bytes()).map_err(AppError::io)?;
    provision_vm(&job.root, &job.engine_id, &config)?;
    prepare_guest_agent(&job.root, &job.token, &job.bridge_port)?;
    Ok(config)
}

/// Applies the host-side OpenCore settings right after VM creation, off the
/// UI thread. This is the same write [`set_vm_settings`] performs, without
/// needing the app state, so a failure here never fails the VM creation.
fn apply_host_settings_sync(root: &Path, name: &str) -> Result<(), String> {
    let mut config = read_vm_config(root, name).map_err(|error| error.to_string())?;
    config.scan_policy = constants::SCAN_POLICY;
    config.validate().map_err(|error| error.to_string())?;
    fsutil::write_toml(&vm_toml(root, name), &config).map_err(|error| error.to_string())
}

/// Guest kexts in the order `set.toml` declares them, which is OpenCore's
/// Kernel > Add order. Falls back to alphabetical order for older bundles.
fn kexts_in_order(guest: &Path) -> AppResult<Vec<PathBuf>> {
    let set = guest.join("set.toml");
    let mut names = Vec::new();
    if let Ok(text) = std::fs::read_to_string(&set) {
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("BundlePath = \"")
                && let Some((name, _)) = value.split_once('"')
            {
                names.push(name.to_owned());
            }
        }
    }
    if !names.is_empty() {
        let ordered = names
            .into_iter()
            .map(|name| guest.join(name))
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        if !ordered.is_empty() {
            return Ok(ordered);
        }
    }
    let mut kexts = std::fs::read_dir(guest)
        .map_err(|error| AppError::Task(format!("cannot list guest kexts: {error}")))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.extension().is_some_and(|ext| ext == "kext"))
        .collect::<Vec<_>>();
    kexts.sort();
    Ok(kexts)
}

const GUEST_AGENT_PLIST: &str = include_str!("../../../guest-agent/reims-clip-agent.plist");
const GUEST_AGENT_SCRIPT: &str = include_str!("../../../guest-agent/clip-agent.sh");

/// Writes the guest agent files into the bridge's share folder. The guest
/// fetches them over the existing HTTP bridge (the bundled QEMU has no 9p).
fn prepare_guest_agent(root: &Path, token: &str, bridge_port: &str) -> AppResult<()> {
    let share = root.join("share");
    std::fs::create_dir_all(&share).map_err(AppError::io)?;
    let agent = GUEST_AGENT_SCRIPT.replace("REPLACE_WITH_SLIRP_GATEWAY", constants::SLIRP_GATEWAY);
    let plist = GUEST_AGENT_PLIST
        .replace("REPLACE_WITH_GENERATED_TOKEN", token.trim())
        .replace(
            &format!("<string>{}</string>", constants::DEFAULT_BRIDGE_PORT),
            &format!("<string>{bridge_port}</string>"),
        );
    let install = format!(
        "#!/bin/sh\n\
         set -eu\n\
         base=http://{}:{}\n\
         token={}\n\
         mkdir -p \"$HOME/Library/LaunchAgents\" /usr/local/bin\n\
         curl -fsS -H \"Authorization: Bearer $token\" \"$base/files/clip-agent.sh\" -o /usr/local/bin/reims-clip-agent.sh\n\
         chmod +x /usr/local/bin/reims-clip-agent.sh\n\
         curl -fsS -H \"Authorization: Bearer $token\" \"$base/files/reims-clip-agent.plist\" -o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         launchctl unload \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\" 2>/dev/null || true\n\
         launchctl load \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         echo 'Reims clipboard agent installed.'\n",
        constants::SLIRP_GATEWAY,
        bridge_port,
        token.trim()
    );
    for (name, content) in [
        ("reims-clip-agent.plist", plist.as_str()),
        ("clip-agent.sh", agent.as_str()),
        ("install.sh", install.as_str()),
    ] {
        std::fs::write(share.join(name), content).map_err(AppError::io)?;
    }
    Ok(())
}

/// Starts the guest bridge inside the launcher process.
///
/// The bridge is a library in this workspace, not a separate binary that must
/// be packaged next to the launcher. Reims-Go uses the same in-process model:
/// the guest only needs an HTTP endpoint on loopback, so a child process adds
/// a packaging failure mode without adding isolation.
/// Copies one dropped file or folder into `<share>/incoming`, timestamped so
/// repeated drops of the same name never overwrite each other.
///
/// # Errors
///
/// Returns a human-readable reason when the source is missing or cannot be
/// copied.
pub(crate) fn copy_dropped_file(source: &Path, share_dir: &Path) -> Result<String, String> {
    if !source.exists() {
        return Err(format!("{} no longer exists", source.display()));
    }
    let incoming = share_dir.join("incoming");
    std::fs::create_dir_all(&incoming)
        .map_err(|error| format!("cannot create the incoming folder: {error}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let file_name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("dropped"));
    let mut destination = incoming.join(format!("{stamp}-{file_name}"));
    let mut collision = 2;
    while destination.exists() {
        destination = incoming.join(format!("{stamp}-{collision}-{file_name}"));
        collision += 1;
    }
    let count = copy_recursive(source, &destination)?;
    Ok(match count {
        1 => String::from("1 file copied to ReimsShare/incoming"),
        _ => format!("{count} files copied to ReimsShare/incoming"),
    })
}

fn copy_recursive(source: &Path, destination: &Path) -> Result<u64, String> {
    let metadata = std::fs::metadata(source)
        .map_err(|error| format!("cannot read {}: {error}", source.display()))?;
    if metadata.is_dir() {
        std::fs::create_dir_all(destination)
            .map_err(|error| format!("cannot create {}: {error}", destination.display()))?;
        let mut count = 0;
        let entries = std::fs::read_dir(source)
            .map_err(|error| format!("cannot list {}: {error}", source.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot list the dropped folder: {error}"))?;
            count += copy_recursive(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(count)
    } else {
        std::fs::copy(source, destination)
            .map(|_| 1)
            .map_err(|error| format!("cannot copy {}: {error}", source.display()))
    }
}

pub(crate) fn start_bridge(studio: &mut Studio) -> Task<Message> {
    if studio.bridge_stop.is_some() {
        return Task::none();
    }
    let Ok(port) = studio.bridge_port.trim().parse::<u16>() else {
        studio.push_log("guest bridge not started: bridge port is invalid");
        return Task::none();
    };
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    let config = reims_guest_bridge::BridgeConfig::new(
        port,
        token.trim(),
        studio.portable_root.join("share"),
    );
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    studio.bridge_stop = Some(stop);
    studio.bridge_healthy = true;
    studio.push_log("guest bridge service started in the launcher process");
    Task::perform(
        async move {
            let server = reims_guest_bridge::serve(config);
            tokio::select! {
                result = server => result.map_err(|error| error.to_string()),
                // The receiver is dropped when the VM stops; the server then
                // exits and the task reports a clean shutdown.
                _ = stopped => Ok(()),
            }
        },
        Message::BridgeExited,
    )
}

fn stop_bridge(studio: &mut Studio) {
    if let Some(stop) = studio.bridge_stop.take() {
        // The receiver may already be gone when the server failed to bind.
        // Its exit is reported through BridgeExited either way.
        let _ = stop.send(());
        studio.bridge_healthy = false;
        studio.clipboard_pending = false;
    }
}

/// Pushes host clipboard text to the guest through the loopback bridge.
fn post_clipboard(port: u16, token: &str, text: &str) -> Result<(), String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}/clipboard");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| format!("bridge clipboard write failed: {error}"))
}

/// Reads the current guest clipboard text through the loopback bridge.
fn guest_clipboard_task(port: u16, token: String) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
                let url = format!("http://127.0.0.1:{port}/clipboard");
                let mut response = agent
                    .get(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .call()
                    .map_err(|error| format!("bridge clipboard read failed: {error}"))?;
                response
                    .body_mut()
                    .read_to_string()
                    .map_err(|error| format!("bridge clipboard body failed: {error}"))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::GuestClipboardRead,
    )
}

/// Uses the bundled reims-util to create OpenCore/OVMF for the VM, then the
/// bundled qemu-img to make its thin system disk. Mirrors upstream
/// install-ctl.sh: CI only compiles tools, the launcher does setup work.
fn provision_vm(root: &Path, engine_id: &str, config: &VmConfig) -> AppResult<()> {
    let bundle = reims_engine_mgr::engine_dir(root, engine_id);
    let vm_dir = reims_engine_mgr::vm_dir(root, &config.name);
    let util = tool(root, engine_id, Tool::ReimsUtil);
    if util.is_file() {
        let mut command = Command::new(&util);
        set_portable_env(&mut command, root);
        command
            .current_dir(&vm_dir)
            .args(["opencore", "-o", "OpenCore.qcow2"]);
        let guest = bundle.join("firmware").join("guest");
        for kext in kexts_in_order(&guest)? {
            command.arg("--add-kext").arg(kext);
        }
        let output = command
            .output()
            .map_err(|error| AppError::Task(format!("cannot run reims-util: {error}")))?;
        if !output.status.success() {
            return Err(AppError::Task(format!(
                "reims-util opencore failed: {}",
                output::stderr(&output)
            )));
        }
        // The adapter resolves OVMF_CODE.fd inside the engine bundle.
        std::fs::copy(
            vm_dir.join("OVMF_CODE.fd"),
            bundle.join("firmware").join("OVMF_CODE.fd"),
        )
        .map_err(AppError::io)?;
    } else {
        // Older bundles/tests may ship the generated files directly.
        for name in ["OpenCore.qcow2", "OVMF_VARS.fd"] {
            let source = bundle.join("firmware").join(name);
            if !source.is_file() {
                return Err(AppError::Invalid(format!(
                    "engine bundle is missing firmware/{name}"
                )));
            }
            // Reprovisioning an existing VM (engine switch) must not reset
            // its firmware variables; only a fresh VM needs the bundle copy.
            // OpenCore always refreshes so the new engine's kexts apply.
            let destination = vm_dir.join(name);
            if name != "OVMF_VARS.fd" || !destination.exists() {
                std::fs::copy(&source, destination).map_err(AppError::io)?;
            }
        }
    }
    std::fs::write(vm_dir.join("engine.id"), engine_id).map_err(AppError::io)?;
    // The system disk is user data once created: engine switches reprovision
    // firmware and OpenCore, never the disk. Only a fresh VM gets a new one.
    let disk = vm_dir.join("disk.qcow2");
    if disk.exists() {
        return Ok(());
    }
    let img = tool(root, engine_id, Tool::QemuImg);
    if img.is_file() {
        let output = Command::new(&img)
            .args(["create", "-f", "qcow2"])
            .arg(&disk)
            .arg(constants::SYSTEM_DISK_SIZE)
            .output()
            .map_err(|error| AppError::Task(format!("cannot create system disk: {error}")))?;
        if !output.status.success() {
            return Err(AppError::Task(format!(
                "cannot create system disk: {}",
                output::stderr(&output)
            )));
        }
    } else {
        std::fs::write(&disk, b"").map_err(AppError::io)?;
    }
    Ok(())
}

/// Runs an elevated fix off the UI thread. The UAC/pkexec prompt can wait for
/// the user indefinitely; blocking `update()` on it froze the whole app.
fn apply_fix_task(fix: host_setup::HostFix) -> Task<Message> {
    let label = fix.title.clone();
    let restart = fix.restart;
    let os = HostOs::current();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || host_setup::apply(os, &fix)).await {
                Ok(result) => result,
                Err(error) => Err(format!("fix task failed: {error}")),
            }
        },
        move |result| Message::FixApplied {
            label: label.clone(),
            result,
            restart,
        },
    )
}

/// Applies the fix attached to a Doctor finding, where the user sees it.
fn apply_doctor_fix(studio: &mut Studio, code: &str) -> Task<Message> {
    let fix = studio
        .host_fixes
        .iter()
        .find(|fix| fix.code == code)
        .cloned();
    if let Some(fix) = fix {
        studio.fix_busy = true;
        studio.status = Notice::info(format!(
            "Applying {} — your OS will ask for administrator rights.",
            fix.title
        ));
        return apply_fix_task(fix);
    }
    studio.status = match code {
        "virtualization" => Notice::warning(
            "Enable VT-x or AMD-V in the PC's firmware (BIOS/UEFI) setup, save and restart. This cannot be changed from Windows.",
        ),
        "vulkan" => Notice::warning(
            "Install your GPU driver's Vulkan runtime (or the Vulkan SDK tools for diagnostics). A GPU is required for the guest's window.",
        ),
        _ => Notice::info("This finding has no automatic fix; follow its description."),
    };
    Task::none()
}

/// Ejects the installer after macOS has been installed (upstream `reims-ctl eject`).
fn apply_post_install(studio: &mut Studio) -> AppResult<()> {
    set_vm_settings(studio, Some(false))?;
    if studio.installer_kind == InstallerKind::Offline {
        // The offline install starts with the network off; bring it back once
        // the installer is out, as upstream's `eject` guidance says. The eject
        // itself has already succeeded, so a failure here is logged only.
        let network = CtlClient::for_studio(studio)
            .and_then(|client| client.run(&["set", &studio.vm_name, "--network", "true"]));
        if let Err(error) = network {
            studio.push_log(format!("guest network not restored: {error}"));
        }
    }
    Ok(())
}

fn set_vm_settings(studio: &mut Studio, installer_attached: Option<bool>) -> AppResult<()> {
    let path = vm_toml(&studio.portable_root, &studio.vm_name);
    let mut config = read_vm_config(&studio.portable_root, &studio.vm_name)?;
    config.scan_policy = constants::SCAN_POLICY;
    if let Some(value) = installer_attached {
        config.installer_attached = value;
    }
    config.validate()?;
    fsutil::write_toml(&path, &config)?;
    studio.vm_config = Some(config);
    Ok(())
}

/// Maps the wizard's macOS version to a `reims-util online-installer` version.
fn installer_version(version: &str) -> String {
    let value = version.trim().to_ascii_lowercase();
    let value = value.strip_prefix("macos").unwrap_or(&value).trim();
    let major = value.split('.').next().unwrap_or(value);
    let slug = match major {
        "26" => "tahoe",
        "15" => "sequoia",
        "14" => "sonoma",
        "13" => "ventura",
        "12" => "monterey",
        "11" => "big-sur",
        "10" if value.starts_with("10.15") => "catalina",
        _ if value.is_empty() => "latest",
        _ => value,
    };
    slug.to_owned()
}

/// Starts the automatic installer download on a background task so the GUI
/// stays responsive while Apple's recovery image is fetched and converted.
fn prepare_installer_task(studio: &mut Studio) -> Task<Message> {
    studio.status = Notice::info(format!(
        "Downloading the macOS {} installer...",
        studio.macos_version
    ));
    studio.installer = InstallerState::Downloading(studio.status.text.clone());
    studio.toasts.busy(
        "Preparing macOS installer",
        Some(String::from("Starting download...")),
    );
    studio.installer_done = Arc::new(AtomicU64::new(0));
    studio.installer_total = Arc::new(AtomicU64::new(0));
    studio.installer_progress = 0;
    studio.installer_total_value = 0;
    let done_counter = studio.installer_done.clone();
    let total_counter = studio.installer_total.clone();
    let engine_id = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()));
    let (util, img) = match engine_id {
        Some(id) => (
            Some(tool(&studio.portable_root, &id, Tool::ReimsUtil)),
            Some(tool(&studio.portable_root, &id, Tool::QemuImg)),
        ),
        None => (None, None),
    };
    let version = installer_version(&studio.macos_version);
    let full_version = studio.macos_version.clone();
    let kind = studio.installer_kind;
    let custom = studio.installer_source.clone();
    let installers = studio.portable_root.join("installers");
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    Task::perform(
        async move {
            let outcome = tokio::task::spawn_blocking(move || {
                let (Some(util), Some(img)) = (util, img) else {
                    return Err(String::from("no engine selected for the installer"));
                };
                prepare_installer_sync(InstallerJob {
                    util: &util,
                    img: &img,
                    kind,
                    version: &version,
                    full_version: &full_version,
                    custom: &custom,
                    installers: &installers,
                    vm_dir: &vm_dir,
                    done: &done_counter,
                    total: &total_counter,
                })
            })
            .await;
            match outcome {
                Ok(result) => result,
                Err(error) => Err(format!("installer task failed: {error}")),
            }
        },
        Message::InstallerPrepared,
    )
}

/// Downloads Apple's recovery image with the bundled `reims-util`, then makes
/// the raw `installer.img` QEMU attaches. Mirrors `reims-ctl`'s `create` flow.
struct InstallerJob<'a> {
    util: &'a Path,
    img: &'a Path,
    kind: InstallerKind,
    version: &'a str,
    full_version: &'a str,
    custom: &'a str,
    installers: &'a Path,
    vm_dir: &'a Path,
    done: &'a AtomicU64,
    total: &'a AtomicU64,
}

/// Runs `reims-util --json` to completion, forwarding progress and returning
/// the image path from its final `done` event.
fn run_with_progress(
    command: &mut Command,
    done: &AtomicU64,
    total: &AtomicU64,
) -> Result<PathBuf, String> {
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run reims-util: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| String::from("cannot read reims-util progress"))?;
    let mut image = None;
    let mut failure = None;
    for line in std::io::BufReader::new(stdout).lines() {
        let line = line.map_err(|error| format!("cannot read reims-util output: {error}"))?;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match value.get("event").and_then(serde_json::Value::as_str) {
            Some("progress") => {
                if let Some(value) = value.get("done").and_then(serde_json::Value::as_u64) {
                    done.store(value, Ordering::Relaxed);
                }
                if let Some(value) = value.get("total").and_then(serde_json::Value::as_u64) {
                    total.store(value, Ordering::Relaxed);
                }
            }
            Some("done") => {
                image = value
                    .get("result")
                    .and_then(|result| result.get("image"))
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from);
            }
            Some("error") => {
                failure = value
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    let status = child
        .wait()
        .map_err(|error| format!("cannot wait for reims-util: {error}"))?;
    if let Some(message) = failure {
        return Err(message);
    }
    if !status.success() {
        return Err(format!("reims-util exited with {status}"));
    }
    image.ok_or_else(|| String::from("reims-util produced no installer image"))
}

fn prepare_installer_sync(job: InstallerJob<'_>) -> Result<(), String> {
    let InstallerJob {
        util,
        img,
        kind,
        version,
        full_version,
        custom,
        installers,
        vm_dir,
        done,
        total,
    } = job;
    let dst = vm_dir.join("installer.img");
    if dst.is_file() && std::fs::metadata(&dst).is_ok_and(|meta| meta.len() > 0) {
        return Ok(());
    }
    if !util.is_file() {
        return Err(String::from("engine bundle has no reims-util binary"));
    }
    let source = if kind == InstallerKind::Custom {
        let path = PathBuf::from(custom);
        if !path.is_file() {
            return Err(format!("installer image not found: {}", path.display()));
        }
        path
    } else {
        std::fs::create_dir_all(installers).map_err(|error| error.to_string())?;
        let subcommand = if kind == InstallerKind::Offline {
            "offline-installer"
        } else {
            "online-installer"
        };
        let requested = if kind == InstallerKind::Offline {
            full_version
        } else {
            version
        };
        let mut command = Command::new(util);
        set_portable_env(&mut command, installers.parent().unwrap_or(installers));
        command
            .arg("--json")
            .args([subcommand, requested])
            .arg("-o")
            .arg(installers);
        run_with_progress(&mut command, done, total)?
    };
    if !source.is_file() {
        return Err(format!("installer image not found: {}", source.display()));
    }
    let part = vm_dir.join("installer.img.part");
    if is_udif_dmg(&source)? {
        let mut convert = Command::new(img);
        convert
            .args(["convert", "-p", "-f", "dmg", "-O", "raw"])
            .arg(&source)
            .arg(&part);
        host_setup::no_console_window(&mut convert);
        let result = convert
            .output()
            .map_err(|error| format!("cannot convert the installer: {error}"))?;
        if !result.status.success() {
            return Err(format!(
                "installer conversion failed: {}",
                output::stderr(&result)
            ));
        }
    } else {
        std::fs::copy(&source, &part).map_err(|error| error.to_string())?;
    }
    std::fs::rename(&part, &dst).map_err(|error| error.to_string())
}

/// A UDIF DMG carries `koly` in its 512-byte trailer; a UDRW image is raw.
fn is_udif_dmg(path: &Path) -> Result<bool, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let length = file
        .seek(SeekFrom::End(0))
        .map_err(|error| error.to_string())?;
    if length < 512 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-512))
        .map_err(|error| error.to_string())?;
    let mut trailer = [0u8; 512];
    file.read_exact(&mut trailer)
        .map_err(|error| error.to_string())?;
    Ok(&trailer[..4] == b"koly")
}

/// Builds the full QEMU invocation, including the environment, for the current VM.
fn render_command(studio: &Studio) -> AppResult<String> {
    CtlClient::for_studio(studio)?.run(&["command", &studio.vm_name])
}

#[cfg(test)]
mod app_flow;

#[cfg(test)]
mod provision_tests {
    use super::*;

    #[test]
    fn reprovisioning_preserves_existing_disk_and_firmware_vars() {
        let root =
            std::env::temp_dir().join(format!("reims-provision-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let firmware = root.join("engines").join("win64-test-1").join("firmware");
        std::fs::create_dir_all(&firmware).expect("firmware dir");
        std::fs::write(firmware.join("OpenCore.qcow2"), b"new-opencore").expect("opencore");
        std::fs::write(firmware.join("OVMF_VARS.fd"), b"bundle-vars").expect("vars");
        let vm_dir = root.join("vms").join("testvm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("disk.qcow2"), b"installed-system").expect("disk");
        std::fs::write(vm_dir.join("OVMF_VARS.fd"), b"vm-vars").expect("vm vars");

        provision_vm(&root, "win64-test-1", &VmConfig::new("testvm")).expect("provision");

        assert_eq!(
            std::fs::read(vm_dir.join("disk.qcow2")).expect("disk"),
            b"installed-system",
            "engine switch must never recreate the system disk"
        );
        assert_eq!(
            std::fs::read(vm_dir.join("OVMF_VARS.fd")).expect("vars"),
            b"vm-vars",
            "engine switch must not reset firmware variables"
        );
        assert_eq!(
            std::fs::read(vm_dir.join("OpenCore.qcow2")).expect("opencore"),
            b"new-opencore",
            "OpenCore still refreshes from the new bundle"
        );

        // create_vm makes the VM directory before provisioning; mirror that.
        std::fs::create_dir_all(root.join("vms").join("freshvm")).expect("fresh vm dir");
        provision_vm(&root, "win64-test-1", &VmConfig::new("freshvm")).expect("provision");
        assert!(
            root.join("vms").join("freshvm").join("disk.qcow2").exists(),
            "a fresh VM still gets a system disk"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extra_args_are_read_from_both_array_and_string_records() {
        let dir = std::env::temp_dir().join(format!("reims-extra-args-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("vm.toml");

        std::fs::write(
            &path,
            "extra_args = [\"-L\", \"D:/portable macOS/engines/e1/share/qemu\"]\n",
        )
        .expect("toml");
        assert_eq!(
            read_extra_args(&path),
            "-L \"D:/portable macOS/engines/e1/share/qemu\"",
            "array form keeps the quoted -L path a resume needs"
        );

        std::fs::write(&path, "extra_args = \"-L /somewhere\"\n").expect("toml");
        assert_eq!(read_extra_args(&path), "-L /somewhere");

        assert_eq!(read_extra_args(&dir.join("missing.toml")), String::new());

        let bios = Path::new("D:/portable macOS/engines/e1/share/qemu");
        assert_eq!(
            with_share_path("", bios),
            "-L \"D:/portable macOS/engines/e1/share/qemu\""
        );
        assert_eq!(
            with_share_path("-incoming defer", bios),
            "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer"
        );
        assert_eq!(
            with_share_path(
                "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer",
                bios
            ),
            "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer",
            "an existing share path is left untouched"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adoption_requires_a_live_qemu_pid() {
        let root = std::env::temp_dir().join(format!("reims-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("dir");
        assert_eq!(adopted_vm_started_at(&root), None, "no pidfile");

        std::fs::write(root.join("qemu.pid"), "4294967295").expect("pidfile");
        assert_eq!(adopted_vm_started_at(&root), None, "dead pid");

        std::fs::write(root.join("qemu.pid"), "not-a-pid").expect("pidfile");
        assert_eq!(adopted_vm_started_at(&root), None, "garbage pidfile");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recorded_engine_id_reads_the_vm_record_when_the_bundle_exists() {
        let root =
            std::env::temp_dir().join(format!("reims-recorded-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(recorded_engine_id(&root, "vm1"), None, "no vm dir yet");

        let vm_dir = root.join("vms").join("vm1");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("engine.id"), "win64-development-test\n").expect("engine.id");
        assert_eq!(
            recorded_engine_id(&root, "vm1"),
            None,
            "a recorded id without its bundle on disk does not count"
        );

        let bundle = root.join("engines").join("win64-development-test");
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        std::fs::write(bundle.join("manifest.json"), "{}").expect("manifest");
        assert_eq!(
            recorded_engine_id(&root, "vm1").as_deref(),
            Some("win64-development-test")
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
