//! Settings form edits and persistence.

use iced::Task;

use crate::state::KeyMod;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    InstallerKind, Message, Studio, apply_edit, current_clipboard_policy, save_settings,
    set_vm_audio, set_vm_auto_guest_setup, set_vm_clipboard_policy, set_vm_disk_bus,
    set_vm_display_settings, set_vm_forwards, set_vm_graphics, set_vm_keymap, set_vm_resolution,
    set_vm_sizing,
};
use reims_core::contracts::DISPLAYS_RANGE;
use reims_core::prelude::{
    ForwardBind, ForwardProtocol, GuestForward, KeyBinding, KeymapConfig, KeymapPreset,
};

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
///   or already tried — waits for the next boot), and the installer
///   attachment/`scan_policy` from `set_vm_settings` (stale on an
///   installer mismatch). A successful save of one of these while the
///   VM runs pops the `act-applies-next-start` toast.
/// - `Immediate` — applied to the running VM at once: the clipboard
///   policy (the bridge's shared handle is retuned in
///   `set_vm_clipboard_policy`), the keymap and its bindings (read
///   from `vm.toml` per CLI `key` invocation), borderless (the tick
///   applies it to the guest window) and the IME bridge (its hook
///   installs/unloads in the handler). The fullscreen-hotkey
///   preferences are launcher-wide UI prefs, never a VM fact. No toast.
///
/// `hidpi` and `target_display` have no form saver: `hidpi` is derived
/// from the target monitor in `resolved_for_start` (so it rides
/// auto-resolution above), and `target_display` only picks that
/// monitor — both are start-time facts with no edit point to announce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveTiming {
    Immediate,
    NextStart,
}

/// Pops the "applies at the next VM start" toast after a successful
/// next-start save, but only while the VM is running — next to a
/// stopped VM the deferral is obvious and needs no popup. Callers keep
/// the usual saved status/log line; the toast is the popup, following
/// the `SaveSettings` handler's status-plus-toast pattern.
pub(super) fn announce_applies_next_start(studio: &mut Studio) {
    if studio.vm.launched {
        studio.toasts.push(
            studio.locale.tr("act-applies-next-start"),
            None,
            ToastKind::Default,
        );
    }
}

/// The forwards the cached VM config currently holds, loading it first
/// when the dashboard reaches the editor before anything else did.
fn current_forwards(studio: &mut Studio) -> Vec<GuestForward> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm_name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.forwards.clone())
        .unwrap_or_default()
}

/// Saves a new forward set and says, in the status line, what it applies to.
fn apply_forwards(studio: &mut Studio, forwards: Vec<GuestForward>) {
    match set_vm_forwards(studio, forwards) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-forward-saved"));
            studio.push_log(studio.locale.tr("act-forwards-saved-log"));
            announce_applies_next_start(studio);
        }
        Err(error) => {
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-forward-not-saved", error.to_string()),
            );
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-forwards-save-failed-log", error.to_string()),
            );
        }
    }
}

/// The keymap the UI is showing: the saved VM's when one is loaded (the
/// form boots at the raw default even for a VM saved with another
/// keymap), else the wizard form's.
fn current_keymap(studio: &Studio) -> KeymapConfig {
    studio.vm_config.as_ref().map_or_else(
        || studio.form.keymap.clone(),
        |config| config.keymap.clone(),
    )
}

/// Applies a keymap choice to the form and, when a VM contract already
/// exists (the Settings page), writes it into `vm.toml` at once — the
/// CLI `key` command reads the saved keymap per invocation. In the
/// wizard there is no contract yet, so the form value alone rides the
/// creation job, exactly like `auto_guest_setup`. `announce` is false
/// for per-keystroke binding edits, where a success line per character
/// would bury the log; write failures always surface.
fn apply_keymap(studio: &mut Studio, keymap: KeymapConfig, announce: bool) {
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
fn apply_clipboard_policy(studio: &mut Studio, policy: reims_core::prelude::ClipboardPolicy) {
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

/// Persists the display toggles into an existing VM contract, as
/// [`apply_keymap`] persists the keymap. In the wizard there is no contract
/// yet, so the form values alone ride the creation job. The saver writes
/// one bundle, but its fields split by [`SaveTiming`]: the caller names
/// the edited field's class (aspect lock, display count and
/// auto-resolution defer to the next start; borderless and the IME
/// bridge apply live), and only a next-start save pops the toast.
fn apply_display_settings(studio: &mut Studio, timing: SaveTiming) {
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
fn save_hotkey_prefs(studio: &mut Studio, announce: bool) {
    let prefs = super::current_ui_prefs(studio);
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
fn parse_resolution(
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
fn announce_vm_save(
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

/// Opens the native file picker for a custom installer image and stores
/// the picked path; cancelling leaves the current source untouched. The
/// native modal blocks the UI thread until the user answers (intentional,
/// standard for pickers); `rfd` works on Windows and Linux.
fn pick_installer_image(studio: &mut Studio) {
    // An existing disk is picked among importable image formats (by
    // detected format at import time, never by this filter alone); a
    // custom installer keeps the wider installer list.
    let filters: &[&str] = if studio.installer.kind == InstallerKind::ExistingDisk {
        &["vmdk", "raw", "qcow2", "img"]
    } else {
        &["dmg", "img", "raw", "qcow2", "iso", "vhd", "vhdx"]
    };
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("cfg-image-browse"))
        .add_filter("Disk image", filters)
        .pick_file();
    match picked {
        Some(path) => studio.installer.source = path.display().to_string(),
        None => {
            // On Linux without an xdg-desktop-portal/zenity/kdialog
            // backend, `rfd` returns None without ever showing a dialog,
            // indistinguishable from Cancel — Browse would look dead.
            // Say so and point at the typeable path field instead (the
            // existing `cfg-custom-note` text already describes it).
            #[cfg(target_os = "linux")]
            {
                let text = studio.locale.tr("cfg-custom-note");
                studio.status = Notice::warning(text.clone());
                studio.push_log(text);
            }
        }
    }
}

/// Whether two rules collide for duplicate handling: same canonical
/// host spelling.
fn same_rule(a: &KeyBinding, b: &KeyBinding) -> bool {
    crate::qmp::canonical_host_chord(&a.host).ok() == crate::qmp::canonical_host_chord(&b.host).ok()
}

/// The persistable bindings for a draft list: every non-pristine row
/// must validate, or nothing persists (`None`). A row whose canonical
/// host already exists replaces that earlier row's guest side instead
/// of duplicating.
fn validated_bindings(drafts: &[(String, String)]) -> Option<Vec<KeyBinding>> {
    let mut bindings: Vec<KeyBinding> = Vec::new();
    for (host, guest) in drafts {
        if host.trim().is_empty() && guest.trim().is_empty() {
            continue;
        }
        crate::qmp::validate_key_binding(host, guest).ok()?;
        let candidate = KeyBinding {
            host: host.clone(),
            guest: guest.clone(),
        };
        if let Some(existing) = bindings.iter_mut().find(|b| same_rule(b, &candidate)) {
            existing.guest = candidate.guest;
        } else {
            bindings.push(candidate);
        }
    }
    Some(bindings)
}

/// Persists the per-VM binding drafts when every started row validates;
/// invalid rows stay drafts-only (the view shows their error) and the
/// saved bindings are untouched.
fn persist_vm_binding_drafts(studio: &mut Studio, announce: bool) {
    studio.form.keymap_custom_forced = true;
    let Some(bindings) = validated_bindings(&studio.form.keymap_binding_drafts) else {
        return;
    };
    let mut keymap = current_keymap(studio);
    keymap.bindings = bindings;
    apply_keymap(studio, keymap, announce);
}

/// Adds a complete binding to a draft list (quick-add chips), replacing
/// the guest side of an existing row with the same canonical host
/// instead of appending a duplicate.
fn add_binding_preset(drafts: &mut Vec<(String, String)>, host: &str, guest: &str) {
    let candidate = KeyBinding {
        host: String::from(host),
        guest: String::from(guest),
    };
    for row in drafts.iter_mut() {
        let existing = KeyBinding {
            host: row.0.clone(),
            guest: row.1.clone(),
        };
        if same_rule(&existing, &candidate) {
            row.1 = String::from(guest);
            return;
        }
    }
    drafts.push((String::from(host), String::from(guest)));
}

/// Settings form edits and persistence.
pub(super) fn on_form(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Edit(field, value) => {
            apply_edit(studio, field, value);
            Task::none()
        }
        Message::PickInstallerImage => {
            pick_installer_image(studio);
            Task::none()
        }
        Message::ToggleSshForward(on) => {
            studio.form.forward_ssh = on;
            Task::none()
        }
        Message::ToggleSmbForward(on) => {
            studio.form.forward_smb = on;
            Task::none()
        }
        Message::ToggleScreenSharingForward(on) => {
            studio.form.forward_screen_sharing = on;
            Task::none()
        }
        Message::ToggleAutoGuestSetup(on) => {
            studio.form.auto_guest_setup = on;
            // In the wizard the form value alone rides the creation job;
            // in Settings it persists into the saved VM at once.
            if studio.vm_config.is_some() {
                let result = set_vm_auto_guest_setup(studio, on);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-autosetup-saved",
                    "act-vm-autosetup-saved-log",
                    "act-vm-autosetup-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::ToggleVmAudio(on) => {
            studio.form.audio = on;
            if studio.vm_config.is_some() {
                let result = set_vm_audio(studio, on);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-audio-saved",
                    "act-vm-audio-saved-log",
                    "act-vm-audio-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmGraphics(mode) => {
            studio.form.graphics = mode;
            if studio.vm_config.is_some() {
                let result = set_vm_graphics(studio, mode);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-graphics-saved",
                    "act-vm-graphics-saved-log",
                    "act-vm-graphics-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmDiskBus(bus) => {
            studio.form.disk_bus = bus;
            if studio.vm_config.is_some() {
                let result = set_vm_disk_bus(studio, bus);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-disk-bus-saved",
                    "act-vm-disk-bus-saved-log",
                    "act-vm-disk-bus-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmResolution(value) => {
            studio.form.resolution = value.clone();
            if studio.vm_config.is_some() {
                let result = parse_resolution(studio, &value)
                    .and_then(|resolution| set_vm_resolution(studio, resolution));
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-resolution-saved",
                    "act-vm-resolution-saved-log",
                    "act-vm-resolution-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SaveVmSizing => {
            let result = (|| -> crate::AppResult<()> {
                let ram_mib = studio.form.ram.trim().parse::<u64>().map_err(|error| {
                    crate::AppError::Invalid(
                        studio.locale.tr_error("vm-invalid-ram", error.to_string()),
                    )
                })?;
                let vcpus = studio.form.vcpus.trim().parse::<u32>().map_err(|error| {
                    crate::AppError::Invalid(
                        studio
                            .locale
                            .tr_error("vm-invalid-vcpus", error.to_string()),
                    )
                })?;
                set_vm_sizing(studio, ram_mib, vcpus)
            })();
            announce_vm_save(
                studio,
                result,
                "act-vm-sizing-saved",
                "act-vm-sizing-saved-log",
                "act-vm-sizing-not-saved",
                SaveTiming::NextStart,
            );
            Task::none()
        }
        Message::ToggleLockAspect(on) => {
            studio.form.lock_aspect_ratio = on;
            apply_display_settings(studio, SaveTiming::NextStart);
            Task::none()
        }
        Message::SetDisplays(count) => {
            studio.form.displays = count.clamp(*DISPLAYS_RANGE.start(), *DISPLAYS_RANGE.end());
            apply_display_settings(studio, SaveTiming::NextStart);
            Task::none()
        }
        Message::ToggleAutoResolution(on) => {
            studio.form.auto_resolution = on;
            apply_display_settings(studio, SaveTiming::NextStart);
            Task::none()
        }
        Message::ToggleBorderless(on) => {
            studio.form.borderless = on;
            apply_display_settings(studio, SaveTiming::Immediate);
            Task::none()
        }
        Message::ToggleDropToGuest(on) => {
            studio.form.drop_to_guest = on;
            // The engine learns the drop-report env only at start, so
            // the toggle applies from the next start.
            apply_display_settings(studio, SaveTiming::NextStart);
            Task::none()
        }
        Message::ToggleImeBridge(on) => {
            studio.form.ime_bridge = on;
            apply_display_settings(studio, SaveTiming::Immediate);
            // Live apply on a running VM: enabling installs the hook
            // at once, disabling unloads it (Drop). The tick keeps
            // target/enabled/agent synced from here on. Log lines
            // carry no typed text — there is none to carry yet.
            if on {
                match crate::bridge::start_ime_hook(studio) {
                    Ok(true) => studio.push_log(studio.locale.tr("act-ime-hook-started-log")),
                    Ok(false) => {}
                    Err(error) => {
                        studio.push_log(studio.locale.tr_error("act-ime-hook-failed-log", error))
                    }
                }
            } else {
                crate::bridge::stop_ime_hook(studio);
            }
            Task::none()
        }
        Message::SetFullscreenHotkeyEnabled(on) => {
            if on {
                // Arming validates the draft as typed: an invalid chord
                // refuses with the inline invalid note (and this notice)
                // and nothing is written — the saved chord stays.
                match reims_platform::parse_hotkey_chord(
                    &studio.fullscreen_hotkey.chord_draft.clone(),
                ) {
                    Ok(chord) => {
                        studio.fullscreen_hotkey.saved_chord = chord.canonical();
                        studio.fullscreen_hotkey.invalid = false;
                        studio.fullscreen_hotkey.enabled = true;
                        save_hotkey_prefs(studio, true);
                    }
                    Err(_) => {
                        studio.fullscreen_hotkey.invalid = true;
                        let text = studio.locale.tr("cfg-fullscreen-hotkey-invalid");
                        studio.status = Notice::error(text.clone());
                        studio.push_log(text);
                    }
                }
            } else {
                studio.fullscreen_hotkey.enabled = false;
                if let Some(service) = &studio.fullscreen_hotkey.service {
                    service.set_inactive();
                }
                save_hotkey_prefs(studio, true);
            }
            Task::none()
        }
        Message::EditFullscreenHotkeyChord(value) => {
            studio.fullscreen_hotkey.chord_draft = value.clone();
            match reims_platform::parse_hotkey_chord(&value) {
                Ok(chord) => {
                    // One-line saver: every valid edit persists at once
                    // (the binding-editor rows do the same); errors
                    // surface in the status line, never as a panic.
                    studio.fullscreen_hotkey.saved_chord = chord.canonical();
                    studio.fullscreen_hotkey.invalid = false;
                    save_hotkey_prefs(studio, false);
                }
                Err(_) => {
                    // Started-but-invalid draft: show the inline note,
                    // persist nothing. An emptied field shows no note
                    // (the binding rows' pristine-row rule).
                    studio.fullscreen_hotkey.invalid = !value.trim().is_empty();
                }
            }
            Task::none()
        }
        Message::SetClipboardEnabled(on) => {
            let mut policy = current_clipboard_policy(studio);
            policy.enabled = on;
            apply_clipboard_policy(studio, policy);
            Task::none()
        }
        Message::SetClipboardDirection(direction) => {
            let mut policy = current_clipboard_policy(studio);
            policy.direction = direction;
            apply_clipboard_policy(studio, policy);
            Task::none()
        }
        Message::ToggleClipboardSyncText(on) => {
            let mut policy = current_clipboard_policy(studio);
            policy.sync_text = on;
            apply_clipboard_policy(studio, policy);
            Task::none()
        }
        Message::ToggleClipboardSyncFiles(on) => {
            let mut policy = current_clipboard_policy(studio);
            policy.sync_files = on;
            apply_clipboard_policy(studio, policy);
            Task::none()
        }
        Message::ToggleClipboardSyncImages(on) => {
            let mut policy = current_clipboard_policy(studio);
            policy.sync_images = on;
            apply_clipboard_policy(studio, policy);
            Task::none()
        }
        Message::SetKeymapPreset(preset) => {
            match preset {
                KeymapPreset::Custom => {
                    // The tab is functional: it selects the custom layer
                    // (session flag only — nothing persisted changes).
                    studio.form.keymap_custom_forced = true;
                    studio.form.keymap = current_keymap(studio);
                }
                KeymapPreset::Raw | KeymapPreset::Mac => {
                    studio.form.keymap_custom_forced = false;
                    let preset = if preset == KeymapPreset::Raw {
                        KeymapConfig::raw()
                    } else {
                        KeymapConfig::macos()
                    };
                    // A preset sets the modifier rows only; bindings
                    // (and the Custom label they imply) survive it.
                    let mut keymap = current_keymap(studio);
                    keymap.ctrl = preset.ctrl;
                    keymap.alt = preset.alt;
                    keymap.super_key = preset.super_key;
                    keymap.shift = preset.shift;
                    apply_keymap(studio, keymap, true);
                }
            }
            Task::none()
        }
        Message::SetKeymapMod(kind, target) => {
            let mut keymap = current_keymap(studio);
            match kind {
                KeyMod::Ctrl => keymap.ctrl = target,
                KeyMod::Alt => keymap.alt = target,
                KeyMod::Super => keymap.super_key = target,
                KeyMod::Shift => keymap.shift = target,
            }
            apply_keymap(studio, keymap, true);
            Task::none()
        }
        Message::EditKeymapBindingHost(index, value) => {
            if let Some(row) = studio.form.keymap_binding_drafts.get_mut(index) {
                row.0 = value;
            }
            persist_vm_binding_drafts(studio, false);
            Task::none()
        }
        Message::EditKeymapBindingGuest(index, value) => {
            if let Some(row) = studio.form.keymap_binding_drafts.get_mut(index) {
                row.1 = value;
            }
            persist_vm_binding_drafts(studio, false);
            Task::none()
        }
        Message::AddKeymapBinding => {
            studio
                .form
                .keymap_binding_drafts
                .push((String::new(), String::new()));
            persist_vm_binding_drafts(studio, true);
            Task::none()
        }
        Message::AddKeymapBindingPreset(host, guest) => {
            add_binding_preset(&mut studio.form.keymap_binding_drafts, host, guest);
            persist_vm_binding_drafts(studio, true);
            Task::none()
        }
        Message::DeleteKeymapBinding(index) => {
            if index < studio.form.keymap_binding_drafts.len() {
                studio.form.keymap_binding_drafts.remove(index);
            }
            persist_vm_binding_drafts(studio, true);
            Task::none()
        }

        Message::ForwardDraftHost(value) => {
            studio.bridge.forward_draft_host = value;
            Task::none()
        }
        Message::ForwardDraftGuest(value) => {
            studio.bridge.forward_draft_guest = value;
            Task::none()
        }
        Message::ForwardDraftUdp(on) => {
            studio.bridge.forward_draft_udp = on;
            Task::none()
        }
        Message::ForwardDraftAll(on) => {
            studio.bridge.forward_draft_all = on;
            Task::none()
        }
        Message::AddPresetForward(kind) => {
            let preset = match kind {
                0 => GuestForward::ssh_loopback(),
                1 => GuestForward::smb_lan(),
                _ => GuestForward::screen_sharing_lan(),
            };
            let mut forwards = current_forwards(studio);
            if forwards
                .iter()
                .any(|forward| forward.hostfwd() == preset.hostfwd())
            {
                studio.status = Notice::info(studio.locale.tr("act-forward-exists"));
            } else {
                forwards.push(preset);
                apply_forwards(studio, forwards);
            }
            Task::none()
        }
        Message::RemoveForward(index) => {
            let mut forwards = current_forwards(studio);
            if forwards.get(index).is_some() {
                let removed = forwards.remove(index);
                studio.push_log(studio.locale.tr_args(
                    "act-remove-forward-log",
                    &crate::i18n::make_args([(
                        "hostfwd",
                        crate::i18n::owned_arg(removed.hostfwd()),
                    )]),
                ));
                apply_forwards(studio, forwards);
            }
            Task::none()
        }
        Message::CycleForwardBind(index) => {
            let mut forwards = current_forwards(studio);
            if let Some(forward) = forwards.get_mut(index) {
                forward.bind = match forward.bind {
                    ForwardBind::Loopback => ForwardBind::All,
                    ForwardBind::All => ForwardBind::Loopback,
                };
                apply_forwards(studio, forwards);
            }
            Task::none()
        }
        Message::AddForward => {
            let parse = |value: &str| value.trim().parse::<u16>();
            match (
                parse(&studio.bridge.forward_draft_host.clone()),
                parse(&studio.bridge.forward_draft_guest.clone()),
            ) {
                (Ok(host_port), Ok(guest_port)) if host_port != 0 && guest_port != 0 => {
                    let protocol = if studio.bridge.forward_draft_udp {
                        ForwardProtocol::Udp
                    } else {
                        ForwardProtocol::Tcp
                    };
                    let bind = if studio.bridge.forward_draft_all {
                        ForwardBind::All
                    } else {
                        ForwardBind::Loopback
                    };
                    let mut forwards = current_forwards(studio);
                    forwards.push(GuestForward::new(protocol, bind, host_port, guest_port));
                    apply_forwards(studio, forwards);
                }
                _ => {
                    studio.status = Notice::error(studio.locale.tr("act-forward-ports-invalid"));
                }
            }
            Task::none()
        }
        Message::SaveSettings => {
            match save_settings(studio) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-settings-saved-status"));
                    studio.push_log(studio.locale.tr("act-settings-saved-log"));
                    studio.toasts.push(
                        studio.locale.tr("act-settings-saved-title"),
                        None,
                        ToastKind::Success,
                    );
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-settings-not-saved-status",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                    studio.toasts.push(
                        studio.locale.tr("act-settings-not-saved-title"),
                        Some(error.to_string()),
                        ToastKind::Error,
                    );
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
