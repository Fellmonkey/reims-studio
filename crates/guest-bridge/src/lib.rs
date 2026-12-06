//! Authenticated HTTP portal and clipboard sync for the guest.
//!
//! QEMU user networking exposes the host as `10.0.2.2`; the guest agent
//! connects to `http://10.0.2.2:<bridge_port>` with a bearer token. The
//! bridge itself binds to loopback only and uses no `guestfwd`.
//!
//! # Quick start
//!
//! ```no_run
//! use std::path::PathBuf;
//!
//! use reims_guest_bridge::{serve, BridgeConfig};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let config = BridgeConfig::new(8080, String::from("secret"), PathBuf::from("share"));
//! serve(config).await?;
//! # Ok(())
//! # }
//! ```

mod dav;
mod http;
mod server;

#[cfg(test)]
mod tests;

pub use server::{serve, serve_on};

use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;
use tokio::sync::Mutex;

/// Address of the host in the SLIRP network.
pub const SLIRP_GATEWAY: &str = "10.0.2.2";
/// Maximum accepted request body for clipboard and file-portal uploads.
pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Maximum kept length of the guest agent's network report, in characters.
pub const MAX_NETWORK_REPORT_CHARS: usize = 8192;
/// Maximum accepted WebDAV upload, streamed to disk instead of buffered.
pub const MAX_DAV_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum accepted header size.
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Failures of the guest bridge.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// sockets or file I/O failed.
    #[error("bridge I/O failure: {0}")]
    Io(#[from] std::io::Error),
    /// The request exceeded a size or time limit.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// A connection timed out.
    #[error("request timed out")]
    Timeout,
}

/// Configuration of one bridge instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeConfig {
    /// TCP port on loopback, reachable from the guest via `10.0.2.2`.
    pub port: u16,
    /// Bearer token shared with the guest agent.
    pub token: String,
    /// Directory for the file portal.
    pub share_dir: PathBuf,
}

impl BridgeConfig {
    /// Creates a bridge configuration.
    pub fn new(port: u16, token: impl Into<String>, share_dir: impl Into<PathBuf>) -> Self {
        Self {
            port,
            token: token.into(),
            share_dir: share_dir.into(),
        }
    }
}

struct State {
    token: String,
    share_dir: PathBuf,
    clipboard: Mutex<String>,
    /// The guest agent's last network report: its interface addresses and
    /// default gateway, as text lines.
    network_report: Mutex<String>,
}
