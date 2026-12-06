//! Hierarchical Doctor panel: areas -> findings.
//!
//! The flat finding list grew with every probe; grouping findings by host area
//! keeps the Doctor readable as new checks are added. Each area is a
//! collapsible section whose header shows the area icon, its name and the
//! worst severity inside it. Opening it reveals the problems (and only them);
//! passing checks are summarized per area instead of listed, so a healthy host
//! stays one glance long.

use iced::widget::{column, container, row, text};
use iced::{Color, Length, Theme};
use reims_platform::{Finding, Level, PreflightReport};
use shadcn_iced::prelude::Icon;
use shadcn_iced::tokens;

use crate::ui::element::Ui;
use crate::ui::theme::Tone;
use crate::ui::{theme as t, tokens as layout, widgets};

/// A host area the Doctor reports on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Area {
    /// Machine-wide facts: OS, storage, memory, virtualization, desktop.
    Host,
    /// Windows-specific checks: WHPX and its APIs.
    Windows,
    /// Renderer and GPU visibility.
    Graphics,
    /// Linux kernel, device nodes and tuning knobs.
    Linux,
    /// Audio endpoints.
    Audio,
    /// A finding with no mapped area yet.
    Other,
}

impl Area {
    /// Maps a finding code onto its area. Codes are the stable identifiers
    /// from `reims_platform::preflight`; unknown codes land in `Other`.
    pub(crate) fn of(code: &str) -> Self {
        match code {
            "host" | "filesystem" | "memory" | "virtualization" | "desktop" | "cpu_hybrid" => {
                Self::Host
            }
            "whpx" | "hyperv_hypervisor" | "whpx_reset" => Self::Windows,
            "color_depth" | "wgpu" | "vulkan" | "vulkan_ge_13" | "gpu" | "wayland_nvidia" => {
                Self::Graphics
            }
            "kernel" | "kvm" | "udmabuf" | "vm.max_map_count" | "lru_gen min_ttl_ms" | "usb"
            | "amd_debug_kernel" => Self::Linux,
            "audio" => Self::Audio,
            _ => Self::Other,
        }
    }

    /// Title shown in the section header.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Host => "Host and system",
            Self::Windows => "Windows / WHPX",
            Self::Graphics => "Graphics",
            Self::Linux => "Linux kernel and devices",
            Self::Audio => "Audio",
            Self::Other => "Other checks",
        }
    }

    /// Lucide icon name for the section header.
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Host => "monitor",
            Self::Windows => "shield",
            Self::Graphics => "monitor-play",
            Self::Linux => "terminal",
            Self::Audio => "volume-2",
            Self::Other => "help-circle",
        }
    }
}

/// Findings of one area, plus the counts the header shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AreaGroup<'a> {
    area: Area,
    /// Findings that are not `Ok`, in report order.
    problems: Vec<&'a Finding>,
    /// Number of passing checks in this area.
    passed: usize,
}

impl AreaGroup<'_> {
    fn blockers(&self) -> usize {
        self.problems
            .iter()
            .filter(|finding| finding.level == Level::Blocker)
            .count()
    }

    fn warnings(&self) -> usize {
        self.problems
            .iter()
            .filter(|finding| finding.level == Level::Warning)
            .count()
    }
}

/// Groups findings by area, ordering areas by their worst severity first so
/// the problematic parts of the host surface before the healthy ones.
fn group(report: &PreflightReport) -> Vec<AreaGroup<'_>> {
    let mut areas: Vec<Area> = report
        .findings
        .iter()
        .map(|finding| Area::of(finding.code))
        .collect();
    areas.sort_unstable();
    areas.dedup();

    let mut groups: Vec<AreaGroup<'_>> = areas
        .into_iter()
        .map(|area| AreaGroup {
            area,
            problems: Vec::new(),
            passed: 0,
        })
        .collect();

    for finding in &report.findings {
        let area = Area::of(finding.code);
        if let Some(group) = groups.iter_mut().find(|group| group.area == area) {
            if finding.level == Level::Ok {
                group.passed += 1;
            } else {
                group.problems.push(finding);
            }
        }
    }

    groups.sort_by_key(|group| {
        let severity = if group.blockers() > 0 {
            0
        } else if group.warnings() > 0 {
            1
        } else {
            2
        };
        (severity, group.area)
    });
    groups
}

/// Renders the whole Doctor panel: a summary strip, a status bar and one
/// collapsible section per area.
pub(crate) fn panel<'a>(
    theme: &Theme,
    report: &'a PreflightReport,
    action: &impl Fn(&Finding) -> Option<Ui<'a>>,
) -> Ui<'a> {
    let (blockers, warnings, passed) = report.counts();
    let total = report.findings.len();
    let groups = group(report);

    let mut items: Vec<Ui<'a>> = Vec::with_capacity(groups.len() + 2);
    items.push(summary(theme, blockers, warnings, passed, total));
    if total > 0 {
        items.push(status_bar(theme, blockers, warnings, passed, total));
    }
    for group in &groups {
        items.push(area_section(theme, group, action));
    }
    column(items).spacing(layout::GAP_SM).into()
}

/// Badges for the overall verdict plus a hint for the collapsible sections.
fn summary<'a>(
    theme: &Theme,
    blockers: usize,
    warnings: usize,
    passed: usize,
    total: usize,
) -> Ui<'a> {
    let badges: Vec<Ui<'a>> = vec![
        t::badge(format!("{blockers} blockers"), Tone::Error),
        t::badge(format!("{warnings} warnings"), Tone::Warning),
        t::badge(format!("{passed} passed"), Tone::Success),
    ];
    let badges_row: Ui<'a> = row(badges).spacing(layout::GAP_SM).into();
    column![
        badges_row,
        t::muted(
            theme,
            format!("{total} checks grouped by area; open a section for details."),
        ),
    ]
    .spacing(layout::GAP_2XS)
    .into()
}

/// A thin segmented bar showing the share of blockers, warnings and passes.
fn status_bar<'a>(
    theme: &Theme,
    blockers: usize,
    warnings: usize,
    passed: usize,
    total: usize,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    let segment = |value: usize, color: Color| -> Ui<'a> {
        if value == 0 {
            return container(text("")).into();
        }
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "a status bar resolves about a thousand positions"
        )]
        let portion = ((value as f64 / total as f64) * 1000.0).round() as u16;
        container(text(""))
            .width(Length::FillPortion(portion))
            .height(6.0)
            .style(move |_| container::Style {
                background: Some(iced::Background::Color(color)),
                border: iced::Border {
                    radius: 3.0.into(),
                    ..iced::Border::default()
                },
                ..container::Style::default()
            })
            .into()
    };
    let parts: Vec<Ui<'a>> = vec![
        segment(blockers, palette.destructive),
        segment(warnings, palette.chart[1]),
        segment(passed, palette.primary),
    ];
    container(row(parts))
        .width(Length::Fill)
        .height(6.0)
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(palette.muted)),
            border: iced::Border {
                radius: 4.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// One collapsible area: problems when opened, a "passed" summary otherwise.
fn area_section<'a>(
    theme: &Theme,
    group: &AreaGroup<'a>,
    action: &impl Fn(&Finding) -> Option<Ui<'a>>,
) -> Ui<'a> {
    let header = |expanded: bool| area_header(theme, group, expanded);
    let content: Ui<'a> = if group.problems.is_empty() {
        t::muted(theme, format!("All {} checks passed.", group.passed))
    } else {
        let rows: Vec<Ui<'a>> = group
            .problems
            .iter()
            .map(|finding| {
                widgets::finding_row(
                    theme,
                    finding.code,
                    finding.level,
                    finding.message.clone(),
                    action(finding),
                )
            })
            .collect();
        let mut items: Vec<Ui<'a>> = vec![column(rows).spacing(layout::GAP_XS).into()];
        if group.passed > 0 {
            items.push(t::muted(
                theme,
                format!("{} more checks passed.", group.passed),
            ));
        }
        column(items).spacing(layout::GAP_XS).into()
    };
    let content = t::list_tray(theme, content);
    shadcn_iced::collapsible::custom(header(false), header(true), content).into()
}

/// Section header: icon, title, worst-severity badge and a chevron.
fn area_header<'a>(theme: &Theme, group: &AreaGroup<'a>, expanded: bool) -> Ui<'a> {
    let glyph: Ui<'a> = match Icon::from_name(group.area.icon()) {
        Some(icon) => icon.sized(15).into(),
        // Never the title: the title is rendered right next to the glyph.
        None => text("•").size(15.0).into(),
    };
    let status: Ui<'a> = if group.blockers() > 0 {
        t::badge(format!("{} blockers", group.blockers()), Tone::Error)
    } else if group.warnings() > 0 {
        t::badge(format!("{} warnings", group.warnings()), Tone::Warning)
    } else {
        t::muted(theme, format!("{} passed", group.passed))
    };
    let chevron: Ui<'a> = match Icon::from_name(if expanded {
        "chevron-down"
    } else {
        "chevron-right"
    }) {
        Some(icon) => icon.sized(14).into(),
        None => text(if expanded { "▾" } else { "▸" }).size(12.0).into(),
    };
    row![glyph, text(group.area.title()).size(14.0), status]
        .spacing(layout::GAP_SM)
        .align_y(iced::Alignment::Center)
        .push(chevron)
        .width(Length::Fill)
        .padding(2)
        .into()
}

#[cfg(test)]
mod tests {
    use crate::ui::doctor::Area;
    use crate::ui::doctor::group;
    use reims_platform::Finding;
    use reims_platform::Level;
    use reims_platform::PreflightReport;

    fn finding(code: &'static str, level: Level) -> Finding {
        Finding {
            code,
            level,
            message: format!("{code} message"),
        }
    }

    fn report(cases: &[(&'static str, Level)]) -> PreflightReport {
        PreflightReport {
            findings: cases
                .iter()
                .map(|(code, level)| finding(code, *level))
                .collect(),
            disable_video_decode: false,
            allow_wgpu: true,
            gpu_selection: reims_platform::GpuSelection::Default,
        }
    }

    #[test]
    fn codes_map_to_their_areas() {
        assert_eq!(Area::of("virtualization"), Area::Host);
        assert_eq!(Area::of("whpx_reset"), Area::Windows);
        assert_eq!(Area::of("vulkan_ge_13"), Area::Graphics);
        assert_eq!(Area::of("kvm"), Area::Linux);
        assert_eq!(Area::of("audio"), Area::Audio);
        assert_eq!(Area::of("unknown_new_check"), Area::Other);
    }

    #[test]
    fn areas_keep_only_non_ok_findings() {
        let report = report(&[
            ("host", Level::Ok),
            ("virtualization", Level::Blocker),
            ("whpx", Level::Warning),
            ("vulkan", Level::Ok),
        ]);
        let groups = group(&report);
        let host = groups.iter().find(|g| g.area == Area::Host).expect("host");
        assert_eq!(host.problems.len(), 1);
        assert_eq!(host.problems[0].code, "virtualization");
        assert_eq!(host.passed, 1);
        assert_eq!(host.blockers(), 1);
        let windows = groups
            .iter()
            .find(|g| g.area == Area::Windows)
            .expect("windows");
        assert_eq!(windows.problems.len(), 1);
        assert_eq!(windows.warnings(), 1);
    }

    #[test]
    fn areas_with_blockers_sort_first() {
        let report = report(&[
            ("audio", Level::Warning),
            ("kvm", Level::Blocker),
            ("desktop", Level::Ok),
        ]);
        let groups = group(&report);
        assert_eq!(groups[0].area, Area::Linux);
        assert_eq!(groups[1].area, Area::Audio);
        assert_eq!(groups[2].area, Area::Host);
    }

    #[test]
    fn a_clean_report_groups_every_passing_finding() {
        let report = report(&[
            ("host", Level::Ok),
            ("whpx", Level::Ok),
            ("vulkan", Level::Ok),
        ]);
        let groups = group(&report);
        for group in &groups {
            assert!(group.problems.is_empty());
            assert_eq!(group.passed, 1);
        }
        assert!(
            groups
                .iter()
                .all(|g| g.blockers() == 0 && g.warnings() == 0)
        );
    }
}
