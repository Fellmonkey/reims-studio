//! Win32 clipboard implementation: short, prechecked lock windows around
//! raw copies; codecs and PNG conversion run after the clipboard closes.

use std::path::PathBuf;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP};

use super::ClipboardRead;

/// Open attempts before reporting the clipboard occupied: same bounded
/// window class as the UI text clipboard (5 ms apart), so a contended
/// clipboard neither waits long nor hammers the lock.
const OPEN_ATTEMPTS: u32 = 6;
/// Pause between two `OpenClipboard` attempts.
const OPEN_RETRY_DELAY: Duration = Duration::from_millis(5);

/// RAII guard: closes the clipboard when dropped.
struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: the guard is constructed only after a successful
        // `OpenClipboard` and dropped exactly once on the opening
        // thread, so this pairs that open with its close.
        unsafe {
            CloseClipboard();
        }
    }
}

/// Opens the clipboard with no owning window.
///
/// Another application may hold the clipboard open briefly, so a
/// failed open is retried a few times before giving up.
fn open_clipboard() -> Option<ClipboardGuard> {
    for attempt in 0..OPEN_ATTEMPTS {
        // SAFETY: a null owner window is the documented
        // no-owner form of `OpenClipboard`; the `ClipboardGuard`
        // is built only when the returned value is nonzero.
        let ok = unsafe { OpenClipboard(core::ptr::null_mut()) };
        if ok != 0 {
            return Some(ClipboardGuard);
        }
        if attempt + 1 < OPEN_ATTEMPTS {
            std::thread::sleep(OPEN_RETRY_DELAY);
        }
    }
    None
}

/// Whether `format` is offered right now, without opening the clipboard.
fn format_available(format: u32) -> bool {
    // SAFETY: `IsClipboardFormatAvailable` takes a format id and only
    // queries the system clipboard; no handle or caller precondition.
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

/// Copies a clipboard `HGLOBAL` payload into an owned buffer.
///
/// The caller must hold the clipboard open. The handle stays owned by
/// the clipboard; this only borrows it under `GlobalLock`.
fn read_global(handle: HANDLE) -> Option<Vec<u8>> {
    if handle.is_null() {
        return None;
    }
    let global = handle.cast::<core::ffi::c_void>();
    // SAFETY: `handle` is non-null (checked above) and is a
    // borrowed clipboard `HGLOBAL` from `GetClipboardData`; the
    // caller holds the clipboard open, so the allocation stays
    // valid and owned by the system for this query.
    let size = unsafe { GlobalSize(global) };
    if size == 0 {
        return None;
    }
    // SAFETY: same borrowed, clipboard-owned handle as the
    // `GlobalSize` query above, still under the open clipboard;
    // the null result is checked before any dereference.
    let ptr = unsafe { GlobalLock(global) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is non-null from a successful `GlobalLock` of
    // an allocation whose size is `size` (from `GlobalSize`); the
    // slice is copied into an owned `Vec` before the unlock below
    // and never outlives the lock or the open clipboard.
    let owned = unsafe { core::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
    // SAFETY: this `GlobalUnlock` pairs the successful
    // `GlobalLock` above exactly once, after the copy-out, while
    // the clipboard is still open.
    unsafe {
        GlobalUnlock(global);
    }
    Some(owned)
}

/// Reads one clipboard format while the caller holds the clipboard open:
/// `Ok(None)` when the format vanished between the precheck and the open,
/// `Err(())` when the handle was present but its bytes could not be copied.
fn read_format(format: u32) -> Result<Option<Vec<u8>>, ()> {
    // SAFETY: the caller holds the clipboard open and passes a valid
    // format id; the returned handle is borrowed (never freed here).
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return Ok(None);
    }
    read_global(handle).map(Some).ok_or(())
}

/// Copies `bytes` into a fresh moveable global allocation.
///
/// On success ownership is the caller's; on failure the allocation is
/// freed here and `None` is returned.
fn alloc_global(bytes: &[u8]) -> Option<HGLOBAL> {
    if bytes.is_empty() {
        return None;
    }
    // SAFETY: `bytes` is non-empty (checked above), so the size
    // is nonzero; `GMEM_MOVEABLE` matches the clipboard's
    // requirement, and a null result is checked before use.
    let global = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if global.is_null() {
        return None;
    }
    // SAFETY: `global` is the fresh, solely-owned allocation
    // from `GlobalAlloc` above (non-null, checked), not yet
    // published to the clipboard; a null lock is checked next.
    let ptr = unsafe { GlobalLock(global) };
    if ptr.is_null() {
        // SAFETY: lock failure means the fresh allocation was
        // never published or handed off, so freeing it once here
        // cannot free clipboard-owned memory.
        unsafe {
            GlobalFree(global);
        }
        return None;
    }
    // SAFETY: `bytes.as_ptr()` is valid for `bytes.len()` reads
    // (it is the caller's live slice) and `ptr` is valid for
    // `bytes.len()` writes (the locked allocation was sized to
    // exactly that); the two allocations are distinct, so the
    // copy cannot overlap, and the unlock pairs the lock above
    // before ownership is returned to the caller.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        GlobalUnlock(global);
    }
    Some(global)
}

/// Publishes `bytes` under `format`; the caller must hold the
/// clipboard open (after `EmptyClipboard`).
///
/// `SetClipboardData` success transfers ownership of the allocation
/// to the system, so it must not be freed. On failure the allocation
/// is still ours and is freed here.
fn set_clipboard_data(format: u32, bytes: &[u8]) -> bool {
    let Some(global) = alloc_global(bytes) else {
        return false;
    };
    // SAFETY: `global` is a fresh owned moveable allocation
    // from `alloc_global`; the caller holds the clipboard open
    // (after `EmptyClipboard`). Success transfers ownership to
    // the system, so the handle is freed below only on the
    // null-result path where no transfer happened.
    let result = unsafe { SetClipboardData(format, global.cast()) };
    if result.is_null() {
        // SAFETY: a null `SetClipboardData` result means ownership
        // was not transferred, so `global` is still solely ours
        // and is freed exactly once here.
        unsafe {
            GlobalFree(global);
        }
        false
    } else {
        true
    }
}

/// Clipboard change counter via `GetClipboardSequenceNumber`.
pub(super) fn clipboard_sequence() -> u32 {
    // SAFETY: `GetClipboardSequenceNumber` takes no arguments or
    // handles and has no caller preconditions; it only reads the
    // system change counter.
    unsafe { GetClipboardSequenceNumber() }
}

/// Reads and parses a `CF_HDROP` file list.
pub(super) fn read_clipboard_files() -> ClipboardRead<Vec<PathBuf>> {
    let format = u32::from(CF_HDROP);
    if !format_available(format) {
        return ClipboardRead::Absent;
    }
    // Copy the raw HDROP bytes while the clipboard is open, then parse
    // only after the guard drops.
    let bytes = {
        let Some(_guard) = open_clipboard() else {
            return ClipboardRead::Unavailable;
        };
        match read_format(format) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return ClipboardRead::Absent,
            Err(()) => return ClipboardRead::Unavailable,
        }
    };
    let paths = super::parse_hdrop(&bytes);
    if paths.is_empty() {
        ClipboardRead::Absent
    } else {
        ClipboardRead::Present(paths)
    }
}

/// The registered `"PNG"` clipboard format id, 0 when unavailable.
fn png_format() -> u32 {
    let format_name: Vec<u16> = "PNG".encode_utf16().chain(core::iter::once(0)).collect();
    // SAFETY: `format_name` is a NUL-terminated UTF-16 buffer
    // (`"PNG"` plus a trailing 0) owned by this frame and alive
    // for the call; the API only reads the name string.
    unsafe { RegisterClipboardFormatW(format_name.as_ptr()) }
}

/// Converts owned raw clipboard image bytes (a `CF_DIB` snapshot and/or a
/// directly published PNG) into PNG bytes. Called only after the clipboard
/// guard dropped, so the DIB decode and PNG encode never run under the lock.
pub(super) fn image_snapshot_png(dib: Option<&[u8]>, direct_png: Option<&[u8]>) -> Option<Vec<u8>> {
    if let Some(bytes) = dib
        && let Some(png) = super::dib_bytes_to_png(bytes)
    {
        return Some(png);
    }
    let bytes = direct_png?;
    if reims_core::contracts::has_png_signature(bytes) {
        Some(bytes.to_vec())
    } else {
        None
    }
}

/// Reads a clipboard image as PNG bytes: a 32bpp `BI_RGB` or
/// `BI_BITFIELDS` `CF_DIB` converted first, then a directly
/// published `PNG` format. The clipboard is held only to snapshot
/// the raw format bytes; the DIB decode and PNG encode run after
/// the guard drops.
pub(super) fn read_clipboard_image_png() -> ClipboardRead<Vec<u8>> {
    let png_format = png_format();
    let has_dib = format_available(u32::from(CF_DIB));
    let has_png = png_format != 0 && format_available(png_format);
    if !has_dib && !has_png {
        return ClipboardRead::Absent;
    }
    let (dib, direct_png) = {
        let Some(_guard) = open_clipboard() else {
            return ClipboardRead::Unavailable;
        };
        let mut dib = None;
        if has_dib {
            match read_format(u32::from(CF_DIB)) {
                Ok(Some(bytes)) => dib = Some(bytes),
                Ok(None) => {}
                Err(()) => return ClipboardRead::Unavailable,
            }
        }
        let mut direct_png = None;
        if has_png {
            match read_format(png_format) {
                Ok(Some(bytes)) => direct_png = Some(bytes),
                Ok(None) => {}
                Err(()) => return ClipboardRead::Unavailable,
            }
        }
        (dib, direct_png)
    };
    // The clipboard guard has dropped: convert owned bytes outside the lock.
    match image_snapshot_png(dib.as_deref(), direct_png.as_deref()) {
        Some(png) => ClipboardRead::Present(png),
        None => ClipboardRead::Absent,
    }
}

/// Publishes a `CF_HDROP` file list.
pub(super) fn write_clipboard_files(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    // Build the payload before opening: the clipboard stays locked only
    // for the empty/set pair.
    let payload = super::build_hdrop(paths);
    let Some(_guard) = open_clipboard() else {
        return false;
    };
    // SAFETY: `_guard` holds the clipboard open, which is
    // `EmptyClipboard`'s only precondition; it is called before
    // any allocation is published, so no handle ownership moves.
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    set_clipboard_data(u32::from(CF_HDROP), &payload)
}

/// Publishes PNG bytes as `CF_DIB` (decoded) and the registered
/// `"PNG"` format. Both are attempted; success means at least one
/// format reached the clipboard.
pub(super) fn write_clipboard_png(png: &[u8]) -> bool {
    if png.is_empty() {
        return false;
    }
    let format = png_format();
    if format == 0 {
        return false;
    }
    // Decode before opening: the clipboard lock only covers the publication.
    let dib = super::png_to_dib(png);
    let Some(_guard) = open_clipboard() else {
        return false;
    };
    // SAFETY: `_guard` holds the clipboard open, which is
    // `EmptyClipboard`'s only precondition; it is called before
    // `set_clipboard_data` publishes any allocation below.
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    let mut published = false;
    if let Some(dib) = &dib {
        published = set_clipboard_data(u32::from(CF_DIB), dib) || published;
    }
    published = set_clipboard_data(format, png) || published;
    published
}
