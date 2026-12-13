//! Host diagnosis (Doctor): preflight checks, findings and applied fixes.
use crate::ActionKind;
use crate::ActionResult;
use crate::AppResult;
use crate::CtlClient;
use crate::DEFAULT_RAM_MIB;
use crate::Diagnosis;
use crate::InstallerKind;
use crate::Message;
use crate::Studio;
use crate::cli;
use crate::count_windowed_vms;
use crate::finish_action;
use crate::gpu_probe;
use crate::host_facts;
use crate::host_setup;
use crate::set_vm_settings;
use crate::state::Job;
use crate::tool_version;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use iced::Task;
use reims_core::prelude::HostOs;
use reims_engine_mgr::Tool;
use reims_engine_mgr::tool;
use reims_platform::AudioInput;
use reims_platform::Finding;
use reims_platform::GpuInput;
use reims_platform::HostInput;
use reims_platform::Level;
use reims_platform::LinuxInput;
use reims_platform::PreflightDoctor;
use reims_platform::PreflightInput;
use reims_platform::PreflightReport;
use reims_platform::VulkanInput;
use reims_platform::WhpxState;
use reims_platform::available_memory_mib;
use std::path::Path;

/// Runs the Doctor on a background task: the real host probes (PowerShell on
/// Windows, vulkaninfo on Linux) can take seconds and must not freeze the UI.
pub(crate) fn run_doctor(studio: &mut Studio) -> Task<Message> {
    studio.pending_action = Some(Job::start(ActionKind::Doctor));
    studio.doctor.busy = true;
    studio.status = Notice::info(studio.locale.tr("doctor-checking"));
    studio.toasts.busy(
        studio.locale.tr("act-checking-title"),
        Some(studio.locale.tr("act-checking-desc")),
    );
    let root = studio.portable_root.clone();
    let ram = studio.form.ram.clone();
    // The guest-agent finding rides the live bridge state at run time: a
    // Doctor rerun while the VM runs can see an outdated install, while
    // the boot-time run (no report yet) stays silent — see
    // `guest_agent_finding`.
    let agent_state = crate::guest_agent_state(
        studio.bridge.network_report.as_deref(),
        crate::vm::GUEST_AGENT_EXPECTED_VERSION,
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || diagnose(&root, &ram, agent_state)).await {
                Ok(report) => Ok(report),
                Err(error) => Err(format!("doctor task failed: {error}")),
            }
        },
        Message::DoctorFinished,
    )
}

#[cfg(test)]
pub(crate) fn diagnose_into(studio: &mut Studio) {
    studio.pending_action = Some(Job::start(ActionKind::Doctor));
    let agent_state = crate::guest_agent_state(
        studio.bridge.network_report.as_deref(),
        crate::vm::GUEST_AGENT_EXPECTED_VERSION,
    );
    let diagnosis = diagnose(&studio.portable_root, &studio.form.ram, agent_state);
    finish_doctor(studio, Ok(diagnosis));
}

pub(crate) fn finish_doctor(studio: &mut Studio, result: Result<Diagnosis, String>) {
    studio.doctor.busy = false;
    match result {
        Ok(diagnosis) => {
            // Keep the advisory acknowledgment when the findings did not
            // change; a different set must be acknowledged again.
            let signature = warning_signature(&diagnosis.report);
            studio.doctor.warning_signature = match signature {
                Some(signature)
                    if studio.doctor.warning_signature.as_deref() == Some(signature.as_str()) =>
                {
                    studio.doctor.warning_signature.clone()
                }
                _ => None,
            };
            // Diff against the previous completed run while the
            // report is still ours to borrow (the summary decides
            // the completion toast below; the ids become the next
            // run's baseline).
            let summary = doctor_summary(
                studio.doctor.previous_finding_ids.as_deref(),
                &diagnosis.report,
            );
            let current_ids = non_ok_finding_ids(&diagnosis.report);
            studio.doctor.ran_at = Some(std::time::Instant::now());
            studio.doctor.report = Some(diagnosis.report);
            studio.gpu.gpus = diagnosis.gpus;
            studio.gpu.auto_choice = diagnosis.auto_gpu;
            studio.gpu.probe_ok = diagnosis.gpu_probe_ok;
            studio.doctor.fixes = diagnosis.fixes;
            studio.doctor.whpx_pending_reboot = diagnosis.whpx_pending_reboot;
            studio.metrics.host_available_mib = Some(diagnosis.available_memory_mib);
            studio.metrics.cpu_logical = diagnosis.logical_cpus;
            studio.metrics.cpu_physical = diagnosis.physical_cpus;
            studio.metrics.screen_native = diagnosis.screen_resolution;
            studio.logs.push(studio.locale.tr("act-doctor-done-log"));
            // The completion toast carries the summary when this run
            // has anything to report (see `doctor_summary`): the
            // ordinary finish toast is replaced by a warning/error
            // toast naming the blocker/warning counts, what is new
            // since the last completed run, and a Review action to
            // the results. An unchanged or clean run keeps the
            // ordinary informational completion toast.
            let elapsed = studio
                .pending_action
                .as_ref()
                .map_or(0, |job| job.elapsed_ms());
            let toast_id = finish_action(studio, ActionKind::Doctor, ActionResult::Succeeded);
            if let Some(summary) = &summary {
                studio.toasts.dismiss(toast_id);
                let kind = if summary.blockers > 0 {
                    ToastKind::Error
                } else {
                    ToastKind::Warning
                };
                studio.toasts.push_with_action(
                    doctor_summary_title(studio, summary),
                    Some(doctor_summary_description(studio, summary, elapsed)),
                    kind,
                    studio.locale.tr("toast-action-review"),
                    Message::Stage(doctor_results_stage(studio)),
                );
            }
            studio.status = Notice::info(studio.locale.tr("act-doctor-complete"));
            // The completed run becomes the diff baseline for the
            // next one, in memory and on disk (best effort: a failed
            // prefs write leaves the in-memory baseline correct for
            // this session and the next completed run retries).
            studio.doctor.previous_finding_ids = Some(current_ids);
            let prefs = crate::actions::current_ui_prefs(studio);
            let _ = crate::ui::save_ui_prefs(&studio.portable_root, &prefs);
        }
        Err(error) => {
            studio.doctor.report = None;
            studio.doctor.warning_signature = None;
            finish_action(studio, ActionKind::Doctor, ActionResult::Failed);
            studio.status = Notice::error(error);
        }
    }
}

/// Builds the Pre-Flight input from facts that were already probed.
///
/// Kept apart from [`diagnose`] so the mapping is a pure transformation: the
/// probes stay in one place and the translation into [`PreflightInput`] can be
/// checked without touching the host.
pub(crate) fn preflight_input(
    os: HostOs,
    facts: &host_facts::Facts,
    gpu: &gpu_probe::Probe,
    planned_memory: Option<u64>,
    available_memory_mib: u64,
    windowed_vms: usize,
) -> PreflightInput {
    let nvidia = facts.nvidia
        || gpu
            .gpus
            .iter()
            .any(|device| device.label.to_ascii_lowercase().contains("nvidia"));
    // Vendor scope for the /dev/udmabuf rule: confirmed AMD (vendor id
    // 0x1002, or a Radeon label) blocks, a fully probed non-AMD list clears,
    // anything else stays unknown and only warns.
    let amd_gpu = if gpu.gpus.iter().any(|device| {
        device.vendor_id == 0x1002 || device.label.to_ascii_lowercase().contains("radeon")
    }) {
        Some(true)
    } else if gpu.answered && !gpu.gpus.is_empty() {
        Some(false)
    } else {
        None
    };
    PreflightInput {
        host: HostInput {
            os,
            filesystem: facts.filesystem.clone(),
            available_memory_mib,
            virtualization_enabled: facts.virtualization_enabled,
            hyperv_hypervisor_enabled: facts.hyperv_hypervisor_enabled,
            whpx: facts.whpx,
            color_depth: facts.color_depth,
            elevated: facts.elevated,
            cpu_vendor: facts.cpu_vendor,
            desktop_session: facts.desktop_session,
            windowed_vms,
            hybrid_cpu: None,
            whpx_reset_partition: None,
            xkbcommon_x11: facts.xkbcommon_x11_present,
        },
        linux: LinuxInput {
            kernel_release: facts.kernel_release.clone(),
            kvm_accessible: facts.kvm_accessible,
            kvm_ignore_msrs: facts.kvm_ignore_msrs,
            udmabuf_accessible: facts.udmabuf_accessible,
            vm_max_map_count: facts.vm_max_map_count,
            min_ttl_ms: facts.min_ttl_ms,
            udev_rule_present: facts.udev_rule_present,
            usb_devices_usable: facts.usb_devices_usable,
            amd_debug_kernel: facts
                .kernel_release
                .as_deref()
                .is_some_and(|release| release.contains("debug")),
        },
        vulkan: VulkanInput {
            gpu_count: if facts.vulkan_probed {
                // Direct ash enumeration is authoritative; an empty result here
                // really means no visible physical device.
                facts.gpu_count
            } else if gpu.answered {
                gpu.gpus.len()
            } else {
                facts.gpu_count
            },
            identical_gpu_ids: if gpu.answered {
                gpu.identical_ids
            } else {
                facts.identical_gpu_ids
            },
            old_vulkan_loader: facts.old_vulkan_loader || gpu.old_loader,
            vulkan_loader: facts.vulkan_loader || gpu.answered,
            vulkan_probed: gpu.answered || facts.vulkan_probed,
            vulkan_ge_13: facts.vulkan_ge_13,
            vulkan_min_version: facts.vulkan_min_version,
        },
        gpu: GpuInput {
            nvidia_gpu: nvidia,
            amd_gpu,
            planned_memory_mib: planned_memory.unwrap_or(0),
            wayland_nvidia: nvidia && std::env::var_os("WAYLAND_DISPLAY").is_some(),
        },
        audio: AudioInput {
            audio_enabled: true,
            sound_output: facts.sound_output,
            sound_input: facts.sound_input,
        },
    }
}

/// Collects real host facts, probes every ICD manifest, then adds the
/// bundle's own checks. Returns the GPU choice along with the report.
pub(crate) fn diagnose(root: &Path, ram: &str, agent_state: crate::GuestAgentState) -> Diagnosis {
    let os = HostOs::current();
    let engine = cli::check(root, cli::Mode::Check);
    let tools = engine.as_ref().ok().map(|value| value.engine_id.clone());
    let ctl = tools.as_ref().map(|id| tool(root, id, Tool::ReimsCtl));
    let gpu = gpu_probe::probe(ctl.as_deref());
    let facts = host_facts::collect(root);
    // On Windows this probes WHPX through PowerShell: do it once here, not
    // on every rendered frame. Calling it from `view()` froze the app.
    let planned_memory = ram.trim().parse::<u64>().ok();
    let fixes = host_setup::fixes(os, planned_memory.unwrap_or(DEFAULT_RAM_MIB));
    let auto_gpu = gpu.best();
    let available_memory_mib = available_memory_mib();
    let input = preflight_input(
        os,
        &facts,
        &gpu,
        planned_memory,
        available_memory_mib,
        count_windowed_vms(root),
    );
    let mut report = PreflightDoctor.check(&input);
    if gpu.answered
        && let Some(finding) = report
            .findings
            .iter_mut()
            .find(|finding| finding.code == "gpu")
    {
        if gpu.gpus.is_empty() {
            finding.variant = "icd-none";
        }
        finding.message = if gpu.gpus.is_empty() {
            String::from("The ICD probe found no physical GPU.")
        } else {
            format!(
                "{} · best for the guest: {}",
                gpu.gpus
                    .iter()
                    .map(|device| device.label.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                auto_gpu
                    .as_ref()
                    .map_or_else(|| "none".to_owned(), |choice| choice.driver_file.clone())
            )
        };
        if gpu.gpus.is_empty() {
            finding.level = Level::Warning;
        }
    }
    if let Some(finding) = report
        .findings
        .iter_mut()
        .find(|finding| finding.code == "udmabuf")
        && !facts.udmabuf_accessible
        && let Some(group) = &facts.udmabuf_group
    {
        finding.message.push_str(" It belongs to group ");
        finding.message.push_str(group);
        finding.message.push('.');
        finding.variant = "group";
        finding.params = vec![(String::from("group"), group.clone())];
    }
    report.findings.push(Finding {
        code: "engine",
        level: if engine.is_ok() {
            Level::Ok
        } else {
            Level::Warning
        },
        variant: if engine.is_ok() { "" } else { "not-ready" },
        params: match &engine {
            Ok(value) => vec![(String::from("id"), value.engine_id.clone())],
            Err(error) => vec![(String::from("error"), error.clone())],
        },
        message: match &engine {
            Ok(value) => format!("Engine bundle {} is usable.", value.engine_id),
            Err(error) => format!("Engine bundle not ready yet: {error}"),
        },
    });
    if let Some(engine_id) = &tools {
        if let Some(version) = tool_version(&tool(root, engine_id, Tool::Qemu)) {
            report.findings.push(Finding {
                code: "qemu",
                level: Level::Ok,
                variant: "",
                params: vec![(String::from("version"), version.clone())],
                message: format!("{version} from the installed bundle."),
            });
        }
        let util = tool(root, engine_id, Tool::ReimsUtil);
        let util_version = tool_version(&util);
        report.findings.push(Finding {
            code: "reims-util",
            level: if util.is_file() {
                Level::Ok
            } else {
                Level::Warning
            },
            variant: match &util_version {
                Some(_) => "",
                None if util.is_file() => "no-answer",
                None => "missing",
            },
            params: match &util_version {
                Some(version) => vec![(String::from("version"), version.clone())],
                None => Vec::new(),
            },
            message: util_version.unwrap_or_else(|| {
                if util.is_file() {
                    String::from("Bundled, but --version did not answer.")
                } else {
                    String::from("Missing: the macOS installer cannot be prepared.")
                }
            }),
        });
    }
    // The arm64 firmware only matters where arm64 guests can run at all: on
    // an x86-64 build there is no arm64 platform to start one on (the only
    // engines shipped are x86-64), so the check is not even reported there.
    if cfg!(target_arch = "aarch64") {
        let ambrosia = root
            .join("reims-ctl-data")
            .join("ambrosia")
            .join("ambrosia-0.1.3.bin");
        report.findings.push(Finding {
            code: "ambrosia",
            level: if ambrosia.is_file() {
                Level::Ok
            } else {
                Level::Warning
            },
            variant: "",
            params: Vec::new(),
            message: if ambrosia.is_file() {
                String::from("arm64 firmware is cached; arm64 VMs start offline.")
            } else {
                String::from(
                    "arm64 firmware is not cached; an arm64 VM's first start downloads it.",
                )
            },
        });
    }
    if let Some(engine_id) = &tools {
        let capture_override = std::env::var_os("METAL2VULKAN_CAPTURE_REPLAY")
            .map(|value| value.to_string_lossy().into_owned());
        report.findings.push(suspend_finding(
            crate::vm::engine_supports_suspend(root, engine_id),
            capture_override.as_deref(),
            gpu.answered && !gpu.gpus.is_empty(),
        ));
    }
    if planned_memory.is_none() {
        report.findings.push(Finding {
            code: "vm-memory",
            level: Level::Warning,
            variant: "",
            params: vec![
                (String::from("ram"), ram.to_owned()),
                (String::from("default"), DEFAULT_RAM_MIB.to_string()),
            ],
            message: format!(
                "VM memory '{ram}' is not a number; advice assumes {DEFAULT_RAM_MIB} MiB."
            ),
        });
    }
    if let Some(finding) = guest_agent_finding(agent_state) {
        report.findings.push(finding);
    }
    Diagnosis {
        report,
        gpus: gpu.gpus,
        auto_gpu,
        gpu_probe_ok: gpu.answered,
        fixes,
        whpx_pending_reboot: facts.whpx == WhpxState::PendingReboot,
        available_memory_mib,
        logical_cpus: facts.logical_cpus,
        physical_cpus: facts.physical_cpus,
        screen_resolution: facts.screen_resolution,
    }
}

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
fn doctor_summary_title(studio: &Studio, summary: &DoctorSummary) -> String {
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
fn doctor_summary_description(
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
fn doctor_results_stage(studio: &Studio) -> crate::Page {
    match studio.stage {
        crate::Page::Setup(_) => crate::Page::Setup(crate::SetupStep::Doctor),
        _ => crate::Page::Settings,
    }
}

/// Runs an elevated fix off the UI thread. The UAC/pkexec prompt can wait for
/// the user indefinitely; blocking `update()` on it froze the whole app.
pub(crate) fn apply_fix_task(
    fix: host_setup::HostFix,
    tr: &crate::i18n::Translator,
) -> Task<Message> {
    let label = crate::ui::doctor::localized_fix_title(&fix, tr);
    let code = fix.code.to_owned();
    let restart = fix.restart;
    let os = HostOs::current();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || host_setup::apply(os, &fix)).await {
                Ok(result) => result,
                Err(error) => Err(format!("fix task failed: {error}")),
            }
        },
        move |result| Message::FixApplied {
            label: label.clone(),
            code: code.clone(),
            result,
            restart,
        },
    )
}

/// The host fix answering a Doctor finding. Fix and finding share a code
/// by design (`whpx`, `udmabuf`, `kvm`, ...), so the `hyperv_hypervisor`
/// preflight blocker resolves to the elevated DISM fix registered under
/// the same code in [`host_setup::fixes`] instead of falling through to
/// the generic no-autofix notice below.
fn doctor_fix<'a>(fixes: &'a [host_setup::HostFix], code: &str) -> Option<&'a host_setup::HostFix> {
    fixes.iter().find(|fix| fix.code == code)
}

/// Applies the fix attached to a Doctor finding, where the user sees it.
pub(crate) fn apply_doctor_fix(studio: &mut Studio, code: &str) -> Task<Message> {
    let fix = doctor_fix(&studio.doctor.fixes, code).cloned();
    if let Some(fix) = fix {
        studio.doctor.fix_busy = true;
        studio.status = Notice::info(studio.locale.tr_args(
            "act-applying-fix-elevation",
            &crate::i18n::make_args([(
                "title",
                crate::i18n::owned_arg(crate::ui::doctor::localized_fix_title(
                    &fix,
                    &studio.locale.translator,
                )),
            )]),
        ));
        return apply_fix_task(fix, &studio.locale.translator);
    }
    studio.status = match code {
        "virtualization" => Notice::warning(studio.locale.tr("act-no-autofix-virtualization")),
        "vulkan" => Notice::warning(studio.locale.tr("act-no-autofix-vulkan")),
        _ => Notice::info(studio.locale.tr("act-no-autofix-generic")),
    };
    Task::none()
}

/// Ejects the installer after macOS has been installed (upstream `reims-ctl eject`).
pub(crate) fn apply_post_install(studio: &mut Studio) -> AppResult<()> {
    set_vm_settings(studio, Some(false))?;
    if studio.installer.kind == InstallerKind::Offline {
        // The offline install starts with the network off; bring it back once
        // the installer is out, as upstream's `eject` guidance says. The eject
        // itself has already succeeded, so a failure here is logged only.
        let network = CtlClient::for_studio(studio)
            .and_then(|client| client.run(&["set", &studio.vm_name, "--network", "true"]));
        if let Err(error) = network {
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-guest-network-not-restored", error.to_string()),
            );
        }
    }
    Ok(())
}

/// The Doctor's guest-agent finding, from the agent state derived at run
/// time (see `run_doctor`).
///
/// `Unknown` yields no finding at all, on purpose: the guest-agent state
/// is not a host fact this probe can collect — it exists only while a VM
/// runs and its bridge holds a report (the boot-time Doctor run, the
/// common case, always sees `Unknown`, as does every stopped VM, whose
/// report is cleared with the bridge). Warning there would fire on every
/// healthy install and train users to ignore Doctor. The dashboard badge
/// covers the live case; a Doctor rerun while the VM runs surfaces the
/// warning here. `Current` follows the existing pattern of the
/// bundle checks (`engine`, `qemu`, `reims-util`): an `Ok` row.
fn guest_agent_finding(state: crate::GuestAgentState) -> Option<Finding> {
    let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
    match state {
        crate::GuestAgentState::Unknown => None,
        crate::GuestAgentState::Current => Some(Finding {
            code: "guest-agent",
            level: Level::Ok,
            variant: "",
            params: vec![(String::from("version"), expected.to_owned())],
            message: format!("Guest agent reports the current version ({expected})."),
        }),
        crate::GuestAgentState::Outdated { reported } => Some(Finding {
            code: "guest-agent",
            level: Level::Warning,
            variant: "outdated",
            params: vec![
                (String::from("reported"), reported.clone()),
                (String::from("expected"), expected.to_owned()),
            ],
            message: format!(
                "Guest agent is outdated: guest reports {reported}, launcher has \
                 {expected}. Reinstall it from Guest tools on the dashboard."
            ),
        }),
        crate::GuestAgentState::Legacy => Some(Finding {
            code: "guest-agent",
            level: Level::Warning,
            variant: "legacy",
            params: vec![(String::from("expected"), expected.to_owned())],
            message: format!(
                "Guest agent is the legacy shell build, not this launcher's Rust \
                 agent ({expected}). Reinstall it from Guest tools on the dashboard."
            ),
        }),
    }
}

/// The Doctor's suspend finding, from the same facts the suspend path gates on.
///
/// Exactness is never table-driven: where capture-replay is safe is measured by the
/// engine's own empirical probe (five guarded copies through a capture-replay
/// allocation) when a VM starts, and this finding only reports the preconditions
/// that probe needs — an engine advertising `vm-suspend`, a probed GPU, and no
/// environment override short-circuiting the probe either way.
fn suspend_finding(supports: bool, capture_override: Option<&str>, gpu_probed: bool) -> Finding {
    let (level, variant, message): (Level, &'static str, &'static str) = if !supports {
        (
            Level::Warning,
            "engine",
            "This engine does not advertise vm-suspend; suspend to disk is unavailable.",
        )
    } else {
        match capture_override {
            Some("0") => (
                Level::Warning,
                "opted-out",
                "Suspend is disabled by METAL2VULKAN_CAPTURE_REPLAY=0 in the environment.",
            ),
            Some("1") => (
                Level::Warning,
                "forced",
                "METAL2VULKAN_CAPTURE_REPLAY=1 forces capture-replay without the probe; a divergent driver can corrupt textures.",
            ),
            _ if gpu_probed => (
                Level::Ok,
                "",
                "Suspend is ready: capture-replay is probed empirically at VM start and kept only where it copies exactly.",
            ),
            _ => (
                Level::Warning,
                "gpu-unknown",
                "No probed GPU yet: suspend exactness is decided by the engine's empirical probe at VM start.",
            ),
        }
    };
    Finding {
        code: "vm-suspend",
        level,
        variant,
        params: Vec::new(),
        message: String::from(message),
    }
}

#[cfg(test)]
mod tests {
    use super::guest_agent_finding;
    use super::suspend_finding;
    use crate::GuestAgentState;
    use reims_platform::Level;

    #[test]
    fn guest_agent_unknown_yields_no_doctor_finding() {
        // A stopped VM (or a boot-time Doctor run before any report) is
        // the normal state, not a problem: no row, no warning spam.
        assert_eq!(guest_agent_finding(GuestAgentState::Unknown), None);
    }

    #[test]
    fn guest_agent_outdated_and_legacy_warn_with_the_reinstall_action() {
        let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
        let outdated = guest_agent_finding(GuestAgentState::Outdated {
            reported: String::from("0.5.1"),
        })
        .expect("outdated warns");
        assert_eq!(outdated.code, "guest-agent");
        assert_eq!(outdated.level, Level::Warning);
        assert_eq!(outdated.variant, "outdated");
        assert!(
            outdated.message.contains("0.5.1") && outdated.message.contains(expected),
            "{}",
            outdated.message
        );
        assert!(
            outdated.message.contains("Reinstall"),
            "the finding names the remedy: {}",
            outdated.message
        );
        assert_eq!(
            outdated.params,
            vec![
                (String::from("reported"), String::from("0.5.1")),
                (String::from("expected"), expected.to_owned()),
            ]
        );

        let legacy = guest_agent_finding(GuestAgentState::Legacy).expect("legacy warns");
        assert_eq!(legacy.code, "guest-agent");
        assert_eq!(legacy.level, Level::Warning);
        assert_eq!(legacy.variant, "legacy");
        assert!(
            legacy.message.contains("legacy") && legacy.message.contains("Reinstall"),
            "{}",
            legacy.message
        );
    }

    #[test]
    fn guest_agent_current_is_an_ok_row() {
        let expected = crate::vm::GUEST_AGENT_EXPECTED_VERSION;
        let current = guest_agent_finding(GuestAgentState::Current).expect("current reports ok");
        assert_eq!(current.code, "guest-agent");
        assert_eq!(current.level, Level::Ok);
        assert_eq!(current.variant, "");
        assert!(current.message.contains(expected), "{}", current.message);
        assert_eq!(
            current.params,
            vec![(String::from("version"), expected.to_owned())]
        );
    }

    #[test]
    fn suspend_needs_an_engine_that_advertises_it() {
        let finding = suspend_finding(false, None, true);
        assert_eq!(finding.code, "vm-suspend");
        assert_eq!(finding.level, Level::Warning);
        assert_eq!(finding.variant, "engine");
    }

    #[test]
    fn suspend_reports_both_environment_overrides() {
        assert_eq!(suspend_finding(true, Some("0"), true).variant, "opted-out");
        assert_eq!(suspend_finding(true, Some("1"), true).variant, "forced");
        assert_eq!(suspend_finding(true, Some("0"), true).level, Level::Warning);
    }

    #[test]
    fn hyperv_hypervisor_finding_resolves_to_its_autofix() {
        // The preflight blocker's code is the host fix's code: clicking the
        // finding must find the elevated DISM fix, not the generic notice.
        let fixes = vec![crate::host_setup::HostFix {
            code: "hyperv_hypervisor",
            title: String::from("Microsoft Hyper-V Hypervisor"),
            detail: String::from("pending"),
            variant: "pending",
            params: Vec::new(),
            command: String::from(
                "dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart",
            ),
            done: false,
            restart: true,
        }];
        let fix = super::doctor_fix(&fixes, "hyperv_hypervisor").expect("autofix resolves");
        assert!(fix.restart, "enabling the feature needs a restart");
        assert!(super::doctor_fix(&fixes, "virtualization").is_none());
    }

    #[test]
    fn suspend_passes_only_with_a_probed_gpu_and_no_override() {
        let ready = suspend_finding(true, None, true);
        assert_eq!(ready.level, Level::Ok);
        assert_eq!(ready.variant, "");
        assert_eq!(suspend_finding(true, None, false).variant, "gpu-unknown");
        assert_eq!(
            suspend_finding(true, Some("anything-else"), true).level,
            Level::Ok
        );
    }

    fn report_with(findings: Vec<reims_platform::Finding>) -> reims_platform::PreflightReport {
        reims_platform::PreflightReport {
            findings,
            disable_video_decode: false,
            allow_wgpu: true,
            gpu_selection: reims_platform::GpuSelection::Default,
        }
    }

    fn finding(code: &'static str, variant: &'static str, level: Level) -> reims_platform::Finding {
        reims_platform::Finding {
            code,
            level,
            variant,
            params: Vec::new(),
            message: format!("{code} message"),
        }
    }

    #[test]
    fn finding_id_qualifies_the_variant_and_ids_skip_ok_rows() {
        assert_eq!(
            super::finding_id(&finding("gpu", "", Level::Warning)),
            "gpu"
        );
        assert_eq!(
            super::finding_id(&finding("gpu", "icd-none", Level::Warning)),
            "gpu:icd-none"
        );
        let report = report_with(vec![
            finding("engine", "", Level::Ok),
            finding("gpu", "icd-none", Level::Warning),
            finding("gpu", "icd-none", Level::Warning),
            finding("vm-memory", "", Level::Warning),
        ]);
        assert_eq!(
            super::non_ok_finding_ids(&report),
            vec![String::from("gpu:icd-none"), String::from("vm-memory")]
        );
    }

    #[test]
    fn doctor_summary_first_run_reports_counts_without_new() {
        // No baseline (first run after the update that learned the
        // persisted ids): counts only, never a "new" claim.
        let report = report_with(vec![
            finding("virtualization", "", Level::Blocker),
            finding("gpu", "", Level::Warning),
            finding("engine", "", Level::Ok),
        ]);
        let summary = super::doctor_summary(None, &report).expect("issues summarize");
        assert_eq!(summary.blockers, 1);
        assert_eq!(summary.warnings, 1);
        assert_eq!(summary.new_count, 0);
        assert!(summary.first_new.is_none());
    }

    #[test]
    fn doctor_summary_names_only_ids_absent_from_the_baseline() {
        let report = report_with(vec![
            finding("gpu", "", Level::Warning),
            finding("vm-memory", "", Level::Warning),
            finding("guest-agent", "legacy", Level::Warning),
        ]);
        let previous = vec![String::from("gpu")];
        let summary =
            super::doctor_summary(Some(&previous), &report).expect("new findings summarize");
        assert_eq!(summary.warnings, 3);
        assert_eq!(summary.new_count, 2);
        assert_eq!(
            summary.first_new.as_ref().map(|finding| finding.code),
            Some("vm-memory"),
            "the first new finding in report order is named"
        );

        // A clean previous run (persisted empty baseline) makes
        // every current issue new.
        let summary = super::doctor_summary(Some(&[]), &report).expect("issues summarize");
        assert_eq!(summary.new_count, 3);
    }

    #[test]
    fn doctor_summary_is_ordinary_when_the_set_is_unchanged() {
        let report = report_with(vec![
            finding("gpu", "", Level::Warning),
            finding("vm-memory", "", Level::Warning),
        ]);
        // Same ids, different order (producer order is not part of
        // the identity): no summary, the ordinary toast stands.
        let previous = vec![String::from("vm-memory"), String::from("gpu")];
        assert_eq!(super::doctor_summary(Some(&previous), &report), None);
    }

    #[test]
    fn doctor_summary_counts_without_new_when_findings_disappeared() {
        let report = report_with(vec![finding("gpu", "", Level::Warning)]);
        let previous = vec![String::from("gpu"), String::from("vm-memory")];
        let summary =
            super::doctor_summary(Some(&previous), &report).expect("live issue summarizes");
        assert_eq!(summary.warnings, 1);
        assert_eq!(summary.new_count, 0);
        assert!(summary.first_new.is_none());
    }

    #[test]
    fn doctor_summary_is_none_when_clean() {
        let report = report_with(vec![finding("engine", "", Level::Ok)]);
        assert_eq!(super::doctor_summary(None, &report), None);
        assert_eq!(super::doctor_summary(Some(&[]), &report), None);
    }
}
