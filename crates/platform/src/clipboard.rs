//! Host clipboard access for file lists and images.
//!
//! Reading and writing file lists goes through the `CF_HDROP` format.
//! Images travel as PNG bytes at this layer's boundary: reading decodes a
//! 32bpp `BI_RGB` or `BI_BITFIELDS` `CF_DIB` into PNG (pure `dib_to_png`
//! encoder backed by the `image` crate's PNG encoder), falling back to a
//! directly published
//! `PNG` format;
//! writing publishes **both** a bottom-up 32bpp `CF_DIB` built from the
//! decoded PNG (`png_to_dib`) and the registered `"PNG"` format, so
//! DIB-only applications and PNG-aware ones both see the image. When the
//! PNG cannot be decoded, writing falls back to the `PNG` format alone.
//!
//! All Win32 clipboard calls live in the Windows-only inner module; the
//! pure helpers (`build_hdrop`, `parse_hdrop`, `dib_to_png`,
//! `rgba_to_dib`) work on every platform so they are unit-tested in
//! Linux CI too.
//!
//! Linux status: there is no file-based clipboard, so the Linux entry
//! points shell out to the bundled `reims-clip-tool` helper beside the
//! launcher (it owns the X11 side natively and delegates to
//! `wl-copy`/`wl-paste` on Wayland), with the pure `text/uri-list`
//! codecs in `linux_clipboard` below. This file is
//! deliberately allowlisted in the architecture spawn ratchet for
//! exactly that; the Windows paths spawn nothing. When the helper is
//! absent (headless, WSL) or fails, the entry points keep the old stub
//! answers (`None` / `false`), so the app's staging fallback is
//! unchanged: guest files land in a folder the user can open.
//! `clipboard_sequence()` on Linux has no pollable compositor counter
//! to read, so when the helper answers it derives a content
//! fingerprint instead (one targets query plus at most one content
//! read, both bounded — see [`clipboard_sequence`]); the app's
//! sequence-gated typed host-capture loop therefore fires on Linux
//! exactly when the helper answers, and stays dormant (sequence 0)
//! when it does not. Guest-to-host writes need no sequence and work
//! whenever the helper is present.

use std::path::PathBuf;

/// Returns the clipboard change counter.
///
/// Wrapping values are fine: callers compare for inequality, not order.
/// Returns 0 when the counter is unavailable or off Windows: 0 is
/// the "unknown/disabled" sentinel and callers skip the capture round
/// at 0 (the app's typed host-capture loop compares for inequality
/// only, so any nonzero value, wrapping included, works).
///
/// On Linux there is no pollable selection-owner counter (ownership
/// lives in the compositor / the clipboard helper process), so when the
/// bundled helper answers (it delegates to the session's `wl-paste` on
/// Wayland) this derives a content fingerprint instead: one targets
/// query plus, only in the branch the targets select, one bounded
/// content read (the `text/uri-list` or text payload, or the
/// `image/png` bytes for an image-only selection), hashed by the pure
/// FNV-1a fingerprint in `linux_clipboard`. An absent or failing helper
/// yields 0 for this tick — there is no next tool to try, so the caller
/// simply retries next tick; a helper that answers is
/// authoritative. An empty target list, or any failed/timed-out
/// content read after an answered targets probe, also yields 0. The
/// fingerprint stays nonzero whenever the helper answers with a
/// nonempty selection, and because it is content-derived
/// it is stable across polls of an unchanged selection — including
/// right after this crate's own guest-to-host writes, which is what
/// the app's echo guard relies on. Remaining limits: a selection
/// offering both text and image is fingerprinted by its text alone
/// (an image-only change beside unchanged text is invisible), and a
/// text selection is transferred whole on every poll just to be
/// hashed, so very large clipboard text costs a full read per tick.
pub fn clipboard_sequence() -> u32 {
    #[cfg(windows)]
    {
        windows_impl::clipboard_sequence()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::clipboard_sequence()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        0
    }
}

/// Reads the file list from the clipboard (`CF_HDROP`).
///
/// Returns `None` when no file list is present, the clipboard cannot be
/// opened, or the payload parses to no paths.
///
/// On Linux this reads `text/uri-list` via the bundled
/// `reims-clip-tool` helper (which delegates to the session's
/// `wl-paste` on Wayland); a missing helper or a failed/empty read
/// yields `None` as before. (The app's host-capture loop that would
/// call this is sequence-gated — see [`clipboard_sequence`], which
/// fingerprints the selection on Linux when the helper answers.)
pub fn read_clipboard_files() -> Option<Vec<PathBuf>> {
    #[cfg(windows)]
    {
        windows_impl::read_clipboard_files()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::read_clipboard_files()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Reads a clipboard image and re-encodes it as PNG bytes.
///
/// A 32bpp `BI_RGB` or `BI_BITFIELDS` DIB (bottom-up or top-down) is
/// converted first; when no DIB is present, a directly published `PNG`
/// format is returned as-is after a signature check. Anything else
/// yields `None`.
///
/// On Linux this reads `image/png` via the bundled `reims-clip-tool`
/// helper and applies the same PNG signature check; a missing helper
/// or bad bytes yield `None` as before.
pub fn read_clipboard_image_png() -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        windows_impl::read_clipboard_image_png()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::read_clipboard_image_png()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Publishes `paths` as a `CF_HDROP` file list on the clipboard.
///
/// Returns `false` for an empty list, when the clipboard cannot be
/// opened, or when allocation or publication fails.
///
/// On Linux this publishes `text/uri-list` via the bundled
/// `reims-clip-tool` helper; when it is absent or the write fails,
/// `false`, so the app falls back to staging the files in a folder
/// (the payload the guest sent is already on disk there).
pub fn write_clipboard_files(paths: &[PathBuf]) -> bool {
    #[cfg(windows)]
    {
        windows_impl::write_clipboard_files(paths)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::write_clipboard_files(paths)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = paths;
        false
    }
}

/// Publishes PNG bytes as both a `CF_DIB` and the registered `"PNG"`
/// clipboard format, so DIB-only applications see the image too.
///
/// The DIB is built by decoding the PNG (`png_to_dib`, with explicit
/// decoder limits); when decoding fails, publication continues with the
/// `PNG` format alone. Returns `true` when at least one format was
/// published; `false` for empty input, when the clipboard cannot be
/// opened, or when every publication fails. Off Windows always `false`
/// on non-Linux platforms; on Linux this publishes `image/png` via the
/// bundled `reims-clip-tool` helper.
pub fn write_clipboard_png(png: &[u8]) -> bool {
    #[cfg(windows)]
    {
        windows_impl::write_clipboard_png(png)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::write_clipboard_png(png)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = png;
        false
    }
}

// Windows clipboard codecs. The Linux backend transfers `text/uri-list` and
// PNG as-is, so these are only reachable on Windows - except in tests, which
// exercise them on every OS. Gating on `test` keeps the Linux library free of
// dead code while the cross-platform unit tests keep running.
#[cfg(any(windows, test))]
/// Size of a `DROPFILES` header (the `pFiles` payload offset used here).
const HDROP_HEADER_SIZE: usize = 20;

#[cfg(any(windows, test))]
/// Builds a `CF_HDROP` (`DROPFILES`) payload for `paths`.
///
/// Layout: a 20-byte header (`pFiles = 20`, point 0,0, `fNC = 0`,
/// `fWide = 1`) followed by each path as null-terminated UTF-16LE and a
/// final extra null, so the list is double-null terminated. An empty
/// slice produces the header plus one terminating null wide character.
pub(crate) fn build_hdrop(paths: &[PathBuf]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HDROP_HEADER_SIZE);
    bytes.extend_from_slice(&u32::try_from(HDROP_HEADER_SIZE).unwrap_or(20).to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    for path in paths {
        for unit in path.to_string_lossy().encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

#[cfg(any(windows, test))]
/// Parses a `CF_HDROP` (`DROPFILES`) payload back into paths.
///
/// Pure inverse of `build_hdrop`, tolerant in two ways: an ANSI payload
/// (`fWide = 0`) is decoded as lossy UTF-8 bytes, and a missing final
/// double-null still yields the paths present. Payloads shorter than the
/// header, or with a payload offset outside the buffer, yield an empty
/// vector.
pub(crate) fn parse_hdrop(bytes: &[u8]) -> Vec<PathBuf> {
    if bytes.len() < HDROP_HEADER_SIZE {
        return Vec::new();
    }
    let offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if offset < HDROP_HEADER_SIZE || offset > bytes.len() {
        return Vec::new();
    }
    let wide = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) != 0;
    let payload = &bytes[offset..];
    let mut paths = Vec::new();
    if wide {
        let mut current: Vec<u16> = Vec::new();
        for unit in payload.as_chunks::<2>().0 {
            let value = u16::from_le_bytes([unit[0], unit[1]]);
            if value == 0 {
                if current.is_empty() {
                    break;
                }
                paths.push(PathBuf::from(String::from_utf16_lossy(&current)));
                current.clear();
            } else {
                current.push(value);
            }
        }
        if !current.is_empty() {
            paths.push(PathBuf::from(String::from_utf16_lossy(&current)));
        }
    } else {
        for piece in payload.split(|byte| *byte == 0) {
            if piece.is_empty() {
                break;
            }
            paths.push(PathBuf::from(String::from_utf8_lossy(piece).into_owned()));
        }
    }
    paths
}

#[cfg(any(windows, test))]
/// Encodes BGRA pixels as PNG bytes.
///
/// Pure encoder used for clipboard DIBs: `bgra` holds 32bpp pixels in
/// `B, G, R, A` byte order, rows bottom-up unless `top_down` is set.
/// Returns `None` for zero dimensions or a buffer shorter than
/// `width * height * 4`. Encoding goes through the `image` crate (the
/// same dependency that decodes guest PNGs) instead of a hand-rolled
/// stored-block writer.
pub(crate) fn dib_to_png(width: u32, height: u32, top_down: bool, bgra: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if bgra.len() < expected {
        return None;
    }
    let row_bytes = (width as usize).checked_mul(4)?;
    let mut rgba = Vec::with_capacity(expected);
    for row in 0..height {
        let source_row = if top_down { row } else { height - 1 - row };
        let start = (source_row as usize).checked_mul(row_bytes)?;
        let source = bgra.get(start..start.checked_add(row_bytes)?)?;
        for pixel in source.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    let image = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

#[cfg(any(windows, test))]
/// Decodes PNG bytes into a bottom-up 32bpp `BI_RGB` DIB payload
/// (`BITMAPINFOHEADER` plus BGRA pixels) for `CF_DIB` publication.
///
/// Decoding runs with explicit limits (16k×16k pixels, 256 MiB decoded)
/// because the bytes come from the guest. Returns `None` for undecodable
/// input or dimensions that cannot be represented in a DIB header.
pub(crate) fn png_to_dib(png: &[u8]) -> Option<Vec<u8>> {
    use std::io::Cursor;

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let rgba = decoded.to_rgba8();
    rgba_to_dib(rgba.width(), rgba.height(), rgba.as_raw())
}

#[cfg(any(windows, test))]
/// Builds a bottom-up 32bpp `BI_RGB` DIB payload from top-down RGBA
/// pixels (inverse of `dib_to_png`'s pixel handling).
///
/// Returns `None` for zero dimensions, dimensions that overflow `i32`
/// or the checked pixel count, or a buffer shorter than
/// `width * height * 4`.
pub(crate) fn rgba_to_dib(width: u32, height: u32, rgba_top_down: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let width_i32 = i32::try_from(width).ok()?;
    let height_i32 = i32::try_from(height).ok()?;
    let width_usize = width as usize;
    let row_bytes = width_usize.checked_mul(4)?;
    let expected = row_bytes.checked_mul(height as usize)?;
    if rgba_top_down.len() < expected {
        return None;
    }
    let mut dib = Vec::with_capacity(40 + expected);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&width_i32.to_le_bytes());
    // Positive height: bottom-up. 32bpp rows need no padding.
    dib.extend_from_slice(&height_i32.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    // `sizeImage` is informational for BI_RGB; saturate instead of wrapping.
    dib.extend_from_slice(&u32::try_from(expected).unwrap_or(u32::MAX).to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    for row in (0..height).rev() {
        let start = (row as usize).checked_mul(row_bytes)?;
        let source = rgba_top_down.get(start..start.checked_add(row_bytes)?)?;
        for pixel in source.as_chunks::<4>().0 {
            dib.push(pixel[2]);
            dib.push(pixel[1]);
            dib.push(pixel[0]);
            dib.push(pixel[3]);
        }
    }
    Some(dib)
}

#[cfg(any(windows, test))]
/// Reads one little-endian `u32` at `offset`, or `None` when the slice
/// does not hold all four bytes.
fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(any(windows, test))]
/// The shift of a pure 8-bit channel mask (`0xFF << shift` covering
/// exactly bits `shift..shift + 8`), or `None` for a zero, wider,
/// narrower, or non-contiguous mask.
fn mask_shift(mask: u32) -> Option<u32> {
    if mask == 0 {
        return None;
    }
    let shift = mask.trailing_zeros();
    if shift > 24 || (mask >> shift) != 0xFF {
        return None;
    }
    Some(shift)
}

#[cfg(any(windows, test))]
/// Parses a 32bpp `CF_DIB` payload (`BITMAPINFOHEADER`-family header
/// plus pixels) into PNG bytes.
///
/// `BI_RGB` (compression 0) keeps the historical behaviour: pixels
/// start at `header_size` and are passed to `dib_to_png` as-is
/// (implicit BGRA order, fourth byte taken as alpha).
///
/// `BI_BITFIELDS` (compression 3, e.g. .NET WinForms
/// `Clipboard.SetImage`, which publishes a 40-byte `CF_DIB` and a
/// 124-byte `CF_DIBV5` with compression 3) carries explicit RGB(A)
/// masks. For a 40-byte header the three masks sit immediately after
/// the header (offsets 40, 44, 48) and pixels start at offset 52; for
/// a header of 52 bytes or more (including `BITMAPV5HEADER`, 124
/// bytes) the masks live inside the header at those same offsets (the
/// alpha mask at 52 when the header is at least 56 bytes) and pixels
/// start at `header_size`. A header size between 41 and 51 cannot
/// locate the masks, so it is rejected. A missing or zero alpha mask
/// means opaque.
///
/// Masks must be pure contiguous 8-bit fields (`0xFF << shift`); a
/// zero, non-8-bit, or overlapping channel mask yields `None`. The
/// standard BGRA masks (R `0x00FF0000`, G `0x0000FF00`, B
/// `0x000000FF`, alpha `0xFF000000` or absent) take the fast path and
/// feed `dib_to_png` untouched; any other arrangement is repacked
/// channel-by-channel from the masks into BGRA before encoding.
pub(crate) fn dib_bytes_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header_size < 40 || header_size > bytes.len() {
        return None;
    }
    let width_raw = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let height_raw = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let bit_count = u16::from_le_bytes([bytes[14], bytes[15]]);
    let compression = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if width_raw <= 0
        || height_raw == 0
        || bit_count != 32
        || (compression != 0 && compression != 3)
    {
        return None;
    }
    let width = u32::try_from(width_raw).ok()?;
    let height = u32::try_from(height_raw.checked_abs()?).ok()?;
    let top_down = height_raw < 0;
    if compression == 0 {
        return dib_to_png(width, height, top_down, &bytes[header_size..]);
    }
    // BI_BITFIELDS: locate the masks and the pixel array.
    let (pixels_offset, red_mask, green_mask, blue_mask, alpha_mask) = if header_size == 40 {
        // Pixels start right after the three masks; a payload
        // shorter than offset 52 fails in the `read_u32_le` calls
        // below. Alpha is implied opaque (three masks only).
        (
            52,
            read_u32_le(bytes, 40)?,
            read_u32_le(bytes, 44)?,
            read_u32_le(bytes, 48)?,
            None,
        )
    } else if header_size >= 52 {
        // Masks inside the header; a fourth (alpha) mask is
        // present only when the header is large enough to hold it
        // (BITMAPV4HEADER/V5HEADER: alpha at offset 52).
        let alpha_mask = if header_size >= 56 {
            Some(read_u32_le(bytes, 52)?)
        } else {
            None
        };
        (
            header_size,
            read_u32_le(bytes, 40)?,
            read_u32_le(bytes, 44)?,
            read_u32_le(bytes, 48)?,
            alpha_mask,
        )
    } else {
        // 41..=51: the masks fit neither after a 40-byte header
        // nor inside the declared header.
        return None;
    };
    let red_shift = mask_shift(red_mask)?;
    let green_shift = mask_shift(green_mask)?;
    let blue_shift = mask_shift(blue_mask)?;
    // A present-but-zero alpha mask (common for V5) means "unused":
    // treat the channel as opaque instead of rejecting the DIB.
    let alpha_shift = match alpha_mask {
        Some(0) | None => None,
        Some(mask) => Some(mask_shift(mask)?),
    };
    if red_shift == green_shift
        || red_shift == blue_shift
        || green_shift == blue_shift
        || alpha_shift
            .is_some_and(|shift| shift == red_shift || shift == green_shift || shift == blue_shift)
    {
        return None;
    }
    let is_standard_bgra = red_mask == 0x00FF_0000
        && green_mask == 0x0000_FF00
        && blue_mask == 0x0000_00FF
        && matches!(alpha_mask, None | Some(0) | Some(0xFF00_0000));
    if is_standard_bgra {
        return dib_to_png(width, height, top_down, bytes.get(pixels_offset..)?);
    }
    // Generic repack: extract each channel through its mask and emit
    // BGRA bytes for `dib_to_png`.
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let pixel_bytes = bytes.get(pixels_offset..pixels_offset.checked_add(expected)?)?;
    let mut bgra = Vec::with_capacity(expected);
    for chunk in pixel_bytes.as_chunks::<4>().0 {
        let pixel = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let extract =
            |mask: u32, shift: u32| -> u8 { u8::try_from((pixel & mask) >> shift).unwrap_or(0) };
        bgra.push(extract(blue_mask, blue_shift));
        bgra.push(extract(green_mask, green_shift));
        bgra.push(extract(red_mask, red_shift));
        bgra.push(match alpha_shift {
            Some(shift) => extract(alpha_mask.unwrap_or(0), shift),
            None => 0xFF,
        });
    }
    dib_to_png(width, height, top_down, &bgra)
}

/// Pure `text/uri-list` codecs for the Linux clipboard path: `linux_impl`
/// encodes writes and decodes reads with these two functions. They are
/// pure (no tool invocation) so they stay unit-tested on every platform.
/// Image transfer needs no codec work beyond a PNG signature check.
#[cfg(any(target_os = "linux", test))]
mod linux_clipboard {
    use std::path::PathBuf;

    /// Builds a `text/uri-list` payload: one `file://` URI per line,
    /// CRLF-terminated, each path percent-encoded except unreserved
    /// characters, `/`, and `:`. Absolute paths yield `file:///...`
    /// URIs (the app's staged clipboard paths are absolute); relative
    /// paths are encoded as given and will not round-trip (the parser
    /// treats a non-`/` URI authority as a remote host and skips it).
    pub(crate) fn build_text_uri_list(paths: &[PathBuf]) -> String {
        let mut payload = String::new();
        for path in paths {
            payload.push_str("file://");
            payload.push_str(&percent_encode_path(&path.to_string_lossy()));
            payload.push_str("\r\n");
        }
        payload
    }

    /// Parses a `text/uri-list` payload back into paths.
    ///
    /// Lines may end in LF or CRLF; blank lines and `#` comment lines
    /// are skipped, per the `text/uri-list` format. Only `file://` URIs
    /// with an empty or `localhost` authority become paths — a remote
    /// authority (`file://nas/share`) is not a local path and is
    /// skipped, as is any non-URI line (plain-text clipboard content).
    /// Percent-escapes are decoded as UTF-8 (lossy); an invalid escape
    /// (`%zz`, trailing `%`) is kept literal rather than dropping the
    /// line.
    pub(crate) fn parse_text_uri_list(text: &str) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(prefix) = line.get(..7) else {
                continue;
            };
            if !prefix.eq_ignore_ascii_case("file://") {
                continue;
            }
            let rest = &line[7..];
            let path = if let Some(stripped) = rest.strip_prefix("localhost/") {
                format!("/{stripped}")
            } else if rest.starts_with('/') {
                rest.to_owned()
            } else {
                continue;
            };
            paths.push(PathBuf::from(percent_decode(&path)));
        }
        paths
    }

    /// Splits a targets listing (one target per line) into target names:
    /// target per line, and whitespace-splitting also tolerates
    /// space-separated listings and lossy non-UTF8 bytes.
    pub(crate) fn parse_clipboard_targets(bytes: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(bytes)
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect()
    }

    /// Text targets tried, in order, for the sequence fingerprint's
    /// content read.
    ///
    /// Must stay a subset of reims-clip-tool's `TEXT_ALIASES`
    /// (`crates/clip-tool/src/targets.rs`) — the helper refuses
    /// targets it does not advertise, which would silently zero the
    /// sequence fingerprint. This crate deliberately takes no
    /// dependency on the clip-tool crate to pin that (align-and-pin:
    /// the list is spelled here and there, and the subset relation
    /// is by inspection — currently the two lists are equal).
    /// Asymmetry: the helper's `is_text_mime` also treats
    /// `compound_text` as text, but `compound_text` is in neither
    /// `TEXT_ALIASES` nor this list — a helper-owned `compound_text`
    /// payload still advertises these aliases alongside it (so the
    /// read finds one), while a foreign selection offering only
    /// `compound_text` has none to read here and is fingerprinted by
    /// its targets alone.
    pub(crate) const TEXT_READ_PREFERENCE: [&str; 4] = [
        "UTF8_STRING",
        "STRING",
        "text/plain",
        "text/plain;charset=utf-8",
    ];

    /// Which payload (if any) the sequence probe reads second, from
    /// the targets listing alone. See [`choose_sequence_read`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum SeqRead {
        /// No targets: the selection is empty (sequence 0).
        Empty,
        /// Read this text target's bytes (`text/uri-list` first,
        /// then [`TEXT_READ_PREFERENCE`] in order).
        Text(&'static str),
        /// Image-only selection: read `image/png` (presence alone
        /// would miss a same-targets image swap).
        ImagePng,
        /// Neither text nor image: fingerprint the targets alone.
        TargetsOnly,
    }

    /// Chooses the sequence probe's second read from `targets`:
    /// `text/uri-list` beats every text alias; otherwise the first
    /// [`TEXT_READ_PREFERENCE`] entry the selection offers
    /// (case-insensitive) wins, regardless of listing order; an
    /// image-only selection reads `image/png`; anything else is
    /// fingerprinted by its targets alone. Pure over the listing so
    /// every permutation is table-tested on any host.
    ///
    /// GAP-10 note: [`TEXT_READ_PREFERENCE`] must stay a subset of
    /// the clip-tool crate's `TEXT_ALIASES`
    /// (`crates/clip-tool/src/targets.rs`) — see the constant's docs.
    /// No dependency is taken on that crate to pin it.
    pub(crate) fn choose_sequence_read(targets: &[String]) -> SeqRead {
        if targets.is_empty() {
            return SeqRead::Empty;
        }
        let offers = |name: &str| {
            targets
                .iter()
                .any(|target| target.eq_ignore_ascii_case(name))
        };
        if offers("text/uri-list") {
            SeqRead::Text("text/uri-list")
        } else if let Some(name) = TEXT_READ_PREFERENCE
            .iter()
            .find(|name| offers(name))
            .copied()
        {
            SeqRead::Text(name)
        } else if offers("image/png") {
            SeqRead::ImagePng
        } else {
            SeqRead::TargetsOnly
        }
    }

    /// One FNV-1a step sequence over `bytes`, continuing `state`: the shared
    /// core implementation, re-exported under the name this module used.
    use reims_core::units::fnv1a_update;

    /// Folds a 64-bit hash to the 32-bit sequence space, mapping the
    /// 0 outcome to 1: 0 is the callers' "unavailable/disabled"
    /// sentinel and must never be produced for a present selection.
    pub(crate) fn fold_sequence_hash(hash: u64) -> u32 {
        let folded = u32::try_from(((hash >> 32) ^ hash) & 0xFFFF_FFFF).unwrap_or(0);
        if folded == 0 { 1 } else { folded }
    }

    /// Content fingerprint used as the Linux clipboard sequence.
    ///
    /// Deterministic FNV-1a (fixed seed — `DefaultHasher` randomizes
    /// its keys per instance, which would change the fingerprint on
    /// every poll) over a version tag, the sorted target names, and
    /// whichever payload is supplied, each section length-prefixed
    /// and tag-separated so byte boundaries cannot alias
    /// (`"ab" + "c"` never hashes as `"a" + "bc"`). Sorting targets
    /// keeps the fingerprint stable if a tool lists the same
    /// selection's targets in a different order. This is change
    /// detection, not a security hash: collisions only cost a missed
    /// or spurious capture round, never data.
    pub(crate) fn sequence_fingerprint(
        targets: &[String],
        text: Option<&[u8]>,
        image: Option<&[u8]>,
    ) -> u32 {
        let mut state = 0xcbf2_9ce4_8422_2325u64;
        state = fnv1a_update(state, b"reims-clipboard-sequence-v1");
        let mut sorted: Vec<&str> = targets.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        state = fnv1a_update(state, &(sorted.len() as u64).to_le_bytes());
        for target in sorted {
            state = fnv1a_update(state, target.as_bytes());
            state = fnv1a_update(state, &[0xff]);
        }
        for (tag, payload) in [(b'T', text), (b'I', image)] {
            match payload {
                Some(bytes) => {
                    state = fnv1a_update(state, &[tag, 1]);
                    state = fnv1a_update(state, &(bytes.len() as u64).to_le_bytes());
                    state = fnv1a_update(state, bytes);
                }
                None => {
                    state = fnv1a_update(state, &[tag, 0]);
                }
            }
        }
        fold_sequence_hash(state)
    }

    /// Percent-encodes every byte except unreserved characters, `/`,
    /// and `:` (the authority/path separators of a `file:` URI).
    fn percent_encode_path(path: &str) -> String {
        reims_core::units::percent_encode_path(path)
    }

    /// Decodes `%XX` escapes; invalid escapes stay literal. The decoded
    /// bytes are interpreted as UTF-8 lossily (clipboard peers are
    /// expected to send valid UTF-8 URIs).
    fn percent_decode(input: &str) -> String {
        fn hex_value(byte: u8) -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            }
        }
        let bytes = input.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%'
                && index + 2 < bytes.len()
                && let (Some(high), Some(low)) =
                    (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                decoded.push((high << 4) | low);
                index += 3;
            } else {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8_lossy(&decoded).into_owned()
    }
}

/// Resolves the bundled `reims-clip-tool` helper (the X11-native
/// clipboard tool shipped next to the launcher, so minimal X11
/// installs with no system clipboard tool at all still work):
/// `override_path` (the `REIMS_CLIP_TOOL` env override, checked by
/// the caller) wins when it is an executable file, then
/// `exe_dir/reims-clip-tool` when executable. A set-but-not-executable
/// override is ignored rather than shadowing working fallbacks.
/// Pure apart from the executable-file stat, so the precedence is
/// unit-tested on any host; [`bundled_clip_tool_path_live`] feeds it
/// the real environment and `current_exe` directory.
pub(crate) fn resolve_bundled_clip_tool(
    override_path: Option<&std::path::Path>,
    exe_dir: Option<&std::path::Path>,
) -> Option<PathBuf> {
    if let Some(path) = override_path.filter(|path| !path.as_os_str().is_empty())
        && crate::proc::is_executable_file(path)
    {
        return Some(path.to_path_buf());
    }
    let candidate = exe_dir?.join("reims-clip-tool");
    crate::proc::is_executable_file(&candidate).then_some(candidate)
}

/// The bundled `reims-clip-tool` path from the live environment: a
/// usable `REIMS_CLIP_TOOL` override wins, then `reims-clip-tool`
/// beside the current executable (see [`resolve_bundled_clip_tool`]).
/// `None` means no helper resolves.
pub(crate) fn bundled_clip_tool_path_live() -> Option<PathBuf> {
    let override_path = std::env::var_os("REIMS_CLIP_TOOL")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    resolve_bundled_clip_tool(override_path.as_deref(), exe_dir.as_deref())
}

/// Whether the bundled `reims-clip-tool` clipboard helper resolves
/// from the live environment (usable `REIMS_CLIP_TOOL` override, else
/// an executable `reims-clip-tool` beside the current executable).
/// The app's Doctor uses this exact spelling instead of mirroring
/// the resolution itself.
#[must_use]
pub fn bundled_clip_tool_resolved() -> bool {
    bundled_clip_tool_path_live().is_some()
}

/// Linux clipboard via the bundled `reims-clip-tool` helper next to
/// the current executable (override: `REIMS_CLIP_TOOL`) - it serves X11
/// and XWayland natively, delegating to `wl-copy`/`wl-paste` only on pure
/// Wayland without X11, so no system clipboard tool is required. These entry
/// points run on per-change worker threads, never the UI thread, and
/// helper resolution is a stat walk per call, so there is no cache to
/// invalidate when the helper appears mid-session. Every failure
/// (helper absent, spawn error, nonzero exit, unparsable payload)
/// degrades to the pre-tool answers (`None` / `false` / sequence 0);
/// nothing here panics.
#[cfg(target_os = "linux")]
mod linux_impl {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use reims_core::contracts::has_png_signature;

    use crate::clipboard::linux_clipboard::{
        SeqRead, build_text_uri_list, choose_sequence_read, parse_clipboard_targets,
        parse_text_uri_list, sequence_fingerprint,
    };
    use crate::proc::run_bounded;

    // PATH lookup and the bounded tool runner live in `crate::proc`:
    // the monitor probes share both, and a wedged tool must degrade to
    // the no-tool fallback instead of stalling the caller.

    /// Per-spawn budget for payload reads and writes: a healthy tool
    /// answers in milliseconds, so 10 s only ever fires on a wedged
    /// session; the caller then keeps its no-tool fallback answer.
    const PAYLOAD_TIMEOUT: Duration = Duration::from_secs(10);

    /// Per-spawn budget for sequence probes: a healthy clipboard tool
    /// answers in milliseconds, so 2 s only ever fires on a wedged
    /// session; the caller then reports sequence 0 for that tick.
    const SEQUENCE_READ_TIMEOUT: Duration = Duration::from_secs(2);

    /// The read-argument shape shared by every payload read through
    /// the helper (`-o -selection clipboard -t <target>`); writes use
    /// the same shape without `-o` (see `write_payload`).
    fn read_args(target: &str) -> [&str; 5] {
        ["-o", "-selection", "clipboard", "-t", target]
    }

    /// The targets-listing read: [`read_args`] at `TARGETS`.
    const TARGETS_ARGS: [&str; 5] = ["-o", "-selection", "clipboard", "-t", "TARGETS"];

    /// The bundled `reims-clip-tool` next to the current executable,
    /// or the executable at `REIMS_CLIP_TOOL` when that override is
    /// set (tests point it at a stub/helper build). Resolution lives
    /// in [`super::bundled_clip_tool_path_live`]; `None` means no
    /// helper is reported, so callers answer `false`/`None`/sequence 0
    /// and the app's staging fallback carries the delivery.
    pub(super) fn bundled_clip_tool() -> Option<PathBuf> {
        super::bundled_clip_tool_path_live()
    }

    /// Feeds `payload` to `tool args...` on stdin and waits for exit,
    /// bounded by `timeout`. `true` only when the payload was written
    /// completely and the tool exited successfully. The tools
    /// daemonize to own the selection, so their parent process exits
    /// promptly after consuming stdin. Tests inject a short deadline
    /// via this seam; production callers pass [`PAYLOAD_TIMEOUT`].
    pub(super) fn run_write_with_timeout(
        tool: &Path,
        args: &[&str],
        payload: &[u8],
        timeout: Duration,
    ) -> bool {
        run_bounded(tool, args, Some(payload), false, timeout)
            .is_some_and(|run| run.stdin_written && run.status.success())
    }

    /// Runs `tool args...` capturing stdout, bounded by `timeout`;
    /// `Some(bytes)` only on a successful exit. The sequence probe
    /// passes its shorter [`SEQUENCE_READ_TIMEOUT`], payload reads
    /// [`PAYLOAD_TIMEOUT`], and tests inject a short one via this seam.
    pub(super) fn run_read_with_timeout(
        tool: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Option<Vec<u8>> {
        crate::proc::run_read_bounded(tool, args, timeout)
    }

    /// Publishes `payload` under `mime` through the bundled helper.
    /// `false` when the helper is absent or the write fails; the app's
    /// staging fallback then carries the delivery.
    fn write_payload(payload: &[u8], mime: &str) -> bool {
        let Some(tool) = bundled_clip_tool() else {
            return false;
        };
        run_write_with_timeout(
            &tool,
            &["-selection", "clipboard", "-t", mime],
            payload,
            PAYLOAD_TIMEOUT,
        )
    }

    /// Reads `mime` from `tool` bounded by `timeout`: the shared
    /// [`read_args`] shape over the [`run_read_with_timeout`] seam.
    /// `None` when the read fails or times out.
    fn read_payload_with_timeout(tool: &Path, mime: &str, timeout: Duration) -> Option<Vec<u8>> {
        run_read_with_timeout(tool, &read_args(mime), timeout)
    }

    /// Reads `mime` through the bundled helper; `None` when it is
    /// absent or the read fails.
    fn read_payload(mime: &str) -> Option<Vec<u8>> {
        let tool = bundled_clip_tool()?;
        read_payload_with_timeout(&tool, mime, PAYLOAD_TIMEOUT)
    }

    /// Content-fingerprint sequence; see the public
    /// `clipboard_sequence` docs for the contract. Branch choice
    /// comes from the targets listing, so the common text/file case
    /// never transfers image bytes: the second spawn reads
    /// `image/png` only for an image-only selection, where presence
    /// alone would miss a same-targets image swap (the read is paid
    /// either way — the helper reports no length without serving the
    /// bytes — so the full bytes are hashed, not just measured).
    pub(super) fn clipboard_sequence() -> u32 {
        let Some(tool) = bundled_clip_tool() else {
            return 0;
        };
        sequence_with_tool(&tool).unwrap_or(0)
    }

    /// The helper's sequence probe: `None` when its targets listing
    /// failed, `Some(sequence)` otherwise — `Some(0)` for an
    /// answered-but-empty selection.
    fn sequence_with_tool(tool: &Path) -> Option<u32> {
        let target_bytes = run_read_with_timeout(tool, &TARGETS_ARGS, SEQUENCE_READ_TIMEOUT)?;
        let targets = parse_clipboard_targets(&target_bytes);
        // Branch choice is the pure `choose_sequence_read` table
        // (see `linux_clipboard`); a failed content read still
        // answers sequence 0 for the tick (the listing answered, so
        // the helper is authoritative; retried next tick).
        match choose_sequence_read(&targets) {
            SeqRead::Empty => Some(0),
            SeqRead::Text(target) => {
                match read_payload_with_timeout(tool, target, SEQUENCE_READ_TIMEOUT) {
                    Some(bytes) => Some(sequence_fingerprint(&targets, Some(&bytes), None)),
                    None => Some(0),
                }
            }
            SeqRead::ImagePng => {
                match read_payload_with_timeout(tool, "image/png", SEQUENCE_READ_TIMEOUT) {
                    Some(bytes) => Some(sequence_fingerprint(&targets, None, Some(&bytes))),
                    None => Some(0),
                }
            }
            SeqRead::TargetsOnly => Some(sequence_fingerprint(&targets, None, None)),
        }
    }

    /// Publishes `paths` as a `text/uri-list` file list.
    pub(super) fn write_clipboard_files(paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        let payload = build_text_uri_list(paths);
        write_payload(payload.as_bytes(), "text/uri-list")
    }

    /// Publishes PNG bytes as `image/png`.
    pub(super) fn write_clipboard_png(png: &[u8]) -> bool {
        if png.is_empty() {
            return false;
        }
        write_payload(png, "image/png")
    }

    /// Reads and parses a `text/uri-list` file list.
    pub(super) fn read_clipboard_files() -> Option<Vec<PathBuf>> {
        let bytes = read_payload("text/uri-list")?;
        let text = String::from_utf8_lossy(&bytes);
        let paths = parse_text_uri_list(&text);
        if paths.is_empty() { None } else { Some(paths) }
    }

    /// Reads a clipboard image as PNG bytes (`image/png` target),
    /// signature-checked like the Windows PNG-format path.
    pub(super) fn read_clipboard_image_png() -> Option<Vec<u8>> {
        let bytes = read_payload("image/png")?;
        if has_png_signature(&bytes) {
            Some(bytes)
        } else {
            None
        }
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 clipboard/HGLOBAL calls are confined to this module; each block carries a SAFETY invariant"
)]
mod windows_impl {
    use std::path::PathBuf;

    use reims_core::contracts::has_png_signature;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP};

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
        for attempt in 0..10 {
            // SAFETY: a null owner window is the documented
            // no-owner form of `OpenClipboard`; the `ClipboardGuard`
            // is built only when the returned BOOL is nonzero.
            let ok = unsafe { OpenClipboard(core::ptr::null_mut()) };
            if ok != 0 {
                return Some(ClipboardGuard);
            }
            if attempt + 1 < 10 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        None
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
    pub(super) fn read_clipboard_files() -> Option<Vec<PathBuf>> {
        let _guard = open_clipboard()?;
        // SAFETY: `_guard` holds the clipboard open for this whole
        // read and `CF_HDROP` is a valid format id; the returned
        // handle is borrowed (never freed here) and `read_global`
        // copies it out before the guard drops.
        let handle = unsafe { GetClipboardData(u32::from(CF_HDROP)) };
        let bytes = read_global(handle)?;
        let paths = crate::clipboard::parse_hdrop(&bytes);
        if paths.is_empty() { None } else { Some(paths) }
    }

    /// The registered `"PNG"` clipboard format id, 0 when unavailable.
    fn png_format() -> u32 {
        let format_name: Vec<u16> = "PNG".encode_utf16().chain(core::iter::once(0)).collect();
        // SAFETY: `format_name` is a NUL-terminated UTF-16 buffer
        // (`"PNG"` plus a trailing 0) owned by this frame and alive
        // for the call; the API only reads the name string.
        unsafe { RegisterClipboardFormatW(format_name.as_ptr()) }
    }

    /// Reads a clipboard image as PNG bytes: a 32bpp `BI_RGB` or
    /// `BI_BITFIELDS` `CF_DIB` converted first, then a directly
    /// published `PNG` format.
    pub(super) fn read_clipboard_image_png() -> Option<Vec<u8>> {
        let png_format = png_format();
        let _guard = open_clipboard()?;
        // SAFETY: `_guard` holds the clipboard open for this whole
        // read and `CF_DIB` is a valid format id; the borrowed handle
        // is only read via `read_global` before the guard drops.
        let dib_handle = unsafe { GetClipboardData(u32::from(CF_DIB)) };
        if let Some(bytes) = read_global(dib_handle)
            && let Some(png) = dib_bytes_to_png(&bytes)
        {
            return Some(png);
        }
        if png_format != 0 {
            // SAFETY: `png_format` is nonzero (checked above; 0 is
            // the registration-failure sentinel), the clipboard is
            // held open by `_guard`, and the borrowed handle is only
            // read via `read_global` before the guard drops.
            let handle = unsafe { GetClipboardData(png_format) };
            let bytes = read_global(handle)?;
            if has_png_signature(&bytes) {
                return Some(bytes);
            }
        }
        None
    }

    /// Parses a `BITMAPINFOHEADER`-family header plus 32bpp pixels
    /// into PNG bytes. The pure parser lives at `crate::clipboard`
    /// level (shared with the cross-platform tests); this wrapper
    /// keeps the Windows reader's entry point.
    fn dib_bytes_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
        crate::clipboard::dib_bytes_to_png(bytes)
    }

    /// Publishes a `CF_HDROP` file list.
    pub(super) fn write_clipboard_files(paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        let Some(_guard) = open_clipboard() else {
            return false;
        };
        // SAFETY: `_guard` holds the clipboard open, which is
        // `EmptyClipboard`'s only precondition; it is called before
        // any allocation is published, so no handle ownership moves.
        if unsafe { EmptyClipboard() } == 0 {
            return false;
        }
        let payload = crate::clipboard::build_hdrop(paths);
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
        let dib = crate::clipboard::png_to_dib(png);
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
}

#[cfg(test)]
mod tests;
