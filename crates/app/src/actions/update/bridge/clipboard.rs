//! Host clipboard capture, typed posts and the guest longpoll.

use iced::{Task, clipboard};

use reims_core::prelude::{ClipKind, ClipboardPolicy};

use crate::bridge::{ClipboardPostError, ClipboardWrite};
use crate::ui::theme::Notice;
use crate::{Message, Studio, current_clipboard_policy, post_clipboard};

use super::bridge_credentials;

/// Failed host OS writes tolerated for one guest text payload before it is
/// consumed: a permanently failing write (a locked clipboard, no backend)
/// must not retry at tick speed forever and block every later payload.
const MAX_GUEST_TEXT_WRITE_ATTEMPTS: u32 = 3;

/// Failed host OS apply attempts tolerated for one guest files/image
/// payload before its id is consumed; the staged folder stays as delivery.
const MAX_GUEST_TYPED_APPLY_ATTEMPTS: u32 = 3;

/// Upper bound of the tick backoff (eight fast ticks, about two seconds).
const MAX_BACKOFF_TICKS: u64 = 8;

/// Tick delay after `failures` consecutive failures: 2, 4, then 8 ticks.
fn backoff_ticks(failures: u32) -> u64 {
    (1_u64 << failures.clamp(1, 3)).min(MAX_BACKOFF_TICKS)
}

/// Closes the host capture round's slot and clears its pending text/echo.
fn finish_capture(studio: &mut Studio) {
    studio.bridge.clipboard_capture_pending = false;
    studio.bridge.clipboard_pending_text = None;
    studio.bridge.clipboard_expected_host_text = None;
}

/// Marks a guest payload applied/consumed: advances both causal cursors,
/// resets the payload retry budget, and clears the old text echo guards so
/// a later host text equal to the pre-files/image text is posted again.
fn advance_guest_payload(studio: &mut Studio, id: u64) {
    studio.bridge.clipboard_applied_id = id;
    studio.bridge.clipboard_guest_since = id;
    studio.bridge.clipboard_guest_typed_retry = None;
    studio.bridge.clipboard_local.clear();
    studio.bridge.clipboard_remote.clear();
    clear_forbidden_skip_if_passed(studio, id);
}

/// Drops a remembered policy-forbidden payload once a newer id was consumed.
fn clear_forbidden_skip_if_passed(studio: &mut Studio, id: u64) {
    if studio
        .bridge
        .clipboard_forbidden_skip
        .is_some_and(|(skipped, _)| id >= skipped)
    {
        studio.bridge.clipboard_forbidden_skip = None;
    }
}

/// Counts one failed guest files/image apply. Returns `true` when the
/// attempt budget is spent and the payload was consumed (the staged copy
/// is the delivery), `false` while it will be retried after the backoff.
fn record_failed_typed_attempt(studio: &mut Studio, id: u64) -> bool {
    let attempts = match studio.bridge.clipboard_guest_typed_retry {
        Some((retry_id, attempts)) if retry_id == id => attempts.saturating_add(1),
        _ => 1,
    };
    if attempts < MAX_GUEST_TYPED_APPLY_ATTEMPTS {
        studio.bridge.clipboard_guest_typed_retry = Some((id, attempts));
        studio.bridge.clipboard_guest_retry_tick =
            studio.ticks.saturating_add(backoff_ticks(attempts));
        false
    } else {
        advance_guest_payload(studio, id);
        true
    }
}

/// Logs one host post failure content-free, forgets the probed sequence so
/// the content is captured again, and backs off repeated failures (a 409
/// stale conflict always backs off; other failures after the first).
fn record_host_post_failure(studio: &mut Studio, error: &ClipboardPostError) {
    studio.bridge.clipboard_probe_sequence = 0;
    let failures = studio.bridge.clipboard_host_failures.saturating_add(1);
    studio.bridge.clipboard_host_failures = failures;
    if error.is_stale_conflict() || failures >= 2 {
        studio.bridge.clipboard_host_retry_tick =
            studio.ticks.saturating_add(backoff_ticks(failures));
    }
    studio.push_log(
        studio
            .locale
            .tr_error("act-clipboard-push-failed-log", error),
    );
}

/// Pushes one changed host text value to the bridge. The post carries the
/// text back in its answer, so the echo guards are stamped only once the
/// bridge accepted it (a failed post leaves them untouched and the next
/// tick retries the same content).
fn post_host_text_task(
    studio: &Studio,
    port: u16,
    token: String,
    value: String,
    generation: u64,
) -> Task<Message> {
    let locale = studio.locale.active;
    let seen_id = studio.bridge.clipboard_seen_id();
    let accepted = value.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                post_clipboard(port, &token, seen_id, &value, locale).map(|()| accepted)
            })
            .await
            .unwrap_or_else(|error| {
                Err(ClipboardPostError {
                    status: None,
                    message: format!("clipboard task failed: {error}"),
                })
            })
        },
        move |result| {
            Message::ClipboardPosted(crate::bridge::HostTextPosted { generation, result })
        },
    )
}

/// Probes the host clipboard sequence on a worker and delivers it through
/// its own probe message: the answer only stamps the typed-capture
/// sequence and releases the probe slot, never consuming pending text or
/// the capture round's pending state. On Linux the probe spawns the
/// bundled clip-tool helper, so it must never run on the update thread.
fn probe_host_sequence_task(studio: &mut Studio) -> Task<Message> {
    studio.bridge.clipboard_probe_generation =
        studio.bridge.clipboard_probe_generation.wrapping_add(1);
    let generation = studio.bridge.clipboard_probe_generation;
    studio.bridge.clipboard_probe_pending = true;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(reims_platform::clipboard_sequence)
                .await
                .unwrap_or(0)
        },
        move |sequence| {
            Message::HostClipboardSequence(crate::bridge::HostSequenceProbe {
                generation,
                sequence,
            })
        },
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

/// Re-offers a guest payload skipped as policy-forbidden when the current
/// policy allows its kind again: rewinds the longpoll position once.
pub(crate) fn refresh_forbidden_skip(studio: &mut Studio, policy: &ClipboardPolicy) -> bool {
    let Some((id, kind)) = studio.bridge.clipboard_forbidden_skip else {
        return false;
    };
    if !policy.allows_guest_to_host(kind) {
        return false;
    }
    studio.bridge.clipboard_forbidden_skip = None;
    if studio.bridge.clipboard_guest_since == id {
        studio.bridge.clipboard_guest_since = id.saturating_sub(1);
    }
    true
}

/// Restarts the guest longpoll when the current policy still lets any
/// kind travel guest-to-host; otherwise the contour parks until a tick
/// (or a policy change) makes it worthwhile again.
pub(super) fn restart_guest_longpoll(studio: &mut Studio) -> Task<Message> {
    let policy = current_clipboard_policy(studio);
    let _ = refresh_forbidden_skip(studio, &policy);
    if !policy.allows_any_guest_to_host() {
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
    generation: u64,
) -> Task<Message> {
    let changed = policy.allows_host_to_guest(ClipKind::Text)
        && text.as_deref().is_some_and(|value| {
            !value.is_empty()
                && value != studio.bridge.clipboard_local
                && value != studio.bridge.clipboard_remote
        });
    if let Some(value) = text.filter(|_| changed) {
        // Optimistic echo guard: the guest longpoll may return this same
        // host-origin payload before the POST reply lands; it must not be
        // written back to the OS clipboard. Cleared on the post result.
        studio.bridge.clipboard_expected_host_text = Some(value.clone());
        post_host_text_task(studio, port, token, value, generation)
    } else {
        finish_capture(studio);
        Task::none()
    }
}

/// Clipboard messages: the host capture contour, typed posts and the
/// guest longpoll answers.
pub(super) fn on_clipboard(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::HostClipboardRead(answer) => {
            let crate::bridge::HostClipboardReadAnswer { generation, result } = answer;
            if generation != studio.bridge.clipboard_capture_generation
                || !studio.bridge.clipboard_capture_pending
            {
                return Task::none();
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_probe_sequence = 0;
                finish_capture(studio);
                return Task::none();
            };
            let policy = current_clipboard_policy(studio);
            if !policy.enabled {
                studio.bridge.clipboard_probe_sequence = 0;
                finish_capture(studio);
                return Task::none();
            }
            match result {
                Err(error) => {
                    // Busy/unreadable clipboard: forget the probed sequence
                    // so the next tick retries even when the OS sequence is
                    // unchanged; log the first failure of a streak only.
                    studio.bridge.clipboard_probe_sequence = 0;
                    studio.bridge.clipboard_capture_failures =
                        studio.bridge.clipboard_capture_failures.saturating_add(1);
                    if studio.bridge.clipboard_capture_failures == 1 {
                        studio.push_log(
                            studio
                                .locale
                                .tr_error("act-clipboard-push-failed-log", error),
                        );
                    }
                    finish_capture(studio);
                    Task::none()
                }
                Ok(text) => {
                    studio.bridge.clipboard_capture_failures = 0;
                    // With files or images allowed host-to-guest, the typed
                    // capture runs first in the same capture slot: files or
                    // image win over text, and the text decision is deferred
                    // to the capture's answer.
                    if policy.allows_host_to_guest(ClipKind::Files)
                        || policy.allows_host_to_guest(ClipKind::Image)
                    {
                        studio.bridge.clipboard_pending_text = text;
                        return crate::host_typed_capture_task(
                            studio.bridge.clipboard_sequence,
                            policy,
                            generation,
                        );
                    }
                    host_text_decision(studio, port, token, text, &policy, generation)
                }
            }
        }
        Message::HostTypedClipboard(answer) => {
            let crate::bridge::HostTypedCaptureAnswer {
                generation,
                capture,
            } = answer;
            if generation != studio.bridge.clipboard_capture_generation
                || !studio.bridge.clipboard_capture_pending
            {
                return Task::none();
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_probe_sequence = 0;
                finish_capture(studio);
                return Task::none();
            };
            let policy = current_clipboard_policy(studio);
            if !policy.enabled {
                studio.bridge.clipboard_probe_sequence = 0;
                finish_capture(studio);
                return Task::none();
            }
            match capture {
                crate::HostTypedCapture::Unchanged(sequence) => {
                    let previous = studio.bridge.clipboard_sequence;
                    studio.bridge.clipboard_sequence = sequence;
                    // A busy/unreadable typed read returns the previous
                    // sequence: keep it uncommitted and forget the probe so
                    // the next tick retries (absent format advances to the
                    // new sequence and needs no retry).
                    let probe_sequence = studio.bridge.clipboard_probe_sequence;
                    if sequence == previous && probe_sequence != 0 && sequence != probe_sequence {
                        studio.bridge.clipboard_probe_sequence = 0;
                    }
                    let text = studio.bridge.clipboard_pending_text.take();
                    host_text_decision(studio, port, token, text, &policy, generation)
                }
                crate::HostTypedCapture::Files { sequence, entries }
                    if policy.allows_host_to_guest(ClipKind::Files) =>
                {
                    studio.bridge.clipboard_pending_text = None;
                    // Neither sequence nor echo fingerprint is stamped
                    // here: both land only when the post succeeds (see
                    // TypedClipboardPosted below), so a failed post
                    // re-captures/reposts on the next tick. The method
                    // is decided here, while the pending frontmost send
                    // (if this capture is its payload coming back) still
                    // names its origin.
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
                        studio.bridge.clipboard_seen_id(),
                        studio.locale.active,
                        generation,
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
                        studio.bridge.clipboard_seen_id(),
                        studio.locale.active,
                        generation,
                    )
                }
                // The policy changed between capture and answer: do not
                // spend the sequence (the kind may be allowed again later);
                // forget the probe so the next tick retries while the text
                // decision still runs.
                crate::HostTypedCapture::Files { .. } | crate::HostTypedCapture::Image { .. } => {
                    studio.bridge.clipboard_probe_sequence = 0;
                    let text = studio.bridge.clipboard_pending_text.take();
                    host_text_decision(studio, port, token, text, &policy, generation)
                }
            }
        }
        Message::HostClipboardSequence(probe) => {
            let crate::bridge::HostSequenceProbe {
                generation,
                sequence,
            } = probe;
            if generation == studio.bridge.clipboard_probe_generation
                && studio.bridge.clipboard_probe_pending
            {
                studio.bridge.clipboard_probe_pending = false;
                studio.bridge.clipboard_sequence = sequence;
            }
            Task::none()
        }
        Message::TypedClipboardPosted(posted) => {
            let crate::bridge::HostTypedPosted { generation, result } = posted;
            if generation != studio.bridge.clipboard_capture_generation
                || !studio.bridge.clipboard_capture_pending
            {
                return Task::none();
            }
            match result {
                Ok((fingerprint, sequence)) => {
                    studio.bridge.clipboard_sequence = sequence;
                    if !fingerprint.is_empty() {
                        studio.bridge.clipboard_posted_fingerprint = fingerprint;
                        // Typed content is now the latest sync: the text
                        // echo guards from before the files/image round
                        // must not swallow a later equal host text.
                        studio.bridge.clipboard_local.clear();
                        studio.bridge.clipboard_remote.clear();
                    }
                    studio.bridge.clipboard_host_failures = 0;
                    studio.bridge.clipboard_host_retry_tick = 0;
                    studio.push_log(studio.locale.tr("act-clipboard-pushed-log"));
                }
                Err(error) => record_host_post_failure(studio, &error),
            }
            finish_capture(studio);
            Task::none()
        }
        Message::GuestTypedClipboard(result) => {
            studio.bridge.clipboard_guest_pending = false;
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(error) => {
                    let failures = studio.bridge.clipboard_guest_failures.saturating_add(1);
                    studio.bridge.clipboard_guest_failures = failures;
                    studio.bridge.clipboard_guest_retry_tick =
                        studio.ticks.saturating_add(backoff_ticks(failures));
                    studio.push_log(studio.locale.tr_error("clip-read-failed", error));
                    return Task::none();
                }
            };
            studio.bridge.clipboard_guest_failures = 0;
            studio.bridge.clipboard_guest_retry_tick = 0;
            let policy = current_clipboard_policy(studio);
            match outcome {
                // A `304` timeout (or an echo already consumed): restart
                // the longpoll at once instead of waiting for a tick.
                crate::GuestTypedClipboard::Unchanged { id } => {
                    // An echo or already-applied payload; move the poll
                    // position past it or the next longpoll reads the same
                    // payload again in a tight loop.
                    if id > studio.bridge.clipboard_guest_since {
                        studio.bridge.clipboard_guest_since = id;
                    }
                    clear_forbidden_skip_if_passed(studio, id);
                    restart_guest_longpoll(studio)
                }
                // Policy forbids this kind guest-to-host: never applied.
                // Advance past it and remember it so the next policy that
                // allows the kind rewinds and re-offers the payload. When
                // the current policy already allows it again (changed
                // mid-longpoll), park for the tick to re-poll from behind
                // the skipped id instead of consuming it.
                crate::GuestTypedClipboard::Forbidden { id, kind } => {
                    studio.bridge.clipboard_guest_since = id;
                    studio.bridge.clipboard_forbidden_skip = Some((id, kind));
                    if policy.allows_guest_to_host(kind) {
                        return Task::none();
                    }
                    restart_guest_longpoll(studio)
                }
                crate::GuestTypedClipboard::Text { id, text } => {
                    // Re-check before the OS write: the policy may have
                    // changed between the worker's read and this answer.
                    if !policy.allows_guest_to_host(ClipKind::Text) {
                        studio.bridge.clipboard_guest_since = id;
                        studio.bridge.clipboard_forbidden_skip = Some((id, ClipKind::Text));
                        return restart_guest_longpoll(studio);
                    }
                    clear_forbidden_skip_if_passed(studio, id);
                    // Echo, empty, or the host's own text POST still in
                    // flight: nothing to write, consume it.
                    if text.is_empty()
                        || text == studio.bridge.clipboard_remote
                        || text == studio.bridge.clipboard_local
                        || Some(text.as_str())
                            == studio.bridge.clipboard_expected_host_text.as_deref()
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
                    // holds the old content, which must not be re-captured.
                    studio.bridge.clipboard_guest_write_pending = true;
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
                        studio.bridge.clipboard_forbidden_skip = Some((id, ClipKind::Files));
                        return restart_guest_longpoll(studio);
                    }
                    clear_forbidden_skip_if_passed(studio, id);
                    studio.bridge.agent_active = true;
                    match delivery {
                        crate::bridge::FilesDelivery::Folder { .. } => {
                            advance_guest_payload(studio, id);
                            let text = studio.locale.tr_args(
                                "act-guest-files-delivered-log",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(dir.display().to_string()),
                                )]),
                            );
                            studio.push_log(text);
                            Task::none()
                        }
                        crate::bridge::FilesDelivery::Drag { files } => {
                            let _ = files;
                            advance_guest_payload(studio, id);
                            Task::none()
                        }
                        crate::bridge::FilesDelivery::Clipboard(ClipboardWrite::Applied) => {
                            advance_guest_payload(studio, id);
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
                            // Our own write is on the OS clipboard now:
                            // stamp its fingerprint so the longpoll
                            // recognises it as an echo instead of reposting
                            // the same files back to the guest.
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
                            probe_host_sequence_task(studio)
                        }
                        crate::bridge::FilesDelivery::Clipboard(ClipboardWrite::Unsupported) => {
                            advance_guest_payload(studio, id);
                            studio.status = Notice::warning(studio.locale.tr_args(
                                "act-clipboard-files-staged",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(dir.display().to_string()),
                                )]),
                            ));
                            Task::none()
                        }
                        crate::bridge::FilesDelivery::Clipboard(ClipboardWrite::Failed) => {
                            let consumed = record_failed_typed_attempt(studio, id);
                            let key = if consumed {
                                "act-clipboard-files-staged"
                            } else {
                                "act-clipboard-files-not-applied"
                            };
                            let text = studio.locale.tr_args(
                                key,
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(dir.display().to_string()),
                                )]),
                            );
                            if consumed {
                                studio.push_log(text.clone());
                            }
                            studio.status = Notice::warning(text);
                            if consumed {
                                restart_guest_longpoll(studio)
                            } else {
                                Task::none()
                            }
                        }
                    }
                }
                crate::GuestTypedClipboard::Image { id, dir, write } => {
                    if !policy.allows_guest_to_host(ClipKind::Image) {
                        studio.bridge.clipboard_guest_since = id;
                        studio.bridge.clipboard_forbidden_skip = Some((id, ClipKind::Image));
                        return restart_guest_longpoll(studio);
                    }
                    clear_forbidden_skip_if_passed(studio, id);
                    studio.bridge.agent_active = true;
                    match write {
                        ClipboardWrite::Applied => {
                            advance_guest_payload(studio, id);
                            studio.push_log(studio.locale.tr("act-clipboard-image-applied-log"));
                            // Same echo stamp as the files arm: the capture
                            // contour must not repost the image we just wrote.
                            if let Ok(png) = std::fs::read(dir.join("image.png")) {
                                studio.bridge.clipboard_posted_fingerprint =
                                    crate::bridge::image_fingerprint(&png);
                            }
                            probe_host_sequence_task(studio)
                        }
                        ClipboardWrite::Unsupported => {
                            advance_guest_payload(studio, id);
                            studio.status = Notice::warning(studio.locale.tr_args(
                                "act-clipboard-image-staged",
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(
                                        dir.join("image.png").display().to_string(),
                                    ),
                                )]),
                            ));
                            Task::none()
                        }
                        ClipboardWrite::Failed => {
                            let consumed = record_failed_typed_attempt(studio, id);
                            let key = if consumed {
                                "act-clipboard-image-staged"
                            } else {
                                "act-clipboard-image-not-applied"
                            };
                            let text = studio.locale.tr_args(
                                key,
                                &crate::i18n::make_args([(
                                    "path",
                                    crate::i18n::owned_arg(
                                        dir.join("image.png").display().to_string(),
                                    ),
                                )]),
                            );
                            if consumed {
                                studio.push_log(text.clone());
                            }
                            studio.status = Notice::warning(text);
                            if consumed {
                                restart_guest_longpoll(studio)
                            } else {
                                Task::none()
                            }
                        }
                    }
                }
            }
        }
        Message::GuestTextWritten { id, text, result } => {
            studio.bridge.clipboard_guest_write_pending = false;
            match result {
                Ok(()) => {
                    studio.bridge.clipboard_text_retry = None;
                    studio.bridge.clipboard_guest_failures = 0;
                    studio.bridge.clipboard_guest_retry_tick = 0;
                    studio.bridge.clipboard_applied_id = id;
                    studio.bridge.clipboard_guest_since = id;
                    studio.bridge.clipboard_remote = text.clone();
                    studio.bridge.clipboard_local = text;
                    clear_forbidden_skip_if_passed(studio, id);
                    // Stamp the sequence the write produced before the
                    // capture contour may read the clipboard again.
                    probe_host_sequence_task(studio)
                }
                Err(error) => {
                    // Keep the payload for a bounded number of retries:
                    // `since` stays behind so the next longpoll re-reads
                    // it after the backoff. The echo guards are untouched
                    // - the old host content is still the real clipboard.
                    let attempts = match studio.bridge.clipboard_text_retry {
                        Some((retry_id, attempts)) if retry_id == id => attempts.saturating_add(1),
                        _ => 1,
                    };
                    studio.status =
                        Notice::key_error("act-clipboard-text-not-applied", error.clone());
                    if attempts < MAX_GUEST_TEXT_WRITE_ATTEMPTS {
                        studio.bridge.clipboard_text_retry = Some((id, attempts));
                        studio.bridge.clipboard_guest_retry_tick =
                            studio.ticks.saturating_add(backoff_ticks(attempts));
                        Task::none()
                    } else {
                        // Budget exhausted: consume the id so the next
                        // payload can proceed, and say it once in the log.
                        studio.bridge.clipboard_text_retry = None;
                        studio.bridge.clipboard_applied_id = id;
                        studio.bridge.clipboard_guest_since = id;
                        clear_forbidden_skip_if_passed(studio, id);
                        studio.bridge.clipboard_guest_failures = 0;
                        studio.bridge.clipboard_guest_retry_tick = 0;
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
        Message::ClipboardPosted(posted) => {
            let crate::bridge::HostTextPosted { generation, result } = posted;
            if generation != studio.bridge.clipboard_capture_generation
                || !studio.bridge.clipboard_capture_pending
            {
                return Task::none();
            }
            match result {
                Ok(text) => {
                    // The bridge accepted this text: stamp both echo guards
                    // with what was actually posted (not whatever the host
                    // clipboard holds now) so the capture contour neither
                    // reposts it nor re-applies its echo.
                    studio.bridge.clipboard_local = text.clone();
                    studio.bridge.clipboard_remote = text;
                    studio.bridge.clipboard_host_failures = 0;
                    studio.bridge.clipboard_host_retry_tick = 0;
                    studio.push_log(studio.locale.tr("act-clipboard-pushed-log"));
                }
                Err(error) => record_host_post_failure(studio, &error),
            }
            finish_capture(studio);
            Task::none()
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod sequence_probe_tests {
    use super::probe_host_sequence_task;
    use crate::Message;

    /// The sequence probe runs as a worker task (never on the update
    /// thread), holds only its own probe slot (not the capture round's),
    /// and its answer stamps the typed-capture sequence without touching
    /// pending capture text or the capture slot.
    #[test]
    fn a_probed_sequence_lands_through_its_own_probe_answer() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.bridge.clipboard_capture_pending = false;
        studio.bridge.clipboard_probe_pending = false;
        studio.bridge.clipboard_pending_text = Some(String::from("capture-text"));

        let task = probe_host_sequence_task(&mut studio);
        assert!(
            studio.bridge.clipboard_probe_pending,
            "the probe slot is held while the sequence is unknown"
        );
        assert!(
            !studio.bridge.clipboard_capture_pending,
            "the probe does not steal the capture round slot"
        );
        assert_eq!(task.units(), 1, "the probe runs as a worker task");

        let generation = studio.bridge.clipboard_probe_generation;
        let _ = crate::update(
            &mut studio,
            Message::HostClipboardSequence(crate::bridge::HostSequenceProbe {
                generation,
                sequence: 77,
            }),
        );
        assert_eq!(
            studio.bridge.clipboard_sequence, 77,
            "the probe answer stamps the typed-capture sequence"
        );
        assert!(!studio.bridge.clipboard_probe_pending);
        assert_eq!(
            studio.bridge.clipboard_pending_text.as_deref(),
            Some("capture-text"),
            "a probe answer never consumes the capture round's pending text"
        );
        assert!(!studio.bridge.clipboard_capture_pending);
    }
}
