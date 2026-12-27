use super::{
    ENDPOINT_FILE, PASSWORD_FILE, SESSION_VIEW_FILE, StreamEndpoint, StreamFragment, StreamRuntime,
    cleanup_stream_runtime, generate_vnc_password, initial_stream_view, read_session_view,
    read_stream_endpoint, read_stream_password, vnc_socket_path, write_session_view,
};
use reims_core::prelude::{DefaultViewMode, StreamView, VmConfig};
use std::collections::HashSet;
use std::path::Path;

#[test]
fn vnc_passwords_are_eight_ascii_alphanumerics_and_fresh() {
    let mut seen = HashSet::new();
    for _ in 0..64 {
        let password = generate_vnc_password();
        assert_eq!(password.len(), 8, "{password:?}");
        assert!(
            password.bytes().all(|byte| byte.is_ascii_alphanumeric()),
            "{password:?}"
        );
        assert!(seen.insert(password), "each launch password must be fresh");
    }
}

#[test]
fn stream_endpoint_parses_and_formats_contract_lines() {
    let unix = StreamEndpoint::parse("unix:/tmp/reims/vnc.sock\n").expect("unix endpoint");
    assert_eq!(unix, StreamEndpoint::unix("/tmp/reims/vnc.sock"));
    assert_eq!(unix.to_line(), "unix:/tmp/reims/vnc.sock");
    assert_eq!(
        unix.vnc_argument().expect("vnc argument"),
        "unix:/tmp/reims/vnc.sock,password=on,display=gfx"
    );
    assert_eq!(unix.socket_path(), Some(Path::new("/tmp/reims/vnc.sock")));

    // Windows QEMU takes forward slashes inside `unix:`; a backslash-spelled
    // path from older state normalizes on the way out.
    let windows =
        StreamEndpoint::parse(r"unix:C:\Users\me\vms\vm1\runtime\vnc.sock").expect("windows");
    assert_eq!(
        windows.to_line(),
        "unix:C:/Users/me/vms/vm1/runtime/vnc.sock"
    );
    assert_eq!(
        windows.vnc_argument().expect("windows vnc argument"),
        "unix:C:/Users/me/vms/vm1/runtime/vnc.sock,password=on,display=gfx"
    );

    let tcp = StreamEndpoint::parse("tcp:127.0.0.1:5915\r\n").expect("tcp endpoint");
    assert_eq!(tcp, StreamEndpoint::TcpLoopback { port: 5915 });
    assert_eq!(tcp.to_line(), "tcp:127.0.0.1:5915");
    assert_eq!(
        tcp.vnc_argument().expect("tcp vnc argument"),
        "127.0.0.1:15,display=gfx,password=on,ipv4=on,ipv6=off"
    );
    assert_eq!(tcp.socket_path(), None);

    for bad in [
        "",
        "unix:",
        "unix:relative/vnc.sock",
        "unix:/tmp/with\nnewline.sock",
        "tcp:",
        "tcp:0.0.0.0:5915",
        "tcp:localhost:5915",
        "tcp:127.0.0.1:0",
        "tcp:127.0.0.1:5899",
        "tcp:127.0.0.1:notaport",
        "tcp:127.0.0.1",
        "http://127.0.0.1:5915",
    ] {
        assert!(
            StreamEndpoint::parse(bad).is_err(),
            "{bad:?} must be rejected"
        );
    }
}

#[test]
fn stream_fragment_quotes_vnc_endpoint_and_enables_detect_zeroes() {
    let plain = StreamEndpoint::unix("/tmp/reims/vnc.sock");
    let fragment = StreamFragment::for_endpoint(&plain).expect("fragment");
    assert_eq!(
        fragment.extra_args,
        "-vnc unix:/tmp/reims/vnc.sock,password=on,display=gfx \
         -set drive.disk.detect-zeroes=on"
    );
    // `--headless` already sets REIMS_VGPU_WINDOW=0 and the contract names
    // no other per-launch environment variable yet.
    assert!(fragment.env.is_empty());
    assert!(!fragment.extra_args.contains("--env"));

    // A portable root with spaces stays one quoted QEMU token.
    let spaced = StreamEndpoint::unix("C:/Users/me/Reims Studio/vms/vm1/runtime/vnc.sock");
    let fragment = StreamFragment::for_endpoint(&spaced).expect("spaced fragment");
    assert_eq!(
        fragment.extra_args,
        "-vnc \"unix:C:/Users/me/Reims Studio/vms/vm1/runtime/vnc.sock,\
         password=on,display=gfx\" -set drive.disk.detect-zeroes=on"
    );

    // The designed loopback TCP fallback keeps the contract's option order.
    let tcp = StreamEndpoint::TcpLoopback { port: 5915 };
    let fragment = StreamFragment::for_endpoint(&tcp).expect("tcp fragment");
    assert_eq!(
        fragment.extra_args,
        "-vnc 127.0.0.1:15,display=gfx,password=on,ipv4=on,ipv6=off \
         -set drive.disk.detect-zeroes=on"
    );
}

#[test]
fn reader_accepts_one_trailing_newline_and_rejects_malformed_passwords() {
    let directory = tempfile::tempdir().expect("temp dir");
    let runtime_dir = directory.path();
    let path = runtime_dir.join(PASSWORD_FILE);
    std::fs::write(&path, b"abcdefgh\n").expect("newline password");
    assert_eq!(
        read_stream_password(runtime_dir).as_deref(),
        Some("abcdefgh")
    );
    std::fs::write(&path, b"abcdefgh\r\n").expect("crlf password");
    assert_eq!(
        read_stream_password(runtime_dir).as_deref(),
        Some("abcdefgh")
    );
    for bad in [&b"abcdefg"[..], b"abcdefghi", b"abc-defg", b"abcdefg ", b""] {
        std::fs::write(&path, bad).expect("bad password");
        assert!(
            read_stream_password(runtime_dir).is_none(),
            "{:?}",
            String::from_utf8_lossy(bad)
        );
    }
    std::fs::remove_file(&path).expect("remove password");
    assert!(read_stream_password(runtime_dir).is_none());
}

#[test]
fn stream_runtime_prepare_writes_private_files_and_cleans_stale_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let runtime_dir = crate::vm_paths::runtime_dir(root, "vm1");
    std::fs::create_dir_all(&runtime_dir).expect("runtime dir");
    let stale_socket = vnc_socket_path(&runtime_dir);
    std::fs::write(&stale_socket, b"stale socket").expect("stale socket");
    std::fs::write(runtime_dir.join(ENDPOINT_FILE), "unix:/old\n").expect("stale endpoint");
    std::fs::write(runtime_dir.join("apps.json"), b"{\"apps\":[]}").expect("apps registry");

    let runtime = StreamRuntime::prepare(root, "vm1", StreamView::MacMode).expect("prepare");
    assert_eq!(runtime.runtime_dir, runtime_dir);
    assert_eq!(runtime.socket_path, stale_socket);
    assert!(!runtime.socket_path.exists(), "stale socket is removed");
    assert!(!runtime.endpoint_path.exists(), "stale endpoint is removed");
    let raw = std::fs::read_to_string(&runtime.password_path).expect("password file");
    assert_eq!(raw.len(), 8, "no newline in the password file: {raw:?}");
    assert!(raw.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    assert_eq!(runtime.read_password().expect("read password"), raw);
    assert_eq!(
        std::fs::read_to_string(runtime_dir.join(SESSION_VIEW_FILE)).expect("view"),
        "mac_mode\n"
    );
    assert_eq!(read_session_view(&runtime_dir), Some(StreamView::MacMode));
    assert_eq!(
        runtime.endpoint(),
        StreamEndpoint::Unix(runtime.socket_path.clone())
    );
    assert_eq!(
        runtime.fragment().expect("fragment").extra_args,
        format!(
            "-vnc unix:{},password=on,display=gfx -set drive.disk.detect-zeroes=on",
            runtime.socket_path.to_string_lossy().replace('\\', "/")
        )
    );

    let endpoint = runtime.endpoint();
    runtime.publish_endpoint(&endpoint).expect("publish");
    let published = std::fs::read_to_string(&runtime.endpoint_path).expect("published endpoint");
    assert_eq!(published, format!("{}\n", endpoint.to_line()));
    assert_eq!(runtime.read_endpoint().expect("read"), Some(endpoint));
    assert_eq!(
        read_stream_endpoint(&runtime_dir).expect("read free"),
        Some(runtime.endpoint())
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir_mode = std::fs::metadata(&runtime_dir)
            .expect("runtime metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "runtime folder is private");
        for path in [
            &runtime.password_path,
            &runtime.endpoint_path,
            &runtime_dir.join(SESSION_VIEW_FILE),
        ] {
            let mode = std::fs::metadata(path)
                .expect("file metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{} must be owner-only", path.display());
        }
    }

    runtime
        .write_session_view(StreamView::AppWindows)
        .expect("switch view");
    assert_eq!(
        read_session_view(&runtime_dir),
        Some(StreamView::AppWindows)
    );

    cleanup_stream_runtime(root, "vm1").expect("cleanup");
    assert!(!runtime.endpoint_path.exists());
    assert!(!runtime.password_path.exists());
    assert!(!runtime_dir.join(SESSION_VIEW_FILE).exists());
    assert!(!runtime.socket_path.exists());
    assert!(
        runtime_dir.join("apps.json").exists(),
        "apps.json survives Stop"
    );
    // Cleanup is idempotent for a VM that never ran Stream.
    cleanup_stream_runtime(root, "missing-vm").expect("missing runtime is success");
}

#[test]
fn stream_runtime_cleanup_removes_a_published_socket_path() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let runtime = StreamRuntime::prepare(root, "vm1", StreamView::AppWindows).expect("prepare");
    let custom_socket = directory.path().join("outside-vnc.sock");
    std::fs::write(&custom_socket, b"sock").expect("custom socket");
    runtime
        .publish_endpoint(&StreamEndpoint::Unix(custom_socket.clone()))
        .expect("publish custom endpoint");
    cleanup_stream_runtime(root, "vm1").expect("cleanup");
    assert!(
        !custom_socket.exists(),
        "cleanup removes the published endpoint's socket path too"
    );
}

#[test]
fn stream_socket_path_falls_back_to_temp_when_runtime_path_is_long() {
    let short = Path::new("/portable/vms/vm1/runtime");
    assert_eq!(vnc_socket_path(short), short.join("vnc.sock"));

    let long_runtime = Path::new("C:/")
        .join("x".repeat(140))
        .join("vms/vm1/runtime");
    let long_socket = vnc_socket_path(&long_runtime);
    assert_ne!(long_socket, long_runtime.join("vnc.sock"));
    assert_eq!(long_socket, vnc_socket_path(&long_runtime), "deterministic");
    let expected_tail = long_socket
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    assert_eq!(expected_tail.len(), 16 + ".sock".len());
    assert!(expected_tail.ends_with(".sock"));
    assert_eq!(
        long_socket.parent().and_then(|parent| parent.file_name()),
        Some(std::ffi::OsStr::new("reims-stream"))
    );
    assert!(
        long_socket
            .to_string_lossy()
            .starts_with(&std::env::temp_dir().to_string_lossy().to_string()),
        "long-path socket lives under the host temp dir: {}",
        long_socket.display()
    );
}

#[test]
fn stream_session_view_round_trips_and_defaults() {
    let directory = tempfile::tempdir().expect("temp dir");
    let runtime_dir = directory.path();
    write_session_view(runtime_dir, StreamView::AppWindows).expect("write app_windows");
    assert_eq!(
        std::fs::read_to_string(runtime_dir.join(SESSION_VIEW_FILE)).expect("view file"),
        "app_windows\n"
    );
    assert_eq!(read_session_view(runtime_dir), Some(StreamView::AppWindows));
    write_session_view(runtime_dir, StreamView::MacMode).expect("write mac_mode");
    assert_eq!(read_session_view(runtime_dir), Some(StreamView::MacMode));
    std::fs::write(runtime_dir.join(SESSION_VIEW_FILE), "unknown\n").expect("unknown view");
    assert_eq!(read_session_view(runtime_dir), None);
    assert_eq!(read_session_view(Path::new("/no-such-dir")), None);

    let mut config = VmConfig::new("vm1");
    assert_eq!(initial_stream_view(&config), StreamView::AppWindows);
    config.default_view_mode = DefaultViewMode::AppWindows;
    assert_eq!(initial_stream_view(&config), StreamView::AppWindows);
    config.default_view_mode = DefaultViewMode::MacMode;
    assert_eq!(initial_stream_view(&config), StreamView::MacMode);
}
