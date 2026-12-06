//! Step-by-step explanations behind the Doctor's "How to fix this" buttons.
//!
//! The texts are data, not code: editing a step or a documentation link is a
//! change to [`HELP`] only.

/// One modal explanation, optionally bound to a Doctor finding code.
#[derive(Debug)]
pub(crate) struct HelpEntry {
    /// Finding code this entry documents; `None` for the generic fallback.
    pub code: Option<&'static str>,
    /// Modal title.
    pub title: &'static str,
    /// One-paragraph explanation.
    pub description: &'static str,
    /// Numbered steps, rendered in order.
    pub steps: &'static [&'static str],
    /// Official documentation links as `(label, url)`.
    pub docs: &'static [(&'static str, &'static str)],
}

/// Shown when a finding has no dedicated explanation.
pub(crate) const GENERIC_HELP: HelpEntry = HelpEntry {
    code: None,
    title: "How to fix this finding",
    description: "This check needs a change outside the launcher. Follow the description shown with the finding.",
    steps: &[
        "Read the finding text above carefully.",
        "Apply the recommended change on the host.",
        "Press Re-run checks in Doctor to verify the result.",
    ],
    docs: &[(
        "Upstream installer scripts",
        "https://github.com/steelbrain/reims-vgpu/tree/master/scripts",
    )],
};

/// Explanations for findings whose fix deserves its own walkthrough.
pub(crate) const HELP: &[HelpEntry] = &[
    HelpEntry {
        code: Some("virtualization"),
        title: "Enable hardware virtualization",
        description: "VT-x (Intel) or AMD-V/SVM must be on in the PC firmware. Reims Studio cannot change firmware settings for you.",
        steps: &[
            "Save your work, then restart the PC.",
            "Enter firmware setup with Del, F2, F10 or Esc during the first boot screen.",
            "Find Advanced / CPU Configuration / Northbridge and enable Intel Virtualization Technology (VT-x) or AMD-V / SVM.",
            "Save and exit. Let Windows boot normally.",
            "Open Reims Studio again and press Re-run checks in Doctor.",
        ],
        docs: &[
            (
                "Microsoft: enable virtualization",
                "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
            ),
            (
                "Intel: VT-x support article",
                "https://www.intel.com/content/www/us/en/support/articles/000005486/processors.html",
            ),
            ("AMD: AMD-V", "https://www.amd.com/en/support/kb/faq/cpu-vt"),
        ],
    },
    HelpEntry {
        code: Some("whpx"),
        title: "Enable Windows Hypervisor Platform",
        description: "WHPX is the feature Windows uses to run QEMU VMs. The launcher can enable it, but Windows will ask for administrator rights and a restart is required.",
        steps: &[
            "Press Apply fix under this finding.",
            "Confirm the Windows administrator (UAC) prompt. Reims Studio never elevates silently.",
            "When the launcher offers Restart PC, click it twice to confirm, or restart Windows yourself.",
            "After the restart, open Reims Studio and press Re-run checks.",
        ],
        docs: &[
            (
                "Microsoft: WHPX API overview",
                "https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/hypervisor-platform",
            ),
            (
                "Microsoft: enable Hyper-V",
                "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
            ),
            (
                "Upstream install.ps1 (reference)",
                "https://github.com/steelbrain/reims-vgpu/blob/master/scripts/install.ps1",
            ),
        ],
    },
    HelpEntry {
        code: Some("vulkan"),
        title: "Install a Vulkan-capable GPU driver",
        description: "The guest renders through your GPU's Vulkan driver. Without it the VM has nothing to draw on.",
        steps: &[
            "Install the latest driver from NVIDIA, AMD or Intel for your GPU.",
            "Reboot if the installer asks for it.",
            "Optional: install the Vulkan SDK to get vulkaninfo, which lets Doctor list your GPUs.",
            "Press Re-run checks in Doctor. A missing vulkaninfo tool alone is no longer an error.",
        ],
        docs: &[
            ("Khronos: Vulkan SDK", "https://vulkan.lunarg.com/sdk/home"),
            ("Vulkan hardware database", "https://vulkan.gpuinfo.org/"),
            (
                "Upstream install-ctl.sh (reference)",
                "https://github.com/steelbrain/reims-vgpu/blob/master/scripts/install-ctl.sh",
            ),
        ],
    },
];

/// Returns the explanation for `code`, or the generic entry when there is none.
pub(crate) fn help_for(code: &str) -> &'static HelpEntry {
    HELP.iter()
        .find(|entry| entry.code == Some(code))
        .unwrap_or(&GENERIC_HELP)
}

#[cfg(test)]
mod tests {

    use crate::ui::help::GENERIC_HELP;
    /// Codes `host_setup` can attach to a fix; they change value freely, so
    use crate::ui::help::HELP;
    use crate::ui::help::help_for;
    /// this list is the contract the UI relies on.
    const DOCTOR_FIX_CODES: [&str; 8] = [
        "virtualization",
        "whpx",
        "vulkan",
        "udmabuf",
        "kvm",
        "vm.max_map_count",
        "lru_gen min_ttl_ms",
        "usb",
    ];

    #[test]
    fn every_doctor_fix_code_resolves_to_an_entry() {
        for code in DOCTOR_FIX_CODES {
            let entry = help_for(code);
            assert!(!entry.steps.is_empty(), "{code} has no steps");
            assert!(
                entry
                    .docs
                    .iter()
                    .all(|(_, url)| url.starts_with("https://")),
                "{code} has a non-https link"
            );
        }
    }

    #[test]
    fn findings_with_a_walkthrough_have_a_dedicated_entry() {
        for code in ["virtualization", "whpx", "vulkan"] {
            let entry = help_for(code);
            assert_eq!(entry.code, Some(code), "{code} lost its entry");
        }
    }

    #[test]
    fn unknown_codes_use_the_generic_entry() {
        for code in ["kernel", "does-not-exist"] {
            let entry = help_for(code);
            assert_eq!(entry.code, None, "{code} unexpectedly has an entry");
            assert_eq!(entry.title, GENERIC_HELP.title);
        }
    }

    #[test]
    fn entries_are_unique_and_documented() {
        for entry in HELP {
            let code = entry.code.expect("only the generic entry is unbound");
            assert_eq!(
                HELP.iter().filter(|other| other.code == Some(code)).count(),
                1,
                "{code} is documented twice"
            );
            assert!(!entry.title.is_empty() && !entry.description.is_empty());
        }
    }
}
