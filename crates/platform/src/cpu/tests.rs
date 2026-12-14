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

/// Smoke: probing the real host must never panic and must stay
/// internally consistent. Host counts themselves are not asserted —
/// they differ between the dev box, CI, and WSL.
#[test]
fn probe_never_panics() {
    let topology = CpuTopology::probe();
    assert!(!format!("{topology}").is_empty());
    let plan = topology.select_safe_affinity(4);
    if topology.logical_cpus > 0 {
        if let Some(mask) = topology.p_mask {
            assert!(mask.count_ones() as usize <= topology.logical_cpus);
        }
        if let Some(mask) = topology.non_lpe_mask {
            assert!(mask.count_ones() as usize <= topology.logical_cpus);
        }
    }
    if !topology.has_hybrid {
        assert_eq!(plan.mode, AffinityMode::All);
        assert_eq!(plan.mask, None);
    }
}

/// A dead pid can never be tuned; that is a reported line, not an
/// error, on every host — Linux `taskset` failures and the Windows
/// `OpenProcess` failures are per-step failures reported in the
/// returned text exactly alike. The report keeps the
/// scheduler-managed wording for the unapplied placement (Linux
/// says so outright; Windows says affinity was left to / failed
/// through the scheduler path).
#[test]
fn tune_with_dead_pid_is_reported_not_fatal() {
    let report = super::tune_qemu_process(u32::MAX, 4).expect("dead-pid tuning is non-fatal");
    assert!(report.contains("host:"), "{report}");
    #[cfg(windows)]
    assert!(
        report.contains("OpenProcess") || report.contains("scheduler"),
        "{report}"
    );
    #[cfg(not(windows))]
    assert!(report.contains("scheduler-managed"), "{report}");
}

/// The typed step errors must render byte-identically to the `format!`
/// strings the helpers returned before [`super::TuneError`] existed:
/// `tune_qemu_process` reports them as lines and the UI shows them.
#[test]
fn tune_error_display_preserves_step_messages() {
    #[cfg(windows)]
    {
        use super::TuneError;
        assert_eq!(
            TuneError::OpenProcessFailed { pid: 42 }.to_string(),
            "OpenProcess(42) failed"
        );
        assert_eq!(
            TuneError::SetAffinityFailed {
                pid: 42,
                mask: 0xFF
            }
            .to_string(),
            "SetProcessAffinityMask(42, 0xFF) failed"
        );
        assert_eq!(
            TuneError::PowerThrottlingFailed { pid: 42 }.to_string(),
            "SetProcessInformation(42, power throttling) failed"
        );
        assert_eq!(
            TuneError::MemoryPriorityFailed { pid: 42 }.to_string(),
            "SetProcessInformation(42, memory priority) failed"
        );
    }
    #[cfg(not(windows))]
    {
        use super::TuneError;
        assert_eq!(
            TuneError::EmptyAffinityMask.to_string(),
            "empty affinity mask"
        );
        let spawn = TuneError::SpawnTasksetFailed {
            error: std::io::Error::new(std::io::ErrorKind::NotFound, "no taskset"),
        };
        assert_eq!(spawn.to_string(), "spawn taskset: no taskset");
        assert!(std::error::Error::source(&spawn).is_some());
        assert_eq!(
            TuneError::TasksetFailed {
                cpu_list: String::from("0,1"),
                pid: 42,
                detail: String::from("bogus"),
            }
            .to_string(),
            "taskset -pac 0,1 42 failed: bogus"
        );
    }
}

/// Unix-only companion: an `ExitStatus` can only be built by running a
/// command there, so the exited-`taskset` wording is locked here.
#[cfg(unix)]
#[test]
fn tune_error_taskset_exited_message_preserved() {
    let status = std::process::Command::new("sh")
        .args(["-c", "exit 3"])
        .status()
        .expect("sh exit status");
    assert_eq!(
        super::TuneError::TasksetExited {
            cpu_list: String::from("0,1"),
            pid: 42,
            status,
        }
        .to_string(),
        "taskset -pac 0,1 42 exited exit status: 3"
    );
}

/// `(index, package_id, core_id, max_freq_khz)` for one fake CPU.
type FakeCpuSpec = (usize, Option<i64>, Option<i64>, Option<u64>);

fn fake_sysfs_tree(tag: &str, cpus: &[FakeCpuSpec]) -> std::path::PathBuf {
    // No tempfile dev-dependency in this crate, so the fixture tree
    // is built by hand under the shared temp dir (the monitors
    // tests' pattern) and removed by the caller.
    let root = std::env::temp_dir().join(format!(
        "reims-platform-cpu-test-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for &(index, package, core, freq) in cpus {
        let dir = root.join(format!("cpu{index}"));
        let topology = dir.join("topology");
        std::fs::create_dir_all(&topology).expect("topology dir");
        if let Some(package) = package {
            std::fs::write(topology.join("physical_package_id"), package.to_string())
                .expect("package id");
        }
        if let Some(core) = core {
            std::fs::write(topology.join("core_id"), core.to_string()).expect("core id");
        }
        if let Some(freq) = freq {
            let cpufreq = dir.join("cpufreq");
            std::fs::create_dir_all(&cpufreq).expect("cpufreq dir");
            std::fs::write(cpufreq.join("cpuinfo_max_freq"), freq.to_string()).expect("max freq");
        }
    }
    root
}

#[test]
fn linux_two_tier_sysfs_buckets_p_and_e_cores() {
    // 2 physical P-cores (SMT pairs cpu0/1 and cpu2/3) at 5 GHz and
    // 4 single-thread E-cores at 3 GHz.
    let root = fake_sysfs_tree(
        "two-tier",
        &[
            (0, Some(0), Some(0), Some(5_000_000)),
            (1, Some(0), Some(0), Some(5_000_000)),
            (2, Some(0), Some(1), Some(5_000_000)),
            (3, Some(0), Some(1), Some(5_000_000)),
            (4, Some(0), Some(2), Some(3_000_000)),
            (5, Some(0), Some(3), Some(3_000_000)),
            (6, Some(0), Some(4), Some(3_000_000)),
            (7, Some(0), Some(5), Some(3_000_000)),
        ],
    );
    let topology = super::probe_unix_from_sysfs_root(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(topology.logical_cpus, 8);
    assert_eq!(topology.p_cores, 2);
    assert_eq!(topology.e_cores, 4);
    assert_eq!(topology.lpe_cores, 0);
    assert!(topology.has_hybrid);
    assert_eq!(topology.p_mask, Some(0xF));
    assert_eq!(topology.non_lpe_mask, Some(0xFF));
    assert_eq!(topology.select_safe_affinity(2).mode, AffinityMode::PCores);
    // 4 P-threads do not exceed 4 vCPUs, and there is no LP-E tier
    // to exclude, so the plan stays scheduler-managed.
    assert_eq!(topology.select_safe_affinity(4).mode, AffinityMode::All);
}

#[test]
fn linux_three_tier_sysfs_buckets_lpe_cores() {
    // The two-tier layout plus 2 LP-E cores at 1.5 GHz: the lowest
    // distinct frequency is LP-E, the middle stays E.
    let root = fake_sysfs_tree(
        "three-tier",
        &[
            (0, Some(0), Some(0), Some(5_000_000)),
            (1, Some(0), Some(0), Some(5_000_000)),
            (2, Some(0), Some(1), Some(5_000_000)),
            (3, Some(0), Some(1), Some(5_000_000)),
            (4, Some(0), Some(2), Some(3_000_000)),
            (5, Some(0), Some(3), Some(3_000_000)),
            (6, Some(0), Some(4), Some(3_000_000)),
            (7, Some(0), Some(5), Some(3_000_000)),
            (8, Some(0), Some(6), Some(1_500_000)),
            (9, Some(0), Some(7), Some(1_500_000)),
        ],
    );
    let topology = super::probe_unix_from_sysfs_root(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(topology.logical_cpus, 10);
    assert_eq!(topology.p_cores, 2);
    assert_eq!(topology.e_cores, 4);
    assert_eq!(topology.lpe_cores, 2);
    assert!(topology.has_hybrid);
    assert_eq!(topology.p_mask, Some(0xF));
    assert_eq!(topology.non_lpe_mask, Some(0xFF));
    assert_eq!(topology.select_safe_affinity(2).mode, AffinityMode::PCores);
    assert_eq!(
        topology.select_safe_affinity(4),
        AffinityPlan {
            mode: AffinityMode::NonLpe,
            mask: Some(0xFF),
        }
    );
}

#[test]
fn linux_homogeneous_and_hybridless_sysfs_stays_all_p() {
    // One distinct frequency (and non-CPU sysfs entries that must be
    // ignored): 2 physical cores behind SMT pairs, all P-tier.
    let root = fake_sysfs_tree(
        "homogeneous",
        &[
            (0, Some(0), Some(0), Some(4_000_000)),
            (1, Some(0), Some(0), Some(4_000_000)),
            (2, Some(0), Some(1), Some(4_000_000)),
            (3, Some(0), Some(1), Some(4_000_000)),
        ],
    );
    std::fs::create_dir_all(root.join("cpufreq")).expect("cpufreq dir");
    std::fs::create_dir_all(root.join("cpubogus")).expect("bogus dir");
    std::fs::write(root.join("isolated"), "0-3").expect("isolated file");
    let topology = super::probe_unix_from_sysfs_root(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(topology.logical_cpus, 4);
    assert_eq!(topology.p_cores, 2);
    assert_eq!(topology.e_cores, 0);
    assert_eq!(topology.lpe_cores, 0);
    assert!(!topology.has_hybrid);
    assert_eq!(topology.p_mask, None);
    assert_eq!(topology.non_lpe_mask, None);
    assert_eq!(topology.select_safe_affinity(2).mode, AffinityMode::All);
}

#[test]
fn linux_sysfs_without_cpufreq_derives_homogeneous() {
    // The WSL/VM shape: topology files exist, `cpufreq/` does not.
    // Nothing can be tiered, so the derived topology is homogeneous
    // with the physical cores counted as P-tier.
    let root = fake_sysfs_tree(
        "no-cpufreq",
        &[
            (0, Some(0), Some(0), None),
            (1, Some(0), Some(0), None),
            (2, Some(0), Some(1), None),
            (3, Some(0), Some(1), None),
        ],
    );
    let topology = super::probe_unix_from_sysfs_root(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(topology.logical_cpus, 4);
    assert_eq!(topology.p_cores, 2);
    assert!(!topology.has_hybrid);
    assert_eq!(topology.p_mask, None);
    assert_eq!(topology.non_lpe_mask, None);
}

#[test]
fn linux_partial_cpufreq_is_homogeneous_not_guessed() {
    // Two readable tiers but cpu4's frequency is unreadable: its
    // tier is unknowable, so no hybrid split is claimed.
    let root = fake_sysfs_tree(
        "partial-freq",
        &[
            (0, Some(0), Some(0), Some(5_000_000)),
            (1, Some(0), Some(0), Some(5_000_000)),
            (2, Some(0), Some(1), Some(3_000_000)),
            (3, Some(0), Some(2), Some(3_000_000)),
            (4, Some(0), Some(3), None),
        ],
    );
    let topology = super::probe_unix_from_sysfs_root(&root);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(topology.logical_cpus, 5);
    assert_eq!(topology.p_cores, 4);
    assert!(!topology.has_hybrid);
    assert_eq!(topology.p_mask, None);
    assert_eq!(topology.non_lpe_mask, None);
}

#[test]
fn linux_missing_sysfs_root_is_the_homogeneous_fallback() {
    let missing = std::env::temp_dir().join("reims-platform-no-such-cpu-tree");
    assert_eq!(
        super::probe_unix_from_sysfs_root(&missing),
        CpuTopology::homogeneous_fallback()
    );
}

#[test]
fn taskset_cpu_list_renders_mask_bits() {
    assert_eq!(super::mask_cpu_list(0b1011), "0,1,3");
    assert_eq!(super::mask_cpu_list(0xF), "0,1,2,3");
    assert_eq!(super::mask_cpu_list(0), "");
}

#[test]
fn windows_core_bucketing_homogeneous_is_all_p() {
    // One efficiency class: every physical core is P-tier, and a
    // homogeneous outcome keeps the masks unset like the Linux probe.
    let topology = CpuTopology::from_windows_cores(vec![(0, 0b11, 0), (0, 0b1100, 0)], vec![0]);
    assert_eq!(topology.logical_cpus, 4);
    assert_eq!(topology.p_cores, 2);
    assert_eq!(topology.e_cores, 0);
    assert_eq!(topology.lpe_cores, 0);
    assert!(!topology.has_hybrid);
    assert_eq!(topology.p_mask, None);
    assert_eq!(topology.non_lpe_mask, None);
}

#[test]
fn windows_core_bucketing_one_e_cluster_is_p_plus_e() {
    // Two efficiency classes: the highest class is P, the lowest E.
    let topology = CpuTopology::from_windows_cores(vec![(1, 0b11, 0), (0, 0b1100, 0)], vec![0, 1]);
    assert_eq!(topology.logical_cpus, 4);
    assert_eq!(topology.p_cores, 1);
    assert_eq!(topology.e_cores, 1);
    assert_eq!(topology.lpe_cores, 0);
    assert!(topology.has_hybrid);
    assert_eq!(topology.p_mask, Some(0b11));
    assert_eq!(topology.non_lpe_mask, Some(0b1111));
}

#[test]
fn windows_core_bucketing_three_tiers_separates_lpe() {
    // Three efficiency classes: highest P, lowest LP-E, middle E; the
    // non-LP-E mask excludes only the lowest tier. Group 1+ cores are
    // left to the scheduler and do not affect group-0 counts.
    let topology = CpuTopology::from_windows_cores(
        vec![(2, 0b1, 0), (1, 0b10, 0), (0, 0b1100, 0), (2, 0xFF00, 1)],
        vec![0, 1, 2],
    );
    assert_eq!(topology.logical_cpus, 4);
    assert_eq!(topology.p_cores, 1);
    assert_eq!(topology.e_cores, 1);
    assert_eq!(topology.lpe_cores, 1);
    assert!(topology.has_hybrid);
    assert_eq!(topology.p_mask, Some(0b1));
    assert_eq!(topology.non_lpe_mask, Some(0b11));
}

#[test]
fn windows_core_bucketing_empty_is_the_documented_default() {
    assert_eq!(
        CpuTopology::from_windows_cores(Vec::new(), Vec::new()),
        CpuTopology::homogeneous_fallback()
    );
}

/// One `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` entry fixture:
/// `Relationship(u32) Size(u32) Flags(1) Efficiency(1)
/// Reserved(20) GroupCount(2) Mask(u64) Group(u16) Reserved(6)`,
/// `size` total bytes (zero-padded past the fields above).
fn ex_entry(relationship: u32, efficiency: u8, mask: u64, group: u16, size: u32) -> Vec<u8> {
    let mut entry = vec![0_u8; size as usize];
    entry[0..4].copy_from_slice(&relationship.to_le_bytes());
    entry[4..8].copy_from_slice(&size.to_le_bytes());
    if size >= 10 {
        entry[8] = 0; // Flags
        entry[9] = efficiency;
    }
    if size >= 48 {
        entry[32..40].copy_from_slice(&mask.to_le_bytes());
        entry[40..42].copy_from_slice(&group.to_le_bytes());
    }
    entry
}

#[test]
fn parse_windows_cores_reads_multi_group_fixture_buffer() {
    // Group-0 P core, group-1 E core, group-0 E core: the parse
    // keeps every entry (bucketing ignores group 1+), and the
    // efficiency set is first-seen order without duplicates.
    let mut buffer = ex_entry(0, 1, 0b11, 0, 48);
    buffer.extend(ex_entry(0, 0, 0b1100, 1, 48));
    buffer.extend(ex_entry(0, 0, 0b1100, 0, 48));
    buffer.extend(ex_entry(0, 1, 0b10000, 0, 48));
    let (cores, eff_set) = CpuTopology::parse_windows_cores(&buffer);
    assert_eq!(
        cores,
        vec![
            (1, 0b11, 0),
            (0, 0b1100, 1),
            (0, 0b1100, 0),
            (1, 0b10000, 0)
        ]
    );
    assert_eq!(eff_set, vec![1, 0]);
    // The bucketing over the parsed fixture: group 0 only.
    let topology = CpuTopology::from_windows_cores(cores, eff_set);
    assert_eq!(topology.logical_cpus, 2 + 2 + 1);
    assert_eq!(topology.p_cores, 2);
    assert_eq!(topology.e_cores, 1);
}

#[test]
fn parse_windows_cores_skips_non_core_and_stops_at_truncation() {
    // A non-core relationship (1 = cache) is skipped, the walk
    // continuing at its declared size.
    let mut buffer = ex_entry(1, 9, 0xFFFF, 0, 48);
    buffer.extend(ex_entry(0, 2, 0b1, 0, 48));
    let (cores, eff_set) = CpuTopology::parse_windows_cores(&buffer);
    assert_eq!(cores, vec![(2, 0b1, 0)]);
    assert_eq!(eff_set, vec![2]);

    // Truncated entry (declared size runs past the buffer):
    // the walk stops, keeping what it already parsed.
    let mut truncated = ex_entry(0, 1, 0b11, 0, 48);
    truncated.extend(&ex_entry(0, 0, 0b1100, 0, 48)[..20]);
    let (cores, eff_set) = CpuTopology::parse_windows_cores(&truncated);
    assert_eq!(cores, vec![(1, 0b11, 0)]);
    assert_eq!(eff_set, vec![1]);

    // Undersized entry (`size < 32`) stops the walk outright.
    let mut undersized = ex_entry(0, 1, 0b11, 0, 48);
    undersized.extend(ex_entry(0, 0, 0b1100, 0, 16));
    undersized.extend(ex_entry(0, 3, 0b1, 0, 48));
    let (cores, _) = CpuTopology::parse_windows_cores(&undersized);
    assert_eq!(cores, vec![(1, 0b11, 0)]);

    // An entry too small for its first group mask (32..40)
    // contributes nothing but does not stop the walk.
    let mut short_mask = ex_entry(0, 1, 0b11, 0, 32);
    short_mask.extend(ex_entry(0, 0, 0b1100, 0, 48));
    let (cores, eff_set) = CpuTopology::parse_windows_cores(&short_mask);
    assert_eq!(cores, vec![(0, 0b1100, 0)]);
    assert_eq!(eff_set, vec![0]);

    // Empty and sub-header buffers parse to nothing.
    assert_eq!(
        CpuTopology::parse_windows_cores(&[]),
        (Vec::new(), Vec::new())
    );
    assert_eq!(
        CpuTopology::parse_windows_cores(&[0_u8; 7]),
        (Vec::new(), Vec::new())
    );
}
