//! Guest bridge: dropped-file copying and the in-process clipboard bridge.
use crate::Message;
use crate::Studio;
use iced::Task;
use std::path::Path;

/// Copies one dropped file or folder into `<share>/incoming`, timestamped so
/// repeated drops of the same name never overwrite each other.
///
/// # Errors
///
/// Returns a human-readable reason when the source is missing or cannot be
/// copied.
pub(crate) fn copy_dropped_file(
    source: &Path,
    share_dir: &Path,
    tr: &crate::i18n::Translator,
) -> Result<String, String> {
    if !source.exists() {
        return Err(tr.format_args(
            "act-drop-gone",
            Some(&crate::i18n::make_args([(
                "path",
                crate::i18n::owned_arg(source.display().to_string()),
            )])),
        ));
    }
    let incoming = share_dir.join("incoming");
    std::fs::create_dir_all(&incoming).map_err(|error| {
        tr.format_args(
            "act-drop-create-folder",
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(error.to_string()),
            )])),
        )
    })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let file_name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("dropped"));
    let mut destination = incoming.join(format!("{stamp}-{file_name}"));
    let mut collision = 2;
    while destination.exists() {
        destination = incoming.join(format!("{stamp}-{collision}-{file_name}"));
        collision += 1;
    }
    let count = copy_recursive(source, &destination, tr)?;
    Ok(tr.format_args(
        "act-files-copied",
        Some(&crate::i18n::make_args([(
            "count",
            crate::i18n::num_arg(count),
        )])),
    ))
}

pub(crate) fn copy_recursive(
    source: &Path,
    destination: &Path,
    tr: &crate::i18n::Translator,
) -> Result<u64, String> {
    let path_err = |key: &str, path: &Path, error: std::io::Error| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([
                ("path", crate::i18n::owned_arg(path.display().to_string())),
                ("error", crate::i18n::owned_arg(error.to_string())),
            ])),
        )
    };
    let metadata =
        std::fs::metadata(source).map_err(|error| path_err("act-drop-read", source, error))?;
    if metadata.is_dir() {
        std::fs::create_dir_all(destination)
            .map_err(|error| path_err("act-drop-create", destination, error))?;
        let mut count = 0;
        let entries =
            std::fs::read_dir(source).map_err(|error| path_err("act-drop-list", source, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                tr.format_args(
                    "act-drop-list-folder",
                    Some(&crate::i18n::make_args([(
                        "error",
                        crate::i18n::owned_arg(error.to_string()),
                    )])),
                )
            })?;
            count += copy_recursive(&entry.path(), &destination.join(entry.file_name()), tr)?;
        }
        Ok(count)
    } else {
        std::fs::copy(source, destination)
            .map(|_| 1)
            .map_err(|error| path_err("act-drop-copy", source, error))
    }
}

/// Starts the guest bridge inside the launcher process.
///
/// The bridge is a library in this workspace, not a separate binary that must
/// be packaged next to the launcher. Reims-Go uses the same in-process model:
/// the guest only needs an HTTP endpoint on loopback, so a child process adds
/// a packaging failure mode without adding isolation.
pub(crate) fn start_bridge(studio: &mut Studio) -> Task<Message> {
    if studio.bridge.stop.is_some() {
        return Task::none();
    }
    let Ok(port) = studio.form.bridge_port.trim().parse::<u16>() else {
        studio.push_log(studio.locale.tr("act-bridge-port-invalid-log"));
        return Task::none();
    };
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    let config = reims_guest_bridge::BridgeConfig::new(
        port,
        token.trim(),
        studio.portable_root.join("share"),
    );
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    studio.bridge.stop = Some(stop);
    studio.bridge.healthy = true;
    studio.push_log(studio.locale.tr("act-bridge-started-log"));
    Task::perform(
        async move {
            let server = reims_guest_bridge::serve(config);
            tokio::select! {
                result = server => result.map_err(|error| error.to_string()),
                // The receiver is dropped when the VM stops; the server then
                // exits and the task reports a clean shutdown.
                _ = stopped => Ok(()),
            }
        },
        Message::BridgeExited,
    )
}

pub(crate) fn stop_bridge(studio: &mut Studio) {
    if let Some(stop) = studio.bridge.stop.take() {
        // The receiver may already be gone when the server failed to bind.
        // Its exit is reported through BridgeExited either way.
        let _ = stop.send(());
        studio.bridge.healthy = false;
        studio.bridge.clipboard_pending = false;
        studio.bridge.network_pending = false;
        studio.bridge.network_report = None;
        studio.bridge.auto_setup_tried = false;
        studio.bridge.agent_active = false;
    }
}

/// Pushes host clipboard text to the guest through the loopback bridge.
pub(crate) fn post_clipboard(
    port: u16,
    token: &str,
    text: &str,
    tr: &crate::i18n::Translator,
) -> Result<(), String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}/clipboard");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| {
            tr.format_args(
                "clip-write-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            )
        })
}

/// Reads the current guest clipboard text through the loopback bridge.
pub(crate) fn guest_clipboard_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let tr = crate::i18n::Translator::new(locale);
                let with_error = |key: &str, error: String| {
                    tr.format_args(
                        key,
                        Some(&crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error),
                        )])),
                    )
                };
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
                let url = format!("http://127.0.0.1:{port}/clipboard");
                let mut response = agent
                    .get(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .call()
                    .map_err(|error| with_error("clip-read-failed", error.to_string()))?;
                response
                    .body_mut()
                    .read_to_string()
                    .map_err(|error| with_error("clip-body-failed", error.to_string()))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::GuestClipboardRead,
    )
}

/// Reads the guest agent's network report through the loopback bridge: its
/// interface addresses and default gateway, as text lines the agent posts.
pub(crate) fn guest_network_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let tr = crate::i18n::Translator::new(locale);
                let with_error = |key: &str, error: String| {
                    tr.format_args(
                        key,
                        Some(&crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error),
                        )])),
                    )
                };
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
                let url = format!("http://127.0.0.1:{port}/network");
                let mut response = agent
                    .get(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .call()
                    .map_err(|error| with_error("clip-network-read-failed", error.to_string()))?;
                response
                    .body_mut()
                    .read_to_string()
                    .map_err(|error| with_error("clip-network-body-failed", error.to_string()))
            })
            .await
            .unwrap_or_else(|error| Err(format!("network task failed: {error}")))
        },
        Message::GuestNetworkRead,
    )
}

/// QMP `send-key` qcodes for one character on a US keyboard layout, with a
/// leading `shift` key name for shifted symbols.
fn key_combos(character: char) -> Result<Vec<&'static str>, String> {
    let keys: &[&str] = match character {
        'a' => &["a"],
        'b' => &["b"],
        'c' => &["c"],
        'd' => &["d"],
        'e' => &["e"],
        'f' => &["f"],
        'g' => &["g"],
        'h' => &["h"],
        'i' => &["i"],
        'j' => &["j"],
        'k' => &["k"],
        'l' => &["l"],
        'm' => &["m"],
        'n' => &["n"],
        'o' => &["o"],
        'p' => &["p"],
        'q' => &["q"],
        'r' => &["r"],
        's' => &["s"],
        't' => &["t"],
        'u' => &["u"],
        'v' => &["v"],
        'w' => &["w"],
        'x' => &["x"],
        'y' => &["y"],
        'z' => &["z"],
        'A' => &["shift", "a"],
        'B' => &["shift", "b"],
        'C' => &["shift", "c"],
        'D' => &["shift", "d"],
        'E' => &["shift", "e"],
        'F' => &["shift", "f"],
        'G' => &["shift", "g"],
        'H' => &["shift", "h"],
        'I' => &["shift", "i"],
        'J' => &["shift", "j"],
        'K' => &["shift", "k"],
        'L' => &["shift", "l"],
        'M' => &["shift", "m"],
        'N' => &["shift", "n"],
        'O' => &["shift", "o"],
        'P' => &["shift", "p"],
        'Q' => &["shift", "q"],
        'R' => &["shift", "r"],
        'S' => &["shift", "s"],
        'T' => &["shift", "t"],
        'U' => &["shift", "u"],
        'V' => &["shift", "v"],
        'W' => &["shift", "w"],
        'X' => &["shift", "x"],
        'Y' => &["shift", "y"],
        'Z' => &["shift", "z"],
        '0' => &["0"],
        '1' => &["1"],
        '2' => &["2"],
        '3' => &["3"],
        '4' => &["4"],
        '5' => &["5"],
        '6' => &["6"],
        '7' => &["7"],
        '8' => &["8"],
        '9' => &["9"],
        ' ' => &["spc"],
        '\n' => &["ret"],
        '-' => &["minus"],
        '_' => &["shift", "minus"],
        '=' => &["equal"],
        '+' => &["shift", "equal"],
        '/' => &["slash"],
        '?' => &["shift", "slash"],
        '.' => &["dot"],
        ',' => &["comma"],
        ':' => &["shift", "semicolon"],
        ';' => &["semicolon"],
        '|' => &["shift", "backslash"],
        '\\' => &["backslash"],
        '@' => &["shift", "2"],
        '$' => &["shift", "4"],
        '%' => &["shift", "5"],
        '^' => &["shift", "6"],
        '&' => &["shift", "7"],
        '*' => &["shift", "8"],
        '(' => &["shift", "9"],
        ')' => &["shift", "0"],
        '\'' => &["apostrophe"],
        '"' => &["shift", "apostrophe"],
        '`' => &["grave_accent"],
        '~' => &["shift", "grave_accent"],
        '[' => &["bracket_left"],
        ']' => &["bracket_right"],
        '{' => &["shift", "bracket_left"],
        '}' => &["shift", "bracket_right"],
        '<' => &["shift", "comma"],
        '>' => &["shift", "dot"],
        _ => return Err(format!("cannot type character {character:?} via QMP")),
    };
    Ok(keys.to_vec())
}

/// Presses one key combination in the guest over QMP.
fn press_keys(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    keys: &[&str],
) -> Result<(), String> {
    let label = keys.join("+");
    let keys: Vec<serde_json::Value> = keys
        .iter()
        .map(|data| serde_json::json!({ "type": "qcode", "data": data }))
        .collect();
    crate::qmp::send(
        reader,
        &serde_json::json!({ "execute": "send-key", "arguments": { "keys": keys, "hold-time": 100 } }),
    )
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
        std::thread::sleep(std::time::Duration::from_millis(35));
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
    let mut reader = crate::qmp::connect_unix(socket, std::time::Duration::from_secs(5))
        .map_err(|error| format!("connecting to the guest QMP socket: {error}"))?;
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
        if let Ok(keys) =
            crate::qmp::parse_key_chord_mods(spelling, &reims_core::prelude::KeymapConfig::raw())
        {
            candidates.push(keys);
        }
    }
    for keys in &candidates {
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        match press_keys(&mut reader, &refs) {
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
    type_text(&mut reader, "Terminal")
        .map_err(|error| format!("typing Terminal into Spotlight: {error}"))?;
    press_keys(&mut reader, &["ret"]).map_err(|error| format!("launching Terminal: {error}"))?;
    std::thread::sleep(std::time::Duration::from_millis(2000));
    type_text(&mut reader, command)
        .map_err(|error| format!("typing the setup command: {error}"))?;
    press_keys(&mut reader, &["ret"])
        .map_err(|error| format!("running the setup command: {error}"))?;
    Ok(())
}
