//! Stable surface identity registry with live and dormant entries.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use super::tree::{WindowKey, WindowNode, WindowRole, WindowTree};
use crate::types::{Rect, SurfaceId};

/// Maximum number of simultaneously live (visible) surfaces.
pub const MAX_LIVE_SURFACES: usize = 64;
/// Maximum number of dormant (hidden or vanished) surfaces kept for reuse.
pub const MAX_DORMANT_SURFACES: usize = 256;
/// How long a dormant surface is kept before it is closed, in milliseconds.
pub const DORMANT_TTL_MS: u64 = 10 * 60_000;

/// Capacity limits for a [`SurfaceRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceLimits {
    /// Maximum live surfaces.
    pub max_live: usize,
    /// Maximum dormant surfaces.
    pub max_dormant: usize,
    /// Dormant entry time-to-live in milliseconds.
    pub dormant_ttl_ms: u64,
}

impl Default for SurfaceLimits {
    fn default() -> Self {
        Self {
            max_live: MAX_LIVE_SURFACES,
            max_dormant: MAX_DORMANT_SURFACES,
            dormant_ttl_ms: DORMANT_TTL_MS,
        }
    }
}

/// Last known state of a tracked surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceState {
    /// Stable surface id.
    pub surface: SurfaceId,
    /// Window identity key (equality is by `window_id`).
    pub key: WindowKey,
    /// Role and ownership of the surface.
    pub role: WindowRole,
    /// Whether the present backend has already created the host window.
    pub host_created: bool,
    /// Last known window bounds in guest points.
    pub last_bounds: Rect,
    /// Whether the surface was visible at the last sync.
    pub last_visible: bool,
    /// Last known tree position (`0` is frontmost).
    pub last_z: u32,
    /// Timestamp of the last lifecycle event emitted for this surface.
    pub last_emitted_ms: u64,
}

/// Lifecycle transition emitted by [`SurfaceRegistry::sync`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceLifecycle {
    /// A new host surface must be created. The carried state has
    /// `host_created == false` because the backend creates the host window in
    /// response to this event.
    Create(SurfaceState),
    /// A previously hidden/dormant surface becomes visible again; the backend
    /// reuses the existing host window without recreating its content.
    Show(SurfaceId),
    /// A visible surface is hidden; its host window is kept alive while dormant.
    Hide(SurfaceId),
    /// A surface is permanently closed (dormant TTL expired, dormant capacity
    /// eviction, or over the live cap with no dormant room).
    Close(SurfaceId),
    /// State of a visible, already-created surface changed.
    Update(SurfaceState),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RegistryEntry {
    state: SurfaceState,
    dormant_since_ms: u64,
}

/// Maps window identity (`window_id`) to stable surface ids and tracks dormant
/// surfaces.
///
/// Live entries are visible surfaces; hidden or vanished windows move to the
/// dormant queue and keep their `SurfaceId` and host window (`host_created`)
/// until they return, the TTL expires, or they are displaced by capacity.
#[derive(Debug, Clone)]
pub struct SurfaceRegistry {
    limits: SurfaceLimits,
    live: BTreeMap<u32, RegistryEntry>,
    dormant: VecDeque<RegistryEntry>,
}

impl SurfaceRegistry {
    /// Creates an empty registry with the given limits.
    #[must_use]
    pub fn new(limits: SurfaceLimits) -> Self {
        Self {
            limits,
            live: BTreeMap::new(),
            dormant: VecDeque::new(),
        }
    }

    /// Synchronizes the registry with `tree` at `now_ms`.
    ///
    /// Up to `max_live` visible nodes (front-to-back order, menu bar first) are
    /// live. New visible surfaces emit [`SurfaceLifecycle::Create`], returning
    /// dormant surfaces emit [`SurfaceLifecycle::Show`] (and an `Update` when
    /// their geometry/role changed), changed live surfaces emit `Update`, and
    /// live surfaces that became hidden, vanished, or were displaced by the live
    /// cap emit [`SurfaceLifecycle::Hide`] and move to dormant keeping their
    /// surface id and `host_created` flag. Already dormant hidden nodes have
    /// their tracked bounds/role/position refreshed without events; hidden nodes
    /// that were never live are not registered until they become visible.
    /// Expired or evicted dormant entries emit [`SurfaceLifecycle::Close`].
    ///
    /// Events are deterministic: TTL closes first (queue order), then hides
    /// (ordered by `last_z`, then window id), then visible-node events in tree
    /// order, then dormant eviction closes in queue order.
    pub fn sync(&mut self, tree: &WindowTree, now_ms: u64) -> Vec<SurfaceLifecycle> {
        let mut events = Vec::new();

        // 1. Expire dormant entries past their TTL.
        let ttl = self.limits.dormant_ttl_ms;
        let mut kept = VecDeque::with_capacity(self.dormant.len());
        let mut expired = Vec::new();
        while let Some(entry) = self.dormant.pop_front() {
            if now_ms.saturating_sub(entry.dormant_since_ms) >= ttl {
                expired.push(entry.state.surface);
            } else {
                kept.push_back(entry);
            }
        }
        self.dormant = kept;
        for surface in expired {
            events.push(SurfaceLifecycle::Close(surface));
        }

        // 2. Index nodes and pick the admitted visible set (frontmost max_live).
        let mut node_by_wid: HashMap<u32, &WindowNode> = HashMap::with_capacity(tree.nodes.len());
        for node in &tree.nodes {
            node_by_wid.insert(node.key.window_id, node);
        }
        let mut admitted: HashSet<u32> = HashSet::new();
        let mut admitted_nodes: Vec<&WindowNode> = Vec::new();
        for node in &tree.nodes {
            if node.visible
                && admitted_nodes.len() < self.limits.max_live
                && admitted.insert(node.key.window_id)
            {
                admitted_nodes.push(node);
            }
        }

        // 3. Move live entries that are no longer admitted to dormant.
        let mut leaving: Vec<(u32, u32)> = self
            .live
            .iter()
            .filter(|(wid, _)| !admitted.contains(wid))
            .map(|(&wid, entry)| (entry.state.last_z, wid))
            .collect();
        leaving.sort_unstable();
        for (_, wid) in leaving {
            let Some(mut entry) = self.live.remove(&wid) else {
                continue;
            };
            if let Some(node) = node_by_wid.get(&wid) {
                apply_node(&mut entry.state, node);
            }
            entry.state.last_visible = false;
            entry.state.last_emitted_ms = now_ms;
            events.push(SurfaceLifecycle::Hide(entry.state.surface));
            entry.dormant_since_ms = now_ms;
            self.push_dormant(entry, &mut events);
        }

        // 4. Admitted visible nodes in tree order.
        for node in admitted_nodes {
            let wid = node.key.window_id;
            if let Some(entry) = self.live.get_mut(&wid) {
                if apply_node(&mut entry.state, node) {
                    entry.state.last_emitted_ms = now_ms;
                    events.push(SurfaceLifecycle::Update(entry.state.clone()));
                }
                continue;
            }
            if let Some(index) = self
                .dormant
                .iter()
                .position(|entry| entry.state.key.window_id == wid)
            {
                let Some(mut entry) = self.dormant.remove(index) else {
                    continue;
                };
                let changed = apply_node(&mut entry.state, node);
                entry.state.last_visible = true;
                entry.dormant_since_ms = 0;
                if entry.state.host_created {
                    entry.state.last_emitted_ms = now_ms;
                    events.push(SurfaceLifecycle::Show(entry.state.surface));
                    if changed {
                        events.push(SurfaceLifecycle::Update(entry.state.clone()));
                    }
                } else {
                    let create_state = SurfaceState {
                        host_created: false,
                        last_emitted_ms: now_ms,
                        ..entry.state.clone()
                    };
                    entry.state.host_created = true;
                    entry.state.last_emitted_ms = now_ms;
                    events.push(SurfaceLifecycle::Create(create_state));
                }
                self.live.insert(wid, entry);
                continue;
            }
            // New visible surface: emit Create with host_created == false, then
            // remember that the host window is expected to exist.
            let mut state = SurfaceState {
                surface: node.surface,
                key: node.key.clone(),
                role: node.role.clone(),
                host_created: false,
                last_bounds: node.bounds,
                last_visible: true,
                last_z: node.z,
                last_emitted_ms: now_ms,
            };
            let create_state = state.clone();
            state.host_created = true;
            events.push(SurfaceLifecycle::Create(create_state));
            self.live.insert(
                wid,
                RegistryEntry {
                    state,
                    dormant_since_ms: 0,
                },
            );
        }

        // 5. Hidden nodes: refresh dormant entries that were live before. A
        // hidden node that was never shown has no host surface to keep and is
        // simply created when it becomes visible.
        for node in &tree.nodes {
            if node.visible {
                continue;
            }
            let wid = node.key.window_id;
            if let Some(entry) = self
                .dormant
                .iter_mut()
                .find(|entry| entry.state.key.window_id == wid)
            {
                apply_node(&mut entry.state, node);
                entry.state.last_visible = false;
            }
        }

        events
    }

    /// Explicitly closes a surface (guest window really terminated after TTL,
    /// or view switch). Returns `true` when the surface was live or dormant.
    pub fn close(&mut self, surface: SurfaceId) -> bool {
        if let Some(wid) = self
            .live
            .iter()
            .find(|(_, entry)| entry.state.surface == surface)
            .map(|(wid, _)| *wid)
        {
            self.live.remove(&wid);
            return true;
        }
        if let Some(index) = self
            .dormant
            .iter()
            .position(|entry| entry.state.surface == surface)
        {
            self.dormant.remove(index);
            return true;
        }
        false
    }

    /// Returns the last known state of `surface`, live or dormant.
    #[must_use]
    pub fn state(&self, surface: SurfaceId) -> Option<&SurfaceState> {
        if let Some(entry) = self
            .live
            .values()
            .find(|entry| entry.state.surface == surface)
        {
            return Some(&entry.state);
        }
        self.dormant
            .iter()
            .find(|entry| entry.state.surface == surface)
            .map(|entry| &entry.state)
    }

    /// Returns `true` when `surface` is currently live (visible and admitted).
    #[must_use]
    pub fn is_live(&self, surface: SurfaceId) -> bool {
        self.live
            .values()
            .any(|entry| entry.state.surface == surface)
    }

    /// Returns `true` when the registry tracks no surfaces at all (live or
    /// dormant), e.g. before the first [`SurfaceRegistry::sync`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.live.is_empty() && self.dormant.is_empty()
    }

    fn push_dormant(&mut self, entry: RegistryEntry, events: &mut Vec<SurfaceLifecycle>) {
        if self.limits.max_dormant == 0 {
            if entry.state.host_created {
                events.push(SurfaceLifecycle::Close(entry.state.surface));
            }
            return;
        }
        while self.dormant.len() >= self.limits.max_dormant {
            let Some(old) = self.dormant.pop_front() else {
                break;
            };
            events.push(SurfaceLifecycle::Close(old.state.surface));
        }
        self.dormant.push_back(entry);
    }
}

fn key_fields_differ(left: &WindowKey, right: &WindowKey) -> bool {
    left.window_id != right.window_id
        || left.pid != right.pid
        || left.bundle != right.bundle
        || left.app != right.app
}

/// Copies node fields into `state` and returns `true` when any non-visibility
/// field changed.
fn apply_node(state: &mut SurfaceState, node: &WindowNode) -> bool {
    let changed = state.surface != node.surface
        || key_fields_differ(&state.key, &node.key)
        || state.role != node.role
        || state.last_bounds != node.bounds
        || state.last_z != node.z;
    state.surface = node.surface;
    state.key = node.key.clone();
    state.role = node.role.clone();
    state.last_bounds = node.bounds;
    state.last_z = node.z;
    changed
}
