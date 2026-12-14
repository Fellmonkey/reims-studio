use super::*;
use std::path::Path;

fn disk(number: u32, label: &str) -> DiskProbe {
    DiskProbe {
        whole_device: format!(r"\\.\PhysicalDrive{number}"),
        disk_number: Some(number),
        label: label.to_owned(),
        size_bytes: 1 << 40,
        offline: true,
        read_only: false,
        multi_extent: false,
        system: false,
        mount_paths: Vec::new(),
        partitions: Vec::new(),
    }
}

fn part(disk_number: u32, number: u32, type_label: &str, mounted: bool) -> PartitionProbe {
    PartitionProbe {
        device: format!(r"\\.\Harddisk{disk_number}Partition{number}"),
        number: Some(number),
        label: String::new(),
        size_bytes: 1 << 38,
        type_label: type_label.to_owned(),
        mounted,
        system: false,
    }
}

const ROOT: &str = r"C:\ReimsStudio";

/// The Windows disks script is compiled everywhere; pin its
/// load-bearing tokens so a stray edit cannot silently change
/// the probe shape the parser expects (uint64 sizes, per-
/// partition access paths, compressed JSON out).
#[test]
fn windows_disks_script_shape_is_pinned() {
    assert!(WINDOWS_DISKS_SCRIPT.contains("Get-Disk"));
    assert!(WINDOWS_DISKS_SCRIPT.contains("Get-Partition -DiskNumber $d.Number"));
    assert!(WINDOWS_DISKS_SCRIPT.contains("[uint64]$p.Size"));
    assert!(WINDOWS_DISKS_SCRIPT.contains("AccessPaths=@($p.AccessPaths)"));
    assert!(WINDOWS_DISKS_SCRIPT.contains("ConvertTo-Json"));
    assert!(WINDOWS_DISKS_SCRIPT.contains("-Compress"));
}

#[test]
fn system_portable_mounted_multi_extent_and_read_only_disks_are_excluded() {
    // The OS disk (system partition + C: mounted) never appears.
    let mut system = disk(0, "System SSD");
    system.system = true;
    system.offline = false;
    system.mount_paths = vec![String::from("C:")];
    system.partitions = vec![part(0, 1, "MS BASIC", true)];

    // The disk holding the portable folder never appears, even when
    // the probe did not flag it as the system disk.
    let mut portable = disk(1, "Data SSD");
    portable.offline = false;
    portable.mount_paths = vec![String::from("D:")];

    // A mounted partition disqualifies mount-based listing of that
    // partition but the disk's other unmounted partition still lists.
    let mut shared = disk(2, "Shared");
    shared.offline = false;
    shared.partitions = vec![
        part(2, 1, "{7c3457ef-0000-11aa-aa11-00306543ecac}", true),
        part(2, 2, "MS BASIC", false),
    ];

    let mut multi = disk(3, "Pool");
    multi.multi_extent = true;

    let mut read_only = disk(4, "Locked");
    read_only.read_only = true;

    let candidates = filter_candidates(
        &[system, portable, multi, read_only, shared],
        Path::new(r"D:\ReimsStudio"),
    );
    assert_eq!(
        candidates
            .iter()
            .map(|c| c.device_path.as_str())
            .collect::<Vec<_>>(),
        [r"\\.\Harddisk2Partition2"],
        "only the unmounted partition of the shared disk remains: {candidates:?}"
    );
}

#[test]
fn efi_msr_and_winre_partitions_are_excluded_and_apfs_sorts_first() {
    let mut bootcamp = disk(1, "Boot Camp SSD");
    bootcamp.partitions = vec![
        part(1, 1, "{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}", false),
        part(1, 2, "{e3c9e316-0b5c-4db8-817d-f92df00215ae}", false),
        part(1, 3, "{de94bba4-06d6-4d40-a16a-bfd50179d6ab}", false),
        part(1, 4, "{7c3457ef-0000-11aa-aa11-00306543ecac} APFS", false),
    ];
    // A plain offline disk with no APFS: listed after the APFS one.
    let plain = disk(2, "Plain SSD");

    let candidates = filter_candidates(&[plain, bootcamp], Path::new(ROOT));
    let devices: Vec<&str> = candidates.iter().map(|c| c.device_path.as_str()).collect();
    assert_eq!(
        devices,
        [
            r"\\.\Harddisk1Partition4",
            r"\\.\PhysicalDrive1",
            r"\\.\PhysicalDrive2",
        ],
        "{candidates:?}"
    );
    assert!(candidates[0].is_apfs);
    assert_eq!(candidates[0].partition_number, Some(4));
    assert_eq!(candidates[1].partition_number, None);
}

#[test]
fn an_online_disk_with_a_mounted_partition_offers_no_whole_disk() {
    let mut online = disk(1, "Online");
    online.offline = false;
    online.partitions = vec![part(1, 1, "MS BASIC", true)];
    assert!(filter_candidates(&[online], Path::new(ROOT)).is_empty());
}

#[test]
fn windows_probe_json_parses_into_candidates() {
    let text = r#"[{"Number":0,"FriendlyName":"OS Disk","Size":512110190592,
        "IsOffline":false,"IsReadOnly":false,"NumberOfPartitions":2,
        "Parts":[
          {"Number":1,"Size":104857600,"Type":"System","Guid":"{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}","IsSystem":true,"IsBoot":true,"AccessPaths":[]},
          {"Number":2,"Size":511772694528,"Type":"Basic","Guid":"{9f6d8a10-1111-2222-3333-444444444444}","IsSystem":false,"IsBoot":false,"AccessPaths":["C:\\"]}]},
        {"Number":2,"FriendlyName":"Boot Camp","Size":256060514304,
        "IsOffline":true,"IsReadOnly":false,"NumberOfPartitions":1,
        "Parts":[
          {"Number":1,"Size":255654838272,"Type":"Unknown","Guid":"{7c3457ef-0000-11aa-aa11-00306543ecac}","IsSystem":false,"IsBoot":false,"AccessPaths":[]}]}]"#;
    let disks = parse_windows_disks(text).expect("parse windows probe");
    assert_eq!(disks.len(), 2);
    assert!(disks[0].system, "the OS disk carries the system partition");
    assert!(disks[0].partitions[1].mounted);

    let candidates = filter_candidates(&disks, Path::new(ROOT));
    assert_eq!(candidates.len(), 2, "{candidates:?}");
    assert!(candidates[0].is_apfs, "APFS partitions sort first");
    assert_eq!(candidates[0].device_path, r"\\.\Harddisk2Partition1");
    assert_eq!(candidates[1].device_path, r"\\.\PhysicalDrive2");

    // A bare object (PowerShell collapsing a one-disk array) parses too.
    let single = r#"{"Number":3,"FriendlyName":"Solo","Size":1000,"IsOffline":true,
        "IsReadOnly":false,"NumberOfPartitions":0,"Parts":[]}"#;
    let disks = parse_windows_disks(single).expect("parse single");
    assert_eq!(disks.len(), 1);
    assert!(parse_windows_disks("not json").is_err());
}

#[test]
fn lsblk_json_parses_and_filters() {
    let text = r#"{"blockdevices":[
        {"name":"sda","type":"disk","size":"512110190592","fstype":null,
         "mountpoints":[null],"ro":"0","model":"OS SSD",
         "children":[
           {"name":"sda1","type":"part","size":"511772694528","fstype":"ntfs",
            "mountpoints":["/mnt/data"],"ro":"0","parttype":"{0fc63daf-8483-4772-8e79-3d69d8477de4}",
            "partlabel":"Basic data","partn":1}]},
        {"name":"sdb","type":"disk","size":"256060514304","fstype":null,
         "mountpoints":[null],"ro":"0","model":"Camp",
         "children":[
           {"name":"sdb1","type":"part","size":"255654838272","fstype":"apfs",
            "mountpoints":[null],"ro":"0","parttype":"{7c3457ef-0000-11aa-aa11-00306543ecac}",
            "partlabel":"APFS","partn":1}]},
        {"name":"dm-0","type":"disk","size":"1000","fstype":null,"mountpoints":[null],"ro":"0"}
        ]}"#;
    let disks = parse_lsblk(text, None).expect("parse lsblk");
    assert_eq!(
        disks.len(),
        2,
        "the device-mapper disk is dropped: {disks:?}"
    );
    assert!(!disks[0].offline, "sda has a mounted partition");
    assert!(disks[1].offline, "sdb has nothing mounted");

    let candidates = filter_candidates(&disks, Path::new("/home/user/reims"));
    let devices: Vec<&str> = candidates.iter().map(|c| c.device_path.as_str()).collect();
    assert_eq!(devices, ["/dev/sdb1", "/dev/sdb"], "{candidates:?}");
    assert!(candidates[0].is_apfs);
    assert_eq!(candidates[0].partition_number, Some(1));
    assert_eq!(candidates[0].label, "APFS");

    // A disk mounted at / is the system disk and never lists.
    let text = r#"{"blockdevices":[{"name":"sda","type":"disk","size":"1000",
        "mountpoints":[null],"ro":"0","children":[
          {"name":"sda1","type":"part","size":"900","fstype":"ext4",
           "mountpoints":["/"],"ro":"0","partn":1}]}]}"#;
    let disks = parse_lsblk(text, None).expect("parse root disk");
    assert!(disks[0].system);
    assert!(
        disks[0].partitions[0].system,
        "a partition of the system disk is a system partition"
    );
    assert!(filter_candidates(&disks, Path::new("/home/user/reims")).is_empty());
    assert!(parse_lsblk("{}", None).is_err());
    assert!(parse_lsblk("not json", None).is_err());
}

#[test]
fn root_source_marks_the_system_disk_and_its_partitions() {
    // Nothing is mounted at / in the lsblk output (the root mount
    // need not surface there — LUKS/mapper stacks, overmounts);
    // the /proc/mounts root source still names the system disk.
    let text = r#"{"blockdevices":[
        {"name":"sda","type":"disk","size":"512110190592","mountpoints":[null],
         "ro":"0","model":"OS SSD","children":[
           {"name":"sda1","type":"part","size":"104857600","fstype":"vfat",
            "mountpoints":[null],"ro":"0","partn":1},
           {"name":"sda2","type":"part","size":"511000000000","fstype":"ext4",
            "mountpoints":[null],"ro":"0","partn":2}]},
        {"name":"nvme0n1","type":"disk","size":"256060514304","mountpoints":[null],
         "ro":"0","model":"Spare NVMe","children":[
           {"name":"nvme0n1p1","type":"part","size":"255000000000","fstype":"ext4",
            "mountpoints":[null],"ro":"0","partn":1}]},
        {"name":"sdb","type":"disk","size":"1000","mountpoints":[null],"ro":"0",
         "model":"Old disk"}]}"#;
    let disks = parse_lsblk(text, Some("/dev/sda2")).expect("parse lsblk");
    assert!(disks[0].system, "sda hosts the root source sda2: {disks:?}");
    assert!(
        disks[0].partitions.iter().all(|part| part.system),
        "every partition of the system disk is flagged: {:?}",
        disks[0].partitions
    );
    assert!(!disks[1].system, "the nvme disk is not the root disk");
    assert!(!disks[2].system);
    assert!(
        filter_candidates(&disks, Path::new("/home/user/reims"))
            .iter()
            .all(|candidate| !candidate.device_path.starts_with("/dev/sda")),
        "no sda device lists: {:?}",
        filter_candidates(&disks, Path::new("/home/user/reims"))
    );

    // The nvme naming family: nvme0n1p1 belongs to nvme0n1, and a
    // different namespace (nvme0n11) is not its partition.
    let disks = parse_lsblk(text, Some("/dev/nvme0n1p1")).expect("parse lsblk");
    assert!(disks[1].system, "nvme0n1 hosts the root source nvme0n1p1");
    assert!(disks[1].partitions[0].system);
    assert!(!disks[0].system);
    let disks = parse_lsblk(text, Some("/dev/nvme0n11")).expect("parse lsblk");
    assert!(
        disks.iter().all(|disk| !disk.system),
        "nvme0n11 is no listed disk's partition (or disk): {disks:?}"
    );
    // A mapper root source names no plain disk; the lsblk "/"
    // mountpoint stays the fallback signal for that shape.
    let disks = parse_lsblk(text, Some("/dev/mapper/cryptroot")).expect("parse lsblk");
    assert!(disks.iter().all(|disk| !disk.system), "{disks:?}");
}

#[test]
fn device_belonging_and_root_source_parsing() {
    assert!(device_name_belongs_to_disk("sda", "sda"));
    assert!(device_name_belongs_to_disk("sda2", "sda"));
    assert!(device_name_belongs_to_disk("nvme0n1p2", "nvme0n1"));
    assert!(device_name_belongs_to_disk("mmcblk0p1", "mmcblk0"));
    assert!(!device_name_belongs_to_disk("nvme0n11", "nvme0n1"));
    assert!(!device_name_belongs_to_disk("nvme0n1p1", "nvme0n11"));
    assert!(!device_name_belongs_to_disk("sda1", "sdb"));
    assert!(!device_name_belongs_to_disk("sdb", "sd"));

    let mounts = "\
tmpfs /run tmpfs rw,nosuid 0 0
/dev/sda1 /boot/efi vfat rw 0 0
/dev/sda2 / ext4 rw,relatime 0 1
/dev/mapper/fancy / ext4 rw 0 0
";
    // The last stacked / mount wins, like the mount table itself.
    assert_eq!(
        root_source_from_mounts(mounts).as_deref(),
        Some("/dev/mapper/fancy")
    );
    assert_eq!(root_source_from_mounts("tmpfs /run tmpfs rw 0 0\n"), None);
    assert_eq!(root_source_from_mounts("garbage line\n/dev/sda1\n"), None);
    assert_eq!(root_source_from_mounts(""), None);
}

#[test]
fn filter_probe_excludes_candidates_the_account_cannot_open() {
    // The Linux candidates, with the write-access probe injected:
    // a candidate the probe rejects never lists, partition and
    // whole-disk alike.
    let text = r#"{"blockdevices":[
        {"name":"sdb","type":"disk","size":"256060514304","mountpoints":[null],
         "ro":"0","model":"Camp","children":[
           {"name":"sdb1","type":"part","size":"100000000000","fstype":"apfs",
            "mountpoints":[null],"ro":"0",
            "parttype":"{7c3457ef-0000-11aa-aa11-00306543ecac}","partn":1},
           {"name":"sdb2","type":"part","size":"100000000000","fstype":"ntfs",
            "mountpoints":[null],"ro":"0","partn":2}]}]}"#;
    let disks = parse_lsblk(text, None).expect("parse lsblk");
    let root = Path::new("/home/user/reims");

    // No probe (the wrapper): everything lists, APFS first.
    let devices: Vec<String> = filter_candidates(&disks, root)
        .iter()
        .map(|c| c.device_path.clone())
        .collect();
    assert_eq!(
        devices,
        ["/dev/sdb1", "/dev/sdb", "/dev/sdb2"],
        "{devices:?}"
    );

    // The APFS partition is not openable read/write (wrong group):
    // it drops out; the whole disk and the other partition stay.
    let denied = |path: &str| path != "/dev/sdb1";
    let devices: Vec<String> = filter_candidates_with_probe(&disks, root, &denied)
        .iter()
        .map(|c| c.device_path.clone())
        .collect();
    assert_eq!(devices, ["/dev/sdb", "/dev/sdb2"], "{devices:?}");

    // Nothing openable: the listing is empty (the Doctor's
    // no-access finding, never a half-openable candidate).
    assert!(filter_candidates_with_probe(&disks, root, &|_| false).is_empty());
}
