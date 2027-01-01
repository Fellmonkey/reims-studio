//! Step-by-step explanations behind the Doctor's "How to fix this" buttons.
//!
//! The texts are data, not code: editing a step or a documentation link is a
//! change to [`HELP`] (keys) and the bundles it names.

/// One modal explanation, optionally bound to a Doctor finding code.
///
/// All wording is Fluent keys (`help-<code>-title` and friends): the
/// modal renders them in the active locale, while URLs stay data here.
#[derive(Debug)]
pub(crate) struct HelpEntry {
    /// Finding code this entry documents; `None` for the generic fallback.
    pub code: Option<&'static str>,
    /// Modal title key.
    pub title_key: &'static str,
    /// One-paragraph explanation key.
    pub description_key: &'static str,
    /// Numbered-step keys, rendered in order.
    pub steps: &'static [&'static str],
    /// Official documentation links as `(label-key, url)`.
    pub docs: &'static [(&'static str, &'static str)],
}

/// Shown when a finding has no dedicated explanation.
pub(crate) const GENERIC_HELP: HelpEntry = HelpEntry {
    code: None,
    title_key: "help-generic-title",
    description_key: "help-generic-description",
    steps: &[
        "help-generic-step-1",
        "help-generic-step-2",
        "help-generic-step-3",
    ],
    docs: &[(
        "help-generic-doc-1",
        "https://github.com/steelbrain/reims-vgpu/tree/master/scripts",
    )],
};

/// Explanations for findings whose fix deserves its own walkthrough.
pub(crate) const HELP: &[HelpEntry] = &[
    HelpEntry {
        code: Some("virtualization"),
        title_key: "help-virtualization-title",
        description_key: "help-virtualization-description",
        steps: &[
            "help-virtualization-step-1",
            "help-virtualization-step-2",
            "help-virtualization-step-3",
            "help-virtualization-step-4",
            "help-virtualization-step-5",
        ],
        docs: &[
            (
                "help-virtualization-doc-1",
                "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
            ),
            (
                "help-virtualization-doc-2",
                "https://www.intel.com/content/www/us/en/support/articles/000005486/processors.html",
            ),
            (
                "help-virtualization-doc-3",
                "https://www.amd.com/en/support/kb/faq/cpu-vt",
            ),
        ],
    },
    HelpEntry {
        code: Some("whpx"),
        title_key: "help-whpx-title",
        description_key: "help-whpx-description",
        steps: &[
            "help-whpx-step-1",
            "help-whpx-step-2",
            "help-whpx-step-3",
            "help-whpx-step-4",
        ],
        docs: &[
            (
                "help-whpx-doc-1",
                "https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/hypervisor-platform",
            ),
            (
                "help-whpx-doc-2",
                "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
            ),
            (
                "help-whpx-doc-3",
                "https://github.com/steelbrain/reims-vgpu/blob/master/scripts/install.ps1",
            ),
        ],
    },
    HelpEntry {
        code: Some("hyperv_hypervisor"),
        title_key: "help-hyperv-hypervisor-title",
        description_key: "help-hyperv-hypervisor-description",
        steps: &[
            "help-hyperv-hypervisor-step-1",
            "help-hyperv-hypervisor-step-2",
            "help-hyperv-hypervisor-step-3",
            "help-hyperv-hypervisor-step-4",
        ],
        docs: &[
            (
                "help-hyperv-hypervisor-doc-1",
                "https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/hypervisor-platform",
            ),
            (
                "help-hyperv-hypervisor-doc-2",
                "https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/quick-start/enable-hyper-v",
            ),
        ],
    },
    HelpEntry {
        code: Some("tap-windows"),
        title_key: "help-tap-windows-title",
        description_key: "help-tap-windows-description",
        steps: &["help-tap-windows-step-1", "help-tap-windows-step-2"],
        docs: &[(
            "help-tap-windows-doc-1",
            "https://github.com/OpenVPN/tap-windows6",
        )],
    },
    HelpEntry {
        code: Some("vulkan"),
        title_key: "help-vulkan-title",
        description_key: "help-vulkan-description",
        steps: &[
            "help-vulkan-step-1",
            "help-vulkan-step-2",
            "help-vulkan-step-3",
            "help-vulkan-step-4",
        ],
        docs: &[
            ("help-vulkan-doc-1", "https://vulkan.lunarg.com/sdk/home"),
            ("help-vulkan-doc-2", "https://vulkan.gpuinfo.org/"),
            (
                "help-vulkan-doc-3",
                "https://github.com/steelbrain/reims-vgpu/blob/master/scripts/install-ctl.sh",
            ),
        ],
    },
    HelpEntry {
        code: Some("udmabuf"),
        title_key: "help-udmabuf-title",
        description_key: "help-udmabuf-description",
        steps: &["help-udmabuf-step-1", "help-udmabuf-step-2"],
        docs: &[],
    },
    HelpEntry {
        code: Some("udmabuf.list_limit"),
        title_key: "help-udmabuf-list-limit-title",
        description_key: "help-udmabuf-list-limit-description",
        steps: &[
            "help-udmabuf-list-limit-step-1",
            "help-udmabuf-list-limit-step-2",
        ],
        docs: &[],
    },
    HelpEntry {
        code: Some("kvm"),
        title_key: "help-kvm-title",
        description_key: "help-kvm-description",
        steps: &["help-kvm-step-1", "help-kvm-step-2"],
        docs: &[],
    },
    HelpEntry {
        code: Some("vm.max_map_count"),
        title_key: "help-vm-max-map-count-title",
        description_key: "help-vm-max-map-count-description",
        steps: &[
            "help-vm-max-map-count-step-1",
            "help-vm-max-map-count-step-2",
        ],
        docs: &[],
    },
    HelpEntry {
        code: Some("lru_gen min_ttl_ms"),
        title_key: "help-lru-gen-min-ttl-ms-title",
        description_key: "help-lru-gen-min-ttl-ms-description",
        steps: &[
            "help-lru-gen-min-ttl-ms-step-1",
            "help-lru-gen-min-ttl-ms-step-2",
        ],
        docs: &[],
    },
    HelpEntry {
        code: Some("kvm_ignore_msrs"),
        title_key: "help-kvm-ignore-msrs-title",
        description_key: "help-kvm-ignore-msrs-description",
        steps: &["help-kvm-ignore-msrs-step-1", "help-kvm-ignore-msrs-step-2"],
        docs: &[],
    },
    HelpEntry {
        code: Some("usb"),
        title_key: "help-usb-title",
        description_key: "help-usb-description",
        steps: &["help-usb-step-1", "help-usb-step-2"],
        docs: &[],
    },
    HelpEntry {
        code: Some("raw-disks"),
        title_key: "help-raw-disks-title",
        description_key: "help-raw-disks-description",
        steps: &["help-raw-disks-step-1", "help-raw-disks-step-2"],
        docs: &[],
    },
    HelpEntry {
        code: Some("bridge-prepare"),
        title_key: "help-bridge-prepare-title",
        description_key: "help-bridge-prepare-description",
        steps: &["help-bridge-prepare-step-1", "help-bridge-prepare-step-2"],
        docs: &[],
    },
    HelpEntry {
        code: Some("restart"),
        title_key: "help-restart-title",
        description_key: "help-restart-description",
        steps: &["help-restart-step-1", "help-restart-step-2"],
        docs: &[],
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
    use crate::ui::help::HELP;
    use crate::ui::help::help_for;
    #[test]
    fn every_doctor_fix_code_resolves_to_an_entry() {
        // Every code a host fix can carry, from the static list in
        // `host_setup` (no host probing here).
        for code in crate::host_setup::FIX_CODES {
            let entry = help_for(code);
            assert_eq!(entry.code, Some(*code), "{code} has no dedicated entry");
            assert!(!entry.steps.is_empty(), "{code} has no steps");
            assert!(
                entry
                    .docs
                    .iter()
                    .all(|(_, url)| url.starts_with("https://")),
                "{code} has a non-https link"
            );
        }
        // Findings without an automated fix still get a walkthrough.
        assert_eq!(help_for("virtualization").code, Some("virtualization"));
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
            assert_eq!(entry.title_key, GENERIC_HELP.title_key);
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
            assert!(!entry.title_key.is_empty() && !entry.description_key.is_empty());
        }
    }
}
