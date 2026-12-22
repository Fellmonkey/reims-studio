//! Host-local delivery: guest↔host traffic on the selected uplink.
//!
//! Port of Go `host.go` + `host_offload.go`. Only addresses the selected
//! interface currently owns are treated as local — traffic is never proxied
//! to loopback or another interface. Host frames captured from the wire are
//! normalized in software (checksum repair, TCP segmentation, IP
//! fragmentation) because send offloads may leave lengths/checksums to the
//! NIC; the host network settings themselves are never modified.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::frame::{ETHERTYPE_IPV4, ETHERTYPE_IPV6, parse_ip_bytes, valid_arp, valid_frame_type};

/// IPv6 payload (65535) plus network/Ethernet headers: the capture snaplen.
pub const MAX_HOST_CAPTURE_SIZE: usize = 14 + 40 + 65_535;

struct HostState {
    addresses: HashSet<IpAddr>,
    refresh_at: Instant,
}

/// How long one address-set refresh stays valid.
const ADDRESS_REFRESH: Duration = Duration::from_secs(2);

/// Supplies the current address set of one interface; `Err` clears the cache.
pub type AddressProvider = Arc<dyn Fn() -> Result<Vec<IpAddr>, String> + Send + Sync>;

/// The host-side identity of one uplink interface.
pub struct HostLink {
    mac: [u8; 6],
    mtu: u32,
    state: Mutex<HostState>,
    provider: AddressProvider,
}

impl HostLink {
    /// Creates a host link with an explicit address provider (used by the
    /// Windows uplink resolution and by tests).
    pub fn new(mac: [u8; 6], mtu: u32, provider: AddressProvider) -> Self {
        Self {
            mac,
            mtu,
            state: Mutex::new(HostState {
                addresses: HashSet::new(),
                refresh_at: Instant::now(),
            }),
            provider,
        }
    }

    /// The interface MTU used when normalizing captured host frames.
    pub fn mtu(&self) -> u32 {
        self.mtu
    }

    /// The interface MAC.
    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Refreshes the cached address set when it is stale. The provider runs
    /// without the state lock held: it calls into the OS and may block, and
    /// every frame consults this link (the hub calls it while bridging).
    /// A concurrent refresher that claimed later wins: this refresh installs
    /// its result only while its own claim is still the current one
    /// (double-checked swap), so a slow stale answer never overwrites a
    /// newer one.
    pub(crate) fn refresh_addresses(&self) {
        let deadline = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let now = Instant::now();
            if now < state.refresh_at {
                return;
            }
            let deadline = now + ADDRESS_REFRESH;
            state.refresh_at = deadline;
            deadline
        };
        let refreshed: HashSet<IpAddr> = match (self.provider)() {
            Ok(addresses) => addresses.into_iter().collect(),
            Err(_) => HashSet::new(),
        };
        if let Ok(mut state) = self.state.lock()
            && state.refresh_at == deadline
        {
            state.addresses = refreshed;
        }
    }

    /// Whether `ip` currently belongs to this interface. The set refreshes
    /// every two seconds; a failed refresh empties it (fail closed, like Go).
    pub fn owns(&self, ip: IpAddr) -> bool {
        if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
            return false;
        }
        self.refresh_addresses();
        self.state
            .lock()
            .is_ok_and(|state| state.addresses.contains(&ip))
    }

    /// Whether this frame genuinely originates from the host stack on this
    /// interface (source MAC and source IP both belong to the host).
    pub fn from_host(&self, frame: &[u8]) -> bool {
        if frame.len() < 14 || frame[6..12] != self.mac {
            return false;
        }
        let (src, _) = frame_addresses(frame);
        if valid_arp(frame) && frame[22..28] != self.mac {
            return false;
        }
        src.is_some_and(|addr| self.owns(addr))
    }

    /// Decides whether a guest frame targets the host on this interface.
    ///
    /// Returns `(deliver, exclusive)`: `deliver` means inject into the host,
    /// `exclusive` means the frame is a unicast fully consumed locally and
    /// must not also leak to the physical wire. Broadcast neighbour
    /// discovery still reaches the LAN.
    pub fn to_host(&self, frame: &[u8]) -> (bool, bool) {
        if frame.len() < 14 || (frame[0..6] != self.mac && frame[0] & 1 == 0) {
            return (false, false);
        }
        let (src, dst) = frame_addresses(frame);
        let Some(src) = src else {
            return (false, false);
        };
        if src.is_loopback() || src.is_multicast() || self.owns(src) {
            return (false, false);
        }
        let mut deliver = false;
        match ethertype(frame) {
            ETHERTYPE_ARP_RAW => {
                if !valid_arp(frame) || frame[22..28] != frame[6..12] {
                    return (false, false);
                }
                deliver = dst.is_some_and(|addr| self.owns(addr));
            }
            ETHERTYPE_IPV4 => {
                deliver = !src.is_unspecified() && dst.is_some_and(|addr| self.owns(addr));
            }
            ETHERTYPE_IPV6 => {
                deliver = !src.is_unspecified() && dst.is_some_and(|addr| self.owns(addr));
                // NS uses the solicited-node multicast address for the host;
                // the IPv6 destination alone does not prove local intent.
                if !deliver
                    && frame.len() >= 78
                    && frame[20] == 58
                    && frame[54] == 135
                    && frame[21] == 255
                    && let Some(target) = parse_ip_bytes(&frame[62..78])
                {
                    deliver = self.owns(target);
                }
            }
            _ => {}
        }
        (deliver, deliver && frame[0] & 1 == 0)
    }
}

const ETHERTYPE_ARP_RAW: u16 = 0x0806;

fn ethertype(frame: &[u8]) -> u16 {
    if frame.len() < 14 {
        0
    } else {
        u16::from_be_bytes([frame[12], frame[13]])
    }
}

/// Source/destination IP addresses of a valid ARP/IPv4/IPv6 frame.
pub fn frame_addresses(frame: &[u8]) -> (Option<IpAddr>, Option<IpAddr>) {
    if !valid_frame_type(frame) {
        return (None, None);
    }
    match ethertype(frame) {
        ETHERTYPE_ARP_RAW => {
            if valid_arp(frame) {
                (
                    parse_ip_bytes(&frame[28..32]),
                    parse_ip_bytes(&frame[38..42]),
                )
            } else {
                (None, None)
            }
        }
        ETHERTYPE_IPV4 => (
            parse_ip_bytes(&frame[26..30]),
            parse_ip_bytes(&frame[30..34]),
        ),
        ETHERTYPE_IPV6 => (
            parse_ip_bytes(&frame[22..38]),
            parse_ip_bytes(&frame[38..54]),
        ),
        _ => (None, None),
    }
}

impl crate::frame::Translator {
    /// Learns guest source addresses from an outbound guest frame.
    pub fn learn_guest(&self, frame: &[u8]) {
        let (src, _) = frame_addresses(frame);
        if let Some(addr) = src
            && !addr.is_loopback()
        {
            self.learn_addr_value(addr);
        }
        if frame.len() >= 14
            && ethertype(frame) == ETHERTYPE_IPV6
            && let Some(target) = crate::frame::ndp_target_address(frame)
        {
            self.learn(&target);
        }
    }

    /// Wired host-inbound delivery: unicast frames must already be
    /// addressed to the guest MAC; the destination (and ARP target) MAC is
    /// rewritten to the guest so the guest stack accepts the frame.
    pub fn host_inbound(&self, frame: &[u8]) -> Option<Vec<u8>> {
        if !host_inbound_accepts(self, frame) {
            return None;
        }
        let mut f = frame.to_vec();
        rewrite_host_inbound(self, &mut f);
        Some(f)
    }

    /// Host-inbound as a ready-to-send stream packet (`4-byte length` +
    /// payload): the frame is copied once into the buffer the guest write
    /// loop consumes, instead of `Vec` then a second framing copy.
    pub(crate) fn host_inbound_framed(&self, frame: &[u8]) -> Option<Arc<[u8]>> {
        if !host_inbound_accepts(self, frame) {
            return None;
        }
        let mut packet = Vec::with_capacity(4 + frame.len());
        packet.extend_from_slice(&[0u8; 4]);
        packet.extend_from_slice(frame);
        rewrite_host_inbound(self, &mut packet[4..]);
        let len = u32::try_from(frame.len()).unwrap_or(u32::MAX);
        packet[0..4].copy_from_slice(&len.to_be_bytes());
        Some(packet.into())
    }
}

/// Shared acceptance gate of [`crate::frame::Translator::host_inbound`]:
/// a valid ARP/IPv4/IPv6 frame that is multicast or addressed to the guest.
fn host_inbound_accepts(translator: &crate::frame::Translator, frame: &[u8]) -> bool {
    if !valid_frame_type(frame) {
        return false;
    }
    frame[0] & 1 != 0 || frame[0..6] == translator.guest_mac()
}

/// Rewrites a host-bound unicast frame's destination (and ARP target) MAC
/// to the guest MAC in place.
fn rewrite_host_inbound(translator: &crate::frame::Translator, f: &mut [u8]) {
    if f[0] & 1 == 0 {
        f[0..6].copy_from_slice(&translator.guest_mac());
        if valid_arp(f) && f[32..38] == translator.host_mac() {
            f[32..38].copy_from_slice(&translator.guest_mac());
        }
    }
}

// ---------------------------------------------------------------------------
// Host frame normalization (port of host_offload.go)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct HostIpPacket {
    pub(crate) version: u8,
    pub(crate) protocol: u8,
    pub(crate) header: usize,
    pub(crate) end: usize,
    pub(crate) next_offset: usize,
    pub(crate) fragmented: bool,
}

fn be16(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

fn put_be16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_be_bytes());
}

pub(crate) fn parse_host_ip(ip: &[u8]) -> Option<HostIpPacket> {
    if ip.len() < 20 {
        return None;
    }
    let version = ip[0] >> 4;
    match version {
        4 => {
            let header = usize::from(ip[0] & 15) * 4;
            let protocol = ip[9];
            let mut end = usize::from(be16(ip, 2));
            if end == 0 && protocol == 6 {
                // LSO may leave the total length for the NIC to fill in.
                end = ip.len();
            }
            let fragmented = be16(ip, 6) & 0x3fff != 0;
            (header >= 20 && end >= header && end <= ip.len()).then_some(HostIpPacket {
                version,
                protocol,
                header,
                end,
                next_offset: 0,
                fragmented,
            })
        }
        6 => {
            if ip.len() < 40 {
                return None;
            }
            let mut p = HostIpPacket {
                version,
                protocol: ip[6],
                header: 40,
                end: 40 + usize::from(be16(ip, 4)),
                next_offset: 6,
                fragmented: false,
            };
            if p.end == 40 && p.protocol == 6 {
                p.end = ip.len();
            }
            if p.end > ip.len() {
                return None;
            }
            for _ in 0..8 {
                match p.protocol {
                    0 | 43 | 60 => {
                        if p.header + 8 > p.end {
                            return None;
                        }
                        let n = (usize::from(ip[p.header + 1]) + 1) * 8;
                        if p.header + n > p.end {
                            return None;
                        }
                        p.next_offset = p.header;
                        p.protocol = ip[p.header];
                        p.header += n;
                    }
                    44 => {
                        p.fragmented = true;
                        return (p.header + 8 <= p.end).then_some(p);
                    }
                    _ => return (p.header <= p.end).then_some(p),
                }
            }
            None
        }
        _ => None,
    }
}

/// Completes NIC-deferred checksums/lengths and segments oversized TCP
/// (LSO) or fragments oversized UDP/ICMP packets to `mtu`. Returns an empty
/// vector for frames that cannot be safely normalized.
pub fn normalize_host_frames(frame: &[u8], mtu: u32) -> Vec<Vec<u8>> {
    if !valid_frame_type(frame) {
        return Vec::new();
    }
    if ethertype(frame) == ETHERTYPE_ARP_RAW {
        return if valid_arp(frame) {
            vec![frame.to_vec()]
        } else {
            Vec::new()
        };
    }
    let Some(p) = parse_host_ip(&frame[14..]) else {
        return Vec::new();
    };
    let mut frame = frame[..14 + p.end].to_vec();
    let mtu = if mtu < 68 { 1500 } else { mtu as usize };
    if p.fragmented {
        if p.end > mtu {
            return Vec::new();
        }
        fix_host_ip_checksum(&mut frame[14..], &p);
        return vec![frame];
    }
    if p.protocol == 6 {
        let transport_at = 14 + p.header;
        let Some(transport) = frame.get(transport_at..) else {
            return Vec::new();
        };
        if transport.len() < 20 {
            return Vec::new();
        }
        let tcp_header = usize::from(transport[12] >> 4) * 4;
        if !(20..=transport.len()).contains(&tcp_header) {
            return Vec::new();
        }
        if p.end > mtu {
            let Some(payload_size) = mtu
                .checked_sub(p.header)
                .and_then(|v| v.checked_sub(tcp_header))
            else {
                return Vec::new();
            };
            if payload_size == 0 || transport[13] & 0x26 != 0 {
                return Vec::new();
            }
            let seq = u32::from_be_bytes([transport[4], transport[5], transport[6], transport[7]]);
            // Segment straight out of `transport` (a borrow of the working
            // frame copy): no intermediate whole-payload copy.
            let payload_len = transport.len() - tcp_header;
            let mut packets = Vec::new();
            let mut offset = 0usize;
            while offset < payload_len {
                let end = (offset + payload_size).min(payload_len);
                let mut f = frame[..14 + p.header + tcp_header].to_vec();
                f.extend_from_slice(&transport[tcp_header + offset..tcp_header + end]);
                let mut seg = p;
                seg.end = f.len() - 14;
                if p.version == 4 {
                    // IPv4 identification at frame offset 14+4.
                    let id = be16(&frame, 18);
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "segment count is bounded by frame length/MTU and the Go code adds it the same way"
                    )]
                    let new_id = id.wrapping_add(packets.len() as u16);
                    put_be16(&mut f, 18, new_id);
                }
                let tcp_at = 14 + p.header;
                let seq_now = seq.wrapping_add(u32::try_from(offset).unwrap_or(u32::MAX));
                f[tcp_at + 4..tcp_at + 8].copy_from_slice(&seq_now.to_be_bytes());
                if end < payload_len {
                    f[tcp_at + 13] &= !0x09; // FIN/PSH only on the last segment.
                }
                if offset != 0 {
                    f[tcp_at + 13] &= !0x80; // CWR only on the first segment.
                }
                if !fix_host_transport(&mut f[14..], &seg) {
                    return Vec::new();
                }
                packets.push(f);
                offset = end;
            }
            return packets;
        }
    }
    if !fix_host_transport(&mut frame[14..], &p) {
        return Vec::new();
    }
    if p.end <= mtu {
        return vec![frame];
    }
    fragment_host_packet(&frame, &p, mtu)
}

fn fix_host_ip_checksum(ip: &mut [u8], p: &HostIpPacket) {
    if p.version == 4 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "end was validated against the captured frame length (<= 65589) before this call"
        )]
        let end_u16 = p.end.min(u16::MAX as usize) as u16;
        put_be16(ip, 2, end_u16);
        ip[10] = 0;
        ip[11] = 0;
        let sum = crate::frame::frame_sum(&ip[..p.header]);
        put_be16(ip, 10, sum);
    } else {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "payload length fits u16 by IPv6 header validation (end - 40 <= 65535)"
        )]
        let payload = (p.end - 40).min(u16::MAX as usize) as u16;
        put_be16(ip, 4, payload);
    }
}

fn fix_host_transport(ip: &mut [u8], p: &HostIpPacket) -> bool {
    let (checksum_at, minimum) = match p.protocol {
        6 => (16usize, 20usize),
        17 => (6, 8),
        1 | 58 => (2, 4),
        _ => {
            fix_host_ip_checksum(ip, p);
            return true;
        }
    };
    let data_len = p.end - p.header;
    if data_len < minimum || p.header + data_len > ip.len() {
        return false;
    }
    if p.protocol == 17 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "UDP length equals data_len which is bounded by the IPv4/IPv6 total-length fields"
        )]
        let udp_len = data_len.min(u16::MAX as usize) as u16;
        put_udp_len(ip, p.header, udp_len);
    }
    let cksum_at = p.header + checksum_at;
    ip[cksum_at] = 0;
    ip[cksum_at + 1] = 0;
    // Fold the pseudo-header and the payload as slices: the old code
    // copied both into one Vec just to sum them.
    let mut sum = crate::frame::Sum16::new();
    if p.version == 4 && p.protocol != 1 {
        sum.update(&ip[12..20]);
        sum.update(&[
            0,
            p.protocol,
            u8::try_from((data_len >> 8) & 0xff).unwrap_or(0xff),
            u8::try_from(data_len & 0xff).unwrap_or(0xff),
        ]);
    } else if p.version == 6 {
        sum.update(&ip[8..40]);
        sum.update(&[
            0,
            0,
            u8::try_from((data_len >> 8) & 0xff).unwrap_or(0xff),
            u8::try_from(data_len & 0xff).unwrap_or(0xff),
            0,
            0,
            0,
            p.protocol,
        ]);
    }
    sum.update(&ip[p.header..p.end]);
    let mut sum = sum.finish();
    if p.protocol == 17 && sum == 0 {
        sum = 0xffff;
    }
    put_be16(ip, cksum_at, sum);
    fix_host_ip_checksum(ip, p);
    true
}

fn put_udp_len(ip: &mut [u8], header: usize, len: u16) {
    ip[header + 4..header + 6].copy_from_slice(&len.to_be_bytes());
}

static HOST_FRAGMENT_ID: AtomicU32 = AtomicU32::new(0);

#[expect(
    clippy::cast_possible_truncation,
    reason = "fragment size math mirrors the Go implementation; sizes are bounded by the validated frame length"
)]
fn fragment_host_packet(frame: &[u8], p: &HostIpPacket, mtu: usize) -> Vec<Vec<u8>> {
    let (header, extra) = if p.version == 4 {
        if be16(frame, 20) & 0x4000 != 0 {
            return Vec::new(); // DF set: never force-split.
        }
        // IP options have copy semantics we do not reproduce.
        if p.header != 20 {
            return Vec::new();
        }
        (p.header, 0usize)
    } else {
        (p.header, 8usize)
    };
    let Some(size) = mtu.checked_sub(header + extra) else {
        return Vec::new();
    };
    let size = size & !7;
    if size == 0 || size > mtu {
        return Vec::new();
    }
    let payload = &frame[14 + header..];
    let id = HOST_FRAGMENT_ID.fetch_add(1, Ordering::Relaxed);
    let mut packets = Vec::new();
    let mut offset = 0usize;
    while offset < payload.len() {
        let end = (offset + size).min(payload.len());
        let mut f = frame[..14 + header].to_vec();
        if p.version == 6 {
            f[14 + p.next_offset] = 44;
            let mut fragment = [0u8; 8];
            fragment[0] = p.protocol;
            // The 16-bit field is fragment-offset(13 bits) | res(2) | M(1):
            // the canonical encoding is (units << 3) | M, and because
            // `offset` is a multiple of 8 (size is masked with !7 above),
            // units << 3 == offset bytes — so the byte offset IS the
            // shifted-units encoding. Do not "fix" this to offset / 8
            // without the << 3; that would halve-shift every fragment.
            let mut flags = offset as u16;
            if end < payload.len() {
                flags |= 1;
            }
            fragment[2..4].copy_from_slice(&flags.to_be_bytes());
            fragment[4..8].copy_from_slice(&id.to_be_bytes());
            f.extend_from_slice(&fragment);
        } else {
            let mut flags = (offset / 8) as u16;
            if end < payload.len() {
                flags |= 0x2000;
            }
            f[20..22].copy_from_slice(&flags.to_be_bytes());
        }
        f.extend_from_slice(&payload[offset..end]);
        let mut seg = *p;
        seg.end = f.len() - 14;
        fix_host_ip_checksum(&mut f[14..], &seg);
        packets.push(f);
        offset = end;
    }
    packets
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::frame::tests::{build_arp_frame, build_ndp_frame};
    use crate::parse_mac;

    fn mac(text: &str) -> [u8; 6] {
        parse_mac(text).unwrap_or_else(|e| panic!("{e}"))
    }

    trait V6Ext {
        fn v6(self) -> std::net::Ipv6Addr;
    }

    impl V6Ext for IpAddr {
        fn v6(self) -> std::net::Ipv6Addr {
            match self {
                IpAddr::V6(addr) => addr,
                IpAddr::V4(_) => panic!("expected IPv6"),
            }
        }
    }

    fn host_link_with(addrs: &[&str]) -> HostLink {
        let parsed: Vec<IpAddr> = addrs
            .iter()
            .map(|s| s.parse::<IpAddr>().unwrap_or_else(|e| panic!("{e}")))
            .collect();
        HostLink::new(
            mac("02:00:00:00:00:f0"),
            1500,
            Arc::new(move || Ok(parsed.clone())),
        )
    }

    #[test]
    fn host_local_arp_before_learning_and_no_echo() {
        let host_mac = mac("02:00:00:00:00:f0");
        let guest = mac("52:54:00:11:22:33");
        let host = host_link_with(&["192.0.2.10", "2001:db8::10"]);
        let tr = crate::frame::Translator::new(guest, host_mac);

        // Host ARP broadcast must reach the guest before any IP learning.
        let bcast = [0xffu8; 6];
        let request = build_arp_frame(
            bcast,
            host_mac,
            host_mac,
            [192, 0, 2, 10],
            [0u8; 6],
            [192, 0, 2, 20],
            1,
        );
        assert!(host.from_host(&request));
        let delivered = tr
            .host_inbound(&request)
            .unwrap_or_else(|| panic!("dropped"));
        assert_eq!(delivered, request);

        // Guest ARP reply for the host is local-exclusive delivery.
        let reply = build_arp_frame(
            host_mac,
            guest,
            guest,
            [192, 0, 2, 20],
            host_mac,
            [192, 0, 2, 10],
            2,
        );
        let (deliver, exclusive) = host.to_host(&reply);
        assert!(
            deliver && exclusive,
            "guest ARP reply must be local-exclusive"
        );

        // Replaying the injected reply on the wire must not echo to the guest:
        // its source is the guest MAC, not the host.
        assert!(!host.from_host(&reply));
    }

    #[test]
    fn host_delivery_rejects_loopback_other_and_bogus_sources() {
        let host_mac = mac("02:00:00:00:00:f0");
        let guest = mac("52:54:00:11:22:33");
        let host = host_link_with(&["192.0.2.10"]);

        for dst in ["127.0.0.1", "192.0.2.30", "0.0.0.0"] {
            let mut frame = test_host_ip_frame(4, 17, 8);
            frame[0..6].copy_from_slice(&host_mac);
            frame[6..12].copy_from_slice(&guest);
            frame[26..30].copy_from_slice(&[192, 0, 2, 20]);
            let ip: IpAddr = dst.parse().unwrap_or_else(|e| panic!("{e}"));
            if let IpAddr::V4(v4) = ip {
                frame[30..34].copy_from_slice(&v4.octets());
            }
            let (deliver, exclusive) = host.to_host(&frame);
            assert!(!deliver && !exclusive, "dst {dst} must not enter host path");
        }
        for src in ["127.0.0.1", "192.0.2.10", "0.0.0.0", "224.0.0.1"] {
            let mut frame = test_host_ip_frame(4, 17, 8);
            frame[0..6].copy_from_slice(&host_mac);
            frame[6..12].copy_from_slice(&guest);
            let ip: IpAddr = src.parse().unwrap_or_else(|e| panic!("{e}"));
            if let IpAddr::V4(v4) = ip {
                frame[26..30].copy_from_slice(&v4.octets());
            }
            frame[30..34].copy_from_slice(&[192, 0, 2, 10]);
            let (deliver, _) = host.to_host(&frame);
            assert!(!deliver, "bogus src {src} must not enter host path");
        }
    }

    #[test]
    fn host_nd_neighbor_discovery() {
        let host_mac = mac("02:00:00:00:00:f0");
        let guest = mac("52:54:00:11:22:33");
        let host = host_link_with(&["2001:db8::10"]);
        let tr = crate::frame::Translator::new(guest, host_mac);
        let _ = tr;
        let solicited = [0x33, 0x33, 0xff, 0x00, 0x00, 0x20];
        let request = build_ndp_frame(
            solicited,
            host_mac,
            "2001:db8::10"
                .parse::<IpAddr>()
                .unwrap_or_else(|e| panic!("{e}"))
                .v6()
                .octets(),
            "ff02::1:ff00:20"
                .parse::<IpAddr>()
                .unwrap_or_else(|e| panic!("{e}"))
                .v6()
                .octets(),
            "2001:db8::20"
                .parse::<IpAddr>()
                .unwrap_or_else(|e| panic!("{e}"))
                .v6()
                .octets(),
            135,
            1,
            Some(host_mac),
        );
        assert!(host.from_host(&request));
        // Guest NS asking for the host: deliver locally but not exclusive.
        let guest_ns = build_ndp_frame(
            [0x33, 0x33, 0xff, 0x00, 0x00, 0x10],
            guest,
            "2001:db8::20"
                .parse::<IpAddr>()
                .unwrap_or_else(|e| panic!("{e}"))
                .v6()
                .octets(),
            "ff02::1:ff00:10"
                .parse::<IpAddr>()
                .unwrap_or_else(|e| panic!("{e}"))
                .v6()
                .octets(),
            "2001:db8::10"
                .parse::<IpAddr>()
                .unwrap_or_else(|e| panic!("{e}"))
                .v6()
                .octets(),
            135,
            1,
            Some(guest),
        );
        let (deliver, exclusive) = host.to_host(&guest_ns);
        assert!(
            deliver && !exclusive,
            "NS for host: deliver+continue to LAN"
        );
    }

    pub(crate) fn test_host_ip_frame(version: u8, protocol: u8, payload_size: usize) -> Vec<u8> {
        let (header, transport) = if version == 6 { (40, 32) } else { (20, 8) };
        let transport = if protocol == 6 { 32 } else { transport };
        let mut f = vec![0u8; 14 + header + transport + payload_size];
        f[0..6].copy_from_slice(&mac("52:54:00:11:22:33"));
        f[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 0xf0]);
        let ethertype: u16 = if version == 4 { 0x0800 } else { 0x86dd };
        f[12..14].copy_from_slice(&ethertype.to_be_bytes());
        let ip = &mut f[14..];
        if version == 4 {
            ip[0] = 0x45;
            ip[8] = 64;
            ip[9] = protocol;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "payload sizes in tests fit the u16 total-length field"
            )]
            let len = ip.len() as u16;
            ip[2..4].copy_from_slice(&len.to_be_bytes());
            ip[12..16].copy_from_slice(&[192, 0, 2, 10]);
            ip[16..20].copy_from_slice(&[192, 0, 2, 20]);
        } else {
            ip[0] = 0x60;
            ip[6] = protocol;
            ip[7] = 64;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "payload sizes in tests fit the u16 payload-length field"
            )]
            let len = (ip.len() - 40) as u16;
            ip[4..6].copy_from_slice(&len.to_be_bytes());
            ip[8..24].copy_from_slice(
                &"2001:db8::10"
                    .parse::<IpAddr>()
                    .unwrap_or_else(|e| panic!("{e}"))
                    .v6()
                    .octets(),
            );
            ip[24..40].copy_from_slice(
                &"2001:db8::20"
                    .parse::<IpAddr>()
                    .unwrap_or_else(|e| panic!("{e}"))
                    .v6()
                    .octets(),
            );
        }
        let tcp = &mut f[14 + header..];
        tcp[0..2].copy_from_slice(&12345u16.to_be_bytes());
        tcp[2..4].copy_from_slice(&23456u16.to_be_bytes());
        if protocol == 6 {
            tcp[4..8].copy_from_slice(&1000u32.to_be_bytes());
            tcp[12] = 0x80;
            tcp[13] = 0x99;
            tcp[20..32].copy_from_slice(&[1, 1, 8, 10, 0, 0, 0, 1, 0, 0, 0, 2]);
        } else {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "transport sizes in tests fit u16 by construction"
            )]
            let len = tcp.len() as u16;
            tcp[4..6].copy_from_slice(&len.to_be_bytes());
        }
        for i in 0..payload_size {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "test payload pattern intentionally wraps modulo 256"
            )]
            let byte = (i.wrapping_mul(37) & 0xff) as u8;
            tcp[transport + i] = byte;
        }
        f
    }

    fn assert_transport_checksum(ip: &[u8], version: u8, protocol: u8, header: usize) {
        let data = &ip[header..];
        let mut pseudo: Vec<u8> = Vec::new();
        if version == 4 {
            assert_eq!(
                crate::frame::frame_sum(&ip[..header]),
                0,
                "IPv4 header checksum"
            );
            assert_eq!(usize::from(be16(ip, 2)), ip.len(), "IPv4 total length");
            pseudo.extend_from_slice(&ip[12..20]);
            pseudo.extend_from_slice(&[0, protocol]);
            pseudo.push(u8::try_from((data.len() >> 8) & 0xff).unwrap_or(0xff));
            pseudo.push(u8::try_from(data.len() & 0xff).unwrap_or(0xff));
        } else {
            assert_eq!(
                usize::from(be16(ip, 4)),
                ip.len() - 40,
                "IPv6 payload length"
            );
            pseudo.extend_from_slice(&ip[8..40]);
            pseudo.extend_from_slice(&[0, 0]);
            pseudo.push(u8::try_from((data.len() >> 8) & 0xff).unwrap_or(0xff));
            pseudo.push(u8::try_from(data.len() & 0xff).unwrap_or(0xff));
            pseudo.extend_from_slice(&[0, 0, 0, protocol]);
        }
        pseudo.extend_from_slice(data);
        assert_eq!(
            crate::frame::frame_sum(&pseudo),
            0,
            "transport checksum must validate"
        );
    }

    #[test]
    fn offload_repairs_checksums_without_changing_original() {
        for version in [4u8, 6] {
            for protocol in [6u8, 17] {
                let frame = test_host_ip_frame(version, protocol, 100);
                let original = frame.clone();
                let packets = normalize_host_frames(&frame, 1500);
                assert_eq!(packets.len(), 1);
                assert_eq!(frame, original, "input must not be mutated");
                let header = if version == 6 { 40 } else { 20 };
                assert_transport_checksum(&packets[0][14..], version, protocol, header);
            }
        }
    }

    #[test]
    fn offload_tcp_segments_preserve_sequence_and_flags() {
        for version in [4u8, 6] {
            for zero_length in [false, true] {
                let mut frame = test_host_ip_frame(version, 6, 16_000);
                let header = if version == 6 { 40 } else { 20 };
                if zero_length {
                    if version == 4 {
                        frame[16] = 0;
                        frame[17] = 0;
                    } else {
                        frame[18] = 0;
                        frame[19] = 0;
                    }
                }
                let packets = normalize_host_frames(&frame, 1500);
                assert!(packets.len() >= 2, "LSO-sized TCP must segment");
                let mut reassembled: Vec<u8> = Vec::new();
                for (i, packet) in packets.iter().enumerate() {
                    assert!(packet.len() - 14 <= 1500, "segment exceeds MTU");
                    let ip = &packet[14..];
                    let tcp = &packet[14 + header..];
                    let expected_seq = 1000u32 + u32::try_from(reassembled.len()).unwrap_or(0);
                    assert_eq!(
                        u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]),
                        expected_seq
                    );
                    if i + 1 != packets.len() {
                        assert_eq!(tcp[13] & 9, 0, "FIN/PSH only on last segment");
                    }
                    if i != 0 {
                        assert_eq!(tcp[13] & 0x80, 0, "CWR only on first segment");
                    }
                    assert_transport_checksum(ip, version, 6, header);
                    reassembled.extend_from_slice(&tcp[32..]);
                }
                assert_eq!(reassembled.as_slice(), &frame[14 + header + 32..]);
            }
        }
    }

    #[test]
    fn offload_rejects_df_and_malformed_lengths() {
        let mut frame = test_host_ip_frame(4, 17, 9000);
        frame[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
        assert!(
            normalize_host_frames(&frame, 1500).is_empty(),
            "DF must not be split"
        );
        for version in [4u8, 6] {
            let mut frame = test_host_ip_frame(version, 6, 100);
            if version == 4 {
                frame[16..18].copy_from_slice(&u16::MAX.to_be_bytes());
            } else {
                frame[18..20].copy_from_slice(&u16::MAX.to_be_bytes());
            }
            assert!(normalize_host_frames(&frame, 1500).is_empty());
            for n in 0..frame.len() {
                let _ = normalize_host_frames(&frame[..n], 1500);
            }
        }
    }

    #[test]
    fn host_address_refresh_fails_closed() {
        let provider: AddressProvider = Arc::new(|| Err("interface disconnected".to_string()));
        let link = HostLink::new(mac("02:00:00:00:00:f0"), 1500, provider);
        let ip: IpAddr = "192.0.2.10".parse().unwrap_or_else(|e| panic!("{e}"));
        assert!(!link.owns(ip), "failed refresh must drop stale addresses");
    }

    /// The provider may block in the OS; it must run without the state lock,
    /// so another thread's `owns` answers from the cache instead of
    /// queueing behind it.
    #[test]
    fn host_address_refresh_does_not_hold_the_state_lock_across_the_provider() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let provider: AddressProvider = Arc::new(move || {
            entered_tx.send(()).expect("provider entered");
            let _ = release_rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
            Ok(vec!["192.0.2.10".parse().expect("ip")])
        });
        let link = Arc::new(HostLink::new(mac("02:00:00:00:00:f0"), 1500, provider));
        let refreshing = {
            let link = Arc::clone(&link);
            std::thread::spawn(move || link.owns("192.0.2.10".parse().expect("ip")))
        };
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the provider runs");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let waiting = {
            let link = Arc::clone(&link);
            std::thread::spawn(move || {
                let _ = done_tx.send(link.owns("192.0.2.99".parse().expect("ip")));
            })
        };
        let quick = done_rx.recv_timeout(Duration::from_secs(2));
        release_tx.send(()).expect("release the provider");
        assert!(
            refreshing.join().expect("refresh thread"),
            "the refreshed address is owned"
        );
        waiting.join().expect("waiter thread");
        assert!(
            quick.is_ok(),
            "a second owns must not wait for the provider under the state lock"
        );
        assert!(
            !quick.expect("second owns result"),
            "an unrelated address is not owned"
        );
    }
}
