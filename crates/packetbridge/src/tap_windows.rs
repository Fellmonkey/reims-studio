//! TAP-Windows (`tap0901.sys`) capture backend for Windows: the fallback
//! used when Npcap is absent but a TAP-Windows adapter is present.
//!
//! Adapter location follows the OpenVPN/QEMU pattern: the network-adapter
//! class key (`{4D36E972-E325-11CE-BFC1-08002BE10318}`) is enumerated for
//! subkeys whose `ComponentID` is `tap0901`; each one's
//! `NetCfgInstanceId` value is the interface GUID, and the device is
//! opened as `\\.\Global\{GUID}.tap` with read/write overlapped access.
//! `TAP_WIN_IOCTL_GET_MAC` yields the host MAC, `GET_MTU` the MTU and
//! `SET_MEDIA_STATUS` (request 6, i.e. `0x00220018`) raises the virtual
//! media on open and drops it again on close (best-effort both ways).
//!
//! Semantic compromise of the single TAP handle: unlike the Npcap pair
//! there is exactly one handle, so `write_packet` (guest to wire) and
//! `write_host_packet` (guest to host stack) both write to the same TAP
//! device. Without a Windows bridge between the TAP adapter and a
//! physical NIC the frames reach only the host network stack through the
//! TAP interface; with such a bridge they reach the wire. The read path
//! applies a software equivalent of the Npcap BPF filter
//! (`arp or ip or ip6` EtherType check); the hub's translators drop
//! anything else downstream anyway, so this only saves queue churn.
//!
//! Direct `extern` declarations are used instead of the `windows-sys`
//! bindings, matching the other FFI modules in this crate. No process is
//! spawned and no registry write ever happens here.

#![cfg(windows)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::Error;
use crate::capture::CaptureDevice;
use crate::tap_pure::{
    IOCTL_GET_MAC, IOCTL_GET_MTU, IOCTL_SET_MEDIA_STATUS, PendingWait, RegistryRow, TapAdapterInfo,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, find_tap_adapter, media_status_payload,
    parse_tap_adapters, passes_capture_filter, pending_wait, read_buffer_size, wait_outcome,
    wide_null,
};
use crate::windows_pure::parse_guid;

/// Network-adapter device class key (GUID of the net class).
const ADAPTER_CLASS_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4D36E972-E325-11CE-BFC1-08002BE10318}";

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const INVALID_HANDLE_VALUE: usize = usize::MAX;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_OPERATION_ABORTED: u32 = 995;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_TIMEOUT: u32 = 1460;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const KEY_READ: u32 = 0x0002_0019;
/// `HKEY_LOCAL_MACHINE`: `(HKEY)(LONG_PTR)(LONG)0x80000002`, sign-extended.
const HKEY_LOCAL_MACHINE: isize = -2_147_483_646;

/// Poll slice (ms) for overlapped completion waits; keeps shutdown responsive.
const OVERLAP_POLL_MS: u32 = 100;
/// Total budget for one synchronized write before it is cancelled.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounded reader queue; excess frames are dropped, never back-pressured
/// into the driver.
const MAX_QUEUED_FRAMES: usize = 256;
/// Fallback MTU when `GET_MTU` does not answer.
const DEFAULT_MTU: u32 = 1500;

type RawVoid = std::ffi::c_void;

/// Win32 `OVERLAPPED` (32 bytes on amd64: two `ULONG_PTR`, the offset
/// pair, one `HANDLE`).
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_low: u32,
    event: usize,
}

impl Overlapped {
    fn zeroed(event: usize) -> Self {
        Self {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_low: 0,
            event,
        }
    }

    fn reset(&mut self) {
        self.internal = 0;
        self.internal_high = 0;
        self.offset = 0;
        self.offset_low = 0;
    }
}

#[link(name = "kernel32")]
#[expect(
    unsafe_code,
    reason = "kernel32 FFI declarations: called only from the guarded wrappers in this module"
)]
// SAFETY: plain declarations of kernel32 functions with their documented
// Win32 signatures; every call site passes live handles or NUL-terminated
// wide strings whose buffers outlive the call.
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const RawVoid,
        creation: u32,
        flags: u32,
        template: usize,
    ) -> usize;
    fn CloseHandle(handle: usize) -> i32;
    fn CreateEventW(
        attrs: *const RawVoid,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> usize;
    fn SetEvent(event: usize) -> i32;
    fn ResetEvent(event: usize) -> i32;
    fn WaitForSingleObject(handle: usize, timeout_ms: u32) -> u32;
    fn WaitForMultipleObjects(
        count: u32,
        handles: *const usize,
        wait_all: i32,
        timeout_ms: u32,
    ) -> u32;
    fn ReadFile(
        handle: usize,
        buffer: *mut RawVoid,
        len: u32,
        read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        handle: usize,
        buffer: *const RawVoid,
        len: u32,
        written: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetOverlappedResult(
        handle: usize,
        overlapped: *mut Overlapped,
        bytes: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(handle: usize, overlapped: *const Overlapped) -> i32;
    fn DeviceIoControl(
        handle: usize,
        code: u32,
        input: *const RawVoid,
        input_len: u32,
        output: *mut RawVoid,
        output_len: u32,
        returned: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn GetLastError() -> u32;
}

#[link(name = "advapi32")]
#[expect(
    unsafe_code,
    reason = "advapi32 registry FFI declarations: called only from the guarded wrappers in this module"
)]
// SAFETY: plain declarations of advapi32 registry functions with their
// documented Win32 signatures; the wrappers below pass NUL-terminated wide
// strings and buffers that outlive each call.
unsafe extern "system" {
    fn RegOpenKeyExW(
        key: isize,
        subkey: *const u16,
        options: u32,
        sam: u32,
        result: *mut isize,
    ) -> i32;
    fn RegCloseKey(key: isize) -> i32;
    fn RegEnumKeyExW(
        key: isize,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_len: *mut u32,
        filetime: *const RawVoid,
    ) -> i32;
    fn RegQueryValueExW(
        key: isize,
        name: *const u16,
        reserved: *mut u32,
        ty: *mut u32,
        data: *mut u8,
        data_len: *mut u32,
    ) -> i32;
}

// ---------------------------------------------------------------------------
// Registry reading (live host; injectable only through RegistryRow)
// ---------------------------------------------------------------------------

/// RAII guard: registry keys are closed exactly once.
struct RegKey(isize);

impl Drop for RegKey {
    #[expect(
        unsafe_code,
        reason = "advapi32 FFI: the key came from RegOpenKeyExW and is closed exactly once here"
    )]
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is a live key from RegOpenKeyExW.
            unsafe {
                RegCloseKey(self.0);
            }
            self.0 = 0;
        }
    }
}

#[expect(
    unsafe_code,
    reason = "advapi32 FFI: wide strings outlive their calls; buffers are sized by the caller lengths"
)]
fn reg_open(parent: isize, subkey: &str) -> Result<RegKey, Error> {
    let wide = wide_null(subkey);
    let mut opened: isize = 0;
    // SAFETY: `wide` is NUL-terminated and outlives the call; out-slot is valid.
    let status = unsafe { RegOpenKeyExW(parent, wide.as_ptr(), 0, KEY_READ, &mut opened) };
    if status != 0 {
        return Err(Error::WindowsApi {
            api: "RegOpenKeyExW",
            code: u32::try_from(status).unwrap_or(u32::MAX),
        });
    }
    Ok(RegKey(opened))
}

#[expect(
    unsafe_code,
    reason = "advapi32 FFI: names/buffers outlive their calls; length in/out parameters describe the buffers"
)]
fn reg_query_string(key: &RegKey, name: &str) -> Option<String> {
    let wide = wide_null(name);
    let mut buffer = vec![0u16; 512];
    let mut ty: u32 = 0;
    let mut byte_len = u32::try_from(buffer.len() * 2).unwrap_or(u32::MAX);
    // SAFETY: `wide`/`buffer` outlive the call; lengths describe them.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            wide.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            buffer.as_mut_ptr().cast::<u8>(),
            &mut byte_len,
        )
    };
    if status != 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return None;
    }
    let count = (byte_len / 2) as usize;
    let count = count.min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..count]);
    Some(text.trim_end_matches('\0').to_string())
}

/// Reads every row of the adapter class key from the live registry.
/// Unreadable subkeys are skipped; failure to open the class key itself
/// is a [`Error::WindowsApi`].
#[expect(
    unsafe_code,
    reason = "advapi32 FFI: enumeration buffers outlive their calls and are fully reinitialized each iteration"
)]
fn read_registry_rows() -> Result<Vec<RegistryRow>, Error> {
    let class_key = reg_open(HKEY_LOCAL_MACHINE, ADAPTER_CLASS_KEY)?;
    let mut rows = Vec::new();
    let mut index: u32 = 0;
    loop {
        let mut name_buffer = [0u16; 256];
        let mut name_len = u32::try_from(name_buffer.len()).unwrap_or(u32::MAX);
        // SAFETY: buffers outlive the call; lengths describe them.
        let status = unsafe {
            RegEnumKeyExW(
                class_key.0,
                index,
                name_buffer.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != 0 {
            return Err(Error::WindowsApi {
                api: "RegEnumKeyExW",
                code: u32::try_from(status).unwrap_or(u32::MAX),
            });
        }
        index = index.saturating_add(1);
        let count = (name_len as usize).min(name_buffer.len());
        let subkey_name = String::from_utf16_lossy(&name_buffer[..count]).to_string();
        let Ok(subkey) = reg_open(class_key.0, &subkey_name) else {
            // Some subkeys (e.g. ClassProperties) refuse user opens; skip.
            continue;
        };
        rows.push(RegistryRow {
            component_id: reg_query_string(&subkey, "ComponentID"),
            net_cfg_instance_id: reg_query_string(&subkey, "NetCfgInstanceId"),
        });
    }
    Ok(rows)
}

/// Every TAP-Windows adapter currently registered.
pub(crate) fn list_tap_adapters() -> Vec<TapAdapterInfo> {
    match read_registry_rows() {
        Ok(rows) => parse_tap_adapters(&rows),
        Err(_) => Vec::new(),
    }
}

/// Whether any TAP-Windows adapter is present on this machine.
pub fn available() -> Result<(), Error> {
    if list_tap_adapters().is_empty() {
        Err(Error::AdapterMissing)
    } else {
        Ok(())
    }
}

/// Whether `guid` (any spelling) names a TAP-Windows adapter.
pub fn is_tap_adapter_guid(guid: &str) -> bool {
    let wanted = crate::normalize_adapter_key(guid);
    if wanted.is_empty() {
        return false;
    }
    list_tap_adapters()
        .iter()
        .any(|adapter| adapter.key == wanted)
}

// ---------------------------------------------------------------------------
// Kernel32 wrappers
// ---------------------------------------------------------------------------

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: null attributes/name are documented; the handle is closed exactly once by its owner"
)]
fn create_event() -> Result<usize, Error> {
    // SAFETY: nullptr attributes and name; the returned handle is owned by the caller.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event == 0 {
        // SAFETY: no handle was returned to leak; only the error code is read.
        let code = unsafe { GetLastError() };
        return Err(Error::WindowsApi {
            api: "CreateEventW",
            code,
        });
    }
    Ok(event)
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: handles passed here are live and owned by the caller, closed exactly once"
)]
fn close_handle(handle: usize) {
    if handle != 0 && handle != INVALID_HANDLE_VALUE {
        // SAFETY: caller guarantees a live, exclusively owned handle.
        unsafe {
            CloseHandle(handle);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: event handles passed here are live manual-reset events owned by this module"
)]
fn set_event(event: usize) {
    if event != 0 {
        // SAFETY: live event owned by this module.
        unsafe {
            SetEvent(event);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: event handles passed here are live manual-reset events owned by this module"
)]
fn reset_event(event: usize) {
    if event != 0 {
        // SAFETY: live event owned by this module.
        unsafe {
            ResetEvent(event);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: the handle array outlives the call and both handles stay open for its duration (see wait_readable)"
)]
fn wait_for_multiple(handles: &[usize], timeout_ms: u32) -> u32 {
    // SAFETY: `handles` is live for the call; callers keep the events open
    // (they are only closed in Drop, which needs `&mut self`).
    unsafe {
        WaitForMultipleObjects(
            u32::try_from(handles.len()).unwrap_or(u32::MAX),
            handles.as_ptr(),
            0,
            timeout_ms,
        )
    }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: handles passed here are live events owned by this module"
)]
fn wait_for_single(handle: usize, timeout_ms: u32) -> u32 {
    // SAFETY: live event owned by this module.
    unsafe { WaitForSingleObject(handle, timeout_ms) }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: reading the calling thread's last-error slot is side-effect free"
)]
fn get_last_error() -> u32 {
    // SAFETY: GetLastError only reads thread-local state.
    unsafe { GetLastError() }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: the overlapped pointer is the exact stack struct the pending operation was started with, alive in the calling thread"
)]
fn cancel_io(handle: usize, overlapped: *const Overlapped) {
    // SAFETY: pointer identifies the pending operation in the calling thread.
    unsafe {
        CancelIoEx(handle, overlapped);
    }
}

/// Completion state of one overlapped start.
enum Started {
    Completed(u32),
    Pending,
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: `buffer` is writable for `len` bytes and `overlapped` is stack-resident in the calling thread for the whole operation"
)]
fn start_read(
    handle: usize,
    buffer: &mut [u8],
    overlapped: &mut Overlapped,
) -> Result<Started, u32> {
    let mut bytes: u32 = 0;
    let len = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
    // SAFETY: buffer/overlapped outlive the synchronous part of the call;
    // the overlapped stays put in this thread until completion is reaped.
    let ok = unsafe {
        ReadFile(
            handle,
            buffer.as_mut_ptr().cast::<RawVoid>(),
            len,
            &mut bytes,
            overlapped,
        )
    };
    if ok != 0 {
        return Ok(Started::Completed(bytes));
    }
    let code = get_last_error();
    if code == ERROR_IO_PENDING {
        Ok(Started::Pending)
    } else {
        Err(code)
    }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: `buffer` is readable for `len` bytes and `overlapped` is stack-resident in the calling thread for the whole operation"
)]
fn start_write(handle: usize, buffer: &[u8], overlapped: &mut Overlapped) -> Result<Started, u32> {
    let mut written: u32 = 0;
    let len = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
    // SAFETY: frame bytes outlive the synchronous part of the call; the
    // caller keeps `buffer` (and this overlapped) alive until completion.
    let ok = unsafe {
        WriteFile(
            handle,
            buffer.as_ptr().cast::<RawVoid>(),
            len,
            &mut written,
            overlapped,
        )
    };
    if ok != 0 {
        return Ok(Started::Completed(written));
    }
    let code = get_last_error();
    if code == ERROR_IO_PENDING {
        Ok(Started::Pending)
    } else {
        Err(code)
    }
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: `overlapped` is the same stack struct the operation was started with, still alive in the calling thread"
)]
fn overlapped_result(handle: usize, overlapped: &mut Overlapped, wait: bool) -> Result<u32, u32> {
    let mut bytes: u32 = 0;
    // SAFETY: overlapped is alive and identifies the pending operation;
    // `bytes` is a valid out-slot for the call duration.
    let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut bytes, i32::from(wait)) };
    if ok != 0 {
        Ok(bytes)
    } else {
        Err(get_last_error())
    }
}

/// Buffered `DeviceIoControl` with an overlapped wait (the TAP handle is
/// opened overlapped, so completions are reaped explicitly).
#[expect(
    unsafe_code,
    reason = "kernel32 FFI: input/output buffers outlive the call; the local overlapped/event are stack-resident in the calling thread until completion is reaped"
)]
fn buffered_ioctl(
    handle: usize,
    code: u32,
    input: Option<&[u8]>,
    output: Option<&mut [u8]>,
) -> Result<usize, Error> {
    let event = create_event()?;
    let mut overlapped = Overlapped::zeroed(event);
    let mut returned: u32 = 0;
    let (in_ptr, in_len) = match input {
        Some(bytes) => (
            bytes.as_ptr().cast::<RawVoid>(),
            u32::try_from(bytes.len()).unwrap_or(u32::MAX),
        ),
        None => (std::ptr::null(), 0),
    };
    let (out_ptr, out_len) = match output {
        Some(bytes) => (
            bytes.as_mut_ptr().cast::<RawVoid>(),
            u32::try_from(bytes.len()).unwrap_or(u32::MAX),
        ),
        None => (std::ptr::null_mut(), 0),
    };
    // SAFETY: buffers outlive the call (pending completions are reaped
    // below before returning); event/overlapped are stack-resident here.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            code,
            in_ptr,
            in_len,
            out_ptr,
            out_len,
            &mut returned,
            &mut overlapped,
        )
    };
    let result = if ok != 0 {
        Ok(returned as usize)
    } else {
        let first = get_last_error();
        if first == ERROR_IO_PENDING {
            match overlapped_result(handle, &mut overlapped, true) {
                Ok(bytes) => Ok(bytes as usize),
                Err(code) => Err(Error::WindowsApi {
                    api: "DeviceIoControl",
                    code,
                }),
            }
        } else {
            Err(Error::WindowsApi {
                api: "DeviceIoControl",
                code: first,
            })
        }
    };
    close_handle(event);
    result
}

#[expect(
    unsafe_code,
    reason = "kernel32 FFI: the device path is NUL-terminated for the call; the returned handle is owned by the caller"
)]
fn create_device_handle(device_path: &str) -> Result<usize, Error> {
    let wide = wide_null(device_path);
    // SAFETY: `wide` outlives the call; on failure the sentinel is reported, never dereferenced.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_SYSTEM | FILE_FLAG_OVERLAPPED,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle == 0 {
        return Err(Error::WindowsApi {
            api: "CreateFileW",
            code: get_last_error(),
        });
    }
    Ok(handle)
}

fn set_media_status(handle: usize, connected: bool) -> Result<(), Error> {
    let payload = media_status_payload(connected);
    let mut output = [0u8; 4];
    buffered_ioctl(
        handle,
        IOCTL_SET_MEDIA_STATUS,
        Some(&payload),
        Some(&mut output),
    )?;
    Ok(())
}

/// One opened TAP device.
struct Device {
    handle: usize,
    /// The adapter MAC from `GET_MAC`; kept for the live probe only.
    #[cfg(test)]
    host_mac: [u8; 6],
    mtu: u32,
}

/// Opens the device file, queries MAC/MTU and raises the media status.
/// On any failure after the handle exists, the handle is closed (and the
/// media status is lowered again best-effort when it was raised).
fn open_device(device_path: &str) -> Result<Device, Error> {
    let handle = create_device_handle(device_path)?;
    let mut mac = [0u8; 6];
    let mac_result =
        buffered_ioctl(handle, IOCTL_GET_MAC, None, Some(&mut mac)).and_then(|returned| {
            if returned == 6 {
                Ok(())
            } else {
                Err(Error::WindowsApi {
                    api: "DeviceIoControl",
                    code: 13, // ERROR_INVALID_DATA
                })
            }
        });
    if let Err(err) = mac_result {
        close_handle(handle);
        return Err(err);
    }
    let mut mtu_bytes = [0u8; 4];
    let mtu = match buffered_ioctl(handle, IOCTL_GET_MTU, None, Some(&mut mtu_bytes)) {
        Ok(returned) if returned >= 4 => {
            let value = u32::from_le_bytes(mtu_bytes);
            if value == 0 { DEFAULT_MTU } else { value }
        }
        _ => DEFAULT_MTU,
    };
    if let Err(err) = set_media_status(handle, true) {
        close_handle(handle);
        return Err(err);
    }
    Ok(Device {
        handle,
        #[cfg(test)]
        host_mac: mac,
        mtu,
    })
}

/// Closes one device: media status down (best-effort), then the handle.
fn close_device(device: &Device) {
    let _ = set_media_status(device.handle, false);
    close_handle(device.handle);
}

// ---------------------------------------------------------------------------
// Capture implementation
// ---------------------------------------------------------------------------

struct QueueState {
    frames: VecDeque<Vec<u8>>,
    /// Reader failure Win32 code, once the read thread died.
    failed: Option<u32>,
}

struct TapInner {
    device: Mutex<Option<Device>>,
    queue: Mutex<QueueState>,
    write_lock: Mutex<()>,
    /// Serializes the whole reopen/close lifecycle: the hub's receive thread
    /// reopens after a disconnect while another thread may be closing.
    lifecycle: Mutex<()>,
    reader: Mutex<Option<JoinHandle<()>>>,
    reader_stop: AtomicBool,
    closed: AtomicBool,
    data_event: usize,
    close_event: usize,
    write_event: usize,
    device_path: String,
}

impl TapInner {
    fn lock_queue(&self) -> MutexGuard<'_, QueueState> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_device(&self) -> MutexGuard<'_, Option<Device>> {
        self.device
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_write(&self) -> MutexGuard<'_, ()> {
        self.write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_lifecycle(&self) -> MutexGuard<'_, ()> {
        self.lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Publishes one frame (post-filter, bounded queue) and wakes waiters.
    /// The event is set while holding the queue lock; `read_packet`
    /// resets it under the same lock, so the pair cannot race.
    fn publish(&self, frame: Vec<u8>) {
        if !passes_capture_filter(&frame) {
            return;
        }
        let mut queue = self.lock_queue();
        if queue.frames.len() < MAX_QUEUED_FRAMES {
            queue.frames.push_back(frame);
        }
        set_event(self.data_event);
    }

    /// Records a fatal reader error and wakes waiters so the hub's
    /// `wait_readable` returns `Ok` and the following `read_packet`
    /// reports the failure (which is what triggers the hub's `reopen`).
    fn mark_failed(&self, code: u32) {
        let mut queue = self.lock_queue();
        if queue.failed.is_none() {
            queue.failed = Some(code);
        }
        set_event(self.data_event);
    }

    fn join_reader(&self) {
        let handle = self
            .reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    /// Stops the reader thread, then (under the write lock, so no writer
    /// is in flight) lowers the media status and closes the handle.
    fn stop_reader_and_close_device(&self) {
        self.reader_stop.store(true, Ordering::SeqCst);
        self.join_reader();
        let _write_guard = self.lock_write();
        let device = self.lock_device().take();
        if let Some(device) = device {
            close_device(&device);
        }
    }

    /// Starts one reader thread for the installed device, if any.
    fn spawn_reader(self: &Arc<Self>) {
        let (handle, buffer_size) = {
            let device = self.lock_device();
            match device.as_ref() {
                Some(device) => (device.handle, read_buffer_size(device.mtu)),
                None => return,
            }
        };
        let inner = Arc::clone(self);
        let join = std::thread::spawn(move || reader_loop(inner, handle, buffer_size));
        let mut slot = self
            .reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(join);
    }

    /// Closes the capture under the lifecycle lock: a concurrent
    /// [`Self::reopen`] either finished before this (and is reaped here) or
    /// sees `closed` and refuses, so no reader can be spawned after this
    /// returns.
    fn close(&self) {
        let _lifecycle = self.lock_lifecycle();
        self.closed.store(true, Ordering::SeqCst);
        set_event(self.close_event);
        self.stop_reader_and_close_device();
    }

    /// Reopens the device unless the capture is closed, re-checked under
    /// the lifecycle lock: close and reopen never interleave, so a reopen
    /// that wins the lock installs its reader before close runs, and close
    /// then joins that reader instead of leaking it.
    ///
    /// `open` is the device opener (injected by the tests, which cannot open
    /// a real TAP device).
    fn reopen(
        self: &Arc<Self>,
        open: impl FnOnce(&str) -> Result<Device, Error>,
    ) -> Result<(), Error> {
        let _lifecycle = self.lock_lifecycle();
        if self.closed.load(Ordering::SeqCst) {
            return Err(Error::CaptureClosed);
        }
        self.stop_reader_and_close_device();
        {
            let mut queue = self.lock_queue();
            queue.frames.clear();
            queue.failed = None;
            reset_event(self.data_event);
        }
        self.reader_stop.store(false, Ordering::SeqCst);
        match open(&self.device_path) {
            Ok(device) => {
                // `signal_close` does not take the lifecycle lock: it may
                // have flipped `closed` while the device was opening.
                if self.closed.load(Ordering::SeqCst) {
                    close_device(&device);
                    return Err(Error::CaptureClosed);
                }
                *self.lock_device() = Some(device);
                self.spawn_reader();
                Ok(())
            }
            Err(err) => {
                let code = match &err {
                    Error::WindowsApi { code, .. } => *code,
                    _ => ERROR_GEN_FAILURE,
                };
                self.mark_failed(code);
                Err(err)
            }
        }
    }
}

impl Drop for TapInner {
    fn drop(&mut self) {
        // The reader thread holds an `Arc<TapInner>` clone, so this runs
        // only after the reader has exited; and `TapCapture::drop` has
        // already joined it via the close path. Safe to close the events
        // exactly once here (cf. the `pcap_windows` close_event argument).
        close_handle(self.data_event);
        close_handle(self.close_event);
        close_handle(self.write_event);
    }
}

/// Windows capture device backed by one TAP-Windows adapter.
pub struct TapCapture {
    inner: Arc<TapInner>,
}

fn reader_loop(inner: Arc<TapInner>, handle: usize, buffer_size: usize) {
    let read_event = match create_event() {
        Ok(event) => event,
        Err(_) => {
            inner.mark_failed(ERROR_GEN_FAILURE);
            return;
        }
    };
    let mut overlapped = Overlapped::zeroed(read_event);
    let mut buffer = vec![0u8; buffer_size];
    'outer: loop {
        if inner.reader_stop.load(Ordering::SeqCst) {
            break;
        }
        reset_event(read_event);
        overlapped.reset();
        match start_read(handle, &mut buffer, &mut overlapped) {
            Ok(Started::Completed(bytes)) => {
                if bytes == 0 {
                    // The TAP driver should not return 0; avoid a spin.
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                let count = (bytes as usize).min(buffer.len());
                inner.publish(buffer[..count].to_vec());
            }
            Ok(Started::Pending) => {
                // Poll in slices so shutdown can cancel promptly.
                let mut signalled = false;
                let mut failed_code: Option<u32> = None;
                loop {
                    if inner.reader_stop.load(Ordering::SeqCst) {
                        cancel_io(handle, &overlapped);
                        // Reap the cancelled completion before the
                        // stack-resident overlapped expires.
                        let _ = overlapped_result(handle, &mut overlapped, true);
                        break 'outer;
                    }
                    match pending_wait(wait_outcome(wait_for_single(read_event, OVERLAP_POLL_MS))) {
                        PendingWait::Reap => {
                            signalled = true;
                            break;
                        }
                        PendingWait::Poll => continue,
                        PendingWait::CancelAndReap => {
                            // The wait failed but the read is still pending:
                            // cancel and reap it before this stack-resident
                            // overlapped and its buffer go out of scope.
                            let code = get_last_error();
                            cancel_io(handle, &overlapped);
                            let _ = overlapped_result(handle, &mut overlapped, true);
                            failed_code = Some(code);
                            break;
                        }
                    }
                }
                if let Some(code) = failed_code {
                    if !inner.reader_stop.load(Ordering::SeqCst) {
                        inner.mark_failed(code);
                    }
                    break;
                }
                if !signalled {
                    break;
                }
                match overlapped_result(handle, &mut overlapped, false) {
                    Ok(bytes) => {
                        if bytes == 0 {
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        let count = (bytes as usize).min(buffer.len());
                        inner.publish(buffer[..count].to_vec());
                    }
                    Err(code) => {
                        if inner.reader_stop.load(Ordering::SeqCst)
                            || code == ERROR_OPERATION_ABORTED
                        {
                            if inner.reader_stop.load(Ordering::SeqCst) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        inner.mark_failed(code);
                        break;
                    }
                }
            }
            Err(code) => {
                if inner.reader_stop.load(Ordering::SeqCst) {
                    break;
                }
                if code == ERROR_OPERATION_ABORTED {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                inner.mark_failed(code);
                break;
            }
        }
    }
    close_handle(read_event);
}

impl TapCapture {
    fn close_impl(&self) {
        self.inner.close();
    }

    /// The adapter MAC reported by `TAP_WIN_IOCTL_GET_MAC` (while open).
    #[cfg(test)]
    pub(crate) fn host_mac(&self) -> Option<[u8; 6]> {
        self.inner.lock_device().as_ref().map(|d| d.host_mac)
    }

    /// The MTU reported by `TAP_WIN_IOCTL_GET_MTU` (while open).
    #[cfg(test)]
    pub(crate) fn mtu(&self) -> Option<u32> {
        self.inner.lock_device().as_ref().map(|d| d.mtu)
    }

    // SAFETY (via the start_write/cancel_io/overlapped_result wrappers):
    // the frame outlives the call, the overlapped is stack-resident until
    // reaped, and writes are serialized by write_lock.
    fn write_impl(&self, frame: &[u8]) -> Result<(), Error> {
        if !(14..=65_536).contains(&frame.len()) {
            return Err(Error::FrameLength(frame.len()));
        }
        // Serialized: the tap-win32 driver handles one outstanding write;
        // every write is awaited to completion before returning.
        let _write_guard = self.inner.lock_write();
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(Error::CaptureClosed);
        }
        let handle = {
            let device = self.inner.lock_device();
            device.as_ref().map(|d| d.handle)
        };
        let Some(handle) = handle else {
            return Err(Error::CaptureClosed);
        };
        let mut overlapped = Overlapped::zeroed(self.inner.write_event);
        reset_event(self.inner.write_event);
        let send_error = |code: u32| Error::WindowsApi {
            api: "WriteFile",
            code,
        };
        match start_write(handle, frame, &mut overlapped) {
            Ok(Started::Completed(written)) => {
                if written as usize == frame.len() {
                    Ok(())
                } else {
                    Err(Error::PcapSend)
                }
            }
            Ok(Started::Pending) => {
                let deadline = Instant::now() + WRITE_TIMEOUT;
                loop {
                    if self.inner.closed.load(Ordering::SeqCst) {
                        cancel_io(handle, &overlapped);
                        let _ = overlapped_result(handle, &mut overlapped, true);
                        return Err(Error::CaptureClosed);
                    }
                    if Instant::now() >= deadline {
                        cancel_io(handle, &overlapped);
                        let _ = overlapped_result(handle, &mut overlapped, true);
                        return Err(send_error(ERROR_TIMEOUT));
                    }
                    match pending_wait(wait_outcome(wait_for_single(
                        self.inner.write_event,
                        OVERLAP_POLL_MS,
                    ))) {
                        PendingWait::Reap => break,
                        PendingWait::Poll => continue,
                        PendingWait::CancelAndReap => {
                            // The wait failed but the write is still pending:
                            // cancel and reap it before returning, or the
                            // kernel keeps pointing at the stack overlapped.
                            let code = get_last_error();
                            cancel_io(handle, &overlapped);
                            let _ = overlapped_result(handle, &mut overlapped, true);
                            return Err(send_error(code));
                        }
                    }
                }
                match overlapped_result(handle, &mut overlapped, false) {
                    Ok(written) if written as usize == frame.len() => Ok(()),
                    Ok(_) => Err(Error::PcapSend),
                    Err(code) => Err(send_error(code)),
                }
            }
            Err(code) => Err(send_error(code)),
        }
    }
}

impl CaptureDevice for TapCapture {
    fn wait_readable(&self) -> Result<(), Error> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(Error::CaptureClosed);
        }
        let handles = [self.inner.data_event, self.inner.close_event];
        // Both events stay open for the whole wait: they are closed only
        // in `TapInner::drop`, which cannot run while `&self` exists.
        // The 1s timeout mirrors the pcap backend's liveness fallback.
        let status = wait_for_multiple(&handles, 1000);
        if status == WAIT_OBJECT_0 + 1 {
            return Err(Error::CaptureClosed);
        }
        if status == WAIT_OBJECT_0 || status == WAIT_TIMEOUT {
            return Ok(());
        }
        debug_assert!(status == WAIT_FAILED || status >= WAIT_OBJECT_0 + 2);
        Err(Error::CaptureClosed)
    }

    fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
        let mut queue = self.inner.lock_queue();
        if let Some(frame) = queue.frames.pop_front() {
            if queue.frames.is_empty() && queue.failed.is_none() {
                reset_event(self.inner.data_event);
            }
            return Ok(Some(frame));
        }
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(Error::CaptureClosed);
        }
        if let Some(code) = queue.failed {
            return Err(Error::WindowsApi {
                api: "ReadFile",
                code,
            });
        }
        Ok(None)
    }

    fn write_packet(&self, frame: &[u8]) -> Result<(), Error> {
        // Single-handle reality: see the module docs. Without a Windows
        // bridge to a physical NIC this reaches only the host stack.
        self.write_impl(frame)
    }

    fn write_host_packet(&self, frame: &[u8]) -> Result<(), Error> {
        // Same single TAP handle as `write_packet` (module docs).
        self.write_impl(frame)
    }

    fn reopen(&self) -> Result<(), Error> {
        self.inner.reopen(open_device)
    }

    fn signal_close(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.reader_stop.store(true, Ordering::SeqCst);
        set_event(self.inner.close_event);
    }

    fn close(&self) {
        self.close_impl();
    }
}

impl Drop for TapCapture {
    fn drop(&mut self) {
        self.close_impl();
    }
}

/// Opens a TAP capture for the adapter named by `guid` (any spelling).
///
/// `promiscuous` is accepted for signature parity with the Npcap backend
/// and ignored: a TAP device only ever sees its own frames.
pub fn open_capture(guid: &str, _promiscuous: bool) -> Result<Arc<dyn CaptureDevice>, Error> {
    Ok(open_tap(guid)?)
}

/// Opens a TAP capture and returns the concrete handle (crate tests and
/// the live probe need the MAC/MTU accessors).
pub(crate) fn open_tap(guid: &str) -> Result<Arc<TapCapture>, Error> {
    if parse_guid(guid).is_none() {
        return Err(Error::AdapterGuidInvalid);
    }
    let rows = read_registry_rows()?;
    let Some(info) = find_tap_adapter(&rows, guid) else {
        return Err(Error::AdapterMissing);
    };
    let device = open_device(&info.device_path)?;
    // Events are created after the device (media already raised); every
    // failure path closes the partially built state exactly once.
    let events = (|| -> Result<(usize, usize, usize), Error> {
        let data_event = create_event()?;
        let close_event = match create_event() {
            Ok(event) => event,
            Err(err) => {
                close_handle(data_event);
                return Err(err);
            }
        };
        let write_event = match create_event() {
            Ok(event) => event,
            Err(err) => {
                close_handle(data_event);
                close_handle(close_event);
                return Err(err);
            }
        };
        Ok((data_event, close_event, write_event))
    })();
    let (data_event, close_event, write_event) = match events {
        Ok(events) => events,
        Err(err) => {
            close_device(&device);
            return Err(err);
        }
    };
    let capture = Arc::new(TapCapture {
        inner: Arc::new(TapInner {
            device: Mutex::new(Some(device)),
            queue: Mutex::new(QueueState {
                frames: VecDeque::new(),
                failed: None,
            }),
            write_lock: Mutex::new(()),
            lifecycle: Mutex::new(()),
            reader: Mutex::new(None),
            reader_stop: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            data_event,
            close_event,
            write_event,
            device_path: info.device_path,
        }),
    });
    capture.inner.spawn_reader();
    Ok(capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tap_pure::WaitOutcome;

    const KNOWN_GUID: &str = "{4B03FA05-AD77-464B-8598-B5468E57A379}";

    /// The adapter GUID for the live probes, or `None` (with a skip line)
    /// when the developer has not provided one: ignored tests must never
    /// fail the nightly `--run-ignored all` run on a machine without TAP
    /// hardware (the self-skip contract in `.config/nextest.toml` and
    /// `CONTRIBUTING.md`). With the variable set the probes assert for real.
    fn tap_test_guid() -> Option<String> {
        let value = std::env::var("REIMS_TAP_TEST_GUID").ok();
        match tap_probe_guid(value.as_deref()) {
            Some(guid) => Some(guid.to_string()),
            None => {
                eprintln!("skipping TAP live probe: REIMS_TAP_TEST_GUID is not set");
                None
            }
        }
    }

    /// The probe GUID decision: absent or blank means "skip", anything else
    /// is used trimmed. Pure so the self-skip contract has a named guard.
    fn tap_probe_guid(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|guid| !guid.is_empty())
    }

    #[test]
    fn tap_probe_guid_skips_absent_and_blank_values() {
        assert_eq!(tap_probe_guid(None), None);
        assert_eq!(tap_probe_guid(Some("")), None);
        assert_eq!(tap_probe_guid(Some("   ")), None);
        assert_eq!(tap_probe_guid(Some(KNOWN_GUID)), Some(KNOWN_GUID));
        assert_eq!(tap_probe_guid(Some(" {GUID} ")), Some("{GUID}"));
    }

    #[test]
    fn overlapped_layout_matches_the_win32_struct() {
        // OVERLAPPED: two ULONG_PTR, the offset pair (two DWORDs), one HANDLE.
        assert_eq!(
            std::mem::size_of::<Overlapped>(),
            3 * std::mem::size_of::<usize>() + 8
        );
        assert_eq!(
            std::mem::align_of::<Overlapped>(),
            std::mem::align_of::<usize>()
        );
    }

    #[test]
    fn overlapped_reset_clears_status_fields_but_keeps_the_event() {
        let mut overlapped = Overlapped::zeroed(42);
        overlapped.internal = 7;
        overlapped.internal_high = 8;
        overlapped.offset = 9;
        overlapped.offset_low = 10;
        overlapped.reset();
        assert_eq!(overlapped.internal, 0);
        assert_eq!(overlapped.internal_high, 0);
        assert_eq!(overlapped.offset, 0);
        assert_eq!(overlapped.offset_low, 0);
        assert_eq!(overlapped.event, 42, "reset keeps the event handle");
    }

    /// A capture with events but no device, for lifecycle tests that never
    /// touch real hardware.
    fn test_capture() -> Arc<TapCapture> {
        let data_event = create_event().unwrap_or_else(|e| panic!("{e}"));
        let close_event = create_event().unwrap_or_else(|e| panic!("{e}"));
        let write_event = create_event().unwrap_or_else(|e| panic!("{e}"));
        Arc::new(TapCapture {
            inner: Arc::new(TapInner {
                device: Mutex::new(None),
                queue: Mutex::new(QueueState {
                    frames: VecDeque::new(),
                    failed: None,
                }),
                write_lock: Mutex::new(()),
                lifecycle: Mutex::new(()),
                reader: Mutex::new(None),
                reader_stop: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                data_event,
                close_event,
                write_event,
                device_path: String::from("unused-device-path"),
            }),
        })
    }

    /// A reopen in flight and a close must not interleave: close waits for
    /// the lifecycle lock, then reaps the device and reader the reopen
    /// installed. Without the shared lock close returns first and the
    /// reopen leaks a reader thread (and a device handle) afterwards.
    #[test]
    fn close_waits_for_an_in_flight_reopen_and_reaps_its_reader() {
        let capture = test_capture();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let reopener = {
            let inner = Arc::clone(&capture.inner);
            std::thread::spawn(move || {
                inner.reopen(|_path| {
                    entered_tx.send(()).expect("signal reopen entry");
                    let _ = release_rx.recv();
                    Ok(Device {
                        handle: 0,
                        host_mac: [0u8; 6],
                        mtu: 1500,
                    })
                })
            })
        };
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reopen reaches the device opener");
        let closer = {
            let inner = Arc::clone(&capture.inner);
            std::thread::spawn(move || inner.close())
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !closer.is_finished(),
            "close must wait for the in-flight reopen"
        );
        release_tx.send(()).expect("release the reopen");
        reopener
            .join()
            .expect("reopen thread")
            .expect("reopen installs the device");
        closer.join().expect("close thread");
        assert!(
            capture.inner.lock_device().is_none(),
            "close reaps the device the reopen installed"
        );
        assert!(
            capture
                .inner
                .reader
                .lock()
                .map(|slot| slot.is_none())
                .unwrap_or(false),
            "close joins the reader the reopen spawned"
        );
    }

    #[test]
    fn real_event_wait_maps_timeout_signalled_and_reset() {
        let event = create_event().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            wait_outcome(wait_for_single(event, 0)),
            WaitOutcome::TimedOut
        );
        set_event(event);
        assert_eq!(
            wait_outcome(wait_for_single(event, 0)),
            WaitOutcome::Signaled
        );
        reset_event(event);
        assert_eq!(
            wait_outcome(wait_for_single(event, 0)),
            WaitOutcome::TimedOut
        );
        close_handle(event);
    }

    // The registry/ioctl/filter tables moved with the helpers to
    // `tap_pure::tests`, where they run on every host. The probes below
    // need real Windows handles, so they stay here.

    /// Live probe against a real TAP-Windows adapter (bounded and
    /// side-effect restoring): opens the backend for the adapter named
    /// by `REIMS_TAP_TEST_GUID`, checks the reported MAC, raises the
    /// media status (inside the open), writes one ARP-request Ethernet
    /// frame through both write paths, then closes — which must drop
    /// the media status again. The adapter is never enabled, given an
    /// IP, or bridged; no elevation is used.
    ///
    /// Run explicitly, e.g.:
    /// `$env:REIMS_TAP_TEST_GUID='{4B03FA05-AD77-464B-8598-B5468E57A379}'; `
    /// `cargo test -p reims-packetbridge --locked live_tap_backend_probe -- --ignored --exact --nocapture`
    #[test]
    #[ignore = "requires a real TAP-Windows adapter named by REIMS_TAP_TEST_GUID"]
    fn live_tap_backend_probe() {
        let Some(guid) = tap_test_guid() else {
            return;
        };
        let known = crate::normalize_adapter_key(&guid) == crate::normalize_adapter_key(KNOWN_GUID);

        let oper_status = |label: &str| -> u32 {
            let want = crate::normalize_adapter_key(&guid);
            let rows = crate::adapters_windows::read_all_rows()
                .unwrap_or_else(|e| panic!("GetIfTable2 ({label}): {e:?}"));
            let row = rows
                .iter()
                .find(|r| crate::normalize_adapter_key(&r.interface_guid.format()) == want)
                .unwrap_or_else(|| panic!("adapter {guid} not in GetIfTable2 ({label})"));
            eprintln!("probe {label}: oper_status={} (1=Up)", row.oper_status);
            row.oper_status
        };

        let before = oper_status("before open");
        let capture = open_tap(&guid).unwrap_or_else(|e| panic!("open_tap({guid}) failed: {e:?}"));
        eprintln!("probe: backend opened (GET_MAC + SET_MEDIA_STATUS true ok)");

        let mac = capture
            .host_mac()
            .unwrap_or_else(|| panic!("host_mac missing"));
        eprintln!("probe: host_mac={mac:02x?} mtu={:?}", capture.mtu());
        if known {
            assert_eq!(
                mac,
                [0x00, 0xFF, 0x4B, 0x03, 0xFA, 0x05],
                "host_mac must be 00-FF-4B-03-FA-05"
            );
        } else {
            assert_ne!(mac, [0u8; 6], "host_mac must not be zero");
        }
        let _during = oper_status("while open (media status raised)");

        // One well-formed ARP request Ethernet frame through both paths.
        let frame = crate::frame::tests::build_arp_frame(
            [0xffu8; 6],
            mac,
            mac,
            [192, 0, 2, 1],
            [0u8; 6],
            [192, 0, 2, 254],
            1,
        );
        capture
            .write_packet(&frame)
            .unwrap_or_else(|e| panic!("write_packet ARP failed: {e:?}"));
        eprintln!("probe: write_packet (ARP request) completed");
        capture
            .write_host_packet(&frame)
            .unwrap_or_else(|e| panic!("write_host_packet ARP failed: {e:?}"));
        eprintln!("probe: write_host_packet (ARP request) completed");

        // One bounded wait/read cycle; the frame goes to the host stack
        // on this unbridged TAP, so nothing is asserted about readback.
        let _ = capture.wait_readable();
        match capture.read_packet() {
            Ok(Some(bytes)) => eprintln!("probe: read {} byte frame back", bytes.len()),
            Ok(None) => eprintln!("probe: read drained (no frame returned)"),
            Err(err) => eprintln!("probe: read reported {err:?} (non-fatal for the probe)"),
        }

        capture.close();
        eprintln!("probe: closed (media status lowered best-effort)");

        let after = oper_status("after close");
        assert_ne!(after, 1, "adapter must not be Up after close");
        assert_eq!(
            after == 1,
            before == 1,
            "oper_status must be restored after close (before={before}, after={after})"
        );
    }

    /// Live check: a real TAP-Windows adapter must be listed as a
    /// selectable uplink (it is a virtual miniport without the
    /// hardware flags the physical-adapter filters require) and
    /// must resolve with itself as the capture GUID, so bridge mode
    /// can capture on it without Npcap. Read-only; opens nothing.
    #[test]
    #[ignore = "requires a real TAP-Windows adapter named by REIMS_TAP_TEST_GUID"]
    fn live_tap_adapter_lists_and_resolves() {
        let Some(guid) = tap_test_guid() else {
            return;
        };
        let want = crate::normalize_adapter_key(&guid);
        let adapters =
            crate::list_adapters().unwrap_or_else(|e| panic!("list_adapters failed: {e:?}"));
        assert!(
            adapters
                .iter()
                .any(|adapter| crate::normalize_adapter_key(&adapter.guid) == want),
            "TAP adapter {guid} must appear in the uplink list: {:?}",
            adapters.iter().map(|a| &a.guid).collect::<Vec<_>>()
        );
        let resolved = crate::resolve_by_key(&guid)
            .unwrap_or_else(|e| panic!("resolve_by_key({guid}) failed: {e:?}"));
        assert_eq!(
            crate::normalize_adapter_key(&resolved.capture_guid),
            want,
            "a TAP uplink resolves to the TAP device itself, not a carrier"
        );
        assert!(!resolved.wireless, "TAP-Windows is a wired virtual adapter");
    }
}
