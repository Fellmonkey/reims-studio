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

/// Maximum asynchronous jobs kept in the production registry; older
/// finished jobs stay addressable until this many accumulate, then a
/// new start is refused with an honest error instead of unbounded
/// growth in a long-lived server process.
const MAX_JOBS: usize = 64;

/// The production async-job registry: job id → state, plus the spawn
/// helper shared by the production executor (and the gated test fake,
/// which needs the same running→done transition under a channel gate).
#[derive(Debug, Default)]
pub(crate) struct JobRegistry {
    jobs: Mutex<HashMap<String, JobSnapshot>>,
    seq: AtomicU64,
}

impl JobRegistry {
    pub(crate) fn status(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let jobs = self
            .jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.get(job_id)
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
            if jobs.len() >= MAX_JOBS {
                return Err(format!(
                    "too many jobs in flight ({MAX_JOBS} kept); wait for one to finish before starting another"
                ));
            }
            jobs.insert(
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
            let outcome = work();
            let status = if outcome.code == 0 { "done" } else { "failed" };
            let mut jobs = registry
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(record) = jobs.get_mut(&thread_id) {
                record.status = String::from(status);
                record.outcome = Some(outcome);
            }
        });
        if spawned.is_err() {
            let mut jobs = self
                .jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            jobs.remove(&job_id);
            return Err(String::from("cannot start the job thread"));
        }
        Ok(job_id)
    }
}

/// Production [`Executor`]: every command dispatches against the
/// portable root through the pipe-first CLI dispatcher; async jobs run
/// the same dispatch on a spawned thread into the shared registry.
pub(crate) struct ProdExecutor {
    root: PathBuf,
    shot_seq: AtomicU64,
    jobs: std::sync::Arc<JobRegistry>,
}

impl ProdExecutor {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            shot_seq: AtomicU64::new(0),
            jobs: std::sync::Arc::new(JobRegistry::default()),
        }
    }
}

impl Executor for ProdExecutor {
    fn execute(&self, path: &[&str], args: Vec<String>, flags: &Flags) -> CmdOutcome {
        let path: Vec<String> = path.iter().map(|part| (*part).to_owned()).collect();
        crate::cli_cmd::dispatch(&self.root, &path, &args, flags)
    }

    fn capture_png(&self, vm: &str) -> Result<Vec<u8>, String> {
        let seq = self.shot_seq.fetch_add(1, Ordering::Relaxed);
        let tmp =
            std::env::temp_dir().join(format!("reims-mcp-shot-{}-{seq}.png", std::process::id()));
        let outcome = self.execute(
            &["shot"],
            vec![tmp.to_string_lossy().into_owned()],
            &Flags {
                vm: Some(vm.to_owned()),
                ..Flags::default()
            },
        );
        if outcome.code != 0 {
            let _ = std::fs::remove_file(&tmp);
            return Err(outcome.human);
        }
        let read = std::fs::read(&tmp);
        let _ = std::fs::remove_file(&tmp);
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
