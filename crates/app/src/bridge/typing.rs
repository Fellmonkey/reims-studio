use std::path::Path;

/// QMP send-key qcodes for one character (the shared table in
/// crate::qmp::char_qcodes), with the typer's error text.
fn key_combos(character: char) -> Result<Vec<&'static str>, String> {
    crate::qmp::char_qcodes(character)
        .ok_or_else(|| format!("cannot type character {character:?} via QMP"))
}

/// Presses one key combination in the guest over QMP.
pub(super) fn press_keys(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    keys: &[&str],
) -> Result<(), String> {
    let label = keys.join("+");
    crate::qmp::send(reader, &crate::qmp::send_key_command(keys))
        .and_then(|()| crate::qmp::expect_success(crate::qmp::read_reply(reader)?))
        .map_err(|error| format!("send-key {label} failed: {error}"))
}

/// Types `text` into the guest keystroke by keystroke.
fn type_text(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    text: &str,
) -> Result<(), String> {
    for character in text.chars() {
        let keys = key_combos(character)?;
        press_keys(reader, &keys)?;
        std::thread::sleep(crate::qmp::KEY_PACE);
    }
    Ok(())
}

/// Best-effort one-time guest setup without touching the guest by hand:
/// opens Spotlight (Cmd+Space), launches Terminal, and types the bootstrap
/// command. Assumes a US keyboard layout in the guest; with any other
/// layout the typed text comes out wrong and the manual command below the
/// button remains the fallback. Runs on a blocking thread.
///
/// # Errors
///
/// Returns why typing failed (no QMP answer, unsupported character).
pub(crate) fn type_bootstrap_into_guest(socket: &Path, command: &str) -> Result<(), String> {
    let key = crate::qmp::SessionKey::new(Some(socket.to_path_buf()), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        // Spotlight is Cmd+Space. The shared chord parser spells Cmd as
        // `meta_l` — the only bare-meta spelling QEMU accepts (its QKeyCode
        // enum has meta_l/meta_r, no "meta"; verified against the bundled
        // engine). Keep the right-side and F4 fallbacks for builds whose
        // keyboard device answers only those; a rejected combo presses
        // nothing. The mods-only pipeline is deliberate: key bindings must
        // never affect guest-setup typing.
        let mut last_error = String::new();
        let mut opened = false;
        let mut candidates: Vec<Vec<String>> = Vec::new();
        for spelling in ["cmd+spc", "meta_r+spc", "f4"] {
            if let Ok(keys) = crate::qmp::parse_key_chord_mods(
                spelling,
                &reims_core::prelude::KeymapConfig::raw(),
            ) {
                candidates.push(keys);
            }
        }
        for keys in &candidates {
            let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
            match press_keys(reader, &refs) {
                Ok(()) => {
                    opened = true;
                    break;
                }
                Err(error) => last_error = format!("{}: {error}", keys.join("+")),
            }
        }
        if !opened {
            return Err(format!("opening Spotlight (Cmd+Space): {last_error}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(900));
        type_text(reader, "Terminal")
            .map_err(|error| format!("typing Terminal into Spotlight: {error}"))?;
        press_keys(reader, &["ret"]).map_err(|error| format!("launching Terminal: {error}"))?;
        std::thread::sleep(std::time::Duration::from_millis(2000));
        type_text(reader, command).map_err(|error| format!("typing the setup command: {error}"))?;
        press_keys(reader, &["ret"])
            .map_err(|error| format!("running the setup command: {error}"))?;
        Ok(())
    })
}
