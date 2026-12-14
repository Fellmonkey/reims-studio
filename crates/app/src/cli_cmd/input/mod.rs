mod chord;
mod held;
mod paste;
mod pointer;
mod qmp;

pub(crate) use chord::{
    button_down_outcome, button_up_outcome, key_down_outcome, key_up_outcome, release_outcome,
};
pub(crate) use held::release_all_local;
pub(crate) use paste::type_outcome;
pub(crate) use pointer::{drag_outcome, pointer_commands, pointer_outcome};
pub(crate) use qmp::{key_outcome, qmp_outcome};

// Test-only helpers the cli_cmd tests reach through `input::`
// (drag/key-chord/type command builders); production dispatch uses
// the outcomes above.
#[cfg(test)]
pub(super) use pointer::drag_commands;
#[cfg(test)]
pub(super) use qmp::{key_chord_command, type_commands};

#[cfg(test)]
use held::{
    HeldEntry, HeldKey, HeldLedger, ReleaseDisposition, ReleaseSendResult, lock_held_ledger,
};
#[cfg(test)]
use paste::{PastePoll, parse_paste_poll_body, wait_queued_paste};
#[cfg(test)]
use pointer::{button_command, key_event_command};

#[cfg(test)]
mod tests;
