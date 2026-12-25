//! Group routing: every form message reaches exactly one group module.

use super::{FormGroup, group};
use crate::{Field, Message};

#[test]
fn form_messages_route_to_their_group() {
    for (message, expected) in [
        (Message::ToggleVmAudio(true), FormGroup::VmToggles),
        (Message::SaveTargetDisplay, FormGroup::Display),
        (
            Message::SetVmNetworkMode(reims_core::prelude::NetworkMode::Bridge),
            FormGroup::Network,
        ),
        (
            Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Raw),
            FormGroup::Keymap,
        ),
        (Message::AddForward, FormGroup::Devices),
        (Message::SaveSettings, FormGroup::Settings),
    ] {
        assert_eq!(group(&message), Some(expected), "{message:?}");
    }
}

#[test]
fn messages_handled_directly_or_elsewhere_are_not_routed() {
    for message in [
        Message::Edit(Field::Ram, String::from("1024")),
        Message::PickInstallerImage,
        Message::PickStorageDir,
        Message::Tick,
    ] {
        assert_eq!(group(&message), None, "{message:?}");
    }
}
