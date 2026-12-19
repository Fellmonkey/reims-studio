#![expect(
    clippy::expect_used,
    reason = "integration fixture failures must fail loudly with the step named"
)]
//! The guest DNS proxy against the real `reims-guest-bridge` server:
//! a fake host resolver answers on the bridge, the proxy on an
//! ephemeral loopback port (config port 0, resolved port read from
//! its status file) forwards UDP and TCP, and oversized UDP answers
//! without EDNS truncate with TC=1.

use std::sync::Arc;
use std::time::Duration;

use reims_core::contracts::{DEFAULT_DOH_ENDPOINT, DnsConfig, DnsMode};
use reims_guest_agent::dns_proxy::{DnsProxyConfig, parse_dns_proxy_conf, run};
use reims_guest_bridge::{BridgeConfig, DnsError, DnsResolver, serve_on};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

/// Builds one DNS QUERY wire message (RD set, one A question, no EDNS).
fn query(id: u16, name: &str) -> Vec<u8> {
    let mut wire = Vec::new();
    wire.extend_from_slice(&id.to_be_bytes());
    wire.extend_from_slice(&0x0100_u16.to_be_bytes());
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    for label in name.split('.') {
        wire.push(u8::try_from(label.len()).expect("label fits"));
        wire.extend_from_slice(label.as_bytes());
    }
    wire.push(0);
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire
}

/// Answer with one A record (or, when `pad` is set, a TXT record
/// padded past the 512-byte UDP ceiling).
fn answer(query: &[u8], pad: bool) -> Vec<u8> {
    let mut wire = Vec::new();
    wire.extend_from_slice(&query[0..2]);
    wire.extend_from_slice(&0x8180_u16.to_be_bytes());
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    wire.extend_from_slice(&query[12..]);
    wire.extend_from_slice(&[0xC0, 0x0C]);
    if pad {
        wire.extend_from_slice(&16_u16.to_be_bytes()); // TXT
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&60_u32.to_be_bytes());
        // Three 255-byte character-strings: >512 total.
        let chunk = [b'x'; 255];
        let mut rdata = Vec::new();
        for _ in 0..3 {
            rdata.push(255_u8);
            rdata.extend_from_slice(&chunk);
        }
        wire.extend_from_slice(
            &u16::try_from(rdata.len())
                .expect("rdlen fits")
                .to_be_bytes(),
        );
        wire.extend_from_slice(&rdata);
    } else {
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&60_u32.to_be_bytes());
        wire.extend_from_slice(&4_u16.to_be_bytes());
        wire.extend_from_slice(&[192, 0, 2, 1]);
    }
    wire
}

#[derive(Debug)]
struct FakeResolver;

impl DnsResolver for FakeResolver {
    fn resolve(&self, _config: &DnsConfig, query: &[u8]) -> Result<Vec<u8>, DnsError> {
        // `big.*` questions get the oversized TXT answer; everything
        // else the single-record one, so one bridge+proxy pair serves
        // every scenario in one sequential test.
        let pad = query.windows(3).any(|window| window == b"big");
        Ok(answer(query, pad))
    }
}

/// Starts the real bridge (fake resolver, system mode) and the proxy
/// on an ephemeral loopback port against it. `port` is the port the
/// proxy bound (config port 0), read back from its status file; both
/// servers abort on drop.
struct Fixture {
    _directory: tempfile::TempDir,
    port: u16,
    bridge: tokio::task::JoinHandle<Result<(), reims_guest_bridge::BridgeError>>,
    proxy: tokio::task::JoinHandle<Result<(), reims_guest_agent::dns_proxy::DnsProxyError>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.bridge.abort();
        self.proxy.abort();
    }
}

async fn start() -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    let (listener, bridge_addr) = reims_testkit::bind_ephemeral_with_retry_addr()
        .await
        .expect("bridge bind");
    let config = BridgeConfig::new(0, "secret", share)
        .with_dns_policy(DnsConfig {
            mode: DnsMode::System,
            endpoint: String::from(DEFAULT_DOH_ENDPOINT),
        })
        .with_dns_resolver(Arc::new(FakeResolver));
    let bridge = tokio::spawn(serve_on(listener, config));
    let tmp_status = directory.path().join("dns-status");
    // Port 0: the proxy picks an ephemeral UDP port and binds TCP on
    // the same port, so parallel fixtures never collide on a fixed
    // port. The chosen port reaches us through the status file.
    let proxy_config = DnsProxyConfig::new(bridge_addr.to_string(), "secret", 0)
        .with_status_path(tmp_status.clone());
    let proxy = tokio::spawn(run(proxy_config));
    let (port, proxy) = bound_port(&tmp_status, proxy).await;
    Fixture {
        _directory: directory,
        port,
        bridge,
        proxy,
    }
}

type ProxyTask = tokio::task::JoinHandle<Result<(), reims_guest_agent::dns_proxy::DnsProxyError>>;

/// Polls the proxy status file for its `port=` line (written once the
/// ephemeral bind resolves) within a settle budget. The proxy handle is
/// returned so the fixture can still abort it; a proxy that already exited
/// is awaited and its error reported instead of hiding behind a timeout.
async fn bound_port(status_path: &std::path::Path, proxy: ProxyTask) -> (u16, ProxyTask) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(text) = std::fs::read_to_string(status_path)
            && let Some(port) = text
                .lines()
                .find_map(|line| line.trim().strip_prefix("port="))
                .and_then(|value| value.trim().parse::<u16>().ok())
                .filter(|port| *port != 0)
        {
            return (port, proxy);
        }
        if proxy.is_finished() {
            let outcome = proxy.await;
            panic!("the proxy exited before naming a port: {outcome:?}");
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "proxy status file names a bound port within budget"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn udp_roundtrip(port: u16, message: &[u8]) -> Vec<u8> {
    let socket = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp client bind");
    socket
        .connect(("127.0.0.1", port))
        .await
        .expect("udp connect");
    let mut buffer = vec![0_u8; 65535];
    // The proxy binds inside its spawn; resend until it answers
    // (duplicate questions are harmless DNS).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        socket.send(message).await.expect("udp send");
        match tokio::time::timeout(Duration::from_millis(200), socket.recv(&mut buffer)).await {
            Ok(Ok(received)) => {
                buffer.truncate(received);
                return buffer;
            }
            Ok(Err(error)) => panic!("udp recv: {error}"),
            Err(_) if tokio::time::Instant::now() < deadline => continue,
            Err(_) => panic!("udp answer within budget"),
        }
    }
}

/// One sequential pass over a single proxy on its ephemeral port:
/// small UDP answer verbatim, oversized UDP answer truncated with
/// TC, oversized TCP answer whole.
#[tokio::test]
async fn proxy_forwards_udp_tcp_and_truncates() {
    let fixture = start().await;
    let port = fixture.port;
    assert_ne!(port, 0, "the proxy bound a real ephemeral port");

    let message = query(0x1234, "example.com");
    let response = udp_roundtrip(port, &message).await;
    assert_eq!(
        response,
        answer(&message, false),
        "the bridge answer reaches the guest verbatim"
    );

    let message = query(0x1234, "big.example.com");
    let full = answer(&message, true);
    assert!(
        full.len() > 512,
        "fixture answer is oversized: {}",
        full.len()
    );
    let response = udp_roundtrip(port, &message).await;
    assert!(
        response.len() <= 512,
        "truncated to the UDP ceiling: {}",
        response.len()
    );
    let flags = u16::from_be_bytes([response[2], response[3]]);
    assert_ne!(flags & 0x0200, 0, "TC set so the client retries on TCP");
    assert_eq!(u16::from_be_bytes([response[0], response[1]]), 0x1234);

    let message = query(0x4321, "big.example.com");
    let mut stream = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            match TcpStream::connect(("127.0.0.1", port)).await {
                Ok(stream) => break stream,
                Err(_) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => panic!("tcp connect: {error}"),
            }
        }
    };
    stream
        .write_all(
            &u16::try_from(message.len())
                .expect("len fits")
                .to_be_bytes(),
        )
        .await
        .expect("tcp write len");
    stream.write_all(&message).await.expect("tcp write query");
    let mut length_bytes = [0_u8; 2];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut length_bytes))
        .await
        .expect("tcp length within budget")
        .expect("tcp read len");
    let length = usize::from(u16::from_be_bytes(length_bytes));
    let mut body = vec![0_u8; length];
    stream.read_exact(&mut body).await.expect("tcp read body");
    assert_eq!(
        body,
        answer(&message, true),
        "TCP carries the untruncated answer"
    );
}

#[test]
fn a_broken_conf_and_a_formless_token_fail_loudly() {
    // A malformed port is a startup error, not a silent default.
    assert!(parse_dns_proxy_conf("port=banana\n").is_err());
    // A whitespace-bearing token can never reach the bridge: config
    // validation refuses it before any socket binds (checked through
    // the public `run` error path on a copy of the config).
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let bad = DnsProxyConfig::new("127.0.0.1:8080", "has space", 0);
    let error = runtime
        .block_on(run(bad))
        .expect_err("whitespace token must refuse to start");
    assert!(error.to_string().contains("whitespace"), "{error}");
}
