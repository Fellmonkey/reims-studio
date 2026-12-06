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
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// Applies the plan to a running process, then opts it out of Windows power
/// throttling and raises its memory priority. Each step is independent:
/// a failure reports it but does not mask the others.
///
/// On Linux only the report is produced: the scheduler already prefers the
/// P-cores via the upstream utilization floor, and there is no per-process
/// power-throttling knob to clear.
///
/// # Errors
///
/// Returns a joined description when a step fails; `pid` missing or gone is
/// reported, not panicked on.
pub fn tune_qemu_process(pid: u32, vcpus: usize) -> Result<String, String> {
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
        let _ = pid;
        lines.push("Linux: scheduler-managed placement, no process tuning".to_owned());
    }

    Ok(lines.join("\n"))
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_impl {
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
    fn open_tune_handle(pid: u32) -> Result<HANDLE, String> {
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return Err(format!("OpenProcess({pid}) failed"));
            }
            Ok(handle)
        }
    }

    /// Sets the process affinity mask (group 0).
    pub(super) fn set_process_affinity(pid: u32, mask: u64) -> Result<(), String> {
        unsafe {
            let handle = open_tune_handle(pid)?;
            #[allow(
                clippy::cast_possible_truncation,
                reason = "affinity masks are limited to the first 64 logical CPUs"
            )]
            let ok = SetProcessAffinityMask(handle, mask as usize);
            CloseHandle(handle);
            if ok == 0 {
                return Err(format!("SetProcessAffinityMask({pid}, 0x{mask:X}) failed"));
            }
        }
        Ok(())
    }

    /// Opts the process out of EcoQoS execution-speed throttling so the
    /// scheduler does not park unfocused QEMU threads on E/LP-E cores.
    pub(super) fn disable_eco_qos(pid: u32) -> Result<(), String> {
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
                core::mem::size_of::<ProcessPowerThrottlingState>() as u32,
            );
            CloseHandle(handle);
            if ok == 0 {
                return Err(format!(
                    "SetProcessInformation({pid}, power throttling) failed"
                ));
            }
        }
        Ok(())
    }

    /// Raises the process memory priority (5 = below high, above normal).
    pub(super) fn set_memory_priority(pid: u32, priority: u32) -> Result<(), String> {
        unsafe {
            let handle = open_tune_handle(pid)?;
            let info = ProcessMemoryPriorityInformation {
                memory_priority: priority,
            };
            let ok = SetProcessInformation(
                handle,
                PROCESS_MEMORY_PRIORITY_CLASS,
                &info as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<ProcessMemoryPriorityInformation>() as u32,
            );
            CloseHandle(handle);
            if ok == 0 {
                return Err(format!(
                    "SetProcessInformation({pid}, memory priority) failed"
                ));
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

        let mut eff_set: Vec<u8> = Vec::new();
        let mut cores: Vec<(u8, u64, u16)> = Vec::new(); // (eff, mask, group)
        let mut offset = 0usize;
        while offset + 8 <= buffer.len() {
            let size = le_u32(&buffer[offset + 4..]) as usize;
            if size < 32 || offset + size > buffer.len() {
                break;
            }
            let relationship = le_u32(&buffer[offset..]);
            if relationship == RELATION_PROCESSOR_CORE as u32 {
                // Layout: Flags(1) EfficiencyClass(1) Reserved(20) GroupCount(2)
                // GroupMask[] (GROUP_AFFINITY: Mask(usize) Group(u16) Reserved(6)).
                let efficiency = buffer[offset + 8 + 1];
                let _flags = buffer[offset + 8];
                let cursor = offset + 8 + 24; // header + fixed relation fields
                if cursor + 8 <= offset + size {
                    let mask = le_u64(&buffer[cursor..]);
                    let group = le_u16(&buffer[cursor + 8..]);
                    cores.push((efficiency, mask, group));
                    if !eff_set.contains(&efficiency) {
                        eff_set.push(efficiency);
                    }
                }
            }
            offset += size;
        }

        CpuTopology::from_windows_cores(cores, eff_set)
    }

    fn le_u16(bytes: &[u8]) -> u16 {
        u16::from_le_bytes([bytes[0], bytes[1]])
    }

    fn le_u32(bytes: &[u8]) -> u32 {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    fn le_u64(bytes: &[u8]) -> u64 {
        u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])
    }
}

#[cfg(not(windows))]
fn probe_unix() -> CpuTopology {
    // A homogeneous topology: Linux schedules hybrid cores via capacity-aware
    // EAS/schedutil plus upstream's utilization floor; pinning would fight
    // the scheduler.
    let logical = std::fs::read_to_string("/proc/cpuinfo")
        .map(|text| text.matches("processor").count())
        .unwrap_or(0);
    if logical == 0 {
        // Unreadable `/proc/cpuinfo` yields the same homogeneous topology as the
        // fallback the Windows probe uses on failure.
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

    #[cfg(windows)]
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
            let tier = if efficiency == max_eff {
                p_cores += 1;
                p_mask |= mask;
                non_lpe_mask |= mask;
                true
            } else if has_three_tiers && efficiency == min_eff {
                lpe_cores += 1;
                false
            } else {
                e_cores += 1;
                non_lpe_mask |= mask;
                false
            };
            let _ = tier;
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
mod tests {
    use super::{AffinityMode, AffinityPlan, CpuTopology};

    fn hybrid(p_threads: usize, e_threads: usize, lpe_threads: usize) -> CpuTopology {
        let p_mask = (1u64 << p_threads) - 1;
        let e_mask = ((1u64 << e_threads) - 1) << p_threads;
        CpuTopology {
            logical_cpus: p_threads + e_threads + lpe_threads,
            p_cores: p_threads,
            e_cores: e_threads,
            lpe_cores: lpe_threads,
            has_hybrid: true,
            p_mask: Some(p_mask),
            // P+E mask excludes the LP-E tier entirely.
            non_lpe_mask: Some(p_mask | e_mask),
        }
    }

    #[test]
    fn homogeneous_hosts_never_pin() {
        let topology = CpuTopology {
            logical_cpus: 0,
            p_cores: 0,
            e_cores: 0,
            lpe_cores: 0,
            has_hybrid: false,
            p_mask: None,
            non_lpe_mask: None,
        };
        assert_eq!(topology.select_safe_affinity(4).mode, AffinityMode::All);
    }

    #[test]
    fn pcores_are_used_when_they_have_headroom() {
        // 6P with Hyper-Threading: 12 logical P-threads. 8 vCPUs fit.
        let topology = hybrid(12, 0, 0);
        let plan = topology.select_safe_affinity(8);
        assert_eq!(plan.mode, AffinityMode::PCores);
        assert_eq!(plan.mask, Some((1u64 << 12) - 1));
    }

    #[test]
    fn three_tier_hosts_fall_back_to_p_plus_e() {
        // Core Ultra 200: 6P/6T + 8E + 2LP-E = 16 logical CPUs.
        let topology = hybrid(6, 8, 2);
        let plan = topology.select_safe_affinity(8);
        assert_eq!(plan.mode, AffinityMode::NonLpe);
        assert_eq!(plan.mask, Some((1u64 << 14) - 1));
    }

    #[test]
    fn oversubscription_never_pins() {
        // 4 vCPUs on a 3P/3T + 2E hybrid would oversubscribe P + E.
        let topology = CpuTopology {
            logical_cpus: 5,
            p_cores: 3,
            e_cores: 2,
            lpe_cores: 0,
            has_hybrid: true,
            p_mask: Some(0b111),
            non_lpe_mask: Some(0b11111),
        };
        let plan = topology.select_safe_affinity(4);
        assert_eq!(plan.mode, AffinityMode::All);
        assert_eq!(plan.mask, None);
    }

    #[test]
    fn plan_descriptions_are_readable() {
        assert!(AffinityPlan::all().describe().contains("scheduler"));
        let pinned = AffinityPlan {
            mode: AffinityMode::PCores,
            mask: Some(0xFF),
        };
        assert!(pinned.describe().contains("P-cores"));
        assert!(pinned.describe().contains("0xFF"));
    }
}
