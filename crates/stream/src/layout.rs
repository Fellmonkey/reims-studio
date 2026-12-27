//! Window tree, surface registry, layout solver and occlusion cache.
//!
//! This module turns a validated [`WindowSnapshot`](crate::types::WindowSnapshot)
//! into host-surface placements, keeps surface identity stable across snapshots
//! and tracks which pixels of the master framebuffer are known to belong to a
//! window (the `clean` / `pending_clean` occlusion model).
//!
//! The public API is re-exported from this module root:
//!
//! ```
//! use reims_stream::layout::{GeometryPolicy, LayoutSolver, SurfaceLimits, SurfaceRegistry};
//! use reims_stream::types::StreamView;
//! ```

mod occlusion;
pub(crate) mod region;
mod registry;
mod solver;
mod tree;

pub use occlusion::{CacheLimits, OcclusionCache, SamplePolicy};
pub use registry::{
    DORMANT_TTL_MS, MAX_DORMANT_SURFACES, MAX_LIVE_SURFACES, SurfaceLifecycle, SurfaceLimits,
    SurfaceRegistry, SurfaceState,
};
pub use solver::{
    FitTransform, HostGeometry, Layout, LayoutSolver, PlacementGeometry, SurfacePlacement,
    visible_fb_region,
};
pub use tree::{
    AttachKind, FrontApp, FrontSource, GeometryPolicy, SYSTEM_BUNDLES, WindowKey, WindowNode,
    WindowRole, WindowTree,
};
