//! App library UI state for the Apps screen.
//!
//! The library list is fed by the guest app registry; until that service is
//! connected the list stays idle/empty and the screen renders the empty
//! state. The view model and the pure helpers (filtering, ordering and the
//! per-tile state derivation) live here so the screen renders only state.

use super::job::Load;
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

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
    /// Guest job id.
    pub(crate) id: u64,
    /// Operation name (`install`, `uninstall`, `list_apps`, ...).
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

/// App library screen state (list, icons, search and per-app activity).
pub(crate) struct AppsUiState {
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
}

impl Default for AppsUiState {
    fn default() -> Self {
        Self {
            list: Load::Idle,
            icons: HashMap::new(),
            query: String::new(),
            running: BTreeMap::new(),
            active_job: None,
            failed: None,
            last_error_key: None,
        }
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
    if matches!(job.op.as_str(), "list_apps" | "launch") {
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
        AppFailure, AppJobView, AppTile, AppTileState, AppsUiState, RunningApp, filtered_tiles,
        tile_state,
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
}
