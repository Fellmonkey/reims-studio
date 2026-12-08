//! Staging a downloaded update and the detached install helpers.
//!
//! Installing never overwrites the running binary directly: the downloaded
//! file is staged as `<exe>.new`, a small helper script waits for this
//! process to exit, moves the staged file over the executable and relaunches
//! it. The caller quits through the normal exit message after staging, so
//! the helper is what performs the final swap.

use std::path::{Path, PathBuf};
#[cfg(any(windows, target_os = "linux"))]
use std::process::Command;

/// Cache folder holding update downloads, scripts and the Linux extract.
pub(crate) fn cache_update_dir(root: &Path) -> PathBuf {
    root.join("cache").join("update")
}

/// Path the downloaded binary is staged at, next to `current_exe`.
pub(crate) fn staged_path(current_exe: &Path) -> PathBuf {
    let mut staged = current_exe.as_os_str().to_owned();
    staged.push(".new");
    PathBuf::from(staged)
}

/// Single-quotes a path for PowerShell (`'@'` doubling escapes a quote).
#[cfg(any(windows, test))]
pub(super) fn ps_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// Single-quotes a path for `sh`; delegates to the canonical
/// [`crate::args::shell_quote_str`] via the displayed path.
#[cfg(any(target_os = "linux", test))]
pub(super) fn sh_quote(path: &Path) -> String {
    crate::args::shell_quote_str(&path.display().to_string())
}

/// PowerShell helper run after the launcher exits: wait for `pid`, move the
/// staged executable over the current one, relaunch it, delete itself.
#[cfg(any(windows, test))]
pub(crate) fn windows_install_script(pid: u32, staged: &Path, current_exe: &Path) -> String {
    let parent = current_exe.parent().unwrap_or_else(|| Path::new("."));
    format!(
        "$ErrorActionPreference = 'Continue'\n\
         Wait-Process -Id {pid} -ErrorAction SilentlyContinue\n\
         for ($i = 0; $i -lt 20; $i++) {{\n\
         \x20   try {{ Move-Item -Force -LiteralPath {staged} -Destination {exe} -ErrorAction Stop; break }} catch {{ Start-Sleep -Milliseconds 250 }}\n\
         }}\n\
         Start-Process -FilePath {exe} -WorkingDirectory {parent}\n\
         Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\n",
        staged = ps_quote(staged),
        exe = ps_quote(current_exe),
        parent = ps_quote(parent),
    )
}

/// Shell helper run after the launcher exits: wait for `pid`, move the
/// staged binary over the current one, delete itself and relaunch detached.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_install_script(pid: u32, staged: &Path, current_exe: &Path) -> String {
    format!(
        "#!/bin/sh\n\
         while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
         mv -f -- {staged} {exe}\n\
         rm -f -- \"$0\"\n\
         nohup {exe} >/dev/null 2>&1 &\n",
        staged = sh_quote(staged),
        exe = sh_quote(current_exe),
    )
}

/// Finds the launcher binary inside an extracted Linux update archive.
///
/// Prefers a file named exactly `reims-studio`, then any file whose name
/// starts with `reims-studio` that is not the archive or a checksum file.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn find_update_binary(dir: &Path) -> Option<PathBuf> {
    let mut exact: Option<PathBuf> = None;
    let mut prefixed: Option<PathBuf> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).ok()?;
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name == "reims-studio" && exact.is_none() {
                exact = Some(path.clone());
            } else if name.starts_with("reims-studio")
                && !name.ends_with(".tar.gz")
                && !name.starts_with("SHA256SUMS")
                && prefixed.is_none()
            {
                prefixed = Some(path.clone());
            }
        }
    }
    exact.or(prefixed)
}

/// Stages the downloaded update and spawns the detached install helper.
///
/// Returns the helper script path. The caller quits right after this
/// returns; the helper waits for that exit before swapping the binary.
///
/// # Errors
///
/// Returns a staging, extraction, script or spawn failure.
pub(crate) fn prepare_install(downloaded: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    match std::env::consts::OS {
        "windows" => prepare_install_windows(downloaded, cache_dir),
        "linux" => prepare_install_linux(downloaded, cache_dir),
        os => Err(format!("autoupdate install is not supported on {os}")),
    }
}

/// Windows staging: copy the exe to `<exe>.new` and spawn PowerShell hidden.
#[cfg(windows)]
fn prepare_install_windows(downloaded: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let staged = staged_path(&current_exe);
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(downloaded, &staged).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let script = cache_dir.join("reims-studio-update.ps1");
    std::fs::write(
        &script,
        windows_install_script(std::process::id(), &staged, &current_exe),
    )
    .map_err(|error| error.to_string())?;
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::host_setup::no_console_window(&mut command);
    command
        .spawn()
        .map_err(|error| format!("cannot start the update helper: {error}"))?;
    Ok(script)
}

/// Non-Windows fallback for the Windows helper (unreachable via `OS` match).
#[cfg(not(windows))]
fn prepare_install_windows(_downloaded: &Path, _cache_dir: &Path) -> Result<PathBuf, String> {
    Err(String::from("the Windows updater only runs on Windows"))
}

/// Linux staging: unpack the tarball with the system `tar`, copy the single
/// `reims-studio` binary to `<exe>.new` and write the shell helper. Returns
/// `(staged binary, helper script)`, both executable; spawning the helper
/// stays in [`prepare_install_linux`].
#[cfg(target_os = "linux")]
fn stage_linux_update(
    downloaded: &Path,
    cache_dir: &Path,
    current_exe: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    use std::os::unix::fs::PermissionsExt;

    let staged = staged_path(current_exe);
    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let extract_dir = cache_dir.join("extract");
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir).map_err(|error| error.to_string())?;
    let output = Command::new("tar")
        .args(["-xzf"])
        .arg(downloaded)
        .arg("-C")
        .arg(&extract_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("cannot run tar to unpack the update: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot unpack the Linux update: {}",
            crate::output::stderr(&output)
        ));
    }
    let binary = find_update_binary(&extract_dir)
        .ok_or_else(|| String::from("the Linux update archive has no reims-studio binary"))?;
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(&binary, &staged).map_err(|error| error.to_string())?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    let script = cache_dir.join("reims-studio-update.sh");
    std::fs::write(
        &script,
        linux_install_script(std::process::id(), &staged, current_exe),
    )
    .map_err(|error| error.to_string())?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    Ok((staged, script))
}

/// Linux staging: stage the update and spawn the shell helper detached.
#[cfg(target_os = "linux")]
fn prepare_install_linux(downloaded: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let (_staged, script) = stage_linux_update(downloaded, cache_dir, &current_exe)?;
    Command::new("sh")
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start the update helper: {error}"))?;
    Ok(script)
}

/// Non-Linux fallback for the Linux helper (unreachable via `OS` match).
#[cfg(not(target_os = "linux"))]
fn prepare_install_linux(_downloaded: &Path, _cache_dir: &Path) -> Result<PathBuf, String> {
    Err(String::from("the Linux updater only runs on Linux"))
}

#[cfg(test)]
mod tests {
    /// The staging half unpacks a release tarball, stages the launcher as
    /// `<exe>.new` and writes the helper script naming that path. Needs a
    /// real `tar`, so it is Linux-only (the update path itself is).
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_update_stages_the_binary_and_writes_the_helper_script() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let payload = b"fake launcher binary";
        let archive_dir = root.join("archive").join("reims-studio-linux-x64");
        std::fs::create_dir_all(&archive_dir).expect("archive dir");
        std::fs::write(archive_dir.join("reims-studio"), payload).expect("payload");
        std::fs::write(archive_dir.join("SHA256SUMS"), b"unused").expect("checksum");
        let tarball = root.join("reims-studio-linux-x64.tar.gz");
        let status = Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(root.join("archive"))
            .arg("reims-studio-linux-x64")
            .status()
            .expect("run tar");
        assert!(status.success(), "tar creates the fixture archive");

        let install_dir = root.join("install");
        std::fs::create_dir_all(&install_dir).expect("install dir");
        let current_exe = install_dir.join("reims-studio");
        std::fs::write(&current_exe, b"old binary").expect("old exe");
        let cache = root.join("cache");

        let (staged, script) =
            super::stage_linux_update(&tarball, &cache, &current_exe).expect("staged update");
        assert_eq!(staged, install_dir.join("reims-studio.new"));
        assert_eq!(std::fs::read(&staged).expect("staged binary"), payload);
        let mode = std::fs::metadata(&staged)
            .expect("staged meta")
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "staged binary is executable");

        assert_eq!(script, cache.join("reims-studio-update.sh"));
        let text = std::fs::read_to_string(&script).expect("script text");
        assert_eq!(
            text,
            super::linux_install_script(std::process::id(), &staged, &current_exe)
        );
        assert!(text.contains("mv -f --"), "{text}");
        assert!(text.contains("reims-studio.new"), "{text}");
    }
}
