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

use std::path::{Path, PathBuf};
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

/// Fixed FHS loader dirs checked after `LD_LIBRARY_PATH`: Debian/Ubuntu put
/// the loader in `lib/<triplet>/`, Fedora/RHEL in `lib64`, Arch in `/usr/lib`
/// and NixOS in the opengl-driver profile instead of `/usr/lib`.
const FHS_VULKAN_LOADER_DIRS: [&str; 5] = [
    "/usr/lib",
    "/usr/lib64",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/run/opengl-driver/lib",
];

/// Candidate dirs for [`vulkan_loader_present`]: the FHS/NixOS dirs plus every
/// non-empty `LD_LIBRARY_PATH` entry. The dynamic loader searches
/// `LD_LIBRARY_PATH` before the cache, so the Nix package wrapper (which
/// points it at nixpkgs `vulkan-loader`) is seen even without an FHS
/// `libvulkan.so.1` or an opengl-driver profile entry.
fn vulkan_loader_search_dirs(ld_library_path: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = FHS_VULKAN_LOADER_DIRS.iter().map(PathBuf::from).collect();
    if let Some(value) = ld_library_path {
        dirs.extend(std::env::split_paths(value).filter(|entry| !entry.as_os_str().is_empty()));
    }
    dirs
}

/// Whether any `dir` contains the Vulkan loader shared object.
fn vulkan_loader_present_in(dirs: &[&Path]) -> bool {
    dirs.iter().any(|dir| dir.join("libvulkan.so.1").is_file())
}

/// Whether the platform Vulkan loader is present where drivers install it or
/// on `LD_LIBRARY_PATH`.
#[must_use]
pub fn vulkan_loader_present() -> bool {
    if cfg!(windows) {
        Path::new("C:\\Windows\\System32\\vulkan-1.dll").is_file()
    } else {
        // Loader .so.1 files only - the matching NixOS ICD dir is enumerated
        // in `gpu_probe::icd_files`.
        let dirs = vulkan_loader_search_dirs(std::env::var_os("LD_LIBRARY_PATH").as_deref());
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        vulkan_loader_present_in(&refs)
    }
}

/// Owns `resource` and hands it to `dispose` exactly once on drop (panic
/// unwinding included). `ash::Instance` has no `Drop` of its own, so this
/// is the one place that guarantees a probe never leaks its Vulkan
/// instance; the seam is generic so tests can count disposals on a fake
/// value instead of a real loader.
struct DisposeOnDrop<T, F: FnOnce(&T)> {
    resource: Option<T>,
    dispose: Option<F>,
}

impl<T, F: FnOnce(&T)> DisposeOnDrop<T, F> {
    fn new(resource: T, dispose: F) -> Self {
        Self {
            resource: Some(resource),
            dispose: Some(dispose),
        }
    }

    fn get(&self) -> &T {
        match &self.resource {
            Some(resource) => resource,
            // Only `Drop` takes the resource out.
            None => unreachable!("resource is present until drop"),
        }
    }
}

impl<T, F: FnOnce(&T)> Drop for DisposeOnDrop<T, F> {
    fn drop(&mut self) {
        if let (Some(resource), Some(dispose)) = (self.resource.take(), self.dispose.take()) {
            dispose(&resource);
        }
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
    // SAFETY: dlopen/dynamic loading follows ash's contract; the entry keeps
    // the loader library alive for every call made through it.
    let Ok(entry) = (unsafe { ash::Entry::load() }) else {
        return VulkanLoaderProbe {
            loader,
            ..VulkanLoaderProbe::default()
        };
    };
    use ash::vk;
    let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 2, 0));
    let info = vk::InstanceCreateInfo::default().application_info(&app);
    // SAFETY: `entry` is live and `info` is a valid create info; no
    // allocation callbacks are requested.
    let Ok(instance) = (unsafe { entry.create_instance(&info, None) }) else {
        return VulkanLoaderProbe {
            loader: true,
            ..VulkanLoaderProbe::default()
        };
    };
    let guard = DisposeOnDrop::new(instance, |instance: &ash::Instance| {
        // SAFETY: the instance came from the `Entry` above and owns no
        // children: the probe creates no devices or surfaces and every
        // enumerated handle is just an opaque copy.
        unsafe { instance.destroy_instance(None) };
    });
    let instance = guard.get();
    // SAFETY: `instance` is live for the guard's scope and every returned
    // handle belongs to it; the property query only reads each handle.
    let (probed, devices, versions) = unsafe {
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
        (probed, devices, versions)
    };
    VulkanLoaderProbe {
        loader: true,
        probed,
        count: devices.len(),
        versions,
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
    // (vendorID, deviceID) per GPU: two devices are identical only when
    // both halves match. A bare deviceID line (summary ids-only) pairs
    // with an empty vendor.
    let mut ids: Vec<(String, String)> = Vec::new();
    let mut vendor = None;
    for line in output.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("deviceName = ") {
            result.devices.push(name.trim().to_owned());
        }
        if let Some(id) = line.strip_prefix("vendorID = ") {
            vendor = Some(id.trim().to_owned());
        }
        if let Some(id) = line.strip_prefix("deviceID = ") {
            ids.push((vendor.take().unwrap_or_default(), id.trim().to_owned()));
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
    result.identical_ids = ids.iter().any(|id| !seen.insert(id.clone()));
    if result.devices.is_empty() {
        result.devices = ids.into_iter().map(|(_, device)| device).collect();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{
        DisposeOnDrop, FHS_VULKAN_LOADER_DIRS, parse_vulkaninfo, vulkan_loader_present_in,
        vulkan_loader_search_dirs,
    };
    use std::path::{Path, PathBuf};

    /// The instance guard disposes its resource exactly once: on the normal
    /// path, and (via unwinding) on the error paths a probe can take.
    #[test]
    fn the_dispose_guard_runs_exactly_once_on_every_path() {
        let disposed = std::cell::Cell::new(0_u32);
        {
            let guard = DisposeOnDrop::new(String::from("fake-instance"), |resource: &String| {
                assert_eq!(resource, "fake-instance");
                disposed.set(disposed.get() + 1);
            });
            assert_eq!(guard.get(), "fake-instance");
        }
        assert_eq!(disposed.get(), 1, "dropped once");

        #[expect(
            clippy::disallowed_methods,
            reason = "the test proves the guard disposes while a probe unwinds"
        )]
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = DisposeOnDrop::new((), |(): &()| disposed.set(disposed.get() + 1));
            panic!("probe failure");
        }));
        assert!(outcome.is_err());
        assert_eq!(disposed.get(), 2, "disposed while unwinding too");
    }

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

    /// The deviceID alone is not an identity: an NVIDIA and an Intel GPU can
    /// report the same deviceID, and only the (vendorID, deviceID) pair
    /// decides whether the loader can select by ids.
    #[test]
    fn identical_ids_compare_the_vendor_and_device_pair() {
        let same_device_other_vendor = parse_vulkaninfo(
            "vendorID = 0x10de\ndeviceID = 0x2786\nvendorID = 0x8086\ndeviceID = 0x2786\n",
        );
        assert!(
            !same_device_other_vendor.identical_ids,
            "same deviceID under different vendors is not identical"
        );
        let same_pair = parse_vulkaninfo(
            "vendorID = 0x10de\ndeviceID = 0x2786\nvendorID = 0x10de\ndeviceID = 0x2786\n",
        );
        assert!(same_pair.identical_ids);
        // The ids-only device-name fallback still carries the deviceIDs.
        assert_eq!(
            same_device_other_vendor.devices,
            [String::from("0x2786"), String::from("0x2786")]
        );
    }

    #[test]
    fn vulkaninfo_parser_flags_old_loader() {
        assert!(parse_vulkaninfo("Vulkan instance version: 1.3.206\n").old_loader);
        assert!(!parse_vulkaninfo("Vulkan instance version: 1.3.207\n").old_loader);
        assert!(!parse_vulkaninfo("Vulkan instance version: 1.4.0\n").old_loader);
        assert!(parse_vulkaninfo("Vulkan instance version: 1.2.999\n").old_loader);
        assert!(!parse_vulkaninfo("no version here\n").old_loader);
    }

    #[test]
    fn vulkan_loader_probe_finds_a_loader_via_ld_library_path() {
        struct TempDir {
            path: std::path::PathBuf,
        }
        impl TempDir {
            fn new(name: &str) -> Self {
                let path = std::env::temp_dir()
                    .join(format!("reims-platform-{name}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).expect("temp dir");
                Self { path }
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }

        let absent = TempDir::new("vulkan-absent");
        let present = TempDir::new("vulkan-present");
        assert!(!vulkan_loader_present_in(&[absent.path.as_path()]));
        std::fs::write(present.path.join("libvulkan.so"), b"").expect("unversioned lib");
        assert!(
            !vulkan_loader_present_in(&[present.path.as_path()]),
            "the Doctor probe needs the .so.1 soname"
        );
        std::fs::write(present.path.join("libvulkan.so.1"), b"").expect("loader lib");
        assert!(vulkan_loader_present_in(&[present.path.as_path()]));
        let joined = std::env::join_paths([present.path.as_path()]).expect("join path");
        let dirs = vulkan_loader_search_dirs(Some(joined.as_os_str()));
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        assert!(vulkan_loader_present_in(&refs));
        let empty = vulkan_loader_search_dirs(Some(std::ffi::OsStr::new("")));
        assert_eq!(empty.len(), FHS_VULKAN_LOADER_DIRS.len());
    }
}
