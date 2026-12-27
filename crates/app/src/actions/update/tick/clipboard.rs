//! Tick phases for the clipboard contours, bridge polls and frontmost paste.

use iced::{Task, clipboard};

use super::super::bridge::{
    FrontmostPasteAction, bridge_credentials, frontmost_paste_action, paste_chord_keys,
    refresh_forbidden_skip,
};
use crate::{Message, Studio, guest_network_task, guest_paste_pending_task, vm_qmp_socket};

/// Host-to-guest and guest-to-host clipboard contours.
#[cfg_attr(
    windows,
    expect(
        unused_variables,
        reason = "the Windows capture round is sequence-driven, not cadence-driven"
    )
)]
pub(super) fn tick_clipboard_contours(
    studio: &mut Studio,
    tasks: &mut Vec<Task<Message>>,
    periodic: u64,
) {
    // Host-to-guest capture contour: one round (iced text read → typed
    // capture → post) at a time, and only while the policy lets some
    // kind travel host-to-guest. On Windows the clipboard sequence is a
    // cheap OS call, so the tick probes it every tick and skips the
    // round entirely while it is unchanged; elsewhere (the probe spawns
    // the clip-tool helper) the round keeps a one-second cadence.
    let clipboard_policy = crate::current_clipboard_policy(studio);
    // A policy change re-arms the host capture probe so a newly allowed
    // kind can pick up what is already on the clipboard, and a guest
    // payload skipped as forbidden is re-offered once its kind is allowed.
    if studio.bridge.clipboard_host_policy_seen != clipboard_policy {
        studio.bridge.clipboard_host_policy_seen = clipboard_policy;
        studio.bridge.clipboard_probe_sequence = 0;
    }
    let _ = refresh_forbidden_skip(studio, &clipboard_policy);
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_capture_pending
        && !studio.bridge.clipboard_probe_pending
        && !studio.bridge.clipboard_guest_write_pending
        && studio.ticks >= studio.bridge.clipboard_host_retry_tick
        && clipboard_policy.allows_any_host_to_guest()
    {
        #[cfg(windows)]
        let sequence_unchanged = {
            let sequence = reims_platform::clipboard_sequence();
            let unchanged = sequence != 0 && sequence == studio.bridge.clipboard_probe_sequence;
            if !unchanged {
                studio.bridge.clipboard_probe_sequence = sequence;
            }
            unchanged
        };
        // Windows rounds start on the tick a changed sequence is first
        // probed; elsewhere the round keeps a one-second wall cadence
        // at the fast tick (`periodic / 2` = 4) and runs at most once
        // per tick on the relaxed ones.
        #[cfg(windows)]
        let due = !sequence_unchanged;
        #[cfg(not(windows))]
        let due = studio.ticks.is_multiple_of((periodic / 2).max(1));
        if due {
            studio.bridge.clipboard_capture_generation =
                studio.bridge.clipboard_capture_generation.wrapping_add(1);
            let generation = studio.bridge.clipboard_capture_generation;
            studio.bridge.clipboard_capture_pending = true;
            studio.bridge.clipboard_pending_text = None;
            tasks.push(clipboard::read_text().map(move |result| {
                let result = match result {
                    Ok(text) => Ok(Some((*text).clone())),
                    Err(clipboard::Error::ContentNotAvailable) => Ok(None),
                    Err(error) => Err(format!("{error:?}")),
                };
                Message::HostClipboardRead(crate::bridge::HostClipboardReadAnswer {
                    generation,
                    result,
                })
            }));
        }
    }
    // Guest-to-host contour: one longpoll in flight while the policy
    // lets some kind travel guest-to-host. The tick (re)starts it only
    // when none is in flight and the guest-write/error backoff elapsed;
    // a `304` answer restarts it immediately from the handler instead.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_guest_pending
        && !studio.bridge.clipboard_guest_write_pending
        && studio.ticks >= studio.bridge.clipboard_guest_retry_tick
        && clipboard_policy.allows_any_guest_to_host()
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.clipboard_guest_pending = true;
        tasks.push(crate::guest_typed_clipboard_task(
            port,
            token,
            studio.portable_root.clone(),
            studio.bridge.clipboard_posted_fingerprint.clone(),
            studio.bridge.clipboard_guest_since,
            clipboard_policy,
        ));
    }
}

/// Bridge polls: network report, active window and staged paste, each
/// with one request in flight at a time.
pub(super) fn tick_bridge_polls(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // The guest reports its addresses about once a minute; reading them back
    // less often than the clipboard loop keeps this to one loopback GET.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.network_pending
        && studio.ticks.is_multiple_of(30)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.network_pending = true;
        tasks.push(guest_network_task(
            port,
            token.clone(),
            studio.locale.active,
        ));
        // The bridge clipboard counters ride the same cadence as the
        // network report (one extra loopback GET per cycle), feeding
        // the dashboard Guest Tools summary.
        if !studio.bridge.clipboard_stats_pending {
            studio.bridge.clipboard_stats_pending = true;
            tasks.push(crate::guest_clipboard_stats_task(port, token));
        }
    }
    // The guest agent reports its frontmost app continuously; frontmost
    // changes matter sooner than the minute-cadence network address
    // report above, so read it back every 8 ticks (about 2 s at the
    // fast tick cadence). One poll at a time.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.active_window_pending
        && studio.ticks.is_multiple_of(8)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.active_window_pending = true;
        tasks.push(crate::bridge::guest_active_window_task(
            port,
            token,
            studio.locale.active,
        ));
    }
    // A paste the guest agent staged waits on this host to press the paste
    // chord; the agent holds its clipboard until we confirm, so poll it on
    // a short cycle (every 2 ticks). One poll at a time, and never while a
    // frontmost send is pressing the same chord: both pressers would
    // otherwise go out back to back (the poll answer flips
    // `paste_sending` only after this tick).
    let frontmost_pressing = studio
        .bridge
        .frontmost_paste
        .as_ref()
        .is_some_and(|pending| pending.sending);
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.paste_fetch_pending
        && !studio.bridge.paste_sending
        && !frontmost_pressing
        && studio.ticks.is_multiple_of(2)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.paste_fetch_pending = true;
        tasks.push(guest_paste_pending_task(port, token, studio.locale.active));
    }
}

/// Frontmost-app paste chord press, timeout and stop cleanup.
pub(super) fn tick_frontmost_paste(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // Frontmost-app send: the files are on the host clipboard and the
    // capture contour owes their bridge publication. The tick presses
    // Cmd+V exactly once the posted fingerprint proves publication (and
    // the soft deadline gave the agent its apply moment), or fails
    // honestly at the hard deadline. A staged guest paste in flight owns
    // the chord meanwhile, so the press waits for it.
    if studio.vm.launched {
        // Stamp the first sighting of this send's publication: the
        // agent's apply grace runs from here, not from the bridge post.
        if let Some(pending) = studio.bridge.frontmost_paste.as_mut()
            && pending.published_at.is_none()
            && !pending.expected_fingerprint.is_empty()
            && studio.bridge.clipboard_posted_fingerprint == pending.expected_fingerprint
        {
            pending.published_at = Some(std::time::Instant::now());
        }
        let action = studio.bridge.frontmost_paste.as_ref().map(|pending| {
            frontmost_paste_action(
                pending.started_at.elapsed(),
                pending.published_at.map(|seen| seen.elapsed()),
                pending.sending,
                // The staged-paste contour owns the chord from the moment
                // its poll starts, not only once the answer flips
                // `paste_sending`: waiting on the latter alone let both
                // pressers go out in one tick.
                studio.bridge.paste_sending || studio.bridge.paste_fetch_pending,
            )
        });
        match action {
            Some(FrontmostPasteAction::Press) => {
                if let Some(pending) = studio.bridge.frontmost_paste.as_mut() {
                    pending.sending = true;
                }
                let keys = paste_chord_keys(studio);
                let socket = vm_qmp_socket(studio);
                tasks.push(crate::frontmost_paste_press_task(keys, socket));
            }
            Some(FrontmostPasteAction::Timeout) => {
                studio.bridge.frontmost_paste = None;
                studio.status = crate::ui::theme::Notice::key(
                    crate::ui::theme::Tone::Error,
                    "act-frontmost-paste-timeout",
                );
                studio.push_log(studio.locale.tr("act-frontmost-paste-timeout"));
            }
            Some(FrontmostPasteAction::Wait) | None => {}
        }
    } else if studio.bridge.frontmost_paste.is_some() || studio.bridge.frontmost_write_pending {
        // The VM stopped under a pending send: drop it silently (the
        // stop transition's notice already covers the session ending).
        studio.bridge.frontmost_paste = None;
        studio.bridge.frontmost_write_pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{tick_bridge_polls, tick_clipboard_contours};
    use crate::Studio;
    use crate::test_support::boot_with_root;
    use reims_core::prelude::{ClipboardDirection, ClipboardPolicy};

    /// What one clipboard tick started: the pushed task units and the two
    /// contour slots afterwards.
    #[derive(Debug, PartialEq, Eq)]
    struct Started {
        units: usize,
        capture: bool,
        guest: bool,
    }

    const fn started(units: usize, capture: bool, guest: bool) -> Started {
        Started {
            units,
            capture,
            guest,
        }
    }

    /// A studio whose session and policy gates are all open: launched VM,
    /// healthy bridge, bridge credentials, and a tick where both cadences
    /// are due (`periodic = 8` runs the capture round every 4 ticks off
    /// Windows).
    fn ready_studio(root: &std::path::Path, policy: ClipboardPolicy) -> Studio {
        let mut studio = boot_with_root(root);
        studio.vm.launched = true;
        studio.bridge.healthy = true;
        studio.form.clipboard = policy;
        studio.bridge.clipboard_host_policy_seen = policy;
        studio.form.bridge_port = String::from("18777");
        studio.bridge.token = String::from("tick-test-token");
        studio.ticks = 4;
        studio
    }

    /// One tick of the clipboard contours, observed through the same seam
    /// the tick uses: the task units it pushed and the pending slots it
    /// set. Each row boots its own root, so no row inherits a slot or a
    /// probed sequence from the previous one.
    fn row(policy: ClipboardPolicy, tweak: impl FnOnce(&mut Studio)) -> Started {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path(), policy);
        tweak(&mut studio);
        let mut tasks = Vec::new();
        tick_clipboard_contours(&mut studio, &mut tasks, 8);
        Started {
            units: tasks.iter().map(|task| task.units()).sum(),
            capture: studio.bridge.clipboard_capture_pending,
            guest: studio.bridge.clipboard_guest_pending,
        }
    }

    /// The gating table of the two clipboard contours: each row flips one
    /// gate of a fully open session and asserts exactly which rounds start
    /// (one task unit each) and which pending slots they set.
    #[test]
    fn clipboard_contours_start_exactly_the_allowed_rounds() {
        let open = ClipboardPolicy::default();

        assert_eq!(
            row(open, |_| {}),
            started(2, true, true),
            "bidirectional policy starts the host capture and the guest longpoll"
        );

        // Session gates: a stopped VM or an unhealthy bridge runs no round.
        assert_eq!(
            row(open, |studio| studio.vm.launched = false),
            started(0, false, false),
            "a stopped VM starts no round"
        );
        assert_eq!(
            row(open, |studio| studio.bridge.healthy = false),
            started(0, false, false),
            "an unhealthy bridge starts no round"
        );

        // Policy gates: the master switch and each direction.
        assert_eq!(
            row(
                ClipboardPolicy {
                    enabled: false,
                    ..open
                },
                |_| {}
            ),
            started(0, false, false),
            "a disabled policy starts no round"
        );
        assert_eq!(
            row(
                ClipboardPolicy {
                    direction: ClipboardDirection::HostToGuest,
                    ..open
                },
                |_| {}
            ),
            started(1, true, false),
            "host-to-guest starts only the host capture"
        );
        assert_eq!(
            row(
                ClipboardPolicy {
                    direction: ClipboardDirection::GuestToHost,
                    ..open
                },
                |_| {}
            ),
            started(1, false, true),
            "guest-to-host starts only the guest longpoll"
        );
        // The kind toggles are a union, not just text: with text off and
        // files on, host-to-guest still opens. The direction stays
        // host-to-guest so the row isolates that one contour.
        assert_eq!(
            row(
                ClipboardPolicy {
                    direction: ClipboardDirection::HostToGuest,
                    sync_text: false,
                    sync_files: true,
                    ..open
                },
                |_| {}
            ),
            started(1, true, false),
            "a files-only policy still opens the host capture"
        );

        // One round per contour: an occupied slot starts nothing more.
        assert_eq!(
            row(open, |studio| {
                studio.bridge.clipboard_capture_pending = true;
            }),
            started(1, true, true),
            "a capture in flight starts no second capture"
        );
        assert_eq!(
            row(open, |studio| studio.bridge.clipboard_guest_pending = true),
            started(1, true, true),
            "a guest longpoll in flight starts no second poll"
        );
        assert_eq!(
            row(open, |studio| {
                studio.bridge.clipboard_capture_pending = true;
                studio.bridge.clipboard_guest_pending = true;
            }),
            started(0, true, true),
            "both slots occupied starts nothing"
        );

        // The guest longpoll needs bridge credentials: no port and no
        // token leaves the worker nothing to call.
        assert_eq!(
            row(open, |studio| {
                studio.form.bridge_port.clear();
                studio.bridge.token.clear();
            }),
            started(1, true, false),
            "no bridge credentials starts only the host capture"
        );

        // Cadence (off Windows; the Windows capture round is sequence-gated
        // instead): the host capture waits for its tick multiple.
        #[cfg(not(windows))]
        {
            let directory = tempfile::tempdir().expect("temp dir");
            let mut studio = ready_studio(
                directory.path(),
                ClipboardPolicy {
                    direction: ClipboardDirection::HostToGuest,
                    ..open
                },
            );
            let mut tasks = Vec::new();
            studio.ticks = 5;
            tick_clipboard_contours(&mut studio, &mut tasks, 8);
            assert!(tasks.is_empty(), "off the cadence the host capture waits");
            assert!(!studio.bridge.clipboard_capture_pending);
            studio.ticks = 4;
            tick_clipboard_contours(&mut studio, &mut tasks, 8);
            assert_eq!(
                tasks.iter().map(|task| task.units()).sum::<usize>(),
                1,
                "on the cadence it starts exactly one capture"
            );
        }

        // Sequence gate (Windows): an unchanged clipboard sequence skips the
        // host capture round; a changed one starts it.
        #[cfg(windows)]
        {
            let directory = tempfile::tempdir().expect("temp dir");
            let mut studio = ready_studio(
                directory.path(),
                ClipboardPolicy {
                    direction: ClipboardDirection::HostToGuest,
                    ..open
                },
            );
            let sequence = reims_platform::clipboard_sequence();
            // The probe already saw this sequence (the state a second tick
            // inherits from the first).
            studio.bridge.clipboard_probe_sequence = sequence;
            let mut tasks = Vec::new();
            tick_clipboard_contours(&mut studio, &mut tasks, 8);
            if sequence == 0 {
                // No OS sequence to compare: 0 is never "unchanged", so the
                // round retries instead of going quiet.
                assert_eq!(
                    tasks.iter().map(|task| task.units()).sum::<usize>(),
                    1,
                    "a zero sequence is never unchanged: the round retries"
                );
                studio.bridge.clipboard_capture_pending = false;
            } else {
                assert!(
                    tasks.is_empty(),
                    "an unchanged sequence skips the host capture"
                );
            }
            // Any different probe value is a change: the round starts.
            tasks.clear();
            studio.bridge.clipboard_probe_sequence = sequence.wrapping_add(1);
            tick_clipboard_contours(&mut studio, &mut tasks, 8);
            assert_eq!(
                tasks.iter().map(|task| task.units()).sum::<usize>(),
                1,
                "a changed sequence starts exactly one capture"
            );
        }
    }

    /// A transient host clipboard read failure must not commit the probed
    /// OS sequence: the very next tick retries the read even though the
    /// Windows sequence is unchanged, so a busy clipboard does not lose the
    /// copy until the next clipboard change.
    #[test]
    fn a_transient_host_text_read_failure_retries_on_the_next_tick() {
        let directory = tempfile::tempdir().expect("temp dir");
        let policy = ClipboardPolicy {
            direction: ClipboardDirection::HostToGuest,
            ..ClipboardPolicy::default()
        };
        let mut studio = ready_studio(directory.path(), policy);
        let mut tasks = Vec::new();
        tick_clipboard_contours(&mut studio, &mut tasks, 8);
        assert_eq!(
            tasks.iter().map(|task| task.units()).sum::<usize>(),
            1,
            "the changed clipboard starts one host read"
        );
        assert!(studio.bridge.clipboard_capture_pending);
        let generation = studio.bridge.clipboard_capture_generation;
        let _ = crate::update(
            &mut studio,
            crate::Message::HostClipboardRead(crate::bridge::HostClipboardReadAnswer {
                generation,
                result: Err(String::from("ClipboardOccupied")),
            }),
        );
        assert!(!studio.bridge.clipboard_capture_pending);
        assert_eq!(
            studio.bridge.clipboard_probe_sequence, 0,
            "a busy read must not commit the probed sequence"
        );
        let mut tasks = Vec::new();
        tick_clipboard_contours(&mut studio, &mut tasks, 8);
        assert_eq!(
            tasks.iter().map(|task| task.units()).sum::<usize>(),
            1,
            "the next tick retries the read although the OS sequence is unchanged"
        );
        assert!(studio.bridge.clipboard_capture_pending);
    }

    /// A settled "no text content" read commits the probed sequence and
    /// closes the capture round without a retry.
    #[test]
    fn a_settled_no_text_read_commits_the_sequence() {
        let directory = tempfile::tempdir().expect("temp dir");
        let policy = ClipboardPolicy {
            direction: ClipboardDirection::HostToGuest,
            ..ClipboardPolicy::default()
        };
        let mut studio = ready_studio(directory.path(), policy);
        let mut tasks = Vec::new();
        tick_clipboard_contours(&mut studio, &mut tasks, 8);
        let observed = studio.bridge.clipboard_probe_sequence;
        let generation = studio.bridge.clipboard_capture_generation;
        let _ = crate::update(
            &mut studio,
            crate::Message::HostClipboardRead(crate::bridge::HostClipboardReadAnswer {
                generation,
                result: Ok(None),
            }),
        );
        assert!(!studio.bridge.clipboard_capture_pending);
        assert_eq!(studio.bridge.clipboard_pending_text, None);
        assert_eq!(
            studio.bridge.clipboard_probe_sequence, observed,
            "an absent text format commits (keeps) the probed sequence"
        );
    }

    /// The contour gates respect the probe, guest-write and backoff slots:
    /// a probe or guest write blocks the host capture, and a guest wait
    /// never blocks the host contour (and vice versa for the backoffs).
    #[test]
    fn clipboard_contours_respect_probe_write_and_backoff_slots() {
        let open = ClipboardPolicy::default();
        assert_eq!(
            row(open, |studio| studio.bridge.clipboard_probe_pending = true),
            started(1, false, true),
            "a probe holds the host capture contour but not the guest longpoll"
        );
        assert_eq!(
            row(open, |studio| studio.bridge.clipboard_guest_write_pending =
                true),
            started(0, false, false),
            "an in-flight guest write holds both contours"
        );
        assert_eq!(
            row(open, |studio| {
                studio.bridge.clipboard_host_retry_tick = 5;
            }),
            started(1, false, true),
            "a host post backoff parks only the host contour"
        );
        assert_eq!(
            row(open, |studio| {
                studio.bridge.clipboard_guest_retry_tick = 5;
            }),
            started(1, true, false),
            "a guest longpoll backoff parks only the guest contour"
        );
    }

    /// The staged-paste poll never starts while a frontmost send holds the
    /// chord: both pressers would otherwise go out back to back, because the
    /// poll answer flips `paste_sending` only after this tick.
    #[test]
    fn the_staged_paste_poll_waits_for_a_frontmost_press() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = ready_studio(directory.path(), ClipboardPolicy::default());
        studio.bridge.frontmost_paste = Some(crate::state::PendingFrontmostPaste {
            files: Vec::new(),
            expected_fingerprint: String::new(),
            started_at: std::time::Instant::now(),
            published_at: None,
            sending: true,
            method: reims_guest_bridge::ClipboardMethod::Copy,
        });
        let mut tasks = Vec::new();
        tick_bridge_polls(&mut studio, &mut tasks);
        assert!(
            !studio.bridge.paste_fetch_pending,
            "no staged-paste poll while the frontmost press is in flight"
        );
        studio
            .bridge
            .frontmost_paste
            .as_mut()
            .expect("pending")
            .sending = false;
        tick_bridge_polls(&mut studio, &mut tasks);
        assert!(
            studio.bridge.paste_fetch_pending,
            "the poll runs once the chord is free"
        );
    }
}
