use super::*;

fn test_runtime(dir: &Path) -> (ShareRuntime, PathBuf) {
    let home = dir.join("home");
    let state = home.join("state");
    fs::create_dir_all(&state).expect("state dir");
    let config = super::super::AgentConfig::new("127.0.0.1:9", "secret", state.clone())
        .with_home_dir(home.clone());
    let runtime = ShareRuntime {
        config,
        client: BridgeClient::new("127.0.0.1:9", "secret"),
        backend: Arc::new(RealMountBackend::new(
            "http://127.0.0.1:9",
            "secret",
            &state,
        )),
    };
    (runtime, home)
}

#[test]
fn cred_field_is_big_endian_length_plus_bytes() {
    // Golden bytes of the shell cred_field for the mount user.
    assert_eq!(
        RealMountBackend::cred_field("reims"),
        vec![0, 0, 0, 5, b'r', b'e', b'i', b'm', b's']
    );
    assert_eq!(RealMountBackend::cred_field(""), vec![0, 0, 0, 0]);
    let multibyte = RealMountBackend::cred_field("é");
    // Length counts BYTES (printf '%s' | wc -c), not chars.
    assert_eq!(multibyte, vec![0, 0, 0, 2, 0xC3, 0xA9]);
}

#[test]
fn base64_encode_matches_the_shell_spelling() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
    assert_eq!(base64_encode(b"sub/note.txt"), "c3ViL25vdGUudHh0");
}

#[test]
fn valid_root_id_matches_the_shell_class() {
    assert!(valid_root_id("extra"));
    assert!(valid_root_id("a.b_c-1"));
    assert!(!valid_root_id(""));
    assert!(!valid_root_id("."));
    assert!(!valid_root_id(".."));
    assert!(!valid_root_id("a/b"));
    assert!(!valid_root_id("a b"));
    assert!(!valid_root_id("привет"));
}

#[test]
fn root_paths_match_the_shell_layout() {
    let home = Path::new("/home/guest");
    let state = Path::new("/home/guest/.local/share/reims");
    assert_eq!(
        root_link_path(home, "share"),
        Path::new("/home/guest/ReimsShare")
    );
    assert_eq!(
        root_link_path(home, "extra"),
        Path::new("/home/guest/ReimsShare-extra")
    );
    assert_eq!(root_node_path(state, "share"), state.join("mount-node"));
    assert_eq!(
        root_node_path(state, "extra"),
        state.join("mount-node-extra")
    );
    assert_eq!(root_sync_path(state, "share"), state.join("share-sync"));
    assert_eq!(
        root_sync_path(state, "extra"),
        state.join("share-sync-extra")
    );
    assert_eq!(root_dav_path("share"), "/dav");
    assert_eq!(root_dav_path("extra"), "/davf/extra");
}

#[test]
fn root_mode_defaults_to_sync_and_persists_without_newline() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, _home) = test_runtime(dir.path());
    assert_eq!(runtime.root_mode("share"), RootMode::Sync, "missing file");
    runtime.set_root_mode("share", RootMode::Webdav);
    assert_eq!(runtime.root_mode("share"), RootMode::Webdav);
    assert_eq!(
        fs::read_to_string(runtime.state_path("mount-mode-share")).expect("mode file"),
        "webdav",
        "no trailing newline, like the shell printf"
    );
    runtime.set_root_mode("share", RootMode::Sync);
    assert_eq!(
        fs::read_to_string(runtime.state_path("mount-mode-share")).expect("mode file"),
        "sync"
    );
    fs::write(runtime.state_path("mount-mode-share"), "bogus").expect("seed");
    assert_eq!(runtime.root_mode("share"), RootMode::Sync, "unknown value");
    fs::write(runtime.state_path("mount-mode-share"), "webdav\n").expect("seed");
    assert_eq!(
        runtime.root_mode("share"),
        RootMode::Webdav,
        "trailing newline tolerated like $(cat)"
    );
}

#[test]
fn listing_shows_mounted_matches_only_the_exact_mountpoint() {
    let listing = "\
        /dev/disk1s1 on / (apfs, sealed, local, journaled)\n\
        //reims@10.0.2.2/dav on /Users/guest/.local/share/reims/mount-node (webdav, nodev, nosuid)\n\
        //reims@10.0.2.2/davf/x on /Users/guest/My Share (webdav, nodev)\n";
    assert!(listing_shows_mounted(
        listing,
        Path::new("/Users/guest/.local/share/reims/mount-node")
    ));
    assert!(
        listing_shows_mounted(listing, Path::new("/Users/guest/My Share")),
        "a mountpoint with a space still matches literally"
    );
    // A sibling sharing the path as a prefix is not this mount:
    // the required ` (` after the path keeps it out.
    assert!(!listing_shows_mounted(
        listing,
        Path::new("/Users/guest/.local/share/reims/mount-nod")
    ));
    assert!(!listing_shows_mounted(
        listing,
        Path::new("/Users/guest/.local/share/reims/mount-node-extra")
    ));
    assert!(!listing_shows_mounted(
        listing,
        Path::new("/Users/guest/Share")
    ));
    assert!(!listing_shows_mounted("", Path::new("/")));
}

#[test]
fn cred_bytes_builds_the_golden_fd3_blob_and_refuses_long_tokens() {
    let mut expected = Vec::new();
    expected.extend_from_slice(&[0, 0, 0, 5, b'r', b'e', b'i', b'm', b's']);
    expected.extend_from_slice(&[0, 0, 0, 6, b's', b'e', b'c', b'r', b'e', b't']);
    expected.extend_from_slice(&[0, 0, 0, 0]);
    expected.extend_from_slice(&[0, 0, 0, 0]);
    expected.extend_from_slice(&[0, 0, 0, 0]);
    assert_eq!(cred_bytes("secret"), Some(expected));
    assert!(cred_bytes(&"t".repeat(255)).is_some(), "255 bytes fits");
    assert_eq!(cred_bytes(&"t".repeat(256)), None, "256+ refuses");
}

#[test]
fn rel_escapes_pins_the_manifest_rejection_class() {
    for bad in [
        "/abs/path",
        "a\\b",
        "C:evil",
        "..",
        "../up",
        "a/..",
        "a/../b",
        "a\tb",
        "a\u{1f}b",
        "a\u{7f}b",
        "\u{0}name",
    ] {
        assert!(rel_escapes(bad), "reject {bad:?}");
    }
    for good in [
        "a/b.txt",
        "a..b",
        ".hidden/x",
        "a/./b",
        "sub dir/отчёт.pdf",
        "x",
    ] {
        assert!(!rel_escapes(good), "allow {good:?}");
    }
}

#[test]
fn decide_sync_action_covers_the_presence_change_table() {
    use SyncAction::{DeleteRemote, Download, Skip, Upload};
    // (local_present, has_state, remote_changed, local_changed)
    // -> (action, conflict). With no state line the caller
    // defaults both changed flags to true.
    let cases = [
        // Missing locally.
        ((false, false, false, false), (Download, false)),
        ((false, false, false, true), (Download, false)),
        ((false, false, true, false), (Download, false)),
        ((false, false, true, true), (Download, false)),
        ((false, true, false, false), (DeleteRemote, false)),
        ((false, true, false, true), (DeleteRemote, false)),
        ((false, true, true, false), (Download, false)),
        ((false, true, true, true), (Download, false)),
        // Present locally.
        ((true, false, false, false), (Skip, false)),
        ((true, false, false, true), (Upload, false)),
        ((true, false, true, false), (Download, false)),
        ((true, false, true, true), (Download, false)),
        ((true, true, false, false), (Skip, false)),
        ((true, true, false, true), (Upload, false)),
        ((true, true, true, false), (Download, false)),
        ((true, true, true, true), (Download, true)),
    ];
    for ((present, state, remote, local), expected) in cases {
        assert_eq!(
            decide_sync_action(present, state, remote, local),
            expected,
            "present={present} state={state} remote_changed={remote} local_changed={local}"
        );
    }
}

#[test]
fn run_bounded_with_stdin_missing_binary_reads_as_failed_run() {
    let run = run_bounded_with_stdin(
        "reims-guest-agent-nonexistent-binary",
        &[],
        Some(b"payload"),
        Duration::from_secs(1),
    );
    assert!(!run.timed_out);
    assert_eq!(run.code, None);
    assert!(run.stdout.is_empty());
    assert!(
        !run.stdin_written,
        "nothing could be fed to a missing binary"
    );
    assert!(!run.success());
}

#[cfg(unix)]
fn write_stub_script(dir: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    fs::write(&path, script).expect("write stub script");
    let mut permissions = fs::metadata(&path).expect("stub stat").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("stub chmod");
    path
}

#[cfg(unix)]
#[test]
fn run_bounded_with_stdin_echoes_the_payload_to_stdout() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_stub_script(dir.path(), "echo-stdin", "#!/bin/sh\ncat\n");
    let run = run_bounded_with_stdin(
        script.to_str().expect("script path"),
        &[],
        Some(b"hello stdin"),
        Duration::from_secs(5),
    );
    assert!(
        run.success(),
        "code={:?} timed_out={}",
        run.code,
        run.timed_out
    );
    assert!(run.stdin_written);
    assert_eq!(run.stdout, b"hello stdin");
}

#[cfg(unix)]
#[test]
fn run_bounded_with_stdin_kills_a_child_past_the_deadline() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_stub_script(dir.path(), "sleeper", "#!/bin/sh\nsleep 30\n");
    let started = Instant::now();
    let run = run_bounded_with_stdin(
        script.to_str().expect("script path"),
        &[],
        None,
        Duration::from_millis(300),
    );
    assert!(run.timed_out, "the sleeper must be killed as timed out");
    assert_eq!(run.code, None);
    assert!(!run.success());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "TERM grace plus kill must stay bounded: {:?}",
        started.elapsed()
    );
}

#[cfg(unix)]
#[test]
fn run_bounded_with_stdin_grandchild_holding_stdout_still_returns() {
    // The child exits at once, but its background grandchild
    // inherits (and holds) the stdout pipe: the reader thread
    // never sees EOF, so the run must come back at the deadline
    // as timed out instead of blocking on the pipe.
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_stub_script(dir.path(), "spawner", "#!/bin/sh\nsleep 5 &\necho done\n");
    let started = Instant::now();
    let run = run_bounded_with_stdin(
        script.to_str().expect("script path"),
        &[],
        None,
        Duration::from_secs(1),
    );
    let elapsed = started.elapsed();
    assert!(
        run.timed_out,
        "stdout held by the grandchild reads as timed out"
    );
    assert!(!run.success());
    assert!(
        elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(4),
        "returns at the deadline, not when the grandchild ends: {elapsed:?}"
    );
}

#[cfg(unix)]
#[test]
fn run_bounded_grandchild_holding_stdout_still_returns() {
    // Same script through the plain runner: its stdout drain is the
    // channel + recv_timeout path too, so the join cannot outlive
    // the budget (the pre-fix join waited for the grandchild, ~5 s).
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_stub_script(dir.path(), "spawner", "#!/bin/sh\nsleep 5 &\necho done\n");
    let started = Instant::now();
    let run = run_bounded(
        script.to_str().expect("script path"),
        &[],
        Duration::from_secs(1),
        true,
    );
    let elapsed = started.elapsed();
    assert!(
        run.timed_out,
        "stdout held by the grandchild reads as timed out"
    );
    assert!(!run.success());
    assert!(
        elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(4),
        "returns at the deadline, not when the grandchild ends: {elapsed:?}"
    );
}

#[test]
fn base64_encode_matches_the_core_spelling() {
    // Pin the guest mirror to the host-side canonical encoder
    // (`reims-core` is a dev-dependency only: the guest binary keeps
    // no production core dependency).
    let corpus: [&[u8]; 10] = [
        b"",
        b"f",
        b"fo",
        b"foo",
        b"hello",
        b"sub/note.txt",
        "отчёт.txt".as_bytes(),
        b"\x00\xff",
        b"123456789012345678901234567890",
        &[0_u8; 64],
    ];
    for bytes in corpus {
        assert_eq!(
            base64_encode(bytes),
            reims_core::units::base64_encode(bytes),
            "{bytes:?}"
        );
    }
}

#[test]
fn has_windows_prefix_matches_the_core_contract() {
    for value in [
        "C:",
        "C:foo",
        "c:foo",
        "Z:\\x",
        "",
        "a:",
        ":a",
        "ab:",
        "1:",
        "отчёт",
    ] {
        assert_eq!(
            has_windows_prefix(value),
            reims_core::contracts::has_windows_prefix(value),
            "{value:?}"
        );
    }
}

#[cfg(windows)]
#[test]
fn overlapped_matches_the_win32_layout() {
    use std::mem::{align_of, offset_of, size_of};
    assert_eq!(size_of::<Overlapped>(), 3 * size_of::<usize>() + 8);
    assert_eq!(align_of::<Overlapped>(), align_of::<usize>());
    assert_eq!(offset_of!(Overlapped, internal), 0);
    assert_eq!(offset_of!(Overlapped, internal_high), size_of::<usize>());
    assert_eq!(offset_of!(Overlapped, offset), 2 * size_of::<usize>());
    assert_eq!(
        offset_of!(Overlapped, offset_high),
        2 * size_of::<usize>() + 4
    );
    assert_eq!(offset_of!(Overlapped, event), 3 * size_of::<usize>());
}

#[test]
fn state_line_finds_the_first_tab_prefixed_match() {
    let contents = "Zg==\t1\t2\t3\t4\nZm9v\t10\t20\t30\t40\nZm9vYmFy\t5\t5\t5\t5\n";
    let found = find_state_line(contents, "Zm9v").expect("state line");
    assert_eq!(found.local_mtime, "10");
    assert_eq!(found.local_size, "20");
    assert_eq!(found.remote_mtime, "30");
    assert_eq!(found.remote_size, "40");
    assert_eq!(found.raw, "Zm9v\t10\t20\t30\t40");
    assert!(find_state_line(contents, "Zm9").is_none());
    let partial = find_state_line("Zm9vYmFy\t5\t5\t5\t5\n", "Zm9v");
    assert!(partial.is_none(), "prefix without TAB must not match");
}

#[test]
fn append_state_line_writes_the_five_field_tsv() {
    let mut lines = Vec::new();
    append_state_line(
        &mut lines,
        "aGVsbG8=",
        &LocalStat {
            mtime: 111,
            size: 22,
            inode: 333,
        },
        "444",
        "22",
    );
    assert_eq!(lines, ["aGVsbG8=\t111\t22\t444\t22"]);
}

#[test]
fn file_lock_excludes_a_second_acquire_and_releases_on_drop() {
    let dir = tempfile::tempdir().expect("temp dir");
    let lock = dir.path().join("sync.lock");
    let first = try_acquire_file_lock(&lock).expect("first lock");
    assert!(
        try_acquire_file_lock(&lock).is_none(),
        "second acquire fails while held"
    );
    drop(first);
    let second = try_acquire_file_lock(&lock).expect("lock after release");
    drop(second);
    assert!(lock.exists(), "the lock file itself is never deleted");
}

#[test]
fn link_root_flips_the_canonical_symlink_atomically() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (runtime, home) = test_runtime(dir.path());
    let state = runtime.config.state_dir().to_path_buf();
    let node = root_node_path(&state, "share");
    let sync_dir = root_sync_path(&state, "share");
    fs::create_dir_all(&node).expect("node dir");
    fs::create_dir_all(&sync_dir).expect("sync dir");

    assert!(runtime.link_root("share", &sync_dir));
    assert_eq!(
        fs::read_link(home.join("ReimsShare")).expect("link target"),
        sync_dir
    );
    assert!(runtime.link_root("share", &node));
    assert_eq!(
        fs::read_link(home.join("ReimsShare")).expect("link target after flip"),
        node
    );
    // A real directory at the link path is never replaced.
    let extra_link = root_link_path(&home, "extra");
    fs::create_dir_all(&extra_link).expect("real dir at link path");
    assert!(!runtime.link_root("extra", &sync_dir));
    assert!(extra_link.is_dir() && !extra_link.is_symlink());
}

#[test]
fn move_replace_replaces_an_existing_destination() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("state dir");
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    std::fs::write(&src, b"new").expect("src");
    std::fs::write(&dst, b"old").expect("dst");
    assert!(move_replace(&src, &dst, &state));
    assert_eq!(std::fs::read(&dst).expect("read dst"), b"new");
    assert!(!src.exists(), "source is moved, not copied");
    assert_eq!(
        std::fs::read_dir(dir.path())
            .expect("list")
            .filter(|entry| entry.as_ref().is_ok_and(|entry| entry.path() != state))
            .count(),
        1,
        "only dst (and the state dir) survives a successful replace"
    );
    assert_eq!(
        std::fs::read_dir(&state).expect("state list").count(),
        0,
        "the recovery marker is cleaned up"
    );
}

#[test]
fn move_replace_restores_the_destination_when_installation_fails() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("state dir");
    let missing_src = dir.path().join("missing.src");
    let dst = dir.path().join("dst");
    std::fs::write(&dst, b"precious").expect("dst");
    assert!(!move_replace(&missing_src, &dst, &state));
    assert_eq!(
        std::fs::read(&dst).expect("read dst"),
        b"precious",
        "the original destination is restored, never lost"
    );
    let leftover: Vec<_> = std::fs::read_dir(dir.path())
        .expect("list")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name.to_string_lossy().contains("aside"))
        .collect();
    assert!(leftover.is_empty(), "no aside file is left behind");
    let markers: Vec<_> = std::fs::read_dir(&state)
        .expect("state list")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(markers.is_empty(), "no recovery marker is left behind");
}

#[test]
fn move_replace_recovery_restores_a_destination_stranded_by_a_crash() {
    // Simulate the crash window: the destination was renamed aside and
    // the process died before the source landed, leaving the marker.
    let dir = tempfile::tempdir().expect("temp dir");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("state dir");
    let dst = dir.path().join("share.txt");
    let aside = dir.path().join(".reims-move-aside-4242-0");
    fs::write(&aside, b"precious").expect("aside");
    let marker = state.join(".reims-move-aside-4242-0.marker");
    fs::write(&marker, format!("{}\n{}\n", aside.display(), dst.display())).expect("marker");

    recover_move_asides(&state);

    assert_eq!(
        std::fs::read(&dst).expect("restored destination"),
        b"precious",
        "the next startup restores the stranded destination"
    );
    assert!(!aside.exists(), "the aside file is consumed");
    assert!(!marker.exists(), "the marker is consumed");
}

#[test]
fn move_replace_recovery_drops_a_stale_aside_when_the_destination_exists() {
    // The replace completed but the cleanup did not: the destination
    // already holds the new file, so the aside is stale, never restored
    // over it.
    let dir = tempfile::tempdir().expect("temp dir");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("state dir");
    let dst = dir.path().join("share.txt");
    fs::write(&dst, b"new").expect("dst");
    let aside = dir.path().join(".reims-move-aside-4242-1");
    fs::write(&aside, b"old").expect("aside");
    let marker = state.join(".reims-move-aside-4242-1.marker");
    fs::write(&marker, format!("{}\n{}\n", aside.display(), dst.display())).expect("marker");

    recover_move_asides(&state);

    assert_eq!(
        std::fs::read(&dst).expect("destination"),
        b"new",
        "an existing destination is never overwritten by recovery"
    );
    assert!(!aside.exists(), "the stale aside is dropped");
    assert!(!marker.exists(), "the marker is dropped");
}

#[test]
fn move_replace_recovery_drops_a_marker_whose_aside_never_appeared() {
    // Crash between writing the marker and renaming the destination
    // aside: nothing is stranded, the marker is simply discarded.
    let dir = tempfile::tempdir().expect("temp dir");
    let state = dir.path().join("state");
    fs::create_dir_all(&state).expect("state dir");
    let marker = state.join(".reims-move-aside-4242-2.marker");
    fs::write(
        &marker,
        format!(
            "{}\n{}\n",
            dir.path().join("missing-aside").display(),
            dir.path().join("dest").display()
        ),
    )
    .expect("marker");

    recover_move_asides(&state);

    assert!(!marker.exists(), "the marker is discarded");
}

#[test]
fn ttl_cache_serves_fresh_values_and_refreshes_after_expiry() {
    let cache = super::TtlCache::new(Duration::from_millis(50));
    let mut refreshes = 0;
    let value = cache.get_or_refresh(|| {
        refreshes += 1;
        String::from("first")
    });
    assert_eq!(value, "first");
    assert_eq!(refreshes, 1);
    // Fresh: served from the cache without re-running the refresh.
    let value = cache.get_or_refresh(|| {
        refreshes += 1;
        String::from("second")
    });
    assert_eq!(value, "first", "fresh cache value is served");
    assert_eq!(refreshes, 1, "no refresh while fresh");
    // Expire and confirm exactly one refresh happens.
    std::thread::sleep(Duration::from_millis(80));
    let value = cache.get_or_refresh(|| {
        refreshes += 1;
        String::from("third")
    });
    assert_eq!(value, "third");
    assert_eq!(refreshes, 2);
}

#[test]
fn ttl_cache_refreshes_once_under_concurrent_callers() {
    use std::sync::atomic::AtomicUsize;

    let cache = Arc::new(super::TtlCache::new(Duration::from_secs(30)));
    let calls = Arc::new(AtomicUsize::new(0));
    let slow_refresh = {
        let calls = Arc::clone(&calls);
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(100));
            String::from("value")
        }
    };
    let mut handles = Vec::new();
    for _ in 0..2 {
        let cache = Arc::clone(&cache);
        let refresh = slow_refresh.clone();
        handles.push(std::thread::spawn(move || cache.get_or_refresh(refresh)));
    }
    let values: Vec<String> = handles
        .into_iter()
        .map(|handle| handle.join().expect("join"))
        .collect();
    assert_eq!(values, ["value", "value"]);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "single flight: both callers share one slow refresh"
    );
}
