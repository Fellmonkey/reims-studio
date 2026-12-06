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
pub(crate) fn copy_dropped_file(source: &Path, share_dir: &Path) -> Result<String, String> {
    if !source.exists() {
        return Err(format!("{} no longer exists", source.display()));
    }
    let incoming = share_dir.join("incoming");
    std::fs::create_dir_all(&incoming)
        .map_err(|error| format!("cannot create the incoming folder: {error}"))?;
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
    let count = copy_recursive(source, &destination)?;
    Ok(match count {
        1 => String::from("1 file copied to ReimsShare/incoming"),
        _ => format!("{count} files copied to ReimsShare/incoming"),
    })
}

pub(crate) fn copy_recursive(source: &Path, destination: &Path) -> Result<u64, String> {
    let metadata = std::fs::metadata(source)
        .map_err(|error| format!("cannot read {}: {error}", source.display()))?;
    if metadata.is_dir() {
        std::fs::create_dir_all(destination)
            .map_err(|error| format!("cannot create {}: {error}", destination.display()))?;
        let mut count = 0;
        let entries = std::fs::read_dir(source)
            .map_err(|error| format!("cannot list {}: {error}", source.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot list the dropped folder: {error}"))?;
            count += copy_recursive(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(count)
    } else {
        std::fs::copy(source, destination)
            .map(|_| 1)
            .map_err(|error| format!("cannot copy {}: {error}", source.display()))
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
        studio.push_log("guest bridge not started: bridge port is invalid");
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
    studio.push_log("guest bridge service started in the launcher process");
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
    }
}

/// Pushes host clipboard text to the guest through the loopback bridge.
pub(crate) fn post_clipboard(port: u16, token: &str, text: &str) -> Result<(), String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}/clipboard");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| format!("bridge clipboard write failed: {error}"))
}

/// Reads the current guest clipboard text through the loopback bridge.
pub(crate) fn guest_clipboard_task(port: u16, token: String) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
                let url = format!("http://127.0.0.1:{port}/clipboard");
                let mut response = agent
                    .get(&url)
                    .header("Authorization", format!("Bearer {token}"))
                    .call()
                    .map_err(|error| format!("bridge clipboard read failed: {error}"))?;
                response
                    .body_mut()
                    .read_to_string()
                    .map_err(|error| format!("bridge clipboard body failed: {error}"))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::GuestClipboardRead,
    )
}
