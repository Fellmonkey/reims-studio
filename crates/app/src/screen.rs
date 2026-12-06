//! Read-only VM screen preview over QMP.
//!
//! The launcher still does not own the VM lifecycle: `reims-ctl` starts and
//! stops QEMU. This module only asks QEMU for a `screendump` and turns the PPM
//! reply into an iced image handle. A failed capture leaves the last frame on
//! screen instead of replacing the UI with an error.
//!
//! `reims-ctl` gives QEMU a Unix-domain QMP socket even on Windows, so the
//! socket is tried first and the TCP port from `settings.toml` is only a
//! fallback for engines that still publish QMP over TCP.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
use uds_windows::UnixStream;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Screen dumps are shown in a small preview; downsampling keeps the per-tick
/// copy under a megabyte and avoids repainting a 1920x1080 buffer.
const MAX_FRAME_WIDTH: u32 = 640;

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

/// One QMP connection: the Unix socket used by `reims-ctl`, or legacy TCP.
pub(crate) enum QmpStream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl QmpStream {
    /// Opens the `reims-ctl` socket first; only then tries the configured port.
    fn open(socket: Option<&Path>, port: u16) -> Result<Self, String> {
        if let Some(path) = socket
            && let Ok(stream) = UnixStream::connect(path)
        {
            return Self::with_timeouts(Self::Unix(stream));
        }
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
            .map_err(|error| format!("QMP is not answering: {error}"))?;
        Self::with_timeouts(Self::Tcp(stream))
    }

    fn with_timeouts(stream: Self) -> Result<Self, String> {
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(stream)
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), String> {
        let result = match self {
            Self::Unix(stream) => stream.set_read_timeout(timeout),
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), String> {
        let result = match self {
            Self::Unix(stream) => stream.set_write_timeout(timeout),
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }
}

impl Read for QmpStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.read(buffer),
            Self::Tcp(stream) => stream.read(buffer),
        }
    }
}

impl Write for QmpStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.write(buffer),
            Self::Tcp(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Unix(stream) => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
        }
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
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "preview geometry fits u32/f32 exactly at these sizes"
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
    let stream = QmpStream::open(socket, port)?;
    let mut reader = BufReader::new(stream);
    // QEMU greets with one `{"QMP":...}` line. Reading a reply here would
    // block forever: no command has been sent yet. Asynchronous events sent
    // after that are skipped by `read_reply` while it waits for our reply.
    read_greeting(&mut reader)?;
    send(
        &mut reader,
        &serde_json::json!({ "execute": "qmp_capabilities" }),
    )?;
    expect_success(read_reply(&mut reader)?)?;
    send(
        &mut reader,
        &serde_json::json!({
            "execute": "screendump",
            "arguments": { "filename": target.to_string_lossy() },
        }),
    )?;
    expect_success(read_reply(&mut reader)?)?;
    let bytes = std::fs::read(target).map_err(|error| format!("no screen dump: {error}"))?;
    let frame = decode_ppm(&bytes, max_width)?;
    // The dump is a throwaway transport file; leaving stale PPMs in the
    // portable folder would only confuse a later run.
    let _ = std::fs::remove_file(target);
    Ok(frame)
}

/// Connects to a QMP Unix socket and negotiates capabilities.
///
/// Used by live suspend/resume, which drives several commands over one
/// connection instead of the single screendump [`capture`] sends.
pub(crate) fn connect_unix(
    socket: &Path,
    io_timeout: Duration,
) -> Result<BufReader<QmpStream>, String> {
    let stream = UnixStream::connect(socket)
        .map_err(|error| format!("QMP socket is not answering: {error}"))?;
    let stream = QmpStream::with_timeouts(QmpStream::Unix(stream))?;
    let mut reader = BufReader::new(stream);
    read_greeting(&mut reader)?;
    send(
        &mut reader,
        &serde_json::json!({ "execute": "qmp_capabilities" }),
    )?;
    expect_success(read_reply(&mut reader)?)?;
    reader.get_mut().set_read_timeout(Some(io_timeout))?;
    reader.get_mut().set_write_timeout(Some(io_timeout))?;
    Ok(reader)
}

/// Writes one QMP command as a newline-delimited JSON object.
pub(crate) fn send(
    reader: &mut BufReader<QmpStream>,
    command: &serde_json::Value,
) -> Result<(), String> {
    let mut line = serde_json::to_string(command).map_err(|error| error.to_string())?;
    line.push('\n');
    reader
        .get_mut()
        .write_all(line.as_bytes())
        .and_then(|()| reader.get_mut().flush())
        .map_err(|error| format!("QMP write failed: {error}"))
}

/// Reads QEMU's one-line QMP greeting.
fn read_greeting(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("QMP read failed: {error}"))?;
        if read == 0 {
            return Err(String::from("QEMU closed the QMP connection"));
        }
        if line.trim().is_empty() {
            continue;
        }
        return if line.contains("\"QMP\"") {
            Ok(())
        } else {
            Err(format!("unexpected QMP greeting: {}", line.trim()))
        };
    }
}

/// Reads lines until a command reply arrives.
pub(crate) fn read_reply(reader: &mut BufReader<QmpStream>) -> Result<serde_json::Value, String> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("QMP read failed: {error}"))?;
        if read == 0 {
            return Err(String::from("QEMU closed the QMP connection"));
        }
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|error| format!("bad QMP reply: {error}"))?;
        if value.get("return").is_some() || value.get("error").is_some() {
            return Ok(value);
        }
    }
}

/// Turns a QMP error reply into the launcher's error text.
pub(crate) fn expect_success(reply: serde_json::Value) -> Result<(), String> {
    match reply.get("error") {
        Some(error) => Err(format!("QMP rejected the command: {error}")),
        None => Ok(()),
    }
}

/// Decoded PPM pixels before they become an iced handle.
#[derive(Debug, PartialEq, Eq)]
struct RgbaFrame {
    /// Width after downsampling.
    width: u32,
    /// Height after downsampling.
    height: u32,
    /// RGBA pixels, four bytes per pixel.
    pixels: Vec<u8>,
}

impl RgbaFrame {
    /// Samples the raster and reports a screen with no visible content.
    ///
    /// QEMU can answer `screendump` with an all-black frame while the guest is
    /// shutting down. That frame is a transport artefact, not a new preview.
    fn is_blank(&self) -> bool {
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
    let raster = input
        .get(cursor..cursor + needed)
        .ok_or_else(|| String::from("truncated screen dump"))?;
    let scale = (width / max_width).max(1);
    let out_width = width / scale;
    let out_height = height / scale;
    let mut pixels = Vec::with_capacity((out_width * out_height * 4) as usize);
    for y in 0..out_height {
        for x in 0..out_width {
            let source = (((y * scale * width) + (x * scale)) * 3) as usize;
            pixels.extend_from_slice(&raster[source..source + 3]);
            pixels.push(255);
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
    use super::*;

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

    /// Minimal QMP peer: greeting, capabilities, one screendump reply.
    fn serve_qmp<S: Read + Write>(stream: S, target: &Path) {
        let mut reader = BufReader::new(stream);
        reader
            .get_mut()
            .write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":10}}}}\n")
            .expect("greeting");
        reader.get_mut().flush().expect("flush greeting");
        for expected in ["qmp_capabilities", "screendump"] {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read command");
            let request: serde_json::Value =
                serde_json::from_str(line.trim()).expect("valid QMP command");
            assert_eq!(request["execute"], expected);
            if expected == "screendump" {
                std::fs::write(target, b"P6\n1 1\n255\n\x01\x02\x03").expect("write dump");
            }
            reader
                .get_mut()
                .write_all(b"{\"return\":{}}\n")
                .expect("reply");
            reader.get_mut().flush().expect("flush reply");
        }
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
        let directory = tempfile::tempdir().expect("temp dir");
        let target = directory.path().join("tcp.ppm");
        let server_target = target.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("tcp listener");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_qmp(stream, &server_target);
        });
        let frame = capture(None, port, &target).expect("captured frame");
        server.join().expect("server thread");
        assert_eq!((frame.width, frame.height), (1, 1));
        assert!(!target.exists(), "the throwaway PPM must be removed");
    }

    #[cfg(unix)]
    fn bind_qmp_socket(path: &Path) -> std::io::Result<std::os::unix::net::UnixListener> {
        std::os::unix::net::UnixListener::bind(path)
    }

    #[cfg(windows)]
    fn bind_qmp_socket(path: &Path) -> std::io::Result<uds_windows::UnixListener> {
        uds_windows::UnixListener::bind(path)
    }

    #[test]
    fn captures_a_frame_over_the_reims_ctl_unix_socket() {
        let directory = tempfile::tempdir().expect("temp dir");
        let socket_path = directory.path().join("qmp.sock");
        let target = directory.path().join("unix.ppm");
        let server_target = target.clone();
        let listener = bind_qmp_socket(&socket_path).expect("unix listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_qmp(stream, &server_target);
        });
        let frame = capture(Some(&socket_path), 1, &target).expect("captured frame");
        server.join().expect("server thread");
        assert_eq!((frame.width, frame.height), (1, 1));
        assert!(!target.exists(), "the throwaway PPM must be removed");
    }
}
