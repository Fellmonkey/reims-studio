use crate::pipe_proto::PROTOCOL_VERSION;
use crate::pipe_proto::Request;
use crate::pipe_proto::Response;

#[test]
fn request_response_round_trip_and_version_gate() {
    let request = Request::new(&["vm", "status"], vec![String::from("--json")], true, false);
    let encoded = request.encode().expect("request encodes");
    let decoded = Request::decode(&encoded).expect("decode request");
    assert_eq!(decoded, request);

    let response = Response {
        v: PROTOCOL_VERSION,
        id: request.id,
        ok: true,
        data: Some(serde_json::json!({ "launched": false })),
        error: None,
        code: None,
        human: Some(String::from("stopped")),
    };
    let decoded =
        Response::decode(&response.encode().expect("response encodes")).expect("decode response");
    assert_eq!(decoded, response);

    let mut future = request.clone();
    future.v = PROTOCOL_VERSION + 1;
    assert!(Request::decode(&future.encode().expect("request encodes")).is_err());
}

/// The serving side never sends an empty frame: a response encodes to
/// a decodable line, and the error-frame fallback stays a valid
/// response carrying the same version and id.
#[test]
fn response_encoding_falls_back_to_a_valid_error_frame() {
    let response = Response {
        v: PROTOCOL_VERSION,
        id: 9,
        ok: false,
        data: None,
        error: Some(String::from("boom")),
        code: Some(2),
        human: None,
    };
    let decoded = Response::decode(&response.encode_or_error_frame()).expect("reply decodes");
    assert_eq!(decoded.id, 9);
    assert_eq!(decoded.error.as_deref(), Some("boom"));
}

/// The `human` rendering is additive on the reply: a v2/v3 response
/// written before the field existed decodes with `None` (the client
/// falls back to its old behaviour), an absent field is skipped when
/// re-encoding (old peers keep seeing the old shape), and a reply that
/// carries the rendering round-trips it.
#[test]
fn response_human_is_optional_and_backwards_compatible() {
    let old = Response::decode(r#"{"v":2,"id":7,"ok":true,"data":{"launched":false}}"#)
        .expect("v2 response decodes");
    assert_eq!(old.human, None);
    assert_eq!(
        old.data.as_ref().expect("data")["launched"],
        serde_json::json!(false)
    );
    assert!(
        !old.encode().expect("re-encodes").contains("\"human\":"),
        "an absent human is skipped on the wire"
    );

    let current = Response {
        v: PROTOCOL_VERSION,
        id: 8,
        ok: true,
        data: Some(serde_json::json!({ "launched": false })),
        error: None,
        code: None,
        human: Some(String::from("stopped")),
    };
    let encoded = current.encode().expect("response encodes");
    assert!(encoded.contains(r#""human":"stopped""#), "{encoded}");
    assert_eq!(Response::decode(&encoded).expect("decodes"), current);
}

/// A request written by an older client (no `force`/`keep_files`
/// fields) still decodes, with both flags off.
#[test]
fn a_request_without_the_new_flags_decodes_with_them_off() {
    let decoded = Request::decode(
        r#"{"v":1,"id":7,"cmd":["vm","status"],"args":[],"json":true,"yes":false}"#,
    )
    .expect("old request decodes");
    assert!(!decoded.force);
    assert!(!decoded.keep_files);
    // A v1 request has no `vm` field: it targets the default VM.
    assert_eq!(decoded.vm, None);
}

/// Protocol v3 carries every per-command option group the client
/// parses: dropping one would silently run the default inside the GUI.
/// The wire shape stays readable: an internally tagged `kind` object
/// with the variant's own fields.
#[test]
fn per_command_flags_round_trip_through_the_pipe() {
    use crate::cli_cmd::CommandOptions;
    use crate::cli_cmd::options::DataMigrateOptions;
    use crate::update_check::UpdateChannel;

    let cases = [
        (
            CommandOptions::Keymap {
                keymap: reims_core::prelude::KeymapConfig::from_preset_name("mac").ok(),
                invalid: false,
            },
            r#"{"kind":"keymap","keymap":"#,
        ),
        (
            CommandOptions::UpdateCheck {
                channel: Some(UpdateChannel::Alpha),
                invalid: false,
            },
            r#"{"kind":"update-check","channel":"alpha","invalid":false}"#,
        ),
        (
            CommandOptions::Compact {
                extended_l2: Some(false),
                compress: false,
            },
            r#"{"kind":"compact","extended_l2":false,"compress":false}"#,
        ),
        (
            CommandOptions::DataMigrate(DataMigrateOptions {
                check: true,
                skip_cache: false,
                delete_old: true,
                repair_only: false,
            }),
            r#"{"kind":"data-migrate","check":true,"skip_cache":false,"delete_old":true,"repair_only":false}"#,
        ),
        (
            CommandOptions::Conflict {
                first: String::from("--keymap"),
                second: String::from("--channel"),
            },
            r#"{"kind":"conflict","first":"--keymap","second":"--channel"}"#,
        ),
    ];
    for (options, wire) in cases {
        let mut request = Request::new(&["update", "check"], Vec::new(), true, false);
        request.options = options.clone();
        let encoded = request.encode().expect("request encodes");
        assert!(
            encoded.contains(wire),
            "{wire} must appear in the encoded request: {encoded}"
        );
        let decoded = Request::decode(&encoded).expect("decode request");
        assert_eq!(decoded, request);
        assert_eq!(decoded.options, options);
        assert_eq!(
            decoded.options.update_channel(),
            match options {
                CommandOptions::UpdateCheck { channel, .. } => channel,
                _ => None,
            }
        );
    }
    let mut request = Request::new(&["update", "check"], Vec::new(), true, false);
    request.options = CommandOptions::UpdateCheck {
        channel: Some(UpdateChannel::Alpha),
        invalid: false,
    };
    assert_eq!(
        Request::decode(&request.encode().expect("request encodes"))
            .expect("decode request")
            .options
            .update_channel(),
        Some(UpdateChannel::Alpha)
    );

    // A request without per-command options (v1/v2, or a v3 client
    // that set none) omits the field and decodes with `None`.
    for line in [
        r#"{"v":2,"id":1,"cmd":["update","check"],"args":[],"vm":"a"}"#,
        r#"{"v":3,"id":1,"cmd":["update","check"],"args":[]}"#,
    ] {
        let decoded = Request::decode(line).expect("request decodes");
        assert_eq!(decoded.options, CommandOptions::None, "{line}");
    }
    let bare = Request::new(&["vm", "status"], Vec::new(), true, false)
        .encode()
        .expect("request encodes");
    assert!(
        !bare.contains("\"options\":"),
        "no per-command option is skipped on the wire: {bare}"
    );
}

/// Protocol v2 carried `--keymap` as two flat request fields
/// (`keymap`, `keymap_invalid`); v3 moved them into the `options`
/// group. A v2 client talking to this GUI must still get its flag: the
/// decode folds the legacy fields into [`CommandOptions::Keymap`], so
/// the rebuilt flags and the usage error match the v3 encoding exactly.
/// The legacy fields are deserialization-only and never re-serialized.
#[test]
fn legacy_v2_keymap_fields_fold_into_the_option_group() {
    use crate::cli_cmd::flags_from_request;

    let cases = [
        (
            r#"{"v":2,"id":3,"cmd":["key"],"args":["ctrl+c"],"json":true,"keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"}}"#,
            r#"{"v":3,"id":3,"cmd":["key"],"args":["ctrl+c"],"json":true,"options":{"kind":"keymap","keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"},"invalid":false}}"#,
        ),
        (
            r#"{"v":2,"id":4,"cmd":["key"],"args":["ctrl+c"],"keymap_invalid":true}"#,
            r#"{"v":3,"id":4,"cmd":["key"],"args":["ctrl+c"],"options":{"kind":"keymap","keymap":null,"invalid":true}}"#,
        ),
        (
            r#"{"v":2,"id":5,"cmd":["key"],"args":["ctrl+c"],"keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"},"keymap_invalid":true}"#,
            r#"{"v":3,"id":5,"cmd":["key"],"args":["ctrl+c"],"options":{"kind":"keymap","keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"},"invalid":true}}"#,
        ),
    ];
    for (legacy, current) in cases {
        let legacy = Request::decode(legacy).expect("v2 request decodes");
        let current = Request::decode(current).expect("v3 request decodes");
        assert_eq!(legacy.options, current.options);
        let legacy_flags = flags_from_request(&legacy);
        let current_flags = flags_from_request(&current);
        assert_eq!(legacy_flags, current_flags);
        assert_eq!(
            legacy_flags.options.usage_error(),
            current_flags.options.usage_error()
        );
        // Deserialization-only: the flat v2 spelling never comes back.
        let reencoded: serde_json::Value =
            serde_json::from_str(&legacy.encode().expect("re-encodes")).expect("json");
        assert!(reencoded.get("keymap").is_none(), "{reencoded}");
        assert!(reencoded.get("keymap_invalid").is_none(), "{reencoded}");
    }
}

/// The legacy flat fields only fill an absent `options` group: a v3
/// client's explicit group wins over a stray legacy field.
#[test]
fn v3_options_win_over_legacy_keymap_fields() {
    let decoded = Request::decode(
        r#"{"v":3,"id":6,"cmd":["key"],"args":[],"keymap_invalid":true,"options":{"kind":"compact","extended_l2":false}}"#,
    )
    .expect("mixed request decodes");
    assert_eq!(
        decoded.options,
        crate::cli_cmd::CommandOptions::Compact {
            extended_l2: Some(false),
            compress: false,
        }
    );
}

/// The optional VM target round-trips, and a request without one omits
/// the field on the wire (keeping the encoding byte-compatible for the
/// fields older versions had).
#[test]
fn a_request_round_trips_its_vm_target() {
    let mut request = Request::new(&["vm", "status"], Vec::new(), true, false);
    assert_eq!(request.v, PROTOCOL_VERSION);
    assert_eq!(request.vm, None);
    assert!(
        !request
            .encode()
            .expect("request encodes")
            .contains("\"vm\":"),
        "an absent vm is skipped on the wire: {}",
        request.encode().expect("request encodes")
    );

    request.vm = Some(String::from("other-vm"));
    let decoded =
        Request::decode(&request.encode().expect("request encodes")).expect("v2 request decodes");
    assert_eq!(decoded, request);
    assert_eq!(decoded.vm.as_deref(), Some("other-vm"));

    // v1 and v2 decode; anything newer is rejected by the gate.
    assert_eq!(
        Request::decode(r#"{"v":2,"id":7,"cmd":["vm","status"],"args":[],"vm":"other-vm"}"#)
            .expect("v2 literal decodes")
            .vm
            .as_deref(),
        Some("other-vm")
    );
    let mut future = request.clone();
    future.v = PROTOCOL_VERSION + 1;
    assert!(Request::decode(&future.encode().expect("request encodes")).is_err());
}

/// The fallback rule: in-process execution only when no instance was
/// reached. A connected-but-silent endpoint must surface as `Failed`
/// (the caller reports it), never as `NoInstance` (the caller runs the
/// command a second time while the instance still executes it).
#[test]
fn only_an_unreached_instance_allows_the_in_process_fallback() {
    use crate::pipe_proto::PipeAttempt;

    let unreached = PipeAttempt::classify(false, Err(String::from("connection refused")));
    assert!(matches!(unreached, PipeAttempt::NoInstance));

    let response = Response {
        v: PROTOCOL_VERSION,
        id: 1,
        ok: true,
        data: None,
        error: None,
        code: None,
        human: None,
    };
    let answered = PipeAttempt::classify(true, Ok(response));
    assert!(matches!(answered, PipeAttempt::Answered(reply) if reply.ok));

    let timed_out = PipeAttempt::classify(true, Err(String::from("timed out")));
    assert!(
        matches!(timed_out, PipeAttempt::Failed(reason) if reason.contains("timed out")),
        "a reached instance that timed out is a failure, not an absence"
    );
}

/// Per-command reply timeouts: only the exact parsed paths
/// `vm suspend` / `vm resume` / `vm create` / `vm import` wait
/// 900 s (migrating guest RAM, downloading an installer and
/// converting a disk all scale past the default); every other
/// command keeps the 120 s default — including look-alikes that
/// merely contain the words as a substring (`vm discard-suspend`).
#[test]
fn reply_timeout_is_long_only_for_suspend_resume_create_and_import() {
    use crate::pipe_proto::reply_timeout_for;
    use std::time::Duration;

    let long = Duration::from_secs(900);
    let default = Duration::from_secs(120);
    let cases: &[(&[&str], Duration)] = &[
        (&["vm", "suspend"], long),
        (&["vm", "resume"], long),
        (&["vm", "create"], long),
        (&["vm", "import"], long),
        (&["vm", "set"], default),
        (&["vm", "start"], default),
        (&["vm", "stop"], default),
        (&["vm", "delete"], default),
        (&["vm", "status"], default),
        (&["doctor"], default),
        (&["vm", "discard-suspend"], default),
        (&["vm", "force-stop"], default),
        (&["focus"], default),
        (&["ping"], default),
        (&["suspend"], default),
        (&["vm"], default),
        (&[], default),
        (&["vm", "Suspend"], default),
        (&["vm", "suspend", "extra"], default),
    ];
    for (command, expected) in cases {
        let owned: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        assert_eq!(
            reply_timeout_for(&owned),
            *expected,
            "{command:?} must wait {expected:?}"
        );
    }
}

/// Even with the long suspend budget, a reply that still never
/// arrives is a reached-instance `Failed` attempt — never
/// `NoInstance`, which would let the caller run the command a
/// second time in-process while the instance may still be
/// executing the first suspend/resume.
#[test]
fn a_timed_out_suspend_attempt_is_failed_not_no_instance() {
    use crate::pipe_proto::PipeAttempt;

    let timed_out = PipeAttempt::classify(
        true,
        Err(String::from("timed out waiting for the instance reply")),
    );
    assert!(
        matches!(timed_out, PipeAttempt::Failed(_)),
        "a timed-out suspend must not fall back to a second run, got {timed_out:?}"
    );
}

/// A listener that accepts and never answers must be reported as a
/// failed attempt after the short test timeout, not as "no instance".
#[cfg(not(windows))]
#[test]
fn silent_server_is_a_failure_not_an_absent_instance() {
    use crate::pipe_proto::PipeAttempt;
    use crate::pipe_proto::try_request_endpoint;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    let directory = tempfile::tempdir().expect("temp dir");
    let endpoint = directory
        .path()
        .join("silent.sock")
        .to_string_lossy()
        .into_owned();
    let listener = UnixListener::bind(&endpoint).expect("bind silent server");
    let server = std::thread::spawn(move || {
        let (_stream, _) = listener.accept().expect("accept");
        // Hold the connection open without replying until the client
        // has given up, then drop it.
        std::thread::sleep(Duration::from_millis(500));
    });

    let request = Request::new(&["vm", "status"], Vec::new(), false, false);
    let attempt = try_request_endpoint(&endpoint, &request, Duration::from_millis(150));
    assert!(
        matches!(attempt, PipeAttempt::Failed(_)),
        "silent server must be a failure, got {attempt:?}"
    );
    server.join().expect("silent server thread");
}

#[cfg(not(windows))]
#[test]
fn socket_dir_requires_an_absolute_xdg_runtime_dir() {
    use crate::pipe_proto::socket_base_dir;
    use std::path::{Path, PathBuf};

    let fallback = Path::new("/tmp/fallback");
    assert_eq!(
        socket_base_dir(Some(std::ffi::OsStr::new("/run/user/1000")), fallback),
        PathBuf::from("/run/user/1000")
    );
    // Relative or empty values are ignored, like an unset variable.
    for invalid in ["relative/dir", "", ".", "run/user"] {
        assert_eq!(
            socket_base_dir(Some(std::ffi::OsStr::new(invalid)), fallback),
            fallback.to_path_buf(),
            "{invalid:?} must fall back"
        );
    }
    assert_eq!(socket_base_dir(None, fallback), fallback.to_path_buf());
}

/// Windows endpoint keys must not depend on the spelling of the
/// same folder: case, trailing separators, forward slashes and the
/// `\\?\` extended-length prefix all fold to one key.
#[test]
fn windows_root_key_folds_case_separators_and_the_extended_prefix() {
    use crate::pipe_proto::normalize_windows_root_key;

    let expected = normalize_windows_root_key(r"C:\Foo\Bar");
    assert_eq!(expected, r"c:\foo\bar");
    for variant in [
        r"c:\foo\bar",
        r"C:\FOO\BAR\",
        r"\\?\C:\Foo\Bar",
        r"\\?\c:\foo\bar\",
        "C:/Foo/Bar/",
        "c:\\foo\\bar\\",
    ] {
        assert_eq!(
            normalize_windows_root_key(variant),
            expected,
            "{variant:?} must fold to the same key"
        );
    }
}

/// Trimming must stop at the drive root: `C:\` is a different
/// folder than an empty key, and stays `c:\`.
#[test]
fn windows_root_key_keeps_the_drive_root() {
    use crate::pipe_proto::normalize_windows_root_key;

    assert_eq!(normalize_windows_root_key(r"C:\"), r"c:\");
    assert_eq!(normalize_windows_root_key(r"\\?\C:\"), r"c:\");
    assert_eq!(normalize_windows_root_key("C:/"), r"c:\");
    assert_eq!(normalize_windows_root_key(r"C:\Foo\"), r"c:\foo");
}

/// `\\?\UNC\server\share\...` is the extended spelling of the
/// plain `\\server\share\...` UNC root and must fold to it,
/// share root included (its trailing separator still trims).
#[test]
fn windows_root_key_folds_the_extended_unc_prefix_to_plain_unc() {
    use crate::pipe_proto::normalize_windows_root_key;

    let expected = normalize_windows_root_key(r"\\Server\Share\Foo");
    assert_eq!(expected, r"\\server\share\foo");
    for variant in [
        r"\\?\UNC\Server\Share\Foo\",
        r"\\?\unc\server\share\foo",
        "//?/UNC/Server/Share/Foo/",
    ] {
        assert_eq!(
            normalize_windows_root_key(variant),
            expected,
            "{variant:?} must fold to the same key"
        );
    }
    assert_eq!(
        normalize_windows_root_key(r"\\?\UNC\Server\Share\"),
        r"\\server\share"
    );
}

/// End to end on Windows: spelling variants of one (even
/// nonexistent, so canonicalize falls back) root name one pipe.
#[cfg(windows)]
#[test]
fn endpoint_for_root_ignores_windows_spelling_variants() {
    use crate::pipe_proto::endpoint_for_root;
    use std::path::Path;

    let expected = endpoint_for_root(Path::new(r"C:\Foo\Bar"));
    for variant in [r"c:\foo\bar", r"C:\FOO\BAR\", r"\\?\C:\Foo\Bar"] {
        assert_eq!(
            endpoint_for_root(Path::new(variant)),
            expected,
            "{variant:?} must name the same endpoint"
        );
    }
}

/// The reply's `code` is additive: a response without one (an older
/// instance) decodes with `None`, an absent code is skipped when
/// re-encoding, and a usage code survives the round trip so the client
/// can exit 2 instead of the old flat 1.
#[test]
fn response_exit_code_is_optional_and_round_trips() {
    let old = Response::decode(r#"{"v":2,"id":7,"ok":false,"error":"bad"}"#)
        .expect("old response decodes");
    assert_eq!(old.code, None);
    assert!(
        !old.encode().expect("re-encodes").contains("\"code\":"),
        "an absent code is skipped on the wire"
    );

    let usage = Response {
        v: PROTOCOL_VERSION,
        id: 8,
        ok: false,
        data: Some(serde_json::json!({ "error": "bad" })),
        error: Some(String::from("bad")),
        code: Some(2),
        human: None,
    };
    let encoded = usage.encode().expect("response encodes");
    assert!(encoded.contains("\"code\":2"), "{encoded}");
    assert_eq!(Response::decode(&encoded).expect("decodes"), usage);
}

/// Protocol v4 carries `launch_app`: the canonical envelope round-trips
/// with `target` and `vm`, the compact contract spelling decodes to the
/// same request, and v3 requests (no target) still decode with
/// `target: None`.
#[test]
fn launch_app_v4_round_trips_and_v3_requests_still_decode() {
    assert_eq!(PROTOCOL_VERSION, 4);
    let mut request = Request::new(&["launch_app"], Vec::new(), false, false);
    request.vm = Some(String::from("macos-tahoe"));
    request.target = Some(String::from("com.apple.Safari"));
    let encoded = request.encode().expect("encodes");
    assert!(
        encoded.contains(r#""target":"com.apple.Safari""#),
        "{encoded}"
    );
    assert_eq!(Request::decode(&encoded).expect("decodes"), request);

    let alias = Request::decode(
        r#"{"version":4,"request":"launch_app","vm":"macos-tahoe","target":"com.apple.Safari"}"#,
    )
    .expect("contract spelling decodes");
    assert_eq!(alias.cmd, vec![String::from("launch_app")]);
    assert_eq!(alias.vm.as_deref(), Some("macos-tahoe"));
    assert_eq!(alias.target.as_deref(), Some("com.apple.Safari"));
    assert_eq!(alias.v, PROTOCOL_VERSION);

    let alias_no_vm = Request::decode(
        r#"{"version":4,"request":"launch_app","vm":null,"target":"/Applications/Safari.app"}"#,
    )
    .expect("null vm decodes");
    assert_eq!(alias_no_vm.vm, None);
    assert_eq!(
        alias_no_vm.target.as_deref(),
        Some("/Applications/Safari.app")
    );

    // A v3 command request has no target and decodes unchanged.
    let v3 = Request::decode(r#"{"v":3,"id":7,"cmd":["vm","status"],"args":[],"vm":"other-vm"}"#)
        .expect("v3 request decodes");
    assert_eq!(v3.v, 3);
    assert_eq!(v3.target, None);
    assert_eq!(v3.vm.as_deref(), Some("other-vm"));
    // Command requests never grow a target field on the wire.
    let bare = Request::new(&["ping"], Vec::new(), false, false)
        .encode()
        .expect("encodes");
    assert!(!bare.contains("\"target\""), "{bare}");

    // The alias only accepts the current protocol version.
    assert!(
        Request::decode(r#"{"version":3,"request":"launch_app","target":"com.apple.Safari"}"#)
            .is_err()
    );
    // Future protocol versions are still rejected.
    let mut future = request.clone();
    future.v = PROTOCOL_VERSION + 1;
    assert!(Request::decode(&future.encode().expect("encodes")).is_err());
}

/// Protocol v4 carries the additive `install_app` request: the installer
/// path rides the standard `args` array with the optional `vm`, and older
/// requests keep their exact shape.
#[test]
fn install_app_v4_request_round_trips_without_changing_other_requests() {
    let mut request = Request::new(
        &["install_app"],
        vec![String::from("/Users/u/Downloads/Foo.dmg")],
        false,
        false,
    );
    request.vm = Some(String::from("macos-tahoe"));
    let encoded = request.encode().expect("encodes");
    assert!(encoded.contains(r#""v":4"#), "{encoded}");
    assert!(!encoded.contains("\"target\""), "{encoded}");
    assert_eq!(Request::decode(&encoded).expect("decodes"), request);

    // A v3 request with the same shape still decodes without newer fields.
    let v3 = Request::decode(
        r#"{"v":3,"id":2,"cmd":["install_app"],"args":["C:\\Installer.pkg"],"vm":"vm"}"#,
    )
    .expect("legacy request decodes");
    assert_eq!(v3.v, 3);
    assert_eq!(v3.args, vec![String::from("C:\\Installer.pkg")]);
    assert_eq!(v3.target, None);
}

/// The client refuses a request past the shared cap before writing a
/// byte, with a clear message (the server would otherwise see a
/// truncated line).
#[test]
fn an_oversized_request_is_refused_before_it_is_sent() {
    use crate::pipe_proto::{MAX_REQUEST_BYTES, Request, exchange};

    let request = Request::new(
        &["type"],
        vec![String::from("x").repeat(MAX_REQUEST_BYTES)],
        false,
        false,
    );
    let mut sink = std::io::Cursor::new(Vec::new());
    let error = exchange(&mut sink, &request).expect_err("must refuse");
    assert!(error.contains("too large"), "{error}");
    assert!(sink.into_inner().is_empty(), "nothing was written");
}

/// The no-instance cache: a miss is remembered only for its endpoint and
/// only for the TTL, so a burst of commands skips the connect spin while a
/// GUI that starts a moment later is still found.
#[test]
fn no_instance_misses_are_cached_for_a_short_ttl() {
    use crate::pipe_proto::MissCache;
    use std::time::{Duration, Instant};

    let cache = MissCache::new(Duration::from_secs(1));
    let start = Instant::now();
    assert!(
        !cache.recently_missed("pipe-a", start),
        "nothing cached yet"
    );
    cache.note_miss("pipe-a", start);
    assert!(cache.recently_missed("pipe-a", start + Duration::from_millis(999)));
    assert!(
        !cache.recently_missed("pipe-a", start + Duration::from_secs(1)),
        "the miss expires at the TTL"
    );
    assert!(
        !cache.recently_missed("pipe-b", start),
        "another endpoint is not covered by pipe-a's miss"
    );
    cache.note_miss("pipe-b", start);
    cache.clear("pipe-b");
    assert!(
        !cache.recently_missed("pipe-b", start),
        "a successful connect clears the miss"
    );
}

/// `WaitNamedPipeW` reports all-instances-busy as `ERROR_SEM_TIMEOUT`,
/// and a racing `CreateFileW` as `ERROR_PIPE_BUSY`; both must keep the
/// full grace instead of looking absent.
#[cfg(windows)]
#[test]
fn busy_wait_errors_keep_the_grace() {
    use crate::pipe_proto::wait_error_is_busy;
    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT,
    };

    assert!(wait_error_is_busy(ERROR_SEM_TIMEOUT));
    assert!(wait_error_is_busy(ERROR_PIPE_BUSY));
    assert!(!wait_error_is_busy(ERROR_FILE_NOT_FOUND));
    assert!(!wait_error_is_busy(0));
}
