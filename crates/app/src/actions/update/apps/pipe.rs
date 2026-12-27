//! Pipe handlers for external installer launches (`install_app` /
//! `app install`) and the `app` CLI commands (`open`, `remove`, `sync`).
//! Requests are validated synchronously and answered `accepted` before the
//! asynchronous launch/install/uninstall flow continues.

use iced::Task;
use serde_json::json;

use crate::pipe_bridge::ReplySender;
use crate::pipe_proto::{Request, Response};
use crate::{Message, Studio};

/// Sends a structured failure reply and returns no task.
fn reject_pipe(
    request: &Request,
    reply: &ReplySender,
    code: i32,
    message: String,
    data: serde_json::Value,
) -> Task<Message> {
    let _ = reply.send(Response {
        v: request.v,
        id: request.id,
        ok: false,
        data: Some(data),
        error: Some(message),
        code: Some(code),
        human: None,
    });
    Task::none()
}

/// `install_app` (pipe protocol v4, `--install-app`) and `app install`:
/// validates the absolute host installer path and VM, answers `accepted`
/// and starts the shared install flow.
pub(crate) fn on_pipe_install_app(
    studio: &mut Studio,
    request: Request,
    reply: &ReplySender,
) -> Task<Message> {
    let vm = request.vm.clone().unwrap_or_else(|| {
        if request.cmd.as_slice() == ["install_app"] {
            studio.vm.name.clone()
        } else {
            String::from(reims_engine_mgr::DEFAULT_VM)
        }
    });
    let path = request
        .args
        .first()
        .cloned()
        .or_else(|| request.target.clone());
    let Some(path) = path else {
        let message = String::from("install_app needs an absolute installer path");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    };
    let installer = match crate::app_integration::validate_installer_path(&path) {
        Ok(installer) => installer,
        Err(error) => {
            let message = format!("install_app: {error}");
            return reject_pipe(
                &request,
                reply,
                2,
                message.clone(),
                json!({ "error": message, "vm": vm }),
            );
        }
    };
    if crate::read_vm_config(&studio.portable_root, &vm).is_err() {
        let message = format!("no virtual machine named {vm}");
        return reject_pipe(
            &request,
            reply,
            1,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    }
    let normalized = installer.path.to_string_lossy().into_owned();
    let name = crate::app_integration::installer_display_name(&installer.path);
    let _ = reply.send(Response {
        v: request.v,
        id: request.id,
        ok: true,
        data: Some(json!({
            "accepted": true,
            "vm": vm,
            "path": normalized,
            "name": name,
        })),
        error: None,
        code: None,
        human: Some(format!("Installing {name} in VM {vm}")),
    });
    crate::launch_app::start_install(
        studio,
        crate::launch_app::InstallIntent {
            vm: Some(vm),
            path: normalized,
        },
    )
}

/// `app open <bundle|path>`: validates target and VM, answers `accepted` and
/// starts the same launch flow as `--launch-app`.
pub(crate) fn on_pipe_app_open(
    studio: &mut Studio,
    request: Request,
    reply: &ReplySender,
) -> Task<Message> {
    let vm = request
        .vm
        .clone()
        .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
    let Some(target) = request.args.first().cloned() else {
        let message = String::from("app open needs a bundle identifier or absolute .app path");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    };
    if request.args.len() > 1 {
        let message = String::from("app open takes exactly one target");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    }
    if !crate::launch_app::validate_target(&target) {
        let message =
            String::from("app open needs a bundle id (com.apple.Safari) or an absolute .app path");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm, "target": target }),
        );
    }
    if crate::read_vm_config(&studio.portable_root, &vm).is_err() {
        let message = format!("no virtual machine named {vm}");
        return reject_pipe(
            &request,
            reply,
            1,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    }
    let _ = reply.send(Response {
        v: request.v,
        id: request.id,
        ok: true,
        data: Some(json!({ "accepted": true, "vm": vm, "target": target })),
        error: None,
        code: None,
        human: Some(format!("Opening {target} in VM {vm}")),
    });
    crate::launch_app::start(
        studio,
        crate::launch_app::LaunchIntent {
            vm: Some(vm),
            target,
        },
    )
}

/// `app remove <bundle> --yes`: destructive dry-run without `--yes`,
/// otherwise validates the managed registry entry and starts the uninstall
/// job, answering `accepted`.
pub(crate) fn on_pipe_app_remove(
    studio: &mut Studio,
    request: Request,
    reply: &ReplySender,
) -> Task<Message> {
    let vm = request
        .vm
        .clone()
        .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
    let Some(bundle) = request.args.first().cloned() else {
        let message = String::from("app remove needs a bundle identifier");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    };
    if request.args.len() > 1
        || bundle.is_empty()
        || bundle.len() > 128
        || bundle.chars().any(char::is_control)
    {
        let message = String::from("app remove takes one valid bundle identifier");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    }
    if !request.yes {
        let message = String::from("app remove is destructive; pass --yes to confirm");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "dry_run": true, "vm": vm, "bundle": bundle }),
        );
    }
    if crate::read_vm_config(&studio.portable_root, &vm).is_err() {
        let message = format!("no virtual machine named {vm}");
        return reject_pipe(
            &request,
            reply,
            1,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    }
    match super::jobs::start_uninstall_external(studio, &vm, &bundle) {
        Ok(task) => {
            let _ = reply.send(Response {
                v: request.v,
                id: request.id,
                ok: true,
                data: Some(json!({ "accepted": true, "vm": vm, "bundle": bundle })),
                error: None,
                code: None,
                human: Some(format!("Removing {bundle} from VM {vm}")),
            });
            task
        }
        Err(message) => reject_pipe(
            &request,
            reply,
            1,
            message.clone(),
            json!({ "error": message, "vm": vm, "bundle": bundle }),
        ),
    }
}

/// `app sync`: starts a guest `list_apps` refresh through the running GUI.
pub(crate) fn on_pipe_app_sync(
    studio: &mut Studio,
    request: Request,
    reply: &ReplySender,
) -> Task<Message> {
    let vm = request
        .vm
        .clone()
        .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
    if !request.args.is_empty() {
        let message = String::from("app sync takes no arguments");
        return reject_pipe(
            &request,
            reply,
            2,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        );
    }
    match sync_from_external(studio, &vm) {
        Ok(task) => {
            let _ = reply.send(Response {
                v: request.v,
                id: request.id,
                ok: true,
                data: Some(json!({ "accepted": true, "vm": vm })),
                error: None,
                code: None,
                human: Some(format!("Refreshing apps in VM {vm}")),
            });
            task
        }
        Err(message) => reject_pipe(
            &request,
            reply,
            1,
            message.clone(),
            json!({ "error": message, "vm": vm }),
        ),
    }
}

/// Starts a list refresh requested from outside the Apps page (pipe/CLI);
/// returns the wait task or a clear reason when the VM cannot be refreshed.
fn sync_from_external(studio: &mut Studio, vm: &str) -> Result<Task<Message>, String> {
    if crate::read_vm_config(&studio.portable_root, vm).is_err() {
        return Err(format!("no virtual machine named {vm}"));
    }
    if !super::jobs::session_live(studio, vm) {
        return Err(format!("VM {vm} is not running in the App windows view"));
    }
    if crate::bridge::sessions::apps_jobs(studio, vm).is_none() {
        return Err(format!(
            "the guest app service for VM {vm} is not connected"
        ));
    }
    Ok(super::jobs::start_refresh(studio, vm, vm == studio.vm.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe_bridge::PipeRequest;
    use crate::test_support::boot_with_root;
    use reims_core::prelude::VmConfig;

    fn write_vm(studio: &crate::Studio) -> std::path::PathBuf {
        let dir = studio.portable_root.join("vms").join(&studio.vm.name);
        std::fs::create_dir_all(&dir).expect("vm dir");
        let path = dir.join("vm.toml");
        crate::fsutil::write_toml(&path, &VmConfig::new(studio.vm.name.clone())).expect("vm.toml");
        path
    }

    fn drive_inline(studio: &mut Studio, request: Request) -> (usize, crate::pipe_proto::Response) {
        let (reply, rx) = std::sync::mpsc::channel();
        let task = crate::update(studio, Message::PipeCommand(PipeRequest { request, reply }));
        let units = task.units();
        drop(task);
        (units, rx.recv().expect("a reply is sent"))
    }

    #[test]
    fn install_app_pipe_validates_and_accepts() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_vm(&studio);
        let installer = directory.path().join("Foo.dmg");
        std::fs::write(&installer, b"dmg").expect("dmg");
        let path = installer.to_string_lossy().into_owned();

        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["install_app"], vec![], false, false),
        );
        assert_eq!(response.code, Some(2));
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(
                &["install_app"],
                vec![String::from("Foo.dmg")],
                false,
                false,
            ),
        );
        assert_eq!(response.code, Some(2));
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(
                &["install_app"],
                vec![
                    directory
                        .path()
                        .join("missing.dmg")
                        .to_string_lossy()
                        .into_owned(),
                ],
                false,
                false,
            ),
        );
        assert_eq!(response.code, Some(2));

        let mut unknown_vm = Request::new(&["install_app"], vec![path.clone()], false, false);
        unknown_vm.vm = Some(String::from("ghost"));
        let (_, response) = drive_inline(&mut studio, unknown_vm);
        assert_eq!(response.code, Some(1));

        let request = Request::new(&["install_app"], vec![path.clone()], false, false);
        let (units, response) = drive_inline(&mut studio, request);
        assert_eq!(units, 0, "acceptance is answered inline");
        assert!(response.ok, "{response:?}");
        let data = response.data.expect("data");
        assert_eq!(data["accepted"], true);
        assert_eq!(data["name"], "Foo.dmg");
        assert_eq!(data["path"], path);
        // No engine capability in the fixture: the asynchronous flow reports
        // the failure and raises the tray attention badge.
        assert_eq!(studio.status.tone, crate::ui::theme::Tone::Error);
        assert!(studio.launch_app.has_attention());
    }

    #[test]
    fn app_open_validates_and_accepts() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_vm(&studio);
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["app", "open"], vec![], false, false),
        );
        assert_eq!(response.code, Some(2));
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(
                &["app", "open"],
                vec![String::from("not a target")],
                false,
                false,
            ),
        );
        assert_eq!(response.code, Some(2));
        let mut unknown_vm = Request::new(
            &["app", "open"],
            vec![String::from("com.apple.Safari")],
            false,
            false,
        );
        unknown_vm.vm = Some(String::from("ghost"));
        let (_, response) = drive_inline(&mut studio, unknown_vm);
        assert_eq!(response.code, Some(1));

        let mut request = Request::new(
            &["app", "open"],
            vec![String::from("com.apple.Safari")],
            false,
            false,
        );
        request.vm = Some(studio.vm.name.clone());
        let (_, response) = drive_inline(&mut studio, request);
        assert!(response.ok, "{response:?}");
        assert_eq!(response.data.expect("data")["target"], "com.apple.Safari");
        assert_eq!(studio.status.tone, crate::ui::theme::Tone::Error);
    }

    #[test]
    fn app_remove_requires_yes_and_enqueues_the_uninstall() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_vm(&studio);
        let bundle = "com.example.Foo";
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["app", "remove"], vec![String::from(bundle)], false, false),
        );
        assert_eq!(response.code, Some(2));
        let data = response.data.expect("data");
        assert_eq!(data["dry_run"], true);
        assert!(
            response
                .error
                .as_deref()
                .is_some_and(|text| text.contains("--yes"))
        );

        let mut confirmed =
            Request::new(&["app", "remove"], vec![String::from(bundle)], false, true);
        confirmed.vm = Some(studio.vm.name.clone());
        let (_, response) = drive_inline(&mut studio, confirmed.clone());
        assert_eq!(response.code, Some(1), "not managed yet");

        let mut registry =
            crate::apps_registry::AppsRegistry::load(directory.path(), &studio.vm.name);
        registry
            .add_installed(
                directory.path(),
                &studio.vm.name,
                &json!({
                    "bundle": bundle,
                    "name": "Foo",
                    "installed_path": "/Applications/Foo.app",
                    "version": "1.0",
                    "arch": ["x86_64"],
                    "replaced": false
                }),
                1_700_000_000_000,
            )
            .expect("seed managed app");
        let service = reims_guest_bridge::AppsJobService::new();
        let vm = studio.vm.name.clone();
        super::super::attach_test_session(&mut studio, &vm, service.clone());
        let (_, response) = drive_inline(&mut studio, confirmed);
        assert!(response.ok, "{response:?}");
        assert_eq!(response.data.expect("data")["accepted"], true);
        let job = service
            .poll_ready(reims_guest_bridge::AppsChannel::User)
            .expect("uninstall job queued");
        assert_eq!(job.op, reims_guest_bridge::AppOp::Uninstall);
        assert_eq!(job.args, json!({ "bundle": bundle }));
    }

    #[test]
    fn app_sync_requires_a_live_app_session_and_no_arguments() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        write_vm(&studio);
        let (_, response) = drive_inline(
            &mut studio,
            Request::new(&["app", "sync"], vec![String::from("extra")], false, false),
        );
        assert_eq!(response.code, Some(2));
        let mut request = Request::new(&["app", "sync"], vec![], false, false);
        request.vm = Some(studio.vm.name.clone());
        let (_, response) = drive_inline(&mut studio, request);
        assert_eq!(response.code, Some(1));
        assert!(
            response
                .error
                .as_deref()
                .is_some_and(|text| text.contains("not running"))
        );
    }
}
