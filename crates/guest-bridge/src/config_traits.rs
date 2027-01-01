//! `BridgeConfig` trait implementations, split from `lib.rs` to keep the
//! configuration module within the source-size ratchet.

use std::sync::Arc;

use crate::BridgeConfig;

// Manual `Debug`: a trait-object resolver has no `Debug` spelling of
// its own, so the field renders as presence only.
impl std::fmt::Debug for BridgeConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BridgeConfig")
            .field("port", &self.port)
            .field("token", &self.token)
            .field("drag_token", &self.drag_token)
            .field("drag_in", &self.drag_in)
            .field("install_secret", &self.install_secret)
            .field("share_dir", &self.share_dir)
            .field("tools_dir", &self.tools_dir)
            .field("guest_tools", &self.guest_tools)
            .field("previous_tokens", &self.previous_tokens.len())
            .field("extra_ports", &self.extra_ports)
            .field("folders", &self.folders)
            .field("clipboard_policy", &self.clipboard_policy)
            .field("dns_policy", &self.dns_policy)
            .field("windows_feed", &self.windows_feed.is_some())
            .field("menubar_feed", &self.menubar_feed.is_some())
            .field(
                "dns_resolver",
                &self.dns_resolver.as_ref().map_or("none", |_| "some"),
            )
            .finish()
    }
}

// Manual equality: the shared policy handle has no `Eq` of its own, and
// two configs are equal when the policies behind their handles are.
impl PartialEq for BridgeConfig {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port
            && self.token == other.token
            && self.drag_token == other.drag_token
            && match (&self.drag_in, &other.drag_in) {
                (None, None) => true,
                (Some(left), Some(right)) => left.ptr_eq(right),
                _ => false,
            }
            && self.install_secret == other.install_secret
            && self.share_dir == other.share_dir
            && self.tools_dir == other.tools_dir
            && self.guest_tools == other.guest_tools
            && *self
                .guest_tools_handle
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                == *other
                    .guest_tools_handle
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            && self.previous_tokens == other.previous_tokens
            && self.extra_ports == other.extra_ports
            && self.folders == other.folders
            && *self
                .clipboard_policy
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                == *other
                    .clipboard_policy
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            && *self
                .dns_policy
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                == *other
                    .dns_policy
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            && self.windows_feed == other.windows_feed
            && self.menubar_feed == other.menubar_feed
            && match (&self.dns_resolver, &other.dns_resolver) {
                (None, None) => true,
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                _ => false,
            }
    }
}

impl Eq for BridgeConfig {}
