//! Guest tools card: shared folder, clipboard bootstrap and bridge address.

use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{column, row};

use super::network::network_editor;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, tokens, widgets};
use crate::{Message, Studio};

/// Shared folder, clipboard bootstrap and bridge address: the tools a user
/// actually reaches for while macOS is running.
pub(super) fn guest_tools<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let share = studio.portable_root.join("share").display().to_string();
    let incoming = studio
        .portable_root
        .join("share")
        .join("incoming")
        .display()
        .to_string();
    let bridge_port = studio.form.bridge_port.trim();
    let served_port = studio.bridge.served_port.map(|port| port.to_string());
    let bridge_url = format::bridge_base_url(
        studio
            .bridge
            .served_bootstrap_host
            .unwrap_or_else(|| crate::constants::bridge_host(studio.form.network_mode)),
        served_port.as_deref().unwrap_or(bridge_port),
    );
    let dav_url = format!("{bridge_url}/dav");
    let bootstrap = bootstrap_command(studio);
    let tr = &studio.locale;
    // The per-VM switch: off stops serving the tools payload and every
    // update, and the card hides the bootstrap/reinstall actions (nothing
    // is uninstalled in the guest - the existing agent keeps working).
    let guest_tools = studio.form.guest_tools;
    let (bridge_state, bridge_tone) = if studio.vm.launched && studio.bridge.healthy {
        (tr.tr("dash-bridge-running"), t::Tone::Success)
    } else if studio.vm.launched {
        (tr.tr("dash-bridge-unreachable"), t::Tone::Warning)
    } else {
        (tr.tr("dash-bridge-starts"), t::Tone::Info)
    };
    // Clipboard block: what sync needs from the guest, stated plainly.
    // The agent proves itself by pushing guest-originated text
    // (`agent_active`); until then the one-time Terminal setup is shown.
    // A disabled policy replaces the setup badge entirely, and the
    // summary line (direction, kinds, bridge counters when read)
    // always shows what the policy currently allows.
    let policy = crate::current_clipboard_policy(studio);
    let mut summary_detail = tr.tr(match policy.direction {
        reims_core::prelude::ClipboardDirection::Bidirectional => {
            "cfg-clipboard-direction-bidirectional"
        }
        reims_core::prelude::ClipboardDirection::HostToGuest => {
            "cfg-clipboard-direction-host-to-guest"
        }
        reims_core::prelude::ClipboardDirection::GuestToHost => {
            "cfg-clipboard-direction-guest-to-host"
        }
    });
    let mut kinds: Vec<String> = Vec::new();
    if policy.sync_text {
        kinds.push(tr.tr("cfg-clipboard-text"));
    }
    if policy.sync_files {
        kinds.push(tr.tr("cfg-clipboard-files"));
    }
    if policy.sync_images {
        kinds.push(tr.tr("cfg-clipboard-images"));
    }
    if !kinds.is_empty() {
        summary_detail.push_str(" · ");
        summary_detail.push_str(&kinds.join(", "));
    }
    if let Some(stats) = studio.bridge.clipboard_stats {
        summary_detail.push_str(&format!(
            " · H→G {} · G→H {}",
            stats.host_to_guest_total(),
            stats.guest_to_host_total()
        ));
    }
    let clipboard_summary: Ui<'a> = t::muted(
        theme,
        tr.tr_args(
            "dash-clip-summary",
            &crate::i18n::make_args([("detail", crate::i18n::owned_arg(summary_detail))]),
        ),
    );
    let clipboard_status: Ui<'a> = if !policy.enabled {
        column![
            t::badge(tr.tr("dash-clip-off"), t::Tone::Warning),
            clipboard_summary,
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else if studio.bridge.agent_active {
        column![
            row![
                t::badge(tr.tr("dash-clip-active"), t::Tone::Success),
                t::muted_inline(theme, tr.tr("dash-clip-active-hint")),
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            ._boxed(),
            clipboard_summary,
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else if studio.vm.launched && studio.bridge.healthy {
        column![
            t::badge(tr.tr("dash-clip-needs-setup"), t::Tone::Warning),
            t::muted(theme, tr.tr("dash-clip-setup-hint")),
            clipboard_summary,
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else {
        column![
            t::muted(theme, tr.tr("dash-clip-stopped-hint")),
            clipboard_summary,
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    };
    // IME bridge states, plainly: active (hook intercepting), on but
    // the guest agent cannot receive yet, or off with an active
    // agent the hint is worth showing to (one line, only then). The
    // IME hook is a Windows host feature, so none of its badges or
    // hints render anywhere else.
    let ime_supported = reims_platform::IME_BRIDGE_SUPPORTED;
    let ime_active = ime_supported
        && studio.form.ime_bridge
        && studio
            .bridge
            .ime_hook
            .as_ref()
            .is_some_and(|hook| hook.is_active());
    let ime_needs_agent = ime_supported
        && studio.form.ime_bridge
        && studio.vm.launched
        && !studio.bridge.agent_active;
    let ime_hint = ime_supported
        && !studio.form.ime_bridge
        && studio.vm.launched
        && studio.bridge.agent_active;
    // Guest-agent currency, derived from the last network report every
    // render: an outdated/legacy install badges with a reinstall button
    // beside it, a current or unknown agent shows nothing. After a
    // reinstall the badge clears itself when the new agent's report
    // arrives — there is no stored state to reset.
    let agent_state = crate::guest_agent_state(
        studio.bridge.network_report.as_deref(),
        crate::vm::GUEST_AGENT_EXPECTED_VERSION,
    );
    let agent_badge = guest_tools
        .then(|| {
            format::guest_agent_badge(
                &agent_state,
                crate::vm::GUEST_AGENT_EXPECTED_VERSION,
                &tr.translator,
            )
        })
        .flatten();
    let network = network_editor(studio, theme);
    let body: Ui<'a> = column![
        row![
            t::badge(bridge_state, bridge_tone),
            t::muted_inline(theme, tr.tr("dash-tools-intro")),
        ]
        .spacing(tokens::GAP_XS)
        .wrap(),
        format::maybe((!guest_tools).then(|| {
            column![
                t::badge(tr.tr("dash-guest-tools-off"), t::Tone::Warning),
                t::muted(theme, tr.tr("dash-guest-tools-off-hint")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed()
        })),
        t::muted(theme, tr.tr("dash-tools-clipboard")),
        clipboard_status,
        format::maybe(agent_badge.map(|(text, tone)| {
            row![
                t::badge(text, tone),
                t::secondary_enabled(
                    tr.tr("dash-agent-reinstall"),
                    studio.vm.launched.then_some(Message::ReinstallGuestAgent),
                ),
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            ._boxed()
        })),
        format::maybe(ime_active.then(|| {
            row![
                t::badge(tr.tr("dash-ime-active"), t::Tone::Success),
                t::muted_inline(theme, tr.tr("dash-ime-active-hint")),
            ]
            .spacing(tokens::GAP_XS)
            .wrap()
            ._boxed()
        })),
        format::maybe(
            ime_needs_agent.then(|| { t::badge(tr.tr("dash-ime-needs-agent"), t::Tone::Warning) })
        ),
        format::maybe(ime_hint.then(|| t::muted(theme, tr.tr("dash-ime-hint"))),),
        format::maybe(
            bootstrap
                .as_ref()
                .map(|command| t::code(theme, command.clone()))
        ),
        format::maybe(bootstrap.as_ref().map(|command| {
            row![t::secondary(
                tr.tr("dash-copy-command"),
                Message::CopyText(command.clone())
            )]
            .spacing(tokens::GAP_SM)
            .wrap()
            ._boxed()
        })),
        network,
        format::maybe(studio.bridge.network_report.as_ref().map(|report| {
            let lines = report.trim().replace('\n', " · ");
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-guest-network"),
                lines,
            )
        })),
        format::maybe(studio.bridge.guest_activity.as_ref().and_then(|activity| {
            if activity.frontmost_app.is_none() && activity.window_count.is_none() {
                return None;
            }
            Some(
                column![
                    format::maybe(activity.frontmost_app.as_ref().map(|app| {
                        widgets::kv(
                            theme,
                            studio.locale.rtl(),
                            tr.tr("dash-kv-frontmost"),
                            app.clone(),
                        )
                    })),
                    format::maybe(activity.window_count.map(|count| {
                        widgets::kv(
                            theme,
                            studio.locale.rtl(),
                            tr.tr("dash-kv-guest-windows"),
                            count.to_string(),
                        )
                    })),
                ]
                .spacing(tokens::GAP_XS)
                ._boxed(),
            )
        })),
        t::divider(),
        t::muted(theme, tr.tr("dash-tools-share-title")),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-kv-on-this-pc"),
            share.clone()
        ),
        t::muted(theme, tr.tr("dash-share-mount-note")),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-kv-incoming"),
            incoming.clone()
        ),
        t::muted(theme, tr.tr("dash-share-incoming-note")),
        row![
            t::secondary(tr.tr("dash-open-share"), Message::OpenPath(share)),
            t::secondary(tr.tr("dash-open-incoming"), Message::OpenPath(incoming)),
        ]
        .spacing(tokens::GAP_SM)
        .wrap(),
        row![
            t::secondary_enabled(
                tr.tr("dash-send-to-guest"),
                (studio.vm.launched
                    && studio.bridge.agent_active
                    && policy.allows_host_to_guest(reims_core::prelude::ClipKind::Files)
                    && studio.bridge.frontmost_paste.is_none()
                    && !studio.bridge.frontmost_write_pending)
                    .then_some(Message::SendIncomingToGuest),
            ),
            t::secondary_enabled(
                tr.tr("dash-send-to-guest-picker"),
                (studio.vm.launched
                    && studio.bridge.agent_active
                    && policy.allows_host_to_guest(reims_core::prelude::ClipKind::Files)
                    && studio.bridge.frontmost_paste.is_none()
                    && !studio.bridge.frontmost_write_pending)
                    .then_some(Message::PickFilesForGuest),
            ),
        ]
        .spacing(tokens::GAP_SM)
        .wrap(),
        widgets::kv(
            theme,
            studio.locale.rtl(),
            tr.tr("dash-kv-guest-url"),
            bridge_url
        ),
        t::muted(theme, tr.tr("dash-bridge-portal-note")),
        widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-dav"), dav_url),
        t::muted(theme, tr.tr("dash-dav-note")),
    ]
    .spacing(tokens::GAP_SM)
    ._boxed();
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-tools-eyebrow"),
        tr.tr("dash-tools-title"),
        "",
        body,
    )
}

/// The bootstrap command the dashboard may show. Gated only by the guest
/// tools switch and the absence of an active agent — the clipboard policy
/// never hides it — and always aimed at the bridge actually running so a
/// pending port or network-mode change cannot render a command the live
/// bridge rejects.
pub(crate) fn bootstrap_command(studio: &Studio) -> Option<String> {
    if !studio.form.guest_tools || studio.bridge.agent_active {
        return None;
    }
    let host = studio
        .bridge
        .served_bootstrap_host
        .unwrap_or_else(|| crate::constants::bridge_host(studio.form.network_mode));
    let port = studio.bridge.served_port.map(|port| port.to_string());
    let url = format::bridge_base_url(
        host,
        port.as_deref()
            .unwrap_or_else(|| studio.form.bridge_port.trim()),
    );
    Some(match crate::bridge::bridge_install_secret(studio) {
        Some(secret) => format!("curl -fsS {url}/bootstrap?secret={secret} | sh"),
        None => format!("curl -fsS {url}/bootstrap | sh"),
    })
}

#[cfg(test)]
mod tests {
    use super::bootstrap_command;

    /// The manual bootstrap command is shown whenever guest tools are on and
    /// no agent is active, even with `[clipboard] enabled=false` (matching the
    /// Setup install step and the CLI's guest diagnostics).
    #[test]
    fn dashboard_shows_bootstrap_with_clipboard_disabled() {
        let (_dir, mut studio) = crate::test_support::test_studio();
        studio.form.guest_tools = true;
        studio.form.clipboard.enabled = false;
        studio.bridge.agent_active = false;
        let command = bootstrap_command(&studio).expect("bootstrap is available");
        assert!(command.contains("/bootstrap"), "{command}");
        studio.form.guest_tools = false;
        assert_eq!(bootstrap_command(&studio), None);
        studio.form.guest_tools = true;
        studio.bridge.agent_active = true;
        assert_eq!(bootstrap_command(&studio), None);
    }

    /// A saved port or network-mode change does not make the dashboard render
    /// a command against the new port while the live bridge still listens on
    /// the old one.
    #[test]
    fn dashboard_bootstrap_follows_the_running_bridge_after_a_port_change() {
        let (_dir, mut studio) = crate::test_support::test_studio();
        studio.vm.name = String::from("vm1");
        studio.form.guest_tools = true;
        studio.form.bridge_port = String::from("9090");
        studio.bridge.served_port = Some(8080);
        studio.bridge.served_bootstrap_host = Some("10.0.2.2");
        studio.bridge.install_secret = Some((String::from("vm1"), String::from("secret")));
        let command = bootstrap_command(&studio).expect("bootstrap");
        assert!(
            command.contains("http://10.0.2.2:8080/bootstrap?secret=secret"),
            "{command}"
        );
        assert!(!command.contains("9090"), "{command}");
    }
}
