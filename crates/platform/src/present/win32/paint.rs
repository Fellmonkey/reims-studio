//! DIB storage and painted presentation for Win32 surface windows.
//!
//! Each surface window owns a top-down 32bpp DIBSection. `Present` writes
//! `BlitOp` rows into its memory and invalidates only the touched client
//! rectangles; `paint` copies the DIB 1:1, scales fit-scaled desktop surfaces
//! (Mac mode / Sign in), and anchors live-resized App frames to the fixed
//! edges with a dominant-background fill instead of stretching the last frame.
#![expect(
    unsafe_code,
    reason = "Win32 GDI DIB allocation, painting and brush calls are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::collections::HashMap;
use std::ffi::c_void;

use reims_stream::layout::WindowRole;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BLACKNESS, BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, FillRect, HALFTONE, HBITMAP, HDC, HGDIOBJ,
    PAINTSTRUCT, PatBlt, SRCCOPY, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use super::system;
use super::window::Window;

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

    /// Mutable view of the DIB pixel memory; the exclusive borrow prevents
    /// aliasing.
    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `bits` points to `len` writable bytes allocated by GDI and
        // owned by this DIB; the mutable borrow guarantees uniqueness.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }

    /// Read-only view of the DIB pixel memory for sampling paint colours.
    fn bytes(&self) -> &[u8] {
        // SAFETY: `bits` points to `len` valid bytes owned by this DIB while
        // the immutable borrow is alive.
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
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

/// How a window client pixel is painted from its DIB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PaintMode {
    /// The DIB matches the client: copy 1:1.
    BitBlt,
    /// The host window runs ahead of or behind the guest buffer during a live
    /// App-window resize: draw the frame 1:1 anchored to the fixed edge and
    /// fill the rest with a matching solid background instead of stretching.
    Anchored,
    /// Fit-scaled desktop surfaces (Mac mode and the login Sign in window):
    /// stretch the guest frame into the host client so pixels and pointer
    /// mapping stay aligned.
    Stretch,
    Clear,
}

/// Chooses the paint path for a client area and optional DIB dimensions.
/// `fit_scaled` marks role `Desktop` surfaces, which are fit into the client
/// instead of mapping 1:1.
pub(super) fn paint_mode(
    dib: Option<(u32, u32)>,
    client_w: u32,
    client_h: u32,
    fit_scaled: bool,
) -> PaintMode {
    if client_w == 0 || client_h == 0 {
        return PaintMode::Clear;
    }
    match dib {
        Some((dib_w, dib_h)) if dib_w == client_w && dib_h == client_h => PaintMode::BitBlt,
        Some(_) if fit_scaled => PaintMode::Stretch,
        Some(_) => PaintMode::Anchored,
        None => PaintMode::Clear,
    }
}

/// Where the 1:1 frame is drawn inside a client area that is temporarily
/// larger or smaller than the DIB during a live resize.
fn anchored_paint_origin(
    client_w: i32,
    client_h: i32,
    dib_w: i32,
    dib_h: i32,
    anchor_right: bool,
    anchor_bottom: bool,
) -> (i32, i32) {
    let x = if anchor_right { client_w - dib_w } else { 0 };
    let y = if anchor_bottom { client_h - dib_h } else { 0 };
    (x, y)
}

/// Picks a representative background colour (`COLORREF`) from a top-down
/// 32bpp BGRX buffer for the uncovered strips of a live resize. Samples a
/// sparse grid below the title bar and near the window interior, groups near
/// colours and returns the average of the most common group so the fill
/// matches the window's dominant background instead of its title bar or text.
fn dominant_background_color(bytes: &[u8], stride: usize, width: u32, height: u32) -> u32 {
    if stride == 0 || width < 4 || height < 12 {
        return 0;
    }
    let height_usize = height as usize;
    let width_usize = width as usize;
    // Skip the title bar strip and the outer edge so rounded corners,
    // borders and window controls do not win the vote.
    let top = ((height / 10).clamp(4, 48) as usize).min(height_usize - 4);
    let bottom = (height_usize.saturating_sub(3)).max(top + 1);
    let left = (width_usize / 12).clamp(2, 24).min(width_usize - 2);
    let right = (width_usize.saturating_sub(2)).max(left + 1);
    let columns = 12_usize;
    let rows = 8_usize;
    let mut buckets: HashMap<u32, (u32, u64, u64, u64)> = HashMap::new();
    for row in 0..rows {
        let y = top + (bottom - top) * row / (rows - 1).max(1);
        let line = y.saturating_mul(stride);
        for column in 0..columns {
            let x = left + (right - left) * column / (columns - 1).max(1);
            let offset = line.saturating_add(x.saturating_mul(4));
            if offset + 2 >= bytes.len() {
                continue;
            }
            let b = u32::from(bytes[offset]);
            let g = u32::from(bytes[offset + 1]);
            let r = u32::from(bytes[offset + 2]);
            let key = ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4);
            let entry = buckets.entry(key).or_insert((0, 0, 0, 0));
            entry.0 += 1;
            entry.1 += u64::from(r);
            entry.2 += u64::from(g);
            entry.3 += u64::from(b);
        }
    }
    let Some((count, sum_r, sum_g, sum_b)) = buckets
        .into_values()
        .max_by_key(|(count, sum_r, sum_g, sum_b)| (*count, *sum_r + *sum_g + *sum_b))
    else {
        return 0;
    };
    if count == 0 {
        return 0;
    }
    let r = u32::try_from(sum_r / u64::from(count)).unwrap_or(0);
    let g = u32::try_from(sum_g / u64::from(count)).unwrap_or(0);
    let b = u32::try_from(sum_b / u64::from(count)).unwrap_or(0);
    r | (g << 8) | (b << 16)
}

/// Samples a representative background colour from a DIB for uncovered resize
/// areas.
fn dib_background_color(dib: &Dib) -> u32 {
    let stride = usize::try_from(dib.stride()).unwrap_or(0);
    dominant_background_color(dib.bytes(), stride, dib.width(), dib.height())
}

/// Paints the current client paint region of `hwnd` from `win`'s DIB.
pub(super) unsafe fn paint(win: &mut Window, hwnd: HWND) {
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
        let update = paint.rcPaint;
        if width > 0 && height > 0 {
            let client_w = u32::try_from(width).unwrap_or(0);
            let client_h = u32::try_from(height).unwrap_or(0);
            let dib_dims = win.dib.as_ref().map(|dib| (dib.width(), dib.height()));
            let fit_scaled = matches!(
                win.placement.as_ref().map(|placement| &placement.role),
                Some(WindowRole::Desktop)
            );
            match paint_mode(dib_dims, client_w, client_h, fit_scaled) {
                PaintMode::BitBlt => {
                    if let Some(dib) = win.dib.as_ref() {
                        // Copy only the invalidated sub-rectangle 1:1.
                        let dx = update.left;
                        let dy = update.top;
                        let dw = update.right - update.left;
                        let dh = update.bottom - update.top;
                        if dw > 0 && dh > 0 {
                            // SAFETY: `hdc` is the paint DC; the DIB memory DC
                            // holds a selected bitmap matching the client size.
                            let _ = unsafe {
                                BitBlt(hdc, dx, dy, dw, dh, Some(dib.hdc), dx, dy, SRCCOPY)
                            };
                        }
                    }
                }
                PaintMode::Anchored => {
                    if let Some(dib) = win.dib.as_ref() {
                        let color = dib_background_color(dib);
                        // SAFETY: creates a temporary solid brush for the
                        // uncovered client area; deleted below.
                        let brush = unsafe { CreateSolidBrush(COLORREF(color)) };
                        // SAFETY: `hdc` is the paint DC and `update` is its
                        // invalid client rectangle; FillRect clips to it.
                        let _ = unsafe { FillRect(hdc, &update, brush) };
                        // SAFETY: the brush was created above and is no longer
                        // selected anywhere.
                        let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
                        let dib_w = i32::try_from(dib.width()).unwrap_or(i32::MAX);
                        let dib_h = i32::try_from(dib.height()).unwrap_or(i32::MAX);
                        let (dest_x, dest_y) = anchored_paint_origin(
                            width,
                            height,
                            dib_w,
                            dib_h,
                            win.anchor_right,
                            win.anchor_bottom,
                        );
                        // SAFETY: `hdc` is the paint DC; the DIB memory DC holds
                        // a selected bitmap of `dib_w x dib_h` pixels. The paint
                        // DC clip restricts the copy to the invalidated region
                        // and the window clips negative coordinates.
                        let _ = unsafe {
                            BitBlt(
                                hdc,
                                dest_x,
                                dest_y,
                                dib_w,
                                dib_h,
                                Some(dib.hdc),
                                0,
                                0,
                                SRCCOPY,
                            )
                        };
                    }
                }
                PaintMode::Stretch => {
                    if let Some(dib) = win.dib.as_ref() {
                        let dib_w = i32::try_from(dib.width()).unwrap_or(i32::MAX);
                        let dib_h = i32::try_from(dib.height()).unwrap_or(i32::MAX);
                        // SAFETY: `hdc` is the paint DC; the DIB memory DC holds
                        // a selected bitmap of `dib_w x dib_h` pixels. HALFTONE
                        // with a zero brush origin matches the historical Mac
                        // mode fit scaling, and the paint DC clip restricts the
                        // copy to the invalidated region.
                        unsafe {
                            let _ = SetStretchBltMode(hdc, HALFTONE);
                            let _ = SetBrushOrgEx(hdc, 0, 0, None);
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
                }
                PaintMode::Clear => {
                    // SAFETY: `hdc` is valid and BLACKNESS needs no GDI object.
                    let _ = unsafe { PatBlt(hdc, 0, 0, width, height, BLACKNESS) };
                }
            }
        }
    }
    // SAFETY: closes the paint session opened by BeginPaint above.
    let _ = unsafe { EndPaint(hwnd, &paint) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_uses_bitblt_only_when_dib_matches_client() {
        assert_eq!(
            paint_mode(Some((603, 505)), 603, 505, false),
            PaintMode::BitBlt
        );
        let mode = paint_mode(Some((603, 505)), 754, 631, false);
        assert_eq!(mode, PaintMode::Anchored);
        assert_eq!(
            paint_mode(Some((603, 505)), 0, 505, false),
            PaintMode::Clear
        );
        assert_eq!(paint_mode(None, 603, 505, false), PaintMode::Clear);
    }

    #[test]
    fn fit_scaled_desktop_stretches_instead_of_cropping() {
        // Mac mode / Sign in desktop: 1920x1080 guest fit into a 1834x1032
        // host client must scale, not be cropped 1:1.
        assert_eq!(
            paint_mode(Some((1920, 1080)), 1834, 1032, true),
            PaintMode::Stretch
        );
        // Live-resized App windows keep the 1:1 anchored path.
        assert_eq!(
            paint_mode(Some((1920, 1080)), 1834, 1032, false),
            PaintMode::Anchored
        );
    }

    #[test]
    fn anchored_paint_origin_follows_resize_edges() {
        // Growing right/bottom keeps the old frame at the top-left.
        assert_eq!(
            anchored_paint_origin(800, 600, 600, 500, false, false),
            (0, 0)
        );
        // Dragging the left edge anchors the frame to the right edge; dragging
        // the top edge anchors it to the bottom edge.
        assert_eq!(
            anchored_paint_origin(800, 600, 600, 500, true, false),
            (200, 0)
        );
        assert_eq!(
            anchored_paint_origin(800, 600, 600, 500, false, true),
            (0, 100)
        );
        assert_eq!(
            anchored_paint_origin(800, 600, 600, 500, true, true),
            (200, 100)
        );
        // A host that lags behind shows the right/bottom crop anchored.
        assert_eq!(
            anchored_paint_origin(600, 500, 800, 600, true, true),
            (-200, -100)
        );
    }

    #[test]
    fn resize_fill_matches_the_dominant_content_colour_not_the_titlebar() {
        let (width, height) = (160_u32, 100_u32);
        let stride = (width * 4) as usize;
        let mut bytes = vec![0_u8; stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let offset = y * stride + x * 4;
                // Light title bar strip across the top.
                let (b, g, r) = if y < 12 {
                    (236_u8, 236_u8, 236_u8)
                } else {
                    (48, 36, 30)
                };
                bytes[offset] = b;
                bytes[offset + 1] = g;
                bytes[offset + 2] = r;
            }
        }
        // A few noise lines inside the content must not win the vote.
        for x in 0..width as usize {
            let offset = 50 * stride + x * 4;
            bytes[offset] = 255;
            bytes[offset + 1] = 255;
            bytes[offset + 2] = 255;
        }
        // COLORREF is 0x00BBGGRR.
        let colour = dominant_background_color(&bytes, stride, width, height);
        assert_eq!(colour, 30 | (36 << 8) | (48 << 16));
        assert_eq!(dominant_background_color(&[], 0, width, height), 0);
    }
}
