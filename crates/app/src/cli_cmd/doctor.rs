use std::path::Path;

use serde_json::{Value, json};

use super::{CmdOutcome, vm_config};
use crate::Diagnosis;

pub(super) fn doctor_outcome(root: &Path) -> CmdOutcome {
    let ram = vm_config(root).map_or_else(
        |_| reims_core::contracts::DEFAULT_RAM_MIB.to_string(),
        |config| config.ram_mib.to_string(),
    );
    // A CLI process never holds a bridge session, so it cannot know the
    // guest-agent state: `Unknown` (no finding) is the honest answer here.
    let diagnosis = crate::diagnose(root, &ram, crate::GuestAgentState::Unknown);
    outcome_from(&diagnosis)
}

/// The CLI rendering of one diagnosis: the counters and every finding as
/// JSON, the non-Ok rows as human text, and exit code 1 when any check
/// blocks (scripts gate on it).
pub(super) fn outcome_from(diagnosis: &Diagnosis) -> CmdOutcome {
    let (blockers, warnings, passed) = diagnosis.report.counts();
    let findings: Vec<Value> = diagnosis
        .report
        .findings
        .iter()
        .map(|finding| {
            json!({
                "code": finding.code,
                "level": finding.level.label(),
                "message": finding.message,
            })
        })
        .collect();
    let mut human = format!("{blockers} blockers · {warnings} warnings · {passed} passed\n");
    for finding in &diagnosis.report.findings {
        if finding.level != reims_platform::Level::Ok {
            human.push_str(&format!(
                "[{:>7}] {}: {}\n",
                finding.level.label(),
                finding.code,
                finding.message
            ));
        }
    }
    let mut outcome = CmdOutcome::ok(
        json!({
            "blockers": blockers,
            "warnings": warnings,
            "passed": passed,
            "findings": findings,
        }),
        human.trim_end().to_owned(),
    );
    if blockers > 0 {
        outcome.code = 1;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::outcome_from;
    use crate::Diagnosis;
    use reims_platform::{Finding, Level, PreflightReport};

    fn finding(code: &'static str, level: Level) -> Finding {
        Finding {
            code,
            level,
            variant: "",
            params: Vec::new(),
            message: format!("{code} message"),
        }
    }

    /// A diagnosis carrying `findings`; every other field is the neutral
    /// value a headless run has.
    fn diagnosis(findings: Vec<Finding>) -> Diagnosis {
        Diagnosis {
            report: PreflightReport {
                findings,
                disable_video_decode: false,
                allow_wgpu: true,
                gpu_selection: reims_platform::GpuSelection::Default,
            },
            gpus: Vec::new(),
            auto_gpu: None,
            gpu_probe_ok: true,
            fixes: Vec::new(),
            whpx_pending_reboot: false,
            available_memory_mib: 4096,
            logical_cpus: 8,
            physical_cpus: 4,
            screen_resolution: None,
            network_adapters: Vec::new(),
            capture_available: false,
        }
    }

    /// `reims --cli doctor` is what scripts and support run: a blocker must
    /// be a non-zero exit code, warnings alone must not, and the JSON must
    /// carry every finding while the human text leaves the Ok rows out.
    #[test]
    fn doctor_outcome_exit_code_follows_blockers_and_lists_every_finding() {
        let outcome = outcome_from(&diagnosis(vec![
            finding("blocker-a", Level::Blocker),
            finding("warning-b", Level::Warning),
            finding("ok-c", Level::Ok),
        ]));
        assert_eq!(outcome.code, 1, "a blocker fails the command");
        assert_eq!(outcome.data["blockers"], 1);
        assert_eq!(outcome.data["warnings"], 1);
        assert_eq!(outcome.data["passed"], 1);
        assert_eq!(
            outcome.data["findings"].as_array().map(Vec::len),
            Some(3),
            "the JSON carries every finding, Ok included: {}",
            outcome.data
        );
        assert!(outcome.human.contains("blocker-a"), "{}", outcome.human);
        assert!(outcome.human.contains("warning-b"), "{}", outcome.human);
        assert!(
            !outcome.human.contains("ok-c"),
            "Ok rows are left out of the human text: {}",
            outcome.human
        );

        // Warnings alone keep the exit code at 0: only a blocker gates a script.
        let outcome = outcome_from(&diagnosis(vec![finding("warning-b", Level::Warning)]));
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.data["blockers"], 0);
    }
}
