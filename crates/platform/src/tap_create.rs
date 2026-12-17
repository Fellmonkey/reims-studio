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
        DICD_GENERATE_ID, DIF_INSTALLDEVICE, DIF_REGISTERDEVICE, SP_DEVINFO_DATA,
        SP_DRVINFO_DATA_V2_W, SP_DRVINFO_DETAIL_DATA_W, SPDIT_CLASSDRIVER, SPDRP_HARDWAREID,
        SetupDiBuildDriverInfoList, SetupDiCallClassInstaller, SetupDiCreateDeviceInfoW,
        SetupDiEnumDriverInfoW, SetupDiGetDriverInfoDetailW, SetupDiSetDeviceRegistryPropertyW,
        SetupDiSetSelectedDriverW,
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
    // Find the staged driver whose INF is the one we staged
    // (pnputil ran first, so it is in the DriverStore list).
    let inf_text = inf.to_string_lossy().to_lowercase();
    let mut selected = false;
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
        // struct stay inside the buffer.
        let mut buffer = vec![0u8; std::mem::size_of::<SP_DRVINFO_DETAIL_DATA_W>() + 1024];
        let detail = buffer.as_mut_ptr() as *mut SP_DRVINFO_DETAIL_DATA_W;
        // SAFETY: buffer outlives the call and is sized for the
        // struct plus the flexible tail.
        unsafe {
            (*detail).cbSize = std::mem::size_of::<SP_DRVINFO_DETAIL_DATA_W>() as u32;
        }
        let mut required = 0u32;
        // SAFETY: detail points at the over-allocated buffer,
        // driver_info/dev_info are the enumerated values above.
        if unsafe {
            SetupDiGetDriverInfoDetailW(
                hdev,
                &dev_info,
                &driver_info,
                detail,
                buffer.len() as u32,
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
        if hwids_text.contains("tap0901") && inf_text.contains(&inf_file) {
            // SAFETY: driver_info is the enumerated candidate.
            if unsafe { SetupDiSetSelectedDriverW(hdev, &mut dev_info, &mut driver_info) } != 0 {
                selected = true;
            }
            break;
        }
    }
    if !selected {
        return Err(TapCreateError::NoMatchingDriver);
    }
    // SAFETY: dev_info is registered for the class installer below.
    if unsafe { SetupDiCallClassInstaller(DIF_REGISTERDEVICE, hdev, &dev_info) } == 0 {
        return Err(win32_error("SetupDiCallClassInstaller(REGISTERDEVICE)"));
    }
    // SAFETY: dev_info was registered by the call above.
    if unsafe { SetupDiCallClassInstaller(DIF_INSTALLDEVICE, hdev, &dev_info) } == 0 {
        return Err(win32_error("SetupDiCallClassInstaller(INSTALLDEVICE)"));
    }
    Ok(())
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
