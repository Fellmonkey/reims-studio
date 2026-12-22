//! Silent TAP-Windows adapter creation through SetupAPI (the
//! `devcon install` equivalent, without shipping devcon).
//!
//! The driver package itself is staged with `pnputil /add-driver`
//! by the caller's elevated script; this module only creates the
//! root-enumerated device instance (`ROOT\TAP0901\...`) and binds
//! the staged driver to it. No reboot is involved: PnP starts the
//! device as soon as it is registered.
//!
//! The caller (the launcher's hidden `--tap-create` mode) runs
//! elevated; every SetupAPI failure surfaces its Win32 code.

/// Why TAP adapter creation failed.
///
/// The `Display` text is the exact message the previous
/// `Result<(), String>` API produced, so callers that only print it
/// are unaffected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TapCreateError {
    /// The driver INF named by the caller does not exist.
    #[error("driver INF {} does not exist", .0.display())]
    InfMissing(std::path::PathBuf),
    /// A SetupAPI call failed with the Win32 code it reported.
    #[error("{step}: Win32 error {code}")]
    SetupApi {
        /// The failing SetupAPI call.
        step: &'static str,
        /// The Win32 error code.
        code: u32,
    },
    /// No staged DriverStore driver matches `root\tap0901`.
    #[error(
        "no staged TAP-Windows driver matches root\\tap0901; stage the driver package first (pnputil /add-driver)"
    )]
    NoMatchingDriver,
    /// TAP-Windows adapters only exist on Windows.
    #[error("TAP adapter creation is Windows-only")]
    Unsupported,
}

/// Creates one TAP-Windows adapter instance if none exists yet.
///
/// `inf` is the staged driver package's INF; the driver must
/// already be in the DriverStore (the fix script's `pnputil` step
/// stages it first). Idempotent: an existing `tap0901` device is a
/// success, so re-running the fix never stacks duplicate adapters.
///
/// # Errors
///
/// Returns [`TapCreateError::SetupApi`] for the first failing
/// SetupAPI call, [`TapCreateError::InfMissing`] for a missing INF,
/// [`TapCreateError::NoMatchingDriver`] when no staged driver
/// matches, or [`TapCreateError::Unsupported`] off Windows.
#[cfg(windows)]
pub fn create_tap_adapter(inf: &std::path::Path) -> Result<(), TapCreateError> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList,
    };
    use windows_sys::Win32::Foundation::GetLastError;

    if !inf.is_file() {
        return Err(TapCreateError::InfMissing(inf.to_path_buf()));
    }
    if tap_adapter_present() {
        return Ok(());
    }
    // SAFETY: null class GUID + null parent window are valid inputs;
    // the returned handle is destroyed on every path below.
    let hdev = unsafe { SetupDiCreateDeviceInfoList(std::ptr::null(), std::ptr::null_mut()) };
    if hdev == -1 {
        // SAFETY: GetLastError has no preconditions and reads the
        // code of the SetupAPI call that just failed on this thread.
        return Err(TapCreateError::SetupApi {
            step: "SetupDiCreateDeviceInfoList",
            code: unsafe { GetLastError() },
        });
    }
    let result = create_inner(hdev, inf);
    // SAFETY: hdev came from SetupDiCreateDeviceInfoList above and
    // has not been destroyed yet.
    unsafe {
        SetupDiDestroyDeviceInfoList(hdev);
    }
    result
}

/// Non-Windows builds have no TAP-Windows adapters to create.
#[cfg(not(windows))]
pub fn create_tap_adapter(_inf: &std::path::Path) -> Result<(), TapCreateError> {
    Err(TapCreateError::Unsupported)
}

/// Runs the install step after the device node was registered and rolls
/// the registration back when it fails.
///
/// The idempotence probe only sees *present* devices, so a registered but
/// not installed node would make every retry register another phantom.
/// Generic over the error and the two actions so the rollback contract is
/// unit-tested without a device tree.
#[cfg(any(windows, test))]
fn rollback_on_install_failure<E>(
    install: impl FnOnce() -> Option<E>,
    rollback: impl FnOnce(),
) -> Result<(), E> {
    match install() {
        None => Ok(()),
        Some(error) => {
            rollback();
            Err(error)
        }
    }
}

/// One staged driver's identity, as the pure selection sees it.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct DriverIdentity {
    /// DriverStore INF file name, lowercased (`oem12.inf`).
    inf_file: String,
    /// Packed driver version (`SP_DRVINFO_DATA_V2_W::DriverVersion`).
    version: u64,
    /// Hardware ID list text, lowercased.
    hardware_ids: String,
}

/// Index of the staged driver to bind for `wanted_inf`, or `None` when no
/// candidate carries the `tap0901` hardware ID.
///
/// The DriverStore renames every staged package (`oem12.inf`), so the
/// caller's INF name usually matches no candidate: among hardware-id
/// matches the highest driver version wins, and an exact INF name match
/// (the caller passed the store path) wins outright. Textual containment
/// is never used: `oem1.inf` must not match `oem11.inf`.
#[cfg(any(windows, test))]
fn pick_driver(identities: &[DriverIdentity], wanted_inf: &str) -> Option<usize> {
    let wanted = wanted_inf
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(wanted_inf)
        .to_ascii_lowercase();
    let mut best: Option<(usize, bool, u64)> = None;
    for (index, identity) in identities.iter().enumerate() {
        if !identity.hardware_ids.contains("tap0901") {
            continue;
        }
        let exact = identity.inf_file == wanted;
        if best.is_none_or(|(_, best_exact, best_version)| {
            (exact, identity.version) > (best_exact, best_version)
        }) {
            best = Some((index, exact, identity.version));
        }
    }
    best.map(|(index, _, _)| index)
}

/// The Net setup class GUID (`{4d36e972-e325-11ce-bfc1-08002be10318}`).
#[cfg(windows)]
const NET_CLASS_GUID: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x4d36e972_e325_11ce_bfc1_08002be10318);

#[cfg(windows)]
fn win32_error(step: &'static str) -> TapCreateError {
    // SAFETY: GetLastError has no preconditions; called directly
    // after the failing SetupAPI call on this thread.
    let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    TapCreateError::SetupApi { step, code }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    std::ffi::OsString::from(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Whether any present Net-class device already carries the
/// `tap0901` hardware ID (the idempotence guard).
#[cfg(windows)]
fn tap_adapter_present() -> bool {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_PRESENT, SP_DEVINFO_DATA, SPDRP_HARDWAREID, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
    };

    // SAFETY: the GUID outlives the call; null enumerator/parent are
    // valid. The handle is destroyed before returning.
    unsafe {
        let hdev = SetupDiGetClassDevsW(
            &NET_CLASS_GUID,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT,
        );
        if hdev == -1 {
            return false;
        }
        let mut present = false;
        let mut dev_info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..std::mem::zeroed()
        };
        let mut index = 0u32;
        while SetupDiEnumDeviceInfo(hdev, index, &mut dev_info) != 0 {
            index += 1;
            let mut buffer = [0u16; 512];
            let mut required = 0u32;
            // SAFETY: buffer/required are valid writable outputs of
            // the advertised sizes; dev_info came from enumeration.
            if SetupDiGetDeviceRegistryPropertyW(
                hdev,
                &dev_info,
                SPDRP_HARDWAREID,
                std::ptr::null_mut(),
                buffer.as_mut_ptr() as *mut u8,
                std::mem::size_of_val(&buffer) as u32,
                &mut required,
            ) != 0
            {
                let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
                let text = String::from_utf16_lossy(&buffer[..end]);
                if text.to_lowercase().contains("tap0901") {
                    present = true;
                    break;
                }
            }
        }
        SetupDiDestroyDeviceInfoList(hdev);
        present
    }
}

/// Creates the device node in `hdev` and installs the staged driver.
/// `hdev` must be a live `HDEVINFO` the caller destroys afterwards.
#[cfg(windows)]
fn create_inner(
    hdev: windows_sys::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    inf: &std::path::Path,
) -> Result<(), TapCreateError> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DICD_GENERATE_ID, DIF_INSTALLDEVICE, DIF_REGISTERDEVICE, DIF_REMOVE, SP_DEVINFO_DATA,
        SP_DRVINFO_DATA_V2_W, SP_DRVINFO_DETAIL_DATA_W, SPDIT_CLASSDRIVER, SPDRP_HARDWAREID,
        SetupDiBuildDriverInfoList, SetupDiCallClassInstaller, SetupDiCreateDeviceInfoW,
        SetupDiEnumDriverInfoW, SetupDiGetDriverInfoDetailW, SetupDiRemoveDevice,
        SetupDiSetDeviceRegistryPropertyW, SetupDiSetSelectedDriverW,
    };

    let mut dev_info = SP_DEVINFO_DATA {
        cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
        // SAFETY: SP_DEVINFO_DATA is a plain-old-data struct; zeroed
        // is its valid empty state before SetupDiCreateDeviceInfoW.
        ..unsafe { std::mem::zeroed() }
    };
    let hardware_id = wide("root\\tap0901");
    // SAFETY: hardware_id is NUL-terminated and outlives the call;
    // dev_info is a valid writable output.
    if unsafe {
        SetupDiCreateDeviceInfoW(
            hdev,
            hardware_id.as_ptr(),
            &NET_CLASS_GUID,
            std::ptr::null(),
            std::ptr::null_mut(),
            DICD_GENERATE_ID,
            &mut dev_info,
        )
    } == 0
    {
        return Err(win32_error("SetupDiCreateDeviceInfoW"));
    }
    // Multi-sz hardware ID list: "root\tap0901\0\0" (the wide()
    // terminator plus one more NUL).
    let mut hwids: Vec<u16> = hardware_id.clone();
    hwids.push(0);
    // SAFETY: hwids holds the multi-sz bytes; dev_info is the node
    // created above.
    if unsafe {
        SetupDiSetDeviceRegistryPropertyW(
            hdev,
            &mut dev_info,
            SPDRP_HARDWAREID,
            hwids.as_ptr() as *const u8,
            (hwids.len() * 2) as u32,
        )
    } == 0
    {
        return Err(win32_error("SetupDiSetDeviceRegistryPropertyW(HARDWAREID)"));
    }
    // SAFETY: dev_info is the node created above.
    if unsafe { SetupDiBuildDriverInfoList(hdev, &mut dev_info, SPDIT_CLASSDRIVER) } == 0 {
        return Err(win32_error("SetupDiBuildDriverInfoList"));
    }
    // Find the staged driver to bind. The DriverStore renames packages,
    // so the identity details are collected per candidate and one is
    // picked by exact name/version (see `pick_driver`).
    let wanted_inf = inf.to_string_lossy().into_owned();
    let mut driver_infos: Vec<SP_DRVINFO_DATA_V2_W> = Vec::new();
    let mut identities: Vec<DriverIdentity> = Vec::new();
    let mut index = 0u32;
    let mut driver_info = SP_DRVINFO_DATA_V2_W {
        cbSize: std::mem::size_of::<SP_DRVINFO_DATA_V2_W>() as u32,
        // SAFETY: SP_DRVINFO_DATA_V2_W is plain old data; zeroed is
        // its valid empty state before SetupDiEnumDriverInfoW.
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: driver_info is a valid writable output; dev_info is
    // the node created above.
    while unsafe {
        SetupDiEnumDriverInfoW(hdev, &dev_info, SPDIT_CLASSDRIVER, index, &mut driver_info)
    } != 0
    {
        index += 1;
        // SP_DRVINFO_DETAIL_DATA_W ends in a flexible HardwareID
        // array: over-allocate so the compat IDs written past the
        // struct stay inside the buffer. The backing store is u64 so
        // the struct's 8-byte alignment holds regardless of what a
        // byte-buffer allocator would return.
        let buffer_bytes = std::mem::size_of::<SP_DRVINFO_DETAIL_DATA_W>() + 1024;
        let mut buffer = vec![0u64; buffer_bytes.div_ceil(std::mem::size_of::<u64>())];
        let detail = buffer.as_mut_ptr().cast::<SP_DRVINFO_DETAIL_DATA_W>();
        // SAFETY: buffer outlives the call, is u64-aligned and sized
        // for the struct plus the flexible tail.
        unsafe {
            (*detail).cbSize = std::mem::size_of::<SP_DRVINFO_DETAIL_DATA_W>() as u32;
        }
        let mut required = 0u32;
        // SAFETY: detail points at the over-allocated buffer,
        // driver_info/dev_info are the enumerated values above; the
        // length is the backing store's byte size.
        if unsafe {
            SetupDiGetDriverInfoDetailW(
                hdev,
                &dev_info,
                &driver_info,
                detail,
                u32::try_from(buffer.len() * std::mem::size_of::<u64>()).unwrap_or(u32::MAX),
                &mut required,
            )
        } == 0
        {
            continue;
        }
        // SAFETY: detail was just filled by the call above; the
        // fixed-size arrays lie inside the buffer.
        let inf_file = utf16z(unsafe { &(*detail).InfFileName });
        // HardwareID is the flexible tail at the struct's end.
        let hwids_text = {
            // SAFETY: HardwareID offset is struct-size minus one
            // u16 (its declared [u16; 1] placeholder); the buffer
            // has 1024 spare bytes past the struct.
            let tail = unsafe {
                (detail as *const u8).add(
                    std::mem::size_of::<SP_DRVINFO_DETAIL_DATA_W>() - std::mem::size_of::<u16>(),
                ) as *const u16
            };
            utf16z_bounded(tail, 512)
        };
        driver_infos.push(driver_info);
        identities.push(DriverIdentity {
            inf_file,
            version: driver_info.DriverVersion,
            hardware_ids: hwids_text,
        });
    }
    let Some(chosen) = pick_driver(&identities, &wanted_inf) else {
        return Err(TapCreateError::NoMatchingDriver);
    };
    let mut chosen_info = driver_infos.swap_remove(chosen);
    // SAFETY: chosen_info is the enumerated candidate for dev_info.
    if unsafe { SetupDiSetSelectedDriverW(hdev, &mut dev_info, &mut chosen_info) } == 0 {
        return Err(win32_error("SetupDiSetSelectedDriverW"));
    }
    // SAFETY: dev_info is registered for the class installer below.
    if unsafe { SetupDiCallClassInstaller(DIF_REGISTERDEVICE, hdev, &dev_info) } == 0 {
        return Err(win32_error("SetupDiCallClassInstaller(REGISTERDEVICE)"));
    }
    // Raw pointers keep the two closures from borrowing `dev_info` in
    // conflicting ways (the install reads it, the rollback mutates it).
    let install_node: *const SP_DEVINFO_DATA = &raw const dev_info;
    let remove_node: *mut SP_DEVINFO_DATA = &raw mut dev_info;
    rollback_on_install_failure(
        || {
            // SAFETY: dev_info was registered by the call above and
            // outlives this closure.
            if unsafe { SetupDiCallClassInstaller(DIF_INSTALLDEVICE, hdev, &*install_node) } == 0 {
                Some(win32_error("SetupDiCallClassInstaller(INSTALLDEVICE)"))
            } else {
                None
            }
        },
        || {
            // The registered node must not survive a failed install:
            // DIF_REMOVE runs the class installer's removal (driver
            // unload included); SetupDiRemoveDevice unregisters the node
            // as the fallback when that fails.
            // SAFETY: install_node points at the node registered above.
            if unsafe { SetupDiCallClassInstaller(DIF_REMOVE, hdev, &*install_node) } == 0 {
                // SAFETY: remove_node points at the same registered node,
                // still owned by hdev.
                unsafe { SetupDiRemoveDevice(hdev, remove_node) };
            }
        },
    )
}

/// Lowercases a fixed-size NUL-terminated UTF-16 array.
#[cfg(any(windows, test))]
fn utf16z(chars: &[u16]) -> String {
    crate::wide::utf16z_lossy(chars).to_lowercase()
}

/// Lowercases a NUL-terminated UTF-16 string with a hard bound.
/// The caller guarantees `bound` readable units at `ptr` (the
/// over-allocated detail buffer).
#[cfg(windows)]
fn utf16z_bounded(ptr: *const u16, bound: usize) -> String {
    let mut units = Vec::new();
    for offset in 0..bound {
        // SAFETY: the caller guarantees `bound` readable units at
        // ptr (the over-allocated detail buffer).
        let unit = unsafe { ptr.add(offset).read() };
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    crate::wide::utf16z_lossy(&units).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{TapCreateError, create_tap_adapter};
    use std::path::{Path, PathBuf};

    /// The typed error keeps the exact text the old string API
    /// produced, so a caller that only prints it is unaffected.
    #[test]
    fn error_display_keeps_the_previous_message_text() {
        assert_eq!(
            TapCreateError::InfMissing(PathBuf::from(r"C:\drivers\tap.inf")).to_string(),
            r"driver INF C:\drivers\tap.inf does not exist"
        );
        assert_eq!(
            TapCreateError::SetupApi {
                step: "SetupDiCallClassInstaller(INSTALLDEVICE)",
                code: 87,
            }
            .to_string(),
            "SetupDiCallClassInstaller(INSTALLDEVICE): Win32 error 87"
        );
        assert_eq!(
            TapCreateError::NoMatchingDriver.to_string(),
            r"no staged TAP-Windows driver matches root\tap0901; stage the driver package first (pnputil /add-driver)"
        );
        assert_eq!(
            TapCreateError::Unsupported.to_string(),
            "TAP adapter creation is Windows-only"
        );
    }

    /// The NUL-terminated decode keeps its lowercasing policy at the
    /// caller; runs on every host through the shared wide helper.
    #[test]
    fn utf16z_decodes_then_lowercases() {
        assert_eq!(super::utf16z(&[u16::from(b'A'), u16::from(b'B'), 0]), "ab");
        assert_eq!(super::utf16z(&[u16::from(b'A')]), "a");
        assert_eq!(super::utf16z(&[]), "");
    }

    /// The non-Windows arm is the honest unsupported error.
    #[cfg(not(windows))]
    #[test]
    fn non_windows_creation_is_unsupported() {
        assert_eq!(
            create_tap_adapter(Path::new("tap.inf")),
            Err(TapCreateError::Unsupported)
        );
    }

    /// A failed install after a successful register must remove the node,
    /// or the retry would register a phantom the idempotence probe cannot
    /// see (it only lists present devices).
    #[test]
    fn a_failed_install_rolls_the_registered_device_back() {
        use std::cell::Cell;

        use super::rollback_on_install_failure;

        let rolled_back = Cell::new(false);
        let result = rollback_on_install_failure(
            || {
                Some(TapCreateError::SetupApi {
                    step: "SetupDiCallClassInstaller(INSTALLDEVICE)",
                    code: 87,
                })
            },
            || rolled_back.set(true),
        );
        assert_eq!(
            result,
            Err(TapCreateError::SetupApi {
                step: "SetupDiCallClassInstaller(INSTALLDEVICE)",
                code: 87,
            })
        );
        assert!(rolled_back.get(), "the registered node is removed");

        let rolled_back = Cell::new(false);
        assert_eq!(
            rollback_on_install_failure::<TapCreateError>(|| None, || rolled_back.set(true)),
            Ok(())
        );
        assert!(
            !rolled_back.get(),
            "a successful install rolls nothing back"
        );
    }

    /// Driver choice is exact-name first, then newest version; a shared
    /// prefix (`oem1.inf` in `oem11.inf`) is never an identity.
    #[test]
    fn driver_selection_is_exact_then_newest_never_by_containment() {
        use super::{DriverIdentity, pick_driver};

        let id = |inf: &str, version: u64| DriverIdentity {
            inf_file: String::from(inf),
            version,
            hardware_ids: String::from("root\\tap0901"),
        };
        // No exact name: the highest version wins, and `oem11.inf` does
        // not satisfy `oem1.inf` by textual containment.
        let candidates = [id("oem11.inf", 5), id("oem2.inf", 9)];
        assert_eq!(pick_driver(&candidates, r"C:\drivers\oem1.inf"), Some(1));
        // An exact INF name (case-insensitive) wins over a newer version.
        let candidates = [id("oem2.inf", 9), id("oem1.inf", 1)];
        assert_eq!(pick_driver(&candidates, r"C:\drivers\OEM1.INF"), Some(1));
        // Only tap0901 hardware ids are candidates, whatever their name.
        let not_tap = DriverIdentity {
            inf_file: String::from("oem3.inf"),
            version: 99,
            hardware_ids: String::from("root\\other"),
        };
        assert_eq!(
            pick_driver(&[id("oem2.inf", 9), not_tap], r"C:\drivers\oem3.inf"),
            Some(0)
        );
        assert_eq!(pick_driver(&[], r"C:\drivers\oem1.inf"), None);
    }

    /// A missing INF is rejected before any SetupAPI call (so this
    /// runs unelevated).
    #[cfg(windows)]
    #[test]
    fn missing_inf_is_rejected_before_setupapi() {
        assert_eq!(
            create_tap_adapter(Path::new("reims-no-such-tap-driver.inf")),
            Err(TapCreateError::InfMissing(PathBuf::from(
                "reims-no-such-tap-driver.inf"
            )))
        );
    }
}
