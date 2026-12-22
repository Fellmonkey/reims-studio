//! The side-effect executor behind the MCP tools: secret lookup,
//! the [`Executor`] trait, the async job registry, and the
//! production dispatcher-backed implementation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cli_cmd::{CmdOutcome, Flags};

use super::sanitize_audit_token;

/// Where `type_secret` secrets come from: named, never typed into a
/// tool call. The production source is the server process environment;
/// tests substitute a fake through the [`Executor`] override.
pub(crate) trait SecretSource {
    /// The secret configured under `setting`, if any.
    fn secret(&self, setting: &str) -> Option<String>;
}

/// [`SecretSource`] over process environment variables:
/// `REIMS_MCP_SECRET_<SETTING>` with the setting upper-snake-cased
/// (see [`secret_env_name`]). The MCP host supplies these to this
/// server process (e.g. an `env` block in its client config), so the
/// secret never travels as a tool argument, a CLI argument, or an
/// audit-log value.
pub(crate) struct EnvSource;

impl SecretSource for EnvSource {
    fn secret(&self, setting: &str) -> Option<String> {
        std::env::var(secret_env_name(setting)).ok()
    }
}

/// The environment variable holding one setting's secret:
/// `REIMS_MCP_SECRET_` plus the setting uppercased, with every
/// non-ASCII-alphanumeric character folded to `_` (`github-token.v2`
/// becomes `REIMS_MCP_SECRET_GITHUB_TOKEN_V2`).
pub(crate) fn secret_env_name(setting: &str) -> String {
    let sanitized: String = setting
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("REIMS_MCP_SECRET_{sanitized}")
}

/// Longest accepted `type_secret` setting name (characters).
pub(crate) const SECRET_SETTING_MAX_CHARS: usize = 64;

/// Validates one `type_secret` setting name before it is used as an
/// env-var suffix or an audit token: non-empty, at most
/// [`SECRET_SETTING_MAX_CHARS`] characters, and only letters, digits,
/// `_`, `-` or `.` — anything else is a -32602, never a lookup.
pub(crate) fn validate_secret_setting(setting: &str) -> Result<(), String> {
    if setting.trim().is_empty() {
        return Err(String::from("setting must not be empty"));
    }
    if setting.chars().count() > SECRET_SETTING_MAX_CHARS {
        return Err(format!(
            "setting must be at most {SECRET_SETTING_MAX_CHARS} characters"
        ));
    }
    if setting.chars().any(|character| {
        !(character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.'))
    }) {
        return Err(String::from(
            "setting may contain only letters, digits, '_', '-' or '.'",
        ));
    }
    Ok(())
}

/// The audit line for one `type_secret` call: the setting name
/// (sanitized) and the secret's byte length — never the secret.
pub(crate) fn audit_secret_line(setting: &str, vm: &str, len: usize) -> String {
    format!(
        "reims-mcp tool=type_secret vm={vm} setting={} len={len}",
        sanitize_audit_token(setting)
    )
}

/// The side effects behind the MCP tools, abstracted so the protocol
/// layer is testable with a fake. The production implementation runs
/// through [`crate::cli_cmd::dispatch`]; the screenshot goes through
/// the `shot` command and an in-memory downscale.
pub(crate) trait Executor {
    /// Executes one CLI command (`path` + positional `args` + `flags`)
    /// and returns its outcome (code 0 ok, 1 operational failure,
    /// 2 usage).
    fn execute(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> CmdOutcome;

    /// Captures the guest screen for `vm` as raw PNG bytes straight
    /// from the `shot` command (no crop, downscale or re-encode — the
    /// tool layer does those so they stay testable without a VM).
    ///
    /// # Errors
    ///
    /// Returns the capture failure (VM not running, unreadable dump).
    fn capture_png(&self, vm: &str) -> Result<Vec<u8>, String>;

    /// Starts one command as a background job and returns its job id
    /// at once; the command runs on its own thread. Used for the
    /// long-running lifecycle operations (suspend/resume/restart).
    ///
    /// # Errors
    ///
    /// Returns a failure to accept the job (registry full, thread
    /// spawn failure).
    fn start_job(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> Result<String, String>;

    /// Reports one job's state: `running`, or `done`/`failed` with the
    /// command outcome attached.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown job id.
    fn job_status(&self, job_id: &str) -> Result<JobSnapshot, String>;

    /// Resolves a named secret for `type_secret` through the
    /// production [`EnvSource`] (this server process's environment);
    /// fakes override it with their own map. The secret is only ever
    /// handed to `execute` as the internal `type` payload — it is
    /// never a tool argument, never audited, and never echoed back.
    fn secret(&self, setting: &str) -> Option<String> {
        EnvSource.secret(setting)
    }

    /// The portable root every dispatched command runs against.
    /// `session_clone`/`session_delete` resolve the session-marker
    /// file under it: the marker is written/read in the MCP layer,
    /// next to the clone's own `vm.toml`, `<root>/vms/<clone>/`.
    fn portable_root(&self) -> &Path;
}

/// One job's state, as reported by [`Executor::job_status`].
#[derive(Debug, Clone)]
pub(crate) struct JobSnapshot {
    /// `running`, `done` (outcome code 0) or `failed` (any other code).
    pub(crate) status: String,
    /// The finished command's outcome; `None` while running.
    pub(crate) outcome: Option<CmdOutcome>,
}

/// Maximum asynchronous jobs running at once in the production registry:
/// a start past it is refused with an honest error instead of unbounded
/// thread growth in a long-lived server process. Finished jobs do not
/// count against it.
const MAX_JOBS: usize = 64;

/// How many finished jobs stay addressable after completion, oldest
/// dropped first. `job_status` may poll a job after it finished, so its
/// outcome is kept for a bounded retention window ([`MAX_JOBS`] bounds the
/// running jobs, this bounds the finished history) instead of vanishing
/// the moment the job ends.
const FINISHED_JOBS_RETAINED: usize = 64;

/// The production async-job registry: job id → state, plus the spawn
/// helper shared by the production executor (and the gated test fake,
/// which needs the same running→done transition under a channel gate).
#[derive(Debug, Default)]
pub(crate) struct JobRegistry {
    jobs: Mutex<JobTable>,
    seq: AtomicU64,
}

/// One registry table: the live snapshots plus the completion order the
/// retention prunes from.
#[derive(Debug, Default)]
struct JobTable {
    snapshots: HashMap<String, JobSnapshot>,
    /// Finished job ids, oldest first: a finished job stays addressable
    /// until [`FINISHED_JOBS_RETAINED`] newer ones push it out.
    finished: std::collections::VecDeque<String>,
}

impl JobTable {
    /// How many jobs are still running: only they count against
    /// [`MAX_JOBS`].
    fn running(&self) -> usize {
        self.snapshots
            .values()
            .filter(|job| job.status == "running")
            .count()
    }

    /// Drops the oldest finished jobs beyond the retention window;
    /// running jobs are never dropped.
    fn prune_finished(&mut self) {
        while self.finished.len() > FINISHED_JOBS_RETAINED {
            let Some(oldest) = self.finished.pop_front() else {
                break;
            };
            self.snapshots.remove(&oldest);
        }
    }
}

impl JobRegistry {
    pub(crate) fn status(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let jobs = self
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.snapshots
            .get(job_id)
            .cloned()
            .ok_or_else(|| format!("unknown job: {job_id}"))
    }

    /// Registers a running job, spawns `work` on its own thread to fill
    /// in the outcome, and returns the new job id immediately. The
    /// spawned thread records into this same registry.
    pub(crate) fn start<F>(self: &std::sync::Arc<Self>, work: F) -> Result<String, String>
    where
        F: FnOnce() -> CmdOutcome + Send + 'static,
    {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("job-{}-{seq}", std::process::id());
        {
            let mut jobs = self
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if jobs.running() >= MAX_JOBS {
                return Err(format!(
                    "too many jobs in flight ({MAX_JOBS} running); wait for one to finish before starting another"
                ));
            }
            jobs.snapshots.insert(
                job_id.clone(),
                JobSnapshot {
                    status: String::from("running"),
                    outcome: None,
                },
            );
        }
        let registry = std::sync::Arc::clone(self);
        let thread_id = job_id.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            // The guard records a terminal state even when `work`
            // panics: without it the job stayed `running` forever
            // (job_status and await_job would hang on it, and its
            // MAX_JOBS slot would never be freed).
            let guard = JobFinishGuard {
                registry,
                job_id: Some(thread_id),
            };
            let outcome = work();
            guard.finish(outcome);
        });
        if spawned.is_err() {
            let mut jobs = self
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            jobs.snapshots.remove(&job_id);
            return Err(String::from("cannot start the job thread"));
        }
        Ok(job_id)
    }
}

/// Records one job's terminal state exactly once: the normal path calls
/// [`finish`](Self::finish); a panicking worker unwinds into [`Drop`],
/// which records `failed` instead of leaving the job `running`.
struct JobFinishGuard {
    registry: std::sync::Arc<JobRegistry>,
    job_id: Option<String>,
}

impl JobFinishGuard {
    fn finish(mut self, outcome: CmdOutcome) {
        self.record(outcome);
        self.job_id = None;
    }

    fn record(&self, outcome: CmdOutcome) {
        let status = if outcome.code == 0 { "done" } else { "failed" };
        let mut jobs = self
            .registry
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(job_id) = self.job_id.as_ref() else {
            return;
        };
        let Some(record) = jobs.snapshots.get_mut(job_id) else {
            return;
        };
        record.status = String::from(status);
        record.outcome = Some(outcome);
        jobs.finished.push_back(job_id.clone());
        jobs.prune_finished();
    }
}

impl Drop for JobFinishGuard {
    fn drop(&mut self) {
        if self.job_id.is_some() {
            self.record(CmdOutcome::fail("the job thread panicked"));
        }
    }
}

/// Production [`Executor`]: every command dispatches against the
/// portable root through the pipe-first CLI dispatcher; async jobs run
/// the same dispatch on a spawned thread into the shared registry.
pub(crate) struct ProdExecutor {
    root: PathBuf,
    jobs: std::sync::Arc<JobRegistry>,
}

impl ProdExecutor {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            jobs: std::sync::Arc::new(JobRegistry::default()),
        }
    }
}

/// A private, uniquely named directory for one screenshot capture.
///
/// The old `%TEMP%\reims-mcp-shot-<pid>-<seq>.png` file name was
/// predictable: a local process could pre-create a symlink there and have
/// guest pixels overwrite an arbitrary file. `create_dir` is atomic (it
/// fails when the name exists, symlink or not) and the directory is `0700`
/// on Unix; the Windows temp directory is already per-user.
fn screenshot_temp_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let candidate = base.join(format!(
            "reims-mcp-shot-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(0o700);
            builder
        };
        #[cfg(not(unix))]
        let builder = std::fs::DirBuilder::new();
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("cannot create the screenshot temp dir: {error}"));
            }
        }
    }
    Err(String::from("cannot create a unique screenshot temp dir"))
}

impl Executor for ProdExecutor {
    fn execute(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> CmdOutcome {
        let path: Vec<String> = path.iter().map(|part| (*part).to_owned()).collect();
        crate::cli_cmd::dispatch(&self.root, &path, &args, flags)
    }

    fn capture_png(&self, vm: &str) -> Result<Vec<u8>, String> {
        let directory = screenshot_temp_dir()?;
        let tmp = directory.join("shot.png");
        let outcome = self.execute(
            &["shot"],
            vec![tmp.to_string_lossy().into_owned()],
            &Flags {
                vm: Some(vm.to_owned()),
                ..Flags::default()
            },
        );
        if outcome.code != 0 {
            let _ = std::fs::remove_dir_all(&directory);
            return Err(outcome.human);
        }
        let read = std::fs::read(&tmp);
        let _ = std::fs::remove_dir_all(&directory);
        read.map_err(|error| format!("cannot read screenshot: {error}"))
    }

    fn start_job(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> Result<String, String> {
        let root = self.root.clone();
        let path: Vec<String> = path.iter().map(|part| (*part).to_owned()).collect();
        let flags = flags.clone();
        self.jobs
            .start(move || crate::cli_cmd::dispatch(&root, &path, &args, &flags))
    }

    fn job_status(&self, job_id: &str) -> Result<JobSnapshot, String> {
        self.jobs.status(job_id)
    }

    fn portable_root(&self) -> &Path {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        FINISHED_JOBS_RETAINED, JobRegistry, JobSnapshot, JobTable, MAX_JOBS, screenshot_temp_dir,
    };
    use crate::cli_cmd::CmdOutcome;

    fn snapshot(status: &str) -> JobSnapshot {
        JobSnapshot {
            status: status.to_owned(),
            outcome: None,
        }
    }

    /// Finished jobs stay addressable after a prune: it drops the oldest
    /// ones beyond the retention window, never a running job, and running
    /// jobs are what the MAX_JOBS cap counts.
    #[test]
    fn finished_jobs_are_retained_fifo_up_to_the_retention_window() {
        let mut jobs = JobTable::default();
        jobs.snapshots
            .insert(String::from("running"), snapshot("running"));
        for index in 0..FINISHED_JOBS_RETAINED {
            let id = format!("done-{index}");
            jobs.snapshots.insert(id.clone(), snapshot("done"));
            jobs.finished.push_back(id);
        }
        jobs.snapshots
            .insert(String::from("newest"), snapshot("done"));
        jobs.finished.push_back(String::from("newest"));
        assert_eq!(jobs.running(), 1);

        jobs.prune_finished();

        assert_eq!(jobs.finished.len(), FINISHED_JOBS_RETAINED);
        assert!(
            jobs.snapshots.contains_key("running"),
            "a running job is never pruned"
        );
        assert!(
            !jobs.snapshots.contains_key("done-0"),
            "the oldest finished job is dropped first"
        );
        assert!(
            jobs.snapshots.contains_key("newest"),
            "the newest finished job stays addressable"
        );
        assert!(
            jobs.snapshots
                .contains_key(&format!("done-{}", FINISHED_JOBS_RETAINED - 1)),
            "everything inside the retention window stays addressable"
        );
    }

    /// A panicking worker unwinds into the guard: the job is recorded
    /// `failed` (so job_status does not hang on `running` forever) and its
    /// slot is released.
    #[test]
    fn a_panicking_job_is_recorded_failed_instead_of_staying_running() {
        let registry = std::sync::Arc::new(JobRegistry::default());
        let job_id = registry
            .start(|| panic!("intentional worker panic"))
            .expect("job starts");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = registry.status(&job_id).expect("job exists");
            if status.status != "running" {
                assert_eq!(status.status, "failed");
                let outcome = status
                    .outcome
                    .expect("a terminal record carries its outcome");
                assert_eq!(outcome.code, 1);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the job stayed running after its thread panicked"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// With the registry full of finished jobs, a new start succeeds (only
    /// running jobs count against the cap) and the earlier finished ones
    /// stay addressable.
    #[test]
    fn a_registry_full_of_finished_jobs_accepts_a_new_job() {
        let registry = std::sync::Arc::new(JobRegistry::default());
        let ids: Vec<String> = (0..MAX_JOBS)
            .map(|_| {
                registry
                    .start(|| CmdOutcome::ok(serde_json::Value::Null, String::new()))
                    .expect("job starts")
            })
            .collect();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if ids
                .iter()
                .all(|id| registry.status(id).is_ok_and(|job| job.status != "running"))
            {
                break;
            }
            assert!(Instant::now() < deadline, "jobs never finished");
            std::thread::sleep(Duration::from_millis(10));
        }
        registry
            .start(|| CmdOutcome::ok(serde_json::Value::Null, String::new()))
            .expect("finished jobs do not count against the cap, so a new job fits");
        assert!(
            registry.status(&ids[0]).is_ok(),
            "a finished job stays addressable instead of vanishing at the cap"
        );
    }

    /// The screenshot directory is unique per capture (no predictable name
    /// to pre-create) and private.
    #[test]
    fn screenshot_temp_dirs_are_unique_and_private() {
        let first = screenshot_temp_dir().expect("first dir");
        let second = screenshot_temp_dir().expect("second dir");
        assert_ne!(first, second, "each capture gets its own directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mode = std::fs::metadata(&first).expect("dir").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "the screenshot dir is private");
        }
        std::fs::remove_dir_all(&first).expect("cleanup first");
        std::fs::remove_dir_all(&second).expect("cleanup second");
    }
}
