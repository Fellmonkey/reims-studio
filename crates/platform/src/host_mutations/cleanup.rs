//! Reverse-order cleanup planning and execution for manifest-owned mutations.

use super::HostMutations;
use super::manager::{journal_entry, status_from_probe};
use super::manifest::Manifest;
use super::types::{
    CleanupEntryResult, CleanupItem, CleanupItemOutcome, CleanupPlan, CleanupReport,
    HostMutationRecord, HostMutationsError, HostProbe, MutationStatus, RevertMode, RunnerError,
};

fn cleanup_item(
    record: &HostMutationRecord,
    status: MutationStatus,
    supported: bool,
    will_remove: bool,
    steps: Vec<String>,
    note: Option<String>,
) -> CleanupItem {
    CleanupItem {
        id: record.id.clone(),
        kind: record.spec.kind().to_owned(),
        target: record.spec.target(),
        description: record.spec.description(),
        status,
        supported,
        will_remove,
        steps,
        note,
    }
}

fn skip_note_present() -> String {
    String::from("target is present but not owned by the recorded mutation")
}

impl HostMutations {
    /// Plans reverse-order cleanup of every recorded mutation without writing
    /// the manifest or running commands.
    ///
    /// # Errors
    ///
    /// Returns manifest read or validation errors.
    pub fn cleanup_plan(&self) -> Result<CleanupPlan, HostMutationsError> {
        let manifest = Manifest::load(&self.manifest_path())?;
        let mut items = Vec::new();
        let mut removable = 0usize;
        let mut skipped = 0usize;
        for record in manifest.mutations.iter().rev() {
            let supported = self.runner.supports(&record.spec);
            let probe = self.runner.probe(&record.spec, Some(record));
            let status = status_from_probe(&probe, Some(record), false);
            let (will_remove, steps, note) = if !supported {
                (
                    false,
                    Vec::new(),
                    Some(String::from("maintained by another host platform")),
                )
            } else {
                match &probe {
                    HostProbe::Owned | HostProbe::Absent => {
                        (true, record.spec.remove_steps(), None)
                    }
                    HostProbe::Stale(reason) => (false, Vec::new(), Some(reason.clone())),
                    HostProbe::Present => (false, Vec::new(), Some(skip_note_present())),
                }
            };
            if will_remove {
                removable += 1;
            } else {
                skipped += 1;
            }
            items.push(cleanup_item(
                record,
                status,
                supported,
                will_remove,
                steps,
                note,
            ));
        }
        Ok(CleanupPlan {
            manifest_path: self.manifest_path(),
            items,
            removable,
            skipped,
        })
    }

    /// Removes every manifest-owned mutation in reverse order, persisting the
    /// manifest after each entry transition so partial cleanup is crash-safe.
    ///
    /// Unsupported entries and targets that changed outside the launcher are
    /// skipped and kept untouched.
    ///
    /// # Errors
    ///
    /// Returns manifest read, validation or write errors.
    pub fn cleanup(&self) -> Result<CleanupReport, HostMutationsError> {
        let _lock = self.lock_manifest()?;
        let manifest_path = self.manifest_path();
        let mut manifest = Manifest::load(&manifest_path)?;
        let ordered: Vec<HostMutationRecord> = manifest.mutations.iter().rev().cloned().collect();
        let mut results = Vec::new();
        let mut removed = 0usize;
        let mut already_absent = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        for record in ordered {
            let supported = self.runner.supports(&record.spec);
            let probe = self.runner.probe(&record.spec, Some(&record));
            let status = status_from_probe(&probe, Some(&record), false);
            if !supported {
                let detail = String::from("maintained by another host platform");
                let item = cleanup_item(
                    &record,
                    status,
                    false,
                    false,
                    Vec::new(),
                    Some(detail.clone()),
                );
                skipped += 1;
                results.push(CleanupEntryResult {
                    item,
                    outcome: CleanupItemOutcome::Skipped,
                    detail,
                });
                continue;
            }
            match probe {
                HostProbe::Stale(reason) => {
                    let item = cleanup_item(
                        &record,
                        status,
                        true,
                        false,
                        Vec::new(),
                        Some(reason.clone()),
                    );
                    skipped += 1;
                    results.push(CleanupEntryResult {
                        item,
                        outcome: CleanupItemOutcome::Skipped,
                        detail: reason,
                    });
                }
                HostProbe::Present => {
                    let detail = skip_note_present();
                    let item = cleanup_item(
                        &record,
                        status,
                        true,
                        false,
                        Vec::new(),
                        Some(detail.clone()),
                    );
                    skipped += 1;
                    results.push(CleanupEntryResult {
                        item,
                        outcome: CleanupItemOutcome::Skipped,
                        detail,
                    });
                }
                HostProbe::Absent => {
                    // Composed mutations can have residual owned state (a
                    // group membership, a persistence file, an attached
                    // uplink) while the primary probe is absent; run the
                    // idempotent revert before considering the entry gone.
                    let item = cleanup_item(
                        &record,
                        status,
                        true,
                        true,
                        record.spec.remove_steps(),
                        None,
                    );
                    match self
                        .runner
                        .revert(&record.spec, Some(&record), RevertMode::Cleanup)
                    {
                        Ok(()) => {
                            manifest.remove_record(&record.id);
                            manifest.push_journal(journal_entry(
                                "cleanup",
                                &record.id,
                                true,
                                "already absent",
                            ));
                            manifest.save(&manifest_path)?;
                            already_absent += 1;
                            results.push(CleanupEntryResult {
                                item,
                                outcome: CleanupItemOutcome::AlreadyAbsent,
                                detail: String::from("already absent"),
                            });
                        }
                        Err(RunnerError(message)) => {
                            if let Some(stored) = manifest.get_record_mut(&record.id) {
                                stored.last_error = Some(message.clone());
                            }
                            manifest.push_journal(journal_entry(
                                "cleanup",
                                &record.id,
                                false,
                                message.clone(),
                            ));
                            manifest.save(&manifest_path)?;
                            failed += 1;
                            results.push(CleanupEntryResult {
                                item,
                                outcome: CleanupItemOutcome::Failed,
                                detail: message,
                            });
                        }
                    }
                }
                HostProbe::Owned => {
                    let item = cleanup_item(
                        &record,
                        status,
                        true,
                        true,
                        record.spec.remove_steps(),
                        None,
                    );
                    match self
                        .runner
                        .revert(&record.spec, Some(&record), RevertMode::Cleanup)
                    {
                        Ok(()) => {
                            manifest.remove_record(&record.id);
                            manifest.push_journal(journal_entry(
                                "cleanup", &record.id, true, "removed",
                            ));
                            manifest.save(&manifest_path)?;
                            removed += 1;
                            results.push(CleanupEntryResult {
                                item,
                                outcome: CleanupItemOutcome::Removed,
                                detail: String::from("removed"),
                            });
                        }
                        Err(RunnerError(message)) => {
                            if let Some(stored) = manifest.get_record_mut(&record.id) {
                                stored.last_error = Some(message.clone());
                            }
                            manifest.push_journal(journal_entry(
                                "cleanup",
                                &record.id,
                                false,
                                message.clone(),
                            ));
                            manifest.save(&manifest_path)?;
                            failed += 1;
                            results.push(CleanupEntryResult {
                                item,
                                outcome: CleanupItemOutcome::Failed,
                                detail: message,
                            });
                        }
                    }
                }
            }
        }
        let remaining = manifest.mutations.len();
        Ok(CleanupReport {
            manifest_path,
            results,
            removed,
            already_absent,
            skipped,
            failed,
            remaining,
        })
    }
}
