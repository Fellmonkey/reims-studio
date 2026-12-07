//! Guest bridge lifecycle and bidirectional clipboard sync.

use iced::{Task, clipboard};

use crate::ui::theme::Notice;
use crate::{Message, Studio, guest_clipboard_task, post_clipboard};

/// Credentials of the in-process bridge for the current VM.
pub(super) fn bridge_credentials(studio: &Studio) -> Option<(u16, String)> {
    let port = studio.form.bridge_port.trim().parse::<u16>().ok()?;
    // Must be the same file `start_bridge` reads. reims-ctl keeps its own copy
    // of the VM config under `reims-ctl/vms`, but the bridge token lives in the
    // portable VM folder; reading the wrong copy produced a 401 on every sync.
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    Some((port, token.trim().to_owned()))
}

/// One loopback health probe; a closed port means the bridge is not serving.
pub(super) fn bridge_health_task(port: u16) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    std::time::Duration::from_millis(400),
                )
                .is_ok()
            })
            .await
            .unwrap_or(false)
        },
        Message::BridgeHealth,
    )
}

/// Types the guest bootstrap command into the guest over QMP (Spotlight,
/// Terminal, the curl line), shared by the dashboard button and the opt-in
/// automatic attempt after a start. The typed result answers through
/// [`Message::GuestSetupTyped`] either way.
pub(super) fn type_guest_setup_task(studio: &Studio) -> Task<Message> {
    let Some((port, _token)) = bridge_credentials(studio) else {
        return Task::none();
    };
    let socket = crate::vm_qmp_socket(studio);
    let command = format!(
        "curl -fsS http://{}:{port}/bootstrap | sh",
        crate::constants::SLIRP_GATEWAY
    );
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || crate::type_bootstrap_into_guest(&socket, &command))
                .await
                .unwrap_or_else(|error| Err(format!("guest typing task failed: {error}")))
        },
        Message::GuestSetupTyped,
    )
}

/// Guest bridge lifecycle and clipboard sync in both directions.
///
/// A tick drives one read at a time, so a value that was just pushed cannot be
/// pulled back and written to the clipboard again. This is the same loop-guard
/// the guest agent uses with its `last` value.
pub(super) fn on_bridge(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::BridgeExited(Ok(())) => {
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.clipboard_pending = false;
            studio.bridge.network_pending = false;
            studio.bridge.network_report = None;
            studio.bridge.auto_setup_tried = false;
            studio.bridge.agent_active = false;
            studio.push_log(studio.locale.tr("act-bridge-stopped-log"));
            Task::none()
        }
        Message::BridgeExited(Err(error)) => {
            studio.bridge.stop = None;
            studio.bridge.healthy = false;
            studio.bridge.clipboard_pending = false;
            studio.bridge.network_pending = false;
            studio.bridge.network_report = None;
            studio.bridge.auto_setup_tried = false;
            studio.bridge.agent_active = false;
            studio.status = Notice::warning(studio.locale.tr_args(
                "act-bridge-failed-status",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
            ));
            studio.push_log(studio.locale.tr_args(
                "act-bridge-failed-log",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
            ));
            Task::none()
        }
        Message::BridgeHealth(healthy) => {
            studio.bridge.health_pending = false;
            studio.bridge.healthy = healthy;
            Task::none()
        }
        Message::HostClipboardRead(text) => {
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_pending = false;
                return Task::none();
            };
            let changed = text.as_deref().is_some_and(|value| {
                !value.is_empty()
                    && value != studio.bridge.clipboard_local
                    && value != studio.bridge.clipboard_remote
            });
            if let Some(value) = text.filter(|_| changed) {
                studio.bridge.clipboard_local = value.clone();
                studio.bridge.clipboard_remote = value.clone();
                let locale = studio.locale.active;
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            post_clipboard(
                                port,
                                &token,
                                &value,
                                &crate::i18n::Translator::new(locale),
                            )
                        })
                        .await
                        .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
                    },
                    Message::ClipboardPosted,
                )
            } else {
                guest_clipboard_task(port, token, studio.locale.active)
            }
        }
        Message::ClipboardPosted(result) => {
            match result {
                Ok(()) => studio.push_log(studio.locale.tr("act-clipboard-pushed-log")),
                Err(error) => studio.push_log(studio.locale.tr_args(
                    "act-clipboard-push-failed-log",
                    &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                )),
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.bridge.clipboard_pending = false;
                return Task::none();
            };
            guest_clipboard_task(port, token, studio.locale.active)
        }
        Message::GuestClipboardRead(result) => {
            studio.bridge.clipboard_pending = false;
            let Ok(text) = result else {
                return Task::none();
            };
            if text.is_empty()
                || text == studio.bridge.clipboard_remote
                || text == studio.bridge.clipboard_local
            {
                return Task::none();
            }
            studio.push_log(studio.locale.tr_args(
                "act-clipboard-applied-log",
                &crate::i18n::make_args([(
                    "count",
                    crate::i18n::num_arg(u64::try_from(text.len()).unwrap_or(u64::MAX)),
                )]),
            ));
            studio.bridge.clipboard_remote = text.clone();
            studio.bridge.clipboard_local = text.clone();
            // Text that differs from everything the host pushed can only
            // have come from the guest agent — clipboard sync really works.
            studio.bridge.agent_active = true;
            clipboard::write::<()>(text).map(|_| Message::ClipboardWritten)
        }
        Message::GuestNetworkRead(result) => {
            studio.bridge.network_pending = false;
            if let Ok(report) = result
                && !report.trim().is_empty()
            {
                studio.bridge.network_report = Some(report);
            }
            Task::none()
        }
        Message::ClipboardWritten => Task::none(),
        Message::TypeGuestSetup => {
            if !studio.vm.launched {
                studio.status = Notice::error(studio.locale.tr("act-start-vm-first-typing"));
                return Task::none();
            }
            studio.status = Notice::info(studio.locale.tr("act-typing-setup"));
            type_guest_setup_task(studio)
        }
        Message::GuestSetupTyped(result) => {
            match result {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-setup-typed"));
                    studio.push_log(studio.locale.tr("act-bootstrap-typed-log"));
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr("act-typing-failed"));
                    studio.push_log(studio.locale.tr_args(
                        "act-bootstrap-typing-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
                }
            }
            Task::none()
        }
        Message::FileDropped(path) => {
            let share = studio.portable_root.join("share");
            let locale = studio.locale.active;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        crate::copy_dropped_file(
                            &path,
                            &share,
                            &crate::i18n::Translator::new(locale),
                        )
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("drop task failed: {error}")))
                },
                Message::FilesDropped,
            )
        }
        Message::FilesDropped(result) => {
            match result {
                Ok(summary) => {
                    studio.status = Notice::success(summary.clone());
                    studio.push_log(summary);
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-drop-copy-failed",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
                    studio.push_log(studio.locale.tr_args(
                        "act-drop-copy-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                    ));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
