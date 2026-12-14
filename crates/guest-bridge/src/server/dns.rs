//! `POST /dns-query`: the guest's DNS questions, answered by the host.
//!
//! The guest agent's DNS proxy (127.0.0.1:53 in the guest) forwards each
//! raw DNS wire query here with the bridge bearer token; the injected
//! [`DnsResolver`] answers from the host (its own system servers, or a
//! DNS-over-HTTPS endpoint) and the bridge returns the raw wire
//! response. Resolver and policy failures are DNS answers
//! (`SERVFAIL`/`NOTIMP` rcodes, HTTP 200 with an
//! `application/dns-message` body), never HTTP 500s: the guest resolver
//! must see a DNS-shaped failure it can fall through from. Only route
//! level refusals stay HTTP: no resolver injected (`503`), policy off
//! (`403`), oversized query (`400`).

use reims_core::contracts::{DnsConfig, DnsMode};
use thiserror::Error;
use tokio::net::TcpStream;

use crate::http::respond;
use crate::{BridgeError, MAX_DNS_QUERY_BYTES, MAX_DNS_RESPONSE_BYTES, State};

/// Failures of one host resolution, as reported by a [`DnsResolver`].
/// Every variant becomes a `SERVFAIL` DNS answer at the route.
#[derive(Debug, Error)]
pub enum DnsError {
    /// The upstream exchange itself failed (connect, timeout, HTTP
    /// status, a truncated or non-DNS body).
    #[error("dns upstream failed: {0}")]
    Upstream(String),
    /// The configuration cannot be resolved with (an invalid DoH
    /// endpoint, or no system server detected).
    #[error("dns configuration unusable: {0}")]
    Unusable(String),
    /// The upstream answer was not a DNS response to this query
    /// (wrong id/question, QR clear, oversized).
    #[error("dns response invalid: {0}")]
    InvalidResponse(String),
}

/// The host side of a guest DNS question: resolve one raw DNS wire
/// query under one policy snapshot and return the raw wire response.
///
/// Implementations are synchronous (a bounded `ureq` POST or UDP
/// exchange on the caller's blocking thread — the route runs them on
/// `spawn_blocking`) and must bound their own upstreams with timeouts.
pub trait DnsResolver: Send + Sync {
    /// Resolves `query` under `config` (never [`DnsMode::Off`]: the
    /// route refuses those before calling).
    ///
    /// # Errors
    ///
    /// Returns [`DnsError`] for every upstream/config failure; the
    /// route turns it into a `SERVFAIL` answer.
    fn resolve(&self, config: &DnsConfig, query: &[u8]) -> Result<Vec<u8>, DnsError>;
}

/// DNS header size: id, flags, four counts.
const DNS_HEADER_LEN: usize = 12;
/// RCODE `SERVFAIL`.
const RCODE_SERVFAIL: u16 = 2;
/// RCODE `NOTIMP`.
const RCODE_NOTIMP: u16 = 4;

/// The parsed question section of one query: `end` is the offset just
/// past qtype/qclass, so `query[12..end]` is the question to echo.
struct Question {
    end: usize,
}

fn header_id(message: &[u8]) -> Option<u16> {
    message
        .get(0..2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn header_flags(message: &[u8]) -> Option<u16> {
    message
        .get(2..4)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn question_count(message: &[u8]) -> Option<u16> {
    message
        .get(4..6)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Opcode (bits 11..14 of the flags word).
fn opcode(flags: u16) -> u16 {
    (flags >> 11) & 0xF
}

/// Parses the single question section starting at offset 12: labels
/// until the zero byte (compression pointers are not valid in a
/// question), then qtype and qclass. `None` on any truncation or
/// malformed label.
fn parse_question(query: &[u8]) -> Option<Question> {
    let mut offset = DNS_HEADER_LEN;
    loop {
        let length = usize::from(*query.get(offset)?);
        if length == 0 {
            offset += 1;
            break;
        }
        if length & 0xC0 != 0 {
            return None;
        }
        offset += 1;
        offset.checked_add(length)?;
        query.get(offset..offset + length)?;
        offset += length;
    }
    offset += 4;
    query.get(offset..offset)?;
    (offset <= query.len()).then_some(Question { end: offset })
}

/// Builds a DNS error answer to `query`: same id, QR set, opcode and
/// RD echoed, the question echoed when it parsed, every count beyond
/// the question zero. Used for `SERVFAIL` (resolver/parse failures)
/// and `NOTIMP` (non-zero opcode) alike.
fn error_response(query: &[u8], rcode: u16) -> Vec<u8> {
    let id = header_id(query).unwrap_or(0);
    let flags = header_flags(query).unwrap_or(0);
    // RA stays clear: this proxy does not itself recurse.
    let response_flags = 0x8000 | (flags & 0x7800) | (flags & 0x0100) | rcode;
    let question = parse_question(query).filter(|_| question_count(query) == Some(1));
    let qdcount: u16 = u16::from(question.is_some());
    let mut response = Vec::with_capacity(
        DNS_HEADER_LEN + question.as_ref().map_or(0, |q| q.end - DNS_HEADER_LEN),
    );
    response.extend_from_slice(&id.to_be_bytes());
    response.extend_from_slice(&response_flags.to_be_bytes());
    response.extend_from_slice(&qdcount.to_be_bytes());
    response.extend_from_slice(&0_u16.to_be_bytes());
    response.extend_from_slice(&0_u16.to_be_bytes());
    response.extend_from_slice(&0_u16.to_be_bytes());
    if let Some(question) = question {
        response.extend_from_slice(&query[DNS_HEADER_LEN..question.end]);
    }
    response
}

/// Whether `response` is a DNS answer to `query`: within the response
/// cap, QR set, same id, same single question. Anything else is a
/// resolver bug or a spoofed upstream and becomes `SERVFAIL` instead
/// of reaching the guest.
fn response_matches(response: &[u8], query: &[u8]) -> bool {
    if response.len() < DNS_HEADER_LEN || response.len() > MAX_DNS_RESPONSE_BYTES {
        return false;
    }
    if header_flags(response).is_none_or(|flags| flags & 0x8000 == 0) {
        return false;
    }
    if header_id(response) != header_id(query) {
        return false;
    }
    if question_count(response) != Some(1) {
        return false;
    }
    let (Some(response_question), Some(query_question)) =
        (parse_question(response), parse_question(query))
    else {
        return false;
    };
    response[DNS_HEADER_LEN..response_question.end] == query[DNS_HEADER_LEN..query_question.end]
}

/// `POST /dns-query` (bridge-token gated in `dispatch`, like every
/// other guest route): see the module docs for the refusal ladder.
pub(super) async fn handle_dns_query(
    stream: &mut TcpStream,
    state: &State,
    body: &[u8],
) -> Result<(), BridgeError> {
    let Some(resolver) = state.dns_resolver.clone() else {
        return respond(
            stream,
            "503 Service Unavailable",
            "text/plain",
            b"dns resolver not configured",
        )
        .await;
    };
    let config = state.dns_policy_snapshot();
    if matches!(config.mode, DnsMode::Off) {
        return respond(stream, "403 Forbidden", "text/plain", b"dns off").await;
    }
    if body.len() > MAX_DNS_QUERY_BYTES {
        return respond(
            stream,
            "400 Bad Request",
            "text/plain",
            b"dns query too large",
        )
        .await;
    }
    if body.len() < DNS_HEADER_LEN {
        return respond(stream, "400 Bad Request", "text/plain", b"bad dns query").await;
    }
    // Only QUERY (opcode 0) is forwarded; anything else is answered
    // NOTIMP in DNS shape, never handed to the resolver.
    if opcode(header_flags(body).unwrap_or(0)) != 0 {
        let response = error_response(body, RCODE_NOTIMP);
        return respond(stream, "200 OK", "application/dns-message", &response).await;
    }
    if question_count(body) != Some(1) || parse_question(body).is_none() {
        let response = error_response(body, RCODE_SERVFAIL);
        return respond(stream, "200 OK", "application/dns-message", &response).await;
    }
    // The resolver is synchronous network I/O with its own timeouts;
    // keep it off the async workers.
    let query = body.to_vec();
    let config_for_resolve = config.clone();
    let resolved =
        match tokio::task::spawn_blocking(move || resolver.resolve(&config_for_resolve, &query))
            .await
        {
            Ok(result) => result.ok(),
            Err(_) => None,
        };
    let response = match resolved {
        Some(response) if response_matches(&response, body) => response,
        _ => error_response(body, RCODE_SERVFAIL),
    };
    respond(stream, "200 OK", "application/dns-message", &response).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BridgeConfig, serve_on};
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Builds one DNS QUERY wire message for `name` (labels + root)
    /// with the given id/flags/qtype, no EDNS section.
    fn query(id: u16, flags: u16, name: &str) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(&id.to_be_bytes());
        wire.extend_from_slice(&flags.to_be_bytes());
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

    /// A minimal valid answer: QR+RD+RA, the question echoed, one A
    /// record 192.0.2.1 TTL 60.
    fn answer(query: &[u8]) -> Vec<u8> {
        let question = parse_question(query).expect("fixture question");
        let mut wire = Vec::new();
        wire.extend_from_slice(&query[0..2]);
        wire.extend_from_slice(&0x8180_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&query[12..question.end]);
        // Name pointer to the question, type A, class IN, TTL, rdlen, rdata.
        wire.extend_from_slice(&[0xC0, 0x0C]);
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&60_u32.to_be_bytes());
        wire.extend_from_slice(&4_u16.to_be_bytes());
        wire.extend_from_slice(&[192, 0, 2, 1]);
        wire
    }

    /// Fake resolver with a scripted outcome: `Answer` echoes a valid
    /// answer, `WrongId` answers under a foreign id, `Fail` errors.
    #[derive(Debug, Clone, Copy)]
    enum Script {
        Answer,
        WrongId,
        Fail,
    }

    #[derive(Debug)]
    struct FakeResolver(Script);

    impl DnsResolver for FakeResolver {
        fn resolve(&self, _config: &DnsConfig, query: &[u8]) -> Result<Vec<u8>, DnsError> {
            match self.0 {
                Script::Answer => Ok(answer(query)),
                Script::WrongId => {
                    let mut wire = answer(query);
                    wire[0] ^= 0xFF;
                    Ok(wire)
                }
                Script::Fail => Err(DnsError::Upstream(String::from("fixture failure"))),
            }
        }
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        address: SocketAddr,
        server: tokio::task::JoinHandle<Result<(), BridgeError>>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    async fn start_fixture(script: Option<Script>, mode: DnsMode) -> Fixture {
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path().join("share");
        let (listener, address) = reims_testkit::bind_ephemeral_with_retry_addr()
            .await
            .expect("bind");
        let mut config = BridgeConfig::new(0, "secret", share).with_dns_policy(DnsConfig {
            mode,
            endpoint: String::from(reims_core::contracts::DEFAULT_DOH_ENDPOINT),
        });
        if let Some(script) = script {
            config = config.with_dns_resolver(Arc::new(FakeResolver(script)));
        }
        let server = tokio::spawn(serve_on(listener, config));
        Fixture {
            _directory: directory,
            address,
            server,
        }
    }

    async fn post_dns(address: SocketAddr, body: &[u8], token: Option<&str>) -> Vec<u8> {
        let auth = token.map_or_else(String::new, |token| {
            format!("Authorization: Bearer {token}\r\n")
        });
        let mut raw = format!(
            "POST /dns-query HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        raw.extend_from_slice(body);
        // Retry only AddrInUse: parallel loopback churn can make a
        // connect pick a TIME_WAIT-colliding ephemeral source port.
        let mut stream = reims_testkit::connect_with_retry(address)
            .await
            .expect("connect");
        stream.write_all(&raw).await.expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.expect("read");
        response
    }

    fn status_of(response: &[u8]) -> String {
        let text = String::from_utf8_lossy(response).into_owned();
        text.lines().next().unwrap_or_default().to_owned()
    }

    fn body_of(response: &[u8]) -> &[u8] {
        response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map_or(response, |position| &response[position + 4..])
    }

    fn rcode_of(message: &[u8]) -> u16 {
        header_flags(message).unwrap_or(0) & 0xF
    }

    #[tokio::test]
    async fn dns_query_forwards_a_valid_answer_byte_for_byte() {
        let fixture = start_fixture(Some(Script::Answer), DnsMode::System).await;
        let query = query(0x1234, 0x0100, "example.com");
        let expected = answer(&query);
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("200"),
            "{}",
            status_of(&response)
        );
        assert_eq!(
            body_of(&response),
            expected.as_slice(),
            "the resolver answer reaches the guest verbatim"
        );
    }

    #[tokio::test]
    async fn dns_query_with_a_foreign_id_becomes_servfail() {
        let fixture = start_fixture(Some(Script::WrongId), DnsMode::System).await;
        let query = query(0x1234, 0x0100, "example.com");
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("200"),
            "{}",
            status_of(&response)
        );
        let body = body_of(&response);
        assert_eq!(
            rcode_of(body),
            RCODE_SERVFAIL,
            "a mismatched answer must not reach the guest"
        );
        assert_eq!(
            header_id(body),
            Some(0x1234),
            "SERVFAIL carries the query id"
        );
    }

    #[tokio::test]
    async fn dns_query_resolver_failure_becomes_servfail_not_http_500() {
        let fixture = start_fixture(Some(Script::Fail), DnsMode::Doh).await;
        let query = query(0x00FF, 0x0100, "example.com");
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("200"),
            "{}",
            status_of(&response)
        );
        assert_eq!(rcode_of(body_of(&response)), RCODE_SERVFAIL);
    }

    #[tokio::test]
    async fn dns_query_over_the_cap_is_400() {
        let fixture = start_fixture(Some(Script::Answer), DnsMode::System).await;
        let mut query = query(0x1234, 0x0100, "example.com");
        query.resize(MAX_DNS_QUERY_BYTES + 1, 0);
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("400"),
            "{}",
            status_of(&response)
        );
    }

    #[tokio::test]
    async fn dns_query_with_an_opcode_is_notimp() {
        let fixture = start_fixture(Some(Script::Answer), DnsMode::System).await;
        // Opcode 1 (inverse query) in the flags word.
        let query = query(0x1234, 0x0100 | (1 << 11), "example.com");
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("200"),
            "{}",
            status_of(&response)
        );
        let body = body_of(&response);
        assert_eq!(rcode_of(body), RCODE_NOTIMP);
        assert_eq!(header_id(body), Some(0x1234));
    }

    #[tokio::test]
    async fn dns_query_off_is_403_and_without_a_token_is_401() {
        let fixture = start_fixture(Some(Script::Answer), DnsMode::Off).await;
        let query = query(0x1234, 0x0100, "example.com");
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("403"),
            "{}",
            status_of(&response)
        );

        let fixture = start_fixture(Some(Script::Answer), DnsMode::System).await;
        let response = post_dns(fixture.address, &query, None).await;
        assert!(
            status_of(&response).contains("401"),
            "{}",
            status_of(&response)
        );
    }

    #[tokio::test]
    async fn dns_query_without_a_resolver_is_503() {
        let fixture = start_fixture(None, DnsMode::System).await;
        let query = query(0x1234, 0x0100, "example.com");
        let response = post_dns(fixture.address, &query, Some("secret")).await;
        assert!(
            status_of(&response).contains("503"),
            "{}",
            status_of(&response)
        );
    }
}
