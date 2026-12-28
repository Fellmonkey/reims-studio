//! Thin Win32/OLE helpers shared by the present Win32 backend: DPI, window
//! class registration, DIB headers, window identity, icons and cursors.
#![expect(
    unsafe_code,
    reason = "Win32/OLE calls for DPI, GDI objects, shell identity and cursors are unsafe by their APIs; every call carries a SAFETY comment"
)]

use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;

use reims_stream::layout::WindowRole;
use reims_stream::rfb::CursorImage;
use reims_stream::types::Rect;
use windows::Win32::Foundation::POINT;
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, FreeLibrary, GetLastError, HINSTANCE, HWND, RECT, TRUE,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, CreateRoundRectRgn,
    DIB_RGB_COLORS, DeleteObject, GetMonitorInfoW, HBITMAP, HBRUSH, HGDIOBJ,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, RGBQUAD, ScreenToClient,
    SetWindowRgn,
};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    SetProcessDpiAwarenessContext, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateIconIndirect, DestroyIcon, GetSystemMetrics, HCURSOR, HICON,
    ICONINFO, IDC_ARROW, IMAGE_ICON, IsZoomed, LR_LOADFROMFILE, LoadCursorW, LoadImageW,
    RegisterClassExW, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SPI_GETDRAGFULLWINDOWS,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowTextW, SystemParametersInfoW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MINIMIZEBOX,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU,
};
use windows::core::{PCSTR, PCWSTR};

use super::super::cursor;
use super::super::mapping;
use super::window::wnd_proc;

/// Whether Windows' "Show window contents while dragging" setting is enabled.
/// When it is off the native modal move/size loops only draw an outline and
/// snap the window at the end, so App windows drive their own live capture
/// loop instead.
pub(super) fn drag_full_windows() -> bool {
    let mut enabled: i32 = 0;
    // SAFETY: `enabled` is a valid i32 output for SPI_GETDRAGFULLWINDOWS and
    // the call performs no UI action.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDRAGFULLWINDOWS,
            0,
            Some(std::ptr::from_mut(&mut enabled).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && enabled != 0
}

/// NUL-terminated UTF-16 encoding of `text`.
pub(super) fn to_wide(text: &str) -> Vec<u16> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    units
}

/// The module handle of the running executable.
pub(super) fn module_instance() -> HINSTANCE {
    // SAFETY: a null module name asks for the current executable's module;
    // the call has no pointer preconditions and failure yields a null handle.
    let module = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    HINSTANCE(module.0)
}

/// Opts the process into Per-Monitor V2 DPI awareness once; falls back to the
/// thread context when the process context is already fixed.
pub(super) fn enable_dpi_awareness() {
    // SAFETY: the call accepts a fixed process context constant and has no
    // pointer arguments; failure only means the context was already set.
    let process =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if process.is_err() {
        // SAFETY: setting the current thread's context is valid for any
        // thread and needs no pointer arguments.
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }
}

/// Sets the process-wide AppUserModelID used by taskbar grouping defaults.
pub(super) fn set_process_app_user_model_id() {
    let id = to_wide("ReimsStudio");
    // SAFETY: `id` is a NUL-terminated UTF-16 string alive for the call.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) };
}

/// Initializes OLE on the calling thread as a single-threaded apartment.
pub(super) fn initialize_ole() -> Result<(), String> {
    // SAFETY: passing null reserved pointer requests the default OLE STA.
    unsafe { OleInitialize(None) }.map_err(|error| format!("OLE initialization failed: {error}"))
}

/// Registers the shared surface window class on the calling thread's module.
pub(super) fn register_window_class() -> Result<(), String> {
    let class_name = to_wide("ReimsStreamSurface");
    let class = WNDCLASSEXW {
        cbSize: u32::try_from(size_of::<WNDCLASSEXW>()).unwrap_or(0),
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: module_instance(),
        hIcon: HICON(std::ptr::null_mut()),
        hCursor: HCURSOR(std::ptr::null_mut()),
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        hIconSm: HICON(std::ptr::null_mut()),
    };
    // SAFETY: `class` is a fully initialized WNDCLASSEXW whose class name
    // outlives the call; the class is copied into the module's class table.
    let atom = unsafe { RegisterClassExW(&class) };
    if atom != 0 {
        return Ok(());
    }
    // SAFETY: reads the thread's last error without pointer preconditions.
    let error = unsafe { GetLastError() };
    if error == ERROR_CLASS_ALREADY_EXISTS {
        Ok(())
    } else {
        Err(format!("window class registration failed: {error:?}"))
    }
}

/// Window styles for a placement role: borderless top-level windows for
/// apps, owned borderless popups for sheets and popups, a non-activating tool
/// window for the menu bar, and the classic framed window for the Mac-mode
/// desktop.
pub(super) fn window_styles(
    role: &WindowRole,
    show_in_taskbar: bool,
    focusable: bool,
) -> (WINDOW_STYLE, WINDOW_EX_STYLE, bool) {
    let mut ex = WINDOW_EX_STYLE(0);
    if show_in_taskbar {
        ex |= WS_EX_APPWINDOW;
    } else {
        ex |= WS_EX_TOOLWINDOW;
    }
    if !focusable {
        ex |= WS_EX_NOACTIVATE;
    }
    match role {
        WindowRole::App => {
            // Borderless top-level window: the guest draws its own titlebar,
            // so no caption or resizing frame is added. `WS_MINIMIZEBOX` and
            // `WS_SYSMENU` keep taskbar minimize/restore and close working.
            (WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX, ex, false)
        }
        WindowRole::Sheet { .. } | WindowRole::Popup { .. } => {
            (WS_POPUP, ex | WS_EX_TOOLWINDOW, true)
        }
        WindowRole::MenuBar { .. } => (WS_POPUP, ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, false),
        WindowRole::Desktop | WindowRole::Dock | WindowRole::System => {
            (WS_OVERLAPPEDWINDOW, ex, false)
        }
    }
}

/// DWM window attributes that turn off rounded corners and border color on a
/// borderless surface so its own pixels define the shape.
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_DONOTROUND: i32 = 1;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

type DwmSetWindowAttributeFn = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;

fn dwm_set_window_attribute(hwnd: HWND, attribute: u32, value: *const c_void, size: u32) {
    let library_name = to_wide("dwmapi.dll");
    let proc_name = b"DwmSetWindowAttribute\0";
    // SAFETY: the library name is NUL-terminated and points to a literal in
    // this module; the dynamic lookup fails gracefully when DWM is unavailable.
    let Ok(module) = (unsafe { LoadLibraryW(PCWSTR(library_name.as_ptr())) }) else {
        return;
    };
    // SAFETY: `module` is a live module handle and `proc_name` is a
    // NUL-terminated ASCII name.
    if let Some(procedure) = unsafe { GetProcAddress(module, PCSTR(proc_name.as_ptr())) } {
        // SAFETY: the procedure address was resolved from dwmapi.dll and has
        // the documented `DwmSetWindowAttribute` signature.
        let setter: DwmSetWindowAttributeFn = unsafe { std::mem::transmute_copy(&procedure) };
        // SAFETY: `hwnd` is a live window and `value`/`size` describe the
        // attribute buffer for the duration of the call.
        let _ = unsafe { setter(hwnd, attribute, value, size) };
    }
    // SAFETY: balances the LoadLibraryW call above.
    let _ = unsafe { FreeLibrary(module) };
}

/// Applies the best-effort DWM borderless attributes to a rounded surface.
pub(super) fn apply_borderless_dwm_attributes(hwnd: HWND) {
    let corner = DWMWCP_DONOTROUND;
    let border = DWMWA_COLOR_NONE;
    dwm_set_window_attribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        std::ptr::from_ref(&corner).cast::<c_void>(),
        u32::try_from(size_of_val(&corner)).unwrap_or(4),
    );
    dwm_set_window_attribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        std::ptr::from_ref(&border).cast::<c_void>(),
        u32::try_from(size_of_val(&border)).unwrap_or(4),
    );
}

/// Radius of the rounded host region in logical pixels.
const REGION_RADIUS_DIP: i32 = 10;

/// Clips a borderless surface window to a rounded rectangle of `width x
/// height` physical client pixels, or clears the region when the window is
/// maximized or too small. The system owns the region after a successful
/// `SetWindowRgn`.
pub(super) fn apply_rounded_region(hwnd: HWND, scale: f32, width: u32, height: u32) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: `hwnd` is a live window; IsZoomed has no pointer preconditions.
    let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
    if zoomed || width < 2 || height < 2 {
        // SAFETY: clearing the window region is valid for any live window.
        let _ = unsafe { SetWindowRgn(hwnd, None, true) };
        return;
    }
    let diameter = mapping::logical_to_physical(REGION_RADIUS_DIP, mapping::sanitize_scale(scale))
        .saturating_mul(2);
    let Ok(width_i) = i32::try_from(width) else {
        return;
    };
    let Ok(height_i) = i32::try_from(height) else {
        return;
    };
    // SAFETY: CreateRoundRectRgn allocates a GDI region from plain integer
    // coordinates; the region is null-checked before use.
    let region = unsafe {
        CreateRoundRectRgn(
            0,
            0,
            width_i.saturating_add(1),
            height_i.saturating_add(1),
            diameter,
            diameter,
        )
    };
    if region.0.is_null() {
        return;
    }
    // SAFETY: `hwnd` is live and `region` is a valid region handle; on success
    // the system owns the region, otherwise it is deleted below.
    let result = unsafe { SetWindowRgn(hwnd, Some(region), true) };
    if result == 0 {
        // SAFETY: SetWindowRgn failed, so this module still owns `region`.
        let _ = unsafe { DeleteObject(HGDIOBJ(region.0)) };
    }
}

/// Clears the rounded region while a native resize shows the rectangular
/// growing frame; restored on exit.
pub(super) fn clear_rounded_region(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: clearing the window region is valid for any live window.
    let _ = unsafe { SetWindowRgn(hwnd, None, true) };
}

/// Outer window rectangle that gives `content` (physical client pixels) the
/// requested frame styles at `dpi`.
pub(super) fn outer_rect_for_content(
    content: Rect,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    dpi: u32,
) -> Rect {
    let mut rect = RECT {
        left: content.x,
        top: content.y,
        right: content.right(),
        bottom: content.bottom(),
    };
    // SAFETY: `rect` is a valid RECT for the call; the style flags are plain
    // values and `dpi` is a validated DPI value.
    let adjusted = unsafe { AdjustWindowRectExForDpi(&mut rect, style, false, ex_style, dpi) };
    if adjusted.is_ok() {
        Rect::from_corners(rect.left, rect.top, rect.right, rect.bottom)
    } else {
        content
    }
}

/// Work area of the monitor nearest to `hwnd`, in host logical pixels.
pub(super) fn monitor_work_area(hwnd: HWND, scale: f32) -> Option<Rect> {
    // SAFETY: `hwnd` is a live window; the call has no pointer preconditions
    // and falls back to the nearest monitor when the window is off-screen.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.0.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `info` is a valid MONITORINFO with `cbSize` set and `monitor` is
    // the handle returned above; the call only writes into `info`.
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let scale = mapping::sanitize_scale(scale);
    let work = Rect::from_corners(
        mapping::physical_to_logical(info.rcWork.left, scale),
        mapping::physical_to_logical(info.rcWork.top, scale),
        mapping::physical_to_logical(info.rcWork.right, scale),
        mapping::physical_to_logical(info.rcWork.bottom, scale),
    );
    (work.w > 0 && work.h > 0).then_some(work)
}

/// BITMAPINFO for a top-down 32bpp BI_RGB DIB with a negative height.
pub(super) fn bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).unwrap_or(0),
            biWidth: width,
            biHeight: height.saturating_neg(),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD::default()],
    }
}

/// Sets the window title text.
pub(super) fn set_window_title(hwnd: HWND, title: &str) {
    let wide = to_wide(title);
    // SAFETY: `hwnd` is a live window and `wide` is NUL-terminated.
    let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(wide.as_ptr())) };
}

/// Applies the window title and shell identity properties: per-window
/// AppUserModelID, relaunch command and relaunch display name.
pub(super) fn apply_window_identity(
    hwnd: HWND,
    bundle: &str,
    app: &str,
    display_title: &str,
    exe: &Path,
) {
    set_window_title(hwnd, display_title);
    // SAFETY: `hwnd` is a live window on this OLE apartment; the call returns
    // a property store or an error result.
    let Ok(store) = (unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) }) else {
        return;
    };
    if !bundle.is_empty() {
        set_property(
            &store,
            &PKEY_AppUserModel_ID,
            &mapping::app_user_model_id(bundle),
        );
    }
    set_property(
        &store,
        &PKEY_AppUserModel_RelaunchCommand,
        &mapping::relaunch_command(exe, bundle),
    );
    if !app.is_empty() {
        set_property(&store, &PKEY_AppUserModel_RelaunchDisplayNameResource, app);
    }
    // SAFETY: commits the properties set above on the live store.
    let _ = unsafe { store.Commit() };
}

fn set_property(
    store: &IPropertyStore,
    key: &windows::Win32::Foundation::PROPERTYKEY,
    value: &str,
) {
    let prop = PROPVARIANT::from(value);
    // SAFETY: `key` and `prop` are valid for the duration of the call; the
    // store copies the value it keeps.
    let _ = unsafe { store.SetValue(key, &prop) };
}

/// Loads the large and small window icons from an ICO file. Missing or
/// unreadable files yield `(None, None)` rather than an error.
pub(super) fn load_window_icons(path: &Path) -> (Option<HICON>, Option<HICON>) {
    if !path.is_file() {
        return (None, None);
    }
    let wide = to_wide(&path.to_string_lossy());
    let load = |metric_x, metric_y| -> Option<HICON> {
        // SAFETY: querying system metrics has no pointer preconditions.
        let (cx, cy) = unsafe { (GetSystemMetrics(metric_x), GetSystemMetrics(metric_y)) };
        // SAFETY: `wide` is NUL-terminated and alive for the call; null
        // hInstance selects a file loaded from disk.
        let handle = unsafe {
            LoadImageW(
                None,
                PCWSTR(wide.as_ptr()),
                IMAGE_ICON,
                cx,
                cy,
                LR_LOADFROMFILE,
            )
        }
        .ok()?;
        Some(HICON(handle.0))
    };
    (load(SM_CXICON, SM_CYICON), load(SM_CXSMICON, SM_CYSMICON))
}

/// Destroys a window icon handle, ignoring errors.
pub(super) fn destroy_icon(icon: HICON) {
    // SAFETY: the icon handle was created by this module and is not used
    // after this call.
    let _ = unsafe { DestroyIcon(icon) };
}

/// The shared system arrow cursor.
pub(super) fn arrow_cursor() -> HCURSOR {
    // SAFETY: the arrow cursor is a system resource; failure yields null.
    unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default()
}

/// Builds a Win32 cursor from a guest cursor image.
///
/// Returns `None` when the image is structurally invalid or GDI fails.
pub(super) fn create_cursor(image: &CursorImage) -> Option<HCURSOR> {
    let (width, height) = cursor::cursor_dimensions(image)?;
    let color = cursor::cursor_color_bgra(image)?;
    let mask = cursor::cursor_mask_bits(image)?;
    let width_i = i32::try_from(width).ok()?;
    let height_i = i32::try_from(height).ok()?;
    let info = bitmap_info(width_i, height_i);
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` describes a positive-size 32bpp top-down DIB and `bits`
    // receives the mapped pixel pointer on success.
    let color_bitmap =
        unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if bits.is_null() {
        delete_gdi_bitmap(color_bitmap);
        return None;
    }
    // SAFETY: `bits` points to width * height * 4 writable bytes and `color`
    // holds exactly that many bytes from the validated cursor image.
    unsafe {
        std::ptr::copy_nonoverlapping(color.as_ptr(), bits.cast::<u8>(), color.len());
    }
    // SAFETY: `mask` is a packed 1bpp buffer of the dimensions requested;
    // CreateBitmap copies it before returning.
    let mask_bitmap = unsafe {
        CreateBitmap(
            width_i,
            height_i,
            1,
            1,
            Some(mask.as_ptr().cast::<c_void>()),
        )
    };
    if mask_bitmap.0.is_null() {
        delete_gdi_bitmap(color_bitmap);
        return None;
    }
    let icon_info = ICONINFO {
        fIcon: TRUE,
        xHotspot: u32::from(image.hotspot_x),
        yHotspot: u32::from(image.hotspot_y),
        hbmMask: mask_bitmap,
        hbmColor: color_bitmap,
    };
    // SAFETY: both bitmaps are valid for the call; the resulting icon owns
    // its own copy of the pixel and mask data.
    let icon = unsafe { CreateIconIndirect(&icon_info) }.ok();
    delete_gdi_bitmap(color_bitmap);
    delete_gdi_bitmap(mask_bitmap);
    icon.map(|hicon| HCURSOR(hicon.0))
}

fn delete_gdi_bitmap(bitmap: HBITMAP) {
    // SAFETY: the bitmap was created by this module and is not selected into
    // any device context, so deleting it is valid.
    let _ = unsafe { DeleteObject(HGDIOBJ(bitmap.0)) };
}

/// Destroys a custom cursor created by [`create_cursor`].
pub(super) fn destroy_cursor(cursor: HCURSOR) {
    destroy_icon(HICON(cursor.0));
}

/// Screen point to client coordinates via Win32; `None` if the window is
/// gone or the API fails.
pub(super) fn screen_to_client(hwnd: HWND, screen_x: i32, screen_y: i32) -> Option<(f64, f64)> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut point = POINT {
        x: screen_x,
        y: screen_y,
    };
    // SAFETY: `hwnd` is non-null and `point` is a valid POINT; the call maps
    // screen coordinates into the window's client area.
    if !unsafe { ScreenToClient(hwnd, &mut point) }.as_bool() {
        return None;
    }
    Some((f64::from(point.x), f64::from(point.y)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{WS_CAPTION, WS_THICKFRAME, WS_VISIBLE};

    fn has_style(style: WINDOW_STYLE, flag: WINDOW_STYLE) -> bool {
        (style.0 & flag.0) == flag.0
    }

    fn has_ex_style(style: WINDOW_EX_STYLE, flag: WINDOW_EX_STYLE) -> bool {
        (style.0 & flag.0) == flag.0
    }

    #[test]
    fn app_windows_are_borderless_and_desktop_keeps_its_frame() {
        let (app, app_ex, owned) = window_styles(&WindowRole::App, true, true);
        assert!(!owned);
        assert!(has_style(app, WS_POPUP));
        assert!(has_style(app, WS_SYSMENU));
        assert!(has_style(app, WS_MINIMIZEBOX));
        assert!(!has_style(app, WS_CAPTION));
        assert!(!has_style(app, WS_THICKFRAME));
        assert!(!has_style(app, WS_OVERLAPPEDWINDOW));
        assert!(has_ex_style(app_ex, WS_EX_APPWINDOW));
        assert!(!has_ex_style(app_ex, WS_EX_TOOLWINDOW));

        let (sheet, sheet_ex, sheet_owned) = window_styles(
            &WindowRole::Sheet {
                owner: 1,
                owner_pid: 2,
            },
            false,
            true,
        );
        assert!(sheet_owned);
        assert_eq!(sheet, WS_POPUP);
        assert!(has_ex_style(sheet_ex, WS_EX_TOOLWINDOW));
        let (popup, _, popup_owned) = window_styles(
            &WindowRole::Popup {
                owner: 1,
                owner_pid: 2,
            },
            false,
            true,
        );
        assert!(popup_owned);
        assert_eq!(popup, WS_POPUP);

        let (menu, menu_ex, menu_owned) = window_styles(
            &WindowRole::MenuBar {
                front_pid: 1,
                bundle: String::new(),
                app: String::new(),
            },
            false,
            false,
        );
        assert!(!menu_owned);
        assert_eq!(menu, WS_POPUP);
        assert!(has_ex_style(menu_ex, WS_EX_NOACTIVATE));

        let (desktop, desktop_ex, desktop_owned) = window_styles(&WindowRole::Desktop, true, true);
        assert!(!desktop_owned);
        assert_eq!(desktop, WS_OVERLAPPEDWINDOW);
        assert!(has_ex_style(desktop_ex, WS_EX_APPWINDOW));
    }

    #[test]
    fn borderless_outer_rect_equals_content_rect() {
        let content = Rect::new(10, 20, 300, 200);
        let (app, app_ex, _) = window_styles(&WindowRole::App, true, true);
        assert_eq!(outer_rect_for_content(content, app, app_ex, 96), content);
        assert_eq!(outer_rect_for_content(content, app, app_ex, 144), content);
        for role in [
            WindowRole::Sheet {
                owner: 1,
                owner_pid: 2,
            },
            WindowRole::Popup {
                owner: 1,
                owner_pid: 2,
            },
        ] {
            let (style, ex, _) = window_styles(&role, false, true);
            assert_eq!(outer_rect_for_content(content, style, ex, 96), content);
        }
    }

    #[test]
    fn app_style_does_not_turn_on_visibility_or_other_frames() {
        let (style, _, _) = window_styles(&WindowRole::App, true, true);
        assert!(!has_style(style, WS_VISIBLE));
    }
}
