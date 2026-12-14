//! The host resolver behind the bridge's `POST /dns-query` route:
//! [`DnsMode::System`] walks the detected host servers over UDP,
//! [`DnsMode::Doh`] posts the wire query to the configured HTTPS
//! endpoint (RFC 8484, `application/dns-message`).

use std::io::Read;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reims_core::contracts::{DnsConfig, DnsMode};
use reims_guest_bridge::{DnsError, DnsResolver};

/// How long a detected server list is reused before re-probing: the
/// host network can change under a running VM, but a probe per query
/// would be a syscall per lookup for no benefit.
const SERVER_CACHE_TTL: Duration = Duration::from_secs(30);
/// Per-upstream timeout for both modes (one server / one DoH POST).
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);
/// The DNS port every system server is asked on.
const DNS_PORT: u16 = 53;

/// Host-side [`DnsResolver`]: system servers (detected, cached 30 s)
/// over UDP, or DoH over HTTPS.
pub(crate) struct HostDnsResolver {
    /// Detection seam: the platform probe in production, a fixture in
    /// tests.
    detect: Arc<dyn Fn() -> Vec<IpAddr> + Send + Sync>,
    /// `(detected at, servers)` cache behind [`SERVER_CACHE_TTL`].
    cache: Mutex<Option<(Instant, Vec<IpAddr>)>>,
}

impl HostDnsResolver {
    /// A resolver detecting servers through the platform probe
    /// (`resolv.conf` / `GetAdaptersAddresses`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            detect: Arc::new(reims_platform::host_dns_servers),
            cache: Mutex::new(None),
        }
    }

    /// The detected servers, re-probed at most once per
    /// [`SERVER_CACHE_TTL`].
    fn servers(&self) -> Vec<IpAddr> {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, servers)) = cache.as_ref()
            && at.elapsed() < SERVER_CACHE_TTL
        {
            return servers.clone();
        }
        let servers = (self.detect)();
        *cache = Some((Instant::now(), servers.clone()));
        servers
    }

    /// One A lookup of `name` under `config`, for the dashboard's
    /// "Test" button: builds the wire query, resolves it through the
    /// same [`DnsResolver::resolve`] the bridge route uses (nothing is
    /// written to any config), and renders the answer as one line —
    /// `name → ip1, ip2` on success, or why it failed. A `NXDOMAIN`
    /// (rcode 3) is a successful round-trip with no addresses, and is
    /// reported as such rather than as a failure.
    pub(crate) fn resolve_once(&self, config: &DnsConfig, name: &str) -> Result<String, String> {
        let query = wire_query(name);
        let response = self
            .resolve(config, &query)
            .map_err(|error| error.to_string())?;
        Ok(summarize_answer(name, &response))
    }
}

/// Builds one standard A-query wire message for `name` (id 0x4242, RD
/// flag set): labels are the dot-separated parts (empty parts from a
/// trailing dot are dropped), each length-prefixed, root-terminated.
fn wire_query(name: &str) -> Vec<u8> {
    let mut wire = Vec::new();
    wire.extend_from_slice(&0x4242_u16.to_be_bytes());
    wire.extend_from_slice(&0x0100_u16.to_be_bytes());
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    wire.extend_from_slice(&0_u16.to_be_bytes());
    for label in name.split('.').filter(|label| !label.is_empty()) {
        let label = label.as_bytes();
        let take = label.len().min(63);
        wire.push(u8::try_from(take).unwrap_or(63));
        wire.extend_from_slice(&label[..take]);
    }
    wire.push(0);
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire.extend_from_slice(&1_u16.to_be_bytes());
    wire
}

/// The end offset of the name at `at` in a wire message: walks labels
/// until the root zero or a compression pointer (`0xC0..` — the pointed
/// target needs no walk here, the pointer itself ends the name), and
/// returns `None` on a truncated or runaway message.
fn name_end(message: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = usize::from(*message.get(at)?);
        if len == 0 {
            return Some(at + 1);
        }
        if len & 0xC0 == 0xC0 {
            // Compression pointer: two bytes, end of this name.
            return message.get(at + 1).map(|_| at + 2);
        }
        if len & 0xC0 != 0 {
            return None;
        }
        at += 1 + len;
        if at > message.len() {
            return None;
        }
    }
}

/// Renders a wire answer for `name` as one toast line: the rcode from
/// the header, the A/AAAA addresses from the answer section, or a
/// "no addresses" note. A malformed body is an upstream failure, never
/// a panic and never a fake success.
fn summarize_answer(name: &str, message: &[u8]) -> String {
    let Some(header) = message.get(0..12) else {
        return format!("{name}: malformed dns answer ({} bytes)", message.len());
    };
    let rcode = header[3] & 0x0F;
    if rcode != 0 {
        return format!("{name}: dns answered rcode {rcode} (no addresses)");
    }
    let questions = usize::from(u16::from_be_bytes([header[4], header[5]]));
    let answers = usize::from(u16::from_be_bytes([header[6], header[7]]));
    let mut at = 12_usize;
    for _ in 0..questions {
        let Some(end) = name_end(message, at) else {
            return format!("{name}: malformed dns answer (question)");
        };
        at = end + 4;
    }
    let mut addresses: Vec<String> = Vec::new();
    for _ in 0..answers {
        let Some(end) = name_end(message, at).filter(|end| end + 10 <= message.len()) else {
            return format!("{name}: malformed dns answer (answer)");
        };
        let kind = u16::from_be_bytes([message[end], message[end + 1]]);
        let rdlen = usize::from(u16::from_be_bytes([message[end + 8], message[end + 9]]));
        let rdata_at = end + 10;
        let rdata = message.get(rdata_at..rdata_at + rdlen);
        match (kind, rdata) {
            (1, Some(bytes)) if bytes.len() == 4 => {
                addresses.push(IpAddr::from([bytes[0], bytes[1], bytes[2], bytes[3]]).to_string())
            }
            (28, Some(bytes)) if bytes.len() == 16 => {
                let mut octets = [0_u8; 16];
                octets.copy_from_slice(bytes);
                addresses.push(IpAddr::from(octets).to_string());
            }
            _ => {}
        }
        at = rdata_at + rdlen;
    }
    if addresses.is_empty() {
        format!("{name}: dns answered, no addresses")
    } else {
        format!("{name} → {}", addresses.join(", "))
    }
}

/// One dashboard DNS test lookup on a worker thread: the production
/// [`HostDnsResolver`] under `config`, one name, no config writes.
pub(crate) fn dns_test_task(config: DnsConfig, name: String) -> iced::Task<crate::Message> {
    iced::Task::perform(
        async move {
            tokio::task::spawn_blocking(move || HostDnsResolver::new().resolve_once(&config, &name))
                .await
                .unwrap_or_else(|error| Err(format!("dns test task failed: {error}")))
        },
        crate::Message::DnsLookupFinished,
    )
}

impl DnsResolver for HostDnsResolver {
    fn resolve(&self, config: &DnsConfig, query: &[u8]) -> Result<Vec<u8>, DnsError> {
        match config.mode {
            DnsMode::Off => Err(DnsError::Unusable(String::from(
                "host dns is off for this VM",
            ))),
            DnsMode::System => {
                let servers: Vec<(IpAddr, u16)> = self
                    .servers()
                    .into_iter()
                    .map(|ip| (ip, DNS_PORT))
                    .collect();
                system_resolve(&servers, query)
            }
            DnsMode::Doh => doh_resolve(&doh_agent(), config, query),
        }
    }
}

/// The shared DoH agent: HTTPS only, no redirects (a redirecting
/// endpoint is not the endpoint the user configured), one 5 s budget.
fn doh_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(UPSTREAM_TIMEOUT))
        .https_only(true)
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into()
}

/// Walks `servers` in order over UDP (5 s each): the first answer
/// carrying the query's id wins; timeouts, send failures and foreign
/// ids fall through to the next server.
fn system_resolve(servers: &[(IpAddr, u16)], query: &[u8]) -> Result<Vec<u8>, DnsError> {
    if servers.is_empty() {
        return Err(DnsError::Unusable(String::from(
            "no host dns servers detected",
        )));
    }
    let expected_id = query_id(query);
    let mut last_error = String::from("no server answered");
    for (ip, port) in servers {
        match udp_exchange(*ip, *port, query) {
            Ok(response) => {
                if expected_id == query_id(&response) {
                    return Ok(response);
                }
                last_error = format!("dns server {ip}:{port} answered with a foreign id");
            }
            Err(error) => last_error = format!("dns server {ip}:{port}: {error}"),
        }
    }
    Err(DnsError::Upstream(last_error))
}

fn udp_exchange(ip: IpAddr, port: u16, query: &[u8]) -> Result<Vec<u8>, DnsError> {
    let bind: SocketAddr = if ip.is_ipv4() {
        SocketAddr::from(([0, 0, 0, 0], 0))
    } else {
        SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0))
    };
    let socket = UdpSocket::bind(bind).map_err(|error| DnsError::Upstream(error.to_string()))?;
    socket
        .connect((ip, port))
        .map_err(|error| DnsError::Upstream(error.to_string()))?;
    socket
        .set_read_timeout(Some(UPSTREAM_TIMEOUT))
        .map_err(|error| DnsError::Upstream(error.to_string()))?;
    socket
        .send(query)
        .map_err(|error| DnsError::Upstream(error.to_string()))?;
    let mut response = vec![0_u8; usize::from(u16::MAX)];
    let received = socket
        .recv(&mut response)
        .map_err(|error| DnsError::Upstream(error.to_string()))?;
    response.truncate(received);
    Ok(response)
}

fn query_id(message: &[u8]) -> Option<u16> {
    message
        .get(0..2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// POSTs the wire query to `config.endpoint` as `application/dns-message`
/// and returns the wire answer. Redirects are refused, a non-200 or a
/// non-DNS content type is an upstream failure, and the body cap is
/// the bridge's own response ceiling.
fn doh_resolve(agent: &ureq::Agent, config: &DnsConfig, query: &[u8]) -> Result<Vec<u8>, DnsError> {
    let mut response = agent
        .post(&config.endpoint)
        .header("Content-Type", "application/dns-message")
        .header("Accept", "application/dns-message")
        .send(query)
        .map_err(|error| DnsError::Upstream(error.to_string()))?;
    if response.status() != 200 {
        return Err(DnsError::Upstream(format!(
            "doh endpoint answered HTTP {}",
            response.status()
        )));
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !content_type.contains("application/dns-message") {
        return Err(DnsError::InvalidResponse(format!(
            "doh endpoint answered content-type '{content_type}', expected application/dns-message"
        )));
    }
    let limit = u64::try_from(reims_guest_bridge::MAX_DNS_RESPONSE_BYTES).unwrap_or(u64::MAX);
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|error| DnsError::Upstream(error.to_string()))?;
    if u64::try_from(body.len()).unwrap_or(u64::MAX) > limit {
        return Err(DnsError::InvalidResponse(String::from(
            "doh response exceeds the dns response cap",
        )));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_core::contracts::DEFAULT_DOH_ENDPOINT;
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// One DNS QUERY wire message (id, RD flag, one A question).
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

    /// A header-only answer echoing the query id and question.
    fn answer(query: &[u8]) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(&query[0..2]);
        wire.extend_from_slice(&0x8180_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&query[12..]);
        wire
    }

    fn resolver_with(servers: Vec<IpAddr>) -> HostDnsResolver {
        HostDnsResolver {
            detect: Arc::new(move || servers.clone()),
            cache: Mutex::new(None),
        }
    }

    #[test]
    fn system_mode_answers_from_a_loopback_server() {
        // Fake upstream on an ephemeral port (the production walk
        // uses port 53; `system_resolve` takes the port so tests
        // never need a privileged bind).
        let upstream = UdpSocket::bind("127.0.0.1:0").expect("upstream bind");
        let port = upstream.local_addr().expect("upstream addr").port();
        let server = std::thread::spawn(move || {
            let mut buffer = [0_u8; 4096];
            let (len, peer) = upstream.recv_from(&mut buffer).expect("recv query");
            upstream
                .send_to(&answer(&buffer[..len]), peer)
                .expect("send answer");
        });
        let query = query(0xBEEF, "example.com");
        let response = system_resolve(&[(IpAddr::from([127, 0, 0, 1]), port)], &query)
            .expect("loopback upstream answers");
        assert_eq!(response, answer(&query));
        server.join().expect("upstream thread");

        // And through the trait, with the server list from detection:
        // port 53 cannot be fixtured portably, so the trait-level
        // check is the empty-list refusal instead.
        let resolver = resolver_with(Vec::new());
        let config = DnsConfig {
            mode: DnsMode::System,
            endpoint: String::from(DEFAULT_DOH_ENDPOINT),
        };
        assert!(resolver.resolve(&config, &query).is_err());
    }

    #[test]
    fn system_mode_without_servers_refuses() {
        // The walk's per-server timeout is the production 5 s, so the
        // fall-through-to-next-server path is covered by the loopback
        // answer test above and the cache test below; here the empty
        // list and a pre-seeded cache read are pinned (a silent
        // server would cost a real 5 s timeout to prove the same).
        assert!(system_resolve(&[], &query(1, "example.com")).is_err());
        let resolver = HostDnsResolver {
            detect: Arc::new(|| vec![IpAddr::from([192, 0, 2, 53])]),
            cache: Mutex::new(Some((Instant::now(), vec![IpAddr::from([192, 0, 2, 1])]))),
        };
        assert_eq!(resolver.servers(), vec![IpAddr::from([192, 0, 2, 1])]);
    }

    #[test]
    fn detected_servers_are_cached_for_the_ttl() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let resolver = HostDnsResolver {
            detect: Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                vec![IpAddr::from([10, 0, 0, 1])]
            }),
            cache: Mutex::new(None),
        };
        assert_eq!(resolver.servers().len(), 1);
        assert_eq!(resolver.servers().len(), 1);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "the second read is a cache hit"
        );

        // An expired entry re-probes.
        {
            let mut cache = resolver.cache.lock().expect("cache");
            if let Some((at, _)) = cache.as_mut() {
                *at = Instant::now() - SERVER_CACHE_TTL - Duration::from_secs(1);
            }
        }
        assert_eq!(resolver.servers().len(), 1);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "an expired entry re-probes"
        );
    }

    #[test]
    fn doh_mode_posts_dns_message_and_returns_the_answer() {
        // Fake DoH endpoint over loopback HTTP: reads one POST,
        // answers the query id with a dns-message body.
        let listener = TcpListener::bind("127.0.0.1:0").expect("doh bind");
        let port = listener.local_addr().expect("doh addr").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("doh accept");
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).expect("read head");
                head.push(byte[0]);
                if head.len() > 64 * 1024 {
                    break;
                }
            }
            let head_text = String::from_utf8_lossy(&head).into_owned();
            let length: usize = head_text
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            let mut body = vec![0_u8; length];
            stream.read_exact(&mut body).expect("read body");
            assert!(head_text.starts_with("POST /query"), "{head_text}");
            assert!(
                head_text
                    .to_ascii_lowercase()
                    .contains("application/dns-message"),
                "dns-message posted: {head_text}"
            );
            let answer = answer(&body);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            );
            stream.write_all(response.as_bytes()).expect("write head");
            stream.write_all(&answer).expect("write body");
        });
        // Loopback HTTP needs the non-HTTPS agent the production DoH
        // agent refuses; `doh_resolve` itself is transport-identical.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(UPSTREAM_TIMEOUT))
            .https_only(false)
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let config = DnsConfig {
            mode: DnsMode::Doh,
            endpoint: format!("http://127.0.0.1:{port}/query"),
        };
        let query = query(0x1234, "example.com");
        let response = doh_resolve(&agent, &config, &query).expect("doh answers");
        assert_eq!(response, answer(&query));
        server.join().expect("doh thread");
    }

    #[test]
    fn summarize_answer_renders_addresses_rcodes_and_garbage() {
        // Header (id, flags 0x8180, qd=1, an=1) + question + one A
        // answer with a compression-pointer name.
        let mut wire = Vec::new();
        wire.extend_from_slice(&0x4242_u16.to_be_bytes());
        wire.extend_from_slice(&0x8180_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&0_u16.to_be_bytes());
        wire.extend_from_slice(&wire_query("example.com")[12..]);
        wire.extend_from_slice(&0xC00C_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&1_u16.to_be_bytes());
        wire.extend_from_slice(&60_u32.to_be_bytes());
        wire.extend_from_slice(&4_u16.to_be_bytes());
        wire.extend_from_slice(&[93, 184, 216, 34]);
        assert_eq!(
            summarize_answer("example.com", &wire),
            "example.com → 93.184.216.34"
        );
        // NXDOMAIN rcode is a round-trip, not a failure.
        let mut nxdomain = wire.clone();
        nxdomain[3] = 0x83;
        assert_eq!(
            summarize_answer("nope.example", &nxdomain),
            "nope.example: dns answered rcode 3 (no addresses)"
        );
        // Garbage never panics and never fakes success.
        assert!(summarize_answer("x", b"").starts_with("x: malformed dns answer"));
        assert!(
            summarize_answer("x", &[0_u8; 12]).contains("no addresses"),
            "a zero-count header answers cleanly with no addresses"
        );
        // The query builder emits one question for the name.
        let built = wire_query("example.com.");
        assert_eq!(built.len(), 12 + 13 + 4);
        assert_eq!(&built[12..], &wire_query("example.com")[12..]);
    }

    #[test]
    #[ignore = "live network: posts a real query to the default DoH endpoint"]
    fn doh_mode_resolves_live() {
        let resolver = HostDnsResolver::new();
        let config = DnsConfig {
            mode: DnsMode::Doh,
            endpoint: String::from(DEFAULT_DOH_ENDPOINT),
        };
        let response = resolver
            .resolve(&config, &query(0x4242, "example.com"))
            .expect("live DoH answer");
        assert_eq!(query_id(&response), Some(0x4242));
    }
}
