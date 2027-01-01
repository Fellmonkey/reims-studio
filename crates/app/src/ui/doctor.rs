//! Hierarchical Doctor panel: areas -> findings.
//!
//! The flat finding list grew with every probe; grouping findings by host area
//! keeps the Doctor readable as new checks are added. Each area is a
//! collapsible section whose header shows the area icon, its name and the
//! worst severity inside it. Opening it reveals the problems (and only them);
//! passing checks are summarized per area instead of listed, so a healthy host
//! stays one glance long.

use iced::advanced::Widget as _;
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
            "host"
            | "filesystem"
            | "memory"
            | "virtualization"
            | "desktop"
            | "cpu_hybrid"
            | "host-dns"
            | "data-paths-stale"
            | "data-migrate-incomplete" => Self::Host,
            "whpx" | "hyperv_hypervisor" | "whpx_reset" => Self::Windows,
            "color_depth" | "wgpu" | "vulkan" | "vulkan_ge_13" | "gpu" | "wayland_nvidia"
            | "vm-suspend" | "xkbcommon_x11" => Self::Graphics,
            "kernel" | "kvm" | "udmabuf" | "udmabuf.list_limit" | "vm.max_map_count"
            | "lru_gen min_ttl_ms" | "usb" | "amd_debug_kernel" | "bridge-linux" => Self::Linux,
            "audio" => Self::Audio,
            _ => Self::Other,
        }
    }

    /// Title shown in the section header, in the active locale.
    pub(crate) fn title(self, tr: &crate::i18n::Translator) -> String {
        let key = match self {
            Self::Host => "doctor-area-host",
            Self::Windows => "doctor-area-windows",
            Self::Graphics => "doctor-area-graphics",
            Self::Linux => "doctor-area-linux",
            Self::Audio => "doctor-area-audio",
            Self::Other => "doctor-area-other",
        };
        tr.format(key)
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

/// The finding's text in the active locale: re-rendered from its
/// code/variant/params when the bundle has that key, otherwise the
/// platform's English rendering (the fallback for untranslated checks).
pub(crate) fn localized_message(finding: &Finding, tr: &crate::i18n::Translator) -> String {
    let slug = finding.code.replace(['.', ' ', '_'], "-");
    let key = if finding.variant.is_empty() {
        let level = match finding.level {
            Level::Ok => "ok",
            Level::Warning => "warning",
            Level::Blocker => "blocker",
        };
        format!("finding-{slug}-{level}")
    } else {
        format!("finding-{slug}-{}", finding.variant)
    };
    if !tr.has(&key) {
        return finding.message.clone();
    }
    let args = crate::i18n::make_args(
        finding
            .params
            .iter()
            .map(|(name, value)| (name.as_str(), crate::i18n::owned_arg(value.clone())))
            .collect::<Vec<_>>(),
    );
    tr.format_args(&key, Some(&args))
}

/// A host fix's title in the active locale, re-rendered from its code
/// when the bundle has `fix-<code>-title`, else the producer's English.
pub(crate) fn localized_fix_title(
    fix: &crate::host_setup::HostFix,
    tr: &crate::i18n::Translator,
) -> String {
    let slug = fix.code.replace(['.', ' ', '_'], "-");
    let key = format!("fix-{slug}-title");
    if tr.has(&key) {
        tr.format(&key)
    } else {
        fix.title.clone()
    }
}

/// A host fix's detail in the active locale (`fix-<code>-detail`, or
/// `fix-<code>-<variant>` for state-dependent wording), else English.
pub(crate) fn localized_fix_detail(
    fix: &crate::host_setup::HostFix,
    tr: &crate::i18n::Translator,
) -> String {
    let slug = fix.code.replace(['.', ' ', '_'], "-");
    let key = if fix.variant.is_empty() {
        format!("fix-{slug}-detail")
    } else {
        format!("fix-{slug}-{}", fix.variant)
    };
    if !tr.has(&key) {
        return fix.detail.clone();
    }
    let args = crate::i18n::make_args(
        fix.params
            .iter()
            .map(|(name, value)| (name.as_str(), crate::i18n::owned_arg(value.clone())))
            .collect::<Vec<_>>(),
    );
    tr.format_args(&key, Some(&args))
}

/// Renders the whole Doctor panel: a summary strip, a status bar and one
/// collapsible section per area. The report borrow is independent of the
/// returned elements' lifetime (findings render to owned text), so callers
/// may pass a locally built report.
pub(crate) fn panel<'a>(
    theme: &Theme,
    tr: &crate::i18n::Translator,
    report: &PreflightReport,
    action: &impl Fn(&Finding) -> Option<Ui<'a>>,
) -> Ui<'a> {
    let (blockers, warnings, passed) = report.counts();
    let total = report.findings.len();
    let groups = group(report);

    let mut items: Vec<Ui<'a>> = Vec::with_capacity(groups.len() + 2);
    items.push(summary(theme, tr, blockers, warnings, passed, total));
    if total > 0 {
        items.push(status_bar(
            theme,
            tr.locale().is_rtl(),
            blockers,
            warnings,
            passed,
            total,
        ));
    }
    for group in &groups {
        items.push(area_section(theme, tr, group, action));
    }
    column(items).spacing(layout::GAP_SM)._boxed()
}

/// Badges for the overall verdict plus a hint for the collapsible sections.
fn summary<'a>(
    theme: &Theme,
    tr: &crate::i18n::Translator,
    blockers: usize,
    warnings: usize,
    passed: usize,
    total: usize,
) -> Ui<'a> {
    let mut badges: Vec<Ui<'a>> = vec![
        t::badge(
            tr.format_count(
                "doctor-blockers",
                u64::try_from(blockers).unwrap_or(u64::MAX),
            ),
            Tone::Error,
        ),
        t::badge(
            tr.format_count(
                "doctor-warnings",
                u64::try_from(warnings).unwrap_or(u64::MAX),
            ),
            Tone::Warning,
        ),
        t::badge(
            tr.format_count("doctor-passed", u64::try_from(passed).unwrap_or(u64::MAX)),
            Tone::Success,
        ),
    ];
    if tr.locale().is_rtl() {
        badges.reverse();
    }
    let badges_row: Ui<'a> = row(badges).spacing(layout::GAP_SM).wrap()._boxed();
    column![
        badges_row,
        t::muted(
            theme,
            tr.format_args(
                "doctor-panel-total",
                Some(&crate::i18n::make_args([(
                    "total",
                    crate::i18n::num_arg(u64::try_from(total).unwrap_or(u64::MAX))
                )])),
            ),
        ),
    ]
    .spacing(layout::GAP_2XS)
    ._boxed()
}

/// A thin segmented bar showing the share of blockers, warnings and passes.
fn status_bar<'a>(
    theme: &Theme,
    rtl: bool,
    blockers: usize,
    warnings: usize,
    passed: usize,
    total: usize,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    let segment = |value: usize, color: Color| -> Ui<'a> {
        if value == 0 {
            return container(text(""))._boxed();
        }
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "counts come from report.findings with total = findings.len() (only called when total > 0), so value/total is in 0..=1 and the portion fits u16"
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
            ._boxed()
    };
    let mut parts: Vec<Ui<'a>> = vec![
        segment(blockers, palette.destructive),
        segment(warnings, palette.chart[1]),
        segment(passed, palette.primary),
    ];
    if rtl {
        parts.reverse();
    }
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
        ._boxed()
}

/// One collapsible area: problems when opened, a "passed" summary otherwise.
fn area_section<'a>(
    theme: &Theme,
    tr: &crate::i18n::Translator,
    group: &AreaGroup<'_>,
    action: &impl Fn(&Finding) -> Option<Ui<'a>>,
) -> Ui<'a> {
    let header = |expanded: bool| area_header(theme, tr, group, expanded);
    let content: Ui<'a> = if group.problems.is_empty() {
        t::muted(
            theme,
            tr.format_count(
                "doctor-area-all-passed",
                u64::try_from(group.passed).unwrap_or(u64::MAX),
            ),
        )
    } else {
        let rows: Vec<Ui<'a>> = group
            .problems
            .iter()
            .map(|finding| {
                widgets::finding_row(
                    theme,
                    tr.locale().is_rtl(),
                    finding.code,
                    finding.level,
                    localized_message(finding, tr),
                    action(finding),
                )
            })
            .collect();
        let mut items: Vec<Ui<'a>> = vec![column(rows).spacing(layout::GAP_XS)._boxed()];
        if group.passed > 0 {
            items.push(t::muted(
                theme,
                tr.format_count(
                    "doctor-area-more-passed",
                    u64::try_from(group.passed).unwrap_or(u64::MAX),
                ),
            ));
        }
        column(items).spacing(layout::GAP_XS)._boxed()
    };
    let content = t::list_tray(theme, content);
    shadcn_iced::collapsible::custom(header(false), header(true), content)._boxed()
}

/// Section header: icon, title, worst-severity badge and a chevron.
fn area_header<'a, 'g>(
    theme: &Theme,
    tr: &crate::i18n::Translator,
    group: &AreaGroup<'g>,
    expanded: bool,
) -> Ui<'a> {
    let glyph: Ui<'a> = match Icon::from_name(group.area.icon()) {
        Some(icon) => icon.sized(15)._boxed(),
        // Never the title: the title is rendered right next to the glyph.
        None => text("•").size(15.0)._boxed(),
    };
    let status: Ui<'a> = if group.blockers() > 0 {
        t::badge(
            tr.format_count(
                "doctor-blockers",
                u64::try_from(group.blockers()).unwrap_or(u64::MAX),
            ),
            Tone::Error,
        )
    } else if group.warnings() > 0 {
        t::badge(
            tr.format_count(
                "doctor-warnings",
                u64::try_from(group.warnings()).unwrap_or(u64::MAX),
            ),
            Tone::Warning,
        )
    } else {
        t::muted(
            theme,
            tr.format_count(
                "doctor-passed",
                u64::try_from(group.passed).unwrap_or(u64::MAX),
            ),
        )
    };
    let rtl = tr.locale().is_rtl();
    let chevron: Ui<'a> = match Icon::from_name(if expanded {
        "chevron-down"
    } else if rtl {
        "chevron-left"
    } else {
        "chevron-right"
    }) {
        Some(icon) => icon.sized(14)._boxed(),
        None => text(if expanded {
            "▾"
        } else if rtl {
            "◂"
        } else {
            "▸"
        })
        .size(12.0)
        ._boxed(),
    };
    let mut items: Vec<Ui<'a>> = vec![
        glyph,
        text(group.area.title(tr)).size(14.0)._boxed(),
        status,
        iced::widget::Space::new().width(Length::Fill)._boxed(),
        chevron,
    ];
    // In LTR the chevron sits at the row's right edge (reading end); in
    // RTL the whole header mirrors so the glyph starts at the right and the
    // chevron lands at the left, still at the reading end.
    if rtl {
        items.reverse();
    }
    row(items)
        .spacing(layout::GAP_SM)
        .align_y(iced::Alignment::Center)
        .width(Length::Fill)
        .padding(2)
        ._boxed()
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
            variant: "",
            params: Vec::new(),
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
        assert_eq!(Area::of("host-dns"), Area::Host);
        assert_eq!(Area::of("data-paths-stale"), Area::Host);
        assert_eq!(Area::of("data-migrate-incomplete"), Area::Host);
        assert_eq!(Area::of("whpx_reset"), Area::Windows);
        assert_eq!(Area::of("vulkan_ge_13"), Area::Graphics);
        assert_eq!(Area::of("vm-suspend"), Area::Graphics);
        assert_eq!(Area::of("kvm"), Area::Linux);
        assert_eq!(Area::of("bridge-linux"), Area::Linux);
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
    fn underscore_codes_resolve_to_hyphenated_bundle_keys() {
        // Bundle keys are hyphenated (`fix-hyperv-hypervisor-title`, like
        // `finding-hyperv-hypervisor-blocker`); the underscore in a code
        // must slug to a hyphen or the localization silently never hits.
        let fix = crate::host_setup::HostFix {
            code: "hyperv_hypervisor",
            title: String::from("English fallback title"),
            detail: String::from("English fallback detail"),
            variant: "pending",
            params: Vec::new(),
            command: String::from("dism"),
            mutation: None,
            done: false,
            restart: true,
        };
        let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(
            crate::ui::doctor::localized_fix_title(&fix, &english),
            "Microsoft Hyper-V Hypervisor"
        );
        let russian = crate::i18n::Translator::new(crate::i18n::Locale::RUSSIAN);
        assert_ne!(
            crate::ui::doctor::localized_fix_detail(&fix, &russian),
            "English fallback detail",
            "pending detail must render from the ru bundle"
        );
        let finding = finding("hyperv_hypervisor", Level::Blocker);
        assert!(
            crate::ui::doctor::localized_message(&finding, &english).contains("dism /online"),
            "finding-hyperv-hypervisor-blocker must resolve"
        );
        assert_eq!(Area::of("hyperv_hypervisor"), Area::Windows);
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
