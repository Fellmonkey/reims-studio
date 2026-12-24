//! The host's own drag of files, on Windows through OLE: `CF_HDROP` in an `IDataObject`, the
//! drag run by `DoDragDrop` on this thread (an OLE apartment, taken here), which owns the pointer
//! until the drop. The files are the host's, so a drop target reads them as any local file.

#![expect(
    unsafe_code,
    reason = "OLE's COM calls, Win32 global memory and the raw FORMATETC pointers are unsafe by their APIs"
)]

use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_NOTIMPL,
    FALSE, GlobalFree, HGLOBAL, HWND, LPARAM, OLE_E_ADVISENOTSUPPORTED, S_FALSE, S_OK, TRUE,
    WPARAM,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource,
    IDropSource_Impl, OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetClassNameW, PostMessageW, WM_KEYDOWN,
};
use windows::core::{BOOL, HRESULT, Result, implement};

use crate::clipboard::build_hdrop;

/// The most files one drag carries.
pub const DRAG_FILES_MAX: usize = 64;

/// How a host drag ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
    /// A target took the files.
    Dropped,
    /// The drag ended without a drop: escape, a target's refusal, or
    /// input that never came.
    Cancelled,
    /// Nobody was holding the button, so the watchdog cancelled the drag:
    /// there is no dragger to drop anywhere, and the caller should hand
    /// the files over some other way.
    Unheld,
}

/// Debug trace of the drag: with `REIMS_DRAG_LOG` set to a file path each
/// step appends a line there (a GUI process has no console), and without
/// it the trace goes to stderr (the probe example).
fn debug_log(line: &str) {
    match std::env::var("REIMS_DRAG_LOG") {
        Ok(path) => {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
        Err(_) => eprintln!("{line}"),
    }
}

/// Starts the host's drag of `paths` on this thread, which it takes an OLE apartment on for the
/// drag alone, and runs it to the drop: true where a target dropped them. Call it off the UI
/// thread, which it blocks until the drop. False for an empty list, or one with a path that is
/// not absolute or does not exist.
pub fn drag_files(paths: &[PathBuf]) -> DragOutcome {
    if paths.is_empty()
        || paths.len() > DRAG_FILES_MAX
        || paths
            .iter()
            .any(|path| !path.is_absolute() || !path.exists())
    {
        return DragOutcome::Cancelled;
    }
    // SAFETY: this thread, which takes an OLE apartment for the drag alone.
    let ole = unsafe { OleInitialize(None) };
    debug_log(&format!("oleinit={ole:?}"));
    if ole.is_err() {
        return DragOutcome::Unheld;
    }
    let outcome = run_drag(paths);
    // SAFETY: the apartment this thread took above.
    unsafe { OleUninitialize() };
    outcome
}

/// Runs the drag of `paths` on this thread, which is an OLE apartment.
fn run_drag(paths: &[PathBuf]) -> DragOutcome {
    let data: IDataObject = DragFiles {
        bytes: build_hdrop(paths),
    }
    .into();
    // A drop source of its own: OLE may check the two objects' identities.
    let source: IDropSource = DragFiles { bytes: Vec::new() }.into();
    let unheld = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    watch_for_an_unheld_button(Arc::clone(&unheld), Arc::clone(&finished));
    let mut effect: DROPEFFECT = DROPEFFECT_COPY;
    // SAFETY: both objects live for the call, `effect` is its out parameter, and the thread is
    // an OLE apartment.
    let answer = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    finished.store(true, Ordering::Relaxed);
    debug_log(&format!("DoDragDrop answer={answer:?} effect={effect:?}"));
    if answer == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE {
        DragOutcome::Dropped
    } else if unheld.load(Ordering::Relaxed) {
        DragOutcome::Unheld
    } else {
        DragOutcome::Cancelled
    }
}

/// Cancels the drag this thread is about to run once the left button has
/// been up for a while: OLE's loop only asks the source to continue on
/// input, so a drag started with no button held (the guest's drag already
/// ended, a staged delivery with nobody dragging) would never end, and
/// its thread and the pointer it owns would leak. A real drag holds the
/// button, and its release ends the drag before the watchdog fires.
fn watch_for_an_unheld_button(unheld: Arc<AtomicBool>, finished: Arc<AtomicBool>) {
    let drag_thread = unsafe { GetCurrentThreadId() };
    let spawned = std::thread::Builder::new()
        .name(String::from("reims-platform.drag-watch"))
        .spawn(move || {
            let mut up = 0_u32;
            while up < 8 && !finished.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(250));
                // SAFETY: plain key-state query.
                let held =
                    unsafe { GetAsyncKeyState(VK_LBUTTON.0.into()) }.cast_unsigned() & 0x8000 != 0;
                up = if held { 0 } else { up + 1 };
            }
            if up < 8 || finished.load(Ordering::Relaxed) {
                return;
            }
            unheld.store(true, Ordering::Relaxed);
            match tracker_window(drag_thread) {
                Some(tracker) => {
                    // SAFETY: the tracker is a window of the drag's
                    // thread; the escape message is what its loop reads.
                    let posted = unsafe {
                        PostMessageW(
                            Some(tracker),
                            WM_KEYDOWN,
                            WPARAM(VK_ESCAPE.0 as usize),
                            LPARAM(0),
                        )
                    };
                    debug_log(&format!(
                        "watchdog: escape posted to tracker {tracker:?} posted={posted:?}"
                    ));
                }
                None => debug_log("watchdog: no tracker window found"),
            }
        });
    debug_log(&format!("watchdog spawned={}", spawned.is_ok()));
}

/// The OLE drag tracker window of `thread`, the window its loop reads
/// input from: the first window of the thread whose class names OLE.
fn tracker_window(thread: u32) -> Option<HWND> {
    struct Search {
        found: Option<HWND>,
    }
    unsafe extern "system" fn callback(window: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `Search` the caller passes below, for
        // the length of the enumeration.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut class = [0_u16; 128];
        // SAFETY: the buffer is this call's, for the window's class name.
        let length = unsafe { GetClassNameW(window, &mut class) };
        let name = String::from_utf16_lossy(&class[..length.unsigned_abs() as usize]);
        debug_log(&format!("watchdog: thread window {window:?} class={name}"));
        if name.contains("Ole") {
            search.found = Some(window);
            return FALSE;
        }
        TRUE
    }
    let mut search = Search { found: None };
    // SAFETY: the callback and its `Search` live for the call.
    unsafe {
        let _ = EnumThreadWindows(
            thread,
            Some(callback),
            LPARAM(&mut search as *mut Search as isize),
        );
    }
    search.found
}

/// The data object of a file drag: its `CF_HDROP` payload, given to the target as global memory
/// it owns.
#[implement(IDataObject, IDropSource)]
struct DragFiles {
    /// The `DROPFILES` payload ([`build_hdrop`]).
    bytes: Vec<u8>,
}

/// Whether `format` asks for a `CF_HDROP` in `HGLOBAL` at the content aspect.
///
/// # Safety
///
/// `format` is null or points to a `FORMATETC` for the call.
unsafe fn asks_for_hdrop(format: *const FORMATETC) -> bool {
    // SAFETY: the caller's promise.
    let Some(format) = (unsafe { format.as_ref() }) else {
        return false;
    };
    format.cfFormat == CF_HDROP.0
        && format.dwAspect == DVASPECT_CONTENT.0
        && format.tymed & TYMED_HGLOBAL.0 as u32 != 0
}

/// A movable global block holding `bytes`, which the receiver frees.
fn global_copy(bytes: &[u8]) -> Result<HGLOBAL> {
    // SAFETY: a plain allocation of the length given.
    let block = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? };
    // SAFETY: the block just allocated, locked for the copy below.
    let at = unsafe { GlobalLock(block) };
    if at.is_null() {
        // SAFETY: the block is this call's, and unlocked.
        unsafe { GlobalFree(Some(block)) }.ok();
        return Err(windows::core::Error::from_thread());
    }
    // SAFETY: `at` locks `bytes.len()` writable bytes of the block.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
        GlobalUnlock(block).ok();
    }
    Ok(block)
}

impl IDataObject_Impl for DragFiles_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        // SAFETY: the caller's format pointer, for this call.
        let asked = unsafe { asks_for_hdrop(pformatetcin) };
        debug_log(&format!("GetData asked_hdrop={asked}"));
        if !asked {
            return Err(DV_E_FORMATETC.into());
        }
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 {
                hGlobal: global_copy(&self.bytes)?,
            },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        debug_log("GetDataHere");
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        // SAFETY: the caller's format pointer, for this call.
        let asked = unsafe { asks_for_hdrop(pformatetc) };
        debug_log(&format!("QueryGetData asked_hdrop={asked}"));
        if asked { S_OK } else { DV_E_FORMATETC }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        _pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        debug_log("GetCanonicalFormatEtc");
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> Result<()> {
        debug_log("SetData");
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        debug_log(&format!("EnumFormatEtc dir={dwdirection}"));
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        Ok(FormatEtcEnumerator {
            index: std::sync::atomic::AtomicUsize::new(0),
        }
        .into())
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: windows::core::Ref<IAdviseSink>,
    ) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

impl IDropSource_Impl for DragFiles_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        debug_log(&format!(
            "QueryContinueDrag escape={} keys={grfkeystate:?}",
            fescapepressed.as_bool()
        ));
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if grfkeystate.contains(MK_LBUTTON) {
            S_OK
        } else {
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, dweffect: DROPEFFECT) -> HRESULT {
        debug_log(&format!("GiveFeedback {dweffect:?}"));
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// The one format the drag offers, `CF_HDROP` in `HGLOBAL` at the content
/// aspect, handed out one FORMATETC at a time as OLE enumerates it.
#[implement(IEnumFORMATETC)]
struct FormatEtcEnumerator {
    /// How many the caller has taken.
    index: std::sync::atomic::AtomicUsize,
}

impl FormatEtcEnumerator {
    /// The drag's one format.
    fn format() -> FORMATETC {
        FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }
}

impl IEnumFORMATETC_Impl for FormatEtcEnumerator_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> HRESULT {
        use std::sync::atomic::Ordering;
        let taken = self.index.load(Ordering::Relaxed);
        let left = usize::from(taken < 1);
        let giving = (celt as usize).min(left);
        let giving_u32 = u32::try_from(giving).unwrap_or_default();
        debug_log(&format!("enum Next celt={celt} giving={giving}"));
        for step in 0..giving {
            // SAFETY: the caller passes room for `celt` entries.
            unsafe { *rgelt.add(step) = FormatEtcEnumerator::format() };
        }
        self.index.fetch_add(giving, Ordering::Relaxed);
        if !pceltfetched.is_null() {
            // SAFETY: the caller's out parameter, when not null.
            unsafe { *pceltfetched = giving_u32 };
        }
        if giving_u32 == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> Result<()> {
        debug_log(&format!("enum Skip celt={celt}"));
        Err(E_NOTIMPL.into())
    }

    fn Reset(&self) -> Result<()> {
        use std::sync::atomic::Ordering;
        debug_log("enum Reset");
        self.index.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumFORMATETC> {
        use std::sync::atomic::Ordering;
        debug_log("enum Clone");
        Ok(FormatEtcEnumerator {
            index: std::sync::atomic::AtomicUsize::new(self.index.load(Ordering::Relaxed)),
        }
        .into())
    }
}
