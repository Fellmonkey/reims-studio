//! Manifest-backed apply, remove, dry-run and status operations.

use super::HostMutations;
use super::manifest::Manifest;
use super::spec::MutationSpec;
use super::types::{
    HostIntegrationStatus, HostMutationRecord, HostMutationsError, HostProbe, JournalEvent,
    MutationOutcome, MutationPlan, MutationStatus, MutationView, PlanAction, RevertMode,
    RunnerError,
};

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(crate) fn journal_entry(
    action: &str,
    id: &str,
    ok: bool,
    detail: impl Into<String>,
) -> JournalEvent {
    JournalEvent {
        at_unix: unix_now(),
        action: action.to_owned(),
        id: id.to_owned(),
        ok,
        detail: detail.into(),
    }
}

/// Process-wide manifest lock guard; dropping the file releases the OS lock.
pub(super) struct ManifestLock {
    _file: std::fs::File,
}

fn merge_stored_spec(spec: &MutationSpec, existing: Option<&HostMutationRecord>) -> MutationSpec {
    match (spec, existing.map(|record| &record.spec)) {
        (
            MutationSpec::LinuxTap {
                vm,
                tap,
                bridge,
                uplink,
                user,
                create_tap,
                attach_uplink,
                bridge_up,
                attach_tap,
                tap_up,
            },
            Some(MutationSpec::LinuxTap {
                create_tap: owned_tap,
                attach_uplink: owned_uplink,
                ..
            }),
        ) => MutationSpec::LinuxTap {
            vm: vm.clone(),
            tap: tap.clone(),
            bridge: bridge.clone(),
            uplink: uplink.clone(),
            user: user.clone(),
            create_tap: *create_tap || *owned_tap,
            attach_uplink: *attach_uplink || *owned_uplink,
            bridge_up: *bridge_up,
            attach_tap: *attach_tap,
            tap_up: *tap_up,
        },
        _ => spec.clone(),
    }
}

pub(crate) fn status_from_probe(
    probe: &HostProbe,
    record: Option<&HostMutationRecord>,
    journal_failed: bool,
) -> MutationStatus {
    match record {
        Some(record) => {
            if record.last_error.is_some() {
                return MutationStatus::Failed;
            }
            match probe {
                HostProbe::Owned => MutationStatus::Applied,
                HostProbe::Absent => MutationStatus::Missing,
                HostProbe::Stale(_) | HostProbe::Present => MutationStatus::Stale,
            }
        }
        None => match probe {
            HostProbe::Present | HostProbe::Owned => MutationStatus::Present,
            HostProbe::Absent => {
                if journal_failed {
                    MutationStatus::Failed
                } else {
                    MutationStatus::Missing
                }
            }
            HostProbe::Stale(_) => MutationStatus::Stale,
        },
    }
}

fn present_without_record_outcome(id: String) -> MutationOutcome {
    MutationOutcome {
        id,
        status: MutationStatus::Present,
        changed: false,
        message: String::from("already present; not managed by the launcher"),
        record: None,
    }
}

fn plan_action(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
    probe: &HostProbe,
) -> (PlanAction, String) {
    match record {
        Some(record) => match probe {
            HostProbe::Owned if record.spec == *spec => {
                (PlanAction::AlreadyApplied, String::from("already applied"))
            }
            HostProbe::Owned => (
                PlanAction::WouldUpdate,
                String::from("parameters differ and will be updated"),
            ),
            HostProbe::Absent => (
                PlanAction::WouldApply,
                String::from("recorded mutation is missing and will be re-applied"),
            ),
            HostProbe::Stale(reason) => {
                if spec.is_autostart() {
                    (
                        PlanAction::WouldUpdate,
                        format!("existing entry differs and will be refreshed: {reason}"),
                    )
                } else {
                    (PlanAction::BlockedStale, reason.clone())
                }
            }
            HostProbe::Present => {
                if spec.is_autostart() {
                    (
                        PlanAction::WouldUpdate,
                        String::from("existing entry differs and will be refreshed"),
                    )
                } else {
                    (
                        PlanAction::BlockedStale,
                        String::from("target is present but not owned by the recorded mutation"),
                    )
                }
            }
        },
        None => match probe {
            HostProbe::Absent => (PlanAction::WouldApply, String::from("will apply")),
            HostProbe::Present | HostProbe::Owned => {
                if spec.is_autostart() {
                    (
                        PlanAction::WouldApply,
                        String::from("existing launch-at-login entry will be adopted"),
                    )
                } else {
                    (
                        PlanAction::AlreadyPresent,
                        String::from("already present; not managed by the launcher"),
                    )
                }
            }
            HostProbe::Stale(reason) => {
                if spec.is_autostart() {
                    (
                        PlanAction::WouldApply,
                        format!("existing entry will be refreshed: {reason}"),
                    )
                } else {
                    (PlanAction::BlockedStale, reason.clone())
                }
            }
        },
    }
}

impl HostMutations {
    fn load_manifest(&self) -> Result<Manifest, HostMutationsError> {
        Manifest::load(&self.manifest_path())
    }

    fn save_manifest(&self, manifest: &Manifest) -> Result<(), HostMutationsError> {
        manifest.save(&self.manifest_path())
    }

    /// Serializes manifest writers across threads and processes. The lock is
    /// held across the host operation so a slow elevation prompt cannot race
    /// another apply or cleanup and lose a manifest update.
    pub(super) fn lock_manifest(&self) -> Result<ManifestLock, HostMutationsError> {
        let path = self.root().join(".host-mutations.lock");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| HostMutationsError::ManifestIo {
                path: path.clone(),
                source,
            })?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|source| HostMutationsError::ManifestIo {
                path: path.clone(),
                source,
            })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        file.lock()
            .map_err(|source| HostMutationsError::ManifestIo { path, source })?;
        Ok(ManifestLock { _file: file })
    }

    /// Persists a successful removal. A Linux TAP record that also owns an
    /// uplink attachment keeps that ownership (with `create_tap` cleared) so
    /// cleanup can still detach the uplink after the VM stop deleted the TAP.
    fn persist_removal(
        &self,
        manifest: &mut Manifest,
        record: &HostMutationRecord,
        detail: &str,
    ) -> Result<Option<HostMutationRecord>, HostMutationsError> {
        if let MutationSpec::LinuxTap {
            vm,
            tap,
            bridge,
            uplink,
            user,
            attach_uplink: true,
            ..
        } = &record.spec
        {
            let updated = HostMutationRecord {
                id: record.id.clone(),
                spec: MutationSpec::LinuxTap {
                    vm: vm.clone(),
                    tap: tap.clone(),
                    bridge: bridge.clone(),
                    uplink: uplink.clone(),
                    user: user.clone(),
                    create_tap: false,
                    attach_uplink: true,
                    bridge_up: false,
                    attach_tap: false,
                    tap_up: false,
                },
                applied_at_unix: record.applied_at_unix,
                fingerprint: record.fingerprint.clone(),
                previous: record.previous.clone(),
                last_error: None,
            };
            manifest.upsert_record(updated.clone());
            manifest.push_journal(journal_entry("remove", &record.id, true, detail));
            self.save_manifest(manifest)?;
            return Ok(Some(updated));
        }
        manifest.remove_record(&record.id);
        manifest.push_journal(journal_entry("remove", &record.id, true, detail));
        self.save_manifest(manifest)?;
        Ok(None)
    }

    fn probe_for(&self, spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
        match record {
            Some(record) => self.runner.probe(&record.spec, Some(record)),
            None => self.runner.probe(spec, None),
        }
    }

    /// Computes the dry-run plan for `spec` without writing the manifest or
    /// running commands; read-only probes are allowed.
    ///
    /// # Errors
    ///
    /// Returns [`HostMutationsError::InvalidSpec`] for an invalid spec and
    /// [`HostMutationsError::ManifestInvalid`] or
    /// [`HostMutationsError::ManifestIo`] when the manifest cannot be read.
    pub fn dry_run(&self, spec: &MutationSpec) -> Result<MutationPlan, HostMutationsError> {
        spec.validate().map_err(HostMutationsError::InvalidSpec)?;
        let manifest = self.load_manifest()?;
        let id = spec.id();
        let record = manifest.get_record(&id).cloned();
        let probe = self.probe_for(spec, record.as_ref());
        let journal_failed = record.is_none() && manifest.latest_journal_failed(&id);
        let status = status_from_probe(&probe, record.as_ref(), journal_failed);
        let supported = self.runner.supports(spec);
        let (action, message) = if supported {
            plan_action(spec, record.as_ref(), &probe)
        } else {
            (
                PlanAction::Unsupported,
                String::from("not supported on this host"),
            )
        };
        Ok(MutationPlan {
            id,
            kind: spec.kind().to_owned(),
            target: spec.target(),
            status,
            action,
            steps: spec.apply_steps(),
            message,
        })
    }

    /// Applies `spec`, recording ownership only when the layer created or
    /// adopted the target.
    ///
    /// # Errors
    ///
    /// Returns [`HostMutationsError::InvalidSpec`],
    /// [`HostMutationsError::Unsupported`], [`HostMutationsError::Stale`],
    /// [`HostMutationsError::Backend`] or manifest I/O errors.
    pub fn apply(&self, spec: &MutationSpec) -> Result<MutationOutcome, HostMutationsError> {
        spec.validate().map_err(HostMutationsError::InvalidSpec)?;
        let id = spec.id();
        if !self.runner.supports(spec) {
            return Err(HostMutationsError::Unsupported { id });
        }
        let _lock = self.lock_manifest()?;
        let mut manifest = self.load_manifest()?;
        if !spec.records_ownership() {
            return self.apply_unrecorded(spec);
        }
        let existing = manifest.get_record(&id).cloned();
        let probe = self.probe_for(spec, existing.as_ref());
        let adopted_existing_target = existing.is_none()
            && matches!(
                probe,
                HostProbe::Present | HostProbe::Owned | HostProbe::Stale(_)
            );
        if let Some(record) = &existing {
            match &probe {
                HostProbe::Owned if record.spec == *spec => {
                    if record.last_error.is_none() {
                        return Ok(MutationOutcome {
                            id,
                            status: MutationStatus::Applied,
                            changed: false,
                            message: String::from("already applied"),
                            record: Some(record.clone()),
                        });
                    }
                    let mut cleared = record.clone();
                    cleared.last_error = None;
                    let mut candidate = manifest.clone();
                    candidate.upsert_record(cleared.clone());
                    candidate.push_journal(journal_entry("apply", &id, true, "already applied"));
                    self.save_manifest(&candidate)?;
                    return Ok(MutationOutcome {
                        id,
                        status: MutationStatus::Applied,
                        changed: true,
                        message: String::from("already applied"),
                        record: Some(cleared),
                    });
                }
                HostProbe::Owned | HostProbe::Absent => {}
                HostProbe::Stale(reason) => {
                    if !spec.is_autostart() {
                        return Err(HostMutationsError::Stale {
                            id,
                            message: reason.clone(),
                        });
                    }
                }
                HostProbe::Present => {
                    if !spec.is_autostart() {
                        return Err(HostMutationsError::Stale {
                            id,
                            message: String::from(
                                "target is present but not owned by the recorded mutation",
                            ),
                        });
                    }
                }
            }
        } else {
            match &probe {
                HostProbe::Absent => {}
                HostProbe::Present | HostProbe::Owned => {
                    if !spec.is_autostart() {
                        return Ok(present_without_record_outcome(id));
                    }
                }
                HostProbe::Stale(reason) => {
                    if !spec.is_autostart() {
                        return Err(HostMutationsError::Stale {
                            id,
                            message: reason.clone(),
                        });
                    }
                }
            }
        }
        let detail = match (&existing, &probe) {
            (None, HostProbe::Present | HostProbe::Owned | HostProbe::Stale(_))
                if spec.is_autostart() =>
            {
                "adopted"
            }
            (None, _) => "applied",
            (Some(_), HostProbe::Absent) => "re-applied",
            (Some(_), HostProbe::Owned) => "updated",
            (Some(_), _) => "refreshed",
        };
        self.apply_and_persist(
            spec,
            existing.as_ref(),
            detail,
            !adopted_existing_target,
            &mut manifest,
        )
    }

    fn apply_unrecorded(&self, spec: &MutationSpec) -> Result<MutationOutcome, HostMutationsError> {
        let id = spec.id();
        let steps = spec.apply_steps();
        if steps.is_empty() {
            return Ok(MutationOutcome {
                id,
                status: MutationStatus::Present,
                changed: false,
                message: String::from("no TAP commands are needed"),
                record: None,
            });
        }
        match self.runner.apply(spec) {
            Ok(_) => Ok(MutationOutcome {
                id,
                status: MutationStatus::Present,
                changed: true,
                message: String::from("TAP preparation commands applied without ownership"),
                record: None,
            }),
            Err(RunnerError(message)) => {
                let _ = self.runner.revert(spec, None, RevertMode::Cleanup);
                Err(HostMutationsError::Backend { id, message })
            }
        }
    }

    fn apply_and_persist(
        &self,
        spec: &MutationSpec,
        existing: Option<&HostMutationRecord>,
        detail: &str,
        rollback_on_failure: bool,
        manifest: &mut Manifest,
    ) -> Result<MutationOutcome, HostMutationsError> {
        let id = spec.id();
        let evidence = match self.runner.apply(spec) {
            Ok(evidence) => evidence,
            Err(RunnerError(message)) => {
                // A new apply rolls back its partial state and records no
                // entry. Adopting an existing entry must not delete it. A
                // failed refresh of an owned entry keeps the existing record:
                // its ownership is still the only handle for later cleanup.
                if existing.is_none() {
                    if rollback_on_failure {
                        let _ = self.runner.revert(spec, None, RevertMode::Remove);
                    }
                    manifest.remove_record(&id);
                } else if let Some(stored) = manifest.get_record_mut(&id) {
                    stored.last_error = Some(message.clone());
                }
                manifest.push_journal(journal_entry("apply", &id, false, message.clone()));
                // Best-effort journal persist: the backend error stays the primary outcome.
                let _ = self.save_manifest(manifest);
                return Err(HostMutationsError::Backend { id, message });
            }
        };
        let previous = existing
            .and_then(|record| record.previous.clone())
            .or(evidence.previous);
        let record = HostMutationRecord {
            id: id.clone(),
            spec: merge_stored_spec(spec, existing),
            applied_at_unix: unix_now(),
            fingerprint: evidence.fingerprint,
            previous,
            last_error: None,
        };
        let mut candidate = manifest.clone();
        candidate.upsert_record(record.clone());
        candidate.push_journal(journal_entry("apply", &id, true, detail));
        if let Err(error) = self.save_manifest(&candidate) {
            // Best-effort rollback: the manifest holds no entry after this.
            let _ = self.runner.revert(spec, Some(&record), RevertMode::Remove);
            let mut cleared = manifest.clone();
            cleared.remove_record(&id);
            let _ = self.save_manifest(&cleared);
            *manifest = cleared;
            return Err(error);
        }
        *manifest = candidate;
        Ok(MutationOutcome {
            id,
            status: MutationStatus::Applied,
            changed: true,
            message: detail.to_owned(),
            record: Some(record),
        })
    }

    /// Removes a recorded mutation, or the legacy autostart entry when no record exists.
    ///
    /// # Errors
    ///
    /// Returns [`HostMutationsError::InvalidSpec`],
    /// [`HostMutationsError::Unsupported`], [`HostMutationsError::Stale`],
    /// [`HostMutationsError::Backend`] or manifest I/O errors.
    pub fn remove(&self, spec: &MutationSpec) -> Result<MutationOutcome, HostMutationsError> {
        spec.validate_for_remove()
            .map_err(HostMutationsError::InvalidSpec)?;
        let id = spec.id();
        let _lock = self.lock_manifest()?;
        let mut manifest = self.load_manifest()?;
        if let Some(record) = manifest.get_record(&id).cloned() {
            if spec.is_autostart() && !self.runner.supports(&record.spec) {
                return self.remove_legacy_autostart(spec, id);
            }
            return self.remove_recorded(&id, &record, &mut manifest);
        }
        if spec.is_autostart() {
            return self.remove_legacy_autostart(spec, id);
        }
        let probe = self.runner.probe(spec, None);
        let (status, message) = match probe {
            HostProbe::Present | HostProbe::Owned => (
                MutationStatus::Present,
                String::from("not managed by the launcher"),
            ),
            HostProbe::Absent => (MutationStatus::Missing, String::from("not present")),
            HostProbe::Stale(reason) => (MutationStatus::Stale, reason),
        };
        Ok(MutationOutcome {
            id,
            status,
            changed: false,
            message,
            record: None,
        })
    }

    fn remove_recorded(
        &self,
        id: &str,
        record: &HostMutationRecord,
        manifest: &mut Manifest,
    ) -> Result<MutationOutcome, HostMutationsError> {
        if !self.runner.supports(&record.spec) {
            return Err(HostMutationsError::Unsupported { id: id.to_owned() });
        }
        let probe = self.runner.probe(&record.spec, Some(record));
        let force_autostart =
            record.spec.is_autostart() && matches!(probe, HostProbe::Stale(_) | HostProbe::Present);
        match probe {
            HostProbe::Stale(reason) if !force_autostart => Err(HostMutationsError::Stale {
                id: id.to_owned(),
                message: reason,
            }),
            HostProbe::Present if !force_autostart => Err(HostMutationsError::Stale {
                id: id.to_owned(),
                message: String::from("target is present but not owned by the recorded mutation"),
            }),
            HostProbe::Absent => {
                // The primary probe may be absent while a composed mutation
                // still has residual owned state (a group membership or an
                // attached uplink); reverting with the record is idempotent
                // and clears only state that still matches ownership.
                match self
                    .runner
                    .revert(&record.spec, Some(record), RevertMode::Remove)
                {
                    Ok(()) => {
                        let kept = self.persist_removal(manifest, record, "already absent")?;
                        Ok(MutationOutcome {
                            id: id.to_owned(),
                            status: MutationStatus::Missing,
                            changed: true,
                            message: String::from("already absent"),
                            record: kept,
                        })
                    }
                    Err(RunnerError(message)) => {
                        if let Some(stored) = manifest.get_record_mut(id) {
                            stored.last_error = Some(message.clone());
                        }
                        manifest.push_journal(journal_entry("remove", id, false, message.clone()));
                        self.save_manifest(manifest)?;
                        Err(HostMutationsError::Backend {
                            id: id.to_owned(),
                            message,
                        })
                    }
                }
            }
            HostProbe::Owned | HostProbe::Stale(_) | HostProbe::Present => {
                let revert_record = if force_autostart { None } else { Some(record) };
                match self
                    .runner
                    .revert(&record.spec, revert_record, RevertMode::Remove)
                {
                    Ok(()) => {
                        let kept = self.persist_removal(manifest, record, "removed")?;
                        Ok(MutationOutcome {
                            id: id.to_owned(),
                            status: MutationStatus::Missing,
                            changed: true,
                            message: if kept.is_some() {
                                String::from("removed TAP device; retained uplink ownership")
                            } else {
                                String::from("removed")
                            },
                            record: kept,
                        })
                    }
                    Err(RunnerError(message)) => {
                        if let Some(stored) = manifest.get_record_mut(id) {
                            stored.last_error = Some(message.clone());
                        }
                        manifest.push_journal(journal_entry("remove", id, false, message.clone()));
                        self.save_manifest(manifest)?;
                        Err(HostMutationsError::Backend {
                            id: id.to_owned(),
                            message,
                        })
                    }
                }
            }
        }
    }

    fn remove_legacy_autostart(
        &self,
        spec: &MutationSpec,
        id: String,
    ) -> Result<MutationOutcome, HostMutationsError> {
        let probe = self.runner.probe(spec, None);
        match probe {
            HostProbe::Present | HostProbe::Owned => {
                if !self.runner.supports(spec) {
                    return Err(HostMutationsError::Unsupported { id });
                }
                match self.runner.revert(spec, None, RevertMode::Remove) {
                    Ok(()) => Ok(MutationOutcome {
                        id,
                        status: MutationStatus::Missing,
                        changed: true,
                        message: String::from("removed legacy launch-at-login entry"),
                        record: None,
                    }),
                    Err(RunnerError(message)) => Err(HostMutationsError::Backend { id, message }),
                }
            }
            HostProbe::Absent => Ok(MutationOutcome {
                id,
                status: MutationStatus::Missing,
                changed: false,
                message: String::from("not present"),
                record: None,
            }),
            HostProbe::Stale(reason) => Err(HostMutationsError::Stale {
                id,
                message: reason,
            }),
        }
    }

    /// Verifies the live status of `spec` without writing the manifest.
    ///
    /// # Errors
    ///
    /// Returns [`HostMutationsError::InvalidSpec`] or manifest read errors.
    pub fn status_of(&self, spec: &MutationSpec) -> Result<MutationStatus, HostMutationsError> {
        spec.validate().map_err(HostMutationsError::InvalidSpec)?;
        let manifest = self.load_manifest()?;
        let id = spec.id();
        let record = manifest.get_record(&id);
        let probe = match record {
            Some(record) => self.runner.probe(&record.spec, Some(record)),
            None => self.runner.probe(spec, None),
        };
        let journal_failed = record.is_none() && manifest.latest_journal_failed(&id);
        Ok(status_from_probe(&probe, record, journal_failed))
    }

    fn views(&self, manifest: &Manifest) -> Vec<MutationView> {
        manifest
            .mutations
            .iter()
            .map(|record| {
                let probe = self.runner.probe(&record.spec, Some(record));
                let status = status_from_probe(&probe, Some(record), false);
                MutationView {
                    id: record.id.clone(),
                    kind: record.spec.kind().to_owned(),
                    target: record.spec.target(),
                    description: record.spec.description(),
                    status,
                    recorded: true,
                    supported: self.runner.supports(&record.spec),
                    applied_at_unix: Some(record.applied_at_unix),
                    fingerprint: record.fingerprint.clone(),
                    previous: record.previous.clone(),
                    last_error: record.last_error.clone(),
                    spec: record.spec.clone(),
                    remove_steps: record.spec.remove_steps(),
                }
            })
            .collect()
    }

    /// Returns live views of every recorded mutation.
    ///
    /// # Errors
    ///
    /// Returns manifest read or validation errors.
    pub fn list(&self) -> Result<Vec<MutationView>, HostMutationsError> {
        let manifest = self.load_manifest()?;
        Ok(self.views(&manifest))
    }

    /// Returns the whole integration status, live views and counts.
    ///
    /// # Errors
    ///
    /// Returns manifest read or validation errors.
    pub fn status(&self) -> Result<HostIntegrationStatus, HostMutationsError> {
        let manifest_path = self.manifest_path();
        let manifest_present = manifest_path.exists();
        let manifest = self.load_manifest()?;
        let mutations = self.views(&manifest);
        let count = |wanted: MutationStatus| {
            mutations
                .iter()
                .filter(|view| view.status == wanted)
                .count()
        };
        Ok(HostIntegrationStatus {
            manifest_path,
            manifest_present,
            applied: count(MutationStatus::Applied),
            present: count(MutationStatus::Present),
            missing: count(MutationStatus::Missing),
            stale: count(MutationStatus::Stale),
            failed: count(MutationStatus::Failed),
            mutations,
            journal: manifest.journal,
        })
    }
}
