//! OLE drop targets for streamed surfaces.
//!
//! Every surface window registers an `IDropTarget` on the Surface Host
//! Thread's OLE apartment. The target reads host file paths from `CF_HDROP`
//! on `DragEnter`, forwards platform-neutral drag events to the synchronous
//! [`DragSink`], and answers the OS immediately with `DROPEFFECT_COPY` or
//! `DROPEFFECT_NONE` without ever waiting for the guest.
#![expect(
    unsafe_code,
    reason = "OLE drop-target callbacks, HGLOBAL access and COM interface calls are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use reims_stream::types::{Size, SurfaceId};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
    RegisterDragDrop, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::core::{Ref, Result, implement};

use super::super::DragSink;
use super::super::drop_target::{DropTargetSession, HostDragEvent, HostDragPhase, PresentedRect};
use super::system::screen_to_client;

/// Shared state between the surface host and every drop target object.
pub(super) struct DropCoordinator {
    /// True while the backend's own drag-out is running; drop targets of all
    /// surfaces decline immediately to prevent a loop back into the guest.
    pub drag_out_running: AtomicBool,
}

impl DropCoordinator {
    pub(super) fn new() -> Self {
        Self {
            drag_out_running: AtomicBool::new(false),
        }
    }
}

/// Geometry used to map a drag position: the frozen presented rectangle
/// candidate and the current guest display size in points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DropMapping {
    presented: PresentedRect,
    display: Size,
}

/// Drop-target data owned by one surface window.
pub(super) struct SurfaceDrop {
    surface: SurfaceId,
    hwnd: AtomicIsize,
    enabled: AtomicBool,
    mapping: std::sync::Mutex<DropMapping>,
    session: std::sync::Mutex<Option<DropTargetSession>>,
    sink: DragSink,
    coordinator: Arc<DropCoordinator>,
}

impl SurfaceDrop {
    pub(super) fn new(
        surface: SurfaceId,
        hwnd: HWND,
        sink: DragSink,
        coordinator: Arc<DropCoordinator>,
        presented: PresentedRect,
        display: Size,
    ) -> Arc<Self> {
        Arc::new(Self {
            surface,
            hwnd: AtomicIsize::new(hwnd.0 as isize),
            enabled: AtomicBool::new(false),
            mapping: std::sync::Mutex::new(DropMapping { presented, display }),
            session: std::sync::Mutex::new(None),
            sink,
            coordinator,
        })
    }

    pub(super) fn surface(&self) -> SurfaceId {
        self.surface
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::Relaxed) as *mut core::ffi::c_void)
    }

    pub(super) fn update_mapping(&self, presented: PresentedRect, display: Size) {
        let mut mapping = reims_core::sync::lock_unpoisoned(&self.mapping);
        mapping.presented = presented;
        mapping.display = display;
    }

    pub(super) fn update_presented(&self, presented: PresentedRect) {
        let mut mapping = reims_core::sync::lock_unpoisoned(&self.mapping);
        mapping.presented = presented;
    }

    pub(super) fn update_display(&self, display: Size) {
        let mut mapping = reims_core::sync::lock_unpoisoned(&self.mapping);
        mapping.display = display;
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        if !enabled {
            self.synthetic_leave();
        }
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Sends a synthetic `Leave` for an active session, if any, so the
    /// coordinator does not keep a stale drag session after the surface is
    /// closed, hidden, revoked or disabled.
    pub(super) fn synthetic_leave(&self) {
        let taken = reims_core::sync::lock_unpoisoned(&self.session).take();
        if let Some(mut session) = taken
            && session.is_active()
        {
            let accepted = session.accepts();
            let event = session.leave();
            if accepted {
                let _ = (self.sink)(event);
            }
        }
    }

    fn own_drag_running(&self) -> bool {
        self.coordinator.drag_out_running.load(Ordering::Relaxed)
    }

    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn snapshot_mapping(&self) -> DropMapping {
        *reims_core::sync::lock_unpoisoned(&self.mapping)
    }

    /// Registers the OLE drop target on the window. Must run on the surface
    /// host thread after the window is created on the OLE apartment.
    pub(super) fn register(self: &Arc<Self>) -> bool {
        let target: IDropTarget = SurfaceDropTarget {
            drop: Arc::clone(self),
        }
        .into();
        // SAFETY: `hwnd` is a live window created on this OLE apartment
        // thread; OLE holds its own reference to `target` until
        // RevokeDragDrop.
        unsafe { RegisterDragDrop(self.hwnd(), &target) }.is_ok()
    }
}

fn read_allowed_effect(pdweffect: *const DROPEFFECT) -> DROPEFFECT {
    if pdweffect.is_null() {
        DROPEFFECT_NONE
    } else {
        // SAFETY: the caller passes OLE's valid in/out effect pointer.
        unsafe { *pdweffect }
    }
}

fn write_effect(pdweffect: *mut DROPEFFECT, effect: DROPEFFECT) {
    if !pdweffect.is_null() {
        // SAFETY: the caller passes OLE's valid out effect pointer.
        unsafe {
            *pdweffect = effect;
        }
    }
}

fn allows_copy(effect: DROPEFFECT) -> bool {
    effect.0 & DROPEFFECT_COPY.0 != 0
}

fn read_hdrop_paths(data: &IDataObject) -> Vec<String> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0.cast_unsigned(),
    };
    // SAFETY: `data` is a live IDataObject supplied by OLE for this call and
    // `format` is a valid FORMATETC for CF_HDROP global memory.
    let Ok(mut medium) = (unsafe { data.GetData(&format) }) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    if medium.tymed & TYMED_HGLOBAL.0.cast_unsigned() != 0 {
        // SAFETY: the medium's union holds an HGLOBAL while TYMED_HGLOBAL is
        // set; reading the matching union field is the documented contract.
        let block = unsafe { medium.u.hGlobal };
        if !block.0.is_null() {
            let hdrop = HDROP(block.0);
            // SAFETY: `hdrop` wraps the CF_HDROP global memory owned by the
            // medium and is valid until ReleaseStgMedium below.
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
            let limit = usize::try_from(count).unwrap_or(usize::MAX).min(64);
            for index in 0..limit {
                let index_u32 = u32::try_from(index).unwrap_or(u32::MAX);
                // SAFETY: `hdrop` is valid and index is below the count.
                let length = unsafe { DragQueryFileW(hdrop, index_u32, None) };
                let Ok(length) = usize::try_from(length) else {
                    continue;
                };
                if length == 0 || length > 32_768 {
                    continue;
                }
                let mut buffer = vec![0_u16; length + 1];
                // SAFETY: `buffer` has room for `length` units plus a NUL and
                // stays alive for the call.
                let written = unsafe { DragQueryFileW(hdrop, index_u32, Some(&mut buffer)) };
                let Ok(written) = usize::try_from(written) else {
                    continue;
                };
                if written == 0 || written > length {
                    continue;
                }
                buffer.truncate(written);
                let path = String::from_utf16_lossy(&buffer);
                if !path.is_empty() {
                    paths.push(path);
                }
            }
        }
    }
    // SAFETY: the medium was returned by GetData and has not been released
    // yet; ReleaseStgMedium frees the HGLOBAL and releases any interface.
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

/// Events are only emitted while the target is enabled and the sink accepted
/// the drag; `Drop` without an accepted session is declined silently.
#[implement(IDropTarget)]
struct SurfaceDropTarget {
    drop: Arc<SurfaceDrop>,
}

impl IDropTarget_Impl for SurfaceDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let allowed = read_allowed_effect(pdweffect);
        write_effect(pdweffect, DROPEFFECT_NONE);
        let drop = &self.drop;
        if drop.own_drag_running() || !drop.is_enabled() {
            drop.synthetic_leave();
            return Ok(());
        }
        let Some(local) = screen_to_client(drop.hwnd(), pt.x, pt.y) else {
            return Ok(());
        };
        let Ok(data) = pdataobj.ok() else {
            return Ok(());
        };
        let paths = read_hdrop_paths(data);
        if paths.is_empty() {
            return Ok(());
        }
        let mapping = drop.snapshot_mapping();
        if mapping.display.w == 0 || mapping.display.h == 0 {
            return Ok(());
        }
        let mut session = DropTargetSession::begin(drop.surface(), mapping.presented, true);
        let event = session.enter(mapping.display, local, &paths, true);
        *reims_core::sync::lock_unpoisoned(&drop.session) = Some(session);
        let accepted = (drop.sink)(event);
        if !accepted {
            reims_core::sync::lock_unpoisoned(&drop.session).take();
            return Ok(());
        }
        let offered = reims_core::sync::lock_unpoisoned(&drop.session)
            .as_ref()
            .is_some_and(DropTargetSession::is_offered);
        if offered && allows_copy(allowed) {
            write_effect(pdweffect, DROPEFFECT_COPY);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let allowed = read_allowed_effect(pdweffect);
        write_effect(pdweffect, DROPEFFECT_NONE);
        let drop = &self.drop;
        if drop.own_drag_running() || !drop.is_enabled() {
            drop.synthetic_leave();
            return Ok(());
        }
        let Some(local) = screen_to_client(drop.hwnd(), pt.x, pt.y) else {
            return Ok(());
        };
        let mapping = drop.snapshot_mapping();
        if mapping.display.w == 0 || mapping.display.h == 0 {
            return Ok(());
        }
        let event = {
            let mut guard = reims_core::sync::lock_unpoisoned(&drop.session);
            let Some(session) = guard.as_mut() else {
                return Ok(());
            };
            if !session.accepts() {
                return Ok(());
            }
            session.over(mapping.display, local)
        };
        let accepted = (drop.sink)(event);
        if !accepted {
            let mut guard = reims_core::sync::lock_unpoisoned(&drop.session);
            guard.take();
            return Ok(());
        }
        let offered = reims_core::sync::lock_unpoisoned(&drop.session)
            .as_ref()
            .is_some_and(DropTargetSession::is_offered);
        if offered && allows_copy(allowed) {
            write_effect(pdweffect, DROPEFFECT_COPY);
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.drop.synthetic_leave();
        Ok(())
    }

    fn Drop(
        &self,
        _pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let allowed = read_allowed_effect(pdweffect);
        write_effect(pdweffect, DROPEFFECT_NONE);
        let drop = &self.drop;
        if drop.own_drag_running() || !drop.is_enabled() {
            drop.synthetic_leave();
            return Ok(());
        }
        let Some(local) = screen_to_client(drop.hwnd(), pt.x, pt.y) else {
            drop.synthetic_leave();
            return Ok(());
        };
        let mapping = drop.snapshot_mapping();
        if mapping.display.w == 0 || mapping.display.h == 0 {
            drop.synthetic_leave();
            return Ok(());
        }
        let taken = {
            let mut guard = reims_core::sync::lock_unpoisoned(&drop.session);
            let Some(mut session) = guard.take() else {
                return Ok(());
            };
            if !session.accepts() {
                return Ok(());
            }
            session.drop(mapping.display, local)
        };
        let session_id = taken.session;
        let offered = taken.in_image && allows_copy(allowed);
        if offered {
            let accepted = (drop.sink)(taken);
            if accepted {
                write_effect(pdweffect, DROPEFFECT_COPY);
            }
        } else {
            let leave = HostDragEvent {
                session: session_id,
                phase: HostDragPhase::Leave,
                display_index: 0,
                norm_x: 0.0,
                norm_y: 0.0,
                in_image: false,
                paths: Vec::new(),
            };
            let _ = (drop.sink)(leave);
        }
        Ok(())
    }
}
