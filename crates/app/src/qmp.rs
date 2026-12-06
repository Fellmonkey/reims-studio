//! Minimal QMP client shared by the screen preview and suspend/resume.
//!
//! `reims-ctl` gives QEMU a Unix-domain QMP socket even on Windows, so the
//! socket is tried first; the TCP port from `settings.toml` is only a
//! fallback for engines that still publish QMP over TCP. This module owns
//! the connection, greeting and reply framing; callers own the commands
//! they send (`screendump`, migration, `quit`, …) over one connection.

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

/// One QMP connection: the Unix socket used by `reims-ctl`, or legacy TCP.
pub(crate) enum QmpStream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl QmpStream {
    /// Opens the `reims-ctl` socket first; only then tries the configured port.
    pub(crate) fn open(socket: Option<&Path>, port: u16) -> Result<Self, String> {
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
pub(crate) fn read_greeting(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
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
