//! Reims Studio launcher GUI on iced 0.14.
//!
//! First launch is a sequential setup flow: welcome, host checks, engine,
//! macOS version, VM settings, installation and a final summary. After setup
//! the app opens a compact dashboard; advanced controls live in Settings.

// SAFETY scope: one environment variable is set on the main thread before any
// window or runtime thread exists; see `main`.
#![allow(unsafe_code, reason = "select the iced backend before window init")]
// The GUI must not open a terminal when launched from Explorer. Headless modes
// attach to a console explicitly in console.rs.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use iced::{Size, Subscription, Task, Theme};

use crate::ui::toast::{Kind as ToastKind, Toast};
use reims_core::contracts::{
    Channel, EngineManifest, EngineRelease, HostOs, Settings as StudioSettings, Validate, VmConfig,
    load_json, load_toml,
};
use reims_core::log::LogBuffer;
use reims_core::units::size;
use reims_engine_mgr::{DEFAULT_VM, Tool, tool};
use reims_platform::preflight::{
    Finding, Level, PreflightDoctor, PreflightInput, PreflightReport, WhpxState,
    available_memory_mib,
};
use shadcn_iced::prelude::{ApplicationExt, Mode};

use ui::theme::Notice;

const TICKS_TO_CLEAR_SENTINEL: u64 = 12;
const LOG_LINES: usize = 72;
const DEFAULT_RAM_MIB: u64 = 8192;
const POST_INSTALL_COMMAND: &str = "defaults write \"/Volumes/<Disk>/Library/Preferences/.GlobalPreferences\" METAL_ERROR_MODE -int 5";

mod catalog;
mod cli;
mod console;
mod fsutil;
mod gpu_probe;
mod host_facts;
mod host_setup;
mod ui;

fn main() -> iced::Result {
    let mut arguments = std::env::args().skip(1);
    match arguments.next().as_deref() {
        Some("--check") => {
            console::attach_for_cli();
            return headless("--check", false);
        }
        Some("--e2e") => {
            console::attach_for_cli();
            return headless("--e2e", true);
        }
        Some("--help") | Some("-h") => {
            console::attach_for_cli();
            println!("Usage: reims-studio [--check | --e2e | --help]");
            println!("  --check  verify that a built engine is visible to the launcher");
            println!("  --e2e    also verify the engine archive SHA256");
            return Ok(());
        }
        Some(other) => {
            console::attach_for_cli();
            eprintln!("Unknown option: {other}");
            std::process::exit(2);
        }
        None => {}
    }
    launch_gui()
}

fn headless(mode: &str, require_archive: bool) -> iced::Result {
    match cli::check(&portable_root(), require_archive) {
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
    std::env::var_os("REIMS_PORTABLE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn launch_gui() -> iced::Result {
    // SAFETY: this runs once on the main thread before iced creates any window
    // or executor thread, so no concurrent reader can observe the change.
    unsafe { std::env::set_var("ICED_BACKEND", "tiny-skia") };
    iced::application(boot, update, ui::view)
        .title(|_: &Studio| String::from("Reims Studio"))
        .theme(|state: &Studio| state.ui_theme.clone())
        .window(window_settings())
        .subscription(subscription)
        .shadcn_iced()
        .run()
}

fn window_settings() -> iced::window::Settings {
    iced::window::Settings {
        size: Size::new(1120.0, 760.0),
        ..iced::window::Settings::default()
    }
}

/// Top-level screen. Setup is the default on first launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Sequential setup flow.
    Setup(SetupStep),
    /// Compact home after setup.
    Dashboard,
    /// Advanced settings.
    Settings,
}

/// One step of the setup flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupStep {
    /// Explain what will happen.
    Welcome,
    /// Host and bundle checks.
    Doctor,
    /// Pick a published engine build.
    Engine,
    /// Pick the macOS version to install.
    MacOs,
    /// Name and size the VM.
    Vm,
    /// Installation checklist.
    Install,
    /// Final recap.
    Summary,
}

impl SetupStep {
    /// All steps in order.
    const ALL: [Self; 7] = [
        Self::Welcome,
        Self::Doctor,
        Self::Engine,
        Self::MacOs,
        Self::Vm,
        Self::Install,
        Self::Summary,
    ];
    /// Short titles shown above the progress bar.
    const TITLES: [&'static str; 7] = [
        "Welcome",
        "Check this PC",
        "Choose an engine",
        "macOS version",
        "Virtual machine",
        "Install macOS",
        "Done",
    ];

    fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::Doctor => 1,
            Self::Engine => 2,
            Self::MacOs => 3,
            Self::Vm => 4,
            Self::Install => 5,
            Self::Summary => 6,
        }
    }

    fn previous(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Doctor => Some(Self::Welcome),
            Self::Engine => Some(Self::Doctor),
            Self::MacOs => Some(Self::Engine),
            Self::Vm => Some(Self::MacOs),
            Self::Install => Some(Self::Vm),
            Self::Summary => Some(Self::Install),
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

/// A step-by-step explanation shown in a modal when the user asks how to fix
/// a Doctor finding. Links point at official documentation where it exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixHelp {
    pub title: &'static str,
    pub description: &'static str,
    pub steps: Vec<&'static str>,
    pub docs: Vec<(&'static str, &'static str)>,
}

pub(crate) fn fix_help(code: &str) -> FixHelp {
    match code {
        "virtualization" => FixHelp {
            title: "Enable hardware virtualization",
            description: "VT-x (Intel) or AMD-V/SVM must be on in the PC firmware. Reims Studio cannot change firmware settings for you.",
            steps: vec![
                "Save your work, then restart the PC.",
                "Enter firmware setup with Del, F2, F10 or Esc during the first boot screen.",
                "Find Advanced / CPU Configuration / Northbridge and enable Intel Virtualization Technology (VT-x) or AMD-V / SVM.",
                "Save and exit. Let Windows boot normally.",
                "Open Reims Studio again and press Re-run checks in Doctor.",
            ],
            docs: vec![
                (
                    "Microsoft: enable virtualization",
                    "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
                ),
                (
                    "Intel: VT-x support article",
                    "https://www.intel.com/content/www/us/en/support/articles/000005486/processors.html",
                ),
                ("AMD: AMD-V", "https://www.amd.com/en/support/kb/faq/cpu-vt"),
            ],
        },
        "whpx" => FixHelp {
            title: "Enable Windows Hypervisor Platform",
            description: "WHPX is the feature Windows uses to run QEMU VMs. The launcher can enable it, but Windows will ask for administrator rights and a restart is required.",
            steps: vec![
                "Press Apply fix under this finding.",
                "Confirm the Windows administrator (UAC) prompt. Reims Studio never elevates silently.",
                "When the launcher offers Restart PC, click it twice to confirm, or restart Windows yourself.",
                "After the restart, open Reims Studio and press Re-run checks.",
            ],
            docs: vec![
                (
                    "Microsoft: WHPX API overview",
                    "https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/hypervisor-platform",
                ),
                (
                    "Microsoft: enable Hyper-V",
                    "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
                ),
                (
                    "Upstream install.ps1 (reference)",
                    "https://github.com/steelbrain/reims-vgpu/blob/master/scripts/install.ps1",
                ),
            ],
        },
        "vulkan" => FixHelp {
            title: "Install a Vulkan-capable GPU driver",
            description: "The guest renders through your GPU's Vulkan driver. Without it the VM has nothing to draw on.",
            steps: vec![
                "Install the latest driver from NVIDIA, AMD or Intel for your GPU.",
                "Reboot if the installer asks for it.",
                "Optional: install the Vulkan SDK to get vulkaninfo, which lets Doctor list your GPUs.",
                "Press Re-run checks in Doctor. A missing vulkaninfo tool alone is no longer an error.",
            ],
            docs: vec![
                ("Khronos: Vulkan SDK", "https://vulkan.lunarg.com/sdk/home"),
                ("Vulkan hardware database", "https://vulkan.gpuinfo.org/"),
                (
                    "Upstream install-ctl.sh (reference)",
                    "https://github.com/steelbrain/reims-vgpu/blob/master/scripts/install-ctl.sh",
                ),
            ],
        },
        _ => FixHelp {
            title: "How to fix this finding",
            description: "This check needs a change outside the launcher. Follow the description shown with the finding.",
            steps: vec![
                "Read the finding text above carefully.",
                "Apply the recommended change on the host.",
                "Press Re-run checks in Doctor to verify the result.",
            ],
            docs: vec![(
                "Upstream installer scripts",
                "https://github.com/steelbrain/reims-vgpu/tree/master/scripts",
            )],
        },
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
    channel: Channel,
    bridge_token: String,
    stage: Stage,
    engines: Vec<EngineRelease>,
    selected_engine: Option<usize>,
    catalog_state: CatalogState,
    preflight: Option<PreflightReport>,
    warning_signature: Option<String>,
    pending_action: Option<(ActionKind, Instant)>,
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
    /// Show the mandatory Recovery checklist when entering the install step.
    install_guide: bool,
    vm_launched: bool,
    vm_launch_error: Option<String>,
    /// Last QMP status reply for the running VM.
    vm_status: Option<String>,
    /// State of the automatic macOS installer download and conversion.
    installer: InstallerState,
    installer_kind: InstallerKind,
    installer_source: String,
    installer_done: Arc<AtomicU64>,
    installer_total: Arc<AtomicU64>,
    installer_progress: u64,
    installer_total_value: u64,
    /// Host-side guest bridge process, started with the VM.
    bridge_child: Option<std::process::Child>,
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
    /// Modal explanation currently open.
    fix_help: Option<FixHelp>,
    /// An elevated fix is running off the UI thread.
    fix_busy: bool,
    installed_engine_id: Option<String>,
    installing: bool,
    install_failed: bool,
    install_cancel: Arc<AtomicBool>,
    install_counter: Arc<AtomicU64>,
    install_progress: u64,
    install_total: u64,
    status: Notice,
    toasts: Vec<Toast>,
    toast_seq: u64,
    busy_toast: Option<u64>,
    logs: LogBuffer,
    log_page: usize,
    paused: bool,
    /// Host memory available to VMs, measured by the last Doctor run.
    host_available_mib: Option<u64>,
    /// Cached `vm.toml` so rendering never touches the disk.
    vm_config: Option<VmConfig>,
    /// Current shadcn theme, cloned into iced's theme closure.
    ui_theme: Theme,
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
    /// Path of a user-supplied installer image.
    InstallerSource(String),
    /// Result of the automatic installer preparation.
    InstallerPrepared(Result<(), String>),
    /// Result of creating the VM on a background task.
    VmCreated(Result<VmConfig, String>),
    /// Detach the macOS installer after installation.
    EjectInstaller,
    /// Edit the Vulkan GPU selection passed to QEMU.
    GpuSelect(String),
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
    /// Open the step-by-step explanation for a finding.
    ShowFixHelp(&'static str),
    /// Close the explanation modal.
    CloseFixHelp,
    /// Acknowledge the mandatory Recovery checklist.
    CloseInstallGuide,
    /// Open an official instruction page in the browser.
    OpenDoc(String),
    /// Restart the PC, with a second click as confirmation.
    RestartHost,
    /// Gracefully stop the VM through QMP (reims-ctl stop).
    StopVm,
    /// Ask QMP for the VM's current state (reims-ctl status).
    VmStatus,
    /// Take a disk snapshot of the stopped VM (reims-ctl snapshot).
    SnapshotVm,
    /// Result of a QMP or snapshot command.
    VmCommandDone {
        /// Command label for the status line.
        what: String,
        /// Reply or error.
        result: Result<String, String>,
    },
    /// Create an arm64 VM with the bundled reims-ctl (Linux only).
    CreateArmVm,
    /// Result of the arm64 VM creation.
    ArmVmDone(Result<String, String>),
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
    /// Edit the target macOS version.
    MacVersion(String),
    /// Edit the VM name.
    VmName(String),
    /// Edit guest RAM.
    Ram(String),
    /// Edit the vCPU count.
    Vcpus(String),
    /// Edit the guest resolution.
    Resolution(String),
    /// Render the QEMU command for diagnostics.
    BuildCommand,
    /// Start the emulator for the configured VM.
    StartVm,
    /// Edit the guest bridge port.
    BridgePort(String),
    /// Edit the local QMP port.
    QmpPort(String),
    /// Persist settings.toml.
    SaveSettings,
    /// Copy the visible log page to the clipboard.
    CopyLogs,
    /// Move the log page slider.
    LogPage(f32),
    /// Pause or resume log updates.
    Pause,
    /// Close the window.
    Exit,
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
                let _ = std::fs::rename(&path, &backup);
                let settings = StudioSettings::for_host(HostOs::current());
                if let Ok(content) = toml::to_string(&settings)
                    && let Err(error) = fsutil::write_atomic(&path, content.as_bytes())
                {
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
    match toml::to_string(&settings) {
        Ok(content) => match fsutil::write_atomic(&path, content.as_bytes()) {
            Ok(()) => (settings, None),
            Err(error) => (
                settings,
                Some(Notice::error(format!("settings.toml not written: {error}"))),
            ),
        },
        Err(error) => (
            settings,
            Some(Notice::error(format!(
                "settings.toml not serialized: {error}"
            ))),
        ),
    }
}

fn boot() -> (Studio, Task<Message>) {
    let root = portable_root();
    let (settings, notice) = bootstrap_settings(&root);
    boot_from(root, settings, notice)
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
        let _ = std::fs::write(&sentinel, b"booting");
    }
    let setup_done = portable_root.join("setup_done.flag").exists();
    let bridge_token = format!("{:032x}", rand::random::<u128>());
    let mut logs = LogBuffer::new(256);
    logs.push("Reims Studio started on tiny-skia");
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
    let installed_engine_id = selected_engine.and_then(|index| {
        engine_is_installed(&portable_root, &engines[index])
            .then(|| engines[index].engine_id.clone())
    });
    let status = settings_notice.unwrap_or(status);
    let ui_theme = ui::theme_for(ui::load_theme(&portable_root));
    let vm_config = load_vm_config(&portable_root, DEFAULT_VM);
    (
        Studio {
            portable_root,
            sentinel,
            ticks: 0,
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
            install_guide: false,
            vm_launched: false,
            vm_launch_error: None,
            vm_status: None,
            installer: InstallerState::Idle,
            installer_kind: InstallerKind::Online,
            installer_source: String::new(),
            installer_done: Arc::new(AtomicU64::new(0)),
            installer_total: Arc::new(AtomicU64::new(0)),
            installer_progress: 0,
            installer_total_value: 0,
            bridge_child: None,
            restart_pending: false,
            restart_confirm: false,
            gpu_select: settings.gpu_select.clone(),
            gpus: Vec::new(),
            auto_gpu: None,
            gpu_probe_ok: false,
            host_fixes: Vec::new(),
            whpx_pending_reboot: false,
            fix_help: None,
            fix_busy: false,
            installed_engine_id,
            installing: false,
            install_failed: false,
            install_cancel: Arc::new(AtomicBool::new(false)),
            install_counter: Arc::new(AtomicU64::new(0)),
            install_progress: 0,
            install_total: 0,
            status,
            toasts: Vec::new(),
            toast_seq: 0,
            busy_toast: None,
            logs,
            log_page: 0,
            paused: false,
            host_available_mib: None,
            vm_config,
            ui_theme,
        },
        Task::none(),
    )
}

/// Runs the Doctor on a background task: the real host probes (PowerShell on
/// Windows, vulkaninfo on Linux) can take seconds and must not freeze the UI.
fn run_doctor(studio: &mut Studio) -> Task<Message> {
    studio.pending_action = Some((ActionKind::Doctor, Instant::now()));
    studio.preflight = None;
    studio.warning_signature = None;
    studio.status = Notice::info("Checking this PC...");
    studio.start_busy(
        "Checking this PC",
        Some(String::from("Probing the host, GPU and installed tools")),
        ToastKind::Loading,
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
    studio.pending_action = Some((ActionKind::Doctor, Instant::now()));
    let diagnosis = diagnose(&studio.portable_root, &studio.ram);
    finish_doctor(studio, Ok(diagnosis));
}

fn finish_doctor(studio: &mut Studio, result: Result<Diagnosis, String>) {
    match result {
        Ok(diagnosis) => {
            studio.warning_signature = None;
            studio.preflight = Some(diagnosis.report);
            studio.gpus = diagnosis.gpus;
            studio.auto_gpu = diagnosis.auto_gpu;
            studio.gpu_probe_ok = diagnosis.gpu_probe_ok;
            studio.host_fixes = diagnosis.fixes;
            studio.whpx_pending_reboot = diagnosis.whpx_pending_reboot;
            studio.host_available_mib = Some(diagnosis.available_memory_mib);
            studio
                .logs
                .push("Pre-Flight checks completed with host probes");
            finish_action(studio, ActionKind::Doctor, true);
            studio.status = Notice::info("Host checks complete. Review the results below.");
        }
        Err(error) => {
            studio.preflight = None;
            studio.warning_signature = None;
            finish_action(studio, ActionKind::Doctor, false);
            studio.status = Notice::error(error);
        }
    }
}

/// Collects real host facts, probes every ICD manifest, then adds the
/// bundle's own checks. Returns the GPU choice along with the report.
fn diagnose(root: &Path, ram: &str) -> Diagnosis {
    let os = HostOs::current();
    let engine = cli::check(root, false);
    let tools = engine.as_ref().ok().map(|value| value.engine_id.clone());
    let ctl = tools.as_ref().map(|id| tool(root, id, Tool::ReimsCtl));
    let gpu = gpu_probe::probe(ctl.as_deref());
    let facts = host_facts::collect(root);
    // On Windows this probes WHPX through PowerShell: do it once here, not
    // on every rendered frame. Calling it from `view()` froze the app.
    let planned_memory = ram.trim().parse::<u64>().ok();
    let fixes = host_setup::fixes(os, planned_memory.unwrap_or(DEFAULT_RAM_MIB));
    let auto_gpu = gpu.best();
    let nvidia = facts.nvidia
        || gpu
            .gpus
            .iter()
            .any(|device| device.label.to_ascii_lowercase().contains("nvidia"));
    let available_memory_mib = available_memory_mib();
    let input = PreflightInput {
        os,
        filesystem: facts.filesystem.clone(),
        available_memory_mib,
        virtualization_enabled: facts.virtualization_enabled,
        whpx: facts.whpx,
        color_depth: facts.color_depth,
        kernel_release: facts.kernel_release.clone(),
        kvm_accessible: facts.kvm_accessible,
        udmabuf_accessible: facts.udmabuf_accessible,
        display_available: facts.desktop_session,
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
        elevated: facts.elevated,
        cpu_vendor: facts.cpu_vendor,
        audio_enabled: true,
        wayland_nvidia: nvidia && std::env::var_os("WAYLAND_DISPLAY").is_some(),
        amd_debug_kernel: facts
            .kernel_release
            .as_deref()
            .is_some_and(|release| release.contains("debug")),
        vm_max_map_count: facts.vm_max_map_count,
        min_ttl_ms: facts.min_ttl_ms,
        nvidia_gpu: nvidia,
        planned_memory_mib: planned_memory.unwrap_or(0),
        udev_rule_present: facts.udev_rule_present,
        usb_devices_usable: facts.usb_devices_usable,
        vulkan_loader: facts.vulkan_loader || gpu.answered,
        vulkan_probed: gpu.answered || facts.vulkan_probed,
        sound_output: facts.sound_output,
        sound_input: facts.sound_input,
        desktop_session: facts.desktop_session,
        windowed_vms: count_windowed_vms(root),
    };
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
        finding
            .message
            .push_str(&format!(" It belongs to group {group}."));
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
    }
}

/// Bundled reims-util expects an MSYS2-style environment: it reads `$HOME`
/// and `$XDG_CACHE_HOME` for its pinned-asset cache. A GUI launch on Windows
/// has neither, so point every bundled tool at the portable folder.
fn set_portable_env(command: &mut Command, root: &Path) {
    command
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"));
    host_setup::no_console_window(command);
}

fn ctl_binary(root: &Path, engine_id: &str) -> PathBuf {
    tool(root, engine_id, Tool::ReimsCtl)
}

fn ctl_vm_dir(root: &Path, name: &str) -> PathBuf {
    root.join("reims-ctl").join("vms").join(name)
}

fn prepare_ctl_command(command: &mut Command, root: &Path, engine_id: &str) {
    set_portable_env(command, root);
    command.env("REIMS_CTL_UTIL", tool(root, engine_id, Tool::ReimsUtil));
    let qemu = tool(root, engine_id, Tool::Qemu);
    // reims-ctl otherwise looks for its own qemu/current install under its
    // data dir; our portable bundle keeps QEMU beside the tool.
    command.env("REIMS_CTL_QEMU", &qemu);
    command.env("REIMS_CTL__QEMU", &qemu);
    command.env("XDG_DATA_HOME", root.join("reims-ctl"));
}

/// Registers our already-provisioned disk/OpenCore/installer in reims-ctl so
/// that the bundled tool owns the authoritative QEMU command and lifecycle.
fn register_vm_with_ctl(studio: &Studio, config: &VmConfig) -> Result<(), String> {
    let engine_id = studio
        .installed_engine_id
        .as_deref()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.as_str()))
        .ok_or_else(|| String::from("no installed engine selected"))?;
    let ctl = ctl_binary(&studio.portable_root, engine_id);
    if !ctl.is_file() {
        return Err(String::from("engine bundle has no reims-ctl binary"));
    }
    let vm_dir = studio.portable_root.join("vms").join(&config.name);
    let ctl_dir = ctl_vm_dir(&studio.portable_root, &config.name);
    // Removing the directory is not enough: reims-ctl keeps a registry entry.
    // Drop it first, ignoring "not found" when this is the first registration.
    let mut forget = Command::new(&ctl);
    prepare_ctl_command(&mut forget, &studio.portable_root, engine_id);
    forget.args(["delete", &config.name, "--yes"]);
    let _ = forget.output();
    if ctl_dir.exists() {
        std::fs::remove_dir_all(&ctl_dir).map_err(|error| error.to_string())?;
    }
    std::fs::create_dir_all(ctl_dir.parent().ok_or("bad VM name")?)
        .map_err(|error| error.to_string())?;
    // reims-ctl expects OVMF_CODE.fd beside the OpenCore image.
    let bundle = reims_engine_mgr::engine_dir(&studio.portable_root, engine_id);
    let code = vm_dir.join("OVMF_CODE.fd");
    if !code.is_file()
        && let Some(bundle_code) = bundle_ovmf_code(&bundle)
    {
        std::fs::copy(&bundle_code, &code).map_err(|error| error.to_string())?;
    }
    let mut command = Command::new(&ctl);
    prepare_ctl_command(&mut command, &studio.portable_root, engine_id);
    command
        .arg("create")
        .arg(&config.name)
        .arg("--dir")
        .arg(&ctl_dir)
        .arg("--disk")
        .arg(vm_dir.join("disk.qcow2"))
        .args(["--disk-mode", "in-place"])
        .arg("--opencore")
        .arg(vm_dir.join("OpenCore.qcow2"))
        .arg("--installer")
        .arg(vm_dir.join("installer.img"))
        .args(["--cpus", &config.vcpus.to_string()])
        .args(["--memory", &format!("{}M", config.ram_mib)])
        .arg("--resolution")
        .arg(format!(
            "{}x{}",
            config.resolution.width, config.resolution.height
        ))
        .args([
            "--audio",
            "true",
            "--network",
            if studio.installer_kind == InstallerKind::Offline {
                // Upstream: an offline installer must not fetch a second copy
                // of the release while it installs.
                "false"
            } else {
                "true"
            },
        ]);
    if !studio.gpu_select.trim().is_empty() {
        command.arg("--gpu").arg(studio.gpu_select.trim());
    }
    let output = command
        .output()
        .map_err(|error| format!("cannot run reims-ctl create: {error}"))?;
    if output.status.success() {
        // Bundled QEMU keeps its BIOS ROMs in share/qemu, not in the data dir
        // reims-ctl assumes. `-L` must use forward slashes: extra_args is
        // shell-split and backslashes would be eaten.
        let bios = reims_engine_mgr::engine_dir(&studio.portable_root, engine_id)
            .join("share")
            .join("qemu");
        if bios.is_dir() {
            // extra_args is shell-split: quote the path because the portable
            // folder may contain spaces (e.g. "C:\Users\me\Documents\reims studio").
            let arg = format!("-L \"{}\"", bios.to_string_lossy().replace('\\', "/"));
            let mut set = Command::new(&ctl);
            prepare_ctl_command(&mut set, &studio.portable_root, engine_id);
            set.args(["set", &config.name, "--extra-args", &arg]);
            let result = set
                .output()
                .map_err(|error| format!("cannot set QEMU data dir: {error}"))?;
            if !result.status.success() {
                return Err(format!(
                    "reims-ctl set failed: {}",
                    String::from_utf8_lossy(&result.stderr).trim()
                ));
            }
        }
        Ok(())
    } else {
        Err(format!(
            "reims-ctl create failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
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
    studio.pending_action = Some((ActionKind::Install, Instant::now()));
    studio.status = Notice::info(format!("Downloading {}...", engine.engine_id));
    studio.start_busy(
        "Installing engine",
        Some(format!("Downloading {}", engine.engine_id)),
        ToastKind::Loading,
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

/// Whether QEMU is answering on this VM's QMP port. Replacing a running
/// engine's binaries underneath it would corrupt the session, as upstream's
/// `reims-ctl update` also refuses to do.
fn vm_is_running(studio: &Studio) -> bool {
    let Ok(port) = studio.qmp_port.parse::<u16>() else {
        return false;
    };
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    )
    .is_ok()
}

fn snapshot_vm(img: &Path, disk: &Path, tag: &str) -> Result<String, String> {
    if !img.is_file() {
        return Err(String::from("engine bundle has no qemu-img binary"));
    }
    if !disk.is_file() {
        return Err(String::from("the VM has no disk.qcow2"));
    }
    let output = Command::new(img)
        .args(["snapshot", "-f", "qcow2"])
        .arg(disk)
        .arg(tag)
        .output()
        .map_err(|error| format!("cannot run qemu-img: {error}"))?;
    if output.status.success() {
        Ok(format!("snapshot {tag} created"))
    } else {
        Err(format!(
            "qemu-img snapshot failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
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
fn finish_action(studio: &mut Studio, kind: ActionKind, ok: bool) -> u64 {
    let elapsed_ms = studio
        .pending_action
        .filter(|(pending, _)| *pending == kind)
        .map_or(0, |(_, started)| started.elapsed().as_millis());
    studio.pending_action = None;
    studio.last_action = Some(ActionFeedback {
        kind,
        elapsed_ms,
        ok,
    });
    let busy = studio.busy_toast;
    studio.drop_toast(busy);
    studio.busy_toast = None;
    let (title, detail, toast_kind) = if ok {
        (
            format!("{} done", kind.label()),
            format!("Completed in {elapsed_ms} ms"),
            ToastKind::Success,
        )
    } else {
        (
            format!("{} failed", kind.label()),
            studio.status.text.clone(),
            ToastKind::Error,
        )
    };
    studio.toast(title, Some(detail), toast_kind)
}

/// Returns whether a setup step may advance and why it may not.
fn can_continue(studio: &Studio, step: SetupStep) -> (bool, &'static str) {
    match step {
        SetupStep::Welcome => (true, ""),
        SetupStep::Doctor
            if studio
                .pending_action
                .is_some_and(|(kind, _)| kind == ActionKind::Doctor) =>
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
        SetupStep::MacOs => {
            let version = studio.macos_version.trim();
            if !version.is_empty()
                && selected(studio).is_some_and(|engine| catalog::supports_macos(engine, version))
            {
                (true, "")
            } else {
                (
                    false,
                    "Choose a macOS version supported by the selected engine.",
                )
            }
        }
        SetupStep::Vm => {
            if studio
                .pending_action
                .is_some_and(|(kind, _)| kind == ActionKind::Vm)
            {
                (false, "Creating the VM...")
            } else {
                (
                    vm_config(studio).is_ok(),
                    "Fix the VM settings before continuing.",
                )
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
        SetupStep::Summary => (true, ""),
    }
}

/// Builds a validated VM config without writing anything to disk.
fn vm_config(studio: &Studio) -> Result<VmConfig, String> {
    let ram = studio
        .ram
        .parse::<u64>()
        .map_err(|error| format!("invalid RAM: {error}"))?;
    let vcpus = studio
        .vcpus
        .parse::<u32>()
        .map_err(|error| format!("invalid vCPU count: {error}"))?;
    let (width, height) = studio
        .resolution
        .split_once('x')
        .ok_or_else(|| String::from("resolution must be WIDTHxHEIGHT"))?;
    let mut config = VmConfig::new(studio.vm_name.clone());
    config.ram_mib = ram;
    config.vcpus = vcpus;
    config.resolution.width = width.parse().map_err(|_| String::from("invalid width"))?;
    config.resolution.height = height.parse().map_err(|_| String::from("invalid height"))?;
    config.validate().map_err(|error| error.to_string())?;
    Ok(config)
}

impl Studio {
    /// Appends a log line unless the user paused the live view.
    fn push_log(&mut self, line: impl Into<String>) {
        if !self.paused {
            self.logs.push(line);
        }
    }

    fn toast(
        &mut self,
        title: impl Into<String>,
        description: Option<String>,
        kind: ToastKind,
    ) -> u64 {
        self.toast_seq += 1;
        let id = self.toast_seq;
        let mut toast = Toast::new(id, title).kind(kind);
        if let Some(description) = description {
            toast = toast.description(description);
        }
        self.toasts.push(toast);
        id
    }

    fn drop_toast(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.toasts.retain(|toast| toast.id != id);
        }
    }

    /// Replaces the current loading toast and remembers its base text.
    fn start_busy(
        &mut self,
        title: impl Into<String>,
        description: Option<String>,
        kind: ToastKind,
    ) -> u64 {
        let title = title.into();
        let old = self.busy_toast;
        self.drop_toast(old);
        let id = self.toast(title, description, kind);
        self.busy_toast = Some(id);
        id
    }

    /// Retitles a live toast without restarting its timer or spinner.
    fn update_toast(&mut self, id: u64, title: impl Into<String>, description: Option<String>) {
        if let Some(toast) = self.toasts.iter_mut().find(|toast| toast.id == id) {
            toast.title = title.into();
            toast.description = description;
        }
    }

    fn describe_toast(&mut self, id: u64, description: impl Into<String>) {
        if let Some(toast) = self.toasts.iter_mut().find(|toast| toast.id == id) {
            toast.description = Some(description.into());
        }
    }
}

fn save_settings(studio: &Studio) -> Result<(), String> {
    let bridge_port = studio
        .bridge_port
        .parse::<u16>()
        .map_err(|_| String::from("bridge port must be a number"))?;
    let qmp_port = studio
        .qmp_port
        .parse::<u16>()
        .map_err(|_| String::from("QMP port must be a number"))?;
    let mut settings = StudioSettings::for_host(HostOs::current());
    settings.channel = studio.channel;
    settings.bridge_port = bridge_port;
    settings.qmp_port = qmp_port;
    settings.gpu_select = studio.gpu_select.trim().to_owned();
    settings.validate().map_err(|error| error.to_string())?;
    let text = toml::to_string(&settings).map_err(|error| error.to_string())?;
    fsutil::write_atomic(&studio.portable_root.join("settings.toml"), text.as_bytes())
        .map_err(|error| error.to_string())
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

/// Reads `vms/<name>/vm.toml` for the inspector, or `None` when absent.
fn load_vm_config(root: &Path, name: &str) -> Option<VmConfig> {
    load_toml(&root.join("vms").join(name).join("vm.toml")).ok()
}

fn update(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::DismissToast(id) => {
            studio.toasts.retain(|toast| toast.id != id);
            Task::none()
        }
        Message::Tick => {
            studio.ticks += 1;
            if studio.ticks == TICKS_TO_CLEAR_SENTINEL {
                let _ = std::fs::remove_file(&studio.sentinel);
                studio.push_log("ui_booting.flag cleared after 3s");
            }
            if studio.installing {
                studio.install_progress = studio.install_counter.load(Ordering::Relaxed);
                if let Some(id) = studio.busy_toast {
                    studio.describe_toast(
                        id,
                        progress_detail(studio.install_progress, studio.install_total),
                    );
                }
            }
            if matches!(studio.installer, InstallerState::Downloading(_)) {
                studio.installer_progress = studio.installer_done.load(Ordering::Relaxed);
                studio.installer_total_value = studio.installer_total.load(Ordering::Relaxed);
                if let Some(id) = studio.busy_toast {
                    studio.describe_toast(
                        id,
                        progress_detail(studio.installer_progress, studio.installer_total_value),
                    );
                }
            }
            Task::none()
        }
        // Drives full window redraws so the canvas spinner animates. The
        // RepaintAll layer inside the toast keeps its whole area in damage.
        Message::AnimationTick => Task::none(),
        Message::Stage(stage) => {
            if matches!(stage, Stage::Dashboard) {
                studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            }
            studio.stage = stage;
            Task::none()
        }
        Message::SetTheme(mode) => {
            studio.ui_theme = ui::theme_for(mode);
            match ui::save_theme(&studio.portable_root, mode) {
                Ok(()) => studio.status = Notice::success("Appearance saved."),
                Err(error) => {
                    studio.status = Notice::error(format!("Appearance not saved: {error}"))
                }
            }
            Task::none()
        }
        Message::SetupNext => {
            let step = match studio.stage {
                Stage::Setup(step) => step,
                _ => return Task::none(),
            };
            let (allowed, reason) = can_continue(studio, step);
            if !allowed {
                studio.status = Notice::warning(reason);
                return Task::none();
            }
            let mut task = Task::none();
            let next = match step {
                SetupStep::Welcome => {
                    task = run_doctor(studio);
                    SetupStep::Doctor
                }
                SetupStep::Doctor => SetupStep::Engine,
                SetupStep::Engine => SetupStep::MacOs,
                SetupStep::MacOs => SetupStep::Vm,
                SetupStep::Vm if studio.vm_created => {
                    studio.install_guide = true;
                    task = prepare_installer_task(studio);
                    SetupStep::Install
                }
                SetupStep::Vm => {
                    // OpenCore generation and thin disk creation can take
                    // seconds; show a spinner and do them off the UI thread so
                    // the window never looks frozen on "Create VM".
                    let job = match vm_create_job(studio) {
                        Ok(job) => job,
                        Err(error) => {
                            studio.status = Notice::error(error.clone());
                            studio.toast("VM not created", Some(error), ToastKind::Error);
                            return Task::none();
                        }
                    };
                    studio.pending_action = Some((ActionKind::Vm, Instant::now()));
                    studio.start_busy(
                        "Creating VM",
                        Some(format!("Writing {} and its OpenCore image", job.name)),
                        ToastKind::Loading,
                    );
                    return Task::perform(
                        async move {
                            match tokio::task::spawn_blocking(move || create_vm(&job)).await {
                                Ok(result) => result,
                                Err(error) => Err(format!("VM creation task failed: {error}")),
                            }
                        },
                        Message::VmCreated,
                    );
                }
                SetupStep::Install => SetupStep::Summary,
                SetupStep::Summary => return update(studio, Message::FinishSetup),
            };
            studio.stage = Stage::Setup(next);
            task
        }
        Message::SetupBack => {
            if let Stage::Setup(step) = studio.stage
                && let Some(previous) = step.previous()
            {
                studio.stage = Stage::Setup(previous);
            }
            Task::none()
        }
        Message::FinishSetup => {
            if !setup_succeeded(studio) {
                studio.status =
                    Notice::error("Setup is not complete yet: the VM must start successfully.");
                return Task::none();
            }
            let flag = studio.portable_root.join("setup_done.flag");
            if let Some(parent) = flag.parent()
                && std::fs::create_dir_all(parent).is_ok()
            {
                let _ = std::fs::write(&flag, b"done");
            }
            studio.stage = Stage::Dashboard;
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            studio.status = Notice::success("Setup complete. You can now use the dashboard.");
            studio.push_log("setup complete");
            Task::none()
        }
        Message::RerunSetup => {
            let _ = std::fs::remove_file(studio.portable_root.join("setup_done.flag"));
            studio.stage = Stage::Setup(SetupStep::Welcome);
            Task::none()
        }
        Message::RunDoctor => run_doctor(studio),
        Message::DoctorFinished(result) => {
            finish_doctor(studio, result);
            Task::none()
        }
        Message::AckWarnings(value) => {
            studio.warning_signature = value
                .then(|| studio.preflight.as_ref().and_then(warning_signature))
                .flatten();
            Task::none()
        }
        Message::RefreshCatalog => {
            studio.pending_action = Some((ActionKind::Catalog, Instant::now()));
            studio.status = Notice::info("Downloading the engine catalog from GitHub...");
            studio.start_busy(
                "Refreshing engines",
                Some(String::from("Downloading the release index")),
                ToastKind::Loading,
            );
            let root = studio.portable_root.clone();
            let channel = studio.channel;
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || catalog::fetch(&root, channel)).await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("catalog task failed: {error}")),
                    }
                },
                Message::CatalogFetched,
            )
        }
        Message::CatalogFetched(result) => {
            let ok = result.is_ok();
            apply_catalog(studio, result);
            finish_action(studio, ActionKind::Catalog, ok);
            Task::none()
        }
        Message::SelectEngine(index) => {
            if let Some(engine) = studio.engines.get(index) {
                studio.selected_engine = Some(index);
                studio.install_failed = false;
                // Re-running setup keeps the previous session's active build;
                // selecting an already unpacked one must not ask to download it.
                if engine_is_installed(&studio.portable_root, engine) {
                    studio.installed_engine_id = Some(engine.engine_id.clone());
                }
                studio.status = Notice::success(format!("Selected engine {}", engine.engine_id));
                studio
                    .logs
                    .push(format!("selected engine {}", engine.engine_id));
            }
            Task::none()
        }
        Message::ApplyEngine => {
            if vm_is_running(studio) {
                studio.status = Notice::error("Stop the VM before changing its engine build.");
                return Task::none();
            }
            let Some(engine) = selected(studio).cloned() else {
                studio.status = Notice::error("Select an engine first.");
                return Task::none();
            };
            let vm_path = studio
                .portable_root
                .join("vms")
                .join(&studio.vm_name)
                .join("vm.toml");
            let config: VmConfig = match load_toml(&vm_path) {
                Ok(config) => config,
                Err(error) => {
                    studio.status = Notice::error(format!("No VM to update: {error}"));
                    return Task::none();
                }
            };
            studio.installed_engine_id = Some(engine.engine_id.clone());
            match provision_vm(&studio.portable_root, &engine.engine_id, &config) {
                Ok(()) => {
                    studio.status = Notice::success(format!("VM now uses {}", engine.engine_id));
                    studio
                        .logs
                        .push(format!("VM reprovisioned with {}", engine.engine_id));
                }
                Err(error) => studio.status = Notice::error(error),
            }
            Task::none()
        }
        Message::PrepareInstaller => prepare_installer_task(studio),
        Message::RetryInstaller => {
            let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
            for name in ["installer.img", "installer.img.part"] {
                let _ = std::fs::remove_file(vm_dir.join(name));
            }
            studio.vm_launched = false;
            studio.vm_launch_error = None;
            prepare_installer_task(studio)
        }
        Message::InstallerKind(kind) => {
            studio.installer_kind = kind;
            Task::none()
        }
        Message::InstallerSource(value) => {
            studio.installer_source = value;
            Task::none()
        }
        Message::InstallerPrepared(result) => {
            let busy = studio.busy_toast;
            studio.drop_toast(busy);
            studio.busy_toast = None;
            match result {
                Ok(()) => {
                    studio.installer = InstallerState::Ready;
                    let vm_path = studio
                        .portable_root
                        .join("vms")
                        .join(&studio.vm_name)
                        .join("vm.toml");
                    let registered = load_toml::<VmConfig>(&vm_path)
                        .map_err(|error| error.to_string())
                        .and_then(|config| register_vm_with_ctl(studio, &config));
                    match registered {
                        Ok(()) => {
                            studio.status =
                                Notice::success("VM registered in reims-ctl; starting it...");
                            studio.push_log("VM registered in reims-ctl");
                        }
                        Err(error) => {
                            studio.status = Notice::error(error.clone());
                            studio.toast("VM setup failed", Some(error), ToastKind::Error);
                            return Task::none();
                        }
                    }
                }
                Err(error) => {
                    studio.installer = InstallerState::Failed(error.clone());
                    studio.status = Notice::error(format!("Installer failed: {error}"));
                    studio.toast("Installer failed", Some(error.clone()), ToastKind::Error);
                    studio
                        .logs
                        .push(format!("installer preparation failed: {error}"));
                    return Task::none();
                }
            }
            let toast = launch_vm(studio);
            match studio.vm_launch_error.clone() {
                Some(error) => studio.update_toast(toast, "VM did not start", Some(error)),
                None => studio.update_toast(toast, "VM started", None),
            }
            Task::none()
        }
        Message::VmCreated(result) => {
            let busy = studio.busy_toast;
            studio.drop_toast(busy);
            studio.busy_toast = None;
            let ok = result.is_ok();
            let toast = finish_action(studio, ActionKind::Vm, ok);
            match result {
                Ok(config) => {
                    studio.vm_config = Some(config.clone());
                    studio.push_log(format!(
                        "VM {} saved: {} MiB, {} vCPUs",
                        config.name, config.ram_mib, config.vcpus
                    ));
                    match apply_host_settings(studio) {
                        Ok(()) => {
                            studio.post_install_applied = true;
                            studio.push_log("host OpenCore settings applied automatically");
                        }
                        Err(error) => {
                            studio.push_log(format!("host OpenCore settings failed: {error}"));
                        }
                    }
                    studio.update_toast(
                        toast,
                        "VM created",
                        Some(format!(
                            "{} · {} MiB, {} vCPUs",
                            config.name, config.ram_mib, config.vcpus
                        )),
                    );
                    // Stay on step 5 so the Recovery checklist is visible
                    // before the installer starts downloading.
                    studio.vm_created = true;
                    Task::none()
                }
                Err(error) => {
                    studio.status = Notice::error(format!("VM not created: {error}"));
                    studio.update_toast(toast, "VM not created", Some(error));
                    Task::none()
                }
            }
        }
        Message::EjectInstaller => {
            match apply_post_install(studio) {
                Ok(()) => {
                    studio.status = Notice::success("Installer ejected for the next VM start.");
                    studio.push_log("installer ejected from the VM");
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Could not eject installer: {error}"))
                }
            }
            Task::none()
        }
        Message::GpuSelect(value) => {
            studio.gpu_select = value;
            Task::none()
        }
        Message::ApplyDoctorFix(code) => apply_doctor_fix(studio, &code),
        Message::ShowFixHelp(code) => {
            studio.fix_help = Some(fix_help(code));
            Task::none()
        }
        Message::CloseInstallGuide => {
            studio.install_guide = false;
            Task::none()
        }
        Message::CloseFixHelp => {
            studio.fix_help = None;
            Task::none()
        }
        Message::OpenDoc(url) => match open_url(&url) {
            Ok(()) => {
                studio.status = Notice::success(format!("Opened documentation: {url}"));
                Task::none()
            }
            Err(error) => {
                studio.status = Notice::error(format!("Browser could not start: {error}"));
                Task::none()
            }
        },
        Message::FixApplied {
            label,
            result,
            restart,
        } => {
            studio.fix_busy = false;
            let mut applied = false;
            match result {
                Ok(output) => {
                    applied = true;
                    studio.status = Notice::success(format!(
                        "{label} applied. {}",
                        if output.is_empty() { "Done." } else { &output }
                    ));
                    studio.push_log(format!("host fix applied: {label}"));
                    if restart {
                        studio.restart_pending = true;
                        studio.restart_confirm = false;
                        studio
                            .logs
                            .push("a restart is required for the new setting");
                    }
                    if let Some(fix) = studio.host_fixes.iter_mut().find(|fix| fix.title == label) {
                        fix.done = true;
                    }
                }
                Err(error) => studio.status = Notice::error(error),
            }
            // A successful fix changes host facts; re-run Doctor so the
            // blocker actually clears instead of requiring a manual click.
            if applied && !restart {
                studio.status = Notice::info("Fix applied. Re-running host checks...");
                return run_doctor(studio);
            }
            Task::none()
        }
        Message::RestartHost => {
            if !studio.restart_pending && !studio.whpx_pending_reboot {
                studio.status = Notice::info("No restart is pending.");
            } else if !studio.restart_confirm {
                studio.restart_confirm = true;
                studio.status = Notice::warning("Click Restart PC again to confirm the restart.");
            } else {
                match host_setup::restart_host(HostOs::current()) {
                    Ok(()) => {
                        studio.status = Notice::info("Restart requested. The PC will reboot.")
                    }
                    Err(error) => studio.status = Notice::error(error),
                }
                studio.restart_pending = false;
                studio.restart_confirm = false;
            }
            Task::none()
        }
        Message::ApplyHostFix(index) => {
            let Some(fix) = studio.host_fixes.get(index).cloned() else {
                return Task::none();
            };
            studio.fix_busy = true;
            studio.status = Notice::info(format!("Applying {}...", fix.title));
            apply_fix_task(fix)
        }
        Message::Channel(channel) => {
            studio.channel = channel;
            studio.selected_engine = studio
                .engines
                .iter()
                .position(|engine| engine.channel == channel);
            studio.status = Notice::info(format!("Engine channel: {channel}"));
            Task::none()
        }
        Message::CopyEngineUrl => match selected(studio) {
            Some(engine) => iced::clipboard::write(engine.url.clone()),
            None => {
                studio.status = Notice::error("Select an engine before copying its URL.");
                Task::none()
            }
        },
        Message::OpenRelease => {
            match selected(studio).and_then(catalog::release_url) {
                Some(url) => match open_url(&url) {
                    Ok(()) => {
                        studio.status = Notice::success(format!("Opened release page: {url}"));
                    }
                    Err(error) => {
                        studio.status = Notice::error(format!("Browser could not start: {error}"));
                    }
                },
                None => {
                    studio.status = Notice::error("This engine has no release page URL.");
                }
            }
            Task::none()
        }
        Message::InstallEngine | Message::RetryInstall => start_install(studio),
        Message::CancelInstall => {
            if studio.installing {
                studio.install_cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning("Cancelling the download...");
            }
            Task::none()
        }
        Message::EngineInstalled { engine_id, result } => {
            studio.installing = false;
            studio.install_cancel.store(false, Ordering::Relaxed);
            let ok = result.is_ok();
            studio.install_failed = !ok;
            match result {
                Ok(()) => {
                    studio.installed_engine_id = Some(engine_id.clone());
                    studio.status = Notice::success("Engine downloaded, verified and installed.");
                    studio.push_log("engine installed");
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Engine install failed: {error}"));
                    studio.push_log(format!("engine install failed: {error}"));
                }
            }
            let toast = finish_action(studio, ActionKind::Install, ok);
            if ok {
                studio.update_toast(toast, "Engine installed", Some(engine_id));
            } else {
                studio.update_toast(toast, "Engine install failed", None);
            }
            Task::none()
        }
        Message::MacVersion(value) => {
            studio.macos_version = value;
            Task::none()
        }
        Message::VmName(value) => {
            studio.vm_name = value;
            Task::none()
        }
        Message::Ram(value) => {
            studio.ram = value;
            Task::none()
        }
        Message::Vcpus(value) => {
            studio.vcpus = value;
            Task::none()
        }
        Message::Resolution(value) => {
            studio.resolution = value;
            Task::none()
        }
        Message::BuildCommand => {
            match render_command(studio) {
                Ok(command) => {
                    studio.status = Notice::success("QEMU command rendered; see logs.");
                    studio.push_log(command);
                }
                Err(error) => studio.status = Notice::error(format!("Command failed: {error}")),
            }
            Task::none()
        }
        Message::StartVm => {
            let toast = launch_vm(studio);
            match studio.vm_launch_error.clone() {
                Some(error) => studio.update_toast(toast, "VM did not start", Some(error)),
                None => studio.update_toast(toast, "VM started", None),
            }
            Task::none()
        }
        Message::StopVm => {
            let root = studio.portable_root.clone();
            let engine_id = studio.installed_engine_id.clone();
            let name = studio.vm_name.clone();
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        let ctl = ctl_binary(&root, engine_id.as_deref().unwrap_or(""));
                        let mut command = Command::new(ctl);
                        prepare_ctl_command(
                            &mut command,
                            &root,
                            engine_id.as_deref().unwrap_or(""),
                        );
                        command.current_dir(&root).args(["stop", &name]);
                        command
                            .output()
                            .map_err(|error| format!("cannot stop VM: {error}"))
                    })
                    .await
                    {
                        Ok(Ok(output)) if output.status.success() => (
                            String::from("VM stopped"),
                            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
                        ),
                        Ok(Ok(output)) => (
                            String::from("VM stop"),
                            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
                        ),
                        Ok(Err(error)) => (String::from("VM stop"), Err(error)),
                        Err(error) => (String::from("VM stop"), Err(error.to_string())),
                    }
                },
                |(what, result)| Message::VmCommandDone { what, result },
            )
        }
        Message::VmStatus => {
            let root = studio.portable_root.clone();
            let engine_id = studio.installed_engine_id.clone();
            let name = studio.vm_name.clone();
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        let id = engine_id.unwrap_or_default();
                        let ctl = ctl_binary(&root, &id);
                        let mut command = Command::new(ctl);
                        prepare_ctl_command(&mut command, &root, &id);
                        command.current_dir(&root).args(["show", &name]);
                        command
                            .output()
                            .map_err(|error| format!("cannot query VM: {error}"))
                    })
                    .await
                    {
                        Ok(Ok(output)) if output.status.success() => (
                            String::from("VM status"),
                            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
                        ),
                        Ok(Ok(output)) => (
                            String::from("VM status"),
                            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
                        ),
                        Ok(Err(error)) => (String::from("VM status"), Err(error)),
                        Err(error) => (String::from("VM status"), Err(error.to_string())),
                    }
                },
                |(what, result)| Message::VmCommandDone { what, result },
            )
        }
        Message::SnapshotVm => {
            if vm_is_running(studio) {
                studio.status = Notice::error("Stop the VM before taking a snapshot.");
                return Task::none();
            }
            let Some(engine_id) = studio
                .installed_engine_id
                .clone()
                .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
            else {
                studio.status = Notice::error("No engine selected for the snapshot.");
                return Task::none();
            };
            let img = tool(&studio.portable_root, &engine_id, Tool::QemuImg);
            let disk = studio
                .portable_root
                .join("vms")
                .join(&studio.vm_name)
                .join("disk.qcow2");
            let tag = format!(
                "studio-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            );
            Task::perform(
                async move {
                    let result =
                        match tokio::task::spawn_blocking(move || snapshot_vm(&img, &disk, &tag))
                            .await
                        {
                            Ok(result) => result,
                            Err(error) => Err(format!("snapshot task failed: {error}")),
                        };
                    (String::from("VM snapshot"), result)
                },
                |(what, result)| Message::VmCommandDone { what, result },
            )
        }
        Message::VmCommandDone { what, result } => {
            match result {
                Ok(reply) => {
                    if what == "VM status" {
                        studio.vm_status = Some(reply.clone());
                    }
                    if what == "VM stopped" {
                        stop_bridge(studio);
                        studio.vm_launched = false;
                        studio.vm_status = None;
                    }
                    studio.status = Notice::success(format!("{what}: {reply}"));
                    studio.push_log(format!("{what}: {reply}"));
                }
                Err(error) => {
                    studio.push_log(format!("{what} failed: {error}"));
                    studio.status = Notice::error(format!("{what} failed: {error}"));
                }
            }
            Task::none()
        }
        Message::CreateArmVm => {
            if !cfg!(target_os = "linux") {
                studio.status = Notice::error("arm64 VMs need an arm64 Mac or a Linux host.");
                return Task::none();
            }
            let Some(engine_id) = studio
                .installed_engine_id
                .clone()
                .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
            else {
                studio.status = Notice::error("Install an engine first.");
                return Task::none();
            };
            let dir = reims_engine_mgr::engine_dir(&studio.portable_root, &engine_id).join("bin");
            let ctl = dir.join("reims-ctl");
            let util = dir.join("reims-util");
            if !ctl.is_file() {
                studio.status = Notice::error("This engine bundle has no reims-ctl for arm64 VMs.");
                return Task::none();
            }
            let root = studio.portable_root.clone();
            let name = format!("{}-arm64", studio.vm_name);
            studio.status = Notice::info("Creating the arm64 VM with reims-ctl...");
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        let mut command = Command::new(&ctl);
                        set_portable_env(&mut command, &root);
                        command
                            .current_dir(&root)
                            .args(["create", &name, "--ipsw", "latest", "--start"])
                            .env("REIMS_CTL_UTIL", &util)
                            .env("XDG_DATA_HOME", root.join("reims-ctl-data"));
                        let output = command
                            .output()
                            .map_err(|error| format!("cannot run reims-ctl: {error}"))?;
                        if output.status.success() {
                            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
                        } else {
                            Err(format!(
                                "reims-ctl failed: {}",
                                String::from_utf8_lossy(&output.stderr).trim()
                            ))
                        }
                    })
                    .await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("arm64 task failed: {error}")),
                    }
                },
                Message::ArmVmDone,
            )
        }
        Message::ArmVmDone(result) => match result {
            Ok(output) => {
                studio.status = Notice::success("arm64 VM created; see logs for its status.");
                studio.push_log(format!("reims-ctl: {output}"));
                Task::none()
            }
            Err(error) => {
                studio.status = Notice::error(error);
                Task::none()
            }
        },
        Message::BridgePort(value) => {
            studio.bridge_port = value;
            Task::none()
        }
        Message::QmpPort(value) => {
            studio.qmp_port = value;
            Task::none()
        }
        Message::SaveSettings => {
            match save_settings(studio) {
                Ok(()) => {
                    studio.status = Notice::success("Settings saved to settings.toml.");
                    studio.push_log("settings saved");
                    studio.toast("Settings saved", None, ToastKind::Success);
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Settings not saved: {error}"));
                    studio.toast("Settings not saved", Some(error), ToastKind::Error);
                }
            }
            Task::none()
        }
        Message::CopyLogs => iced::clipboard::write(studio.logs.page(studio.log_page, LOG_LINES)),
        Message::LogPage(value) => {
            studio.log_page = value as usize;
            Task::none()
        }
        Message::Pause => {
            studio.paused = !studio.paused;
            studio.push_log(if studio.paused {
                "log paused"
            } else {
                "log resumed"
            });
            Task::none()
        }
        Message::Exit => {
            stop_bridge(studio);
            iced::exit()
        }
    }
}

fn subscription(_studio: &Studio) -> Subscription<Message> {
    Subscription::batch([
        iced::time::every(Duration::from_millis(250)).map(|_| Message::Tick),
        // ~60 fps: the toast's canvas spinner follows these full redraws.
        iced::time::every(Duration::from_millis(16)).map(|_| Message::AnimationTick),
    ])
}

/// Captures the UI state a VM creation needs before moving to a worker task.
fn vm_create_job(studio: &Studio) -> Result<VmCreateJob, String> {
    let engine_id = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
        .ok_or_else(|| String::from("no installed engine selected"))?;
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

fn create_vm(job: &VmCreateJob) -> Result<VmConfig, String> {
    let ram = job
        .ram
        .parse::<u64>()
        .map_err(|error| format!("invalid RAM: {error}"))?;
    let vcpus = job
        .vcpus
        .parse::<u32>()
        .map_err(|error| format!("invalid vCPU count: {error}"))?;
    let (width, height) = job
        .resolution
        .split_once('x')
        .ok_or_else(|| String::from("resolution must be WIDTHxHEIGHT"))?;
    let mut config = VmConfig::new(job.name.clone());
    config.ram_mib = ram;
    config.vcpus = vcpus;
    config.resolution.width = width.parse().map_err(|_| String::from("invalid width"))?;
    config.resolution.height = height.parse().map_err(|_| String::from("invalid height"))?;
    config.validate().map_err(|error| error.to_string())?;

    let vm_dir = job.root.join("vms").join(&config.name);
    std::fs::create_dir_all(&vm_dir).map_err(|error| error.to_string())?;
    let config_text = toml::to_string(&config).map_err(|error| error.to_string())?;
    fsutil::write_atomic(&vm_dir.join("vm.toml"), config_text.as_bytes())
        .map_err(|error| error.to_string())?;
    // The bridge token is written here so the install step can inject it into
    // the guest LaunchAgent later.
    std::fs::write(vm_dir.join("bridge.token"), job.token.as_bytes())
        .map_err(|error| error.to_string())?;
    provision_vm(&job.root, &job.engine_id, &config)?;
    prepare_guest_agent(&job.root, &job.token, &job.bridge_port)?;
    Ok(config)
}

/// Guest kexts in the order `set.toml` declares them, which is OpenCore's
/// Kernel > Add order. Falls back to alphabetical order for older bundles.
fn kexts_in_order(guest: &Path) -> Result<Vec<PathBuf>, String> {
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
        .map_err(|error| format!("cannot list guest kexts: {error}"))?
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
fn prepare_guest_agent(root: &Path, token: &str, bridge_port: &str) -> Result<(), String> {
    let share = root.join("share");
    std::fs::create_dir_all(&share).map_err(|error| error.to_string())?;
    let plist = GUEST_AGENT_PLIST
        .replace("REPLACE_WITH_GENERATED_TOKEN", token.trim())
        .replace(
            "<string>8080</string>",
            &format!("<string>{}</string>", bridge_port),
        );
    let install = format!(
        "#!/bin/sh\n\
         set -eu\n\
         base=http://10.222.0.2:{}\n\
         token={}\n\
         mkdir -p \"$HOME/Library/LaunchAgents\" /usr/local/bin\n\
         curl -fsS -H \"Authorization: Bearer $token\" \"$base/files/clip-agent.sh\" -o /usr/local/bin/reims-clip-agent.sh\n\
         chmod +x /usr/local/bin/reims-clip-agent.sh\n\
         curl -fsS -H \"Authorization: Bearer $token\" \"$base/files/reims-clip-agent.plist\" -o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         launchctl unload \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\" 2>/dev/null || true\n\
         launchctl load \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         echo 'Reims clipboard agent installed.'\n",
        bridge_port,
        token.trim()
    );
    for (name, content) in [
        ("reims-clip-agent.plist", plist.as_str()),
        ("clip-agent.sh", GUEST_AGENT_SCRIPT),
        ("install.sh", install.as_str()),
    ] {
        std::fs::write(share.join(name), content).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn bridge_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "reims-guest-bridge.exe"
    } else {
        "reims-guest-bridge"
    };
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidates = [
        dir.join(name),
        dir.parent()?.join(name),
        dir.parent()?.join("debug").join(name),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

fn start_bridge(studio: &mut Studio) {
    let Some(binary) = bridge_binary() else {
        studio
            .logs
            .push("guest bridge binary not found next to launcher");
        return;
    };
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    let mut command = Command::new(binary);
    command
        .args([
            "--port",
            &studio.bridge_port,
            "--token",
            token.trim(),
            "--share",
        ])
        .arg(studio.portable_root.join("share"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    host_setup::no_console_window(&mut command);
    match command.spawn() {
        Ok(child) => {
            studio.bridge_child = Some(child);
            studio.push_log("guest bridge service started");
        }
        Err(error) => studio.push_log(format!("guest bridge failed: {error}")),
    }
}

fn stop_bridge(studio: &mut Studio) {
    if let Some(mut child) = studio.bridge_child.take() {
        let _ = child.kill();
        let _ = child.wait();
        studio.push_log("guest bridge service stopped");
    }
}

/// Uses the bundled reims-util to create OpenCore/OVMF for the VM, then the
/// bundled qemu-img to make its thin system disk. Mirrors upstream
/// install-ctl.sh: CI only compiles tools, the launcher does setup work.
fn provision_vm(root: &Path, engine_id: &str, config: &VmConfig) -> Result<(), String> {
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
            .map_err(|error| format!("cannot run reims-util: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "reims-util opencore failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        // The adapter resolves OVMF_CODE.fd inside the engine bundle.
        std::fs::copy(
            vm_dir.join("OVMF_CODE.fd"),
            bundle.join("firmware").join("OVMF_CODE.fd"),
        )
        .map_err(|error| error.to_string())?;
    } else {
        // Older bundles/tests may ship the generated files directly.
        for name in ["OpenCore.qcow2", "OVMF_VARS.fd"] {
            let source = bundle.join("firmware").join(name);
            if !source.is_file() {
                return Err(format!("engine bundle is missing firmware/{name}"));
            }
            std::fs::copy(&source, vm_dir.join(name)).map_err(|error| error.to_string())?;
        }
    }
    std::fs::write(vm_dir.join("engine.id"), engine_id).map_err(|error| error.to_string())?;
    let disk = vm_dir.join("disk.qcow2");
    let img = tool(root, engine_id, Tool::QemuImg);
    if img.is_file() {
        let output = Command::new(&img)
            .args(["create", "-f", "qcow2"])
            .arg(&disk)
            .arg("128G")
            .output()
            .map_err(|error| format!("cannot create system disk: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "cannot create system disk: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
    } else {
        std::fs::write(&disk, b"").map_err(|error| error.to_string())?;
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

/// Writes the host-side OpenCore settings without changing the attached installer.
fn apply_host_settings(studio: &mut Studio) -> Result<(), String> {
    set_vm_settings(studio, None)
}

/// Ejects the installer after macOS has been installed (upstream `reims-ctl eject`).
fn apply_post_install(studio: &mut Studio) -> Result<(), String> {
    set_vm_settings(studio, Some(false))?;
    if studio.installer_kind == InstallerKind::Offline {
        // The offline install starts with the network off; bring it back once
        // the installer is out, as upstream's `eject` guidance says.
        let _ = ctl_action(studio, &["set", &studio.vm_name, "--network", "true"]);
    }
    Ok(())
}

fn set_vm_settings(studio: &mut Studio, installer_attached: Option<bool>) -> Result<(), String> {
    let path = studio
        .portable_root
        .join("vms")
        .join(&studio.vm_name)
        .join("vm.toml");
    let mut config: VmConfig = load_toml(&path).map_err(|error| error.to_string())?;
    config.scan_policy = 983_299;
    if let Some(value) = installer_attached {
        config.installer_attached = value;
    }
    config.validate().map_err(|error| error.to_string())?;
    let text = toml::to_string(&config).map_err(|error| error.to_string())?;
    fsutil::write_atomic(&path, text.as_bytes()).map_err(|error| error.to_string())?;
    studio.vm_config = Some(config);
    Ok(())
}

/// Starts QEMU and records a truthful result instead of just requesting a
/// launch. Returns the completion toast so callers can retitle its result.
fn launch_vm(studio: &mut Studio) -> u64 {
    studio.pending_action = Some((ActionKind::Launch, Instant::now()));
    let ok = match start_vm(studio) {
        Ok(()) => {
            studio.vm_launched = true;
            studio.vm_launch_error = None;
            studio.status = Notice::success("QEMU is running with the macOS installer attached.");
            studio.push_log("QEMU started with installer attached");
            start_bridge(studio);
            true
        }
        Err(error) => {
            studio.vm_launched = false;
            studio.vm_launch_error = Some(error);
            studio.status = Notice::error(studio.vm_launch_error.clone().unwrap_or_default());
            false
        }
    };
    finish_action(studio, ActionKind::Launch, ok)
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
    studio.start_busy(
        "Preparing macOS installer",
        Some(String::from("Starting download...")),
        ToastKind::Loading,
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
            match value.get("event").and_then(|event| event.as_str()) {
                Some("progress") => {
                    if let Some(value) = value.get("done").and_then(|v| v.as_u64()) {
                        done.store(value, Ordering::Relaxed);
                    }
                    if let Some(value) = value.get("total").and_then(|v| v.as_u64()) {
                        total.store(value, Ordering::Relaxed);
                    }
                }
                Some("done") => {
                    image = value
                        .get("result")
                        .and_then(|result| result.get("image"))
                        .and_then(|path| path.as_str())
                        .map(PathBuf::from);
                }
                Some("error") => {
                    failure = value
                        .get("message")
                        .and_then(|message| message.as_str())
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
        let Some(path) = image else {
            return Err(String::from("reims-util produced no installer image"));
        };
        path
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
                String::from_utf8_lossy(&result.stderr).trim()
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
fn render_command(studio: &Studio) -> Result<String, String> {
    ctl_action(studio, &["command", &studio.vm_name])
}

/// Starts the emulator for the configured VM.
fn ctl_action(studio: &Studio, args: &[&str]) -> Result<String, String> {
    let engine_id = studio
        .installed_engine_id
        .as_deref()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.as_str()))
        .ok_or_else(|| String::from("no installed engine selected"))?;
    let ctl = ctl_binary(&studio.portable_root, engine_id);
    if !ctl.is_file() {
        return Err(String::from("engine bundle has no reims-ctl binary"));
    }
    let mut command = Command::new(&ctl);
    prepare_ctl_command(&mut command, &studio.portable_root, engine_id);
    command.current_dir(&studio.portable_root).args(args);
    let output = command
        .output()
        .map_err(|error| format!("cannot run reims-ctl: {error}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success() {
        Ok(text.trim().to_owned())
    } else {
        Err(format!("reims-ctl failed: {}", text.trim()))
    }
}

fn start_vm(studio: &Studio) -> Result<(), String> {
    let engine_id = studio
        .installed_engine_id
        .as_deref()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.as_str()))
        .ok_or_else(|| String::from("no installed engine selected"))?;
    let ctl = ctl_binary(&studio.portable_root, engine_id);
    if !ctl.is_file() {
        return Err(String::from("engine bundle has no reims-ctl binary"));
    }
    if !ctl_vm_dir(&studio.portable_root, &studio.vm_name)
        .join("vm.toml")
        .is_file()
    {
        return Err(String::from("VM is not registered in reims-ctl yet"));
    }
    let mut command = Command::new(&ctl);
    prepare_ctl_command(&mut command, &studio.portable_root, engine_id);
    command
        .current_dir(&studio.portable_root)
        .args(["start", &studio.vm_name]);
    let output = command
        .output()
        .map_err(|error| format!("cannot start VM with reims-ctl: {error}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let log = studio
        .portable_root
        .join("vms")
        .join(&studio.vm_name)
        .join("vm-launch.log");
    let _ = std::fs::write(&log, &text);
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("reims-ctl start failed: {}", text.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::screens::setup::forward_label;
    use crate::ui::theme::Tone;

    #[test]
    fn portable_env_sets_home_for_bundled_tools() {
        let root = Path::new("C:/ReimsStudio");
        let mut command = Command::new("reims-util");
        set_portable_env(&mut command, root);
        let values: Vec<_> = command
            .get_envs()
            .filter_map(|(key, value)| value.map(|value| (key.to_str(), value.to_str())))
            .collect();
        assert!(
            values
                .iter()
                .any(|(key, value)| *key == Some("HOME") && *value == root.to_str())
        );
        assert!(values.iter().any(|(key, value)| {
            *key == Some("XDG_CACHE_HOME") && *value == root.join("cache").to_str()
        }));
    }

    #[test]
    #[ignore = "needs a locally installed engine bundle"]
    fn bundled_reims_util_creates_firmware_without_an_msys2_shell() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/engines");
        let engine = std::fs::read_dir(&root)
            .expect("engine dir")
            .flatten()
            .find(|entry| entry.path().join("bin/reims-util.exe").is_file())
            .expect("installed engine with reims-util");
        let bundle = engine.path();
        let util = bundle.join("bin/reims-util.exe");
        let directory = tempfile::tempdir().expect("temp dir");
        let vm = directory.path();
        let mut command = Command::new(&util);
        set_portable_env(&mut command, directory.path());
        command
            .current_dir(vm)
            .args(["opencore", "-o", "OpenCore.qcow2"]);
        let output = command.output().expect("reims-util");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(vm.join("OpenCore.qcow2").is_file());
        assert!(vm.join("OVMF_CODE.fd").is_file());
        assert!(vm.join("OVMF_VARS.fd").is_file());
    }

    #[test]
    #[ignore = "needs locally built reims-ctl and reims-util"]
    fn registers_vm_with_bundled_reims_ctl() {
        let ctl_path = std::env::var_os("REIMS_TEST_CTL").expect("REIMS_TEST_CTL");
        let util_path = std::env::var_os("REIMS_TEST_UTIL").expect("REIMS_TEST_UTIL");
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let id = "win64-master-test";
        let engine = reims_engine_mgr::engine_dir(root, id);
        std::fs::create_dir_all(engine.join("bin")).expect("engine bin");
        std::fs::create_dir_all(engine.join("firmware")).expect("engine firmware");
        std::fs::write(
            engine.join("firmware").join("OVMF_CODE.fd"),
            vec![0u8; 4096],
        )
        .expect("ovmf code");
        std::fs::copy(&ctl_path, engine.join("bin").join("reims-ctl.exe")).expect("copy ctl");
        std::fs::copy(&util_path, engine.join("bin").join("reims-util.exe")).expect("copy util");
        std::fs::write(engine.join("bin").join("qemu-system-x86_64.exe"), b"qemu")
            .expect("fake qemu");
        let bios = engine.join("share").join("qemu");
        std::fs::create_dir_all(&bios).expect("bios dir");
        std::fs::write(bios.join("kvmvapic.bin"), b"rom").expect("rom");
        let vm_dir = root.join("vms").join("macos-tahoe");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        for name in [
            "disk.qcow2",
            "OpenCore.qcow2",
            "installer.img",
            "OVMF_VARS.fd",
        ] {
            std::fs::write(vm_dir.join(name), vec![0u8; 4096]).expect("vm file");
        }
        let mut studio = boot_with_root(root);
        studio.installed_engine_id = Some(String::from(id));
        studio.vm_name = String::from("macos-tahoe");
        let config = vm_config(&studio).expect("valid config");
        register_vm_with_ctl(&studio, &config).expect("register VM");
        register_vm_with_ctl(&studio, &config).expect("re-register VM");
        let config_text = std::fs::read_to_string(ctl_vm_dir(root, "macos-tahoe").join("vm.toml"))
            .expect("ctl config");
        assert!(config_text.contains("extra_args"));
        assert!(config_text.contains("\"-L\""));
        assert!(
            ctl_action(&studio, &["show", "macos-tahoe"])
                .expect("show")
                .contains("macos-tahoe")
        );
    }

    #[test]
    fn doctor_help_has_steps_and_official_links() {
        for code in ["virtualization", "whpx", "vulkan", "kernel"] {
            let help = fix_help(code);
            assert!(!help.steps.is_empty(), "{code} has no steps");
            assert!(help.docs.iter().all(|(_, url)| url.starts_with("https://")));
        }
    }

    #[test]
    fn installer_version_maps_wizard_versions_to_reims_util_slugs() {
        assert_eq!(installer_version("26.4"), "tahoe");
        assert_eq!(installer_version("15"), "sequoia");
        assert_eq!(installer_version("macOS Tahoe"), "tahoe");
        assert_eq!(installer_version(""), "latest");
    }

    #[test]
    fn udif_dmg_trailer_is_recognised() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dmg = directory.path().join("recovery.dmg");
        let mut bytes = vec![0u8; 1024];
        bytes[512..516].copy_from_slice(b"koly");
        std::fs::write(&dmg, bytes).expect("write");
        assert!(is_udif_dmg(&dmg).expect("probe"));
        std::fs::write(&dmg, vec![0u8; 1024]).expect("rewrite");
        assert!(!is_udif_dmg(&dmg).expect("probe"));
    }

    #[test]
    fn install_step_waits_for_the_installer_and_the_launch() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert!(!can_continue(&studio, SetupStep::Install).0);
        studio.installer = InstallerState::Ready;
        assert!(!can_continue(&studio, SetupStep::Install).0);
        studio.vm_launched = true;
        assert!(can_continue(&studio, SetupStep::Install).0);
    }

    #[test]
    fn sentinel_is_removed_after_three_seconds() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert!(studio.sentinel.exists());
        for _ in 0..TICKS_TO_CLEAR_SENTINEL {
            let _ = update(&mut studio, Message::Tick);
        }
        assert!(!studio.sentinel.exists());
    }

    #[test]
    fn first_launch_starts_at_welcome_and_setup_finishes_to_dashboard() {
        let directory = tempfile::tempdir().expect("temp dir");
        let studio = boot_with_root(directory.path());
        assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));
        let mut studio = studio;
        studio.installer = InstallerState::Ready;
        studio.vm_launched = true;
        let _ = update(&mut studio, Message::FinishSetup);
        assert_eq!(studio.stage, Stage::Dashboard);
        assert!(directory.path().join("setup_done.flag").exists());
    }

    #[test]
    fn finish_setup_refuses_a_failed_installer() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.installer = InstallerState::Failed(String::from("no image"));
        let _ = update(&mut studio, Message::FinishSetup);
        assert!(matches!(studio.stage, Stage::Setup(_)));
        assert!(!directory.path().join("setup_done.flag").exists());
        assert!(!can_continue(&studio, SetupStep::Install).0);
    }

    #[test]
    fn boot_creates_a_default_settings_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let (settings, notice) = bootstrap_settings(directory.path());
        assert!(notice.is_none());
        let path = directory.path().join("settings.toml");
        assert!(path.exists());
        let loaded: StudioSettings = load_toml(&path).expect("settings");
        loaded.validate().expect("valid settings");
        assert_eq!(loaded.channel, settings.channel);
        assert_eq!(loaded.bridge_port, 8080);
    }

    #[test]
    fn doctor_warnings_require_acknowledgement() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.stage = Stage::Setup(SetupStep::Doctor);
        assert!(!can_continue(&studio, SetupStep::Doctor).0);
        studio.preflight = Some(PreflightReport {
            findings: vec![Finding {
                code: "advisory",
                level: Level::Warning,
                message: String::from("advisory finding"),
            }],
            disable_video_decode: false,
            allow_wgpu: false,
            gpu_selection: reims_platform::preflight::GpuSelection::Default,
        });
        assert!(!can_continue(&studio, SetupStep::Doctor).0);
        let signature = warning_signature(studio.preflight.as_ref().unwrap()).unwrap();
        studio.warning_signature = Some(signature);
        assert!(can_continue(&studio, SetupStep::Doctor).0);
        studio.preflight.as_mut().unwrap().findings[0].level = Level::Blocker;
        assert!(!can_continue(&studio, SetupStep::Doctor).0);
    }

    #[test]
    fn setup_navigation_is_present_on_every_step() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        for step in SetupStep::ALL {
            assert!(
                !forward_label(step, false).is_empty(),
                "missing forward label on {step:?}"
            );
            assert_eq!(
                step.previous().is_some(),
                step != SetupStep::Welcome,
                "Back availability on {step:?}"
            );
        }
        assert_eq!(
            forward_label(SetupStep::Vm, true),
            "Continue to macOS installer"
        );
        studio.stage = Stage::Setup(SetupStep::Engine);
        write_index(directory.path());
        let engines = catalog::load(&directory.path().join("index.json")).expect("index");
        let _ = update(&mut studio, Message::CatalogFetched(Ok(engines)));
        let _ = update(&mut studio, Message::SelectEngine(0));
        let id = if cfg!(windows) {
            "win64-master-test"
        } else {
            "linux64-master-test"
        };
        write_manifest(directory.path(), id);
        let _ = update(
            &mut studio,
            Message::EngineInstalled {
                engine_id: String::from(id),
                result: Ok(()),
            },
        );
        assert_eq!(forward_label(SetupStep::Engine, false), "Continue");
        assert!(can_continue(&studio, SetupStep::Engine).0);
    }

    #[test]
    fn completed_actions_record_their_duration() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let started = std::time::Instant::now() - std::time::Duration::from_millis(42);
        studio.pending_action = Some((ActionKind::Doctor, started));
        finish_action(&mut studio, ActionKind::Doctor, true);
        let action = studio.last_action.as_ref().expect("action");
        assert_eq!(action.kind, ActionKind::Doctor);
        assert!(action.ok);
        assert!((42..200).contains(&action.elapsed_ms));
    }

    #[test]
    fn catalog_falls_back_to_the_cached_index() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_index(directory.path());
        apply_catalog(&mut studio, Err(String::from("network down")));
        assert_eq!(studio.catalog_state, CatalogState::Cached);
        assert_eq!(studio.engines.len(), 1);
        assert!(studio.status.text.contains("Offline"));
    }

    #[test]
    fn vm_step_rejects_invalid_form_values() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.ram = String::from("abc");
        assert!(!can_continue(&studio, SetupStep::Vm).0);
        studio.ram = DEFAULT_RAM_MIB.to_string();
        studio.vcpus = String::from("0");
        assert!(!can_continue(&studio, SetupStep::Vm).0);
        studio.vcpus = String::from("4");
        studio.resolution = String::from("wide");
        assert!(!can_continue(&studio, SetupStep::Vm).0);
        studio.resolution = String::from("1920x1080");
        assert!(can_continue(&studio, SetupStep::Vm).0);
    }

    #[test]
    fn dismissing_a_toast_twice_is_harmless() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let id = studio.toast("Saved", None, ToastKind::Success);
        let _ = update(&mut studio, Message::DismissToast(id));
        let _ = update(&mut studio, Message::DismissToast(id));
        assert!(studio.toasts.is_empty());
    }

    #[test]
    fn theme_choice_is_persisted_and_restored() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let _ = update(&mut studio, Message::SetTheme(Mode::Light));
        assert_eq!(ui::load_theme(directory.path()), Mode::Light);
        assert_eq!(studio.ui_theme, ui::theme_for(Mode::Light));
    }

    #[test]
    fn stopping_a_vm_clears_its_running_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.vm_launched = true;
        studio.vm_status = Some(String::from("running"));
        let _ = update(
            &mut studio,
            Message::VmCommandDone {
                what: String::from("VM stopped"),
                result: Ok(String::from("stopped")),
            },
        );
        assert!(!studio.vm_launched);
        assert!(studio.vm_status.is_none());
    }

    #[test]
    #[ignore = "needs a real host probe"]
    fn doctor_probe_records_a_real_action() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        diagnose_into(&mut studio);
        assert_eq!(
            studio.last_action.as_ref().map(|a| a.kind),
            Some(ActionKind::Doctor)
        );
        assert!(studio.last_action.as_ref().is_some_and(|a| a.ok));
    }

    #[test]
    fn busy_toast_shows_live_progress() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let id = studio.toast(
            "Preparing macOS installer",
            Some(String::from("Starting download...")),
            ToastKind::Loading,
        );
        studio.busy_toast = Some(id);
        studio.installer = InstallerState::Downloading(String::from("downloading"));
        let mib = 1024 * 1024;
        studio.installer_done.store(50 * mib, Ordering::Relaxed);
        studio.installer_total.store(100 * mib, Ordering::Relaxed);
        let _ = update(&mut studio, Message::Tick);
        let toast = studio
            .toasts
            .iter()
            .find(|toast| toast.id == id)
            .expect("toast");
        assert_eq!(toast.description.as_deref(), Some("50% · 50 MiB / 100 MiB"));
    }

    #[test]
    fn busy_toast_keeps_its_description_while_spinning() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let id = studio.start_busy(
            "Creating VM",
            Some(String::from("Writing macos-tahoe and its OpenCore image")),
            ToastKind::Loading,
        );
        let _ = update(&mut studio, Message::Tick);
        let toast = studio
            .toasts
            .iter()
            .find(|toast| toast.id == id)
            .expect("toast");
        assert_eq!(toast.title, "Creating VM");
        assert_eq!(
            toast.description.as_deref(),
            Some("Writing macos-tahoe and its OpenCore image")
        );
    }

    #[test]
    fn setup_requires_a_selected_engine() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.stage = Stage::Setup(SetupStep::Engine);
        let _ = update(&mut studio, Message::SetupNext);
        assert_eq!(studio.stage, Stage::Setup(SetupStep::Engine));
        assert_eq!(studio.status.tone, Tone::Warning);
        write_index(directory.path());
        let _ = update(&mut studio, Message::RefreshCatalog);
        // No network in tests; simulate the downloaded catalog result instead.
        let engines = catalog::load(&directory.path().join("index.json")).expect("index");
        let _ = update(&mut studio, Message::CatalogFetched(Ok(engines)));
        let _ = update(&mut studio, Message::SelectEngine(0));
        // Simulate a completed download; tests must not hit the network.
        let id = if cfg!(windows) {
            "win64-master-test"
        } else {
            "linux64-master-test"
        };
        write_manifest(directory.path(), id);
        let _ = update(
            &mut studio,
            Message::EngineInstalled {
                engine_id: String::from(id),
                result: Ok(()),
            },
        );
        let _ = update(&mut studio, Message::SetupNext);
        assert_eq!(studio.stage, Stage::Setup(SetupStep::MacOs));
    }

    #[test]
    fn vm_step_writes_vm_and_token() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let id = if cfg!(windows) {
            "win64-master-test"
        } else {
            "linux64-master-test"
        };
        write_manifest(directory.path(), id);
        studio.installed_engine_id = Some(String::from(id));
        studio.stage = Stage::Setup(SetupStep::Vm);
        let _ = update(&mut studio, Message::SetupNext);
        // The real app finishes this on a worker task; drive it synchronously
        // here so the test does not need a iced runtime.
        let job = vm_create_job(&studio).expect("vm job");
        let config = create_vm(&job).expect("vm created");
        let _ = update(&mut studio, Message::VmCreated(Ok(config)));
        let vm_dir = directory.path().join("vms/macos-tahoe");
        assert!(vm_dir.join("vm.toml").exists());
        assert_eq!(
            std::fs::read_to_string(vm_dir.join("bridge.token")).expect("token"),
            studio.bridge_token
        );
        assert_eq!(studio.stage, Stage::Setup(SetupStep::Vm));
        assert!(studio.vm_created);
        assert!(studio.post_install_applied);
        let _ = update(&mut studio, Message::SetupNext);
        assert_eq!(studio.stage, Stage::Setup(SetupStep::Install));
        assert!(studio.install_guide);
        let config: VmConfig =
            reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm config");
        assert_eq!(config.scan_policy, 983_299);
    }

    #[test]
    fn settings_reject_an_invalid_port() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.bridge_port = String::from("not-a-port");
        let _ = update(&mut studio, Message::SaveSettings);
        assert_eq!(studio.status.tone, Tone::Error);
        assert!(!directory.path().join("settings.toml").exists());
    }

    fn write_index(root: &std::path::Path) {
        let prefix = if cfg!(windows) { "win64" } else { "linux64" };
        let os = if cfg!(windows) { "windows" } else { "linux" };
        let content = format!(
            r#"{{"schema_version":1,"engines":[{{"engine_id":"{prefix}-master-test","os":"{os}","channel":"master","abi_version":1,"archive_sha256":"{}","archive_size":14,"url":"https://example.invalid/a.tar.zst","supported_macos_range":"26.4+"}}]}}"#,
            "a".repeat(64)
        );
        std::fs::write(root.join("index.json"), content).expect("write index");
    }

    fn write_manifest(root: &std::path::Path, engine_id: &str) {
        let os = if cfg!(windows) { "windows" } else { "linux" };
        let content = format!(
            r#"{{
  "schema_version": 1,
  "abi_version": 1,
  "engine_id": "{engine_id}",
  "os": "{os}",
  "channel": "master",
  "source_revision": "test",
  "qemu_revision": "test",
  "rom_filename": "ReimsGraphics.rom",
  "video_prop_name": "video-disable",
  "ovmf_code_size": 2097152,
  "supported_macos_range": "26.4+",
  "va_driver_name": null,
  "va_drivers_relpath": null,
  "files": {{}},
  "guest_kexts": []
}}"#
        );
        let path = reims_engine_mgr::engine_dir(root, engine_id).join("manifest.json");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("manifest dir");
        }
        std::fs::write(&path, content).expect("write manifest");
        let _: EngineManifest = load_json(&path).expect("valid manifest fixture");
        let firmware = reims_engine_mgr::engine_dir(root, engine_id).join("firmware");
        std::fs::create_dir_all(&firmware).expect("firmware dir");
        for name in ["OpenCore.qcow2", "OVMF_VARS.fd", "OVMF_CODE.fd"] {
            std::fs::write(firmware.join(name), b"fixture").expect("firmware fixture");
        }
    }

    fn boot_with_root(root: &std::path::Path) -> Studio {
        let settings = StudioSettings::for_host(HostOs::current());
        let mut studio = boot_from(root.to_path_buf(), settings, None).0;
        studio.sentinel = root.join("ui_booting.flag");
        let _ = std::fs::write(&studio.sentinel, b"booting");
        studio
    }
}
