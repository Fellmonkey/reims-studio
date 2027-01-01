//! Guest bridge: file copying into the shared folder and the in-process
//! clipboard bridge.
pub(crate) mod apps;
mod clipboard_sync;
mod config;
mod dns;
pub(crate) mod drag_in;
pub(crate) mod drag_in_glue;
mod drag_ingress;
mod drag_out;
mod drag_out_manifest;
mod drop_files;
mod file_delivery;
mod headless;
mod ime;
pub(crate) mod menubar;
pub(crate) mod migrate;
pub(crate) mod service;
pub(crate) mod sessions;
mod tasks;
mod typed_body;
mod typing;
pub(crate) mod windows;
pub(crate) use headless::{HeadlessBridge, start_headless};
pub(crate) use sessions::stop_all as stop_all_bridges;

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

/// Why a host clipboard POST failed: the bridge's HTTP status when the
/// loopback answered (so the update handler can tell a causal 409 from a
/// transport failure without parsing text) plus the localized message the
/// log renders. Never carries clipboard content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClipboardPostError {
    /// Bridge HTTP status when the loopback bridge answered, `None` for a
    /// transport/task failure before a response arrived.
    pub(crate) status: Option<u16>,
    /// Localized, content-free failure text.
    pub(crate) message: String,
}

impl ClipboardPostError {
    /// Whether the bridge refused the post as a stale cross-origin write
    /// (the current slot payload is newer than the host's seen-id).
    pub(crate) fn is_stale_conflict(&self) -> bool {
        self.status == Some(409)
    }
}

impl std::fmt::Display for ClipboardPostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Classifies one failed loopback post: a status reply keeps its code so
/// the handler can back off a causal 409 differently from a transport
/// failure, and the localized error text never carries clipboard content.
pub(crate) fn clipboard_post_failure(
    error: &ureq::Error,
    locale: crate::i18n::Locale,
) -> ClipboardPostError {
    let status = match error {
        ureq::Error::StatusCode(code) => Some(*code),
        _ => None,
    };
    // Only a failed post needs the bundle.
    let message = crate::i18n::Translator::new(locale).format_args(
        "clip-write-failed",
        Some(&crate::i18n::make_args([(
            "error",
            crate::i18n::owned_arg(error.to_string()),
        )])),
    );
    ClipboardPostError { status, message }
}

/// Host clipboard text-read answer for the host-to-guest capture round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostClipboardReadAnswer {
    /// Capture-round generation the read belongs to.
    pub(crate) generation: u64,
    /// `Ok(Some(text))` text, `Ok(None)` settled no-text (commit the
    /// sequence), `Err` busy/unreadable (retry without committing).
    pub(crate) result: Result<Option<String>, String>,
}

/// Host text post answer for the host-to-guest capture round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostTextPosted {
    /// Capture-round generation the post belongs to.
    pub(crate) generation: u64,
    /// Accepted text or the structured post failure.
    pub(crate) result: Result<String, ClipboardPostError>,
}

/// Typed host capture answer for the host-to-guest capture round.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostTypedCaptureAnswer {
    /// Capture-round generation the capture belongs to.
    pub(crate) generation: u64,
    /// What the typed capture found.
    pub(crate) capture: clipboard_sync::HostTypedCapture,
}

/// Typed host post answer for the host-to-guest capture round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostTypedPosted {
    /// Capture-round generation the post belongs to.
    pub(crate) generation: u64,
    /// Posted `(fingerprint, sequence)` or the structured post failure.
    pub(crate) result: Result<(String, u32), ClipboardPostError>,
}

/// Guest-write sequence probe answer: stamps the typed-capture sequence
/// without touching the capture slot or pending text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HostSequenceProbe {
    /// Probe generation the answer belongs to.
    pub(crate) generation: u64,
    /// Clipboard sequence observed after our own guest-to-host write.
    pub(crate) sequence: u32,
}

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

/// Starts the guest bridge for the active VM inside the launcher process.
///
/// Every running VM owns its own bridge session (see [`sessions`]), with a
/// per-VM port, token and tools payload; the active VM's fields on
/// [`Studio::bridge`] mirror its session for the dashboard and clipboard loop.
pub(crate) fn start_bridge(studio: &mut Studio) -> Task<Message> {
    let name = studio.vm.name.clone();
    sessions::start_for_vm(studio, &name, true)
}

/// Clears every clipboard-sync guard and pending slot without touching
/// the generation counters: generation counters stay monotonic so a late
/// answer minted for an older session/VM can never match a new one.
/// Called from the session reset and when the active bridge mirror moves
/// to another VM/session.
pub(crate) fn reset_clipboard_sync_state(studio: &mut Studio) {
    studio.bridge.clipboard_local.clear();
    studio.bridge.clipboard_remote.clear();
    studio.bridge.clipboard_capture_pending = false;
    studio.bridge.clipboard_probe_pending = false;
    studio.bridge.clipboard_guest_write_pending = false;
    studio.bridge.clipboard_guest_pending = false;
    studio.bridge.clipboard_guest_since = 0;
    studio.bridge.clipboard_probe_sequence = 0;
    studio.bridge.clipboard_stats = None;
    studio.bridge.clipboard_stats_pending = false;
    studio.bridge.clipboard_sequence = 0;
    studio.bridge.clipboard_applied_id = 0;
    studio.bridge.clipboard_text_retry = None;
    studio.bridge.clipboard_guest_typed_retry = None;
    studio.bridge.clipboard_guest_failures = 0;
    studio.bridge.clipboard_guest_retry_tick = 0;
    studio.bridge.clipboard_host_failures = 0;
    studio.bridge.clipboard_host_retry_tick = 0;
    studio.bridge.clipboard_capture_failures = 0;
    studio.bridge.clipboard_expected_host_text = None;
    studio.bridge.clipboard_forbidden_skip = None;
    studio.bridge.clipboard_host_policy_seen = reims_core::prelude::ClipboardPolicy::default();
    studio.bridge.clipboard_posted_fingerprint.clear();
    studio.bridge.clipboard_pending_text = None;
}

/// Clears the per-session clipboard/paste echo-guard state. Called when
/// the bridge stops or exits so a restarted bridge never replays stale
/// guards (sequences, applied ids, pending pastes) into the new session.
pub(crate) fn reset_bridge_session(studio: &mut Studio) {
    studio.bridge.served_port = None;
    studio.bridge.served_bootstrap_host = None;
    studio.bridge.served_token = None;
    studio.bridge.guest_tools_handle = None;
    reset_clipboard_sync_state(studio);
    studio.bridge.network_pending = false;
    studio.bridge.active_window_pending = false;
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
    let name = studio.vm.name.clone();
    sessions::stop_for_vm(studio, &name);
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
        studio.bridge.clipboard_local = String::from("local-text");
        studio.bridge.clipboard_remote = String::from("remote-text");
        studio.bridge.clipboard_probe_pending = true;
        studio.bridge.clipboard_guest_write_pending = true;
        studio.bridge.clipboard_expected_host_text = Some(String::from("pending-post"));
        studio.bridge.clipboard_guest_typed_retry = Some((17, 2));
        studio.bridge.clipboard_guest_failures = 3;
        studio.bridge.clipboard_guest_retry_tick = 99;
        studio.bridge.clipboard_host_failures = 4;
        studio.bridge.clipboard_host_retry_tick = 88;
        studio.bridge.clipboard_capture_failures = 2;
        studio.bridge.clipboard_forbidden_skip = Some((17, reims_core::prelude::ClipKind::Files));
        studio.bridge.clipboard_host_policy_seen = reims_core::prelude::ClipboardPolicy {
            sync_files: true,
            ..reims_core::prelude::ClipboardPolicy::default()
        };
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
        assert!(studio.bridge.clipboard_local.is_empty());
        assert!(studio.bridge.clipboard_remote.is_empty());
        assert!(!studio.bridge.clipboard_probe_pending);
        assert!(!studio.bridge.clipboard_guest_write_pending);
        assert_eq!(studio.bridge.clipboard_expected_host_text, None);
        assert_eq!(studio.bridge.clipboard_guest_typed_retry, None);
        assert_eq!(studio.bridge.clipboard_guest_failures, 0);
        assert_eq!(studio.bridge.clipboard_guest_retry_tick, 0);
        assert_eq!(studio.bridge.clipboard_host_failures, 0);
        assert_eq!(studio.bridge.clipboard_host_retry_tick, 0);
        assert_eq!(studio.bridge.clipboard_capture_failures, 0);
        assert_eq!(studio.bridge.clipboard_forbidden_skip, None);
        assert_eq!(
            studio.bridge.clipboard_host_policy_seen,
            reims_core::prelude::ClipboardPolicy::default()
        );
        // Generations stay monotonic across a reset so a late task from
        // the old session cannot match the new session's generation.
        assert_eq!(studio.bridge.clipboard_capture_generation, 0);
        assert_eq!(studio.bridge.clipboard_probe_generation, 0);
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
