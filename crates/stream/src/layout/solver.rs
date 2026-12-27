//! Pure layout solver: turns a window tree and host geometry into placements.

use std::collections::{HashMap, HashSet};

use super::registry::SurfaceRegistry;
use super::titlebar::TrafficLights;
use super::tree::{GeometryPolicy, WindowKey, WindowNode, WindowRole, WindowTree};
use crate::damage::DamageRegion;
use crate::types::{MAC_DESKTOP_SURFACE_ID, Rect, Size, StreamView, SurfaceId};

/// Host monitor/work area description in host logical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct HostGeometry {
    /// Host monitor work area in its logical pixels (not guest points).
    pub work_area: Rect,
    /// Host UI scale (`1.0` = 96 dpi; `1.25`/`1.5`/`2.0`). Guest point to host
    /// logical pixel conversion factor for fit scaling.
    pub host_scale: f32,
    /// `true` when the work area is a Wayland compositor without global
    /// coordinates (the backend uses [`GeometryPolicy::FocusLive`]).
    pub compositor_managed: bool,
}

/// Geometry of one placed surface, depending on the backend policy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlacementGeometry {
    /// Mirror policy: host-logical-pixel rectangle after fit scaling.
    Mirrored {
        /// Host logical rectangle of the surface content.
        rect: Rect,
    },
    /// Focus-live policy: no global coordinates; size in guest points and an
    /// optional transient parent surface.
    Managed {
        /// Content size in guest points.
        size_points: Size,
        /// Owner surface for sheets/popups when the protocol allows it.
        parent: Option<SurfaceId>,
    },
}

/// Placement of one surface in the current layout.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfacePlacement {
    /// Stable surface id.
    pub surface: SurfaceId,
    /// Window identity key.
    pub key: WindowKey,
    /// Role and ownership of the surface.
    pub role: WindowRole,
    /// Order relative to other placed surfaces (`0` is topmost).
    pub z: u32,
    /// Node bounds clipped to the guest display, in guest points.
    pub visible_rect: Rect,
    /// `visible_rect` scaled to master framebuffer pixels and clipped to it.
    pub fb_rect: Rect,
    /// Policy-specific host/guest geometry.
    pub geometry: PlacementGeometry,
    /// `App`/`Sheet`/`Popup`/Mac desktop are focusable; `MenuBar` is not.
    pub focusable: bool,
    /// `App` and Mac desktop appear in the host taskbar; others do not.
    pub show_in_taskbar: bool,
    /// Guest window-local traffic-light button centers used by the host
    /// titlebar hit-testing and zoom action.
    pub traffic_lights: TrafficLights,
}

/// Result of solving the layout for one snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// View the layout was solved for.
    pub view: StreamView,
    /// Geometry policy used by the present backend.
    pub policy: GeometryPolicy,
    /// Guest display size in points.
    pub display_points: Size,
    /// Master framebuffer pixels per guest point: `(fb_w / disp_w, fb_h / disp_h)`.
    pub fb_to_points: (f32, f32),
    /// Placements sorted front-to-back (`z` increases).
    pub placements: Vec<SurfacePlacement>,
    /// Full-screen Mac mode surface, the only placement in Mac mode.
    pub mac_desktop: Option<SurfacePlacement>,
    /// Fit transform of the mirror policy: guest point to host logical pixel.
    pub fit: FitTransform,
}

/// Fit transform mapping guest points to host logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitTransform {
    /// Host logical x coordinate of the guest display origin.
    pub origin_x: f32,
    /// Host logical y coordinate of the guest display origin.
    pub origin_y: f32,
    /// Logical pixels per guest point (includes `host_scale`).
    pub scale: f32,
}

impl FitTransform {
    /// Maps a guest point to a host logical point.
    #[must_use]
    pub fn map_point(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.origin_x + x * self.scale,
            self.origin_y + y * self.scale,
        )
    }
}

/// Stateless layout solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutSolver;

impl LayoutSolver {
    /// Solves the layout for `tree` under `policy` and `view`.
    ///
    /// Visible nodes are placed in front-to-back order with `z` re-indexed from
    /// `0` among the placements. Nodes whose surface is not live in a populated
    /// `registry` are skipped (the registry enforces the live-surface cap; an
    /// empty registry, i.e. one that was never synced, acts as no filter).
    /// Sheets and popups are skipped when their owner window is not placed.
    ///
    /// Under [`GeometryPolicy::Mirror`] sheets and popups are ordered directly
    /// above their owner (`[... owned, owner ...]` in front-to-back order) and
    /// their mirrored rectangle is the fit-mapped `visible_rect`. Under
    /// [`GeometryPolicy::Native`] app windows keep that ordering and their
    /// mirrored rectangle is `visible_rect` translated to the work-area origin
    /// without fit scaling; the Mac-mode desktop still uses the fit transform.
    /// Under [`GeometryPolicy::FocusLive`] tree order is kept and geometry is
    /// [`PlacementGeometry::Managed`] with `parent = owner`.
    ///
    /// In [`StreamView::MacMode`] the layout has no regular placements and one
    /// synthetic `mac_desktop` placement covering the whole display with role
    /// [`WindowRole::Desktop`] and key `(0, -1, "", "")`.
    #[must_use]
    pub fn solve(
        tree: &WindowTree,
        registry: &SurfaceRegistry,
        policy: GeometryPolicy,
        view: StreamView,
        host: &HostGeometry,
        fb_dims: (u16, u16),
    ) -> Layout {
        let display = tree.display_points;
        let fb_to_points = if display.w == 0 || display.h == 0 {
            (0.0, 0.0)
        } else {
            (
                to_f32(f64::from(fb_dims.0) / f64::from(display.w)),
                to_f32(f64::from(fb_dims.1) / f64::from(display.h)),
            )
        };
        let fit = compute_fit(display, host);
        let mut layout = Layout {
            view,
            policy,
            display_points: display,
            fb_to_points,
            placements: Vec::new(),
            mac_desktop: None,
            fit,
        };
        if display.w == 0 || display.h == 0 {
            return layout;
        }
        let display_rect = display_rect(display);
        match view {
            StreamView::MacMode => {
                let visible_rect = display_rect;
                let fb_rect = points_to_fb(visible_rect, display, fb_dims);
                let geometry = match policy {
                    GeometryPolicy::Mirror | GeometryPolicy::Native => {
                        PlacementGeometry::Mirrored {
                            rect: mirrored_rect(&fit, visible_rect),
                        }
                    }
                    GeometryPolicy::FocusLive => PlacementGeometry::Managed {
                        size_points: display,
                        parent: None,
                    },
                };
                layout.mac_desktop = Some(SurfacePlacement {
                    surface: MAC_DESKTOP_SURFACE_ID,
                    key: WindowKey {
                        window_id: 0,
                        pid: -1,
                        bundle: String::new(),
                        app: String::new(),
                    },
                    role: WindowRole::Desktop,
                    z: 0,
                    visible_rect,
                    fb_rect,
                    geometry,
                    focusable: true,
                    show_in_taskbar: true,
                    traffic_lights: TrafficLights::STANDARD,
                });
            }
            StreamView::AppWindows => {
                let filtered = !registry.is_empty();
                let placeable = |node: &WindowNode| -> bool {
                    node.visible
                        && !node.bounds.intersection(display_rect).is_empty()
                        && (!filtered || registry.is_live(node.surface))
                };
                let mut base_surfaces: HashSet<SurfaceId> = HashSet::new();
                for node in &tree.nodes {
                    if matches!(node.role, WindowRole::App | WindowRole::MenuBar { .. })
                        && placeable(node)
                    {
                        base_surfaces.insert(node.surface);
                    }
                }
                let include = |node: &WindowNode| -> bool {
                    match &node.role {
                        WindowRole::App | WindowRole::MenuBar { .. } => placeable(node),
                        WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => {
                            placeable(node) && base_surfaces.contains(owner)
                        }
                        WindowRole::Dock | WindowRole::Desktop | WindowRole::System => false,
                    }
                };
                let ordered: Vec<&WindowNode> = match policy {
                    GeometryPolicy::Mirror | GeometryPolicy::Native => {
                        order_owned_above_owner(tree, &include)
                    }
                    GeometryPolicy::FocusLive => {
                        tree.nodes.iter().filter(|node| include(node)).collect()
                    }
                };
                let context = BuildContext {
                    policy,
                    display,
                    display_rect,
                    fb_dims,
                    fit: &fit,
                    work_area: host.work_area,
                };
                layout.placements = ordered
                    .into_iter()
                    .enumerate()
                    .map(|(index, node)| build_placement(node, index, &context))
                    .collect();
            }
        }
        layout
    }
}

/// Returns the region of a surface's framebuffer rectangle that is not covered
/// by any surface strictly above it (`z` smaller), bounded to 16 rectangles.
///
/// Subtracting occluders uses [`DamageRegion::subtract`], which under-approximates
/// when it truncates, so foreign pixels are never reported visible. For the Mac
/// desktop surface the result is its full `fb_rect`. Unknown surfaces yield an
/// empty region.
#[must_use]
pub fn visible_fb_region(layout: &Layout, surface: SurfaceId) -> DamageRegion {
    if let Some(mac) = &layout.mac_desktop
        && mac.surface == surface
    {
        return DamageRegion::from_rect(mac.fb_rect);
    }
    let Some(target) = layout
        .placements
        .iter()
        .find(|placement| placement.surface == surface)
    else {
        return DamageRegion::empty();
    };
    let mut region = DamageRegion::from_rect(target.fb_rect);
    for placement in &layout.placements {
        if placement.z < target.z {
            region = region.subtract(placement.fb_rect);
        }
    }
    region
}

struct BuildContext<'a> {
    policy: GeometryPolicy,
    display: Size,
    display_rect: Rect,
    fb_dims: (u16, u16),
    fit: &'a FitTransform,
    work_area: Rect,
}

fn build_placement(
    node: &WindowNode,
    index: usize,
    context: &BuildContext<'_>,
) -> SurfacePlacement {
    let visible_rect = node.bounds.intersection(context.display_rect);
    let fb_rect = points_to_fb(visible_rect, context.display, context.fb_dims);
    let geometry = match context.policy {
        GeometryPolicy::Mirror => PlacementGeometry::Mirrored {
            rect: mirrored_rect(context.fit, visible_rect),
        },
        GeometryPolicy::Native => PlacementGeometry::Mirrored {
            rect: native_rect(context.work_area, visible_rect),
        },
        GeometryPolicy::FocusLive => PlacementGeometry::Managed {
            size_points: Size {
                w: u32::try_from(visible_rect.w).unwrap_or(0),
                h: u32::try_from(visible_rect.h).unwrap_or(0),
            },
            parent: match &node.role {
                WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => Some(*owner),
                _ => None,
            },
        },
    };
    let focusable = !matches!(node.role, WindowRole::MenuBar { .. });
    let show_in_taskbar = matches!(node.role, WindowRole::App);
    SurfacePlacement {
        surface: node.surface,
        key: node.key.clone(),
        role: node.role.clone(),
        z: u32::try_from(index).unwrap_or(u32::MAX),
        visible_rect,
        fb_rect,
        geometry,
        focusable,
        show_in_taskbar,
        traffic_lights: TrafficLights::STANDARD,
    }
}

fn order_owned_above_owner<'a>(
    tree: &'a WindowTree,
    include: &dyn Fn(&WindowNode) -> bool,
) -> Vec<&'a WindowNode> {
    let mut owned: HashMap<SurfaceId, Vec<&WindowNode>> = HashMap::new();
    for node in &tree.nodes {
        let owner = match &node.role {
            WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => Some(*owner),
            _ => None,
        };
        if let Some(owner) = owner
            && include(node)
        {
            owned.entry(owner).or_default().push(node);
        }
    }
    let mut ordered = Vec::new();
    for node in &tree.nodes {
        let is_owned = matches!(
            node.role,
            WindowRole::Sheet { .. } | WindowRole::Popup { .. }
        );
        if is_owned {
            continue;
        }
        if let Some(attached) = owned.get(&node.surface)
            && include(node)
        {
            // Front-to-back list: "above owner" means directly before it.
            ordered.extend(attached.iter().copied());
        }
        if include(node) {
            ordered.push(node);
        }
    }
    ordered
}

fn compute_fit(display: Size, host: &HostGeometry) -> FitTransform {
    let wa = host.work_area;
    let fallback_x = to_f32(f64::from(wa.x));
    let fallback_y = to_f32(f64::from(wa.y));
    if display.w == 0 || display.h == 0 {
        return FitTransform {
            origin_x: fallback_x,
            origin_y: fallback_y,
            scale: 0.0,
        };
    }
    let host_scale = if host.host_scale.is_finite() && host.host_scale > 0.0 {
        f64::from(host.host_scale)
    } else {
        1.0
    };
    let area_w = f64::from(wa.w.max(0));
    let area_h = f64::from(wa.h.max(0));
    let disp_w = f64::from(display.w);
    let disp_h = f64::from(display.h);
    let fit_scale = (area_w / (disp_w * host_scale))
        .min(area_h / (disp_h * host_scale))
        .clamp(0.0, 1.0);
    let scale = fit_scale * host_scale;
    let origin_x = f64::from(wa.x) + (area_w - disp_w * scale) * 0.5;
    let origin_y = f64::from(wa.y) + (area_h - disp_h * scale) * 0.5;
    FitTransform {
        origin_x: to_f32(origin_x),
        origin_y: to_f32(origin_y),
        scale: to_f32(scale),
    }
}

fn mirrored_rect(fit: &FitTransform, rect: Rect) -> Rect {
    let origin_x = f64::from(fit.origin_x);
    let origin_y = f64::from(fit.origin_y);
    let scale = f64::from(fit.scale);
    let x0 = round_i32(origin_x + f64::from(rect.x) * scale);
    let y0 = round_i32(origin_y + f64::from(rect.y) * scale);
    let x1 = round_i32(origin_x + f64::from(rect.right()) * scale);
    let y1 = round_i32(origin_y + f64::from(rect.bottom()) * scale);
    Rect::from_corners(x0, y0, x1, y1)
}

fn native_rect(work_area: Rect, rect: Rect) -> Rect {
    Rect::new(
        work_area.x.saturating_add(rect.x),
        work_area.y.saturating_add(rect.y),
        rect.w,
        rect.h,
    )
}

fn points_to_fb(rect: Rect, display: Size, fb_dims: (u16, u16)) -> Rect {
    if rect.is_empty() || display.w == 0 || display.h == 0 {
        return Rect::EMPTY;
    }
    let scale_x = f64::from(fb_dims.0) / f64::from(display.w);
    let scale_y = f64::from(fb_dims.1) / f64::from(display.h);
    let x = round_i32(f64::from(rect.x) * scale_x);
    let y = round_i32(f64::from(rect.y) * scale_y);
    let w = round_i32(f64::from(rect.w) * scale_x).max(0);
    let h = round_i32(f64::from(rect.h) * scale_y).max(0);
    let bounds = Rect::new(0, 0, i32::from(fb_dims.0), i32::from(fb_dims.1));
    Rect::new(x, y, w, h).clip_to(bounds)
}

fn display_rect(display: Size) -> Rect {
    Rect::new(
        0,
        0,
        i32::try_from(display.w).unwrap_or(i32::MAX),
        i32::try_from(display.h).unwrap_or(i32::MAX),
    )
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "value is clamped to the i32 range before rounding to an integer"
)]
fn round_i32(value: f64) -> i32 {
    value
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX))
        .round() as i32
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "fit transform fields are f32 by contract; guest/host coordinates fit f32 range"
)]
fn to_f32(value: f64) -> f32 {
    value as f32
}
