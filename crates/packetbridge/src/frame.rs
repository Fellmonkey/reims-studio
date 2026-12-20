//! Ethernet frame translation between the guest and the physical uplink.
//!
//! Port of the Go `translator` (`Reims-Go/internal/packetbridge/frame.go`),
//! wired branch only: on a wired uplink the guest MAC is preserved and
//! frames pass through untouched (standard L2 bridging). The WLAN branch
//! (MAC translation to the host MAC, DHCP broadcast-flag forcing, NDP
//! option rewriting) is an honest stub in the MVP — wireless uplinks are
//! rejected with [`crate::Error::Unsupported`] at construction time rather
//! than silently mistranslated.

use std::collections::{HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::RwLock;

use crate::Error;

/// Ethernet type for ARP.
pub const ETHERTYPE_ARP: u16 = 0x0806;
/// Ethernet type for IPv4.
pub const ETHERTYPE_IPV4: u16 = 0x0800;
/// Ethernet type for IPv6.
pub const ETHERTYPE_IPV6: u16 = 0x86dd;

/// Maximum number of guest IP addresses kept in the learned set.
pub const MAX_LEARNED_ADDRESSES: usize = 256;

struct LearnedAddresses {
    set: HashSet<IpAddr>,
    order: VecDeque<IpAddr>,
}

/// Per-bridge frame translator (wired passthrough in the MVP).
pub struct Translator {
    guest: [u8; 6],
    host: [u8; 6],
    addresses: RwLock<LearnedAddresses>,
}

impl Translator {
    /// Creates a wired-passthrough translator for one guest NIC.
    pub fn new(guest: [u8; 6], host: [u8; 6]) -> Self {
        Self {
            guest,
            host,
            addresses: RwLock::new(LearnedAddresses {
                set: HashSet::new(),
                order: VecDeque::new(),
            }),
        }
    }

    /// Creates a translator honouring an explicit wired/wireless request.
    ///
    /// Wireless translation is not implemented in the MVP; requesting it
    /// fails loudly instead of degrading to passthrough on a WLAN uplink
    /// (where the AP would drop frames sourced from a foreign MAC).
    pub fn new_with_mode(guest: [u8; 6], host: [u8; 6], wireless: bool) -> Result<Self, Error> {
        if wireless {
            return Err(Error::Unsupported(
                "wireless (WLAN) uplink translation is not implemented in packetbridge MVP; use a wired uplink",
            ));
        }
        Ok(Self::new(guest, host))
    }

    /// The guest MAC this translator serves.
    pub fn guest_mac(&self) -> [u8; 6] {
        self.guest
    }

    /// The physical uplink (host) MAC.
    pub fn host_mac(&self) -> [u8; 6] {
        self.host
    }

    fn learn_addr(&self, addr: IpAddr) {
        if addr.is_unspecified() || addr.is_multicast() {
            return;
        }
        let addr = unmap(addr);
        if let Ok(guard) = self.addresses.read()
            && guard.set.contains(&addr)
        {
            return;
        }
        let Ok(mut guard) = self.addresses.write() else {
            return;
        };
        if guard.set.contains(&addr) {
            return;
        }
        if guard.order.len() >= MAX_LEARNED_ADDRESSES
            && let Some(evict) = guard.order.pop_front()
        {
            guard.set.remove(&evict);
        }
        guard.set.insert(addr);
        guard.order.push_back(addr);
    }

    /// Learns a guest source address from raw IP bytes (4 or 16 bytes).
    pub fn learn(&self, ip: &[u8]) {
        if let Some(addr) = parse_ip_bytes(ip) {
            self.learn_addr(addr);
        }
    }

    /// Learns a guest source address.
    pub fn learn_addr_value(&self, addr: IpAddr) {
        self.learn_addr(addr);
    }

    /// Whether `ip` (raw 4/16 bytes) is a learned guest address.
    pub fn owns(&self, ip: &[u8]) -> bool {
        parse_ip_bytes(ip).is_some_and(|addr| self.owns_addr(addr))
    }

    /// Whether `addr` is a learned guest address.
    pub fn owns_addr(&self, addr: IpAddr) -> bool {
        let addr = unmap(addr);
        self.addresses
            .read()
            .is_ok_and(|guard| guard.set.contains(&addr))
    }

    /// Wired outbound decision: whether the frame may go to the wire.
    ///
    /// Valid ARP/IPv4/IPv6 traffic from this guest is accepted verbatim
    /// (the Go wired branch, including not forcing the DHCP broadcast
    /// flag or touching ARP); the caller can write the borrowed frame
    /// directly instead of copying it into a fresh `Vec`.
    pub fn outbound_accepts(&self, frame: &[u8]) -> bool {
        frame.len() >= 14 && frame[6..12] == self.guest && valid_frame_type(frame)
    }

    /// Wired outbound: guest frames keep the guest MAC and payload verbatim.
    ///
    /// Returns `None` for frames that are not valid ARP/IPv4/IPv6 traffic
    /// from this guest.
    pub fn outbound(&self, frame: &[u8]) -> Option<Vec<u8>> {
        self.outbound_accepts(frame).then(|| frame.to_vec())
    }

    /// Wired inbound decision: unicast frames must be addressed to the
    /// guest MAC, broadcast/multicast pass, and the capture loopback of
    /// the guest's own transmitted frames is dropped. The hot path uses
    /// this to decide without materializing a per-guest copy.
    pub fn inbound_accepts(&self, frame: &[u8]) -> bool {
        if frame.len() < 14 {
            return false;
        }
        if frame[6..12] == self.guest {
            return false;
        }
        if !valid_frame_type(frame) {
            return false;
        }
        frame[0] & 1 != 0 || frame[0..6] == self.guest
    }

    /// Wired inbound: the accepted frame verbatim (see [`Self::inbound_accepts`]).
    pub fn inbound(&self, frame: &[u8]) -> Option<Vec<u8>> {
        self.inbound_accepts(frame).then(|| frame.to_vec())
    }
}

/// Streaming ones-complement 16-bit checksum over several slices.
///
/// The concatenation of every [`Self::update`] slice is summed as if it
/// were one buffer, so a pseudo-header plus a transport payload can be
/// folded without copying them together. An odd tail byte carries into
/// the next slice as the high half of the following 16-bit word, exactly
/// like the concatenated buffer would.
#[derive(Default)]
pub struct Sum16 {
    sum: u32,
    pending: Option<u8>,
}

impl Sum16 {
    /// Creates an empty accumulator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the next slice of the byte stream.
    pub fn update(&mut self, data: &[u8]) {
        let mut data = data;
        if let Some(high) = self.pending.take() {
            match data.split_first() {
                Some((&low, rest)) => {
                    self.sum += u32::from(u16::from_be_bytes([high, low]));
                    data = rest;
                }
                None => {
                    self.pending = Some(high);
                    return;
                }
            }
        }
        let (chunks, rem) = data.as_chunks::<2>();
        for pair in chunks {
            self.sum += u32::from(u16::from_be_bytes(*pair));
        }
        if let Some(&byte) = rem.first() {
            self.pending = Some(byte);
        }
    }

    /// Folds the carries and returns the complemented checksum.
    pub fn finish(self) -> u16 {
        let mut sum = self.sum;
        if let Some(high) = self.pending {
            sum += u32::from(high) << 8;
        }
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        // sum fits u16 here; the complement cannot truncate.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "sum is folded to 16 bits immediately above"
        )]
        let folded = sum as u16;
        !folded
    }
}

/// Ones-complement checksum used by IPv4/ICMPv6/transport headers.
pub fn frame_sum(data: &[u8]) -> u16 {
    let mut sum = Sum16::new();
    sum.update(data);
    sum.finish()
}

/// Whether the frame has a supported EtherType and minimum L3 length.
pub fn valid_frame_type(frame: &[u8]) -> bool {
    if frame.len() < 14 {
        return false;
    }
    match u16::from_be_bytes([frame[12], frame[13]]) {
        ETHERTYPE_ARP => frame.len() >= 42 && frame[18] == 6 && frame[19] == 4,
        ETHERTYPE_IPV4 => frame.len() >= 34 && frame[14] >> 4 == 4,
        ETHERTYPE_IPV6 => frame.len() >= 54 && frame[14] >> 4 == 6,
        _ => false,
    }
}

/// Whether the frame is a well-formed ARP packet for Ethernet/IPv4.
pub fn valid_arp(frame: &[u8]) -> bool {
    frame.len() >= 42
        && u16::from_be_bytes([frame[12], frame[13]]) == ETHERTYPE_ARP
        && u16::from_be_bytes([frame[14], frame[15]]) == 1
        && u16::from_be_bytes([frame[16], frame[17]]) == ETHERTYPE_IPV4
        && frame[18] == 6
        && frame[19] == 4
        && (frame[21] == 1 || frame[21] == 2)
        && frame[20] == 0
}

/// Parses raw IP bytes into an address, unmapping IPv4-mapped IPv6.
pub fn parse_ip_bytes(ip: &[u8]) -> Option<IpAddr> {
    match ip.len() {
        4 => Some(IpAddr::V4(std::net::Ipv4Addr::new(
            ip[0], ip[1], ip[2], ip[3],
        ))),
        16 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(ip);
            Some(unmap(IpAddr::V6(std::net::Ipv6Addr::from(octets))))
        }
        _ => None,
    }
}

fn unmap(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        other => other,
    }
}

/// Extracts the NDP target address of a DAD NS (src == `::`) or NA frame.
///
/// The port of Go `ndpTargetAddress`: ordinary NS targets belong to the
/// peer and must never be learned, only DAD/NA targets are the guest's own.
pub fn ndp_target_address(frame: &[u8]) -> Option<[u8; 16]> {
    if frame.len() < 78 || frame[20] != 58 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([frame[18], frame[19]]));
    if length < 24 || 54 + length > frame.len() {
        return None;
    }
    let icmp = &frame[54..54 + length];
    match icmp[0] {
        135 => {
            // Only DAD (source == ::) vouches for the target being ours.
            if frame[22..38].iter().all(|&b| b == 0) {
                let mut target = [0u8; 16];
                target.copy_from_slice(&icmp[8..24]);
                Some(target)
            } else {
                None
            }
        }
        136 => {
            let mut target = [0u8; 16];
            target.copy_from_slice(&icmp[8..24]);
            Some(target)
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn must_mac(text: &str) -> [u8; 6] {
        crate::parse_mac(text).unwrap_or_else(|e| panic!("{e}"))
    }

    pub(crate) fn build_arp_frame(
        dst: [u8; 6],
        src: [u8; 6],
        sha: [u8; 6],
        spa: [u8; 4],
        tha: [u8; 6],
        tpa: [u8; 4],
        op: u16,
    ) -> Vec<u8> {
        let mut f = vec![0u8; 42];
        f[0..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&src);
        f[12..14].copy_from_slice(&ETHERTYPE_ARP.to_be_bytes());
        f[14..16].copy_from_slice(&1u16.to_be_bytes());
        f[16..18].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        f[18] = 6;
        f[19] = 4;
        f[20..22].copy_from_slice(&op.to_be_bytes());
        f[22..28].copy_from_slice(&sha);
        f[28..32].copy_from_slice(&spa);
        f[32..38].copy_from_slice(&tha);
        f[38..42].copy_from_slice(&tpa);
        f
    }

    pub(crate) fn build_dhcp_frame(
        dst: [u8; 6],
        src: [u8; 6],
        src_port: u16,
        dst_port: u16,
        chaddr: [u8; 6],
        yiaddr: Option<[u8; 4]>,
        flags: u16,
    ) -> Vec<u8> {
        let mut bootp = vec![0u8; 248];
        bootp[0] = if src_port == 68 { 1 } else { 2 };
        bootp[1] = 1;
        bootp[2] = 6;
        bootp[10..12].copy_from_slice(&flags.to_be_bytes());
        if let Some(yi) = yiaddr {
            bootp[16..20].copy_from_slice(&yi);
        }
        bootp[28..34].copy_from_slice(&chaddr);
        bootp[236..240].copy_from_slice(&0x6382_5363u32.to_be_bytes());

        let udp_len = 8 + bootp.len();
        let mut udp = vec![0u8; udp_len];
        udp[0..2].copy_from_slice(&src_port.to_be_bytes());
        udp[2..4].copy_from_slice(&dst_port.to_be_bytes());
        #[expect(
            clippy::cast_possible_truncation,
            reason = "test frame lengths are far below u16::MAX"
        )]
        let udp_len_u16 = udp_len as u16;
        udp[4..6].copy_from_slice(&udp_len_u16.to_be_bytes());
        udp[6..8].copy_from_slice(&0xabcd_u16.to_be_bytes());
        udp[8..].copy_from_slice(&bootp);

        let ip_len = 20 + udp.len();
        let mut ip = vec![0u8; ip_len];
        ip[0] = 0x45;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "test frame lengths are far below u16::MAX"
        )]
        let ip_len_u16 = ip_len as u16;
        ip[2..4].copy_from_slice(&ip_len_u16.to_be_bytes());
        ip[8] = 64;
        ip[9] = 17;
        ip[12..16].copy_from_slice(&[192, 168, 1, 50]);
        ip[16..20].copy_from_slice(&[255, 255, 255, 255]);
        ip[20..].copy_from_slice(&udp);

        let mut f = vec![0u8; 14 + ip.len()];
        f[0..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&src);
        f[12..14].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        f[14..].copy_from_slice(&ip);
        f
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "test frame builder mirrors the Go buildNDPFrame helper signature"
    )]
    pub(crate) fn build_ndp_frame(
        dst: [u8; 6],
        src: [u8; 6],
        src_ip: [u8; 16],
        dst_ip: [u8; 16],
        target_ip: [u8; 16],
        icmp_type: u8,
        opt_type: u8,
        opt_mac: Option<[u8; 6]>,
    ) -> Vec<u8> {
        let mut icmp_len = 24usize;
        if opt_mac.is_some() {
            icmp_len += 8;
        }
        let mut icmp = vec![0u8; icmp_len];
        icmp[0] = icmp_type;
        icmp[8..24].copy_from_slice(&target_ip);
        if let Some(mac) = opt_mac {
            icmp[24] = opt_type;
            icmp[25] = 1;
            icmp[26..32].copy_from_slice(&mac);
        }
        let mut f = vec![0u8; 54 + icmp_len];
        f[0..6].copy_from_slice(&dst);
        f[6..12].copy_from_slice(&src);
        f[12..14].copy_from_slice(&ETHERTYPE_IPV6.to_be_bytes());
        f[14] = 0x60;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "test NDP length fits u16 by construction"
        )]
        let icmp_len_u16 = icmp_len as u16;
        f[18..20].copy_from_slice(&icmp_len_u16.to_be_bytes());
        f[20] = 58;
        f[21] = 255;
        f[22..38].copy_from_slice(&src_ip);
        f[38..54].copy_from_slice(&dst_ip);
        f[54..].copy_from_slice(&icmp);

        let mut pseudo = Vec::with_capacity(32 + 4 + 4 + icmp_len);
        pseudo.extend_from_slice(&f[22..54]);
        pseudo.extend_from_slice(&[0, 0]);
        pseudo.extend_from_slice(&u32::try_from(icmp_len).unwrap_or(0).to_be_bytes()[4..]);
        pseudo.extend_from_slice(&[0, 0, 0, 58]);
        pseudo.extend_from_slice(&f[54..]);
        let sum = frame_sum(&pseudo);
        f[56..58].copy_from_slice(&sum.to_be_bytes());
        f
    }

    fn v6(text: &str) -> [u8; 16] {
        let addr: std::net::Ipv6Addr = text.parse().unwrap_or_else(|e| panic!("{e}"));
        addr.octets()
    }

    #[test]
    fn wired_l2_passthrough() {
        let guest = must_mac("52:54:00:11:22:33");
        let host = must_mac("02:00:00:00:00:f0");
        let peer = must_mac("bc:24:11:50:e3:da");
        let bcast = [0xffu8; 6];

        let tr = Translator::new(guest, host);

        // Outbound DHCP preserves guest MAC and does NOT force broadcast flag.
        let dhcp = build_dhcp_frame(bcast, guest, 68, 67, guest, None, 0x0000);
        let out = tr.outbound(&dhcp).unwrap_or_else(|| panic!("dropped"));
        assert_eq!(out[6..12], guest);
        assert_eq!(
            u16::from_be_bytes([out[52], out[53]]),
            0,
            "wired outbound must not force the DHCP broadcast flag"
        );

        // Outbound ARP preserves the sender hardware address.
        let arp = build_arp_frame(
            bcast,
            guest,
            guest,
            [172, 18, 1, 207],
            [0u8; 6],
            [172, 18, 1, 1],
            1,
        );
        let out_arp = tr.outbound(&arp).unwrap_or_else(|| panic!("dropped"));
        assert_eq!(out_arp[22..28], guest);

        // Inbound unicast to the guest MAC passes; other unicast is dropped.
        let in_guest = build_arp_frame(
            guest,
            peer,
            peer,
            [172, 18, 1, 1],
            guest,
            [172, 18, 1, 207],
            2,
        );
        let got = tr.inbound(&in_guest).unwrap_or_else(|| panic!("dropped"));
        assert_eq!(got[0..6], guest);
        let in_other = build_arp_frame(
            host,
            peer,
            peer,
            [172, 18, 1, 1],
            host,
            [172, 18, 1, 186],
            2,
        );
        assert!(
            tr.inbound(&in_other).is_none(),
            "host unicast leaked to guest"
        );

        // Loopback of the guest's own TX is dropped.
        assert!(tr.inbound(&arp).is_none());

        // Inbound IPv6 solicited-node multicast passes through untouched.
        let ns_dst = [0x33, 0x33, 0xff, 0x04, 0x83, 0x7c];
        let in_ns = build_ndp_frame(
            ns_dst,
            peer,
            v6("fe80::1"),
            v6("ff02::1:ff04:837c"),
            v6("2409::837c"),
            135,
            1,
            Some(peer),
        );
        assert!(tr.inbound(&in_ns).is_some());
    }

    #[test]
    fn wireless_construction_is_explicitly_unsupported() {
        let guest = must_mac("52:54:00:11:22:33");
        let host = must_mac("02:00:00:00:00:f0");
        let err = Translator::new_with_mode(guest, host, true)
            .err()
            .unwrap_or_else(|| panic!("wireless must be rejected in MVP"));
        assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");
        assert!(Translator::new_with_mode(guest, host, false).is_ok());
    }

    #[test]
    fn learned_addresses_evict_oldest_and_skip_multicast() {
        let guest = must_mac("52:54:00:11:22:33");
        let host = must_mac("02:00:00:00:00:f0");
        let tr = Translator::new(guest, host);
        tr.learn(&[224, 0, 0, 1]);
        assert!(!tr.owns(&[224, 0, 0, 1]), "multicast must not be learned");
        tr.learn(&[0, 0, 0, 0]);
        assert!(!tr.owns(&[0, 0, 0, 0]), "unspecified must not be learned");
        tr.learn(&[10, 0, 0, 1]);
        assert!(tr.owns(&[10, 0, 0, 1]));
        // Learn MAX_LEARNED_ADDRESSES further distinct addresses (10.1.x.1);
        // the oldest entry (10.0.0.1) must be evicted.
        for i in 0..MAX_LEARNED_ADDRESSES {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "loop counter is bounded by MAX_LEARNED_ADDRESSES (256)"
            )]
            let third = i as u8;
            tr.learn(&[10, 1, third, 1]);
        }
        assert!(!tr.owns(&[10, 0, 0, 1]), "oldest address must be evicted");
        assert!(tr.owns(&[10, 1, 255, 1]), "newest address must be present");
    }

    #[test]
    fn ndp_target_only_for_dad_or_na() {
        let guest = must_mac("52:54:00:11:22:33");
        let peer = must_mac("bc:24:11:50:e3:da");
        let secured = v6("2409:8a55:1476:c7e1:f2:74f0:ba04:837c");
        let link_local = v6("fe80::c38:4e7c:d13f:f8e5");
        // Ordinary NS: target is the peer, must not be returned.
        let ordinary = build_ndp_frame(
            [0x33, 0x33, 0xff, 0xe8, 0x7a, 0x8d],
            guest,
            link_local,
            v6("ff02::1:ffe8:7a8d"),
            v6("2409:8a55:1476:c7e1:e111:46ea:dfe8:7a8d"),
            135,
            1,
            Some(guest),
        );
        assert_eq!(ndp_target_address(&ordinary), None);
        let _ = peer;
        // DAD NS (src ::): target is ours.
        let dad = build_ndp_frame(
            [0x33, 0x33, 0xff, 0x04, 0x83, 0x7c],
            guest,
            [0u8; 16],
            v6("ff02::1:ff04:837c"),
            secured,
            135,
            0,
            None,
        );
        assert_eq!(ndp_target_address(&dad), Some(secured));
        // NA (src fe80::): target is ours.
        let na = build_ndp_frame(
            peer,
            guest,
            link_local,
            v6("2409:8a55:1476:c7e1:e111:46ea:dfe8:7a8d"),
            secured,
            136,
            2,
            Some(guest),
        );
        assert_eq!(ndp_target_address(&na), Some(secured));
    }

    /// Exact minimum lengths, the version nibbles and the ARP operation
    /// field are all load-bearing: one byte short or one wrong nibble and
    /// the frame parsers would read fields past the Ethernet header.
    #[test]
    fn valid_frame_type_and_arp_pin_boundaries_versions_and_vlan() {
        let mut ipv4 = vec![0u8; 34];
        ipv4[12..14].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        ipv4[14] = 0x45;
        assert!(valid_frame_type(&ipv4));
        assert!(!valid_frame_type(&ipv4[..33]), "IPv4 needs 34 bytes");
        let mut wrong_version = ipv4.clone();
        wrong_version[14] = 0x65;
        assert!(
            !valid_frame_type(&wrong_version),
            "IPv4 version nibble must be 4"
        );

        let mut ipv6 = vec![0u8; 54];
        ipv6[12..14].copy_from_slice(&ETHERTYPE_IPV6.to_be_bytes());
        ipv6[14] = 0x60;
        assert!(valid_frame_type(&ipv6));
        assert!(!valid_frame_type(&ipv6[..53]), "IPv6 needs 54 bytes");
        let mut wrong_version6 = ipv6.clone();
        wrong_version6[14] = 0x40;
        assert!(!valid_frame_type(&wrong_version6));

        let arp = build_arp_frame(
            [0xff; 6],
            [1; 6],
            [1; 6],
            [10, 0, 0, 1],
            [0; 6],
            [10, 0, 0, 2],
            1,
        );
        assert!(valid_frame_type(&arp));
        assert!(!valid_frame_type(&arp[..41]), "ARP needs 42 bytes");
        let mut bad_hlen = arp.clone();
        bad_hlen[18] = 8;
        assert!(!valid_frame_type(&bad_hlen));
        let mut bad_plen = arp.clone();
        bad_plen[19] = 6;
        assert!(!valid_frame_type(&bad_plen));

        assert!(valid_arp(&arp));
        let mut op3 = arp.clone();
        op3[21] = 3;
        assert!(!valid_arp(&op3), "only ARP request/reply are accepted");
        let mut htype = arp.clone();
        htype[15] = 0;
        assert!(!valid_arp(&htype), "hardware type must be Ethernet");
        let mut ptype = arp.clone();
        ptype[16] = 0x86;
        assert!(!valid_arp(&ptype), "protocol type must be IPv4");

        // A VLAN tag shifts every following field by four bytes. It is not
        // supported, so accepting it here would let `frame_addresses` read
        // the TCI and inner header as IP and mis-attribute the source.
        let mut vlan = vec![0u8; 38];
        vlan[12..14].copy_from_slice(&0x8100u16.to_be_bytes());
        vlan[14..16].copy_from_slice(&1u16.to_be_bytes());
        vlan[16..18].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        vlan[18] = 0x45;
        assert!(
            !valid_frame_type(&vlan),
            "VLAN-tagged frames are unsupported"
        );
        assert!(!valid_frame_type(&[0u8; 13]), "short frames are rejected");
    }
}
