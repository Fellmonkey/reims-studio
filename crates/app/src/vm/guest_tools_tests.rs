//! Guest-tools payload tests kept in their own test-only sibling so the
//! long-standing `vm/tests.rs` stays under its review cap.

use super::{guest_tools_conf, render_guest_plist};

/// The policy text limit rides the conf (whatever its value, raised or
/// lowered), never the static plist: changing it needs no plist reload.
#[test]
fn guest_conf_carries_the_text_cap_and_the_plist_never_does() {
    for cap in [2 * 1024 * 1024_u64, 1024, 1_048_576] {
        let conf = guest_tools_conf("token-123", "10.0.2.2", 8091, cap, true);
        assert!(
            conf.contains(&format!("clipboard_max_bytes={cap}\n")),
            "{conf}"
        );
        assert!(!conf.contains('\r'));
        let plist = render_guest_plist();
        assert!(!plist.contains("REIMS_CLIPBOARD_MAX_BYTES"), "{plist}");
        assert!(!plist.contains("8091"), "{plist}");
    }
    let off = guest_tools_conf("token-123", "10.0.2.2", 8091, 0, false);
    assert!(off.contains("enabled=false\n"), "{off}");
}
