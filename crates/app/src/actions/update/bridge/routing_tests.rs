//! Group routing: every bridge message reaches exactly one group module.

use super::{BridgeGroup, group};
use crate::Message;

#[test]
fn bridge_messages_route_to_their_group() {
    for (message, expected) in [
        (Message::HostClipboardRead(None), BridgeGroup::Clipboard),
        (
            Message::GuestNetworkRead(Ok(String::new())),
            BridgeGroup::Guest,
        ),
        (Message::SendIncomingToGuest, BridgeGroup::Frontmost),
        (
            Message::FrontmostPastePressed(Ok(())),
            BridgeGroup::Frontmost,
        ),
    ] {
        assert_eq!(group(&message), Some(expected), "{message:?}");
    }
}

#[test]
fn lifecycle_and_other_domain_messages_are_not_routed() {
    for message in [
        Message::BridgeExited(crate::state::BridgeExit {
            session: crate::state::BridgeSession::default(),
            result: Ok(()),
        }),
        Message::BridgeHealth(true),
        Message::BridgeVmHealth {
            vm: String::from("other"),
            healthy: true,
        },
        Message::Tick,
    ] {
        assert_eq!(group(&message), None, "{message:?}");
    }
}
