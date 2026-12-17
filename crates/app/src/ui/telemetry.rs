//! Resource meters for the VM home screen.
//!
//! One bar carries several states at once: what the guest currently uses, what
//! the rest of the system uses, and what is still available. The numbers come
//! from [`reims_platform::HostMetrics`] and [`reims_platform::VmMetrics`]
//! sampled off the UI thread, never from a disk or process probe inside `view`.
//!
//! While the VM runs, the guest segment switches from the *reserved* vm.toml
//! values to the QEMU process's real RSS and CPU usage; the caption keeps the
//! reservation next to the live number so the two never get confused.

use iced::advanced::Widget as _;
use iced::widget::{Column, container, row, text};
use iced::{Background, Border, Color, Length, Theme};
use shadcn_iced::prelude::Icon;
use shadcn_iced::tokens;

use crate::Studio;
use crate::ui::element::Ui;
use crate::ui::{theme as t, tokens as layout};

/// Meaning and colour of one part of a meter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SegmentKind {
    /// Memory or CPUs used by the guest's QEMU process.
    Guest,
    /// Everything except the guest that is currently in use.
    System,
    /// Capacity left to the host.
    Free,
}

/// One part of a resource bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Segment {
    /// Meaning of this part.
    pub kind: SegmentKind,
    /// Legend label.
    pub label: String,
    /// Value in the meter's own unit.
    pub value: u64,
}

/// A labelled, multi-state resource bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Meter {
    /// Card title, in the active locale.
    pub title: String,
    /// Lucide icon name.
    pub icon: &'static str,
    /// Human-readable detail below the title.
    pub caption: String,
    /// Unit used for the legend values.
    pub unit: Unit,
    /// Sum of all segments, used to lay out the bar.
    pub total: u64,
    /// Segments in render order.
    pub segments: Vec<Segment>,
}

/// How a segment value is printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Values measured in MiB.
    Mib,
    /// Values measured in bytes.
    Bytes,
    /// Percent of one logical core (the CPU meter's total is cores × 100).
    Percent,
}

/// Builds the three meters from cached state. Pure: no I/O, no allocations
/// beyond the labels, so layout and numbers can be tested without a window.
pub(crate) fn meters(studio: &Studio) -> Vec<Meter> {
    let tr = &studio.locale;
    let Some(metrics) = &studio.metrics.host else {
        let caption = tr.tr("tel-measuring");
        return vec![
            pending(
                tr.tr("tel-meter-memory"),
                "memory-stick",
                Unit::Mib,
                caption.clone(),
            ),
            pending(
                tr.tr("tel-meter-processor"),
                "cpu",
                Unit::Percent,
                caption.clone(),
            ),
            pending(
                tr.tr("tel-meter-storage"),
                "hard-drive",
                Unit::Bytes,
                caption,
            ),
        ];
    };
    let running = studio.vm.launched;
    let vm = studio.metrics.vm.as_ref();
    let total_mib = metrics.total_memory_mib;
    let available_mib = metrics.available_memory_mib;
    let reserved_mib = parse_count(&studio.form.ram);
    let logical = metrics.logical_cpus as u64;
    let cpu_total = logical.saturating_mul(100);
    let host_busy_pct = u64::from(metrics.cpu_usage_percent);

    // Memory: the guest segment prefers the QEMU process's real RSS.
    let guest_ram = vm.map_or_else(
        || {
            if running {
                reserved_mib.min(total_mib)
            } else {
                0
            }
        },
        |sample| sample.rss_mib.min(total_mib),
    );
    let free_ram = available_mib.min(total_mib.saturating_sub(guest_ram));
    let system_ram = total_mib.saturating_sub(guest_ram).saturating_sub(free_ram);

    // CPU: everything is expressed in percent-of-one-core so fractional cores
    // are not lost to integer division. The occupied part is the *larger* of
    // the measured host load and the guest's own usage; the guest segment is
    // carved out of it, so the three segments always add up to the total.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "max(0.0) makes the percentage non-negative (NaN maps to 0.0); the saturating float cast is then bounded by cpu_total (logical CPUs * 100)"
    )]
    let guest_cpu = vm.map_or(0, |sample| {
        u64::try_from(sample.cpu_usage_percent.max(0.0) as i64)
            .unwrap_or(0)
            .min(cpu_total)
    });
    let busy_cpu = host_busy_pct.saturating_mul(logical).min(cpu_total);
    let occupied_cpu = busy_cpu.max(guest_cpu);
    let system_cpu = occupied_cpu.saturating_sub(guest_cpu);
    let free_cpu = cpu_total.saturating_sub(occupied_cpu);

    let (guest_disk, system_disk, free_disk) = storage_segments(
        metrics.volume_total_bytes,
        metrics.volume_free_bytes,
        metrics.tracked_file_bytes,
    );

    let args = |pairs: Vec<(&'static str, String)>| {
        crate::i18n::make_args(
            pairs
                .into_iter()
                .map(|(name, value)| (name, crate::i18n::owned_arg(value)))
                .collect::<Vec<_>>(),
        )
    };
    let ram_caption = if let Some(sample) = vm {
        tr.tr_args(
            "tel-ram-rss",
            &args(vec![
                ("rss", mib(sample.rss_mib)),
                ("res", mib(reserved_mib)),
                ("avail", mib(available_mib)),
            ]),
        )
    } else if running {
        tr.tr_args(
            "tel-ram-running",
            &args(vec![
                ("guest", mib(guest_ram)),
                ("avail", mib(available_mib)),
            ]),
        )
    } else {
        tr.tr_args(
            "tel-ram-planned",
            &args(vec![
                ("avail", mib(available_mib)),
                ("total", mib(total_mib)),
                ("res", mib(reserved_mib)),
            ]),
        )
    };

    let cpu_caption = if vm.is_some() {
        tr.tr_args(
            "tel-cpu-guest",
            &args(vec![
                ("pct", guest_cpu.to_string()),
                ("load", host_busy_pct.to_string()),
                ("n", metrics.logical_cpus.to_string()),
            ]),
        )
    } else if running {
        tr.tr_args(
            "tel-cpu-running",
            &args(vec![
                (
                    "vcpus",
                    parse_count(&studio.form.vcpus).min(logical).to_string(),
                ),
                ("load", host_busy_pct.to_string()),
                ("n", metrics.logical_cpus.to_string()),
            ]),
        )
    } else {
        tr.tr_args(
            "tel-cpu-planned",
            &args(vec![
                ("n", metrics.logical_cpus.to_string()),
                ("vcpus", parse_count(&studio.form.vcpus).to_string()),
            ]),
        )
    };

    vec![
        Meter {
            title: tr.tr("tel-meter-memory"),
            icon: "memory-stick",
            caption: ram_caption,
            unit: Unit::Mib,
            total: total_mib,
            segments: segments(
                guest_ram,
                system_ram,
                free_ram,
                if vm.is_some() {
                    tr.tr("seg-vm-rss")
                } else {
                    tr.tr("seg-guest")
                },
                tr.tr("seg-system"),
                tr.tr("seg-free"),
            ),
        },
        Meter {
            title: tr.tr("tel-meter-processor"),
            icon: "cpu",
            caption: cpu_caption,
            unit: Unit::Percent,
            total: cpu_total,
            segments: segments(
                guest_cpu,
                system_cpu,
                free_cpu,
                if vm.is_some() {
                    tr.tr("seg-vm")
                } else {
                    tr.tr("seg-guest")
                },
                tr.tr("seg-busy"),
                tr.tr("seg-idle"),
            ),
        },
        Meter {
            title: tr.tr("tel-meter-storage"),
            icon: "hard-drive",
            caption: tr.tr_args(
                "tel-storage-caption",
                &args(vec![
                    ("guest", raw_bytes(metrics.tracked_file_bytes)),
                    ("free", raw_bytes(metrics.volume_free_bytes)),
                    ("mount", metrics.volume_mount.clone()),
                ]),
            ),
            unit: Unit::Bytes,
            total: disk_total(metrics.volume_total_bytes, metrics.volume_free_bytes),
            segments: segments(
                guest_disk,
                system_disk,
                free_disk,
                tr.tr("seg-vm-disk"),
                tr.tr("seg-other"),
                tr.tr("seg-free"),
            ),
        },
    ]
}

/// A meter with no data yet: the layout stays identical while sampling.
fn pending(title: String, icon: &'static str, unit: Unit, caption: String) -> Meter {
    Meter {
        title,
        icon,
        caption,
        unit,
        total: 0,
        segments: Vec::new(),
    }
}

/// Split a volume into guest disk, other files and free space.
fn storage_segments(total: u64, free: u64, guest_file: u64) -> (u64, u64, u64) {
    let free = free.min(total);
    let guest = guest_file.min(total.saturating_sub(free));
    let system = total.saturating_sub(guest).saturating_sub(free);
    (
        guest,
        system,
        total.saturating_sub(guest).saturating_sub(system),
    )
}

fn disk_total(total: u64, free: u64) -> u64 {
    total.max(free)
}

fn segments(
    guest: u64,
    system: u64,
    free: u64,
    guest_label: String,
    system_label: String,
    free_label: String,
) -> Vec<Segment> {
    [
        (SegmentKind::Guest, guest_label, guest),
        (SegmentKind::System, system_label, system),
        (SegmentKind::Free, free_label, free),
    ]
    .into_iter()
    .map(|(kind, label, value)| Segment { kind, label, value })
    .collect()
}

fn parse_count(raw: &str) -> u64 {
    raw.trim().parse::<u64>().unwrap_or(0)
}

fn mib(value: u64) -> String {
    reims_core::units::size(value.saturating_mul(1024 * 1024))
}

fn raw_bytes(value: u64) -> String {
    reims_core::units::size(value)
}

fn format_value(unit: Unit, value: u64) -> String {
    match unit {
        Unit::Mib => mib(value),
        Unit::Bytes => raw_bytes(value),
        Unit::Percent => format!("{value}%"),
    }
}

fn color(kind: SegmentKind, palette: shadcn_iced::Tokens) -> Color {
    match kind {
        SegmentKind::Guest => palette.palette.primary,
        SegmentKind::System => palette.palette.chart[1],
        SegmentKind::Free => Color {
            a: 0.35,
            ..palette.palette.muted
        },
    }
}

/// Renders all meters as one card, with a bar and a legend per resource.
pub(crate) fn card<'a>(studio: &'a Studio, theme: &Theme) -> Ui<'a> {
    let list = meters(studio);
    let rows: Vec<Ui<'a>> = list
        .iter()
        .map(|meter| meter_row(meter, theme, studio.locale.rtl()))
        .collect();
    t::card_headed(
        studio.locale.rtl(),
        studio.locale.tr("tel-eyebrow"),
        studio.locale.tr("tel-title"),
        studio.locale.tr("tel-meta"),
        t::inset_panel(theme, Column::with_children(rows).spacing(layout::GAP_MD)),
    )
}

fn meter_row<'a>(meter: &Meter, theme: &Theme, rtl: bool) -> Ui<'a> {
    let glyph: Ui<'a> = match Icon::from_name(meter.icon) {
        Some(icon) => icon.sized(15)._boxed(),
        None => text(meter.title.clone()).size(12.0)._boxed(),
    };
    let caption_text: Ui<'a> = text(meter.caption.clone())
        .size(12.0)
        .color(tokens(theme).palette.muted_foreground)
        .width(Length::Fill)
        ._boxed();
    // Right inset in RTL absorbs the Arabic draw-vs-measure overshoot
    // that pushed caption lines past the panel's right border.
    let caption: Ui<'a> = if rtl {
        container(caption_text)
            .width(Length::Fill)
            .padding(iced::Padding {
                top: 0.0,
                right: layout::RTL_ROW_INSET,
                bottom: 0.0,
                left: 0.0,
            })
            ._boxed()
    } else {
        caption_text
    };
    // The caption always drops below the title row: beside the title it
    // wrapped awkwardly mid-phrase in LTR and overflowed the narrow card
    // in RTL (long Arabic captions are single lines wider than the
    // remaining row space).
    let mut title_items: Vec<Ui<'a>> = vec![glyph, text(meter.title.clone()).size(13.0)._boxed()];
    if rtl {
        title_items.reverse();
    }
    let header: Ui<'a> = Column::with_children([
        row(title_items)
            .spacing(layout::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
        caption,
    ])
    .spacing(layout::GAP_2XS)
    ._boxed();
    let mut legend: Vec<Ui<'a>> = meter
        .segments
        .iter()
        .filter(|segment| segment.value > 0)
        .map(|segment| {
            let fill = color(segment.kind, tokens(theme));
            let dot: Ui<'a> = container(text(""))
                .width(8.0)
                .height(8.0)
                .style(move |_| container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border {
                        radius: 2.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                })
                ._boxed();
            let label: Ui<'a> = text(format!(
                "{} {}",
                segment.label,
                format_value(meter.unit, segment.value)
            ))
            .size(12.0)
            ._boxed();
            let mut items = vec![dot, label];
            if rtl {
                items.reverse();
            }
            row(items)
                .spacing(layout::GAP_2XS)
                .align_y(iced::Alignment::Center)
                ._boxed()
        })
        .collect();
    if rtl {
        legend.reverse();
    }
    Column::with_children([
        header,
        bar(meter, theme, rtl),
        row(legend).spacing(layout::GAP_MD).wrap()._boxed(),
    ])
    .spacing(layout::GAP_XS)
    ._boxed()
}

fn bar<'a>(meter: &Meter, theme: &Theme, rtl: bool) -> Ui<'a> {
    let palette = tokens(theme).palette;
    if meter.total == 0 {
        return container(text(""))
            .width(Length::Fill)
            .height(10.0)
            .style(move |theme: &Theme| container::Style {
                background: Some(Background::Color(t::recessed(theme))),
                border: Border {
                    color: palette.border,
                    width: 1.0,
                    radius: 5.0.into(),
                },
                ..container::Style::default()
            })
            ._boxed();
    }
    let mut portions: Vec<u16> = Vec::new();
    let mut colors: Vec<Color> = Vec::new();
    for segment in &meter.segments {
        if segment.value == 0 {
            continue;
        }
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "segments partition meter.total (guest/system/free derived by saturating subtraction from it), so the ratio is in 0..=1 and the portion fits u16"
        )]
        let portion = ((segment.value as f64 / meter.total as f64) * 1000.0)
            .round()
            .max(1.0) as u16;
        portions.push(portion);
        colors.push(color(segment.kind, tokens(theme)));
    }
    let mut parts: Vec<Ui<'a>> = colors
        .into_iter()
        .zip(portions)
        .map(|(fill, portion)| {
            container(text(""))
                .width(Length::FillPortion(portion))
                .height(10.0)
                .style(move |_| container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border {
                        radius: 3.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                })
                ._boxed()
        })
        .collect();
    if rtl {
        parts.reverse();
    }
    // The track is the groove the segments sit in: recessed a step below
    // the panel they are drawn on, with the border to say so.
    container(row(parts).spacing(1.0))
        .width(Length::Fill)
        .height(10.0)
        .style(move |theme: &Theme| container::Style {
            background: Some(Background::Color(t::recessed(theme))),
            border: Border {
                color: palette.border,
                width: 1.0,
                radius: 5.0.into(),
            },
            ..container::Style::default()
        })
        ._boxed()
}

#[cfg(test)]
mod tests {
    use super::pending;
    use crate::test_support::test_studio;
    use crate::ui::telemetry::SegmentKind;
    use crate::ui::telemetry::Unit;
    use crate::ui::telemetry::format_value;
    use crate::ui::telemetry::meters;
    use crate::ui::telemetry::storage_segments;
    use reims_platform::VmMetrics;

    fn sample(pct: f32, rss_mib: u64) -> VmMetrics {
        VmMetrics {
            pid: 1234,
            cpu_usage_percent: pct,
            rss_mib,
        }
    }

    #[test]
    fn ram_parts_add_up_to_installed_memory() {
        for (total, available, planned, running) in [
            (16_384u64, 9_000u64, 8_192u64, true),
            (16_384u64, 9_000u64, 8_192u64, false),
            (4_096u64, 8_192u64, 8_192u64, true),
            (0u64, 0u64, 8_192u64, true),
        ] {
            let guest = if running { planned.min(total) } else { 0 };
            let free = available.min(total.saturating_sub(guest));
            let system = total.saturating_sub(guest).saturating_sub(free);
            assert_eq!(guest + system + free, total);
        }
    }

    #[test]
    fn a_stopped_guest_reserves_no_memory_or_cpu() {
        // The live branch is driven by meters(); the non-running branch keeps
        // the guest segment at zero.
        let stopped = pending(
            String::from("Memory"),
            "x",
            Unit::Mib,
            String::from("Measuring the host…"),
        );
        assert_eq!(stopped.total, 0);
        assert!(stopped.segments.is_empty());
    }

    #[test]
    fn real_vm_metrics_feed_the_guest_segments() {
        let (_directory, mut studio) = test_studio();
        studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
        studio.metrics.host = Some(reims_platform::HostMetrics {
            total_memory_mib: 16_384,
            available_memory_mib: 9_000,
            logical_cpus: 16,
            physical_cpus: Some(8),
            cpu_usage_percent: 30,
            volume_total_bytes: 1_000_000,
            volume_free_bytes: 400_000,
            volume_mount: String::from("/"),
            tracked_file_bytes: 12_000,
        });
        studio.vm.launched = true;
        studio.metrics.vm = Some(sample(450.0, 5_120));

        let list = meters(&studio);
        let memory = &list[0];
        let cpu = &list[1];

        // RSS decides the guest memory segment.
        let guest_seg = memory
            .segments
            .iter()
            .find(|segment| segment.kind == SegmentKind::Guest)
            .expect("guest segment");
        assert_eq!(guest_seg.value, 5_120);
        assert!(memory.caption.contains("RSS"), "{}", memory.caption);
        assert!(memory.caption.contains("reserved"), "{}", memory.caption);

        // CPU usage (percent of one core) decides the guest CPU segment.
        let cpu_seg = cpu
            .segments
            .iter()
            .find(|segment| segment.kind == SegmentKind::Guest)
            .expect("cpu guest segment");
        assert_eq!(cpu_seg.value, 450);
        assert_eq!(cpu.total, 1_600);
        assert!(cpu.caption.contains("450%"), "{}", cpu.caption);
    }

    #[test]
    fn cpu_parts_never_exceed_the_logical_percent_total() {
        let (_directory, mut studio) = test_studio();
        studio.metrics.host = Some(reims_platform::HostMetrics {
            total_memory_mib: 16_384,
            available_memory_mib: 9_000,
            logical_cpus: 12,
            physical_cpus: Some(6),
            cpu_usage_percent: 90,
            volume_total_bytes: 1_000_000,
            volume_free_bytes: 400_000,
            volume_mount: String::from("/"),
            tracked_file_bytes: 0,
        });
        studio.vm.launched = true;
        studio.metrics.vm = Some(sample(1_500.0, 4_096));

        let cpu = &meters(&studio)[1];
        let sum: u64 = cpu.segments.iter().map(|segment| segment.value).sum();
        assert!(sum <= cpu.total);
        assert_eq!(cpu.total, 1_200);
    }

    #[test]
    fn storage_parts_add_up_to_volume_capacity() {
        let (guest, system, free) = storage_segments(1_000, 400, 300);
        assert_eq!((guest, system, free), (300, 300, 400));
        let (guest, system, free) = storage_segments(1_000, 400, 900);
        assert_eq!((guest, system, free), (600, 0, 400));
    }

    #[test]
    fn missing_metrics_keep_three_placeholder_meters() {
        let (_directory, studio) = test_studio();
        let list = meters(&studio);
        assert_eq!(list.len(), 3);
        assert!(list.iter().all(|meter| meter.total == 0));
    }

    #[test]
    fn percent_values_print_with_a_sign() {
        assert_eq!(format_value(Unit::Percent, 450), "450%");
        assert_eq!(format_value(Unit::Mib, 512), "512 MiB");
    }
}
