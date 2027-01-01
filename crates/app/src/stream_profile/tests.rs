use super::{
    ENDPOINT_FILE, HEADLESS_MODE_ENV, HEADLESS_MODE_MAX_SIDE, HEADLESS_MODE_MIN_HEIGHT,
    HEADLESS_MODE_MIN_WIDTH, PASSWORD_FILE, SESSION_VIEW_FILE, StreamEndpoint, StreamFragment,
    StreamRuntime, capped_headless_resolution, cleanup_stream_runtime, generate_vnc_password,
    headless_mode_env, headless_mode_resolution, initial_stream_view, read_session_view,
    read_stream_endpoint, read_stream_password, vnc_socket_path, write_session_view,
};
use reims_core::prelude::{DefaultViewMode, Resolution, StreamView, VmConfig};
use std::collections::HashSet;
use std::path::Path;

const CLIPBOARD_GUARD_MARKERS: [&str; 6] = [
    "win32-clipboard",
    "qemu-vdagent",
    "virtserialport",
    "spicevmc",
    "clipboard",
    "vdagent",
];

/// The Stream fragment must not activate any QEMU-side clipboard path:
/// `win32-clipboard` is a QOM object, vdagent needs a virtio-serial port and
/// `qemu-vdagent` chardev, and spicevmc is another clipboard channel. The
/// guest agent + guest bridge remains the only clipboard owner.
fn assert_no_clipboard_qemu_args(context: &str, tokens: &[String]) {
    for (index, token) in tokens.iter().enumerate() {
        let lower = token.to_ascii_lowercase();
        for marker in CLIPBOARD_GUARD_MARKERS {
            assert!(
                !lower.contains(marker),
                "{context}: clipboard marker {marker:?} in token {index} {token:?}: {tokens:?}"
            );
        }
        assert!(
            token != "-object" && !token.starts_with("-object=") && !token.starts_with("-object,"),
            "{context}: -object could activate a QEMU QOM clipboard object: {tokens:?}"
        );
        if matches!(token.as_str(), "-device" | "-chardev") {
            let value = tokens
                .get(index + 1)
                .unwrap_or_else(|| panic!("{context}: {token} is missing its value: {tokens:?}"));
            let value_lower = value.to_ascii_lowercase();
            for marker in ["clipboard", "vdagent", "virtserialport", "spicevmc"] {
                assert!(
                    !value_lower.contains(marker),
                    "{context}: {token} {value:?} must not configure a clipboard path: {tokens:?}"
                );
            }
        }
    }
}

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
    let config = VmConfig::new("vm1");
    let fragment = StreamFragment::for_endpoint(&plain, &config).expect("fragment");
    assert_eq!(
        fragment.extra_args,
        "-vnc unix:/tmp/reims/vnc.sock,password=on,display=gfx \
         -set drive.disk.detect-zeroes=on"
    );
    assert_eq!(
        fragment.env,
        vec![String::from("REIMS_VGPU_HEADLESS_MODE=1920x1080")]
    );
    assert!(!fragment.extra_args.contains("--env"));

    // A portable root with spaces stays one quoted QEMU token.
    let spaced = StreamEndpoint::unix("C:/Users/me/Reims Studio/vms/vm1/runtime/vnc.sock");
    let mut small = VmConfig::new("vm1");
    small.resolution = Resolution {
        width: 1280,
        height: 720,
    };
    let fragment = StreamFragment::for_endpoint(&spaced, &small).expect("spaced fragment");
    assert_eq!(
        fragment.extra_args,
        "-vnc \"unix:C:/Users/me/Reims Studio/vms/vm1/runtime/vnc.sock,\
         password=on,display=gfx\" -set drive.disk.detect-zeroes=on"
    );
    assert_eq!(
        fragment.env,
        vec![String::from("REIMS_VGPU_HEADLESS_MODE=1280x720")]
    );

    // The designed loopback TCP fallback keeps the contract's option order.
    let tcp = StreamEndpoint::TcpLoopback { port: 5915 };
    let fragment = StreamFragment::for_endpoint(&tcp, &config).expect("tcp fragment");
    assert_eq!(
        fragment.extra_args,
        "-vnc 127.0.0.1:15,display=gfx,password=on,ipv4=on,ipv6=off \
         -set drive.disk.detect-zeroes=on"
    );
    assert_eq!(
        fragment.env,
        vec![String::from("REIMS_VGPU_HEADLESS_MODE=1920x1080")]
    );
}

/// The Stream fragment is limited to `-vnc` and the disk tweak; it must never
/// carry QEMU clipboard objects, virtio-serial/vdagent plumbing, spicevmc or
/// a clipboard-related chardev. The guest agent + guest bridge stays the
/// single active clipboard owner in Window and Stream.
#[test]
fn stream_fragment_never_activates_a_second_clipboard_path() {
    let config = VmConfig::new("vm1");
    for endpoint in [
        StreamEndpoint::unix("/tmp/reims/vnc.sock"),
        StreamEndpoint::unix("C:/Users/me/Reims Studio/vms/vm1/runtime/vnc.sock"),
        StreamEndpoint::TcpLoopback { port: 5915 },
    ] {
        let fragment = StreamFragment::for_endpoint(&endpoint, &config).expect("fragment");
        let qemu_tokens = crate::args::split_args(&fragment.extra_args);
        assert!(!qemu_tokens.is_empty(), "fragment must contain QEMU args");
        assert_no_clipboard_qemu_args("stream fragment extra_args", &qemu_tokens);
        assert_eq!(
            fragment.env,
            vec![String::from("REIMS_VGPU_HEADLESS_MODE=1920x1080")]
        );
        for pair in &fragment.env {
            assert_eq!(
                pair.split_once('=').map(|(key, _)| key),
                Some(HEADLESS_MODE_ENV),
                "only the headless cap env pair is allowed: {pair:?}"
            );
            let lower = pair.to_ascii_lowercase();
            for marker in CLIPBOARD_GUARD_MARKERS {
                assert!(
                    !lower.contains(marker),
                    "stream fragment env must not enable clipboard plumbing: {pair:?}"
                );
            }
            assert!(
                !pair.contains("-object"),
                "stream fragment env must not pass QEMU args: {pair:?}"
            );
        }
    }
}

/// The default headless cap is 1920x1080, matching the default guest
/// resolution: a default VM starts its Stream display at 1920x1080.
#[test]
fn headless_mode_default_cap_matches_default_resolution() {
    let config = VmConfig::new("vm1");
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1920,
            height: 1080,
        }
    );
    assert_eq!(
        capped_headless_resolution(
            Resolution {
                width: 1920,
                height: 1080,
            },
            Resolution {
                width: 1920,
                height: 1080,
            },
        ),
        Resolution {
            width: 1920,
            height: 1080,
        }
    );
}

/// A configured resolution larger than the cap clamps down to the cap,
/// including when the cap is the default 1920x1080.
#[test]
fn headless_mode_clamps_a_larger_configured_resolution() {
    let mut config = VmConfig::new("vm1");
    config.resolution = Resolution {
        width: 3840,
        height: 2160,
    };
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1920,
            height: 1080,
        },
        "the default 1920x1080 cap clamps a 4K configured resolution"
    );

    config.headless_max_res = Some(Resolution {
        width: 1280,
        height: 720,
    });
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1280,
            height: 720,
        }
    );
    assert_eq!(
        headless_mode_resolution(&config),
        capped_headless_resolution(config.resolution, config.headless_max_res.unwrap())
    );
}

/// The cap is a maximum, not a target: a VM configured below the cap keeps
/// its configured resolution unchanged.
#[test]
fn headless_mode_does_not_enlarge_a_smaller_configured_resolution() {
    let mut config = VmConfig::new("vm1");
    config.resolution = Resolution {
        width: 1280,
        height: 720,
    };
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1280,
            height: 720,
        },
        "the default cap must not enlarge a 1280x720 VM"
    );

    config.resolution = Resolution {
        width: 1024,
        height: 768,
    };
    config.headless_max_res = Some(Resolution {
        width: 2560,
        height: 1440,
    });
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1024,
            height: 768,
        },
        "an explicit larger cap must not enlarge the configured resolution"
    );
}

/// Clamping a resolution with a non-default shape preserves its ratio (and
/// uses the contract shape steps so the emitted mode is aligned).
#[test]
fn headless_mode_preserves_shape_when_clamping() {
    let mut config = VmConfig::new("vm1");
    config.resolution = Resolution {
        width: 1920,
        height: 1200,
    };
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1728,
            height: 1080,
        },
        "16:10 clamps to 1728x1080 under the default 16:9 cap"
    );

    config.resolution = Resolution {
        width: 1600,
        height: 1200,
    };
    config.headless_max_res = Some(Resolution {
        width: 1280,
        height: 720,
    });
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 960,
            height: 720,
        },
        "4:3 clamps to 960x720 inside a 1280x720 cap"
    );

    // A non-step resolution snaps to the nearest supported shape step when
    // the cap clamps it.
    config.resolution = Resolution {
        width: 1366,
        height: 768,
    };
    config.headless_max_res = Some(Resolution {
        width: 1280,
        height: 720,
    });
    assert_eq!(
        headless_mode_resolution(&config),
        Resolution {
            width: 1280,
            height: 720,
        }
    );
}

/// When no aligned shape inside the cap is within the engine's accepted
/// headless-mode range, the policy falls back to the per-side minimum.
#[test]
fn headless_mode_falls_back_to_bounded_size_when_shape_cannot_fit() {
    let config = capped_headless_resolution(
        Resolution {
            width: 7680,
            height: 480,
        },
        Resolution {
            width: 640,
            height: 360,
        },
    );
    assert_eq!(
        config,
        Resolution {
            width: 640,
            height: 360,
        }
    );
    assert!(config.width >= 640);
    assert!(config.height >= 360);
    assert!(config.width <= 7680 && config.height <= 7680);
}

/// The engine patch queue accepts the launcher's headless minimum shape,
/// including heights below 640 (the engine's minimum height is 360, not 640).
#[test]
fn headless_mode_patch_accepts_launcher_height_minimum() {
    let patches_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../patches");
    let mut patch_paths: Vec<_> = std::fs::read_dir(&patches_dir)
        .expect("read patches directory")
        .map(|entry| entry.expect("patch directory entry").path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("patch"))
        .collect();
    patch_paths.sort();
    let patches: Vec<String> = patch_paths
        .iter()
        .map(|path| std::fs::read_to_string(path).expect("read patch file"))
        .collect();
    assert!(!patches.is_empty(), "the patch queue must not be empty");
    assert_eq!(HEADLESS_MODE_MIN_WIDTH, 640);
    assert_eq!(HEADLESS_MODE_MIN_HEIGHT, 360);
    assert_eq!(HEADLESS_MODE_MAX_SIDE, 7680);
    let bounds = format!(
        "(({HEADLESS_MODE_MIN_WIDTH}..={HEADLESS_MODE_MAX_SIDE}).contains(&width) && \
         ({HEADLESS_MODE_MIN_HEIGHT}..={HEADLESS_MODE_MAX_SIDE}).contains(&height))"
    );
    assert!(
        patches.iter().any(|patch| patch.contains(bounds.as_str())),
        "the patch queue must accept the launcher minimum \
         {HEADLESS_MODE_MIN_WIDTH}x{HEADLESS_MODE_MIN_HEIGHT} and maximum side \
         {HEADLESS_MODE_MAX_SIDE}: missing {bounds:?}"
    );
}

/// The env pair is one unquoted `KEY=VALUE` string.
#[test]
fn headless_mode_env_formats_one_key_value_pair() {
    let mut config = VmConfig::new("vm1");
    config.resolution = Resolution {
        width: 1920,
        height: 1200,
    };
    let pair = headless_mode_env(&config);
    assert_eq!(HEADLESS_MODE_ENV, "REIMS_VGPU_HEADLESS_MODE");
    assert_eq!(pair, "REIMS_VGPU_HEADLESS_MODE=1728x1080");
    assert_eq!(pair, format!("{HEADLESS_MODE_ENV}=1728x1080"));
    assert!(!pair.contains([' ', '"', '\'', '\n', '\r']));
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
        runtime
            .fragment(&VmConfig::new("vm1"))
            .expect("fragment")
            .extra_args,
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

/// The runtime fragment carries the configured headless cap in its env, and
/// only there (never in `extra_args` or persisted state).
#[test]
fn stream_runtime_fragment_uses_configured_headless_mode() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let runtime = StreamRuntime::prepare(root, "vm1", StreamView::AppWindows).expect("prepare");

    let mut config = VmConfig::new("vm1");
    config.resolution = Resolution {
        width: 2560,
        height: 1600,
    };
    let fragment = runtime.fragment(&config).expect("fragment");
    assert_eq!(
        fragment.env,
        vec![String::from("REIMS_VGPU_HEADLESS_MODE=1728x1080")]
    );
    assert_eq!(fragment.env, vec![headless_mode_env(&config)]);
    assert!(!fragment.extra_args.contains(HEADLESS_MODE_ENV));
    assert!(!fragment.extra_args.contains("--env"));

    config.headless_max_res = Some(Resolution {
        width: 1280,
        height: 720,
    });
    let fragment = runtime.fragment(&config).expect("capped fragment");
    assert_eq!(
        fragment.env,
        vec![String::from("REIMS_VGPU_HEADLESS_MODE=1152x720")]
    );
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
