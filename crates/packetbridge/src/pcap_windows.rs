//! Npcap (`wpcap.dll`) capture backend for Windows.
//!
//! Port of Go `pcap_windows.go`: the DLL is loaded dynamically from
//! `%SystemRoot%\System32\Npcap` (never from the process path), every entry
//! point is resolved once and cached, and two handles are opened per
//! adapter — a promiscuous capture handle with `SendToRxClear` for physical
//! transmission, and a `SendToRx` injection handle whose filter matches
//! nothing so host-bound frames are never re-captured. Receiving is
//! event-driven via `pcap_getevent` + `WaitForMultipleObjects`.
//!
//! Direct `extern` declarations are used instead of the `windows-sys`
//! bindings: the workspace architecture gate confines `windows-sys` to the
//! platform layer; all `unsafe` here is confined to this module.

#![cfg(windows)]

use std::ffi::c_char;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::Error;
use crate::capture::CaptureDevice;
use crate::host::MAX_HOST_CAPTURE_SIZE;

const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0200;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

/// Npcap packet-send modes.
const SEND_TO_RX: i32 = 1 << 8;
const SEND_TO_RX_CLEAR: i32 = 1 << 9;

/// `pcap_pkthdr` as written by `pcap_next_ex`.
#[repr(C)]
struct PktHdr {
    ts_sec: i32,
    ts_usec: i32,
    caplen: u32,
    len: u32,
}

/// `struct bpf_program`.
#[repr(C)]
struct BpfProgram {
    len: u32,
    _padding: u32,
    insns: *mut RawVoid,
}

type PcapHandle = *mut RawVoid;
type RawVoid = std::ffi::c_void;

// SAFETY: these are the documented wpcap entry-point signatures. Values of
// these types are only produced by transmuting a non-null `GetProcAddress`
// result (see the `resolve!` macro) and are called with live handles and
// buffers, never across a thread without the ownership rules above.
type FnCreate = unsafe extern "system" fn(*const c_char, *mut c_char) -> PcapHandle;
type FnSetSnaplen = unsafe extern "system" fn(PcapHandle, i32) -> i32;
type FnSetPromisc = unsafe extern "system" fn(PcapHandle, i32) -> i32;
type FnSetImmediate = unsafe extern "system" fn(PcapHandle, i32) -> i32;
type FnActivate = unsafe extern "system" fn(PcapHandle) -> i32;
type FnDatalink = unsafe extern "system" fn(PcapHandle) -> i32;
type FnCompile =
    unsafe extern "system" fn(PcapHandle, *mut BpfProgram, *const c_char, i32, u32) -> i32;
type FnSetFilter = unsafe extern "system" fn(PcapHandle, *mut BpfProgram) -> i32;
type FnFreeCode = unsafe extern "system" fn(*mut BpfProgram);
type FnSetNonblock = unsafe extern "system" fn(PcapHandle, i32, *mut c_char) -> i32;
type FnSetMode = unsafe extern "system" fn(PcapHandle, i32) -> i32;
type FnGetEvent = unsafe extern "system" fn(PcapHandle) -> usize;
type FnNextEx = unsafe extern "system" fn(PcapHandle, *mut *const PktHdr, *mut *const u8) -> i32;
type FnSendPacket = unsafe extern "system" fn(PcapHandle, *const u8, i32) -> i32;
type FnClose = unsafe extern "system" fn(PcapHandle);

#[link(name = "kernel32")]
#[expect(
    unsafe_code,
    reason = "kernel32 FFI declarations: called only with validated handles from the wrappers in this module"
)]
// SAFETY: plain declarations of kernel32 functions with their documented
// Win32 signatures; every call site in this module passes live handles and
// buffers that outlive the call (see the wrappers below).
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut RawVoid, flags: u32) -> *mut RawVoid;
    fn GetProcAddress(module: *mut RawVoid, name: *const c_char) -> *mut RawVoid;
    fn FreeLibrary(module: *mut RawVoid) -> i32;
    fn CreateEventW(
        attrs: *const RawVoid,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> usize;
    fn SetEvent(event: usize) -> i32;
    fn CloseHandle(handle: usize) -> i32;
    fn WaitForMultipleObjects(
        count: u32,
        handles: *const usize,
        wait_all: i32,
        timeout_ms: u32,
    ) -> u32;
}

struct PcapProcs {
    _module: *mut RawVoid,
    create: FnCreate,
    set_snaplen: FnSetSnaplen,
    set_promisc: FnSetPromisc,
    set_immediate: FnSetImmediate,
    activate: FnActivate,
    datalink: FnDatalink,
    compile: FnCompile,
    set_filter: FnSetFilter,
    free_code: FnFreeCode,
    set_nonblock: FnSetNonblock,
    set_mode: FnSetMode,
    get_event: FnGetEvent,
    next_ex: FnNextEx,
    send_packet: FnSendPacket,
    close: FnClose,
}

// SAFETY: `PcapProcs` is a table of function pointers resolved once from
// `wpcap.dll`. Code addresses are immutable and valid for the process
// lifetime because the module handle is intentionally never freed; the
// handle itself is only ever read, so sharing the table across threads
// cannot race.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: loaded function pointers are thread-safe code addresses; the module handle is never freed"
)]
unsafe impl Send for PcapProcs {}
// SAFETY: same argument as the `Send` impl: shared access only reads
// immutable code addresses and the never-freed module handle.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: loaded function pointers are thread-safe code addresses; the module handle is never freed"
)]
unsafe impl Sync for PcapProcs {}

fn npcap_bin_dir() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join("Npcap")
}

fn check_file(path: &Path) -> Result<(), Error> {
    match std::fs::metadata(path) {
        Ok(meta) if is_regular_nonempty(&meta) => Ok(()),
        _ => Err(Error::NpcapMissing),
    }
}

fn is_regular_nonempty(meta: &Metadata) -> bool {
    meta.is_file() && meta.len() > 0
}

/// Whether Npcap binaries are present on this machine.
///
/// Checks `wpcap.dll` and `Packet.dll` without loading the DLL, so a UI
/// probe never caches a handle that could mask an uninstall. The Go
/// implementation additionally verifies the `npcap` driver service via SCM;
/// the MVP keeps the file check and relies on `pcap_create` failing loudly
/// when the driver is absent.
pub fn available() -> Result<(), Error> {
    let dir = npcap_bin_dir();
    check_file(&dir.join("wpcap.dll"))?;
    check_file(&dir.join("Packet.dll"))
}

/// Loads and caches the `wpcap.dll` entry points.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: proc addresses from GetProcAddress are transmuted to the documented signatures after a null check; the module is searched only under System32\\Npcap"
)]
fn load_procs() -> Result<Arc<PcapProcs>, Error> {
    static CACHE: OnceLock<Mutex<Option<Arc<PcapProcs>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some(procs) = guard.as_ref()
    {
        return Ok(Arc::clone(procs));
    }
    let path = npcap_bin_dir().join("wpcap.dll");
    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; flags restrict
    // the search to the Npcap directory itself plus System32.
    let module = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return Err(Error::NpcapMissing);
    }
    macro_rules! resolve {
        ($name:literal, $ty:ty) => {{
            // SAFETY: name is a NUL-terminated literal; non-null results are
            // only transmuted to the documented function-pointer type.
            let raw =
                unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr().cast::<c_char>()) };
            if raw.is_null() {
                // SAFETY: module handle came from LoadLibraryExW above.
                unsafe {
                    FreeLibrary(module);
                }
                return Err(Error::NpcapMissing);
            }
            // SAFETY: `raw` is non-null here (checked above) and points at
            // the documented entry point in the loaded module.
            let typed: $ty = unsafe { std::mem::transmute::<*mut RawVoid, $ty>(raw) };
            typed
        }};
    }
    let procs = Arc::new(PcapProcs {
        _module: module,
        create: resolve!("pcap_create", FnCreate),
        set_snaplen: resolve!("pcap_set_snaplen", FnSetSnaplen),
        set_promisc: resolve!("pcap_set_promiscuous", FnSetPromisc),
        set_immediate: resolve!("pcap_set_immediate_mode", FnSetImmediate),
        activate: resolve!("pcap_activate", FnActivate),
        datalink: resolve!("pcap_datalink", FnDatalink),
        compile: resolve!("pcap_compile", FnCompile),
        set_filter: resolve!("pcap_setfilter", FnSetFilter),
        free_code: resolve!("pcap_freecode", FnFreeCode),
        set_nonblock: resolve!("pcap_setnonblock", FnSetNonblock),
        set_mode: resolve!("pcap_setmode", FnSetMode),
        get_event: resolve!("pcap_getevent", FnGetEvent),
        next_ex: resolve!("pcap_next_ex", FnNextEx),
        send_packet: resolve!("pcap_sendpacket", FnSendPacket),
        close: resolve!("pcap_close", FnClose),
    });
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(Arc::clone(&procs));
    }
    Ok(procs)
}

struct CaptureState {
    handle: PcapHandle,
    host_handle: PcapHandle,
    event: usize,
    close_event: usize,
    closed: bool,
}

/// Opens one capture handle with the given send mode and BPF filter.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: every handle created here is closed on all error paths; buffers outlive their calls"
)]
fn open_capture_handle(
    procs: &PcapProcs,
    guid: &str,
    promiscuous: bool,
    mode: i32,
    filter_text: &str,
) -> Result<(PcapHandle, usize), Error> {
    available()?;
    if crate::adapters_windows::parse_guid(guid).is_none() {
        return Err(Error::AdapterGuidInvalid);
    }
    let mut errbuf = [0u8; 256];
    let mut device: Vec<u8> = format!(r"\Device\NPF_{guid}").into_bytes();
    device.push(0);
    // SAFETY: `device` is NUL-terminated; pcap_create copies the name.
    let handle = unsafe {
        (procs.create)(
            device.as_ptr().cast::<c_char>(),
            errbuf.as_mut_ptr().cast::<c_char>(),
        )
    };
    if handle.is_null() {
        return Err(Error::PcapOpen);
    }
    let close_on_error = |procs: &PcapProcs, handle: PcapHandle| {
        // SAFETY: handle came from pcap_create and is closed at most once here.
        unsafe {
            (procs.close)(handle);
        }
    };
    let promisc_value: i32 = if promiscuous { 1 } else { 0 };
    let snaplen = i32::try_from(MAX_HOST_CAPTURE_SIZE).unwrap_or(i32::MAX);
    for (apply, value) in [
        (procs.set_snaplen, snaplen),
        (procs.set_promisc, promisc_value),
        (procs.set_immediate, 1),
    ] {
        // SAFETY: handle is live; settings take plain integers.
        let status = unsafe { apply(handle, value) };
        if status < 0 {
            close_on_error(procs, handle);
            return Err(Error::PcapSettings);
        }
    }
    // SAFETY: handle is live.
    if unsafe { (procs.activate)(handle) } < 0 {
        close_on_error(procs, handle);
        return Err(Error::PcapActivate);
    }
    // SAFETY: handle is live.
    if unsafe { (procs.datalink)(handle) } != 1 {
        close_on_error(procs, handle);
        return Err(Error::PcapLinkType);
    }
    // SAFETY: handle is live; mode is a bit mask documented by Npcap >= 1.83.
    if unsafe { (procs.set_mode)(handle, mode) } < 0 {
        close_on_error(procs, handle);
        return Err(Error::NpcapHostUnsupported);
    }
    let mut program = BpfProgram {
        len: 0,
        _padding: 0,
        insns: std::ptr::null_mut(),
    };
    let mut filter: Vec<u8> = filter_text.bytes().collect();
    filter.push(0);
    // SAFETY: program/filter buffers outlive compile, setfilter and freecode.
    let status = unsafe {
        (procs.compile)(
            handle,
            &mut program,
            filter.as_ptr().cast::<c_char>(),
            1,
            0xffff_ffff,
        )
    };
    if status < 0 {
        close_on_error(procs, handle);
        return Err(Error::PcapFilterCompile);
    }
    // SAFETY: program was filled by pcap_compile above.
    let status = unsafe { (procs.set_filter)(handle, &mut program) };
    // SAFETY: program must be freed after setfilter in all paths.
    unsafe {
        (procs.free_code)(&mut program);
    }
    if status < 0 {
        close_on_error(procs, handle);
        return Err(Error::PcapFilterApply);
    }
    // SAFETY: errbuf outlives the call and is 256 bytes as documented.
    let status = unsafe { (procs.set_nonblock)(handle, 1, errbuf.as_mut_ptr().cast::<c_char>()) };
    if status < 0 {
        close_on_error(procs, handle);
        return Err(Error::PcapNonBlock);
    }
    // SAFETY: handle is live.
    let event = unsafe { (procs.get_event)(handle) };
    if event == 0 {
        close_on_error(procs, handle);
        return Err(Error::PcapSettings);
    }
    Ok((handle, event))
}

/// Opens the handle pair: physical TX/RX plus host injection.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: the first handle is closed if opening the second fails"
)]
fn open_capture_pair(
    procs: &PcapProcs,
    guid: &str,
    promiscuous: bool,
) -> Result<(PcapHandle, usize, PcapHandle), Error> {
    let (handle, event) = open_capture_handle(
        procs,
        guid,
        promiscuous,
        SEND_TO_RX_CLEAR,
        "arp or ip or ip6",
    )?;
    match open_capture_handle(procs, guid, false, SEND_TO_RX, "len = 0") {
        Ok((host_handle, _host_event)) => Ok((handle, event, host_handle)),
        Err(err) => {
            // SAFETY: handle came from open_capture_handle and is closed once.
            unsafe {
                (procs.close)(handle);
            }
            Err(err)
        }
    }
}

// SAFETY: every raw pcap handle lives in `state: Mutex<CaptureState>` and is
// only passed to wpcap while that lock is held; `procs` is a shared
// immutable table of code addresses; `guid`/`promiscuous` are plain data.
// `close_event` is only closed in `Drop` (`&mut self`), so a `wait_impl`
// snapshot of it stays valid. Moving the capture to another thread hands
// over exclusive ownership of the handles with no aliased mutation.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: handles are accessed only under the state mutex; dropping closes them under the same lock"
)]
unsafe impl Send for PcapCapture {}
// SAFETY: same discipline as the `Send` impl: `&self` methods either take the
// state lock before touching a handle, or only wait on snapshot event handles
// that stay open until `Drop`; concurrent callers cannot race.
#[expect(
    unsafe_code,
    reason = "wpcap FFI: handles are accessed only under the state mutex; dropping closes them under the same lock"
)]
unsafe impl Sync for PcapCapture {}

/// Windows capture device backed by two `wpcap.dll` handles.
pub struct PcapCapture {
    procs: Arc<PcapProcs>,
    state: Mutex<CaptureState>,
    guid: String,
    promiscuous: bool,
}

/// Opens a capture pair for one adapter.
#[expect(
    unsafe_code,
    reason = "wpcap/kernel32 FFI: handles are closed exactly once on the error path and owned by the returned capture afterwards"
)]
pub fn open_capture(guid: &str, promiscuous: bool) -> Result<Arc<dyn CaptureDevice>, Error> {
    let procs = load_procs()?;
    let (handle, event, host_handle) = open_capture_pair(&procs, guid, promiscuous)?;
    let close_event = {
        // SAFETY: manual-reset event, initially nonsignaled; null attributes/name.
        let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if ev == 0 {
            // SAFETY: both handles are live and closed exactly once here.
            unsafe {
                (procs.close)(handle);
                (procs.close)(host_handle);
            }
            return Err(Error::PcapOpen);
        }
        ev
    };
    Ok(Arc::new(PcapCapture {
        procs,
        state: Mutex::new(CaptureState {
            handle,
            host_handle,
            event,
            close_event,
            closed: false,
        }),
        guid: guid.to_string(),
        promiscuous,
    }))
}

impl PcapCapture {
    #[expect(
        unsafe_code,
        reason = "wpcap/kernel32 FFI: handles are snapshot under the mutex; the snapshot stays live across the wait because close_impl only signals close_event and Drop (which closes it) cannot run while a caller holds &self"
    )]
    fn wait_impl(&self) -> Result<(), Error> {
        let (event, close_event, closed) = {
            let state = self.state.lock().map_err(|_| Error::CaptureClosed)?;
            (
                state.event,
                state.close_event,
                state.closed || state.handle.is_null() || state.event == 0,
            )
        };
        if closed {
            return Err(Error::CaptureClosed);
        }
        let handles = [event, close_event];
        // SAFETY: `handles` outlives the call and both handles stay open for
        // its whole duration: `close_impl` only *signals* `close_event`
        // (closing it from under a snapshot taken here would race the wait
        // and could hit a reused handle value), and the `Drop` that closes
        // it cannot run while this `&self` borrow exists. Timeout is 1s as
        // a liveness fallback — normal wakeups come from pcap_getevent
        // immediately.
        let status = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 1000) };
        if status == WAIT_OBJECT_0 + 1 {
            return Err(Error::CaptureClosed);
        }
        if status == WAIT_TIMEOUT || status == WAIT_OBJECT_0 {
            return Ok(());
        }
        Err(Error::CaptureClosed)
    }

    #[expect(
        unsafe_code,
        reason = "wpcap FFI: pcap_next_ex header/data pointers are used only when it returns 1, and the packet bytes are copied out before the lock releases"
    )]
    fn read_impl(&self) -> Result<Option<Vec<u8>>, Error> {
        let state = self.state.lock().map_err(|_| Error::CaptureClosed)?;
        if state.closed || state.handle.is_null() {
            return Err(Error::CaptureClosed);
        }
        let mut header: *const PktHdr = std::ptr::null();
        let mut data: *const u8 = std::ptr::null();
        // SAFETY: handle is live; out-pointers are valid stack slots.
        let status = unsafe { (self.procs.next_ex)(state.handle, &mut header, &mut data) };
        if status < 0 {
            return Err(Error::PcapDisconnected);
        }
        if status == 0 {
            return Ok(None);
        }
        if header.is_null() || data.is_null() {
            return Ok(None);
        }
        // SAFETY: pcap guarantees `caplen` readable bytes at `data` until the
        // next pcap_next_ex call, which cannot happen while we hold the lock.
        let caplen = unsafe { (*header).caplen as usize };
        if !(14..=MAX_HOST_CAPTURE_SIZE).contains(&caplen) {
            return Ok(None);
        }
        // SAFETY: see above.
        let frame = unsafe { std::slice::from_raw_parts(data, caplen) }.to_vec();
        Ok(Some(frame))
    }

    #[expect(
        unsafe_code,
        reason = "wpcap FFI: the frame slice outlives pcap_sendpacket and its length was validated to fit i32"
    )]
    fn write_impl(&self, frame: &[u8], host: bool) -> Result<(), Error> {
        if !(14..=65_536).contains(&frame.len()) {
            return Err(Error::FrameLength(frame.len()));
        }
        let state = self.state.lock().map_err(|_| Error::CaptureClosed)?;
        if state.closed || state.handle.is_null() {
            return Err(Error::CaptureClosed);
        }
        let handle = if host {
            state.host_handle
        } else {
            state.handle
        };
        if handle.is_null() {
            return Err(Error::CaptureClosed);
        }
        let Ok(len) = i32::try_from(frame.len()) else {
            return Err(Error::FrameLength(frame.len()));
        };
        // SAFETY: `frame` is live and readable for `len` bytes during the call.
        let status = unsafe { (self.procs.send_packet)(handle, frame.as_ptr(), len) };
        if status < 0 {
            return Err(Error::PcapSend);
        }
        Ok(())
    }

    #[expect(
        unsafe_code,
        reason = "wpcap/kernel32 FFI: pcap handles are owned here, closed exactly once and nulled; close_event is only signalled, never closed here — a concurrent wait_impl may still hold a snapshot of it, so it is closed in Drop instead"
    )]
    fn close_impl(&self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.closed = true;
        if state.close_event != 0 {
            // SAFETY: close_event is a live manual-reset event owned here.
            // It is deliberately not closed here: `wait_impl` snapshots the
            // handle value under the lock and waits on it after releasing
            // the lock, so closing it now would race that wait (and invite
            // a reused-handle mixup). Signalling is enough to wake the
            // waiter; `Drop` closes the handle once no `&self` can exist.
            unsafe {
                SetEvent(state.close_event);
            }
        }
        if !state.handle.is_null() {
            // SAFETY: handle came from pcap_create and is nulled after close.
            unsafe {
                (self.procs.close)(state.handle);
            }
            state.handle = std::ptr::null_mut();
            state.event = 0;
        }
        if !state.host_handle.is_null() {
            // SAFETY: same ownership argument as the main handle.
            unsafe {
                (self.procs.close)(state.host_handle);
            }
            state.host_handle = std::ptr::null_mut();
        }
    }
}

impl CaptureDevice for PcapCapture {
    fn wait_readable(&self) -> Result<(), Error> {
        self.wait_impl()
    }

    fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
        self.read_impl()
    }

    fn write_packet(&self, frame: &[u8]) -> Result<(), Error> {
        self.write_impl(frame, false)
    }

    fn write_host_packet(&self, frame: &[u8]) -> Result<(), Error> {
        self.write_impl(frame, true)
    }

    #[expect(
        unsafe_code,
        reason = "wpcap FFI: swapped-out handles are closed exactly once; fresh handles were just opened above"
    )]
    fn reopen(&self) -> Result<(), Error> {
        let (handle, event, host_handle) =
            open_capture_pair(&self.procs, &self.guid, self.promiscuous)?;
        {
            let Ok(mut state) = self.state.lock() else {
                // SAFETY: fresh handles must not leak on the poisoned path.
                unsafe {
                    (self.procs.close)(handle);
                    (self.procs.close)(host_handle);
                }
                return Err(Error::CaptureClosed);
            };
            if state.closed {
                // SAFETY: fresh handles are closed instead of installed.
                unsafe {
                    (self.procs.close)(handle);
                    (self.procs.close)(host_handle);
                }
                return Err(Error::CaptureClosed);
            }
            if !state.handle.is_null() {
                // SAFETY: old handle is owned here and replaced below.
                unsafe {
                    (self.procs.close)(state.handle);
                }
            }
            if !state.host_handle.is_null() {
                // SAFETY: old host handle is owned here and replaced below.
                unsafe {
                    (self.procs.close)(state.host_handle);
                }
            }
            state.handle = handle;
            state.host_handle = host_handle;
            state.event = event;
        }
        Ok(())
    }

    #[expect(
        unsafe_code,
        reason = "kernel32 FFI: close_event is a live manual-reset event owned by this state"
    )]
    fn signal_close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            if state.close_event != 0 {
                // SAFETY: live manual-reset event owned by this state.
                unsafe {
                    SetEvent(state.close_event);
                }
            }
        }
    }

    fn close(&self) {
        self.close_impl();
    }
}

impl Drop for PcapCapture {
    #[expect(
        unsafe_code,
        reason = "kernel32 FFI: this is the final close of close_event; Drop runs only when the last Arc reference is gone, so no wait_impl snapshot can still use the handle"
    )]
    fn drop(&mut self) {
        self.close_impl();
        // `close_impl` deliberately leaves `close_event` open (a concurrent
        // `wait_impl` may hold a snapshot of it). Here it is finally closed:
        // `Drop` needs `&mut self`, which for an `Arc<PcapCapture>` exists
        // only at refcount zero — no caller can be inside `wait_impl` (that
        // needs a shared `&self` from a live `Arc`) any more. The hub joins
        // its receive thread before closing, so in the hub path the waiter
        // is already gone long before this runs.
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.close_event != 0 {
            // SAFETY: close_event is a live manual-reset event owned by this
            // state and closed exactly once here; zeroed right after.
            unsafe {
                CloseHandle(state.close_event);
            }
            state.close_event = 0;
        }
    }
}

#[cfg(test)]
#[expect(
    unsafe_code,
    reason = "test doubles for the wpcap/kernel32 FFI surface: the dummy entry points ignore their arguments, and every real kernel handle below is created and closed by this test"
)]
mod tests {
    use super::*;
    use std::time::Duration;

    unsafe extern "system" fn dummy_create(
        _device: *const c_char,
        _errbuf: *mut c_char,
    ) -> PcapHandle {
        std::ptr::null_mut()
    }

    unsafe extern "system" fn dummy_set_wide(_handle: PcapHandle, _value: i32) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_activate(_handle: PcapHandle) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_datalink(_handle: PcapHandle) -> i32 {
        1
    }

    unsafe extern "system" fn dummy_compile(
        _handle: PcapHandle,
        _program: *mut BpfProgram,
        _filter: *const c_char,
        _optimize: i32,
        _netmask: u32,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_set_filter(
        _handle: PcapHandle,
        _program: *mut BpfProgram,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_free_code(_program: *mut BpfProgram) {}

    unsafe extern "system" fn dummy_set_nonblock(
        _handle: PcapHandle,
        _nonblock: i32,
        _errbuf: *mut c_char,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_get_event(_handle: PcapHandle) -> usize {
        0
    }

    unsafe extern "system" fn dummy_next_ex(
        _handle: PcapHandle,
        _header: *mut *const PktHdr,
        _data: *mut *const u8,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_send_packet(
        _handle: PcapHandle,
        _buf: *const u8,
        _len: i32,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_close(_handle: PcapHandle) {}

    fn make_capture(event: usize, close_event: usize) -> Arc<PcapCapture> {
        Arc::new(PcapCapture {
            procs: Arc::new(PcapProcs {
                _module: std::ptr::null_mut(),
                create: dummy_create,
                set_snaplen: dummy_set_wide,
                set_promisc: dummy_set_wide,
                set_immediate: dummy_set_wide,
                activate: dummy_activate,
                datalink: dummy_datalink,
                compile: dummy_compile,
                set_filter: dummy_set_filter,
                free_code: dummy_free_code,
                set_nonblock: dummy_set_nonblock,
                set_mode: dummy_set_wide,
                get_event: dummy_get_event,
                next_ex: dummy_next_ex,
                send_packet: dummy_send_packet,
                close: dummy_close,
            }),
            // The dangling main handle is never dereferenced: the dummy
            // `pcap_close` ignores it and `next_ex` is never called here.
            state: Mutex::new(CaptureState {
                handle: std::ptr::NonNull::<RawVoid>::dangling().as_ptr(),
                host_handle: std::ptr::null_mut(),
                event,
                close_event,
                closed: false,
            }),
            guid: String::new(),
            promiscuous: false,
        })
    }

    #[test]
    fn close_signals_without_closing_the_event_a_waiter_may_hold() {
        // SAFETY: null attributes/name; manual-reset, initially nonsignaled.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        let close_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert_ne!(event, 0, "pcap event must be created");
        assert_ne!(close_event, 0, "close event must be created");

        let capture = make_capture(event, close_event);
        let waiter_capture = Arc::clone(&capture);
        let waiter = std::thread::spawn(move || waiter_capture.wait_impl());
        // Let the waiter snapshot the handles and enter the wait (or, if it
        // is late, snapshot the already-closed state — either way it must
        // come back with CaptureClosed, and only the SetEvent path returns
        // well inside the 1s fallback timeout).
        std::thread::sleep(Duration::from_millis(150));
        capture.close_impl();
        let outcome = waiter.join().expect("waiter thread");
        assert!(
            matches!(outcome, Err(Error::CaptureClosed)),
            "waiter must report closed, got {outcome:?}"
        );

        // The regression this locks in: `close_impl` must not have closed
        // `close_event` under the waiter's snapshot. It is still a live,
        // signalled handle (the SetEvent from close_impl woke the waiter).
        // SAFETY: `close_event` is still owned by the capture state until
        // Drop; the array outlives the call.
        let status = unsafe { WaitForMultipleObjects(1, &close_event, 0, 0) };
        assert_eq!(
            status, WAIT_OBJECT_0,
            "close_event must still be a live signalled handle after close_impl"
        );

        drop(capture);
        // `Drop` closed `close_event`; the fake pcap `event` is ours to
        // close here (in production pcap_close owns that pairing).
        // SAFETY: `event` is a live kernel handle created above and was
        // never closed by the capture.
        unsafe {
            CloseHandle(event);
        }
    }
}
