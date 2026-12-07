//! Pure formatting of reports and states, testable without a renderer.
//!
//! The screens ask this module for the text and tone of a state instead of
//! matching on that state themselves, so the same wording cannot drift between
//! the dashboard, the wizard and the settings screen.

use reims_platform::{Level, PreflightReport};

use crate::InstallerState;
use crate::i18n::Translator;
use crate::ui::element::Ui;
use crate::ui::theme::Tone;
use crate::ui::widgets;

/// Dashboard verdict and its tone; blockers outrank warnings.
pub(crate) fn verdict(report: Option<&PreflightReport>, tr: &Translator) -> (String, Tone) {
    let count = |key: &str, value: usize| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                "count",
                crate::i18n::num_arg(u64::try_from(value).unwrap_or(u64::MAX)),
            )])),
        )
    };
    let Some(report) = report else {
        return (tr.format("verdict-not-run"), Tone::Warning);
    };
    let (blockers, warnings, _) = report.counts();
    if blockers > 0 {
        (count("verdict-blockers", blockers), Tone::Error)
    } else if warnings > 0 {
        (count("verdict-ready-warnings", warnings), Tone::Warning)
    } else {
        (tr.format("verdict-ready"), Tone::Success)
    }
}

/// A human-readable size; the single formatter stays [`reims_core::units::size`].
pub(crate) fn bytes(bytes: u64) -> String {
    reims_core::units::size(bytes)
}

/// Badge text and tone for the installer state, in the dashboard wording.
pub(crate) fn badge_for(installer: &InstallerState, tr: &Translator) -> (String, Tone) {
    match installer {
        InstallerState::Ready => (tr.format("install-badge-attached"), Tone::Success),
        InstallerState::Failed(error) => (
            tr.format_args(
                "installer-badge-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.clone()),
                )])),
            ),
            Tone::Error,
        ),
        InstallerState::Downloading(message) => (message.clone(), Tone::Warning),
        InstallerState::Idle => (tr.format("installer-badge-idle"), Tone::Warning),
    }
}

/// Severity rank used by [`count_findings`]; `Ok` is the lowest level.
const fn rank(level: Level) -> u8 {
    match level {
        Level::Ok => 0,
        Level::Warning => 1,
        Level::Blocker => 2,
    }
}

/// Counts findings at or above `min_level`.
pub(crate) fn count_findings(report: &PreflightReport, min_level: Level) -> usize {
    report
        .findings
        .iter()
        .filter(|finding| rank(finding.level) >= rank(min_level))
        .count()
}

/// Renders an optional slot, keeping the layout when it is absent.
pub(crate) fn maybe<'a>(element: Option<Ui<'a>>) -> Ui<'a> {
    element.unwrap_or_else(widgets::placeholder)
}

#[cfg(test)]
mod tests {
    use super::bytes;
    use crate::InstallerState;
    use crate::ui::element::Ui;
    use crate::ui::format::badge_for;
    use crate::ui::format::count_findings;
    use crate::ui::format::maybe;
    use crate::ui::format::verdict;
    use crate::ui::theme::Tone;
    use reims_platform::Level;
    use reims_platform::PreflightReport;
    use reims_platform::{Finding, GpuSelection};

    fn report(levels: &[Level]) -> PreflightReport {
        PreflightReport {
            findings: levels
                .iter()
                .enumerate()
                .map(|(index, level)| Finding {
                    code: "test",
                    level: *level,
                    variant: "",
                    params: Vec::new(),
                    message: format!("finding {index}"),
                })
                .collect(),
            disable_video_decode: false,
            allow_wgpu: true,
            gpu_selection: GpuSelection::Default,
        }
    }

    #[test]
    fn blockers_outrank_warnings_and_success_needs_a_clean_report() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(verdict(None, &tr).0, "checks not run");
        assert_eq!(
            verdict(Some(&report(&[])), &tr),
            (String::from("host ready"), Tone::Success)
        );
        assert_eq!(
            verdict(Some(&report(&[Level::Ok, Level::Warning])), &tr),
            (String::from("host ready with 1 warning"), Tone::Warning)
        );
        assert_eq!(
            verdict(Some(&report(&[Level::Warning, Level::Blocker])), &tr),
            (String::from("host has 1 blocker"), Tone::Error)
        );
    }

    #[test]
    fn counts_stop_at_the_requested_level() {
        let sample = report(&[Level::Ok, Level::Ok, Level::Warning, Level::Blocker]);
        assert_eq!(count_findings(&sample, Level::Ok), 4);
        assert_eq!(count_findings(&sample, Level::Warning), 2);
        assert_eq!(count_findings(&sample, Level::Blocker), 1);
        assert_eq!(count_findings(&report(&[]), Level::Ok), 0);
    }

    #[test]
    fn bytes_delegates_to_the_shared_size_formatter() {
        assert_eq!(bytes(1023), reims_core::units::size(1023));
        assert_eq!(bytes(1024 * 1024), "1 MiB");
        assert_eq!(bytes(0), "0 B");
    }

    #[test]
    fn every_installer_state_has_a_badge() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(
            badge_for(&InstallerState::Ready, &tr),
            (String::from("Installer attached"), Tone::Success)
        );
        assert_eq!(
            badge_for(&InstallerState::Idle, &tr),
            (String::from("Installer not prepared"), Tone::Warning)
        );
        assert_eq!(
            badge_for(&InstallerState::Downloading(String::from("Fetching")), &tr),
            (String::from("Fetching"), Tone::Warning)
        );
        assert_eq!(
            badge_for(&InstallerState::Failed(String::from("bad image")), &tr),
            (String::from("Installer: bad image"), Tone::Error)
        );
    }

    #[test]
    fn maybe_keeps_an_empty_slot() {
        let _: Ui<'_> = maybe(None);
        let _: Ui<'_> = maybe(Some(crate::ui::widgets::placeholder()));
    }
}
