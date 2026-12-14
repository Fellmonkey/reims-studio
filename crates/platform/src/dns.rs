//! Host DNS server detection: the addresses the host itself resolves
//! names through, for the guest's host-DNS proxy (system mode).
//!
//! Linux and macOS read `/etc/resolv.conf` ([`parse_resolv_conf`]);
//! Windows enumerates adapters with `GetAdaptersAddresses` (Win32
//! lives in this crate only) and orders their servers by adapter
//! metric. Detection is best-effort: a failed probe answers an empty
//! list with `probed = false` from [`probe_host_dns_servers`] so
//! callers can tell "no servers configured" from "could not look".

use std::net::IpAddr;

/// Parses `nameserver` lines out of `resolv.conf` text: `#`/`;`
/// comments (whole-line and trailing), tabs or spaces, IPv4 and IPv6
/// addresses. Garbage lines and unparseable addresses are skipped;
/// duplicates collapse, first occurrence wins, order preserved.
#[must_use]
pub fn parse_resolv_conf(text: &str) -> Vec<IpAddr> {
    let mut servers: Vec<IpAddr> = Vec::new();
    for line in text.lines() {
        let without_comment = line.split(['#', ';']).next().unwrap_or_default();
        let mut fields = without_comment.split_whitespace();
        if fields.next() != Some("nameserver") {
            continue;
        }
        let Some(address) = fields.next() else {
            continue;
        };
        if let Ok(ip) = address.parse::<IpAddr>()
            && !servers.contains(&ip)
        {
            servers.push(ip);
        }
    }
    servers
}

/// Orders one adapter's DNS-server candidates across adapters: up
/// adapters first, then the lowest effective metric (the smaller of
/// the IPv4/IPv6 metrics the adapter reported, a zero automatic
/// metric counting as "last"), stable within equal keys. Servers are
/// deduplicated (first wins) and capped at `cap`.
///
/// Pure over the extracted `(metric_ipv4, metric_ipv6, up, servers)`
/// tuples so the ordering is tested on every host, not only Windows.
#[must_use]
pub fn ordered_dns_servers(adapters: &[(u32, u32, bool, Vec<IpAddr>)], cap: usize) -> Vec<IpAddr> {
    let mut indexed: Vec<(usize, u32, bool, &Vec<IpAddr>)> = adapters
        .iter()
        .enumerate()
        .map(|(index, (metric_v4, metric_v6, up, servers))| {
            let metric = match (*metric_v4, *metric_v6) {
                (0, 0) => u32::MAX,
                (0, v6) | (v6, 0) => v6,
                (v4, v6) => v4.min(v6),
            };
            (index, metric, *up, servers)
        })
        .collect();
    indexed.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.0.cmp(&right.0))
    });
    let mut servers: Vec<IpAddr> = Vec::new();
    for (_, _, _, adapter_servers) in indexed {
        for ip in adapter_servers {
            if servers.len() >= cap {
                return servers;
            }
            if !servers.contains(ip) {
                servers.push(*ip);
            }
        }
    }
    servers
}

/// Detects the host's DNS servers: `(servers, probed)`. `probed` is
/// false only when the underlying probe could not run at all (the
/// file unreadable, the Win32 call failed) — an empty list with
/// `probed = true` means the host genuinely configured none. The
/// list is capped at `DNS_CAP` on every host, so the guest proxy
/// walks the same bounded failover chain regardless of platform.
#[must_use]
pub fn probe_host_dns_servers() -> (Vec<IpAddr>, bool) {
    #[cfg(windows)]
    {
        windows_dns_servers()
    }
    #[cfg(not(windows))]
    {
        match std::fs::read_to_string("/etc/resolv.conf") {
            Ok(text) => (cap_servers(parse_resolv_conf(&text)), true),
            Err(_) => (Vec::new(), false),
        }
    }
}

/// The host's DNS servers, best-effort (see
/// [`probe_host_dns_servers`] for the probed distinction).
#[must_use]
pub fn host_dns_servers() -> Vec<IpAddr> {
    probe_host_dns_servers().0
}

/// Cap on detected host DNS servers, on every platform: a guest
/// proxy walks the list sequentially, and four is past any real
/// failover chain.
const DNS_CAP: usize = 4;

/// The first [`DNS_CAP`] servers of `servers`, order preserved.
/// Off Windows the probe caps through here; on Windows the cap is
/// applied inside [`ordered_dns_servers`], so this helper is only
/// exercised by the tests there.
#[cfg_attr(
    windows,
    allow(
        dead_code,
        reason = "Windows caps via ordered_dns_servers; kept symmetric and test-covered"
    )
)]
fn cap_servers(servers: Vec<IpAddr>) -> Vec<IpAddr> {
    servers.into_iter().take(DNS_CAP).collect()
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "GetAdaptersAddresses FFI is confined to this function; each block carries a SAFETY invariant"
)]
fn windows_dns_servers() -> (Vec<std::net::IpAddr>, bool) {
    use std::net::IpAddr;

    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DNS_SERVER_ADDRESS_XP,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;

    // Grow-on-ERROR_BUFFER_OVERFLOW (111), the standard two-pass
    // shape. The buffer is `u64` words so its alignment satisfies the
    // adapter struct's.
    let mut size: u32 = 15_000;
    let mut buffer: Vec<u64>;
    let first = loop {
        buffer = vec![0_u64; (usize::try_from(size).unwrap_or(0) / 8) + 1];
        // SAFETY: `buffer` outlives the call and is sized `size`
        // bytes (rounded up to words); `size` is a valid in/out
        // length pointer. The API writes only within it or reports
        // ERROR_BUFFER_OVERFLOW with the required size.
        let result = unsafe {
            GetAdaptersAddresses(
                0, // AF_UNSPEC: IPv4 and IPv6 adapters in one list.
                0,
                std::ptr::null(),
                buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if result == 0 {
            break buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        }
        if result != 111 {
            return (Vec::new(), false);
        }
        if size == 0 || size > 16 * 1024 * 1024 {
            return (Vec::new(), false);
        }
    };

    let mut adapters: Vec<(u32, u32, bool, Vec<IpAddr>)> = Vec::new();
    let mut current = first;
    let mut seen_adapters = 0_usize;
    while !current.is_null() && seen_adapters < 128 {
        seen_adapters += 1;
        // SAFETY: `current` walks the API's own linked list inside
        // `buffer`, which outlives this loop; the iteration caps
        // bound a corrupt list.
        let adapter = unsafe { &*current };
        let mut servers: Vec<IpAddr> = Vec::new();
        let mut dns = adapter.FirstDnsServerAddress;
        let mut seen_servers = 0_usize;
        while !dns.is_null() && seen_servers < 32 {
            seen_servers += 1;
            // SAFETY: same list discipline as the adapter walk.
            let entry: &IP_ADAPTER_DNS_SERVER_ADDRESS_XP = unsafe { &*dns };
            if let Some(ip) =
                socket_address_ip(entry.Address.lpSockaddr, entry.Address.iSockaddrLength)
            {
                match ip {
                    IpAddr::V4(v4) => servers.push(IpAddr::V4(v4)),
                    IpAddr::V6(v6) => servers.push(IpAddr::V6(v6)),
                }
            }
            dns = entry.Next;
        }
        adapters.push((
            adapter.Ipv4Metric,
            adapter.Ipv6Metric,
            adapter.OperStatus == IfOperStatusUp,
            servers,
        ));
        current = adapter.Next;
    }
    (ordered_dns_servers(&adapters, DNS_CAP), true)
}

/// One `SOCKADDR` (either family) as an [`IpAddr`], by raw family and
/// address bytes — the layouts are fixed (family+port, then the
/// address in network order), so no union field access is needed.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "reads the API's own sockaddr storage within the checked length; see the SAFETY invariant inside"
)]
fn socket_address_ip(
    sockaddr: *mut windows_sys::Win32::Networking::WinSock::SOCKADDR,
    length: i32,
) -> Option<std::net::IpAddr> {
    if sockaddr.is_null() || length < 2 {
        return None;
    }
    // SAFETY: the caller hands us the API's own sockaddr storage,
    // valid for `length` bytes; the pure parse reads only within
    // the per-family lengths it checks.
    let bytes = unsafe {
        std::slice::from_raw_parts(sockaddr.cast::<u8>(), length.cast_unsigned() as usize)
    };
    sockaddr_ip(bytes)
}

/// Pure `SOCKADDR` bytes -> [`IpAddr`]: the family word is native
/// endian (AF_INET = 2, AF_INET6 = 23), IPv4 carries its address at
/// offset 4 (family+port) in 8+ bytes, IPv6 at offset 8 in 24+
/// bytes. Short buffers and other families answer `None`. Compiled
/// off Windows under `test` so the layout table runs everywhere.
#[cfg(any(windows, test))]
fn sockaddr_ip(bytes: &[u8]) -> Option<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    let family = u16::from_ne_bytes([*bytes.first()?, *bytes.get(1)?]);
    match family {
        2 if bytes.len() >= 8 => {
            let octets: [u8; 4] = bytes[4..8].try_into().ok()?;
            Some(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        23 if bytes.len() >= 24 => {
            let octets: [u8; 16] = bytes[8..24].try_into().ok()?;
            Some(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DNS_CAP, cap_servers, ordered_dns_servers, parse_resolv_conf, probe_host_dns_servers,
    };
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("fixture ip")
    }

    #[test]
    fn resolv_conf_parses_nameservers_comments_tabs_and_ipv6() {
        let text = "\
# a comment
; another comment
nameserver 192.168.1.1
nameserver\t8.8.8.8 # trailing comment
  nameserver   2001:4860:4860::8888
nameserver 1.1.1.1 ; trailing semicolon comment
search example.com
options ndots:5
nameserver not-an-ip
nameserver
   # nameserver 9.9.9.9
nameserver 192.168.1.1
";
        assert_eq!(
            parse_resolv_conf(text),
            vec![
                ip("192.168.1.1"),
                ip("8.8.8.8"),
                ip("2001:4860:4860::8888"),
                ip("1.1.1.1"),
            ],
            "comments, tabs, IPv6 and garbage handled; duplicates collapse in order"
        );
    }

    #[test]
    fn resolv_conf_keeps_the_systemd_stub_and_rejects_garbage() {
        let text = "nameserver 127.0.0.53\noptions edns0 trust-ad 16\ngarbage line\n";
        assert_eq!(parse_resolv_conf(text), vec![ip("127.0.0.53")]);
        assert_eq!(parse_resolv_conf(""), Vec::<IpAddr>::new());
        assert_eq!(
            parse_resolv_conf("# only a comment\n"),
            Vec::<IpAddr>::new()
        );
        assert_eq!(
            parse_resolv_conf("nameserver 999.1.1.1\nnameserver ::ffff:808:808\n"),
            vec![IpAddr::V6(Ipv6Addr::from([
                0, 0, 0, 0, 0, 0xffff, 0x0808, 0x0808
            ]))]
        );
        assert_eq!(
            parse_resolv_conf("nameserver 10.0.0.1\n"),
            vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]
        );
    }

    #[test]
    fn ordering_puts_up_adapters_first_by_metric_then_dedupes_and_caps() {
        let adapters: Vec<(u32, u32, bool, Vec<IpAddr>)> = vec![
            // Down adapter with the best metric: never first.
            (1, 1, false, vec![ip("10.0.0.1")]),
            // Automatic metric (0/0): up, but after numbered metrics.
            (0, 0, true, vec![ip("10.0.0.2"), ip("10.0.0.3")]),
            // Best up adapter; IPv4 metric wins over its IPv6 one.
            (50, 10, true, vec![ip("10.0.0.4"), ip("10.0.0.2")]),
            // Second numbered adapter (IPv6 metric only).
            (
                0,
                20,
                true,
                vec![ip("10.0.0.5"), ip("10.0.0.6"), ip("10.0.0.7")],
            ),
        ];
        assert_eq!(
            ordered_dns_servers(&adapters, 4),
            vec![
                ip("10.0.0.4"),
                ip("10.0.0.2"),
                ip("10.0.0.5"),
                ip("10.0.0.6")
            ],
            "up + lowest metric first, automatic metric after numbered, dedup, cap 4"
        );
        assert_eq!(ordered_dns_servers(&[], 4), Vec::<IpAddr>::new());
        assert_eq!(
            ordered_dns_servers(&adapters, 0),
            Vec::<IpAddr>::new(),
            "a zero cap keeps nothing"
        );
    }

    #[test]
    fn cap_keeps_the_first_servers_in_order() {
        let servers: Vec<IpAddr> = (1..=6u8)
            .map(|n| IpAddr::V4(Ipv4Addr::new(10, 0, 0, n)))
            .collect();
        let capped = cap_servers(servers.clone());
        assert_eq!(capped.len(), DNS_CAP);
        assert_eq!(capped, servers[..DNS_CAP]);
    }

    /// Smoke: the live probe answers on whatever host runs the test —
    /// a server list (possibly empty on a network-less CI runner) and
    /// a `probed` flag, never a panic, and never past the shared cap.
    #[test]
    fn probe_host_dns_servers_answers_on_this_host() {
        let (servers, _probed) = probe_host_dns_servers();
        assert!(
            servers.len() <= DNS_CAP,
            "probe must respect the shared cap: {servers:?}"
        );
        assert_eq!(super::host_dns_servers().len(), servers.len());
    }

    /// The pure sockaddr layout table (both families, truncations,
    /// unknown family): family word native-endian, address bytes in
    /// network order after family+port.
    #[test]
    fn sockaddr_ip_reads_both_families_and_rejects_short_buffers() {
        use super::sockaddr_ip;

        let mut buf = vec![0_u8; 2];
        buf[0..2].copy_from_slice(&u16::to_ne_bytes(2));
        buf.extend_from_slice(&[0x1F, 0x90, 192, 168, 1, 1]);
        buf.extend_from_slice(&[0; 8]);
        assert_eq!(sockaddr_ip(&buf), Some(ip("192.168.1.1")));

        let mut buf6 = vec![0_u8; 2];
        buf6[0..2].copy_from_slice(&u16::to_ne_bytes(23));
        buf6.extend_from_slice(&[0x00, 0x35]); // port
        buf6.extend_from_slice(&[0; 4]); // flowinfo
        let addr6: [u8; 16] = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        buf6.extend_from_slice(&addr6);
        buf6.extend_from_slice(&[0; 4]); // scope id
        assert_eq!(sockaddr_ip(&buf6), Some(ip("2001:db8::1")));

        // Truncations and strangers.
        assert_eq!(sockaddr_ip(&[]), None);
        assert_eq!(sockaddr_ip(&[2]), None);
        assert_eq!(sockaddr_ip(&buf[..7]), None, "IPv4 needs 8 bytes");
        assert_eq!(sockaddr_ip(&buf6[..23]), None, "IPv6 needs 24 bytes");
        let mut other = buf.clone();
        other[0..2].copy_from_slice(&u16::to_ne_bytes(1));
        assert_eq!(sockaddr_ip(&other), None, "AF_UNSPEC is not an address");
    }
}
