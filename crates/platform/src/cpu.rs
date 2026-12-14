//! Hybrid CPU topology and QEMU-process tuning.
//!
//! Upstream reims-vgpu deliberately never binds threads: it relies on the OS
//! scheduler (Linux: a utilization floor on FIFO threads; Windows: an EcoQoS
//! opt-out for its own walk threads). Pinning the QEMU process itself is the
//! launcher's job, and this module is the launcher side of that split.
//!
//! The safety rule mirrors the one Reims-Go validated on real hybrid Intel
//! parts: pinning N vCPUs onto fewer than N+1 logical P-core threads stalls the
//! guest (XNU spinlock lock-holder preemption). On 3-tier parts (Core Ultra
//! 200: P+E+LP-E) the fallback is to pin P+E and exclude only the slow SoC
//! LP-E cores, never to oversubscribe the P-cores.

use std::fmt;

use thiserror::Error;

/// How a VM's QEMU process should be placed on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AffinityMode {
    /// Leave the process on every logical CPU.
    All,
    /// P-cores only (when there is headroom).
    PCores,
    /// All cores except the SoC LP-E cores.
    NonLpe,
}

/// One sampling of the host's CPU layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTopology {
    /// Logical processors visible to the process.
    pub logical_cpus: usize,
    /// Physical P-cores.
    pub p_cores: usize,
    /// Physical E-cores.
    pub e_cores: usize,
    /// Physical LP-E cores (only on 3-tier parts).
    pub lpe_cores: usize,
    /// True when the host mixes core efficiencies.
    pub has_hybrid: bool,
    /// Mask of P-core logical CPUs in group 0.
    pub p_mask: Option<u64>,
    /// Mask of P+E logical CPUs in group 0 (excludes LP-E).
    pub non_lpe_mask: Option<u64>,
}

impl CpuTopology {
    /// Probes the host. Never panics; a failed probe yields a homogeneous
    /// topology and the safe plan falls back to `All`.
    pub fn probe() -> Self {
        #[cfg(windows)]
        {
            windows_impl::probe_windows()
        }
        #[cfg(not(windows))]
        {
            probe_unix()
        }
    }

    /// Picks the safest affinity plan for `vcpus` guest vCPUs.
    ///
    /// The +1 headroom requirement leaves a logical CPU for QEMU's own I/O
    /// and vGPU threads next to the vCPUs; without it, XNU spinlock stalls
    /// appear on non-SMT hybrid parts (Core Ultra 200).
    pub fn select_safe_affinity(&self, vcpus: usize) -> AffinityPlan {
        if !self.has_hybrid || vcpus == 0 {
            return AffinityPlan::all();
        }
        let p_threads = self.p_mask.map_or(0, |mask| mask.count_ones() as usize);
        if p_threads > 0 && p_threads > vcpus {
            return AffinityPlan {
                mode: AffinityMode::PCores,
                mask: self.p_mask,
            };
        }
        let non_lpe_threads = self
            .non_lpe_mask
            .map_or(0, |mask| mask.count_ones() as usize);
        if self.lpe_cores > 0 && non_lpe_threads > vcpus {
            return AffinityPlan {
                mode: AffinityMode::NonLpe,
                mask: self.non_lpe_mask,
            };
        }
        AffinityPlan::all()
    }
}

/// A concrete placement choice for one VM start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AffinityPlan {
    /// The mode that produced `mask`.
    pub mode: AffinityMode,
    /// Group-0 mask to apply; `None` means "leave the scheduler alone".
    pub mask: Option<u64>,
}

impl AffinityPlan {
    /// No pinning: the host scheduler decides.
    pub const fn all() -> Self {
        Self {
            mode: AffinityMode::All,
            mask: None,
        }
    }

    /// Human summary for logs and the dashboard.
    pub fn describe(&self) -> String {
        match self.mask {
            Some(mask) => format!(
                "{} (mask 0x{:X})",
                match self.mode {
                    AffinityMode::PCores => "P-cores",
                    AffinityMode::NonLpe => "P+E cores",
                    AffinityMode::All => "all CPUs",
                },
                mask
            ),
            None => String::from("all CPUs (scheduler-managed)"),
        }
    }
}

impl fmt::Display for AffinityMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::All => "all",
            Self::PCores => "pcores",
            Self::NonLpe => "non_lpe",
        })
    }
}

/// Why one QEMU-process tuning step failed.
///
/// [`tune_qemu_process`] runs each step independently and reports failures
/// as lines in its returned text, so these errors normally surface through
/// that report (via [`std::fmt::Display`], byte-identical to the strings
/// the steps used before this type existed) rather than as the function's
/// own `Err`.
#[derive(Debug, Error)]
pub enum TuneError {
    /// The process could not be opened for tuning.
    #[cfg(windows)]
    #[error("OpenProcess({pid}) failed")]
    OpenProcessFailed {
        /// Process that could not be opened.
        pid: u32,
    },
    /// Setting the affinity mask failed.
    #[cfg(windows)]
    #[error("SetProcessAffinityMask({pid}, 0x{mask:X}) failed")]
    SetAffinityFailed {
        /// Process whose affinity was rejected.
        pid: u32,
        /// Mask that was rejected (group 0).
        mask: u64,
    },
    /// Disabling EcoQoS power throttling failed.
    #[cfg(windows)]
    #[error("SetProcessInformation({pid}, power throttling) failed")]
    PowerThrottlingFailed {
        /// Process that stayed throttled.
        pid: u32,
    },
    /// Setting the memory priority failed.
    #[cfg(windows)]
    #[error("SetProcessInformation({pid}, memory priority) failed")]
    MemoryPriorityFailed {
        /// Process whose priority was rejected.
        pid: u32,
    },
    /// The affinity mask named no CPUs, so `taskset` was never spawned.
    #[cfg(not(windows))]
    #[error("empty affinity mask")]
    EmptyAffinityMask,
    /// `taskset` could not be spawned.
    #[cfg(not(windows))]
    #[error("spawn taskset: {error}")]
    SpawnTasksetFailed {
        /// Spawn failure from the `taskset` invocation.
        #[source]
        error: std::io::Error,
    },
    /// `taskset` ran but exited nonzero with nothing on stderr.
    #[cfg(not(windows))]
    #[error("taskset -pac {cpu_list} {pid} exited {status}")]
    TasksetExited {
        /// CPU list passed to `taskset -c`.
        cpu_list: String,
        /// Process `taskset` was aimed at.
        pid: u32,
        /// How `taskset` exited.
        status: std::process::ExitStatus,
    },
    /// `taskset` ran but exited nonzero, reporting the failure on stderr.
    #[cfg(not(windows))]
    #[error("taskset -pac {cpu_list} {pid} failed: {detail}")]
    TasksetFailed {
        /// CPU list passed to `taskset -c`.
        cpu_list: String,
        /// Process `taskset` was aimed at.
        pid: u32,
        /// Trimmed stderr from `taskset`.
        detail: String,
    },
}

/// Applies the plan to a running process, then opts it out of Windows power
/// throttling and raises its memory priority. Each step is independent:
/// a failure reports it but does not mask the others.
///
/// On Linux the affinity plan is applied with `taskset -pac <cpus> <pid>`
/// (`-a` = all threads of the process, `-c` = cpu-list form; `-p` alone
/// would set only the main thread — verified against `taskset(1)`/`--help`,
/// where `-a` is documented as operating on all tasks for the pid). There
/// is no per-process power-throttling knob to clear on Linux and no
/// priority change here: affinity only, renice is future work. Each step
/// is independent and non-fatal, mirroring the Windows arm below: a
/// missing `taskset`, a dead pid, or a nonzero exit is reported in the
/// returned lines and placement is left scheduler-managed.
///
/// # Errors
///
/// Returns [`TuneError`] for a failed tuning step; in practice each step
/// reports its own failure in the returned lines (see above), so a missing
/// or dead `pid` is reported, not panicked on.
pub fn tune_qemu_process(pid: u32, vcpus: usize) -> Result<String, TuneError> {
    let mut lines: Vec<String> = Vec::new();
    let topology = CpuTopology::probe();
    let plan = topology.select_safe_affinity(vcpus);
    lines.push(format!("host: {topology}"));
    lines.push(format!("plan: {}", plan.describe()));

    #[cfg(windows)]
    {
        if let Some(mask) = plan.mask {
            match windows_impl::set_process_affinity(pid, mask) {
                Ok(()) => lines.push(format!("affinity applied to pid {pid}")),
                Err(error) => lines.push(format!("affinity failed: {error}")),
            }
        } else {
            lines.push("affinity left to the scheduler".to_owned());
        }
        match windows_impl::disable_eco_qos(pid) {
            Ok(()) => lines.push("EcoQoS throttling disabled".to_owned()),
            Err(error) => lines.push(format!("EcoQoS disable failed: {error}")),
        }
        match windows_impl::set_memory_priority(pid, 5) {
            Ok(()) => lines.push("memory priority 5 set".to_owned()),
            Err(error) => lines.push(format!("memory priority failed: {error}")),
        }
    }

    #[cfg(not(windows))]
    {
        lines.push(match plan.mask {
            Some(mask) => match apply_affinity_taskset(pid, mask) {
                Ok(()) => format!("affinity applied to pid {pid} via taskset"),
                Err(error) => format!(
                    "affinity via taskset failed: {error}; \
                     Linux: scheduler-managed placement left unchanged"
                ),
            },
            None => "Linux: scheduler-managed placement, no process tuning".to_owned(),
        });
    }

    Ok(lines.join("\n"))
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 process/topology calls are confined to this module; each block carries a SAFETY invariant"
)]
mod windows_impl {
    use super::TuneError;
    use crate::CpuTopology;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_INFORMATION, SetProcessAffinityMask, SetProcessInformation,
    };

    const PROCESS_POWER_THROTTLING_CLASS: i32 = 4;
    const PROCESS_MEMORY_PRIORITY_CLASS: i32 = 0;
    const POWER_THROTTLING_EXECUTION_SPEED: u32 = 1;
    const POWER_THROTTLING_CURRENT_VERSION: u32 = 1;

    #[repr(C)]
    struct ProcessPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }

    #[repr(C)]
    struct ProcessMemoryPriorityInformation {
        memory_priority: u32,
    }

    /// Opens a process for tuning and returns the handle.
    fn open_tune_handle(pid: u32) -> Result<HANDLE, TuneError> {
        // SAFETY: `PROCESS_SET_INFORMATION` with inherit=0 is a valid
        // request; the kernel validates `pid` and the null result is
        // checked before the handle is returned. On success the
        // caller owns the handle and closes it exactly once.
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return Err(TuneError::OpenProcessFailed { pid });
            }
            Ok(handle)
        }
    }

    /// Sets the process affinity mask (group 0).
    pub(super) fn set_process_affinity(pid: u32, mask: u64) -> Result<(), TuneError> {
        // SAFETY: `handle` is a fresh owned handle from
        // `open_tune_handle` (or an error return); `CloseHandle`
        // pairs it exactly once after the single affinity call.
        unsafe {
            let handle = open_tune_handle(pid)?;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "mask is the group-0 KAFFINITY over at most 64 logical CPUs; SetProcessAffinityMask takes the pointer-sized DWORD_PTR"
            )]
            let ok = SetProcessAffinityMask(handle, mask as usize);
            CloseHandle(handle);
            if ok == 0 {
                return Err(TuneError::SetAffinityFailed { pid, mask });
            }
        }
        Ok(())
    }

    /// Opts the process out of EcoQoS execution-speed throttling so the
    /// scheduler does not park unfocused QEMU threads on E/LP-E cores.
    pub(super) fn disable_eco_qos(pid: u32) -> Result<(), TuneError> {
        // SAFETY: `handle` is fresh and owned as in
        // `set_process_affinity`; `state` is a stack-local `#[repr(C)]`
        // value alive for the call and the size passed is exactly
        // `size_of::<ProcessPowerThrottlingState>()`, so the kernel
        // reads only that initialized struct. The handle is closed
        // exactly once after the call.
        unsafe {
            let handle = open_tune_handle(pid)?;
            let state = ProcessPowerThrottlingState {
                version: POWER_THROTTLING_CURRENT_VERSION,
                control_mask: POWER_THROTTLING_EXECUTION_SPEED,
                state_mask: 0,
            };
            let ok = SetProcessInformation(
                handle,
                PROCESS_POWER_THROTTLING_CLASS,
                &state as *const _ as *const core::ffi::c_void,
                u32::try_from(core::mem::size_of::<ProcessPowerThrottlingState>()).unwrap_or(0),
            );
            CloseHandle(handle);
            if ok == 0 {
                return Err(TuneError::PowerThrottlingFailed { pid });
            }
        }
        Ok(())
    }

    /// Raises the process memory priority (5 = below high, above normal).
    pub(super) fn set_memory_priority(pid: u32, priority: u32) -> Result<(), TuneError> {
        // SAFETY: `handle` is fresh and owned as in
        // `set_process_affinity`; `info` is a stack-local `#[repr(C)]`
        // value alive for the call and the size passed is exactly
        // `size_of::<ProcessMemoryPriorityInformation>()`, so the
        // kernel reads only that initialized struct. The handle is
        // closed exactly once after the call.
        unsafe {
            let handle = open_tune_handle(pid)?;
            let info = ProcessMemoryPriorityInformation {
                memory_priority: priority,
            };
            let ok = SetProcessInformation(
                handle,
                PROCESS_MEMORY_PRIORITY_CLASS,
                &info as *const _ as *const core::ffi::c_void,
                u32::try_from(core::mem::size_of::<ProcessMemoryPriorityInformation>())
                    .unwrap_or(0),
            );
            CloseHandle(handle);
            if ok == 0 {
                return Err(TuneError::MemoryPriorityFailed { pid });
            }
        }
        Ok(())
    }

    /// Windows hybrid topology via `GetLogicalProcessorInformationEx`.
    ///
    /// Efficiency tiers are byte values: the highest tier is P, the lowest is
    /// LP-E when three tiers exist, and everything between is E. Only group 0
    /// is represented in the masks; multi-socket group 1+ cores are left to
    /// the scheduler.
    pub(super) fn probe_windows() -> CpuTopology {
        const RELATION_PROCESSOR_CORE: i32 = 0;
        // First call asks for the buffer size.
        let mut needed: u32 = 0;
        // SAFETY: a null buffer with `&mut needed` is the documented
        // size-query form: the kernel writes only the required byte
        // count into the valid stack `u32` and reports failure via
        // the return code checked below.
        let rc = unsafe {
            GetLogicalProcessorInformationEx(
                RELATION_PROCESSOR_CORE,
                core::ptr::null_mut(),
                &mut needed,
            )
        };
        if rc == 0 || needed == 0 {
            return CpuTopology::homogeneous_fallback();
        }
        let mut buffer = vec![0u8; needed as usize];
        // SAFETY: `buffer` has `needed` bytes (as reported by the
        // size query above and still held in `needed` on entry), so
        // its pointer is valid for the kernel to write that many
        // bytes for the call's duration; on failure the kernel
        // writes at most the buffer size and updates `needed`,
        // which is checked below before any parsing.
        let rc = unsafe {
            GetLogicalProcessorInformationEx(
                RELATION_PROCESSOR_CORE,
                buffer.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
                &mut needed,
            )
        };
        if rc == 0 {
            return CpuTopology::homogeneous_fallback();
        }

        let (cores, eff_set) = super::CpuTopology::parse_windows_cores(&buffer);
        CpuTopology::from_windows_cores(cores, eff_set)
    }
}

#[cfg(not(windows))]
fn probe_unix() -> CpuTopology {
    let topology = probe_unix_from_sysfs_root(std::path::Path::new("/sys/devices/system/cpu"));
    if topology.logical_cpus > 0 {
        return topology;
    }
    // Sysfs enumeration found nothing (unreadable `/sys`): keep the old
    // `/proc/cpuinfo` count so the Doctor still reports a logical CPU
    // total, with no hybrid information.
    let logical = std::fs::read_to_string("/proc/cpuinfo")
        .map(|text| text.matches("processor").count())
        .unwrap_or(0);
    if logical == 0 {
        return CpuTopology::homogeneous_fallback();
    }
    CpuTopology {
        logical_cpus: logical,
        p_cores: 0,
        e_cores: 0,
        lpe_cores: 0,
        has_hybrid: false,
        p_mask: None,
        non_lpe_mask: None,
    }
}

/// One logical CPU's sysfs readings (Linux probe input).
#[cfg(any(not(windows), test))]
struct LinuxCpuReading {
    /// Logical CPU index (`cpuN`); also its bit position in the masks.
    index: usize,
    /// `topology/physical_package_id`, or 0 when unreadable.
    package_id: i64,
    /// `topology/core_id`; `None` when unreadable (each CPU then counts
    /// as its own physical core).
    core_id: Option<i64>,
    /// `cpufreq/cpuinfo_max_freq` in kHz; `None` when unreadable.
    max_freq_khz: Option<u64>,
}

/// Enumerates `cpu[0-9]+` directories under a sysfs CPU root and buckets
/// them into a topology. A missing/unreadable root yields the homogeneous
/// fallback, exactly like the Windows probe's failure path.
#[cfg(any(not(windows), test))]
fn probe_unix_from_sysfs_root(root: &std::path::Path) -> CpuTopology {
    let Ok(entries) = std::fs::read_dir(root) else {
        return CpuTopology::homogeneous_fallback();
    };
    let mut readings: Vec<LinuxCpuReading> = Vec::new();
    for entry in entries.flatten() {
        let Some(index) = entry.file_name().to_str().and_then(linux_cpu_index) else {
            continue;
        };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        readings.push(read_linux_cpu_reading(&path, index));
    }
    readings.sort_by_key(|reading| reading.index);
    linux_topology_from_readings(&readings)
}

/// Parses the `cpuN` suffix of a sysfs CPU directory name. Anything that
/// is not exactly `cpu` followed by decimal digits (`cpufreq`, `cpuidle`,
/// `cpuhp`, …) is not a logical CPU.
#[cfg(any(not(windows), test))]
fn linux_cpu_index(name: &str) -> Option<usize> {
    let digits = name.strip_prefix("cpu")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Reads one `cpuN` directory: core/package ids from `topology/` and the
/// maximum frequency from `cpufreq/`. Every file is best-effort — a
/// missing file (a VM without cpufreq, a container without topology)
/// leaves that reading `None` instead of failing the probe.
#[cfg(any(not(windows), test))]
fn read_linux_cpu_reading(dir: &std::path::Path, index: usize) -> LinuxCpuReading {
    let read_trimmed = |relative: &str| {
        std::fs::read_to_string(dir.join(relative))
            .ok()
            .map(|text| text.trim().to_owned())
    };
    LinuxCpuReading {
        index,
        package_id: read_trimmed("topology/physical_package_id")
            .and_then(|text| text.parse().ok())
            .unwrap_or(0),
        core_id: read_trimmed("topology/core_id").and_then(|text| text.parse().ok()),
        max_freq_khz: read_trimmed("cpufreq/cpuinfo_max_freq")
            .and_then(|text| text.parse().ok())
            .filter(|freq: &u64| *freq > 0),
    }
}

/// Buckets readings into Windows-mirroring tiers by `cpuinfo_max_freq`:
/// the highest distinct frequency is the P tier, the lowest is LP-E when
/// three or more distinct frequencies exist, and every frequency in
/// between is E (the same rule `from_windows_cores` applies to Windows
/// efficiency classes). Physical-core counts deduplicate SMT siblings
/// by `(physical_package_id, core_id)`. Masks carry bit `index` per CPU,
/// truncated to the first 64 logical CPUs — the same group-0 width the
/// `u64` mask fields have on Windows.
///
/// Homogeneous outcomes keep `has_hybrid = false` and no masks (so
/// `select_safe_affinity` stays `All`), but are derived from the data:
/// a single distinct frequency, no readable frequency at all, or any CPU
/// whose frequency is unreadable (its tier cannot be known, so claiming
/// a hybrid split would be a guess). All cpus then count as P-tier for
/// the physical-core total, matching the single-tier Windows outcome.
#[cfg(any(not(windows), test))]
fn linux_topology_from_readings(readings: &[LinuxCpuReading]) -> CpuTopology {
    if readings.is_empty() {
        return CpuTopology::homogeneous_fallback();
    }
    let logical_cpus = readings.len();
    let core_key = |reading: &LinuxCpuReading| {
        (
            reading.package_id,
            reading
                .core_id
                .unwrap_or_else(|| i64::try_from(reading.index).unwrap_or(i64::MAX)),
        )
    };
    let distinct_freqs: Option<Vec<u64>> = readings
        .iter()
        .map(|reading| reading.max_freq_khz)
        .collect::<Option<Vec<u64>>>()
        .map(|mut freqs| {
            freqs.sort_unstable();
            freqs.reverse();
            freqs.dedup();
            freqs
        });
    match distinct_freqs {
        Some(freqs) if freqs.len() >= 2 => {
            let (highest, lowest) = (freqs[0], freqs[freqs.len() - 1]);
            let has_three_tiers = freqs.len() >= 3;
            let mut p_cores: std::collections::HashSet<(i64, i64)> =
                std::collections::HashSet::new();
            let mut e_cores: std::collections::HashSet<(i64, i64)> =
                std::collections::HashSet::new();
            let mut lpe_cores: std::collections::HashSet<(i64, i64)> =
                std::collections::HashSet::new();
            let mut p_mask: u64 = 0;
            let mut non_lpe_mask: u64 = 0;
            for reading in readings {
                // `distinct_freqs` being `Some` means every reading has one.
                let Some(freq) = reading.max_freq_khz else {
                    continue;
                };
                let bit = (reading.index < 64).then(|| 1u64 << reading.index);
                if freq == highest {
                    p_cores.insert(core_key(reading));
                    if let Some(bit) = bit {
                        p_mask |= bit;
                        non_lpe_mask |= bit;
                    }
                } else if has_three_tiers && freq == lowest {
                    lpe_cores.insert(core_key(reading));
                } else {
                    e_cores.insert(core_key(reading));
                    if let Some(bit) = bit {
                        non_lpe_mask |= bit;
                    }
                }
            }
            CpuTopology {
                logical_cpus,
                p_cores: p_cores.len(),
                e_cores: e_cores.len(),
                lpe_cores: lpe_cores.len(),
                has_hybrid: true,
                p_mask: (p_mask != 0).then_some(p_mask),
                non_lpe_mask: (non_lpe_mask != 0).then_some(non_lpe_mask),
            }
        }
        _ => {
            let p_cores: std::collections::HashSet<(i64, i64)> =
                readings.iter().map(core_key).collect();
            CpuTopology {
                logical_cpus,
                p_cores: p_cores.len(),
                e_cores: 0,
                lpe_cores: 0,
                has_hybrid: false,
                p_mask: None,
                non_lpe_mask: None,
            }
        }
    }
}

/// Renders a `u64` affinity mask as a `taskset -c` cpu-list (`0,1,3`).
#[cfg(any(not(windows), test))]
fn mask_cpu_list(mask: u64) -> String {
    (0..64u32)
        .filter(|cpu| mask & (1u64 << cpu) != 0)
        .map(|cpu| cpu.to_string())
        .collect::<Vec<String>>()
        .join(",")
}

/// Per-spawn budget for `taskset`: a healthy invocation is a local
/// syscall and answers in milliseconds, so 2 s only ever fires on a
/// wedged tool; the caller then keeps its scheduler-managed fallback.
#[cfg(not(windows))]
const TASKSET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Applies `mask` to every thread of `pid` via `taskset -pac <list> <pid>`:
/// `-p` operates on an existing pid, `-a` extends the setting to all of
/// its tasks (threads) — per `taskset(1)`, `-p` alone would set only the
/// main thread and QEMU's other threads would escape the pin — and `-c`
/// takes the mask as a cpu-list, which is the bit list of the `u64` mask
/// and reads the same in logs. The spawn goes through the shared bounded
/// runner ([`crate::proc::run_bounded`]): a wedged `taskset` is killed
/// at [`TASKSET_TIMEOUT`] instead of stalling the caller forever. Any
/// failure (no `taskset` on `PATH`, dead pid, permissions, nonzero exit,
/// timeout) is an `Err` for the caller to report; this module spawns
/// nothing on Windows, where the Win32 arm needs no subprocess.
///
/// Error mapping onto [`TuneError`]: a missing tool and a spawn/timeout
/// failure both surface as `SpawnTasksetFailed` (the shared runner
/// collapses them to `None`; the synthesized message says which), and a
/// nonzero exit surfaces as `TasksetExited` carrying the exact status —
/// the runner discards stderr, so the `TasksetFailed` detail text is no
/// longer available to report.
#[cfg(not(windows))]
fn apply_affinity_taskset(pid: u32, mask: u64) -> Result<(), TuneError> {
    let cpu_list = mask_cpu_list(mask);
    if cpu_list.is_empty() {
        return Err(TuneError::EmptyAffinityMask);
    }
    let Some(tool) = crate::proc::find_executable(&["taskset"]) else {
        return Err(TuneError::SpawnTasksetFailed {
            error: std::io::Error::new(std::io::ErrorKind::NotFound, "taskset not found on PATH"),
        });
    };
    let pid_text = pid.to_string();
    let Some(run) = crate::proc::run_bounded(
        &tool,
        &["-pac", cpu_list.as_str(), pid_text.as_str()],
        None,
        false,
        TASKSET_TIMEOUT,
    ) else {
        return Err(TuneError::SpawnTasksetFailed {
            error: std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "taskset timed out or failed to spawn",
            ),
        });
    };
    if run.status.success() {
        Ok(())
    } else {
        Err(TuneError::TasksetExited {
            cpu_list,
            pid,
            status: run.status,
        })
    }
}

impl fmt::Display for CpuTopology {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} logical CPUs", self.logical_cpus)?;
        if self.has_hybrid {
            write!(formatter, " ({}P+{}E", self.p_cores, self.e_cores)?;
            if self.lpe_cores > 0 {
                write!(formatter, "+{}LP-E", self.lpe_cores)?;
            }
            formatter.write_str(")")?;
        }
        Ok(())
    }
}

impl CpuTopology {
    /// A topology with no hybrid information; the safe plan stays `All`.
    pub(crate) fn homogeneous_fallback() -> Self {
        Self {
            logical_cpus: 0,
            p_cores: 0,
            e_cores: 0,
            lpe_cores: 0,
            has_hybrid: false,
            p_mask: None,
            non_lpe_mask: None,
        }
    }

    /// Walks a `GetLogicalProcessorInformationEx` buffer of
    /// `RELATION_PROCESSOR_CORE` entries into `(efficiency, mask,
    /// group)` cores plus the efficiency classes seen (first-seen
    /// order). Entry layout: `Relationship(u32) Size(u32) Flags(1)
    /// EfficiencyClass(1) Reserved(20) GroupCount(2) GroupMask[]
    /// (Mask(u64) Group(u16) Reserved(6))`. The walk stops at the
    /// first truncated or undersized entry (matching the previous
    /// inline probe, whose kernel buffer was well-formed by
    /// construction); non-core relationships are skipped; an entry
    /// whose first group mask does not fit its declared size
    /// contributes nothing. Only the first group of each core is
    /// read, as before — [`Self::from_windows_cores`] ignores
    /// group 1+ entries anyway. Pure over the raw bytes so the
    /// parsing is fixture-tested on every host.
    #[cfg(any(windows, test))]
    fn parse_windows_cores(buffer: &[u8]) -> (Vec<(u8, u64, u16)>, Vec<u8>) {
        const RELATION_PROCESSOR_CORE: u32 = 0;

        fn le_u16(bytes: &[u8]) -> Option<u16> {
            Some(u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?))
        }

        fn le_u32(bytes: &[u8]) -> Option<u32> {
            Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
        }

        fn le_u64(bytes: &[u8]) -> Option<u64> {
            Some(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))
        }

        let mut eff_set: Vec<u8> = Vec::new();
        let mut cores: Vec<(u8, u64, u16)> = Vec::new();
        let mut offset = 0usize;
        while offset + 8 <= buffer.len() {
            let Some(size) =
                le_u32(&buffer[offset + 4..]).and_then(|value| usize::try_from(value).ok())
            else {
                break;
            };
            if size < 32 || offset + size > buffer.len() {
                break;
            }
            let relationship = le_u32(&buffer[offset..]);
            if relationship == Some(RELATION_PROCESSOR_CORE) {
                // Direct indexing is in bounds here: `size >= 32`
                // (checked above) keeps `offset + 9` inside
                // `buffer`, and the group read below is bounded by
                // the entry end.
                let efficiency = buffer[offset + 8 + 1];
                let cursor = offset + 8 + 24; // header + fixed relation fields
                if cursor + 8 <= offset + size
                    && let (Some(mask), Some(group)) =
                        (le_u64(&buffer[cursor..]), le_u16(&buffer[cursor + 8..]))
                {
                    cores.push((efficiency, mask, group));
                    if !eff_set.contains(&efficiency) {
                        eff_set.push(efficiency);
                    }
                }
            }
            offset += size;
        }
        (cores, eff_set)
    }

    /// Buckets Windows `RELATION_PROCESSOR_CORE` entries into P/E/LP-E tiers.
    ///
    /// Compiled off Windows under `test` too, so the pure bucketing logic is
    /// unit-tested on every host; only `probe_windows` can feed it at runtime.
    #[cfg(any(windows, test))]
    fn from_windows_cores(cores: Vec<(u8, u64, u16)>, eff_set: Vec<u8>) -> Self {
        if cores.is_empty() {
            return Self::homogeneous_fallback();
        }
        let max_eff = *eff_set.iter().max().unwrap_or(&0);
        let min_eff = *eff_set.iter().min().unwrap_or(&0);
        let has_three_tiers = eff_set.len() >= 3;

        let mut p_cores = 0usize;
        let mut e_cores = 0usize;
        let mut lpe_cores = 0usize;
        let mut p_mask: u64 = 0;
        let mut non_lpe_mask: u64 = 0;
        let mut logical = 0usize;

        for (efficiency, mask, group) in cores {
            if group != 0 {
                continue;
            }
            logical += mask.count_ones() as usize;
            if efficiency == max_eff {
                p_cores += 1;
                p_mask |= mask;
                non_lpe_mask |= mask;
            } else if has_three_tiers && efficiency == min_eff {
                lpe_cores += 1;
            } else {
                e_cores += 1;
                non_lpe_mask |= mask;
            }
        }

        let has_hybrid = eff_set.len() >= 2;
        Self {
            logical_cpus: logical,
            p_cores,
            e_cores,
            lpe_cores,
            has_hybrid,
            p_mask: has_hybrid.then_some(p_mask).filter(|mask| *mask != 0),
            non_lpe_mask: has_hybrid.then_some(non_lpe_mask).filter(|mask| *mask != 0),
        }
    }
}

#[cfg(test)]
mod tests;
