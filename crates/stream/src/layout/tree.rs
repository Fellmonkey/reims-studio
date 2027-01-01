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
    ///   [`WindowRole::App`] node of the same pid, or is promoted to
    ///   [`WindowRole::App`] when the pid has no app node (a sole sign-in or
    ///   panel window still needs a host surface so it cannot be baked into
    ///   other surfaces);
    /// - `21 <= layer <= 200` becomes a [`WindowRole::Popup`] under the same
    ///   owner rule; an ownerless popup smaller than the display is promoted to
    ///   [`WindowRole::App`], while a full-display ownerless popup is dropped
    ///   as a system overlay;
    /// - `layer > 200` is dropped as system.
    ///
    /// In [`StreamView::AppWindows`], a present and valid snapshot `menubar`
    /// slot (`h > 0`, `x0 < x1`, `x1 <= display width`, `h <= display height`)
    /// inserts a synthetic [`WindowRole::MenuBar`] node at the front of the
    /// tree (`z = 0`, `surface = MENUBAR_SURFACE_ID`, `window_id = 0`,
    /// `layer = 25`) with bounds `Rect::new(x0, 0, x1 - x0, h)`. Its identity
    /// fields come from the front application using the same priority rule as
    /// [`FrontApp::resolve`] (first visible [`WindowRole::App`] node, otherwise
    /// the snapshot header `front_pid` with metadata from the frontmost known
    /// window of that pid, otherwise `-1`/empty strings). An invalid or missing
    /// slot inserts no menu bar node.
    ///
    /// [`StreamView::MacMode`] never inserts a synthetic menu bar node: its
    /// full-display desktop surface already contains the real menu bar strip.
    ///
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
                    None => WindowRole::App,
                },
                Classified::Popup => match owners.get(&window.pid) {
                    Some(&owner) => WindowRole::Popup {
                        owner,
                        owner_pid: window.pid,
                    },
                    None if !spans_display(window, display_points) => WindowRole::App,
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
            && let Some(slot) = snapshot.menubar
            && menubar_slot_valid(slot, display_points)
        {
            let (front_pid, bundle, app) = menubar_front_app(&nodes, snapshot.front_pid);
            nodes.insert(
                0,
                WindowNode {
                    key: WindowKey {
                        window_id: 0,
                        pid: front_pid,
                        bundle: bundle.clone(),
                        app: app.clone(),
                    },
                    surface: MENUBAR_SURFACE_ID,
                    layer: 25,
                    z: 0,
                    role: WindowRole::MenuBar {
                        front_pid,
                        bundle,
                        app,
                    },
                    title: None,
                    bounds: Rect::new(
                        i32::try_from(slot.x0).unwrap_or(i32::MAX),
                        0,
                        i32::try_from(slot.x1.saturating_sub(slot.x0)).unwrap_or(i32::MAX),
                        i32::try_from(slot.h).unwrap_or(i32::MAX),
                    ),
                    on_screen: true,
                    minimized: false,
                    visible: true,
                },
            );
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

fn menubar_slot_valid(slot: MenuBarSlot, display: Size) -> bool {
    slot.h > 0 && slot.x0 < slot.x1 && slot.x1 <= display.w && slot.h <= display.h
}

/// Resolves the front-application identity for the synthetic menu bar using
/// the same priority rule as [`FrontApp::resolve`] (without an activation
/// event): first visible App node, then the snapshot header pid with metadata
/// from the frontmost known window of that pid, then unknown.
fn menubar_front_app(
    nodes: &[WindowNode],
    snapshot_front_pid: Option<i32>,
) -> (i32, String, String) {
    if let Some(node) = nodes
        .iter()
        .filter(|node| matches!(node.role, WindowRole::App) && node.visible)
        .min_by_key(|node| node.z)
    {
        return (node.key.pid, node.key.bundle.clone(), node.key.app.clone());
    }
    let Some(pid) = snapshot_front_pid else {
        return (-1, String::new(), String::new());
    };
    let known = nodes
        .iter()
        .filter(|node| node.key.pid == pid)
        .min_by_key(|node| node.z);
    match known {
        Some(node) => (pid, node.key.bundle.clone(), node.key.app.clone()),
        None => (pid, String::new(), String::new()),
    }
}

fn spans_display(window: &WindowInfo, display: Size) -> bool {
    let width = i32::try_from(display.w).unwrap_or(i32::MAX);
    let height = i32::try_from(display.h).unwrap_or(i32::MAX);
    window.w >= width && window.h >= height
}

fn is_system_bundle(bundle: &str) -> bool {
    SYSTEM_BUNDLES
        .iter()
        .any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => bundle.starts_with(prefix),
            None => bundle == *pattern,
        })
}
