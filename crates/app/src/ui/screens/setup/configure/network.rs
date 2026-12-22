//! Network presets: the mode tabs, the bridge uplink picker and the
//! bridge-prerequisite callouts.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, tokens, widgets};
use crate::{Message, Studio};
use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, row};
use reims_core::prelude::NetworkMode;
use reims_platform::Level;

/// Whether port forwards can be offered in `mode`: hostfwd exists
/// only behind the NAT (user-net) listener, so bridge/off modes
/// disable every forward control with the `net-forwards-nat-only`
/// explanation beside them.
pub(crate) fn forwards_enabled(mode: NetworkMode) -> bool {
    matches!(mode, NetworkMode::Nat)
}

/// Whether `adapter` can be picked as a bridge uplink: a wired
/// adapter that is up — or a host bridge interface, whose operstate
/// on Linux reads `unknown` while it forwards fine. Wireless
/// adapters are rejected by the packetbridge MVP and down adapters
/// cannot carry traffic; the picker lists both disabled, with the
/// reason in the label.
pub(crate) fn uplink_eligible(adapter: &crate::host_facts::NetworkAdapterFact) -> bool {
    !adapter.wireless && (adapter.status.trim().eq_ignore_ascii_case("Up") || adapter.is_bridge)
}

/// The NAT | Bridge | Off segment shared by the wizard's network
/// presets and the dashboard network card. A pick is a
/// [`Message::SetVmNetworkMode`]: form-only in the wizard, persisted
/// at once on the dashboard.
pub(crate) fn network_mode_tabs<'a>(studio: &'a Studio) -> Ui<'a> {
    let tr = &studio.locale;
    widgets::enum_tabs(
        vec![
            tr.tr("net-mode-nat"),
            tr.tr("net-mode-bridge"),
            tr.tr("net-mode-off"),
        ],
        studio.form.network_mode,
        |index| match index {
            0 => NetworkMode::Nat,
            1 => NetworkMode::Bridge,
            _ => NetworkMode::Off,
        },
        Message::SetVmNetworkMode,
    )
}

/// The Linux TAP prerequisites missing on this host, named the way
/// the platform's `bridge-linux` finding names them: iproute2 (the
/// `ip` command), the `/dev/net/tun` device, and — when the Doctor
/// offers the `bridge-prepare` fix (no `reimsbr0` yet) — a bridge
/// interface. Pure over the three facts, so the callout's judgement
/// is testable without a host.
fn linux_bridge_missing_pieces(
    iproute2: bool,
    tun_device: bool,
    bridge_fix_offered: bool,
) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if !iproute2 {
        missing.push("iproute2 (ip command)");
    }
    if !tun_device {
        missing.push("/dev/net/tun device");
    }
    if bridge_fix_offered {
        missing.push("a bridge interface (the bridge-prepare fix creates reimsbr0)");
    }
    missing
}

/// Linux bridge-prerequisite probe, run once per process: the `ip` command
/// and the TUN device node do not appear between frames (installing them is
/// a Doctor fix, and the panel re-reads after the app restarts).
fn linux_prerequisites() -> reims_packetbridge::LinuxBridgePrerequisites {
    static CACHED: std::sync::OnceLock<reims_packetbridge::LinuxBridgePrerequisites> =
        std::sync::OnceLock::new();
    *CACHED.get_or_init(reims_packetbridge::linux_prerequisites)
}

/// The Linux bridge-prerequisite callout text, when Doctor has run
/// and a prerequisite is missing: the `bridge-linux` finding's own
/// localized sentence when that finding fired (it already names the
/// missing pieces and the remedy), else the composed
/// `net-bridge-linux-missing` sentence over the pieces missing right
/// now (`linux_prerequisites` probe + the offered `bridge-prepare`
/// fix) — the finding stays silent for a first bridge VM that no
/// stored config uses yet, which is exactly the wizard's case. `None`
/// off Linux, before any Doctor run, or when nothing is missing.
fn linux_bridge_callout_text(studio: &Studio) -> Option<String> {
    if reims_core::prelude::HostOs::current() != reims_core::prelude::HostOs::Linux
        || studio.doctor.ran_at.is_none()
    {
        return None;
    }
    if let Some(report) = &studio.doctor.report
        && let Some(finding) = report
            .findings
            .iter()
            .find(|finding| finding.code == "bridge-linux" && finding.level != Level::Ok)
    {
        return Some(crate::ui::doctor::localized_message(
            finding,
            &studio.locale.translator,
        ));
    }
    let bridge_fix_offered = studio
        .doctor
        .fixes
        .iter()
        .any(|fix| fix.code == "bridge-prepare" && !fix.done);
    let prerequisites = linux_prerequisites();
    let missing = linux_bridge_missing_pieces(
        prerequisites.iproute2,
        prerequisites.tun_device,
        bridge_fix_offered,
    );
    if missing.is_empty() {
        return None;
    }
    Some(studio.locale.tr_args(
        "net-bridge-linux-missing",
        &crate::i18n::make_args([("missing", crate::i18n::owned_arg(missing.join(", ")))]),
    ))
}

/// The bridge-mode section under the mode tabs: the capture-driver warning
/// when the capture stack is missing (Windows, after a Doctor run
/// said so), the Linux prerequisite warning under the same shape
/// (Linux, after a Doctor run), the uplink picker fed by that same
/// run's adapter list, and the one-line explanation of what
/// bridging does. Wireless and down adapters stay listed but
/// disabled, with the reason in their label; a host with no
/// enumerated adapters at all says so instead of showing an empty
/// picker.
pub(crate) fn bridge_section<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let capture_missing = reims_core::prelude::HostOs::current()
        == reims_core::prelude::HostOs::Windows
        && studio.doctor.ran_at.is_some()
        && !studio.doctor.capture_available;
    let linux_missing = linux_bridge_callout_text(studio);
    let mut rows: Vec<Ui<'a>> = Vec::new();
    if capture_missing {
        rows.push(t::callout(
            tr.tr("net-mode-bridge"),
            tr.tr("net-capture-missing"),
            "info",
        ));
        rows.push(t::secondary_icon(
            tr.tr("net-tap-install"),
            "download",
            (!studio.doctor.fix_busy).then(|| Message::ApplyDoctorFix(String::from("tap-windows"))),
        ));
    }
    // Direct TAP is the recommended uplink where available: it
    // installs silently and carries LAN traffic in the kernel.
    // Show the measured speedup next to the picker that selects it.
    let tap_uplink_selected = studio
        .form
        .network_uplink_guid
        .as_deref()
        .is_some_and(reims_packetbridge::is_tap_adapter_guid);
    if tap_uplink_selected {
        rows.push(t::muted(theme, tr.tr("net-tap-speed-note")));
    }
    if let Some(text) = &linux_missing {
        rows.push(t::callout(tr.tr("net-mode-bridge"), text.clone(), "info"));
    }
    if studio.doctor.network_adapters.is_empty() {
        if !capture_missing && linux_missing.is_none() {
            rows.push(t::muted(theme, tr.tr("net-uplink-none")));
        }
    } else {
        rows.push(uplink_picker(studio, capture_missing));
    }
    rows.push(t::muted(theme, tr.tr("net-mode-bridge-note")));
    column(rows).spacing(tokens::GAP_XS)._boxed()
}

/// The uplink adapter picker: every adapter the last Doctor run
/// enumerated, eligible ones selectable, the rest disabled with
/// their reason (wireless translation is not implemented in the
/// packetbridge MVP; a down adapter carries nothing). The selected
/// value is the picked adapter's `key` (the unbraced GUID on
/// Windows, the interface name on Linux — `resolve_by_key`
/// normalizes both at start); [`Message::SetVmNetworkUplink`]
/// resolves its snapshot name back from the same list.
fn uplink_picker<'a>(studio: &'a Studio, disabled: bool) -> Ui<'a> {
    let tr = &studio.locale;
    let mut select = shadcn_iced::select::select(
        studio.form.network_uplink_guid.clone(),
        Message::SetVmNetworkUplink,
    )
    .placeholder(tr.tr("net-uplink-pick"))
    .label(tr.tr("net-uplink-label"))
    .disabled(disabled);
    for adapter in &studio.doctor.network_adapters {
        let mut label = adapter.name.clone();
        if !adapter.speed.trim().is_empty() {
            label.push_str(&format!(" · {}", adapter.speed));
        }
        if adapter.wireless {
            label.push_str(&format!(" — {}", tr.tr("net-wireless-unsupported")));
        } else if !uplink_eligible(adapter) {
            label.push_str(&format!(" · {}", adapter.status));
        }
        select = if uplink_eligible(adapter) {
            select.option(adapter.key.clone(), label)
        } else {
            select.disabled_option(adapter.key.clone(), label)
        };
    }
    Ui::from(select)
}

/// Reachable guest services: the three preset forwards. SSH stays on this
/// host alone; file sharing and Screen Sharing bind every interface, so any
/// device on the host's network can reach them at the forwarded port.
pub(super) fn network_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mode = studio.form.network_mode;
    let forwards_on = forwards_enabled(mode);
    column![
        t::body(theme, tr.tr("net-mode-title")),
        network_mode_tabs(studio),
        format::maybe((mode == NetworkMode::Bridge).then(|| bridge_section(studio, theme))),
        format::maybe(
            (mode == NetworkMode::Off).then(|| t::muted(theme, tr.tr("net-mode-off-note")))
        ),
        format::maybe((!forwards_on).then(|| t::muted(theme, tr.tr("net-forwards-nat-only")))),
        t::hint(
            row![
                checkbox(studio.form.forward_ssh)
                    .label(tr.tr("cfg-fwd-ssh"))
                    .on_toggle_maybe(forwards_on.then_some(Message::ToggleSshForward)),
                t::badge(tr.tr("dash-scope-pc"), t::Tone::Info),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-fwd-ssh-tip"),
        ),
        t::hint(
            row![
                checkbox(studio.form.forward_smb)
                    .label(tr.tr("cfg-fwd-smb"))
                    .on_toggle_maybe(forwards_on.then_some(Message::ToggleSmbForward)),
                t::badge(tr.tr("dash-scope-net"), t::Tone::Warning),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-fwd-smb-tip"),
        ),
        t::hint(
            row![
                checkbox(studio.form.forward_screen_sharing)
                    .label(tr.tr("cfg-fwd-screen"))
                    .on_toggle_maybe(forwards_on.then_some(Message::ToggleScreenSharingForward)),
                t::badge(tr.tr("dash-scope-net"), t::Tone::Warning),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            tr.tr("cfg-fwd-screen-tip"),
        ),
        t::muted(theme, tr.tr("cfg-network-note")),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed()
}

#[cfg(test)]
mod tests {
    fn adapter(
        status: &str,
        wireless: bool,
        is_bridge: bool,
    ) -> crate::host_facts::NetworkAdapterFact {
        crate::host_facts::NetworkAdapterFact {
            key: String::from("12345678-9abc-def0-1122-334455667788"),
            guid: String::from("{12345678-9abc-def0-1122-334455667788}"),
            name: String::from("Ethernet"),
            status: String::from(status),
            speed: String::from("1 Gbps"),
            wireless,
            loopback: false,
            is_bridge,
        }
    }

    /// Only a wired, up adapter can be picked as a bridge uplink:
    /// wireless is rejected by the packetbridge MVP and a
    /// disconnected adapter carries nothing. A bridge interface is
    /// the exception — its operstate reads `unknown` on Linux while
    /// it forwards — so it stays pickable.
    #[test]
    fn uplink_eligibility_is_wired_and_up_only() {
        use super::uplink_eligible;

        assert!(uplink_eligible(&adapter("Up", false, false)));
        assert!(
            uplink_eligible(&adapter("up", false, false)),
            "status case varies"
        );
        assert!(
            uplink_eligible(&adapter("unknown", false, true)),
            "a bridge interface forwards despite the unknown operstate"
        );
        assert!(
            !uplink_eligible(&adapter("Up", true, false)),
            "wireless is disabled"
        );
        assert!(
            !uplink_eligible(&adapter("unknown", true, true)),
            "wireless stays disabled even when marked as a bridge"
        );
        assert!(
            !uplink_eligible(&adapter("Disconnected", false, false)),
            "a down adapter is disabled"
        );
        assert!(!uplink_eligible(&adapter("", false, false)));
    }

    /// The wizard's Linux bridge callout names exactly the pieces
    /// missing: iproute2, the tun device, and the bridge the
    /// `bridge-prepare` fix would create — nothing when all present.
    #[test]
    fn linux_bridge_missing_pieces_names_each_missing_prerequisite() {
        use super::linux_bridge_missing_pieces;

        assert!(linux_bridge_missing_pieces(true, true, false).is_empty());
        assert_eq!(
            linux_bridge_missing_pieces(false, true, false),
            ["iproute2 (ip command)"]
        );
        assert_eq!(
            linux_bridge_missing_pieces(true, false, false),
            ["/dev/net/tun device"]
        );
        assert_eq!(
            linux_bridge_missing_pieces(true, true, true),
            ["a bridge interface (the bridge-prepare fix creates reimsbr0)"]
        );
        assert_eq!(linux_bridge_missing_pieces(false, false, true).len(), 3);
    }

    /// Port forwards exist only behind the NAT listener: bridge and
    /// off disable them (the `net-forwards-nat-only` explanation
    /// rides beside the disabled controls).
    #[test]
    fn forwards_exist_only_under_nat() {
        use super::forwards_enabled;
        use reims_core::prelude::NetworkMode;

        assert!(forwards_enabled(NetworkMode::Nat));
        assert!(!forwards_enabled(NetworkMode::Bridge));
        assert!(!forwards_enabled(NetworkMode::Off));
    }
}
