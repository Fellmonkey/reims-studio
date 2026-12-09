//! Core application state: the studio model, setup steps, messages and related types.
use crate::disk;
use crate::gpu_probe;
use crate::host_setup;
use crate::screen;
use crate::snapshot;
use crate::suspend;
use crate::update_check;
use iced::Theme;
use reims_core::prelude::Channel;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::KeymapConfig;
use reims_core::prelude::KeymapPreset;
use reims_core::prelude::LogBuffer;
use reims_core::prelude::ModTarget;
use reims_core::prelude::VmConfig;
use reims_platform::HostMetrics;
use reims_platform::PreflightReport;
use shadcn_iced::theme::Accent;
use shadcn_iced::theme::BaseColor;
use shadcn_iced::theme::Radius;

pub(crate) const TICKS_TO_CLEAR_SENTINEL: u64 = 12;
use crate::CtlReplyKind;
use crate::HelpEntry;
use crate::i18n::{Locale, Translator};
use crate::ui::theme::Notice;
use crate::ui::theme::Tone;
use crate::ui::toast::Store;
use shadcn_iced::prelude::Mode;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::time::Instant;
pub(crate) const LOG_LINES: usize = 72;
pub(crate) const DEFAULT_RAM_MIB: u64 = 8192;

/// One step of the setup flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetupStep {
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
    pub(crate) const ALL: [Self; 5] = [
        Self::Welcome,
        Self::Doctor,
        Self::Engine,
        Self::Configure,
        Self::Install,
    ];
    /// Short title shown above the progress bar, in the active locale.
    pub(crate) fn title(self, tr: &Translator) -> String {
        let key = match self {
            Self::Welcome => "step-welcome",
            Self::Doctor => "step-doctor",
            Self::Engine => "step-engine",
            Self::Configure => "step-configure",
            Self::Install => "step-install",
        };
        tr.format(key)
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::Doctor => 1,
            Self::Engine => 2,
            Self::Configure => 3,
            Self::Install => 4,
        }
    }

    pub(crate) fn previous(self) -> Option<Self> {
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
    pub(crate) fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Doctor),
            Self::Doctor => Some(Self::Engine),
            Self::Engine => Some(Self::Configure),
            Self::Configure => Some(Self::Install),
            Self::Install => None,
        }
    }
}

/// Top-level screen. Setup is the default on first launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// Sequential setup flow.
    Setup(SetupStep),
    /// Compact home after setup.
    Dashboard,
    /// Engine builds and the active bundle.
    Engine,
    /// Advanced settings.
    Settings,
    /// Version, paths and project links.
    About,
}

/// Previous name of [`Page`], kept so existing call sites and tests compile.
pub(crate) type Stage = Page;

impl Page {
    /// Short title shown in the window header, in the active locale.
    pub(crate) fn title(self, tr: &Translator) -> String {
        let key = match self {
            Self::Setup(_) => "page-setup",
            Self::Dashboard => "page-dashboard",
            Self::Engine => "page-engine",
            Self::Settings => "page-settings",
            Self::About => "page-about",
        };
        tr.format(key)
    }
}

/// Where the current catalog came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatalogState {
    /// Not loaded yet.
    Empty,
    /// Loaded from the portable folder.
    Cached,
    /// Downloaded from the GitHub release.
    Remote,
}

/// Actions whose completion time is shown in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionKind {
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
    /// Label used in the completion badge, in the active locale.
    pub(crate) fn label(self, tr: &Translator) -> String {
        let key = match self {
            Self::Doctor => "action-kind-doctor",
            Self::Catalog => "action-kind-catalog",
            Self::Install => "action-kind-install",
            Self::Vm => "action-kind-vm",
            Self::Launch => "action-kind-launch",
        };
        tr.format(key)
    }
}

/// Inputs needed to create a VM on a background task.
#[derive(Debug, Clone)]
pub(crate) struct VmCreateJob {
    pub(crate) root: PathBuf,
    pub(crate) name: String,
    pub(crate) ram: String,
    pub(crate) vcpus: String,
    pub(crate) resolution: String,
    pub(crate) token: String,
    pub(crate) bridge_port: String,
    /// The forwarded host ports the creation form asked for.
    pub(crate) forwards: Vec<reims_core::prelude::GuestForward>,
    /// Type the guest-tools bootstrap automatically at the installed
    /// system's first start.
    pub(crate) auto_guest_setup: bool,
    pub(crate) lock_aspect_ratio: bool,
    pub(crate) auto_resolution: bool,
    pub(crate) borderless: bool,
    pub(crate) clipboard_files: bool,
    /// Per-modifier mapping for host key chords sent to the guest.
    pub(crate) keymap: KeymapConfig,
    pub(crate) engine_id: String,
    /// Locale captured at job creation, for worker-thread error wording.
    pub(crate) locale: crate::i18n::Locale,
}

/// Everything the background Doctor run learned about this host.
#[derive(Debug, Clone)]
pub(crate) struct Diagnosis {
    pub(crate) report: PreflightReport,
    pub(crate) gpus: Vec<gpu_probe::Gpu>,
    pub(crate) auto_gpu: Option<gpu_probe::GpuChoice>,
    pub(crate) gpu_probe_ok: bool,
    pub(crate) fixes: Vec<host_setup::HostFix>,
    pub(crate) whpx_pending_reboot: bool,
    pub(crate) available_memory_mib: u64,
    pub(crate) logical_cpus: usize,
    pub(crate) physical_cpus: usize,
    pub(crate) screen_resolution: Option<(u32, u32)>,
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
pub(crate) enum InstallerState {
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
    pub(crate) const fn ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Whether a finished action should be reported as succeeded or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionResult {
    /// The action completed and its result toast is informational.
    Succeeded,
    /// The action failed and its result toast carries the failure.
    Failed,
}

impl ActionResult {
    pub(crate) fn of<T, E>(result: &Result<T, E>) -> Self {
        if result.is_ok() {
            Self::Succeeded
        } else {
            Self::Failed
        }
    }
}

/// One load model for every asynchronous flow in the launcher: the states
/// are named once here instead of as a different mix of booleans, `Option`s
/// and counters at every call site, so `busy` is a property of the value
/// instead of a second flag that has to be kept in sync.
#[derive(Debug, Clone)]
pub(crate) enum Load<T> {
    /// Nothing has been requested yet.
    Idle,
    /// A job is running; `progress` is `(done, total)` when it is measurable.
    Loading {
        /// When the job started, used for the completion duration.
        started: Instant,
        /// Bytes or items done out of the total, when the job reports them.
        progress: Option<(u64, u64)>,
    },
    /// The job finished successfully and carries its result.
    Ready(T),
    /// The job failed with a user-facing reason.
    Failed(String),
}

impl<T> Load<T> {
    /// Starts a running load.
    pub(crate) fn loading() -> Self {
        Self::Loading {
            started: Instant::now(),
            progress: None,
        }
    }

    /// Returns the result of a successful load.
    pub(crate) fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Idle | Self::Loading { .. } | Self::Failed(_) => None,
        }
    }

    /// Returns the failure reason, if the load failed.
    pub(crate) fn failed(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            Self::Idle | Self::Loading { .. } | Self::Ready(_) => None,
        }
    }

    /// Returns true while the load is running.
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    /// Returns the reported progress while the load is running.
    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match self {
            Self::Loading { progress, .. } => *progress,
            Self::Idle | Self::Ready(_) | Self::Failed(_) => None,
        }
    }

    /// Records progress for the running load; a settled load keeps its state.
    pub(crate) fn set_progress(&mut self, done: u64, total: u64) {
        if let Self::Loading { progress, .. } = self {
            *progress = Some((done, total));
        }
    }

    /// How long the job has been running, or `None` when it is not running.
    pub(crate) fn elapsed(&self) -> Option<std::time::Duration> {
        match self {
            Self::Loading { started, .. } => Some(started.elapsed()),
            Self::Idle | Self::Ready(_) | Self::Failed(_) => None,
        }
    }
}

/// A running load together with the action that owns it.
#[derive(Debug, Clone)]
pub(crate) struct Job<T> {
    /// Action reported in the footer badge and the completion toast.
    pub kind: ActionKind,
    /// Current state of the action.
    pub state: Load<T>,
}

impl<T> Job<T> {
    /// Starts a running job of `kind`.
    pub(crate) fn start(kind: ActionKind) -> Self {
        Self {
            kind,
            state: Load::loading(),
        }
    }

    /// Returns true while the job is running.
    pub(crate) fn is_busy(&self) -> bool {
        self.state.is_busy()
    }

    /// Returns the reported progress while the job is running.
    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        self.state.progress()
    }

    /// Records progress for the running job.
    pub(crate) fn set_progress(&mut self, done: u64, total: u64) {
        self.state.set_progress(done, total);
    }

    /// Milliseconds since the job started; zero when it is not running.
    pub(crate) fn elapsed_ms(&self) -> u128 {
        self.state
            .elapsed()
            .map_or(0, |elapsed| elapsed.as_millis())
    }
}

/// Last completed action and how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionFeedback {
    /// Which action completed.
    pub(crate) kind: ActionKind,
    /// Its label, formatted in the locale active when it finished — the
    /// badge is a historical record, not live chrome.
    pub(crate) label: String,
    /// Wall-clock duration in milliseconds.
    pub(crate) elapsed_ms: u128,
    /// Whether the action succeeded.
    pub(crate) ok: bool,
}

/// VM form values being edited in the wizard and Settings.
pub(crate) struct VmFormState {
    pub(crate) macos_version: String,
    pub(crate) ram: String,
    pub(crate) vcpus: String,
    pub(crate) resolution: String,
    pub(crate) bridge_port: String,
    pub(crate) qmp_port: String,
    /// Forward the guest's SSH port on this host alone (127.0.0.1:2222).
    pub(crate) forward_ssh: bool,
    /// Forward the guest's file sharing on every host interface (0.0.0.0:1445).
    pub(crate) forward_smb: bool,
    /// Forward the guest's Screen Sharing on every host interface (0.0.0.0:5900).
    pub(crate) forward_screen_sharing: bool,
    /// Type the guest-tools bootstrap automatically at the first start of the
    /// installed system, instead of leaving it to a manual copy-paste.
    pub(crate) auto_guest_setup: bool,
    /// Keep the guest window at the guest resolution's aspect ratio.
    pub(crate) lock_aspect_ratio: bool,
    /// Resolve the guest resolution from the target display at every start.
    pub(crate) auto_resolution: bool,
    /// Start with the guest window borderless.
    pub(crate) borderless: bool,
    /// Sync clipboard files and images, not only text.
    pub(crate) clipboard_files: bool,
    /// Per-modifier mapping for host key chords sent to the guest, as
    /// chosen in the wizard (preset) or Settings (per-modifier rows).
    pub(crate) keymap: KeymapConfig,
    /// Session-only: the user picked the Custom preset tab, so it stays
    /// selected (and the bindings editors stay the focus) even while the
    /// keymap still equals a preset. Never persisted — the saved config
    /// is only modifiers + bindings. cleared by a Raw/Mac preset click.
    pub(crate) keymap_custom_forced: bool,
    /// Per-VM binding editor rows `(host, guest)` as typed, including
    /// not-yet-valid rows; persisted bindings derive from the valid
    /// rows. Seeded from the saved VM's keymap at boot.
    pub(crate) keymap_binding_drafts: Vec<(String, String)>,
    pub(crate) post_install_applied: bool,
    /// The VM exists; the user still has to perform the Recovery steps.
    pub(crate) vm_created: bool,
    /// At most one blocking overlay, so its precedence is never implicit.
    pub(crate) modal: Option<Modal>,
}

/// Runtime state of the configured VM process.
pub(crate) struct VmRuntimeState {
    pub(crate) launched: bool,
    pub(crate) launch_error: Option<String>,
    /// Last QMP status reply for the running VM.
    pub(crate) status: Option<String>,
    /// Wall-clock time of the last successful VM start, for the uptime label.
    pub(crate) started_at: Option<std::time::Instant>,
    /// Consecutive liveness checks that found no QEMU process. A single missed
    /// probe must never flip the badge while the guest is actually running.
    pub(crate) liveness_misses: u8,
    /// QEMU pid cached for guest-window work; cleared when the VM stops.
    pub(crate) window_pid: Option<u32>,
    /// Engine guest window found for `window_pid`, when it has appeared.
    pub(crate) guest_window: Option<reims_platform::GuestWindowHandle>,
    /// Whether the borderless style was applied to `guest_window`.
    pub(crate) borderless_applied: bool,
    /// Last observed guest-window client size, for aspect-lock settling.
    pub(crate) aspect_size: Option<(u32, u32)>,
    /// Ticks the client size has been unchanged; aspect snaps only once
    /// the resize has settled, never mid-drag.
    pub(crate) aspect_stable: u8,
    /// Generation of the current boot, bumped exactly once per stop
    /// transition by [`VmRuntimeState::mark_stopped`] so a discovery
    /// probe launched for the previous boot cannot store its (now
    /// stale) pid/window into the next one. Probes carry the generation
    /// they were launched under; only a matching generation may land
    /// (see the tick handler). The tick's not-launched branch only
    /// clears state idempotently and never bumps.
    pub(crate) window_generation: u64,
    /// A blocking guest-window discovery probe is in flight (pid/window
    /// lookup runs off the UI thread; see `Message::GuestWindowDiscovered`).
    pub(crate) window_discovery_pending: bool,
    /// Earliest tick at which the next discovery probe may start.
    pub(crate) window_next_probe_tick: u64,
    /// Test seam: forces the liveness probe without spawning a real guest.
    #[cfg(test)]
    pub(crate) liveness_override: Option<bool>,
}

impl VmRuntimeState {
    /// Clears the cached guest-window state (pid, window, borderless and
    /// aspect tracking) for a runtime reset.
    ///
    /// Deliberately does *not* bump `window_generation`: bumping is the
    /// stop transition's job ([`VmRuntimeState::mark_stopped`]), because
    /// a generation bump invalidates every in-flight probe. The dead-pid
    /// reset inside the apply path uses this helper while the VM is
    /// still launched, and a legitimately in-flight probe for the
    /// current boot must still be allowed to land afterwards.
    ///
    /// The platform-side style saved for the cached window is forgotten
    /// first (capture before clearing), so no saved entry leaks for a
    /// window this launcher no longer tracks. The dead-pid branch in
    /// the apply path reaches the same forget through this helper.
    pub(crate) fn clear_guest_window_state(&mut self) {
        if let Some(handle) = self.guest_window {
            reims_platform::forget_saved_window_style(&handle);
        }
        self.window_pid = None;
        self.guest_window = None;
        self.borderless_applied = false;
        self.aspect_size = None;
        self.aspect_stable = 0;
    }

    /// Marks the VM stopped: the one stop transition every
    /// `launched = false` site funnels through. Bumps the window
    /// generation exactly once (invalidating any in-flight discovery
    /// probe from this boot), clears the cached guest-window state
    /// (forgetting its saved platform style), and resets discovery
    /// scheduling. Callers keep their own stopped-state fields
    /// (`started_at`, status, liveness) as they already do.
    pub(crate) fn mark_stopped(&mut self) {
        self.launched = false;
        self.window_generation = self.window_generation.wrapping_add(1);
        self.clear_guest_window_state();
        self.window_discovery_pending = false;
        self.window_next_probe_tick = 0;
    }
}

/// Internal disk snapshots and compaction of the stopped VM.
pub(crate) struct SnapshotUiState {
    /// Internal disk snapshots, newest first once loaded.
    pub(crate) list: Load<snapshot::SnapshotList>,
    /// Optional user-chosen name for the next snapshot.
    pub(crate) name: String,
    /// Restore/delete awaiting confirmation in the dashboard dialog.
    pub(crate) confirm: Option<SnapshotConfirm>,
    /// Starting would boot the attached installer over an installed system;
    /// the dashboard dialog is waiting for the user's choice.
    pub(crate) start_confirm_installer: bool,
    /// A create/restore/delete operation is running.
    pub(crate) busy: bool,
    /// A disk compaction is running.
    pub(crate) compacting: bool,
    /// Compaction progress in permille, polled into the busy toast by ticks.
    pub(crate) compact_progress: Arc<AtomicU64>,
}

/// Sealed live state of a suspended VM and its migration progress.
pub(crate) struct SuspendUiState {
    pub(crate) info: Option<suspend::SuspendInfo>,
    /// A suspend or resume migration is running.
    pub(crate) busy: bool,
    /// Migration progress in permille, polled into the busy toast by ticks.
    pub(crate) progress: Arc<AtomicU64>,
    /// Whether the selected engine advertises live migration (`vm-suspend`).
    pub(crate) supported: bool,
}

/// Last QMP screen dump backing the dashboard preview.
pub(crate) struct PreviewState {
    /// Kept while stopped so the preview stays useful.
    pub(crate) frame: Option<screen::Frame>,
    /// Whether a screen capture is already running.
    pub(crate) busy: bool,
    /// Why the last screen capture failed, shown as a quiet hint.
    pub(crate) error: Option<String>,
}

/// Automatic macOS installer preparation (distinct from engine installs).
pub(crate) struct InstallerUiState {
    pub(crate) state: InstallerState,
    pub(crate) kind: InstallerKind,
    pub(crate) source: String,
    pub(crate) done: Arc<AtomicU64>,
    pub(crate) total: Arc<AtomicU64>,
    pub(crate) progress: u64,
    pub(crate) progress_total: u64,
}

/// Download/unpack of the selected engine bundle.
pub(crate) struct EngineInstallState {
    pub(crate) installing: bool,
    pub(crate) failed: bool,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) counter: Arc<AtomicU64>,
    pub(crate) downloaded: u64,
    pub(crate) total: u64,
}

/// In-process guest bridge and clipboard sync.
pub(crate) struct BridgeUiState {
    /// Sender that stops the in-process guest bridge with the VM.
    pub(crate) stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Whether the bridge answered its last loopback health probe.
    pub(crate) healthy: bool,
    /// One health probe at a time.
    pub(crate) health_pending: bool,
    /// Last host clipboard text pushed to the bridge.
    pub(crate) clipboard_local: String,
    /// Last bridge clipboard text pulled to the host.
    pub(crate) clipboard_remote: String,
    /// One clipboard read at a time; prevents a read/write feedback loop.
    pub(crate) clipboard_pending: bool,
    /// Last host clipboard sequence the typed (files/image) capture saw;
    /// unchanged sequences are not re-read, whatever the payload.
    pub(crate) clipboard_sequence: u32,
    /// Fingerprint (`name:size,…`) of the last typed payload this host
    /// posted. The same payload coming back from the guest is our own echo
    /// and is not re-applied to the host clipboard.
    pub(crate) clipboard_posted_fingerprint: String,
    /// Id of the last typed payload applied from the guest.
    pub(crate) clipboard_applied_id: u64,
    /// Host text read in the same tick as a typed capture; the text
    /// decision is deferred until the capture answers.
    pub(crate) clipboard_pending_text: Option<String>,
    /// Whether the guest agent proved itself by pushing clipboard text that
    /// originated in the guest. Until then clipboard sync is not proven to
    /// work, whatever the bridge badge says.
    pub(crate) agent_active: bool,
    /// The guest agent's last network report (its interface addresses and default
    /// gateway, as text lines), when it has reported one.
    pub(crate) network_report: Option<String>,
    /// One network-report read at a time.
    pub(crate) network_pending: bool,
    /// One active-window report read at a time.
    pub(crate) active_window_pending: bool,
    /// The guest agent's latest parsed active-window report (frontmost
    /// app and window count), when it has reported one.
    pub(crate) guest_activity: Option<crate::bridge::GuestActivity>,
    /// A staged-paste poll is in flight.
    pub(crate) paste_fetch_pending: bool,
    /// Paste chord is being sent for this sequence.
    pub(crate) paste_sending: bool,
    /// Last staged-paste sequence this host already pressed the chord for.
    pub(crate) paste_handled_seq: u64,
    /// Retained claim for the in-progress staged paste:
    /// `(seq, claim token, pressed)`. The token is minted once per
    /// sequence and reused across retries so a retry after a post-claim
    /// failure can reclaim idempotently; `pressed` records that the
    /// chord already went out, so a confirm-only retry never presses twice.
    pub(crate) paste_claim: Option<(u64, String, bool)>,
    /// The automatic guest setup was already typed at this boot.
    pub(crate) auto_setup_tried: bool,
    /// The custom-forward form's host port, as typed.
    pub(crate) forward_draft_host: String,
    /// The custom-forward form's guest port, as typed.
    pub(crate) forward_draft_guest: String,
    /// The custom-forward form speaks UDP.
    pub(crate) forward_draft_udp: bool,
    /// The custom-forward form binds every host interface.
    pub(crate) forward_draft_all: bool,
    /// A fix that succeeded needs a restart; the user must confirm it.
    pub(crate) restart_pending: bool,
    /// Second click on Restart PC, so a restart is never a single accident.
    pub(crate) restart_confirm: bool,
}

/// Vulkan GPU selection for the guest.
pub(crate) struct GpuUiState {
    /// Vulkan GPU handed to the guest, as `VID:DID`, or empty.
    pub(crate) select: String,
    /// GPUs found by the bundled `reims-ctl __vulkan-probe`.
    pub(crate) gpus: Vec<gpu_probe::Gpu>,
    /// Best GPU picked automatically, unless the user overrides it.
    pub(crate) auto_choice: Option<gpu_probe::GpuChoice>,
    /// Whether the ICD probe actually answered.
    pub(crate) probe_ok: bool,
}

/// Last Doctor run: findings, quick fixes and their progress.
pub(crate) struct DoctorUiState {
    pub(crate) report: Option<PreflightReport>,
    pub(crate) warning_signature: Option<String>,
    /// Time of the last completed Doctor run, for the Settings card.
    pub(crate) ran_at: Option<std::time::Instant>,
    /// Whether the background host check is running right now.
    pub(crate) busy: bool,
    /// Host fixes probed once by Doctor, never during rendering.
    pub(crate) fixes: Vec<host_setup::HostFix>,
    /// An elevated fix is running off the UI thread.
    pub(crate) fix_busy: bool,
    /// Whether "Fix all" is applying the queue of quick fixes; cleared when the
    /// queue is empty or a restart-required fix stops it.
    pub(crate) fix_all_pending: bool,
    pub(crate) whpx_pending_reboot: bool,
}

/// Periodic host/VM resource samples behind the dashboard meters.
pub(crate) struct MetricsState {
    /// Host memory available to VMs, measured by the last Doctor run.
    pub(crate) host_available_mib: Option<u64>,
    /// Logical processors (threads), from the last Doctor run.
    pub(crate) cpu_logical: usize,
    /// Physical CPU cores, from the last Doctor run.
    pub(crate) cpu_physical: usize,
    /// Native desktop resolution, when the last Doctor run could read it.
    pub(crate) screen_native: Option<(u32, u32)>,
    /// Periodic host sample behind the dashboard resource meters.
    pub(crate) host: Option<HostMetrics>,
    /// Whether a host sample is already running.
    pub(crate) busy: bool,
    /// Live sample of the VM's QEMU process (real usage while running).
    pub(crate) vm: Option<reims_platform::VmMetrics>,
    /// Whether a VM process sample is already running.
    pub(crate) vm_busy: bool,
}

/// Interface language: the active locale, its translator and where the
/// choice came from. Mirrors [`ThemeState`]: no stored choice means
/// "follow the system", re-resolved at every launch, and an explicit pick
/// (welcome step or Settings) persists in `ui_settings.toml`.
pub(crate) struct LocaleState {
    /// Locale every migrated string renders in right now.
    pub(crate) active: Locale,
    /// Fluent bundle chain for `active` (English fallback included).
    pub(crate) translator: Translator,
    /// No stored choice yet: `active` tracks the system language.
    pub(crate) follow_system: bool,
    /// Raw OS tag (`"ru-RU"`), shown when the system language is not
    /// shipped yet.
    pub(crate) system_tag: Option<String>,
    /// Shipped locale matching `system_tag`, if any — the picker's
    /// "System" badge target and the follow-system resolution.
    pub(crate) system_locale: Option<Locale>,
    /// Language-picker search text; only rendered once the registry
    /// outgrows a scroll-free list (see the picker component).
    pub(crate) query: String,
}

impl LocaleState {
    /// Resolves the boot locale from the stored preference (if any) and
    /// the OS language, in that priority order.
    pub(crate) fn resolve(stored: Option<Locale>) -> Self {
        let system_tag = crate::i18n::detect_system_tag();
        let (active, system_locale) = crate::i18n::resolve(stored, system_tag.as_deref());
        Self {
            translator: Translator::new(active),
            active,
            follow_system: stored.is_none(),
            system_tag,
            system_locale,
            query: String::new(),
        }
    }

    /// Test seam: renders in `locale` without turning the pick into a
    /// stored choice, so preference-file assertions keep their
    /// follow-the-system shape.
    #[cfg(test)]
    pub(crate) fn pin(&mut self, locale: Locale) {
        self.active = locale;
        self.translator = Translator::new(locale);
    }

    /// Applies an explicit user pick and rebuilds the translator, so the
    /// very next frame renders in the new language.
    pub(crate) fn set_explicit(&mut self, locale: Locale) {
        self.active = locale;
        self.follow_system = false;
        self.translator = Translator::new(locale);
    }

    /// Returns to the system language (or the English fallback when the
    /// system language is not shipped).
    pub(crate) fn set_follow_system(&mut self) {
        self.follow_system = true;
        self.active = self.system_locale.unwrap_or_default();
        self.translator = Translator::new(self.active);
    }

    /// The preference worth persisting: `None` while following the
    /// system, exactly like the theme's `follow_system`.
    pub(crate) fn stored(&self) -> Option<Locale> {
        if self.follow_system {
            None
        } else {
            Some(self.active)
        }
    }

    /// Whether the active locale lays out right-to-left. Frame containers
    /// (rail/sidebar side, footer order) and per-widget rows mirror on
    /// this; text alignment mirrors on [`Self::start_align`]. Text shaping
    /// itself is the renderer's bidi handling.
    pub(crate) fn rtl(&self) -> bool {
        self.active.is_rtl()
    }

    /// The reading-start alignment for the active locale: right in RTL,
    /// left otherwise. Paragraphs and headings align to it.
    pub(crate) fn start_align(&self) -> iced::alignment::Horizontal {
        if self.rtl() {
            iced::alignment::Horizontal::Right
        } else {
            iced::alignment::Horizontal::Left
        }
    }

    /// Rewrites ASCII digits in already-formatted text to the active
    /// locale's numeral system (no-op for ASCII-digit locales). For
    /// strings built outside the translator (step numbers, percents).
    pub(crate) fn digits(&self, text: &str) -> String {
        if self.active.uses_local_digits() {
            crate::i18n::localize_digits(text)
        } else {
            text.to_owned()
        }
    }

    /// Formats one message key in the active locale.
    pub(crate) fn tr(&self, key: &str) -> String {
        self.translator.format(key)
    }

    /// Formats one message key with `{ $arg }` placeables.
    pub(crate) fn tr_args(&self, key: &str, args: &fluent_bundle::FluentArgs<'_>) -> String {
        self.translator.format_args(key, Some(args))
    }
}

/// Which dropdown (if any) is expanded in the Settings card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropdown {
    /// Interface language.
    Language,
    /// Base color preset.
    Base,
    /// Accent color preset.
    Accent,
}

/// Appearance chosen in Settings and persisted in `ui_settings.toml`.
pub(crate) struct ThemeState {
    pub(crate) mode: Mode,
    /// Current shadcn theme, cloned into iced's theme closure.
    pub(crate) theme: Theme,
    pub(crate) base: BaseColor,
    /// Accent preset chosen in Settings; `None` follows the base color.
    pub(crate) accent: Option<Accent>,
    /// Corner radius preset chosen in Settings.
    pub(crate) radius: Radius,
    /// Whether the theme follows the OS appearance (no stored choice yet).
    pub(crate) follow_system: bool,
    /// Last known window width in pixels; drives wide/narrow layouts.
    pub(crate) viewport_w: f32,
    /// Currently expanded appearance dropdown, if any.
    pub(crate) open_dropdown: Option<Dropdown>,
}

/// GitHub-release autoupdate shown by the floating update card.
pub(crate) struct UpdateUiState {
    pub(crate) state: update_check::UpdateState,
    /// Whether the floating update card is expanded (versus the pill).
    pub(crate) card_open: bool,
    /// Version the user dismissed; suppressed until a newer one is checked.
    pub(crate) dismissed_version: Option<String>,
    /// When the last update check started, gating the 15-minute re-check.
    pub(crate) last_check: Option<std::time::Instant>,
    /// Whether a release check is already in flight.
    pub(crate) check_pending: bool,
    /// Kill-switch from `ui_settings.toml`: check for updates automatically.
    pub(crate) autoupdate: bool,
    /// Update download progress in bytes, shared with the download task.
    pub(crate) downloaded: Arc<AtomicU64>,
    /// Expected update size in bytes (0 when the release did not say).
    pub(crate) total: Arc<AtomicU64>,
    /// Smoothed update download speed in bytes per second.
    pub(crate) speed: Arc<AtomicU64>,
    /// Set to stop the update download at the next chunk.
    pub(crate) cancel: Arc<AtomicBool>,
}

/// Engine build on offer in the dashboard banner, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineUpdateState {
    /// No newer subscribed build than the recorded engine.
    Idle,
    /// A newer subscribed build was found; applying it is one click away.
    Available {
        /// Build that can be downloaded/applied.
        candidate: EngineRelease,
        /// Engine id the VM is currently recorded to use.
        current_id: String,
    },
    /// The candidate is downloaded but could not be applied yet because
    /// the VM is running or suspended; applying waits for a stopped VM.
    ReadyToApply {
        /// Downloaded build waiting to be applied.
        candidate: EngineRelease,
    },
}

impl EngineUpdateState {
    /// Build currently on offer, when any variant carries one.
    pub(crate) fn candidate(&self) -> Option<&EngineRelease> {
        match self {
            Self::Idle => None,
            Self::Available { candidate, .. } | Self::ReadyToApply { candidate } => Some(candidate),
        }
    }
}

/// Engine-update prompt state: subscription, fetched extra catalogs and
/// the offer shown on the dashboard, mirroring [`UpdateUiState`] for the
/// launcher itself. Download progress itself stays in `EngineInstallState`.
pub(crate) struct EngineUpdateUiState {
    pub(crate) state: EngineUpdateState,
    /// Whether the dashboard banner is expanded (versus its slim row).
    pub(crate) banner_open: bool,
    /// Engine id the user dismissed; suppressed until a newer build is seen.
    pub(crate) dismissed_engine_id: Option<String>,
    /// When the last extra-catalog fetch started, gating single-flight.
    pub(crate) last_check: Option<std::time::Instant>,
    /// Whether an extra-catalog fetch is already in flight.
    pub(crate) check_pending: bool,
    /// Channels whose engine updates are offered, from `ui_settings.toml`
    /// (`engine_update_channels`). Absent means Master only.
    pub(crate) subscribed: Vec<Channel>,
    /// Fetched catalogs for subscribed channels other than the studio's
    /// current catalog channel, merged with `Studio.engines` only for
    /// evaluation so the Engine page selection UI is undisturbed.
    pub(crate) catalogs: Vec<EngineRelease>,
    /// Candidate engine id to apply automatically once its download
    /// finishes, set only by the banner's update action.
    pub(crate) pending_apply: Option<String>,
}

impl EngineUpdateUiState {
    /// Whether `channel`'s engine updates are currently offered.
    pub(crate) fn subscribes(&self, channel: Channel) -> bool {
        self.subscribed.contains(&channel)
    }

    /// Whether this exact engine id was dismissed by the user.
    pub(crate) fn is_dismissed(&self, engine_id: &str) -> bool {
        self.dismissed_engine_id.as_deref() == Some(engine_id)
    }
}

/// System-tray presence and the single-instance pipe focus flag.
pub(crate) struct TrayState {
    /// Minimize to the tray instead of quitting when the window closes,
    /// from `ui_settings.toml`.
    pub(crate) minimize: bool,
    /// Signature of the tray menu model last pushed to the platform tray,
    /// so the tick handler rebuilds the menu only when it changes.
    pub(crate) menu_signature: String,
    /// Whether the platform tray icon was created at boot.
    pub(crate) available: bool,
    /// Set by the pipe server thread when a `--cli focus` (or a second GUI
    /// launch) asks this instance to come forward; consumed on tick.
    pub(crate) pipe_focus: Arc<AtomicBool>,
}

/// Application state: shell-level fields plus one sub-state per domain, so a
/// domain's progress and flags live together instead of as loose fields.
pub(crate) struct Studio {
    pub(crate) portable_root: PathBuf,
    pub(crate) sentinel: PathBuf,
    pub(crate) ticks: u64,
    /// When this launcher session booted; gates time-based periodic work
    /// whose cadence must not depend on the (adaptive) tick rate.
    pub(crate) booted_at: std::time::Instant,
    pub(crate) channel: Channel,
    pub(crate) bridge_token: String,
    pub(crate) stage: Stage,
    pub(crate) engines: Vec<EngineRelease>,
    pub(crate) selected_engine: Option<usize>,
    pub(crate) catalog_state: CatalogState,
    pub(crate) pending_action: Option<Job<()>>,
    pub(crate) last_action: Option<ActionFeedback>,
    pub(crate) installed_engine_id: Option<String>,
    pub(crate) vm_name: String,
    pub(crate) status: Notice,
    pub(crate) toasts: Store,
    pub(crate) logs: LogBuffer,
    pub(crate) log_page: usize,
    pub(crate) paused: bool,
    /// The launcher log starts collapsed: guest tools own the home screen.
    pub(crate) show_logs: bool,
    /// Cached `vm.toml` so rendering never touches the disk.
    pub(crate) vm_config: Option<VmConfig>,
    pub(crate) form: VmFormState,
    pub(crate) vm: VmRuntimeState,
    pub(crate) snapshots: SnapshotUiState,
    pub(crate) suspend: SuspendUiState,
    pub(crate) preview: PreviewState,
    pub(crate) installer: InstallerUiState,
    pub(crate) engine_install: EngineInstallState,
    pub(crate) bridge: BridgeUiState,
    pub(crate) gpu: GpuUiState,
    pub(crate) doctor: DoctorUiState,
    pub(crate) metrics: MetricsState,
    pub(crate) theme: ThemeState,
    pub(crate) locale: LocaleState,
    pub(crate) update: UpdateUiState,
    pub(crate) engine_update: EngineUpdateUiState,
    pub(crate) tray: TrayState,
}

/// The single blocking overlay the launcher can show.
///
/// One slot makes precedence explicit instead of a combination of flags.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Modal {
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
pub(crate) enum Field {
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

/// One host modifier row of the keymap settings: which physical key group
/// a [`Message::SetKeymapMod`] edit controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyMod {
    /// The Ctrl key group.
    Ctrl,
    /// The Alt/Option key group.
    Alt,
    /// The Windows/Super key group (also spelled Cmd on the host side).
    Super,
    /// The Shift key group.
    Shift,
}

/// Messages produced by widgets and subscriptions.
#[derive(Debug, Clone)]
pub(crate) enum Message {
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
    /// Result of the off-thread system appearance probe.
    SystemModeDetected(Mode),
    /// Switch the base color preset.
    SetUiBase(BaseColor),
    /// Switch the accent preset from its dropdown (`None` = follow base).
    SetUiAccent(Option<Accent>),
    /// Expand or collapse one appearance dropdown.
    ToggleDropdown(Dropdown),
    /// Switch the corner radius preset.
    SetUiRadius(Radius),
    /// Switch the interface language to an explicit pick.
    SetLanguage(Locale),
    /// Follow the OS language instead of a stored choice.
    SetLanguageSystem,
    /// Language-picker search text.
    LanguageQuery(String),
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
    /// Off-thread guest-window discovery finished: the QEMU pid and the
    /// guest window handle it found, each when known.
    GuestWindowDiscovered(u64, Option<u32>, Option<reims_platform::GuestWindowHandle>),
    /// Result of applying CPU affinity / EcoQoS / memory priority to QEMU.
    VmTuningDone(Result<String, String>),
    /// Result of the background host checks.
    DoctorFinished(Result<Diagnosis, String>),
    /// Acknowledge advisory findings.
    AckWarnings(bool),
    /// Forward the guest's SSH port on this host alone.
    ToggleSshForward(bool),
    /// Forward the guest's file sharing on every host interface.
    ToggleSmbForward(bool),
    /// Forward the guest's Screen Sharing on every host interface.
    ToggleScreenSharingForward(bool),
    /// Type the guest-tools bootstrap automatically at the first start.
    ToggleAutoGuestSetup(bool),
    /// Lock the guest window to the guest resolution's aspect ratio.
    ToggleLockAspect(bool),
    /// Resolve the guest resolution from the target display at every start.
    ToggleAutoResolution(bool),
    /// Start with the guest window borderless.
    ToggleBorderless(bool),
    /// Sync clipboard files and images, not only text.
    ToggleClipboardFiles(bool),
    /// Apply a whole keymap preset (Raw or macOS shortcuts) to the form
    /// and, when a VM already exists, to its saved config — modifiers
    /// only, bindings survive. The Custom tab sends this too: it sets
    /// the session forced-custom flag and changes no row.
    SetKeymapPreset(KeymapPreset),
    /// Set one modifier row of the keymap to a new guest target.
    SetKeymapMod(KeyMod, ModTarget),
    /// Edit the host side of per-VM binding row by index (draft text).
    EditKeymapBindingHost(usize, String),
    /// Edit the guest side of per-VM binding row by index (draft text).
    EditKeymapBindingGuest(usize, String),
    /// Append an empty per-VM binding draft row.
    AddKeymapBinding,
    /// Add a complete per-VM binding from a quick-add chip (host, guest).
    AddKeymapBindingPreset(&'static str, &'static str),
    /// Delete per-VM binding draft row by index.
    DeleteKeymapBinding(usize),
    /// Add one preset forward (0 SSH, 1 file sharing, 2 Screen Sharing).
    AddPresetForward(usize),
    /// Remove the forward at this index from the VM's configuration.
    RemoveForward(usize),
    /// Switch the forward at this index between this host alone and every interface.
    CycleForwardBind(usize),
    /// The custom-forward form's host port, as typed.
    ForwardDraftHost(String),
    /// The custom-forward form's guest port, as typed.
    ForwardDraftGuest(String),
    /// The custom-forward form speaks UDP.
    ForwardDraftUdp(bool),
    /// The custom-forward form binds every host interface.
    ForwardDraftAll(bool),
    /// Add the custom-forward form's forward to the VM's configuration.
    AddForward,
    /// Result of a catalog download.
    CatalogFetched(Result<Vec<EngineRelease>, String>),
    /// Result of the silent background catalog refresh at boot.
    CatalogBootRefreshed(Result<Vec<EngineRelease>, String>),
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
    /// Open a native file picker for a custom installer image.
    PickInstallerImage,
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
        /// Localized fix title, for the status line.
        label: String,
        /// Finding code of the fix; the handler marks completion by code,
        /// never by comparing display text.
        code: String,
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
    /// Typed host clipboard capture (files/image), when file sync is on.
    HostTypedClipboard(crate::bridge::HostTypedCapture),
    /// Result of pushing a typed (files/image) payload to the bridge:
    /// `Ok` carries `(fingerprint, sequence)` — the fingerprint to stamp
    /// as the echo guard (empty is the `Unchanged` sentinel: stamp only
    /// the sequence) and the clipboard sequence the post belonged to.
    TypedClipboardPosted(Result<(String, u32), String>),
    /// Typed bridge clipboard read for the guest-to-host direction.
    GuestTypedClipboard(Result<crate::bridge::GuestTypedClipboard, String>),
    /// Result of reading the guest agent's network report from the bridge.
    GuestNetworkRead(Result<String, String>),
    /// Result of reading the guest agent's active-window report from the bridge.
    GuestActiveWindowRead(Result<String, String>),
    /// The bridge reported a guest paste staged and waiting for the chord
    /// (`Some(seq)`), or none pending (`None`).
    GuestPastePending(Result<Option<u64>, String>),
    /// The paste chord send finished for this sequence (or failed).
    GuestPasteSent(crate::bridge::PasteSendResult),
    /// The guest clipboard text was written to the host clipboard.
    ClipboardWritten,
    /// Ask to type the guest bootstrap command into the guest via QMP.
    TypeGuestSetup,
    /// Result of typing the bootstrap command into the guest.
    GuestSetupTyped(Result<(), String>),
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
    /// Write a redacted diagnostics bundle (zip) into the portable folder.
    ExportDiagnostics,
    /// Diagnostics bundle export finished: `Ok` carries the zip path.
    DiagnosticsExported(Result<String, String>),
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
    /// Result of fetching subscribed channels' catalogs beyond the current
    /// catalog channel, used only to evaluate engine update offers.
    EngineCatalogsRefreshed(Result<Vec<EngineRelease>, String>),
    /// Hide the engine update banner until a newer build is found.
    DismissEngineUpdate,
    /// Expand or collapse the engine update banner.
    ToggleEngineUpdateBanner,
    /// Open the candidate build on the Engine page.
    ViewEngineUpdate,
    /// Download (if needed) and apply the offered engine build.
    InstallEngineUpdate,
    /// Subscribe or unsubscribe one channel's engine updates.
    SetEngineUpdateChannel(Channel, bool),
    /// Show/focus the main window (tray Open item or tray icon click).
    TrayOpen,
    /// The window's close button was requested; intercepted so the
    /// tray-minimize preference can keep the launcher running instead.
    WindowCloseRequested(iced::window::Id),
    /// Enable or disable minimizing to the tray on window close.
    SetTrayMinimize(bool),
    /// The window was resized; carries the new size for responsive layouts.
    WindowResized(iced::Size),
}

/// The engine release currently selected in the catalog, if any.
pub(crate) fn selected(studio: &Studio) -> Option<&EngineRelease> {
    studio
        .selected_engine
        .and_then(|index| studio.engines.get(index))
}

/// Records the duration of the most recent action of a given kind and returns
/// the id of its completion toast, so callers can retitle it with a better
/// result message.
pub(crate) fn finish_action(studio: &mut Studio, kind: ActionKind, outcome: ActionResult) -> u64 {
    let elapsed_ms = match studio.pending_action.take() {
        Some(job) if job.kind == kind => job.elapsed_ms(),
        // An idle load measures nothing, and another action's job is not this
        // action's clock, so both record zero.
        _ => Load::<()>::Idle
            .elapsed()
            .map_or(0, |elapsed| elapsed.as_millis()),
    };
    let label = kind.label(&studio.locale.translator);
    studio.last_action = Some(ActionFeedback {
        kind,
        label: label.clone(),
        elapsed_ms,
        ok: outcome == ActionResult::Succeeded,
    });
    let load = match outcome {
        ActionResult::Succeeded => Load::Ready(studio.locale.tr_args(
            "act-completed-in",
            &crate::i18n::make_args([(
                "ms",
                crate::i18n::num_arg(u64::try_from(elapsed_ms).unwrap_or(u64::MAX)),
            )]),
        )),
        ActionResult::Failed => Load::Failed(studio.status.text.clone()),
    };
    studio
        .toasts
        .finish(load, &label, &studio.locale.translator)
}

impl Studio {
    /// Replaces the status line and appends the same text to the log.
    ///
    /// `push_log` respects the paused state, so a paused log keeps its lines
    /// while the footer still shows the new status.
    pub(crate) fn notify(&mut self, tone: Tone, text: impl Into<String>) {
        let text = text.into();
        self.status = Notice::with_tone(tone, text.clone());
        self.push_log(text);
    }

    /// Appends a log line unless the user paused the live view.
    pub(crate) fn push_log(&mut self, line: impl Into<String>) {
        if !self.paused {
            self.logs.push(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ActionKind;
    use crate::state::{Job, Load};

    #[test]
    fn idle_is_neither_busy_nor_settled() {
        let load: Load<()> = Load::Idle;
        assert!(!load.is_busy());
        assert!(load.ready().is_none());
        assert!(load.failed().is_none());
        assert!(load.progress().is_none());
        assert!(load.elapsed().is_none());
    }

    #[test]
    fn loading_is_busy_until_it_reports_progress() {
        let mut load: Load<()> = Load::loading();
        assert!(load.is_busy());
        assert_eq!(load.progress(), None);
        load.set_progress(3, 10);
        assert_eq!(load.progress(), Some((3, 10)));
        assert!(load.elapsed().is_some());
    }

    #[test]
    fn settled_loads_keep_their_payload() {
        let ready: Load<u8> = Load::Ready(7);
        assert!(!ready.is_busy());
        assert_eq!(ready.ready(), Some(&7));
        assert!(ready.failed().is_none());
        assert_eq!(ready.progress(), None);

        let failed: Load<u8> = Load::Failed(String::from("no network"));
        assert!(!failed.is_busy());
        assert_eq!(failed.failed(), Some("no network"));
        assert!(failed.ready().is_none());
    }

    #[test]
    fn progress_is_ignored_once_the_load_settled() {
        let mut ready: Load<()> = Load::Ready(());
        ready.set_progress(1, 2);
        assert!(ready.progress().is_none());
    }

    #[test]
    fn job_carries_its_action_and_reports_progress() {
        let mut job: Job<()> = Job::start(ActionKind::Install);
        assert_eq!(job.kind, ActionKind::Install);
        assert!(job.is_busy());
        assert_eq!(job.progress(), None);
        job.set_progress(512, 1024);
        assert_eq!(job.progress(), Some((512, 1024)));
        assert!(job.elapsed_ms() < 5_000);
    }

    #[test]
    fn finished_job_stops_being_busy() {
        let job: Job<()> = Job {
            kind: ActionKind::Doctor,
            state: Load::Ready(()),
        };
        assert!(!job.is_busy());
        assert_eq!(job.elapsed_ms(), 0);
        let job: Job<()> = Job {
            kind: ActionKind::Doctor,
            state: Load::Failed(String::from("boom")),
        };
        assert!(!job.is_busy());
        assert_eq!(job.elapsed_ms(), 0);
    }
}
