//! Application actions: message dispatch and the `reims-ctl` client.
//!
//! `update` is the single iced entry point; [`ctl`] is the only module that
//! starts the bundled `reims-ctl`.

pub(crate) mod ctl;
mod update;

pub(crate) use ctl::{CtlClient, CtlReplyKind};
#[cfg(test)]
pub(crate) use update::run_pipe_command;
pub(crate) use update::{
    current_ui_prefs, engine_catalogs_task, enqueue_launch_target, evaluate_engine_update,
    list_snapshots_task, start_external_install, update,
};
