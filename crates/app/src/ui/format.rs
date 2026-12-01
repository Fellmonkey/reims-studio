//! Pure formatting of reports and states, testable without a renderer.

use reims_platform::preflight::PreflightReport;

use crate::ui::theme::Tone;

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

#[cfg(test)]
mod tests {
    use super::*;
    use reims_platform::preflight::{Finding, GpuSelection, Level};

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
}
