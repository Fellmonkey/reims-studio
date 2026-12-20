//! Tick phases for the clipboard contours, bridge polls, frontmost paste
//! and opt-in automatic guest setup.

use iced::{Task, clipboard};

use super::super::bridge::{
    FrontmostPasteAction, bridge_credentials, frontmost_paste_action, kick_host_drop,
    paste_chord_keys, type_guest_setup_task,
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
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_capture_pending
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
            studio.bridge.clipboard_capture_pending = true;
            tasks.push(
                clipboard::read_text().map(|result| {
                    Message::HostClipboardRead(result.ok().map(|text| (*text).clone()))
                }),
            );
        }
    }
    // Guest-to-host contour: one longpoll in flight while the policy
    // lets some kind travel guest-to-host. The tick (re)starts it only
    // when none is in flight; a `304` answer restarts it immediately
    // from the GuestTypedClipboard handler instead.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_guest_pending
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

/// Bridge polls: network report, active window, staged paste and engine
/// host-drop events, each with one request in flight at a time.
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
    // a short cycle (every 2 ticks). One poll at a time.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.paste_fetch_pending
        && !studio.bridge.paste_sending
        && studio.ticks.is_multiple_of(2)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.paste_fetch_pending = true;
        tasks.push(guest_paste_pending_task(port, token, studio.locale.active));
    }
    // Engine host-drop reports: the bridge buffers each report until
    // this poll drains it (whole queue per GET). Same short cycle and
    // one-at-a-time rule as the staged-paste poll above; the handler
    // stages and sends them one at a time through the frontmost slot.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.host_drop_pending
        && studio.ticks.is_multiple_of(2)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.host_drop_pending = true;
        tasks.push(crate::bridge::host_drop_events_task(
            port,
            token,
            studio.locale.active,
        ));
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
                studio.bridge.paste_sending,
            )
        });
        match action {
            Some(FrontmostPasteAction::Press) => {
                let pre_click = studio
                    .bridge
                    .frontmost_paste
                    .as_ref()
                    .and_then(|pending| pending.pre_click);
                if let Some(pending) = studio.bridge.frontmost_paste.as_mut() {
                    pending.sending = true;
                }
                let keys = paste_chord_keys(studio);
                let socket = vm_qmp_socket(studio);
                tasks.push(crate::frontmost_paste_press_task(keys, socket, pre_click));
            }
            Some(FrontmostPasteAction::Timeout) => {
                studio.bridge.frontmost_paste = None;
                studio.status = crate::ui::theme::Notice::key(
                    crate::ui::theme::Tone::Error,
                    "act-frontmost-paste-timeout",
                );
                studio.push_log(studio.locale.tr("act-frontmost-paste-timeout"));
                // The send slot is free again: stage the next queued drop.
                tasks.push(kick_host_drop(studio));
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

/// Earliest the automatic setup starts after a VM start: QMP must be
/// answering before the worker can read the guest screen. The worker itself
/// then waits for the desktop, so this is not a "desktop is up" delay.
const AUTO_SETUP_FIRST_POLL_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether automatic typing may run for this VM config: the user opted in
/// and no provisioning image owns guest-tool delivery. A provisioned guest
/// has the agent installed as a LaunchAgent before its first boot, so
/// typing into the session could only race the login agent (and land in a
/// password field); the dashboard's manual button stays available.
fn auto_setup_eligible(config: Option<&reims_core::prelude::VmConfig>) -> bool {
    config.is_some_and(|config| config.auto_guest_setup && config.provision.is_none())
}

/// Opt-in automatic guest setup, once per boot.
pub(super) fn tick_auto_guest_setup(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // Opt-in automatic guest setup: once per boot, and only while the agent
    // has not answered on its own. Typing drives the guest's keyboard, so
    // this never runs unasked (`auto_guest_setup` in the VM config) and
    // never twice a boot. The worker reads the guest screen and waits for
    // the desktop itself: on a fresh install the Setup Assistant, login
    // window or an authorization sheet can own the keyboard for minutes,
    // and typing there lands in a password field. While the unattended
    // install worker drives the same guest over QMP, the automatic setup
    // stays out of its way entirely (both type; one owner at a time).
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.autoinstall.busy
        && !studio.bridge.agent_active
        && !studio.bridge.auto_setup_tried
        && auto_setup_eligible(studio.vm_config.as_ref())
        && studio
            .vm
            .started_at
            .is_some_and(|started| started.elapsed() >= AUTO_SETUP_FIRST_POLL_GRACE)
    {
        studio.bridge.auto_setup_tried = true;
        tasks.push(type_guest_setup_task(studio));
    }
}

#[cfg(test)]
mod tests {
    use super::auto_setup_eligible;
    use reims_core::prelude::{ProvisionAppearance, ProvisionState, StoredProvision, VmConfig};

    fn provisioned() -> StoredProvision {
        StoredProvision {
            full_name: String::from("Reims Test User"),
            account_name: String::from("reimstest"),
            appearance: ProvisionAppearance::Auto,
            sla_accepted: true,
            state: ProvisionState::Staged,
        }
    }

    #[test]
    fn automatic_typing_is_opt_in_and_yields_to_the_provision_image() {
        assert!(!auto_setup_eligible(None), "no config, no typing");
        let mut config = VmConfig::new("vm");
        assert!(
            !auto_setup_eligible(Some(&config)),
            "auto typing is off by default"
        );
        config.auto_guest_setup = true;
        assert!(auto_setup_eligible(Some(&config)), "the opt-in enables it");
        config.provision = Some(provisioned());
        assert!(
            !auto_setup_eligible(Some(&config)),
            "the provision image installs the agent before first boot"
        );
        // The section keeps owning delivery after the image is consumed:
        // its state does not flip the decision back into typing.
        config.provision = Some(StoredProvision {
            state: ProvisionState::Wiped,
            ..provisioned()
        });
        assert!(!auto_setup_eligible(Some(&config)));
    }
}
