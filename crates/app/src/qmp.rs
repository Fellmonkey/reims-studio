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
        (ModTarget::Shift, false) => Some("shift"),
        (ModTarget::Shift, true) => Some("shift_r"),
    }
}

/// The canonical spelling of a host chord, for binding matching: every
/// alias of a modifier group collapses to the group name (`ctrl`,
/// `alt`, `shift`, `super` — Cmd spellings included), the base-key
/// aliases (`spc`, `ret`, `esc`) take their long form (`space`, `enter`,
/// `escape`), modifiers are deduplicated and emitted in the fixed
/// ctrl/alt/shift/super order, and base keys follow in their given
/// order. `alt+spc`, `ALT+SPACE` and `option+space` all canonicalize to
/// `alt+space`.
///
/// # Errors
///
/// Returns an error for an empty part (`ctrl++alt`, a blank chord).
pub(crate) fn canonical_host_chord(chord: &str) -> Result<String, String> {
    let (mods, base) = canonical_parts(chord)?;
    Ok(join_canonical(mods, &base))
}

/// Modifier group indexes in canonical order: ctrl, alt, shift, super.
const MOD_CTRL: usize = 0;
const MOD_ALT: usize = 1;
const MOD_SHIFT: usize = 2;
const MOD_SUPER: usize = 3;

/// The canonical groups and base tokens of a chord: modifier flags in
/// ctrl/alt/shift/super order plus the base tokens in given order.
fn canonical_parts(chord: &str) -> Result<([bool; 4], Vec<String>), String> {
    let mut mods = [false; 4];
    let mut base: Vec<String> = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        match normalized.as_str() {
            "ctrl" | "control" | "ctrl_r" => mods[MOD_CTRL] = true,
            "alt" | "option" | "opt" | "alt_r" => mods[MOD_ALT] = true,
            "shift" | "shift_r" => mods[MOD_SHIFT] = true,
            "cmd" | "command" | "meta" | "super" | "win" | "meta_l" | "meta_r" => {
                mods[MOD_SUPER] = true;
            }
            "spc" => base.push(String::from("space")),
            "ret" => base.push(String::from("enter")),
            "esc" => base.push(String::from("escape")),
            other => base.push(other.to_owned()),
        }
    }
    Ok((mods, base))
}

/// Joins canonical modifier flags and base tokens into a chord string.
fn join_canonical(mods: [bool; 4], base: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (present, name) in mods.into_iter().zip(["ctrl", "alt", "shift", "super"]) {
        if present {
            parts.push(String::from(name));
        }
    }
    parts.extend(base.iter().cloned());
    parts.join("+")
}

/// Parses one key chord (`ctrl+c`, `cmd+space`) into QEMU qcode names,
/// applying only the VM's per-modifier
/// [`KeymapConfig`](reims_core::prelude::KeymapConfig) mapping — never the
/// whole-chord bindings. The guest-setup typer uses this, so bindings
/// cannot leak into setup typing.
///
/// Order: each `+`-separated part is trimmed and lowercased, friendly
/// aliases resolve to their modifier *group* (`control` joins `ctrl`,
/// `option`/`opt` join `alt`, `cmd`/`command`/`meta`/`super`/`win` join
/// the Super group, and `shift` has its own row), then each group is
/// mapped through the config. A target of `None` drops the token.
/// Explicit `meta_l`/`meta_r` tokens name the guest key directly and
/// pass through unmapped, as does every non-modifier key. A chord left
/// empty by the mapping is an error, as is an empty part
/// (`ctrl++alt`).
///
/// # Errors
///
/// Returns why the chord is unusable: an empty part, or nothing left
/// after the keymap dropped every key.
pub(crate) fn parse_key_chord_mods(
    chord: &str,
    keymap: &reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        // Non-modifier keys — and the pass-through spellings `meta_l`,
        // `meta_r` — keep their normalized name; QEMU judges anything
        // it does not know.
        let mapped: Option<&str> = match normalized.as_str() {
            "ctrl" | "control" => target_qcode(keymap.ctrl, false),
            "ctrl_r" => target_qcode(keymap.ctrl, true),
            "alt" | "option" | "opt" => target_qcode(keymap.alt, false),
            "alt_r" => target_qcode(keymap.alt, true),
            "shift" => target_qcode(keymap.shift, false),
            "shift_r" => target_qcode(keymap.shift, true),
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

/// Parses one host chord through the full resolution pipeline: an
/// exact binding whose canonical host spelling equals the incoming
/// chord's wins, and its guest chord is the final intent — parsed with
/// aliases only (cmd→`meta_l`, option→`alt`, space→`spc`, modifiers
/// literal, so a guest `ctrl` stays `ctrl` even under the macOS
/// modifier preset), never re-matched. With no matching binding, the
/// chord goes through the per-modifier pipeline
/// ([`parse_key_chord_mods`]). Bindings carrying a `*` token, or whose
/// guest side does not parse, are invalid and skipped: a hand-edited
/// `vm.toml` must not make every `key` invocation fail.
///
/// # Errors
///
/// Returns why the chord is unusable, from canonicalization.
pub(crate) fn parse_key_chord(
    chord: &str,
    keymap: &reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let canonical = canonical_host_chord(chord)?;
    for binding in &keymap.bindings {
        if has_star_token(&binding.host) || has_star_token(&binding.guest) {
            continue;
        }
        if canonical_host_chord(&binding.host).ok().as_deref() == Some(canonical.as_str())
            && let Ok(keys) =
                parse_key_chord_mods(&binding.guest, &reims_core::prelude::KeymapConfig::raw())
        {
            return Ok(keys);
        }
    }
    parse_key_chord_mods(chord, keymap)
}

/// Whether a chord side carries a standalone `*` token. Bindings have
/// no wildcard: a `*` anywhere makes the rule invalid (skipped at
/// resolution, rejected by [`validate_key_binding`]).
fn has_star_token(side: &str) -> bool {
    side.split('+')
        .any(|part| part.trim().eq_ignore_ascii_case("*"))
}

/// Validates one candidate binding and returns the canonical host
/// chord. Both sides must canonicalize, neither may carry a `*` token,
/// and the guest side must parse under the raw modifier mapping, so
/// its validity never depends on the currently configured targets.
///
/// # Errors
///
/// Returns the canonicalization or parse error for either side.
pub(crate) fn validate_key_binding(host: &str, guest: &str) -> Result<String, String> {
    let canonical = canonical_host_chord(host)?;
    canonical_host_chord(guest)?;
    if has_star_token(host) || has_star_token(guest) {
        return Err(String::from("'*' is not a valid key in a binding"));
    }
    parse_key_chord_mods(guest, &reims_core::prelude::KeymapConfig::raw())?;
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::{
        canonical_host_chord, parse_key_chord, parse_key_chord_mods, validate_key_binding,
    };
    use reims_core::prelude::{KeyBinding, KeymapConfig, ModTarget};

    fn chord(text: &str, keymap: &KeymapConfig) -> Vec<String> {
        parse_key_chord(text, keymap).expect("chord parses")
    }

    #[test]
    fn raw_keymap_keeps_host_modifiers_and_spells_cmd_as_meta_l() {
        let raw = KeymapConfig::raw();
        for spelling in ["cmd+c", "meta+c", "command+c", "super+c", "win+c"] {
            assert_eq!(chord(spelling, &raw), ["meta_l", "c"], "{spelling}");
        }
        assert_eq!(chord("option+c", &raw), ["alt", "c"]);
        assert_eq!(chord("ctrl+c", &raw), ["ctrl", "c"]);
        assert_eq!(chord("ctrl+alt+delete", &raw), ["ctrl", "alt", "delete"]);
        assert_eq!(chord("CTRL+C", &raw), ["ctrl", "c"]);
        assert_eq!(chord("ctrl + c", &raw), ["ctrl", "c"]);
        assert!(parse_key_chord("ctrl++alt", &raw).is_err());
    }

    #[test]
    fn macos_keymap_sends_host_ctrl_as_guest_cmd() {
        let mac = KeymapConfig::macos();
        assert_eq!(chord("ctrl+c", &mac), ["meta_l", "c"]);
        assert_eq!(chord("ctrl+alt+delete", &mac), ["meta_l", "alt", "delete"]);
        assert_eq!(chord("ctrl_r+c", &mac), ["meta_r", "c"]);
        assert_eq!(chord("cmd+c", &mac), ["meta_l", "c"]);
        // An explicit guest-side meta token is never remapped.
        assert_eq!(chord("meta_r+c", &mac), ["meta_r", "c"]);
    }

    #[test]
    fn per_modifier_targets_remap_or_drop_their_group() {
        let mut custom = KeymapConfig::raw();
        custom.alt = ModTarget::Ctrl;
        custom.super_key = ModTarget::None;
        assert_eq!(chord("option+c", &custom), ["ctrl", "c"]);
        assert_eq!(chord("alt_r+c", &custom), ["ctrl_r", "c"]);
        assert_eq!(chord("cmd+c", &custom), ["c"]);
        assert!(parse_key_chord("win", &custom).is_err());
        assert_eq!(chord("shift+cmd+a", &custom), ["shift", "a"]);

        // The Shift row itself: dropped when its target is None.
        let mut no_shift = KeymapConfig::raw();
        no_shift.shift = ModTarget::None;
        assert_eq!(chord("shift+a", &no_shift), ["a"]);
    }

    fn binding(host: &str, guest: &str) -> KeyBinding {
        KeyBinding {
            host: String::from(host),
            guest: String::from(guest),
        }
    }

    #[test]
    fn canonical_host_chord_collapses_aliases_and_orders_modifiers() {
        let canon = |text: &str| canonical_host_chord(text).expect("canonical");
        assert_eq!(canon("alt+spc"), "alt+space");
        assert_eq!(canon("ALT+SPACE"), "alt+space");
        assert_eq!(canon("option+space"), "alt+space");
        assert_eq!(canon("cmd+space"), "super+space");
        assert_eq!(canon("ctrl+alt+delete"), "ctrl+alt+delete");
        assert_eq!(canon("super+shift+control+alt+x"), "ctrl+alt+shift+super+x");
        assert_eq!(canon("ctrl+ctrl+c"), "ctrl+c");
        assert_eq!(canon("ret"), "enter");
        assert_eq!(canon("esc"), "escape");
        assert!(canonical_host_chord("ctrl++alt").is_err());
    }

    #[test]
    fn exact_binding_wins_and_guest_is_literal_under_mac_mods() {
        let mut keymap = KeymapConfig::macos();
        keymap.bindings = vec![binding("alt+space", "cmd+space")];
        assert_eq!(chord("alt+space", &keymap), ["meta_l", "spc"]);
        assert_eq!(chord("ALT+SPACE", &keymap), ["meta_l", "spc"]);
        // A matched guest ctrl stays ctrl even under the Mac preset:
        // bindings name the final guest intent, aliases only.
        keymap.bindings = vec![binding("alt+x", "ctrl+x")];
        assert_eq!(chord("alt+x", &keymap), ["ctrl", "x"]);
        // The mods-only pipeline never sees bindings.
        assert_eq!(
            parse_key_chord_mods("alt+space", &KeymapConfig::raw()).expect("mods"),
            ["alt", "spc"]
        );
    }

    #[test]
    fn every_modifier_row_offers_every_target_side_preserving() {
        // The uniform target set: each group can become any modifier (or
        // none), right-side tokens keep their side.
        let mut keymap = KeymapConfig::raw();
        keymap.ctrl = ModTarget::Shift;
        keymap.alt = ModTarget::Ctrl;
        keymap.super_key = ModTarget::Alt;
        keymap.shift = ModTarget::Meta;
        assert_eq!(chord("ctrl+c", &keymap), ["shift", "c"]);
        assert_eq!(chord("ctrl_r+c", &keymap), ["shift_r", "c"]);
        assert_eq!(chord("alt+c", &keymap), ["ctrl", "c"]);
        assert_eq!(chord("alt_r+c", &keymap), ["ctrl_r", "c"]);
        assert_eq!(chord("cmd+c", &keymap), ["alt", "c"]);
        assert_eq!(chord("shift+c", &keymap), ["meta_l", "c"]);
        assert_eq!(chord("shift_r+c", &keymap), ["meta_r", "c"]);

        let mut bare = KeymapConfig::raw();
        bare.ctrl = ModTarget::None;
        bare.alt = ModTarget::None;
        bare.super_key = ModTarget::None;
        bare.shift = ModTarget::None;
        assert_eq!(chord("ctrl+alt+shift+cmd+x", &bare), ["x"]);
    }

    #[test]
    fn star_bindings_are_invalid_and_skipped() {
        let mut keymap = KeymapConfig::raw();
        keymap.bindings = vec![
            binding("ctrl+*", "cmd+*"),
            binding("alt+space", "cmd+space"),
        ];
        // The star rule never matches; the exact rule still applies.
        assert_eq!(chord("ctrl+c", &keymap), ["ctrl", "c"]);
        assert_eq!(chord("alt+space", &keymap), ["meta_l", "spc"]);
        assert!(validate_key_binding("ctrl+*", "cmd+*").is_err());
        assert!(validate_key_binding("ctrl+c", "cmd+*").is_err());
    }

    #[test]
    fn binding_validation_rejects_stars_and_empty_parts() {
        assert_eq!(
            validate_key_binding("ALT+SPACE", "cmd+space").expect("exact ok"),
            "alt+space"
        );
        assert!(validate_key_binding("", "cmd+c").is_err());
        assert!(validate_key_binding("alt+space", "").is_err());
        assert!(validate_key_binding("alt++space", "cmd+space").is_err());
        assert!(validate_key_binding("alt+space", "cmd++space").is_err());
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
                parse_key_chord("cmd+c", &KeymapConfig::raw()).expect("raw chord"),
            ),
            (
                "ctrl+c (mac)",
                parse_key_chord("ctrl+c", &KeymapConfig::macos()).expect("mac chord"),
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
