//! Host clipboard access for file lists and images.
//!
//! Reading and writing file lists goes through the `CF_HDROP` format.
//! Images travel as PNG bytes at this layer's boundary: reading decodes a
//! 32bpp `BI_RGB` `CF_DIB` into PNG (pure `dib_to_png` encoder backed by
//! the `image` crate's PNG encoder), falling back to a directly published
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
//! points shell out to the session's clipboard tool — `wl-copy` /
//! `wl-paste` on Wayland, `xclip` on X11 — resolved on `PATH` per call,
//! with the pure `text/uri-list` codecs in `linux_clipboard` below.
//! This file is deliberately allowlisted in the architecture spawn
//! ratchet for exactly that; the Windows paths spawn nothing. When no
//! tool exists (headless, WSL) or every tool fails, the entry points
//! keep the old stub answers (`None` / `false`), so the app's staging
//! fallback is unchanged: guest files land in a folder the user can
//! open. `clipboard_sequence()` on Linux has no pollable compositor
//! counter to read, so when a tool is present it derives a content
//! fingerprint instead (one targets query plus at most one content
//! read, both bounded — see [`clipboard_sequence`]); the app's
//! sequence-gated typed host-capture loop therefore fires on Linux
//! exactly when a tool is present, and stays dormant (sequence 0)
//! when none is. Guest-to-host writes need no sequence and work with
//! a tool present either way.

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
/// lives in the compositor / the clipboard helper process), so with a
/// clipboard tool on `PATH` this derives a content fingerprint
/// instead: one targets query (`wl-paste --list-types`, else
/// `xclip -t TARGETS`) plus, only in the branch the targets select,
/// one bounded content read (the `text/uri-list` or text payload, or
/// the `image/png` bytes for an image-only selection), hashed by the
/// pure FNV-1a fingerprint in `linux_clipboard`. At most two tool
/// spawns per call and no fall-through between tools within a call;
/// no tool, an empty target list, or any failed/timed-out read yields
/// 0 (the caller simply retries next tick). The fingerprint stays
/// nonzero whenever a tool answers, and because it is content-derived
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
/// On Linux this reads `text/uri-list` via `wl-paste`, else `xclip`,
/// when one is on `PATH`; no tool or a failed/empty read yields `None`
/// as before. (The app's host-capture loop that would call this is
/// sequence-gated — see [`clipboard_sequence`], which fingerprints the
/// selection on Linux when a tool is present.)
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
/// A 32bpp `BI_RGB` DIB (bottom-up or top-down) is converted first; when
/// no DIB is present, a directly published `PNG` format is returned
/// as-is after a signature check. Anything else yields `None`.
///
/// On Linux this reads `image/png` via `wl-paste`, else `xclip`, and
/// applies the same PNG signature check; no tool or bad bytes yield
/// `None` as before.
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
/// On Linux this publishes `text/uri-list` via `wl-copy`, else `xclip`,
/// when one is on `PATH` and exits successfully; otherwise `false`, so
/// the app falls back to staging the files in a folder (the payload
/// the guest sent is already on disk there).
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
/// on non-Linux platforms; on Linux this publishes `image/png` via
/// `wl-copy --type image/png`, else `xclip -t image/png`, when one is
/// on `PATH` and exits successfully.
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

    /// Splits a tool's targets listing (`wl-paste --list-types` or
    /// `xclip -t TARGETS`) into target names: both tools print one
    /// target per line, and whitespace-splitting also tolerates
    /// space-separated listings and lossy non-UTF8 bytes.
    pub(crate) fn parse_clipboard_targets(bytes: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(bytes)
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect()
    }

    /// One FNV-1a step sequence over `bytes`, continuing `state`.
    fn fnv1a_update(mut state: u64, bytes: &[u8]) -> u64 {
        for byte in bytes {
            state ^= u64::from(*byte);
            state = state.wrapping_mul(0x0000_0100_0000_01b3);
        }
        state
    }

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
        let mut encoded = String::with_capacity(path.len());
        for byte in path.bytes() {
            match byte {
                b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'.'
                | b'_'
                | b'~'
                | b'/'
                | b':' => {
                    encoded.push(byte as char);
                }
                _ => {
                    encoded.push_str(&format!("%{byte:02X}"));
                }
            }
        }
        encoded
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

/// Linux clipboard via the session's helper tool (`wl-copy`/`wl-paste`
/// on Wayland, `xclip` on X11), resolved on `PATH` per call — these
/// entry points run on per-change worker threads, never the UI thread,
/// and tool detection is a `PATH` stat walk, so there is no cache to
/// invalidate when tools appear mid-session. `xsel` is deliberately not
/// in the chain: it cannot publish/request a chosen MIME target the
/// way the other three can, so a uri-list/image round-trip through it
/// would be guesswork. Every failure (no tool, spawn error, nonzero
/// exit, unparsable payload) degrades to the pre-tool answers
/// (`None` / `false` / sequence 0); nothing here panics.
#[cfg(target_os = "linux")]
mod linux_impl {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use reims_core::contracts::PNG_SIGNATURE;

    use crate::clipboard::linux_clipboard::{
        build_text_uri_list, parse_clipboard_targets, parse_text_uri_list, sequence_fingerprint,
    };
    use crate::proc::{find_executable, run_bounded};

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

    /// Feeds `payload` to `tool args...` on stdin and waits for exit,
    /// bounded by [`PAYLOAD_TIMEOUT`]. `true` only when the payload was
    /// written completely and the tool exited successfully. The tools
    /// daemonize to own the selection, so their parent process exits
    /// promptly after consuming stdin.
    fn run_write(tool: &Path, args: &[&str], payload: &[u8]) -> bool {
        run_write_with_timeout(tool, args, payload, PAYLOAD_TIMEOUT)
    }

    /// [`run_write`] with an explicit deadline (tests inject a short one).
    pub(super) fn run_write_with_timeout(
        tool: &Path,
        args: &[&str],
        payload: &[u8],
        timeout: Duration,
    ) -> bool {
        run_bounded(tool, args, Some(payload), false, timeout)
            .is_some_and(|run| run.stdin_written && run.status.success())
    }

    /// Runs `tool args...` capturing stdout, bounded by
    /// [`PAYLOAD_TIMEOUT`]; `Some(bytes)` only on a successful exit.
    fn run_read(tool: &Path, args: &[&str]) -> Option<Vec<u8>> {
        run_read_with_timeout(tool, args, PAYLOAD_TIMEOUT)
    }

    /// [`run_read`] with an explicit deadline: the sequence probe keeps
    /// its shorter [`SEQUENCE_READ_TIMEOUT`], tests inject a short one.
    pub(super) fn run_read_with_timeout(
        tool: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Option<Vec<u8>> {
        crate::proc::run_read_bounded(tool, args, timeout)
    }

    /// Publishes `payload` under `mime` with the first working tool:
    /// `wl-copy` (Wayland), else `xclip` (X11). A tool that is present
    /// but fails (wrong session type, no compositor) falls through to
    /// the next one.
    fn write_payload(payload: &[u8], mime: &str) -> bool {
        if let Some(tool) = find_executable(&["wl-copy"])
            && run_write(&tool, &["--type", mime], payload)
        {
            return true;
        }
        if let Some(tool) = find_executable(&["xclip"])
            && run_write(&tool, &["-selection", "clipboard", "-t", mime], payload)
        {
            return true;
        }
        false
    }

    /// Reads `mime` with the first tool that yields output:
    /// `wl-paste` (Wayland), else `xclip -o` (X11).
    fn read_payload(mime: &str) -> Option<Vec<u8>> {
        if let Some(tool) = find_executable(&["wl-paste"])
            && let Some(bytes) = run_read(&tool, &["-t", mime])
        {
            return Some(bytes);
        }
        let tool = find_executable(&["xclip"])?;
        run_read(&tool, &["-o", "-selection", "clipboard", "-t", mime])
    }

    /// Whether the sequence probe should try `xclip` before `wl-paste`:
    /// an X11 session (`DISPLAY` set, no `WAYLAND_DISPLAY`) can have
    /// `wl-clipboard` installed but unusable, and preferring it there
    /// pinned the sequence at 0 forever even though `xclip` worked.
    /// Pure, so the session mapping is tested on any host.
    pub(super) fn xclip_first(wayland_display: bool, display: bool) -> bool {
        display && !wayland_display
    }

    /// The paste tools a sequence probe may talk to, in preference
    /// order for the current session. A tool whose targets probe
    /// *fails* (wrong session type, no compositor) falls through to
    /// the next one within the same tick, exactly like the read/write
    /// paths; a tool that answers — even with an empty target list —
    /// is authoritative and ends the probe.
    enum PasteTool {
        Wayland(PathBuf),
        Xclip(PathBuf),
    }

    impl PasteTool {
        fn find_ordered() -> Vec<Self> {
            let wayland = find_executable(&["wl-paste"]).map(Self::Wayland);
            let xclip = find_executable(&["xclip"]).map(Self::Xclip);
            let first_xclip = xclip_first(
                std::env::var_os("WAYLAND_DISPLAY").is_some(),
                std::env::var_os("DISPLAY").is_some(),
            );
            let mut tools = Vec::with_capacity(2);
            if first_xclip {
                tools.extend(xclip);
                tools.extend(wayland);
            } else {
                tools.extend(wayland);
                tools.extend(xclip);
            }
            tools
        }

        fn tool(&self) -> &Path {
            match self {
                Self::Wayland(path) | Self::Xclip(path) => path,
            }
        }

        fn targets_args(&self) -> &'static [&'static str] {
            match self {
                Self::Wayland(_) => &["--list-types"],
                Self::Xclip(_) => &["-o", "-selection", "clipboard", "-t", "TARGETS"],
            }
        }

        fn read_args(&self, target: &'static str) -> Vec<&'static str> {
            match self {
                Self::Wayland(_) => vec!["-t", target],
                Self::Xclip(_) => vec!["-o", "-selection", "clipboard", "-t", target],
            }
        }
    }

    /// Content-fingerprint sequence; see the public
    /// `clipboard_sequence` docs for the contract. Branch choice
    /// comes from the targets listing, so the common text/file case
    /// never transfers image bytes: the second spawn reads
    /// `image/png` only for an image-only selection, where presence
    /// alone would miss a same-targets image swap (the read is paid
    /// either way — no tool reports a length without serving the
    /// bytes — so the full bytes are hashed, not just measured).
    pub(super) fn clipboard_sequence() -> u32 {
        // First tool (in session preference order) whose targets probe
        // answers wins; a failed probe falls through to the next tool
        // in the same tick instead of pinning the sequence at 0 until
        // the tool disappears from PATH.
        for tool in PasteTool::find_ordered() {
            if let Some(sequence) = sequence_with_tool(&tool) {
                return sequence;
            }
        }
        0
    }

    /// One tool's sequence probe: `None` when its targets listing
    /// failed (the caller tries the next tool), `Some(sequence)`
    /// otherwise — `Some(0)` for an answered-but-empty selection.
    fn sequence_with_tool(tool: &PasteTool) -> Option<u32> {
        let target_bytes =
            run_read_with_timeout(tool.tool(), tool.targets_args(), SEQUENCE_READ_TIMEOUT)?;
        let targets = parse_clipboard_targets(&target_bytes);
        if targets.is_empty() {
            return Some(0);
        }
        let offers = |name: &str| {
            targets
                .iter()
                .any(|target| target.eq_ignore_ascii_case(name))
        };
        const TEXT_READ_PREFERENCE: [&str; 4] = [
            "UTF8_STRING",
            "STRING",
            "text/plain",
            "text/plain;charset=utf-8",
        ];
        let read_target: Option<&'static str> = if offers("text/uri-list") {
            Some("text/uri-list")
        } else {
            TEXT_READ_PREFERENCE
                .iter()
                .find(|name| offers(name))
                .copied()
        };
        if let Some(target) = read_target {
            return match run_read_with_timeout(
                tool.tool(),
                &tool.read_args(target),
                SEQUENCE_READ_TIMEOUT,
            ) {
                Some(bytes) => Some(sequence_fingerprint(&targets, Some(&bytes), None)),
                // The targets listing answered, so this tool is the
                // session's tool; a failed content read is sequence 0
                // for the tick, not a reason to try the other tool.
                None => Some(0),
            };
        }
        if offers("image/png") {
            return match run_read_with_timeout(
                tool.tool(),
                &tool.read_args("image/png"),
                SEQUENCE_READ_TIMEOUT,
            ) {
                Some(bytes) => Some(sequence_fingerprint(&targets, None, Some(&bytes))),
                None => Some(0),
            };
        }
        Some(sequence_fingerprint(&targets, None, None))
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
        if bytes.len() >= PNG_SIGNATURE.len() && bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE {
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

    use reims_core::contracts::PNG_SIGNATURE;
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

    /// Reads a clipboard image as PNG bytes: a 32bpp `BI_RGB` `CF_DIB`
    /// converted first, then a directly published `PNG` format.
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
            if bytes.len() >= PNG_SIGNATURE.len() && bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE {
                return Some(bytes);
            }
        }
        None
    }

    /// Parses a `BITMAPINFOHEADER` plus 32bpp pixels into PNG bytes.
    fn dib_bytes_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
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
        if width_raw <= 0 || height_raw == 0 || bit_count != 32 || compression != 0 {
            return None;
        }
        let width = u32::try_from(width_raw).ok()?;
        let height = u32::try_from(height_raw.checked_abs()?).ok()?;
        let top_down = height_raw < 0;
        crate::clipboard::dib_to_png(width, height, top_down, &bytes[header_size..])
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
mod tests {
    use std::path::PathBuf;

    use proptest::prelude::*;

    use super::linux_clipboard::{
        build_text_uri_list, fold_sequence_hash, parse_clipboard_targets, parse_text_uri_list,
        sequence_fingerprint,
    };
    use super::{build_hdrop, dib_to_png, parse_hdrop};

    #[test]
    fn hdrop_round_trip_including_unicode() {
        let paths = vec![
            PathBuf::from(r"C:\plain\a.txt"),
            PathBuf::from("C:\\café\\文件-😀.png"),
            PathBuf::from(r"D:\spaces in name\b.bin"),
        ];
        let bytes = build_hdrop(&paths);
        assert_eq!(bytes.len() % 2, 0);
        assert_eq!(
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            20
        );
        assert_eq!(
            u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            1
        );
        assert_eq!(parse_hdrop(&bytes), paths);
    }

    #[test]
    fn hdrop_empty_list_round_trip() {
        let bytes = build_hdrop(&[]);
        assert_eq!(bytes.len(), 22);
        assert!(parse_hdrop(&bytes).is_empty());
    }

    #[test]
    fn hdrop_parses_ansi_payload() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&20u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"C:\\ansi\\one.txt");
        bytes.push(0);
        bytes.extend_from_slice(b"C:\\ansi\\two.txt");
        bytes.extend_from_slice(&[0, 0]);
        assert_eq!(
            parse_hdrop(&bytes),
            vec![
                PathBuf::from(r"C:\ansi\one.txt"),
                PathBuf::from(r"C:\ansi\two.txt"),
            ]
        );
    }

    #[test]
    fn hdrop_invalid_inputs_are_empty() {
        assert!(parse_hdrop(&[]).is_empty());
        assert!(parse_hdrop(&[1, 2, 3]).is_empty());
        let mut bad_offset = build_hdrop(&[PathBuf::from("x")]);
        bad_offset[0..4].copy_from_slice(&10_000u32.to_le_bytes());
        assert!(parse_hdrop(&bad_offset).is_empty());
    }

    #[test]
    fn dib_to_png_structure_and_bottom_up_order() {
        // Bottom row first in the DIB: red, green. Top row: blue, white.
        // Pixels are BGRA.
        let bgra: [u8; 16] = [
            0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let png = dib_to_png(2, 2, false, &bgra);
        let Some(png) = png else {
            panic!("expected PNG output");
        };
        assert_eq!(
            &png[0..8],
            &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
        );
        let decoded = image::load_from_memory(&png).expect("decodable PNG");
        assert_eq!((decoded.width(), decoded.height()), (2, 2));
        // Top row first in the PNG: blue, white, then red, green (RGBA).
        assert_eq!(
            decoded.to_rgba8().as_raw().as_slice(),
            &[
                0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255
            ]
        );
    }

    #[test]
    fn dib_to_png_top_down_order() {
        let bgra: [u8; 8] = [10, 20, 30, 40, 50, 60, 70, 80];
        let png = dib_to_png(1, 2, true, &bgra);
        let Some(png) = png else {
            panic!("expected PNG output");
        };
        let decoded = image::load_from_memory(&png).expect("decodable PNG");
        assert_eq!(
            decoded.to_rgba8().as_raw().as_slice(),
            &[30, 20, 10, 40, 70, 60, 50, 80]
        );
    }
    #[test]
    fn dib_to_png_rejects_invalid_inputs() {
        assert!(dib_to_png(0, 2, false, &[0; 16]).is_none());
        assert!(dib_to_png(2, 0, false, &[0; 16]).is_none());
        assert!(dib_to_png(2, 2, false, &[0; 12]).is_none());
        assert!(dib_to_png(u32::MAX, u32::MAX, false, &[0; 4]).is_none());
    }

    #[test]
    fn rgba_to_dib_builds_a_bottom_up_header_and_pixels() {
        use super::{png_to_dib, rgba_to_dib};
        // Top-down RGBA: red, green / blue, white.
        let rgba: [u8; 16] = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let dib = rgba_to_dib(2, 2, &rgba).expect("dib");
        assert_eq!(u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]), 40);
        assert_eq!(i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]), 2);
        assert_eq!(i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]), 2);
        assert_eq!(u16::from_le_bytes([dib[12], dib[13]]), 1);
        assert_eq!(u16::from_le_bytes([dib[14], dib[15]]), 32);
        assert_eq!(u32::from_le_bytes([dib[20], dib[21], dib[22], dib[23]]), 16);
        // Bottom row first, BGRA: blue, white, then red, green.
        assert_eq!(
            &dib[40..],
            &[
                255, 0, 0, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255,
            ]
        );
        // And the DIB converts back to a PNG with the original pixels.
        let png = dib_to_png(2, 2, false, &dib[40..]).expect("png");
        let back = png_to_dib(&png).expect("round-tripped dib");
        assert_eq!(back, dib);

        assert!(rgba_to_dib(0, 2, &rgba).is_none());
        assert!(rgba_to_dib(2, 2, &[0; 8]).is_none());
        assert!(png_to_dib(b"not a png").is_none());
        assert!(png_to_dib(&[]).is_none());
    }

    #[test]
    fn uri_list_round_trip_unicode_spaces_and_specials() {
        let paths = vec![
            PathBuf::from("/home/user/My Docs/café.txt"),
            PathBuf::from("/tmp/a#b?.png"),
            PathBuf::from("/plain/file.bin"),
        ];
        let payload = build_text_uri_list(&paths);
        assert_eq!(parse_text_uri_list(&payload), paths);
        assert!(payload.starts_with("file:///home/user/My%20Docs/"));
        assert!(payload.contains("%23"));
        assert!(payload.ends_with("\r\n"));
        assert_eq!(build_text_uri_list(&[]), "");
    }

    #[test]
    fn uri_list_parses_crlf_comments_blanks_and_localhost() {
        let text = "# comment line\r\n\
            file:///tmp/a%20b.txt\r\n\
            \r\n\
            file://localhost/etc/hosts\n\
            plain text, not a uri\n\
            https://example.invalid/x\n";
        assert_eq!(
            parse_text_uri_list(text),
            vec![PathBuf::from("/tmp/a b.txt"), PathBuf::from("/etc/hosts"),]
        );
        assert!(parse_text_uri_list("").is_empty());
        assert!(parse_text_uri_list("# only a comment\r\n").is_empty());
    }

    #[test]
    fn uri_list_skips_remote_authority_and_keeps_bad_escapes_literal() {
        assert!(parse_text_uri_list("file://nas/share/f.txt\r\n").is_empty());
        assert_eq!(
            parse_text_uri_list("file:///tmp/100%zz%.txt\n"),
            vec![PathBuf::from("/tmp/100%zz%.txt")]
        );
        // Percent-encoded UTF-8 decodes back to the original characters.
        assert_eq!(
            parse_text_uri_list("file:///caf%C3%A9.txt\n"),
            vec![PathBuf::from("/café.txt")]
        );
        // A multibyte first line cannot panic the scheme check.
        assert!(parse_text_uri_list("café résumé\n").is_empty());
    }

    #[test]
    fn clipboard_targets_parse_whitespace_listings() {
        assert_eq!(
            parse_clipboard_targets(b"UTF8_STRING\ntext/uri-list\n"),
            ["UTF8_STRING", "text/uri-list"]
        );
        assert_eq!(
            parse_clipboard_targets(b"UTF8_STRING TARGETS image/png\r\n"),
            ["UTF8_STRING", "TARGETS", "image/png"]
        );
        assert!(parse_clipboard_targets(b"").is_empty());
        assert!(parse_clipboard_targets(b" \t\n").is_empty());
    }

    #[test]
    fn sequence_fingerprint_is_deterministic_sensitive_and_nonzero() {
        let targets = vec!["UTF8_STRING".to_string(), "text/uri-list".to_string()];
        let first = sequence_fingerprint(&targets, Some(b"hello"), None);
        assert_ne!(first, 0);
        // Same selection, same fingerprint (poll stability) -- and the
        // target listing order does not matter.
        assert_eq!(first, sequence_fingerprint(&targets, Some(b"hello"), None));
        let reversed: Vec<String> = targets.iter().rev().cloned().collect();
        assert_eq!(first, sequence_fingerprint(&reversed, Some(b"hello"), None));
        // Any content change flips the fingerprint...
        assert_ne!(first, sequence_fingerprint(&targets, Some(b"hello!"), None));
        assert_ne!(first, sequence_fingerprint(&targets, None, None));
        // ...including an image swap behind identical targets, even a
        // same-length one (the image-only branch hashes full bytes).
        let image_targets = vec!["image/png".to_string()];
        let image_a = sequence_fingerprint(&image_targets, None, Some(b"\x89PNGaaaa"));
        let image_b = sequence_fingerprint(&image_targets, None, Some(b"\x89PNGbbbb"));
        assert_ne!(image_a, 0);
        assert_ne!(image_a, image_b);
        assert_ne!(
            image_a,
            sequence_fingerprint(&targets, Some(b"hello"), None)
        );
    }

    #[test]
    fn fold_sequence_hash_never_returns_the_zero_sentinel() {
        assert_eq!(fold_sequence_hash(0), 1);
        // Upper and lower halves equal: the xor folds to exactly 0.
        assert_eq!(fold_sequence_hash(0x0000_0001_0000_0001), 1);
        assert_eq!(fold_sequence_hash(0x0000_002a_0000_002a), 1);
        assert_eq!(fold_sequence_hash(42), 42);
        assert_eq!(fold_sequence_hash(0x0000_0001_0000_0000), 1);
    }

    /// X11 sessions prefer `xclip` for the sequence probe even when
    /// `wl-clipboard` is installed; Wayland (or no session at all)
    /// keeps the `wl-paste` preference.
    #[cfg(all(target_os = "linux", test))]
    #[test]
    fn sequence_probe_prefers_xclip_only_on_x11() {
        use super::linux_impl::xclip_first;
        assert!(
            xclip_first(false, true),
            "X11-only session tries xclip first"
        );
        assert!(!xclip_first(true, true), "Wayland wins when both are set");
        assert!(
            !xclip_first(true, false),
            "Wayland-only keeps wl-paste first"
        );
        assert!(
            !xclip_first(false, false),
            "no session keeps the wl-paste default"
        );
    }

    /// Stub `wl-paste`/`wl-copy` scripts that never finish must not hang
    /// the read/write entry points: both are bounded by the injected
    /// timeout. The stubs are invoked by absolute path, so the test needs
    /// no `PATH` mutation and no real clipboard session (Linux only
    /// because the tools are shell scripts).
    #[cfg(all(target_os = "linux", test))]
    #[test]
    fn linux_tool_invocations_are_bounded() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let dir =
            std::env::temp_dir().join(format!("reims-clipboard-bounded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        let stub = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\nexec sleep 600\n").expect("stub script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("stub executable");
            path
        };
        let paste = stub("wl-paste");
        let copy = stub("wl-copy");
        let bound = Duration::from_millis(100);

        let started = Instant::now();
        assert!(
            super::linux_impl::run_read_with_timeout(&paste, &["-t", "text/plain"], bound)
                .is_none(),
            "a wedged paste tool yields no payload"
        );
        // A payload larger than the pipe buffer also proves the write-side
        // deadline: the stub never reads stdin.
        let payload = vec![7u8; 1024 * 1024];
        assert!(
            !super::linux_impl::run_write_with_timeout(
                &copy,
                &["--type", "text/plain"],
                &payload,
                bound
            ),
            "a wedged copy tool reports failure"
        );
        let elapsed = started.elapsed();
        // Two 100 ms bounds plus scheduling slack, far below the stubs'
        // ten-minute sleep.
        assert!(
            elapsed < Duration::from_secs(5),
            "bounded calls returned in {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Live probe for the Linux tool wiring: writes a file list and a
    /// PNG through whichever clipboard tool is on `PATH`, then reads
    /// them back. Ignored by default because it needs a real session
    /// (`wl-copy`/`wl-paste` under Wayland or `xclip` under X11/Xvfb);
    /// stub `wl-copy`/`wl-paste` scripts that copy stdin to a file and
    /// back work too and are what CI-less local checks can use:
    /// `PATH=<stub-bin>:$PATH cargo test -p reims-platform
    /// linux_clipboard_tools_round_trip -- --ignored`
    ///
    /// When no write/read tool is on `PATH` at all the probe returns
    /// early (pass): session-less `--run-ignored` CI has nothing to
    /// round-trip through, while stub tools on `PATH` still run it.
    #[cfg(all(target_os = "linux", test))]
    #[test]
    #[ignore = "needs a clipboard tool/session on PATH; run with --ignored"]
    #[allow(clippy::expect_used, reason = "live probe asserts via expect")]
    fn linux_clipboard_tools_round_trip() {
        // Session-less runners (nightly CI with `--run-ignored`) have no
        // clipboard tool on `PATH`; there is nothing to round-trip
        // through, so pass instead of failing the write asserts below.
        // The stub-`wl-paste` sequence probe below needs no such guard:
        // it creates and prepends its own tool, so it keeps running.
        fn tool_on_path(name: &str) -> bool {
            use std::os::unix::fs::PermissionsExt;

            let Some(path_var) = std::env::var_os("PATH") else {
                return false;
            };
            std::env::split_paths(&path_var).any(|dir| {
                let candidate = dir.join(name);
                std::fs::metadata(&candidate).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
        }
        let can_write = tool_on_path("wl-copy") || tool_on_path("xclip");
        let can_read = tool_on_path("wl-paste") || tool_on_path("xclip");
        if !can_write || !can_read {
            return;
        }
        let paths = vec![PathBuf::from("/tmp/reims-clipboard-probe.txt")];
        assert!(super::write_clipboard_files(&paths), "write files via tool");
        assert_eq!(super::read_clipboard_files(), Some(paths));

        let png = dib_to_png(1, 1, false, &[0, 0, 255, 255]).expect("probe png");
        assert!(super::write_clipboard_png(&png), "write png via tool");
        assert_eq!(super::read_clipboard_image_png(), Some(png));
    }

    /// Stub-tool probe for the Linux sequence fingerprint: a fake
    /// `wl-paste` serves a targets listing plus the contents of a
    /// backing file, so the probe needs no compositor. Verifies the
    /// sequence is nonzero with a tool present, stable across polls
    /// of unchanged content, flips when the content changes, and
    /// flips for a same-length image-only swap (full-byte hashing).
    /// Run with:
    /// `cargo test -p reims-platform
    /// linux_clipboard_sequence_tracks_stub_content -- --ignored`
    #[cfg(all(target_os = "linux", test))]
    #[test]
    #[ignore = "stub-tool probe; run with --ignored"]
    #[allow(
        clippy::expect_used,
        unsafe_code,
        reason = "live probe asserts via expect and mutates PATH (edition 2024)"
    )]
    fn linux_clipboard_sequence_tracks_stub_content() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("reims-clipboard-seq-stub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        let backing = dir.join("backing.txt");
        let paste = dir.join("wl-paste");
        // The stub embeds both paths in single quotes; a temp path
        // containing a quote or newline would break the script, so
        // probe setup refuses such an environment instead of
        // generating a corrupt stub.
        let backing_text = backing.to_str().expect("utf8 stub path");
        assert!(!backing_text.contains('\'') && !backing_text.contains('\n'));

        let write_stub = |targets: &str| {
            let script = format!(
                "#!/bin/sh\n\
                 for arg in \"$@\"; do\n\
                 if [ \"$arg\" = \"--list-types\" ]; then printf '%s\\n' '{targets}'; exit 0; fi\n\
                 done\n\
                 cat '{backing_text}'\n"
            );
            std::fs::write(&paste, script).expect("stub wl-paste");
            std::fs::set_permissions(&paste, std::fs::Permissions::from_mode(0o755))
                .expect("stub executable");
        };

        let old_path = std::env::var_os("PATH");
        let mut path_entries = vec![dir.clone()];
        if let Some(old) = &old_path {
            path_entries.extend(std::env::split_paths(old));
        }
        // SAFETY: edition 2024 makes env mutation unsafe; this probe
        // is ignored by default and restores PATH before returning.
        unsafe {
            std::env::set_var(
                "PATH",
                std::env::join_paths(path_entries).expect("join PATH"),
            );
        }

        let sequence = || super::clipboard_sequence();
        write_stub("UTF8_STRING");
        std::fs::write(&backing, b"hello").expect("backing v1");
        let first = sequence();
        assert_ne!(first, 0, "tool present must not report the 0 sentinel");
        assert_eq!(sequence(), first, "unchanged content keeps its sequence");
        std::fs::write(&backing, b"hello!").expect("backing v2");
        let changed = sequence();
        assert_ne!(changed, 0);
        assert_ne!(changed, first, "changed text must flip the sequence");

        write_stub("image/png");
        std::fs::write(&backing, b"\x89PNGaaaa").expect("image v1");
        let image_first = sequence();
        assert_ne!(image_first, 0);
        assert_ne!(image_first, changed);
        assert_eq!(sequence(), image_first);
        std::fs::write(&backing, b"\x89PNGbbbb").expect("image v2");
        assert_ne!(
            sequence(),
            image_first,
            "same-length image swap must flip the sequence"
        );

        // SAFETY: see the set_var above; PATH is restored here.
        unsafe {
            match old_path {
                Some(old) => std::env::set_var("PATH", old),
                None => std::env::remove_var("PATH"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- proptest round-trips ---
    //
    // Generator restrictions, verified against the implementations above:
    // - `text/uri-list`: the parser only accepts `file://` URIs whose part
    //   after the scheme starts with `/` (or is `localhost/...`), so a
    //   relative path builds a URI with a non-empty authority and is
    //   skipped on parse; an empty path builds `file://` and is likewise
    //   skipped. Paths must therefore be absolute. Trailing/inner spaces
    //   are fine: they are percent-encoded (`%20`), so the parser's
    //   `line.trim()` cannot eat them.
    // - `CF_HDROP`: the wide parser stops at the first empty string (a
    //   zero unit with an empty accumulator breaks the loop), so an empty
    //   path truncates the list, and an embedded NUL would split a path.
    //   Non-empty paths without NUL/control characters round-trip.
    // Both are satisfied by absolute paths built from non-empty segments
    // over an alphabet with spaces and non-ASCII characters but no path
    // separators, newlines or other control characters.
    fn segment_strategy() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop::sample::select(vec![
                'a', 'B', '0', ' ', '.', '-', '_', '#', '%', '~', '+', '=', 'é', 'ü', '中', '😀',
            ]),
            1..=10,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    fn absolute_paths_strategy() -> impl Strategy<Value = Vec<PathBuf>> {
        prop::collection::vec(
            prop::collection::vec(segment_strategy(), 1..=3)
                .prop_map(|segments| PathBuf::from(format!("/{}", segments.join("/")))),
            0..=3,
        )
    }

    proptest! {
        #[test]
        fn uri_list_round_trips_absolute_paths(paths in absolute_paths_strategy()) {
            prop_assert_eq!(parse_text_uri_list(&build_text_uri_list(&paths)), paths);
        }

        #[test]
        fn hdrop_round_trips_absolute_paths(paths in absolute_paths_strategy()) {
            prop_assert_eq!(parse_hdrop(&build_hdrop(&paths)), paths);
        }
    }
}
