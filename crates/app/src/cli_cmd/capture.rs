use std::path::{Path, PathBuf};

use serde_json::json;

use super::{CmdOutcome, settings};

pub(super) fn shot_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    let Some(target) = args.first() else {
        return CmdOutcome::usage("shot requires an output path: shot <path.png>");
    };
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let socket = crate::actions::ctl::qmp_socket_for_dir(&dir, reims_engine_mgr::DEFAULT_VM);
    let ppm = dir.join("cli-shot.ppm");
    let (width, height, pixels) =
        match crate::screen::capture_pixels(Some(&socket), settings.qmp_port, &ppm) {
            Ok(captured) => captured,
            Err(error) => return CmdOutcome::fail(error),
        };
    let Some(image) = image::RgbaImage::from_raw(width, height, pixels) else {
        return CmdOutcome::fail("captured frame has unexpected size");
    };
    let out = PathBuf::from(target);
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return CmdOutcome::fail(format!("cannot create output directory: {error}"));
    }
    match image.save(&out) {
        Ok(()) => CmdOutcome::ok(
            json!({ "path": out.display().to_string(), "width": width, "height": height }),
            format!(
                "Screenshot saved to {} ({}x{}).",
                out.display(),
                width,
                height
            ),
        ),
        Err(error) => CmdOutcome::fail(format!("cannot write PNG: {error}")),
    }
}
