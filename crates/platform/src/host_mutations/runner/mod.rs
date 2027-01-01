//! Local host-mutation runner backed by the platform's bounded process helpers.

mod app_associations;
mod app_shortcut;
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

/// Whether an autostart executable path has the shape of the other host OS.
fn looks_like_other_platform_path(path: &std::path::Path) -> bool {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.starts_with('/')
    } else {
        let bytes = text.as_bytes();
        (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
            || text.starts_with(r"\\")
    }
}

impl HostRunner for LocalRunner {
    fn supports(&self, spec: &MutationSpec) -> bool {
        match spec {
            // A recorded autostart path is absolute only on the OS that
            // created it, so an entry carried over from the other platform
            // stays reported and untouched instead of being cleaned here.
            // Plain relative paths stay supported so the legacy disable path
            // keeps working without an absolute target.
            MutationSpec::Autostart { exe, .. } => {
                (cfg!(windows) || cfg!(target_os = "linux")) && !looks_like_other_platform_path(exe)
            }
            MutationSpec::Whpx
            | MutationSpec::HypervHypervisor
            | MutationSpec::TapWindows { .. }
            | MutationSpec::TapBridge { .. } => cfg!(windows),
            MutationSpec::Udmabuf
            | MutationSpec::UdmabufListLimit { .. }
            | MutationSpec::KvmGroup { .. }
            | MutationSpec::MaxMapCount { .. }
            | MutationSpec::MinTtl
            | MutationSpec::KvmIgnoreMsrs
            | MutationSpec::UsbUdev
            | MutationSpec::RawDisks { .. }
            | MutationSpec::BridgePrepare
            | MutationSpec::LinuxTap { .. } => cfg!(target_os = "linux"),
            MutationSpec::AppShortcut {
                launcher_exe,
                icon_path,
                ..
            } => {
                (cfg!(windows) || cfg!(target_os = "linux"))
                    && !looks_like_other_platform_path(launcher_exe)
                    && !looks_like_other_platform_path(icon_path)
            }
            MutationSpec::AppFileAssociations { launcher_exe, .. } => {
                (cfg!(windows) || cfg!(target_os = "linux"))
                    && !looks_like_other_platform_path(launcher_exe)
            }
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
