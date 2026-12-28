//! Surface host thread state: command dispatch, frame presentation, cursor
//! ownership and drag-out launching.
#![expect(
    unsafe_code,
    reason = "the Surface Host Thread message pump and Win32 calls to apply frames and focus windows are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;

use reims_stream::blit::{BlitOp, FrameSet, SurfaceBlits, blit_in_bounds, copy_blit};
use reims_stream::layout::{HostGeometry, WindowRole};
use reims_stream::types::{Rect, Size, SurfaceId};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, HCURSOR, MSG, SWP_NOACTIVATE, SetForegroundWindow,
    TranslateMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDPREV, GetWindow, HWND_TOP, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

use super::super::drop_target::DragSink;
use super::super::mapping;
use super::super::{
    CursorCommand, DragOutEffect, DragOutRequest, DragOutStatus, PresentCommand, PresentEvent,
    PresentFault, PresentPlan,
};
use super::CommandQueue;
use super::drop::DropCoordinator;
use super::surface;
use super::system;
use super::window::Window;

/// Copies `ops` from the frames into a destination buffer and returns the
/// dirty destination rectangles. Ops whose source or geometry is out of bounds
/// are skipped without touching the destination.
pub(super) fn apply_ops_to_buffer(
    dest: &mut [u8],
    dest_stride: u32,
    ops: &[BlitOp],
    frames: &FrameSet,
) -> Vec<Rect> {
    let mut dirty = Vec::new();
    for op in ops {
        let Some(shared) = frames.source(op.source) else {
            continue;
        };
        let source = reims_core::sync::lock_unpoisoned(shared);
        let source_pixels = source.pixels();
        if op.dst_stride != dest_stride {
            continue;
        }
        if !blit_in_bounds(op, source_pixels.len(), dest.len()) {
            continue;
        }
        copy_blit(op, source_pixels, dest);
        if let (Ok(x), Ok(y)) = (i32::try_from(op.dst_x), i32::try_from(op.dst_y)) {
            let rect = Rect::new(x, y, op.src.w, op.src.h);
            if !rect.is_empty() {
                dirty.push(rect);
            }
        }
    }
    dirty
}

thread_local! {
    /// Address of the live [`HostState`] on the Surface Host Thread, used by
    /// the window pump timer to apply frames while a native Windows move/size
    /// loop is dispatching nested messages.
    static PUMP_HOST: Cell<*mut HostState> = const { Cell::new(std::ptr::null_mut()) };
    static PUMP_QUEUE: Cell<*const CommandQueue> = const { Cell::new(std::ptr::null()) };
}

/// Installs the thread-local host/queue pointers used by the move/size pump.
pub(super) fn install_pump(host: *mut HostState, queue: &CommandQueue) {
    PUMP_HOST.with(|cell| cell.set(host));
    PUMP_QUEUE.with(|cell| cell.set(queue as *const CommandQueue));
}

pub(super) fn clear_pump() {
    PUMP_HOST.with(|cell| cell.set(std::ptr::null_mut()));
    PUMP_QUEUE.with(|cell| cell.set(std::ptr::null()));
}

/// Drains queued `PresentCommand`s while a native modal move/size loop owns
/// the message pump, so live frames keep flowing without stretching.
pub(super) fn pump_host_commands() {
    let host = PUMP_HOST.with(Cell::get);
    let queue = PUMP_QUEUE.with(Cell::get);
    if host.is_null() || queue.is_null() {
        return;
    }
    // SAFETY: both pointers belong to the current Surface Host Thread and are
    // installed for the lifetime of the pump loop; the outer loop does not
    // hold a `&mut HostState` across message dispatch, so no other borrow is
    // active during this nested timer callback.
    unsafe {
        let _ = (*host).process_queue(&*queue);
    }
}

/// State living on the Surface Host Thread.
pub(super) struct HostState {
    pub(super) host_scale: f32,
    pub(super) work_area: Rect,
    pub(super) display: Size,
    pub(super) windows: HashMap<SurfaceId, *mut Window>,
    pub(super) coordinator: Arc<DropCoordinator>,
    pub(super) sink: DragSink,
    pub(super) events: Sender<PresentEvent>,
    pub(super) exe: PathBuf,
    cursor_command: CursorCommand,
    pub(super) cursor: HCURSOR,
    owns_cursor: bool,
    arrow: HCURSOR,
    /// Last desired front-to-back own order enforced by restacking; changes
    /// only when the guest stack or the set of active surfaces changes.
    pub(super) last_desired_order: Vec<SurfaceId>,
    pub(super) drop_enabled: HashMap<SurfaceId, bool>,
    last_focus_hint: Option<SurfaceId>,
}

impl HostState {
    pub(super) fn new(host: HostGeometry, drag: DragSink, events: Sender<PresentEvent>) -> Self {
        let arrow = system::arrow_cursor();
        Self {
            host_scale: mapping::sanitize_scale(host.host_scale),
            work_area: host.work_area,
            display: Size::default(),
            windows: HashMap::new(),
            coordinator: Arc::new(DropCoordinator::new()),
            sink: drag,
            events,
            exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("reims-studio")),
            cursor_command: CursorCommand::Reset,
            cursor: arrow,
            owns_cursor: false,
            arrow,
            last_desired_order: Vec::new(),
            drop_enabled: HashMap::new(),
            last_focus_hint: None,
        }
    }

    /// Message pump loop: processes queued commands and dispatches Win32
    /// messages until `Shutdown`, channel close or `WM_QUIT`. Runs on a raw
    /// pointer so nested modal loops can pump commands through the timer
    /// callback without overlapping `&mut HostState` borrows.
    pub(super) unsafe fn run_at(ptr: *mut HostState, queue: &CommandQueue) {
        loop {
            // SAFETY: `ptr` is a live exclusive allocation owned by this
            // thread; the temporary borrow ends before any message dispatch.
            let alive = unsafe { (*ptr).process_queue(queue) };
            if !alive {
                break;
            }
            let mut message = MSG::default();
            // SAFETY: `message` is a valid MSG output; null hwnd receives
            // both window and thread messages for this thread.
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 == 0 || result.0 == -1 {
                break;
            }
            if message.hwnd.0.is_null() {
                // Thread message, including our command wake-up; the queue
                // is drained at the top of the loop.
                continue;
            }
            // SAFETY: `message` is a valid MSG filled by GetMessageW; both
            // calls require the message pump on this thread.
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        // SAFETY: the loop ended and no nested callback can still run.
        unsafe {
            (*ptr).shutdown();
        }
    }

    fn process_queue(&mut self, queue: &CommandQueue) -> bool {
        loop {
            let next = {
                let mut pending = reims_core::sync::lock_unpoisoned(&queue.queue);
                pending.pop_front()
            };
            let Some(command) = next else {
                if queue.closed.load(Ordering::Relaxed) {
                    return false;
                }
                return true;
            };
            if !self.handle_command(command) {
                return false;
            }
        }
    }

    fn handle_command(&mut self, command: PresentCommand) -> bool {
        match command {
            PresentCommand::Present { plan, frames } => self.apply_present(plan, frames),
            PresentCommand::SetCursor(command) => self.apply_cursor(command),
            PresentCommand::ShowSurface(surface) => {
                if let Some(&raw) = self.windows.get(&surface) {
                    surface::show_surface(raw);
                }
            }
            PresentCommand::HideSurface(surface) => {
                if let Some(&raw) = self.windows.get(&surface) {
                    surface::hide_surface(raw);
                }
            }
            PresentCommand::CloseSurface(surface) => {
                self.drop_enabled.remove(&surface);
                surface::destroy_surface(self, surface);
            }
            PresentCommand::FocusSurface(surface) => self.focus_surface(surface),
            PresentCommand::RaiseSurface { surface, above } => self.raise_surface(surface, above),
            PresentCommand::SetDropTarget { surface, enabled } => {
                self.drop_enabled.insert(surface, enabled);
                if let Some(&raw) = self.windows.get(&surface) {
                    // SAFETY: `raw` is a live Window owned by `self.windows`.
                    if let Some(drop) = unsafe { (*raw).drop.as_ref() } {
                        drop.set_enabled(enabled);
                    }
                }
            }
            PresentCommand::StartDragOut { request } => self.start_drag_out(request),
            PresentCommand::Reconfigure(host) => self.reconfigure(host),
            PresentCommand::SetDisplay(display) => {
                self.display = display;
                for &raw in self.windows.values() {
                    // SAFETY: `raw` is a live Window owned by `self.windows`.
                    if let Some(drop) = unsafe { (*raw).drop.as_ref() } {
                        drop.update_display(display);
                    }
                }
            }
            PresentCommand::SetTitle { surface, title } => {
                if let Some(&raw) = self.windows.get(&surface) {
                    surface::set_title(raw, &title);
                }
            }
            PresentCommand::SetIcon { surface, icon } => {
                if let Some(&raw) = self.windows.get(&surface) {
                    surface::set_icon(raw, icon.as_deref());
                }
            }
            PresentCommand::Shutdown => return false,
        }
        true
    }

    fn reconfigure(&mut self, host: HostGeometry) {
        self.host_scale = mapping::sanitize_scale(host.host_scale);
        self.work_area = host.work_area;
        for &raw in self.windows.values() {
            // SAFETY: `raw` is a live Window owned by `self.windows`.
            unsafe {
                (*raw).host_scale = self.host_scale;
            }
        }
    }

    fn apply_present(&mut self, plan: PresentPlan, frames: FrameSet) {
        let PresentPlan {
            placements,
            blits,
            cursor,
            focus_hint,
            ..
        } = plan;
        let mut created = Vec::new();
        for placement in &placements {
            if matches!(
                placement.role,
                WindowRole::Sheet { .. } | WindowRole::Popup { .. }
            ) {
                continue;
            }
            if let Some((_raw, is_new)) = surface::ensure_for_placement(self, placement)
                && is_new
            {
                created.push(placement.surface);
            }
        }
        for placement in &placements {
            if !matches!(
                placement.role,
                WindowRole::Sheet { .. } | WindowRole::Popup { .. }
            ) {
                continue;
            }
            if let Some((_raw, is_new)) = surface::ensure_for_placement(self, placement)
                && is_new
            {
                created.push(placement.surface);
            }
        }
        let mut repaint = Vec::new();
        let dims: HashMap<SurfaceId, (u32, u32)> = placements
            .iter()
            .map(|placement| {
                let width = u32::try_from(placement.fb_rect.w.max(0)).unwrap_or(0);
                let height = u32::try_from(placement.fb_rect.h.max(0)).unwrap_or(0);
                (placement.surface, (width, height))
            })
            .collect();
        for surface_blits in &blits {
            let Some(&target_dims) = dims.get(&surface_blits.surface) else {
                continue;
            };
            self.present_surface(surface_blits, &frames, &mut repaint, target_dims);
        }
        for surface in created {
            if let Some(&raw) = self.windows.get(&surface) {
                surface::show_surface(raw);
            }
        }
        surface::restack_if_needed(self, &placements);
        for hwnd in repaint {
            // SAFETY: `hwnd` belonged to a live surface window when queued;
            // a paint request on a destroyed window is harmless.
            let _ = unsafe { UpdateWindow(hwnd) };
        }
        self.apply_cursor(cursor);
        if focus_hint != self.last_focus_hint {
            self.last_focus_hint = focus_hint;
            if let Some(surface) = focus_hint {
                self.focus_surface(surface);
            }
        }
    }

    fn present_surface(
        &self,
        surface_blits: &SurfaceBlits,
        frames: &FrameSet,
        repaint: &mut Vec<HWND>,
        target_dims: (u32, u32),
    ) {
        let Some(&raw) = self.windows.get(&surface_blits.surface) else {
            return;
        };
        // SAFETY: `raw` is a live Window owned by `self.windows` and is only
        // accessed on this thread.
        let win = unsafe { &mut *raw };
        let (target_w, target_h) = target_dims;
        if target_w == 0 || target_h == 0 || !win.ensure_dib(target_w, target_h) {
            return;
        }
        let (hwnd, client_w, client_h) = (win.hwnd, win.client_phys.0, win.client_phys.1);
        let Some(dib) = win.dib.as_mut() else {
            return;
        };
        let (dib_w, dib_h) = (dib.width(), dib.height());
        if surface_blits.clears {
            dib.bytes_mut().fill(0);
        }
        let stride = dib.stride();
        let dirty = apply_ops_to_buffer(dib.bytes_mut(), stride, &surface_blits.ops, frames);
        if surface_blits.clears {
            // SAFETY: `hwnd` is the live window of the surface; the whole
            // client area is invalidated without erasing background.
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            if !repaint.contains(&hwnd) {
                repaint.push(hwnd);
            }
        }
        for rect in dirty {
            if let Some(client_rect) =
                mapping::dib_rect_to_client(rect, dib_w, dib_h, client_w, client_h)
            {
                let native = RECT {
                    left: client_rect.x,
                    top: client_rect.y,
                    right: client_rect.right(),
                    bottom: client_rect.bottom(),
                };
                // SAFETY: `hwnd` is the live window and `native` is a valid
                // client rectangle; erasing is disabled because the DIB
                // already holds the new pixels.
                let _ = unsafe { InvalidateRect(Some(hwnd), Some(&native), false) };
                if !repaint.contains(&hwnd) {
                    repaint.push(hwnd);
                }
            }
        }
    }

    fn apply_cursor(&mut self, command: CursorCommand) {
        if command == self.cursor_command {
            return;
        }
        match command {
            CursorCommand::Reset => {
                let previous = if self.owns_cursor {
                    Some(self.cursor)
                } else {
                    None
                };
                self.cursor = self.arrow;
                self.owns_cursor = false;
                self.cursor_command = CursorCommand::Reset;
                self.update_cursor();
                if let Some(previous) = previous {
                    system::destroy_cursor(previous);
                }
            }
            CursorCommand::Set(image) => match system::create_cursor(&image) {
                Some(cursor) => {
                    let previous = if self.owns_cursor {
                        Some(self.cursor)
                    } else {
                        None
                    };
                    self.cursor = cursor;
                    self.owns_cursor = true;
                    self.cursor_command = CursorCommand::Set(image);
                    self.update_cursor();
                    if let Some(previous) = previous {
                        system::destroy_cursor(previous);
                    }
                }
                None => {
                    let _ = self
                        .events
                        .send(PresentEvent::Fault(PresentFault::CursorFailed));
                }
            },
        }
    }

    fn update_cursor(&self) {
        let interactive = self.windows.values().any(|&raw| {
            // SAFETY: `raw` is a live Window owned by `self.windows`.
            unsafe {
                let win = &*raw;
                win.sizing_edge.is_some() || win.in_move
            }
        });
        for &raw in self.windows.values() {
            // SAFETY: `raw` is a live Window owned by `self.windows`.
            unsafe {
                (*raw).cursor = self.cursor;
            }
        }
        if should_set_system_cursor(interactive, self.cursor.0.is_null()) {
            // SAFETY: sets the current cursor to a handle owned by this
            // backend until Reset or shutdown.
            let _ =
                unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(self.cursor)) };
        }
    }

    fn focus_surface(&self, surface: SurfaceId) {
        let Some(&raw) = self.windows.get(&surface) else {
            return;
        };
        // SAFETY: `raw` is a live Window owned by `self.windows`.
        let (hwnd, focusable, visible) = unsafe {
            let win = &*raw;
            (win.hwnd, win.focusable, win.visible)
        };
        if hwnd.0.is_null() || !focusable || !visible {
            return;
        }
        // SAFETY: `hwnd` is a live focusable window on this thread; Win32
        // may deny the foreground request, which is harmless.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetActiveWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
    }

    fn raise_surface(&self, surface: SurfaceId, above: Option<SurfaceId>) {
        let Some(&raw) = self.windows.get(&surface) else {
            return;
        };
        // SAFETY: `raw` is a live Window owned by `self.windows`.
        let hwnd = unsafe { (*raw).hwnd };
        if hwnd.0.is_null() {
            return;
        }
        let insert_after = match above.and_then(|other| self.windows.get(&other).copied()) {
            Some(other_raw) if other_raw != raw => {
                // SAFETY: `other_raw` is a live Window owned by `self.windows`.
                let other_hwnd = unsafe { (*other_raw).hwnd };
                // SAFETY: queries the window directly above `other_hwnd` in
                // the z-order; failure falls back to the top.
                match unsafe { GetWindow(other_hwnd, GW_HWNDPREV) } {
                    Ok(previous) if !previous.0.is_null() => previous,
                    _ => HWND_TOP,
                }
            }
            _ => HWND_TOP,
        };
        // SAFETY: places the live window directly below `insert_after`, i.e.
        // directly above `above`, without moving, resizing or activating it.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }

    fn start_drag_out(&mut self, request: DragOutRequest) {
        if self
            .coordinator
            .drag_out_running
            .swap(true, Ordering::SeqCst)
        {
            let _ = self.events.send(PresentEvent::DragOutFinished {
                request_id: request.request_id,
                outcome: DragOutStatus::Cancelled,
            });
            return;
        }
        for &raw in self.windows.values() {
            // SAFETY: `raw` is a live Window owned by `self.windows`.
            if let Some(drop) = unsafe { (*raw).drop.as_ref() } {
                drop.synthetic_leave();
            }
        }
        let events = self.events.clone();
        let coordinator = Arc::clone(&self.coordinator);
        let request_id = request.request_id;
        let DragOutRequest {
            files,
            allowed_effect: DragOutEffect::Copy,
            ..
        } = request;
        let worker_coordinator = Arc::clone(&self.coordinator);
        let spawned = std::thread::Builder::new()
            .name(String::from("reims-platform-drag-out"))
            .spawn(move || {
                struct RunningGuard(Arc<DropCoordinator>);
                impl Drop for RunningGuard {
                    fn drop(&mut self) {
                        self.0.drag_out_running.store(false, Ordering::SeqCst);
                    }
                }
                let guard = RunningGuard(coordinator);
                let outcome = crate::drag_out::drag_files(&files);
                let status = DragOutStatus::from(outcome);
                drop(guard);
                let _ = events.send(PresentEvent::DragOutFinished {
                    request_id,
                    outcome: status,
                });
            });
        if spawned.is_err() {
            worker_coordinator
                .drag_out_running
                .store(false, Ordering::SeqCst);
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::DragFailed));
            let _ = self.events.send(PresentEvent::DragOutFinished {
                request_id,
                outcome: DragOutStatus::Cancelled,
            });
        }
    }

    fn shutdown(&mut self) {
        surface::destroy_all(self);
        if self.owns_cursor {
            system::destroy_cursor(self.cursor);
            self.owns_cursor = false;
        }
    }
}

/// Guest cursor updates must not override the resize/move cursor while a host
/// interaction owns the pointer.
fn should_set_system_cursor(interaction_active: bool, cursor_is_null: bool) -> bool {
    !interaction_active && !cursor_is_null
}

#[cfg(test)]
mod tests {
    use super::should_set_system_cursor;

    #[test]
    fn guest_cursor_updates_do_not_override_active_host_interaction() {
        assert!(should_set_system_cursor(false, false));
        assert!(!should_set_system_cursor(true, false));
        assert!(!should_set_system_cursor(false, true));
    }
}
