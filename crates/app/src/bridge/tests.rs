use super::{
    DropBudget, DropRejection, GuestActivity, MAX_DROP_ENTRIES, MAX_DROP_FILE_BYTES,
    MAX_DROP_TOTAL_BYTES, collect_incoming_files, expected_files_fingerprint, install_secret,
    new_incoming_files, parse_guest_activity, safe_clipboard_name, typed_fingerprint,
};

#[test]
fn guest_activity_resolves_frontmost_by_pid() {
    let report = r#"{"t":1,"sr":1,"front_pid":20,"disp":[1920,1080],"wins":[{"id":1,"pid":10,"app":"Safari","x":0,"y":0,"w":800,"h":600},{"id":2,"pid":20,"app":"Terminal","x":0,"y":0,"w":640,"h":480}]}"#;
    assert_eq!(
        parse_guest_activity(report),
        Some(GuestActivity {
            frontmost_app: Some("Terminal".to_owned()),
            window_count: Some(2),
            display_size: Some((1920, 1080)),
        })
    );
}

#[test]
fn guest_activity_without_a_matching_pid_has_no_frontmost() {
    let report = r#"{"front_pid":99,"wins":[{"pid":10,"app":"Safari"}]}"#;
    assert_eq!(
        parse_guest_activity(report),
        Some(GuestActivity {
            frontmost_app: None,
            window_count: Some(1),
            display_size: None,
        })
    );
    // The -1 sentinel (no frontmost application) resolves to none.
    let report = r#"{"front_pid":-1,"disp":[1512,982],"wins":[]}"#;
    assert_eq!(
        parse_guest_activity(report),
        Some(GuestActivity {
            frontmost_app: None,
            window_count: Some(0),
            display_size: Some((1512, 982)),
        })
    );
}

#[test]
fn guest_activity_parses_the_identity_shape() {
    let report = r#"{"bundle":"com.apple.Terminal","name":"Terminal","pid":42}"#;
    assert_eq!(
        parse_guest_activity(report),
        Some(GuestActivity {
            frontmost_app: Some("Terminal".to_owned()),
            window_count: None,
            display_size: None,
        })
    );
}

#[test]
fn guest_activity_rejects_malformed_reports() {
    assert_eq!(parse_guest_activity("{broken"), None);
    assert_eq!(parse_guest_activity("[]"), None);
    assert_eq!(parse_guest_activity(""), None);
    assert_eq!(parse_guest_activity("not json"), None);
}

#[test]
fn clipboard_names_are_made_bridge_safe_and_unique() {
    let mut taken = Vec::new();
    // Spaces survive (the bridge accepts internal spaces); only
    // characters outside the clipboard-name charset become `_`.
    assert_eq!(
        safe_clipboard_name("my notes (final).txt", &mut taken),
        "my notes _final_.txt"
    );
    assert_eq!(
        safe_clipboard_name("my notes (final).txt", &mut taken),
        "my notes _final_ copy.txt"
    );
    assert_eq!(
        safe_clipboard_name("  padded name.txt  ", &mut taken),
        "padded name.txt"
    );
    assert_eq!(safe_clipboard_name("...hidden", &mut taken), "hidden");
    // Trimming the space exposes a leading dot; the loop strips both.
    assert_eq!(safe_clipboard_name(" .hidden", &mut taken), "hidden copy");
    assert_eq!(safe_clipboard_name("тест.txt", &mut taken), "____.txt");
    assert_eq!(safe_clipboard_name("", &mut taken), "file");
    // A trailing dot would be stripped by Windows path handling and
    // fail the bridge predicate; the mapped name drops it too.
    assert_eq!(safe_clipboard_name("notes.", &mut taken), "notes");
    assert!(reims_guest_bridge::is_valid_clipboard_name("notes"));

    // The dedup suffix respects the 128-byte cap.
    let long = "a".repeat(128);
    assert_eq!(safe_clipboard_name(&long, &mut taken).len(), 128);
    let deduped = safe_clipboard_name(&long, &mut taken);
    assert_eq!(deduped.len(), 128);
    assert!(deduped.ends_with(" copy"), "{deduped}");
    assert!(reims_guest_bridge::is_valid_clipboard_name(&deduped));
}

#[test]
fn typed_fingerprint_names_sizes() {
    let entries = vec![
        (String::from("a.txt"), vec![1u8, 2, 3]),
        (String::from("b.png"), vec![9u8]),
    ];
    assert_eq!(typed_fingerprint(&entries), "a.txt:3,b.png:1");
    assert_eq!(typed_fingerprint(&[]), "");
}

#[test]
fn incoming_listing_collects_top_and_nested_files_sorted() {
    let directory = tempfile::tempdir().expect("temp dir");
    let incoming = directory.path().join("incoming");
    std::fs::create_dir_all(incoming.join("folder/sub")).expect("incoming tree");
    std::fs::write(incoming.join("b.txt"), b"bb").expect("file b");
    std::fs::write(incoming.join("a.txt"), b"a").expect("file a");
    std::fs::write(incoming.join("folder/c.txt"), b"ccc").expect("file c");
    std::fs::write(incoming.join("folder/sub/d.txt"), b"dddd").expect("file d");
    // A missing incoming folder lists nothing.
    assert!(collect_incoming_files(&directory.path().join("nope")).is_empty());
    let names: Vec<String> = collect_incoming_files(&incoming)
        .iter()
        .map(|path| {
            path.strip_prefix(&incoming)
                .expect("under incoming")
                .display()
                .to_string()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(
        names,
        ["a.txt", "b.txt", "folder/c.txt", "folder/sub/d.txt"],
        "files flatten recursively in sorted order"
    );
}

#[cfg(unix)]
#[test]
fn incoming_listing_skips_symlinks() {
    let directory = tempfile::tempdir().expect("temp dir");
    let incoming = directory.path().join("incoming");
    std::fs::create_dir_all(&incoming).expect("incoming");
    std::fs::write(incoming.join("real.txt"), b"real").expect("real file");
    std::os::unix::fs::symlink(incoming.join("real.txt"), incoming.join("link.txt"))
        .expect("symlink");
    let files = collect_incoming_files(&incoming);
    assert_eq!(files.len(), 1, "only the real file is listed: {files:?}");
    assert!(files[0].ends_with("real.txt"));
}

#[test]
fn new_incoming_files_are_the_after_minus_before_diff() {
    let before = vec![
        std::path::PathBuf::from("incoming/old.txt"),
        std::path::PathBuf::from("incoming/old-folder/x.txt"),
    ];
    let after = vec![
        std::path::PathBuf::from("incoming/old.txt"),
        std::path::PathBuf::from("incoming/new.txt"),
        std::path::PathBuf::from("incoming/old-folder/x.txt"),
        std::path::PathBuf::from("incoming/old-folder/y.txt"),
    ];
    assert_eq!(
        new_incoming_files(&before, &after),
        [
            std::path::PathBuf::from("incoming/new.txt"),
            std::path::PathBuf::from("incoming/old-folder/y.txt"),
        ]
    );
    assert!(new_incoming_files(&after, &before).is_empty());
}

#[test]
fn expected_fingerprint_mirrors_the_capture_naming_and_sizes() {
    let directory = tempfile::tempdir().expect("temp dir");
    let one = directory.path().join("one").join("same.txt");
    let two = directory.path().join("two").join("same.txt");
    std::fs::create_dir_all(one.parent().expect("parent")).expect("dir one");
    std::fs::create_dir_all(two.parent().expect("parent")).expect("dir two");
    std::fs::write(&one, b"123").expect("file one");
    std::fs::write(&two, b"12345").expect("file two");
    // Same basename twice: the capture de-duplicates macOS-style, and
    // the expected fingerprint must predict exactly that.
    let default_cap = reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64;
    assert_eq!(
        expected_files_fingerprint(&[one.clone(), two.clone()], default_cap),
        "same.txt:3,same copy.txt:5"
    );
    // Missing files are skipped, never fingerprinted.
    assert_eq!(
        expected_files_fingerprint(&[one], default_cap),
        "same.txt:3"
    );
    assert_eq!(
        expected_files_fingerprint(&[directory.path().join("missing.txt")], default_cap),
        ""
    );
    assert_eq!(expected_files_fingerprint(&[], default_cap), "");
}

#[test]
fn drop_budget_counts_entries_up_to_the_limit() {
    assert_eq!(MAX_DROP_ENTRIES, 256, "the shipped entry limit");
    let mut budget = DropBudget::default();
    for _ in 0..MAX_DROP_ENTRIES {
        budget.observe(0, true).expect("entry within the limit");
    }
    assert_eq!(budget.entries, MAX_DROP_ENTRIES);
    assert_eq!(
        budget.observe(0, true),
        Err(DropRejection::TooManyEntries),
        "entry 257 is rejected"
    );
    assert_eq!(
        budget.entries, MAX_DROP_ENTRIES,
        "rejection commits nothing"
    );
}

#[test]
fn drop_budget_directories_count_entries_but_not_bytes() {
    let mut budget = DropBudget::default();
    // A directory's metadata length is not file data: even a huge
    // len charges no bytes and trips no per-file cap. (Symlinks and
    // special files never reach observe at all — walk_drop skips
    // them first — so they count toward nothing.)
    budget.observe(u64::MAX, false).expect("directory entry");
    assert_eq!(budget.entries, 1);
    assert_eq!(budget.total_bytes, 0);
    // But directories do count toward the entry limit.
    for _ in 1..MAX_DROP_ENTRIES {
        budget.observe(0, false).expect("entry within the limit");
    }
    assert_eq!(budget.observe(0, false), Err(DropRejection::TooManyEntries));
}

#[test]
fn drop_budget_rejects_a_file_over_the_per_file_limit() {
    assert_eq!(MAX_DROP_FILE_BYTES, 2 * 1024 * 1024 * 1024);
    let mut at_limit = DropBudget::default();
    at_limit
        .observe(MAX_DROP_FILE_BYTES, true)
        .expect("exactly at the per-file limit passes");
    let mut over = DropBudget::default();
    assert_eq!(
        over.observe(MAX_DROP_FILE_BYTES + 1, true),
        Err(DropRejection::FileTooLarge)
    );
    assert_eq!(over.entries, 0, "rejection commits nothing");
    assert_eq!(over.total_bytes, 0, "rejection commits nothing");
}

#[test]
fn drop_budget_rejects_total_overflow_without_wrapping() {
    assert_eq!(MAX_DROP_TOTAL_BYTES, 4 * 1024 * 1024 * 1024);
    // Two max-size files land exactly on the total cap; the next
    // byte is rejected. This pure test replaces the former
    // 3 x 1.5 GiB sparse-fixture integration test, which could
    // fill a real disk on filesystems without sparse support;
    // no-destination-on-rejection stays covered by the small-file
    // entry-limit integration tests below.
    let mut budget = DropBudget::default();
    budget
        .observe(MAX_DROP_FILE_BYTES, true)
        .expect("first max-size file");
    budget
        .observe(MAX_DROP_FILE_BYTES, true)
        .expect("second max-size file reaches the total cap exactly");
    assert_eq!(budget.total_bytes, MAX_DROP_TOTAL_BYTES);
    assert_eq!(budget.observe(1, true), Err(DropRejection::TotalTooLarge));
    // Saturating arithmetic: a total already at u64::MAX cannot
    // wrap around to a small (passing) sum.
    let mut maxed = DropBudget {
        total_bytes: u64::MAX,
        entries: 0,
    };
    assert_eq!(maxed.observe(1, true), Err(DropRejection::TotalTooLarge));
    assert_eq!(maxed.total_bytes, u64::MAX);
    // Entry counting saturates the same way.
    let mut full = DropBudget {
        total_bytes: 0,
        entries: u64::MAX,
    };
    assert_eq!(full.observe(0, false), Err(DropRejection::TooManyEntries));
}

#[test]
fn drop_budget_root_file_obeys_bytes_without_counting_an_entry() {
    let mut budget = DropBudget::default();
    assert_eq!(
        budget.observe_root_file(MAX_DROP_FILE_BYTES + 1),
        Err(DropRejection::FileTooLarge),
        "root file over the per-file limit"
    );
    assert_eq!(budget.entries, 0);
    budget
        .observe_root_file(MAX_DROP_FILE_BYTES)
        .expect("root file at the per-file limit");
    assert_eq!(budget.entries, 0, "the root is never an entry");
    assert_eq!(budget.total_bytes, MAX_DROP_FILE_BYTES);
}

#[test]
fn dropped_folder_is_bounded() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("many");
    std::fs::create_dir_all(&source).expect("source dir");
    for index in 0..300 {
        std::fs::write(source.join(format!("f{index}.txt")), b"x").expect("file");
    }
    let share = directory.path().join("share");
    let error = copy_dropped_file(&source, &share, &tr).expect_err("too many files");
    assert!(error.contains("too many files"), "{error}");
}

#[test]
fn dropped_folder_with_exactly_the_entry_limit_passes() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("exact");
    std::fs::create_dir_all(&source).expect("source dir");
    for index in 0..256 {
        std::fs::write(source.join(format!("f{index}.txt")), b"x").expect("file");
    }
    let share = directory.path().join("share");
    let summary = copy_dropped_file(&source, &share, &tr).expect("256 files pass");
    assert!(summary.contains("256"), "{summary}");
    let incoming = share.join("incoming");
    let delivered: Vec<_> = std::fs::read_dir(&incoming)
        .expect("incoming")
        .filter_map(|entry| entry.ok())
        .collect();
    assert_eq!(delivered.len(), 1, "one delivered folder: {delivered:?}");
    let folder = delivered[0].path();
    assert!(
        !folder
            .file_name()
            .expect("name")
            .to_string_lossy()
            .starts_with(".staging-"),
        "staging name must not be delivered: {folder:?}"
    );
    assert_eq!(
        std::fs::read_dir(&folder).expect("delivered").count(),
        256,
        "all 256 files delivered"
    );
}

#[test]
fn two_rapid_same_name_drops_land_as_two_distinct_destinations() {
    use super::copy_dropped_file;
    let directory = tempfile::tempdir().expect("temp dir");
    let share = directory.path().join("share");
    // Same file name, different contents, dropped concurrently (the
    // GUI runs each drop on its own spawn_blocking worker): neither
    // staging nor destination selection may collide or overwrite.
    let mut sources = Vec::new();
    for (label, body) in [("a", "first-drop-body"), ("b", "second-drop-body")] {
        let source = directory.path().join(label).join("report.txt");
        std::fs::create_dir_all(source.parent().expect("parent")).expect("source dir");
        std::fs::write(&source, body).expect("source file");
        sources.push(source);
    }
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for source in &sources {
            let share = share.clone();
            handles.push(scope.spawn(move || {
                let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
                copy_dropped_file(source, &share, &tr)
            }));
        }
        for handle in handles {
            handle.join().expect("drop thread").expect("drop succeeds");
        }
    });
    let incoming = share.join("incoming");
    let mut bodies: Vec<String> = std::fs::read_dir(&incoming)
        .expect("incoming")
        .filter_map(|entry| entry.ok())
        .map(|entry| std::fs::read_to_string(entry.path()).expect("delivered file"))
        .collect();
    bodies.sort();
    assert_eq!(bodies, ["first-drop-body", "second-drop-body"]);
    // The destination names are the original plus the macOS collision
    // name — never a timestamp/prefix invention.
    let mut names: Vec<String> = std::fs::read_dir(&incoming)
        .expect("incoming")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["report copy.txt", "report.txt"]);
}

#[test]
fn dropped_folder_over_the_entry_limit_leaves_no_partial_dir() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("over");
    std::fs::create_dir_all(&source).expect("source dir");
    for index in 0..257 {
        std::fs::write(source.join(format!("f{index}.txt")), b"x").expect("file");
    }
    let share = directory.path().join("share");
    let error = copy_dropped_file(&source, &share, &tr).expect_err("257 files fail");
    assert!(error.contains("too many files"), "{error}");
    let incoming = share.join("incoming");
    assert!(
        !incoming.exists()
            || std::fs::read_dir(&incoming)
                .expect("incoming")
                .next()
                .is_none(),
        "no partial or staging dir left behind"
    );
}

/// A drop source held open by its owner (the Word-open .docx
/// shape: sharing denied on Windows) must fail the copy with the
/// named reason — the picker's handler turns this `Err` into a
/// visible error notice — and leave neither a delivered file nor
/// a staged `.part` behind.
#[cfg(windows)]
#[test]
fn locked_dropped_docx_fails_visibly_and_leaves_no_partial() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("locked.docx");
    std::fs::write(&source, b"PK\x03\x04word/document.xml").expect("docx bytes");
    let share = directory.path().join("share");

    // GENERIC_READ with share mode 0 (deny every sharing mode):
    // the same lock shape an office suite puts on an open
    // document. Raw access/disposition/attribute bits keep the
    // fixture free of extra feature gates.
    let wide: Vec<u16> = source
        .to_string_lossy()
        .encode_utf16()
        .chain(core::iter::once(0))
        .collect();
    let handle = unsafe {
        windows_sys::Win32::Storage::FileSystem::CreateFileW(
            wide.as_ptr(),
            0x8000_0000,
            0,
            core::ptr::null(),
            3,
            0x80,
            core::ptr::null_mut(),
        )
    };
    assert!(
        !handle.is_null() && (handle as isize) != -1,
        "exclusive lock handle"
    );
    let result = copy_dropped_file(&source, &share, &tr);
    // SAFETY: `handle` is the live lock above, closed exactly once.
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(handle);
    }
    let error = result.expect_err("a locked drop source must fail the copy");
    assert!(error.contains("cannot copy"), "{error}");
    assert!(error.contains("locked.docx"), "{error}");
    let incoming = share.join("incoming");
    assert!(
        !incoming.exists()
            || std::fs::read_dir(&incoming)
                .expect("incoming")
                .next()
                .is_none(),
        "no partial delivery left behind"
    );
    let staging_root = directory.path().join(".drop-staging");
    if staging_root.exists() {
        for entry in std::fs::read_dir(&staging_root)
            .expect("staging root")
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.ends_with(".part"), "no staged .part left: {name}");
        }
    }
}

/// Unix twin of the locked-source drop: mode 000 makes the copy
/// fail with permission denied, which must surface the same way.
#[cfg(unix)]
#[test]
fn unreadable_dropped_file_fails_visibly_and_leaves_no_partial() {
    use super::copy_dropped_file;
    use std::os::unix::fs::PermissionsExt;

    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("locked.docx");
    std::fs::write(&source, b"PK\x03\x04word/document.xml").expect("docx bytes");
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o000))
        .expect("lock the source");
    let share = directory.path().join("share");
    let error = copy_dropped_file(&source, &share, &tr)
        .expect_err("an unreadable drop source must fail the copy");
    assert!(error.contains("cannot copy"), "{error}");
    assert!(error.contains("locked.docx"), "{error}");
    let incoming = share.join("incoming");
    assert!(
        !incoming.exists()
            || std::fs::read_dir(&incoming)
                .expect("incoming")
                .next()
                .is_none(),
        "no partial delivery left behind"
    );
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644))
        .expect("unlock for cleanup");
}

// The former total-bytes integration test (three sparse 1.5 GiB
// files) and the former single-file oversize integration test
// (`dropped_oversize_file_is_refused_before_copying`, a 2 GiB+1
// sparse root file) are replaced by the pure DropBudget tests
// above: `drop_budget_root_file_obeys_bytes_without_counting_an_entry`
// covers `observe_root_file(MAX_DROP_FILE_BYTES + 1)` — the exact
// per-file/root-cap path `walk_drop` uses for a dropped root file —
// and `drop_budget_rejects_a_file_over_the_per_file_limit` /
// `drop_budget_rejects_total_overflow_without_wrapping` cover the
// per-file and total caps. `copy_dropped_file`/`walk_drop` carry no
// separate size logic: the pre-flight walk charges `metadata.len()`
// to the same DropBudget before any staging or copy, so only its
// budget rejection ever needed multi-GiB fixtures. Those fixtures
// were also flaky by class — sparse files can allocate for real
// (NTFS under load, or filesystems without sparse support) and fill
// the disk. Real-IO copy behavior and refusal-before-copying (no
// destination left behind) stay covered by the small-file
// integration tests around here (`dropped_folder_is_bounded`,
// `dropped_folder_over_the_entry_limit_leaves_no_partial_dir`).

/// Fake bridge over a real loopback socket: serves a files payload
/// whose name contains a space and asserts the bytes request travels
/// percent-encoded (`my%20notes.txt`).
#[test]
fn guest_typed_clipboard_downloads_spaced_names_percent_encoded() {
    use super::guest_typed_clipboard;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    // Sets the shared `done` flag on drop, so a panicking client call
    // still ends the fake bridge instead of leaking its thread.
    struct FinishOnDrop(Arc<AtomicBool>);
    impl Drop for FinishOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let payload: &[u8] = b"hello";
    let listener = TcpListener::bind("127.0.0.1:0").expect("fake bridge listener");
    let port = listener.local_addr().expect("address").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    // The client pools connections, so the fake bridge speaks HTTP/1.1
    // keep-alive: several requests per connection, a request never
    // split from its response by a close. Closing a pooled connection
    // under the client makes it retry on a dead socket (a reset on
    // Windows, a refused retry once the listener is gone). `done` ends
    // the server once the client call returned - no timer decides the
    // outcome, and the trailing ack (only sent when the host could
    // write its clipboard) needs no special case.
    let done = Arc::new(AtomicBool::new(false));
    let server_done = Arc::clone(&done);
    let server = std::thread::spawn(move || {
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // A nonblocking listener can hand back a nonblocking
                    // socket on Windows, and then reads return WouldBlock
                    // before the client's request arrives. The read
                    // timeout below needs blocking mode to mean
                    // anything.
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream
                        .set_read_timeout(Some(Duration::from_millis(200)))
                        .expect("read timeout");
                    let mut buffered: Vec<u8> = Vec::new();
                    loop {
                        // Read one complete request head, then the body
                        // the head announces (the ack POST has one).
                        let head_end = loop {
                            if let Some(at) =
                                buffered.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break Some(at + 4);
                            }
                            let mut chunk = [0_u8; 1024];
                            match stream.read(&mut chunk) {
                                Ok(0) => break None,
                                Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                                Err(error)
                                    if matches!(
                                        error.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    // No request in flight: a keep-alive
                                    // connection may just be idle, so
                                    // only a finished client ends us.
                                    if server_done.load(Ordering::Relaxed) {
                                        return;
                                    }
                                }
                                Err(_) => break None,
                            }
                        };
                        let Some(head_end) = head_end else { break };
                        let head = String::from_utf8_lossy(&buffered[..head_end]).into_owned();
                        buffered.drain(..head_end);
                        let request_line = head.lines().next().unwrap_or_default();
                        let path = request_line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or_default()
                            .to_owned();
                        let length = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                if !name.trim().eq_ignore_ascii_case("content-length") {
                                    return None;
                                }
                                value.trim().parse::<usize>().ok()
                            })
                            .unwrap_or(0);
                        while buffered.len() < length {
                            let mut chunk = [0_u8; 1024];
                            match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                            }
                        }
                        buffered.drain(..length.min(buffered.len()));
                        let (status, body): (&str, Vec<u8>) = if path.starts_with("/clipboard.json")
                        {
                            (
                                "200 OK",
                                br#"{"kind":"files","id":7,"files":[{"name":"my notes.txt","size":5}]}"#
                                    .to_vec(),
                            )
                        } else if path.starts_with("/clipboard/bytes/7/") {
                            assert!(
                                path.contains("my%20notes.txt"),
                                "spaced name must be percent-encoded in the request path: {path}"
                            );
                            ("200 OK", payload.to_vec())
                        } else if path == "/clipboard/ack" {
                            ("204 No Content", Vec::new())
                        } else {
                            ("404 Not Found", Vec::new())
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        );
                        // A client that went away early must not kill
                        // the fake bridge for the remaining requests.
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if server_done.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("fake bridge accept failed: {error}"),
            }
        }
    });

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let finish = FinishOnDrop(Arc::clone(&done));
    let outcome = guest_typed_clipboard(
        port,
        "",
        root,
        &|| None,
        "",
        0,
        &reims_core::prelude::ClipboardPolicy {
            sync_files: true,
            sync_images: true,
            ..reims_core::prelude::ClipboardPolicy::default()
        },
        &super::PlatformHostClipboard,
    )
    .expect("guest typed clipboard");
    drop(finish);
    server.join().expect("fake bridge thread");
    match outcome {
        super::GuestTypedClipboard::Files {
            id,
            dir,
            delivery: _,
        } => {
            assert_eq!(id, 7);
            assert_eq!(dir, root.join("clipboard-guest").join("7"));
            let delivered = std::fs::read(dir.join("my notes.txt")).expect("delivered file");
            assert_eq!(delivered, payload, "file bytes round-trip");
        }
        other => panic!("expected Files outcome, got {other:?}"),
    }
}

/// Regression: a guest image is staged to `clipboard-guest/<id>/image.png`
/// before the platform clipboard write is attempted, so a host without a
/// clipboard tool (on Linux: neither the bundled helper nor a system
/// clipboard tool) still delivers the image instead of losing it
/// behind a consumed ack.
#[test]
fn guest_typed_clipboard_stages_images_before_applying() {
    use super::guest_typed_clipboard;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    struct FinishOnDrop(Arc<AtomicBool>);
    impl Drop for FinishOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let png: &[u8] = b"\x89PNG\r\n\x1a\nfake-image-bytes";
    let listener = TcpListener::bind("127.0.0.1:0").expect("fake bridge listener");
    let port = listener.local_addr().expect("address").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let done = Arc::new(AtomicBool::new(false));
    let server_done = Arc::clone(&done);
    let meta = format!("{{\"kind\":\"image\",\"id\":9,\"size\":{}}}", png.len());
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .expect("read timeout");
                    // One request per connection; the response closes it.
                    let mut buffered: Vec<u8> = Vec::new();
                    let mut chunk = [0_u8; 1024];
                    let head = loop {
                        if let Some(at) = buffered.windows(4).position(|w| w == b"\r\n\r\n") {
                            break String::from_utf8_lossy(&buffered[..at]).into_owned();
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break String::new(),
                            Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                        }
                    };
                    let path = head
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    let (status, body): (&str, Vec<u8>) = if path.starts_with("/clipboard.json") {
                        ("200 OK", meta.as_bytes().to_vec())
                    } else if path == "/clipboard/image" {
                        ("200 OK", png.to_vec())
                    } else {
                        ("204 No Content", Vec::new())
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if server_done.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("fake bridge accept failed: {error}"),
            }
        }
    });

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let finish = FinishOnDrop(Arc::clone(&done));
    let outcome = guest_typed_clipboard(
        port,
        "",
        root,
        &|| None,
        "",
        0,
        &reims_core::prelude::ClipboardPolicy {
            sync_files: true,
            sync_images: true,
            ..reims_core::prelude::ClipboardPolicy::default()
        },
        &super::PlatformHostClipboard,
    )
    .expect("guest typed clipboard");
    drop(finish);
    server.join().expect("fake bridge thread");
    match outcome {
        super::GuestTypedClipboard::Image { id, dir, write: _ } => {
            assert_eq!(id, 9);
            assert_eq!(dir, root.join("clipboard-guest").join("9"));
            let staged = std::fs::read(dir.join("image.png")).expect("staged image");
            assert_eq!(staged, png, "image bytes are staged before applying");
        }
        other => panic!("expected Image outcome, got {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn dropped_root_symlink_is_a_clean_zero_file_noop() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let outside = directory.path().join("outside-secret.txt");
    std::fs::write(&outside, b"secret").expect("outside file");
    let link = directory.path().join("link.txt");
    std::os::unix::fs::symlink(&outside, &link).expect("symlink");
    let share = directory.path().join("share");
    let summary = copy_dropped_file(&link, &share, &tr).expect("root symlink drop is a no-op");
    assert!(summary.contains('0'), "{summary}");
    let incoming = share.join("incoming");
    let delivered = std::fs::read_dir(&incoming)
        .expect("incoming")
        .filter_map(|entry| entry.ok())
        .count();
    assert_eq!(delivered, 0, "nothing may be delivered for a symlink root");
}

#[cfg(unix)]
#[test]
fn dropped_fifo_is_skipped_not_copied() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("drop");
    std::fs::create_dir_all(&source).expect("source dir");
    std::fs::write(source.join("real.txt"), b"real").expect("real file");
    let fifo = source.join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    if !made.success() {
        // No mkfifo on this host: the code guard still applies, but
        // there is no fixture to plant.
        return;
    }
    let share = directory.path().join("share");
    let summary = copy_dropped_file(&source, &share, &tr).expect("copy drop");
    assert!(summary.contains('1'), "{summary}");
    let incoming = share.join("incoming");
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&incoming).expect("incoming").flatten() {
        let folder = entry.path();
        for inner in std::fs::read_dir(&folder)
            .expect("delivered folder")
            .flatten()
        {
            names.push(inner.file_name().to_string_lossy().into_owned());
        }
    }
    assert_eq!(names, ["real.txt"], "the fifo must not be delivered");
}

#[cfg(unix)]
#[test]
fn dropped_symlinks_are_skipped_not_followed() {
    use super::copy_dropped_file;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let outside = directory.path().join("outside-secret.txt");
    std::fs::write(&outside, b"secret").expect("outside file");
    let source = directory.path().join("drop");
    std::fs::create_dir_all(&source).expect("source dir");
    std::fs::write(source.join("real.txt"), b"real").expect("real file");
    std::os::unix::fs::symlink(&outside, source.join("link.txt")).expect("symlink");
    let share = directory.path().join("share");
    let summary = copy_dropped_file(&source, &share, &tr).expect("copy drop");
    assert!(summary.contains("1"), "{summary}");
    let incoming = share.join("incoming");
    let copied: Vec<String> = std::fs::read_dir(&incoming)
        .expect("incoming")
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let inner: Vec<String> = std::fs::read_dir(path)
                .map(|entries| {
                    entries
                        .filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            format!("{name}:{inner:?}")
        })
        .collect();
    assert!(
        copied.iter().all(|entry| !entry.contains("link")),
        "symlink was not followed: {copied:?}"
    );
}

/// The `/bootstrap` secret is a pure function of the bridge token: the
/// same token must render the same command on every screen, and a
/// different token must never unlock another VM's install script. The
/// pair stamped by a real start must be derived from the token the
/// bridge actually serves (the VM's `bridge.token`), and starting must
/// leave the boot-minted shared token untouched: VM creation reads it.
#[test]
fn install_secret_is_derived_from_the_bridge_token() {
    let first = install_secret("token-a");
    assert_eq!(first, install_secret("token-a"));
    assert_ne!(first, install_secret("token-b"));
    assert_eq!(first.len(), 32);
    assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));

    // Adopt a VM whose bridge.token differs from the boot token.
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = crate::test_support::boot_with_root(root);
    studio.form.bridge_port = String::from("18084");
    let boot_token = studio.bridge.token.clone();
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("bridge.token"), "served-vm-token\n").expect("bridge token");
    assert_ne!(
        boot_token, "served-vm-token",
        "the boot token is a different mint"
    );

    let _task = super::start_bridge(&mut studio);
    assert_eq!(
        studio.bridge.install_secret,
        Some((studio.vm.name.clone(), install_secret("served-vm-token"))),
        "the rendered secret matches the token the bridge serves"
    );
    assert_eq!(
        studio.bridge.token, boot_token,
        "start_bridge must not overwrite the boot token"
    );
}
