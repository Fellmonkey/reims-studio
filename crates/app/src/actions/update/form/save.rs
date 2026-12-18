//! Shared savers behind the form handlers: one status/log tail for every
//! `vm.toml` write, plus the helpers several groups share.

use crate::ui::theme::Notice;
use crate::{
    Studio, set_vm_clipboard_policy, set_vm_display_settings, set_vm_dns_config, set_vm_keymap,
    set_vm_network,
};
use reims_core::prelude::KeymapConfig;

use super::announce_applies_next_start;

/// When a saved VM setting takes effect on an already-running VM,
/// judged from the savers in `vm.rs` and the stale-registration check
/// (`ctl_registration_stale` in `actions/ctl/registration.rs`), which
/// is what re-registers a changed fact at the next start:
///
/// - `NextStart` — the fact is baked into the `reims-ctl` registration
///   or read only at start: RAM/vCPUs (`ctl_sizing_stale`), disk
///   controller (`ctl_disk_controller_stale`), graphics
///   (`ctl_graphics_stale`), resolution and the aspect-lock shape it
///   is spelled from (`ctl_resolution_stale` over
///   `resolution_setting`), display count (`ctl_displays_stale`),
///   auto-resolution (re-resolved per start in `resolved_for_start`,
///   `hidpi` included), host-drop (the engine's report env is set at
///   start), audio (`ctl_audio_stale`), forwards
///   (`ctl_forwards_match`), automatic guest setup (the tick reads it
///   once per boot, so a change after that one shot — agent answered
///   or already tried — waits for the next boot), verbose boot, the
///   MAC address, USB passthrough and additional shared folders
///   (registration/start facts), and the installer
///   attachment/`scan_policy` from `set_vm_settings` (stale on an
///   installer mismatch). A successful save of one of these while the
///   VM runs pops the `act-applies-next-start` toast.
/// - `Immediate` — applied to the running VM at once: the clipboard
///   policy including its size limits (the bridge's shared handle is
///   retuned in `set_vm_clipboard_policy` and re-read per request),
///   the keymap and its bindings (read from `vm.toml` per CLI `key`
///   invocation), borderless (the tick applies it to the guest
///   window) and the IME bridge (its hook installs/unloads in the
///   handler). The fullscreen-hotkey preferences are launcher-wide UI
///   prefs, never a VM fact. No toast.
///
/// The remaining saved facts are also `NextStart`: verbose boot and
/// the MAC address are registration/start facts, USB passthrough is
/// attached at registration, additional shared folders are mounted
/// when the bridge is rebuilt at start, and `target_display` only
/// picks the monitor `resolved_for_start` reads at start (it rides
/// the display-settings bundle). `hidpi` still has no form saver: it
/// is derived from that target monitor at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SaveTiming {
    Immediate,
    NextStart,
}

/// Applies a keymap choice to the form and, when a VM contract already
/// exists (the Settings page), writes it into `vm.toml` at once — the
/// CLI `key` command reads the saved keymap per invocation. In the
/// wizard there is no contract yet, so the form value alone rides the
/// creation job, exactly like `auto_guest_setup`. `announce` is false
/// for per-keystroke binding edits, where a success line per character
/// would bury the log; write failures always surface.
pub(super) fn apply_keymap(studio: &mut Studio, keymap: KeymapConfig, announce: bool) {
    studio.form.keymap = keymap.clone();
    if studio.vm_config.is_none() {
        return;
    }
    match set_vm_keymap(studio, keymap) {
        Ok(()) if announce => {
            studio.status = Notice::success(studio.locale.tr("act-keymap-saved"));
            studio.push_log(studio.locale.tr("act-keymap-saved-log"));
        }
        Ok(()) => {}
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-keymap-not-saved", error.to_string()),
            );
            studio.push_log(studio.locale.tr("act-keymap-save-failed-log"));
        }
    }
}

/// Applies a clipboard policy choice to the form and, when a VM contract
/// already exists (the Settings page), writes it into `vm.toml` at once
/// and retunes the running bridge's policy handle. In the wizard there
/// is no contract yet, so the form value alone rides the creation job.
pub(super) fn apply_clipboard_policy(
    studio: &mut Studio,
    policy: reims_core::prelude::ClipboardPolicy,
) {
    studio.form.clipboard = policy;
    if studio.vm_config.is_none() {
        return;
    }
    let result = set_vm_clipboard_policy(studio, policy);
    announce_vm_save(
        studio,
        result,
        "act-clipboard-policy-saved",
        "act-clipboard-policy-saved-log",
        "act-clipboard-policy-not-saved",
        SaveTiming::Immediate,
    );
}

/// Applies the form's network mode/uplink choice to the saved VM
/// config, as [`apply_clipboard_policy`] applies a policy choice:
/// in the wizard there is no contract yet, so the form values alone
/// ride the creation job; on the dashboard the choice writes at
/// once through [`set_vm_network`] and applies at the next start
/// (the stale-registration check re-registers the new mode).
/// Bridge without any picked uplink (form or saved snapshot) makes
/// no write attempt: the picker is the next step, and the status
/// line says so instead of flashing a save refusal.
pub(super) fn apply_vm_network(studio: &mut Studio) {
    if studio.vm_config.is_none() {
        return;
    }
    let mode = studio.form.network_mode;
    let guid = studio.form.network_uplink_guid.clone();
    let name = studio.form.network_uplink_name.clone();
    if studio.form.network_config().needs_uplink() {
        let text = studio.locale.tr("net-uplink-required");
        studio.status = Notice::warning(text.clone());
        studio.push_log(text);
        return;
    }
    let root = studio.portable_root.clone();
    let vm_name = studio.vm.name.clone();
    let result = set_vm_network(&root, &vm_name, |network| {
        network.mode = mode;
        network.uplink_guid = guid.clone();
        network.uplink_name = name.clone();
    });
    match result {
        Ok(config) => {
            studio.vm_config = Some(config);
            announce_vm_save(
                studio,
                Ok(()),
                "act-vm-network-saved",
                "act-vm-network-saved-log",
                "act-vm-network-not-saved",
                SaveTiming::NextStart,
            );
        }
        Err(error) => {
            announce_vm_save(
                studio,
                Err(crate::AppError::Invalid(error)),
                "act-vm-network-saved",
                "act-vm-network-saved-log",
                "act-vm-network-not-saved",
                SaveTiming::NextStart,
            );
        }
    }
}

/// Applies a host-DNS choice to the saved VM config and retunes the
/// running bridge's DNS-policy handle (the saver does both). The
/// dashboard editor exists only for a loaded VM, so with no contract
/// there is nothing to write — the draft endpoint alone is kept.
pub(super) fn apply_dns_config(studio: &mut Studio, config: reims_core::contracts::DnsConfig) {
    if studio.vm_config.is_none() {
        return;
    }
    let result = set_vm_dns_config(studio, config);
    announce_vm_save(
        studio,
        result,
        "dash-dns-saved",
        "dash-dns-saved-log",
        "dash-dns-not-saved",
        SaveTiming::Immediate,
    );
}

/// The endpoint the editor saves for `mode`: the trimmed draft when it
/// names one (a preset button or typed text), else the saved config's
/// endpoint — an emptied field means "the default", never a blank URL
/// stored into `vm.toml`.
pub(super) fn dns_endpoint_for_save(
    studio: &Studio,
    current: &reims_core::contracts::DnsConfig,
) -> String {
    let draft = studio.bridge.dns_endpoint_draft.trim();
    if draft.is_empty() {
        current.endpoint.clone()
    } else {
        draft.to_owned()
    }
}

/// Persists the display toggles into an existing VM contract, as
/// [`apply_keymap`] persists the keymap. In the wizard there is no contract
/// yet, so the form values alone ride the creation job. The saver writes
/// one bundle, but its fields split by [`SaveTiming`]: the caller names
/// the edited field's class (aspect lock, display count and
/// auto-resolution defer to the next start; borderless and the IME
/// bridge apply live), and only a next-start save pops the toast.
pub(super) fn apply_display_settings(studio: &mut Studio, timing: SaveTiming) {
    if studio.vm_config.is_none() {
        return;
    }
    match set_vm_display_settings(studio) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-display-saved"));
            studio.push_log(studio.locale.tr("act-display-saved-log"));
            if timing == SaveTiming::NextStart {
                announce_applies_next_start(studio);
            }
        }
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-display-not-saved", error.to_string()),
            );
            studio.push_log(studio.locale.tr("act-display-save-failed-log"));
        }
    }
}

/// Persists the fullscreen-hotkey preference through the single prefs
/// builder every toggle uses. `announce` is false for per-keystroke
/// chord edits (a success line per character would bury the log);
/// write failures always surface in the status line.
pub(super) fn save_hotkey_prefs(studio: &mut Studio, announce: bool) {
    let prefs = super::super::current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) if announce => {
            studio.status = Notice::success(studio.locale.tr("act-settings-saved-status"));
            studio.push_log(studio.locale.tr("act-settings-saved-log"));
        }
        Ok(()) => {}
        Err(error) => {
            let text = studio
                .locale
                .tr_error("appearance-not-saved", error.to_string());
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
}

/// Parses a `WIDTHxHEIGHT` picker value into a stored resolution, with
/// the wizard's own refusal sentences.
pub(super) fn parse_resolution(
    studio: &Studio,
    value: &str,
) -> crate::AppResult<reims_core::contracts::Resolution> {
    let tr = &studio.locale.translator;
    let (width, height) = value
        .trim()
        .split_once('x')
        .ok_or_else(|| crate::AppError::Invalid(tr.format("vm-resolution-format")))?;
    Ok(reims_core::contracts::Resolution {
        width: width
            .trim()
            .parse()
            .map_err(|_| crate::AppError::Invalid(tr.format("vm-invalid-width")))?,
        height: height
            .trim()
            .parse()
            .map_err(|_| crate::AppError::Invalid(tr.format("vm-invalid-height")))?,
    })
}

/// Announces one `vm.toml` saver outcome in the status line and log, the
/// shared tail of the one-line Settings savers: success names what was
/// saved, failure names the refusal (the saver wrote nothing). A
/// successful `NextStart` save on a running VM also pops the
/// next-start toast; a failed save never does.
pub(super) fn announce_vm_save(
    studio: &mut Studio,
    result: crate::AppResult<()>,
    saved_key: &str,
    saved_log_key: &str,
    not_saved_key: &str,
    timing: SaveTiming,
) {
    match result {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr(saved_key));
            studio.push_log(studio.locale.tr(saved_log_key));
            if timing == SaveTiming::NextStart {
                announce_applies_next_start(studio);
            }
        }
        Err(error) => {
            let text = studio.locale.tr_error(not_saved_key, error.to_string());
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
}
