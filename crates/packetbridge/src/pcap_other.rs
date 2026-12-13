//! Non-Windows capture stub (honest `Unsupported`).

use std::sync::Arc;

use crate::Error;
use crate::capture::CaptureDevice;

/// Whether Npcap is installed. Always unsupported off Windows in this build.
pub fn available() -> Result<(), Error> {
    Err(Error::Unsupported(
        "packet capture (Npcap/wpcap) is Windows-only in this build",
    ))
}

/// Opens a capture pair. Always unsupported off Windows in this build.
pub fn open_capture(_guid: &str, _promiscuous: bool) -> Result<Arc<dyn CaptureDevice>, Error> {
    Err(Error::Unsupported(
        "packet capture (Npcap/wpcap) is Windows-only in this build",
    ))
}
