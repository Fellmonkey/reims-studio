//! Application actions: message dispatch and the `reims-ctl` client.
//!
//! `update` is the single iced entry point; [`ctl`] is the only module that
//! starts the bundled `reims-ctl`.

pub(crate) mod ctl;
mod update;

pub(crate) use ctl::{CtlClient, CtlReplyKind};
pub(crate) use update::{list_snapshots_task, update};
