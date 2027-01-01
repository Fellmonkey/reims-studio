use crate::CtlClient;
use reims_core::prelude::StreamView;

/// The Window start argv is unchanged; the Stream start argv is
/// `start <name> --headless --extra-args <vnc fragment>` with repeatable
/// `--env KEY=VALUE` pairs appended after it.
#[test]
fn stream_start_argv_is_headless_with_extra_args_and_env() {
    assert_eq!(
        super::argv::start_args("vm1"),
        vec![String::from("start"), String::from("vm1")]
    );
    let extra = "-vnc unix:/tmp/vnc.sock,password=on,display=gfx \
                 -set drive.disk.detect-zeroes=on";
    assert_eq!(
        super::argv::start_stream_args("vm1", extra, &[]),
        vec![
            String::from("start"),
            String::from("vm1"),
            String::from("--headless"),
            String::from("--extra-args"),
            extra.to_owned(),
        ]
    );
    let env = vec![String::from("KEY=value"), String::from("OTHER=")];
    assert_eq!(
        super::argv::start_stream_args("vm1", extra, &env),
        vec![
            String::from("start"),
            String::from("vm1"),
            String::from("--headless"),
            String::from("--extra-args"),
            extra.to_owned(),
            String::from("--env"),
            String::from("KEY=value"),
            String::from("--env"),
            String::from("OTHER="),
        ]
    );
    // No extra args still passes `--headless` and omits an empty flag.
    assert_eq!(
        super::argv::start_stream_args("vm1", "", &[]),
        vec![
            String::from("start"),
            String::from("vm1"),
            String::from("--headless"),
        ]
    );
}

/// The Stream start passes the headless mode cap as one separate
/// `--env KEY=VALUE` argv pair (never folded into `--extra-args` or a shell
/// string), once.
#[test]
fn stream_start_argv_passes_headless_mode_env_as_one_separate_pair() {
    let extra = "-vnc unix:/tmp/vnc.sock,password=on,display=gfx \
                 -set drive.disk.detect-zeroes=on";
    let env = vec![String::from("REIMS_VGPU_HEADLESS_MODE=1920x1080")];
    let args = super::argv::start_stream_args("vm1", extra, &env);
    assert_eq!(
        args,
        vec![
            String::from("start"),
            String::from("vm1"),
            String::from("--headless"),
            String::from("--extra-args"),
            extra.to_owned(),
            String::from("--env"),
            String::from("REIMS_VGPU_HEADLESS_MODE=1920x1080"),
        ]
    );
    assert_eq!(
        args.iter().filter(|arg| arg.as_str() == "--env").count(),
        1,
        "exactly one --env flag"
    );
    assert_eq!(
        args.iter()
            .filter(|arg| arg.starts_with("REIMS_VGPU_HEADLESS_MODE="))
            .count(),
        1,
        "the mode pair is passed once"
    );
    let env_value = args
        .iter()
        .find(|arg| arg.starts_with("REIMS_VGPU_HEADLESS_MODE="))
        .expect("headless mode pair");
    assert_eq!(env_value, "REIMS_VGPU_HEADLESS_MODE=1920x1080");
    assert!(!env_value.contains(['"', '\'', ' ']));
}

/// Window-profile starts keep their plain argv: no headless, extra-args,
/// env or display-count flags are added.
#[test]
fn window_start_argv_stays_unchanged_without_stream_flags() {
    let args = super::argv::start_args("vm1");
    assert_eq!(args, vec![String::from("start"), String::from("vm1")]);
    for forbidden in [
        "--headless",
        "--extra-args",
        "--env",
        "--displays",
        "REIMS_VGPU_HEADLESS_MODE",
    ] {
        assert!(
            !args.iter().any(|arg| arg.contains(forbidden)),
            "{forbidden} must not appear in a Window start: {args:?}"
        );
    }
}

/// Stream starts do not force a display-count flag: the engine's default is
/// already one display (`displays=1` needs no flag).
#[test]
fn stream_start_argv_does_not_force_a_display_count_flag() {
    let extra = "-vnc unix:/tmp/vnc.sock,password=on,display=gfx \
                 -set drive.disk.detect-zeroes=on";
    let env = vec![String::from("REIMS_VGPU_HEADLESS_MODE=1280x720")];
    let args = super::argv::start_stream_args("vm1", extra, &env);
    for forbidden in ["--displays", "displays="] {
        assert!(
            !args.iter().any(|arg| arg.contains(forbidden)),
            "{forbidden} must not be passed for the default single display: {args:?}"
        );
    }
}

/// Stopping a VM removes the ephemeral Stream runtime files and leaves the
/// persistent app registry and icon cache alone.
#[test]
fn force_stop_clears_stream_runtime_files() {
    use crate::stream_profile::{
        ENDPOINT_FILE, PASSWORD_FILE, SESSION_VIEW_FILE, StreamEndpoint, StreamRuntime,
    };

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let runtime = StreamRuntime::prepare(root, "vm1", StreamView::AppWindows).expect("prepare");
    runtime
        .publish_endpoint(&StreamEndpoint::unix(runtime.socket_path.clone()))
        .expect("publish endpoint");
    std::fs::write(runtime.runtime_dir.join("apps.json"), b"{}").expect("apps.json");
    std::fs::create_dir_all(runtime.runtime_dir.join("app-icons")).expect("app-icons");
    let _ = std::fs::write(runtime.socket_path.as_path(), b"sock");

    let client = CtlClient::at(root, "win64-master-test");
    assert!(client.stop_force("vm1").is_ok());
    assert!(!runtime.runtime_dir.join(ENDPOINT_FILE).exists());
    assert!(!runtime.runtime_dir.join(PASSWORD_FILE).exists());
    assert!(!runtime.runtime_dir.join(SESSION_VIEW_FILE).exists());
    assert!(!runtime.socket_path.exists());
    assert!(runtime.runtime_dir.join("apps.json").exists());
    assert!(runtime.runtime_dir.join("app-icons").is_dir());
}
