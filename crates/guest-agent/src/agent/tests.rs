use super::staged::{KEYSTROKE_SNIPPET, base64_decode_line, paste_hold_for_bundle};
use super::*;
use crate::FakePasteboard;

fn test_agent(dir: &Path) -> Agent {
    Agent::new(
        AgentConfig::new("127.0.0.1:9", "secret", dir.to_path_buf()),
        Box::new(FakePasteboard::new()),
    )
}

#[test]
fn read_number_file_defaults_and_parses_digits() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("n");
    assert_eq!(read_number_file(&path, 7), 7, "missing file");
    fs::write(&path, "42").expect("write");
    assert_eq!(read_number_file(&path, 7), 42);
    fs::write(&path, "42\n").expect("write");
    assert_eq!(read_number_file(&path, 7), 42, "one trailing LF tolerated");
    for bad in ["", "abc", "4x", " 42", "-3"] {
        fs::write(&path, bad).expect("write");
        assert_eq!(read_number_file(&path, 7), 7, "rejects {bad:?}");
    }
}

#[test]
fn counters_keep_the_shell_file_formats_and_sum() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    // Legacy file + per-source files sum; the tmp scratch and
    // other counters' files never leak in.
    fs::write(dir.path().join("typed_image_applied.count"), "2").expect("write");
    fs::write(dir.path().join("typed_image_applied.count.main"), "3").expect("write");
    fs::write(dir.path().join("typed_image_applied.count.sync"), "bad").expect("write");
    fs::write(
        dir.path().join("typed_image_applied.count-tmp-main-999"),
        "100",
    )
    .expect("write");
    fs::write(dir.path().join("typed_files_applied.count.main"), "50").expect("write");
    assert_eq!(agent.counter_sum("typed_image_applied"), 5);

    agent.bump_counter("typed_image_applied");
    let main = fs::read_to_string(dir.path().join("typed_image_applied.count.main"))
        .expect("main counter");
    assert_eq!(main, "4", "digits, no newline, incremented in place");
    assert_eq!(agent.counter_sum("typed_image_applied"), 6);
    assert!(
        !dir.path()
            .join(format!(
                "typed_image_applied.count-tmp-main-{}",
                std::process::id()
            ))
            .exists(),
        "tmp scratch renamed away"
    );
}

#[test]
fn paste_hold_table_matches_the_shell_terminal_list() {
    for bundle_id in [
        "com.apple.Terminal",
        "com.googlecode.iterm2",
        "com.mitchellh.ghostty",
        "org.alacritty",
        "net.kovidgoyal.kitty",
        "io.wezfurlong.wezterm",
        "dev.warp.Warp-Stable",
        "com.github.wez.wezterm",
    ] {
        assert_eq!(
            paste_hold_for_bundle(Some(bundle_id)),
            Duration::from_millis(1200),
            "{bundle_id} holds longer"
        );
    }
    for bundle_id in [
        None,
        Some(""),
        Some("com.apple.finder"),
        Some("COM.APPLE.TERMINAL"),
    ] {
        assert_eq!(
            paste_hold_for_bundle(bundle_id),
            Duration::from_secs(1),
            "{bundle_id:?} holds the default"
        );
    }
}

#[test]
fn base64_decode_line_matches_the_drain_lines() {
    assert_eq!(
        base64_decode_line(b"aGVsbG8=").expect("padded"),
        b"hello".to_vec()
    );
    assert_eq!(
        base64_decode_line(b"aGVsbG8").expect("unpadded"),
        b"hello".to_vec()
    );
    // "🚀" (f0 9f 9a 80) as the bridge drain would send it.
    assert_eq!(
        base64_decode_line(b"8J+agA==").expect("emoji"),
        vec![0xF0, 0x9F, 0x9A, 0x80]
    );
    assert_eq!(base64_decode_line(b"").expect("empty"), Vec::<u8>::new());
    assert_eq!(base64_decode_line(b"a!b"), None, "outside the alphabet");
}

#[test]
fn keystroke_snippet_is_the_shell_fallback_verbatim() {
    // Normalize first: a Windows checkout may deliver CRLF despite
    // the eol=lf gitattributes pin if the file predates it.
    let snippet = KEYSTROKE_SNIPPET.replace("\r\n", "\n");
    assert!(snippet.starts_with("use framework \"AppKit\"\n"));
    assert!(snippet.contains("on run argv"), "argv contract: {snippet}");
    assert!(
        snippet.contains("tell application \"System Events\" to keystroke typeText"),
        "the System Events keystroke line: {snippet}"
    );
    assert!(
        snippet.contains("dataWithContentsOfFile:(item 1 of argv)"),
        "reads the staged text file: {snippet}"
    );
    assert!(snippet.trim_end().ends_with("end run"));
}

#[test]
fn quarantine_wedged_snap_prunes_to_the_latest_three() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    let snap = dir.path().join("paste-snap");
    fs::create_dir_all(&snap).expect("snap dir");
    fs::write(
        snap.join("manifest.txt"),
        "0\tpublic.utf8-plain-text\tsnap-0-0.bin\n",
    )
    .expect("manifest");
    for ts in [100_u64, 200, 300, 400] {
        let wedged = dir.path().join(format!("paste-snap.wedged.{ts}"));
        fs::create_dir_all(&wedged).expect("wedged dir");
        fs::write(wedged.join("manifest.txt"), "old").expect("old manifest");
    }

    assert!(agent.quarantine_wedged_paste_snap());
    assert!(!snap.exists(), "the snap dir was renamed aside");
    assert_eq!(agent.counter_sum("input_wedged"), 1);
    for ts in [100_u64, 200] {
        assert!(
            !dir.path().join(format!("paste-snap.wedged.{ts}")).exists(),
            "oldest wedged dir {ts} pruned"
        );
    }
    for ts in [300_u64, 400] {
        assert!(
            dir.path().join(format!("paste-snap.wedged.{ts}")).exists(),
            "newer wedged dir {ts} kept"
        );
    }
    let kept: Vec<String> = fs::read_dir(dir.path())
        .expect("state dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("paste-snap.wedged."))
        .collect();
    assert_eq!(kept.len(), 3, "latest three wedged dirs kept: {kept:?}");
}

#[test]
fn json_escape_matches_the_shell_escaping() {
    assert_eq!(json_escape("plain"), "plain");
    assert_eq!(
        json_escape("a\"b\\c\td\re\nf\u{1}g\u{7f}h"),
        "a\\\"b\\\\c\\td\\re\\nfgh"
    );
    assert_eq!(json_escape("отчёт.pdf"), "отчёт.pdf");
}

#[test]
fn overlay_events_ring_trims_to_fifty_and_state_embeds_them_all() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    agent.overlay_note_event("sideways", "files", "x", 1, "ok", "", "done");
    agent.overlay_note_event("g2h", "bogus", "x", 1, "ok", "", "done");
    assert!(
        !dir.path().join("overlay-events.jsonl").exists(),
        "invalid dir/kind events are dropped before any file"
    );
    for i in 0..60 {
        agent.overlay_note_event(
            "g2h",
            "files",
            &format!("file-{i}"),
            10,
            "ok",
            "",
            "progress",
        );
    }
    agent.overlay_note_event_dest(
        "h2g",
        "files",
        "dropped.txt",
        10,
        "ok",
        "",
        "done",
        "/Users/me/Desktop",
    );
    agent.overlay_note_event("h2g", "text", "", 3, "yes", "", "bogus-stage");
    let events = fs::read_to_string(dir.path().join("overlay-events.jsonl")).expect("events ring");
    let lines: Vec<&str> = events.lines().collect();
    assert_eq!(lines.len(), 50);
    assert!(lines[0].contains("\"name\":\"file-12\""), "oldest kept");
    let with_dest = serde_json::from_str::<serde_json::Value>(lines[48]).expect("dest event");
    assert_eq!(
        with_dest["dest"], "/Users/me/Desktop",
        "additive dest field"
    );
    let last = serde_json::from_str::<serde_json::Value>(lines[49]).expect("last event");
    assert_eq!(last["result"], "failed", "non-ok reads as failed");
    assert_eq!(last["stage"], "done", "unknown stage reads as done");
    assert_eq!(last["dest"], "", "dest present but empty when unknown");

    agent.overlay_write_state();
    let raw = fs::read_to_string(dir.path().join("overlay-state.json")).expect("state snapshot");
    assert!(
        raw.ends_with('\n') && raw.lines().count() == 1,
        "single line"
    );
    assert!(
        raw.starts_with("{\"v\":1,\"ts\":"),
        "schema-v1 field order opens the line: {raw}"
    );
    assert!(raw.contains("\"transfer\":null"), "idle transfer is null");
    let state: serde_json::Value = serde_json::from_str(&raw).expect("state parses");
    assert_eq!(state["v"], 1);
    assert_eq!(state["agent_pid"], std::process::id());
    assert_eq!(state["lp_status"], "");
    assert_eq!(state["clip_enabled"], 1);
    assert_eq!(state["clip_direction"], "bidirectional");
    assert_eq!(state["transfer"], serde_json::Value::Null);
    let embedded = state["events"].as_array().expect("events array");
    assert_eq!(embedded.len(), 50, "the whole ring rides the snapshot");
    assert_eq!(embedded[48]["dest"], "/Users/me/Desktop");
    assert_eq!(embedded[49]["kind"], "text");
}

#[test]
fn overlay_conf_defaults_are_created_once_and_preserved() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    agent.overlay_ensure_conf();
    let created = fs::read_to_string(dir.path().join("overlay.conf")).expect("conf");
    assert!(created.contains("position=top-right\n"));
    assert!(created.contains("autohide_secs=6\n"));
    assert!(created.contains("clickthrough=0\n"));
    assert!(created.contains("show_on_start=1\n"));
    fs::write(dir.path().join("overlay.conf"), "position=bottom-left\n").expect("edit");
    agent.overlay_ensure_conf();
    assert_eq!(
        fs::read_to_string(dir.path().join("overlay.conf")).expect("conf kept"),
        "position=bottom-left\n",
        "an existing user config is never overwritten"
    );
}

#[test]
fn policy_gates_mirror_the_shell_combined_checks() {
    let mut policy = ClipPolicy::default();
    assert!(policy.guest_upload_allowed("text"));
    assert!(policy.host_apply_allowed("image"));
    assert!(!policy.guest_upload_allowed("bogus"));

    policy.direction = String::from("host_to_guest");
    assert!(!policy.guest_upload_allowed("text"));
    assert!(policy.host_apply_allowed("text"));

    policy.direction = String::from("guest_to_host");
    assert!(policy.guest_upload_allowed("files"));
    assert!(!policy.host_apply_allowed("files"));

    policy.direction = String::from("bidirectional");
    policy.files = false;
    assert!(!policy.guest_upload_allowed("files"));
    assert!(!policy.host_apply_allowed("files"));

    policy.enabled = false;
    assert!(!policy.guest_upload_allowed("text"));
    assert!(!policy.host_apply_allowed("text"));
}

#[test]
fn report_body_carries_counters_tags_and_impl_lines() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    fs::write(dir.path().join("sync_errors.count.main"), "3").expect("write");
    fs::write(dir.path().join("input-last-error"), "decode-failed").expect("write");
    // A fresh agent reloads the persisted tag at startup; this
    // one predates the write, so the report must fall back to
    // the file exactly like the shell subshell does.
    let report = agent.build_report_network();
    assert!(report.contains("agent_impl=rust\n"), "{report}");
    assert!(
        report.contains(&format!("agent_version={}\n", env!("CARGO_PKG_VERSION"))),
        "{report}"
    );
    assert!(report.contains("sync_errors=3\n"), "{report}");
    assert!(
        !report.contains("typed_files_applied="),
        "zero counters are omitted: {report}"
    );
    assert!(
        report.contains("input_last_error=decode-failed\n"),
        "{report}"
    );
}

#[test]
fn report_body_uses_the_capture_seam_in_the_shell_field_order() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path()).with_capture_runner(|program, args| match (program, args) {
        ("ipconfig", ["getifaddr", "en0"]) => String::from("10.0.2.15\n"),
        ("ipconfig", ["getifaddr", "en1"]) => String::from(" 192.168.64.2 \n"),
        ("ipconfig", ["getifaddr", "en2"]) => String::new(),
        ("route", _) => String::from("gateway: 10.0.2.2\n"),
        _ => String::new(),
    });
    let report = agent.build_report_network();
    let en0 = report.find("en0=10.0.2.15\n").expect("en0 line");
    let en1 = report.find("en1=192.168.64.2\n").expect("trimmed en1 line");
    let gateway = report.find("gateway=10.0.2.2\n").expect("gateway line");
    assert!(
        !report.contains("en2="),
        "empty captures are omitted: {report}"
    );
    assert!(
        en0 < en1 && en1 < gateway,
        "interface lines precede the gateway like the shell report: {report}"
    );
    assert!(report.contains("input_last_error=none\n"), "{report}");
    assert!(report.contains("dns_active=0\n"), "{report}");
}

#[tokio::test]
async fn report_network_runs_its_probes_off_the_runtime_thread() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // A deliberately slow capture: on a current-thread runtime the
    // report must yield while it runs, so timer-driven work keeps
    // making progress instead of stalling behind the probes.
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path()).with_capture_runner(|_, _| {
        std::thread::sleep(Duration::from_millis(250));
        String::new()
    });
    let ticks = std::sync::Arc::new(AtomicUsize::new(0));
    let ticker = {
        let ticks = std::sync::Arc::clone(&ticks);
        tokio::spawn(async move {
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                ticks.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    agent.report_network().await;
    let progress = ticks.load(Ordering::SeqCst);
    ticker.await.expect("ticker");
    assert!(
        progress >= 3,
        "timers kept firing while the probes ran on the blocking pool: {progress}"
    );
}

#[test]
fn parse_default_gateway_reads_canned_route_output() {
    // The macOS `route -n get default` shape.
    let present = "\
        route to: default\n\
        destination: default\n\
               mask: default\n\
            gateway: 10.0.2.2\n\
          interface: en0\n\
        flags: <UP,GATEWAY,DONE>\n";
    assert_eq!(parse_default_gateway(present), Some("10.0.2.2"));
    // No gateway line at all.
    assert_eq!(
        parse_default_gateway("route to: default\ndestination: default\n"),
        None
    );
    // A gateway token glued to other text is not the anchor.
    assert_eq!(
        parse_default_gateway("xgateway: 10.0.2.2\n"),
        None,
        "the first token must be exactly gateway:"
    );
    // First gateway line wins, even when it carries no value:
    // the shell loop breaks there and prints nothing.
    assert_eq!(parse_default_gateway("gateway:\ngateway: 10.0.2.2\n"), None);
    assert_eq!(
        parse_default_gateway("gateway: 10.0.2.2\ngateway: 192.168.1.1\n"),
        Some("10.0.2.2")
    );
    // Empty and whitespace-only captures (a failed probe reads
    // as empty upstream).
    assert_eq!(parse_default_gateway(""), None);
    assert_eq!(parse_default_gateway("  \n\t\n"), None);
}

#[test]
fn parse_iface_addr_trims_and_rejects_empty() {
    assert_eq!(parse_iface_addr("192.168.1.10\n"), Some("192.168.1.10"));
    assert_eq!(parse_iface_addr("  10.0.0.5 \r\n"), Some("10.0.0.5"));
    assert_eq!(parse_iface_addr(""), None);
    assert_eq!(parse_iface_addr("\n"), None);
    assert_eq!(parse_iface_addr("  \t \n"), None);
}

#[test]
fn parse_digits_option_is_the_shared_pidfile_and_cc_shape() {
    assert_eq!(parse_digits_option("4242"), Some(4242));
    assert_eq!(parse_digits_option("4242\n"), Some(4242));
    assert_eq!(parse_digits_option("4242\r\n"), Some(4242));
    assert_eq!(parse_digits_option(""), None);
    assert_eq!(parse_digits_option("abc"), None);
    assert_eq!(parse_digits_option("42x"), None);
    assert_eq!(parse_digits_option("-3"), None);
    assert_eq!(parse_digits_option(" 42"), None);
    assert_eq!(
        parse_digits_option("99999999999999999999999"),
        None,
        "overflow reads as absent (unlike read_number_file's saturating counters)"
    );
}

#[test]
fn ps_command_matches_requires_the_exact_binary_path() {
    let bin = Path::new("/state/wingeom");
    assert!(ps_command_matches("/state/wingeom", bin));
    assert!(!ps_command_matches("/state/wingeom-helper", bin));
    assert!(!ps_command_matches("/state/winge", bin));
    assert!(!ps_command_matches("/state/wingeom --flag", bin));
    assert!(!ps_command_matches("", bin));
    assert!(!ps_command_matches(
        "/state/wingeom",
        Path::new("/state/overlayd")
    ));
}

#[test]
fn posix_cksum_matches_the_system_tool() {
    // Golden vectors captured from the real `cksum` binary
    // (Git's coreutils build), `<crc> <len>` pairs.
    assert_eq!(cksum_signature(""), "4294967295 0");
    assert_eq!(cksum_signature("a"), "1220704766 1");
    assert_eq!(cksum_signature("hello\n"), "3015617425 6");
    assert_eq!(cksum_signature("123456789"), "930766865 9");
    let all_bytes: Vec<u8> = (0_u8..=255).collect();
    assert_eq!(posix_cksum(&all_bytes), 1_313_719_201);
    assert_eq!(
        file_checksum_bytes(&crate::SAMPLE_PNG_1X1),
        format!("{}-68", posix_cksum(&crate::SAMPLE_PNG_1X1))
    );
    assert!(
        file_checksum_bytes(&crate::SAMPLE_PNG_1X1).ends_with("-68"),
        "byte count rides after the dash"
    );
}

#[test]
fn guest_clip_name_ok_mirrors_the_shell_validator() {
    assert!(guest_clip_name_ok("отчёт (1).pdf"));
    assert!(guest_clip_name_ok("a+b#c[d].txt"));
    // A leading dot passes (only the exact "." and ".." refuse),
    // matching core's clipboard-name semantics.
    assert!(guest_clip_name_ok(".hidden"));
    for bad in ["", ".", "..", " lead.txt", "trail.txt ", "trail."] {
        assert!(!guest_clip_name_ok(bad), "reject {bad:?}");
    }
    for bad_char in [
        '/', '\\', ':', '*', '?', '"', '<', '>', '|', '\t', '\u{1f}', '\u{7f}', '\u{80}', '\u{85}',
        '\u{9f}',
    ] {
        let name = format!("a{bad_char}b.txt");
        assert!(!guest_clip_name_ok(&name), "reject {name:?}");
    }
    // The basename itself against the 255 portal cap (no prefix
    // rides it any more, so the full 255 bytes are usable).
    assert!(!guest_clip_name_ok(&"a".repeat(256)));
    assert!(guest_clip_name_ok(&"a".repeat(255)));
    assert!(guest_clip_name_ok(&"a".repeat(250)));
}

#[test]
fn retry_markers_record_gate_and_clear_like_the_shell() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    // A signature containing a space (the cksum `crc len` form)
    // round-trips: the deadline is the last field.
    let sig = "2173882212 13";
    agent.record_retry_after("clipboard-host-retry", sig);
    let raw = fs::read_to_string(dir.path().join("clipboard-host-retry")).expect("retry file");
    let (recorded_sig, deadline) = raw.trim_end().rsplit_once(' ').expect("deadline field");
    assert_eq!(recorded_sig, sig);
    let deadline: u64 = deadline.parse().expect("deadline digits");
    let now = epoch_secs();
    assert!(
        deadline >= now + 59 && deadline <= now + 61,
        "60 s deadline: {deadline} vs now {now}"
    );
    assert!(agent.retry_backed_off("clipboard-host-retry", sig));
    assert!(!agent.retry_backed_off("clipboard-host-retry", "other"));
    assert!(agent.retry_gate("clipboard-guest-files.retry", sig));
    assert!(!agent.retry_gate("clipboard-guest-files.retry", sig));

    // Time manipulation through the state file directly: a past
    // deadline disarms the gate, clearing removes only a
    // matching record.
    fs::write(
        dir.path().join("clipboard-host-retry"),
        format!("{sig} 1\n"),
    )
    .expect("write");
    assert!(
        !agent.retry_backed_off("clipboard-host-retry", sig),
        "past deadline is not backed off"
    );
    agent.clear_retry_record("clipboard-host-retry", "other-sig");
    assert!(
        dir.path().join("clipboard-host-retry").exists(),
        "clearing a foreign sig leaves the record"
    );
    agent.clear_retry_record("clipboard-host-retry", sig);
    assert!(
        !dir.path().join("clipboard-host-retry").exists(),
        "clearing the matching sig removes the record"
    );
}

#[test]
fn typed_failure_counter_counts_once_per_id() {
    let dir = tempfile::tempdir().expect("temp dir");
    let agent = test_agent(dir.path());
    agent.note_typed_failure("typed_files_failed", "7");
    agent.note_typed_failure("typed_files_failed", "7");
    assert_eq!(agent.counter_sum("typed_files_failed"), 1);
    assert_eq!(
        fs::read_to_string(dir.path().join("typed_files_failed-failed-id")).expect("id file"),
        "7"
    );
    agent.note_typed_failure("typed_files_failed", "8");
    assert_eq!(agent.counter_sum("typed_files_failed"), 2);
}

#[test]
fn overlay_transfer_serializes_and_idle_is_null() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut agent = test_agent(dir.path());
    agent.overlay_transfer_set("h2g", "files", "отчёт.bin", 1, 2, 0, 100);
    agent.overlay_transfer_set_bytes(40);
    agent.overlay_write_state();
    let raw = fs::read_to_string(dir.path().join("overlay-state.json")).expect("state");
    let state: serde_json::Value = serde_json::from_str(&raw).expect("state parses");
    assert_eq!(state["transfer"]["dir"], "h2g");
    assert_eq!(state["transfer"]["kind"], "files");
    assert_eq!(state["transfer"]["name"], "отчёт.bin");
    assert_eq!(state["transfer"]["index"], 1);
    assert_eq!(state["transfer"]["count"], 2);
    assert_eq!(state["transfer"]["bytes"], 40);
    assert_eq!(state["transfer"]["total"], 100);

    // The cancel token is consumed by the poll, exactly like the
    // shell `overlay_take_cancel`.
    fs::write(dir.path().join("overlay-action.txt"), "cancel").expect("token");
    assert!(agent.overlay_take_cancel());
    assert!(!dir.path().join("overlay-action.txt").exists());
    assert!(!agent.overlay_take_cancel(), "token consumed once");

    agent.overlay_transfer_clear();
    agent.overlay_write_state();
    let state: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join("overlay-state.json")).expect("state"),
    )
    .expect("state parses");
    assert_eq!(state["transfer"], serde_json::Value::Null);
}

#[test]
fn staged_path_echo_filter_matches_the_shell_prefix() {
    let home = Path::new("/home/guest");
    assert!(is_reims_staged_path(
        home,
        "/home/guest/ReimsClipboard-3/a.txt"
    ));
    assert!(is_reims_staged_path(
        home,
        "/home/guest/ReimsClipboard-3/sub/a.txt"
    ));
    assert!(!is_reims_staged_path(home, "/home/guest/ReimsClipboard-3"));
    assert!(!is_reims_staged_path(home, "/home/guest/other/a.txt"));
    assert!(!is_reims_staged_path(home, "/tmp/ReimsClipboard-3/a.txt"));
    let windows_home = Path::new(r"C:\Users\guest");
    assert!(is_reims_staged_path(
        windows_home,
        r"C:\Users\guest\ReimsClipboard-3\a.txt"
    ));
}
