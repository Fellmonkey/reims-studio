//! Surface window state, message handling and GDI painting.
//!
//! Each surface window owns a top-down 32bpp DIBSection. `Present` writes
//! `BlitOp` rows into its memory and invalidates only the touched client
//! rectangles; `WM_PAINT` copies the DIB to the window DC (scaled when the
//! host window client size differs from the framebuffer rectangle).
#![expect(
    unsafe_code,
    reason = "Win32 window procedures, GDI painting and message queries are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use reims_stream::layout::SurfacePlacement;
use reims_stream::types::{Rect, SurfaceId};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BLACKNESS, BeginPaint, BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, HALFTONE, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT,
    PatBlt, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, DefWindowProcW, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, HCURSOR, HICON,
    HTCLIENT, SIZE_MINIMIZED, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor, SetWindowLongPtrW,
    SetWindowPos, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

use super::super::mapping;
use super::super::{PresentEvent, PresentedRect};
use super::drop::SurfaceDrop;
use super::input;
use super::input::WM_MOUSELEAVE;
use super::system;

/// A top-down 32bpp BGRX DIBSection selected into a memory DC.
pub(super) struct Dib {
    hbmp: HBITMAP,
    hdc: HDC,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
    stride: u32,
    len: usize,
}

impl Dib {
    pub(super) fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let width_i = i32::try_from(width).ok()?;
        let height_i = i32::try_from(height).ok()?;
        let stride = width.checked_mul(4)?;
        let len = usize::try_from(stride)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?;
        let info = system::bitmap_info(width_i, height_i);
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: `info` is a valid top-down 32bpp BITMAPINFO and `bits`
        // receives the mapped pixel pointer on success.
        let hbmp =
            unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
        if bits.is_null() {
            delete_bitmap(hbmp);
            return None;
        }
        // SAFETY: creates an unowned memory DC compatible with the screen.
        let hdc = unsafe { CreateCompatibleDC(None) };
        if hdc.0.is_null() {
            delete_bitmap(hbmp);
            return None;
        }
        // SAFETY: both handles are valid and `hbmp` is not selected elsewhere.
        let old_bitmap = unsafe { SelectObject(hdc, HGDIOBJ(hbmp.0)) };
        if old_bitmap.0.is_null() {
            // SAFETY: `hdc` is the memory DC just created; it has no bitmap.
            let _ = unsafe { DeleteDC(hdc) };
            delete_bitmap(hbmp);
            return None;
        }
        Some(Self {
            hbmp,
            hdc,
            old_bitmap,
            bits: bits.cast::<u8>(),
            width,
            height,
            stride,
            len,
        })
    }

    pub(super) fn width(&self) -> u32 {
        self.width
    }

    pub(super) fn height(&self) -> u32 {
        self.height
    }

    pub(super) fn stride(&self) -> u32 {
        self.stride
    }

    /// Read-only view of the DIB pixel memory.
    pub(super) fn bytes(&self) -> &[u8] {
        // SAFETY: `bits` points to `len` readable bytes allocated by GDI and
        // owned by this DIB for its lifetime.
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
    }

    /// Mutable view of the DIB pixel memory; the exclusive borrow prevents
    /// aliasing.
    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `bits` points to `len` writable bytes allocated by GDI and
        // owned by this DIB; the mutable borrow guarantees uniqueness.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: restores the original bitmap, then deletes the bitmap and
        // memory DC created together in `Dib::new`.
        unsafe {
            let _ = SelectObject(self.hdc, self.old_bitmap);
            let _ = DeleteObject(HGDIOBJ(self.hbmp.0));
            let _ = DeleteDC(self.hdc);
        }
    }
}

fn delete_bitmap(bitmap: HBITMAP) {
    // SAFETY: the bitmap was created by this module and is not selected.
    let _ = unsafe { DeleteObject(HGDIOBJ(bitmap.0)) };
}

/// State owned by one host surface window.
pub(super) struct Window {
    pub(super) surface: SurfaceId,
    pub(super) hwnd: HWND,
    pub(super) style: WINDOW_STYLE,
    pub(super) ex_style: WINDOW_EX_STYLE,
    pub(super) focusable: bool,
    pub(super) placement: Option<SurfacePlacement>,
    pub(super) applied_logical_rect: Option<Rect>,
    pub(super) applied_logical_size: (u32, u32),
    pub(super) applied_logical_origin: (i32, i32),
    pub(super) client_phys: (u32, u32),
    pub(super) presented: Rect,
    pub(super) title: String,
    pub(super) bundle: String,
    pub(super) app: String,
    pub(super) icon_big: Option<HICON>,
    pub(super) icon_small: Option<HICON>,
    pub(super) dib: Option<Dib>,
    pub(super) suppress_user_events: bool,
    pub(super) pointer_tracked: bool,
    pub(super) wheel_dy: i32,
    pub(super) wheel_dx: i32,
    pub(super) cursor: HCURSOR,
    pub(super) host_scale: f32,
    pub(super) events: Sender<PresentEvent>,
    pub(super) drop: Option<Arc<SurfaceDrop>>,
    pub(super) drop_registered: bool,
    pub(super) visible: bool,
}

impl Window {
    pub(super) fn emit(&self, event: PresentEvent) {
        let _ = self.events.send(event);
    }

    /// Ensures the DIB matches `width x height`, replacing it when the size
    /// changed. Returns whether a buffer exists afterwards.
    pub(super) fn ensure_dib(&mut self, width: u32, height: u32) -> bool {
        if self
            .dib
            .as_ref()
            .is_some_and(|dib| dib.width() == width && dib.height() == height)
        {
            return true;
        }
        self.dib = Dib::new(width, height);
        self.dib.is_some()
    }

    /// Current presented geometry for drag coordinate normalization.
    pub(super) fn drop_presented(&self) -> PresentedRect {
        let (w, h) = self.client_phys;
        PresentedRect {
            image_rect: Rect::new(
                0,
                0,
                i32::try_from(w).unwrap_or(i32::MAX),
                i32::try_from(h).unwrap_or(i32::MAX),
            ),
            presented: self.presented,
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(icon) = self.icon_big.take() {
            system::destroy_icon(icon);
        }
        if let Some(icon) = self.icon_small.take() {
            system::destroy_icon(icon);
        }
    }
}

unsafe fn paint(win: &mut Window, hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: `hwnd` is the live window currently receiving WM_PAINT and
    // `paint` is a valid PAINTSTRUCT output.
    let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
    if hdc.0.is_null() {
        return;
    }
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is live and `rect` is a valid RECT output.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width > 0 && height > 0 {
            if let Some(dib) = win.dib.as_ref() {
                // SAFETY: `hdc` is the paint DC; the DIB memory DC holds a
                // selected bitmap of the dimensions read from `dib`.
                unsafe {
                    let _ = SetStretchBltMode(hdc, HALFTONE);
                    let _ = SetBrushOrgEx(hdc, 0, 0, None);
                    let dib_w = i32::try_from(dib.width()).unwrap_or(i32::MAX);
                    let dib_h = i32::try_from(dib.height()).unwrap_or(i32::MAX);
                    if dib_w == width && dib_h == height {
                        let _ = BitBlt(hdc, 0, 0, width, height, Some(dib.hdc), 0, 0, SRCCOPY);
                    } else {
                        let _ = StretchBlt(
                            hdc,
                            0,
                            0,
                            width,
                            height,
                            Some(dib.hdc),
                            0,
                            0,
                            dib_w,
                            dib_h,
                            SRCCOPY,
                        );
                    }
                }
            } else {
                // SAFETY: `hdc` is valid and BLACKNESS needs no GDI object.
                let _ = unsafe { PatBlt(hdc, 0, 0, width, height, BLACKNESS) };
            }
        }
    }
    // SAFETY: closes the paint session opened by BeginPaint above.
    let _ = unsafe { EndPaint(hwnd, &paint) };
}

fn handle_size(win: &mut Window, wparam: WPARAM, lparam: LPARAM) {
    let kind = mapping::low_word(wparam.0);
    let packed = usize::try_from(lparam.0).unwrap_or(0);
    let width = mapping::low_word(packed);
    let height = mapping::low_word(packed >> 16);
    if kind == SIZE_MINIMIZED || width == 0 || height == 0 {
        return;
    }
    win.client_phys = (width, height);
    let presented = win.drop_presented();
    if let Some(drop) = win.drop.as_ref() {
        drop.update_presented(presented);
    }
    if win.suppress_user_events {
        return;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let Ok(width_i) = i32::try_from(width) else {
        return;
    };
    let Ok(height_i) = i32::try_from(height) else {
        return;
    };
    let logical_w = u32::try_from(mapping::physical_to_logical(width_i, scale)).unwrap_or(0);
    let logical_h = u32::try_from(mapping::physical_to_logical(height_i, scale)).unwrap_or(0);
    if logical_w == 0 || logical_h == 0 || (logical_w, logical_h) == win.applied_logical_size {
        return;
    }
    win.applied_logical_size = (logical_w, logical_h);
    win.emit(PresentEvent::ResizedByUser {
        surface: win.surface,
        w: logical_w,
        h: logical_h,
        scale,
    });
}

fn handle_move(win: &mut Window, hwnd: HWND) {
    if win.suppress_user_events {
        return;
    }
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: `hwnd` is live and `origin` is a valid POINT.
    if !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
        return;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let logical_x = mapping::physical_to_logical(origin.x, scale);
    let logical_y = mapping::physical_to_logical(origin.y, scale);
    if (logical_x, logical_y) == win.applied_logical_origin {
        return;
    }
    win.applied_logical_origin = (logical_x, logical_y);
    win.emit(PresentEvent::MovedByUser {
        surface: win.surface,
        x: logical_x,
        y: logical_y,
    });
}

fn handle_dpi_changed(win: &mut Window, hwnd: HWND, lparam: LPARAM) {
    if lparam.0 == 0 {
        return;
    }
    // SAFETY: OLE/Win32 passes a valid suggested RECT pointer in lParam.
    let suggested = unsafe { *(lparam.0 as *const RECT) };
    win.suppress_user_events = true;
    // SAFETY: `hwnd` is a live window and the suggested rectangle comes from
    // the system; no z-order or activation change is requested.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            suggested.left,
            suggested.top,
            suggested.right - suggested.left,
            suggested.bottom - suggested.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    win.suppress_user_events = false;
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is live and `rect` is a valid output RECT.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        let width = u32::try_from(rect.right - rect.left).unwrap_or(0);
        let height = u32::try_from(rect.bottom - rect.top).unwrap_or(0);
        if width > 0 && height > 0 {
            win.client_phys = (width, height);
        }
    }
}

/// Handles one message for a live surface window.
unsafe fn handle_message(
    raw: *mut Window,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        // SAFETY: clears the user-data slot before the window is freed.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        // SAFETY: forwards the message to the default window procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `raw` points to the Window owned by the host until after
    // DestroyWindow returns; the window procedure only runs on that thread
    // while the Window is alive.
    let win = unsafe { &mut *raw };
    match msg {
        WM_PAINT => {
            // SAFETY: `raw` is valid for the duration of this call.
            unsafe { paint(win, hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            handle_size(win, wparam, lparam);
            LRESULT(0)
        }
        WM_MOVE => {
            handle_move(win, hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            win.emit(PresentEvent::ClosedByUser(win.surface));
            LRESULT(0)
        }
        WM_SETFOCUS => {
            win.emit(PresentEvent::Input(super::super::HostInputEvent::Focus {
                surface: win.surface,
            }));
            win.emit(PresentEvent::SurfaceFocused(win.surface));
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            win.emit(PresentEvent::Input(super::super::HostInputEvent::Blur {
                surface: win.surface,
            }));
            win.emit(PresentEvent::SurfaceBlurred(win.surface));
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let packed = usize::try_from(lparam.0).unwrap_or(0);
            if mapping::low_word(packed) == HTCLIENT {
                let cursor = if win.cursor.0.is_null() {
                    None
                } else {
                    Some(win.cursor)
                };
                // SAFETY: sets the cursor for this window's current client
                // area; a null cursor is not passed.
                let _ = unsafe { SetCursor(cursor) };
                return LRESULT(1);
            }
            // SAFETY: forwards non-client cursor handling to the default
            // window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN
        | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            if input::handle_mouse(win, hwnd, msg, wparam, lparam) {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            if let Some(result) = input::handle_key(win, msg, wparam, lparam) {
                result
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_CHAR | WM_SYSCHAR => LRESULT(0),
        WM_DPICHANGED => {
            handle_dpi_changed(win, hwnd, lparam);
            LRESULT(0)
        }
        _ => {
            // SAFETY: forwards the message to the default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// The shared window procedure for all surface windows.
///
/// # Safety
///
/// Win32 invokes this only on the Surface Host Thread for windows created
/// with a valid `Window` pointer in `lpCreateParams`.
pub(super) unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: Windows passes a valid CREATESTRUCTW pointer in lParam for
        // WM_NCCREATE; `lpCreateParams` is the Window pointer supplied to
        // CreateWindowExW.
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        // SAFETY: stores the Window pointer in the window's user-data slot
        // for later messages.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        // SAFETY: forwards WM_NCCREATE to the default window procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: reads the user-data slot set at WM_NCCREATE; it is null only
    // for windows not created by this backend.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Window;
    if raw.is_null() {
        // SAFETY: forwards the message to the default procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: the pointer was stored at creation and remains alive until
    // after DestroyWindow returns.
    unsafe { handle_message(raw, hwnd, msg, wparam, lparam) }
}
