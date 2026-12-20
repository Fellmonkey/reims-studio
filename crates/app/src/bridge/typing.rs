//! QMP key and text typing into the guest.
//!
//! The one-shot primitives here are shared by the recovery autoinstall
//! runner, the staged-paste press and the IME hook. The old screen-reading
//! bootstrap typer (SetupMachine over the vision probes) is gone: the
//! REIMSPROV provisioning image installs the guest agent before first
//! boot, and a non-provisioned guest is set up from the dashboard with the
//! visible bootstrap command or the reinstall action, never by typing
//! blind into whatever window has focus.

/// QMP send-key qcodes for one character (the shared table in
/// crate::qmp::char_qcodes), with the typer's error text.
fn key_combos(character: char) -> Result<Vec<&'static str>, String> {
    crate::qmp::char_qcodes(character)
        .ok_or_else(|| format!("cannot type character {character:?} via QMP"))
}

/// Presses one key combination in the guest over QMP.
pub(crate) fn press_keys(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    keys: &[&str],
) -> Result<(), String> {
    // An empty chord is QEMU's release-all-keys: the typer uses it to
    // clear any modifier a previous run left stuck in the guest.
    let label = if keys.is_empty() {
        String::from("release-all")
    } else {
        keys.join("+")
    };
    crate::qmp::send(reader, &crate::qmp::send_key_command(keys))
        .and_then(|()| crate::qmp::expect_success(crate::qmp::read_reply(reader)?))
        .map_err(|error| format!("send-key {label} failed: {error}"))
}

/// Clicks the absolute tablet point `(x, y)` (device units, `0..=32767`)
/// in the guest over QMP: move, press, release as separate commands (the
/// USB tablet polls, so a bundled press could come and go between polls —
/// the same command construction the CLI `click` command uses).
pub(crate) fn click_at(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    x: u32,
    y: u32,
) -> Result<(), String> {
    for command in crate::cli_cmd::pointer_commands(u64::from(x), u64::from(y), true) {
        crate::qmp::send(reader, &command)
            .and_then(|()| crate::qmp::expect_success(crate::qmp::read_reply(reader)?))
            .map_err(|error| format!("click at ({x}, {y}) failed: {error}"))?;
    }
    Ok(())
}

/// Types `text` into the guest keystroke by keystroke.
///
/// Releases every key before the first character and after the last:
/// a modifier left stuck by an earlier chord (a lost hold-time
/// release) would otherwise corrupt the whole run — observed live
/// as an endless `?` flood when Shift stayed down into a `/`.
pub(crate) fn type_text(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    text: &str,
) -> Result<(), String> {
    press_keys(reader, &[])?;
    for character in text.chars() {
        let keys = key_combos(character)?;
        press_keys(reader, &keys)?;
        std::thread::sleep(crate::qmp::KEY_PACE);
    }
    press_keys(reader, &[])
}

#[cfg(test)]
mod tests {
    use super::type_text;
    use crate::qmp::SessionKey;
    use crate::qmp::with_qmp_session;

    /// The pre-click the host-drop press sends is the CLI click's
    /// command construction: absolute move first, then left press and
    /// release as their own commands (the tablet polls between them).
    #[test]
    fn click_commands_move_then_press_and_release() {
        let commands = crate::cli_cmd::pointer_commands(16_384, 8_192, true);
        assert_eq!(commands.len(), 3);
        assert_eq!(
            commands[0],
            serde_json::json!({
                "execute": "input-send-event",
                "arguments": { "events": [
                    { "type": "abs", "data": { "axis": "x", "value": 16384 } },
                    { "type": "abs", "data": { "axis": "y", "value": 8192 } },
                ] }
            })
        );
        for (index, down) in [(1usize, true), (2usize, false)] {
            assert_eq!(
                commands[index],
                serde_json::json!({
                    "execute": "input-send-event",
                    "arguments": { "events": [
                        { "type": "btn", "data": { "button": "left", "down": down } },
                    ] }
                })
            );
        }
    }

    #[test]
    fn type_text_reaches_a_fake_guest_with_release_around_the_run() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let socket = directory.path().join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            crate::qmp::serve_fake_qmp(stream, |_request, _captured| {
                crate::qmp::FakeAction::AutoReply
            })
        });
        let key = SessionKey::new(Some(socket), 0);
        with_qmp_session(&key, |reader| type_text(reader, "ab"))
            .expect("typed into the fake guest");
        crate::qmp::invalidate_qmp_session();
        server.join().expect("fake guest thread");
    }
}
