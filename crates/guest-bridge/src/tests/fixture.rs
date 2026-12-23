//! Shared bridge fixture and raw-request helpers for the tests in
//! `tests.rs`: one loopback server per test, reached with raw HTTP.
//! Split out of `tests.rs` to keep every file reviewable.

use crate::BridgeConfig;
use crate::BridgeError;
use crate::SharedFolderMount;
use crate::serve_on;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) struct Fixture {
    pub(crate) _directory: tempfile::TempDir,
    pub(crate) address: SocketAddr,
    pub(crate) server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    pub(crate) share: PathBuf,
    /// The host-only guest-tools payload root (`guest-tools` beside the
    /// share), which the bridge serves at `/tools/...`.
    pub(crate) tools: PathBuf,
    pub(crate) extra: PathBuf,
    pub(crate) readonly: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

pub(crate) async fn fixture() -> Fixture {
    fixture_inner(false).await
}

/// A fixture whose config adds a writable `extra` folder and a read-only
/// `readonly` folder next to the default share for `/davf/...` tests.
pub(crate) async fn fixture_with_folders() -> Fixture {
    fixture_inner(true).await
}

/// A fixture serving one explicit clipboard policy; the returned handle
/// is the same `Arc` the running bridge reads, for live retunes.
pub(crate) async fn fixture_with_policy(
    policy: reims_core::contracts::ClipboardPolicy,
) -> (
    Fixture,
    std::sync::Arc<std::sync::RwLock<reims_core::contracts::ClipboardPolicy>>,
) {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = BridgeConfig::new(0, "secret", share.clone()).with_clipboard_policy(policy);
    let handle = config.clipboard_policy_handle();
    let server = tokio::spawn(serve_on(listener, config));
    (
        Fixture {
            _directory: directory,
            address,
            server,
            tools: share
                .parent()
                .expect("share has a parent")
                .join("guest-tools"),
            share,
            extra: PathBuf::from("unused"),
            readonly: PathBuf::from("unused"),
        },
        handle,
    )
}

/// A fixture whose bridge has `resolver` injected and the system DNS
/// policy on: the resolver is a public injection point a test can hold
/// requests open on to observe how many connections are handled at once.
pub(crate) async fn fixture_with_dns_resolver(
    resolver: std::sync::Arc<dyn crate::DnsResolver>,
) -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let config = BridgeConfig::new(0, "secret", share.clone())
        .with_dns_policy(reims_core::contracts::DnsConfig {
            mode: reims_core::contracts::DnsMode::System,
            ..reims_core::contracts::DnsConfig::off()
        })
        .with_dns_resolver(resolver);
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _directory: directory,
        address,
        server,
        tools: share
            .parent()
            .expect("share has a parent")
            .join("guest-tools"),
        share,
        extra: PathBuf::from("unused"),
        readonly: PathBuf::from("unused"),
    }
}

async fn fixture_inner(extra_folders: bool) -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let extra = if extra_folders {
        directory.path().join("extra")
    } else {
        directory.path().join("unused")
    };
    let readonly = if extra_folders {
        directory.path().join("readonly")
    } else {
        extra.clone()
    };
    if extra_folders {
        tokio::fs::create_dir_all(&readonly)
            .await
            .expect("readonly dir");
        tokio::fs::write(readonly.join("kept.txt"), b"kept")
            .await
            .expect("kept file");
    }
    let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bind");
    let mut config = BridgeConfig::new(0, "secret", share.clone());
    if extra_folders {
        config = config
            .with_folder(SharedFolderMount {
                id: String::from("extra"),
                dir: extra.clone(),
                writable: true,
            })
            .with_folder(SharedFolderMount {
                id: String::from("readonly"),
                dir: readonly.clone(),
                writable: false,
            });
    }
    let server = tokio::spawn(serve_on(listener, config));
    Fixture {
        _directory: directory,
        address,
        server,
        tools: share
            .parent()
            .expect("share has a parent")
            .join("guest-tools"),
        share,
        extra,
        readonly,
    }
}

pub(crate) async fn request(address: SocketAddr, raw: &[u8]) -> String {
    String::from_utf8_lossy(&request_bytes(address, raw).await).into_owned()
}

pub(crate) async fn request_bytes(address: SocketAddr, raw: &[u8]) -> Vec<u8> {
    // Retry only AddrInUse: parallel loopback churn can make a
    // connect pick a TIME_WAIT-colliding ephemeral source port.
    let mut stream = reims_testkit::connect_with_retry(address)
        .await
        .expect("connect");
    stream.write_all(raw).await.expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    response
}

/// Builds one authenticated request with a binary-safe body.
pub(crate) fn http_request(method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}

/// The body of a raw HTTP response (everything after the header separator).
pub(crate) fn response_body(response: &[u8]) -> &[u8] {
    response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(response, |position| &response[position + 4..])
}

/// Polls `GET /input/paste-pending` until its body equals `expected`, so a
/// test waits only as long as staging takes instead of a fixed sleep. The
/// deadline keeps a genuine regression failing loudly instead of spinning.
pub(crate) async fn wait_for_pending(address: SocketAddr, expected: &[u8]) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let response =
            request_bytes(address, &http_request("GET", "/input/paste-pending", b"")).await;
        if response_body(&response) == expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pending paste did not reach {expected:?} within the deadline"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// One authenticated request with extra headers and a body.
pub(crate) fn http_request_extra(
    method: &str,
    path: &str,
    extra_headers: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\n{extra_headers}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    raw
}
