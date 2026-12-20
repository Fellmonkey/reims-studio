//! Property tests (RUST_STYLE §7: proptest for parsers, wire formats and
//! round-trips), lived in-crate rather than in `tests/` because
//! `write_stream_frame`/`read_stream_frame` are generic over the
//! crate-private `StreamRead`/`StreamWrite` traits — an integration test
//! could not implement them. Everything runs in memory; no NIC, no
//! sockets, no clock (the one function that stamps fragment ids,
//! `normalize_host_frames`, is only checked for shape/checksum/
//! idempotence invariants that do not depend on the id value).
//!
//! Bounds are deliberately small (a few hundred bytes / a few KiB of
//! payload) so the default 256-case runs stay fast under nextest; the
//! length-boundary cases (>= MTU, > `MAX_FRAME_SIZE`) use a uniform byte
//! fill instead of random payloads to stay cheap at 64 KiB.

use std::io::Cursor;
use std::sync::Mutex;

use proptest::prelude::*;

use crate::frame::{frame_sum, ndp_target_address, parse_ip_bytes, valid_arp, valid_frame_type};
use crate::host::{frame_addresses, normalize_host_frames, parse_host_ip};
use crate::relay::strip_management_routes;
use crate::tests::Pipe;
use crate::{
    MAX_FRAME_SIZE, normalize_adapter_key, read_stream_frame, tap_ifname_for, write_stream_frame,
};

fn pipe_with(bytes: Vec<u8>) -> Pipe {
    Pipe(Mutex::new(Cursor::new(bytes)))
}

fn framed_bytes(payload: &[u8]) -> Vec<u8> {
    let pipe = pipe_with(Vec::new());
    write_stream_frame(&pipe, payload).unwrap_or_else(|e| panic!("write: {e}"));
    let guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_ref().clone()
}

fn rewind(pipe: &Pipe) {
    let mut guard = pipe.0.lock().unwrap_or_else(|e| e.into_inner());
    guard.set_position(0);
}

/// Independent reimplementation of the internet checksum: 16-bit
/// big-endian words (odd tail byte shifted into the high half), folded
/// carries, complemented. Written differently from `frame_sum` (index
/// walk instead of chunks) so a shared chunking bug cannot cancel out.
fn naive_frame_sum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u32::from(u16::from_be_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    if i < data.len() {
        sum += u32::from(data[i]) << 8;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !u16::try_from(sum).unwrap_or(u16::MAX)
}

/// The checksum invariants every normalized packet must satisfy, checked
/// from the packet bytes alone: IPv4 header checksum and total length,
/// IPv6 payload length, and (for non-fragmented TCP/UDP/ICMPv4/ICMPv6
/// packets) the transport checksum over the pseudo-header. Fragment
/// packets carry only the first fragment's whole-payload transport
/// checksum, so they are exempt from the transport check — exactly like
/// the host tests' `assert_transport_checksum`.
fn checksums_validate(packet: &[u8]) -> bool {
    if packet.len() < 14 {
        return false;
    }
    let ip = &packet[14..];
    let Some(p) = parse_host_ip(ip) else {
        return false;
    };
    if p.version == 4 {
        if frame_sum(&ip[..p.header]) != 0 {
            return false;
        }
        if usize::from(u16::from_be_bytes([ip[2], ip[3]])) != p.end {
            return false;
        }
    } else if usize::from(u16::from_be_bytes([ip[4], ip[5]])) != p.end - 40 {
        return false;
    }
    if p.fragmented {
        return true;
    }
    if !matches!(p.protocol, 6 | 17 | 1 | 58) {
        return true;
    }
    let data = &ip[p.header..p.end];
    let mut pseudo: Vec<u8> = Vec::new();
    if p.version == 4 && p.protocol != 1 {
        pseudo.extend_from_slice(&ip[12..20]);
        pseudo.push(0);
        pseudo.push(p.protocol);
        pseudo.extend_from_slice(&u16::try_from(data.len()).unwrap_or(u16::MAX).to_be_bytes());
    } else if p.version == 6 {
        pseudo.extend_from_slice(&ip[8..40]);
        pseudo.extend_from_slice(&[0, 0]);
        pseudo.extend_from_slice(&u16::try_from(data.len()).unwrap_or(u16::MAX).to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, p.protocol]);
    }
    pseudo.extend_from_slice(data);
    frame_sum(&pseudo) == 0
}

proptest! {
    // -- QEMU stream framing -------------------------------------------------
    //
    // `read_stream_frame` rejects lengths outside
    // `MIN_FRAME_SIZE..=MAX_FRAME_SIZE` by design, so round-trip identity
    // is stated for valid lengths; short payloads (including empty) must
    // come back as Err, and an empty *stream* is the clean-EOF None.

    #[test]
    fn stream_frame_round_trips_valid_payloads(
        payload in prop::collection::vec(any::<u8>(), 14..=2048),
    ) {
        let pipe = pipe_with(framed_bytes(&payload));
        let back = read_stream_frame(&pipe).unwrap_or_else(|e| panic!("read: {e}"));
        prop_assert_eq!(back.as_deref(), Some(payload.as_slice()));
        prop_assert_eq!(
            read_stream_frame(&pipe).unwrap_or_else(|e| panic!("eof read: {e}")),
            None,
            "clean EOF after the frame"
        );
    }

    #[test]
    fn stream_frames_below_minimum_length_are_rejected_on_read(
        payload in prop::collection::vec(any::<u8>(), 0..=13),
    ) {
        let pipe = pipe_with(framed_bytes(&payload));
        prop_assert!(read_stream_frame(&pipe).is_err());
    }

    #[test]
    fn stream_multiple_frames_round_trip_in_order(
        frames in prop::collection::vec(
            prop::collection::vec(any::<u8>(), 14..=128),
            1..=4,
        ),
    ) {
        let pipe = pipe_with(Vec::new());
        for frame in &frames {
            write_stream_frame(&pipe, frame).unwrap_or_else(|e| panic!("write: {e}"));
        }
        rewind(&pipe);
        for frame in &frames {
            let back = read_stream_frame(&pipe).unwrap_or_else(|e| panic!("read: {e}"));
            prop_assert_eq!(back.as_deref(), Some(frame.as_slice()));
        }
        prop_assert_eq!(
            read_stream_frame(&pipe).unwrap_or_else(|e| panic!("eof read: {e}")),
            None
        );
    }

    #[test]
    fn stream_frame_large_payloads_respect_the_length_cap(
        len in 1501..=70_000usize,
        byte in any::<u8>(),
    ) {
        let payload = vec![byte; len];
        let pipe = pipe_with(framed_bytes(&payload));
        if len <= MAX_FRAME_SIZE {
            let back = read_stream_frame(&pipe).unwrap_or_else(|e| panic!("read: {e}"));
            prop_assert_eq!(back.as_deref(), Some(payload.as_slice()));
        } else {
            prop_assert!(read_stream_frame(&pipe).is_err());
        }
    }

    #[test]
    fn stream_frame_every_truncation_prefix_is_none_or_err_never_panic(
        payload in prop::collection::vec(any::<u8>(), 14..=80),
    ) {
        let framed = framed_bytes(&payload);
        prop_assert_eq!(
            read_stream_frame(&pipe_with(framed[..0].to_vec()))
                .unwrap_or_else(|e| panic!("empty read: {e}")),
            None,
            "empty prefix is clean EOF"
        );
        for cut in 1..framed.len() {
            prop_assert!(
                read_stream_frame(&pipe_with(framed[..cut].to_vec())).is_err(),
                "prefix of {cut} bytes must not yield a frame"
            );
        }
    }

    // -- frame_sum -----------------------------------------------------------

    #[test]
    fn frame_sum_matches_naive_reference(data in prop::collection::vec(any::<u8>(), 0..=512)) {
        prop_assert_eq!(frame_sum(&data), naive_frame_sum(&data));
    }

    #[test]
    fn frame_sum_validates_when_appended_to_even_data(
        mut data in prop::collection::vec(any::<u8>(), 0..=256),
    ) {
        if data.len() % 2 == 1 {
            data.push(0);
        }
        let sum = frame_sum(&data);
        data.extend_from_slice(&sum.to_be_bytes());
        prop_assert_eq!(frame_sum(&data), 0);
    }

    /// `Sum16`'s documented contract: summing slices one at a time equals
    /// summing their concatenation, including an odd tail carried across
    /// slice boundaries and empty slices in between.
    #[test]
    fn sum16_streaming_slices_matches_the_concatenated_buffer(
        data in prop::collection::vec(any::<u8>(), 0..=512),
        cut1 in 0..=512usize,
        cut2 in 0..=512usize,
    ) {
        let a = cut1.min(data.len());
        let b = cut2.min(data.len());
        let (first, second) = if a <= b { (a, b) } else { (b, a) };
        let mut sum = crate::frame::Sum16::new();
        sum.update(&data[..first]);
        sum.update(&data[first..second]);
        sum.update(&[]);
        sum.update(&data[second..]);
        prop_assert_eq!(sum.finish(), frame_sum(&data));
    }

    // -- validators / parsers: never panic -----------------------------------

    #[test]
    fn validators_never_panic_on_arbitrary_bytes(
        data in prop::collection::vec(any::<u8>(), 0..=300),
    ) {
        let _ = valid_frame_type(&data);
        let _ = valid_arp(&data);
        let _ = ndp_target_address(&data);
        let _ = parse_ip_bytes(&data);
        let _ = frame_addresses(&data);
        let _ = parse_host_ip(&data);
        // The translator's inbound/outbound gates run the same checks.
        let tr = crate::frame::Translator::new([0x52, 0x54, 0, 0, 0, 1], [2, 0, 0, 0, 0, 0xf0]);
        let _ = tr.outbound(&data);
        let _ = tr.inbound(&data);
    }

    // -- normalize_host_frames invariants ------------------------------------

    #[test]
    fn normalize_arbitrary_bytes_never_panics_and_bounds_ip_outputs(
        bytes in prop::collection::vec(any::<u8>(), 0..=600),
        mtu in prop::sample::select(vec![0u32, 1, 67, 68, 120, 576, 1500, 9000, u32::MAX]),
    ) {
        let outputs = normalize_host_frames(&bytes, mtu);
        let effective = if mtu < 68 {
            1500usize
        } else {
            usize::try_from(mtu).unwrap_or(usize::MAX)
        };
        for out in &outputs {
            prop_assert!(out.len() >= 14, "output shorter than Ethernet header");
            let is_arp = u16::from_be_bytes([out[12], out[13]]) == crate::frame::ETHERTYPE_ARP;
            // ARP passes through verbatim and is not MTU-shaped; every
            // IP output must fit the effective MTU.
            if !is_arp {
                prop_assert!(out.len() - 14 <= effective, "IP output exceeds MTU");
            }
        }
    }

    #[test]
    fn normalize_structured_frames_satisfy_shape_checksum_df_and_idempotence(
        version in prop::sample::select(vec![4u8, 6]),
        protocol in prop::sample::select(vec![6u8, 17, 1, 58]),
        payload_len in 0..=3000usize,
        mtu in 120..=1600u32,
        df in any::<bool>(),
        zero_len in any::<bool>(),
    ) {
        let mut frame = crate::host::tests::test_host_ip_frame(version, protocol, payload_len);
        if version == 4 && df {
            frame[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
        }
        if zero_len && protocol == 6 {
            // LSO-style deferred total/payload length.
            if version == 4 {
                frame[16] = 0;
                frame[17] = 0;
            } else {
                frame[18] = 0;
                frame[19] = 0;
            }
        }
        let outputs = normalize_host_frames(&frame, mtu);
        let effective = usize::try_from(mtu).unwrap_or(usize::MAX);
        for packet in &outputs {
            prop_assert!(valid_frame_type(packet), "output must stay a valid frame");
            prop_assert!(packet.len() - 14 <= effective, "output exceeds MTU");
            prop_assert!(checksums_validate(packet), "output checksums must validate");
            let again = normalize_host_frames(packet, mtu);
            prop_assert_eq!(again, vec![packet.clone()], "normalization must be idempotent");
        }
        if version == 4 && df && protocol != 6 {
            prop_assert!(outputs.len() <= 1, "DF must never be fragmented");
        }
    }

    // -- strip_management_routes ---------------------------------------------

    #[test]
    fn strip_management_routes_preserves_length_and_is_idempotent(
        bytes in prop::collection::vec(any::<u8>(), 0..=600),
    ) {
        let mut once = bytes.clone();
        strip_management_routes(&mut once);
        prop_assert_eq!(once.len(), bytes.len());
        let mut twice = once.clone();
        strip_management_routes(&mut twice);
        prop_assert_eq!(twice, once);
    }

    #[test]
    fn strip_management_routes_zeroes_only_stripped_options_and_the_udp_checksum(
        options in prop::collection::vec((1..=254u8, prop::collection::vec(any::<u8>(), 0..=8)), 0..=5),
    ) {
        const STRIP: [u8; 7] = [3, 6, 15, 119, 121, 249, 252];
        let mut raw_options: Vec<u8> = Vec::new();
        // (start, end) ranges inside the option area, relative to it.
        let mut zero_ranges: Vec<(usize, usize)> = Vec::new();
        for (code, value) in &options {
            let start = raw_options.len();
            raw_options.push(*code);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "generated option values are at most 8 bytes by strategy"
            )]
            let len_byte = value.len() as u8;
            raw_options.push(len_byte);
            raw_options.extend_from_slice(value);
            if STRIP.contains(code) {
                zero_ranges.push((start, raw_options.len()));
            }
        }
        raw_options.push(255);

        let input = crate::relay::tests::build_dhcp_frame(&raw_options);
        let mut output = input.clone();
        strip_management_routes(&mut output);

        prop_assert_eq!(output.len(), input.len());
        let options_start = 14 + 20 + 8 + 240;
        let udp_checksum_at = 14 + 20 + 6;
        let any_stripped = !zero_ranges.is_empty();
        for idx in 0..input.len() {
            let in_zero_range = idx >= options_start
                && zero_ranges.iter().any(|&(s, e)| idx - options_start >= s && idx - options_start < e);
            if in_zero_range {
                prop_assert_eq!(output[idx], 0, "stripped option byte {} must be zeroed", idx);
            } else if idx == udp_checksum_at || idx == udp_checksum_at + 1 {
                if any_stripped {
                    prop_assert_eq!(output[idx], 0, "UDP checksum must be zeroed after a strip");
                } else {
                    prop_assert_eq!(output[idx], input[idx]);
                }
            } else {
                prop_assert_eq!(output[idx], input[idx], "non-stripped byte {} must be identical", idx);
            }
        }
    }

    // -- tap_ifname_for / normalize_adapter_key ------------------------------

    #[test]
    fn tap_ifname_fits_ifnamesz_is_safe_and_deterministic(name in ".*") {
        let tap = tap_ifname_for(&name);
        prop_assert!(tap.len() <= 15, "tap name must fit IFNAMSIZ: {tap:?}");
        prop_assert!(tap.starts_with("reims-"), "tap name prefix: {tap:?}");
        prop_assert!(
            tap.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "tap name charset: {tap:?}"
        );
        prop_assert_eq!(tap_ifname_for(&name), tap);
    }

    #[test]
    fn normalize_adapter_key_is_idempotent(key in ".*", wrap in 0..4u8) {
        // Brace/space wrappings are forced half the time: plain ".*" almost
        // never generates "{ ... }" spellings, which is exactly where a
        // one-pass trim-then-strip normalization is not idempotent.
        let candidate = match wrap {
            0 => format!("{{{key}}}"),
            1 => format!("{{ {key} }}"),
            2 => format!("  {{{key}}}  "),
            _ => key,
        };
        let once = normalize_adapter_key(&candidate);
        prop_assert_eq!(normalize_adapter_key(&once), once);
    }

    // -- Translator invariants ----------------------------------------------

    #[test]
    fn translator_wired_passthrough_is_verbatim_and_never_echoes(
        guest in any::<[u8; 6]>(),
        host in any::<[u8; 6]>(),
        frame in prop::collection::vec(any::<u8>(), 0..=600),
    ) {
        let translator = crate::frame::Translator::new(guest, host);
        prop_assert_eq!(translator.guest_mac(), guest);
        prop_assert_eq!(translator.host_mac(), host);
        let outbound = translator.outbound(&frame);
        let inbound = translator.inbound(&frame);
        // Wired translation is byte-identical whenever it accepts.
        if let Some(out) = &outbound {
            prop_assert_eq!(out, &frame);
            prop_assert!(frame.len() >= 14);
            prop_assert_eq!(&frame[6..12], &guest[..]);
            prop_assert!(valid_frame_type(&frame));
        }
        if let Some(inc) = &inbound {
            prop_assert_eq!(inc, &frame);
            prop_assert!(frame.len() >= 14);
            prop_assert_ne!(&frame[6..12], &guest[..]);
            prop_assert!(valid_frame_type(&frame));
        }
        // The guest's own frame is never reflected back to it.
        prop_assert!(outbound.is_none() || inbound.is_none());
        // A valid non-guest multicast frame is always accepted inbound.
        if frame.len() >= 14
            && frame[0] & 1 == 1
            && frame[6..12] != guest
            && valid_frame_type(&frame)
        {
            prop_assert!(inbound.is_some());
        }
    }

    #[test]
    fn translator_learning_owns_only_host_addresses_and_unmaps_v4(
        addr in any_ip(),
        repeats in 1..=3usize,
    ) {
        let translator =
            crate::frame::Translator::new([0x52, 0x54, 0, 0, 0, 1], [2, 0, 0, 0, 0, 0xf0]);
        for _ in 0..repeats {
            translator.learn_addr_value(addr);
        }
        let learnable = !addr.is_unspecified() && !addr.is_multicast();
        prop_assert_eq!(translator.owns_addr(addr), learnable);
        // An IPv4-mapped IPv6 spelling is the same address.
        if let std::net::IpAddr::V4(v4) = addr {
            prop_assert_eq!(
                translator.owns_addr(std::net::IpAddr::V6(v4.to_ipv6_mapped())),
                learnable
            );
        }
        // The raw-byte entry point agrees with the parsed one.
        match addr {
            std::net::IpAddr::V4(v4) => prop_assert_eq!(translator.owns(&v4.octets()), learnable),
            std::net::IpAddr::V6(v6) => prop_assert_eq!(translator.owns(&v6.octets()), learnable),
        }
    }
}

/// Any unicast/multicast/unspecified IPv4 or IPv6 address.
fn any_ip() -> impl Strategy<Value = std::net::IpAddr> {
    prop_oneof![
        any::<[u8; 4]>().prop_map(std::net::IpAddr::from),
        any::<[u8; 16]>().prop_map(std::net::IpAddr::from),
    ]
}
