//! Capture-device abstraction behind the hub.
//!
//! One capture set per uplink (a receive handle, a wire-TX handle and a
//! host-injection handle) is shared by every VM bridge on that uplink. The
//! Windows backends live in `pcap_windows` (Npcap) and `tap_windows`
//! (TAP-Windows fallback); other platforms get an honest unsupported stub.

use crate::Error;

/// A live packet capture on one uplink interface.
pub trait CaptureDevice: Send + Sync {
    /// Blocks (with an internal 1s cap) until packets may be readable.
    ///
    /// Returns `Err(Error::CaptureClosed)` once the capture is shutting
    /// down; a plain timeout also returns `Ok(())` so callers re-check
    /// their own cancellation flag.
    fn wait_readable(&self) -> Result<(), Error>;

    /// Reads one captured Ethernet frame, or `Ok(None)` when drained.
    fn read_packet(&self) -> Result<Option<Vec<u8>>, Error>;

    /// Sends a guest frame to the physical wire.
    fn write_packet(&self, frame: &[u8]) -> Result<(), Error>;

    /// Injects a frame toward the host stack (no wire transmission).
    fn write_host_packet(&self, frame: &[u8]) -> Result<(), Error>;

    /// Rebuilds the underlying handles after an adapter disconnect.
    fn reopen(&self) -> Result<(), Error>;

    /// Wakes a blocked [`CaptureDevice::wait_readable`] for shutdown.
    fn signal_close(&self);

    /// Closes all handles. Idempotent.
    fn close(&self);
}
