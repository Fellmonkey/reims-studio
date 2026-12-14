//! Windows host facts: one PowerShell process reads every WMI fact the
//! Doctor needs (`windows_facts`), plus the script builder and line parser
//! that turn its output into [`super::windows::WinFacts`].

use std::path::Path;

use reims_core::prelude::CpuVendor;
use reims_platform::WhpxState;

use super::run;

/// All the WMI facts upstream's doctor reads, in one PowerShell process.
pub(super) struct WinFacts {
    pub(super) filesystem: String,
    pub(super) color_depth: Option<u32>,
    pub(super) screen_resolution: Option<(u32, u32)>,
    pub(super) logical_cpus: usize,
    pub(super) physical_cpus: usize,
    pub(super) cpu_vendor: CpuVendor,
    pub(super) virtualization_enabled: Option<bool>,
    /// `Microsoft-Hyper-V-Hypervisor` optional feature; the hypervisor that
    /// WHPX itself runs on. Disabled means QEMU's WHPX backend cannot create
    /// virtual processors even when HypervisorPlatform is enabled.
    pub(super) hyperv_hypervisor_enabled: bool,
    pub(super) whpx: WhpxState,
    pub(super) sound_output: Option<bool>,
    /// Always `None` from this probe: `Win32_SoundDevice` mixes input and
    /// output devices, so the count cannot honestly answer for recording.
    pub(super) sound_input: Option<bool>,
    pub(super) desktop_session: bool,
    pub(super) elevated: bool,
}

/// One PowerShell process reads every Windows fact. `Get-Volume` is avoided:
/// on hosts with slow or offline volumes it alone takes about fifteen seconds,
/// while the CIM query used here answers in well under a second.
fn windows_facts_script(drive: char) -> String {
    format!(
        "$f=(Get-CimInstance Win32_LogicalDisk -Filter \"DeviceID='{drive}:'\" -ErrorAction SilentlyContinue).FileSystem; \
         if(-not $f){{$f='unknown'}}; \
         $d=(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentBitsPerPixel; \
         $rw=(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentHorizontalResolution; \
         $rh=(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentVerticalResolution; \
         $cpu=(Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1); \
         $m=$cpu.Manufacturer; \
         $fw=$cpu.VirtualizationFirmwareEnabled; \
         $vm=$cpu.VMMonitorModeExtensions; \
         $lc=$cpu.NumberOfLogicalProcessors; \
         $cc=$cpu.NumberOfOfCores; \
         $hp=(Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue).HypervisorPresent; \
         $s=(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform'\" -ErrorAction SilentlyContinue).InstallState; \
         $hv=(Get-CimInstance Win32_OptionalFeature -Filter \"Name='Microsoft-Hyper-V-Hypervisor'\" -ErrorAction SilentlyContinue).InstallState; \
         $svc=(Get-Service HvHost -ErrorAction SilentlyContinue).Status; \
         $sc=(Get-CimInstance Win32_SoundDevice -ErrorAction SilentlyContinue | Measure-Object).Count; \
         $i=[Environment]::UserInteractive; \
         $e=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator); \
         Write-Output ($f,$d,$rw,$rh,$m,$s,$hv,$fw,$vm,$hp,$svc,$sc,$i,$e,$lc,$cc -join '|')"
    )
}

pub(super) fn windows_facts(root: &Path) -> Option<WinFacts> {
    let drive = root
        .canonicalize()
        .ok()
        .and_then(|path| path.as_os_str().to_str().map(str::to_owned))
        .and_then(|path| path.chars().next().filter(char::is_ascii_alphabetic))
        .unwrap_or('C');
    let script = windows_facts_script(drive);
    let output = run("powershell.exe", &["-NoProfile", "-Command", &script])?;
    parse_windows_facts(&output)
}

/// Reads one WMI boolean. A missing or null property stays unknown.
fn wmi_bool(field: &str) -> Option<bool> {
    match field.trim() {
        "True" => Some(true),
        "False" => Some(false),
        _ => None,
    }
}

/// Decides firmware virtualization from three independent signals.
///
/// `VirtualizationFirmwareEnabled` is the direct answer, but some firmware
/// reports it as false while hypervisor-based features work. A running
/// hypervisor is therefore proof enough. When the flag is false yet the CPU
/// still advertises VM extensions, the reading is contradictory: report an
/// unknown fact and let Doctor warn instead of telling the user to change a
/// BIOS setting that is already correct.
fn windows_virtualization(
    firmware: Option<bool>,
    supported: Option<bool>,
    hypervisor_present: bool,
) -> Option<bool> {
    if hypervisor_present || firmware == Some(true) {
        Some(true)
    } else if firmware == Some(false) && supported == Some(false) {
        Some(false)
    } else {
        None
    }
}

/// Parses the sixteen pipe-separated fields printed by the Windows probe.
fn parse_windows_facts(output: &str) -> Option<WinFacts> {
    let parts: Vec<&str> = output.split('|').collect();
    if parts.len() < 16 {
        return None;
    }
    let firmware = wmi_bool(parts[7]);
    let supported = wmi_bool(parts[8]);
    let hypervisor_present = wmi_bool(parts[9]) == Some(true);
    let virtualization = windows_virtualization(firmware, supported, hypervisor_present);
    let state = parts[5].trim();
    // The WHPX feature and firmware virtualization are separate facts. A
    // disabled feature must not be read as "VT-x is off in the firmware".
    let whpx = if state != "1" {
        WhpxState::Disabled
    } else if virtualization == Some(false) {
        WhpxState::NoHypervisor
    } else if parts[10].trim() == "Running" {
        WhpxState::Active
    } else {
        WhpxState::PendingReboot
    };
    let devices = parts[11].trim().parse::<usize>().unwrap_or(0);
    let logical = parts[14].trim().parse::<usize>().unwrap_or(0);
    let physical = parts[15].trim().parse::<usize>().unwrap_or(0);
    let width = parts[2].trim().parse::<u32>().ok();
    let height = parts[3].trim().parse::<u32>().ok();
    Some(WinFacts {
        // An empty field is a failed filesystem query, not NTFS: say
        // "unknown" like the Linux probe does (`filesystem_at` miss),
        // so Doctor never reports a supported FS it did not read.
        filesystem: {
            let field = parts[0].trim();
            if field.is_empty() {
                String::from("unknown")
            } else {
                field.to_owned()
            }
        },
        color_depth: parts[1].trim().parse().ok(),
        screen_resolution: match (width, height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            _ => None,
        },
        logical_cpus: logical,
        physical_cpus: if physical == 0 { logical } else { physical },
        cpu_vendor: if parts[4].contains("Intel") {
            CpuVendor::Intel
        } else {
            CpuVendor::Amd
        },
        virtualization_enabled: virtualization,
        hyperv_hypervisor_enabled: parts[6].trim() == "1",
        whpx,
        sound_output: Some(devices > 0),
        // The device count says nothing about recording devices, so
        // recording stays unknown; `sound_check` passes a proven
        // output with unknown recording (and still warns on a proven
        // absence), instead of mirroring the output answer here.
        sound_input: None,
        desktop_session: parts[12].trim() == "True",
        elevated: parts[13].trim() == "True",
    })
}

#[cfg(test)]
mod tests {
    use crate::host_facts::windows::parse_windows_facts;
    use crate::host_facts::windows::windows_facts_script;
    use crate::host_facts::windows::windows_virtualization;
    use reims_core::prelude::CpuVendor;
    use reims_platform::WhpxState;

    #[test]
    fn windows_facts_script_uses_the_fast_disk_query() {
        let script = windows_facts_script('C');
        assert!(script.contains("Win32_LogicalDisk"), "{script}");
        assert!(script.contains("DeviceID='C:'"), "{script}");
        assert!(!script.contains("Get-Volume"), "{script}");
        assert!(script.contains("VirtualizationFirmwareEnabled"), "{script}");
        assert!(script.contains("VMMonitorModeExtensions"), "{script}");
        assert!(script.contains("HypervisorPresent"), "{script}");
        assert!(script.contains("NumberOfLogicalProcessors"), "{script}");
        assert!(script.contains("NumberOfOfCores"), "{script}");
        assert!(script.contains("CurrentHorizontalResolution"), "{script}");
        assert!(
            !script.contains("$d=32"),
            "no invented depth fallback: {script}"
        );
        assert!(
            script.contains("$f='unknown'"),
            "a failed filesystem query reports unknown, never an invented NTFS: {script}"
        );
        assert!(
            !script.contains("$f='NTFS'"),
            "no invented filesystem fallback: {script}"
        );
        assert!(script.contains("CurrentVerticalResolution"), "{script}");
    }
    #[test]
    fn windows_facts_parses_a_powershell_line() {
        let facts = parse_windows_facts(
            "NTFS|32|1920|1080|GenuineIntel|1|1|True|True|False|Running|2|True|True|8|4",
        )
        .expect("fixture");
        assert_eq!(facts.filesystem, "NTFS");
        assert_eq!(facts.color_depth, Some(32));
        assert_eq!(facts.screen_resolution, Some((1920, 1080)));
        assert_eq!(facts.logical_cpus, 8);
        assert_eq!(facts.physical_cpus, 4);
        assert_eq!(facts.cpu_vendor, CpuVendor::Intel);
        assert_eq!(facts.virtualization_enabled, Some(true));
        assert!(facts.hyperv_hypervisor_enabled);
        assert_eq!(facts.whpx, WhpxState::Active);
        assert_eq!(facts.sound_output, Some(true));
        // Recording devices stay unknown: the count covers output only.
        assert_eq!(facts.sound_input, None);
        assert!(facts.desktop_session);
        assert!(facts.elevated);
    }
    #[test]
    fn windows_facts_rejects_a_short_line() {
        assert!(parse_windows_facts("NTFS|32").is_none());
    }

    #[test]
    fn windows_facts_empty_filesystem_reads_unknown_not_ntfs() {
        let facts = parse_windows_facts(
            "|32|1920|1080|GenuineIntel|1|1|True|True|False|Running|2|True|True|8|4",
        )
        .expect("fixture with an empty filesystem field");
        assert_eq!(facts.filesystem, "unknown");
    }

    /// The firmware flag lies on some machines. Do not turn its false reading
    /// into a BIOS blocker when the CPU or a running hypervisor says otherwise.
    #[test]
    fn windows_virtualization_reads_independent_signals() {
        let cases = [
            (Some(true), Some(true), false, Some(true)),
            (Some(true), None, false, Some(true)),
            (None, Some(true), true, Some(true)),
            (Some(false), Some(true), true, Some(true)),
            (Some(false), Some(true), false, None),
            (None, Some(true), false, None),
            (Some(false), Some(false), false, Some(false)),
            (None, None, false, None),
        ];
        for (firmware, supported, hypervisor, expected) in cases {
            assert_eq!(
                windows_virtualization(firmware, supported, hypervisor),
                expected,
                "firmware={firmware:?} supported={supported:?} hypervisor={hypervisor}"
            );
        }
    }
    #[test]
    fn firmware_flag_false_with_hypervisor_is_not_no_hypervisor() {
        let facts = parse_windows_facts(
            "NTFS|32|1920|1080|GenuineIntel|1|1|False|True|True|Running|2|True|True|8|4",
        )
        .expect("fixture");
        assert_eq!(facts.virtualization_enabled, Some(true));
        assert!(facts.hyperv_hypervisor_enabled);
        assert_eq!(facts.whpx, WhpxState::Active);
    }
    #[test]
    fn windows_facts_state_matrix() {
        let cases = [
            (
                "NTFS|32|1280|720|GenuineIntel|1|1|True|True|False|Running|2|True|True|4|2",
                Some((WhpxState::Active, CpuVendor::Intel)),
            ),
            (
                "NTFS|32|1280|720|GenuineIntel|0|1|True|True|False|Running|0|False|False|4|2",
                Some((WhpxState::Disabled, CpuVendor::Intel)),
            ),
            (
                "NTFS|32|1280|720|AuthenticAMD|1|0|False|False|False|Running|1|True|False|4|2",
                Some((WhpxState::NoHypervisor, CpuVendor::Amd)),
            ),
            (
                "NTFS|32|1280|720|AuthenticAMD|1|1|True|True|False|Stopped|1|True|True|4|2",
                Some((WhpxState::PendingReboot, CpuVendor::Amd)),
            ),
            (
                "NTFS|32|1280|720|Garbage Vendor|1|1|True|True|False|Running|1|True|True|4|2",
                Some((WhpxState::Active, CpuVendor::Amd)),
            ),
            ("NTFS|32|GenuineIntel|1|True|Running|1", None),
            ("garbage", None),
            ("", None),
        ];
        for (line, expected) in cases {
            match (parse_windows_facts(line), expected) {
                (Some(facts), Some((whpx, vendor))) => {
                    assert_eq!(facts.whpx, whpx, "{line}");
                    assert_eq!(facts.cpu_vendor, vendor, "{line}");
                }
                (None, None) => {}
                _ => panic!("{line}: unexpected parse result"),
            }
        }
        let facts = parse_windows_facts(
            "exfat|bogus|notnum|notnum|GenuineIntel|1|0|True|True|False|Running|bogus|maybe|True|0|0\n",
        )
        .expect("extra fields and garbage numbers still parse");
        // A malformed depth stays unknown rather than inventing 32.
        assert_eq!(facts.color_depth, None);
        assert_eq!(facts.screen_resolution, None);
        assert_eq!(facts.logical_cpus, 0);
        assert_eq!(facts.physical_cpus, 0);
        assert_eq!(facts.sound_output, Some(false));
        assert_eq!(facts.sound_input, None);
        assert!(!facts.desktop_session);
        assert!(facts.elevated);
    }
}
