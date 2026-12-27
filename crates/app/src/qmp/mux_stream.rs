//! Legacy QMP session virtualized over the active Stream QMP multiplexer.
//!
//! [`with_qmp_session`](super::with_qmp_session) callers expect a
//! `BufReader<QmpStream>`: they write newline-delimited JSON commands and
//! read one JSON reply line per command. While the Stream engine's
//! multiplexer owns a VM's socket, this stream keeps that calling convention
//! by turning writes into multiplexer requests and reply values (or QMP
//! `error` objects) into reply lines the existing `send`, `read_reply` and
//! `expect_success` helpers parse unchanged.

use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::stream_engine::qmp_mux::{QmpMuxError, QmpMuxHandle, QmpPriority, QmpReply};

use super::{QmpBusy, QmpStream};

/// How often a blocked legacy caller polls its multiplexer reply channel.
/// The multiplexer completes replies on its own thread, so this only bounds
/// wake-up latency for the synchronous caller (well below a frame).
const REPLY_POLL: Duration = Duration::from_millis(1);

/// One queued command's reply source.
enum PendingReply {
    /// Waiting for the multiplexer actor's reply.
    Mux(oneshot::Receiver<Result<QmpReply, QmpMuxError>>),
    /// A command line that was not valid JSON; surfaced on the next read.
    Invalid(String),
}

/// `QmpStream` variant backed by an active [`QmpMuxHandle`].
pub(crate) struct MuxStream {
    mux: QmpMuxHandle,
    timeout: Duration,
    write_buffer: Vec<u8>,
    read_buffer: Vec<u8>,
    pending: VecDeque<PendingReply>,
    saw_busy: bool,
}

impl MuxStream {
    /// Creates a short-lived virtual session over `mux`; `timeout` bounds
    /// the wait for each reply and mirrors the legacy per-op budget.
    pub(crate) fn new(mux: QmpMuxHandle, timeout: Duration) -> Self {
        Self {
            mux,
            timeout,
            write_buffer: Vec::new(),
            read_buffer: Vec::new(),
            pending: VecDeque::new(),
            saw_busy: false,
        }
    }

    /// Whether any command in this session was refused because the
    /// multiplexer Control queue was full.
    pub(crate) fn saw_busy(&self) -> bool {
        self.saw_busy
    }

    /// Submits every complete line in the write buffer, keeping a trailing
    /// partial line for the next write or flush.
    fn submit_lines(&mut self) {
        while let Some(newline) = self.write_buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.write_buffer.drain(..=newline).collect();
            let trimmed = line.trim_ascii();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_slice::<Value>(trimmed) {
                Ok(command) => {
                    let priority = legacy_priority(&command);
                    let receiver = self.mux.request(priority, command);
                    self.pending.push_back(PendingReply::Mux(receiver));
                }
                Err(error) => self
                    .pending
                    .push_back(PendingReply::Invalid(format!("bad QMP command: {error}"))),
            }
        }
    }

    /// Turns the next pending reply into one JSON line appended to the read
    /// buffer; `Ok(false)` when no command is awaiting a reply.
    fn fill_reply(&mut self) -> std::io::Result<bool> {
        let Some(pending) = self.pending.pop_front() else {
            return Ok(false);
        };
        let line = match pending {
            PendingReply::Invalid(message) => return Err(std::io::Error::other(message)),
            PendingReply::Mux(receiver) => reply_line(receiver, self.timeout, &mut self.saw_busy)?,
        };
        let mut encoded = serde_json::to_vec(&line).map_err(std::io::Error::other)?;
        encoded.push(b'\n');
        self.read_buffer.extend_from_slice(&encoded);
        Ok(true)
    }
}

impl Read for MuxStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        while self.read_buffer.is_empty() {
            if self.write_buffer.contains(&b'\n') {
                self.submit_lines();
            }
            if !self.fill_reply()? {
                return Ok(0);
            }
        }
        let take = buffer.len().min(self.read_buffer.len());
        buffer[..take].copy_from_slice(&self.read_buffer[..take]);
        self.read_buffer.drain(..take);
        Ok(take)
    }
}

impl Write for MuxStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.write_buffer.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.submit_lines();
        Ok(())
    }
}

/// Runs `op` against a short-lived virtual QMP stream over `mux`. A full
/// multiplexer Control queue is reported as [`QmpBusy`]'s stable message so
/// callers with busy-retry loops keep their behavior.
pub(crate) fn with_mux_session<R>(
    mux: QmpMuxHandle,
    op_timeout: Duration,
    op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
) -> Result<R, String> {
    let stream = QmpStream::Mux(MuxStream::new(mux, op_timeout));
    let mut reader = BufReader::new(stream);
    let result = op(&mut reader);
    if reader.get_ref().saw_mux_busy() {
        return Err(QmpBusy.to_string());
    }
    result
}

/// Priority for a legacy command: `screendump` is preview work, every
/// other legacy command (input, typing, paste, queries, lifecycle) runs at
/// Control priority so stream input stays ahead of legacy bursts.
fn legacy_priority(command: &Value) -> QmpPriority {
    match command.get("execute").and_then(Value::as_str) {
        Some("screendump") => QmpPriority::Preview,
        _ => QmpPriority::Control,
    }
}

/// Waits for one multiplexer reply within `timeout` and encodes it as a QMP
/// reply object: `return` payload, QMP `error` object, or an I/O error for
/// transport/admission failures.
fn reply_line(
    mut receiver: oneshot::Receiver<Result<QmpReply, QmpMuxError>>,
    timeout: Duration,
    saw_busy: &mut bool,
) -> std::io::Result<Value> {
    let deadline = Instant::now() + timeout;
    let result = loop {
        match receiver.try_recv() {
            Ok(result) => break result,
            Err(oneshot::error::TryRecvError::Closed) => {
                return Err(std::io::Error::other(
                    "QMP multiplexer dropped the reply channel",
                ));
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("QMP multiplexer reply timed out after {timeout:?}"),
                    ));
                }
                std::thread::sleep(remaining.min(REPLY_POLL));
            }
        }
    };
    match result {
        Ok(reply) => Ok(json!({ "return": reply.value() })),
        Err(QmpMuxError::Rejected { class, desc }) => Ok(json!({
            "error": { "class": class, "desc": desc }
        })),
        Err(QmpMuxError::Busy) => {
            *saw_busy = true;
            Err(std::io::Error::other(QmpBusy::MESSAGE))
        }
        Err(error) => Err(std::io::Error::other(error.to_string())),
    }
}
