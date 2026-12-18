//! Vulkan host probes: asking the system loader itself (through `ash`) for
//! physical devices, then the `vulkaninfo` CLI when the SDK is installed.
//!
//! The platform layer owns every Vulkan loader call (ADR 0002): the app
//! crate consumes these typed results instead of linking `ash` or calling
//! loader entry points directly.

#![expect(
    unsafe_code,
    reason = "loads the system Vulkan loader through ash; the instance is created and destroyed inside one probe and no Vulkan pointers escape"
)]

use std::path::Path;
use std::time::Duration;

/// Result of asking the Vulkan loader itself for physical devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VulkanLoaderProbe {
    /// Whether the platform Vulkan loader library was found.
    pub loader: bool,
    /// An instance was created and enumeration succeeded, so a zero count is
    /// real rather than "we could not ask".
    pub probed: bool,
    /// Number of physical devices the loader enumerated.
    pub count: usize,
    /// The Vulkan API version each visible physical device offers, in the
    /// order the loader enumerated them.
    pub versions: Vec<(u32, u32, u32)>,
}

/// Device and loader facts from `vulkaninfo --summary`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VulkanInfoProbe {
    /// Whether the platform Vulkan loader library was found.
    pub loader: bool,
    /// Whether `vulkaninfo` answered.
    pub probed: bool,
    /// Device names (or device IDs when names are absent) reported by
    /// `vulkaninfo`.
    pub devices: Vec<String>,
    /// Several devices report the same vendor and device ID.
    pub identical_ids: bool,
    /// Loader older than 1.3.207, which cannot select devices itself.
    pub old_loader: bool,
    /// The Vulkan API version each visible device offers, as reported by
    /// `vulkaninfo --summary`.
    pub versions: Vec<(u32, u32, u32)>,
}

/// Whether the platform Vulkan loader is present where drivers install it.
#[must_use]
pub fn vulkan_loader_present() -> bool {
    if cfg!(windows) {
        Path::new("C:\\Windows\\System32\\vulkan-1.dll").is_file()
    } else {
        // Multiarch library dirs (Debian/Ubuntu put the loader in
        // `lib/<triplet>/`, which dlopen finds but a bare `/usr/lib` check
        // misses): x86_64 and aarch64 variants alongside the generic paths.
        // NixOS has no FHS /usr/lib; the loader lives in the opengl-driver
        // profile instead. This list is loader .so.1 files only — the
        // matching NixOS ICD dir is enumerated in `gpu_probe::icd_files`.
        [
            "/usr/lib/libvulkan.so.1",
            "/usr/lib64/libvulkan.so.1",
            "/usr/lib/x86_64-linux-gnu/libvulkan.so.1",
            "/usr/lib/aarch64-linux-gnu/libvulkan.so.1",
            "/run/opengl-driver/lib/libvulkan.so.1",
        ]
        .iter()
        .any(|path| Path::new(path).is_file())
    }
}

/// Asks the platform Vulkan loader itself for its physical devices.
///
/// A missing loader or failed instance/enumeration leaves the corresponding
/// fields false instead of guessing; an empty successful enumeration is a
/// genuine "no GPU".
#[must_use]
pub fn probe_vulkan_loader() -> VulkanLoaderProbe {
    let loader = vulkan_loader_present();
    // SAFETY: dlopen/dynamic loading follows ash's contract; the instance is
    // created and destroyed within this block and no Vulkan pointers escape.
    unsafe {
        let Ok(entry) = ash::Entry::load() else {
            return VulkanLoaderProbe {
                loader,
                ..VulkanLoaderProbe::default()
            };
        };
        use ash::vk;
        let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 2, 0));
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let Ok(instance) = entry.create_instance(&info, None) else {
            return VulkanLoaderProbe {
                loader: true,
                ..VulkanLoaderProbe::default()
            };
        };
        // Enumeration errors leave `probed` false; an empty successful
        // enumeration is a genuine "no GPU", not an unknown.
        let devices = instance.enumerate_physical_devices();
        let probed = devices.is_ok();
        let devices = devices.unwrap_or_default();
        let versions = devices
            .iter()
            .map(|device| {
                let version = instance.get_physical_device_properties(*device).api_version;
                // VK_API_VERSION_*: major = 22 bits, minor = 10 bits, patch = 12 bits.
                (version >> 22, (version >> 12) & 0x3FF, version & 0xFFF)
            })
            .collect();
        VulkanLoaderProbe {
            loader: true,
            probed,
            count: devices.len(),
            versions,
        }
    }
}

/// Runs `vulkaninfo --summary`, bounded by `timeout`, and parses the result.
///
/// A missing or failed `vulkaninfo` leaves `probed` false while still
/// reporting whether the loader library itself was found.
#[must_use]
pub fn probe_vulkaninfo(timeout: Duration) -> VulkanInfoProbe {
    let loader = vulkan_loader_present();
    let Some(output) = run_vulkaninfo(timeout) else {
        return VulkanInfoProbe {
            loader,
            ..VulkanInfoProbe::default()
        };
    };
    let mut result = parse_vulkaninfo(&output);
    result.loader = loader;
    result.probed = true;
    result
}

/// Trimmed stdout of a successful bounded `vulkaninfo --summary` run.
fn run_vulkaninfo(timeout: Duration) -> Option<String> {
    let output = crate::run_bounded_output("vulkaninfo", &["--summary"], timeout)?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Reads devices and the loader version from `vulkaninfo --summary` output.
#[must_use]
pub fn parse_vulkaninfo(output: &str) -> VulkanInfoProbe {
    let mut result = VulkanInfoProbe::default();
    let mut ids = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("deviceName = ") {
            result.devices.push(name.trim().to_owned());
        }
        if let Some(id) = line.strip_prefix("deviceID = ") {
            ids.push(id.trim().to_owned());
        }
        if let Some(version) = line.strip_prefix("Vulkan instance version: ") {
            let mut parts = version.trim().split('.');
            let major = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let minor = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let patch = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            result.old_loader = (major, minor, patch) < (1, 3, 207);
        }
        if let Some(version) = line.strip_prefix("apiVersion = ") {
            let mut parts = version.trim().split('.');
            let major = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let minor = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let patch = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            result.versions.push((major, minor, patch));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    result.identical_ids = ids.iter().any(|id| !seen.insert(id));
    if result.devices.is_empty() {
        result.devices = ids;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::parse_vulkaninfo;

    #[test]
    fn vulkaninfo_parser_reads_names_and_ids() {
        let output = "\
==========
VULKANINFO
==========
Vulkan instance version: 1.3.280

GPU0:
    deviceName = NVIDIA GeForce RTX 4070
    deviceID = 0x2786
GPU1:
    deviceName = Intel(R) UHD Graphics 770
    deviceID = 0x4680
";
        let vulkan = parse_vulkaninfo(output);
        assert_eq!(
            vulkan.devices,
            [
                String::from("NVIDIA GeForce RTX 4070"),
                String::from("Intel(R) UHD Graphics 770")
            ]
        );
        assert!(!vulkan.identical_ids);
        assert!(!vulkan.old_loader);
        let ids_only = parse_vulkaninfo("    deviceID = 0x2786\n");
        assert_eq!(ids_only.devices, [String::from("0x2786")]);
        let empty = parse_vulkaninfo("");
        assert!(empty.devices.is_empty());
        assert!(!empty.probed);
    }

    #[test]
    fn vulkaninfo_parser_detects_identical_ids() {
        let identical = parse_vulkaninfo(
            "deviceName = A\ndeviceID = 0x2786\ndeviceName = B\ndeviceID = 0x2786\n",
        );
        assert!(identical.identical_ids);
        let distinct = parse_vulkaninfo("deviceID = 0x2786\ndeviceID = 0x4680\n");
        assert!(!distinct.identical_ids);
        let single = parse_vulkaninfo("deviceID = 0x2786\n");
        assert!(!single.identical_ids);
    }

    #[test]
    fn vulkaninfo_parser_flags_old_loader() {
        assert!(parse_vulkaninfo("Vulkan instance version: 1.3.206\n").old_loader);
        assert!(!parse_vulkaninfo("Vulkan instance version: 1.3.207\n").old_loader);
        assert!(!parse_vulkaninfo("Vulkan instance version: 1.4.0\n").old_loader);
        assert!(parse_vulkaninfo("Vulkan instance version: 1.2.999\n").old_loader);
        assert!(!parse_vulkaninfo("no version here\n").old_loader);
    }
}
