//! Settings form edits and persistence.

use iced::Task;

use crate::state::KeyMod;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    InstallerKind, Message, Studio, apply_edit, current_clipboard_policy, current_dns_config,
    save_settings, set_vm_audio, set_vm_auto_guest_setup, set_vm_clipboard_policy, set_vm_disk_bus,
    set_vm_disk_cache, set_vm_display_settings, set_vm_dns_config, set_vm_forwards,
    set_vm_graphics, set_vm_keymap, set_vm_mac, set_vm_network, set_vm_resolution,
    set_vm_shared_folders, set_vm_sizing, set_vm_usb_devices, set_vm_verbose,
};
use reims_core::contracts::DISPLAYS_RANGE;
use reims_core::prelude::Validate as _;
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

/// The shared folders the cached VM config currently holds, loading it
/// first when the editor reaches them before anything else did.
fn current_shared_folders(studio: &mut Studio) -> Vec<reims_core::prelude::SharedFolder> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm_name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.shared_folders.clone())
        .unwrap_or_default()
}

/// The USB devices the cached VM config currently holds, loaded first
/// like [`current_shared_folders`] when needed.
fn current_usb_devices(studio: &mut Studio) -> Vec<reims_core::contracts::UsbDevice> {
    if studio.vm_config.is_none() {
        studio.vm_config = crate::load_vm_config(&studio.portable_root, &studio.vm_name.clone());
    }
    studio
        .vm_config
        .as_ref()
        .map(|config| config.usb_devices.clone())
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

/// Applies the form's network mode/uplink choice to the saved VM
/// config, as [`apply_clipboard_policy`] applies a policy choice:
/// in the wizard there is no contract yet, so the form values alone
/// ride the creation job; on the dashboard the choice writes at
/// once through [`set_vm_network`] and applies at the next start
/// (the stale-registration check re-registers the new mode).
/// Bridge without any picked uplink (form or saved snapshot) makes
/// no write attempt: the picker is the next step, and the status
/// line says so instead of flashing a save refusal.
fn apply_vm_network(studio: &mut Studio) {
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
    let vm_name = studio.vm_name.clone();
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
fn apply_dns_config(studio: &mut Studio, config: reims_core::contracts::DnsConfig) {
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
fn dns_endpoint_for_save(studio: &Studio, current: &reims_core::contracts::DnsConfig) -> String {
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
        Message::ToggleProvision(on) => {
            // Form-only (wizard): the intent rides the creation job
            // with its in-memory password; a saved VM's provisioning
            // is staged/cleared by the `vm provision` CLI command.
            studio.form.provision_enabled = on;
            Task::none()
        }
        Message::ToggleProvisionSla(on) => {
            studio.form.provision_sla_accepted = on;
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
        Message::SetVmDiskCache(cache) => {
            // Unsafe skips host-side flushing: the first pick only arms
            // the confirmation dialog (the tab keeps showing the saved
            // value); the dialog's action sends this same message again
            // with the confirm pending, and only then is it saved.
            if cache == reims_core::prelude::DiskCache::Unsafe
                && studio.vm.vm_confirm != Some(crate::VmConfirm::DiskCacheUnsafe)
            {
                studio.vm.vm_confirm = Some(crate::VmConfirm::DiskCacheUnsafe);
                studio.status = Notice::warning(studio.locale.tr("act-vm-disk-cache-unsafe-warn"));
                return Task::none();
            }
            studio.vm.vm_confirm = None;
            studio.form.disk_cache = cache;
            if studio.vm_config.is_some() {
                let result = set_vm_disk_cache(studio, cache);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-disk-cache-saved",
                    "act-vm-disk-cache-saved-log",
                    "act-vm-disk-cache-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SetVmNetworkMode(mode) => {
            studio.form.network_mode = mode;
            apply_vm_network(studio);
            Task::none()
        }
        Message::SetVmNetworkUplink(guid) => {
            // The picker's adapter key resolves to its snapshot name
            // from the Doctor enumeration (the key is the unbraced
            // GUID on Windows and the interface name on Linux); an
            // adapter that vanished since keeps the key alone (the
            // contract still validates it, and the start path
            // reports the missing adapter then).
            studio.form.network_uplink_name = studio
                .doctor
                .network_adapters
                .iter()
                .find(|adapter| adapter.key == guid || adapter.guid == guid)
                .map(|adapter| adapter.name.clone());
            studio.form.network_uplink_guid = Some(guid);
            apply_vm_network(studio);
            Task::none()
        }
        Message::ToggleRawDiskPassthrough(on) => {
            studio.form.raw_disk_passthrough = on;
            Task::none()
        }
        Message::ProbeRawDisks => {
            if studio.form.raw_disks_probing {
                return Task::none();
            }
            studio.form.raw_disks_probing = true;
            let root = studio.portable_root.clone();
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || reims_platform::list_raw_disks(&root))
                        .await
                    {
                        Ok(result) => result.map_err(|error| error.to_string()),
                        Err(error) => Err(format!("raw disk probe task failed: {error}")),
                    }
                },
                Message::RawDisksProbed,
            )
        }
        Message::RawDisksProbed(result) => {
            studio.form.raw_disks_probing = false;
            match result {
                Ok(candidates) => {
                    let count = candidates.len();
                    studio.form.raw_disk_candidates = candidates;
                    let text = studio.locale.tr_args(
                        "act-raw-disks-found",
                        &crate::i18n::make_args([(
                            "count",
                            crate::i18n::num_arg(u64::try_from(count).unwrap_or(u64::MAX)),
                        )]),
                    );
                    studio.status = Notice::success(text.clone());
                    studio.push_log(text);
                }
                Err(error) => {
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-raw-disks-probe-failed", error.clone()),
                    );
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-raw-disks-probe-failed-log", error),
                    );
                }
            }
            Task::none()
        }
        Message::SelectRawDisk(device) => {
            studio.form.raw_disk_path_draft = device;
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
        Message::ToggleVmVerbose(on) => {
            studio.form.verbose = on;
            if studio.vm_config.is_some() {
                let result = set_vm_verbose(studio, on);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-verbose-saved",
                    "act-vm-verbose-saved-log",
                    "act-vm-verbose-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SaveVmMac => {
            let mac = studio.form.mac.trim().to_owned();
            let result = set_vm_mac(studio, mac);
            announce_vm_save(
                studio,
                result,
                "act-vm-mac-saved",
                "act-vm-mac-saved-log",
                "act-vm-mac-not-saved",
                SaveTiming::NextStart,
            );
            Task::none()
        }
        Message::SaveTargetDisplay => {
            // The display bundle saver persists the target (empty =
            // unset) alongside the toggles; the pick itself happens
            // at the next start, like auto-resolution.
            apply_display_settings(studio, SaveTiming::NextStart);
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
        Message::SaveClipboardLimits => {
            // Drafts are whole MiB; the conversion to bytes is exact
            // and the contract ranges (single source of truth, in
            // `ClipboardLimits::validate`) refuse out-of-range saves
            // through the policy saver without writing.
            const MIB: u64 = 1024 * 1024;
            let parse_mib = |value: &str| -> crate::AppResult<u64> {
                value.trim().parse::<u64>().map_err(|error| {
                    crate::AppError::Invalid(
                        studio
                            .locale
                            .tr_error("vm-invalid-clipboard-limit", error.to_string()),
                    )
                })
            };
            let result = (|| -> crate::AppResult<reims_core::prelude::ClipboardPolicy> {
                let mut policy = current_clipboard_policy(studio);
                policy.limits.max_text_bytes = parse_mib(&studio.form.clipboard_limit_text_mib)?
                    .checked_mul(MIB)
                    .ok_or_else(|| {
                        crate::AppError::Invalid(
                            studio.locale.tr("vm-invalid-clipboard-limit-overflow"),
                        )
                    })?;
                policy.limits.max_image_bytes = parse_mib(&studio.form.clipboard_limit_image_mib)?
                    .checked_mul(MIB)
                    .ok_or_else(|| {
                        crate::AppError::Invalid(
                            studio.locale.tr("vm-invalid-clipboard-limit-overflow"),
                        )
                    })?;
                policy.limits.max_files_bytes = parse_mib(&studio.form.clipboard_limit_files_mib)?
                    .checked_mul(MIB)
                    .ok_or_else(|| {
                        crate::AppError::Invalid(
                            studio.locale.tr("vm-invalid-clipboard-limit-overflow"),
                        )
                    })?;
                Ok(policy)
            })();
            match result {
                Ok(policy) => apply_clipboard_policy(studio, policy),
                Err(error) => {
                    announce_vm_save(
                        studio,
                        Err(error),
                        "act-clipboard-policy-saved",
                        "act-clipboard-policy-saved-log",
                        "act-clipboard-policy-not-saved",
                        SaveTiming::Immediate,
                    );
                }
            }
            Task::none()
        }
        Message::SetDnsMode(mode) => {
            // Switching modes preserves the endpoint: into DoH the
            // drafted (or saved) endpoint rides along, and the draft
            // is re-synced to what is now effective so the field never
            // shows a stale URL after the switch.
            let mut config = current_dns_config(studio);
            config.mode = mode;
            if matches!(mode, reims_core::contracts::DnsMode::Doh) {
                config.endpoint = dns_endpoint_for_save(studio, &config);
                studio.bridge.dns_endpoint_draft = config.endpoint.clone();
            }
            apply_dns_config(studio, config);
            Task::none()
        }
        Message::EditDnsEndpoint(value) => {
            studio.bridge.dns_endpoint_draft = value;
            Task::none()
        }
        Message::SaveDnsEndpoint => {
            let mut config = current_dns_config(studio);
            config.endpoint = dns_endpoint_for_save(studio, &config);
            // UI-level validation before any write: under DoH the
            // endpoint must satisfy the contract (an `https://` URL);
            // a refusal names itself and writes nothing, draft intact.
            let validation = if matches!(config.mode, reims_core::contracts::DnsMode::Doh) {
                config.validate()
            } else {
                Ok(())
            };
            match validation {
                Ok(()) => {
                    studio.bridge.dns_endpoint_draft = config.endpoint.clone();
                    apply_dns_config(studio, config);
                }
                Err(error) => {
                    announce_vm_save(
                        studio,
                        Err(crate::AppError::Invalid(
                            studio
                                .locale
                                .tr_error("dash-dns-endpoint-invalid", error.to_string()),
                        )),
                        "dash-dns-saved",
                        "dash-dns-saved-log",
                        "dash-dns-not-saved",
                        SaveTiming::Immediate,
                    );
                }
            }
            Task::none()
        }
        Message::TestDnsLookup => {
            if studio.bridge.dns_test_pending {
                return Task::none();
            }
            studio.bridge.dns_test_pending = true;
            crate::dns_test_task(current_dns_config(studio), String::from("example.com"))
        }
        Message::DnsLookupFinished(result) => {
            studio.bridge.dns_test_pending = false;
            match result {
                Ok(line) => {
                    studio.toasts.push(line.clone(), None, ToastKind::Success);
                    studio.push_log(line);
                }
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("dash-dns-test-failed", error.clone());
                    studio.toasts.push(text.clone(), None, ToastKind::Error);
                    studio.push_log(text);
                }
            }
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
        Message::ToggleSharedFolderWritable(on) => {
            studio.form.shared_folder_writable_draft = on;
            Task::none()
        }
        Message::AddSharedFolder => {
            let mut folders = current_shared_folders(studio);
            folders.push(reims_core::prelude::SharedFolder {
                id: studio.form.shared_folder_id_draft.trim().to_owned(),
                path: studio.form.shared_folder_path_draft.trim().to_owned(),
                writable: studio.form.shared_folder_writable_draft,
            });
            let result = set_vm_shared_folders(studio, folders);
            let saved = result.is_ok();
            announce_vm_save(
                studio,
                result,
                "act-vm-shared-saved",
                "act-vm-shared-saved-log",
                "act-vm-shared-not-saved",
                SaveTiming::NextStart,
            );
            if saved {
                studio.form.shared_folder_id_draft.clear();
                studio.form.shared_folder_path_draft.clear();
            }
            Task::none()
        }
        Message::RemoveSharedFolder(index) => {
            let mut folders = current_shared_folders(studio);
            if folders.get(index).is_some() {
                folders.remove(index);
                let result = set_vm_shared_folders(studio, folders);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-shared-saved",
                    "act-vm-shared-saved-log",
                    "act-vm-shared-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::AddUsbDevice => {
            // The draft spells `VID:PID`; both halves go to the saver
            // verbatim (trimmed) so the contract's four-hex-digit
            // check stays the one validator — a missing colon yields
            // an empty product id, which it refuses the same way.
            let draft = studio.form.usb_draft.trim().to_owned();
            let (vid, pid) = match draft.split_once(':') {
                Some((vid, pid)) => (vid.trim().to_owned(), pid.trim().to_owned()),
                None => (draft, String::new()),
            };
            let mut devices = current_usb_devices(studio);
            devices.push(reims_core::contracts::UsbDevice { vid, pid });
            let result = set_vm_usb_devices(studio, devices);
            let saved = result.is_ok();
            announce_vm_save(
                studio,
                result,
                "act-vm-usb-saved",
                "act-vm-usb-saved-log",
                "act-vm-usb-not-saved",
                SaveTiming::NextStart,
            );
            if saved {
                studio.form.usb_draft.clear();
            }
            Task::none()
        }
        Message::RemoveUsbDevice(index) => {
            let mut devices = current_usb_devices(studio);
            if devices.get(index).is_some() {
                devices.remove(index);
                let result = set_vm_usb_devices(studio, devices);
                announce_vm_save(
                    studio,
                    result,
                    "act-vm-usb-saved",
                    "act-vm-usb-saved-log",
                    "act-vm-usb-not-saved",
                    SaveTiming::NextStart,
                );
            }
            Task::none()
        }
        Message::SaveSettings => {
            // The installed guest agent keeps the port from the
            // last rendered `share/` plist (see
            // `effective_guest_agent_port`) until guest tools are
            // reinstalled — capture it before the save overwrites
            // the settings value it must be compared against.
            let agent_port = crate::effective_guest_agent_port(&studio.portable_root);
            match save_settings(studio) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-settings-saved-status"));
                    studio.push_log(studio.locale.tr("act-settings-saved-log"));
                    studio.toasts.push(
                        studio.locale.tr("act-settings-saved-title"),
                        None,
                        ToastKind::Success,
                    );
                    let new_port = studio.form.bridge_port.trim().parse::<u16>().ok();
                    if let Some(old) =
                        new_port.and_then(|new| crate::bridge_port_agent_warning(agent_port, new))
                    {
                        let text = studio.locale.tr_args(
                            "act-bridge-port-agent-stale",
                            &crate::i18n::make_args([(
                                "old",
                                crate::i18n::num_arg(u64::from(old)),
                            )]),
                        );
                        studio.push_log(text.clone());
                        studio.toasts.push_with_action(
                            text,
                            None,
                            ToastKind::Warning,
                            studio.locale.tr("toast-action-reinstall"),
                            Message::ReinstallGuestAgent,
                        );
                    }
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
