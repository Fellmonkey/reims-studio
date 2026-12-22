//! Unit tests for the crate root: stream framing, legacy-transport
//! rejection and the in-memory hub wiring (FakeCapture), moved out of
//! lib.rs so the production file stays reviewable. Private-item
//! access is preserved because this module is a child of the root.

use super::*;
use crate::unix_sock::{StreamRead, StreamWrite};
use std::io::{Cursor, Read, Write};
use std::net::IpAddr;

pub(crate) struct Pipe(pub(crate) Mutex<Cursor<Vec<u8>>>);

impl StreamRead for Pipe {
    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.read(buf)
    }
}

impl StreamWrite for Pipe {
    fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.write(buf)
    }
}

#[test]
fn legacy_transport_rejected_before_touching_files() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let path = dir.path().join("existing.sock");
    std::fs::write(&path, b"preserve").unwrap_or_else(|e| panic!("{e}"));
    for (socket_path, legacy_port) in [
        (PathBuf::new(), 0),
        (path.clone(), 12_345),
        (PathBuf::from(" "), 0),
    ] {
        let cfg = BridgeConfig {
            socket_path: socket_path.clone(),
            legacy_port,
            ..BridgeConfig::new(
                path.clone(),
                [0x52, 0x54, 0, 0, 0, 1],
                "{12345678-9abc-def0-1122-334455667788}".to_string(),
                7,
            )
        };
        let err = Bridge::open(cfg)
            .err()
            .unwrap_or_else(|| panic!("must reject"));
        assert!(
            matches!(err, Error::LegacyTransport),
            "got {err:?} for port {legacy_port}"
        );
        let content = std::fs::read(&path).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(content, b"preserve", "rejection must not remove the file");
    }
}

#[test]
fn wireless_and_multicast_mac_rejected_before_hardware() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let base = BridgeConfig::new(
        dir.path().join("b.sock"),
        [0x52, 0x54, 0, 0, 0, 1],
        "{12345678-9abc-def0-1122-334455667788}".to_string(),
        7,
    );
    let mut wireless = base.clone();
    wireless.wireless = Some(true);
    let err = Bridge::open(wireless)
        .err()
        .unwrap_or_else(|| panic!("must reject"));
    assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");

    let mut multicast = base;
    multicast.guest_mac = [0x01, 0x00, 0x5e, 0, 0, 1];
    let err = Bridge::open(multicast)
        .err()
        .unwrap_or_else(|| panic!("must reject"));
    assert!(matches!(err, Error::InvalidMac(_)), "got {err:?}");
}

#[test]
fn parse_mac_variants() {
    assert_eq!(
        parse_mac("52:54:00:11:22:33").unwrap_or_else(|e| panic!("{e}")),
        [0x52, 0x54, 0, 0x11, 0x22, 0x33]
    );
    assert_eq!(
        parse_mac("52-54-00-11-22-33").unwrap_or_else(|e| panic!("{e}")),
        [0x52, 0x54, 0, 0x11, 0x22, 0x33]
    );
    assert!(parse_mac("52:54:00:11:22").is_err());
    assert!(parse_mac("zz:54:00:11:22:33").is_err());
}

pub(crate) struct FakeCapture {
    written: Mutex<Vec<Vec<u8>>>,
    host_written: Mutex<Vec<Vec<u8>>>,
}

impl CaptureDevice for FakeCapture {
    fn wait_readable(&self) -> Result<(), Error> {
        Ok(())
    }
    fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
        Ok(None)
    }
    fn write_packet(&self, frame: &[u8]) -> Result<(), Error> {
        self.written
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(frame.to_vec());
        Ok(())
    }
    fn write_host_packet(&self, frame: &[u8]) -> Result<(), Error> {
        self.host_written
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(frame.to_vec());
        Ok(())
    }
    fn reopen(&self) -> Result<(), Error> {
        Ok(())
    }
    fn signal_close(&self) {}
    fn close(&self) {}
}

/// A capture whose wire writes always fail, for counter honesty tests.
pub(crate) struct FailingCapture;

impl CaptureDevice for FailingCapture {
    fn wait_readable(&self) -> Result<(), Error> {
        Ok(())
    }
    fn read_packet(&self) -> Result<Option<Vec<u8>>, Error> {
        Ok(None)
    }
    fn write_packet(&self, _frame: &[u8]) -> Result<(), Error> {
        Err(Error::PcapSend)
    }
    fn write_host_packet(&self, _frame: &[u8]) -> Result<(), Error> {
        Err(Error::PcapSend)
    }
    fn reopen(&self) -> Result<(), Error> {
        Ok(())
    }
    fn signal_close(&self) {}
    fn close(&self) {}
}

/// A failed capture write is a dropped frame, never a sent one: both
/// counters must tell the same story as the wire.
#[test]
fn failed_wire_write_counts_as_dropped_not_sent() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let host = HostLink::new(host_mac, 1500, Arc::new(|| Ok(Vec::<IpAddr>::new())));
    let hub = HubInner::new_for_test(host_mac, 1500, Arc::new(FailingCapture), host);
    let guest = [0x52, 0x54, 0, 0, 0, 1];
    let (bridge, _rx) = BridgeCore::new_for_test(1, guest, hub, 4);
    let frame = guest_ipv4_frame([0xff; 6], guest);
    bridge.handle_guest_frame(&frame);
    assert_eq!(
        bridge.sent.load(Ordering::SeqCst),
        0,
        "nothing reached the wire"
    );
    assert_eq!(
        bridge.dropped.load(Ordering::SeqCst),
        1,
        "a failed wire write is a drop"
    );
}

pub(crate) fn test_hub(host_mac: [u8; 6]) -> (Arc<HubInner>, Arc<FakeCapture>) {
    let fake = Arc::new(FakeCapture {
        written: Mutex::new(Vec::new()),
        host_written: Mutex::new(Vec::new()),
    });
    let host = HostLink::new(
        host_mac,
        1500,
        Arc::new(|| {
            Ok(vec![
                "192.0.2.10"
                    .parse::<IpAddr>()
                    .unwrap_or_else(|e| panic!("{e}")),
            ])
        }),
    );
    let capture: Arc<dyn CaptureDevice> = fake.clone();
    (HubInner::new_for_test(host_mac, 1500, capture, host), fake)
}

fn guest_ipv4_frame(dst: [u8; 6], src: [u8; 6]) -> Vec<u8> {
    let mut frame = vec![0u8; 34];
    frame[0..6].copy_from_slice(&dst);
    frame[6..12].copy_from_slice(&src);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    frame[14] = 0x45;
    frame
}

#[test]
fn hub_learns_mac_to_bridge_and_forwards_locally() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let guest_a = [0x52, 0x54, 0, 0, 0, 1];
    let guest_b = [0x52, 0x54, 0, 0, 0, 2];
    let (hub, _fake) = test_hub(host_mac);
    let (a, rx_a) = BridgeCore::new_for_test(1, guest_a, Arc::clone(&hub), 16);
    let (b, rx_b) = BridgeCore::new_for_test(2, guest_b, Arc::clone(&hub), 16);
    hub.attach(&a);
    hub.attach(&b);

    // B transmits toward A: hub learns B's MAC -> B's socket.
    let b_to_a = guest_ipv4_frame(guest_a, guest_b);
    b.handle_guest_frame(&b_to_a);
    {
        let table = hub.mac_table.read().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            table.get(&guest_b).map(|entry| entry.bridge_id),
            Some(2),
            "MAC->bridge learning"
        );
    }
    // A received the peer frame through its queue (payload after the
    // 4-byte stream length prefix).
    let got_a = rx_a
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(&got_a[4..], b_to_a.as_slice());

    // A replies to B using the learned route.
    let a_to_b = guest_ipv4_frame(guest_b, guest_a);
    a.handle_guest_frame(&a_to_b);
    let got_b = rx_b
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(&got_b[4..], a_to_b.as_slice());
}

#[test]
fn forward_local_nonblocking_when_peer_stalled() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let guest_a = [0x52, 0x54, 0, 0, 0, 1];
    let guest_b = [0x52, 0x54, 0, 0, 0, 2];
    let (hub, _fake) = test_hub(host_mac);
    let (a, _rx_a) = BridgeCore::new_for_test(1, guest_a, Arc::clone(&hub), 16);
    let (b, _rx_b) = BridgeCore::new_for_test(2, guest_b, Arc::clone(&hub), 1);
    hub.attach(&a);
    hub.attach(&b);
    // Stall B: one frame already fills its 1-slot queue.
    b.enqueue(stream_packet(&[0u8; 1]));

    let frame = guest_ipv4_frame(guest_b, guest_a);
    let start = std::time::Instant::now();
    for _ in 0..100 {
        a.handle_guest_frame(&frame);
    }
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "stalled peer must not block sender: {:?}",
        start.elapsed()
    );
    assert_eq!(b.dropped.load(Ordering::SeqCst), 100);

    // TX reflection of any local guest is dropped by dispatch.
    let mut reflected = vec![0xffu8; 64];
    reflected[6..12].copy_from_slice(&guest_a);
    reflected[12] = 0x08;
    reflected[13] = 0x06;
    reflected[18] = 6;
    reflected[19] = 4;
    hub.dispatch_inbound(&reflected);
    assert_eq!(a.received.load(Ordering::SeqCst), 0);
}

#[test]
fn multicast_inbound_shares_one_buffer_across_guests() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let guest_a = [0x52, 0x54, 0, 0, 0, 1];
    let guest_b = [0x52, 0x54, 0, 0, 0, 2];
    let (hub, _fake) = test_hub(host_mac);
    let (a, rx_a) = BridgeCore::new_for_test(1, guest_a, Arc::clone(&hub), 4);
    let (b, rx_b) = BridgeCore::new_for_test(2, guest_b, Arc::clone(&hub), 4);
    hub.attach(&a);
    hub.attach(&b);

    let frame = guest_ipv4_frame([0xffu8; 6], [0x02, 0, 0, 0, 0, 0xf1]);
    hub.dispatch_inbound(&frame);
    let to_a = rx_a.try_recv().unwrap_or_else(|e| panic!("{e}"));
    let to_b = rx_b.try_recv().unwrap_or_else(|e| panic!("{e}"));
    assert!(
        Arc::ptr_eq(&to_a, &to_b),
        "multicast to N guests must share one buffer, not copy per guest"
    );
    assert_eq!(&to_a[4..], frame.as_slice(), "length prefix + payload");
}

#[test]
fn mac_routes_age_out_and_relearn() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let (hub, _fake) = test_hub(host_mac);
    let mac = [0x52, 0x54, 0, 0, 0, 9];
    hub.learn_mac(mac, 7);
    assert_eq!(hub.lookup_mac(&mac), Some(7), "fresh route is live");
    if let Ok(mut table) = hub.mac_table.write()
        && let Some(entry) = table.get_mut(&mac)
    {
        entry.learned_at = Instant::now()
            .checked_sub(MAC_ENTRY_TTL + Duration::from_secs(1))
            .unwrap_or_else(|| panic!("instant underflow"));
    }
    assert_eq!(hub.lookup_mac(&mac), None, "expired route is a miss");
    hub.learn_mac(mac, 8);
    assert_eq!(hub.lookup_mac(&mac), Some(8), "relearn refreshes");
}

/// Past `MAC_TABLE_PRUNE_AT` entries, a learn sweeps expired routes so the
/// table cannot grow without bound; live routes survive the sweep.
#[test]
fn mac_table_prunes_expired_entries_past_capacity() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let (hub, _fake) = test_hub(host_mac);
    let fresh = [0x52, 0x54, 0, 0, 0, 0xf1];
    let expired = Instant::now()
        .checked_sub(MAC_ENTRY_TTL + Duration::from_secs(1))
        .unwrap_or_else(|| panic!("instant underflow"));
    {
        let mut table = hub.mac_table.write().unwrap_or_else(|e| e.into_inner());
        for i in 0..MAC_TABLE_PRUNE_AT {
            let mut mac = [0x52, 0x54, 0, 0xff, 0, 0];
            let key = u16::try_from(i).unwrap_or(u16::MAX);
            mac[4..6].copy_from_slice(&key.to_be_bytes());
            table.insert(
                mac,
                MacEntry {
                    bridge_id: 99,
                    learned_at: expired,
                },
            );
        }
        table.insert(
            fresh,
            MacEntry {
                bridge_id: 1,
                learned_at: Instant::now(),
            },
        );
        assert!(table.len() > MAC_TABLE_PRUNE_AT);
    }
    let newest = [0x52, 0x54, 0, 0, 0, 0x42];
    hub.learn_mac(newest, 2);
    let table = hub.mac_table.read().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        table.len(),
        2,
        "expired routes must be swept, live ones kept"
    );
    assert!(table.contains_key(&fresh));
    assert!(table.contains_key(&newest));
}

/// A unicast whose MAC route expired still reaches the owning guest:
/// `forward_local` falls back to scanning the attached guest MACs.
#[test]
fn forward_local_falls_back_to_guest_mac_scan_when_route_is_stale() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let guest_a = [0x52, 0x54, 0, 0, 0, 1];
    let guest_b = [0x52, 0x54, 0, 0, 0, 2];
    let (hub, _fake) = test_hub(host_mac);
    let (a, _rx_a) = BridgeCore::new_for_test(1, guest_a, Arc::clone(&hub), 4);
    let (b, rx_b) = BridgeCore::new_for_test(2, guest_b, Arc::clone(&hub), 4);
    hub.attach(&a);
    hub.attach(&b);
    hub.learn_mac(guest_b, 2);
    if let Ok(mut table) = hub.mac_table.write()
        && let Some(entry) = table.get_mut(&guest_b)
    {
        entry.learned_at = Instant::now()
            .checked_sub(MAC_ENTRY_TTL + Duration::from_secs(1))
            .unwrap_or_else(|| panic!("instant underflow"));
    }
    assert_eq!(hub.lookup_mac(&guest_b), None, "precondition: stale route");

    let frame = guest_ipv4_frame(guest_b, guest_a);
    a.handle_guest_frame(&frame);
    let got = rx_b
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|e| panic!("stale route must fall back to the MAC scan: {e}"));
    assert_eq!(&got[4..], frame.as_slice());
}

/// One multicast frame fans out to every other guest as clones of a single
/// `Arc` allocation, never one copy per guest, and never back to the sender.
#[test]
fn forward_local_multicast_shares_one_buffer_with_every_other_guest() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let (hub, _fake) = test_hub(host_mac);
    let guests = [
        [0x52, 0x54, 0, 0, 0, 1],
        [0x52, 0x54, 0, 0, 0, 2],
        [0x52, 0x54, 0, 0, 0, 3],
        [0x52, 0x54, 0, 0, 0, 4],
    ];
    let mut receivers = Vec::new();
    let mut bridges = Vec::new();
    for (index, mac) in guests.iter().enumerate() {
        let id = u64::try_from(index).unwrap_or(0) + 1;
        let (bridge, rx) = BridgeCore::new_for_test(id, *mac, Arc::clone(&hub), 4);
        hub.attach(&bridge);
        bridges.push(bridge);
        receivers.push(rx);
    }
    let sender_mac = [0x52, 0x54, 0, 0, 0, 9];
    let (sender, sender_rx) = BridgeCore::new_for_test(9, sender_mac, Arc::clone(&hub), 4);
    hub.attach(&sender);

    let frame = guest_ipv4_frame([0xff; 6], sender_mac);
    assert!(
        !hub.forward_local(&sender, &frame),
        "multicast is not consumed locally"
    );
    let mut first: Option<Arc<[u8]>> = None;
    for rx in &receivers {
        let packet = rx
            .try_recv()
            .unwrap_or_else(|e| panic!("every guest must receive: {e}"));
        assert_eq!(&packet[4..], frame.as_slice(), "length prefix + payload");
        match &first {
            Some(shared) => assert!(
                Arc::ptr_eq(shared, &packet),
                "multicast must fan out as Arc clones, not copies"
            ),
            None => first = Some(packet),
        }
    }
    assert!(
        sender_rx.try_recv().is_err(),
        "the sender must not receive its own multicast"
    );
}

#[test]
fn dispatch_host_frame_reaches_guest() {
    let host_mac = [0x02, 0, 0, 0, 0, 0xf0];
    let guest = [0x52, 0x54, 0, 0x11, 0x22, 0x33];
    let (hub, _fake) = test_hub(host_mac);
    let (a, rx_a) = BridgeCore::new_for_test(1, guest, Arc::clone(&hub), 16);
    hub.attach(&a);

    // Host ARP broadcast (source IP owned by the host link).
    let mut frame = vec![0u8; 42];
    frame[0..6].copy_from_slice(&[0xffu8; 6]);
    frame[6..12].copy_from_slice(&host_mac);
    frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    frame[14..16].copy_from_slice(&1u16.to_be_bytes());
    frame[16..18].copy_from_slice(&0x0800u16.to_be_bytes());
    frame[18] = 6;
    frame[19] = 4;
    frame[20..22].copy_from_slice(&1u16.to_be_bytes());
    frame[22..28].copy_from_slice(&host_mac);
    frame[28..32].copy_from_slice(&[192, 0, 2, 10]);
    frame[38..42].copy_from_slice(&[192, 0, 2, 20]);
    hub.dispatch_inbound(&frame);
    let got = rx_a
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(&got[4..], frame.as_slice());

    // Same source MAC but a foreign source IP must be dropped.
    frame[28..32].copy_from_slice(&[192, 0, 2, 99]);
    hub.dispatch_inbound(&frame);
    assert!(
        rx_a.try_recv().is_err(),
        "foreign frame must not reach guest"
    );
}

/// The GUID normalization older stored `vm.toml` values rely on:
/// braces and case never change identity.
#[test]
fn adapter_key_normalization_keeps_old_guid_spellings_matching() {
    assert_eq!(
        normalize_adapter_key("{12345678-9ABC-def0-1122-334455667788}"),
        "12345678-9abc-def0-1122-334455667788"
    );
    assert_eq!(
        normalize_adapter_key("  12345678-9abc-def0-1122-334455667788  "),
        "12345678-9abc-def0-1122-334455667788"
    );
    assert_eq!(normalize_adapter_key(""), "");
}

/// Regression (proptest `normalize_adapter_key_is_idempotent`, shrunk by
/// hand): whitespace *inside* surrounding braces survived normalization
/// (`"{ abc }"` -> `" abc "`), so a second pass changed the value again.
/// Normalization must close over trim+brace-strip: `"{ abc }"` -> `"abc"`.
#[test]
fn normalize_adapter_key_is_idempotent_with_whitespace_inside_braces() {
    assert_eq!(normalize_adapter_key("{ abc }"), "abc");
    assert_eq!(normalize_adapter_key("{  abc}  "), "abc");
    assert_eq!(normalize_adapter_key("  {abc }"), "abc");
    assert_eq!(normalize_adapter_key("{{ abc }}"), "abc");
    let once = normalize_adapter_key("{ ABC }");
    assert_eq!(normalize_adapter_key(&once), once);
}

/// On Windows the stored `"{GUID}"` spelling must keep matching the
/// enumerated adapter (trim braces + lowercase on both sides).
#[cfg(windows)]
#[test]
fn windows_stored_guid_key_matches_the_adapter() {
    let adapter = Adapter {
        key: normalize_adapter_key("{12345678-9ABC-def0-1122-334455667788}"),
        index: 7,
        guid: String::from("{12345678-9abc-def0-1122-334455667788}"),
        name: String::from("Ethernet"),
        description: String::new(),
        status: String::from("Up"),
        speed: String::from("1 Gbps"),
        wireless: false,
        loopback: false,
        is_bridge: false,
        bridge_of: None,
        members: Vec::new(),
    };
    assert!(adapter_matches_key(
        &adapter,
        "{12345678-9ABC-def0-1122-334455667788}"
    ));
    assert!(adapter_matches_key(
        &adapter,
        "12345678-9abc-def0-1122-334455667788"
    ));
    assert!(!adapter_matches_key(
        &adapter,
        "{12345678-9abc-def0-1122-334455667789}"
    ));
}

/// On Linux the key is the interface name, matched exactly.
#[cfg(target_os = "linux")]
#[test]
fn linux_stored_name_key_matches_the_adapter() {
    let adapter = Adapter {
        key: String::from("eth0"),
        index: 2,
        guid: String::new(),
        name: String::from("eth0"),
        description: String::new(),
        status: String::from("Up"),
        speed: String::from("1 Gbps"),
        wireless: false,
        loopback: false,
        is_bridge: false,
        bridge_of: None,
        members: Vec::new(),
    };
    assert!(adapter_matches_key(&adapter, "eth0"));
    assert!(adapter_matches_key(&adapter, " eth0 "));
    assert!(!adapter_matches_key(&adapter, "eth1"));
}

#[test]
fn tap_ifname_is_deterministic_sanitized_and_fits_ifnamesz() {
    for name in [
        "macos-tahoe",
        "My VM (2024) fast!",
        "a",
        "",
        "---",
        "Ünïcödé-名前-very-long-vm-name-over-fifteen-bytes",
        "reims-br0-clash",
    ] {
        let tap = tap_ifname_for(name);
        assert!(tap.len() <= 15, "{name:?} -> {tap:?} over IFNAMSIZ");
        assert!(tap.starts_with("reims-"), "{tap:?}");
        assert!(
            tap.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "{tap:?} must be a safe interface name"
        );
        assert_eq!(tap_ifname_for(name), tap, "deterministic for {name:?}");
    }
    // Distinct long names sharing a truncated prefix still differ
    // by hash (the common case: family VMs).
    assert_ne!(
        tap_ifname_for("macos-tahoe"),
        tap_ifname_for("macos-sequoia")
    );
    assert_ne!(tap_ifname_for("alpha-vm"), tap_ifname_for("omega-vm"));
    // Known vector: fnv1a("macos-tahoe") & 0xffff == 0x4c16.
    assert_eq!(tap_ifname_for("macos-tahoe"), "reims-maco-4c16");
}

/// Off Windows and Linux (macOS today) the capture/adapter surface
/// is honest stubs: every entry point answers `Unsupported` with
/// its pinned reason text, so such a build never silently pretends
/// a bridge could open.
#[cfg(not(any(windows, target_os = "linux")))]
#[test]
fn non_windows_stubs_report_unsupported_with_pinned_text() {
    match available() {
        Err(Error::Unsupported(message)) => assert_eq!(
            message,
            "packet capture (Npcap/wpcap) is Windows-only in this build"
        ),
        other => panic!("available() must be Unsupported off Windows, got {other:?}"),
    }
    match list_adapters() {
        Err(Error::Unsupported(message)) => assert_eq!(
            message,
            "adapter enumeration (GetIfTable2) is Windows-only in this build"
        ),
        other => panic!("list_adapters() must be Unsupported off Windows, got {other:?}"),
    }
    match check_adapter("{12345678-9abc-def0-1122-334455667788}", 7) {
        Err(Error::Unsupported(message)) => assert_eq!(
            message,
            "uplink resolution (GetIfEntry2/GetIfStackTable) is Windows-only in this build"
        ),
        other => panic!("check_adapter() must be Unsupported off Windows, got {other:?}"),
    }
}

/// On Linux the capture backend stays honestly unavailable, but
/// adapter enumeration and resolution are real (sysfs), and the
/// TAP prerequisites answer without touching the capture path.
#[cfg(target_os = "linux")]
#[test]
fn linux_capture_stays_unsupported_while_adapters_are_real() {
    match available() {
        Err(Error::Unsupported(message)) => assert_eq!(
            message,
            "packet capture (Npcap/wpcap) is Windows-only in this build"
        ),
        other => panic!("available() must stay Unsupported on Linux, got {other:?}"),
    }
    let adapters = list_adapters().expect("sysfs enumeration on Linux");
    assert!(
        adapters
            .iter()
            .any(|adapter| adapter.key == "lo" && adapter.loopback),
        "the live sysfs listing must carry lo flagged loopback: {adapters:?}"
    );
    assert!(
        adapters.iter().all(|adapter| adapter.key == adapter.name),
        "on Linux the key is the interface name"
    );
    // A nonexistent selection is a clean AdapterMissing, not a stub.
    assert!(matches!(
        check_adapter("reims-no-such-iface0", 0),
        Err(Error::AdapterMissing)
    ));
    assert!(matches!(
        resolve_by_key("reims-no-such-iface0"),
        Err(Error::AdapterMissing)
    ));
    // Prerequisites are probed, never a capture call.
    let prerequisites = linux_prerequisites();
    assert_eq!(prerequisites.missing().is_empty(), prerequisites.is_ready());
}
