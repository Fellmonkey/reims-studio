//! Surface window state, creation, geometry updates and identity properties.

use reims_stream::layout::{PlacementGeometry, SurfacePlacement, WindowRole};
use reims_stream::types::Rect;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::super::PresentedRect;
use super::atoms::Atoms;
use super::pure::{XDND_VERSION, initial_title, logical_rect_to_physical, pack_xy};
use super::shm::PixelBuffer;

/// Screen-level constants resolved once from the connection setup.
#[derive(Debug, Clone, Copy)]
pub(super) struct ScreenInfo {
    pub root: u32,
    pub depth: u8,
    pub black: u32,
    pub white: u32,
}

/// State owned by one host surface window.
pub(super) struct SurfaceWindow {
    pub id: u32,
    pub placement: SurfacePlacement,
    pub focusable: bool,
    pub visible: bool,
    pub mapped: bool,
    pub client_w: u32,
    pub client_h: u32,
    pub current_physical: Rect,
    pub applied_logical_rect: Option<Rect>,
    pub applied_logical_origin: (i32, i32),
    pub applied_logical_size: (u32, u32),
    pub presented: Rect,
    pub title: String,
    pub bundle: String,
    pub app: String,
    pub gc: u32,
    pub buffer: Option<PixelBuffer>,
    pub pointer_inside: bool,
    pub focused: bool,
    pub host_scale: f32,
}

impl SurfaceWindow {
    /// Current client size in physical pixels.
    pub(super) fn client_size(&self) -> (u32, u32) {
        (self.client_w, self.client_h)
    }

    /// Current presented geometry for drag coordinate normalization.
    pub(super) fn drop_presented(&self) -> PresentedRect {
        PresentedRect {
            image_rect: Rect::new(
                0,
                0,
                i32::try_from(self.client_w).unwrap_or(i32::MAX),
                i32::try_from(self.client_h).unwrap_or(i32::MAX),
            ),
            presented: self.presented,
        }
    }
}

fn placement_logical_rect(placement: &SurfacePlacement) -> Option<Rect> {
    match placement.geometry {
        PlacementGeometry::Mirrored { rect } => Some(rect),
        PlacementGeometry::Managed { size_points, .. } => {
            let width = i32::try_from(size_points.w).ok()?;
            let height = i32::try_from(size_points.h).ok()?;
            Some(Rect::new(0, 0, width, height))
        }
    }
}

fn physical_content_rect(placement: &SurfacePlacement, scale: f32) -> Option<Rect> {
    let logical = placement_logical_rect(placement)?;
    let physical = logical_rect_to_physical(logical, scale);
    if physical.w <= 0 || physical.h <= 0 {
        return None;
    }
    Some(physical)
}

fn window_type_for(role: &WindowRole, atoms: &Atoms) -> (bool, bool, u32) {
    match role {
        WindowRole::App | WindowRole::Desktop | WindowRole::Dock | WindowRole::System => {
            (false, false, atoms.net_wm_window_type_normal)
        }
        WindowRole::Sheet { .. } => (false, false, atoms.net_wm_window_type_dialog),
        WindowRole::Popup { .. } | WindowRole::MenuBar { .. } => {
            (true, true, atoms.net_wm_window_type_utility)
        }
    }
}

fn event_mask() -> EventMask {
    EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::FOCUS_CHANGE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::ENTER_WINDOW
        | EventMask::LEAVE_WINDOW
        | EventMask::PROPERTY_CHANGE
}

/// Sets the window title properties (`_NET_WM_NAME` and `WM_NAME`).
pub(super) fn apply_title(conn: &RustConnection, window: u32, atoms: &Atoms, title: &str) {
    let _ = conn.change_property8(
        PropMode::REPLACE,
        window,
        atoms.net_wm_name,
        atoms.utf8_string,
        title.as_bytes(),
    );
    let _ = conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        title.as_bytes(),
    );
}

fn set_window_types_and_protocols(
    conn: &RustConnection,
    window: u32,
    atoms: &Atoms,
    window_type: u32,
    borderless: bool,
    transient_for: Option<u32>,
) {
    let _ = conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.wm_protocols,
        AtomEnum::ATOM,
        &[atoms.wm_delete_window],
    );
    let _ = conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.net_wm_window_type,
        AtomEnum::ATOM,
        &[window_type],
    );
    let _ = conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.net_wm_pid,
        AtomEnum::CARDINAL,
        &[std::process::id()],
    );
    let _ = conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"reims-studio\0ReimsStudio\0",
    );
    if borderless {
        let _ = conn.change_property32(
            PropMode::REPLACE,
            window,
            atoms.motif_wm_hints,
            atoms.motif_wm_hints,
            &[2, 0, 0, 0, 0],
        );
    }
    if let Some(owner) = transient_for {
        let _ = conn.change_property32(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_TRANSIENT_FOR,
            AtomEnum::WINDOW,
            &[owner],
        );
    }
    let _ = conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms.xdnd_aware,
        AtomEnum::ATOM,
        &[u32::from(XDND_VERSION)],
    );
}

/// Creates the X11 window and GC for a placement without mapping it.
///
/// Returns `None` when the window dimensions are invalid or the server
/// rejects window creation.
pub(super) fn create_surface_window(
    conn: &RustConnection,
    screen: &ScreenInfo,
    atoms: &Atoms,
    placement: &SurfacePlacement,
    scale: f32,
    transient_for: Option<u32>,
    default_cursor: Option<u32>,
) -> Option<SurfaceWindow> {
    let logical = placement_logical_rect(placement).unwrap_or_else(|| Rect::new(0, 0, 1, 1));
    let physical = physical_content_rect(placement, scale).unwrap_or_else(|| Rect::new(0, 0, 1, 1));
    let client_w = u32::try_from(physical.w).ok()?;
    let client_h = u32::try_from(physical.h).ok()?;
    let width = u16::try_from(client_w).ok()?;
    let height = u16::try_from(client_h).ok()?;
    let (override_redirect, borderless, window_type) = window_type_for(&placement.role, atoms);
    let window = conn.generate_id().ok()?;
    let mut aux = CreateWindowAux::new()
        .background_pixel(screen.black)
        .border_pixel(screen.black)
        .event_mask(event_mask())
        .override_redirect(u32::from(override_redirect));
    if let Some(cursor) = default_cursor {
        aux = aux.cursor(cursor);
    }
    let created = conn
        .create_window(
            0,
            window,
            screen.root,
            0,
            0,
            width,
            height,
            0,
            WindowClass::COPY_FROM_PARENT,
            0,
            &aux,
        )
        .ok()?
        .check();
    if created.is_err() {
        return None;
    }
    if physical.x != 0 || physical.y != 0 {
        let _ = conn.configure_window(
            window,
            &ConfigureWindowAux::new()
                .x(Some(physical.x))
                .y(Some(physical.y)),
        );
    }
    let title = initial_title(placement.surface, &placement.key.app);
    apply_title(conn, window, atoms, &title);
    set_window_types_and_protocols(conn, window, atoms, window_type, borderless, transient_for);
    let gc = conn.generate_id().ok()?;
    let gc_ready = conn
        .create_gc(
            gc,
            window,
            &CreateGCAux::new()
                .foreground(screen.white)
                .background(screen.black)
                .graphics_exposures(0_u32),
        )
        .ok()
        .and_then(|cookie| cookie.check().ok())
        .is_some();
    if !gc_ready {
        let _ = conn.destroy_window(window);
        return None;
    }
    Some(SurfaceWindow {
        id: window,
        placement: placement.clone(),
        focusable: placement.focusable,
        visible: false,
        mapped: false,
        client_w,
        client_h,
        current_physical: physical,
        applied_logical_rect: Some(logical),
        applied_logical_origin: (logical.x, logical.y),
        applied_logical_size: (
            u32::try_from(logical.w).unwrap_or(0),
            u32::try_from(logical.h).unwrap_or(0),
        ),
        presented: placement.visible_rect,
        title,
        bundle: placement.key.bundle.clone(),
        app: placement.key.app.clone(),
        gc,
        buffer: None,
        pointer_inside: false,
        focused: false,
        host_scale: scale,
    })
}

/// Ensures the window's pixel buffer matches `fb_rect`.
///
/// Returns `true` when no buffer is needed (empty rectangle) or the buffer is
/// ready; `false` when allocation failed.
pub(super) fn ensure_buffer(
    win: &mut SurfaceWindow,
    conn: &RustConnection,
    shm_ok: bool,
    fb_rect: Rect,
) -> bool {
    let (Ok(width), Ok(height)) = (u32::try_from(fb_rect.w), u32::try_from(fb_rect.h)) else {
        return true;
    };
    if width == 0 || height == 0 {
        return true;
    }
    if win
        .buffer
        .as_ref()
        .is_some_and(|buffer| buffer.width() == width && buffer.height() == height)
    {
        return true;
    }
    if let Some(previous) = win.buffer.take() {
        previous.release(conn);
    }
    win.buffer = PixelBuffer::new(conn, width, height, shm_ok);
    win.buffer.is_some()
}

/// Applies a placement update to an existing window.
///
/// Geometry is reconfigured without emitting user events: the applied logical
/// values are updated here, so the asynchronous `ConfigureNotify` matches them
/// and is not reported as a user move or resize.
pub(super) fn update_from_placement(
    conn: &RustConnection,
    win: &mut SurfaceWindow,
    atoms: &Atoms,
    placement: &SurfacePlacement,
    scale: f32,
) {
    win.placement = placement.clone();
    win.focusable = placement.focusable;
    win.presented = placement.visible_rect;
    win.host_scale = scale;
    let logical = placement_logical_rect(placement).unwrap_or_else(|| Rect::new(0, 0, 1, 1));
    if let Some(physical) = physical_content_rect(placement, scale)
        && physical != win.current_physical
        && let (Ok(width), Ok(height)) = (u16::try_from(physical.w), u16::try_from(physical.h))
    {
        let _ = conn.configure_window(
            win.id,
            &ConfigureWindowAux::new()
                .x(Some(physical.x))
                .y(Some(physical.y))
                .width(Some(u32::from(width)))
                .height(Some(u32::from(height))),
        );
        win.current_physical = physical;
        win.client_w = u32::from(width);
        win.client_h = u32::from(height);
    }
    win.applied_logical_rect = Some(logical);
    win.applied_logical_origin = (logical.x, logical.y);
    win.applied_logical_size = (
        u32::try_from(logical.w).unwrap_or(0),
        u32::try_from(logical.h).unwrap_or(0),
    );
    let identity_changed = win.bundle != placement.key.bundle || win.app != placement.key.app;
    if identity_changed {
        let was_app_title = win.title.is_empty() || win.title == win.app;
        win.bundle.clone_from(&placement.key.bundle);
        win.app.clone_from(&placement.key.app);
        if was_app_title {
            win.title = initial_title(placement.surface, &placement.key.app);
        }
        apply_title(conn, win.id, atoms, &win.title);
    }
}

/// Maps a surface window without requesting focus.
pub(super) fn show_surface(conn: &RustConnection, win: &mut SurfaceWindow) {
    if win.visible && win.mapped {
        return;
    }
    let _ = conn.map_window(win.id);
    win.visible = true;
}

/// Unmaps a surface window while keeping it alive.
pub(super) fn hide_surface(conn: &RustConnection, win: &mut SurfaceWindow) {
    if !win.visible {
        return;
    }
    let _ = conn.unmap_window(win.id);
    win.visible = false;
    win.mapped = false;
    win.pointer_inside = false;
}

/// Destroys the window, its GC and its pixel buffer resources.
pub(super) fn destroy_window(conn: &RustConnection, win: SurfaceWindow) {
    if let Some(buffer) = win.buffer {
        buffer.release(conn);
    }
    let _ = conn.destroy_window(win.id);
    let _ = conn.free_gc(win.gc);
}

/// Builds the `XdndStatus` words for a target answer.
#[must_use]
pub(super) fn xdnd_status_words(
    target: u32,
    accept: bool,
    want_position: bool,
    action: u32,
) -> [u32; 5] {
    let flags = u32::from(accept) | (u32::from(want_position) << 1);
    [
        target,
        flags,
        pack_xy(0, 0),
        pack_xy(0, 0),
        if accept { action } else { 0 },
    ]
}

/// Builds the `XdndFinished` words for a target answer.
#[must_use]
pub(super) fn xdnd_finished_words(target: u32, accepted: bool, action: u32) -> [u32; 5] {
    [
        target,
        u32::from(accepted),
        if accepted { action } else { 0 },
        0,
        0,
    ]
}
