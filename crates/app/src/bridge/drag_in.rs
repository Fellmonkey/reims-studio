//! Native drag-in coordinator: the launcher end of the live host-drag
//! protocol. Engine events start a real macOS drag source inside the guest
//! through the agent's longpoll/overlay helper, drive it with QMP absolute
//! pointer events while the host drag is over the image, and answer the
//! engine's drop with whether the guest accepted the files.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use reims_guest_bridge::{
    DragEffect, DragInCommand, DragInGuestEvent, DragInRelay, HostDragEvent, HostDragPhase,
};
use serde_json::{Value, json};

/// How long the guest's native drag source has to come on screen before the
/// session is abandoned.
const READY_WAIT: Duration = Duration::from_millis(4000);
/// How long after pressing the panel the guest has to confirm that its native
/// drag began; a press that misses the panel is released before then.
const CONFIRM_WAIT: Duration = Duration::from_millis(2500);
/// How long a dropped guest drag has to end before the engine is answered
/// with no effect.
const DROP_WAIT: Duration = Duration::from_secs(6);
/// How long `overlayd`'s drag panel gets on screen before its centre is pressed:
/// the panel is ordered front from the helper's timer and AppKit commits the
/// window order only after that run-loop turn returns, so a click that arrives
/// immediately can pass through to the app underneath and leave the source
/// waiting until its `no-press` timeout. A missed press is retried with a fresh
/// panel (up to [`MAX_PANEL_RETRIES`] times).
const PANEL_SETTLE: Duration = Duration::from_millis(200);
/// How many fresh panels a drag-in session may ask for after the guest
/// reported `no-press` (a missed first press or a QMP-busy start). Each retry
/// resets the ready wait; a genuinely wedged guest still gives up.
const MAX_PANEL_RETRIES: u32 = 3;
/// How long a QMP release/cancel may keep retrying while another launcher
/// operation briefly owns the socket (`QmpBusy`).
const BUSY_RELEASE_WAIT: Duration = Duration::from_secs(3);
/// How long accepted drags stay readable for the target's copy from `~/ReimsShare`.
const ACCEPTED_CLEANUP_DELAY: Duration = Duration::from_secs(600);
/// How long a cancelled or rejected staging dir is kept.
const CANCELLED_CLEANUP_DELAY: Duration = Duration::from_secs(5);

/// One message to the coordinator thread.
enum Message {
    Engine {
        event: HostDragEvent,
        reply: Option<tokio::sync::oneshot::Sender<DragEffect>>,
    },
    Guest(DragInGuestEvent),
}

/// One live drag-in session.
struct Active {
    id: u64,
    staged_dir: PathBuf,
    ready_at: Instant,
    /// The host pointer's place at the enter, as the guest panel's normalized
    /// start position (re-sent when a missed panel is retried).
    start: (f64, f64),
    /// The guest share paths of the staged files (re-sent on a panel retry).
    files: Vec<String>,
    /// Fresh panels this session has asked for after a `no-press`.
    tries: u32,
    /// The host pointer's latest place over the guest image.
    position: (f64, f64),
    in_image: bool,
    /// The pointer button has been pressed at the guest panel.
    started: bool,
    /// The guest confirmed that the panel received the press and its native
    /// drag began. Pointer motion and the release are held until then, so a
    /// missed press cannot drag whatever app is under the pointer.
    confirmed: bool,
    pressed_at: Option<Instant>,
    dropped_at: Option<Instant>,
    drop_reply: Option<tokio::sync::oneshot::Sender<DragEffect>>,
}

/// Installs the live drag-in handlers on `relay` and starts its coordinator thread.
pub(crate) fn start(root: &Path, vm: &str, relay: &DragInRelay) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel::<Message>();
    let engine_sender = sender.clone();
    relay.set_host_handler(Arc::new(move |event, reply| {
        let _ = engine_sender.send(Message::Engine { event, reply });
    }));
    let guest_sender = sender.clone();
    relay.set_guest_sink(Arc::new(move |event| {
        let _ = guest_sender.send(Message::Guest(event));
    }));
    let root = root.to_path_buf();
    let vm = vm.to_owned();
    let relay = relay.clone();
    std::thread::Builder::new()
        .name(String::from("reims-studio.drag-in"))
        .spawn(move || run(&root, &vm, relay, receiver))
        .map(|_| ())
        .map_err(|error| format!("drag-in coordinator did not start: {error}"))
}

/// Creates a fresh relay with its drag-in coordinator installed for `vm`.
///
/// A stream session whose VM bridge has no coordinator (a non-active VM
/// today) uses this to wire its own relay; the coordinator thread lives for
/// the rest of the process.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "consumed by the stream engine integration for non-active stream VMs"
    )
)]
pub(crate) fn start_drag_in_for(root: &Path, vm: &str) -> Result<DragInRelay, String> {
    let relay = DragInRelay::new();
    start(root, vm, &relay)?;
    Ok(relay)
}

fn run(root: &Path, vm: &str, relay: DragInRelay, receiver: Receiver<Message>) {
    let share = crate::vm::share_dir(root, vm);
    let socket = crate::actions::ctl::qmp_socket_path(root, vm);
    let staging = share.join(".drag-in");
    let _ = std::fs::remove_dir_all(&staging);
    let log_path = root.join("clipboard-guest").join("drag-in.log");
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut active: Option<Active> = None;
    let mut next_id = 0_u64;
    loop {
        let wait = if active.is_some() {
            Duration::from_millis(25)
        } else {
            Duration::from_secs(60)
        };
        match receiver.recv_timeout(wait) {
            Ok(Message::Engine { event, reply }) => {
                handle_engine(
                    &share,
                    &socket,
                    &log_path,
                    &relay,
                    &mut active,
                    &mut next_id,
                    event,
                    reply,
                );
            }
            Ok(Message::Guest(event)) => {
                handle_guest(&relay, &socket, &log_path, &mut active, event);
            }
            Err(RecvTimeoutError::Timeout) => {
                expire(&relay, &socket, &mut active);
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Appends one drag-in coordinator line to the launcher's drag-in log.
fn log_line(path: &Path, line: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the coordinator's live session state and its side-effect seams travel together"
)]
fn handle_engine(
    share: &Path,
    socket: &Path,
    log_path: &Path,
    relay: &DragInRelay,
    active: &mut Option<Active>,
    next_id: &mut u64,
    event: HostDragEvent,
    reply: Option<tokio::sync::oneshot::Sender<DragEffect>>,
) {
    match event.phase {
        HostDragPhase::Enter => {
            if let Some(old) = active.take() {
                abort_session(relay, socket, old);
            }
            *next_id = next_id.saturating_add(1);
            let id = *next_id;
            match stage_files(share, id, &event.paths) {
                Ok((staged_dir, files)) => {
                    let (x, y) = (event.norm_x, event.norm_y);
                    relay.send_command(DragInCommand::Start {
                        id,
                        x,
                        y,
                        files: files.clone(),
                    });
                    *active = Some(Active {
                        id,
                        staged_dir,
                        ready_at: Instant::now(),
                        start: (x, y),
                        files,
                        tries: 0,
                        position: (x, y),
                        in_image: event.in_image,
                        started: false,
                        confirmed: false,
                        pressed_at: None,
                        dropped_at: None,
                        drop_reply: None,
                    });
                }
                Err(error) => {
                    log_line(
                        log_path,
                        &format!("drag-in: could not stage host files: {error}"),
                    );
                    if let Some(reply) = reply {
                        let _ = reply.send(DragEffect::None);
                    }
                }
            }
        }
        HostDragPhase::Over => {
            if let Some(session) = active.as_mut() {
                session.position = (event.norm_x, event.norm_y);
                session.in_image = event.in_image;
                if session.started
                    && session.confirmed
                    && let Err(error) = move_pointer(socket, session.position)
                {
                    log_line(log_path, &format!("drag-in: pointer move failed: {error}"));
                }
            }
        }
        HostDragPhase::Leave => {
            if let Some(session) = active.take() {
                abort_session(relay, socket, session);
            }
        }
        HostDragPhase::Drop => {
            let Some(session) = active.as_mut() else {
                // No guest source is under the pointer: make sure no button
                // from an earlier missed press stays held, and refuse the drop.
                let _ = with_busy_retry(BUSY_RELEASE_WAIT, || send_button(socket, false));
                crate::qmp::invalidate_qmp_session();
                if let Some(reply) = reply {
                    let _ = reply.send(DragEffect::None);
                }
                return;
            };
            session.position = (event.norm_x, event.norm_y);
            session.dropped_at = Some(Instant::now());
            session.drop_reply = reply;
            if session.started
                && session.confirmed
                && let Err(error) = with_busy_retry(BUSY_RELEASE_WAIT, || {
                    move_and_release(socket, session.position)
                })
            {
                log_line(
                    log_path,
                    &format!("drag-in: drop pointer release failed: {error}"),
                );
                if let Some(reply) = session.drop_reply.take() {
                    let _ = reply.send(DragEffect::None);
                }
                if let Some(old) = active.take() {
                    abort_session(relay, socket, old);
                }
            }
        }
    }
}

fn handle_guest(
    relay: &DragInRelay,
    socket: &Path,
    log_path: &Path,
    active: &mut Option<Active>,
    event: DragInGuestEvent,
) {
    match event {
        DragInGuestEvent::Ready { id, x, y } => {
            let Some(session) = active.as_mut() else {
                return;
            };
            if session.id != id || session.started {
                return;
            }
            if !session.in_image {
                if let Some(old) = active.take() {
                    finish_without_guest(relay, socket, old, DragEffect::None);
                }
                return;
            }
            // Press at the panel's own centre (reported by the guest), not at
            // the host pointer's latest place: the panel is where the guest
            // placed it when the drag started, and the host pointer may have
            // moved since. Only the confirmation of a native drag lets the
            // pointer follow the host.
            std::thread::sleep(PANEL_SETTLE);
            match start_drag(socket, (x, y)) {
                Ok(()) => {
                    session.started = true;
                    session.pressed_at = Some(Instant::now());
                }
                Err(error) if error == crate::qmp::QmpBusy::MESSAGE => {
                    // The press was not sent: a preview dump or another
                    // operation owns QMP right now. Leave the session waiting;
                    // overlayd's `no-press` timeout clears this panel and the
                    // retry below asks for a fresh one once QMP is free.
                    log_line(
                        log_path,
                        &format!("drag-in: guest drag start deferred: {error}"),
                    );
                }
                Err(error) => {
                    log_line(
                        log_path,
                        &format!("drag-in: starting guest drag failed: {error}"),
                    );
                    if let Some(old) = active.take() {
                        abort_session(relay, socket, old);
                    }
                }
            }
        }
        DragInGuestEvent::Started { id } => {
            let Some(session) = active.as_mut() else {
                return;
            };
            if session.id != id || !session.started || session.confirmed {
                return;
            }
            session.confirmed = true;
            let target = session.position;
            let result = if session.dropped_at.is_some() {
                with_busy_retry(BUSY_RELEASE_WAIT, || move_and_release(socket, target))
            } else {
                move_pointer(socket, target)
            };
            if let Err(error) = result {
                log_line(
                    log_path,
                    &format!("drag-in: moving the native guest drag failed: {error}"),
                );
                if let Some(old) = active.take() {
                    abort_session(relay, socket, old);
                }
            }
        }
        DragInGuestEvent::Ended { id, accepted } => {
            let Some(session) = active.as_ref() else {
                return;
            };
            if session.id != id {
                return;
            }
            // A native drag that ended before the host dropped leaves the
            // button up (or releases one that was pressed and then ended);
            // never let it stay held in the guest.
            if session.started {
                let _ = with_busy_retry(BUSY_RELEASE_WAIT, || send_button(socket, false));
            }
            let effect = if accepted {
                DragEffect::Copy
            } else {
                DragEffect::None
            };
            if let Some(mut session) = active.take() {
                if let Some(reply) = session.drop_reply.take() {
                    let _ = reply.send(effect);
                }
                crate::qmp::invalidate_qmp_session();
                schedule_cleanup(
                    session.staged_dir,
                    if accepted {
                        ACCEPTED_CLEANUP_DELAY
                    } else {
                        CANCELLED_CLEANUP_DELAY
                    },
                );
            }
        }
        DragInGuestEvent::Failed { id, reason } => {
            log_line(
                log_path,
                &format!("drag-in: guest source failed ({id}): {reason}"),
            );
            let retry = active.as_ref().is_some_and(|session| {
                session.id == id && panel_retry_allowed(session.tries, &reason)
            });
            if retry {
                if let Some(session) = active.as_mut() {
                    session.tries += 1;
                    // A press that missed the panel may still be held over the
                    // app underneath; lift it before asking for a fresh panel.
                    if session.started {
                        let _ = with_busy_retry(BUSY_RELEASE_WAIT, || send_button(socket, false));
                    }
                    session.started = false;
                    session.confirmed = false;
                    session.pressed_at = None;
                    session.ready_at = Instant::now();
                    let (x, y) = session.start;
                    relay.send_command(DragInCommand::Start {
                        id: session.id,
                        x,
                        y,
                        files: session.files.clone(),
                    });
                    log_line(
                        log_path,
                        &format!(
                            "drag-in: retrying guest drag ({}/{MAX_PANEL_RETRIES}) after {reason}",
                            session.tries
                        ),
                    );
                }
            } else if active.as_ref().is_some_and(|session| session.id == id)
                && let Some(old) = active.take()
            {
                finish_without_guest(relay, socket, old, DragEffect::None);
            }
        }
    }
}

/// Whether a guest source failure `reason` after `tries` retries earns a fresh
/// panel: only a missed press (`no-press`), and only below the cap. A missing
/// file or a genuinely failed drag is not retried.
fn panel_retry_allowed(tries: u32, reason: &str) -> bool {
    reason == "no-press" && tries < MAX_PANEL_RETRIES
}

fn expire(relay: &DragInRelay, socket: &Path, active: &mut Option<Active>) {
    let Some(session) = active.as_mut() else {
        return;
    };
    let ready_expired = !session.started && session.ready_at.elapsed() > READY_WAIT;
    let confirm_expired = session.started
        && !session.confirmed
        && session
            .pressed_at
            .is_some_and(|at| at.elapsed() > CONFIRM_WAIT);
    let drop_expired = session
        .dropped_at
        .is_some_and(|at| at.elapsed() > DROP_WAIT);
    if (ready_expired || confirm_expired || drop_expired)
        && let Some(old) = active.take()
    {
        abort_session(relay, socket, old);
    }
}

fn finish_without_guest(
    relay: &DragInRelay,
    socket: &Path,
    mut session: Active,
    effect: DragEffect,
) {
    relay.send_command(DragInCommand::Cancel { id: session.id });
    if session.started {
        cancel_pointer(socket);
    }
    if let Some(reply) = session.drop_reply.take() {
        let _ = reply.send(effect);
    }
    crate::qmp::invalidate_qmp_session();
    schedule_cleanup(session.staged_dir, CANCELLED_CLEANUP_DELAY);
}

fn abort_session(relay: &DragInRelay, socket: &Path, mut session: Active) {
    relay.send_command(DragInCommand::Cancel { id: session.id });
    if session.started {
        cancel_pointer(socket);
    }
    if let Some(reply) = session.drop_reply.take() {
        let _ = reply.send(DragEffect::None);
    }
    crate::qmp::invalidate_qmp_session();
    schedule_cleanup(session.staged_dir, CANCELLED_CLEANUP_DELAY);
}

/// Caps on one staged host drag: the same bounds the launcher's dropped-file
/// copy enforces, so dragging a huge folder cannot fill the share.
const MAX_STAGE_ENTRIES: u64 = 256;
const MAX_STAGE_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_STAGE_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Running totals while staging one host drag, shared across its entries.
#[derive(Default)]
struct StageBudget {
    entries: u64,
    bytes: u64,
}

fn stage_files(share: &Path, id: u64, paths: &[String]) -> Result<(PathBuf, Vec<String>), String> {
    if paths.is_empty() || paths.len() > 64 {
        return Err(format!("{} files in one drag", paths.len()));
    }
    let dir = share.join(".drag-in").join(id.to_string());
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| format!("creating staging: {error}"))?;
    let mut files = Vec::with_capacity(paths.len());
    let mut budget = StageBudget::default();
    for (index, source) in paths.iter().enumerate() {
        let source = Path::new(source);
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && *name != "." && *name != "..")
            .ok_or_else(|| format!("bad file name for {}", source.display()))?;
        let name = unique_name(&dir, name, index);
        let destination = dir.join(&name);
        let staged = match std::fs::symlink_metadata(source) {
            Ok(metadata) if metadata.is_dir() => stage_directory(source, &destination, &mut budget),
            Ok(metadata) if metadata.is_file() => {
                stage_file(source, &destination, metadata.len(), &mut budget)
            }
            Ok(_) => Err(format!("unsupported file type for {}", source.display())),
            Err(error) => Err(format!("{}: {error}", source.display())),
        };
        if let Err(error) = staged {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(format!("staging {}: {error}", source.display()));
        }
        files.push(format!(".drag-in/{id}/{name}"));
    }
    Ok((dir, files))
}

/// Stages one file: a hard link when the filesystems allows it (the host
/// file never changes under the guest's read), else a copy.
fn stage_file(
    source: &Path,
    destination: &Path,
    size: u64,
    budget: &mut StageBudget,
) -> Result<(), String> {
    if size > MAX_STAGE_FILE_BYTES {
        return Err(format!(
            "file is larger than {} bytes",
            MAX_STAGE_FILE_BYTES
        ));
    }
    budget.bytes = budget.bytes.saturating_add(size);
    if budget.bytes > MAX_STAGE_TOTAL_BYTES {
        return Err(format!(
            "files are larger than {} bytes in total",
            MAX_STAGE_TOTAL_BYTES
        ));
    }
    if std::fs::hard_link(source, destination).is_err() {
        std::fs::copy(source, destination).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Copies one directory tree into the staging dir, skipping symlinks and
/// enforcing the same entry and byte caps as files.
fn stage_directory(
    source: &Path,
    destination: &Path,
    budget: &mut StageBudget,
) -> Result<(), String> {
    let mut pending = vec![(source.to_path_buf(), destination.to_path_buf())];
    while let Some((from, to)) = pending.pop() {
        budget.entries = budget.entries.saturating_add(1);
        if budget.entries > MAX_STAGE_ENTRIES {
            return Err(format!("more than {MAX_STAGE_ENTRIES} entries"));
        }
        let metadata = std::fs::symlink_metadata(&from).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            std::fs::create_dir_all(&to).map_err(|error| error.to_string())?;
            for entry in std::fs::read_dir(&from).map_err(|error| error.to_string())? {
                let entry = entry.map_err(|error| error.to_string())?;
                pending.push((entry.path(), to.join(entry.file_name())));
            }
        } else if metadata.is_file() {
            stage_file(&from, &to, metadata.len(), budget)?;
        }
    }
    Ok(())
}

fn unique_name(dir: &Path, name: &str, index: usize) -> String {
    if !dir.join(name).exists() {
        return name.to_owned();
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(name);
    let extension = path.extension().and_then(|ext| ext.to_str());
    for attempt in 1..=64 {
        let suffix = index + attempt;
        let candidate = match extension {
            Some(ext) => format!("{stem}-{suffix}.{ext}"),
            None => format!("{stem}-{suffix}"),
        };
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{stem}-{index}")
}

fn schedule_cleanup(dir: PathBuf, delay: Duration) {
    let _ = std::thread::Builder::new()
        .name(String::from("reims-studio.drag-in-clean"))
        .spawn(move || {
            std::thread::sleep(delay);
            let _ = std::fs::remove_dir_all(dir);
        });
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to the 0..=32767 device range, so the rounded value fits u32 non-negatively"
)]
fn units(norm: f64) -> u32 {
    (norm.clamp(0.0, 1.0) * 32_767.0).round() as u32
}

fn pointer_move(position: (f64, f64)) -> Value {
    let (x, y) = (units(position.0), units(position.1));
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "abs", "data": { "axis": "x", "value": x } },
            { "type": "abs", "data": { "axis": "y", "value": y } },
        ] },
    })
}

fn pointer_button(down: bool) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "btn", "data": { "button": "left", "down": down } },
        ] },
    })
}

fn qmp_commands(socket: &Path, commands: &[Value]) -> Result<(), String> {
    let key = crate::qmp::SessionKey::new(Some(socket.to_path_buf()), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        for (index, command) in commands.iter().enumerate() {
            if index > 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            crate::qmp::send(reader, command)?;
            let reply = crate::qmp::read_reply(reader)?;
            if let Some(error) = reply.get("error") {
                return Err(format!("QMP error: {error}"));
            }
        }
        Ok(())
    })
}

fn move_pointer(socket: &Path, position: (f64, f64)) -> Result<(), String> {
    qmp_commands(socket, &[pointer_move(position)])
}

fn send_button(socket: &Path, down: bool) -> Result<(), String> {
    qmp_commands(socket, &[pointer_button(down)])
}

fn start_drag(socket: &Path, position: (f64, f64)) -> Result<(), String> {
    qmp_commands(socket, &[pointer_move(position), pointer_button(true)])
}

/// Moves the guest pointer to `position` and releases the left button in one
/// QMP session, so the drop lands where the host dropped rather than at an
/// earlier pointer place.
fn move_and_release(socket: &Path, position: (f64, f64)) -> Result<(), String> {
    qmp_commands(socket, &[pointer_move(position), pointer_button(false)])
}

/// Runs `op`, retrying while QMP is owned by another launcher operation
/// (`QmpBusy`) until `deadline` has passed since the first attempt. Any other
/// error returns at once. The bounded wait keeps a drop release or cancel from
/// failing silently just because the preview held QMP for a moment.
fn with_busy_retry<T>(
    deadline: Duration,
    mut op: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    let started = Instant::now();
    loop {
        match op() {
            Err(error) if error == crate::qmp::QmpBusy::MESSAGE && started.elapsed() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn cancel_pointer(socket: &Path) {
    let escape = crate::qmp::send_key_command(&["esc"]);
    let _ = with_busy_retry(BUSY_RELEASE_WAIT, || {
        qmp_commands(socket, &[escape.clone(), pointer_button(false)])
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_files_and_directories_with_collision_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path().join("share");
        std::fs::create_dir_all(share.join(".drag-in")).expect("staging root");
        let source = directory.path().join("host");
        std::fs::create_dir_all(source.join("folder/nested")).expect("folders");
        std::fs::write(source.join("a.txt"), b"hello").expect("file");
        std::fs::write(source.join("folder/nested/b.txt"), b"nested").expect("nested file");
        std::fs::write(source.join("folder/c.txt"), b"c").expect("folder file");

        let paths = vec![
            source.join("a.txt").display().to_string(),
            source.join("folder").display().to_string(),
        ];
        let (staged_dir, files) = stage_files(&share, 7, &paths).expect("staged");
        assert_eq!(files, vec![".drag-in/7/a.txt", ".drag-in/7/folder"]);
        assert_eq!(
            std::fs::read(staged_dir.join("a.txt")).expect("file"),
            b"hello"
        );
        assert_eq!(
            std::fs::read(staged_dir.join("folder/nested/b.txt")).expect("nested"),
            b"nested"
        );
        assert_eq!(
            std::fs::read(staged_dir.join("folder/c.txt")).expect("folder file"),
            b"c"
        );
    }

    #[test]
    fn refuses_a_batch_over_the_entry_cap() {
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path().join("share");
        std::fs::create_dir_all(share.join(".drag-in")).expect("staging root");
        let source = directory.path().join("big");
        std::fs::create_dir_all(&source).expect("folder");
        for index in 0..=MAX_STAGE_ENTRIES {
            std::fs::write(source.join(format!("f{index}")), b"x").expect("file");
        }
        let paths = vec![source.display().to_string()];
        let error = stage_files(&share, 8, &paths).expect_err("over cap");
        assert!(error.contains("entries"), "{error}");
        assert!(!share.join(".drag-in/8").exists());
    }

    #[test]
    fn a_missed_panel_is_retried_only_for_no_press_and_below_the_cap() {
        assert!(panel_retry_allowed(0, "no-press"));
        assert!(panel_retry_allowed(MAX_PANEL_RETRIES - 1, "no-press"));
        assert!(!panel_retry_allowed(MAX_PANEL_RETRIES, "no-press"));
        assert!(!panel_retry_allowed(0, "missing-file"));
        assert!(!panel_retry_allowed(0, ""));
    }

    #[test]
    fn a_busy_qmp_operation_is_retried_until_it_succeeds() {
        let attempts = std::sync::atomic::AtomicU32::new(0);
        let result = with_busy_retry(Duration::from_millis(500), || {
            let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if attempt < 2 {
                Err(crate::qmp::QmpBusy.to_string())
            } else {
                Ok(attempt)
            }
        });
        assert_eq!(result, Ok(2));
        assert_eq!(attempts.load(std::sync::atomic::Ordering::Relaxed), 3);
    }

    #[test]
    fn a_busy_qmp_operation_gives_up_after_the_deadline() {
        let result: Result<(), String> =
            with_busy_retry(Duration::ZERO, || Err(crate::qmp::QmpBusy.to_string()));
        assert_eq!(result, Err(crate::qmp::QmpBusy.to_string()));
    }
}
