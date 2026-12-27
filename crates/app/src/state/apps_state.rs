//! App library UI state for the Apps screen.
//!
//! The library list is fed by the per-VM app registry and the guest
//! `list_apps` job; the view model and the pure helpers (filtering, ordering
//! and the per-tile state derivation) live here so the screen renders only
//! state.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use super::job::Load;

/// One installed app entry from the guest app registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppTile {
    /// Bundle identifier, e.g. `com.apple.Safari`.
    pub(crate) bundle: String,
    /// Display name.
    pub(crate) name: String,
    /// Short version string, when the guest reports one.
    pub(crate) version: Option<String>,
    /// Architectures the app supports (`arm64`, `x86_64`).
    pub(crate) arch: Vec<String>,
    /// Whether the app was installed through the launcher and can be
    /// removed from here.
    pub(crate) managed: bool,
    /// Guest path of the installed bundle.
    pub(crate) installed_path: String,
    /// Icon cache key (`app-icons/<sha>.png`), when one is available.
    pub(crate) icon_key: Option<String>,
}

/// One app job shown on the screen (install, uninstall, refresh, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppJobView {
    /// Internal job token (matches the pending-job table).
    pub(crate) id: u64,
    /// Operation name (`install`, `install_pkg`, `uninstall`, `list_apps`, ...).
    pub(crate) op: String,
    /// Human label for the progress banner.
    pub(crate) label: String,
    /// Bundle the job targets, when it targets one app.
    pub(crate) bundle: Option<String>,
    /// When the job started, for the elapsed time.
    pub(crate) started: Instant,
}

/// One running app reported by the Stream window snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunningApp {
    /// Guest process id.
    pub(crate) pid: i32,
    /// Number of open app windows.
    pub(crate) windows: u32,
    /// Whether every open window is minimized.
    pub(crate) minimized: bool,
    /// Frontmost window id, for `raise_window`.
    pub(crate) window_id: Option<u32>,
}

/// Last failed app operation, attached to its tile and shown in the status
/// line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppFailure {
    /// Bundle id the failure belongs to.
    pub(crate) bundle: String,
    /// App name shown beside the error.
    pub(crate) name: String,
    /// Guest error code (`UnsupportedArch`, ...).
    pub(crate) code: String,
    /// User-facing failure text.
    pub(crate) message: String,
}

/// Installer kind selected in the install modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallKind {
    /// `.dmg` disk image (user channel).
    Dmg,
    /// `.pkg` installer package (root package helper).
    Pkg,
    /// `.app` application bundle (user channel).
    App,
}

impl InstallKind {
    /// Classifies a picked path by its extension or `.app` directory name.
    pub(crate) fn for_path(path: &std::path::Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        if name.len() > 4 && name.ends_with(".app") && path.is_dir() {
            return Some(Self::App);
        }
        match path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("dmg") => Some(Self::Dmg),
            Some("pkg") => Some(Self::Pkg),
            Some("app") => Some(Self::App),
            _ => None,
        }
    }

    /// Whether the installer needs the root package helper.
    pub(crate) fn needs_pkg_helper(self) -> bool {
        self == Self::Pkg
    }
}

/// One picked installer file/bundle waiting for confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallSelection {
    /// Host path chosen in the native picker.
    pub(crate) path: PathBuf,
    /// Display name of the chosen file or bundle.
    pub(crate) name: String,
    /// Installer kind.
    pub(crate) kind: InstallKind,
}

/// State of the install modal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InstallModal {
    /// Chosen installer, when one was picked.
    pub(crate) selection: Option<InstallSelection>,
    /// Inline picker error key (`apps-error-invalid-bundle`, ...), if any.
    pub(crate) error_key: Option<&'static str>,
}

/// What a pending asynchronous app job does when its result arrives.
#[derive(Debug, Clone)]
pub(crate) enum PendingJobKind {
    /// `list_apps` refresh; `announce` shows the refreshed toast.
    Refresh {
        /// Whether the success toast is shown (manual refresh only).
        announce: bool,
    },
    /// `install` or `install_pkg`; staging cleanup dir and display name.
    Install {
        /// Display name of the staged installer.
        name: String,
        /// Staged inbox folder to remove after the job completes.
        staged: Option<crate::apps_registry::StagedInstall>,
        /// Requested outside the Apps page (`--install-app`, pipe or CLI):
        /// failures also raise the tray attention badge and log.
        external: bool,
    },
    /// `launch` job from the library or the `--launch-app` hook.
    Launch {
        /// Bundle id, when the app is known.
        bundle: Option<String>,
        /// App display name, when known.
        name: String,
        /// Launch target text from the CLI hook.
        target: String,
        /// Whether failures use the `--launch-app` notification path.
        notify_launch: bool,
    },
    /// `uninstall` job for a managed app.
    Uninstall {
        /// Bundle id being removed.
        bundle: String,
        /// App display name.
        name: String,
        /// Requested outside the Apps page (pipe/CLI): failures also raise
        /// the tray attention badge and log.
        external: bool,
    },
    /// `raise_window` job for a running app.
    Raise {
        /// Bundle id being raised.
        bundle: String,
        /// App display name.
        name: String,
    },
}

/// One pending app job tracked across the asynchronous guest round trip.
#[derive(Debug, Clone)]
pub(crate) struct PendingJob {
    /// VM folder name the job belongs to.
    pub(crate) vm: String,
    /// What to do when the job finishes.
    pub(crate) kind: PendingJobKind,
}

/// An external install accepted by the launch/install flow whose staging
/// task is spawned by the next Apps tick (the flow hand-off cannot return a
/// task).
#[derive(Clone)]
pub(crate) struct DeferredInstall {
    /// Internal job token.
    pub(crate) token: u64,
    /// VM folder name.
    pub(crate) vm: String,
    /// Validated installer selection to stage.
    pub(crate) selection: InstallSelection,
}

/// A job receipt waiting for its wait task to be spawned (used by the
/// `--launch-app` hook, which cannot return an iced task).
#[derive(Clone)]
pub(crate) struct DeferredWait {
    /// Internal job token.
    pub(crate) token: u64,
    /// VM folder name.
    pub(crate) vm: String,
    /// Receipt returned by the service.
    pub(crate) receipt: crate::bridge::apps::AppsJobReceipt,
    /// Service handle to wait on.
    pub(crate) service: reims_guest_bridge::AppsJobService,
}

/// App library screen state (list, icons, search and per-app activity).
pub(crate) struct AppsUiState {
    /// VM folder name the visible list/state belongs to.
    pub(crate) vm: Option<String>,
    /// Installed apps, loaded from the guest app registry.
    pub(crate) list: Load<Vec<AppTile>>,
    /// Decoded app icons keyed by [`AppTile::icon_key`].
    pub(crate) icons: HashMap<String, iced::widget::image::Handle>,
    /// Client-side search text.
    pub(crate) query: String,
    /// Running apps keyed by bundle id.
    pub(crate) running: BTreeMap<String, RunningApp>,
    /// At most one app job in flight at a time.
    pub(crate) active_job: Option<AppJobView>,
    /// Last failed app operation, for the error tile.
    pub(crate) failed: Option<AppFailure>,
    /// Last screen-level failure key for the inline alert.
    pub(crate) last_error_key: Option<&'static str>,
    /// Localized inline-alert body for [`Self::last_error_key`].
    pub(crate) last_error_text: Option<String>,
    /// Install modal, when open.
    pub(crate) install_modal: Option<InstallModal>,
    /// Bundle awaiting uninstall confirmation, when open.
    pub(crate) confirm_uninstall: Option<String>,
    /// Display name of an in-flight install whose bundle is not known yet.
    pub(crate) pending_install_name: Option<String>,
    /// Last completed refresh time, Unix milliseconds.
    pub(crate) last_refresh_ms: Option<u64>,
    /// Whether the current VM's list was auto-synced once this session.
    pub(crate) auto_synced_vm: Option<String>,
    /// Whether the Apps page was open on the previous tick (re-opening it
    /// triggers a fresh automatic sync).
    pub(crate) page_open: bool,
    /// Monotonic internal job token counter.
    next_token: u64,
    /// Pending jobs keyed by internal token.
    pub(crate) pending: HashMap<u64, PendingJob>,
    /// Receipts waiting for their wait task to be spawned.
    pub(crate) deferred_waits: Vec<DeferredWait>,
    /// External installs waiting for their staging task to be spawned.
    pub(crate) deferred_installs: Vec<DeferredInstall>,
}

impl Default for AppsUiState {
    fn default() -> Self {
        Self {
            vm: None,
            list: Load::Idle,
            icons: HashMap::new(),
            query: String::new(),
            running: BTreeMap::new(),
            active_job: None,
            failed: None,
            last_error_key: None,
            last_error_text: None,
            install_modal: None,
            confirm_uninstall: None,
            pending_install_name: None,
            last_refresh_ms: None,
            auto_synced_vm: None,
            page_open: false,
            next_token: 1,
            pending: HashMap::new(),
            deferred_waits: Vec::new(),
            deferred_installs: Vec::new(),
        }
    }
}

impl AppsUiState {
    /// Allocates the next internal job token.
    pub(crate) fn next_token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1).max(1);
        token
    }

    /// Drops visible per-VM state when the active VM changes. Pending jobs
    /// of every VM survive so their results still update each VM's registry
    /// and clean up staged installers; only the visible slots reset.
    pub(crate) fn reset_for_vm(&mut self, vm: &str) {
        if self.vm.as_deref() == Some(vm) {
            return;
        }
        self.vm = Some(vm.to_owned());
        self.list = Load::Idle;
        self.icons.clear();
        self.query.clear();
        self.running.clear();
        self.active_job = None;
        self.failed = None;
        self.last_error_key = None;
        self.last_error_text = None;
        self.install_modal = None;
        self.confirm_uninstall = None;
        self.pending_install_name = None;
        self.last_refresh_ms = None;
        self.auto_synced_vm = None;
        self.page_open = false;
    }

    /// Forgets pending state for a stopped VM / dead bridge session.
    pub(crate) fn forget_vm_jobs(&mut self, vm: &str) {
        self.pending.retain(|_, job| job.vm != vm);
        self.deferred_waits.retain(|wait| wait.vm != vm);
        self.deferred_installs.retain(|install| install.vm != vm);
        if self.vm.as_deref() == Some(vm) {
            self.active_job = None;
            self.pending_install_name = None;
        }
    }

    /// Clears the inline error banner when a new operation starts.
    pub(crate) fn clear_banner(&mut self) {
        self.last_error_key = None;
        self.last_error_text = None;
    }
}

/// Per-tile state derived from the app's job, failure and running records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppTileState {
    /// Installed and idle.
    Installed,
    /// Running with the given number of open windows.
    Running {
        /// Open window count.
        windows: u32,
    },
    /// A job targets this app; `removing` is an uninstall.
    Installing {
        /// Whether the job is an uninstall.
        removing: bool,
    },
    /// The last operation on this app failed.
    Failed,
}

/// Whether `job` targets one app bundle with an installing/removing op.
fn job_targets_tile(job: &AppJobView, bundle: &str) -> bool {
    if matches!(job.op.as_str(), "list_apps" | "launch" | "raise_window") {
        return false;
    }
    job.bundle.as_deref() == Some(bundle)
}

/// The visual state of one tile.
///
/// Precedence: an app job wins over an earlier failure, a previous failure
/// stays visible until dismissed even when the app is running, and a running
/// app reads as running in the idle case.
pub(crate) fn tile_state(tile: &AppTile, apps: &AppsUiState) -> AppTileState {
    if let Some(job) = &apps.active_job
        && job_targets_tile(job, &tile.bundle)
    {
        return AppTileState::Installing {
            removing: job.op == "uninstall",
        };
    }
    if apps
        .failed
        .as_ref()
        .is_some_and(|failure| failure.bundle == tile.bundle)
    {
        return AppTileState::Failed;
    }
    if let Some(running) = apps.running.get(&tile.bundle) {
        return AppTileState::Running {
            windows: running.windows,
        };
    }
    AppTileState::Installed
}

/// The tiles visible for `query`, filtered case-insensitively on the name
/// and bundle id, sorted by name, bundle and path so the grid order is
/// stable across refreshes.
pub(crate) fn filtered_tiles<'a>(list: &'a [AppTile], query: &str) -> Vec<&'a AppTile> {
    let needle = query.trim().to_lowercase();
    let mut tiles: Vec<&AppTile> = list
        .iter()
        .filter(|tile| {
            needle.is_empty()
                || tile.name.to_lowercase().contains(&needle)
                || tile.bundle.to_lowercase().contains(&needle)
        })
        .collect();
    tiles.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.bundle.cmp(&right.bundle))
            .then_with(|| left.installed_path.cmp(&right.installed_path))
    });
    tiles
}

#[cfg(test)]
mod tests {
    use super::{
        AppFailure, AppJobView, AppTile, AppTileState, AppsUiState, PendingJob, PendingJobKind,
        RunningApp, filtered_tiles, tile_state,
    };
    use crate::state::Load;
    use std::time::Instant;

    fn tile(bundle: &str, name: &str) -> AppTile {
        AppTile {
            bundle: bundle.to_owned(),
            name: name.to_owned(),
            version: Some(String::from("1.0")),
            arch: vec![String::from("arm64")],
            managed: true,
            installed_path: format!("/Applications/{name}.app"),
            icon_key: None,
        }
    }

    #[test]
    fn filtering_matches_name_and_bundle_case_insensitively() {
        let list = vec![
            tile("com.apple.safari", "Safari"),
            tile("com.example.notes", "Notes"),
            tile("com.example.foo", "Foo"),
        ];
        let all = filtered_tiles(&list, "");
        assert_eq!(
            all.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["Foo", "Notes", "Safari"]
        );
        let bundle = filtered_tiles(&list, "APPLE.SAF");
        assert_eq!(bundle.len(), 1);
        assert_eq!(bundle[0].bundle, "com.apple.safari");
        let name = filtered_tiles(&list, "  no ");
        assert_eq!(name.len(), 1);
        assert_eq!(name[0].name, "Notes");
        assert!(filtered_tiles(&list, "zzz").is_empty());
    }

    #[test]
    fn ordering_is_stable_by_name_bundle_and_path() {
        let mut first = tile("com.example.b", "Same");
        first.installed_path = String::from("/Applications/A.app");
        let mut second = tile("com.example.a", "same");
        second.installed_path = String::from("/Applications/B.app");
        let list = vec![second, first];
        let ordered = filtered_tiles(&list, "");
        assert_eq!(ordered[0].bundle, "com.example.a");
        assert_eq!(ordered[1].bundle, "com.example.b");
    }

    #[test]
    fn tile_state_prefers_jobs_then_failure_then_running() {
        let safari = tile("com.apple.safari", "Safari");
        let mut apps = AppsUiState::default();
        assert_eq!(tile_state(&safari, &apps), AppTileState::Installed);

        apps.running.insert(
            safari.bundle.clone(),
            RunningApp {
                pid: 42,
                windows: 2,
                minimized: false,
                window_id: Some(7),
            },
        );
        assert_eq!(
            tile_state(&safari, &apps),
            AppTileState::Running { windows: 2 }
        );

        apps.failed = Some(AppFailure {
            bundle: safari.bundle.clone(),
            name: safari.name.clone(),
            code: String::from("Failed"),
            message: String::from("boom"),
        });
        assert_eq!(tile_state(&safari, &apps), AppTileState::Failed);

        apps.active_job = Some(AppJobView {
            id: 1,
            op: String::from("uninstall"),
            label: String::from("Removing Safari"),
            bundle: Some(safari.bundle.clone()),
            started: Instant::now(),
        });
        assert_eq!(
            tile_state(&safari, &apps),
            AppTileState::Installing { removing: true }
        );

        // A refresh job never marks a tile as installing.
        apps.active_job = Some(AppJobView {
            id: 2,
            op: String::from("list_apps"),
            label: String::from("Refreshing"),
            bundle: Some(safari.bundle.clone()),
            started: Instant::now(),
        });
        assert_eq!(tile_state(&safari, &apps), AppTileState::Failed);
    }

    #[test]
    fn default_state_is_idle_and_empty() {
        let apps = AppsUiState::default();
        assert!(matches!(apps.list, Load::Idle));
        assert!(apps.running.is_empty());
        assert!(apps.active_job.is_none());
        assert!(apps.failed.is_none());
        assert!(apps.last_error_key.is_none());
    }

    #[test]
    fn reset_for_vm_keeps_other_vms_pending_jobs_and_forgets_stopped_ones() {
        let mut apps = AppsUiState::default();
        apps.reset_for_vm("vm-a");
        apps.pending.insert(
            1,
            PendingJob {
                vm: String::from("vm-a"),
                kind: PendingJobKind::Refresh { announce: false },
            },
        );
        apps.pending.insert(
            2,
            PendingJob {
                vm: String::from("vm-b"),
                kind: PendingJobKind::Refresh { announce: false },
            },
        );
        apps.reset_for_vm("vm-b");
        assert!(
            apps.pending.contains_key(&1) && apps.pending.contains_key(&2),
            "background jobs keep running across a VM switch"
        );
        apps.forget_vm_jobs("vm-b");
        assert!(apps.pending.contains_key(&1));
        assert!(!apps.pending.contains_key(&2));
        apps.forget_vm_jobs("vm-a");
        assert!(apps.pending.is_empty());
    }
}
