//! Host clipboard capture, typed posts and the guest longpoll.

use iced::{Task, clipboard};

use reims_core::prelude::{ClipKind, ClipboardPolicy};

use crate::bridge::ClipboardWrite;
use crate::ui::theme::{Notice, NoticeText, Tone};
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio, current_clipboard_policy, post_clipboard};

use super::bridge_credentials;

/// Failed host OS writes tolerated for one guest text payload before it is
/// consumed: a permanently failing write (a locked clipboard, no backend)
/// must not retry at tick speed forever and block every later payload.
const MAX_GUEST_TEXT_WRITE_ATTEMPTS: u32 = 3;

/// Pushes one changed host text value to the bridge.
fn post_host_text_task(studio: &Studio, port: u16, token: String, value: String) -> Task<Message> {
    let locale = studio.locale.active;
    let seen_id = studio.bridge.clipboard_applied_id;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                post_clipboard(port, &token, seen_id, &value, locale)
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::ClipboardPosted,
    )
}

/// Probes the host clipboard sequence on a worker and delivers it through
/// the existing capture-answer message, whose `Unchanged` arm stamps the
/// sequence (and makes the one text decision the capture path already
/// makes). On Linux the probe spawns the bundled clip-tool helper (a
/// targets query plus at most one content read, both bounded), so it must
/// never run on the iced update thread; on Windows it is a cheap OS call,
/// but routing both through the worker keeps the handler uniform.
fn probe_host_sequence_task(studio: &mut Studio) -> Task<Message> {
    // Hold the capture slot until the answer lands: the tick must not read
    // the clipboard we just wrote while its sequence is still unknown (the
    // `Unchanged` arm clears the flag when it stamps the sequence).
    studio.bridge.clipboard_capture_pending = true;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(reims_platform::clipboard_sequence)
                .await
                .unwrap_or(0)
        },
        |sequence| Message::HostTypedClipboard(crate::HostTypedCapture::Unchanged(sequence)),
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
pub(super) fn restart_guest_longpoll(studio: &mut Studio) -> Task<Message> {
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

/// Clipboard messages: the host capture contour, typed posts and the
/// guest longpoll answers.
pub(super) fn on_clipboard(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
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
                        studio.bridge.clipboard_applied_id,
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
                        studio.bridge.clipboard_applied_id,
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
                // The Windows capture probe is forgotten too: it remembered
                // this clipboard sequence when the round started, and a
                // failed post never delivered that content - retrying it
                // beats waiting for the next clipboard change (a transient
                // failure, e.g. a Windows ephemeral-port collision under the
                // agent's longpoll storm, would otherwise lose the paste).
                Err(error) => {
                    studio.bridge.clipboard_probe_sequence = 0;
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-clipboard-push-failed-log", error),
                    );
                }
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
                crate::GuestTypedClipboard::Unchanged { id } => {
                    // An echo or already-applied payload was acked by the
                    // worker; move the poll position past it or the next
                    // longpoll reads the same payload and acks it again in
                    // a tight loop (live: hundreds of acks/s until the
                    // Windows ephemeral ports ran out).
                    if id > studio.bridge.clipboard_guest_since {
                        studio.bridge.clipboard_guest_since = id;
                    }
                    restart_guest_longpoll(studio)
                }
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
                    // Echo or empty: nothing to write, consume it. (The
                    // worker acked it already; the ack is bookkeeping, the
                    // longpoll `since` is what fences delivery.)
                    if text.is_empty()
                        || text == studio.bridge.clipboard_remote
                        || text == studio.bridge.clipboard_local
                    {
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                        return Task::none();
                    }
                    studio.push_log(studio.locale.tr_count(
                        "act-clipboard-applied-log",
                        u64::try_from(text.len()).unwrap_or(u64::MAX),
                    ));
                    studio.bridge.agent_active = true;
                    // The payload counts as applied and the echo guards are
                    // stamped only once the OS write confirms (see
                    // GuestTextWritten): until then the host clipboard still
                    // holds the old content, which must not be re-captured
                    // and posted back as a newer host copy.
                    studio.bridge.clipboard_capture_pending = true;
                    let written = text.clone();
                    clipboard::write(text).map(move |result| Message::GuestTextWritten {
                        id,
                        text: written.clone(),
                        result: result.map_err(|error| format!("{error:?}")),
                    })
                }
                crate::GuestTypedClipboard::Files { id, dir, delivery } => {
                    if !policy.allows_guest_to_host(ClipKind::Files) {
                        studio.bridge.clipboard_guest_since = id;
                        return restart_guest_longpoll(studio);
                    }
                    // Only a settled outcome may mark the payload consumed:
                    // a folder delivery landed by definition, `Applied` sits
                    // on the OS clipboard and `Unsupported` means no backend
                    // exists (the staged folder IS the delivery). `Failed`
                    // keeps the payload for the next poll instead of acking
                    // it away.
                    let settled = match &delivery {
                        crate::bridge::FilesDelivery::Folder { .. } => true,
                        crate::bridge::FilesDelivery::Clipboard(write) => write.is_settled(),
                    };
                    if settled {
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                    }
                    studio.bridge.agent_active = true;
                    // The host sequence suppresses re-capturing our own
                    // clipboard write, but probing it on Linux spawns the
                    // clip-tool helper (a targets query plus a content read,
                    // both bounded): probe on a worker and deliver the value
                    // through the existing capture-answer path, which only
                    // stamps the sequence.
                    let sequence_task = probe_host_sequence_task(studio);
                    match delivery {
                        crate::bridge::FilesDelivery::Folder { ambiguous, .. } => {
                            let text = studio.locale.tr_args(
                                "act-guest-files-delivered-log",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(dir.display().to_string()),
                                )]),
                            );
                            studio.push_log(text);
                            if ambiguous {
                                // The active Explorer tab could not be
                                // named, so the Desktop fallback was used:
                                // never leave that silent.
                                studio.push_log(studio.locale.tr("act-guest-files-ambiguous-tab"));
                                studio.status =
                                    Notice::key(Tone::Warning, "act-guest-files-ambiguous-tab");
                                studio.toasts.push_notice(
                                    NoticeText::key("act-guest-files-ambiguous-tab"),
                                    None,
                                    ToastKind::Warning,
                                );
                            }
                        }
                        crate::bridge::FilesDelivery::Clipboard(ClipboardWrite::Applied) => {
                            let count =
                                std::fs::read_dir(&dir).map_or(0, |entries| entries.count());
                            let text = studio.locale.tr_args(
                                "act-clipboard-files-applied-log",
                                &crate::i18n::make_args([
                                    ("count", crate::i18n::num_arg(count as u64)),
                                    ("path", crate::i18n::owned_arg(dir.display().to_string())),
                                ]),
                            );
                            studio.push_log(text);
                            // Our own write is on the OS clipboard now: stamp
                            // its fingerprint so the capture contour recognises
                            // it as an echo instead of reposting the same files
                            // back to the guest (a guest copy used to come back
                            // as a host payload and land in a Desktop folder).
                            let landed: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
                                .map(|entries| {
                                    entries.flatten().map(|entry| entry.path()).collect()
                                })
                                .unwrap_or_default();
                            studio.bridge.clipboard_posted_fingerprint =
                                crate::bridge::expected_files_fingerprint(
                                    &landed,
                                    policy.limits.max_files_bytes,
                                );
                        }
                        crate::bridge::FilesDelivery::Clipboard(ClipboardWrite::Unsupported) => {
                            studio.status = Notice::warning(studio.locale.tr_args(
                                "act-clipboard-files-staged",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(dir.display().to_string()),
                                )]),
                            ));
                        }
                        crate::bridge::FilesDelivery::Clipboard(ClipboardWrite::Failed) => {
                            studio.status = Notice::warning(studio.locale.tr_args(
                                "act-clipboard-files-not-applied",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(dir.display().to_string()),
                                )]),
                            ));
                        }
                    }
                    sequence_task
                }
                crate::GuestTypedClipboard::Image { id, dir, write } => {
                    if !policy.allows_guest_to_host(ClipKind::Image) {
                        studio.bridge.clipboard_guest_since = id;
                        return restart_guest_longpoll(studio);
                    }
                    // Same contract as Files above: a settled write is
                    // marked consumed; a failed one waits for the next
                    // poll and retries.
                    if write.is_settled() {
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                    }
                    studio.bridge.agent_active = true;
                    // Same off-thread sequence probe as the Files arm: on
                    // Linux the probe spawns the clip-tool helper, which
                    // must never run on the iced update thread.
                    let sequence_task = probe_host_sequence_task(studio);
                    match write {
                        ClipboardWrite::Applied => {
                            studio.push_log(studio.locale.tr("act-clipboard-image-applied-log"));
                            // Same echo stamp as the files arm: the capture
                            // contour must not repost the image we just wrote.
                            // Content-keyed, matching the capture side.
                            if let Ok(png) = std::fs::read(dir.join("image.png")) {
                                studio.bridge.clipboard_posted_fingerprint =
                                    crate::bridge::image_fingerprint(&png);
                            }
                        }
                        ClipboardWrite::Unsupported => {
                            studio.status = Notice::warning(studio.locale.tr_args(
                                "act-clipboard-image-staged",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(
                                        dir.join("image.png").display().to_string(),
                                    ),
                                )]),
                            ));
                        }
                        ClipboardWrite::Failed => {
                            studio.status = Notice::warning(
                                studio.locale.tr("act-clipboard-image-not-applied"),
                            );
                        }
                    }
                    sequence_task
                }
            }
        }
        Message::GuestTextWritten { id, text, result } => {
            studio.bridge.clipboard_capture_pending = false;
            match result {
                Ok(()) => {
                    studio.bridge.clipboard_text_retry = None;
                    studio.bridge.clipboard_applied_id = id;
                    studio.bridge.clipboard_guest_since = id;
                    studio.bridge.clipboard_remote = text.clone();
                    studio.bridge.clipboard_local = text;
                    // Stamp the sequence the write produced before the
                    // capture contour may read the clipboard again.
                    probe_host_sequence_task(studio)
                }
                Err(error) => {
                    // Keep the payload for a bounded number of retries:
                    // `since` stays behind so the next longpoll re-reads
                    // it. The echo guards are untouched - the old host
                    // content is still the real clipboard.
                    let attempts = match studio.bridge.clipboard_text_retry {
                        Some((retry_id, attempts)) if retry_id == id => attempts.saturating_add(1),
                        _ => 1,
                    };
                    studio.status =
                        Notice::key_error("act-clipboard-text-not-applied", error.clone());
                    if attempts < MAX_GUEST_TEXT_WRITE_ATTEMPTS {
                        studio.bridge.clipboard_text_retry = Some((id, attempts));
                        Task::none()
                    } else {
                        // Budget exhausted: consume the id so the next
                        // payload can proceed, and say it once in the log.
                        studio.bridge.clipboard_text_retry = None;
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                        studio.push_log(studio.locale.tr_args(
                            "act-clipboard-text-skipped",
                            &crate::i18n::make_args([(
                                "attempts",
                                crate::i18n::num_arg(u64::from(attempts)),
                            )]),
                        ));
                        restart_guest_longpoll(studio)
                    }
                }
            }
        }
        Message::ClipboardPosted(result) => {
            match result {
                Ok(()) => studio.push_log(studio.locale.tr("act-clipboard-pushed-log")),
                // Same retry rule as `TypedClipboardPosted` above: a post
                // that failed delivered nothing, so the probed sequence is
                // forgotten and the next tick captures it again.
                Err(error) => {
                    studio.bridge.clipboard_probe_sequence = 0;
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-clipboard-push-failed-log", error),
                    );
                }
            }
            studio.bridge.clipboard_capture_pending = false;
            Task::none()
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod sequence_probe_tests {
    use super::probe_host_sequence_task;
    use crate::HostTypedCapture;

    /// The host-sequence probe runs as a worker task (never on the update
    /// thread), holds the capture slot while it runs, and its answer lands
    /// through the capture-answer path that stamps the sequence.
    #[test]
    fn a_probed_sequence_lands_through_the_capture_answer() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.bridge.clipboard_capture_pending = false;

        let task = probe_host_sequence_task(&mut studio);
        assert!(
            studio.bridge.clipboard_capture_pending,
            "the capture slot is held while the sequence is unknown"
        );
        assert_eq!(task.units(), 1, "the probe runs as a worker task");

        let _ = crate::update(
            &mut studio,
            crate::Message::HostTypedClipboard(HostTypedCapture::Unchanged(77)),
        );
        assert_eq!(
            studio.bridge.clipboard_sequence, 77,
            "the worker's answer stamps the sequence"
        );
    }
}
