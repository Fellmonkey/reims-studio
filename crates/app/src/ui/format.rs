//! Pure formatting of reports and states, testable without a renderer.
//!
//! The screens ask this module for the text and tone of a state instead of
//! matching on that state themselves, so the same wording cannot drift between
//! the dashboard, the wizard and the settings screen.

use reims_platform::{Level, PreflightReport};

use crate::InstallerState;
use crate::ui::element::Ui;
use crate::ui::theme::Tone;
use crate::ui::widgets;

/// Dashboard verdict and its tone; blockers outrank warnings.
pub(crate) fn verdict(report: Option<&PreflightReport>) -> (String, Tone) {
    let Some(report) = report else {
        return (String::from("checks not run"), Tone::Warning);
    };
    let (blockers, warnings, _) = report.counts();
    if blockers > 0 {
        (format!("host has {blockers} blocker(s)"), Tone::Error)
    } else if warnings > 0 {
        (
            format!("host ready with {warnings} warning(s)"),
            Tone::Warning,
        )
    } else {
        (String::from("host ready"), Tone::Success)
    }
}

/// A human-readable size; the single formatter stays [`reims_core::units::size`].
pub(crate) fn bytes(bytes: u64) -> String {
    reims_core::units::size(bytes)
}

/// Badge text and tone for the installer state, in the dashboard wording.
pub(crate) fn badge_for(installer: &InstallerState) -> (String, Tone) {
    match installer {
        InstallerState::Ready => (String::from("Installer attached"), Tone::Success),
        InstallerState::Failed(error) => (format!("Installer: {error}"), Tone::Error),
        InstallerState::Downloading(message) => (message.clone(), Tone::Warning),
        InstallerState::Idle => (String::from("Installer not prepared"), Tone::Warning),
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
        assert_eq!(verdict(None).0, "checks not run");
        assert_eq!(
            verdict(Some(&report(&[]))),
            (String::from("host ready"), Tone::Success)
        );
        assert_eq!(
            verdict(Some(&report(&[Level::Ok, Level::Warning]))),
            (String::from("host ready with 1 warning(s)"), Tone::Warning)
        );
        assert_eq!(
            verdict(Some(&report(&[Level::Warning, Level::Blocker]))),
            (String::from("host has 1 blocker(s)"), Tone::Error)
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
        assert_eq!(
            badge_for(&InstallerState::Ready),
            (String::from("Installer attached"), Tone::Success)
        );
        assert_eq!(
            badge_for(&InstallerState::Idle),
            (String::from("Installer not prepared"), Tone::Warning)
        );
        assert_eq!(
            badge_for(&InstallerState::Downloading(String::from("Fetching"))),
            (String::from("Fetching"), Tone::Warning)
        );
        assert_eq!(
            badge_for(&InstallerState::Failed(String::from("bad image"))),
            (String::from("Installer: bad image"), Tone::Error)
        );
    }

    #[test]
    fn maybe_keeps_an_empty_slot() {
        let _: Ui<'_> = maybe(None);
        let _: Ui<'_> = maybe(Some(crate::ui::widgets::placeholder()));
    }
}
