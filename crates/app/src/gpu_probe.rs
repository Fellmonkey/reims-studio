//! GPU discovery through the bundled `reims-ctl __vulkan-probe`.
//!
//! Upstream probes each ICD manifest in its own child process: that is the
//! only way to see past the loader's default order and to tell a discrete GPU
//! from an integrated one. `host_facts` keeps `vulkaninfo --summary` as a
//! fallback when no bundled reims-ctl is available; its absence must never be
//! read as "there is no GPU".

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Deserialize;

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
///
/// The per-manifest spawns run concurrently (each pays full loader
/// initialisation, and the manifests are independent — the env pins
/// this manifest alone); absorption below stays in manifest order, so
/// the outcome is identical to the former serial loop.
pub fn probe(ctl: Option<&Path>) -> Probe {
    let Some(ctl) = ctl.filter(|path| path.is_file()) else {
        return Probe::default();
    };
    let manifests = icd_files();
    let per_manifest: Vec<Vec<RawGpu>> = std::thread::scope(|scope| {
        let handles: Vec<_> = manifests
            .iter()
            .map(|manifest| {
                scope.spawn(move || {
                    // Bounded like every other host probe (the shared probe
                    // budget): a wedged loader in the child cannot stall the
                    // Doctor worker. The env sets pin this manifest alone; the
                    // device-id filter is removed so no inherited loader filter
                    // can hide a device from the probe.
                    let sets: Vec<(OsString, OsString)> = vec![
                        (
                            OsString::from("VK_DRIVER_FILES"),
                            manifest.as_os_str().to_os_string(),
                        ),
                        (
                            OsString::from("VK_ICD_FILENAMES"),
                            manifest.as_os_str().to_os_string(),
                        ),
                        (
                            OsString::from("VK_LOADER_LAYERS_DISABLE"),
                            OsString::from("~all~"),
                        ),
                    ];
                    let removes = [OsString::from("VK_LOADER_DEVICE_ID_FILTER")];
                    let Some(output) = reims_platform::run_bounded_output_env(
                        ctl,
                        &crate::actions::ctl::argv::vulkan_probe_args(),
                        &sets,
                        &removes,
                        crate::output::PROBE_TIMEOUT,
                    ) else {
                        return Vec::new();
                    };
                    if !output.status.success() {
                        return Vec::new();
                    }
                    String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .filter_map(|line| serde_json::from_str::<RawGpu>(line).ok())
                        .collect()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    let mut result = Probe::default();
    let mut seen = std::collections::BTreeSet::new();
    for (manifest, gpus) in manifests.iter().zip(per_manifest) {
        for raw in gpus {
            absorb(&mut result, &mut seen, manifest, raw);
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

/// User-level ICD dirs: `$XDG_DATA_HOME/vulkan/icd.d`, then
/// `$XDG_CONFIG_HOME/vulkan/icd.d`, falling back to
/// `$HOME/.local/share/...` / `$HOME/.config/...`.
///
/// Per the XDG basedir spec an empty or relative `XDG_*_HOME` is invalid
/// and ignored (falling back to the `$HOME` default), while an absolute
/// one is used even when `HOME` is unset. Takes env values as params so
/// resolution is unit-testable without mutating the process env.
fn user_icd_dirs(
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> Vec<PathBuf> {
    fn resolve(xdg: Option<&Path>, home: Option<&Path>, home_suffix: &str) -> Option<PathBuf> {
        if let Some(xdg) = xdg.filter(|path| path.is_absolute()) {
            return Some(xdg.join("vulkan/icd.d"));
        }
        let home = home.filter(|path| !path.as_os_str().is_empty())?;
        Some(home.join(home_suffix).join("vulkan/icd.d"))
    }
    let mut dirs = Vec::new();
    if let Some(dir) = resolve(xdg_data_home, home, ".local/share") {
        dirs.push(dir);
    }
    if let Some(dir) = resolve(xdg_config_home, home, ".config") {
        dirs.push(dir);
    }
    dirs
}

/// The manifests the Vulkan loader reads, in its own order.
fn icd_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if cfg!(windows) {
        // Display adapters' VulkanDriverName, then the Khronos\Vulkan\Drivers
        // values (0 = enabled) under both HKLM and the per-user HKCU — the
        // HKCU equivalent of `reg query HKCU\Software\Khronos\Vulkan\Drivers`,
        // merged here (deduped below) so per-user ICDs are not missed.
        let script = r#"$class='SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'; $a=@(); Get-ChildItem "HKLM:\$class" -ErrorAction SilentlyContinue | ForEach-Object { $v=(Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).VulkanDriverName; if($v){$a+=$v} }; Get-ItemProperty 'HKLM:\SOFTWARE\Khronos\Vulkan\Drivers' -ErrorAction SilentlyContinue | ForEach-Object { $_.PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' -and $_.Value -eq 0 } | ForEach-Object { $a+=$_.Name } }; Get-ItemProperty 'HKCU:\SOFTWARE\Khronos\Vulkan\Drivers' -ErrorAction SilentlyContinue | ForEach-Object { $_.PSObject.Properties | Where-Object { $_.Name -notmatch '^PS' -and $_.Value -eq 0 } | ForEach-Object { $a+=$_.Name } }; if($a.Count -gt 0){$a -join '|'}"#;
        // Bounded like every other host probe: a wedged PowerShell is
        // killed at the shared probe budget instead of stalling the
        // Doctor worker forever (the runner also hides the console
        // and strips the clip-tool daemonize vars).
        if let Some(output) = reims_platform::run_bounded_output(
            "powershell.exe",
            &["-NoProfile", "-Command", script],
            crate::output::PROBE_TIMEOUT,
        ) && output.status.success()
        {
            for value in String::from_utf8_lossy(&output.stdout).trim().split('|') {
                if !value.is_empty() {
                    files.push(PathBuf::from(value));
                }
            }
        }
    }
    let mut dirs = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    dirs.extend(user_icd_dirs(
        home.as_deref(),
        xdg_data_home.as_deref(),
        xdg_config_home.as_deref(),
    ));
    dirs.push(PathBuf::from("/usr/share/vulkan/icd.d"));
    dirs.push(PathBuf::from("/etc/vulkan/icd.d"));
    dirs.push(PathBuf::from("/usr/local/share/vulkan/icd.d"));
    // NixOS has no FHS /usr hierarchy; graphics drivers live under the
    // /run/opengl-driver profile when hardware.graphics is enabled.
    dirs.push(PathBuf::from("/run/opengl-driver/share/vulkan/icd.d"));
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
    use crate::gpu_probe::user_icd_dirs;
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

    fn absolute(parts: &str) -> PathBuf {
        // `Path::is_absolute` is platform-specific (`/x` is rooted-only on
        // Windows), so build a genuinely absolute path per platform.
        if cfg!(windows) {
            PathBuf::from(format!(r"C:\{parts}"))
        } else {
            PathBuf::from(format!("/{parts}"))
        }
    }

    fn home_icd_dirs(home: &Path) -> Vec<PathBuf> {
        vec![
            home.join(".local/share").join("vulkan/icd.d"),
            home.join(".config").join("vulkan/icd.d"),
        ]
    }

    #[test]
    fn user_icd_dirs_honor_xdg_when_both_set() {
        let home = absolute("home/user");
        let data = absolute("xdg/data");
        let config = absolute("xdg/config");
        let expected = vec![data.join("vulkan/icd.d"), config.join("vulkan/icd.d")];
        assert_eq!(
            user_icd_dirs(Some(&home), Some(&data), Some(&config)),
            expected
        );
        // Absolute XDG dirs are used even when HOME is unset.
        assert_eq!(user_icd_dirs(None, Some(&data), Some(&config)), expected);
    }

    #[test]
    fn user_icd_dirs_fall_back_to_home_when_both_unset() {
        let home = absolute("home/user");
        assert_eq!(user_icd_dirs(Some(&home), None, None), home_icd_dirs(&home));
        assert!(user_icd_dirs(None, None, None).is_empty());
        // Each variable resolves independently: set data, unset config.
        let data = absolute("xdg/data");
        assert_eq!(
            user_icd_dirs(Some(&home), Some(&data), None),
            [
                data.join("vulkan/icd.d"),
                home.join(".config").join("vulkan/icd.d"),
            ]
        );
    }

    #[test]
    fn user_icd_dirs_ignore_relative_or_empty_xdg() {
        // XDG spec choice: a relative (or empty) XDG_*_HOME is invalid and
        // ignored, falling back to the $HOME defaults — not used verbatim.
        let home = absolute("home/user");
        let relative = Path::new("relative/data");
        let empty = Path::new("");
        assert_eq!(
            user_icd_dirs(Some(&home), Some(relative), Some(empty)),
            home_icd_dirs(&home)
        );
        assert!(user_icd_dirs(None, Some(relative), None).is_empty());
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
            vendor_id: (raw.vendor_id & 0xffff) as u16,
            device_id: (raw.device_id & 0xffff) as u16,
            driver_file: raw.driver_file.to_string_lossy().into_owned(),
        };
        assert_eq!((choice.vendor_id, choice.device_id), (0x10de, 0x2204));
    }
}
