//! Shared fake runner and manifest helpers for host-mutation tests.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use super::HostMutations;
use super::manifest::Manifest;
use super::spec::MutationSpec;
use super::types::{
    HostMutationRecord, HostMutationsError, HostProbe, HostRunner, JournalEvent, RevertMode,
    RunnerError, RunnerEvidence,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Probe {
        id: String,
        recorded: bool,
    },
    Apply {
        id: String,
        spec: MutationSpec,
    },
    Revert {
        id: String,
        spec: MutationSpec,
        recorded: bool,
        mode: RevertMode,
    },
}

#[derive(Debug, Default)]
pub struct FakeInner {
    unsupported: Vec<String>,
    probes: BTreeMap<String, HostProbe>,
    apply_results: BTreeMap<String, Vec<Result<RunnerEvidence, RunnerError>>>,
    revert_results: BTreeMap<String, Vec<Result<(), RunnerError>>>,
    calls: Vec<Call>,
}

#[derive(Debug, Clone, Default)]
pub struct FakeRunner {
    inner: Arc<Mutex<FakeInner>>,
}

impl FakeRunner {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, FakeInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_probe(&self, spec: &MutationSpec, probe: HostProbe) {
        self.lock().probes.insert(spec.id(), probe);
    }

    pub fn set_unsupported(&self, spec: &MutationSpec) {
        let id = spec.id();
        let mut inner = self.lock();
        if !inner.unsupported.contains(&id) {
            inner.unsupported.push(id);
        }
    }

    pub fn fail_apply(&self, spec: &MutationSpec, message: &str) {
        self.lock()
            .apply_results
            .entry(spec.id())
            .or_default()
            .push(Err(RunnerError(message.to_owned())));
    }

    pub fn set_apply_evidence(&self, spec: &MutationSpec, evidence: RunnerEvidence) {
        self.lock()
            .apply_results
            .entry(spec.id())
            .or_default()
            .push(Ok(evidence));
    }

    pub fn fail_revert(&self, spec: &MutationSpec, message: &str) {
        self.lock()
            .revert_results
            .entry(spec.id())
            .or_default()
            .push(Err(RunnerError(message.to_owned())));
    }

    pub fn calls(&self) -> Vec<Call> {
        self.lock().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.lock().calls.clear();
    }

    pub fn apply_calls(&self, id: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| matches!(call, Call::Apply { id: call_id, .. } if call_id == id))
            .count()
    }

    pub fn revert_calls(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Revert { .. }))
            .collect()
    }
}

impl HostRunner for FakeRunner {
    fn supports(&self, spec: &MutationSpec) -> bool {
        !self.lock().unsupported.contains(&spec.id())
    }

    fn probe(&self, spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
        let id = spec.id();
        let mut inner = self.lock();
        inner.calls.push(Call::Probe {
            id: id.clone(),
            recorded: record.is_some(),
        });
        inner.probes.get(&id).cloned().unwrap_or(HostProbe::Absent)
    }

    fn apply(&self, spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
        let id = spec.id();
        let mut inner = self.lock();
        inner.calls.push(Call::Apply {
            id: id.clone(),
            spec: spec.clone(),
        });
        if let Some(results) = inner.apply_results.get_mut(&id)
            && !results.is_empty()
        {
            return results.remove(0);
        }
        Ok(RunnerEvidence::default())
    }

    fn revert(
        &self,
        spec: &MutationSpec,
        record: Option<&HostMutationRecord>,
        mode: RevertMode,
    ) -> Result<(), RunnerError> {
        let id = spec.id();
        let mut inner = self.lock();
        inner.calls.push(Call::Revert {
            id: id.clone(),
            spec: spec.clone(),
            recorded: record.is_some(),
            mode,
        });
        if let Some(results) = inner.revert_results.get_mut(&id)
            && !results.is_empty()
        {
            return results.remove(0);
        }
        Ok(())
    }
}

pub fn layer(root: &Path, fake: &FakeRunner) -> HostMutations {
    HostMutations::with_runner(root, Arc::new(fake.clone()))
}

pub fn load_manifest(layer: &HostMutations) -> Manifest {
    Manifest::load(&layer.manifest_path()).expect("manifest loads")
}

pub fn record_ids(layer: &HostMutations) -> Vec<String> {
    load_manifest(layer)
        .mutations
        .into_iter()
        .map(|record| record.id)
        .collect()
}

pub fn record(layer: &HostMutations, id: &str) -> Option<HostMutationRecord> {
    load_manifest(layer)
        .mutations
        .into_iter()
        .find(|record| record.id == id)
}

pub fn journal(layer: &HostMutations) -> Vec<JournalEvent> {
    load_manifest(layer).journal
}

pub fn manifest_raw(layer: &HostMutations) -> Vec<u8> {
    std::fs::read(layer.manifest_path()).expect("manifest file exists")
}

pub fn expect_stale(result: Result<impl std::fmt::Debug, HostMutationsError>) -> String {
    match result {
        Err(HostMutationsError::Stale { message, .. }) => message,
        other => panic!("expected Stale error, got {other:?}"),
    }
}
