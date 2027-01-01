//! Paths, rule texts and expected persistence-file contents.

/// Manifest file name under the portable root.
pub const MANIFEST_FILE_NAME: &str = "host-mutations.json";

/// Udev rule file granting the kvm group access to USB devices.
pub const UDEV_FILE: &str = "/etc/udev/rules.d/70-reims-ctl-usb.rules";
/// USB passthrough udev rule text.
pub const UDEV_RULE: &str = "SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{bDeviceClass}!=\"09\", GROUP=\"kvm\", MODE=\"0664\", TAG+=\"uaccess\"";
/// Udev rule file granting the disk group access to raw disks.
pub const DISK_UDEV_FILE: &str = "/etc/udev/rules.d/71-reims-ctl-disk.rules";
/// Raw-disk access udev rule text.
pub const DISK_UDEV_RULE: &str = "SUBSYSTEM==\"block\", KERNEL==\"sd*|hd*|nvme*|mmcblk*\", GROUP=\"disk\", MODE=\"0660\", TAG+=\"uaccess\"";
/// Sysfs switch for the MGLRU thrashing guard.
pub const MIN_TTL_FILE: &str = "/sys/kernel/mm/lru_gen/min_ttl_ms";
/// Sysfs switch for the kvm.ignore_msrs module parameter.
pub const KVM_IGNORE_MSRS_FILE: &str = "/sys/module/kvm/parameters/ignore_msrs";
/// Shared kernel bridge created by the bridge-prepare mutation.
pub const BRIDGE_NAME: &str = "reimsbr0";
/// Modules-load file persisting udmabuf.
pub const UDMABUF_LOAD_FILE: &str = "/etc/modules-load.d/reims-studio.conf";
/// Sysfs parameter for the udmabuf buffer-list limit.
pub const UDMABUF_LIST_LIMIT_FILE: &str = "/sys/module/udmabuf/parameters/list_limit";
/// Dedicated modprobe persistence file for the udmabuf list_limit parameter.
pub const UDMABUF_LIST_LIMIT_MODPROBE_FILE: &str = "/etc/modprobe.d/reims-studio-udmabuf.conf";
/// Minimum udmabuf list_limit that keeps large guest buffers off the copy path.
pub const UDMABUF_LIST_LIMIT_TARGET: u64 = 32_768;
/// Sysctl persistence file for vm.max_map_count.
pub const SYSCTL_FILE: &str = "/etc/sysctl.d/99-reims-studio.conf";
/// Tmpfiles persistence file for the MGLRU min_ttl_ms fix.
pub const MIN_TTL_TMPFILES_FILE: &str = "/etc/tmpfiles.d/reims-studio-min-ttl.conf";
/// Modprobe persistence file for kvm.ignore_msrs.
pub const KVM_IGNORE_MSRS_MODPROBE_FILE: &str = "/etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf";
/// Tmpfiles line restoring min_ttl_ms to zero at boot.
pub const MIN_TTL_TMPFILES_LINE: &str = "w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0";
/// Modprobe line persisting kvm.ignore_msrs=Y.
pub const KVM_IGNORE_MSRS_MODPROBE: &str = "options kvm ignore_msrs=Y";

/// Procfs runtime value for vm.max_map_count.
pub(crate) const MAX_MAP_COUNT_FILE: &str = "/proc/sys/vm/max_map_count";
/// Udmabuf device node.
pub(crate) const UDMABUF_DEVICE: &str = "/dev/udmabuf";
/// Account group database.
pub(crate) const GROUPS_FILE: &str = "/etc/group";
/// Sysfs network-interface directory.
pub(crate) const SYS_CLASS_NET: &str = "/sys/class/net";

/// Expected modules-load file content for udmabuf.
pub(crate) fn udmabuf_load_content() -> String {
    String::from("udmabuf\n")
}

/// Expected modprobe persistence content for the udmabuf list_limit target.
pub(crate) fn udmabuf_list_limit_modprobe_content(target: u64) -> String {
    format!("options udmabuf list_limit={target}\n")
}

/// Expected sysctl persistence content for `target`.
pub(crate) fn sysctl_content(target: u64) -> String {
    format!("vm.max_map_count={target}\n")
}

/// Expected tmpfiles persistence content for min_ttl_ms.
pub(crate) fn min_ttl_tmpfiles_content() -> String {
    format!("{MIN_TTL_TMPFILES_LINE}\n")
}

/// Expected modprobe persistence content for kvm.ignore_msrs.
pub(crate) fn kvm_ignore_msrs_modprobe_content() -> String {
    format!("{KVM_IGNORE_MSRS_MODPROBE}\n")
}

/// Expected USB udev file content.
pub(crate) fn usb_udev_content() -> String {
    format!("# reims-studio: USB devices for VMs\n{UDEV_RULE}\n")
}

/// Expected raw-disk udev file content.
pub(crate) fn disk_udev_content() -> String {
    format!("# reims-studio: raw disks for VMs\n{DISK_UDEV_RULE}\n")
}
