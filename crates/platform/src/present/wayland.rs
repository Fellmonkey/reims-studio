//! Wayland presentation backend.
//!
//! The backend owns one calloop Surface Host Thread on its own `wl_display`
//! connection. Windows are `xdg_toplevel` surfaces with client-owned chrome
//! rendered from the guest frame, presentation goes through double-buffered
//! `wl_shm` buffers and drag-and-drop uses `wl_data_device`. The geometry
//! policy is [`GeometryPolicy::FocusLive`].

#[cfg(any(target_os = "linux", test))]
mod model;
#[cfg(any(target_os = "linux", test))]
mod uri;

#[cfg(target_os = "linux")]
mod drag;
#[cfg(target_os = "linux")]
mod host;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod surface;
#[cfg(test)]
mod tests;

use reims_stream::layout::{GeometryPolicy, HostGeometry};

use super::{DragSink, PresentBackend, PresentChannels, PresentError, PresentKind};

/// Wayland presentation backend.
///
/// On Linux with a Wayland session it owns a Surface Host Thread driving an
/// `xdg_toplevel` surface set through a calloop event loop. Without a Wayland
/// session, and on every other host, [`PresentBackend::start`] returns
/// [`PresentError::Unsupported`].
#[derive(Debug, Default)]
pub struct WaylandBackend {
    started: bool,
}

impl WaylandBackend {
    /// Creates an unstarted Wayland backend.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PresentBackend for WaylandBackend {
    fn kind(&self) -> PresentKind {
        PresentKind::Wayland
    }

    fn policy(&self) -> GeometryPolicy {
        GeometryPolicy::FocusLive
    }

    fn start(
        &mut self,
        geometry: HostGeometry,
        drag: DragSink,
    ) -> Result<PresentChannels, PresentError> {
        if self.started {
            return Err(PresentError::AlreadyStarted);
        }
        #[cfg(target_os = "linux")]
        {
            let channels = host::start(geometry, drag)?;
            self.started = true;
            Ok(channels)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (geometry, drag);
            Err(PresentError::Unsupported {
                kind: PresentKind::Wayland,
            })
        }
    }
}
