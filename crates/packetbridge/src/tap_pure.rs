//! Pure TAP-Windows helpers, extracted from `tap_windows` so they compile
//! and are tested on every host: this module is `cfg(any(windows, test))`
//! (the same pattern as `windows_pure`), while the registry/device FFI that
//! consumes them stays `cfg(windows)`-only in `tap_windows`.
//!
//! Everything here is deterministic value logic over plain data: the
//! adapter-class registry row model, ioctl codes and payloads, read sizing,
//! the EtherType filter mirroring the Npcap BPF program, and the wait-code
//! decision the overlapped reader/writer loops match on.

use crate::windows_pure::parse_guid;

/// `ComponentID` value identifying a TAP-Windows 9.x adapter.
const TAP_COMPONENT_ID: &str = "tap0901";

const FILE_DEVICE_UNKNOWN: u32 = 0x22;
const METHOD_BUFFERED: u32 = 0;

/// `CTL_CODE(FILE_DEVICE_UNKNOWN, function, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
const fn ctl_code(function: u32) -> u32 {
    (FILE_DEVICE_UNKNOWN << 16) | (function << 2) | METHOD_BUFFERED
}

/// `TAP_WIN_IOCTL_GET_MAC` — request 1 (`0x00220004`).
pub(crate) const IOCTL_GET_MAC: u32 = ctl_code(1);
/// `TAP_WIN_IOCTL_GET_MTU` — request 3 (`0x0022000C`).
pub(crate) const IOCTL_GET_MTU: u32 = ctl_code(3);
/// `TAP_WIN_IOCTL_SET_MEDIA_STATUS` — request 6 (`0x00220018`), verified
/// against upstream `tap-windows.h` (`TAP_WIN_CONTROL_CODE(6, METHOD_BUFFERED)`).
pub(crate) const IOCTL_SET_MEDIA_STATUS: u32 = ctl_code(6);

/// `WaitForSingleObject` return code: the object was signalled.
pub(crate) const WAIT_OBJECT_0: u32 = 0;
/// `WaitForSingleObject` return code: the timeout elapsed.
pub(crate) const WAIT_TIMEOUT: u32 = 258;
/// `WaitForSingleObject` return code: the wait itself failed.
pub(crate) const WAIT_FAILED: u32 = 0xffff_ffff;

/// Decision the overlapped loops take from one wait return code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitOutcome {
    /// The object was signalled; completion can be reaped.
    Signaled,
    /// The poll slice elapsed; wait again unless shutting down.
    TimedOut,
    /// The wait failed; the caller reads `GetLastError` for the reason.
    Failed,
}

/// Maps a `WaitForSingleObject` return code onto [`WaitOutcome`]. Event
/// handles never report `WAIT_ABANDONED*`, so every other code is a failure.
pub(crate) fn wait_outcome(status: u32) -> WaitOutcome {
    match status {
        WAIT_OBJECT_0 => WaitOutcome::Signaled,
        WAIT_TIMEOUT => WaitOutcome::TimedOut,
        _ => WaitOutcome::Failed,
    }
}

/// What a pending overlapped operation must do after one wait outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingWait {
    /// The operation signalled: reap its completion.
    Reap,
    /// The poll slice elapsed: wait again after re-checking shutdown.
    Poll,
    /// The wait itself failed: cancel the I/O and reap it before the
    /// stack-resident `OVERLAPPED` (and its buffer) can expire.
    CancelAndReap,
}

/// Maps one wait outcome onto the pending-operation action. A failed wait
/// never leaves the operation pending: the kernel still owns the
/// overlapped structure, so returning without cancelling and reaping it
/// would be a use-after-free.
pub(crate) fn pending_wait(outcome: WaitOutcome) -> PendingWait {
    match outcome {
        WaitOutcome::Signaled => PendingWait::Reap,
        WaitOutcome::TimedOut => PendingWait::Poll,
        WaitOutcome::Failed => PendingWait::CancelAndReap,
    }
}

/// NUL-terminated UTF-16 encoding of `text` for the wide Win32 APIs.
pub(crate) fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// One raw row of the adapter class key enumeration.
#[derive(Clone, Debug, Default)]
pub(crate) struct RegistryRow {
    /// `ComponentID` value, when readable.
    pub(crate) component_id: Option<String>,
    /// `NetCfgInstanceId` value (the interface GUID), when readable.
    pub(crate) net_cfg_instance_id: Option<String>,
}

/// A located TAP-Windows adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TapAdapterInfo {
    /// Interface GUID in `{...}` form (uppercase, as in the registry).
    pub(crate) guid: String,
    /// Normalized selection key ([`crate::normalize_adapter_key`]).
    pub(crate) key: String,
    /// Device path `\\.\Global\{GUID}.tap`.
    pub(crate) device_path: String,
}

/// Whether a `ComponentID` value names TAP-Windows 9.x.
pub(crate) fn is_tap_component_id(component_id: &str) -> bool {
    component_id.trim().eq_ignore_ascii_case(TAP_COMPONENT_ID)
}

/// Device path for one interface GUID, or `None` when it does not parse.
pub(crate) fn device_path_for_guid(guid: &str) -> Option<String> {
    let parsed = parse_guid(guid)?;
    let canonical = parsed.format().to_ascii_uppercase();
    // `canonical` already carries the braces: `\\.\Global\{GUID}.tap`.
    Some(format!(r"\\.\Global\{}.tap", canonical))
}

/// Extracts the TAP adapters from raw class-key rows, dropping rows that
/// are not TAP adapters or whose GUID does not parse, deduplicated by
/// normalized GUID (first row wins).
pub(crate) fn parse_tap_adapters(rows: &[RegistryRow]) -> Vec<TapAdapterInfo> {
    let mut result: Vec<TapAdapterInfo> = Vec::new();
    for row in rows {
        if !row.component_id.as_deref().is_some_and(is_tap_component_id) {
            continue;
        }
        let Some(raw_guid) = row.net_cfg_instance_id.as_deref() else {
            continue;
        };
        let Some(device_path) = device_path_for_guid(raw_guid) else {
            continue;
        };
        let guid = device_path
            .strip_prefix(r"\\.\Global\")
            .and_then(|rest| rest.strip_suffix(".tap"))
            .unwrap_or(raw_guid)
            .to_string();
        let key = crate::normalize_adapter_key(&guid);
        if result.iter().any(|existing| existing.key == key) {
            continue;
        }
        result.push(TapAdapterInfo {
            guid,
            key,
            device_path,
        });
    }
    result
}

/// Finds the TAP adapter named by `guid` (any spelling) among `rows`.
pub(crate) fn find_tap_adapter(rows: &[RegistryRow], guid: &str) -> Option<TapAdapterInfo> {
    let wanted = crate::normalize_adapter_key(guid);
    if wanted.is_empty() {
        return None;
    }
    parse_tap_adapters(rows)
        .into_iter()
        .find(|adapter| adapter.key == wanted)
}

/// `SET_MEDIA_STATUS` input payload: one Windows `BOOL` (4 bytes, LE).
pub(crate) fn media_status_payload(connected: bool) -> [u8; 4] {
    i32::from(connected).to_le_bytes()
}

/// Read buffer size for one MTU: at least 2048 bytes (1500 MTU plus the
/// 14-byte Ethernet header, with headroom), capped at the hub frame max.
pub(crate) fn read_buffer_size(mtu: u32) -> usize {
    let mtu = usize::try_from(mtu).unwrap_or(usize::MAX);
    mtu.saturating_add(14).clamp(2048, 65_536)
}

/// Software equivalent of the Npcap capture BPF `arp or ip or ip6`:
/// the EtherType must name ARP, IPv4 or IPv6. (The hub's translators
/// apply the stricter [`crate::frame::valid_frame_type`] afterwards.)
pub(crate) fn passes_capture_filter(frame: &[u8]) -> bool {
    if frame.len() < 14 {
        return false;
    }
    matches!(
        u16::from_be_bytes([frame[12], frame[13]]),
        crate::frame::ETHERTYPE_ARP | crate::frame::ETHERTYPE_IPV4 | crate::frame::ETHERTYPE_IPV6
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(_subkey: &str, component: Option<&str>, guid: Option<&str>) -> RegistryRow {
        RegistryRow {
            component_id: component.map(str::to_string),
            net_cfg_instance_id: guid.map(str::to_string),
        }
    }

    const KNOWN_GUID: &str = "{4B03FA05-AD77-464B-8598-B5468E57A379}";

    #[test]
    fn ioctl_codes_match_tap_windows_h() {
        // CTL_CODE(0x22, function, METHOD_BUFFERED, FILE_ANY_ACCESS):
        // (0x22 << 16) | (function << 2).
        assert_eq!(IOCTL_GET_MAC, 0x0022_0004);
        assert_eq!(IOCTL_GET_MTU, 0x0022_000c);
        assert_eq!(IOCTL_SET_MEDIA_STATUS, 0x0022_0018);
        // TAP_WIN_IOCTL_GET_VERSION (request 2): kept pinned for parity with
        // tap-windows.h even though this crate never queries it.
        assert_eq!(ctl_code(2), 0x0022_0008);
        assert_eq!(ctl_code(6), 0x0022_0018);
    }

    #[test]
    fn media_status_payload_is_one_le_bool() {
        assert_eq!(media_status_payload(true), [1, 0, 0, 0]);
        assert_eq!(media_status_payload(false), [0, 0, 0, 0]);
        assert_eq!(media_status_payload(true).len(), 4);
    }

    #[test]
    fn registry_rows_parse_only_tap_adapters_with_guids() {
        let rows = vec![
            row("0000", Some("tap0901"), Some(KNOWN_GUID)),
            row(
                "0001",
                Some("PCI\\VEN_8086&DEV_1234"),
                Some("{11111111-2222-3333-4444-555555555555}"),
            ),
            row("0002", Some("tap0901"), None),
            row("0003", Some("tap0901"), Some("not-a-guid")),
            row("0004", None, Some("{22222222-2222-2222-2222-222222222222}")),
            row(
                "0005",
                Some("TAP0901"),
                Some("{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}"),
            ),
            // Duplicate of 0000 under a different spelling: first wins.
            row(
                "0006",
                Some("tap0901"),
                Some("4b03fa05-ad77-464b-8598-b5468e57a379"),
            ),
        ];
        let adapters = parse_tap_adapters(&rows);
        assert_eq!(adapters.len(), 2, "got {adapters:?}");
        assert_eq!(adapters[0].guid, KNOWN_GUID);
        assert_eq!(adapters[0].key, "4b03fa05-ad77-464b-8598-b5468e57a379");
        assert_eq!(
            adapters[0].device_path,
            r"\\.\Global\{4B03FA05-AD77-464B-8598-B5468E57A379}.tap"
        );
        assert_eq!(adapters[1].guid, "{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}");
    }

    #[test]
    fn find_matches_any_guid_spelling() {
        let rows = vec![row("0000", Some("tap0901"), Some(KNOWN_GUID))];
        for spelling in [
            KNOWN_GUID,
            "4B03FA05-AD77-464B-8598-B5468E57A379",
            "{4b03fa05-ad77-464b-8598-b5468e57a379}",
            "  4b03fa05-ad77-464b-8598-b5468e57a379  ",
        ] {
            let found =
                find_tap_adapter(&rows, spelling).unwrap_or_else(|| panic!("must find {spelling}"));
            assert_eq!(found.guid, KNOWN_GUID);
        }
        assert!(find_tap_adapter(&rows, "{00000000-0000-0000-0000-000000000000}").is_none());
        assert!(find_tap_adapter(&rows, "").is_none());
        assert!(find_tap_adapter(&rows, "not-a-guid").is_none());
    }

    #[test]
    fn device_path_is_global_tap_name() {
        assert_eq!(
            device_path_for_guid(KNOWN_GUID).as_deref(),
            Some(r"\\.\Global\{4B03FA05-AD77-464B-8598-B5468E57A379}.tap")
        );
        assert_eq!(
            device_path_for_guid("4b03fa05-ad77-464b-8598-b5468e57a379").as_deref(),
            Some(r"\\.\Global\{4B03FA05-AD77-464B-8598-B5468E57A379}.tap")
        );
        assert_eq!(device_path_for_guid("banana"), None);
        assert_eq!(device_path_for_guid(""), None);
    }

    #[test]
    fn read_buffer_covers_mtu_plus_header_with_2048_floor() {
        assert_eq!(read_buffer_size(0), 2048);
        assert_eq!(read_buffer_size(1500), 2048);
        assert_eq!(read_buffer_size(2034), 2048);
        assert_eq!(read_buffer_size(2035), 2049);
        assert_eq!(read_buffer_size(9000), 9014);
        assert_eq!(read_buffer_size(u32::MAX), 65_536);
    }

    #[test]
    fn capture_filter_mirrors_bpf_arp_ip_ip6() {
        fn frame(ethertype: u16, len: usize) -> Vec<u8> {
            let mut f = vec![0u8; len.max(14)];
            if len >= 14 {
                f[12..14].copy_from_slice(&ethertype.to_be_bytes());
            }
            f
        }
        for ethertype in [0x0806u16, 0x0800, 0x86dd] {
            assert!(
                passes_capture_filter(&frame(ethertype, 14)),
                "{ethertype:#x}"
            );
            assert!(
                passes_capture_filter(&frame(ethertype, 60)),
                "{ethertype:#x}"
            );
        }
        for ethertype in [0x0801u16, 0x86b4, 0x8100, 0x0000] {
            assert!(
                !passes_capture_filter(&frame(ethertype, 60)),
                "{ethertype:#x}"
            );
        }
        assert!(!passes_capture_filter(&[0u8; 13]));
        assert!(!passes_capture_filter(&[]));
    }

    #[test]
    fn component_id_match_is_case_insensitive_and_trimmed() {
        assert!(is_tap_component_id("tap0901"));
        assert!(is_tap_component_id("TAP0901"));
        assert!(is_tap_component_id(" tap0901 "));
        assert!(!is_tap_component_id("tap09010"));
        assert!(!is_tap_component_id("tap090"));
        assert!(!is_tap_component_id(""));
    }

    #[test]
    fn wait_outcome_maps_every_wait_code_class() {
        assert_eq!(wait_outcome(WAIT_OBJECT_0), WaitOutcome::Signaled);
        assert_eq!(wait_outcome(WAIT_TIMEOUT), WaitOutcome::TimedOut);
        assert_eq!(wait_outcome(WAIT_FAILED), WaitOutcome::Failed);
        // WAIT_ABANDONED (0x80) and other multi-object codes are not
        // meaningful for the event handles used here: they read as failed.
        assert_eq!(wait_outcome(0x80), WaitOutcome::Failed);
        assert_eq!(wait_outcome(WAIT_OBJECT_0 + 1), WaitOutcome::Failed);
        assert_eq!(wait_outcome(u32::MAX - 1), WaitOutcome::Failed);
    }

    /// A failed wait must cancel and reap the pending overlapped I/O, not
    /// just abandon it: the kernel still points at the stack OVERLAPPED.
    #[test]
    fn pending_wait_cancels_and_reaps_on_a_failed_wait() {
        assert_eq!(pending_wait(WaitOutcome::Signaled), PendingWait::Reap);
        assert_eq!(pending_wait(WaitOutcome::TimedOut), PendingWait::Poll);
        assert_eq!(
            pending_wait(WaitOutcome::Failed),
            PendingWait::CancelAndReap
        );
        // The only failure code the loops can see maps the same way.
        assert_eq!(
            pending_wait(wait_outcome(WAIT_FAILED)),
            PendingWait::CancelAndReap
        );
    }

    #[test]
    fn wide_null_is_nul_terminated_utf16() {
        assert_eq!(wide_null(""), [0]);
        assert_eq!(wide_null("A"), [0x41, 0]);
        assert_eq!(wide_null("AB"), [0x41, 0x42, 0]);
        // U+1F600 is a surrogate pair, then the terminator.
        assert_eq!(wide_null("\u{1f600}"), [0xd83d, 0xde00, 0]);
        for text in ["", "tap0901", "\u{1f600}", r"\\.\Global\x.tap"] {
            let wide = wide_null(text);
            assert_eq!(wide.last(), Some(&0), "{text:?}");
            assert_eq!(String::from_utf16_lossy(&wide[..wide.len() - 1]), text);
        }
    }
}
