//! `list_apps`, `launch`, `uninstall`, `raise_window` and
//! `resize_window` on the core backend.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::apps::core_backend::{
    CoreBackend, app_roots, clean, read_info_plist, scan_bundles, scan_system_bundles,
    scan_user_bundles, sort_bundles, too_large, user_app_roots, valid_icon_png,
};
use crate::apps::protocol::{
    ErrorCode, GuestError, LaunchArgs, LaunchTarget, ListAppsArgs, MAX_APPS, MAX_ICON_BASE64_BYTES,
    MAX_ICONS, MAX_RESULT_BYTES, RaiseWindowArgs, ResizeWindowArgs, UninstallArgs,
    result_size_limit,
};
use crate::apps::staging::safe_single_name;

impl CoreBackend {
    pub(crate) fn list_apps(&self, args: &ListAppsArgs) -> Result<Value, GuestError> {
        let mut bundles = scan_bundles(self.platform.as_ref(), &self.config);
        if bundles.len() > MAX_APPS {
            return Err(too_large("apps"));
        }
        sort_bundles(&mut bundles);
        if let Some(filter) = &args.bundles {
            bundles.retain(|app| filter.iter().any(|bundle| bundle == &app.bundle));
        }
        let apps: Vec<Value> = bundles
            .iter()
            .map(|app| {
                json!({
                    "bundle": app.bundle,
                    "name": app.name,
                    "path": app.path_string,
                    "version": app.version,
                    "arch": app.arch,
                })
            })
            .collect();
        let eligible: Vec<&crate::apps::core_backend::AppBundle> = bundles
            .iter()
            .filter(|app| !app.bundle.is_empty())
            .collect();
        let max_icons = usize::try_from(args.max_icons)
            .unwrap_or(MAX_ICONS)
            .min(MAX_ICONS);
        let mut icons_truncated = eligible.len() > max_icons;
        let mut icons: Vec<Value> = Vec::new();
        if args.with_icons {
            for app in eligible.iter().take(max_icons) {
                let Some(png) = self.platform.icon_png(&app.path) else {
                    continue;
                };
                if !valid_icon_png(&png) {
                    continue;
                }
                let encoded = crate::apps::core_backend::base64_encode(&png);
                if encoded.len() > MAX_ICON_BASE64_BYTES {
                    continue;
                }
                let sha256 = crate::apps::core_backend::sha256_hex(&png);
                icons.push(json!({
                    "bundle": app.bundle,
                    "sha256": sha256,
                    "png": encoded,
                }));
            }
        }
        let limit = result_size_limit("list_apps");
        loop {
            let value = json!({
                "apps": apps,
                "guest_arch": crate::apps::macho::guest_arch(),
                "icons": icons,
                "icons_truncated": icons_truncated,
            });
            let fits = serde_json::to_vec(&value)
                .is_ok_and(|bytes| bytes.len() <= limit.min(MAX_RESULT_BYTES - 256));
            if fits {
                return Ok(value);
            }
            if args.with_icons && !icons.is_empty() {
                icons.pop();
                icons_truncated = true;
                continue;
            }
            return Err(too_large("result"));
        }
    }

    pub(crate) fn launch(&self, args: &LaunchArgs) -> Result<Value, GuestError> {
        let (app_path, target_bundle) = match &args.target {
            LaunchTarget::Path(path_string) => {
                let path = self.validate_launch_path(path_string)?;
                let info = read_info_plist(self.platform.as_ref(), &self.config, &path);
                let bundle = info
                    .map(|info| clean(&info.bundle, 128))
                    .unwrap_or_default();
                (path, bundle)
            }
            LaunchTarget::Bundle(bundle) => {
                let path = self.resolve_bundle_path(bundle)?;
                (path, bundle.clone())
            }
        };
        let path_string = app_path.to_string_lossy().into_owned();
        let outcome = self
            .platform
            .run(&self.config.open, &["-a", &path_string], 10_000);
        if !outcome.success() {
            if outcome.timed_out {
                return Err(GuestError::new(ErrorCode::Timeout, "open timed out")
                    .with_detail(json!({"stage": "open"})));
            }
            let mut detail = json!({"stage": "open"});
            if let Some(code) = outcome.code
                && let Some(object) = detail.as_object_mut()
            {
                object.insert(String::from("exit"), json!(code));
            }
            return Err(
                GuestError::new(ErrorCode::Failed, "could not open the application")
                    .with_detail(detail),
            );
        }
        let pid = self.wait_for_launched_pid(&app_path, &target_bundle);
        Ok(json!({"pid": pid}))
    }

    fn validate_launch_path(&self, path_string: &str) -> Result<PathBuf, GuestError> {
        let path = Path::new(path_string);
        if !path.is_absolute()
            || !path_string.ends_with(".app")
            || path
                .components()
                .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(GuestError::invalid_path(path_string));
        }
        let mut inside = false;
        for root in app_roots(&self.config) {
            if path.starts_with(&root) {
                inside = true;
                break;
            }
            if let Ok(canon_root) = std::fs::canonicalize(&root)
                && let Ok(canon_path) = std::fs::canonicalize(path)
                && canon_path.starts_with(&canon_root)
            {
                inside = true;
                break;
            }
        }
        if !inside {
            return Err(GuestError::invalid_path(path_string));
        }
        let meta = std::fs::symlink_metadata(path).map_err(|_| {
            GuestError::new(ErrorCode::NotFound, "application was not found")
                .with_detail(json!({"path": path_string}))
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(GuestError::invalid_path(path_string));
        }
        for root in app_roots(&self.config) {
            if let (Ok(canon_root), Ok(canon_path)) =
                (std::fs::canonicalize(&root), std::fs::canonicalize(path))
                && canon_path.starts_with(&canon_root)
                && canon_path != canon_root
            {
                return Ok(path.to_path_buf());
            }
        }
        // A root that cannot be canonicalized (missing fixture root) still
        // accepts a syntactically contained directory.
        if app_roots(&self.config)
            .iter()
            .any(|root| path.starts_with(root) && std::fs::canonicalize(root).is_err())
        {
            return Ok(path.to_path_buf());
        }
        Err(GuestError::invalid_path(path_string))
    }

    fn resolve_bundle_path(&self, bundle: &str) -> Result<PathBuf, GuestError> {
        let mut bundles = scan_bundles(self.platform.as_ref(), &self.config);
        sort_bundles(&mut bundles);
        if let Some(found) = bundles.iter().find(|app| app.bundle == bundle) {
            return Ok(found.path.clone());
        }
        if let Some(path) = self.platform.bundle_path(bundle) {
            let path = PathBuf::from(path);
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|_| GuestError::not_found_bundle(bundle))?;
            if meta.is_dir() && !meta.file_type().is_symlink() {
                return Ok(path);
            }
        }
        Err(GuestError::not_found_bundle(bundle))
    }

    fn wait_for_launched_pid(&self, app_path: &Path, target_bundle: &str) -> Value {
        let canon_app = std::fs::canonicalize(app_path).unwrap_or_else(|_| app_path.to_path_buf());
        let deadline = Instant::now() + Duration::from_millis(self.config.launch_pid_wait_ms);
        loop {
            for running in self.platform.running_applications() {
                if running.pid <= 0 {
                    continue;
                }
                if !target_bundle.is_empty() && running.bundle == target_bundle {
                    return json!(running.pid);
                }
                if let Some(running_path) = running.path.as_deref() {
                    let running_path = Path::new(running_path);
                    let canon_running = std::fs::canonicalize(running_path)
                        .unwrap_or_else(|_| running_path.to_path_buf());
                    if canon_running == canon_app {
                        return json!(running.pid);
                    }
                }
            }
            if Instant::now() >= deadline {
                return Value::Null;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub(crate) fn uninstall(&self, args: &UninstallArgs) -> Result<Value, GuestError> {
        let _guard = self
            .acquire_busy()
            .ok_or_else(|| GuestError::busy("uninstall"))?;
        let bundles = scan_user_bundles(self.platform.as_ref(), &self.config);
        let Some(found) = bundles.iter().find(|app| app.bundle == args.bundle) else {
            if let Some(system_app) = scan_system_bundles(self.platform.as_ref(), &self.config)
                .into_iter()
                .find(|app| app.bundle == args.bundle)
            {
                return Err(GuestError::new(
                    ErrorCode::InvalidPath,
                    "system applications cannot be uninstalled",
                )
                .with_detail(json!({"path": system_app.path_string})));
            }
            return Err(GuestError::not_found_bundle(&args.bundle));
        };
        let original_path = found.path.clone();
        let original_string = found.path_string.clone();
        let canonical = self.validate_installed_bundle(&original_path, &original_string)?;
        match self.platform.trash_item(&canonical) {
            Ok(()) => Ok(json!({
                "bundle": args.bundle,
                "removed_path": original_string,
            })),
            Err(crate::apps::platform::TrashFailure::PermissionDenied) => Err(GuestError::new(
                ErrorCode::NeedsElevation,
                "removing the application is not permitted",
            )
            .with_detail(json!({"reason": "permission_denied", "path": original_string}))),
            Err(crate::apps::platform::TrashFailure::Failed(_)) => Err(GuestError::new(
                ErrorCode::Failed,
                "could not move the application to the Trash",
            )
            .with_detail(json!({"stage": "trash"}))),
        }
    }

    fn validate_installed_bundle(
        &self,
        path: &Path,
        path_string: &str,
    ) -> Result<PathBuf, GuestError> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !name.ends_with(".app")
            || name.len() <= 4
            || !path_string.ends_with(".app")
            || !safe_single_name(name)
        {
            return Err(GuestError::invalid_path(path_string));
        }
        let meta = std::fs::symlink_metadata(path).map_err(|_| {
            GuestError::new(ErrorCode::NotFound, "application was not found")
                .with_detail(json!({"bundle": String::new()}))
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(GuestError::invalid_path(path_string));
        }
        let canon =
            std::fs::canonicalize(path).map_err(|_| GuestError::invalid_path(path_string))?;
        for root in user_app_roots(&self.config) {
            let canon_root = std::fs::canonicalize(&root).unwrap_or(root);
            if let Some(parent) = canon.parent()
                && parent == canon_root
                && canon != canon_root
            {
                return Ok(canon);
            }
        }
        Err(GuestError::invalid_path(path_string))
    }

    pub(crate) fn raise_window(&self, args: &RaiseWindowArgs) -> Result<Value, GuestError> {
        let running = self.platform.running_applications();
        if !running.iter().any(|app| app.pid == args.pid) {
            return Err(
                GuestError::new(ErrorCode::NotFound, "application is not running")
                    .with_detail(json!({"pid": args.pid})),
            );
        }
        if self.platform.ax_trusted() {
            match self.platform.ax_raise(args.pid, args.window_id) {
                crate::apps::platform::AxRaiseOutcome::Raised => {
                    return Ok(json!({
                        "activated": true,
                        "raised_window": true,
                        "method": "ax",
                    }));
                }
                crate::apps::platform::AxRaiseOutcome::WindowNotFound => {}
                crate::apps::platform::AxRaiseOutcome::Failed(_) => {
                    return Err(
                        GuestError::new(ErrorCode::Failed, "Accessibility raise failed")
                            .with_detail(json!({"stage": "ax"})),
                    );
                }
            }
        }
        if !self.platform.activate(args.pid) {
            return Err(
                GuestError::new(ErrorCode::Failed, "could not activate the application")
                    .with_detail(json!({"stage": "activate"})),
            );
        }
        Ok(json!({
            "activated": true,
            "raised_window": false,
            "method": "app_activate",
        }))
    }

    pub(crate) fn resize_window(&self, args: &ResizeWindowArgs) -> Result<Value, GuestError> {
        let running = self.platform.running_applications();
        if !running.iter().any(|app| app.pid == args.pid) {
            return Err(
                GuestError::new(ErrorCode::NotFound, "application is not running")
                    .with_detail(json!({"pid": args.pid})),
            );
        }
        if !self.platform.ax_trusted() {
            return Err(GuestError::needs_accessibility(args.pid));
        }
        let bounds = crate::apps::platform::WindowBounds {
            x: args.x,
            y: args.y,
            w: args.w,
            h: args.h,
        };
        match self.platform.ax_resize(args.pid, args.window_id, bounds) {
            crate::apps::platform::AxResizeOutcome::Applied(actual) => Ok(json!({
                "applied": true,
                "x": actual.x,
                "y": actual.y,
                "w": actual.w,
                "h": actual.h,
            })),
            crate::apps::platform::AxResizeOutcome::WindowNotFound => Err(GuestError::new(
                ErrorCode::NotFound,
                "application window was not found",
            )
            .with_detail(json!({"pid": args.pid, "window_id": args.window_id}))),
            crate::apps::platform::AxResizeOutcome::Failed(_) => Err(GuestError::new(
                ErrorCode::Failed,
                "Accessibility resize failed",
            )
            .with_detail(json!({"stage": "resize"}))),
        }
    }
}
