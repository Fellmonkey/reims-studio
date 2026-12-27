//! Bounded subprocess runner for the app-jobs platform seam.
//!
//! Commands are spawned directly with an argv vector (never through a
//! shell), stdin is closed, stdout and stderr are drained on reader
//! threads, and a timeout kills the child. Output is capped so a runaway
//! tool cannot exhaust memory.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::apps::platform::CommandOutcome;

/// Maximum captured stdout/stderr bytes per stream.
pub const MAX_CAPTURED_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

fn read_bounded(mut reader: impl Read) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = MAX_CAPTURED_OUTPUT_BYTES.saturating_sub(buffer.len());
                if room == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read.min(room)]);
            }
        }
    }
    buffer
}

/// Runs `program` with `args` under a timeout and captures both streams.
#[must_use]
pub fn run_command(program: &str, args: &[&str], timeout_ms: u64) -> CommandOutcome {
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return CommandOutcome::spawn_failed(error.to_string()),
    };
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let _ = out_tx.send(read_bounded(stdout));
        });
    }
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let _ = err_tx.send(read_bounded(stderr));
        });
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break None,
        }
    };
    let wait = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(100));
    let stdout = out_rx.recv_timeout(wait).unwrap_or_default();
    let stderr = err_rx
        .recv_timeout(Duration::from_millis(100))
        .unwrap_or_default();
    CommandOutcome {
        code: status.and_then(|status| status.code()),
        timed_out,
        spawn_error: None,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}
