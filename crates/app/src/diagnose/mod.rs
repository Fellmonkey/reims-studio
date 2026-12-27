//! Host diagnosis (Doctor): preflight checks, findings and applied fixes.
//!
//! The facade keeps the orchestration and the iced glue: the Doctor run and
//! finish tasks, the diagnosis assembly and the fix application tasks. The
//! pieces live in submodules re-exported here, so callers keep using
//! `crate::diagnose::*` unchanged:
//!
//! - `context`: the preflight input mapped from already-probed host facts,
//!   and the DNS context of one Doctor run.
//! - `findings`: the pure finding builders (guest agent, DNS, clip tool,
//!   UsbDk, monitors, data paths, migration, suspend, stream, raw disks,
//!   bridge VMs) with no `Studio` or spawn dependency.
//! - `summary`: stable finding ids and the completion-toast summary.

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
use reims_platform::Finding;
use reims_platform::Level;
use reims_platform::PreflightDoctor;
use reims_platform::WhpxState;
use reims_platform::available_memory_mib;
use std::path::Path;

mod context;
mod findings;
mod summary;

#[cfg(test)]
mod tests;

pub(crate) use context::*;
pub(crate) use findings::*;
pub(crate) use summary::*;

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
    let dns_ctx = dns_doctor_context(studio, &agent_state);
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                diagnose_with_dns(&root, &ram, agent_state, dns_ctx)
            })
            .await
            {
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
    let dns_ctx = dns_doctor_context(studio, &agent_state);
    let diagnosis = diagnose_with_dns(
        &studio.portable_root,
        &studio.form.ram,
        agent_state,
        dns_ctx,
    );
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
            studio.doctor.network_adapters = diagnosis.network_adapters;
            studio.doctor.capture_available = diagnosis.capture_available;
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
                    crate::ui::theme::NoticeText::key("toast-action-review"),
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

/// Collects real host facts, probes every ICD manifest, then adds the
/// bundle's own checks. Returns the GPU choice along with the report.
///
/// The DNS context here is derived from the stored `vm.toml` files
/// under `root/vms/*` (any `system` VM wins, then `doh`), with no
/// guest report (`guest_active: None`): the CLI/doctor callers hold
/// no bridge session, so the guest half of the dns finding cannot
/// fire on this path — exactly the `Unknown` semantics. GUI entry
/// points use [`diagnose_with_dns`] with the live context instead.
pub(crate) fn diagnose(root: &Path, ram: &str, agent_state: crate::GuestAgentState) -> Diagnosis {
    diagnose_with_dns(root, ram, agent_state, dns_context_from_disk(root))
}

/// [`diagnose`] with an explicit DNS context (see
/// [`DnsDoctorContext`]).
pub(crate) fn diagnose_with_dns(
    root: &Path,
    ram: &str,
    agent_state: crate::GuestAgentState,
    dns_ctx: DnsDoctorContext,
) -> Diagnosis {
    let os = HostOs::current();
    let planned_memory = ram.trim().parse::<u64>().ok();
    let fixes_memory = planned_memory.unwrap_or(DEFAULT_RAM_MIB);
    // The expensive probe groups are independent and process-bound
    // (PowerShell batches, per-ICD `reims-ctl` spawns, `Get-Disk`):
    // run them on scoped threads and assemble the findings in exactly
    // the historical order below. A panicked probe thread degrades to
    // the same neutral result its own failure paths produce (the
    // facts thread recomputes inline, the rest fall back to empty).
    let (engine, gpu, engine_versions, facts, fixes, raw_disks) = std::thread::scope(|scope| {
        let facts_thread = scope.spawn(|| host_facts::collect(root));
        let fixes_thread = scope.spawn(move || host_setup::fixes(os, fixes_memory, root));
        let raw_thread = scope.spawn(move || reims_platform::list_raw_disks(root));
        let engine_thread = scope.spawn(move || {
            let engine = cli::check(root, cli::Mode::Check);
            let tools = engine.as_ref().ok().map(|value| value.engine_id.clone());
            let ctl = tools.as_ref().map(|id| tool(root, id, Tool::ReimsCtl));
            let gpu = gpu_probe::probe(ctl.as_deref());
            let versions = tools.as_ref().map(|id| {
                (
                    tool_version(&tool(root, id, Tool::Qemu)),
                    tool_version(&tool(root, id, Tool::ReimsUtil)),
                    CtlClient::at(root, id.clone()).stream_supported(),
                )
            });
            (engine, gpu, versions)
        });
        let facts = facts_thread
            .join()
            .unwrap_or_else(|_| host_facts::collect(root));
        let fixes = fixes_thread.join().unwrap_or_default();
        let raw_disks = raw_thread.join().unwrap_or_else(|_| Ok(Vec::new()));
        let (engine, gpu, engine_versions) = engine_thread.join().unwrap_or_else(|_| {
            (
                Err(String::from("engine check thread panicked")),
                gpu_probe::Probe::default(),
                None,
            )
        });
        (engine, gpu, engine_versions, facts, fixes, raw_disks)
    });
    let tools = engine.as_ref().ok().map(|value| value.engine_id.clone());
    let auto_gpu = gpu.best();
    let available_memory_mib = available_memory_mib();
    let mut input = preflight_input(
        os,
        &facts,
        &gpu,
        planned_memory,
        available_memory_mib,
        count_windowed_vms(root),
    );
    // The bridge-linux preflight rule speaks only when a startable
    // bridge VM exists (the old app-level finding's gate, now carried
    // as an input fact): an engine bundle to start VMs at all, and at
    // least one stored VM configured for bridge mode.
    input.network.linux_bridge_vms = if tools.is_some() {
        bridge_vm_count(root)
    } else {
        0
    };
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
        let (qemu_version, util_version, _stream_supported) =
            engine_versions.clone().unwrap_or((None, None, false));
        if let Some(version) = &qemu_version {
            report.findings.push(Finding {
                code: "qemu",
                level: Level::Ok,
                variant: "",
                params: vec![(String::from("version"), version.clone())],
                message: format!("{version} from the installed bundle."),
            });
        }
        let util = tool(root, engine_id, Tool::ReimsUtil);
        let util_version = util_version.clone();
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
    // The arm64 firmware only matters where arm64 VMs can be created at all:
    // the same `arm64_vm_supported` predicate the Create button and its
    // handler read, so the check can never disagree with the button.
    if crate::vm::arm64_vm_supported() {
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
        // The stream-netdev probe is a bundle fact (the installed QEMU's
        // `-netdev help`), not a host fact, so — like the suspend finding
        // above — it rides outside `PreflightInput`, which is built from
        // host facts alone.
        report.findings.push(stream_finding(
            engine_versions.as_ref().is_some_and(|versions| versions.2),
        ));
        report.findings.push(raw_disks_finding(&raw_disks));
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
    if let Some(finding) = dns_finding(
        dns_ctx.mode,
        facts.dns_probed,
        facts.dns_servers.is_empty(),
        dns_ctx.guest_active,
    ) {
        report.findings.push(finding);
    }
    if let Some(finding) = clip_tool_finding(os, reims_platform::bundled_clip_tool_resolved()) {
        report.findings.push(finding);
    }
    if os == HostOs::Windows
        && let Some(finding) = usbdk_finding(usb_vm_count(root) > 0)
    {
        report.findings.push(finding);
    }
    if os == HostOs::Linux
        && let Some(finding) = monitors_finding(
            // Empty display variables count as unset — the platform
            // session spelling (guest_window_session_is_wayland).
            std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()),
            std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
        )
    {
        report.findings.push(finding);
    }
    // On Linux an empty raw-disk listing usually means the account
    // cannot open disk devices yet (no disk-group udev rule): when
    // the `raw-disks` host fix is offered, name it as the remedy —
    // the finding's Apply button already resolves to that fix by
    // shared code, this only says so in words.
    if os == HostOs::Linux
        && fixes.iter().any(|fix| fix.code == "raw-disks" && !fix.done)
        && let Some(finding) = report
            .findings
            .iter_mut()
            .find(|finding| finding.code == "raw-disks" && finding.variant == "no-access")
    {
        finding.message.push_str(
            " Apply the raw disk access fix to grant your account read/write \
             access to disk devices through the disk group.",
        );
    }
    if let Some(finding) = data_paths_finding(root) {
        report.findings.push(finding);
    }
    if let Some(finding) = data_migrate_incomplete_finding(root) {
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
        network_adapters: facts.network_adapters,
        capture_available: facts.capture_available,
    }
}

/// Runs an elevated fix off the UI thread. The UAC/pkexec prompt can wait for
/// the user indefinitely; blocking `update()` on it froze the whole app.
pub(crate) fn apply_fix_task(
    fix: host_setup::HostFix,
    tr: &crate::i18n::Translator,
    root: &Path,
) -> Task<Message> {
    let label = crate::ui::doctor::localized_fix_title(&fix, tr);
    let code = fix.code.to_owned();
    let restart = fix.restart;
    let os = HostOs::current();
    let root = root.to_path_buf();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                // The TAP-Windows fix runs its bundled driver files
                // from the portable cache: stage them first (the
                // elevated command then installs from those paths).
                if fix.code == "tap-windows" {
                    host_setup::extract_tap_driver(&root)?;
                }
                host_setup::apply(os, &fix, &root)
            })
            .await
            {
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
/// the generic no-autofix notice below. One alias breaks the pattern on
/// purpose: the `bridge-linux` preflight finding is answered by the
/// `bridge-prepare` fix (which creates the shared `reimsbr0` bridge),
/// because the finding names the whole prerequisite set while the fix
/// only creates the bridge.
fn doctor_fix<'a>(fixes: &'a [host_setup::HostFix], code: &str) -> Option<&'a host_setup::HostFix> {
    // The `capture-driver` finding is answered by the `tap-windows`
    // silent driver install (the free Npcap installer's wizard cannot
    // be driven unattended, and bundling it would be a redistribution
    // its license does not allow).
    let wanted = match code {
        "bridge-linux" => "bridge-prepare",
        "capture-driver" => "tap-windows",
        _ => code,
    };
    fixes.iter().find(|fix| fix.code == wanted)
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
        return apply_fix_task(fix, &studio.locale.translator, &studio.portable_root);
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
        let network = CtlClient::for_studio(studio).and_then(|client| {
            client.run(crate::actions::ctl::argv::set_network_args(
                &studio.vm.name,
                true,
            ))
        });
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
