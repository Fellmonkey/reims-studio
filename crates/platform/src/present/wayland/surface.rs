//! Wayland surfaces: `xdg_toplevel` windows, shared-memory buffers, frame
//! presentation, cursor surfaces and focus activation.
#![expect(
    unsafe_code,
    reason = "wl_shm buffer files are mapped with memmap2; each mapping is owned by one buffer slot and only touched on the surface host thread"
)]

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use memmap2::MmapMut;
use reims_stream::blit::{FrameSet, SurfaceBlits, blit_in_bounds, copy_blit};
use reims_stream::damage::DamageRegion;
use reims_stream::layout::{PlacementGeometry, SurfacePlacement, WindowRole};
use reims_stream::types::{Rect, SurfaceId};
use smithay_client_toolkit::activation::RequestData;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations};
use wayland_client::protocol::{
    wl_buffer, wl_pointer::WlPointer, wl_seat::WlSeat, wl_shm, wl_shm_pool, wl_surface::WlSurface,
};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use super::super::{CursorCommand, PresentEvent, PresentFault};
use super::host::{CursorMode, FractionalScaleData, HostState, NoEvents};
use super::model::{self, BufferLayout, CursorArgb, ScrollAccumulator};

/// Last left-button press on a surface, used to start a host drag-out.
pub(super) struct LeftPress {
    /// `wl_pointer.button` serial of the press.
    pub(super) serial: u32,
    /// Seat the press belongs to.
    pub(super) seat: WlSeat,
}

/// State of one host surface window.
pub(super) struct SurfaceState {
    pub(super) window: Window,
    pub(super) wl_surface: WlSurface,
    pub(super) viewport: Option<WpViewport>,
    pub(super) fractional_scale: Option<WpFractionalScaleV1>,
    pub(super) title: String,
    pub(super) title_overridden: bool,
    pub(super) default_title: String,
    pub(super) app_id: String,
    pub(super) role: WindowRole,
    pub(super) focusable: bool,
    pub(super) parent: Option<SurfaceId>,
    pub(super) visible_rect: Rect,
    pub(super) fb_rect: Rect,
    pub(super) visible: bool,
    pub(super) configured: bool,
    pub(super) configured_once: bool,
    pub(super) logical_size: (u32, u32),
    pub(super) applied_desired: (u32, u32),
    pub(super) configure_bounds: Option<(u32, u32)>,
    pub(super) resizable: bool,
    pub(super) fixed_hints: Option<(u32, u32)>,
    pub(super) shadow: Vec<u8>,
    pub(super) shadow_valid: bool,
    pub(super) buffer: Option<SurfaceBuffer>,
    pub(super) dirty: DamageRegion,
    pub(super) full_dirty: bool,
    pub(super) mapped: bool,
    pub(super) viewport_dest: Option<(u32, u32)>,
    pub(super) scroll_x: ScrollAccumulator,
    pub(super) scroll_y: ScrollAccumulator,
    pub(super) left_press: Option<LeftPress>,
    pub(super) suppress_pointer: bool,
}

impl SurfaceState {
    /// Logical surface size used for pointer coordinates and drag mapping.
    pub(super) fn pointer_size(&self) -> (u32, u32) {
        let buffer = self.buffer.as_ref().map(|buf| (buf.width, buf.height));
        match (self.viewport.is_some(), buffer) {
            (true, _) => self.logical_size,
            (false, Some(size)) => size,
            (false, None) => self.logical_size,
        }
    }

    pub(super) fn effective_logical(&self, buffer: (u32, u32)) -> (u32, u32) {
        if self.viewport.is_some() {
            self.logical_size
        } else {
            buffer
        }
    }

    pub(super) fn apply_title(&mut self, title: &str, overridden: bool) {
        if overridden {
            self.title_overridden = true;
        }
        let limited: String = title.chars().take(model::MAX_TITLE_CHARS).collect();
        if self.title == limited {
            return;
        }
        self.title = limited.clone();
        self.window.set_title(limited);
    }

    fn apply_fixed_hints(&mut self, desired: (u32, u32)) {
        if self.resizable {
            return;
        }
        let old = self.fixed_hints.unwrap_or(desired);
        if old == desired {
            return;
        }
        let grows = desired.0 > old.0 || desired.1 > old.1;
        if grows {
            self.window.set_max_size(Some(desired));
            self.window.set_min_size(Some(desired));
        } else {
            self.window.set_min_size(Some(desired));
            self.window.set_max_size(Some(desired));
        }
        self.fixed_hints = Some(desired);
    }
}

/// Memory-mapped `wl_shm` pool and buffer for one slot.
pub(super) struct ShmSlot {
    pool: wl_shm_pool::WlShmPool,
    pub(super) buffer: wl_buffer::WlBuffer,
    pub(super) mmap: MmapMut,
    pub(super) released: Arc<AtomicBool>,
}

impl Drop for ShmSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

/// Double-buffered shared-memory storage for one surface.
pub(super) struct SurfaceBuffer {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) stride: usize,
    pub(super) slots: [ShmSlot; 2],
}

/// Cursor buffer kept alive until the compositor releases it.
pub(super) struct CursorResources {
    pub(super) slot: ShmSlot,
}

struct ShmPoolData;

impl Dispatch2<wl_shm_pool::WlShmPool, HostState> for ShmPoolData {
    fn event(
        &self,
        _state: &mut HostState,
        _proxy: &wl_shm_pool::WlShmPool,
        _event: <wl_shm_pool::WlShmPool as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<HostState>,
    ) {
    }
}

struct BufferUserData {
    surface: SurfaceId,
    released: Arc<AtomicBool>,
}

impl Dispatch2<wl_buffer::WlBuffer, HostState> for BufferUserData {
    fn event(
        &self,
        state: &mut HostState,
        _proxy: &wl_buffer::WlBuffer,
        event: <wl_buffer::WlBuffer as Proxy>::Event,
        _conn: &Connection,
        _qh: &QueueHandle<HostState>,
    ) {
        if let wl_buffer::Event::Release = event {
            self.released.store(true, Ordering::SeqCst);
            if self.surface != 0 {
                state.on_surface_buffer_released(self.surface);
            }
        }
    }
}

static NEXT_SHM_FILE: AtomicU64 = AtomicU64::new(1);

fn create_shm_file(len: usize) -> io::Result<File> {
    let dir = env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(env::temp_dir);
    let length = u64::try_from(len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shm buffer is too large"))?;
    for _ in 0..64 {
        let sequence = NEXT_SHM_FILE.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("reims-shm-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => {
                let _ = fs::remove_file(&path);
                file.set_len(length)?;
                return Ok(file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a shared memory file",
    ))
}

fn create_shm_slot(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<HostState>,
    surface: SurfaceId,
    layout: &BufferLayout,
) -> Result<ShmSlot, String> {
    let len = i32::try_from(layout.len).map_err(|_| String::from("buffer is too large"))?;
    let width = i32::try_from(layout.width).map_err(|_| String::from("buffer is too wide"))?;
    let height = i32::try_from(layout.height).map_err(|_| String::from("buffer is too tall"))?;
    let stride = i32::try_from(layout.stride).map_err(|_| String::from("stride is too large"))?;
    let file = create_shm_file(layout.len).map_err(|error| error.to_string())?;
    // SAFETY: the file is a private shared-memory file of `layout.len` bytes;
    // the mapping stays alive inside the returned slot and only the surface
    // host thread writes through it while the buffer is not compositor-owned.
    let mmap = unsafe { MmapMut::map_mut(&file) }.map_err(|error| error.to_string())?;
    let pool = shm.create_pool(file.as_fd(), len, qh, ShmPoolData);
    let released = Arc::new(AtomicBool::new(true));
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        stride,
        wl_shm::Format::Xrgb8888,
        qh,
        BufferUserData {
            surface,
            released: Arc::clone(&released),
        },
    );
    Ok(ShmSlot {
        pool,
        buffer,
        mmap,
        released,
    })
}

fn create_surface_buffer(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<HostState>,
    surface: SurfaceId,
    layout: &BufferLayout,
) -> Result<SurfaceBuffer, String> {
    let first = create_shm_slot(shm, qh, surface, layout)?;
    let second = create_shm_slot(shm, qh, surface, layout)?;
    let stride = usize::try_from(layout.stride).map_err(|_| String::from("bad stride"))?;
    Ok(SurfaceBuffer {
        width: layout.width,
        height: layout.height,
        stride,
        slots: [first, second],
    })
}

fn copy_rect(
    shadow: &[u8],
    dst: &mut [u8],
    buffer_stride: usize,
    rect: Rect,
    width: u32,
    height: u32,
) {
    let Ok(width_i) = i32::try_from(width) else {
        return;
    };
    let Ok(height_i) = i32::try_from(height) else {
        return;
    };
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = rect.right().min(width_i);
    let y1 = rect.bottom().min(height_i);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let Ok(shadow_stride) = usize::try_from(width).map(|w| w.saturating_mul(4)) else {
        return;
    };
    let (Ok(x0), Ok(y0), Ok(x1), Ok(y1)) = (
        usize::try_from(x0),
        usize::try_from(y0),
        usize::try_from(x1),
        usize::try_from(y1),
    ) else {
        return;
    };
    let row_bytes = (x1 - x0).saturating_mul(4);
    for y in y0..y1 {
        let Some(src_start) = y
            .checked_mul(shadow_stride)
            .and_then(|base| base.checked_add(x0 * 4))
        else {
            return;
        };
        let Some(dst_start) = y
            .checked_mul(buffer_stride)
            .and_then(|base| base.checked_add(x0 * 4))
        else {
            return;
        };
        let (Some(src), Some(dst)) = (
            shadow.get(src_start..src_start.saturating_add(row_bytes)),
            dst.get_mut(dst_start..dst_start.saturating_add(row_bytes)),
        ) else {
            return;
        };
        dst.copy_from_slice(src);
    }
}

fn update_surface_fields(
    state: &mut SurfaceState,
    placement: &SurfacePlacement,
    desired_raw: (u32, u32),
    parent_id: Option<SurfaceId>,
    parent_window: Option<&Window>,
) -> bool {
    state.role = placement.role.clone();
    state.focusable = placement.focusable;
    state.visible_rect = placement.visible_rect;
    state.fb_rect = placement.fb_rect;
    let default_title = model::initial_title(placement.surface, &placement.key.app);
    if state.default_title != default_title {
        state.default_title = default_title.clone();
        if !state.title_overridden {
            state.apply_title(&default_title, false);
        }
    }
    match (parent_id, parent_window) {
        (Some(id), Some(window)) => {
            if state.parent != Some(id) {
                state.parent = Some(id);
                state.window.set_parent(Some(window));
            }
        }
        (Some(_), None) => {}
        (None, _) => {
            if state.parent.take().is_some() {
                state.window.set_parent(None);
            }
        }
    }
    let desired = model::clamp_to_bounds(desired_raw, state.configure_bounds);
    state.resizable = matches!(placement.role, WindowRole::App);
    let mut logical_changed = false;
    if desired != state.applied_desired {
        state.applied_desired = desired;
        state.apply_fixed_hints(desired);
        if state.configured {
            if state.logical_size != desired {
                state.logical_size = desired;
                state.full_dirty = state.shadow_valid;
                logical_changed = true;
            }
        } else {
            state.logical_size = desired;
        }
    }
    logical_changed
}

impl HostState {
    /// Creates or updates the surface for `placement`. Returns `true` when a
    /// new window was created.
    pub(super) fn ensure_placement(&mut self, placement: &SurfacePlacement) -> bool {
        let desired = model::logical_size_for(placement, self.host_scale);
        let parent_id = match placement.geometry {
            PlacementGeometry::Managed { parent, .. } => parent,
            PlacementGeometry::Mirrored { .. } => None,
        };
        if self.surfaces.contains_key(&placement.surface) {
            let parent_window =
                parent_id.and_then(|id| self.surfaces.get(&id).map(|state| state.window.clone()));
            if let Some(state) = self.surfaces.get_mut(&placement.surface) {
                let changed = update_surface_fields(
                    state,
                    placement,
                    desired,
                    parent_id,
                    parent_window.as_ref(),
                );
                if changed {
                    self.flush_surface(placement.surface);
                }
            }
            return false;
        }
        self.create_surface_window(placement, desired, parent_id);
        true
    }

    fn create_surface_window(
        &mut self,
        placement: &SurfacePlacement,
        desired: (u32, u32),
        parent_id: Option<SurfaceId>,
    ) {
        let surface = placement.surface;
        let default_title = model::initial_title(surface, &placement.key.app);
        let (title, title_overridden) = match self.pending_titles.remove(&surface) {
            Some(title) => (title, true),
            None => (default_title.clone(), false),
        };
        let app_id = model::app_id_for(surface, &placement.key.bundle, &placement.key.app);
        let resizable = matches!(placement.role, WindowRole::App);
        let parent_window =
            parent_id.and_then(|id| self.surfaces.get(&id).map(|s| s.window.clone()));
        let wl_surface = self.compositor.create_surface(&self.qh);
        let window =
            self.xdg_shell
                .create_window(wl_surface, WindowDecorations::RequestClient, &self.qh);
        window.set_title(title.clone());
        window.set_app_id(app_id.clone());
        if resizable {
            window.set_min_size(Some((0, 0)));
            window.set_max_size(Some((0, 0)));
        } else {
            window.set_min_size(Some(desired));
            window.set_max_size(Some(desired));
        }
        if let Some(parent) = parent_window.as_ref() {
            window.set_parent(Some(parent));
        }
        let wl_surface = window.wl_surface().clone();
        let viewport = self
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&wl_surface, &self.qh, NoEvents));
        let fractional_scale = self.fractional_scale_manager.as_ref().map(|manager| {
            manager.get_fractional_scale(&wl_surface, &self.qh, FractionalScaleData)
        });
        window.commit();
        let children: Vec<SurfaceId> = self
            .surfaces
            .iter()
            .filter(|(_, state)| state.parent == Some(surface))
            .map(|(id, _)| *id)
            .collect();
        let state = SurfaceState {
            window,
            wl_surface,
            viewport,
            fractional_scale,
            title,
            title_overridden,
            default_title,
            app_id,
            role: placement.role.clone(),
            focusable: placement.focusable,
            parent: parent_id.filter(|_| parent_window.is_some()),
            visible_rect: placement.visible_rect,
            fb_rect: placement.fb_rect,
            visible: true,
            configured: false,
            configured_once: false,
            logical_size: desired,
            applied_desired: desired,
            configure_bounds: None,
            resizable,
            fixed_hints: if resizable { None } else { Some(desired) },
            shadow: Vec::new(),
            shadow_valid: false,
            buffer: None,
            dirty: DamageRegion::empty(),
            full_dirty: false,
            mapped: false,
            viewport_dest: None,
            scroll_x: ScrollAccumulator::new(),
            scroll_y: ScrollAccumulator::new(),
            left_press: None,
            suppress_pointer: false,
        };
        let new_window = state.window.clone();
        self.surfaces.insert(surface, state);
        for child in children {
            if let Some(child_state) = self.surfaces.get_mut(&child) {
                child_state.parent = Some(surface);
                child_state.window.set_parent(Some(&new_window));
            }
        }
    }

    pub(super) fn present_surface(&mut self, blits: &SurfaceBlits, frames: &FrameSet) {
        let id = blits.surface;
        let Some(state) = self.surfaces.get(&id) else {
            return;
        };
        let (Ok(width), Ok(height)) = (
            u32::try_from(state.fb_rect.w),
            u32::try_from(state.fb_rect.h),
        ) else {
            return;
        };
        let Some(layout) = model::buffer_layout(width, height) else {
            self.emit(PresentEvent::Fault(PresentFault::PresentationFailed {
                surface: id,
            }));
            return;
        };
        let needs_alloc = state.shadow.len() != layout.len
            || state
                .buffer
                .as_ref()
                .is_none_or(|buf| buf.width != layout.width || buf.height != layout.height);
        if needs_alloc {
            let shm = self.shm.wl_shm().clone();
            let qh = self.qh.clone();
            match create_surface_buffer(&shm, &qh, id, &layout) {
                Ok(buffer) => {
                    if let Some(state) = self.surfaces.get_mut(&id) {
                        state.shadow = vec![0; layout.len];
                        state.shadow_valid = false;
                        state.buffer = Some(buffer);
                        state.dirty = DamageRegion::empty();
                        state.full_dirty = false;
                        state.mapped = false;
                    }
                }
                Err(_) => {
                    self.emit(PresentEvent::Fault(PresentFault::PresentationFailed {
                        surface: id,
                    }));
                    return;
                }
            }
        }
        let Some(state) = self.surfaces.get_mut(&id) else {
            return;
        };
        if state.shadow.len() != layout.len {
            return;
        }
        if blits.clears {
            state.shadow.fill(0);
            state.full_dirty = true;
            state.shadow_valid = true;
            state.dirty = DamageRegion::empty();
        }
        for op in &blits.ops {
            let Some(shared) = frames.source(op.source) else {
                continue;
            };
            let source = reims_core::sync::lock_unpoisoned(shared);
            let pixels = source.pixels();
            if op.dst_stride != layout.stride
                || !blit_in_bounds(op, pixels.len(), state.shadow.len())
            {
                continue;
            }
            copy_blit(op, pixels, &mut state.shadow);
            state.shadow_valid = true;
            if !state.full_dirty
                && let (Ok(src_w), Ok(src_h)) = (u32::try_from(op.src.w), u32::try_from(op.src.h))
                && let Some(rect) = model::dirty_rect(
                    op.dst_x,
                    op.dst_y,
                    src_w,
                    src_h,
                    layout.width,
                    layout.height,
                )
            {
                state.dirty.add(rect);
            }
        }
        self.flush_surface(id);
    }

    pub(super) fn flush_surface(&mut self, surface: SurfaceId) {
        let Some(state) = self.surfaces.get_mut(&surface) else {
            return;
        };
        if !state.visible || !state.configured || !state.shadow_valid {
            return;
        }
        let Some((bw, bh)) = state.buffer.as_ref().map(|buf| (buf.width, buf.height)) else {
            return;
        };
        let logical = state.effective_logical((bw, bh));
        let vp_desired = if state.viewport.is_some() && logical != (bw, bh) {
            Some(logical)
        } else {
            None
        };
        let vp_changes = state.viewport.is_some() && state.viewport_dest != vp_desired;
        let has_dirty = state.full_dirty || !state.mapped || !state.dirty.is_empty();
        if !has_dirty && !vp_changes {
            return;
        }
        let full = state.full_dirty || !state.mapped || (state.dirty.is_empty() && vp_changes);
        let Some(slot_index) = state.buffer.as_ref().and_then(|buf| {
            (0..buf.slots.len()).find(|&i| buf.slots[i].released.load(Ordering::SeqCst))
        }) else {
            return;
        };
        if vp_changes {
            if let Some(viewport) = state.viewport.as_ref() {
                match vp_desired {
                    Some((width, height)) => {
                        if let (Ok(wi), Ok(hi)) = (i32::try_from(width), i32::try_from(height)) {
                            viewport.set_destination(wi, hi);
                        }
                    }
                    None => viewport.set_destination(-1, -1),
                }
            }
            state.viewport_dest = vp_desired;
        }
        let buffer = {
            let Some(buf) = state.buffer.as_mut() else {
                return;
            };
            let stride = buf.stride;
            let slot = &mut buf.slots[slot_index];
            if full {
                let len = state.shadow.len().min(slot.mmap.len());
                slot.mmap[..len].copy_from_slice(&state.shadow[..len]);
            } else {
                for rect in state.dirty.rects() {
                    copy_rect(&state.shadow, &mut slot.mmap, stride, *rect, bw, bh);
                }
            }
            slot.released.store(false, Ordering::SeqCst);
            slot.buffer.clone()
        };
        if full {
            if let (Ok(wi), Ok(hi)) = (i32::try_from(bw), i32::try_from(bh)) {
                state.wl_surface.damage_buffer(0, 0, wi, hi);
            }
        } else {
            for rect in state.dirty.rects() {
                state
                    .wl_surface
                    .damage_buffer(rect.x, rect.y, rect.w, rect.h);
            }
        }
        state.wl_surface.attach(Some(&buffer), 0, 0);
        state.wl_surface.commit();
        state.full_dirty = false;
        state.dirty = DamageRegion::empty();
        state.mapped = true;
    }

    pub(super) fn on_surface_buffer_released(&mut self, surface: SurfaceId) {
        self.flush_surface(surface);
    }

    pub(super) fn show_surface(&mut self, surface: SurfaceId) {
        if let Some(state) = self.surfaces.get_mut(&surface) {
            if state.visible {
                return;
            }
            state.visible = true;
            state.full_dirty = state.shadow_valid;
        }
        self.flush_surface(surface);
    }

    pub(super) fn hide_surface(&mut self, surface: SurfaceId) {
        self.cancel_drag_in_for_surface(surface);
        let Some(state) = self.surfaces.get_mut(&surface) else {
            return;
        };
        state.visible = false;
        state.left_press = None;
        state.suppress_pointer = false;
        if state.mapped {
            state.wl_surface.attach(None, 0, 0);
            state.wl_surface.commit();
            state.mapped = false;
        }
    }

    pub(super) fn close_surface(&mut self, surface: SurfaceId) {
        if self
            .drag_out
            .as_ref()
            .is_some_and(|drag| drag.origin_surface == surface)
        {
            if let Some(drag) = self.drag_out.as_mut() {
                drag.close_origin_on_finish = true;
            }
            return;
        }
        self.destroy_surface(surface);
    }

    pub(super) fn destroy_surface(&mut self, surface: SurfaceId) {
        self.cancel_drag_in_for_surface(surface);
        let Some(mut state) = self.surfaces.remove(&surface) else {
            return;
        };
        self.clear_focus_for_surface(surface);
        if self
            .pointer_focus
            .as_ref()
            .is_some_and(|focus| focus.surface == surface)
        {
            self.pointer_focus = None;
        }
        for other in self.surfaces.values_mut() {
            if other.parent == Some(surface) {
                other.parent = None;
                other.window.set_parent(None);
            }
        }
        if let Some(viewport) = state.viewport.take() {
            viewport.destroy();
        }
        if let Some(fractional) = state.fractional_scale.take() {
            fractional.destroy();
        }
        state.wl_surface.attach(None, 0, 0);
        state.wl_surface.commit();
        drop(state);
    }

    pub(super) fn on_window_configure(
        &mut self,
        window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        let new_size = match configure.new_size {
            (Some(width), Some(height)) => Some((width.get(), height.get())),
            _ => None,
        };
        let bounds = configure
            .suggested_bounds
            .filter(|(width, height)| *width > 0 && *height > 0);
        let _resizing = configure.is_resizing();
        let Some(surface) = self
            .surfaces
            .iter()
            .find(|(_, state)| state.window == *window)
            .map(|(id, _)| *id)
        else {
            return;
        };
        let Some(state) = self.surfaces.get_mut(&surface) else {
            return;
        };
        state.configured = true;
        state.configure_bounds = bounds;
        let mut resized = None;
        if !state.configured_once {
            state.configured_once = true;
            state.logical_size = new_size.unwrap_or(state.applied_desired);
            state.full_dirty = state.shadow_valid;
        } else if let Some(size) = new_size
            && state.logical_size != size
        {
            state.logical_size = size;
            state.full_dirty = state.shadow_valid;
            resized = Some(size);
        }
        if let Some((width, height)) = resized {
            self.emit(PresentEvent::ResizedByUser {
                surface,
                w: width,
                h: height,
                scale: self.host_scale,
            });
        }
        self.flush_surface(surface);
    }

    pub(super) fn on_window_close(&mut self, window: &Window) {
        if let Some(surface) = self
            .surfaces
            .iter()
            .find(|(_, state)| state.window == *window)
            .map(|(id, _)| *id)
        {
            self.emit(PresentEvent::ClosedByUser(surface));
        }
    }

    pub(super) fn on_preferred_scale(&mut self, _scale: u32) {
        // The MVP renders at scale 1; fractional scale preferences are tracked
        // as a compositor hint only.
    }

    pub(super) fn focus_surface(&mut self, surface: SurfaceId) {
        let Some(state) = self.surfaces.get(&surface) else {
            return;
        };
        if !state.focusable || !state.visible {
            return;
        }
        let Some(activation) = self.activation.as_ref() else {
            return;
        };
        let wl_surface = state.wl_surface.clone();
        let app_id = state.app_id.clone();
        let request = RequestData {
            app_id: Some(app_id),
            seat_and_serial: self.last_input_serial.clone(),
            surface: Some(wl_surface),
            udata: surface,
        };
        activation.request_token(&self.qh, request);
    }

    pub(super) fn raise_surface(&mut self, surface: SurfaceId, _above: Option<SurfaceId>) {
        // Wayland has no global restacking request; raising a surface asks the
        // compositor to activate it instead.
        self.focus_surface(surface);
    }

    pub(super) fn apply_cursor(&mut self, command: CursorCommand) {
        if command == self.cursor_command {
            return;
        }
        match command {
            CursorCommand::Reset => {
                self.cursor_command = CursorCommand::Reset;
                self.cursor_mode = CursorMode::Reset;
                self.apply_cursor_mode();
            }
            CursorCommand::Set(image) => {
                let Some(argb) = model::cursor_argb(&image) else {
                    self.emit(PresentEvent::Fault(PresentFault::CursorFailed));
                    return;
                };
                self.cursor_command = CursorCommand::Set(image);
                self.cursor_mode = CursorMode::Custom(argb);
                self.apply_cursor_mode();
            }
        }
    }

    pub(super) fn apply_cursor_mode(&mut self) {
        let Some(focus) = self.pointer_focus.clone() else {
            return;
        };
        let has_shape = self
            .seats
            .get(focus.seat_index)
            .is_some_and(|seat| seat.shape_device.is_some());
        let wants_shape = matches!(self.cursor_mode, CursorMode::Reset) && has_shape;
        if wants_shape {
            if let Some(seat) = self.seats.get(focus.seat_index)
                && let Some(device) = seat.shape_device.as_ref()
            {
                device.set_shape(focus.serial, Shape::Default);
            }
            return;
        }
        let argb = match &self.cursor_mode {
            CursorMode::Reset => {
                if let Some(cached) = self.fallback_cursor.clone() {
                    cached
                } else {
                    let cursor = model::fallback_arrow_cursor();
                    self.fallback_cursor = Some(cursor.clone());
                    cursor
                }
            }
            CursorMode::Custom(argb) => argb.clone(),
        };
        self.set_pointer_cursor(&argb, &focus.pointer, focus.serial);
    }

    fn set_pointer_cursor(&mut self, argb: &CursorArgb, pointer: &WlPointer, serial: u32) {
        let Some(layout) = model::buffer_layout(argb.width, argb.height) else {
            return;
        };
        let cursor_surface = if let Some(surface) = self.cursor_surface.clone() {
            surface
        } else {
            let surface = self.compositor.create_surface(&self.qh);
            self.cursor_surface = Some(surface.clone());
            surface
        };
        let shm = self.shm.wl_shm().clone();
        let qh = self.qh.clone();
        let Ok(mut slot) = create_shm_slot(&shm, &qh, 0, &layout) else {
            return;
        };
        let len = argb.bytes.len().min(slot.mmap.len());
        slot.mmap[..len].copy_from_slice(&argb.bytes[..len]);
        attach_cursor_buffer(&cursor_surface, argb, &layout, &slot, pointer, serial);
        if let Some(old) = self.active_cursor.replace(CursorResources { slot }) {
            self.retired_cursors.push(old);
        }
        self.retired_cursors
            .retain(|cursor| !cursor.slot.released.load(Ordering::SeqCst));
    }

    pub(super) fn cleanup_cursor(&mut self) {
        self.active_cursor = None;
        self.retired_cursors.clear();
        self.fallback_cursor = None;
        if let Some(surface) = self.cursor_surface.take() {
            surface.destroy();
        }
    }

    pub(super) fn on_cursor_enter(&mut self) {
        self.apply_cursor_mode();
    }
}

fn attach_cursor_buffer(
    cursor_surface: &WlSurface,
    argb: &CursorArgb,
    layout: &BufferLayout,
    slot: &ShmSlot,
    pointer: &WlPointer,
    serial: u32,
) {
    let (Ok(width), Ok(height)) = (i32::try_from(layout.width), i32::try_from(layout.height))
    else {
        return;
    };
    let (Ok(hotspot_x), Ok(hotspot_y)) =
        (i32::try_from(argb.hotspot_x), i32::try_from(argb.hotspot_y))
    else {
        return;
    };
    cursor_surface.attach(Some(&slot.buffer), 0, 0);
    cursor_surface.damage_buffer(0, 0, width, height);
    cursor_surface.commit();
    pointer.set_cursor(serial, Some(cursor_surface), hotspot_x, hotspot_y);
}
