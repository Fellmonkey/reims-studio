//! `vm create` / `vm import`: headless VM creation reusing the wizard's
//! creation job, installer preparation and `reims-ctl` registration.
//!
//! The parsers are pure (tokens in, typed args or a usage error out); the
//! outcome functions then run the shared chain — engine preflight, config
//! validation, `create_vm`, host settings, installer/disk import and
//! registration — with the creation step injected so tests can drive the
//! chain without the embedded guest binaries a release build carries.

mod args;
mod run;
mod sizing;

// Only the names with a caller outside this module are re-exported
// for production (cli_cmd dispatch + vm set); the parser surface the
// tests drive is cfg(test)-only below, like the socket helpers in
// actions::ctl. Unused-with-anywhere names stay in args/sizing,
// reachable inside the create subtree via super::args / super::sizing.
pub(crate) use args::{SET_USAGE, parse_set_args, resolve_name};
pub(crate) use run::{disk_bus_name, graphics_name, vm_create_outcome, vm_import_outcome};

#[cfg(test)]
use args::{
    CreateArgs, GIB_BYTES, ImportArgs, SetArgs, SizingFlags, parse_create_args, parse_disk_bus,
    parse_disk_size_gib, parse_graphics, parse_import_args, parse_memory_mib,
};
#[cfg(test)]
use run::{ImportTools, build_create_job, vm_create_outcome_inner, vm_import_outcome_inner};
#[cfg(test)]
use sizing::{
    HostDefaults, disk_space_warning, host_defaults_from, host_limit_failure, resolve_sizing,
    validate_sizing,
};

#[cfg(test)]
mod tests;
