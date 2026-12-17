//! Configure step: macOS version, installer source and VM sizing.
//!
//! The recommended values come from the last Doctor run: the RAM slider is
//! bounded by the host's free memory and the vCPU slider by its logical
//! processors. When Doctor has not run yet (or a probe failed), conservative
//! defaults stand in so the step still works.

use crate::state::LocaleState;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{format, tokens, widgets};
use crate::{Field, InstallerKind, Message, Studio, catalog, selected};
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row, slider, text};
use iced::{Background, Border, Length, Theme};
use reims_core::contracts::Resolution;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::KeymapPreset;
use reims_core::prelude::NetworkMode;
use reims_core::prelude::{SHAPE_STEP_MAX, nearest_shape, reduced_ratio, shape_step};
use reims_platform::Level;

/// Minimum guest RAM, in MiB; below this macOS refuses to feel usable.
const MIN_RAM_MIB: u64 = 2048;
/// Headroom kept for the host when the RAM slider hits its maximum.
const RAM_HEADROOM_MIB: u64 = 2048;
/// Recommended guest RAM: macOS stays comfortable at 8 GiB with headroom.
const RECOMMENDED_RAM_MIB: u64 = 8 * 1024;
/// Share of the available memory recommended when the host has under 8 GiB.
const LOW_MEMORY_NUMERATOR: u64 = 3;
const LOW_MEMORY_DENOMINATOR: u64 = 4;
/// Standard vCPU recommendation cap, in physical cores.
const RECOMMENDED_VCPUS_CAP: usize = 8;
/// Fallback logical processors when no Doctor probe ran yet.
const FALLBACK_LOGICAL_CPUS: usize = 4;
/// Fallback physical cores when no Doctor probe ran yet.
const FALLBACK_PHYSICAL_CPUS: usize = 2;
/// Fallback free host memory when no Doctor probe ran yet.
const FALLBACK_AVAILABLE_MIB: u64 = 16 * 1024;
/// Minimum system disk size, in GiB (the contract's `DISK_SIZE_GIB_RANGE` start).
const MIN_DISK_SIZE_GIB: u64 = 32;
/// Recommended system disk size for a new VM, in GiB (the contract default).
const RECOMMENDED_DISK_SIZE_GIB: u64 = 128;
/// Free-space floor/assumption for the disk slider, in GiB: the slider top is
/// at least this even when the portable volume reports less (a thin qcow2
/// needs little host space up front), and it stands in when no volume free
/// space has been sampled yet.
const FALLBACK_FREE_DISK_GIB: u64 = 512;
/// Top of the disk slider, in GiB; larger sizes stay available in the
/// contract but are not offered as slider stops.
const DISK_SLIDER_MAX_GIB: u64 = 4096;
/// Disk slider step, in GiB.
const DISK_SLIDER_STEP_GIB: f32 = 32.0;
const GIB_BYTES: u64 = 1024 * 1024 * 1024;

/// Standard guest resolutions, newest first in display order. Shared by
/// the Configure picker and the Settings VM card's resolution picker.
pub(crate) const RESOLUTIONS: [&str; 5] = [
    "3840x2160",
    "2560x1440",
    "1920x1080",
    "1366x768",
    "1280x720",
];

const DEFAULT_RESOLUTION: &str = "1920x1080";

/// Renders the guest configuration card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let engine = selected(studio);
    let macos_select = macos_select(studio, engine, theme);
    let kind_labels = vec![
        tr.tr("cfg-kind-online"),
        tr.tr("cfg-kind-offline"),
        tr.tr("cfg-kind-custom"),
        tr.tr("cfg-kind-existing"),
    ];
    let installer_tabs = widgets::enum_tabs(
        kind_labels,
        studio.installer.kind,
        |index| match index {
            0 => InstallerKind::Online,
            1 => InstallerKind::Offline,
            2 => InstallerKind::Custom,
            _ => InstallerKind::ExistingDisk,
        },
        Message::InstallerKind,
    );
    // An existing disk asks for no macOS version and sizes no new disk:
    // both rows hide (the import source and its note take their place).
    let existing_disk = studio.installer.kind == InstallerKind::ExistingDisk;
    let ram = ram_slider(studio, theme);
    let cpus = cpu_slider(studio, theme);
    let disk = disk_slider(studio, theme);
    let resolution = resolution_picker(studio, theme);
    let display = display_presets(studio, theme);
    let network = network_presets(studio, theme);
    let guest = guest_presets(studio, theme);

    // System: VM identity, macOS version and what feeds the installer.
    let mut system_fields: Vec<Ui<'a>> = vec![field(
        rtl,
        tr.tr("cfg-name"),
        &studio.vm_name,
        tr.tr("cfg-name-placeholder"),
        |value| Message::Edit(Field::VmName, value),
    )];
    if !existing_disk {
        system_fields.push(
            column![t::body(theme, tr.tr("cfg-version-question")), macos_select,]
                .spacing(tokens::GAP_XS)
                ._boxed(),
        );
    }
    system_fields.push(t::body(theme, tr.tr("cfg-installer-source")));
    system_fields.push(installer_tabs);
    system_fields.push(t::muted(
        theme,
        match studio.installer.kind {
            InstallerKind::Online => tr.tr("cfg-online-note"),
            InstallerKind::Offline => tr.tr_args(
                "cfg-offline-note",
                &crate::i18n::make_args([(
                    "version",
                    crate::i18n::str_arg(&studio.form.macos_version),
                )]),
            ),
            InstallerKind::Custom => tr.tr("cfg-custom-note"),
            InstallerKind::ExistingDisk => tr.tr("cfg-existing-note"),
        },
    ));
    if existing_disk {
        system_fields.push(display_row(
            checkbox(studio.form.raw_disk_passthrough)
                .label(tr.tr("cfg-raw-disk-toggle"))
                .on_toggle(Message::ToggleRawDiskPassthrough)
                ._boxed(),
            tr.tr("cfg-raw-disk-tip"),
        ));
        if studio.form.raw_disk_passthrough {
            system_fields.push(raw_disk_fields(studio, theme));
        }
    }
    if studio.installer.kind == InstallerKind::Custom
        || (existing_disk && !studio.form.raw_disk_passthrough)
    {
        system_fields.push(
            row![
                container(field(
                    rtl,
                    tr.tr(if existing_disk {
                        "cfg-existing-path"
                    } else {
                        "cfg-image-path"
                    }),
                    &studio.installer.source,
                    if existing_disk {
                        tr.tr("cfg-existing-path-placeholder")
                    } else {
                        tr.tr("cfg-image-path-placeholder")
                    },
                    |value| Message::Edit(Field::InstallerSource, value),
                ))
                .width(Length::Fill),
                t::secondary(tr.tr("cfg-image-browse"), Message::PickInstallerImage),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
        );
    }
    let system = section(
        theme,
        rtl,
        tr.tr("cfg-system-title"),
        column(system_fields).spacing(tokens::GAP_SM)._boxed(),
    );

    // Hardware: the sizing sliders plus extended L2.
    let mut hardware_fields: Vec<Ui<'a>> = vec![ram, cpus];
    if !existing_disk {
        hardware_fields.push(disk);
    }
    hardware_fields.push(display_row(
        checkbox(studio.form.disk_extended_l2)
            .label(tr.tr("cfg-disk-extended-l2"))
            .on_toggle(Message::ToggleExtendedL2)
            ._boxed(),
        tr.tr("cfg-disk-extended-l2-tip"),
    ));
    let hardware = section(
        theme,
        rtl,
        tr.tr("cfg-hardware-title"),
        column(hardware_fields).spacing(tokens::GAP_MD)._boxed(),
    );

    let display_section = section(
        theme,
        rtl,
        tr.tr("cfg-display-title"),
        column![resolution, display]
            .spacing(tokens::GAP_MD)
            .width(Length::Fill)
            ._boxed(),
    );
    let network_section = section(theme, rtl, tr.tr("cfg-network-title"), network);
    let guest_section = section(theme, rtl, tr.tr("cfg-guest-title"), guest);
    let keymap_section = section(
        theme,
        rtl,
        tr.tr("cfg-keymap-title"),
        column![
            widgets::enum_tabs(
                vec![tr.tr("cfg-keymap-raw"), tr.tr("cfg-keymap-mac")],
                match studio.form.keymap.preset() {
                    KeymapPreset::Mac => KeymapPreset::Mac,
                    _ => KeymapPreset::Raw,
                },
                |index| match index {
                    0 => KeymapPreset::Raw,
                    _ => KeymapPreset::Mac,
                },
                Message::SetKeymapPreset,
            ),
            t::muted(theme, tr.tr("cfg-keymap-note")),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed(),
    );

    let mut sections: Vec<Ui<'a>> = Vec::new();
    if studio.form.vm_created {
        sections.push(recovery_panel(theme, tr));
    }
    sections.extend([
        system,
        hardware,
        display_section,
        network_section,
        guest_section,
        keymap_section,
    ]);
    let mut body_items: Vec<Ui<'a>> = Vec::new();
    for (index, section) in sections.into_iter().enumerate() {
        if index > 0 {
            body_items.push(t::divider());
        }
        body_items.push(section);
    }
    t::card_headed(
        rtl,
        tr.tr("cfg-eyebrow"),
        tr.tr("cfg-title"),
        tr.tr("cfg-meta"),
        // Scrollable like the Doctor step: the full form (network and
        // display presets included) outgrows the wizard body at the
        // default window size, and the bottom rows must stay reachable.
        t::scroll_box_dir(rtl, column(body_items).spacing(tokens::GAP_LG)),
    )
}

/// One form section: a short primary rule beside the heading, then the
/// group's fields. RTL mirrors the rule to the reading-start side.
fn section<'a>(theme: &Theme, rtl: bool, title: String, content: Ui<'a>) -> Ui<'a> {
    let palette = shadcn_iced::tokens(theme).palette;
    let rule: Ui<'a> = container(text(""))
        .width(Length::Fixed(3.0))
        .height(Length::Fixed(14.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.primary)),
            border: Border {
                radius: 2.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        ._boxed();
    let label: Ui<'a> = text(title)
        .size(15.0)
        .color(palette.foreground)
        .width(Length::Fill)
        ._boxed();
    let heading_parts: Vec<Ui<'a>> = if rtl {
        vec![label, rule]
    } else {
        vec![rule, label]
    };
    column![
        row(heading_parts)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
        content,
    ]
    .spacing(tokens::GAP_SM)
    .width(Length::Fill)
    ._boxed()
}

/// The post-creation Recovery checklist, set apart as a callout so it reads
/// as the next thing to do once the VM exists rather than one more option.
fn recovery_panel<'a>(theme: &Theme, tr: &LocaleState) -> Ui<'a> {
    let palette = shadcn_iced::tokens(theme).palette;
    container(
        column![
            t::body(theme, tr.tr("cfg-created-title")),
            text(tr.tr("recovery-steps"))
                .size(13.0)
                .color(palette.foreground)
                .width(Length::Fill)
                ._boxed(),
            t::muted(theme, tr.tr("recovery-note")),
        ]
        .spacing(tokens::GAP_XS)
        .width(Length::Fill),
    )
    .padding(tokens::GAP_MD)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.muted)),
        border: Border {
            color: palette.primary,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    ._boxed()
}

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
    let prerequisites = reims_packetbridge::linux_prerequisites();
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
fn network_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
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

/// Guest extras: automatic guest tools, the unattended installer and the
/// first-boot account provisioning. Grouped apart from networking so the
/// network section stays about reachability.
fn guest_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = studio.locale.rtl();
    let existing_disk = studio.installer.kind == InstallerKind::ExistingDisk;
    let mut rows: Vec<Ui<'a>> = vec![t::hint(
        row![
            checkbox(studio.form.auto_guest_setup)
                .label(tr.tr("cfg-auto-tools"))
                .on_toggle(Message::ToggleAutoGuestSetup),
            t::badge(tr.tr("cfg-recommended-badge"), t::Tone::Success),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap(),
        tr.tr("cfg-auto-tools-tip"),
    )];
    if !existing_disk {
        rows.push(t::divider());
        rows.push(
            column![
                t::hint(
                    checkbox(studio.form.autoinstall_enabled)
                        .label(tr.tr("cfg-autoinstall"))
                        .on_toggle(Message::ToggleAutoInstall),
                    tr.tr("cfg-autoinstall-tip"),
                ),
                t::hint(
                    row![
                        checkbox(studio.form.autoinstall_sla_accepted)
                            .label(tr.tr("cfg-autoinstall-sla"))
                            .on_toggle(Message::ToggleAutoInstallSla),
                    ]
                    .spacing(tokens::GAP_SM)
                    .align_y(iced::Alignment::Center)
                    .wrap(),
                    tr.tr("cfg-autoinstall-sla-tip"),
                ),
                field(
                    rtl,
                    tr.tr("cfg-autoinstall-lang"),
                    &studio.form.autoinstall_guest_lang,
                    "en-US",
                    |value| Message::Edit(Field::AutoInstallGuestLang, value),
                ),
                t::muted(theme, tr.tr("cfg-autoinstall-lang-tip")),
            ]
            .spacing(tokens::GAP_XS)
            ._boxed(),
        );
        rows.push(t::divider());
        let mut provision_rows: Vec<Ui<'a>> = vec![t::hint(
            checkbox(studio.form.provision_enabled)
                .label(tr.tr("cfg-provision"))
                .on_toggle(Message::ToggleProvision),
            tr.tr("cfg-provision-tip"),
        )];
        if studio.form.provision_enabled {
            let detail: Vec<Ui<'a>> = vec![
                t::muted(theme, tr.tr("cfg-provision-note")),
                field(
                    rtl,
                    tr.tr("cfg-provision-full-name"),
                    &studio.form.provision_full_name,
                    tr.tr("cfg-provision-full-name-placeholder"),
                    |value| Message::Edit(Field::ProvisionFullName, value),
                ),
                field(
                    rtl,
                    tr.tr("cfg-provision-account"),
                    &studio.form.provision_account_name,
                    tr.tr("cfg-provision-account-placeholder"),
                    |value| Message::Edit(Field::ProvisionAccountName, value),
                ),
                provision_password_field(studio),
                t::body(theme, tr.tr("cfg-provision-appearance")),
                widgets::enum_tabs(
                    vec![
                        tr.tr("cfg-provision-appearance-auto"),
                        tr.tr("cfg-provision-appearance-light"),
                        tr.tr("cfg-provision-appearance-dark"),
                    ],
                    studio.form.provision_appearance,
                    |index| match index {
                        0 => reims_core::contracts::ProvisionAppearance::Auto,
                        1 => reims_core::contracts::ProvisionAppearance::Light,
                        _ => reims_core::contracts::ProvisionAppearance::Dark,
                    },
                    provision_appearance_message,
                ),
                t::muted(theme, tr.tr("cfg-provision-appearance-tip")),
                t::hint(
                    row![
                        checkbox(studio.form.provision_sla_accepted)
                            .label(tr.tr("cfg-provision-sla"))
                            .on_toggle(Message::ToggleProvisionSla),
                    ]
                    .spacing(tokens::GAP_SM)
                    .align_y(iced::Alignment::Center)
                    .wrap(),
                    tr.tr("cfg-provision-sla-tip"),
                ),
            ];
            provision_rows.push(t::inset_panel(
                theme,
                column(detail).spacing(tokens::GAP_XS),
            ));
        }
        rows.push(column(provision_rows).spacing(tokens::GAP_XS)._boxed());
    }
    column(rows).spacing(tokens::GAP_SM)._boxed()
}

/// Maps an appearance tab pick onto the generic edit channel (the
/// stored token `auto`/`light`/`dark` parses back in `apply_edit`).
fn provision_appearance_message(appearance: reims_core::contracts::ProvisionAppearance) -> Message {
    Message::Edit(
        Field::ProvisionAppearance,
        String::from(appearance.as_str()),
    )
}

/// The masked guest-password field: the same labelled-row shape as
/// [`field`], but the shadcn input echoes bullets (`secure`) so the
/// password is never shown in plain text on screen. The value itself
/// stays in the form state_edit channel like every other field.
fn provision_password_field<'a>(studio: &'a Studio) -> Ui<'a> {
    let tr = &studio.locale;
    let input: Ui<'a> = shadcn_iced::prelude::input(
        tr.tr("cfg-provision-password-placeholder"),
        &studio.form.provision_password,
    )
    .secure(true)
    .on_input(|value| Message::Edit(Field::ProvisionPassword, value))
    .width(Length::Fill)
    .into();
    if studio.locale.rtl() {
        let label: Ui<'a> = text(tr.tr("cfg-provision-password"))
            .size(13.0)
            .width(Length::Fill)
            ._boxed();
        return column![label, input].spacing(tokens::GAP_XS)._boxed();
    }
    let label: Ui<'a> = text(tr.tr("cfg-provision-password"))
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        ._boxed();
    row![label, input].spacing(tokens::GAP_SM)._boxed()
}

/// Display and clipboard preferences, saved into `vm.toml` with the VM.
/// A fresh install starts with aspect lock, auto-resolution and clipboard
/// file sync on (the helpful trio); borderless stays off. Each row carries
/// an info icon whose tooltip says what the option does and when it helps.
fn display_presets<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    column![
        display_row(
            row![
                t::body(theme, tr.tr("cfg-display-count")),
                displays_tabs(studio.form.displays),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
            tr.tr("cfg-display-count-note"),
        ),
        display_row(
            checkbox(studio.form.lock_aspect_ratio)
                .label(tr.tr("cfg-display-lock-aspect"))
                .on_toggle(Message::ToggleLockAspect)
                ._boxed(),
            lock_aspect_note(
                tr,
                studio.form.lock_aspect_ratio,
                parse_resolution(&studio.form.resolution),
            ),
        ),
        display_row(
            checkbox(studio.form.auto_resolution)
                .label(tr.tr("cfg-display-auto-res"))
                .on_toggle(Message::ToggleAutoResolution)
                ._boxed(),
            tr.tr("cfg-display-auto-res-note"),
        ),
        display_row(
            checkbox(studio.form.borderless)
                .label(tr.tr("cfg-display-borderless"))
                .on_toggle(Message::ToggleBorderless)
                ._boxed(),
            tr.tr("cfg-display-borderless-note"),
        ),
        // Clipboard policy, compact: master switch and per-kind toggles.
        // The direction tabs live in Settings (the wizard has no room
        // for a second tab row beside the display count).
        display_row(
            checkbox(studio.form.clipboard.enabled)
                .label(tr.tr("cfg-clipboard-enabled"))
                .on_toggle(Message::SetClipboardEnabled)
                ._boxed(),
            tr.tr("cfg-clipboard-enabled-note"),
        ),
        display_row(
            checkbox(studio.form.clipboard.sync_text)
                .label(tr.tr("cfg-clipboard-text"))
                .on_toggle(Message::ToggleClipboardSyncText)
                ._boxed(),
            tr.tr("cfg-clipboard-text-note"),
        ),
        display_row(
            checkbox(studio.form.clipboard.sync_files)
                .label(tr.tr("cfg-clipboard-files"))
                .on_toggle(Message::ToggleClipboardSyncFiles)
                ._boxed(),
            tr.tr("cfg-clipboard-files-note"),
        ),
        display_row(
            checkbox(studio.form.clipboard.sync_images)
                .label(tr.tr("cfg-clipboard-images"))
                .on_toggle(Message::ToggleClipboardSyncImages)
                ._boxed(),
            tr.tr("cfg-clipboard-images-note"),
        ),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed()
}

/// The display-count tabs (1 to 4), shared by the Configure step and
/// the Settings display card: a pick is a [`Message::SetDisplays`], which
/// persists into `vm.toml` when a VM already exists and otherwise rides
/// the creation job. Every display uses the one stored resolution for
/// now (see the `cfg-display-count-note` copy beside each picker).
pub(crate) fn displays_tabs<'a>(displays: u32) -> Ui<'a> {
    widgets::enum_tabs(
        vec![
            String::from("1"),
            String::from("2"),
            String::from("3"),
            String::from("4"),
        ],
        displays,
        |index| match index {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => 4,
        },
        Message::SetDisplays,
    )
}

/// The aspect-lock row's note: the shared explanation, plus — while the
/// lock is on for a resolution whose shape step exceeds the engine's
/// bound and so registers as a plain size — the nearest shape that
/// works, so the fallback is visible where the setting is chosen. The
/// resolution is the caller's to name (the wizard's picker value on the
/// Configure step, the saved config in Settings).
pub(crate) fn lock_aspect_note(
    locale: &LocaleState,
    lock_aspect_ratio: bool,
    resolution: Option<Resolution>,
) -> String {
    let base = locale.tr("cfg-display-lock-aspect-note");
    let Some(resolution) = resolution else {
        return base;
    };
    if !lock_aspect_ratio {
        return base;
    }
    let (a, b) = reduced_ratio(resolution.width, resolution.height);
    let (step_w, step_h) = shape_step(a, b);
    if a > 0 && b > 0 && step_w <= SHAPE_STEP_MAX && step_h <= SHAPE_STEP_MAX {
        return base;
    }
    let (p, q) = nearest_shape(a, b);
    format!(
        "{base} {}",
        locale.tr_args(
            "cfg-display-lock-aspect-fallback",
            &crate::i18n::make_args([("shape", crate::i18n::owned_arg(format!("{p}:{q}")))]),
        )
    )
}

/// Parses a `WIDTHxHEIGHT` form value; `None` for anything else (the
/// note then stays the plain explanation).
fn parse_resolution(value: &str) -> Option<Resolution> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    Some(Resolution {
        width: width.trim().parse().ok()?,
        height: height.trim().parse().ok()?,
    })
}

/// One display-preset row: the checkbox plus an info icon whose tooltip
/// (the setting's explanation note, shared with the Settings card) says
/// what the option does and when it helps.
fn display_row<'a>(control: Ui<'a>, tip: String) -> Ui<'a> {
    let glyph: Ui<'a> = match shadcn_iced::prelude::Icon::from_name("info") {
        Some(icon) => icon.sized(14)._boxed(),
        None => text("i").size(12.0)._boxed(),
    };
    row![control, t::hint(glyph, tip)]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed()
}

/// The raw-passthrough branch of the ExistingDisk source: the probed
/// candidate select (when a probe ran), the probe button, and the
/// manual device-path fallback. The typed/picked path is the stored
/// `raw_disk_path`; contract validation judges its spelling.
fn raw_disk_fields<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut items: Vec<Ui<'a>> = Vec::new();
    if !studio.form.raw_disk_candidates.is_empty() {
        let draft = studio.form.raw_disk_path_draft.trim();
        let selected = (!draft.is_empty()).then(|| draft.to_owned());
        let mut select = shadcn_iced::select::select(selected, Message::SelectRawDisk)
            .placeholder(tr.tr("cfg-raw-disk-select"))
            .label(tr.tr("cfg-raw-disk-select"));
        for candidate in &studio.form.raw_disk_candidates {
            let mut label = format!(
                "{} · {} · {}",
                candidate.label,
                candidate.device_path,
                crate::ui::format::bytes(candidate.size_bytes)
            );
            if candidate.is_apfs {
                label.push_str(" · APFS");
            }
            select = select.option(candidate.device_path.clone(), label);
        }
        items.push(Ui::from(select));
    }
    items.push(
        row![
            t::secondary_enabled(
                tr.tr("cfg-raw-disk-probe"),
                (!studio.form.raw_disks_probing).then_some(Message::ProbeRawDisks),
            ),
            t::muted_inline(theme, tr.tr("cfg-raw-disk-note")),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed(),
    );
    items.push(field(
        studio.locale.rtl(),
        tr.tr("cfg-raw-disk-path"),
        &studio.form.raw_disk_path_draft,
        tr.tr("cfg-raw-disk-path-placeholder"),
        |value| Message::Edit(Field::RawDiskPath, value),
    ));
    column(items).spacing(tokens::GAP_XS)._boxed()
}

/// macOS version select whose options come from the selected engine.
fn macos_select<'a>(
    studio: &'a Studio,
    engine: Option<&EngineRelease>,
    theme: &'a Theme,
) -> Ui<'a> {
    let tr = &studio.locale;
    let mut select =
        shadcn_iced::select::select(Some(studio.form.macos_version.clone()), |value| {
            Message::Edit(Field::MacVersion, value)
        })
        .placeholder(tr.tr("cfg-version-placeholder"))
        .label(tr.tr("cfg-version-label"));
    let mut added = 0;
    for version in ["26.4", "26.5", "27.0", "27.1", "27.2"] {
        if engine.is_none_or(|engine| catalog::supports_macos(engine, version)) {
            select = select.option(String::from(version), format!("macOS {version}"));
            added += 1;
        }
    }
    // An engine without any listed match still needs at least one supported
    // option; fall back to its advertised minimum.
    if added == 0
        && let Some(engine) = engine
    {
        let base = engine.supported_macos_range.trim().trim_end_matches('+');
        if !base.is_empty() {
            select = select.option(String::from(base), format!("macOS {base}"));
        }
    }
    column![Ui::from(select), t::muted(theme, tr.tr("cfg-version-hint"))]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// Derived RAM bounds for one host-available-memory sample (MiB): the
/// slider/host top (available minus headroom, floored at the minimum) and
/// the recommended pick (8 GiB, or 3/4 of available below that, clamped
/// into the range). Pure, so the CLI's host defaults share the wizard's
/// math exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RamBounds {
    pub(crate) available_mib: u64,
    pub(crate) max_mib: u64,
    pub(crate) recommended_mib: u64,
}

/// Pure RAM-bounds math for `available_mib` of host memory.
pub(crate) fn ram_bounds(available_mib: u64) -> RamBounds {
    let max_mib = available_mib
        .saturating_sub(RAM_HEADROOM_MIB)
        .max(MIN_RAM_MIB);
    // 8 GiB is plenty for macOS; below that, recommend 3/4 of the free memory.
    let base = if available_mib >= RECOMMENDED_RAM_MIB {
        RECOMMENDED_RAM_MIB
    } else {
        available_mib.saturating_mul(LOW_MEMORY_NUMERATOR) / LOW_MEMORY_DENOMINATOR
    };
    RamBounds {
        available_mib,
        max_mib,
        recommended_mib: base.clamp(MIN_RAM_MIB, max_mib),
    }
}

/// Derived vCPU bounds for one host CPU sample: the logical top (with the
/// no-probe fallback) and the recommended pick (physical cores capped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CpuBounds {
    pub(crate) logical: usize,
    pub(crate) physical: usize,
    pub(crate) recommended_cpus: usize,
}

/// Pure vCPU-bounds math: a zero sample falls back (4 logical / 2
/// physical, the no-Doctor values), the recommendation is the physical
/// count clamped to 1..=8.
pub(crate) fn cpu_bounds(logical: usize, physical: usize) -> CpuBounds {
    let logical = if logical > 0 {
        logical
    } else {
        FALLBACK_LOGICAL_CPUS
    };
    let physical = if physical > 0 {
        physical
    } else {
        FALLBACK_PHYSICAL_CPUS
    };
    CpuBounds {
        logical,
        physical,
        recommended_cpus: physical.clamp(1, RECOMMENDED_VCPUS_CAP),
    }
}

/// RAM slider from 2 GiB up to the host's free memory minus headroom.
fn ram_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let available = studio
        .metrics
        .host_available_mib
        .unwrap_or(FALLBACK_AVAILABLE_MIB);
    let bounds = ram_bounds(available);
    let max = bounds.max_mib;
    let recommended = bounds.recommended_mib;
    let current = studio
        .form
        .ram
        .trim()
        .parse::<u64>()
        .unwrap_or(MIN_RAM_MIB)
        .clamp(MIN_RAM_MIB, max);

    #[expect(
        clippy::cast_precision_loss,
        reason = "host memory in MiB stays far below 2^24 (16 TiB), so the slider endpoints are exact in f32"
    )]
    let range = MIN_RAM_MIB as f32..=max as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "current is clamped into the same MiB range, exact in f32"
    )]
    let value = current as f32;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the slider emits only values inside MIN_RAM_MIB..=max, non-negative MiB counts"
    )]
    let control: Ui<'a> = slider(range, value, |value| {
        Message::Edit(Field::Ram, format!("{}", value.round() as u64))
    })
    .step(512.0_f32)
    .width(Length::Fill)
    ._boxed();

    let tr = &studio.locale;
    slider_block(
        studio,
        theme,
        tr.tr("cfg-ram"),
        tr.tr_args(
            "cfg-gib",
            &crate::i18n::make_args([("n", crate::i18n::num_arg(human_gib(current)))]),
        ),
        control,
        tr.tr_args(
            "cfg-ram-hint",
            &crate::i18n::make_args([
                ("free", crate::i18n::num_arg(human_gib(available))),
                ("rec", crate::i18n::num_arg(human_gib(recommended))),
            ]),
        ),
        current == recommended,
    )
}

/// vCPU slider from 1 up to the host's logical processors.
fn cpu_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let bounds = cpu_bounds(studio.metrics.cpu_logical, studio.metrics.cpu_physical);
    let logical = bounds.logical;
    let physical = bounds.physical;
    let recommended_cpus = bounds.recommended_cpus;
    let current = studio
        .form
        .vcpus
        .trim()
        .parse::<u32>()
        .unwrap_or(1)
        .clamp(1, u32::try_from(logical).unwrap_or(u32::MAX));

    #[expect(
        clippy::cast_precision_loss,
        reason = "logical CPU counts stay far below 2^24, so the slider endpoint is exact in f32"
    )]
    let range = 1.0..=logical as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "current is clamped into 1..=logical, exact in f32"
    )]
    let value = current as f32;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the slider emits only values inside 1..=logical CPUs, a small positive range"
    )]
    let control: Ui<'a> = slider(range, value, |value| {
        Message::Edit(Field::Vcpus, format!("{}", value.round() as u32))
    })
    .step(1.0_f32)
    .width(Length::Fill)
    ._boxed();

    let tr = &studio.locale;
    slider_block(
        studio,
        theme,
        tr.tr("cfg-vcpus"),
        current.to_string(),
        control,
        tr.tr_args(
            "cfg-vcpus-hint",
            &crate::i18n::make_args([
                ("logical", crate::i18n::num_arg(logical as u64)),
                ("physical", crate::i18n::num_arg(physical as u64)),
                ("rec", crate::i18n::num_arg(recommended_cpus as u64)),
            ]),
        ),
        current as usize == recommended_cpus,
    )
}

/// The disk slider's derived bounds for one sampled free-space value
/// (in GiB): the slider top, the recommended pick, and the effective free
/// space the hint and the low-space warning judge against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiskSliderBounds {
    pub(crate) max_gib: u64,
    pub(crate) recommended_gib: u64,
    pub(crate) free_gib: u64,
}

/// Pure disk-slider math: `max = clamp(max(512, free), 32, 4096)`, with the
/// effective free space falling back to 512 GiB when no sample exists yet
/// (`None`) or the sample read zero (an unmeasured volume). The recommended
/// pick is the 128 GiB contract default, clamped into the slider range.
pub(crate) fn disk_slider_bounds(free_gib: Option<u64>) -> DiskSliderBounds {
    let free_gib = match free_gib {
        Some(free) if free > 0 => free,
        _ => FALLBACK_FREE_DISK_GIB,
    };
    let max_gib = free_gib
        .max(FALLBACK_FREE_DISK_GIB)
        .clamp(MIN_DISK_SIZE_GIB, DISK_SLIDER_MAX_GIB);
    DiskSliderBounds {
        max_gib,
        recommended_gib: RECOMMENDED_DISK_SIZE_GIB.clamp(MIN_DISK_SIZE_GIB, max_gib),
        free_gib,
    }
}

/// Whether the chosen size exceeds the effective free space. A thin qcow2
/// grows on demand, so this is a soft warning only — it never blocks the
/// choice.
pub(crate) fn disk_exceeds_free(current_gib: u64, bounds: &DiskSliderBounds) -> bool {
    current_gib > bounds.free_gib
}

/// System disk slider from 32 GiB up to the portable volume's free space
/// (floored and capped as [`disk_slider_bounds`] derives). Once the VM is
/// created the form stays visible, but the disk already exists at its
/// chosen size, so the slider collapses to its read-only value instead of
/// an active control.
fn disk_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let free_gib = studio.metrics.host.as_ref().and_then(|host| {
        // A zero sample means the volume could not be measured (see
        // `HostMetrics::volume_free_bytes`): no free figure to offer.
        (host.volume_free_bytes > 0).then(|| host.volume_free_bytes.div_ceil(GIB_BYTES))
    });
    let bounds = disk_slider_bounds(free_gib);
    let parsed = studio
        .form
        .disk_size_gib
        .trim()
        .parse::<u64>()
        .unwrap_or(RECOMMENDED_DISK_SIZE_GIB);
    let current = if studio.form.vm_created {
        // The created disk keeps its exact size; the slider top must not
        // rewrite the value the form is only displaying.
        parsed.max(MIN_DISK_SIZE_GIB)
    } else {
        parsed.clamp(MIN_DISK_SIZE_GIB, bounds.max_gib)
    };

    let tr = &studio.locale;
    let control: Ui<'a> = if studio.form.vm_created {
        widgets::placeholder()
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "disk sizes stay within 32..=4096 GiB, exact in f32"
        )]
        let range = MIN_DISK_SIZE_GIB as f32..=bounds.max_gib as f32;
        #[expect(
            clippy::cast_precision_loss,
            reason = "current is clamped into the same GiB range, exact in f32"
        )]
        let value = current as f32;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the slider emits only values inside 32..=max GiB, non-negative counts"
        )]
        let control: Ui<'a> = slider(range, value, |value| {
            Message::Edit(Field::DiskSize, format!("{}", value.round() as u64))
        })
        .step(DISK_SLIDER_STEP_GIB)
        .width(Length::Fill)
        ._boxed();
        control
    };

    let block = slider_block(
        studio,
        theme,
        tr.tr("cfg-disk"),
        tr.tr_args(
            "cfg-gib",
            &crate::i18n::make_args([("n", crate::i18n::num_arg(current))]),
        ),
        control,
        tr.tr_args(
            "cfg-disk-hint",
            &crate::i18n::make_args([
                ("free", crate::i18n::num_arg(bounds.free_gib)),
                ("rec", crate::i18n::num_arg(bounds.recommended_gib)),
            ]),
        ),
        current == bounds.recommended_gib,
    );
    if disk_exceeds_free(current, &bounds) {
        column![block, t::muted(theme, tr.tr("cfg-disk-low-space"))]
            .spacing(tokens::GAP_XS)
            ._boxed()
    } else {
        block
    }
}

/// Resolution dropdown; a non-standard value reveals the custom text field.
fn resolution_picker<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let native = studio
        .metrics
        .screen_native
        .map(|(w, h)| format!("{w}x{h}"));
    let recommended = native.as_deref().unwrap_or(DEFAULT_RESOLUTION);
    let tr = &studio.locale;
    let mut select = shadcn_iced::select::select(Some(studio.form.resolution.clone()), |value| {
        Message::Edit(Field::Resolution, value)
    })
    .placeholder(tr.tr("cfg-resolution-placeholder"))
    .label(tr.tr("cfg-resolution-label"));
    for width in RESOLUTIONS {
        let label = if width == recommended {
            tr.tr_args(
                "cfg-resolution-recommended",
                &crate::i18n::make_args([("res", crate::i18n::str_arg(width))]),
            )
        } else {
            width.to_owned()
        };
        select = select.option(String::from(width), label);
    }
    let is_standard = RESOLUTIONS.contains(&studio.form.resolution.as_str());
    let mut items: Vec<Ui<'a>> = vec![select.into()];
    if !is_standard {
        items.push(field(
            studio.locale.rtl(),
            tr.tr("cfg-custom"),
            &studio.form.resolution,
            "1920x1080",
            |value| Message::Edit(Field::Resolution, value),
        ));
    }
    items.push(t::muted(
        theme,
        match &native {
            Some(native) => tr.tr_args(
                "cfg-native-hint",
                &crate::i18n::make_args([("res", crate::i18n::str_arg(native))]),
            ),
            None => tr.tr("cfg-default-hint"),
        },
    ));
    // The engine's shape opening (at most 1080px high) surprises next to a
    // 3840x2160 pick, so it is spelled out where the size is chosen, not
    // only under the lock toggle below.
    items.push(t::muted(theme, tr.tr("cfg-resolution-shape-note")));
    column(items).spacing(tokens::GAP_XS)._boxed()
}

/// A labelled slider with its current value and a hint line.
fn slider_block<'a>(
    studio: &Studio,
    theme: &'a Theme,
    label: impl Into<String>,
    value: String,
    control: Ui<'a>,
    hint: String,
    recommended: bool,
) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    let label: Ui<'a> = text(label.into())
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        .align_x(t::align_for(rtl))
        ._boxed();
    let value: Ui<'a> = text(value).size(13.0)._boxed();
    let mut parts: Vec<Ui<'a>> = vec![label, value];
    if recommended {
        parts.push(t::badge(
            studio.locale.tr("cfg-recommended-badge"),
            t::Tone::Success,
        ));
    }
    if rtl {
        parts.reverse();
    }
    let value_row = row(parts)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center);
    column![value_row, control, t::muted(theme, hint)]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// MiB rounded to a readable GiB number.
fn human_gib(mib: u64) -> u64 {
    mib / 1024
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::setup::configure::DEFAULT_RESOLUTION;
    use crate::ui::screens::setup::configure::LOW_MEMORY_DENOMINATOR;
    use crate::ui::screens::setup::configure::LOW_MEMORY_NUMERATOR;
    use crate::ui::screens::setup::configure::MIN_RAM_MIB;
    use crate::ui::screens::setup::configure::RAM_HEADROOM_MIB;
    use crate::ui::screens::setup::configure::RECOMMENDED_RAM_MIB;
    use crate::ui::screens::setup::configure::RECOMMENDED_VCPUS_CAP;
    use crate::ui::screens::setup::configure::RESOLUTIONS;

    #[test]
    fn ram_slider_math_stays_within_bounds() {
        // 8 GiB free: max = 6 GiB, recommended = 8 GiB clamped to max.
        // 16/32 GiB free: recommended capped at 8 GiB.
        // Under 8 GiB free: recommend 3/4 of available (floor at 2 GiB).
        for (available, expected_max, expected_rec) in [
            (8 * 1024u64, 6 * 1024, 6 * 1024),
            (10 * 1024, 8 * 1024, 8 * 1024),
            (16 * 1024, 14 * 1024, 8 * 1024),
            (32 * 1024, 30 * 1024, 8 * 1024),
            (4 * 1024, 2 * 1024, 2 * 1024),
            (0, 2 * 1024, 2 * 1024),
        ] {
            let max = available.saturating_sub(RAM_HEADROOM_MIB).max(MIN_RAM_MIB);
            let base = if available >= RECOMMENDED_RAM_MIB {
                RECOMMENDED_RAM_MIB
            } else {
                available * LOW_MEMORY_NUMERATOR / LOW_MEMORY_DENOMINATOR
            };
            let recommended = base.clamp(MIN_RAM_MIB, max);
            assert_eq!(max, expected_max, "available={available}");
            assert_eq!(recommended, expected_rec, "available={available}");
        }
    }

    #[test]
    fn disk_slider_math_floors_caps_and_warns() {
        use crate::ui::screens::setup::configure::{
            DiskSliderBounds, disk_exceeds_free, disk_slider_bounds,
        };

        // (sampled free GiB, effective free, slider max, recommended)
        for (sampled, free, max, recommended) in [
            (None, 512, 512, 128),
            (Some(0), 512, 512, 128),
            (Some(20), 20, 512, 128),
            (Some(64), 64, 512, 128),
            (Some(128), 128, 512, 128),
            (Some(2048), 2048, 2048, 128),
            (Some(8192), 8192, 4096, 128),
        ] {
            assert_eq!(
                disk_slider_bounds(sampled),
                DiskSliderBounds {
                    max_gib: max,
                    recommended_gib: recommended,
                    free_gib: free,
                },
                "free={sampled:?}"
            );
        }

        // At the recommended 128 GiB pick, the soft warning fires only
        // when the effective free space is smaller than the choice; the
        // 512 GiB floor keeps the slider usable on near-full volumes.
        for (sampled, warns) in [
            (None, false),
            (Some(0), false),
            (Some(20), true),
            (Some(64), true),
            (Some(128), false),
            (Some(2048), false),
        ] {
            let bounds = disk_slider_bounds(sampled);
            assert_eq!(disk_exceeds_free(128, &bounds), warns, "free={sampled:?}");
            assert!(!disk_exceeds_free(bounds.free_gib, &bounds));
            assert!(disk_exceeds_free(bounds.free_gib + 1, &bounds));
        }
    }

    #[test]
    fn vcpu_recommendation_is_capped() {
        let cap = RECOMMENDED_VCPUS_CAP;
        assert_eq!(16usize.min(cap), 8);
        assert_eq!(4usize.min(cap), 4);
    }

    #[test]
    fn default_resolution_is_a_standard_one() {
        assert!(RESOLUTIONS.contains(&DEFAULT_RESOLUTION));
    }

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
        use crate::ui::screens::setup::configure::uplink_eligible;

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
        use crate::ui::screens::setup::configure::linux_bridge_missing_pieces;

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
        use crate::ui::screens::setup::configure::forwards_enabled;
        use reims_core::prelude::NetworkMode;

        assert!(forwards_enabled(NetworkMode::Nat));
        assert!(!forwards_enabled(NetworkMode::Bridge));
        assert!(!forwards_enabled(NetworkMode::Off));
    }
}
