//! Guest bridge lifecycle and bidirectional clipboard sync.

use iced::{Task, clipboard};

use reims_core::prelude::{ClipKind, ClipboardPolicy};

use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio, current_clipboard_policy, post_clipboard};

/// Credentials of the in-process bridge for the current VM.
pub(super) fn bridge_credentials(studio: &Studio) -> Option<(u16, String)> {
    let port = studio.form.bridge_port.trim().parse::<u16>().ok()?;
    // Must be the same file `start_bridge` reads. reims-ctl keeps its own copy
    // of the VM config under `reims-ctl/vms`, but the bridge token lives in the
    // portable VM folder; reading the wrong copy produced a 401 on every sync.
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    Some((port, token.trim().to_owned()))
}

/// One loopback health probe; a closed port means the bridge is not serving.
pub(super) fn bridge_health_task(port: u16) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    std::time::Duration::from_millis(400),
                )
                .is_ok()
            })
            .await
            .unwrap_or(false)
        },
        Message::BridgeHealth,
    )
}

/// Types the guest bootstrap command into the guest over QMP (Spotlight,
/// Terminal, the curl line), shared by the dashboard button and the opt-in
/// automatic attempt after a start. The typed result answers through
/// [`Message::GuestSetupTyped`] either way.
pub(super) fn type_guest_setup_task(studio: &Studio) -> Task<Message> {
    let Some((port, _token)) = bridge_credentials(studio) else {
        return Task::none();
    };
    let socket = crate::vm_qmp_socket(studio);
    let command = format!(
        "curl -fsS http://{}:{port}/bootstrap | sh",
        crate::constants::bridge_host(studio.form.network_mode)
    );
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || crate::type_bootstrap_into_guest(&socket, &command))
                .await
                .unwrap_or_else(|error| Err(format!("guest typing task failed: {error}")))
        },
        Message::GuestSetupTyped,
    )
}

/// Pushes one changed host text value to the bridge.
fn post_host_text_task(studio: &Studio, port: u16, token: String, value: String) -> Task<Message> {
    let locale = studio.locale.active;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                post_clipboard(port, &token, &value, &crate::i18n::Translator::new(locale))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::ClipboardPosted,
    )
}

/// Starts one guest-to-host longpoll with this host's echo guards and
/// the current policy applied, marking the guest contour in flight.
fn guest_typed_task(studio: &mut Studio, port: u16, token: String) -> Task<Message> {
    studio.bridge.clipboard_guest_pending = true;
    crate::guest_typed_clipboard_task(
        port,
        token,
        studio.portable_root.clone(),
        studio.bridge.clipboard_posted_fingerprint.clone(),
        studio.bridge.clipboard_guest_since,
        current_clipboard_policy(studio),
    )
}

/// Restarts the guest longpoll when the current policy still lets any
/// kind travel guest-to-host; otherwise the contour parks until a tick
/// (or a policy change) makes it worthwhile again.
fn restart_guest_longpoll(studio: &mut Studio) -> Task<Message> {
    if !current_clipboard_policy(studio).allows_any_guest_to_host() {
        return Task::none();
    }
    let Some((port, token)) = bridge_credentials(studio) else {
        return Task::none();
    };
    guest_typed_task(studio, port, token)
}

/// The host-text decision shared by the plain read and the typed-capture
/// answers: post a changed text only when text may travel
/// host-to-guest, and close the capture contour either way.
fn host_text_decision(
    studio: &mut Studio,
    port: u16,
    token: String,
    text: Option<String>,
    policy: &ClipboardPolicy,
) -> Task<Message> {
    let changed = policy.allows_host_to_guest(ClipKind::Text)
        && text.as_deref().is_some_and(|value| {
            !value.is_empty()
                && value != studio.bridge.clipboard_local
                && value != studio.bridge.clipboard_remote
        });
    if let Some(value) = text.filter(|_| changed) {
        studio.bridge.clipboard_local = value.clone();
        studio.bridge.clipboard_remote = value.clone();
        post_host_text_task(studio, port, token, value)
    } else {
        studio.bridge.clipboard_capture_pending = false;
        Task::none()
    }
}

/// The Cmd+V chord for a guest paste, parsed through the VM keymap with
/// the bare `meta_l` fallback QEMU accepts (shared by the staged-paste
/// press and the frontmost-app send).
pub(super) fn paste_chord_keys(studio: &Studio) -> Vec<String> {
    studio
        .vm_config
        .as_ref()
        .and_then(|config| crate::qmp::parse_key_chord_mods("cmd+v", &config.keymap).ok())
        .unwrap_or_else(|| vec![String::from("meta_l"), String::from("v")])
}

/// Why a frontmost-app send cannot start, in tap order: the VM must be
/// running, the guest agent must be proven connected, and the effective
/// clipboard policy must let files travel host-to-guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontmostGate {
    /// All gates pass.
    Ok,
    /// The VM is not launched.
    NotLaunched,
    /// The guest agent has not proven itself yet.
    AgentInactive,
    /// File sync host-to-guest is off in the effective policy.
    FilesOff,
}

/// The frontmost-send gates as a pure decision (the handler turns a
/// refusal into a notice; the send never starts, and no clipboard write
/// happens, on a refusal).
pub(super) fn frontmost_gate(
    launched: bool,
    agent_active: bool,
    policy: &ClipboardPolicy,
) -> FrontmostGate {
    if !launched {
        return FrontmostGate::NotLaunched;
    }
    if !agent_active {
        return FrontmostGate::AgentInactive;
    }
    if !policy.allows_host_to_guest(ClipKind::Files) {
        return FrontmostGate::FilesOff;
    }
    FrontmostGate::Ok
}

/// Sets the refusal notice for the current gate state; `true` when the
/// send is refused and the caller must stop.
fn frontmost_gate_refused(studio: &mut Studio) -> bool {
    match frontmost_gate(
        studio.vm.launched,
        studio.bridge.agent_active,
        &current_clipboard_policy(studio),
    ) {
        FrontmostGate::Ok => false,
        FrontmostGate::NotLaunched => {
            studio.status = Notice::warning(studio.locale.tr("act-frontmost-vm-off"));
            true
        }
        FrontmostGate::AgentInactive => {
            studio.status = Notice::warning(studio.locale.tr("act-frontmost-agent-off"));
            true
        }
        FrontmostGate::FilesOff => {
            studio.status = Notice::warning(studio.locale.tr("act-frontmost-clipboard-off"));
            true
        }
    }
}

/// Earliest press moment for a frontmost send: the capture contour needs
/// roughly a second to publish (the per-tick sequence probe on Windows,
/// the every-4-ticks cadence elsewhere), and the guest agent then needs
/// its own moment to apply the files to its pasteboard before Cmd+V.
pub(super) const FRONTMOST_PASTE_SOFT_DEADLINE: std::time::Duration =
    std::time::Duration::from_millis(1200);

/// Last moment a frontmost send waits for its files to be published
/// before giving up with an honest notice.
pub(super) const FRONTMOST_PASTE_HARD_DEADLINE: std::time::Duration =
    std::time::Duration::from_secs(3);

/// What the tick owes a pending frontmost send this round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontmostPasteAction {
    /// Keep waiting (not yet due, already pressing, or a staged paste
    /// owns the chord right now).
    Wait,
    /// The files are published in the bridge: press Cmd+V exactly once.
    Press,
    /// The hard deadline passed without a publication: fail honestly.
    Timeout,
}

/// Apply grace after the publication is first seen: the bridge stamps
/// the fingerprint when the host post lands, but the guest agent still
/// has to longpoll it, download the files and write them to its
/// pasteboard before Cmd+V can paste them.
pub(super) const FRONTMOST_PASTE_APPLY_GRACE: std::time::Duration =
    std::time::Duration::from_millis(400);

/// The pending-send decision, driven by the posted fingerprint rather
/// than a bare timer: press only once the capture contour has stamped
/// this send's fingerprint (the bridge really published the files), the
/// soft deadline has passed, and the agent had its apply grace since
/// publication was first seen. Anything still unpublished — or not yet
/// applied — at the hard deadline times out.
pub(super) fn frontmost_paste_action(
    elapsed: std::time::Duration,
    published_for: Option<std::time::Duration>,
    sending: bool,
    staged_paste_in_flight: bool,
) -> FrontmostPasteAction {
    if sending || staged_paste_in_flight {
        return FrontmostPasteAction::Wait;
    }
    let applied = published_for.is_some_and(|seen| seen >= FRONTMOST_PASTE_APPLY_GRACE);
    if applied && elapsed >= FRONTMOST_PASTE_SOFT_DEADLINE {
        FrontmostPasteAction::Press
    } else if elapsed >= FRONTMOST_PASTE_HARD_DEADLINE {
        FrontmostPasteAction::Timeout
    } else {
        FrontmostPasteAction::Wait
    }
}

/// Starts a frontmost-app send for `files`: gates first (a refusal is a
/// notice, never a clipboard write), an empty list is the no-files
/// notice, then the host-clipboard write runs on a worker. The pending
/// state is armed by [`Message::FrontmostClipboardWritten`] once the
/// write lands. `pre_click` is the host-drop-only tablet click armed
/// into the pending (dashboard sends pass `None`). `is_drop` marks
/// the send as an engine-window host drop: the pending (and the
/// payload the capture contour then posts) carries method `drag`
/// instead of `copy`, so the guest overlay labels the batch by how
/// it arrived.
fn start_frontmost_send(
    studio: &mut Studio,
    files: Vec<std::path::PathBuf>,
    pre_click: Option<(u32, u32)>,
    is_drop: bool,
) -> Task<Message> {
    if frontmost_gate_refused(studio) {
        return Task::none();
    }
    if studio.bridge.frontmost_paste.is_some() || studio.bridge.frontmost_write_pending {
        studio.status = Notice::info(studio.locale.tr("act-frontmost-sending"));
        return Task::none();
    }
    if files.is_empty() {
        studio.status = Notice::warning(studio.locale.tr("act-frontmost-no-files"));
        return Task::none();
    }
    studio.bridge.frontmost_write_pending = true;
    studio.bridge.frontmost_write_method = if is_drop {
        reims_guest_bridge::ClipboardMethod::Drag
    } else {
        reims_guest_bridge::ClipboardMethod::Copy
    };
    crate::frontmost_clipboard_write_task(
        files,
        pre_click,
        current_clipboard_policy(studio).limits.max_files_bytes,
    )
}

/// The absolute-tablet click point for one engine drop report, in
/// device units (`round(norm × 32767)`, the tablet's absolute range):
/// only drops inside the display image click (to focus the app under
/// the point before the paste chord); drops outside it paste at the
/// current focus with no click. The bridge already validated the
/// normalized coordinates finite in `0.0..=1.0`; the clamp keeps this
/// pure helper total regardless.
pub(super) fn host_drop_pre_click(event: &reims_guest_bridge::DropEvent) -> Option<(u32, u32)> {
    if !event.in_image {
        return None;
    }
    let to_units = |norm: f64| -> u32 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to the 0..=32767 device range, so the rounded value fits u32 non-negatively"
        )]
        {
            (norm * 32_767.0).round().clamp(0.0, 32_767.0) as u32
        }
    };
    Some((to_units(event.norm_x), to_units(event.norm_y)))
}

/// Stages the next queued host drop when the frontmost-send slot is
/// free: pops one report, copies its files into
/// `share/.host-drop/<drop_id>/` on a worker (the existing dropped-file
/// copy path — the preview-free, staging-first walk with the drop
/// budget — into a per-drop directory, whose `incoming` subtree then
/// lists the staged files), and answers with
/// [`Message::HostDropStaged`]. A busy slot (a send already in flight)
/// or an empty queue is a no-op; the completion handlers (press done,
/// write failed, staged refused) kick again for the next report.
pub(super) fn kick_host_drop(studio: &mut Studio) -> Task<Message> {
    if studio.bridge.host_drop_staging
        || studio.bridge.frontmost_write_pending
        || studio.bridge.frontmost_paste.is_some()
    {
        return Task::none();
    }
    let Some(event) = studio.bridge.host_drop_queue.pop_front() else {
        return Task::none();
    };
    studio.bridge.host_drop_staging = true;
    studio.bridge.host_drop_counter = studio.bridge.host_drop_counter.saturating_add(1);
    let drop_id = studio.bridge.host_drop_counter;
    let pre_click = host_drop_pre_click(&event);
    let stage_dir = studio
        .portable_root
        .join("share")
        .join(".host-drop")
        .join(drop_id.to_string());
    let locale = studio.locale.active;
    let paths = event.paths;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let tr = crate::i18n::Translator::new(locale);
                // Payload isolation: the stage dir name derives
                // from the in-memory drop counter, which restarts
                // at 1 on every app launch — without the wipe, the
                // first drop of a new session would re-scan the
                // previous session's staged files and re-send them
                // with this drop. Sibling stage dirs from earlier
                // completed drops go too (this kick only runs with
                // the send slot free, so no in-flight send still
                // reads them): the files this drop stages are
                // exactly the files its payload carries, never a
                // listing of leftovers.
                let _ = std::fs::remove_dir_all(&stage_dir);
                if let Some(parent) = stage_dir.parent()
                    && let Ok(entries) = std::fs::read_dir(parent)
                {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path != stage_dir
                            && path
                                .file_name()
                                .is_some_and(|name| name.to_string_lossy().parse::<u64>().is_ok())
                            && path
                                .symlink_metadata()
                                .is_ok_and(|metadata| metadata.is_dir())
                        {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                }
                // Per-file staging: one failed path must neither
                // strand the rest of the batch nor vanish — the
                // outcome carries both halves back to the handler.
                let outcome = crate::bridge::stage_dropped_files(&paths, &stage_dir, &tr);
                // Proceed on any staged file; only a fully empty
                // stage with failures is an error (the first copy
                // failure, as before: the handler's error notice is
                // the whole report for a total failure, so no
                // partial-failure toast is owed there).
                if outcome.files.is_empty()
                    && let Some(first) = outcome.failures.first()
                {
                    return Err(first.error.clone());
                }
                Ok(outcome)
            })
            .await
            .unwrap_or_else(|error| Err(format!("host drop stage task failed: {error}")))
        },
        move |result| Message::HostDropStaged { pre_click, result },
    )
}

/// Guest bridge lifecycle and clipboard sync in both directions.
///
/// A tick drives one read at a time, so a value that was just pushed cannot be
/// pulled back and written to the clipboard again. This is the same loop-guard
/// the guest agent uses with its `last` value.
pub(super) fn on_bridge(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::BridgeExited(Ok(())) => {
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.network_report = None;
            studio.bridge.guest_activity = None;
            studio.bridge.auto_setup_tried = false;
            studio.bridge.agent_active = false;
            crate::reset_bridge_session(studio);
            studio.push_log(studio.locale.tr("act-bridge-stopped-log"));
            Task::none()
        }
        Message::BridgeExited(Err(error)) => {
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.network_report = None;
            studio.bridge.guest_activity = None;
            studio.bridge.auto_setup_tried = false;
            studio.bridge.agent_active = false;
            crate::reset_bridge_session(studio);
            studio.status = Notice::warning(
                studio
                    .locale
                    .tr_error("act-bridge-failed-status", error.clone()),
            );
            studio.push_log(studio.locale.tr_error("act-bridge-failed-log", error));
            Task::none()
        }
        Message::BridgeHealth(healthy) => {
            studio.bridge.health_pending = false;
            studio.bridge.healthy = healthy;
            Task::none()
        }
        Message::HostClipboardRead(text) => {
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_capture_pending = false;
                studio.bridge.clipboard_pending_text = None;
                return Task::none();
            };
            let policy = current_clipboard_policy(studio);
            if !policy.enabled {
                studio.bridge.clipboard_capture_pending = false;
                studio.bridge.clipboard_pending_text = None;
                return Task::none();
            }
            // With files or images allowed host-to-guest, the typed
            // capture runs first in the same capture slot: files/image
            // win over text, and the text decision is deferred to the
            // capture's answer (its sequence guard means an unchanged
            // clipboard costs one cheap probe). With neither typed kind
            // allowed the capture never spawns at all.
            if policy.allows_host_to_guest(ClipKind::Files)
                || policy.allows_host_to_guest(ClipKind::Image)
            {
                studio.bridge.clipboard_pending_text = text;
                return crate::host_typed_capture_task(studio.bridge.clipboard_sequence, policy);
            }
            host_text_decision(studio, port, token, text, &policy)
        }
        Message::HostTypedClipboard(capture) => {
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_capture_pending = false;
                studio.bridge.clipboard_pending_text = None;
                return Task::none();
            };
            let policy = current_clipboard_policy(studio);
            match capture {
                crate::HostTypedCapture::Unchanged(sequence) => {
                    studio.bridge.clipboard_sequence = sequence;
                    let text = studio.bridge.clipboard_pending_text.take();
                    host_text_decision(studio, port, token, text, &policy)
                }
                crate::HostTypedCapture::Files { sequence, entries }
                    if policy.allows_host_to_guest(ClipKind::Files) =>
                {
                    studio.bridge.clipboard_pending_text = None;
                    // Neither sequence nor echo fingerprint is stamped
                    // here: both land only when the post succeeds (see
                    // TypedClipboardPosted below), so a failed post
                    // re-captures/reposts on the next tick. The method
                    // is decided here, while the pending frontmost
                    // send (if this capture is its payload coming
                    // back) still names its origin.
                    let capture = crate::HostTypedCapture::Files { sequence, entries };
                    let method = crate::method_for_capture(
                        &capture,
                        studio.bridge.frontmost_paste.as_ref(),
                        studio
                            .bridge
                            .frontmost_write_pending
                            .then_some(studio.bridge.frontmost_write_method),
                    );
                    crate::typed_clipboard_post_task(
                        port,
                        token,
                        capture,
                        method,
                        studio.locale.active,
                    )
                }
                crate::HostTypedCapture::Image { sequence, png }
                    if policy.allows_host_to_guest(ClipKind::Image) =>
                {
                    studio.bridge.clipboard_pending_text = None;
                    // Sequence + echo fingerprint stamp on successful
                    // post only (see TypedClipboardPosted below); the
                    // method decision rides along like the Files arm.
                    let capture = crate::HostTypedCapture::Image { sequence, png };
                    let method = crate::method_for_capture(
                        &capture,
                        studio.bridge.frontmost_paste.as_ref(),
                        studio
                            .bridge
                            .frontmost_write_pending
                            .then_some(studio.bridge.frontmost_write_method),
                    );
                    crate::typed_clipboard_post_task(
                        port,
                        token,
                        capture,
                        method,
                        studio.locale.active,
                    )
                }
                // The policy changed between capture and answer: spend
                // the sequence (re-capturing would only re-find the
                // same disallowed payload) and let the text decision run.
                crate::HostTypedCapture::Files { sequence, .. }
                | crate::HostTypedCapture::Image { sequence, .. } => {
                    studio.bridge.clipboard_sequence = sequence;
                    let text = studio.bridge.clipboard_pending_text.take();
                    host_text_decision(studio, port, token, text, &policy)
                }
            }
        }
        Message::TypedClipboardPosted(result) => {
            match result {
                Ok((fingerprint, sequence)) => {
                    // Stamp the sequence always; the fingerprint only
                    // when the post carried a payload (empty is the
                    // `Unchanged` sentinel — nothing was posted).
                    studio.bridge.clipboard_sequence = sequence;
                    if !fingerprint.is_empty() {
                        studio.bridge.clipboard_posted_fingerprint = fingerprint;
                    }
                    studio.push_log(studio.locale.tr("act-clipboard-pushed-log"));
                }
                // Stamp nothing: the next tick re-captures and reposts.
                Err(error) => studio.push_log(
                    studio
                        .locale
                        .tr_error("act-clipboard-push-failed-log", error),
                ),
            }
            // The capture contour ends here; the guest contour runs on
            // its own longpoll and is not chained from a host post.
            studio.bridge.clipboard_capture_pending = false;
            Task::none()
        }
        Message::GuestTypedClipboard(result) => {
            studio.bridge.clipboard_guest_pending = false;
            let Ok(outcome) = result else {
                return Task::none();
            };
            let policy = current_clipboard_policy(studio);
            match outcome {
                // A `304` timeout (or an echo already consumed): restart
                // the longpoll at once instead of waiting for a tick.
                crate::GuestTypedClipboard::Unchanged => restart_guest_longpoll(studio),
                // Policy forbids this kind guest-to-host: never applied,
                // only the longpoll since advances past it.
                crate::GuestTypedClipboard::Forbidden { id } => {
                    studio.bridge.clipboard_guest_since = id;
                    restart_guest_longpoll(studio)
                }
                crate::GuestTypedClipboard::Text { id, text } => {
                    // Re-check before the OS write: the policy may have
                    // changed between the worker's read and this answer.
                    if !policy.allows_guest_to_host(ClipKind::Text) {
                        studio.bridge.clipboard_guest_since = id;
                        return restart_guest_longpoll(studio);
                    }
                    studio.bridge.clipboard_applied_id = id;
                    studio.bridge.clipboard_guest_since = id;
                    if text.is_empty()
                        || text == studio.bridge.clipboard_remote
                        || text == studio.bridge.clipboard_local
                    {
                        return Task::none();
                    }
                    studio.push_log(studio.locale.tr_count(
                        "act-clipboard-applied-log",
                        u64::try_from(text.len()).unwrap_or(u64::MAX),
                    ));
                    studio.bridge.clipboard_remote = text.clone();
                    studio.bridge.clipboard_local = text.clone();
                    studio.bridge.agent_active = true;
                    clipboard::write(text).map(|_| Message::ClipboardWritten)
                }
                crate::GuestTypedClipboard::Files { id, dir, applied } => {
                    if !policy.allows_guest_to_host(ClipKind::Files) {
                        studio.bridge.clipboard_guest_since = id;
                        return restart_guest_longpoll(studio);
                    }
                    // Only a successful OS-clipboard write may mark the
                    // payload consumed; a failed write is retried on the
                    // next poll instead of acked away. Off Windows the
                    // platform write may be unavailable (neither the
                    // bundled helper nor a system clipboard tool on Linux),
                    // so there the staged folder IS the delivery and the
                    // payload is still marked consumed.
                    if applied || !cfg!(windows) {
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                    }
                    studio.bridge.agent_active = true;
                    studio.bridge.clipboard_sequence = reims_platform::clipboard_sequence();
                    if applied {
                        let count = std::fs::read_dir(&dir).map_or(0, |entries| entries.count());
                        studio.push_log(studio.locale.tr_args(
                            "act-clipboard-files-applied-log",
                            &crate::i18n::make_args([
                                ("count", crate::i18n::num_arg(count as u64)),
                                ("path", crate::i18n::owned_arg(dir.display().to_string())),
                            ]),
                        ));
                    } else {
                        studio.status = Notice::warning(studio.locale.tr_args(
                            "act-clipboard-files-staged",
                            &crate::i18n::make_args([(
                                "path",
                                crate::i18n::owned_arg(dir.display().to_string()),
                            )]),
                        ));
                    }
                    Task::none()
                }
                crate::GuestTypedClipboard::Image { id, dir, applied } => {
                    if !policy.allows_guest_to_host(ClipKind::Image) {
                        studio.bridge.clipboard_guest_since = id;
                        return restart_guest_longpoll(studio);
                    }
                    // Same contract as Files above: the staged `image.png`
                    // IS the delivery when the platform write is unavailable
                    // (neither the bundled helper nor a system clipboard
                    // tool on Linux), so the payload may be marked consumed
                    // off Windows. On Windows a failed write
                    // keeps the payload for the next poll instead of acking
                    // the staged file away.
                    if applied || !cfg!(windows) {
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                    }
                    studio.bridge.agent_active = true;
                    studio.bridge.clipboard_sequence = reims_platform::clipboard_sequence();
                    if applied {
                        studio.push_log(studio.locale.tr("act-clipboard-image-applied-log"));
                    } else {
                        studio.status = Notice::warning(studio.locale.tr_args(
                            "act-clipboard-image-staged",
                            &crate::i18n::make_args([(
                                "path",
                                crate::i18n::owned_arg(dir.join("image.png").display().to_string()),
                            )]),
                        ));
                    }
                    Task::none()
                }
            }
        }
        Message::ClipboardPosted(result) => {
            match result {
                Ok(()) => studio.push_log(studio.locale.tr("act-clipboard-pushed-log")),
                Err(error) => studio.push_log(
                    studio
                        .locale
                        .tr_error("act-clipboard-push-failed-log", error),
                ),
            }
            studio.bridge.clipboard_capture_pending = false;
            Task::none()
        }
        Message::GuestClipboardStats(result) => {
            studio.bridge.clipboard_stats_pending = false;
            if let Ok(stats) = result {
                studio.bridge.clipboard_stats = Some(stats);
            }
            Task::none()
        }
        Message::GuestNetworkRead(result) => {
            studio.bridge.network_pending = false;
            if let Ok(report) = result
                && !report.trim().is_empty()
            {
                // A live agent report proves the guest agent is up,
                // even before any clipboard traffic crosses (the
                // other `agent_active = true` sites) — without this
                // the IME bridge stayed gated off on a healthy VM.
                studio.bridge.agent_active = true;
                studio.bridge.network_report = Some(report);
            }
            Task::none()
        }
        Message::GuestActiveWindowRead(result) => {
            studio.bridge.active_window_pending = false;
            // Malformed or absent reports keep the previous activity,
            // like the network report above: no error surfacing for a
            // poll the dashboard only paints.
            if let Ok(report) = result
                && let Some(activity) = crate::bridge::parse_guest_activity(&report)
            {
                // Same liveness proof as the network report above.
                studio.bridge.agent_active = true;
                let frontmost_changed = studio
                    .bridge
                    .guest_activity
                    .as_ref()
                    .map(|previous| &previous.frontmost_app)
                    != Some(&activity.frontmost_app);
                let frontmost_app = activity.frontmost_app.clone();
                studio.bridge.guest_activity = Some(activity);
                if frontmost_changed && let Some(app) = frontmost_app {
                    studio.push_log(studio.locale.tr_args(
                        "act-guest-frontmost-log",
                        &crate::i18n::make_args([("app", crate::i18n::owned_arg(app))]),
                    ));
                }
            }
            Task::none()
        }
        Message::GuestPastePending(result) => {
            studio.bridge.paste_fetch_pending = false;
            let Ok(Some(seq)) = result else {
                return Task::none();
            };
            if seq == studio.bridge.paste_handled_seq || studio.bridge.paste_sending {
                return Task::none();
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                return Task::none();
            };
            studio.bridge.paste_handled_seq = seq;
            studio.bridge.paste_sending = true;
            // Reuse the retained claim token for this sequence (minted
            // once, kept across retries); a retry whose chord already
            // went out (`pressed`) confirms without pressing again.
            let (claim_token, pressed) = match &studio.bridge.paste_claim {
                Some((held_seq, held_token, held_pressed)) if *held_seq == seq => {
                    (held_token.clone(), *held_pressed)
                }
                _ => {
                    let minted = crate::bridge::new_paste_claim_token();
                    studio.bridge.paste_claim = Some((seq, minted.clone(), false));
                    (minted, false)
                }
            };
            let keys = paste_chord_keys(studio);
            let socket = crate::vm_qmp_socket(studio);
            crate::guest_paste_send_task(keys, socket, port, token, seq, claim_token, pressed)
        }
        Message::GuestPasteSent(result) => {
            use crate::bridge::PasteSendResult;
            studio.bridge.paste_sending = false;
            match result {
                PasteSendResult::Confirmed(seq) => {
                    // Done: drop the retained claim, but keep
                    // `paste_handled_seq` so this sequence is not pressed
                    // again while the bridge clears its pending state.
                    if studio
                        .bridge
                        .paste_claim
                        .as_ref()
                        .is_some_and(|(held_seq, ..)| *held_seq == seq)
                    {
                        studio.bridge.paste_claim = None;
                    }
                }
                PasteSendResult::StoodDown(seq) => {
                    // Another presser (the CLI) owns this sequence: drop
                    // our stale retained claim and keep the handled
                    // sequence, so the tick does not re-claim in a loop
                    // while the other presser finishes.
                    if studio
                        .bridge
                        .paste_claim
                        .as_ref()
                        .is_some_and(|(held_seq, ..)| *held_seq == seq)
                    {
                        studio.bridge.paste_claim = None;
                    }
                }
                PasteSendResult::Failed {
                    seq,
                    token,
                    pressed,
                    error,
                } => {
                    // Let the next poll retry while the bridge still holds
                    // the pending paste (it expires on its own timeout),
                    // retaining the exact token/phase that failed so the
                    // retry reclaims idempotently and never re-presses a
                    // chord that already went out.
                    studio.bridge.paste_handled_seq = 0;
                    studio.bridge.paste_claim = Some((seq, token, pressed));
                    studio.push_log(studio.locale.tr_error("act-paste-failed-log", error));
                }
            }
            Task::none()
        }
        Message::ClipboardWritten => Task::none(),
        Message::ReinstallGuestAgent => {
            // Semi-automatic reinstall for an outdated/legacy guest agent:
            // refresh the embedded binaries in `share/` first (the same
            // `prepare_guest_agent` the bridge start runs, so the copy
            // below can never serve a stale install), then put the
            // bootstrap command on the host clipboard and instruct the
            // user to paste it into the guest Terminal. Deliberately no
            // auto-typing (neither the QMP Spotlight path nor the agent's
            // `/input/type` queue): both type into whatever has focus,
            // which is exactly what a reinstall must not gamble on.
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.status =
                    Notice::error(studio.locale.tr("act-guest-agent-reinstall-no-port"));
                return Task::none();
            };
            match crate::vm::prepare_guest_agent(
                &studio.portable_root,
                &token,
                &port.to_string(),
                current_clipboard_policy(studio).limits.max_text_bytes,
                studio.form.network_mode,
            ) {
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-guest-agent-reinstall-failed", error.to_string());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
                Ok(()) => {
                    let text = studio.locale.tr("act-guest-agent-reinstall-copied");
                    studio.status = Notice::info(text.clone());
                    studio.push_log(text);
                    let command = format!(
                        "curl -fsS http://{}:{port}/bootstrap | sh",
                        crate::constants::bridge_host(studio.form.network_mode)
                    );
                    clipboard::write(command).map(|_| Message::ClipboardWritten)
                }
            }
        }
        Message::TypeGuestSetup => {
            if !studio.vm.launched {
                studio.status = Notice::error(studio.locale.tr("act-start-vm-first-typing"));
                return Task::none();
            }
            studio.status = Notice::info(studio.locale.tr("act-typing-setup"));
            type_guest_setup_task(studio)
        }
        Message::GuestSetupTyped(result) => {
            match result {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-setup-typed"));
                    studio.push_log(studio.locale.tr("act-bootstrap-typed-log"));
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr("act-typing-failed"));
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-bootstrap-typing-failed-log", error.clone()),
                    );
                }
            }
            Task::none()
        }
        Message::FileDropped(path) => {
            let share = studio.portable_root.join("share");
            let locale = studio.locale.active;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        crate::copy_dropped_file(
                            &path,
                            &share,
                            &crate::i18n::Translator::new(locale),
                        )
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("drop task failed: {error}")))
                },
                Message::FilesDropped,
            )
        }
        Message::FilesDropped(result) => {
            match result {
                Ok(summary) => {
                    studio.status = Notice::success(summary.clone());
                    studio.push_log(summary);
                }
                Err(error) => {
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-drop-copy-failed", error.clone()),
                    );
                    studio.push_log(studio.locale.tr_error("act-drop-copy-failed-log", error));
                }
            }
            Task::none()
        }
        Message::SendIncomingToGuest => {
            let incoming = studio.portable_root.join("share").join("incoming");
            let files = crate::bridge::collect_incoming_files(&incoming);
            start_frontmost_send(studio, files, None, false)
        }
        Message::PickFilesForGuest => {
            // Gates first: no dialog opens for a send that cannot start.
            if frontmost_gate_refused(studio) {
                return Task::none();
            }
            if studio.bridge.frontmost_paste.is_some() || studio.bridge.frontmost_write_pending {
                studio.status = Notice::info(studio.locale.tr("act-frontmost-sending"));
                return Task::none();
            }
            // The native modal blocks the UI thread until the user
            // answers (intentional, the form picker's pattern).
            let picked = rfd::FileDialog::new()
                .set_title(studio.locale.tr("dash-send-to-guest-picker"))
                .pick_files()
                .filter(|paths| !paths.is_empty());
            let Some(picked) = picked else {
                // On Linux without an xdg-desktop-portal/zenity/kdialog
                // backend, `rfd` returns None without ever showing a
                // dialog, indistinguishable from Cancel — say so and
                // point at dropping files onto the window instead.
                #[cfg(target_os = "linux")]
                {
                    let text = studio.locale.tr("act-frontmost-pick-unavailable");
                    studio.status = Notice::warning(text.clone());
                    studio.push_log(text);
                }
                return Task::none();
            };
            let share = studio.portable_root.join("share");
            let before = crate::bridge::collect_incoming_files(&share.join("incoming"));
            let locale = studio.locale.active;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let tr = crate::i18n::Translator::new(locale);
                        let mut summary = String::new();
                        for path in &picked {
                            summary = crate::copy_dropped_file(path, &share, &tr)?;
                        }
                        Ok(summary)
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("pick copy task failed: {error}")))
                },
                move |result| Message::PickedFilesCopied {
                    before: before.clone(),
                    result,
                },
            )
        }
        Message::PickedFilesCopied { before, result } => match result {
            Err(error) => {
                let text = studio
                    .locale
                    .tr_error("act-drop-copy-failed", error.clone());
                studio.status = Notice::error(text.clone());
                studio.push_log(text);
                Task::none()
            }
            Ok(_) => {
                let incoming = studio.portable_root.join("share").join("incoming");
                let after = crate::bridge::collect_incoming_files(&incoming);
                let files = crate::bridge::new_incoming_files(&before, &after);
                start_frontmost_send(studio, files, None, false)
            }
        },
        Message::HostDropEvents(result) => {
            studio.bridge.host_drop_pending = false;
            // A failed drain is silent like the other polls: the next
            // tick re-polls (reports the bridge already handed over
            // are gone, the rest still queue there).
            if let Ok(events) = result {
                studio.bridge.host_drop_queue.extend(events);
            }
            kick_host_drop(studio)
        }
        Message::HostDropStaged { pre_click, result } => {
            studio.bridge.host_drop_staging = false;
            match result {
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-drop-copy-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    kick_host_drop(studio)
                }
                Ok(outcome) if outcome.files.is_empty() => {
                    studio.status = Notice::error(studio.locale.tr("act-frontmost-no-files"));
                    kick_host_drop(studio)
                }
                Ok(outcome) => {
                    // A partial batch delivers its staged files as
                    // usual, but the failures are reported — a
                    // warning toast naming them plus one log line
                    // per failure — instead of being silently
                    // dropped from the drop.
                    if !outcome.failures.is_empty() {
                        for failure in &outcome.failures {
                            studio.push_log(
                                studio
                                    .locale
                                    .tr_error("act-drop-copy-failed-log", failure.error.clone()),
                            );
                        }
                        let names = outcome
                            .failures
                            .iter()
                            .map(|failure| failure.name.clone())
                            .collect::<Vec<_>>()
                            .join(", ");
                        studio.toasts.push(
                            studio.locale.tr_count(
                                "act-drop-stage-partial",
                                u64::try_from(outcome.failures.len()).unwrap_or(u64::MAX),
                            ),
                            Some(names),
                            ToastKind::Warning,
                        );
                    }
                    let files = outcome.files;
                    // The host-drop kick: this send's payload posts
                    // as `drag` (see `start_frontmost_send`).
                    let task = start_frontmost_send(studio, files, pre_click, true);
                    // A refused send (a gate closed between staging and
                    // here) must not stall the queue; an accepted one
                    // armed the write, and its completion kicks again.
                    if studio.bridge.frontmost_write_pending {
                        task
                    } else {
                        kick_host_drop(studio)
                    }
                }
            }
        }
        Message::FrontmostClipboardWritten(result) => {
            studio.bridge.frontmost_write_pending = false;
            match result {
                Ok((files, fingerprint, pre_click)) => {
                    if fingerprint.is_empty() {
                        // Every file was over the capture caps: no
                        // publication can ever match, so say so at once
                        // instead of arming a pending that only times out.
                        studio.status =
                            Notice::error(studio.locale.tr("act-frontmost-not-syncable"));
                        kick_host_drop(studio)
                    } else if studio.bridge.frontmost_paste.is_none() {
                        studio.bridge.frontmost_paste = Some(crate::state::PendingFrontmostPaste {
                            files,
                            expected_fingerprint: fingerprint,
                            started_at: std::time::Instant::now(),
                            published_at: None,
                            sending: false,
                            pre_click,
                            method: studio.bridge.frontmost_write_method,
                        });
                        studio.status = Notice::info(studio.locale.tr("act-frontmost-sending"));
                        Task::none()
                    } else {
                        Task::none()
                    }
                }
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-frontmost-clip-write-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    kick_host_drop(studio)
                }
            }
        }
        Message::FrontmostPastePressed(result) => {
            let pending = studio.bridge.frontmost_paste.take();
            match result {
                Ok(()) => {
                    if let Some(sent) = pending {
                        let count = u64::try_from(sent.files.len()).unwrap_or(u64::MAX);
                        let text = studio.locale.tr_count("act-frontmost-sent", count);
                        studio.status = Notice::success(text.clone());
                        studio.push_log(text);
                    }
                }
                Err(error) => {
                    // A pending that is already gone means the session
                    // ended under the press (VM stopped): its notice
                    // already covers this, don't overwrite it.
                    if pending.is_some() {
                        let text = studio
                            .locale
                            .tr_error("act-frontmost-paste-failed", error.clone());
                        studio.status = Notice::error(text.clone());
                        studio.push_log(text);
                    }
                }
            }
            // The send slot is free again: stage the next queued drop.
            kick_host_drop(studio)
        }
        _ => Task::none(),
    }
}
