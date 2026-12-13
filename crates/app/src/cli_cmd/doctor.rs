use std::path::Path;

use serde_json::{Value, json};

use super::{CmdOutcome, vm_config};

pub(super) fn doctor_outcome(root: &Path) -> CmdOutcome {
    let ram = vm_config(root).map_or_else(
        |_| reims_core::contracts::DEFAULT_RAM_MIB.to_string(),
        |config| config.ram_mib.to_string(),
    );
    // A CLI process never holds a bridge session, so it cannot know the
    // guest-agent state: `Unknown` (no finding) is the honest answer here.
    let diagnosis = crate::diagnose(root, &ram, crate::GuestAgentState::Unknown);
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
