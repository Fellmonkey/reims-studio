//! Ignored live probe: X11 round-trip under a real X server (Xvfb).
//!
//! Mirrors `reims-platform`'s ignored live clipboard probes: ignored
//! by default because it needs a display. Run with:
//!
//! ```sh
//! xvfb-run -a cargo test -p reims-clip-tool --test x11_round_trip -- --ignored --nocapture
//! ```
//!
//! The probe early-returns (pass) when `DISPLAY` is unset, so a
//! session-less `--run-ignored` CI run has nothing to round-trip
//! through. Unix-only: the helper's serving child is a Unix process.
//!
//! Note: the last write leaves the serving child owning the
//! selection; Xvfb teardown at the end of the CI step reaps it, and
//! no local cleanup can address an orphaned grandchild by pid.

#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Stdio};

/// Path to the built `reims-clip-tool` binary (Cargo sets
/// `CARGO_BIN_EXE_<name>` for integration tests of the same package).
fn helper() -> Option<std::path::PathBuf> {
    option_env!("CARGO_BIN_EXE_reims-clip-tool").map(std::path::PathBuf::from)
}

/// Unwraps a probe `Result` with `context` as the panic message.
/// (Written out instead of `expect`: integration-test crates are not
/// `cfg(test)`, so the workspace `allow-expect-in-tests` config does
/// not cover this file and clippy flags `expect` here.)
fn must<T>(result: Result<T, impl std::fmt::Display>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("{context}: {error}"),
    }
}

/// Spawns the helper, feeds `payload` on stdin, asserts exit 0.
fn write_payload(helper: &std::path::Path, mime: &str, payload: &[u8]) {
    let mut child = must(
        Command::new(helper)
            .args(["-selection", "clipboard", "-t", mime])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn(),
        "spawn helper write",
    );
    let Some(mut stdin) = child.stdin.take() else {
        panic!("helper stdin");
    };
    must(stdin.write_all(payload), "feed helper stdin");
    drop(stdin);
    let output = must(child.wait_with_output(), "wait helper write");
    assert!(
        output.status.success(),
        "helper write failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Spawns the helper read, asserts exit 0, returns stdout bytes.
fn read_payload(helper: &std::path::Path, mime: &str) -> Vec<u8> {
    let output = must(
        Command::new(helper)
            .args(["-o", "-selection", "clipboard", "-t", mime])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
        "run helper read",
    );
    assert!(
        output.status.success(),
        "helper read of {mime} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
#[ignore = "needs an X server (Xvfb): run with --ignored under xvfb-run"]
fn x11_write_read_and_targets_round_trip() {
    if std::env::var_os("DISPLAY").is_none_or(|value| value.is_empty()) {
        // Session-less --run-ignored runner: nothing to round-trip.
        return;
    }
    let Some(helper) = helper() else {
        panic!("CARGO_BIN_EXE_reims-clip-tool not set (run via cargo test)");
    };

    let payload: &[u8] = b"file:///tmp/reims-clip-tool-probe.txt\r\n";
    write_payload(&helper, "text/uri-list", payload);

    let targets = read_payload(&helper, "TARGETS");
    let targets = String::from_utf8_lossy(&targets).into_owned();
    assert!(targets.contains("TARGETS"), "targets listing: {targets:?}");
    assert!(
        targets.contains("text/uri-list"),
        "targets must advertise the payload mime: {targets:?}"
    );
    assert!(
        targets.contains("UTF8_STRING"),
        "text payloads must advertise UTF8_STRING: {targets:?}"
    );
    // All four advertised text aliases must be listed (audit A-1).
    for alias in [
        "UTF8_STRING",
        "STRING",
        "text/plain",
        "text/plain;charset=utf-8",
    ] {
        assert!(
            targets.contains(alias),
            "targets must advertise the text alias {alias}: {targets:?}"
        );
    }

    assert_eq!(read_payload(&helper, "text/uri-list"), payload);
    assert_eq!(read_payload(&helper, "UTF8_STRING"), payload);

    // A second write replaces the first owner (X11 semantics); the
    // read must observe the new payload, not the old one.
    let replacement: &[u8] = b"replacement\r\n";
    write_payload(&helper, "text/plain", replacement);
    assert_eq!(read_payload(&helper, "text/plain"), replacement);

    // ≥1 MiB payload round-trip: a deterministic pattern served as a
    // single plain property and read back byte-for-byte. Servers
    // without BIG-REQUESTS may refuse a request this large (see the
    // crate docs on serving limits); Xvfb in CI accepts it.
    let pattern: Vec<u8> = (0u8..=250).collect();
    let mut large: Vec<u8> = Vec::with_capacity(1024 * 1024);
    while large.len() < 1024 * 1024 {
        large.extend_from_slice(&pattern);
    }
    large.truncate(1024 * 1024);
    write_payload(&helper, "application/octet-stream", &large);
    assert_eq!(read_payload(&helper, "application/octet-stream"), large);
}
