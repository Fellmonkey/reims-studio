//! Minimal QMP client shared by the screen preview and suspend/resume.
//!
//! `reims-ctl` gives QEMU a Unix-domain QMP socket even on Windows, so the
//! socket is tried first; the TCP port from `settings.toml` is only a
//! fallback for engines that still publish QMP over TCP. This module owns
//! the connection, greeting and reply framing; callers own the commands
//! they send (`screendump`, migration, `quit`, …) over one connection.
//!
//! It also owns the one spelling table for key chords: both the CLI `key`
//! command and the guest-bootstrap typer spell chords through
//! [`parse_key_chord`], so `cmd+c` means Cmd+C everywhere.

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

/// The guest qcode for one modifier target, side-aware: the bare (left)
/// spellings map `Meta` to `meta_l`, the explicit right-side tokens
/// (`ctrl_r`, `alt_r`) keep their side (`Meta` → `meta_r`). `None` drops
/// the modifier from the chord.
fn target_qcode(target: reims_core::prelude::ModTarget, right: bool) -> Option<&'static str> {
    use reims_core::prelude::ModTarget;
    match (target, right) {
        (ModTarget::None, _) => None,
        (ModTarget::Ctrl, false) => Some("ctrl"),
        (ModTarget::Ctrl, true) => Some("ctrl_r"),
        (ModTarget::Alt, false) => Some("alt"),
        (ModTarget::Alt, true) => Some("alt_r"),
        (ModTarget::Meta, false) => Some("meta_l"),
        (ModTarget::Meta, true) => Some("meta_r"),
    }
}

/// Parses one key chord (`ctrl+c`, `cmd+space`) into QEMU qcode names,
/// applying the VM's per-modifier [`KeymapConfig`](reims_core::prelude::KeymapConfig).
///
/// Order: each `+`-separated part is trimmed and lowercased, friendly
/// aliases resolve to their modifier *group* (`control` joins `ctrl`,
/// `option`/`opt` join `alt`, and `cmd`/`command`/`meta`/`super`/`win` —
/// spellings of the same physical host key — join the Super group), then
/// each group is mapped through the config. A target of `None` drops the
/// token. Explicit `meta_l`/`meta_r` tokens name the guest key directly
/// and pass through unmapped, as do `shift`/`shift_r` (Shift means the
/// same on both sides) and every non-modifier key. A chord left empty by
/// the mapping is an error, as is an empty part (`ctrl++alt`).
///
/// # Errors
///
/// Returns why the chord is unusable: an empty part, or nothing left
/// after the keymap dropped every key.
pub(crate) fn parse_key_chord(
    chord: &str,
    keymap: reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        // Non-modifier keys — and the pass-through spellings `meta_l`,
        // `meta_r`, `shift`, `shift_r` — keep their normalized name; QEMU
        // judges anything it does not know.
        let mapped: Option<&str> = match normalized.as_str() {
            "ctrl" | "control" => target_qcode(keymap.ctrl, false),
            "ctrl_r" => target_qcode(keymap.ctrl, true),
            "alt" | "option" | "opt" => target_qcode(keymap.alt, false),
            "alt_r" => target_qcode(keymap.alt, true),
            "super" | "win" | "cmd" | "command" | "meta" => target_qcode(keymap.super_key, false),
            "escape" => Some("esc"),
            "enter" | "return" => Some("ret"),
            "space" => Some("spc"),
            other => {
                keys.push(other.to_owned());
                continue;
            }
        };
        if let Some(qcode) = mapped {
            keys.push(qcode.to_owned());
        }
    }
    if keys.is_empty() {
        return Err(format!(
            "key chord '{chord}' is empty after the keymap mapping"
        ));
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::parse_key_chord;
    use reims_core::prelude::{KeymapConfig, ModTarget};

    fn chord(text: &str, keymap: KeymapConfig) -> Vec<String> {
        parse_key_chord(text, keymap).expect("chord parses")
    }

    #[test]
    fn raw_keymap_keeps_host_modifiers_and_spells_cmd_as_meta_l() {
        let raw = KeymapConfig::raw();
        for spelling in ["cmd+c", "meta+c", "command+c", "super+c", "win+c"] {
            assert_eq!(chord(spelling, raw), ["meta_l", "c"], "{spelling}");
        }
        assert_eq!(chord("option+c", raw), ["alt", "c"]);
        assert_eq!(chord("ctrl+c", raw), ["ctrl", "c"]);
        assert_eq!(chord("ctrl+alt+delete", raw), ["ctrl", "alt", "delete"]);
        assert_eq!(chord("CTRL+C", raw), ["ctrl", "c"]);
        assert_eq!(chord("ctrl + c", raw), ["ctrl", "c"]);
        assert!(parse_key_chord("ctrl++alt", raw).is_err());
    }

    #[test]
    fn macos_keymap_sends_host_ctrl_as_guest_cmd() {
        let mac = KeymapConfig::macos();
        assert_eq!(chord("ctrl+c", mac), ["meta_l", "c"]);
        assert_eq!(chord("ctrl+alt+delete", mac), ["meta_l", "alt", "delete"]);
        assert_eq!(chord("ctrl_r+c", mac), ["meta_r", "c"]);
        assert_eq!(chord("cmd+c", mac), ["meta_l", "c"]);
        // An explicit guest-side meta token is never remapped.
        assert_eq!(chord("meta_r+c", mac), ["meta_r", "c"]);
    }

    #[test]
    fn per_modifier_targets_remap_or_drop_their_group() {
        let mut custom = KeymapConfig::raw();
        custom.alt = ModTarget::Ctrl;
        custom.super_key = ModTarget::None;
        assert_eq!(chord("option+c", custom), ["ctrl", "c"]);
        assert_eq!(chord("alt_r+c", custom), ["ctrl_r", "c"]);
        assert_eq!(chord("cmd+c", custom), ["c"]);
        assert!(parse_key_chord("win", custom).is_err());
        assert_eq!(chord("shift+cmd+a", custom), ["shift", "a"]);
    }

    /// Finds a bundled `qemu-system-x86_64` for the real-QEMU proof: the
    /// `REIMS_QEMU_BIN` override first, then the first
    /// `engines/<id>/bin/qemu-system-x86_64(.exe)` under the repo root
    /// (two levels up from this crate). `None` skips the test on machines
    /// without an engine bundle, mirroring the other presence-gated tests.
    fn bundled_qemu() -> Option<std::path::PathBuf> {
        if let Some(explicit) = std::env::var_os("REIMS_QEMU_BIN") {
            let path = std::path::PathBuf::from(explicit);
            return path.is_file().then_some(path);
        }
        let binary = if cfg!(windows) {
            "qemu-system-x86_64.exe"
        } else {
            "qemu-system-x86_64"
        };
        let engines = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("engines");
        let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(&engines)
            .ok()?
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path().join("bin").join(binary))
            .filter(|path| path.is_file())
            .collect();
        found.sort();
        found.into_iter().next()
    }

    /// Reads QMP lines until a command reply (`return`/`error`) arrives,
    /// skipping asynchronous events, like [`super::read_reply`] does for
    /// a socket — but over the child's stdout.
    fn read_reply(reader: &mut std::io::BufReader<std::process::ChildStdout>) -> serde_json::Value {
        use std::io::BufRead as _;
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).expect("qemu stdout");
            assert!(read > 0, "qemu closed the QMP stdio connection");
            let value: serde_json::Value =
                serde_json::from_str(line.trim()).expect("qemu reply is JSON");
            if value.get("return").is_some() || value.get("error").is_some() {
                return value;
            }
        }
    }

    /// Sends one command to the child QEMU and returns its reply.
    fn command(
        stdin: &mut std::process::ChildStdin,
        reader: &mut std::io::BufReader<std::process::ChildStdout>,
        command: &serde_json::Value,
    ) -> serde_json::Value {
        use std::io::Write as _;
        writeln!(stdin, "{command}").expect("write to qemu");
        stdin.flush().expect("flush to qemu");
        read_reply(reader)
    }

    /// Proves the parser's output against a real bundled QEMU: the chords
    /// it builds for `cmd+c` (raw keymap) and `ctrl+c` (macOS keymap) are
    /// accepted by `send-key` on a headless machine with no guest OS.
    ///
    /// Honest limit: this proves QEMU accepts and forwards the chord to
    /// its keyboard device. It does not prove a booted macOS performs
    /// Copy — that needs a real guest, which CI does not have.
    #[test]
    #[ignore = "needs a bundled qemu-system binary under engines/ (or REIMS_QEMU_BIN)"]
    fn real_qemu_accepts_parsed_key_chords() {
        use std::io::BufReader;
        let Some(qemu) = bundled_qemu() else {
            return;
        };
        let mut child = std::process::Command::new(&qemu)
            .args([
                "-display",
                "none",
                "-qmp",
                "stdio",
                "-machine",
                "none",
                "-m",
                "16",
                "-nodefaults",
                "-no-reboot",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn qemu");
        let mut stdin = child.stdin.take().expect("qemu stdin");
        let mut reader = BufReader::new(child.stdout.take().expect("qemu stdout"));

        // The greeting is one line before any reply is read.
        {
            use std::io::BufRead as _;
            let mut greeting = String::new();
            reader.read_line(&mut greeting).expect("qemu greeting");
            assert!(greeting.contains("\"QMP\""), "{greeting}");
        }
        let hello = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({ "execute": "qmp_capabilities" }),
        );
        assert!(hello.get("return").is_some(), "{hello}");

        // The schema is why the parser spells Cmd as meta_l: this QEMU's
        // QKeyCode enum has meta_l/meta_r and no bare "meta".
        let schema = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({ "execute": "query-qmp-schema" }),
        );
        let schema_text = schema.to_string();
        assert!(schema_text.contains("\"meta_l\""), "schema lists meta_l");
        assert!(
            !schema_text.contains("\"meta\""),
            "schema must not list a bare meta qcode"
        );

        for (label, keys) in [
            (
                "cmd+c (raw)",
                parse_key_chord("cmd+c", KeymapConfig::raw()).expect("raw chord"),
            ),
            (
                "ctrl+c (mac)",
                parse_key_chord("ctrl+c", KeymapConfig::macos()).expect("mac chord"),
            ),
        ] {
            let reply = command(
                &mut stdin,
                &mut reader,
                &serde_json::json!({
                    "execute": "send-key",
                    "arguments": {
                        "keys": keys
                            .iter()
                            .map(|key| serde_json::json!({ "type": "qcode", "data": key }))
                            .collect::<Vec<_>>(),
                        "hold-time": 100,
                    },
                }),
            );
            assert!(reply.get("return").is_some(), "{label} rejected: {reply}");
        }

        let _ = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({ "execute": "quit" }),
        );
        drop(stdin);
        let status = child.wait().expect("qemu exits");
        assert!(status.success(), "qemu status {status}");
    }
}
