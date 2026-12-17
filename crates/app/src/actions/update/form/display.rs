//! Display, fullscreen-hotkey and clipboard preferences.

use iced::Task;

use crate::ui::theme::Notice;
use crate::{Message, Studio, current_clipboard_policy};
use reims_core::contracts::DISPLAYS_RANGE;

use super::save::{
    SaveTiming, announce_vm_save, apply_clipboard_policy, apply_display_settings, save_hotkey_prefs,
};

pub(super) fn on_display(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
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
            // The hook is a Windows host feature: refuse to arm it where
            // it cannot run instead of persisting a dead setting (the
            // switch is disabled for the same reason).
            if on && !reims_platform::IME_BRIDGE_SUPPORTED {
                return Task::none();
            }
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
            // The service is a Windows host feature: refuse to arm it
            // where it cannot run (the switch is disabled there too).
            if on && !reims_platform::FULLSCREEN_HOTKEY_SUPPORTED {
                return Task::none();
            }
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
        _ => Task::none(),
    }
}
