use reims_core::prelude::{DiskCache, GraphicsMode, VmConfig};

/// Whether a non-default disk cache must be refused on Windows because
/// the engine bundle does not advertise the `win32-native-aio`
/// capability (the `vm-suspend` manifest pattern): the cache modes
/// select drive options the Windows native-AIO path must honor. Pure,
/// so the gate is pinned without a bundle; `CtlClient::register`
/// feeds it the manifest probe.
pub(crate) fn win32_native_aio_refusal(
    cache: DiskCache,
    is_windows: bool,
    has_capability: bool,
) -> bool {
    is_windows && cache != DiskCache::Default && !has_capability
}

/// Legacy environment switch a pre-shape engine's display reads to lock
/// the guest window to the guest resolution's aspect ratio. Current
/// engines take the lock from the resolution shape registered at create
/// time and ignore this switch, so it is set at start only when the
/// installed bundle's `reims-ctl` does not understand shapes (and then
/// only for the accelerated graphics mode; the safe-mode device has no
/// such switch in either shape).
pub(crate) const ASPECT_LOCK_ENV: &str = "REIMS_VGPU_WINDOW_LOCK_ASPECT";

/// Whether a start should carry the legacy [`ASPECT_LOCK_ENV`] switch:
/// aspect lock on, on a mode that supports it, against a bundle whose
/// `reims-ctl` cannot register a shape. A shape-capable bundle either
/// registers the shape (step within the bound) or ignores the switch
/// entirely, so it is never set there.
pub(crate) fn legacy_aspect_lock_env(config: &VmConfig, shape_supported: bool) -> bool {
    config.lock_aspect_ratio && config.graphics.supports_aspect_lock() && !shape_supported
}

/// Environment switches a drag-in-capable engine reads at start: the loopback
/// URL of the launcher bridge's `POST /host-drag` route (a window with a real
/// OS drop target reports live drag enter/over/leave/drop events there with
/// the dragged host paths and normalized position) and the persistent per-VM
/// token that route requires (see `crate::bridge::host_drag_token`; the guest
/// never learns it).
pub(crate) const HOST_DRAG_URL_ENV: &str = "REIMS_VGPU_WINDOW_HOST_DRAG_URL";
pub(crate) const HOST_DRAG_TOKEN_ENV: &str = "REIMS_VGPU_WINDOW_HOST_DRAG_TOKEN";

/// Environment switch a drag-out-capable engine reads at start: the full path
/// of the exchange directory. The launcher stages the dragged files inside
/// this directory and writes `request` (`gen=<generation>` then one absolute
/// path a line) and `ready` (`gen=<generation>` once the files are whole);
/// the engine writes `taken` when it takes the request and `result`
/// (`dropped` or `cancelled`) when its host drag ends. The engine refuses any
/// request path outside this directory (see `bridge::clipboard_sync` and
/// `bridge::drag_ingress`).
pub(crate) const DRAG_OUT_DIR_ENV: &str = "REIMS_VGPU_WINDOW_DRAG_OUT_DIR";

/// Whether a start should hand the engine the live host-drag env: the
/// bundle advertises the `host-drop` (host drag-in) capability AND the VM's
/// `drop_to_guest` toggle is on. The env is set even when no GUI bridge
/// will receive the events (a CLI in-process start): the engine then gets a
/// connection refusal on a drag and warns in its own log, which is
/// preferable to the toggle silently doing nothing in the GUI case.
/// (resume goes through the same `start`, so it inherits this.)
pub(crate) fn drag_in_env_enabled(capability: bool, drop_to_guest: bool) -> bool {
    capability && drop_to_guest
}

/// The `--graphics` value to pass at registration, if any.
///
/// A mode without a tool value ([`GraphicsMode::Lavapipe`], a diagnostic
/// render only) never passes the flag. A mode with a value passes it only
/// when the bundled tool advertises the flag in `create --help`; callers
/// refuse a safe-mode start on a tool without it instead of silently
/// booting the accelerated device the user tried to avoid.
pub(crate) fn graphics_flag_value(
    mode: GraphicsMode,
    flag_supported: bool,
) -> Option<&'static str> {
    if flag_supported {
        mode.ctl_value()
    } else {
        None
    }
}
