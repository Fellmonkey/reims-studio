//! Stable finding ids and the Doctor completion-toast summary.

use crate::Studio;
use reims_platform::Finding;
use reims_platform::Level;
use reims_platform::PreflightReport;

/// Stable signature of all non-passing Doctor findings.
pub(crate) fn warning_signature(report: &PreflightReport) -> Option<String> {
    let mut codes: Vec<String> = report
        .findings
        .iter()
        .filter(|finding| finding.level != Level::Ok)
        .map(|finding| format!("{}:{}", finding.code, finding.message))
        .collect();
    if codes.is_empty() {
        return None;
    }
    codes.sort();
    Some(codes.join("|"))
}

/// The stable id of one finding for the persisted Doctor baseline:
/// its `code`, qualified by `variant` where the producer words the
/// same code several ways (the WHPX blockers, the guest-agent
/// states, ...). Two runs report "the same" finding iff their ids
/// match; a variant change is a genuinely new finding, while a mere
/// rewording of `message`/`params` is not.
pub(crate) fn finding_id(finding: &Finding) -> String {
    if finding.variant.is_empty() {
        finding.code.to_owned()
    } else {
        format!("{}:{}", finding.code, finding.variant)
    }
}

/// Ids of a report's non-passing findings, in report order,
/// deduplicated (a producer emitting the same check twice must not
/// look like two findings to the diff).
pub(crate) fn non_ok_finding_ids(report: &PreflightReport) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for finding in &report.findings {
        if finding.level == Level::Ok {
            continue;
        }
        let id = finding_id(finding);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// What the Doctor completion toast must say beyond the ordinary
/// "checks complete" line, when the run has anything to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DoctorSummary {
    /// Blocking findings in this run.
    pub blockers: usize,
    /// Warning findings in this run.
    pub warnings: usize,
    /// Findings whose id was absent from the previous completed run
    /// (always 0 on a first run: there is no baseline to be new
    /// against, and the toast must not claim otherwise).
    pub new_count: usize,
    /// The first new finding in report order, for the toast's
    /// "first: ..." line; `None` when nothing is new.
    pub first_new: Option<Finding>,
}

/// The completion-toast summary for a finished run, or `None` for
/// the ordinary informational toast: a clean run, or a run whose
/// non-passing set is exactly the previous completed run's (text
/// unchanged). A first run (`previous: None`) and a run where
/// findings only disappeared both summarize with counts and no
/// "new" claim — only ids the baseline never held count as new.
pub(crate) fn doctor_summary(
    previous: Option<&[String]>,
    report: &PreflightReport,
) -> Option<DoctorSummary> {
    let (blockers, warnings, _) = report.counts();
    if blockers + warnings == 0 {
        return None;
    }
    let summary = |new_ids: Vec<String>| {
        let first_new = report
            .findings
            .iter()
            .find(|finding| finding.level != Level::Ok && new_ids.contains(&finding_id(finding)))
            .cloned();
        Some(DoctorSummary {
            blockers,
            warnings,
            new_count: new_ids.len(),
            first_new,
        })
    };
    let Some(previous) = previous else {
        return summary(Vec::new());
    };
    let current = non_ok_finding_ids(report);
    let new_ids: Vec<String> = current
        .iter()
        .filter(|id| !previous.contains(*id))
        .cloned()
        .collect();
    if new_ids.is_empty() {
        // Nothing new: identical set (order/duplicates aside) keeps
        // the ordinary toast; a shrunk set still summarizes the
        // remaining counts so the toast never hides live issues.
        let mut before = previous.to_vec();
        before.sort();
        before.dedup();
        let mut now = current;
        now.sort();
        if before == now {
            return None;
        }
    }
    summary(new_ids)
}

/// The summary toast's title: the blocker/warning counts in the
/// same wording as the Doctor card (`doctor-blockers` /
/// `doctor-warnings`, pluralized by Fluent).
pub(crate) fn doctor_summary_title(studio: &Studio, summary: &DoctorSummary) -> String {
    let mut parts: Vec<String> = Vec::new();
    if summary.blockers > 0 {
        parts.push(studio.locale.tr_count(
            "doctor-blockers",
            u64::try_from(summary.blockers).unwrap_or(u64::MAX),
        ));
    }
    if summary.warnings > 0 {
        parts.push(studio.locale.tr_count(
            "doctor-warnings",
            u64::try_from(summary.warnings).unwrap_or(u64::MAX),
        ));
    }
    parts.join(" · ")
}

/// The summary toast's description: the new findings with the first
/// one's localized cause, or — when nothing is new (first run, or
/// findings only disappeared) — the run's duration, exactly the
/// line the ordinary completion toast would have carried.
pub(crate) fn doctor_summary_description(
    studio: &Studio,
    summary: &DoctorSummary,
    elapsed_ms: u128,
) -> String {
    if summary.new_count > 0
        && let Some(first_new) = &summary.first_new
    {
        let cause = crate::ui::doctor::localized_message(first_new, &studio.locale.translator);
        return studio.locale.translator.format_args(
            "act-doctor-new-first",
            Some(&crate::i18n::make_args([
                (
                    "count",
                    crate::i18n::num_arg(u64::try_from(summary.new_count).unwrap_or(u64::MAX)),
                ),
                ("cause", crate::i18n::owned_arg(cause)),
            ])),
        );
    }
    studio.locale.tr_args(
        "act-completed-in",
        &crate::i18n::make_args([(
            "ms",
            crate::i18n::num_arg(u64::try_from(elapsed_ms).unwrap_or(u64::MAX)),
        )]),
    )
}

/// Where the summary toast's Review action leads: the Doctor step
/// while the setup wizard is up, the Settings page's Doctor card
/// afterwards (the only two places results render).
pub(crate) fn doctor_results_stage(studio: &Studio) -> crate::Page {
    match studio.stage {
        crate::Page::Setup(_) => crate::Page::Setup(crate::SetupStep::Doctor),
        _ => crate::Page::Settings,
    }
}
