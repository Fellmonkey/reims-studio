//! Network editor: forwarded host ports and their reachable addresses.

use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row, text};
use iced::{Background, Length, Theme};
use shadcn_iced::tokens;

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

/// This host's primary LAN address, for showing where a forward that binds
/// every interface can be reached. A UDP socket's local address after
/// connecting (which sends nothing) is the route's source address; none
/// here means no route was found. Probed once per process: the address only
/// changes when the host's network does.
fn primary_lan_ipv4() -> Option<String> {
    static CACHED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
            socket.connect("8.8.8.8:80").ok()?;
            Some(socket.local_addr().ok()?.ip().to_string())
        })
        .clone()
}

/// The LAN address to show for `forwards`: only a forward bound to every
/// interface is reachable from the network, so only then is the address
/// probed at all.
fn lan_ip_for(
    forwards: &[reims_core::prelude::GuestForward],
    probe: impl FnOnce() -> Option<String>,
) -> Option<String> {
    forwards
        .iter()
        .any(|forward| forward.bind == reims_core::prelude::ForwardBind::All)
        .then(probe)
        .flatten()
}

/// The name a forward is shown under: the service it is one of the presets
/// for, or custom where the user made it.
fn forward_label(
    forward: &reims_core::prelude::GuestForward,
    tr: &crate::i18n::Translator,
) -> String {
    use reims_core::prelude::{ForwardBind, GuestForward};
    if *forward == GuestForward::ssh_loopback() {
        String::from("SSH")
    } else if *forward == GuestForward::smb_lan() {
        tr.format("dash-fwd-file-sharing")
    } else if *forward == GuestForward::screen_sharing_lan() {
        String::from("Screen Sharing")
    } else if forward.bind == ForwardBind::All {
        tr.format("dash-fwd-custom-net")
    } else {
        tr.format("dash-fwd-custom-pc")
    }
}

/// Forwarded host ports, editable: the configured forwards with what
/// reaches them, one-click presets not yet added, and a small form for a
/// custom one. Every edit saves the VM config at once and applies at the
/// next start (the stale-registration check re-registers then).
pub(super) fn network_editor<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    use reims_core::prelude::{ForwardBind, GuestForward};
    let forwards: Vec<GuestForward> = studio
        .vm_config
        .as_ref()
        .map(|config| config.forwards.clone())
        .unwrap_or_default();
    let tr = &studio.locale;
    let lan_ip = lan_ip_for(&forwards, primary_lan_ipv4);
    let mut rows: Vec<Ui<'a>> = vec![t::muted(theme, tr.tr("dash-net-title"))];
    // Network mode: the NAT | Bridge | Off segment shared with the
    // wizard, plus — under bridge — the uplink picker (fed by the
    // launch Doctor run's adapter list) and, while a bridge session
    // is live, its traffic counters. Every pick saves at once and
    // applies at the next start. The segment reads the form (seeded
    // from the saved config at boot), like the other editors here.
    let mode = studio.form.network_mode;
    let forwards_on = crate::ui::screens::setup::configure::forwards_enabled(mode);
    rows.push(t::body(theme, tr.tr("net-mode-title")));
    rows.push(crate::ui::screens::setup::configure::network_mode_tabs(
        studio,
    ));
    if matches!(mode, reims_core::prelude::NetworkMode::Bridge) {
        rows.push(crate::ui::screens::setup::configure::bridge_section(
            studio, theme,
        ));
        if let Some((sent, received, dropped, is_tap)) = crate::vm::bridge_stats(&studio.vm.name) {
            // Both sources have a real dropped-frame counter: the hub's
            // own count on the capture path, the TAP device's
            // `rx_dropped + tx_dropped` on Linux.
            let text = if is_tap {
                tr.tr_args(
                    "net-tap-stats",
                    &crate::i18n::make_args([
                        ("sent", crate::i18n::num_arg(sent)),
                        ("received", crate::i18n::num_arg(received)),
                        ("dropped", crate::i18n::num_arg(dropped)),
                    ]),
                )
            } else {
                tr.tr_args(
                    "net-bridge-stats",
                    &crate::i18n::make_args([
                        ("sent", crate::i18n::num_arg(sent)),
                        ("received", crate::i18n::num_arg(received)),
                        ("dropped", crate::i18n::num_arg(dropped)),
                    ]),
                )
            };
            rows.push(t::muted(theme, text));
        }
    }
    if matches!(mode, reims_core::prelude::NetworkMode::Off) {
        rows.push(t::muted(theme, tr.tr("net-mode-off-note")));
    }
    if !forwards_on {
        rows.push(t::muted(theme, tr.tr("net-forwards-nat-only")));
    }
    if forwards.is_empty() && forwards_on {
        rows.push(t::muted(theme, tr.tr("dash-net-none")));
    }
    for (index, forward) in forwards.iter().enumerate() {
        let reachable = match forward.bind {
            ForwardBind::Loopback => format!("127.0.0.1:{}", forward.host_port),
            ForwardBind::All => match &lan_ip {
                Some(ip) => format!("{ip}:{}", forward.host_port),
                None => format!("this PC:{}", forward.host_port),
            },
        };
        let scope = tr.tr(match forward.bind {
            ForwardBind::Loopback => "dash-scope-pc",
            ForwardBind::All => "dash-scope-net",
        });
        rows.push(raised_row(
            theme,
            row![
                text(tr.tr_args(
                    "dash-fwd-line",
                    &crate::i18n::make_args([
                        (
                            "label",
                            crate::i18n::owned_arg(forward_label(forward, &tr.translator))
                        ),
                        ("addr", crate::i18n::owned_arg(reachable)),
                        ("port", crate::i18n::num_arg(u64::from(forward.guest_port))),
                    ]),
                ))
                .size(14.0)
                .color(shadcn_iced::tokens(theme).palette.foreground),
                t::secondary_enabled(
                    scope,
                    forwards_on.then_some(Message::CycleForwardBind(index)),
                ),
                t::secondary_enabled(
                    tr.tr("dash-remove"),
                    forwards_on.then_some(Message::RemoveForward(index)),
                ),
            ]
            .spacing(tokens::GAP_XS)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        ));
    }
    let presets = [
        (0usize, tr.tr("dash-add-ssh"), GuestForward::ssh_loopback()),
        (1, tr.tr("dash-add-file-sharing"), GuestForward::smb_lan()),
        (
            2,
            tr.tr("dash-add-screen-sharing"),
            GuestForward::screen_sharing_lan(),
        ),
    ];
    let mut preset_buttons: Vec<Ui<'a>> = Vec::new();
    for (kind, label, preset) in presets {
        if forwards_on && !forwards.contains(&preset) {
            preset_buttons.push(t::secondary(label, Message::AddPresetForward(kind)));
        }
    }
    if !preset_buttons.is_empty() {
        rows.push(row(preset_buttons).spacing(tokens::GAP_SM).wrap()._boxed());
    }
    if forwards_on {
        rows.push(widgets::field(
            studio.locale.rtl(),
            tr.tr("dash-host-port"),
            &studio.bridge.forward_draft_host,
            "8080",
            Message::ForwardDraftHost,
        ));
        rows.push(widgets::field(
            studio.locale.rtl(),
            tr.tr("dash-guest-port"),
            &studio.bridge.forward_draft_guest,
            "80",
            Message::ForwardDraftGuest,
        ));
        rows.push(
            row![
                checkbox(studio.bridge.forward_draft_udp)
                    .label("UDP")
                    .on_toggle(Message::ForwardDraftUdp),
                checkbox(studio.bridge.forward_draft_all)
                    .label(tr.tr("dash-every-interface"))
                    .on_toggle(Message::ForwardDraftAll),
                t::secondary(tr.tr("dash-add-forward"), Message::AddForward),
            ]
            .spacing(tokens::GAP_SM)
            .wrap()
            ._boxed(),
        );
    }
    rows.push(t::muted(theme, tr.tr("dash-net-note")));
    if forwards
        .iter()
        .any(|forward| forward.bind == ForwardBind::All)
    {
        rows.push(t::muted(theme, tr.tr("dash-net-firewall-note")));
    }
    rows.push(t::divider());
    rows.push(dns_editor(studio, theme));
    t::inset_panel(theme, column(rows).spacing(tokens::GAP_XS))
}

/// One raised plaquette inside a recessed panel: the card surface with
/// the card border, so a configured forward reads as a thing of its own
/// sitting in the panel's groove instead of another line of text.
fn raised_row<'a>(theme: &'a Theme, content: Ui<'a>) -> Ui<'a> {
    let palette = tokens(theme).palette;
    container(content)
        .padding(iced::Padding {
            top: tokens::GAP_XS,
            bottom: tokens::GAP_XS,
            left: tokens::GAP_MD,
            right: tokens::GAP_MD,
        })
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.card)),
            border: iced::Border {
                color: palette.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        ._boxed()
}

/// What the DNS status badge shows, judged from the saved mode and the
/// guest agent's last report (`dns_active`/`dns_stale` — derived fresh
/// per render like the guest-agent badge, never stored).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DnsStatus {
    /// Host DNS is on and the guest proxy daemon is active.
    Active,
    /// The daemon runs but is stale: re-apply to freshen it.
    Stale,
    /// The mode is on but the daemon has not reported active (yet).
    Pending,
    /// The mode is off and the daemon is not active: at rest.
    Off,
    /// The mode is off in the config but the guest daemon still runs:
    /// it outlived the setting until the disable script runs there.
    StillActive,
}

fn dns_status(mode: reims_core::contracts::DnsMode, guest: crate::GuestDnsState) -> DnsStatus {
    use reims_core::contracts::DnsMode;
    if guest.active && matches!(mode, DnsMode::Off) {
        DnsStatus::StillActive
    } else if guest.active && guest.stale {
        DnsStatus::Stale
    } else if guest.active {
        DnsStatus::Active
    } else if matches!(mode, DnsMode::Off) {
        DnsStatus::Off
    } else {
        DnsStatus::Pending
    }
}

/// Host DNS: how the guest's questions are answered on this host. The
/// mode segment and the DoH endpoint save into `vm.toml` at once (and
/// retune the running bridge); the badge reads the guest daemon's last
/// report, with copyable guest commands where the guest side needs a
/// manual step (apply / disable scripts from the share).
fn dns_editor<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    use reims_core::contracts::{DEFAULT_DOH_ENDPOINT, DnsMode};
    let tr = &studio.locale;
    let config = crate::current_dns_config(studio);
    let guest = crate::guest_dns_state(studio.bridge.network_report.as_deref());
    let status = dns_status(config.mode, guest);
    let (badge_key, badge_tone) = match status {
        DnsStatus::Active => ("dash-dns-badge-active", t::Tone::Success),
        DnsStatus::Stale | DnsStatus::StillActive => ("dash-dns-badge-stale", t::Tone::Warning),
        DnsStatus::Pending => ("dash-dns-badge-pending", t::Tone::Info),
        DnsStatus::Off => ("dash-dns-badge-off", t::Tone::Info),
    };
    let badge_label = if matches!(status, DnsStatus::StillActive) {
        tr.tr("dash-dns-badge-still-active")
    } else {
        tr.tr(badge_key)
    };
    let hint_key = match status {
        DnsStatus::Active => None,
        DnsStatus::Stale => Some("dash-dns-stale-hint"),
        DnsStatus::StillActive => Some("dash-dns-still-active-hint"),
        DnsStatus::Pending => Some("dash-dns-pending-hint"),
        DnsStatus::Off => Some("dash-dns-off-hint"),
    };
    let mut rows: Vec<Ui<'a>> = vec![
        t::muted(theme, tr.tr("dash-dns-title")),
        row![
            t::badge(badge_label, badge_tone),
            widgets::enum_tabs(
                vec![
                    tr.tr("dash-dns-mode-off"),
                    tr.tr("dash-dns-mode-system"),
                    tr.tr("dash-dns-mode-doh"),
                ],
                config.mode,
                |index| match index {
                    0 => DnsMode::Off,
                    1 => DnsMode::System,
                    _ => DnsMode::Doh,
                },
                Message::SetDnsMode,
            ),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        ._boxed(),
    ];
    if let Some(hint) = hint_key {
        rows.push(t::muted(theme, tr.tr(hint)));
    }
    if matches!(config.mode, DnsMode::Doh) {
        rows.push(widgets::field(
            studio.locale.rtl(),
            tr.tr("dash-dns-endpoint"),
            &studio.bridge.dns_endpoint_draft,
            DEFAULT_DOH_ENDPOINT,
            Message::EditDnsEndpoint,
        ));
        let presets = [
            ("dash-dns-preset-cloudflare", DEFAULT_DOH_ENDPOINT),
            ("dash-dns-preset-google", "https://dns.google/dns-query"),
            ("dash-dns-preset-alidns", "https://dns.alidns.com/dns-query"),
            ("dash-dns-preset-custom", ""),
        ];
        let mut preset_buttons: Vec<Ui<'a>> = Vec::new();
        for (label_key, url) in presets {
            preset_buttons.push(t::secondary(
                tr.tr(label_key),
                Message::EditDnsEndpoint(String::from(url)),
            ));
        }
        rows.push(row(preset_buttons).spacing(tokens::GAP_XS).wrap()._boxed());
        rows.push(
            row![
                t::primary(tr.tr("dash-dns-save-endpoint"), Message::SaveDnsEndpoint),
                t::secondary_enabled(
                    tr.tr("dash-dns-test"),
                    (!studio.bridge.dns_test_pending).then_some(Message::TestDnsLookup),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap()
            ._boxed(),
        );
    } else {
        rows.push(
            row![t::secondary_enabled(
                tr.tr("dash-dns-test"),
                (!studio.bridge.dns_test_pending).then_some(Message::TestDnsLookup),
            )]
            .spacing(tokens::GAP_SM)
            .wrap()
            ._boxed(),
        );
    }
    // The guest-side manual step, as a copyable command (the share
    // scripts): apply when the daemon is pending or stale, disable
    // when it outlived an "off" here.
    let guest_command = match status {
        DnsStatus::StillActive => Some((
            "sudo sh ~/ReimsShare/disable-dns.sh",
            "dash-dns-copy-disable",
        )),
        DnsStatus::Pending | DnsStatus::Stale => {
            Some(("sudo sh ~/ReimsShare/apply-dns.sh", "dash-dns-copy-apply"))
        }
        DnsStatus::Active | DnsStatus::Off => None,
    };
    if let Some((command, copy_key)) = guest_command {
        rows.push(t::code(theme, command));
        rows.push(
            row![t::secondary(
                tr.tr(copy_key),
                Message::CopyText(String::from(command)),
            )]
            .spacing(tokens::GAP_SM)
            .wrap()
            ._boxed(),
        );
    }
    column(rows).spacing(tokens::GAP_XS)._boxed()
}

#[cfg(test)]
mod dns_tests {
    use super::{DnsStatus, dns_status};
    use crate::GuestDnsState;
    use reims_core::contracts::DnsMode;

    fn guest(active: bool, stale: bool) -> GuestDnsState {
        GuestDnsState { active, stale }
    }

    #[test]
    fn dns_status_covers_active_stale_pending_off_and_still_active() {
        // On + active daemon: active, or stale when the report says so.
        assert_eq!(
            dns_status(DnsMode::System, guest(true, false)),
            DnsStatus::Active
        );
        assert_eq!(
            dns_status(DnsMode::Doh, guest(true, true)),
            DnsStatus::Stale
        );
        // On + nothing reported active yet: pending.
        assert_eq!(
            dns_status(DnsMode::System, guest(false, false)),
            DnsStatus::Pending
        );
        assert_eq!(
            dns_status(DnsMode::Doh, guest(false, true)),
            DnsStatus::Pending,
            "a stale flag without an active daemon is still just pending"
        );
        // Off + daemon still alive: still-active wins over stale.
        assert_eq!(
            dns_status(DnsMode::Off, guest(true, false)),
            DnsStatus::StillActive
        );
        assert_eq!(
            dns_status(DnsMode::Off, guest(true, true)),
            DnsStatus::StillActive
        );
        // Off + nothing alive: at rest.
        assert_eq!(
            dns_status(DnsMode::Off, guest(false, false)),
            DnsStatus::Off
        );
    }

    /// The route probe runs only when a forward binds every interface: a
    /// loopback-only forward list never pays for it.
    #[test]
    fn the_lan_address_is_probed_only_for_all_interface_forwards() {
        use super::lan_ip_for;
        use reims_core::prelude::GuestForward;

        let mut probes = 0;
        let loopback_only = lan_ip_for(&[GuestForward::ssh_loopback()], || {
            probes += 1;
            Some(String::from("192.168.1.5"))
        });
        assert_eq!(loopback_only, None);
        assert_eq!(probes, 0, "no all-interface forward needs no probe");

        let all = lan_ip_for(&[GuestForward::smb_lan()], || {
            probes += 1;
            Some(String::from("192.168.1.5"))
        });
        assert_eq!(all.as_deref(), Some("192.168.1.5"));
        assert_eq!(probes, 1);
    }
}
