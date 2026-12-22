//! The guest DNS proxy (`guest-agent --dns-proxy`): a root daemon on
//! `127.0.0.1:53` (UDP and TCP) forwarding every DNS wire query to the
//! host bridge's `POST /dns-query`, so the guest resolver never talks
//! to the outside directly once `apply-dns.sh` points it here.
//!
//! Configuration comes from the environment (`REIMS_BRIDGE_HOST` /
//! `REIMS_BRIDGE_PORT` / `REIMS_BRIDGE_TOKEN`, `REIMS_DNS_PROXY_PORT`
//! to move the listen port, `REIMS_DNS_PROXY_CONF` for a config file
//! the apply script writes mode 0600 and the daemon reloads on mtime
//! change every 10 s). Upstream budget is 5 s; failures answer SERVFAIL
//! locally. A response over 512 bytes to a query without EDNS is
//! truncated with TC=1, per RFC 1035/6891, so UDP clients retry on TCP.
//!
//! The daemon is deliberately not supervised by the clipboard agent:
//! it is a separate LaunchDaemon (`studio.reims.dns-proxy`) with its
//! own lifecycle, and a clipboard-agent restart must never flap the
//! guest's DNS.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{RwLock, Semaphore};

use crate::agent::{SLIRP_BRIDGE_PORT, SLIRP_GATEWAY_HOST};
use crate::bridge::BridgeClient;

/// Listen port when `REIMS_DNS_PROXY_PORT` names none: the DNS port
/// itself (the daemon runs as root in the guest).
pub const DNS_PROXY_DEFAULT_PORT: u16 = 53;
/// Status file the daemon heartbeats and the clipboard agent's
/// network report reads (`dns_active`/`dns_stale`).
pub const DNS_STATUS_PATH: &str = "/private/etc/reims-host-dns/status";
/// Upstream budget per forwarded query.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);
/// Concurrent forwarded queries (a guest resolver rarely exceeds a
/// handful; past this, extra UDP questions get a local SERVFAIL).
const MAX_CONCURRENT_QUERIES: usize = 32;
/// Config reload cadence (mtime checked against the loaded file).
const RELOAD_INTERVAL: Duration = Duration::from_secs(10);
/// A status heartbeat older than this reads as stale in the report
/// (the daemon writes every [`RELOAD_INTERVAL`]).
const STATUS_STALE_AFTER: Duration = Duration::from_secs(30);
/// DNS header length.
const HEADER_LEN: usize = 12;
/// Classic UDP DNS ceiling without EDNS.
const UDP_TRUNCATE_LIMIT: usize = 512;

/// Failures of the DNS proxy (startup configuration and binds). A
/// failed upstream query is not one of these: it answers SERVFAIL.
#[derive(Debug, thiserror::Error)]
pub enum DnsProxyError {
    /// The configuration is missing or malformed.
    #[error("dns proxy configuration: {0}")]
    Config(String),
    /// A socket could not be bound.
    #[error("dns proxy bind: {0}")]
    Bind(String),
}

/// The daemon's view of one config file (`REIMS_DNS_PROXY_CONF`):
/// `host=`, `port=` (bridge port) and `token=` lines, `#` comments
/// ignored. Every field is optional here; environment overrides and
/// defaults fill the gaps at load time.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DnsProxyConfFile {
    /// Bridge host (`REIMS_BRIDGE_HOST`).
    pub host: Option<String>,
    /// Bridge port.
    pub port: Option<u16>,
    /// Bridge bearer token.
    pub token: Option<String>,
}

/// Parses one config file's text.
///
/// # Errors
///
/// Returns [`DnsProxyError::Config`] on a malformed `port=` value.
pub fn parse_dns_proxy_conf(text: &str) -> Result<DnsProxyConfFile, DnsProxyError> {
    let mut conf = DnsProxyConfFile::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "host" if !value.is_empty() => conf.host = Some(value.to_owned()),
            "token" if !value.is_empty() => conf.token = Some(value.to_owned()),
            "port" if !value.is_empty() => {
                conf.port = Some(value.parse::<u16>().map_err(|_| {
                    DnsProxyError::Config(format!("conf file: bad bridge port '{value}'"))
                })?);
            }
            _ => {}
        }
    }
    Ok(conf)
}

/// Runtime configuration of the DNS proxy daemon.
#[derive(Debug, Clone)]
pub struct DnsProxyConfig {
    /// Bridge authority (`host:port` of the host through SLIRP).
    authority: String,
    /// Bridge bearer token.
    token: String,
    /// Listen port on 127.0.0.1 (both transports).
    listen_port: u16,
    /// Config file reloaded on mtime change, when named.
    conf_path: Option<PathBuf>,
    /// Status heartbeat file (see [`DNS_STATUS_PATH`]).
    status_path: PathBuf,
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl DnsProxyConfig {
    /// A config for `authority`/`token` listening on `listen_port`
    /// (direct construction for tests and fixtures).
    #[must_use]
    pub fn new(authority: impl Into<String>, token: impl Into<String>, listen_port: u16) -> Self {
        Self {
            authority: authority.into(),
            token: token.into(),
            listen_port,
            conf_path: None,
            status_path: PathBuf::from(DNS_STATUS_PATH),
        }
    }

    /// Points the daemon at a config file (reloaded on mtime change).
    #[must_use]
    pub fn with_conf_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.conf_path = Some(path.into());
        self
    }

    /// Points the status heartbeat at `path` (tests).
    #[must_use]
    pub fn with_status_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.status_path = path.into();
        self
    }

    /// The loaded config file's mtime, the reload watermark.
    fn conf_mtime(&self) -> Option<SystemTime> {
        self.conf_path
            .as_ref()
            .and_then(|path| std::fs::metadata(path).ok())
            .and_then(|meta| meta.modified().ok())
    }

    /// Builds the daemon configuration from the environment (the
    /// LaunchDaemon's `EnvironmentVariables` plus the apply script's
    /// config file). `REIMS_DNS_PROXY_CONF` names a file that must
    /// exist and parse — a broken file is a loud startup failure, not
    /// a silent fallback to env values the script may have rotated
    /// away from. Individual `REIMS_BRIDGE_*` variables override the
    /// file's fields when set.
    ///
    /// # Errors
    ///
    /// Returns [`DnsProxyError::Config`] when the token is missing or
    /// malformed, the listen port does not parse, or the config file
    /// cannot be read or parsed.
    pub fn from_env() -> Result<Self, DnsProxyError> {
        let listen_port = match env_non_empty("REIMS_DNS_PROXY_PORT") {
            Some(value) => value.parse::<u16>().map_err(|_| {
                DnsProxyError::Config(format!(
                    "REIMS_DNS_PROXY_PORT '{value}' is not a port number"
                ))
            })?,
            None => DNS_PROXY_DEFAULT_PORT,
        };
        // Port 0 is legal here: `run` binds UDP on an ephemeral port
        // and puts TCP on the same port (retrying collisions), then
        // publishes the chosen port in the status file. The daemon
        // in production still defaults to 53; port 0 exists for
        // tests and other embedders that must not pin a fixed port.
        let mut host: Option<String> = None;
        let mut bridge_port: Option<u16> = None;
        let mut token: Option<String> = None;
        let conf_path = env_non_empty("REIMS_DNS_PROXY_CONF").map(PathBuf::from);
        if let Some(path) = &conf_path {
            let text = std::fs::read_to_string(path).map_err(|error| {
                DnsProxyError::Config(format!(
                    "cannot read dns proxy conf {}: {error}",
                    path.display()
                ))
            })?;
            let file = parse_dns_proxy_conf(&text)?;
            host = file.host;
            bridge_port = file.port;
            token = file.token;
        }
        if let Some(value) = env_non_empty("REIMS_BRIDGE_HOST") {
            host = Some(value);
        }
        if let Some(value) = env_non_empty("REIMS_BRIDGE_TOKEN") {
            token = Some(value);
        }
        if let Some(value) = env_non_empty("REIMS_BRIDGE_PORT") {
            bridge_port = Some(value.parse::<u16>().map_err(|_| {
                DnsProxyError::Config(format!("REIMS_BRIDGE_PORT '{value}' is not a port number"))
            })?);
        }
        let host = host.unwrap_or_else(|| String::from(SLIRP_GATEWAY_HOST));
        let bridge_port = bridge_port.unwrap_or(SLIRP_BRIDGE_PORT);
        let token = token.ok_or_else(|| {
            DnsProxyError::Config(String::from(
                "REIMS_BRIDGE_TOKEN is required (env or REIMS_DNS_PROXY_CONF file)",
            ))
        })?;
        let config = Self::new(format!("{host}:{bridge_port}"), token, listen_port)
            .with_conf_path_opt(conf_path);
        config.validate()?;
        Ok(config)
    }

    fn with_conf_path_opt(mut self, path: Option<PathBuf>) -> Self {
        self.conf_path = path;
        self
    }

    /// Reloads the config file (when named) over the current values:
    /// the file wins field by field, environment overrides were
    /// already applied at startup and keep applying over it. A file
    /// that fails to parse keeps the running config (the daemon logs
    /// and carries on; the apply script only rewrites the file
    /// atomically between valid states).
    fn reload(&self) -> Result<Self, DnsProxyError> {
        let Some(path) = &self.conf_path else {
            return Ok(self.clone());
        };
        let text = std::fs::read_to_string(path).map_err(|error| {
            DnsProxyError::Config(format!(
                "cannot read dns proxy conf {}: {error}",
                path.display()
            ))
        })?;
        let file = parse_dns_proxy_conf(&text)?;
        let mut reloaded = self.clone();
        // env overrides, exactly as at startup.
        if let Some(value) = env_non_empty("REIMS_BRIDGE_HOST") {
            reloaded.authority = format!("{}:{}", value, self.authority_port());
        } else if let Some(host) = file.host {
            reloaded.authority = format!("{host}:{}", self.authority_port());
        }
        if let Some(value) = env_non_empty("REIMS_BRIDGE_PORT") {
            let port = value.parse::<u16>().map_err(|_| {
                DnsProxyError::Config(format!("REIMS_BRIDGE_PORT '{value}' is not a port number"))
            })?;
            reloaded.authority = format!("{}:{port}", self.authority_host());
        } else if let Some(port) = file.port {
            reloaded.authority = format!("{}:{port}", self.authority_host());
        }
        if let Some(value) = env_non_empty("REIMS_BRIDGE_TOKEN") {
            reloaded.token = value;
        } else if let Some(token) = file.token {
            reloaded.token = token;
        }
        reloaded.validate()?;
        Ok(reloaded)
    }

    fn authority_host(&self) -> &str {
        self.authority
            .rsplit_once(':')
            .map_or(self.authority.as_str(), |(host, _)| host)
    }

    fn authority_port(&self) -> &str {
        self.authority.rsplit_once(':').map_or("", |(_, port)| port)
    }

    /// The token must be usable as a bearer credential: non-empty and
    /// whitespace-free (the launcher mints 32-hex-digit tokens; the
    /// file/env spelling is what's checked here, not the minting).
    fn validate(&self) -> Result<(), DnsProxyError> {
        if self.token.is_empty() || self.token.chars().any(char::is_whitespace) {
            return Err(DnsProxyError::Config(String::from(
                "bridge token must be non-empty and contain no whitespace",
            )));
        }
        // A listen port of 0 is valid: `run` resolves it to an
        // ephemeral UDP port and binds TCP on the same port.
        if self.authority.rsplit_once(':').is_none() {
            return Err(DnsProxyError::Config(format!(
                "bridge authority '{}' has no port",
                self.authority
            )));
        }
        Ok(())
    }

    fn client(&self) -> BridgeClient {
        BridgeClient::new(self.authority.clone(), self.token.clone())
    }
}

/// Reads the daemon status heartbeat at `path` as of `now`:
/// `(active, stale)`. A missing or inactive file is `(false, false)`;
/// `active` is the file's `active=1` line, `stale` an mtime older
/// than `STATUS_STALE_AFTER` (the daemon beats every reload tick).
#[must_use]
pub fn dns_status_at(path: &Path, now: SystemTime) -> (bool, bool) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (false, false);
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return (false, false);
    };
    let active = text.lines().any(|line| line.trim() == "active=1");
    if !active {
        return (false, false);
    }
    let stale = meta
        .modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age > STATUS_STALE_AFTER);
    (true, stale)
}

/// The live daemon status (see [`dns_status_at`]) for the clipboard
/// agent's network report.
#[must_use]
pub fn dns_status() -> (bool, bool) {
    dns_status_at(Path::new(DNS_STATUS_PATH), SystemTime::now())
}

/// Writes one status heartbeat; best-effort (a status file that
/// cannot be written degrades the report, never the proxy). The
/// `port=` line names the bound listen port — for a config port of
/// 0 it is the ephemeral port `run` resolved, so embedders and
/// tests can find the proxy without a fixed port.
fn write_status(path: &Path, port: u16) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |dur| dur.as_secs());
    let _ = std::fs::write(path, format!("active=1\nupdated={secs}\nport={port}\n"));
}

// --- DNS wire helpers (header/question only; records are skipped
// structurally, never interpreted) ---

fn header_u16(message: &[u8], offset: usize) -> Option<u16> {
    message
        .get(offset..offset + 2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Offset just past the qname starting at `offset` (compression
/// pointers end the name in two bytes), or `None` when malformed.
fn question_end(message: &[u8], mut offset: usize) -> Option<usize> {
    loop {
        let length = usize::from(*message.get(offset)?);
        if length == 0 {
            return Some(offset + 1);
        }
        if length & 0xC0 != 0 {
            // A pointer is a complete name in place (2 bytes); the
            // question section of a query never carries one, but
            // answer sections do — the walker accepts both so record
            // skipping shares this code.
            return Some(offset + 2);
        }
        offset += 1 + length;
        message.get(offset..offset)?;
    }
}

/// Whether the query's additional section carries an OPT record
/// (EDNS): walks question + answer/authority records (a query has
/// none) and inspects the additional records' types. Any parse
/// failure reads as "no EDNS" — the conservative truncation side.
fn query_has_edns(query: &[u8]) -> bool {
    let Some(mut offset) = question_end(query, HEADER_LEN) else {
        return false;
    };
    offset += 4; // qtype + qclass
    let skip_records = |mut offset: usize, count: u16| -> Option<usize> {
        for _ in 0..count {
            offset = question_end(query, offset)?;
            let rtype_end = offset + 10;
            let rdlen = usize::from(header_u16(query, offset + 8)?);
            offset = rtype_end.checked_add(rdlen)?;
            query.get(offset..offset)?;
        }
        Some(offset)
    };
    let sections = [
        header_u16(query, 6).unwrap_or(0),
        header_u16(query, 8).unwrap_or(0),
    ];
    for count in sections {
        let Some(next) = skip_records(offset, count) else {
            return false;
        };
        offset = next;
    }
    let additional = header_u16(query, 10).unwrap_or(0);
    for _ in 0..additional {
        let Some(name_end) = question_end(query, offset) else {
            return false;
        };
        let Some(rtype) = header_u16(query, name_end) else {
            return false;
        };
        if rtype == 41 {
            return true; // OPT
        }
        let Some(rdlen) = header_u16(query, name_end + 8) else {
            return false;
        };
        offset = name_end + 10 + usize::from(rdlen);
    }
    false
}

/// A local SERVFAIL answer to `query` (id and RD echoed, question
/// echoed when it parses), for upstream failures and semaphore
/// overload — the guest resolver must see DNS shape, never silence.
fn servfail_response(query: &[u8]) -> Vec<u8> {
    let id = header_u16(query, 0).unwrap_or(0);
    let flags = header_u16(query, 2).unwrap_or(0);
    let (qdcount, question) = match question_end(query, HEADER_LEN)
        .and_then(|end| query.get(end + 4..end + 4).map(|_| end + 4))
    {
        Some(end) if end <= query.len() => (1_u16, &query[HEADER_LEN..end]),
        _ => (0, &[][..]),
    };
    let mut response = Vec::with_capacity(HEADER_LEN + question.len());
    response.extend_from_slice(&id.to_be_bytes());
    // QR + RD echo + SERVFAIL(2); RA clear (we are the recursion point).
    response.extend_from_slice(&(0x8000 | (flags & 0x0100) | 2).to_be_bytes());
    response.extend_from_slice(&qdcount.to_be_bytes());
    response.extend_from_slice(&0_u16.to_be_bytes());
    response.extend_from_slice(&0_u16.to_be_bytes());
    response.extend_from_slice(&0_u16.to_be_bytes());
    response.extend_from_slice(question);
    response
}

/// Truncates an over-512 answer for a no-EDNS UDP client: header with
/// TC set, question echoed, no records — the RFC signal to retry on
/// TCP, where the full answer waits.
fn truncated_response(response: &[u8]) -> Vec<u8> {
    let id = header_u16(response, 0).unwrap_or(0);
    let flags = header_u16(response, 2).unwrap_or(0);
    let (qdcount, question) = match question_end(response, HEADER_LEN)
        .and_then(|end| response.get(end + 4..end + 4).map(|_| end + 4))
    {
        Some(end) if end <= response.len() => (1_u16, &response[HEADER_LEN..end]),
        _ => (0, &[][..]),
    };
    let mut out = Vec::with_capacity(HEADER_LEN + question.len());
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(flags | 0x0200).to_be_bytes()); // TC
    out.extend_from_slice(&qdcount.to_be_bytes());
    out.extend_from_slice(&0_u16.to_be_bytes());
    out.extend_from_slice(&0_u16.to_be_bytes());
    out.extend_from_slice(&0_u16.to_be_bytes());
    out.extend_from_slice(question);
    out
}

/// Forwards one query and shapes the answer for its transport: TCP
/// gets the full response, UDP truncates over 512 without EDNS, and
/// every upstream failure becomes a local SERVFAIL.
async fn forward(config: &RwLock<DnsProxyConfig>, query: &[u8], over_tcp: bool) -> Vec<u8> {
    let client = {
        let snapshot = config.read().await;
        snapshot.client()
    };
    let upstream = tokio::time::timeout(UPSTREAM_TIMEOUT, client.post_dns_query(query)).await;
    let result = match upstream {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(crate::bridge::ExchangeError::Timeout),
    };
    match result {
        Ok(bytes) => {
            if !over_tcp && bytes.len() > UDP_TRUNCATE_LIMIT && !query_has_edns(query) {
                truncated_response(&bytes)
            } else {
                bytes
            }
        }
        Err(_) => servfail_response(query),
    }
}

/// Runs the proxy until the task is aborted (the binary loops
/// forever; tests abort their spawn). Binds UDP and TCP on
/// 127.0.0.1:listen_port — or, for a listen port of 0, on an
/// ephemeral port chosen for UDP and shared with TCP — heartbeats
/// the status file (naming the bound port), reloads the config
/// file on mtime change.
///
/// # Errors
///
/// Returns [`DnsProxyError`] when the initial config is invalid or a
/// listen socket cannot be bound — both loud startup failures.
pub async fn run(config: DnsProxyConfig) -> Result<(), DnsProxyError> {
    config.validate()?;
    let state = Arc::new(RwLock::new(config));
    let configured_port = state.read().await.listen_port;
    // A configured port of 0 asks for an ephemeral port shared by
    // both transports: bind UDP on port 0 first, learn the chosen
    // port, then bind TCP on that same port. The TCP bind can lose
    // the race to another process that grabbed the port between
    // the two binds, so retry the pair (fresh UDP port each time)
    // a few times before failing loudly.
    const EPHEMERAL_BIND_ATTEMPTS: u32 = 10;
    let (udp, tcp) = if configured_port != 0 {
        let listen: SocketAddr = ([127, 0, 0, 1], configured_port).into();
        let udp = UdpSocket::bind(listen)
            .await
            .map_err(|error| DnsProxyError::Bind(format!("udp {listen}: {error}")))?;
        let tcp = TcpListener::bind(listen)
            .await
            .map_err(|error| DnsProxyError::Bind(format!("tcp {listen}: {error}")))?;
        (udp, tcp)
    } else {
        let mut bound = None;
        let mut last_error = String::from("no ephemeral bind attempt ran");
        for _ in 0..EPHEMERAL_BIND_ATTEMPTS {
            let udp = match UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0_u16))).await {
                Ok(socket) => socket,
                Err(error) => {
                    last_error = format!("udp 127.0.0.1:0: {error}");
                    continue;
                }
            };
            let port = udp.local_addr().map_or(0, |addr| addr.port());
            if port == 0 {
                last_error = String::from("udp 127.0.0.1:0: kernel assigned no port");
                continue;
            }
            let listen: SocketAddr = ([127, 0, 0, 1], port).into();
            match TcpListener::bind(listen).await {
                Ok(tcp) => {
                    bound = Some((udp, tcp, port));
                    break;
                }
                Err(error) => {
                    last_error = format!("tcp {listen}: {error}");
                }
            }
        }
        let (udp, tcp, port) = bound.ok_or_else(|| {
            DnsProxyError::Bind(format!(
                "ephemeral port: no free UDP+TCP pair after {EPHEMERAL_BIND_ATTEMPTS} attempts ({last_error})"
            ))
        })?;
        // Publish the resolved port so status heartbeats (and any
        // reload snapshot) name the port actually bound.
        state.write().await.listen_port = port;
        (udp, tcp)
    };
    let bound_snapshot = state.read().await.clone();
    write_status(&bound_snapshot.status_path, bound_snapshot.listen_port);
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_QUERIES));

    // Reload + heartbeat ticker.
    let reload_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut mtime = reload_state.read().await.conf_mtime();
        let mut ticker = tokio::time::interval(RELOAD_INTERVAL);
        ticker.tick().await; // consume the immediate first tick
        loop {
            ticker.tick().await;
            let snapshot = reload_state.read().await.clone();
            let current = snapshot.conf_mtime();
            if snapshot.conf_path.is_some() && current != mtime {
                mtime = current;
                match snapshot.reload() {
                    Ok(reloaded) => *reload_state.write().await = reloaded,
                    Err(error) => eprintln!("guest-agent dns-proxy: reload failed: {error}"),
                }
            }
            write_status(&snapshot.status_path, snapshot.listen_port);
        }
    });

    let udp_state = Arc::clone(&state);
    let udp_semaphore = Arc::clone(&semaphore);
    let udp = Arc::new(udp);
    tokio::spawn(async move {
        let mut buffer = vec![0_u8; 65535];
        loop {
            let Ok((len, peer)) = udp.recv_from(&mut buffer).await else {
                continue;
            };
            let query = buffer[..len].to_vec();
            let permit = match udp_semaphore.clone().try_acquire_owned() {
                Ok(permit) => permit,
                Err(_) => {
                    // Over the concurrency budget: answer SERVFAIL locally
                    // and keep the receive loop free.
                    let _ = udp.send_to(&servfail_response(&query), peer).await;
                    continue;
                }
            };
            let sender = Arc::clone(&udp);
            let state = Arc::clone(&udp_state);
            tokio::spawn(async move {
                // Forward on a spawned task: a slow upstream must not
                // stall the receive loop — the semaphore really caps
                // concurrent forwards instead of serializing them.
                let response = forward(&state, &query, false).await;
                drop(permit);
                let _ = sender.send_to(&response, peer).await;
            });
        }
    });

    loop {
        let Ok((mut stream, _)) = tcp.accept().await else {
            continue;
        };
        let task_state = Arc::clone(&state);
        let task_semaphore = Arc::clone(&semaphore);
        tokio::spawn(async move {
            loop {
                let mut length_bytes = [0_u8; 2];
                if stream.read_exact(&mut length_bytes).await.is_err() {
                    return;
                }
                let length = usize::from(u16::from_be_bytes(length_bytes));
                if length == 0 {
                    return;
                }
                let mut query = vec![0_u8; length];
                if stream.read_exact(&mut query).await.is_err() {
                    return;
                }
                let response = match task_semaphore.clone().try_acquire_owned() {
                    Ok(permit) => {
                        let answer = forward(&task_state, &query, true).await;
                        drop(permit);
                        answer
                    }
                    Err(_) => servfail_response(&query),
                };
                let Ok(response_len) = u16::try_from(response.len()) else {
                    return;
                };
                if stream.write_all(&response_len.to_be_bytes()).await.is_err() {
                    return;
                }
                if stream.write_all(&response).await.is_err() {
                    return;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(id: u16, flags: u16, arcount: u16) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(&id.to_be_bytes());
        wire.extend_from_slice(&flags.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&arcount.to_be_bytes());
        for label in ["example", "com"] {
            wire.push(u8::try_from(label.len()).expect("label fits"));
            wire.extend_from_slice(label.as_bytes());
        }
        wire.push(0);
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire
    }

    /// Appends one OPT pseudo-record (root name, type 41, class 4096,
    /// ttl 0, rdlen 0) to a query built with arcount 1.
    fn with_edns(mut wire: Vec<u8>) -> Vec<u8> {
        wire.push(0);
        wire.extend_from_slice(&41_u16.to_be_bytes());
        wire.extend_from_slice(&4096_u16.to_be_bytes());
        wire.extend_from_slice(&0_u32.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire
    }

    #[test]
    fn edns_detection_reads_the_additional_section() {
        assert!(!query_has_edns(&query(1, 0x0100, 0)));
        assert!(query_has_edns(&with_edns(query(1, 0x0100, 1))));
        // An additional A record is not EDNS.
        let mut wire = query(1, 0x0100, 1);
        wire.push(0);
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&0_u32.to_be_bytes());
        wire.extend_from_slice(&4_u16.to_be_bytes());
        wire.extend_from_slice(&[192, 0, 2, 1]);
        assert!(!query_has_edns(&wire));
        assert!(!query_has_edns(b"\x00"));
    }

    #[test]
    fn truncation_sets_tc_and_keeps_only_the_question() {
        let mut response = query(0x1234, 0x8180, 0);
        // ANCOUNT 1 + padding record standing in for a big answer.
        response[6..8].copy_from_slice(&1_u16.to_be_bytes());
        response.extend(std::iter::repeat_n(b'x', 600));
        assert!(response.len() > UDP_TRUNCATE_LIMIT);
        let truncated = truncated_response(&response);
        assert!(truncated.len() < UDP_TRUNCATE_LIMIT);
        assert_eq!(header_u16(&truncated, 0), Some(0x1234));
        assert_ne!(header_u16(&truncated, 2).unwrap_or(0) & 0x0200, 0, "TC set");
        assert_eq!(header_u16(&truncated, 4), Some(1), "question echoed");
        assert_eq!(header_u16(&truncated, 6), Some(0), "no records");
        assert_eq!(&truncated[12..], &response[12..response.len() - 600]);
    }

    #[test]
    fn servfail_echoes_id_rd_and_question() {
        let request = query(0x00FF, 0x0100, 0);
        let failed = servfail_response(&request);
        assert_eq!(header_u16(&failed, 0), Some(0x00FF));
        let flags = header_u16(&failed, 2).expect("flags");
        assert_ne!(flags & 0x8000, 0, "QR set");
        assert_eq!(flags & 0xF, 2, "SERVFAIL");
        assert_ne!(flags & 0x0100, 0, "RD echoed");
        assert_eq!(&failed[12..], &request[12..]);
    }

    #[test]
    fn conf_file_parses_host_port_token_and_comments() {
        let conf = parse_dns_proxy_conf(
            "# reims dns proxy\nhost=10.0.2.2\nport = 18080 # bridge\ntoken=0123456789abcdef0123456789abcdef\nunknown=x\n",
        )
        .expect("conf parses");
        assert_eq!(conf.host.as_deref(), Some("10.0.2.2"));
        assert_eq!(conf.port, Some(18080));
        assert_eq!(
            conf.token.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert!(
            parse_dns_proxy_conf("port=banana\n").is_err(),
            "a bad port is loud"
        );
    }

    #[test]
    fn token_validation_is_nonempty_and_whitespace_free() {
        for (token, ok) in [
            ("0123456789abcdef0123456789abcdef", true),
            ("secret", true),
            ("", false),
            ("has space", false),
            ("tab\ttoken", false),
        ] {
            let config = DnsProxyConfig::new("10.0.2.2:8080", token, DNS_PROXY_DEFAULT_PORT);
            assert_eq!(config.validate().is_ok(), ok, "{token:?}");
        }
    }

    #[test]
    fn status_reads_active_and_stale() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("status");
        let now = SystemTime::now();
        assert_eq!(dns_status_at(&path, now), (false, false), "missing file");
        std::fs::write(&path, "active=1\nupdated=1\n").expect("write status");
        assert_eq!(dns_status_at(&path, now), (true, false), "fresh heartbeat");
        // Age the mtime past the stale horizon via a 0-duration
        // check against a future `now` instead.
        let later = now + STATUS_STALE_AFTER + Duration::from_secs(1);
        assert_eq!(
            dns_status_at(&path, later),
            (true, true),
            "old heartbeat is stale"
        );
        std::fs::write(&path, "active=0\n").expect("write inactive");
        assert_eq!(dns_status_at(&path, now), (false, false));
    }
}
