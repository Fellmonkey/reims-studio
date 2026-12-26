//! Guest bridge: file copying into the shared folder and the in-process
//! clipboard bridge.
mod clipboard_sync;
mod dns;
mod drag_in;
mod drag_ingress;
mod drag_out;
mod drag_out_manifest;
mod drop_files;
mod file_delivery;
mod headless;
mod ime;
mod tasks;
mod typed_body;
mod typing;

pub(crate) use headless::{HeadlessBridge, start_headless};

pub(crate) use ime::{
    ImeNotice, disable_ime_hook, ime_bridge_effective, start_ime_hook, stop_ime_hook,
};

pub(crate) use clipboard_sync::{
    ClipboardWrite, FilesDelivery, GuestTypedClipboard, HostTypedCapture, claim_paste,
    confirm_paste_done, expected_files_fingerprint, image_fingerprint, method_for_capture,
    new_paste_claim_token, post_clipboard,
};
pub(crate) use dns::dns_test_task;
pub(crate) use drop_files::{collect_incoming_files, copy_dropped_file, new_incoming_files};
#[cfg(test)]
pub(crate) use file_delivery::FilesDeliveryTarget;
pub(crate) use tasks::{
    FrontmostWrittenPayload, GuestActivity, GuestAgentState, GuestDnsState, PasteSendResult,
    frontmost_clipboard_write_task, frontmost_paste_press_task, guest_active_window_task,
    guest_agent_state, guest_clipboard_stats_task, guest_dns_state, guest_network_task,
    guest_paste_pending_task, guest_paste_send_task, guest_typed_clipboard_task,
    host_typed_capture_task, parse_guest_activity, typed_clipboard_post_task,
};
pub(crate) use typing::{click_at, press_keys, type_text};

#[cfg(test)]
pub(crate) use clipboard_sync::{
    PlatformHostClipboard, guest_typed_clipboard, post_typed_clipboard, typed_fingerprint,
};
#[cfg(test)]
use drop_files::{
    DropBudget, DropRejection, MAX_DROP_ENTRIES, MAX_DROP_FILE_BYTES, MAX_DROP_TOTAL_BYTES,
};

use crate::{Message, Studio};
use iced::Task;
use std::path::Path;

/// File name of the persistent host-drag token inside a VM's launcher
/// folder (`vms/<name>/`), beside `bridge.token`.
pub(crate) const HOST_DRAG_TOKEN_FILE: &str = "host-drag.token";
/// Owner-only record of the last bridge token served for this VM, so a
/// later edit or regeneration of `bridge.token` is recognized as a rotation.
const LAST_BRIDGE_TOKEN_FILE: &str = "bridge.last-token";
/// Owner-only list of recently served tokens, accepted only for conf
/// reconciliation after a rotation (one token per line).
const PREVIOUS_BRIDGE_TOKENS_FILE: &str = "bridge.previous-tokens";
/// Cap on retained previous tokens.
const MAX_PREVIOUS_BRIDGE_TOKENS: usize = 8;

/// Path of a VM's host-drag token file: `host-drag.token` in the
/// launcher VM folder — the same folder that holds `bridge.token`,
/// NOT the `reims-ctl/vms/<name>` copy (see `bridge_credentials` in
/// `actions::update::bridge` for why the distinction matters).
pub(crate) fn host_drag_token_file(vm_dir: &std::path::Path) -> std::path::PathBuf {
    vm_dir.join(HOST_DRAG_TOKEN_FILE)
}

/// The file content as a token, when it is one: exactly 64 hex
/// characters after trimming (surrounding whitespace and hex case are
/// normalized away). Anything else — empty, truncated, garbage — is
/// not a token and the caller regenerates it.
fn valid_host_drag_token(text: &str) -> Option<String> {
    let token = text.trim();
    (token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| token.to_ascii_lowercase())
}

/// A fresh host-drag token: 32 random bytes as 64 lowercase hex
/// characters.
fn generate_host_drag_token() -> String {
    let bytes: [u8; 32] = rand::random();
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// The persistent host-drag token for the VM in `vm_dir`: load-or-create
/// from [`host_drag_token_file`], so the value survives a GUI restart
/// and an engine started by an earlier launcher process keeps matching
/// the bridge instead of being answered 401 forever. A missing, empty,
/// or garbage file is regenerated exactly once and rewritten
/// atomically (temp + rename via [`crate::fsutil::write_atomic_private`],
/// like the other launcher-owned state files); a valid file is only
/// ever read. Both halves of the host-drag handshake read this one
/// value — [`start_bridge`] installs it on the bridge config and the
/// `reims-ctl start` env in `actions::ctl` hands the same secret to
/// the engine — so the two sides agree without threading the secret
/// through job structs. It is a separate secret from the guest bridge
/// token: the guest agent must never learn it, and the engine (which
/// receives it via env) is the only other holder.
///
/// Persistence is best-effort: if the folder cannot be created or the
/// file cannot be written, the freshly minted token is still returned
/// (the bridge and the start env each call separately, so they agree
/// only when the file could be written — an unwritable VM folder has
/// bigger problems than host drag-in).
pub(crate) fn host_drag_token(vm_dir: &std::path::Path) -> String {
    let path = host_drag_token_file(vm_dir);
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Some(token) = valid_host_drag_token(&text)
    {
        return token;
    }
    let token = generate_host_drag_token();
    let _ = std::fs::create_dir_all(vm_dir);
    let _ = crate::fsutil::write_atomic_private(&path, token.as_bytes());
    // The file wins over the value just minted: a concurrent launcher
    // or CLI process may have published its own token between our read
    // and our write, and every caller must converge on what is on disk.
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Some(existing) = valid_host_drag_token(&text)
    {
        return existing;
    }
    token
}

/// A non-empty, single-line bridge token from a persisted file.
pub(crate) fn read_bridge_token_text(text: &str) -> Option<String> {
    let token = text.trim();
    (!token.is_empty() && !token.chars().any(char::is_control)).then(|| token.to_owned())
}

/// The VM's persistent bridge token plus the bounded list of recently valid
/// tokens. Reading and minting mirror the headless path, and every rotation
/// of `bridge.token` (host edit, regeneration, clone with a missing source
/// token) is recorded so the bridge can let installed agents reconcile their
/// confs to the current token without widening the bearer boundary.
///
/// All state files are owner-only (`write_atomic_private`) because they hold
/// bearer credentials.
pub(crate) fn served_bridge_token(vm_dir: &Path, fallback: &str) -> (String, Vec<String>) {
    let path = vm_dir.join("bridge.token");
    let token = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| read_bridge_token_text(&text))
        .unwrap_or_else(|| {
            let minted = crate::vm::new_bridge_token();
            let _ = std::fs::create_dir_all(vm_dir);
            let _ = crate::fsutil::write_atomic_private(&path, minted.as_bytes());
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| read_bridge_token_text(&text))
                .unwrap_or_else(|| {
                    read_bridge_token_text(fallback).unwrap_or_else(crate::vm::new_bridge_token)
                })
        });
    let last_path = vm_dir.join(LAST_BRIDGE_TOKEN_FILE);
    let previous_path = vm_dir.join(PREVIOUS_BRIDGE_TOKENS_FILE);
    let mut previous: Vec<String> = std::fs::read_to_string(&previous_path)
        .unwrap_or_default()
        .lines()
        .filter_map(read_bridge_token_text)
        .collect();
    if let Some(last) = std::fs::read_to_string(&last_path)
        .ok()
        .and_then(|text| read_bridge_token_text(&text))
        && last != token
        && !previous.contains(&last)
    {
        previous.push(last);
    }
    previous.retain(|entry| entry != &token);
    while previous.len() > MAX_PREVIOUS_BRIDGE_TOKENS {
        previous.remove(0);
    }
    let _ = std::fs::create_dir_all(vm_dir);
    let _ = crate::fsutil::write_atomic_private(&last_path, token.as_bytes());
    let _ = crate::fsutil::write_atomic_private(&previous_path, previous.join("\n").as_bytes());
    (token, previous)
}

/// Adds `token` to `vm_dir`'s persisted previous-token list (owner-only),
/// used when cloning a VM whose source had no `bridge.token`: the guest
/// image still knows the source's last served token.
pub(crate) fn remember_previous_bridge_token(vm_dir: &Path, token: &str) {
    let Some(token) = read_bridge_token_text(token) else {
        return;
    };
    let path = vm_dir.join(PREVIOUS_BRIDGE_TOKENS_FILE);
    let mut previous: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter_map(read_bridge_token_text)
        .collect();
    if !previous.contains(&token) {
        previous.push(token);
    }
    while previous.len() > MAX_PREVIOUS_BRIDGE_TOKENS {
        previous.remove(0);
    }
    let _ = std::fs::create_dir_all(vm_dir);
    let _ = crate::fsutil::write_atomic_private(&path, previous.join("\n").as_bytes());
}

/// The `/bootstrap` query secret for a bridge serving `token`: derived
/// from the bridge bearer token, so it needs no file or lifecycle of its
/// own. The guest receives it inside the typed install command; a
/// host-local peer that cannot read the owner-only token file cannot
/// derive it. The launcher always gates the route: the GUI with this
/// derived value, the headless bridge with an unprinted random one.
pub(crate) fn install_secret(token: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(format!("reims-studio/install:{token}").as_bytes());
    digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The `/bootstrap` secret the UI may render for the current VM: set when
/// its bridge starts (the token actually served) and cleared when it
/// stops. A pair stamped with another VM's name is ignored.
pub(crate) fn bridge_install_secret(studio: &Studio) -> Option<&str> {
    studio
        .bridge
        .install_secret
        .as_ref()
        .filter(|(name, _)| name == &studio.vm.name)
        .map(|(_, secret)| secret.as_str())
}

/// Starts the guest bridge inside the launcher process.
///
/// The bridge is a library in this workspace, not a separate binary that must
/// be packaged next to the launcher: the guest only needs an HTTP endpoint
/// on loopback, so a child process would add a packaging failure mode
/// without adding isolation.
pub(crate) fn start_bridge(studio: &mut Studio) -> Task<Message> {
    if studio.bridge.stop.is_some() {
        return Task::none();
    }
    // A VM adopted from a previous launcher session keeps the guest-bridge
    // port its QEMU's guestfwd reconnects to: while the runtime record's pid
    // is the live one, its port wins over the current settings. The form is
    // synced so the health probe and the rendered guest-agent plist agree
    // with the bound port; the port actually used is written back below.
    let port = match crate::vm::recorded_runtime_bridge_port(&studio.portable_root, &studio.vm.name)
    {
        Some(recorded) => {
            studio.form.bridge_port = recorded.to_string();
            recorded
        }
        None => match studio.form.bridge_port.trim().parse::<u16>() {
            Ok(port) => port,
            Err(_) => {
                studio.push_log(studio.locale.tr("act-bridge-port-invalid-log"));
                return Task::none();
            }
        },
    };
    crate::vm::record_runtime_bridge_port(&studio.portable_root, &studio.vm.name, port);
    // Identity of this session, stamped before any state it owns is
    // written (after the only early return, so a start that never begins
    // cannot invalidate an older session's pending exit): the exit message
    // below carries it, so a delayed exit from an older session cannot
    // clear this one's stop token, health or install pair.
    let session = studio.bridge.begin_session(&studio.vm.name);
    // Staging dirs from a previous bridge session (`clipboard-guest/<id>/`
    // payloads that were staged but never pruned by a follow-up payload):
    // keep only the freshest delivery so they cannot accumulate across
    // restarts.
    clipboard_sync::cleanup_clipboard_guest_at_start(&studio.portable_root.join("clipboard-guest"));
    drag_ingress::start(studio.portable_root.clone());
    let drag_in_relay = reims_guest_bridge::DragInRelay::new();
    if let Err(error) = drag_in::start(&studio.portable_root, &studio.vm.name, &drag_in_relay) {
        studio.push_log(error);
    }
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm.name);
    let (token, previous_tokens) = served_bridge_token(&vm_dir, &studio.bridge.token);
    // Every port an installed agent or root daemon may still dial, read
    // before the payload below is rewritten: consecutive settings changes
    // must not strand the root daemon on the first port.
    let extra_ports = crate::settings::guest_agent_ports_in(&studio.portable_root);
    let guest_tools = studio.form.guest_tools;
    let mut config = reims_guest_bridge::BridgeConfig::new(
        port,
        token.trim(),
        studio.portable_root.join("share"),
    )
    .with_tools_dir(crate::vm::guest_tools_dir(&studio.portable_root))
    .with_guest_tools(guest_tools)
    .with_previous_tokens(previous_tokens)
    .with_extra_ports(extra_ports)
    .with_clipboard_policy(crate::current_clipboard_policy(studio))
    .with_dns_policy(current_dns_config(studio))
    .with_dns_resolver(std::sync::Arc::new(dns::HostDnsResolver::new()))
    // The live host-drag route always carries this VM's persistent token
    // (the same file the start env in `actions::ctl` hands the engine, so
    // a GUI restart does not strand a running engine on a stale secret);
    // whether the engine is told the URL at all is the start-time env gate
    // in `actions::ctl` (capability + `drop_to_guest`), so an untold engine
    // simply never posts.
    .with_drag_token(Some(host_drag_token(&vm_dir)))
    .with_drag_in(Some(drag_in_relay))
    .with_install_secret(Some(install_secret(token.trim())));
    // The UI renders the bootstrap command from this pair: it is stamped
    // with the VM it belongs to, so a command is never shown for another VM
    // (the token field itself is shared boot state and must not be
    // overwritten here - VM creation reads it).
    studio.bridge.install_secret = Some((studio.vm.name.clone(), install_secret(token.trim())));
    // The command the dashboard renders uses the port and secret of the
    // bridge actually running, even when a settings change is pending.
    studio.bridge.served_port = Some(port);
    studio.bridge.served_bootstrap_host =
        Some(crate::constants::bridge_host(studio.form.network_mode));
    studio.bridge.served_token = Some(token.clone());
    // Keep the shared handles: the policy saver and guest-tools switch
    // retune the running bridge through them, and a restart installs fresh
    // handles here (the old ones simply stop mattering with the old bridge).
    studio.bridge.guest_tools_handle = Some(config.guest_tools_handle());
    studio.bridge.clipboard_policy_handle = Some(config.clipboard_policy_handle());
    studio.bridge.dns_policy_handle = Some(config.dns_policy_handle());
    // Additional named folders from vm.toml (`shared_folders`) mount beside
    // the default share under /davf/<id>/. A folder whose configured path
    // would escape the portable root was already refused by validation;
    // resolve defensively anyway and skip anything suspicious.
    let shared_folders = studio
        .vm_config
        .as_ref()
        .map(|config| config.shared_folders.clone())
        .unwrap_or_default();
    let tools_dir = crate::vm::guest_tools_dir(&studio.portable_root);
    for folder in &shared_folders {
        let dir = studio.portable_root.join(&folder.path);
        if !dir.starts_with(&studio.portable_root) {
            continue;
        }
        // A mount overlapping the tools root would expose the payload the
        // guest is told to run (and, when writable, let it replace it):
        // skip it with a visible line instead of silently not mounting.
        if dir.starts_with(&tools_dir) || tools_dir.starts_with(&dir) {
            studio.push_log(studio.locale.tr_args(
                "act-bridge-folder-tools-overlap-log",
                &crate::i18n::make_args([("id", crate::i18n::owned_arg(folder.id.clone()))]),
            ));
            continue;
        }
        config = config.with_folder(reims_guest_bridge::SharedFolderMount {
            id: folder.id.clone(),
            dir,
            writable: folder.writable,
        });
    }
    // Tell the guest agent which extra mounts to create: one folder id per
    // line in <share>/.reims-folders, which it reads on its mount retries.
    let share_dir = studio.portable_root.join("share");
    let manifest_path = share_dir.join(".reims-folders");
    let folder_ids: Vec<String> = studio.vm_config.as_ref().map_or_else(Vec::new, |config| {
        config
            .shared_folders
            .iter()
            .map(|folder| folder.id.clone())
            .collect()
    });
    // One error collection, one log line: whichever step fails (create,
    // tmp write, rename, remove) is reported once, not per step.
    let folders_result: Result<(), std::io::Error> = if folder_ids.is_empty() {
        match std::fs::remove_file(&manifest_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        let tmp_path = share_dir.join(".reims-folders.tmp");
        let write_tmp = std::fs::create_dir_all(&share_dir)
            .and_then(|()| std::fs::write(&tmp_path, folder_ids.join("\n")));
        match write_tmp.and_then(|()| std::fs::rename(&tmp_path, &manifest_path)) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&tmp_path);
                Err(error)
            }
        }
    };
    if let Err(error) = folders_result {
        studio.push_log(
            studio
                .locale
                .tr_error("act-bridge-folders-log", error.to_string()),
        );
    }
    // Refresh the staged guest-tools payload on every bridge start, so a VM
    // created by an older launcher picks up the current agent the next time
    // its bootstrap runs — not only at creation time. With guest tools off
    // the bridge refuses to serve it, but the payload (and its recorded
    // previous port) is still staged so turning the switch back on, or just
    // changing the bridge port, never strands the installed agent.
    if let Err(error) = crate::vm::prepare_guest_agent(
        &studio.portable_root,
        token.trim(),
        &port.to_string(),
        crate::current_clipboard_policy(studio)
            .limits
            .max_text_bytes,
        studio.form.network_mode,
        guest_tools,
    ) {
        studio.push_log(
            studio
                .locale
                .tr_error("act-bridge-agent-prepare-failed-log", error.to_string()),
        );
    }
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    studio.bridge.stop = Some(stop);
    studio.bridge.healthy = true;
    studio.bridge.health_failures = 0;
    studio
        .bridge
        .ime_healthy_flag
        .store(true, std::sync::atomic::Ordering::Relaxed);
    studio.push_log(studio.locale.tr("act-bridge-started-log"));
    // The Windows IME hook rides the bridge session: installed here
    // when the setting is on, suspended again by `stop_bridge`.
    // Failures are one log line (never the typed text) and leave the
    // bridge itself untouched.
    match start_ime_hook(studio) {
        Ok(true) => studio.push_log(studio.locale.tr("act-ime-hook-started-log")),
        Ok(false) => {}
        Err(error) => studio.push_log(studio.locale.tr_error("act-ime-hook-failed-log", error)),
    }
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
        move |result| {
            Message::BridgeExited(crate::state::BridgeExit {
                session: session.clone(),
                result,
            })
        },
    )
}

/// Clears the per-session clipboard/paste echo-guard state. Called when
/// the bridge stops or exits so a restarted bridge never replays stale
/// guards (sequences, applied ids, pending pastes) into the new session.
pub(crate) fn reset_bridge_session(studio: &mut Studio) {
    studio.bridge.served_port = None;
    studio.bridge.served_bootstrap_host = None;
    studio.bridge.served_token = None;
    studio.bridge.guest_tools_handle = None;
    studio.bridge.clipboard_capture_pending = false;
    studio.bridge.clipboard_guest_pending = false;
    studio.bridge.clipboard_guest_since = 0;
    studio.bridge.clipboard_probe_sequence = 0;
    studio.bridge.clipboard_stats = None;
    studio.bridge.clipboard_stats_pending = false;
    studio.bridge.network_pending = false;
    studio.bridge.active_window_pending = false;
    studio.bridge.clipboard_sequence = 0;
    studio.bridge.clipboard_applied_id = 0;
    studio.bridge.clipboard_text_retry = None;
    studio.bridge.clipboard_posted_fingerprint.clear();
    studio.bridge.clipboard_pending_text = None;
    studio.bridge.paste_fetch_pending = false;
    studio.bridge.paste_sending = false;
    studio.bridge.paste_handled_seq = 0;
    studio.bridge.paste_claim = None;
    studio.bridge.frontmost_paste = None;
    studio.bridge.frontmost_write_pending = false;
    studio.bridge.frontmost_write_method = reims_guest_bridge::ClipboardMethod::Copy;
    // The IME hook must not intercept into a dead session either:
    // its agent gate closes with the reset (the tick re-syncs it
    // from `agent_active` while a session is live).
    if let Some(hook) = &studio.bridge.ime_hook {
        hook.set_agent_active(false);
    }
    studio
        .bridge
        .ime_healthy_flag
        .store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Credentials and port of the bridge actually serving the current VM,
/// whether it is running (bound port wins over a pending settings change) or
/// starting next. Reads `vms/<name>/bridge.token` like `start_bridge` does.
pub(crate) fn live_bridge_credentials(studio: &Studio) -> Option<(u16, String)> {
    let port = studio
        .bridge
        .served_port
        .or_else(|| studio.form.bridge_port.trim().parse::<u16>().ok())?;
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm.name);
    let token = studio
        .bridge
        .served_token
        .clone()
        .unwrap_or_else(|| {
            std::fs::read_to_string(vm_dir.join("bridge.token"))
                .unwrap_or_else(|_| studio.bridge.token.clone())
        })
        .trim()
        .to_owned();
    Some((port, token))
}

/// The clipboard policy in effect right now: the saved VM's effective
/// policy when a config is loaded, else the wizard form's policy. Every
/// capture/apply gate and the bridge handle install read through this
/// one helper so the layers cannot disagree.
pub(crate) fn current_clipboard_policy(studio: &Studio) -> reims_core::prelude::ClipboardPolicy {
    studio.vm_config.as_ref().map_or(
        studio.form.clipboard,
        reims_core::contracts::effective_clipboard_policy,
    )
}

/// The host-DNS config in effect right now: the saved VM's effective
/// config when one is loaded, else off (there is no wizard-form DNS
/// choice yet — the editor is a later increment).
pub(crate) fn current_dns_config(studio: &Studio) -> reims_core::contracts::DnsConfig {
    studio.vm_config.as_ref().map_or_else(
        reims_core::contracts::DnsConfig::off,
        reims_core::contracts::effective_dns_config,
    )
}

pub(crate) fn stop_bridge(studio: &mut Studio) {
    // Cleared even when no stop token is left: a stale pair must never
    // render an install command for a bridge that is gone.
    studio.bridge.install_secret = None;
    if let Some(stop) = studio.bridge.stop.take() {
        // The receiver may already be gone when the server failed to bind.
        // Its exit is reported through BridgeExited either way.
        let _ = stop.send(());
        studio.bridge.healthy = false;
        studio.bridge.network_report = None;
        studio.bridge.guest_activity = None;
        studio.bridge.agent_active = false;
        reset_bridge_session(studio);
    }
    // Outside the stop-token block on purpose: a hook installed
    // against a bridge that already exited must still go quiet.
    disable_ime_hook(studio);
}

#[cfg(test)]
mod drag_token_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tools_tests;

/// The reset's own guard table, inline here (not in the `tests` sibling)
/// because that file sits at its architecture review cap: every echo guard
/// must go back to its cold default or a restarted bridge replays stale
/// sequences, ids and fingerprints into the new session.
#[cfg(test)]
mod reset_tests {
    use super::reset_bridge_session;
    use reims_guest_bridge::ClipboardMethod;

    #[test]
    fn reset_bridge_session_clears_every_echo_guard() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        // One non-default value per guard family the reset owns.
        studio.bridge.clipboard_capture_pending = true;
        studio.bridge.clipboard_guest_pending = true;
        studio.bridge.clipboard_guest_since = 7;
        studio.bridge.clipboard_probe_sequence = 11;
        studio.bridge.clipboard_stats = Some(reims_guest_bridge::ClipboardStats {
            g2h_text: 3,
            ..reims_guest_bridge::ClipboardStats::default()
        });
        studio.bridge.clipboard_stats_pending = true;
        studio.bridge.network_pending = true;
        studio.bridge.active_window_pending = true;
        studio.bridge.clipboard_sequence = 13;
        studio.bridge.clipboard_applied_id = 17;
        studio.bridge.clipboard_text_retry = Some((17, 2));
        studio.bridge.clipboard_posted_fingerprint = String::from("notes.txt:5");
        studio.bridge.clipboard_pending_text = Some(String::from("deferred"));
        studio.bridge.paste_fetch_pending = true;
        studio.bridge.paste_sending = true;
        studio.bridge.paste_handled_seq = 19;
        studio.bridge.paste_claim = Some((19, String::from("claim"), true));
        studio.bridge.frontmost_paste = Some(crate::state::PendingFrontmostPaste {
            files: vec![std::path::PathBuf::from("share/incoming/report.txt")],
            expected_fingerprint: String::from("report.txt:5"),
            started_at: std::time::Instant::now(),
            published_at: None,
            sending: false,
            method: ClipboardMethod::Copy,
        });
        studio.bridge.frontmost_write_pending = true;
        studio.bridge.frontmost_write_method = ClipboardMethod::Drag;
        studio
            .bridge
            .ime_healthy_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
        // An installed IME hook carries its own agent gate: the reset must
        // close it with the session (the probe is shared with the handle).
        let (hook_tx, _hook_rx) = std::sync::mpsc::channel();
        let hook = reims_platform::ImeHookHandle::start(hook_tx).expect("IME hook starts");
        hook.set_agent_active(true);
        let ime_probe = hook.probe();
        studio.bridge.ime_hook = Some(hook);

        reset_bridge_session(&mut studio);

        assert!(!studio.bridge.clipboard_capture_pending);
        assert!(!studio.bridge.clipboard_guest_pending);
        assert_eq!(studio.bridge.clipboard_guest_since, 0);
        assert_eq!(studio.bridge.clipboard_probe_sequence, 0);
        assert_eq!(studio.bridge.clipboard_stats, None);
        assert!(!studio.bridge.clipboard_stats_pending);
        assert!(!studio.bridge.network_pending);
        assert!(!studio.bridge.active_window_pending);
        assert_eq!(studio.bridge.clipboard_sequence, 0);
        assert_eq!(
            studio.bridge.clipboard_applied_id, 0,
            "the applied id is the echo cursor: a stale one skips the guest's first payload"
        );
        assert_eq!(
            studio.bridge.clipboard_text_retry, None,
            "a retry budget from the old session must not consume the new session's payloads"
        );
        assert!(studio.bridge.clipboard_posted_fingerprint.is_empty());
        assert_eq!(studio.bridge.clipboard_pending_text, None);
        assert!(!studio.bridge.paste_fetch_pending);
        assert!(!studio.bridge.paste_sending);
        assert_eq!(studio.bridge.paste_handled_seq, 0);
        assert_eq!(studio.bridge.paste_claim, None);
        assert!(studio.bridge.frontmost_paste.is_none());
        assert!(!studio.bridge.frontmost_write_pending);
        assert_eq!(studio.bridge.frontmost_write_method, ClipboardMethod::Copy);
        assert!(
            !studio
                .bridge
                .ime_healthy_flag
                .load(std::sync::atomic::Ordering::Relaxed)
        );
        assert!(
            !ime_probe.snapshot().agent_active,
            "the reset closes the IME hook's agent gate"
        );
    }
}
