//! `diagnostics export`: write a redacted diagnostics bundle (zip) for bug
//! reports — doctor findings, settings with secrets scrubbed, and the
//! on-disk launch/QEMU/serial logs tailed to a bounded size.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::{CmdOutcome, vm_config};

pub(super) fn export_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.len() > 1 {
        return CmdOutcome::usage("usage: diagnostics export [path.zip]");
    }
    // One config read serves ram (doctor sizing), the vm.json entry and
    // the log locations.
    let config = vm_config(root).ok();
    let ram = config.as_ref().map_or_else(
        || crate::DEFAULT_RAM_MIB.to_string(),
        |config| config.ram_mib.to_string(),
    );
    // As in the CLI doctor: no bridge session in this process, so the
    // guest-agent state is honestly `Unknown` (no finding).
    let diagnosis = crate::diagnose(root, &ram, crate::GuestAgentState::Unknown);
    let findings = crate::diagnostics::format_doctor_findings(&diagnosis.report.findings);
    let config_json = config
        .as_ref()
        .and_then(|config| serde_json::to_value(config).ok());
    let vm_name = config.map_or_else(
        || reims_engine_mgr::DEFAULT_VM.to_owned(),
        |config| config.name,
    );
    let logs = crate::diagnostics::collect_logs(root, &vm_name);

    let generated_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        });
    let target: PathBuf = args.first().map_or_else(
        || crate::diagnostics::default_export_path(root, generated_at_unix),
        PathBuf::from,
    );
    match crate::diagnostics::write_export(
        root,
        &target,
        generated_at_unix,
        findings,
        logs,
        config_json,
    ) {
        Ok(bytes) => CmdOutcome::ok(
            json!({ "path": target.display().to_string(), "bytes": bytes }),
            format!(
                "diagnostics bundle written to {} ({bytes} bytes, redacted)",
                target.display()
            ),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}
