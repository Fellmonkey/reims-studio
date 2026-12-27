//! User-channel `install` for staged `.dmg` and `.app` payloads.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::apps::backend::BackendConfig;
use crate::apps::core_backend::{
    CoreBackend, bundle_archs, clean, read_info_plist, scan_user_bundles, sha256_file,
    valid_executable_name,
};
use crate::apps::macho::{guest_arch, has_x86_64};
use crate::apps::platform::{CommandOutcome, Platform, TrashFailure};
use crate::apps::plist::parse_mount_point;
use crate::apps::protocol::{
    ErrorCode, GuestError, InstallArgs, InstallKind, MAX_BUNDLE_BYTES, MAX_PATH_BYTES,
    sanitize_text,
};
use crate::apps::staging::{StagedKind, parse_inbox_path, validate_staged};

pub(crate) struct SourceApp {
    pub(crate) bundle: String,
    pub(crate) name: String,
    pub(crate) version: Option<String>,
    pub(crate) arch: Vec<String>,
}

fn hash_mismatch(expected: &str, actual: &str) -> GuestError {
    GuestError::new(ErrorCode::HashMismatch, "staged file hash does not match")
        .with_detail(json!({"expected": expected, "actual": actual}))
}

fn stage_failure(stage: &str, outcome: &CommandOutcome) -> GuestError {
    if outcome.timed_out {
        return GuestError::new(ErrorCode::Timeout, "guest operation timed out")
            .with_detail(json!({"stage": stage}));
    }
    let mut detail = json!({"stage": stage});
    if let Some(code) = outcome.code
        && let Some(object) = detail.as_object_mut()
    {
        object.insert(String::from("exit"), json!(code));
    }
    GuestError::new(ErrorCode::Failed, "guest operation failed").with_detail(detail)
}

fn invalid_bundle(reason: &str) -> GuestError {
    GuestError::new(ErrorCode::InvalidBundle, "application bundle is invalid")
        .with_detail(json!({"reason": sanitize_text(reason, 200)}))
}

pub(crate) fn validate_source_bundle(
    platform: &dyn Platform,
    config: &BackendConfig,
    app_dir: &Path,
) -> Result<SourceApp, GuestError> {
    let info = read_info_plist(platform, config, app_dir)
        .ok_or_else(|| invalid_bundle("missing or unreadable Info.plist"))?;
    let bundle = clean(&info.bundle, MAX_BUNDLE_BYTES);
    if bundle.is_empty() {
        return Err(invalid_bundle("missing CFBundleIdentifier"));
    }
    let executable = info.executable.as_deref().unwrap_or_default();
    if !valid_executable_name(executable) {
        return Err(invalid_bundle("missing CFBundleExecutable"));
    }
    let arch = bundle_archs(platform, config, app_dir, &info);
    if arch.is_empty() {
        return Err(invalid_bundle("unreadable Mach-O executable header"));
    }
    if !has_x86_64(&arch) {
        let message = format!(
            "application only supports {}; this guest is {}",
            arch.join(", "),
            guest_arch()
        );
        return Err(GuestError::new(ErrorCode::UnsupportedArch, message)
            .with_detail(json!({"arch": arch, "guest_arch": guest_arch()})));
    }
    let stem = app_dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("App")
        .strip_suffix(".app")
        .unwrap_or("App");
    let mut name = info
        .name
        .as_deref()
        .map(|value| clean(value, MAX_BUNDLE_BYTES))
        .unwrap_or_default();
    if name.is_empty() {
        name = clean(stem, MAX_BUNDLE_BYTES);
    }
    if name.is_empty() {
        name = String::from("App");
    }
    let version = info
        .version
        .as_deref()
        .map(|value| clean(value, MAX_BUNDLE_BYTES))
        .filter(|value| !value.is_empty());
    Ok(SourceApp {
        bundle,
        name,
        version,
        arch,
    })
}

impl CoreBackend {
    pub(crate) fn install(&self, args: &InstallArgs) -> Result<Value, GuestError> {
        if args.kind == InstallKind::Pkg {
            return Err(GuestError::helper_unavailable());
        }
        let _guard = self
            .acquire_busy()
            .ok_or_else(|| GuestError::busy("install"))?;
        let rel = parse_inbox_path(&args.path).map_err(|_| GuestError::invalid_path(&args.path))?;
        let staged_kind = match args.kind {
            InstallKind::Dmg => StagedKind::Dmg,
            InstallKind::App => StagedKind::App,
            InstallKind::Pkg => return Err(GuestError::helper_unavailable()),
        };
        let staged = validate_staged(&self.config.share_root, &rel, staged_kind)?;
        match args.kind {
            InstallKind::Dmg => {
                let actual =
                    sha256_file(&staged).map_err(|_| GuestError::invalid_path(&args.path))?;
                if actual != args.sha256 {
                    return Err(hash_mismatch(&args.sha256, &actual));
                }
                self.install_from_dmg(&staged, args.replace)
            }
            InstallKind::App => {
                let source = validate_source_bundle(self.platform.as_ref(), &self.config, &staged)?;
                self.install_copy(&staged, &source, args.replace)
            }
            InstallKind::Pkg => Err(GuestError::helper_unavailable()),
        }
    }

    fn install_from_dmg(&self, image: &Path, replace: bool) -> Result<Value, GuestError> {
        let image_string = image.to_string_lossy().into_owned();
        let attach = self.platform.run(
            &self.config.hdiutil,
            &[
                "attach",
                "-nobrowse",
                "-readonly",
                "-noautoopen",
                "-plist",
                &image_string,
            ],
            60_000,
        );
        if !attach.success() {
            return Err(stage_failure("attach", &attach));
        }
        let Some(mount) = parse_mount_point(&attach.stdout) else {
            return Err(GuestError::new(
                ErrorCode::Failed,
                "disk image did not report a mount point",
            )
            .with_detail(json!({"stage": "attach"})));
        };
        let mount_path = PathBuf::from(&mount);
        let result = if !mount_path.is_absolute() || !mount_path.is_dir() {
            Err(
                GuestError::new(ErrorCode::Failed, "disk image mount point is invalid")
                    .with_detail(json!({"stage": "attach"})),
            )
        } else {
            self.install_from_mounted_image(&mount_path, replace)
        };
        let _ = self
            .platform
            .run(&self.config.hdiutil, &["detach", &mount, "-force"], 30_000);
        result
    }

    fn install_from_mounted_image(&self, mount: &Path, replace: bool) -> Result<Value, GuestError> {
        let entries = std::fs::read_dir(mount).map_err(|_| {
            GuestError::new(ErrorCode::Failed, "could not read the disk image")
                .with_detail(json!({"stage": "scan"}))
        })?;
        let mut apps = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".app") || name.len() <= 4 || name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() && !meta.file_type().is_symlink() {
                apps.push(path);
            }
        }
        apps.sort();
        if apps.len() != 1 {
            return Err(invalid_bundle(
                "disk image must contain exactly one .app bundle at its root",
            ));
        }
        let app = &apps[0];
        let source = validate_source_bundle(self.platform.as_ref(), &self.config, app)?;
        self.install_copy(app, &source, replace)
    }

    fn install_copy(
        &self,
        source_path: &Path,
        source: &SourceApp,
        replace: bool,
    ) -> Result<Value, GuestError> {
        let target_root = self.choose_install_root()?;
        let Some(file_name) = source_path.file_name().and_then(|name| name.to_str()) else {
            return Err(invalid_bundle("bundle name is invalid"));
        };
        if !file_name.ends_with(".app")
            || file_name.len() <= 4
            || !crate::apps::staging::safe_single_name(file_name)
        {
            return Err(invalid_bundle("bundle name is invalid"));
        }
        let target = target_root.join(file_name);
        let target_string = clean(&target.to_string_lossy(), MAX_PATH_BYTES);
        let mut conflicts: Vec<PathBuf> = scan_user_bundles(self.platform.as_ref(), &self.config)
            .into_iter()
            .filter(|app| {
                (app.bundle == source.bundle && !source.bundle.is_empty()) || app.path == target
            })
            .map(|app| app.path)
            .collect();
        if std::fs::symlink_metadata(&target).is_ok() && !conflicts.contains(&target) {
            conflicts.push(target.clone());
        }
        if !conflicts.is_empty() && !replace {
            let first = clean(&conflicts[0].to_string_lossy(), MAX_PATH_BYTES);
            return Err(GuestError::new(
                ErrorCode::AlreadyExists,
                "an application with the same identifier or name is already installed",
            )
            .with_detail(json!({"path": first})));
        }
        for conflict in &conflicts {
            match self.platform.trash_item(conflict) {
                Ok(()) => {}
                Err(TrashFailure::PermissionDenied) => {
                    return Err(GuestError::new(
                        ErrorCode::NeedsElevation,
                        "replacing the application is not permitted",
                    )
                    .with_detail(json!({
                        "reason": "permission_denied",
                        "path": clean(&conflict.to_string_lossy(), MAX_PATH_BYTES),
                    })));
                }
                Err(TrashFailure::Failed(_)) => {
                    return Err(GuestError::new(
                        ErrorCode::Failed,
                        "could not move the existing application to the Trash",
                    )
                    .with_detail(json!({"stage": "replace"})));
                }
            }
        }
        let source_string = source_path.to_string_lossy().into_owned();
        let copy = self.platform.run(
            &self.config.ditto,
            &[&source_string, target_string.as_str()],
            120_000,
        );
        if !copy.success() {
            if target.exists() {
                let _ = std::fs::remove_dir_all(&target);
            }
            return Err(stage_failure("copy", &copy));
        }
        let _ = self.platform.run(
            &self.config.xattr,
            &["-dr", "com.apple.quarantine", &target_string],
            15_000,
        );
        let verify = self.platform.run(
            &self.config.codesign,
            &["--verify", "--deep", "--strict", &target_string],
            30_000,
        );
        if !verify.success() {
            let _ = self.platform.run(
                &self.config.codesign,
                &["--force", "--deep", "--sign", "-", &target_string],
                60_000,
            );
        }
        let _ = self
            .platform
            .run(&self.config.lsregister, &["-f", &target_string], 10_000);
        Ok(json!({
            "bundle": source.bundle,
            "name": source.name,
            "installed_path": target_string,
            "version": source.version,
            "arch": source.arch,
            "replaced": !conflicts.is_empty(),
        }))
    }

    fn choose_install_root(&self) -> Result<PathBuf, GuestError> {
        if self.platform.dir_writable(&self.config.applications_dir) {
            return Ok(self.config.applications_dir.clone());
        }
        if std::fs::create_dir_all(&self.config.user_applications_dir).is_ok()
            && self
                .platform
                .dir_writable(&self.config.user_applications_dir)
        {
            return Ok(self.config.user_applications_dir.clone());
        }
        Err(GuestError::new(
            ErrorCode::NeedsElevation,
            "writing to the applications folders is not permitted",
        )
        .with_detail(json!({
            "reason": "permission_denied",
            "path": clean(&self.config.applications_dir.to_string_lossy(), MAX_PATH_BYTES),
        })))
    }
}
