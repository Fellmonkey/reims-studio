//! Guest bridge lifecycle and bidirectional clipboard sync.

use iced::{Task, clipboard};

use crate::ui::theme::Notice;
use crate::{Message, Studio, guest_clipboard_task, post_clipboard};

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
        crate::constants::SLIRP_GATEWAY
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

/// Reads the typed bridge clipboard with this host's echo guards applied.
fn guest_typed_task(studio: &Studio, port: u16, token: String) -> Task<Message> {
    crate::guest_typed_clipboard_task(
        port,
        token,
        studio.portable_root.clone(),
        studio.bridge.clipboard_posted_fingerprint.clone(),
        studio.bridge.clipboard_applied_id,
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
            studio.status = Notice::warning(studio.locale.tr_args(
                "act-bridge-failed-status",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
            ));
            studio.push_log(studio.locale.tr_args(
                "act-bridge-failed-log",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
            ));
            Task::none()
        }
        Message::BridgeHealth(healthy) => {
            studio.bridge.health_pending = false;
            studio.bridge.healthy = healthy;
            Task::none()
        }
        Message::HostClipboardRead(text) => {
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_pending = false;
                return Task::none();
            };
            // With file sync on, the typed capture runs first in the same
            // loop slot: files/image win over text, and the text decision
            // is deferred to the capture's answer (its sequence guard means
            // an unchanged clipboard costs one cheap probe).
            if studio
                .vm_config
                .as_ref()
                .is_some_and(|config| config.clipboard_files)
            {
                studio.bridge.clipboard_pending_text = text;
                return crate::host_typed_capture_task(studio.bridge.clipboard_sequence);
            }
            let changed = text.as_deref().is_some_and(|value| {
                !value.is_empty()
                    && value != studio.bridge.clipboard_local
                    && value != studio.bridge.clipboard_remote
            });
            if let Some(value) = text.filter(|_| changed) {
                studio.bridge.clipboard_local = value.clone();
                studio.bridge.clipboard_remote = value.clone();
                post_host_text_task(studio, port, token, value)
            } else {
                guest_clipboard_task(port, token, studio.locale.active)
            }
        }
        Message::HostTypedClipboard(capture) => {
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_pending = false;
                studio.bridge.clipboard_pending_text = None;
                return Task::none();
            };
            match capture {
                crate::HostTypedCapture::Unchanged(sequence) => {
                    studio.bridge.clipboard_sequence = sequence;
                    let text = studio.bridge.clipboard_pending_text.take();
                    let changed = text.as_deref().is_some_and(|value| {
                        !value.is_empty()
                            && value != studio.bridge.clipboard_local
                            && value != studio.bridge.clipboard_remote
                    });
                    if let Some(value) = text.filter(|_| changed) {
                        studio.bridge.clipboard_local = value.clone();
                        studio.bridge.clipboard_remote = value.clone();
                        post_host_text_task(studio, port, token, value)
                    } else {
                        guest_typed_task(studio, port, token)
                    }
                }
                crate::HostTypedCapture::Files { sequence, entries } => {
                    studio.bridge.clipboard_pending_text = None;
                    // Neither sequence nor echo fingerprint is stamped
                    // here: both land only when the post succeeds (see
                    // TypedClipboardPosted below), so a failed post
                    // re-captures/reposts on the next tick.
                    crate::typed_clipboard_post_task(
                        port,
                        token,
                        crate::HostTypedCapture::Files { sequence, entries },
                        studio.locale.active,
                    )
                }
                crate::HostTypedCapture::Image { sequence, png } => {
                    studio.bridge.clipboard_pending_text = None;
                    // Sequence + echo fingerprint stamp on successful
                    // post only (see TypedClipboardPosted below).
                    crate::typed_clipboard_post_task(
                        port,
                        token,
                        crate::HostTypedCapture::Image { sequence, png },
                        studio.locale.active,
                    )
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
                Err(error) => studio.push_log(studio.locale.tr_args(
                    "act-clipboard-push-failed-log",
                    &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                )),
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_pending = false;
                return Task::none();
            };
            guest_typed_task(studio, port, token)
        }
        Message::GuestTypedClipboard(result) => {
            studio.bridge.clipboard_pending = false;
            let Ok(outcome) = result else {
                return Task::none();
            };
            match outcome {
                crate::GuestTypedClipboard::Unchanged => Task::none(),
                crate::GuestTypedClipboard::Text { id, text } => {
                    studio.bridge.clipboard_applied_id = id;
                    if text.is_empty()
                        || text == studio.bridge.clipboard_remote
                        || text == studio.bridge.clipboard_local
                    {
                        return Task::none();
                    }
                    studio.push_log(studio.locale.tr_args(
                        "act-clipboard-applied-log",
                        &crate::i18n::make_args([(
                            "count",
                            crate::i18n::num_arg(u64::try_from(text.len()).unwrap_or(u64::MAX)),
                        )]),
                    ));
                    studio.bridge.clipboard_remote = text.clone();
                    studio.bridge.clipboard_local = text.clone();
                    studio.bridge.agent_active = true;
                    clipboard::write::<()>(text).map(|_| Message::ClipboardWritten)
                }
                crate::GuestTypedClipboard::Files { id, dir, applied } => {
                    // Only a successful OS-clipboard write may mark the
                    // payload consumed; a failed write is retried on the
                    // next poll instead of acked away. Off Windows the
                    // platform write may be unavailable (no wl-copy/xclip
                    // on Linux), so there the staged folder IS the
                    // delivery and the payload is still marked consumed.
                    if applied || !cfg!(windows) {
                        studio.bridge.clipboard_applied_id = id;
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
                    // Same contract as Files above: the staged `image.png`
                    // IS the delivery when the platform write is unavailable
                    // (no wl-copy/xclip on Linux), so the payload may be
                    // marked consumed off Windows. On Windows a failed write
                    // keeps the payload for the next poll instead of acking
                    // the staged file away.
                    if applied || !cfg!(windows) {
                        studio.bridge.clipboard_applied_id = id;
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
                Err(error) => studio.push_log(studio.locale.tr_args(
                    "act-clipboard-push-failed-log",
                    &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                )),
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_pending = false;
                return Task::none();
            };
            if studio
                .vm_config
                .as_ref()
                .is_some_and(|config| config.clipboard_files)
            {
                guest_typed_task(studio, port, token)
            } else {
                guest_clipboard_task(port, token, studio.locale.active)
            }
        }
        Message::GuestClipboardRead(result) => {
            studio.bridge.clipboard_pending = false;
            let Ok(text) = result else {
                return Task::none();
            };
            if text.is_empty()
                || text == studio.bridge.clipboard_remote
                || text == studio.bridge.clipboard_local
            {
                return Task::none();
            }
            studio.push_log(studio.locale.tr_args(
                "act-clipboard-applied-log",
                &crate::i18n::make_args([(
                    "count",
                    crate::i18n::num_arg(u64::try_from(text.len()).unwrap_or(u64::MAX)),
                )]),
            ));
            studio.bridge.clipboard_remote = text.clone();
            studio.bridge.clipboard_local = text.clone();
            // Text that differs from everything the host pushed can only
            // have come from the guest agent — clipboard sync really works.
            studio.bridge.agent_active = true;
            clipboard::write::<()>(text).map(|_| Message::ClipboardWritten)
        }
        Message::GuestNetworkRead(result) => {
            studio.bridge.network_pending = false;
            if let Ok(report) = result
                && !report.trim().is_empty()
            {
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
            let keys = studio
                .vm_config
                .as_ref()
                .and_then(|config| crate::qmp::parse_key_chord_mods("cmd+v", &config.keymap).ok())
                .unwrap_or_else(|| vec![String::from("meta_l"), String::from("v")]);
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
                    studio.push_log(studio.locale.tr_args(
                        "act-paste-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                    ));
                }
            }
            Task::none()
        }
        Message::ClipboardWritten => Task::none(),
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
                    studio.push_log(studio.locale.tr_args(
                        "act-bootstrap-typing-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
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
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-drop-copy-failed",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
                    studio.push_log(studio.locale.tr_args(
                        "act-drop-copy-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                    ));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
