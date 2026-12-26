//! Read-only VM screen preview over QMP.
//!
//! The launcher still does not own the VM lifecycle: `reims-ctl` starts and
//! stops QEMU. This module only asks QEMU for a `screendump` and turns the PPM
//! reply into an iced image handle. A failed capture leaves the last frame on
//! screen instead of replacing the UI with an error.
//!
//! The QMP client itself (connection, greeting, reply framing) lives in
//! [`crate::qmp`]; this module only turns a `screendump` reply into a
//! preview frame.

use std::fmt;
use std::io::BufReader;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::qmp::{SessionKey, expect_success, read_reply, send, with_qmp_session};
/// Screen dumps are shown in a small preview; downsampling keeps the per-tick
/// copy under a megabyte and avoids repainting a 1920x1080 buffer.
const MAX_FRAME_WIDTH: u32 = 640;

/// How long a capture waits for QEMU to finish writing the throwaway PPM
/// after the `screendump` QMP reply. QEMU usually writes it first, but the
/// reims-vgpu display read can run asynchronously under software Vulkan and
/// leave the file in flight for seconds after the reply.
const DUMP_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
/// Poll interval while waiting for an asynchronous screendump file.
const DUMP_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// One captured frame, ready for `iced::widget::image`.
#[derive(Clone)]
pub(crate) struct Frame {
    /// Decoded RGBA pixels in an iced handle.
    pub handle: iced::widget::image::Handle,
    /// Width of the decoded frame.
    pub width: u32,
    /// Height of the decoded frame.
    pub height: u32,
    /// Whether the dump contained no visible content. Such a frame must not
    /// replace the last good preview during a guest shutdown.
    pub blank: bool,
}

impl fmt::Debug for Frame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Frame")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Widest preview frame kept: the dashboard shows the guest at a few
/// hundred CSS pixels, so shipping the full 1080p dump to the renderer
/// makes every frame (scroll included) resample four times the pixels
/// anyone can see. Downscaling once at capture keeps redraws cheap on
/// both the GPU and the software fallback.
const PREVIEW_MAX_WIDTH: u32 = 640;

/// Downscales a decoded frame to preview width, preserving aspect.
fn downscale_to_preview(width: u32, height: u32, pixels: Vec<u8>) -> (u32, u32, Vec<u8>) {
    if width <= PREVIEW_MAX_WIDTH {
        return (width, height, pixels);
    }
    let expected = width as usize * height as usize * 4;
    if pixels.len() != expected {
        return (width, height, pixels);
    }
    let Some(image) = image::RgbaImage::from_raw(width, height, pixels) else {
        // Length was verified above, so this is unreachable in practice;
        // a 1x1 transparent frame keeps the preview black instead of failing.
        return (1, 1, vec![0, 0, 0, 0]);
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "width > PREVIEW_MAX_WIDTH here (early return above), so the scaled height is <= height <= u32::MAX and non-negative"
    )]
    let scaled_height = ((f64::from(height) * f64::from(PREVIEW_MAX_WIDTH) / f64::from(width))
        .round() as u32)
        .max(1);
    let resized = image::imageops::resize(
        &image,
        PREVIEW_MAX_WIDTH,
        scaled_height,
        image::imageops::FilterType::Triangle,
    );
    (PREVIEW_MAX_WIDTH, scaled_height, resized.into_raw())
}

/// Captures one frame from the VM's QMP endpoint into `target`.
///
/// # Errors
///
/// Returns the connection, protocol or decode failure. All I/O has a timeout,
/// so a busy QEMU can never block the UI thread.
pub(crate) fn capture(socket: Option<&Path>, port: u16, target: &Path) -> Result<Frame, String> {
    let frame = capture_inner(socket, port, target, MAX_FRAME_WIDTH)?;
    let blank = frame.is_blank();
    let (width, height, pixels) = downscale_to_preview(frame.width, frame.height, frame.pixels);
    Ok(Frame {
        handle: iced::widget::image::Handle::from_rgba(width, height, pixels),
        width,
        height,
        blank,
    })
}

/// Captures one frame at up to 1920 px wide for callers that need the pixels
/// themselves (the `--cli shot` PNG export), returning RGBA.
///
/// # Errors
///
/// Returns the connection, protocol or decode failure.
pub(crate) fn capture_pixels(
    socket: Option<&Path>,
    port: u16,
    target: &Path,
) -> Result<(u32, u32, Vec<u8>), String> {
    let frame = capture_inner(socket, port, target, 1920)?;
    Ok((frame.width, frame.height, frame.pixels))
}

fn capture_inner(
    socket: Option<&Path>,
    port: u16,
    target: &Path,
    max_width: u32,
) -> Result<RgbaFrame, String> {
    // One cached session per VM: the preview polls every few seconds, and
    // a fresh dial+greeting+negotiation per frame is pure overhead (and
    // can stall behind QEMU's main loop). Screendump is idempotent, so a
    // failed attempt retries once on a fresh connection; asynchronous
    // events arriving meanwhile are skipped by `read_reply`.
    // Remove any stale dump before asking QEMU for a fresh one, so a wait
    // below can never mistake an abandoned file from an earlier capture
    // for this reply.
    let _ = std::fs::remove_file(target);
    let key = SessionKey::new(socket.map(|path| path.to_path_buf()), port);
    let dump = |reader: &mut BufReader<crate::qmp::QmpStream>| -> Result<(), String> {
        send(
            reader,
            &serde_json::json!({
                "execute": "screendump",
                "arguments": { "filename": target.to_string_lossy() },
            }),
        )?;
        expect_success(read_reply(reader)?)
    };
    if with_qmp_session(&key, dump).is_err() {
        with_qmp_session(&key, dump)?;
    }
    // The dump is a throwaway transport file. Wait for it to become a
    // complete PPM because QMP can answer before the asynchronous vGPU
    // display read has finished writing it, then remove it on every outcome.
    let started = Instant::now();
    loop {
        let last_error = match std::fs::read(target) {
            Ok(bytes) if !bytes.is_empty() => match decode_ppm(&bytes, max_width) {
                Ok(frame) => {
                    let _ = std::fs::remove_file(target);
                    return Ok(frame);
                }
                Err(error) if dump_may_still_be_writing(&bytes, &error) => error,
                Err(error) => {
                    let _ = std::fs::remove_file(target);
                    return Err(error);
                }
            },
            Ok(_) => String::from("empty screen dump"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => error.to_string(),
            Err(error) => {
                let _ = std::fs::remove_file(target);
                return Err(format!("no screen dump: {error}"));
            }
        };
        if started.elapsed() >= DUMP_WAIT_TIMEOUT {
            let _ = std::fs::remove_file(target);
            return Err(format!(
                "no screen dump: {last_error} (waited {}s)",
                DUMP_WAIT_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(DUMP_POLL_INTERVAL);
    }
}

/// Whether a PPM decode failure is consistent with a dump that QEMU is still
/// writing. A definitive bad magic (for example a garbage test dump) fails
/// immediately instead of waiting out the async-dump timeout.
fn dump_may_still_be_writing(bytes: &[u8], error: &str) -> bool {
    error.starts_with("truncated screen dump")
        || (bytes.len() < 2 && b"P6".starts_with(bytes))
        || (bytes.starts_with(b"P6")
            && (error.starts_with("bad screen dump") || error == "invalid screen dump header"))
}

/// Decoded PPM pixels before they become an iced handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RgbaFrame {
    /// Width after downsampling.
    pub(crate) width: u32,
    /// Height after downsampling.
    pub(crate) height: u32,
    /// RGBA pixels, four bytes per pixel.
    pub(crate) pixels: Vec<u8>,
}

impl RgbaFrame {
    /// Samples the raster and reports a screen with no visible content.
    ///
    /// QEMU can answer `screendump` with an all-black frame while the guest is
    /// shutting down. That frame is a transport artefact, not a new preview.
    pub(crate) fn is_blank(&self) -> bool {
        const SAMPLE: usize = 16 * 4;
        self.pixels.as_chunks::<SAMPLE>().0.iter().all(|sample| {
            sample
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[0] <= 12 && pixel[1] <= 12 && pixel[2] <= 12)
        })
    }
}

/// Reads a binary P6 PPM and converts it to RGBA, never exceeding `max_width`.
///
/// QEMU writes a plain P6 header with an optional comment; anything else is
/// rejected instead of being displayed as a corrupt frame.
fn decode_ppm(input: &[u8], max_width: u32) -> Result<RgbaFrame, String> {
    let mut cursor = 0usize;
    let magic = header_token(input, &mut cursor)?;
    if magic != b"P6" {
        return Err(format!("unsupported screen dump format: {}", show(magic)));
    }
    let width = parse_header_number(header_token(input, &mut cursor)?)?;
    let height = parse_header_number(header_token(input, &mut cursor)?)?;
    let max_value = parse_header_number(header_token(input, &mut cursor)?)?;
    if width == 0 || height == 0 || max_value != 255 {
        return Err(String::from("invalid screen dump header"));
    }
    // The header token reader stops on the separator byte. PPM allows one
    // whitespace byte between the header and the binary raster; tolerate the
    // two-byte CRLF spelling as well.
    if input.get(cursor) == Some(&b'\r') && input.get(cursor + 1) == Some(&b'\n') {
        cursor += 2;
    } else {
        cursor += 1;
    }
    let needed = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| String::from("screen dump is too large"))?;
    let end = cursor
        .checked_add(needed)
        .ok_or_else(|| String::from("screen dump is too large"))?;
    let raster = input
        .get(cursor..end)
        .ok_or_else(|| String::from("truncated screen dump"))?;
    // Never wider than the caller's preview limit: one source pixel per
    // `scale`-wide chunk, so the output width is `width / scale` with
    // `scale = ceil(width / max_width)` (a plain division only shrinks once
    // width is at least twice the limit).
    let scale = width.div_ceil(max_width.max(1)).max(1);
    let out_width = width / scale;
    let out_height = height / scale;
    let out_len = (out_width as usize)
        .checked_mul(out_height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| String::from("screen dump is too large"))?;
    let mut pixels = vec![0u8; out_len];
    // Write straight into the pre-sized buffer, one sampled source pixel
    // (the first 3 bytes of every `scale`-wide source chunk) per output
    // pixel — no per-pixel `extend`/`push` growth or bounds re-derivation.
    let src_row_len = (width as usize) * 3;
    let src_stride = (scale as usize) * 3;
    let dst_row_len = (out_width as usize) * 4;
    for (dst_row, src_row) in pixels
        .chunks_exact_mut(dst_row_len)
        .zip(raster.chunks_exact(src_row_len).step_by(scale as usize))
    {
        for (dst_pixel, src_pixel) in dst_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src_row.chunks_exact(src_stride))
        {
            dst_pixel[..3].copy_from_slice(&src_pixel[..3]);
            dst_pixel[3] = 255;
        }
    }
    Ok(RgbaFrame {
        width: out_width,
        height: out_height,
        pixels,
    })
}

/// Reads one whitespace-delimited header token, skipping PPM comments.
fn header_token<'a>(input: &'a [u8], cursor: &mut usize) -> Result<&'a [u8], String> {
    loop {
        while input.get(*cursor).is_some_and(u8::is_ascii_whitespace) {
            *cursor += 1;
        }
        if input.get(*cursor) == Some(&b'#') {
            while input.get(*cursor).is_some_and(|byte| *byte != b'\n') {
                *cursor += 1;
            }
            continue;
        }
        let start = *cursor;
        while input
            .get(*cursor)
            .is_some_and(|byte| !byte.is_ascii_whitespace())
        {
            *cursor += 1;
        }
        if start == *cursor {
            return Err(String::from("truncated screen dump header"));
        }
        return Ok(&input[start..*cursor]);
    }
}

fn parse_header_number(token: &[u8]) -> Result<u32, String> {
    let text = std::str::from_utf8(token).map_err(|_| String::from("bad screen dump header"))?;
    text.parse::<u32>()
        .map_err(|_| format!("bad screen dump number: {text}"))
}

fn show(token: &[u8]) -> String {
    String::from_utf8_lossy(token).into_owned()
}

#[cfg(test)]
mod tests {
    use crate::screen::PREVIEW_MAX_WIDTH;
    use crate::screen::capture;
    use crate::screen::decode_ppm;
    use crate::screen::downscale_to_preview;
    use std::path::PathBuf;

    #[test]
    fn decodes_a_tiny_ppm_to_rgba() {
        let input = b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06";
        let frame = decode_ppm(input, 640).expect("frame");
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 1);
        assert_eq!(frame.pixels, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn comments_and_single_digit_max_value_are_accepted() {
        let input = b"P6\n# generated by QEMU\n1 2\n255\n\x0a\x0b\x0c\x0d\x0e\x0f";
        let frame = decode_ppm(input, 640).expect("frame");
        assert_eq!((frame.width, frame.height), (1, 2));
        assert_eq!(frame.pixels, vec![10, 11, 12, 255, 13, 14, 15, 255]);
    }

    #[test]
    fn downsampling_uses_nearest_neighbour() {
        let raster: Vec<u8> = (0..16).flat_map(|value| [value, value, value]).collect();
        let mut input = b"P6\n4 4\n255\n".to_vec();
        input.extend_from_slice(&raster);
        let frame = decode_ppm(&input, 2).expect("frame");
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(&frame.pixels[0..4], &[0, 0, 0, 255]);
        assert_eq!(&frame.pixels[4..8], &[2, 2, 2, 255]);
        assert_eq!(&frame.pixels[8..12], &[8, 8, 8, 255]);
    }

    #[test]
    fn rejects_bad_headers_and_truncated_rasters() {
        assert!(decode_ppm(b"P3\n1 1\n255\n1", 640).is_err());
        assert!(decode_ppm(b"P6\n0 1\n255\n", 640).is_err());
        assert!(decode_ppm(b"P6\n1 1\n15\n\x01", 640).is_err());
        assert!(decode_ppm(b"P6\n2 2\n255\n\x01\x02\x03", 640).is_err());
    }

    /// The documented `never exceeding max_width` contract: the scale is
    /// the ceiling of width/max, so a 5px frame under a 4px limit shrinks
    /// (the old floor division kept it at 5).
    #[test]
    fn decoding_never_exceeds_the_requested_max_width() {
        let mut input = b"P6\n5 1\n255\n".to_vec();
        input.extend_from_slice(&[0x7f; 5 * 3]);
        for max in 1..=8u32 {
            let frame = decode_ppm(&input, max).expect("frame");
            assert!(frame.width <= max, "max={max} width={}", frame.width);
        }
        assert_eq!(decode_ppm(&input, 4).expect("frame").width, 2);
        // A zero limit is not a division by zero: it degrades to one pixel.
        assert_eq!(decode_ppm(&input, 0).expect("frame").width, 1);
    }

    /// A dump that fails to decode is still a throwaway transport file: it
    /// must be removed, not left in the portable folder.
    #[test]
    fn a_failed_decode_still_removes_the_throwaway_dump() {
        fn serve_bad_dump<S: crate::qmp::FakeQmpStream>(stream: S, target: PathBuf) {
            let _captured = crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                if request["execute"] != "screendump" {
                    return crate::qmp::FakeAction::AutoReply;
                }
                std::fs::write(&target, b"not a ppm").expect("write dump");
                crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({ "return": {} }))
            });
        }

        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let target = directory.path().join("bad.ppm");
        let server_target = target.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("tcp listener");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_bad_dump(stream, server_target);
        });
        let result = capture(None, port, &target);
        server.join().expect("server thread");
        assert!(result.is_err(), "garbage is not a frame");
        assert!(
            !target.exists(),
            "a failed decode must not leave the PPM behind"
        );
    }

    /// Minimal QMP peer over the shared fake harness: capabilities and
    /// session-layer `query-status` pings defer to the harness
    /// auto-replies (`AutoReply`); the one screendump writes the PPM
    /// (handler side effect) and closes, exactly as the old
    /// hand-rolled peer did.
    fn serve_qmp<S: crate::qmp::FakeQmpStream>(stream: S, target: PathBuf) {
        let _captured = crate::qmp::serve_fake_qmp(stream, move |request, captured| {
            if request["execute"] != "screendump" {
                return crate::qmp::FakeAction::AutoReply;
            }
            // The session layer may have pinged `query-status` on a
            // reused cached connection; those pings are auto-replied
            // but still land in the captured list, so filter them out
            // of the sequence check.
            let sequence: Vec<&str> = captured
                .iter()
                .map(|seen| seen["execute"].as_str().expect("execute name"))
                .filter(|name| *name != "query-status")
                .collect();
            assert_eq!(sequence, ["qmp_capabilities", "screendump"]);
            std::fs::write(&target, b"P6\n1 1\n255\n\x01\x02\x03").expect("write dump");
            crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({ "return": {} }))
        });
    }

    #[test]
    fn preview_downscale_caps_width_and_keeps_small_frames() {
        let small = vec![200_u8; 4 * 2 * 4];
        let (width, height, pixels) = downscale_to_preview(4, 2, small.clone());
        assert_eq!((width, height), (4, 2));
        assert_eq!(pixels, small);

        let wide = vec![120_u8; 1280 * 720 * 4];
        let (width, height, pixels) = downscale_to_preview(1280, 720, wide);
        assert_eq!((width, height), (PREVIEW_MAX_WIDTH, 360));
        assert_eq!(pixels.len(), 640 * 360 * 4);
    }

    #[test]
    fn captures_a_frame_over_a_legacy_tcp_qmp_port() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let target = directory.path().join("tcp.ppm");
        let server_target = target.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("tcp listener");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_qmp(stream, server_target);
        });
        let frame = capture(None, port, &target).expect("captured frame");
        server.join().expect("server thread");
        assert_eq!((frame.width, frame.height), (1, 1));
        assert!(!target.exists(), "the throwaway PPM must be removed");
    }

    /// Regression: reims-vgpu's delayed display read can answer QMP
    /// `screendump` before the PPM is on disk; capture waits for the file
    /// instead of failing with ENOENT on the first read.
    #[test]
    fn waits_for_a_screendump_file_that_lands_after_the_qmp_reply() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let target = directory.path().join("delayed.ppm");
        let server_target = target.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("tcp listener");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let writer_target = server_target.clone();
            let _captured = crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                if request["execute"] != "screendump" {
                    return crate::qmp::FakeAction::AutoReply;
                }
                let target = writer_target.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    std::fs::write(&target, b"P6\n1 1\n255\n\x01\x02\x03").expect("write dump");
                });
                crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({ "return": {} }))
            });
        });
        let (width, height, pixels) =
            crate::screen::capture_pixels(None, port, &target).expect("delayed captured frame");
        server.join().expect("server thread");
        assert_eq!((width, height), (1, 1));
        assert_eq!(pixels, vec![1, 2, 3, 255]);
        assert!(!target.exists(), "the throwaway PPM must be removed");
    }

    #[test]
    fn captures_a_frame_over_the_reims_ctl_unix_socket() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let socket_path = directory.path().join("qmp.sock");
        let target = directory.path().join("unix.ppm");
        let server_target = target.clone();
        let listener = crate::qmp::bind_fake_qmp_socket(&socket_path).expect("unix listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_qmp(stream, server_target);
        });
        let frame = capture(Some(&socket_path), 1, &target).expect("captured frame");
        server.join().expect("server thread");
        assert_eq!((frame.width, frame.height), (1, 1));
        assert!(!target.exists(), "the throwaway PPM must be removed");
    }
}
