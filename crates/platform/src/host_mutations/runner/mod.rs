//! Local host-mutation runner backed by the platform's bounded process helpers.

mod apply;
mod autostart;
pub(crate) mod exec;
pub(crate) mod probe;
mod revert;

use super::{
    HostMutationRecord, HostProbe, HostRunner, MutationSpec, RevertMode, RunnerError,
    RunnerEvidence,
};

/// Default runner that mutates the local machine through bounded processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalRunner;

impl LocalRunner {
    /// Creates a local runner.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl HostRunner for LocalRunner {
    fn supports(&self, spec: &MutationSpec) -> bool {
        match spec {
            MutationSpec::Autostart { .. } => cfg!(windows) || cfg!(target_os = "linux"),
            MutationSpec::Whpx
            | MutationSpec::HypervHypervisor
            | MutationSpec::TapWindows { .. }
            | MutationSpec::TapBridge { .. } => cfg!(windows),
            MutationSpec::Udmabuf
            | MutationSpec::KvmGroup { .. }
            | MutationSpec::MaxMapCount { .. }
            | MutationSpec::MinTtl
            | MutationSpec::KvmIgnoreMsrs
            | MutationSpec::UsbUdev
            | MutationSpec::RawDisks { .. }
            | MutationSpec::BridgePrepare
            | MutationSpec::LinuxTap { .. } => cfg!(target_os = "linux"),
        }
    }

    fn probe(&self, spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
        if !self.supports(spec) {
            return HostProbe::Absent;
        }
        probe::probe(spec, record)
    }

    fn apply(&self, spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
        if !self.supports(spec) {
            return Err(RunnerError(format!(
                "{} is not supported on this host",
                spec.id()
            )));
        }
        apply::apply(spec)
    }

    fn revert(
        &self,
        spec: &MutationSpec,
        record: Option<&HostMutationRecord>,
        mode: RevertMode,
    ) -> Result<(), RunnerError> {
        if !self.supports(spec) {
            return Err(RunnerError(format!(
                "{} is not supported on this host",
                spec.id()
            )));
        }
        revert::revert(spec, record, mode)
    }
}
