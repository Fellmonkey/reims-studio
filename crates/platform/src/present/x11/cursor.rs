//! X11 cursors: a font arrow for reset and core one-bit cursors built from
//! guest RGBA images.

use reims_stream::rfb::CursorImage;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateGCAux, ImageFormat,
};
use x11rb::rust_connection::RustConnection;

use super::pure::{X11BitmapFormat, reformat_bitmap, x11_cursor_bitmap};

/// The `XC_left_ptr` glyph in the standard `cursor` font.
const XC_LEFT_PTR: u16 = 68;

/// Builds the default arrow cursor from the core `cursor` font.
pub(super) fn create_arrow_cursor(conn: &RustConnection) -> Option<u32> {
    let font = conn.generate_id().ok()?;
    conn.open_font(font, b"cursor").ok()?.check().ok()?;
    let cursor = conn.generate_id().ok()?;
    let created = conn
        .create_glyph_cursor(
            cursor,
            font,
            font,
            XC_LEFT_PTR,
            XC_LEFT_PTR,
            0,
            0,
            0,
            0xFFFF,
            0xFFFF,
            0xFFFF,
        )
        .ok()
        .and_then(|cookie| cookie.check().ok());
    let _ = conn.close_font(font);
    created.map(|()| cursor)
}

fn free_cursor(conn: &RustConnection, cursor: u32) {
    let _ = conn.free_cursor(cursor);
}

/// Builds a core X11 cursor from a guest cursor image.
///
/// The image is converted into one-bit source and mask pixmaps in the server's
/// bitmap format and handed to `CreateCursor`. Returns `None` when the image
/// is invalid or the server rejects one of the requests.
pub(super) fn create_custom_cursor(
    conn: &RustConnection,
    root: u32,
    format: X11BitmapFormat,
    image: &CursorImage,
) -> Option<u32> {
    let bitmap = x11_cursor_bitmap(image)?;
    let source = reformat_bitmap(&bitmap.source, bitmap.width, bitmap.height, format)?;
    let mask = reformat_bitmap(&bitmap.mask, bitmap.width, bitmap.height, format)?;
    let source_pixmap = conn.generate_id().ok()?;
    conn.create_pixmap(1, source_pixmap, root, bitmap.width, bitmap.height)
        .ok()?
        .check()
        .ok()?;
    let mask_pixmap = conn.generate_id().ok()?;
    if conn
        .create_pixmap(1, mask_pixmap, root, bitmap.width, bitmap.height)
        .ok()
        .and_then(|cookie| cookie.check().ok())
        .is_none()
    {
        let _ = conn.free_pixmap(source_pixmap);
        return None;
    }
    let gc = conn.generate_id().ok()?;
    let gc_ready = conn
        .create_gc(
            gc,
            source_pixmap,
            &CreateGCAux::new().foreground(1).background(0),
        )
        .ok()
        .and_then(|cookie| cookie.check().ok())
        .is_some();
    let mut ok = gc_ready;
    if ok {
        ok = conn
            .put_image(
                ImageFormat::XY_BITMAP,
                source_pixmap,
                gc,
                bitmap.width,
                bitmap.height,
                0,
                0,
                0,
                1,
                &source,
            )
            .ok()
            .and_then(|cookie| cookie.check().ok())
            .is_some();
    }
    if ok {
        ok = conn
            .put_image(
                ImageFormat::XY_BITMAP,
                mask_pixmap,
                gc,
                bitmap.width,
                bitmap.height,
                0,
                0,
                0,
                1,
                &mask,
            )
            .ok()
            .and_then(|cookie| cookie.check().ok())
            .is_some();
    }
    let cursor = conn.generate_id().ok()?;
    if ok {
        ok = conn
            .create_cursor(
                cursor,
                source_pixmap,
                mask_pixmap,
                bitmap.fore.0,
                bitmap.fore.1,
                bitmap.fore.2,
                bitmap.back.0,
                bitmap.back.1,
                bitmap.back.2,
                bitmap.hotspot_x,
                bitmap.hotspot_y,
            )
            .ok()
            .and_then(|cookie| cookie.check().ok())
            .is_some();
    }
    if gc_ready {
        let _ = conn.free_gc(gc);
    }
    let _ = conn.free_pixmap(source_pixmap);
    let _ = conn.free_pixmap(mask_pixmap);
    ok.then_some(cursor)
}

/// Destroys a custom cursor created by [`create_custom_cursor`].
pub(super) fn destroy_cursor(conn: &RustConnection, cursor: u32) {
    free_cursor(conn, cursor);
}

/// Assigns `cursor` to a window (or leaves it unchanged when `None`).
pub(super) fn set_window_cursor(conn: &RustConnection, window: u32, cursor: Option<u32>) {
    if let Some(cursor) = cursor {
        let _ =
            conn.change_window_attributes(window, &ChangeWindowAttributesAux::new().cursor(cursor));
    }
}
