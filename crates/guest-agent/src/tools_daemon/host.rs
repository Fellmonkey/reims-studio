//! The daemon's operating-system seam: run a command, own a file, sleep.
//! Production is [`SystemHost`]; tests substitute a recording double, so
//! the whole reconcile pass runs on any host.

use std::path::Path;
use std::time::Duration;

/// Everything the daemon asks of the operating system.
pub trait DaemonHost {
    /// Runs `program args...` and returns its stdout.
    ///
    /// # Errors
    ///
    /// Returns the spawn failure or the non-zero exit's stderr.
    fn run(&mut self, program: &str, args: &[&str]) -> Result<String, String>;

    /// Creates `path` (and parents) owned by `uid:gid`.
    ///
    /// # Errors
    ///
    /// Returns the I/O or ownership failure.
    fn create_dir(&mut self, path: &Path, uid: u32, gid: u32) -> Result<(), String>;

    /// Sets the file mode.
    ///
    /// # Errors
    ///
    /// Returns the I/O failure.
    fn set_mode(&mut self, path: &Path, mode: u32) -> Result<(), String>;

    /// Sets the file ownership.
    ///
    /// # Errors
    ///
    /// Returns the I/O failure.
    fn chown(&mut self, path: &Path, uid: u32, gid: u32) -> Result<(), String>;

    /// Sleeps between passes.
    fn sleep(&mut self, duration: Duration);
}

/// The real host: subprocesses, filesystem metadata, thread sleep.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemHost;

impl DaemonHost for SystemHost {
    fn run(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|error| format!("{program}: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "{program} exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn create_dir(&mut self, path: &Path, uid: u32, gid: u32) -> Result<(), String> {
        std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
        self.chown(path, uid, gid)
    }

    fn set_mode(&mut self, path: &Path, mode: u32) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .map_err(|error| error.to_string())
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Ok(())
        }
    }

    fn chown(&mut self, path: &Path, uid: u32, gid: u32) -> Result<(), String> {
        #[cfg(unix)]
        {
            std::os::unix::fs::chown(path, Some(uid), Some(gid)).map_err(|error| error.to_string())
        }
        #[cfg(not(unix))]
        {
            let _ = (path, uid, gid);
            Ok(())
        }
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}
