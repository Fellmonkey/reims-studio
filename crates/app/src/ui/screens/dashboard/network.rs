//! Network editor: forwarded host ports and their reachable addresses.

use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row};
use iced::{Background, Length, Theme};
use shadcn_iced::tokens;

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

/// This host's primary LAN address, for showing where a forward that binds
/// every interface can be reached. A UDP socket's local address after
/// connecting (which sends nothing) is the route's source address; none
/// here means no route was found.
fn primary_lan_ipv4() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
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
    let lan_ip = primary_lan_ipv4();
    let mut rows: Vec<Ui<'a>> = vec![t::muted(theme, tr.tr("dash-net-title"))];
    if forwards.is_empty() {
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
                t::body(
                    theme,
                    tr.tr_args(
                        "dash-fwd-line",
                        &crate::i18n::make_args([
                            (
                                "label",
                                crate::i18n::owned_arg(forward_label(forward, &tr.translator,))
                            ),
                            ("addr", crate::i18n::owned_arg(reachable)),
                            ("port", crate::i18n::num_arg(u64::from(forward.guest_port))),
                        ]),
                    )
                ),
                t::secondary(scope, Message::CycleForwardBind(index)),
                t::secondary(tr.tr("dash-remove"), Message::RemoveForward(index)),
            ]
            .spacing(tokens::GAP_XS)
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
        if !forwards.contains(&preset) {
            preset_buttons.push(t::secondary(label, Message::AddPresetForward(kind)));
        }
    }
    if !preset_buttons.is_empty() {
        rows.push(row(preset_buttons).spacing(tokens::GAP_SM).wrap()._boxed());
    }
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
    rows.push(t::muted(theme, tr.tr("dash-net-note")));
    if forwards
        .iter()
        .any(|forward| forward.bind == ForwardBind::All)
    {
        rows.push(t::muted(theme, tr.tr("dash-net-firewall-note")));
    }
    t::inset_panel(theme, column(rows).spacing(tokens::GAP_XS))
}

/// One raised plaquette inside a recessed panel: the card surface with
/// the card border, so a configured forward reads as a thing of its own
/// sitting in the panel's groove instead of another line of text.
fn raised_row<'a>(theme: &'a Theme, content: Ui<'a>) -> Ui<'a> {
    let palette = tokens(theme).palette;
    container(content)
        .padding(iced::Padding {
            top: 6.0,
            bottom: 6.0,
            left: 10.0,
            right: 10.0,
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
