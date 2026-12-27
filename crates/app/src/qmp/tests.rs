use super::{
    SessionKey, TCP_DIAL_ADDR_IN_USE_ATTEMPTS, canonical_host_chord, connect_tcp_loopback,
    is_transient_addr_in_use, parse_key_chord, parse_key_chord_mods, retry_transient_addr_in_use,
    validate_key_binding,
};
use reims_core::prelude::{KeyBinding, KeymapConfig, ModTarget};

fn chord(text: &str, keymap: &KeymapConfig) -> Vec<String> {
    parse_key_chord(text, keymap).expect("chord parses")
}

#[test]
fn raw_keymap_keeps_host_modifiers_and_spells_cmd_as_meta_l() {
    let raw = KeymapConfig::raw();
    for spelling in ["cmd+c", "meta+c", "command+c", "super+c", "win+c"] {
        assert_eq!(chord(spelling, &raw), ["meta_l", "c"], "{spelling}");
    }
    assert_eq!(chord("option+c", &raw), ["alt", "c"]);
    assert_eq!(chord("ctrl+c", &raw), ["ctrl", "c"]);
    assert_eq!(chord("ctrl+alt+delete", &raw), ["ctrl", "alt", "delete"]);
    assert_eq!(chord("CTRL+C", &raw), ["ctrl", "c"]);
    assert_eq!(chord("ctrl + c", &raw), ["ctrl", "c"]);
    assert!(parse_key_chord("ctrl++alt", &raw).is_err());
}

#[test]
fn macos_keymap_sends_host_ctrl_as_guest_cmd() {
    let mac = KeymapConfig::macos();
    assert_eq!(chord("ctrl+c", &mac), ["meta_l", "c"]);
    assert_eq!(chord("ctrl+alt+delete", &mac), ["meta_l", "alt", "delete"]);
    assert_eq!(chord("ctrl_r+c", &mac), ["meta_r", "c"]);
    assert_eq!(chord("cmd+c", &mac), ["meta_l", "c"]);
    // An explicit guest-side meta token is never remapped.
    assert_eq!(chord("meta_r+c", &mac), ["meta_r", "c"]);
}

#[test]
fn per_modifier_targets_remap_or_drop_their_group() {
    let mut custom = KeymapConfig::raw();
    custom.alt = ModTarget::Ctrl;
    custom.super_key = ModTarget::None;
    assert_eq!(chord("option+c", &custom), ["ctrl", "c"]);
    assert_eq!(chord("alt_r+c", &custom), ["ctrl_r", "c"]);
    assert_eq!(chord("cmd+c", &custom), ["c"]);
    assert!(parse_key_chord("win", &custom).is_err());
    assert_eq!(chord("shift+cmd+a", &custom), ["shift", "a"]);

    // The Shift row itself: dropped when its target is None.
    let mut no_shift = KeymapConfig::raw();
    no_shift.shift = ModTarget::None;
    assert_eq!(chord("shift+a", &no_shift), ["a"]);
}

fn binding(host: &str, guest: &str) -> KeyBinding {
    KeyBinding {
        host: String::from(host),
        guest: String::from(guest),
    }
}

#[test]
fn canonical_host_chord_collapses_aliases_and_orders_modifiers() {
    let canon = |text: &str| canonical_host_chord(text).expect("canonical");
    assert_eq!(canon("alt+spc"), "alt+space");
    assert_eq!(canon("ALT+SPACE"), "alt+space");
    assert_eq!(canon("option+space"), "alt+space");
    assert_eq!(canon("cmd+space"), "super+space");
    assert_eq!(canon("ctrl+alt+delete"), "ctrl+alt+delete");
    assert_eq!(canon("super+shift+control+alt+x"), "ctrl+alt+shift+super+x");
    assert_eq!(canon("ctrl+ctrl+c"), "ctrl+c");
    assert_eq!(canon("ret"), "enter");
    assert_eq!(canon("esc"), "escape");
    assert!(canonical_host_chord("ctrl++alt").is_err());
}

#[test]
fn exact_binding_wins_and_guest_is_literal_under_mac_mods() {
    let mut keymap = KeymapConfig::macos();
    keymap.bindings = vec![binding("alt+space", "cmd+space")];
    assert_eq!(chord("alt+space", &keymap), ["meta_l", "spc"]);
    assert_eq!(chord("ALT+SPACE", &keymap), ["meta_l", "spc"]);
    // A matched guest ctrl stays ctrl even under the Mac preset:
    // bindings name the final guest intent, aliases only.
    keymap.bindings = vec![binding("alt+x", "ctrl+x")];
    assert_eq!(chord("alt+x", &keymap), ["ctrl", "x"]);
    // The mods-only pipeline never sees bindings.
    assert_eq!(
        parse_key_chord_mods("alt+space", &KeymapConfig::raw()).expect("mods"),
        ["alt", "spc"]
    );
}

#[test]
fn every_modifier_row_offers_every_target_side_preserving() {
    // The uniform target set: each group can become any modifier (or
    // none), right-side tokens keep their side.
    let mut keymap = KeymapConfig::raw();
    keymap.ctrl = ModTarget::Shift;
    keymap.alt = ModTarget::Ctrl;
    keymap.super_key = ModTarget::Alt;
    keymap.shift = ModTarget::Meta;
    assert_eq!(chord("ctrl+c", &keymap), ["shift", "c"]);
    assert_eq!(chord("ctrl_r+c", &keymap), ["shift_r", "c"]);
    assert_eq!(chord("alt+c", &keymap), ["ctrl", "c"]);
    assert_eq!(chord("alt_r+c", &keymap), ["ctrl_r", "c"]);
    assert_eq!(chord("cmd+c", &keymap), ["alt", "c"]);
    assert_eq!(chord("shift+c", &keymap), ["meta_l", "c"]);
    assert_eq!(chord("shift_r+c", &keymap), ["meta_r", "c"]);

    let mut bare = KeymapConfig::raw();
    bare.ctrl = ModTarget::None;
    bare.alt = ModTarget::None;
    bare.super_key = ModTarget::None;
    bare.shift = ModTarget::None;
    assert_eq!(chord("ctrl+alt+shift+cmd+x", &bare), ["x"]);
}

#[test]
fn star_bindings_are_invalid_and_skipped() {
    let mut keymap = KeymapConfig::raw();
    keymap.bindings = vec![
        binding("ctrl+*", "cmd+*"),
        binding("alt+space", "cmd+space"),
    ];
    // The star rule never matches; the exact rule still applies.
    assert_eq!(chord("ctrl+c", &keymap), ["ctrl", "c"]);
    assert_eq!(chord("alt+space", &keymap), ["meta_l", "spc"]);
    assert!(validate_key_binding("ctrl+*", "cmd+*").is_err());
    assert!(validate_key_binding("ctrl+c", "cmd+*").is_err());
}

#[test]
fn session_key_ignores_the_port_when_the_socket_matches() {
    let socket = std::path::PathBuf::from("qmp.sock");
    let preview = SessionKey::new(Some(socket.clone()), 4444);
    let input = SessionKey::new(Some(socket), 0);
    assert_eq!(preview, input, "same socket is the same session");
    assert_eq!(
        preview.port, 4444,
        "the dial port is kept as-is for the TCP fallback, not zeroed"
    );

    let tcp_a = SessionKey::new(None, 4444);
    let tcp_b = SessionKey::new(None, 0);
    assert_ne!(tcp_a, tcp_b, "without a socket the port is the address");
}

#[test]
fn addr_in_use_classification_matches_kind_and_the_windows_raw_code() {
    let in_use = std::io::Error::new(std::io::ErrorKind::AddrInUse, "ephemeral port collision");
    assert!(is_transient_addr_in_use(&in_use));
    let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "no listener");
    assert!(!is_transient_addr_in_use(&refused));
    #[cfg(windows)]
    {
        // WSAEADDRINUSE: the raw code matters even where the kind
        // mapping differs; 10061 (connection refused) must not retry.
        assert!(is_transient_addr_in_use(
            &std::io::Error::from_raw_os_error(10048)
        ));
        assert!(!is_transient_addr_in_use(
            &std::io::Error::from_raw_os_error(10061)
        ));
    }
}

#[test]
fn addr_in_use_retry_succeeds_after_transient_failures() {
    let mut calls = 0usize;
    let result = retry_transient_addr_in_use(|| {
        calls += 1;
        if calls < 3 {
            Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "ephemeral port collision",
            ))
        } else {
            Ok(())
        }
    });
    result.expect("third attempt connects");
    assert_eq!(calls, 3);
}

#[test]
fn addr_in_use_retry_stops_at_the_attempt_budget() {
    let mut calls = 0usize;
    let error = retry_transient_addr_in_use(|| {
        calls += 1;
        Err::<(), std::io::Error>(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "ephemeral port collision",
        ))
    })
    .expect_err("budget exhausted");
    assert_eq!(calls, TCP_DIAL_ADDR_IN_USE_ATTEMPTS);
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
}

#[test]
fn non_addr_in_use_errors_are_not_retried() {
    let mut calls = 0usize;
    let error = retry_transient_addr_in_use(|| {
        calls += 1;
        Err::<(), std::io::Error>(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "no listener",
        ))
    })
    .expect_err("refusal surfaces at once");
    assert_eq!(calls, 1);
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
}

#[test]
fn tcp_loopback_dial_connects_to_a_listener() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let stream = connect_tcp_loopback(address, std::time::Duration::from_millis(500))
        .expect("dial succeeds");
    assert_eq!(stream.peer_addr().expect("peer"), address);
}

#[test]
fn session_falls_back_to_tcp_and_redials_for_a_different_port() {
    use super::{
        FakeAction, QmpStream, ResolvedEndpoint, expect_success, invalidate_qmp_session,
        lock_for_test, lock_unpoisoned, read_reply, send, serve_fake_qmp, with_qmp_session,
    };
    use std::io::BufReader;
    let _session_lock = lock_for_test();
    let directory = tempfile::tempdir().expect("temp dir");
    // The socket path does not exist: the dial must fall back to TCP.
    let socket = directory.path().join("no-such-qmp.sock");
    let first_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("first listener");
    let first_port = first_listener.local_addr().expect("address").port();
    let second_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("second listener");
    let second_port = second_listener.local_addr().expect("address").port();
    let accepts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_accepts = accepts.clone();
    // Serve both dials: the redial for the second port arrives as a
    // second accepted connection once the first is dropped.
    let server = std::thread::spawn(move || {
        for listener in [first_listener, second_listener] {
            let (stream, _) = listener.accept().expect("accept");
            server_accepts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            serve_fake_qmp(stream, |_request, _captured| {
                FakeAction::Reply(serde_json::json!({ "return": {} }))
            });
        }
    });
    fn ping(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
        send(reader, &serde_json::json!({ "execute": "query-status" }))?;
        expect_success(read_reply(reader)?)
    }
    let key = SessionKey::new(Some(socket.clone()), first_port);
    with_qmp_session(&key, ping).expect("session opens via TCP fallback");
    // The cached entry records the endpoint actually dialed.
    {
        let guard = lock_unpoisoned(&super::QMP_SESSION);
        let resolved = guard.as_ref().map(|(_, resolved, _, _)| *resolved);
        assert_eq!(resolved, Some(ResolvedEndpoint::Tcp(first_port)));
    }
    // Same socket, different port: the keys compare equal, but the
    // cached session resolved to TCP(first_port), so it is not
    // reusable for this port — it is dropped and redialed.
    let same_socket_other_port = SessionKey::new(Some(socket), second_port);
    with_qmp_session(&same_socket_other_port, ping).expect("session redials");
    {
        let guard = lock_unpoisoned(&super::QMP_SESSION);
        let resolved = guard.as_ref().map(|(_, resolved, _, _)| *resolved);
        assert_eq!(resolved, Some(ResolvedEndpoint::Tcp(second_port)));
    }
    invalidate_qmp_session();
    server.join().expect("server thread");
    assert_eq!(
        accepts.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "the different port must redial instead of reusing the TCP session"
    );
}

#[test]
fn session_resolved_to_the_socket_is_reusable_for_any_port() {
    use super::{
        FakeAction, QmpStream, ResolvedEndpoint, expect_success, invalidate_qmp_session,
        lock_for_test, lock_unpoisoned, read_reply, send, serve_fake_qmp, with_qmp_session,
    };
    use std::io::BufReader;
    let _session_lock = lock_for_test();
    let directory = tempfile::tempdir().expect("temp dir");
    let socket = directory.path().join("qmp.sock");
    let listener = super::bind_fake_qmp_socket(&socket).expect("socket listener");
    let accepts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_accepts = accepts.clone();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        server_accepts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        serve_fake_qmp(stream, |_request, _captured| {
            FakeAction::Reply(serde_json::json!({ "return": {} }))
        })
    });
    fn ping(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
        send(reader, &serde_json::json!({ "execute": "query-status" }))?;
        expect_success(read_reply(reader)?)
    }
    let key = SessionKey::new(Some(socket.clone()), 0);
    with_qmp_session(&key, ping).expect("session opens via the socket");
    {
        let guard = lock_unpoisoned(&super::QMP_SESSION);
        let resolved = guard.as_ref().map(|(_, resolved, _, _)| *resolved);
        assert_eq!(resolved, Some(ResolvedEndpoint::Socket));
    }
    // A socket-resolved session is reusable whatever port the
    // incoming key carries: no second connection is accepted.
    let other_port = SessionKey::new(Some(socket), 4444);
    with_qmp_session(&other_port, ping).expect("socket session reused");
    invalidate_qmp_session();
    server.join().expect("server thread");
    assert_eq!(accepts.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Ownership waits are bounded: a private dial gives up at its deadline,
/// a session rides out brief contention, and a session skips a private
/// owner at once.
#[test]
fn socket_ownership_waits_are_bounded_and_skip_a_private_owner() {
    let _session_lock = super::lock_for_test();
    use super::QmpSocketOwner;
    use std::time::Duration;
    let socket = std::path::Path::new("test-qmp-owner.sock");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _held = QmpSocketOwner::try_acquire(socket).expect("socket free");
        ready_tx.send(()).expect("ready");
        std::thread::sleep(Duration::from_millis(400));
    });
    ready_rx.recv().expect("holder owns the socket");
    assert!(QmpSocketOwner::acquire_timeout(Duration::from_millis(50), socket).is_none());
    assert!(QmpSocketOwner::acquire_session(Duration::from_secs(2), socket).is_some());
    holder.join().expect("holder thread");
    let _private = QmpSocketOwner::acquire_timeout(Duration::ZERO, socket).expect("socket free");
    let skipped = std::thread::spawn(|| {
        QmpSocketOwner::acquire_session(Duration::from_secs(2), socket).is_none()
    });
    assert!(skipped.join().expect("skipper thread"));
}

/// A private connection on one VM's QMP socket never blocks another VM's
/// socket (regression local/416).
#[test]
fn distinct_qmp_sockets_are_owned_independently() {
    let _session_lock = super::lock_for_test();
    use super::{QmpSocketOwner, socket_owned_for};
    let first = std::path::Path::new("vm-a/qmp.sock");
    let second = std::path::Path::new("vm-b/qmp.sock");
    let owner_a = QmpSocketOwner::acquire_timeout(std::time::Duration::ZERO, first)
        .expect("first socket free");
    assert!(socket_owned_for(first));
    assert!(!socket_owned_for(second));
    let owner_b = QmpSocketOwner::try_acquire(second)
        .expect("a second VM's socket stays free while the first is owned");
    assert!(socket_owned_for(second));
    drop(owner_a);
    assert!(!socket_owned_for(first));
    assert!(socket_owned_for(second));
    drop(owner_b);
    assert!(!socket_owned_for(second));
}

/// A private suspend connection owns the QMP socket for its whole
/// life: a preview session dialed meanwhile is refused as busy (no
/// second client reaches the listener), and once the private
/// connection is gone a session opens normally.
#[test]
fn qmp_preview_never_dials_while_a_private_suspend_connection_owns_the_socket() {
    use super::fake::FakeQmpListener;
    use super::{
        FakeAction, QmpBusy, SessionKey, bind_fake_qmp_socket, connect_unix, expect_success,
        lock_for_test, read_reply, send, serve_fake_qmp, socket_owned, socket_owned_for,
        wake_fake_qmp_listener, with_qmp_session,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let _session_lock = lock_for_test();
    let directory = tempfile::tempdir().expect("temp dir");
    let socket = directory.path().join("qmp.sock");
    let listener = bind_fake_qmp_socket(&socket).expect("socket listener");
    let accepts = std::sync::Arc::new(AtomicUsize::new(0));
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let server_accepts = accepts.clone();
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        loop {
            let stream = listener.fake_accept().expect("accept");
            if server_stop.load(Ordering::SeqCst) {
                break;
            }
            server_accepts.fetch_add(1, Ordering::SeqCst);
            serve_fake_qmp(stream, |_request, _captured| FakeAction::AutoReply);
        }
    });

    // The suspend dial: this connection owns the socket while it lives.
    let private = connect_unix(&socket, std::time::Duration::from_secs(2))
        .expect("private suspend connection");
    assert!(socket_owned());
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "the private dial is the only accepted client"
    );

    // A preview (any session) meanwhile must be refused before dialing:
    // no second connection may queue on QEMU's single-client slot.
    let key = SessionKey::new(Some(socket.clone()), 0);
    let busy = with_qmp_session(&key, |_reader| Ok(())).expect_err("session refused");
    assert_eq!(busy, QmpBusy::MESSAGE);
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "the refused preview never dialed"
    );

    // Releasing the private connection frees the socket for a session.
    drop(private);
    assert!(!socket_owned_for(&socket));
    with_qmp_session(&key, |reader| {
        send(reader, &serde_json::json!({ "execute": "query-status" }))?;
        expect_success(read_reply(reader)?)
    })
    .expect("session opens after the private connection ends");
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        2,
        "the session dialed exactly once after release"
    );

    super::invalidate_qmp_session();
    stop.store(true, Ordering::SeqCst);
    wake_fake_qmp_listener(&socket).expect("wake listener");
    server.join().expect("server thread");
}

/// One op that QEMU never answers is dropped at the op budget instead
/// of holding the single QMP socket for the whole session timeout: the
/// next IME key or paste does not queue behind a wedged command.
#[test]
fn a_stuck_session_op_is_dropped_at_the_op_timeout() {
    use super::{SessionKey, lock_for_test, with_qmp_session_io};
    use std::io::{BufRead, BufReader, Write};
    use std::time::{Duration, Instant};

    let _session_lock = lock_for_test();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let port = listener.local_addr().expect("address").port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        stream
            .write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11}}}}\n")
            .expect("greeting");
        stream.flush().expect("greeting flush");
        let mut line = String::new();
        reader.read_line(&mut line).expect("capabilities");
        stream
            .write_all(b"{\"return\":{}}\n")
            .expect("capabilities reply");
        stream.flush().expect("capabilities flush");
        let mut line = String::new();
        reader.read_line(&mut line).expect("op command");
        // Never answer the op: the client must give up on its budget.
        std::thread::sleep(Duration::from_millis(400));
    });
    let started = Instant::now();
    let key = SessionKey::new(None, port);
    let error = with_qmp_session_io(&key, Duration::from_millis(100), |reader| {
        super::send(reader, &serde_json::json!({ "execute": "screendump" }))?;
        super::expect_success(super::read_reply(reader)?)
    })
    .expect_err("the stalled op times out");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "bounded by the op budget, not the 10 s session timeout: {:?}",
        started.elapsed()
    );
    assert!(error.contains("QMP read failed"), "{error}");
    server.join().expect("server thread");
}

#[test]
fn binding_validation_rejects_stars_and_empty_parts() {
    assert_eq!(
        validate_key_binding("ALT+SPACE", "cmd+space").expect("exact ok"),
        "alt+space"
    );
    assert!(validate_key_binding("", "cmd+c").is_err());
    assert!(validate_key_binding("alt+space", "").is_err());
    assert!(validate_key_binding("alt++space", "cmd+space").is_err());
    assert!(validate_key_binding("alt+space", "cmd++space").is_err());
}

/// Finds a bundled `qemu-system-x86_64` for the real-QEMU proof: the
/// `REIMS_QEMU_BIN` override first, then the first
/// `engines/<id>/bin/qemu-system-x86_64(.exe)` under the repo root
/// (two levels up from this crate). `None` skips the test on machines
/// without an engine bundle, mirroring the other presence-gated tests.
fn bundled_qemu() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("REIMS_QEMU_BIN") {
        let path = std::path::PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    let binary = if cfg!(windows) {
        "qemu-system-x86_64.exe"
    } else {
        "qemu-system-x86_64"
    };
    let engines = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("engines");
    let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(&engines)
        .ok()?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path().join("bin").join(binary))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.into_iter().next()
}

/// Reads QMP lines until a command reply (`return`/`error`) arrives,
/// skipping asynchronous events, like [`super::read_reply`] does for
/// a socket — but over the child's stdout.
fn read_reply(reader: &mut std::io::BufReader<std::process::ChildStdout>) -> serde_json::Value {
    use std::io::BufRead as _;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("qemu stdout");
        assert!(read > 0, "qemu closed the QMP stdio connection");
        let value: serde_json::Value =
            serde_json::from_str(line.trim()).expect("qemu reply is JSON");
        if value.get("return").is_some() || value.get("error").is_some() {
            return value;
        }
    }
}

/// Sends one command to the child QEMU and returns its reply.
fn command(
    stdin: &mut std::process::ChildStdin,
    reader: &mut std::io::BufReader<std::process::ChildStdout>,
    command: &serde_json::Value,
) -> serde_json::Value {
    use std::io::Write as _;
    writeln!(stdin, "{command}").expect("write to qemu");
    stdin.flush().expect("flush to qemu");
    read_reply(reader)
}

/// Proves the parser's output against a real bundled QEMU: the chords
/// it builds for `cmd+c` (raw keymap) and `ctrl+c` (macOS keymap) are
/// accepted by `send-key` on a headless machine with no guest OS.
///
/// Honest limit: this proves QEMU accepts and forwards the chord to
/// its keyboard device. It does not prove a booted macOS performs
/// Copy — that needs a real guest, which CI does not have.
#[test]
#[ignore = "needs a bundled qemu-system binary under engines/ (or REIMS_QEMU_BIN)"]
fn real_qemu_accepts_parsed_key_chords() {
    use std::io::BufReader;
    let Some(qemu) = bundled_qemu() else {
        return;
    };
    let mut child = std::process::Command::new(&qemu)
        .args([
            "-display",
            "none",
            "-qmp",
            "stdio",
            "-machine",
            "none",
            "-m",
            "16",
            "-nodefaults",
            "-no-reboot",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn qemu");
    let mut stdin = child.stdin.take().expect("qemu stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("qemu stdout"));

    // The greeting is one line before any reply is read.
    {
        use std::io::BufRead as _;
        let mut greeting = String::new();
        reader.read_line(&mut greeting).expect("qemu greeting");
        assert!(greeting.contains("\"QMP\""), "{greeting}");
    }
    let hello = command(
        &mut stdin,
        &mut reader,
        &serde_json::json!({ "execute": "qmp_capabilities" }),
    );
    assert!(hello.get("return").is_some(), "{hello}");

    // The schema is why the parser spells Cmd as meta_l: this QEMU's
    // QKeyCode enum has meta_l/meta_r and no bare "meta".
    let schema = command(
        &mut stdin,
        &mut reader,
        &serde_json::json!({ "execute": "query-qmp-schema" }),
    );
    let schema_text = schema.to_string();
    assert!(schema_text.contains("\"meta_l\""), "schema lists meta_l");
    assert!(
        !schema_text.contains("\"meta\""),
        "schema must not list a bare meta qcode"
    );

    for (label, keys) in [
        (
            "cmd+c (raw)",
            parse_key_chord("cmd+c", &KeymapConfig::raw()).expect("raw chord"),
        ),
        (
            "ctrl+c (mac)",
            parse_key_chord("ctrl+c", &KeymapConfig::macos()).expect("mac chord"),
        ),
    ] {
        let reply = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({
                "execute": "send-key",
                "arguments": {
                    "keys": keys
                        .iter()
                        .map(|key| serde_json::json!({ "type": "qcode", "data": key }))
                        .collect::<Vec<_>>(),
                    "hold-time": 100,
                },
            }),
        );
        assert!(reply.get("return").is_some(), "{label} rejected: {reply}");
    }

    let _ = command(
        &mut stdin,
        &mut reader,
        &serde_json::json!({ "execute": "quit" }),
    );
    drop(stdin);
    let status = child.wait().expect("qemu exits");
    assert!(status.success(), "qemu status {status}");
}
