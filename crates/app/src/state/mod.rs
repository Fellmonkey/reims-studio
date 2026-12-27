//! Core application state: the studio model, setup steps, messages and related types.

mod apps_state;
mod bridge_state;
mod host_integration;
mod job;
mod message;
mod setup;
mod shortcuts_state;
mod ui_state;
mod view_choice;
mod vm_state;

pub(crate) use apps_state::{
    AppFailure, AppJobView, AppTile, AppTileState, AppsUiState, DeferredInstall, DeferredWait,
    InstallKind, InstallModal, InstallSelection, PendingJob, PendingJobKind, RunningApp,
    filtered_tiles, tile_state,
};
pub(crate) use bridge_state::{BridgeExit, BridgeSession, VmBridgeSession};
pub(crate) use host_integration::HostIntegrationUiState;
pub(crate) use job::{ActionFeedback, ActionKind, ActionResult, Job, Load, Page, SetupStep, Stage};
pub(crate) use message::Message;
pub(crate) use setup::{
    CatalogState, Diagnosis, Field, InstallerKind, InstallerState, KeyMod, VmCreateJob,
};
pub(crate) use shortcuts_state::{ShortcutAction, ShortcutActionOutcome, ShortcutsUiState};
#[cfg(test)]
pub(crate) use ui_state::GithubStarPhase;
pub(crate) use ui_state::{
    BridgeUiState, DataMigrateUiState, DiagnosticsDialogData, DoctorUiState, Dropdown,
    EngineUpdateState, EngineUpdateUiState, FullscreenHotkeyState, GithubStarUiState, GpuUiState,
    LocaleState, LogUiState, MetricsState, PendingFrontmostPaste, PipeUiState, ThemeState,
    TrayState, UpdateUiState,
};
pub(crate) use view_choice::{
    RunningProfile, ViewChoiceOutcome, mode_for_view, preferred_mode_key, profile_key,
    restart_hint_needed, running_profile, selected_view, view_choice_outcome, view_switched_key,
};
pub(crate) use vm_state::{
    AutoinstallUiState, DiskImportState, DiskImportUiState, EngineInstallState, InstallerUiState,
    PendingResizeView, PreviewState, SnapshotConfirm, SnapshotUiState, SuspendUiState,
    VmCloneConfirm, VmConfirm, VmFormState, VmManagerUiState, VmOpKind, VmRuntimeState,
    VmSnapshotConfirm, VmStorageMoveUiState,
};

use crate::HelpEntry;
use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::ui::toast::Store;
use reims_core::prelude::Channel;
use reims_core::prelude::DefaultViewMode;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::LogBuffer;
use reims_core::prelude::VmConfig;
use std::path::PathBuf;

pub(crate) const TICKS_TO_CLEAR_SENTINEL: u64 = 12;
/// Default guest RAM for a new VM, in MiB. Sourced from the core contract
/// (a `u32` there); kept as `u64` here so existing app callers are unchanged.
pub(crate) const DEFAULT_RAM_MIB: u64 = reims_core::contracts::DEFAULT_RAM_MIB as u64;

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
    pub(crate) stage: Stage,
    /// Whether the portable root already held VMs at boot. Gates the
    /// setup wizard's exit-to-dashboard door (and boot skips the
    /// wizard outright) so an existing setup is never trapped in
    /// first-run when the flag file is missing.
    pub(crate) has_existing_vms: bool,
    pub(crate) engines: Vec<EngineRelease>,
    pub(crate) selected_engine: Option<usize>,
    pub(crate) catalog_state: CatalogState,
    pub(crate) pending_action: Option<Job<()>>,
    pub(crate) last_action: Option<ActionFeedback>,
    pub(crate) installed_engine_id: Option<String>,
    pub(crate) status: Notice,
    pub(crate) toasts: Store,
    pub(crate) logs: LogBuffer,
    /// Log panel view state (tabs, search, follow, tails); see [`LogUiState`].
    pub(crate) logs_ui: LogUiState,
    /// Cached `vm.toml` so rendering never touches the disk.
    pub(crate) vm_config: Option<VmConfig>,
    pub(crate) form: VmFormState,
    pub(crate) vm: VmRuntimeState,
    pub(crate) snapshots: SnapshotUiState,
    /// Machines-page inventory of every VM under `vms/`.
    pub(crate) vms: VmManagerUiState,
    pub(crate) suspend: SuspendUiState,
    pub(crate) autoinstall: AutoinstallUiState,
    pub(crate) preview: PreviewState,
    pub(crate) installer: InstallerUiState,
    pub(crate) disk_import: DiskImportUiState,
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
    /// Single-instance pipe lifecycle counter.
    pub(crate) pipe: PipeUiState,
    pub(crate) fullscreen_hotkey: FullscreenHotkeyState,
    /// Settings data-folder move state.
    pub(crate) data_migrate: DataMigrateUiState,
    /// Settings host-integration cleanup state.
    pub(crate) host_integration: HostIntegrationUiState,
    /// GitHub-star header button and floating popup state.
    pub(crate) github_star: GithubStarUiState,
    /// Active Stream session (Stream display profile) and last status.
    pub(crate) stream: crate::stream_session::StreamUiState,
    /// App library screen: list, icons, search and per-app activity.
    pub(crate) apps: AppsUiState,
    /// `--launch-app` orchestrator: active flow, queue, dedup and tray
    /// attention flag.
    pub(crate) launch_app: crate::launch_app::LaunchAppState,
    /// Settings "Shortcuts and file types" card state.
    pub(crate) shortcuts: ShortcutsUiState,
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
    /// Copying a large log text needs explicit confirmation first; the
    /// pending text lives in `LogUiState::large_copy_pending`.
    LargeLogCopy,
    /// A finished diagnostics export, summarized for the user before they
    /// attach the archive; the payload lives in
    /// `LogUiState::diagnostics_dialog`.
    DiagnosticsExport,
    /// Confirmation before a display-profile switch restarts the running VM.
    ViewSwitchRestart {
        /// Preferred view mode the switch applies after the restart.
        target: DefaultViewMode,
    },
    /// Confirmation before deleting `installer.img`; carries its size.
    RemoveInstaller {
        /// Bytes the installer image occupies now.
        size_bytes: u64,
    },
}

/// The engine release currently selected in the catalog, if any.
pub(crate) fn selected(studio: &Studio) -> Option<&EngineRelease> {
    studio
        .selected_engine
        .and_then(|index| studio.engines.get(index))
}

/// One remembered [`can_continue`] verdict and the input fingerprint it was
/// computed from.
#[derive(Debug, Clone)]
struct ContinueGateEntry {
    fingerprint: u64,
    allowed: bool,
    reason: String,
}

/// Memoized [`can_continue`] verdicts, one per setup step, each stamped with
/// the fingerprint of the inputs it was computed from.
///
/// The setup footer asks the gate several times per frame, and one answer is
/// not free: Doctor clones a preflight report, Configure probes the installer
/// source file and validates the whole VM form. A verdict is reused until an
/// input's fingerprint changes.
#[derive(Debug)]
pub(crate) struct ContinueGate {
    entries: [Option<ContinueGateEntry>; SetupStep::ALL.len()],
}

impl Default for ContinueGate {
    fn default() -> Self {
        Self {
            entries: std::array::from_fn(|_| None),
        }
    }
}

impl ContinueGate {
    /// The remembered verdict for `step`, when `fingerprint` still names its
    /// inputs.
    pub(crate) fn cached(&self, step: SetupStep, fingerprint: u64) -> Option<(bool, String)> {
        self.entries[step.index()]
            .as_ref()
            .filter(|entry| entry.fingerprint == fingerprint)
            .map(|entry| (entry.allowed, entry.reason.clone()))
    }

    /// Remembers one verdict for the next frame.
    pub(crate) fn store(&mut self, step: SetupStep, fingerprint: u64, verdict: (bool, String)) {
        self.entries[step.index()] = Some(ContinueGateEntry {
            fingerprint,
            allowed: verdict.0,
            reason: verdict.1,
        });
    }
}

impl Studio {
    /// The engine to act on: the installed engine's id while one is
    /// recorded, else the selected catalog engine's id.
    pub(crate) fn engine_id(&self) -> Option<&str> {
        self.installed_engine_id
            .as_deref()
            .or_else(|| selected(self).map(|engine| engine.engine_id.as_str()))
    }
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
        label,
        elapsed_ms,
        ok: outcome == ActionResult::Succeeded,
    });
    let detail = match outcome {
        ActionResult::Succeeded => NoticeText::key_args(
            "act-completed-in",
            [(
                "ms",
                NoticeArg::number(u64::try_from(elapsed_ms).unwrap_or(u64::MAX)),
            )],
        ),
        ActionResult::Failed => studio.status.text.clone(),
    };
    // The badge keeps the label formatted now (a historical record), while
    // the toast stores the key and resolves it with the sentence at frame
    // time, so a language switch re-renders the whole toast.
    studio
        .toasts
        .finish(outcome, detail, NoticeText::key(kind.label_key()))
}

impl Studio {
    /// Resets the fields that describe the current or last VM run after a
    /// stop transition: start time, liveness misses, last QMP status, live
    /// VM metrics and any preview error. The last preview frame is kept so
    /// the preview stays useful while stopped.
    ///
    /// Deliberately does *not* call [`VmRuntimeState::mark_stopped`]:
    /// bumping the guest-window generation is the stop transition's job, so
    /// callers invoke `studio.vm.mark_stopped()` explicitly (as they already
    /// did) alongside this reset. Callers that only partially reset — e.g.
    /// the installer retry in `actions/update/install.rs`, which also
    /// clears `launch_error` and keeps status/metrics/preview state — do
    /// not use this helper.
    pub(crate) fn reset_vm_run_state(&mut self) {
        self.vm.started_at = None;
        self.vm.liveness_misses = 0;
        self.vm.status = None;
        self.metrics.vm = None;
        self.preview.error = None;
    }

    /// Replaces the status line and appends the same text to the log.
    pub(crate) fn notify(&mut self, tone: Tone, text: impl Into<String>) {
        let text = text.into();
        self.status = Notice::with_tone(tone, text.clone());
        self.push_log(text);
    }

    /// Appends a log line. Ingest is never dropped: pausing only freezes
    /// the App-tab view (`logs_ui.frozen_len`), so lines appended while
    /// paused appear on resume instead of vanishing. An error line
    /// appended while the panel is collapsed counts toward the
    /// unseen-errors badge.
    pub(crate) fn push_log(&mut self, line: impl Into<String>) {
        let line = line.into();
        if !self.logs_ui.show_logs
            && crate::log_view::classify_line(&line) == crate::log_view::LogLevel::Error
        {
            self.logs_ui.unseen_errors = self.logs_ui.unseen_errors.saturating_add(1);
        }
        self.logs.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_key_notice_rerenders_after_a_language_switch() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        // Stored once, exactly as a handler would leave it.
        studio.status = Notice::key(Tone::Success, "act-keymap-saved");
        let english = studio.status.resolve(&studio.locale.translator);
        assert!(english.starts_with("Keymap saved"), "{english}");

        // Same stored notice, new locale: the view resolves it again.
        studio.locale.pin(crate::i18n::Locale::RUSSIAN);
        let russian = studio.status.resolve(&studio.locale.translator);
        assert!(russian.starts_with("Карта клавиш"), "{russian}");
        assert_ne!(english, russian, "the stored notice must follow the locale");
    }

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

    /// The gate serves a verdict only for the step and fingerprint it was
    /// computed from: any changed input (or another step) recomputes.
    #[test]
    fn continue_gate_serves_only_the_matching_step_and_fingerprint() {
        let mut gate = ContinueGate::default();
        assert_eq!(gate.cached(SetupStep::Configure, 7), None);
        gate.store(SetupStep::Configure, 7, (true, String::from("ready")));
        assert_eq!(
            gate.cached(SetupStep::Configure, 7),
            Some((true, String::from("ready")))
        );
        assert_eq!(
            gate.cached(SetupStep::Configure, 8),
            None,
            "a changed input fingerprint recomputes"
        );
        assert_eq!(
            gate.cached(SetupStep::Doctor, 7),
            None,
            "a verdict belongs to one step"
        );
        gate.store(SetupStep::Configure, 8, (false, String::from("blocked")));
        assert_eq!(
            gate.cached(SetupStep::Configure, 8),
            Some((false, String::from("blocked"))),
            "the newest verdict replaces the older one"
        );
        assert_eq!(gate.cached(SetupStep::Configure, 7), None);
    }
}
