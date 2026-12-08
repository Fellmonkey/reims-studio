//! GPU discovery through the bundled `reims-ctl __vulkan-probe`.
//!
//! Upstream probes each ICD manifest in its own child process: that is the
//! only way to see past the loader's default order and to tell a discrete GPU
//! from an integrated one. `host_facts` keeps `vulkaninfo --summary` as a
//! fallback when no bundled reims-ctl is available; its absence must never be
//! read as "there is no GPU".

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::host_setup;

/// One physical device, in upstream's own JSON shape.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct RawGpu {
    name: String,
    vendor_id: u32,
    device_id: u32,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    driver_file: PathBuf,
    #[serde(default)]
    shares_ids: bool,
    #[serde(default)]
    past_manifest: bool,
}

/// A GPU the launcher can hand to the guest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    /// Human-readable name and driver, for the Doctor list.
    pub label: String,
    pub vendor_id: u16,
    pub device_id: u16,
    pub kind: String,
    pub driver_file: String,
}

/// A concrete GPU choice, including its ICD manifest for identical IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuChoice {
    pub vendor_id: u16,
    pub device_id: u16,
    pub driver_file: String,
}

/// Result of probing the host's driver manifests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    /// Devices, best (discrete) first.
    pub gpus: Vec<Gpu>,
    /// At least one manifest answered.
    pub answered: bool,
    /// Two devices report the same VID:DID, so a loader variable alone
    /// cannot tell them apart; the bundled layer and ICD path are needed.
    pub identical_ids: bool,
    pub old_loader: bool,
}

impl Probe {
    /// Upstream's ranking: discrete before integrated before virtual/other.
    pub fn best(&self) -> Option<GpuChoice> {
        self.gpus.first().map(|gpu| GpuChoice {
            vendor_id: gpu.vendor_id,
            device_id: gpu.device_id,
            driver_file: gpu.driver_file.clone(),
        })
    }
}

/// Adds one decoded device line to the probe result.
///
/// A repeated `VID:DID` from the same manifest is the case a loader variable
/// cannot resolve, so it flips `identical_ids` instead of listing the device
/// twice.
fn absorb(
    result: &mut Probe,
    seen: &mut std::collections::BTreeSet<(u32, u32, PathBuf)>,
    manifest: &Path,
    raw: RawGpu,
) {
    // `__vulkan-probe` prints no driver_file; the manifest we set is
    // the one that reached this device, so record it here.
    let driver_file = if raw.driver_file.as_os_str().is_empty() {
        manifest.to_path_buf()
    } else {
        raw.driver_file
    };
    let key = (raw.vendor_id, raw.device_id, driver_file.clone());
    if !seen.insert(key) {
        result.identical_ids = true;
        return;
    }
    let file = driver_file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    result.gpus.push(Gpu {
        label: if raw.past_manifest || file.is_empty() {
            format!("{} ({})", raw.name, raw.kind)
        } else {
            format!("{} ({}, {file})", raw.name, raw.kind)
        },
        vendor_id: (raw.vendor_id & 0xffff) as u16,
        device_id: (raw.device_id & 0xffff) as u16,
        kind: raw.kind,
        driver_file: driver_file.to_string_lossy().into_owned(),
    });
}

/// Upstream's ranking: discrete before integrated before virtual/other.
fn rank(kind: &str) -> u8 {
    match kind {
        "discrete" => 0,
        "integrated" => 1,
        "virtual" => 2,
        "cpu" => 3,
        _ => 4,
    }
}

fn ranked(mut result: Probe) -> Probe {
    // An empty probe result is "unknown", not "no GPU": older reims-ctl
    // binaries may answer without the hidden __vulkan-probe command at all.
    result.answered = !result.gpus.is_empty();
    result.gpus.sort_by_key(|gpu| rank(&gpu.kind));
    result
}

/// Runs `reims-ctl __vulkan-probe` once per ICD manifest.
pub fn probe(ctl: Option<&Path>) -> Probe {
    let Some(ctl) = ctl.filter(|path| path.is_file()) else {
        return Probe::default();
    };
    let mut result = Probe::default();
    let mut seen = std::collections::BTreeSet::new();
    for manifest in icd_files() {
        let mut command = Command::new(ctl);
        command
            .arg("__vulkan-probe")
            .env("VK_DRIVER_FILES", &manifest)
            .env("VK_ICD_FILENAMES", &manifest)
            .env("VK_LOADER_LAYERS_DISABLE", "~all~")
            .env_remove("VK_LOADER_DEVICE_ID_FILTER");
        host_setup::no_console_window(&mut command);
        let Ok(output) = command.output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Ok(raw) = serde_json::from_str::<RawGpu>(line) else {
                continue;
            };
            absorb(&mut result, &mut seen, &manifest, raw);
        }
    }
    ranked(result)
}

/// Splits a path-list environment value (`VK_DRIVER_FILES` and friends) on
/// the OS path separator, dropping empty entries.
fn split_path_env(value: &str, separator: char) -> Vec<PathBuf> {
    value
        .split(separator)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The manifests the Vulkan loader reads, in its own order.
fn icd_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if cfg!(windows) {
        // Display adapters' VulkanDriverName, then HKLM\Software\Khronos\Vulkan\Drivers.
        let script = r#"$class='SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'; $a=@(); Get-ChildItem "HKLM:\$class" -ErrorAction SilentlyContinue | ForEach-Object { $v=(Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).VulkanDriverName; if($v){$a+=$v} }; Get-ItemProperty 'HKLM:\SOFTWARE\Khronos\Vulkan\Drivers' -ErrorAction SilentlyContinue | ForEach-Object { $_.PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' -and $_.Value -eq 0 } | ForEach-Object { $a+=$_.Name } }; if($a.Count -gt 0){$a -join '|'}"#;
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-Command", script]);
        host_setup::no_console_window(&mut command);
        if let Ok(output) = command.output()
            && output.status.success()
        {
            for value in String::from_utf8_lossy(&output.stdout).trim().split('|') {
                if !value.is_empty() {
                    files.push(PathBuf::from(value));
                }
            }
        }
    }
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/share/vulkan/icd.d"));
        dirs.push(home.join(".config/vulkan/icd.d"));
    }
    dirs.push(PathBuf::from("/usr/share/vulkan/icd.d"));
    dirs.push(PathBuf::from("/etc/vulkan/icd.d"));
    dirs.push(PathBuf::from("/usr/local/share/vulkan/icd.d"));
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    files.push(path);
                }
            }
        }
    }
    for variable in ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"] {
        if let Some(value) = std::env::var_os(variable) {
            // Path-list separator is OS-specific: `;` on Windows (where
            // `:` is the drive separator), `:` elsewhere.
            let separator = if cfg!(windows) { ';' } else { ':' };
            files.extend(split_path_env(&value.to_string_lossy(), separator));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    files.retain(|path| path.is_file() && seen.insert(path.clone()));
    files
}

#[cfg(test)]
mod tests {
    use crate::gpu_probe::GpuChoice;
    use crate::gpu_probe::Probe;
    use crate::gpu_probe::RawGpu;
    use crate::gpu_probe::absorb;
    use crate::gpu_probe::probe;
    use crate::gpu_probe::ranked;
    use crate::gpu_probe::split_path_env;
    use std::path::{Path, PathBuf};

    #[test]
    #[ignore = "needs a local reims-ctl binary and a Vulkan driver"]
    fn probe_finds_a_gpu_with_a_real_reims_ctl() {
        // Skip, do not fail, when the nightly host has no local reims-ctl:
        // the prerequisite is a developer machine, not a CI runner default.
        let Some(path) = std::env::var_os("REIMS_TEST_CTL") else {
            eprintln!("skipping: REIMS_TEST_CTL is not set");
            return;
        };
        let found = probe(Some(Path::new(&path)));
        assert!(found.answered, "the probe did not answer");
        assert!(!found.gpus.is_empty(), "no GPU found");
        assert!(found.best().is_some());
    }

    fn probe_lines(lines: &[&str]) -> Probe {
        let manifest = Path::new("/icd/nvidia.json");
        let mut result = Probe::default();
        let mut seen = std::collections::BTreeSet::new();
        for line in lines {
            let raw: RawGpu = serde_json::from_str(line).expect("probe line");
            absorb(&mut result, &mut seen, manifest, raw);
        }
        ranked(result)
    }

    #[test]
    fn probe_ranks_discrete_first() {
        let probe = probe_lines(&[
            r#"{"name":"UHD 630","vendor_id":32902,"device_id":39877,"kind":"integrated"}"#,
            r#"{"name":"Lavapipe","vendor_id":65535,"device_id":1,"kind":"cpu"}"#,
            r#"{"name":"Virtio","vendor_id":5140,"device_id":2,"kind":"virtual"}"#,
            r#"{"name":"RTX 3090","vendor_id":4318,"device_id":8708,"kind":"discrete"}"#,
            r#"{"name":"Mystery","vendor_id":1,"device_id":3,"kind":"other"}"#,
            r#"{"name":"No kind","vendor_id":2,"device_id":4}"#,
        ]);
        let kinds: Vec<&str> = probe.gpus.iter().map(|gpu| gpu.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["discrete", "integrated", "virtual", "cpu", "other", ""]
        );
        assert!(probe.answered);
        let best = probe.best().expect("best GPU");
        assert_eq!((best.vendor_id, best.device_id), (0x10de, 0x2204));
        assert!(best.driver_file.ends_with("nvidia.json"));
    }

    #[test]
    fn identical_ids_are_detected() {
        let duplicated =
            r#"{"name":"RTX 3090","vendor_id":4318,"device_id":8708,"kind":"discrete"}"#;
        let probe = probe_lines(&[duplicated, duplicated]);
        assert!(probe.identical_ids);
        assert_eq!(probe.gpus.len(), 1);
        assert!(probe.answered);

        let distinct = probe_lines(&[
            duplicated,
            r#"{"name":"UHD 630","vendor_id":32902,"device_id":39877,"kind":"integrated"}"#,
        ]);
        assert!(!distinct.identical_ids);
        assert_eq!(distinct.gpus.len(), 2);
    }

    #[test]
    fn driver_files_split_on_the_os_path_separator() {
        // Windows lists use `;` (a `:` there is a drive letter, kept intact).
        assert_eq!(
            split_path_env(r"C:\icd\nvidia.json;D:\icd\intel.json", ';'),
            [
                PathBuf::from(r"C:\icd\nvidia.json"),
                PathBuf::from(r"D:\icd\intel.json")
            ]
        );
        // POSIX lists use `:` and keep `;` inside a name untouched.
        assert_eq!(
            split_path_env(
                "/usr/share/vulkan/icd.d/nvidia.json:/etc/vulkan/icd.d/intel.json",
                ':'
            ),
            [
                PathBuf::from("/usr/share/vulkan/icd.d/nvidia.json"),
                PathBuf::from("/etc/vulkan/icd.d/intel.json"),
            ]
        );
        assert_eq!(split_path_env("", ':'), Vec::<PathBuf>::new());
        assert_eq!(split_path_env("::", ':'), Vec::<PathBuf>::new());
        assert_eq!(
            split_path_env("/only/one.json", ':'),
            [PathBuf::from("/only/one.json")]
        );
    }

    #[test]
    fn raw_gpu_decodes_upstream_probe_output() {
        let line = r#"{"name":"RTX 3090","vendor_id":4318,"device_id":8708,"kind":"discrete","driver_file":"/icd/nvidia.json"}"#;
        let raw: RawGpu = serde_json::from_str(line).expect("probe line");
        assert_eq!(raw.kind, "discrete");
        let choice = GpuChoice {
            vendor_id: raw.vendor_id as u16,
            device_id: raw.device_id as u16,
            driver_file: raw.driver_file.to_string_lossy().into_owned(),
        };
        assert_eq!((choice.vendor_id, choice.device_id), (0x10de, 0x2204));
    }
}
