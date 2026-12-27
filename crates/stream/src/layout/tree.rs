//! Window classification, the filtered window tree and front-application resolution.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::types::{
    MENUBAR_SURFACE_ID, MenuBarSlot, Rect, Size, StreamView, SurfaceId, WindowEvent, WindowInfo,
    WindowSnapshot, app_surface_id,
};

/// Bundle identifiers (or prefixes ending in `*`) of macOS system processes whose
/// windows are never presented as application surfaces.
///
/// The list is expected to grow as QA finds new system overlays.
pub const SYSTEM_BUNDLES: &[&str] = &[
    "com.apple.dock",
    "com.apple.windowmanager",
    "com.apple.controlcenter",
    "com.apple.systemuiserver",
    "com.apple.notificationcenterui",
    "com.apple.wallpaper*",
    "com.apple.Spotlight",
    "com.apple.loginwindow",
    "com.apple.ScreenSaver*",
    "com.apple.TextInputMenuAgent",
    "com.apple.talagent",
    "com.apple.dockhelper",
];

/// Layer assigned to the synthetic menu bar node (macOS main menu bar level).
const MENUBAR_LAYER: i32 = 25;

/// Geometry policy chosen by the present backend, not the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GeometryPolicy {
    /// Win32/X11: each surface is a positioned host window inside the host work area.
    Mirror,
    /// Win32 app windows: guest points map one-to-one to host logical pixels
    /// relative to the work-area origin (no fit scaling or centering). The
    /// Mac-mode desktop keeps the fit transform of [`Self::Mirror`].
    Native,
    /// Wayland: no global coordinates; surfaces are compositor-managed toplevels.
    FocusLive,
}

/// Stable window identity key.
///
/// Equality and hashing are defined by `window_id` only: metadata such as the
/// application name or pid may change while the guest window id stays alive and
/// still refers to the same surface.
#[derive(Debug, Clone)]
pub struct WindowKey {
    /// CoreGraphics window id (`CGWindowID`); `0` for the synthetic menu bar.
    pub window_id: u32,
    /// Owning process identifier.
    pub pid: i32,
    /// Bundle identifier of the owning application.
    pub bundle: String,
    /// Application display name.
    pub app: String,
}

impl PartialEq for WindowKey {
    fn eq(&self, other: &Self) -> bool {
        self.window_id == other.window_id
    }
}

impl Eq for WindowKey {}

impl Hash for WindowKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.window_id.hash(state);
    }
}

/// How an attached window is presented relative to its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachKind {
    /// Modal sheet or modal panel attached to the owner window.
    Sheet,
    /// Popup menu or application panel attached to the owner application.
    Popup,
}

/// Classification and ownership of a window tree node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowRole {
    /// Ordinary application window (`layer == 0`).
    App,
    /// Modal sheet or panel attached to the owner window/application pid
    /// (host: owned window / transient-for).
    Sheet {
        /// Surface of the owning application window.
        owner: SurfaceId,
        /// Process identifier of the owning application.
        owner_pid: i32,
    },
    /// Popup menu or panel attached to the owning application pid.
    Popup {
        /// Surface of the owning application window.
        owner: SurfaceId,
        /// Process identifier of the owning application.
        owner_pid: i32,
    },
    /// Synthetic active menu bar strip (surface [`MENUBAR_SURFACE_ID`]).
    MenuBar {
        /// Process identifier of the front application, or `-1` when unknown.
        front_pid: i32,
        /// Bundle identifier of the front application, or empty when unknown.
        bundle: String,
        /// Application display name of the front application, or empty when unknown.
        app: String,
    },
    /// Dock panel (filtered out of the window tree).
    Dock,
    /// Desktop / wallpaper layer (filtered out of the window tree).
    Desktop,
    /// System layer: WindowServer, Control Center, status items, ... (filtered out).
    System,
}

/// One filtered window in the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowNode {
    /// Stable identity of the window.
    pub key: WindowKey,
    /// Host surface id (`app_surface_id(window_id)` or [`MENUBAR_SURFACE_ID`]).
    pub surface: SurfaceId,
    /// CoreGraphics window layer, or `25` for the synthetic menu bar.
    pub layer: i32,
    /// Position in the tree (`0` is frontmost); only counts unfiltered nodes.
    pub z: u32,
    /// Role and ownership of the node.
    pub role: WindowRole,
    /// Trimmed non-empty window title, when available.
    pub title: Option<String>,
    /// Window bounds in guest display points.
    pub bounds: Rect,
    /// Whether the guest reports the window as on screen.
    pub on_screen: bool,
    /// Whether the guest reports the window as minimized.
    pub minimized: bool,
    /// `on_screen && !minimized`; always `true` for the menu bar.
    pub visible: bool,
}

/// Filtered window tree in front-to-back order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowTree {
    /// Nodes sorted front-to-back; `nodes[i].z == i`.
    pub nodes: Vec<WindowNode>,
    /// Guest display size in points taken from the snapshot (`disp`).
    ///
    /// The contract solver signature does not carry the snapshot, so the tree
    /// carries the display size for [`LayoutSolver::solve`](super::LayoutSolver::solve).
    pub display_points: Size,
}

/// Source of the resolved front application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrontSource {
    /// A fresh `activate` event supplied by the caller.
    Event,
    /// First visible node with [`WindowRole::App`].
    Window,
    /// `front_pid` from the snapshot header (application without visible windows).
    Header,
}

/// Resolved front application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontApp {
    /// Process identifier of the front application.
    pub pid: i32,
    /// Bundle identifier, or empty when unknown.
    pub bundle: String,
    /// Application display name, or empty when unknown.
    pub app: String,
    /// Which priority rule produced this value.
    pub source: FrontSource,
}

impl FrontApp {
    /// Resolves the front application using the shared priority rule:
    ///
    /// 1. the last `activate` event (`Event`), when the caller passes one that is
    ///    newer than the latest window snapshot (a non-`Activate` event is ignored);
    /// 2. otherwise the first (lowest `z`) visible node with [`WindowRole::App`]
    ///    (`Window`);
    /// 3. otherwise `snapshot_front_pid` (`Header`), with `bundle`/`app` taken from
    ///    the frontmost known window of that pid, or empty strings when none is known;
    /// 4. otherwise `None`.
    ///
    /// The header `front_pid` alone is never used as truth when visible app windows
    /// or a fresh activation event exist.
    #[must_use]
    pub fn resolve(
        tree: &WindowTree,
        snapshot_front_pid: Option<i32>,
        last_activate: Option<&WindowEvent>,
    ) -> Option<Self> {
        if let Some(WindowEvent::Activate { pid, bundle, app }) = last_activate {
            return Some(Self {
                pid: *pid,
                bundle: bundle.clone(),
                app: app.clone(),
                source: FrontSource::Event,
            });
        }
        let front_window = tree
            .nodes
            .iter()
            .filter(|node| matches!(node.role, WindowRole::App) && node.visible)
            .min_by_key(|node| node.z);
        if let Some(node) = front_window {
            return Some(Self {
                pid: node.key.pid,
                bundle: node.key.bundle.clone(),
                app: node.key.app.clone(),
                source: FrontSource::Window,
            });
        }
        let pid = snapshot_front_pid?;
        let known = tree
            .nodes
            .iter()
            .filter(|node| node.key.pid == pid)
            .min_by_key(|node| node.z);
        let (bundle, app) = match known {
            Some(node) => (node.key.bundle.clone(), node.key.app.clone()),
            None => (String::new(), String::new()),
        };
        Some(Self {
            pid,
            bundle,
            app,
            source: FrontSource::Header,
        })
    }
}

impl WindowTree {
    /// Classifies a snapshot for `view`.
    ///
    /// Filtering and classification:
    /// - `layer < 0` becomes [`WindowRole::Desktop`] and is dropped;
    /// - bundles matching [`SYSTEM_BUNDLES`] become [`WindowRole::Dock`] (for
    ///   `com.apple.dock`) or [`WindowRole::System`] and are dropped;
    /// - `layer == 0` becomes [`WindowRole::App`];
    /// - `1 <= layer <= 20` becomes a [`WindowRole::Sheet`] owned by the frontmost
    ///   [`WindowRole::App`] node of the same pid, or is dropped as system when the
    ///   pid has no app node;
    /// - `21 <= layer <= 200` becomes a [`WindowRole::Popup`] under the same owner
    ///   rule;
    /// - `layer > 200` is dropped as system.
    ///
    /// In [`StreamView::AppWindows`] a valid `menubar` slot adds the synthetic
    /// [`WindowRole::MenuBar`] node at `z = 0`; its identity comes from
    /// [`FrontApp::resolve`] without an activation event (the snapshot has none).
    /// Hidden windows (not on screen or minimized) remain in the tree with
    /// `visible = false`. Nodes are re-indexed so `z` equals the index.
    #[must_use]
    pub fn build(snapshot: &WindowSnapshot, view: StreamView) -> Self {
        let display_points = Size {
            w: snapshot.disp[0],
            h: snapshot.disp[1],
        };
        // First pass: frontmost App surface per pid, needed to attach sheets/popups.
        let mut owners: HashMap<i32, SurfaceId> = HashMap::new();
        for window in &snapshot.windows {
            if classify(window) == Classified::App {
                owners
                    .entry(window.pid)
                    .or_insert_with(|| app_surface_id(window.id));
            }
        }

        let mut nodes: Vec<WindowNode> = Vec::new();
        for window in &snapshot.windows {
            let role = match classify(window) {
                Classified::App => WindowRole::App,
                Classified::Sheet => match owners.get(&window.pid) {
                    Some(&owner) => WindowRole::Sheet {
                        owner,
                        owner_pid: window.pid,
                    },
                    None => continue,
                },
                Classified::Popup => match owners.get(&window.pid) {
                    Some(&owner) => WindowRole::Popup {
                        owner,
                        owner_pid: window.pid,
                    },
                    None => continue,
                },
                Classified::Filtered => continue,
            };
            let z = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
            nodes.push(WindowNode {
                key: WindowKey {
                    window_id: window.id,
                    pid: window.pid,
                    bundle: window.bundle.clone(),
                    app: window.app.clone(),
                },
                surface: app_surface_id(window.id),
                layer: window.layer,
                z,
                role,
                title: window
                    .title
                    .clone()
                    .filter(|title| !title.trim().is_empty()),
                bounds: Rect::new(window.x, window.y, window.w.max(0), window.h.max(0)),
                on_screen: window.on_screen,
                minimized: window.minimized,
                visible: window.on_screen && !window.minimized,
            });
        }

        if view == StreamView::AppWindows
            && let Some(slot) = snapshot
                .menubar
                .as_ref()
                .filter(|slot| valid_menubar(slot, snapshot.disp[0]))
            && let Some(bounds) = menubar_bounds(slot)
        {
            let mut partial = Self {
                nodes,
                display_points,
            };
            let front = FrontApp::resolve(&partial, snapshot.front_pid, None);
            let (pid, bundle, app) = match front {
                Some(front) => (front.pid, front.bundle, front.app),
                None => (-1, String::new(), String::new()),
            };
            let menu_node = WindowNode {
                key: WindowKey {
                    window_id: 0,
                    pid,
                    bundle: bundle.clone(),
                    app: app.clone(),
                },
                surface: MENUBAR_SURFACE_ID,
                layer: MENUBAR_LAYER,
                z: 0,
                role: WindowRole::MenuBar {
                    front_pid: pid,
                    bundle,
                    app,
                },
                title: None,
                bounds,
                on_screen: true,
                minimized: false,
                visible: true,
            };
            partial.nodes.insert(0, menu_node);
            nodes = partial.nodes;
        }

        for (index, node) in nodes.iter_mut().enumerate() {
            node.z = u32::try_from(index).unwrap_or(u32::MAX);
        }
        Self {
            nodes,
            display_points,
        }
    }

    /// Iterates over application nodes (`role == App`), including hidden ones.
    pub fn app_nodes(&self) -> impl Iterator<Item = &WindowNode> {
        self.nodes
            .iter()
            .filter(|node| matches!(node.role, WindowRole::App))
    }

    /// Number of visible application windows (used by idle power evaluation).
    #[must_use]
    pub fn visible_app_count(&self) -> u32 {
        let count = self
            .nodes
            .iter()
            .filter(|node| matches!(node.role, WindowRole::App) && node.visible)
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Looks up a node by its surface id.
    #[must_use]
    pub fn node(&self, surface: SurfaceId) -> Option<&WindowNode> {
        self.nodes.iter().find(|node| node.surface == surface)
    }

    /// Resolves the front application for this tree.
    ///
    /// See [`FrontApp::resolve`] for the priority rule.
    #[must_use]
    pub fn front_app(
        &self,
        front_pid: Option<i32>,
        last_activate: Option<&WindowEvent>,
    ) -> Option<FrontApp> {
        FrontApp::resolve(self, front_pid, last_activate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Classified {
    App,
    Sheet,
    Popup,
    Filtered,
}

fn classify(window: &WindowInfo) -> Classified {
    if window.layer < 0 {
        return Classified::Filtered;
    }
    if is_system_bundle(&window.bundle) {
        return Classified::Filtered;
    }
    if window.layer == 0 {
        return Classified::App;
    }
    if (1..=20).contains(&window.layer) {
        return Classified::Sheet;
    }
    if (21..=200).contains(&window.layer) {
        return Classified::Popup;
    }
    Classified::Filtered
}

fn is_system_bundle(bundle: &str) -> bool {
    SYSTEM_BUNDLES
        .iter()
        .any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => bundle.starts_with(prefix),
            None => bundle == *pattern,
        })
}

fn valid_menubar(slot: &MenuBarSlot, display_width: u32) -> bool {
    slot.h > 0 && slot.x0 < slot.x1 && slot.x1 <= display_width
}

fn menubar_bounds(slot: &MenuBarSlot) -> Option<Rect> {
    let x0 = i32::try_from(slot.x0).ok()?;
    let x1 = i32::try_from(slot.x1).ok()?;
    let h = i32::try_from(slot.h).ok()?;
    Some(Rect::new(x0, 0, x1 - x0, h))
}
