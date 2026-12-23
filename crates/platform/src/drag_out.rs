//! The host's own drag of files, on Windows through OLE: `CF_HDROP` in an `IDataObject`, the
//! drag run by `DoDragDrop` on this thread (an OLE apartment, taken here), which owns the pointer
//! until the drop. The files are the host's, so a drop target reads them as any local file.

#![expect(
    unsafe_code,
    reason = "OLE's COM calls, Win32 global memory and the raw FORMATETC pointers are unsafe by their APIs"
)]

use std::mem::ManuallyDrop;
use std::path::PathBuf;

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, E_NOTIMPL,
    GlobalFree, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, S_OK,
};
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC,
    IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DoDragDrop, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropSource,
    IDropSource_Impl, OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::core::{BOOL, HRESULT, Interface, Result, implement};

use crate::clipboard::build_hdrop;

/// The most files one drag carries.
pub const DRAG_FILES_MAX: usize = 64;

/// Starts the host's drag of `paths` on this thread, which it takes an OLE apartment on for the
/// drag alone, and runs it to the drop: true where a target dropped them. Call it off the UI
/// thread, which it blocks until the drop. False for an empty list, or one with a path that is
/// not absolute or does not exist.
pub fn drag_files(paths: &[PathBuf]) -> bool {
    if paths.is_empty()
        || paths.len() > DRAG_FILES_MAX
        || paths
            .iter()
            .any(|path| !path.is_absolute() || !path.exists())
    {
        return false;
    }
    // SAFETY: this thread, which takes an OLE apartment for the drag alone.
    if unsafe { OleInitialize(None) }.is_err() {
        return false;
    }
    let dropped = run_drag(paths);
    // SAFETY: the apartment this thread took above.
    unsafe { OleUninitialize() };
    dropped
}

/// Runs the drag of `paths` on this thread, which is an OLE apartment: true where a target
/// dropped them.
fn run_drag(paths: &[PathBuf]) -> bool {
    let data: IDataObject = DragFiles {
        bytes: build_hdrop(paths),
    }
    .into();
    let Ok(source) = data.cast::<IDropSource>() else {
        return false;
    };
    let mut effect: DROPEFFECT = DROPEFFECT_COPY;
    // SAFETY: both objects live for the call, `effect` is its out parameter, and the thread is
    // an OLE apartment.
    let answer = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    answer == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE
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
        if !unsafe { asks_for_hdrop(pformatetcin) } {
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
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        // SAFETY: the caller's format pointer, for this call.
        if unsafe { asks_for_hdrop(pformatetc) } {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        _pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, _dwdirection: u32) -> Result<IEnumFORMATETC> {
        Err(E_NOTIMPL.into())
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
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if grfkeystate.contains(MK_LBUTTON) {
            S_OK
        } else {
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
