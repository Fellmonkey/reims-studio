//! Host Vulkan probes delegated to the platform layer: the loader itself
//! first (what `reims-ctl` does), then the `vulkaninfo` CLI when the SDK is
//! installed. The platform crate owns the loader API; this module only maps
//! its typed results into the Doctor's host facts.

/// Result of asking the Vulkan loader itself for physical devices.
#[derive(Default)]
pub(super) struct DirectVulkan {
    pub(super) loader: bool,
    /// An instance was created and enumeration succeeded, so a zero count is
    /// real rather than "we could not ask".
    pub(super) probed: bool,
    pub(super) count: usize,
    /// The Vulkan API version each visible physical device offers, in the
    /// order the loader enumerated them.
    pub(super) versions: Vec<(u32, u32, u32)>,
}

pub(super) fn direct_vulkan_probe() -> DirectVulkan {
    let probe = reims_platform::probe_vulkan_loader();
    DirectVulkan {
        loader: probe.loader,
        probed: probe.probed,
        count: probe.count,
        versions: probe.versions,
    }
}

#[derive(Default)]
pub(super) struct Vulkan {
    pub(super) loader: bool,
    pub(super) probed: bool,
    pub(super) devices: Vec<String>,
    pub(super) identical_ids: bool,
    pub(super) old_loader: bool,
    /// The Vulkan API version each visible device offers, as reported by
    /// `vulkaninfo --summary`.
    pub(super) versions: Vec<(u32, u32, u32)>,
}

pub(super) fn vulkan_probe() -> Vulkan {
    let probe = reims_platform::probe_vulkaninfo(crate::output::PROBE_TIMEOUT);
    Vulkan {
        loader: probe.loader,
        probed: probe.probed,
        devices: probe.devices,
        identical_ids: probe.identical_ids,
        old_loader: probe.old_loader,
        versions: probe.versions,
    }
}

#[cfg(test)]
mod tests {
    use crate::host_facts::direct_vulkan_probe;

    #[test]
    #[ignore = "needs a real Vulkan driver"]
    fn direct_vulkan_probe_enumerates_a_gpu() {
        let probe = direct_vulkan_probe();
        // CI runners ship the loader stub without any usable ICD: the file
        // is present, but instance creation/enumeration then fails (or finds
        // no device). That is an absent prerequisite like a missing loader,
        // not a probe failure — only assert once a device really answered.
        if !probe.loader || !probe.probed || probe.count == 0 {
            eprintln!(
                "skipping: no usable Vulkan device on this host \
                 (loader={}, probed={}, count={})",
                probe.loader, probe.probed, probe.count
            );
            return;
        }
        assert_eq!(
            probe.versions.len(),
            probe.count,
            "every enumerated device should report its API version"
        );
    }
}
