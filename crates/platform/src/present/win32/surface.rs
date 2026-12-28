//! Surface window lifecycle: creation, geometry updates, restacking, identity
//! and destruction.
#![expect(
    unsafe_code,
    reason = "Win32 window creation, positioning, icon messages and OLE drop-target registration are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;

use reims_stream::layout::{PlacementGeometry, SurfacePlacement, WindowRole};
use reims_stream::types::{Rect, Size, SurfaceId};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Ole::RevokeDragDrop;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EnumWindows, GW_HWNDPREV, GetForegroundWindow, GetWindow,
    HWND_TOP, ICON_BIG, ICON_SMALL, IsIconic, IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowPos, ShowWindow,
    WM_SETICON,
};
use windows::core::{BOOL, PCWSTR};

use super::super::PresentFault;
use super::super::mapping;
use super::drag;
use super::drop::SurfaceDrop;
use super::host::HostState;
use super::resize;
use super::system;
use super::window::Window;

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

/// Chooses an offset that keeps `desired` inside `work_area`: windows smaller
/// than the work area are clamped fully inside, oversized windows align their
/// top-left corner with the work-area origin.
pub(super) fn clamp_offset(desired: Rect, work_area: Rect) -> (i32, i32) {
    if work_area.w <= 0 || work_area.h <= 0 {
        return (0, 0);
    }
    let x = if desired.w >= work_area.w {
        work_area.x
    } else {
        desired
            .x
            .clamp(work_area.x, work_area.right().saturating_sub(desired.w))
    };
    let y = if desired.h >= work_area.h {
        work_area.y
    } else {
        desired
            .y
            .clamp(work_area.y, work_area.bottom().saturating_sub(desired.h))
    };
    (x.saturating_sub(desired.x), y.saturating_sub(desired.y))
}

fn translated(rect: Rect, offset: (i32, i32)) -> Rect {
    Rect::new(
        rect.x.saturating_add(offset.0),
        rect.y.saturating_add(offset.1),
        rect.w,
        rect.h,
    )
}

fn owner_offset(state: &HostState, role: &WindowRole) -> (i32, i32) {
    match role {
        WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => {
            state.windows.get(owner).map_or((0, 0), |&raw| {
                // SAFETY: every pointer in `state.windows` is a live Window.
                unsafe { (*raw).offset_logical }
            })
        }
        _ => (0, 0),
    }
}

fn rounded_role(role: &WindowRole) -> bool {
    matches!(
        role,
        WindowRole::App | WindowRole::Sheet { .. } | WindowRole::Popup { .. }
    )
}

/// A guest window that fills nearly the whole display is treated as zoomed.
fn is_zoom_like(rect: Rect, display: Size) -> bool {
    if display.w == 0 || display.h == 0 || rect.w <= 0 || rect.h <= 0 {
        return false;
    }
    i64::from(rect.w) * 10 >= i64::from(display.w) * 9
        && i64::from(rect.h) * 10 >= i64::from(display.h) * 8
}

/// Offset placing a zoomed guest window at the top-left of the host monitor.
fn zoom_anchor_offset(desired: Rect, work: Rect) -> (i32, i32) {
    (
        work.x.saturating_sub(desired.x),
        work.y.saturating_sub(desired.y),
    )
}

/// Clamps `offset` so the translated `desired` rectangle stays inside `work`.
fn clamp_offset_to_work(desired: Rect, work: Rect, offset: (i32, i32)) -> (i32, i32) {
    if work.w <= 0 || work.h <= 0 {
        return offset;
    }
    let x = desired.x.saturating_add(offset.0);
    let y = desired.y.saturating_add(offset.1);
    let clamped_x = if desired.w >= work.w {
        work.x
    } else {
        x.clamp(work.x, work.right().saturating_sub(desired.w))
    };
    let clamped_y = if desired.h >= work.h {
        work.y
    } else {
        y.clamp(work.y, work.bottom().saturating_sub(desired.h))
    };
    (
        clamped_x.saturating_sub(desired.x),
        clamped_y.saturating_sub(desired.y),
    )
}

fn refresh_client_phys(raw: *mut Window) {
    // SAFETY: `raw` is a live Window allocation.
    let hwnd = unsafe { (*raw).hwnd };
    let mut rect = RECT::default();
    // SAFETY: the window handle is live and `rect` is a valid RECT output.
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect) }.is_ok() {
        let width = u32::try_from(rect.right - rect.left).unwrap_or(0);
        let height = u32::try_from(rect.bottom - rect.top).unwrap_or(0);
        if width > 0 && height > 0 {
            // SAFETY: `raw` is live and only this thread mutates it.
            unsafe {
                (*raw).client_phys = (width, height);
            }
        }
    }
}

/// Ensures a host window exists for `placement` and updates its geometry,
/// identity and buffer size. Returns the window pointer and whether it was
/// newly created.
pub(super) fn ensure_for_placement(
    state: &mut HostState,
    placement: &SurfacePlacement,
) -> Option<(*mut Window, bool)> {
    if let Some(&ptr) = state.windows.get(&placement.surface) {
        update_window(state, ptr, placement);
        return Some((ptr, false));
    }
    create_window(state, placement).map(|ptr| (ptr, true))
}

fn create_window(state: &mut HostState, placement: &SurfacePlacement) -> Option<*mut Window> {
    let scale = mapping::sanitize_scale(state.host_scale);
    let (style, ex_style, owned) = system::window_styles(
        &placement.role,
        placement.show_in_taskbar,
        placement.focusable,
    );
    let owner_hwnd = if owned {
        match &placement.role {
            WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => {
                state.windows.get(owner).map(|&ptr| {
                    // SAFETY: every pointer in `state.windows` is a live Window.
                    unsafe { (*ptr).hwnd }
                })
            }
            _ => None,
        }
    } else {
        None
    };
    let desired_logical =
        placement_logical_rect(placement).unwrap_or_else(|| Rect::new(0, 0, 1, 1));
    let offset_logical = match &placement.role {
        WindowRole::App => clamp_offset(desired_logical, state.work_area),
        _ => (0, 0),
    };
    let initial_offset = match &placement.role {
        WindowRole::App => offset_logical,
        WindowRole::Sheet { .. } | WindowRole::Popup { .. } => owner_offset(state, &placement.role),
        _ => (0, 0),
    };
    let target_logical = translated(desired_logical, initial_offset);
    let target_phys = mapping::logical_rect_to_physical(target_logical, scale);
    let physical = if target_phys.w > 0 && target_phys.h > 0 {
        target_phys
    } else {
        Rect::new(0, 0, 1, 1)
    };
    let outer =
        system::outer_rect_for_content(physical, style, ex_style, mapping::dpi_for_scale(scale));
    let title = mapping::initial_title(placement.surface, &placement.key.app);
    let client_w = u32::try_from(physical.w).unwrap_or(0);
    let client_h = u32::try_from(physical.h).unwrap_or(0);
    let events = state.events.clone();
    let rounded = rounded_role(&placement.role);
    let window = Box::new(Window {
        surface: placement.surface,
        hwnd: HWND(std::ptr::null_mut()),
        style,
        ex_style,
        focusable: placement.focusable,
        placement: Some(placement.clone()),
        applied_logical_size: (
            u32::try_from(desired_logical.w).unwrap_or(0),
            u32::try_from(desired_logical.h).unwrap_or(0),
        ),
        applied_logical_origin: (target_logical.x, target_logical.y),
        desired_logical: Some(desired_logical),
        offset_logical,
        pre_zoom_offset: None,
        last_target_phys: Some(physical),
        in_move: false,
        sizing_edge: None,
        resize_start_cursor: None,
        resize_start_guest: None,
        resize_start_host: None,
        resize_last_host: None,
        resize_pointer_down: false,
        resize_grab_guest: None,
        resize_last_guest: None,
        resize_guard_until: None,
        focused_at: None,
        move_active: false,
        move_start_cursor: None,
        move_start_host: None,
        move_last_host: None,
        move_grab_guest: None,
        move_start_guest: None,
        move_last_guest: None,
        move_pointer_down: false,
        move_hold_until: None,
        move_anchor_deadline: None,
        move_safe_point: None,
        move_front_rects: Vec::new(),
        move_display_points: (0, 0),
        zoom_timer_pending: false,
        rounded,
        owned: Vec::new(),
        client_phys: (client_w, client_h),
        presented: placement.visible_rect,
        title: title.clone(),
        bundle: placement.key.bundle.clone(),
        app: placement.key.app.clone(),
        icon_big: None,
        icon_small: None,
        dib: None,
        suppress_user_events: true,
        pointer_tracked: false,
        wheel_dy: 0,
        wheel_dx: 0,
        cursor: state.cursor,
        host_scale: scale,
        events,
        drop: None,
        drop_registered: false,
        visible: false,
    });
    let raw = Box::into_raw(window);
    let class = system::to_wide("ReimsStreamSurface");
    let title_wide = system::to_wide(&title);
    let instance = system::module_instance();
    // SAFETY: `raw` is a valid, exclusively owned Window pointer passed as
    // the create parameter; the window procedure installs it in GWLP_USERDATA
    // and the pointer stays valid until destroy_surface frees it.
    let created = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(class.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            style,
            outer.x,
            outer.y,
            outer.w,
            outer.h,
            owner_hwnd,
            None,
            Some(instance),
            Some(raw as *const c_void),
        )
    };
    let hwnd = match created {
        Ok(hwnd) => hwnd,
        Err(_) => {
            // SAFETY: CreateWindowExW failed, so no window references `raw`.
            drop(unsafe { Box::from_raw(raw) });
            let _ = state.events.send(super::super::PresentEvent::Fault(
                PresentFault::WindowFailed {
                    surface: Some(placement.surface),
                },
            ));
            return None;
        }
    };
    // SAFETY: `raw` is the live allocation created above and only this
    // thread touches it.
    unsafe {
        (*raw).hwnd = hwnd;
        (*raw).suppress_user_events = false;
    }
    refresh_client_phys(raw);
    if rounded {
        system::apply_borderless_dwm_attributes(hwnd);
        system::apply_rounded_region(hwnd, scale, client_w, client_h);
    }
    if matches!(
        placement.role,
        WindowRole::Sheet { .. } | WindowRole::Popup { .. }
    ) && let Some(owner) = match &placement.role {
        WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => Some(*owner),
        _ => None,
    } && let Some(&owner_raw) = state.windows.get(&owner)
    {
        // SAFETY: both allocations are live and owned by this host thread;
        // the child is removed from the owner's list before being destroyed.
        unsafe {
            (*owner_raw).owned.push(raw);
        }
    }
    let fb = placement.fb_rect;
    if let (Ok(width), Ok(height)) = (u32::try_from(fb.w), u32::try_from(fb.h))
        && width > 0
        && height > 0
        // SAFETY: `raw` is live; `ensure_dib` only allocates GDI objects.
        && !unsafe { (*raw).ensure_dib(width, height) }
    {
        let _ = state.events.send(super::super::PresentEvent::Fault(
            PresentFault::PresentationFailed {
                surface: placement.surface,
            },
        ));
    }
    let (bundle, app, title) = unsafe {
        (
            (*raw).bundle.clone(),
            (*raw).app.clone(),
            (*raw).title.clone(),
        )
    };
    system::apply_window_identity(hwnd, &bundle, &app, &title, &state.exe);
    // SAFETY: `raw` is live.
    let presented = unsafe { (*raw).drop_presented() };
    let drop = SurfaceDrop::new(
        placement.surface,
        hwnd,
        state.sink.clone(),
        Arc::clone(&state.coordinator),
        presented,
        state.display,
    );
    let registered = drop.register();
    let initially_enabled = state
        .drop_enabled
        .get(&placement.surface)
        .copied()
        .unwrap_or(false);
    if initially_enabled {
        drop.set_enabled(true);
    }
    // SAFETY: `raw` is the live window allocation created above.
    unsafe {
        (*raw).drop = Some(drop);
        (*raw).drop_registered = registered;
    }
    if !registered {
        let _ = state
            .events
            .send(super::super::PresentEvent::Fault(PresentFault::DragFailed));
    }
    state.windows.insert(placement.surface, raw);
    Some(raw)
}

fn update_window(state: &mut HostState, raw: *mut Window, placement: &SurfacePlacement) {
    let scale = mapping::sanitize_scale(state.host_scale);
    // SAFETY: `raw` is a live Window owned by `state.windows`; only this
    // thread touches it and no reference is held across Win32 calls.
    let (hwnd, style, ex_style, previous_suppress) = unsafe {
        (
            (*raw).hwnd,
            (*raw).style,
            (*raw).ex_style,
            (*raw).suppress_user_events,
        )
    };
    let desired_logical =
        placement_logical_rect(placement).unwrap_or_else(|| Rect::new(0, 0, 1, 1));
    let offset = match &placement.role {
        WindowRole::App => {
            // SAFETY: `raw` is live; only this thread mutates the offset,
            // desired rectangle and anchor hold.
            unsafe {
                let win = &mut *raw;
                let previous = win.desired_logical;
                let was_zoom = previous.is_some_and(|rect| is_zoom_like(rect, state.display));
                let now_zoom = is_zoom_like(desired_logical, state.display);
                let idle = !win.in_move && win.sizing_edge.is_none() && !win.move_active;
                if idle && was_zoom != now_zoom {
                    // Zoom transitions re-anchor to the current monitor work
                    // area even if a post-drop move hold is still running.
                    win.move_hold_until = None;
                    win.move_anchor_deadline = None;
                    if now_zoom {
                        if win.pre_zoom_offset.is_none() {
                            win.pre_zoom_offset = Some(win.offset_logical);
                        }
                        if let Some(work) = system::monitor_work_area(hwnd, scale) {
                            win.offset_logical = zoom_anchor_offset(desired_logical, work);
                        }
                    } else if let Some(saved) = win.pre_zoom_offset.take() {
                        win.offset_logical = saved;
                    } else {
                        let current = previous.unwrap_or(desired_logical);
                        let origin = (
                            current.x.saturating_add(win.offset_logical.0),
                            current.y.saturating_add(win.offset_logical.1),
                        );
                        let offset = (
                            origin.0.saturating_sub(desired_logical.x),
                            origin.1.saturating_sub(desired_logical.y),
                        );
                        win.offset_logical = match system::monitor_work_area(hwnd, scale) {
                            Some(work) => clamp_offset_to_work(desired_logical, work, offset),
                            None => offset,
                        };
                    }
                    win.offset_logical
                } else if let Some(anchor) = drag::move_anchor(win) {
                    let offset = drag::anchored_offset(anchor, desired_logical);
                    win.offset_logical = offset;
                    if previous.is_some_and(|previous| previous != desired_logical) {
                        drag::extend_move_hold(win);
                    }
                    offset
                } else {
                    win.offset_logical
                }
            }
        }
        WindowRole::Sheet { .. } | WindowRole::Popup { .. } => owner_offset(state, &placement.role),
        _ => (0, 0),
    };
    let target_logical = translated(desired_logical, offset);
    let target_phys = mapping::logical_rect_to_physical(target_logical, scale);
    let rounded = rounded_role(&placement.role);
    // SAFETY: `raw` is live; fields are only mutated on this thread.
    unsafe {
        (*raw).placement = Some(placement.clone());
        (*raw).focusable = placement.focusable;
        (*raw).presented = placement.visible_rect;
        (*raw).host_scale = scale;
        (*raw).desired_logical = Some(desired_logical);
        (*raw).rounded = rounded;
        (*raw).applied_logical_size = (
            u32::try_from(desired_logical.w).unwrap_or(0),
            u32::try_from(desired_logical.h).unwrap_or(0),
        );
    }
    if target_phys.w > 0 && target_phys.h > 0 {
        // SAFETY: `raw` is live; field reads are copied out immediately.
        let (last_target, in_move) = unsafe { ((*raw).last_target_phys, (*raw).in_move) };
        // SAFETY: `raw` is live and only this thread touches it.
        let guarded = unsafe {
            let win = &*raw;
            resize::reconcile_guard_active(win) || drag::move_hold_active(win)
        };
        // SAFETY: `hwnd` is live; IsIconic has no pointer preconditions.
        let iconic = unsafe { IsIconic(hwnd) }.as_bool();
        if last_target != Some(target_phys) && !iconic && !in_move && !guarded {
            let outer = system::outer_rect_for_content(
                target_phys,
                style,
                ex_style,
                mapping::dpi_for_scale(scale),
            );
            // SAFETY: `raw` is live and only this thread mutates it.
            unsafe {
                (*raw).suppress_user_events = true;
            }
            // SAFETY: the window handle is live and the outer rectangle is
            // computed for its current styles; no z-order or activation change
            // is requested.
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    outer.x,
                    outer.y,
                    outer.w,
                    outer.h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            // SAFETY: `raw` is live and only this thread mutates it.
            unsafe {
                (*raw).suppress_user_events = previous_suppress;
                (*raw).last_target_phys = Some(target_phys);
                (*raw).applied_logical_origin = (target_logical.x, target_logical.y);
                (*raw).resize_guard_until = None;
            }
            refresh_client_phys(raw);
            if rounded {
                let (client_w, client_h) = unsafe { (*raw).client_phys };
                system::apply_rounded_region(hwnd, scale, client_w, client_h);
            }
        }
    }
    // SAFETY: `raw` is live; field reads are copied out immediately.
    let (app, title, identity_changed) = unsafe {
        (
            (*raw).app.clone(),
            (*raw).title.clone(),
            (*raw).bundle != placement.key.bundle || (*raw).app != placement.key.app,
        )
    };
    if identity_changed {
        let was_app_title = title.is_empty() || title == app;
        let new_title = if was_app_title {
            mapping::initial_title(placement.surface, &placement.key.app)
        } else {
            title
        };
        // SAFETY: `raw` is live and only this thread mutates it.
        unsafe {
            (*raw).bundle = placement.key.bundle.clone();
            (*raw).app = placement.key.app.clone();
            (*raw).title = new_title.clone();
        }
        system::apply_window_identity(
            hwnd,
            &placement.key.bundle,
            &placement.key.app,
            &new_title,
            &state.exe,
        );
    }
    // SAFETY: `raw` is live.
    let presented = unsafe { (*raw).drop_presented() };
    let drop_target = unsafe { (*raw).drop.clone() };
    if let Some(drop_target) = drop_target {
        drop_target.update_mapping(presented, state.display);
    }
}

/// Destroys one surface window, revoking its drop target and releasing all
/// GDI and icon resources.
pub(super) fn destroy_surface(state: &mut HostState, surface: SurfaceId) {
    let owned: Vec<SurfaceId> = state
        .windows
        .iter()
        .filter_map(|(id, &ptr)| {
            // SAFETY: every pointer in `state.windows` is a live Window.
            let role = unsafe { (*ptr).placement.as_ref().map(|p| p.role.clone()) };
            match role {
                Some(WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. })
                    if owner == surface =>
                {
                    Some(*id)
                }
                _ => None,
            }
        })
        .collect();
    for child in owned {
        destroy_surface(state, child);
    }
    let Some(raw) = state.windows.remove(&surface) else {
        return;
    };
    // SAFETY: `raw` is a live Window allocation owned by `state.windows`.
    let (hwnd, drop_target, registered) =
        unsafe { ((*raw).hwnd, (*raw).drop.clone(), (*raw).drop_registered) };
    if !hwnd.0.is_null() {
        if let Some(drop_target) = &drop_target {
            drop_target.synthetic_leave();
        }
        if registered {
            // SAFETY: the drop target was registered on this live window on
            // this OLE apartment thread.
            let _ = unsafe { RevokeDragDrop(hwnd) };
        }
        // SAFETY: `hwnd` is a live window owned by this thread; DestroyWindow
        // sends the destroy messages synchronously while `raw` is still alive.
        let _ = unsafe { DestroyWindow(hwnd) };
    }
    state.drop_enabled.remove(&surface);
    // SAFETY: `raw` is still a live Window allocation; detach it from its
    // owner's list before reclaiming it.
    let owner = unsafe {
        (*raw)
            .placement
            .as_ref()
            .and_then(|placement| match placement.role {
                WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => Some(owner),
                _ => None,
            })
    };
    if let Some(owner) = owner
        && let Some(&owner_raw) = state.windows.get(&owner)
    {
        // SAFETY: the owner is a live Window owned by this host thread.
        unsafe {
            (*owner_raw).owned.retain(|entry| *entry != raw);
        }
    }
    // SAFETY: the window is destroyed and no message can reference `raw`
    // anymore; the allocation is reclaimed here.
    drop(unsafe { Box::from_raw(raw) });
}

pub(super) fn destroy_all(state: &mut HostState) {
    let surfaces: Vec<SurfaceId> = state.windows.keys().copied().collect();
    for surface in surfaces {
        destroy_surface(state, surface);
    }
}

/// Shows a surface window without activating it and repaints the client area.
pub(super) fn show_surface(raw: *mut Window) {
    // SAFETY: `raw` is a live Window allocation.
    let hwnd = unsafe { (*raw).hwnd };
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: `raw` is live; show state is mutated on the surface thread.
    unsafe {
        (*raw).suppress_user_events = true;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        (*raw).suppress_user_events = false;
        (*raw).visible = true;
    }
    // SAFETY: repaint request on a live window; WM_PAINT is handled on this
    // thread without touching HostState.
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
        let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);
    }
}

/// Hides a surface window without destroying it.
pub(super) fn hide_surface(raw: *mut Window) {
    // SAFETY: `raw` is a live Window allocation.
    let hwnd = unsafe { (*raw).hwnd };
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: `raw` is live and the window belongs to this thread.
    unsafe {
        resize::cancel_resize(&mut *raw);
        (*raw).suppress_user_events = true;
        let _ = ShowWindow(hwnd, SW_HIDE);
        (*raw).suppress_user_events = false;
        (*raw).visible = false;
        if let Some(drop) = &(*raw).drop {
            drop.synthetic_leave();
        }
    }
}

/// Snapshot of one own surface window's z-order eligibility.
#[derive(Debug, Clone, Copy)]
struct OwnWindowState {
    hwnd: HWND,
    visible: bool,
    iconic: bool,
}

impl OwnWindowState {
    /// Hidden and iconic windows are excluded from restacking: positioning an
    /// iconic window could restore it.
    fn active(&self) -> bool {
        !self.hwnd.0.is_null() && self.visible && !self.iconic
    }
}

struct EnumOwnContext<'a> {
    active: &'a HashSet<*mut c_void>,
    top_down: Vec<HWND>,
}

/// `EnumWindows` visits top-level windows in top-to-bottom z-order.
unsafe extern "system" fn collect_active_own_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to a live `EnumOwnContext` on the caller's stack
    // for the whole `EnumWindows` call.
    let context = unsafe { &mut *(lparam.0 as *mut EnumOwnContext<'_>) };
    if context.active.contains(&hwnd.0) {
        context.top_down.push(hwnd);
    }
    BOOL(1)
}

fn own_window_states(state: &HostState) -> HashMap<SurfaceId, OwnWindowState> {
    let mut states = HashMap::with_capacity(state.windows.len());
    for (&surface, &raw) in &state.windows {
        // SAFETY: every pointer in `state.windows` is a live Window.
        let hwnd = unsafe { (*raw).hwnd };
        if hwnd.0.is_null() {
            continue;
        }
        // SAFETY: `hwnd` is a live window handle; both queries are read-only.
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let iconic = unsafe { IsIconic(hwnd) }.as_bool();
        states.insert(
            surface,
            OwnWindowState {
                hwnd,
                visible,
                iconic,
            },
        );
    }
    states
}

fn active_own_hwnds(states: &HashMap<SurfaceId, OwnWindowState>) -> HashSet<*mut c_void> {
    states
        .values()
        .filter(|state| state.active())
        .map(|state| state.hwnd.0)
        .collect()
}

/// Front-to-back order of active own windows named by `ids`.
fn desired_own_order<I: IntoIterator<Item = SurfaceId>>(
    ids: I,
    states: &HashMap<SurfaceId, OwnWindowState>,
) -> Vec<HWND> {
    ids.into_iter()
        .filter_map(|id| states.get(&id))
        .filter(|state| state.active())
        .map(|state| state.hwnd)
        .collect()
}

/// Whether the actual top-to-bottom own order differs from the desired
/// front-to-back order.
fn needs_restack(desired: &[HWND], actual: &[HWND]) -> bool {
    !desired.is_empty() && desired != actual
}

/// First foreign window directly above `top_own`, skipping any hidden or
/// iconic own windows that still hold a slot in the z-order.
fn foreign_preceding(own: &HashSet<*mut c_void>, top_own: HWND) -> Option<HWND> {
    let mut current = top_own;
    for _ in 0..own.len() {
        // SAFETY: `current` is a live window handle returned by EnumWindows or
        // a previous GetWindow call for a live own surface.
        let Ok(previous) = (unsafe { GetWindow(current, GW_HWNDPREV) }) else {
            return None;
        };
        if previous.0.is_null() {
            return None;
        }
        if !own.contains(&previous.0) {
            return Some(previous);
        }
        current = previous;
    }
    None
}

/// Chooses the foreign window directly above our own band as the insertion
/// anchor. `preceding` is the window above the topmost own window in z-order;
/// `foreground` is the active window when our group is globally topmost.
fn band_anchor(
    own: &HashSet<*mut c_void>,
    preceding: Option<HWND>,
    foreground: Option<HWND>,
) -> Option<HWND> {
    match preceding {
        Some(hwnd) if !own.contains(&hwnd.0) => Some(hwnd),
        Some(_) => None,
        None => foreground.filter(|hwnd| !own.contains(&hwnd.0)),
    }
}

/// Builds the `(window, insert_after)` moves that place `desired` in
/// front-to-back order directly below `anchor`. `None` means `HWND_TOP`.
fn restack_moves(anchor: Option<HWND>, desired: &[HWND]) -> Vec<(HWND, Option<HWND>)> {
    let mut insert_after = anchor;
    let mut moves = Vec::with_capacity(desired.len());
    for &hwnd in desired {
        moves.push((hwnd, insert_after));
        insert_after = Some(hwnd);
    }
    moves
}

/// Reorders our own visible, non-iconic surface windows to match the
/// front-to-back `placements` order without lifting the whole group above
/// foreign windows.
pub(super) fn restack_if_needed(state: &mut HostState, placements: &[SurfacePlacement]) {
    let states = own_window_states(state);
    let desired_ids: Vec<SurfaceId> = placements
        .iter()
        .map(|placement| placement.surface)
        .filter(|surface| states.get(surface).is_some_and(OwnWindowState::active))
        .collect();
    if desired_ids.is_empty() {
        return;
    }
    // Reorder only when the desired guest order (or the set of active
    // surfaces) changes. A pure host activation change must keep the window
    // the user switched to on top instead of being undone against a stale
    // guest order.
    if state.last_desired_order == desired_ids {
        return;
    }
    state.last_desired_order = desired_ids;
    let mut desired = desired_own_order(
        placements.iter().map(|placement| placement.surface),
        &states,
    );
    // Keep a just-focused own window on top of our band while the guest
    // stacking order catches up (app activation or window cycling in flight).
    let recently_focused = {
        let now = std::time::Instant::now();
        let mut recent: Option<(std::time::Instant, HWND)> = None;
        for (&surface, &raw) in &state.windows {
            let Some(own) = states.get(&surface) else {
                continue;
            };
            if !own.active() {
                continue;
            }
            // SAFETY: every pointer in `state.windows` is a live Window.
            let Some(at) = (unsafe { (*raw).focused_at }) else {
                continue;
            };
            if now.duration_since(at) <= std::time::Duration::from_millis(700)
                && recent.is_none_or(|(current, _)| at > current)
            {
                recent = Some((at, own.hwnd));
            }
        }
        recent.map(|(_, hwnd)| hwnd)
    };
    if let Some(hwnd) = recently_focused
        && let Some(position) = desired.iter().position(|candidate| *candidate == hwnd)
    {
        let focused = desired.remove(position);
        desired.insert(0, focused);
    }
    let active = active_own_hwnds(&states);
    let mut context = EnumOwnContext {
        active: &active,
        top_down: Vec::new(),
    };
    // SAFETY: `EnumWindows` calls `collect_active_own_windows` synchronously
    // with `lparam` pointing at `context`, which outlives the call.
    let _ = unsafe {
        EnumWindows(
            Some(collect_active_own_windows),
            LPARAM(std::ptr::from_mut(&mut context) as isize),
        )
    };
    let actual = context.top_down;
    if !needs_restack(&desired, &actual) {
        return;
    }
    let own: HashSet<*mut c_void> = states.values().map(|state| state.hwnd.0).collect();
    let preceding = actual
        .first()
        .copied()
        .and_then(|top_own| foreign_preceding(&own, top_own));
    // SAFETY: `GetForegroundWindow` has no pointer preconditions.
    let foreground = {
        let hwnd = unsafe { GetForegroundWindow() };
        (!hwnd.0.is_null()).then_some(hwnd)
    };
    let anchor = band_anchor(&own, preceding, foreground);
    for (hwnd, insert_after) in restack_moves(anchor, &desired) {
        // SAFETY: `hwnd` is a live, visible, non-iconic own window;
        // `insert_after` is a live foreign window, an own window or
        // `HWND_TOP`. The call never moves, resizes, activates or makes the
        // window topmost.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(insert_after.unwrap_or(HWND_TOP)),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }
}

/// Sets the window text and updates the stored title.
pub(super) fn set_title(raw: *mut Window, title: &str) {
    // SAFETY: `raw` is a live Window allocation.
    let hwnd = unsafe {
        (*raw).title = title.to_owned();
        (*raw).hwnd
    };
    system::set_window_title(hwnd, title);
}

/// Loads and applies (or clears) the window icon from an ICO file.
pub(super) fn set_icon(raw: *mut Window, icon: Option<&Path>) {
    let (big, small) = icon.map(system::load_window_icons).unwrap_or((None, None));
    let big_lparam = big.as_ref().map_or(0, |icon| icon.0 as isize);
    let small_lparam = small.as_ref().map_or(0, |icon| icon.0 as isize);
    // SAFETY: `raw` is a live Window allocation and these fields are only
    // touched on this thread.
    let (old_big, old_small, hwnd) = unsafe {
        let old_big = std::mem::replace(&mut (*raw).icon_big, big);
        let old_small = std::mem::replace(&mut (*raw).icon_small, small);
        (old_big, old_small, (*raw).hwnd)
    };
    if !hwnd.0.is_null() {
        // SAFETY: `hwnd` is live and the icon handles stay owned by `Window`
        // until replaced or destroyed.
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(usize::try_from(ICON_BIG).unwrap_or(0))),
                Some(LPARAM(big_lparam)),
            );
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(usize::try_from(ICON_SMALL).unwrap_or(0))),
                Some(LPARAM(small_lparam)),
            );
        }
    }
    if let Some(old) = old_big {
        system::destroy_icon(old);
    }
    if let Some(old) = old_small {
        system::destroy_icon(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_hwnd(tag: usize) -> HWND {
        HWND(std::ptr::without_provenance_mut(tag))
    }

    fn state_for(entries: &[(SurfaceId, HWND, bool, bool)]) -> HashMap<SurfaceId, OwnWindowState> {
        entries
            .iter()
            .map(|&(id, hwnd, visible, iconic)| {
                (
                    id,
                    OwnWindowState {
                        hwnd,
                        visible,
                        iconic,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn restack_moves_reorder_inside_the_band_below_a_foreign_anchor() {
        let foreign = test_hwnd(90);
        let first = test_hwnd(1);
        let second = test_hwnd(2);
        let own: HashSet<*mut c_void> = [first.0, second.0].into_iter().collect();
        // Actual z-order: [foreign, second, first]; desired: [first, second].
        assert_eq!(band_anchor(&own, Some(foreign), Some(first)), Some(foreign));
        let moves = restack_moves(Some(foreign), &[first, second]);
        assert_eq!(moves, vec![(first, Some(foreign)), (second, Some(first))]);
    }

    #[test]
    fn band_anchor_keeps_our_group_on_top_when_own_window_is_foreground() {
        let first = test_hwnd(1);
        let second = test_hwnd(2);
        let own: HashSet<*mut c_void> = [first.0, second.0].into_iter().collect();
        assert_eq!(band_anchor(&own, None, Some(first)), None);
        assert_eq!(band_anchor(&own, Some(first), Some(first)), None);
        assert_eq!(band_anchor(&own, None, None), None);
    }

    #[test]
    fn band_anchor_places_group_below_active_foreign_foreground() {
        let first = test_hwnd(1);
        let foreign = test_hwnd(90);
        let own: HashSet<*mut c_void> = [first.0].into_iter().collect();
        assert_eq!(band_anchor(&own, None, Some(foreign)), Some(foreign));
        let moves = restack_moves(Some(foreign), &[first]);
        assert_eq!(moves, vec![(first, Some(foreign))]);
    }

    #[test]
    fn already_ordered_and_empty_placements_skip_moves() {
        let first = test_hwnd(1);
        let second = test_hwnd(2);
        assert!(!needs_restack(&[first, second], &[first, second]));
        assert!(needs_restack(&[first, second], &[second, first]));
        assert!(!needs_restack(&[], &[second, first]));
        assert!(needs_restack(&[first], &[]));
    }

    #[test]
    fn desired_order_excludes_hidden_and_iconic_windows() {
        let visible_a = test_hwnd(1);
        let hidden = test_hwnd(2);
        let iconic = test_hwnd(3);
        let visible_b = test_hwnd(4);
        let states = state_for(&[
            (10, visible_a, true, false),
            (20, hidden, false, false),
            (30, iconic, true, true),
            (40, visible_b, true, false),
            (50, test_hwnd(5), false, true),
        ]);
        assert_eq!(
            desired_own_order([10, 20, 30, 40, 50], &states),
            vec![visible_a, visible_b]
        );
        assert_eq!(
            active_own_hwnds(&states),
            HashSet::from([visible_a.0, visible_b.0])
        );
        assert_eq!(
            states
                .values()
                .map(|state| state.hwnd.0)
                .collect::<HashSet<_>>(),
            HashSet::from([visible_a.0, hidden.0, iconic.0, visible_b.0, test_hwnd(5).0])
        );
    }

    #[test]
    fn clamp_offset_keeps_windows_inside_the_work_area() {
        let work = Rect::new(0, 0, 1920, 1032);
        // Already inside: no offset.
        assert_eq!(clamp_offset(Rect::new(100, 50, 603, 505), work), (0, 0));
        // Below the taskbar and past the right edge: shifted up/left.
        assert_eq!(
            clamp_offset(Rect::new(1500, 900, 600, 400), work),
            (-180, -268)
        );
        // Off the top-left: shifted right/down.
        assert_eq!(clamp_offset(Rect::new(-40, -30, 200, 100), work), (40, 30));
        // Oversized windows align their top-left corner with the work area.
        assert_eq!(
            clamp_offset(Rect::new(100, 80, 2200, 1200), work),
            (-100, -80)
        );
    }

    #[test]
    fn clamp_offset_honors_a_non_zero_work_origin() {
        let work = Rect::new(60, 40, 800, 600);
        assert_eq!(clamp_offset(Rect::new(0, 0, 200, 100), work), (60, 40));
        assert_eq!(
            clamp_offset(Rect::new(900, 700, 200, 100), work),
            (-240, -160)
        );
    }

    #[test]
    fn zoom_windows_anchor_to_the_current_monitor_work_area() {
        let display = Size { w: 1920, h: 1080 };
        assert!(is_zoom_like(Rect::new(0, 30, 1920, 960), display));
        assert!(!is_zoom_like(Rect::new(72, 164, 743, 605), display));
        assert!(!is_zoom_like(
            Rect::new(0, 0, 1920, 960),
            Size { w: 0, h: 0 }
        ));
        // Zooming a window that sits on the second monitor places it at that
        // monitor's work-area origin instead of offsetting it across monitors.
        let desired = Rect::new(0, 30, 1920, 960);
        let secondary = Rect::new(-1920, 0, 1920, 1040);
        assert_eq!(zoom_anchor_offset(desired, secondary), (-1920, -30));
        assert_eq!(
            translated(desired, (-1920, -30)),
            Rect::new(-1920, 0, 1920, 960)
        );
        // Restoring without a saved offset keeps the window inside the work area.
        let small = Rect::new(72, 164, 743, 605);
        let offset = clamp_offset_to_work(small, secondary, (-2600, -2000));
        assert_eq!(translated(small, offset), Rect::new(-1920, 0, 743, 605));
        let primary = Rect::new(0, 0, 1920, 1040);
        let offset = clamp_offset_to_work(small, primary, (1900, 950));
        assert_eq!(translated(small, offset), Rect::new(1177, 435, 743, 605));
    }
}
