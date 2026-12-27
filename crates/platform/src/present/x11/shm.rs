//! Pixel buffers for surface windows: MIT-SHM backed when the server supports
//! it, otherwise a plain client buffer presented with core `PutImage`.
#![expect(
    unsafe_code,
    reason = "mapping the server-provided shared memory file descriptor requires one unsafe mmap call"
)]

use memmap2::{MmapMut, MmapOptions};
use reims_stream::types::Rect;
use x11rb::connection::Connection as _;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use x11rb::rust_connection::RustConnection;

use super::pure::scale_bgra_nearest;

/// Maximum bytes allocated for one surface pixel buffer.
const MAX_BUFFER_BYTES: usize = 256 * 1024 * 1024;

/// One surface's pixel buffer.
pub(super) struct PixelBuffer {
    width: u32,
    height: u32,
    stride: u32,
    storage: Storage,
}

enum Storage {
    Shm { seg: u32, map: MmapMut },
    Mem(Vec<u8>),
}

impl PixelBuffer {
    /// Allocates a buffer of `width x height` BGRX pixels, trying MIT-SHM
    /// first when `shm_ok` is set and falling back to client memory.
    pub(super) fn new(
        conn: &RustConnection,
        width: u32,
        height: u32,
        shm_ok: bool,
    ) -> Option<Self> {
        if width == 0 || height == 0 || width > u32::from(u16::MAX) || height > u32::from(u16::MAX)
        {
            return None;
        }
        let stride = width.checked_mul(4)?;
        let len = usize::try_from(stride)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?;
        if len == 0 || len > MAX_BUFFER_BYTES {
            return None;
        }
        if shm_ok && let Some(storage) = Self::create_shm(conn, len) {
            return Some(Self {
                width,
                height,
                stride,
                storage,
            });
        }
        Some(Self {
            width,
            height,
            stride,
            storage: Storage::Mem(vec![0_u8; len]),
        })
    }

    fn create_shm(conn: &RustConnection, len: usize) -> Option<Storage> {
        let seg = conn.generate_id().ok()?;
        let size = u32::try_from(len).ok()?;
        let reply = conn
            .shm_create_segment(seg, size, false)
            .ok()?
            .reply()
            .ok()?;
        // SAFETY: the server-provided descriptor is a valid shared memory file
        // descriptor owned by `reply` for the duration of the call; the mapping
        // has the requested length and is only accessed on this thread.
        let map = unsafe { MmapOptions::new().len(len).map_mut(&reply.shm_fd) }.ok()?;
        Some(Storage::Shm { seg, map })
    }

    /// Buffer width in pixels.
    pub(super) fn width(&self) -> u32 {
        self.width
    }

    /// Buffer height in pixels.
    pub(super) fn height(&self) -> u32 {
        self.height
    }

    /// Row stride in bytes.
    pub(super) fn stride(&self) -> u32 {
        self.stride
    }

    /// Read-only view of the pixels.
    pub(super) fn pixels(&self) -> &[u8] {
        match &self.storage {
            Storage::Shm { map, .. } => map,
            Storage::Mem(data) => data,
        }
    }

    /// Mutable view of the pixels.
    pub(super) fn pixels_mut(&mut self) -> &mut [u8] {
        match &mut self.storage {
            Storage::Shm { map, .. } => map,
            Storage::Mem(data) => data,
        }
    }

    /// Releases the shared memory segment (if any) and its mapping.
    pub(super) fn release(self, conn: &RustConnection) {
        if let Storage::Shm { seg, map } = self.storage {
            let _ = conn.shm_detach(seg);
            drop(map);
        }
    }
}

fn clamp_rect(rect: Rect, width: u32, height: u32) -> Option<(u16, u16, u16, u16)> {
    let x0 = i64::from(rect.x).clamp(0, i64::from(width));
    let y0 = i64::from(rect.y).clamp(0, i64::from(height));
    let x1 = i64::from(rect.right()).clamp(x0, i64::from(width));
    let y1 = i64::from(rect.bottom()).clamp(y0, i64::from(height));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((
        u16::try_from(x0).ok()?,
        u16::try_from(y0).ok()?,
        u16::try_from(x1 - x0).ok()?,
        u16::try_from(y1 - y0).ok()?,
    ))
}

/// Presents one rectangle of `buffer` to `window`.
///
/// When the buffer uses MIT-SHM the pixels are sent with `ShmPutImage`;
/// otherwise the rectangle rows are packed and sent with core `PutImage`.
/// Coordinates are buffer pixels and clipped to the buffer bounds.
pub(super) fn paint_rect(
    conn: &RustConnection,
    window: u32,
    gc: u32,
    buffer: &PixelBuffer,
    depth: u8,
    rect: Rect,
) -> Result<(), String> {
    let Some((x, y, w, h)) = clamp_rect(rect, buffer.width(), buffer.height()) else {
        return Ok(());
    };
    match &buffer.storage {
        Storage::Shm { seg, .. } => {
            let total_w =
                u16::try_from(buffer.width()).map_err(|_| String::from("buffer too wide"))?;
            let total_h =
                u16::try_from(buffer.height()).map_err(|_| String::from("buffer too tall"))?;
            let dst_x = i16::try_from(x).map_err(|_| String::from("draw x out of range"))?;
            let dst_y = i16::try_from(y).map_err(|_| String::from("draw y out of range"))?;
            let cookie = conn
                .shm_put_image(
                    window,
                    gc,
                    total_w,
                    total_h,
                    x,
                    y,
                    w,
                    h,
                    dst_x,
                    dst_y,
                    depth,
                    ImageFormat::Z_PIXMAP.into(),
                    false,
                    *seg,
                    0,
                )
                .map_err(|error| format!("shared memory put failed: {error}"))?;
            cookie
                .check()
                .map_err(|error| format!("shared memory put failed: {error}"))?;
        }
        Storage::Mem(data) => {
            let row_bytes = usize::from(w) * 4;
            let stride =
                usize::try_from(buffer.stride()).map_err(|_| String::from("bad stride"))?;
            let mut packed = Vec::with_capacity(row_bytes * usize::from(h));
            for row in 0..usize::from(h) {
                let start = (usize::from(y) + row) * stride + usize::from(x) * 4;
                let line = data
                    .get(start..start + row_bytes)
                    .ok_or_else(|| String::from("pixel buffer row out of bounds"))?;
                packed.extend_from_slice(line);
            }
            let dst_x = i16::try_from(x).map_err(|_| String::from("draw x out of range"))?;
            let dst_y = i16::try_from(y).map_err(|_| String::from("draw y out of range"))?;
            let cookie = conn
                .put_image(
                    ImageFormat::Z_PIXMAP,
                    window,
                    gc,
                    w,
                    h,
                    dst_x,
                    dst_y,
                    0,
                    depth,
                    &packed,
                )
                .map_err(|error| format!("image put failed: {error}"))?;
            cookie
                .check()
                .map_err(|error| format!("image put failed: {error}"))?;
        }
    }
    Ok(())
}

/// Presents the whole buffer stretched to the window client size.
///
/// Used after Expose or while the client area differs from the framebuffer
/// size (for example after a user resize before the next layout arrives).
pub(super) fn paint_scaled(
    conn: &RustConnection,
    window: u32,
    gc: u32,
    buffer: &PixelBuffer,
    depth: u8,
    client_w: u32,
    client_h: u32,
) -> Result<(), String> {
    if client_w == 0 || client_h == 0 {
        return Ok(());
    }
    if client_w == buffer.width() && client_h == buffer.height() {
        // Same dimensions: use the normal path so SHM stays in use.
        let full = Rect::new(
            0,
            0,
            i32::try_from(buffer.width()).unwrap_or(i32::MAX),
            i32::try_from(buffer.height()).unwrap_or(i32::MAX),
        );
        return paint_rect(conn, window, gc, buffer, depth, full);
    }
    let scaled = scale_bgra_nearest(
        buffer.pixels(),
        buffer.width(),
        buffer.height(),
        client_w,
        client_h,
    )
    .ok_or_else(|| String::from("could not scale the surface image"))?;
    let w = u16::try_from(client_w).map_err(|_| String::from("window too wide"))?;
    let h = u16::try_from(client_h).map_err(|_| String::from("window too tall"))?;
    let cookie = conn
        .put_image(
            ImageFormat::Z_PIXMAP,
            window,
            gc,
            w,
            h,
            0,
            0,
            0,
            depth,
            &scaled,
        )
        .map_err(|error| format!("scaled image put failed: {error}"))?;
    cookie
        .check()
        .map_err(|error| format!("scaled image put failed: {error}"))
}
