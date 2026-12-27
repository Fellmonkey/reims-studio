//! The daemon's bridge seam: fetch the manifest and one file from the
//! bearer-gated `/tools` route. Production is [`BridgeTransport`] over
//! [`BridgeClient`]; tests substitute a fake that records what was asked.

use std::path::{Path, PathBuf};

use crate::bridge::{AppResultStatus, BridgeClient, ExchangeError, TransferOutcome};
use crate::update::{AgentManifest, MAX_AGENT_BYTES, TOOLS_PREFIX, VERSION_MANIFEST_NAME};

/// Cap on the manifest body (it is a few short lines per file).
const MAX_MANIFEST_BYTES: u64 = 16 * 1024;

/// What the manifest route answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The payload's manifest.
    Manifest(AgentManifest),
    /// `403`: the VM's guest-tools switch is off.
    Off,
    /// `404`: no payload is staged (yet).
    Absent,
}

/// The bridge operations the daemon needs, one method per route read.
pub trait ToolsTransport {
    /// Fetches `/tools/guest-agent.version`.
    ///
    /// # Errors
    ///
    /// Returns the transport or parse failure.
    fn manifest(&mut self) -> Result<Fetched, String>;

    /// Streams `/tools/<name>` to `dest`, enforcing `size` as a hard bound,
    /// and verifies the SHA-256 before returning.
    ///
    /// # Errors
    ///
    /// Returns the transport, size or hash failure; `dest` may hold a
    /// partial file the caller removes.
    fn download(
        &mut self,
        name: &str,
        dest: &Path,
        size: u64,
        sha256: [u8; 32],
    ) -> Result<(), String>;

    /// Long-polls the root package channel for up to `wait_secs`.
    /// Implementations without the root channel answer `Ok(None)`.
    fn poll_root_job(&mut self, wait_secs: u64) -> Result<Option<Vec<u8>>, String> {
        let _ = wait_secs;
        Ok(None)
    }

    /// Posts one root package job result body.
    fn post_root_result(&mut self, body: &[u8]) -> Result<AppResultStatus, String> {
        let _ = body;
        Ok(AppResultStatus::Accepted)
    }
}

/// The production transport: a [`BridgeClient`] driven by a private
/// current-thread runtime (the daemon loop itself is synchronous).
pub struct BridgeTransport {
    /// Primary authority from the root conf first, then the fallback SLIRP
    /// gateways so a network-mode change never strands the daemon on a host
    /// it can no longer reach.
    clients: Vec<BridgeClient>,
    runtime: tokio::runtime::Runtime,
    scratch: PathBuf,
}

impl std::fmt::Debug for BridgeTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BridgeTransport")
            .field("authorities", &self.clients.len())
            .field("scratch", &self.scratch)
            .finish_non_exhaustive()
    }
}

impl BridgeTransport {
    /// Creates a transport for `authority` (`host:port`) authenticated with
    /// `token`; `scratch` holds the temporary manifest file.
    ///
    /// # Errors
    ///
    /// Returns the runtime build failure.
    pub fn new(
        authority: impl Into<String>,
        token: impl Into<String>,
        scratch: impl Into<PathBuf>,
    ) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("tools runtime: {error}"))?;
        Ok(Self {
            clients: vec![BridgeClient::new(authority, token)],
            runtime,
            scratch: scratch.into(),
        })
    }

    /// Adds fallback bridge authorities tried in order after the primary
    /// one. They share `token` and are only used until the daemon reconciles
    /// its root conf to the host the launcher now serves.
    #[must_use]
    pub fn with_fallback_authorities(
        mut self,
        authorities: impl IntoIterator<Item = impl Into<String>>,
        token: &str,
    ) -> Self {
        let existing: Vec<String> = self
            .clients
            .iter()
            .map(|client| client.authority().to_owned())
            .collect();
        for authority in authorities {
            let authority = authority.into();
            if !authority.is_empty() && !existing.contains(&authority) {
                self.clients
                    .push(BridgeClient::new(authority, token.to_owned()));
            }
        }
        self
    }
}

impl ToolsTransport for BridgeTransport {
    fn manifest(&mut self) -> Result<Fetched, String> {
        let tmp = self.scratch.join(format!(
            "{VERSION_MANIFEST_NAME}.daemon-{}",
            std::process::id()
        ));
        let path = format!("{TOOLS_PREFIX}{VERSION_MANIFEST_NAME}");
        let mut last = String::from("no bridge authority reached");
        for client in &self.clients {
            let result = self
                .runtime
                .block_on(client.download_to_file(&path, &tmp, |bytes| bytes > MAX_MANIFEST_BYTES));
            let fetched = match result {
                Ok(TransferOutcome::Completed { .. }) => std::fs::read_to_string(&tmp)
                    .map_err(|error| format!("manifest read: {error}"))
                    .and_then(|text| {
                        AgentManifest::parse(&text)
                            .map(Fetched::Manifest)
                            .ok_or_else(|| String::from("malformed tools manifest"))
                    }),
                Ok(TransferOutcome::Cancelled { .. }) => Err(String::from("manifest too large")),
                Err(ExchangeError::Status { status: 403, .. }) => Ok(Fetched::Off),
                Err(ExchangeError::Status { status: 404, .. }) => Ok(Fetched::Absent),
                Err(error) => Err(format!("manifest: {error}")),
            };
            match fetched {
                Ok(value) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Ok(value);
                }
                Err(detail) => {
                    let _ = std::fs::remove_file(&tmp);
                    last = detail;
                }
            }
        }
        Err(last)
    }

    fn download(
        &mut self,
        name: &str,
        dest: &Path,
        size: u64,
        sha256: [u8; 32],
    ) -> Result<(), String> {
        if size == 0 || size > MAX_AGENT_BYTES {
            return Err(format!("refusing a {size}-byte tool"));
        }
        let path = format!("{TOOLS_PREFIX}{name}");
        let mut last = String::from("no bridge authority reached");
        for client in &self.clients {
            let result = self
                .runtime
                .block_on(client.download_to_file(&path, dest, |bytes| bytes > size));
            let verified = (|| -> Result<(), String> {
                let outcome = result.map_err(|error| format!("{name}: {error}"))?;
                let bytes = match outcome {
                    TransferOutcome::Completed { bytes } => bytes,
                    TransferOutcome::Cancelled { bytes } => {
                        return Err(format!("{name} exceeded {size} bytes (at {bytes})"));
                    }
                };
                if bytes != size {
                    return Err(format!(
                        "{name} size mismatch: expected {size} bytes, got {bytes}"
                    ));
                }
                let actual =
                    std::fs::read(dest).map_err(|error| format!("{name} read: {error}"))?;
                use sha2::Digest as _;
                let digest = sha2::Sha256::digest(&actual);
                let mut actual_hash = [0_u8; 32];
                actual_hash.copy_from_slice(&digest);
                if actual.len() as u64 != size || actual_hash != sha256 {
                    return Err(format!("{name} sha256 mismatch"));
                }
                Ok(())
            })();
            match verified {
                Ok(()) => return Ok(()),
                Err(detail) => {
                    let _ = std::fs::remove_file(dest);
                    last = detail;
                }
            }
        }
        Err(last)
    }

    fn poll_root_job(&mut self, wait_secs: u64) -> Result<Option<Vec<u8>>, String> {
        let mut last = String::from("no bridge authority reached");
        for client in &self.clients {
            match self.runtime.block_on(client.longpoll_app_job(
                true,
                "guest-tools-daemon",
                wait_secs,
            )) {
                Ok(job) => return Ok(job),
                Err(error) => last = format!("root poll: {error}"),
            }
        }
        Err(last)
    }

    fn post_root_result(&mut self, body: &[u8]) -> Result<AppResultStatus, String> {
        let mut last = String::from("no bridge authority reached");
        for client in &self.clients {
            match self.runtime.block_on(client.post_app_result(true, body)) {
                Ok(status) => return Ok(status),
                Err(error) => last = format!("root result: {error}"),
            }
        }
        Err(last)
    }
}
