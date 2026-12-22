use super::*;

#[test]
fn classifier_marks_error_words() {
    for line in [
        "something failed badly",
        "an ERROR occurred",
        "fatal: boom",
        "a panic in the worker thread",
        "error:",
        "x (error)",
        "vk_error_device_lost",
    ] {
        assert_eq!(classify_line(line), LogLevel::Error, "{line}");
    }
}

#[test]
fn classifier_respects_word_boundaries() {
    for line in ["terror in the logs", "errors were handled", "failedly"] {
        assert_ne!(classify_line(line), LogLevel::Error, "{line}");
    }
    assert_eq!(classify_line("terror"), LogLevel::Info);
}

#[test]
fn classifier_marks_warnings_and_plain_info() {
    assert_eq!(classify_line("a warning sign"), LogLevel::Warn);
    assert_eq!(classify_line("WARN: slow"), LogLevel::Warn);
    assert_eq!(classify_line("ordinary startup complete"), LogLevel::Info);
    // "warn" inside a longer word is not a warning.
    assert_eq!(classify_line("swarm of bees"), LogLevel::Info);
}

#[test]
fn classifier_marks_every_diagnostics_signature() {
    for line in [
        "reims-vgpu: VK_ERROR_DEVICE_LOST",
        "device lost while submitting",
        "Limit-HostMemory { held: 1 }",
        "whpx failed to initialize",
        "qmp channel closed",
        "No physical device found",
        "incompatible driver detected",
        "below the floor for vulkan",
        "out of memory in guest",
        "cannot allocate framebuffer",
        "engine: out-of-host-memory",
    ] {
        assert_eq!(classify_line(line), LogLevel::Error, "{line}");
    }
}

#[test]
fn classifier_precision_lines_are_never_errors() {
    assert_eq!(
        classify_line("precision report: no physical device and below the floor"),
        LogLevel::Info
    );
    assert_ne!(classify_line("precision: device lost"), LogLevel::Error);
}

#[test]
fn classifier_matches_diagnostics_pins() {
    // The same bodies analyze_logs reports must classify as errors,
    // line by line; ordinary lines must not.
    let error_lines = [
        "low: out of memory",
        "whpx failed with invalid parameter",
        "qmp channel closed",
        "Limit-HostMemory refused",
        "cannot allocate again",
        "device lost and vkerror_device_lost again",
        "No physical device found",
    ];
    for line in error_lines {
        assert_eq!(classify_line(line), LogLevel::Error, "{line}");
    }
    for line in [
        "rt-host-bytes-most 123",
        "rt-refused-limit 1",
        "ordinary startup complete",
    ] {
        assert_eq!(classify_line(line), LogLevel::Info, "{line}");
    }
}

#[test]
fn filter_is_case_insensitive_and_honors_errors_only() {
    let lines: Vec<String> = ["Alpha", "beta ERROR", "gamma", "alpha again"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        filter_indices(lines.iter().map(String::as_str), "ALPHA", false),
        vec![0, 3]
    );
    assert_eq!(
        filter_indices(lines.iter().map(String::as_str), "", true),
        vec![1]
    );
    assert_eq!(
        filter_indices(lines.iter().map(String::as_str), "beta", true),
        vec![1]
    );
    assert_eq!(
        filter_indices(lines.iter().map(String::as_str), "beta", false),
        vec![1]
    );
    assert!(filter_indices(lines.iter().map(String::as_str), "zzz", false).is_empty());
    assert_eq!(
        filter_indices(lines.iter().map(String::as_str), " ", false),
        vec![0, 1, 2, 3]
    );
}

#[test]
fn filter_counts_duplicate_logical_lines_once() {
    // App entries collapse repeats before filtering: one logical
    // line is one match however often it repeated.
    let logical = ["stamp wait", "other"];
    assert_eq!(
        filter_indices(logical.iter().copied(), "stamp", false),
        vec![0]
    );
}

#[test]
fn page_slice_clamps_pages_and_handles_edges() {
    let indices: Vec<usize> = (0..10).collect();
    assert_eq!(page_slice(&indices, 0, 3), &[0, 1, 2]);
    assert_eq!(page_slice(&indices, 3, 3), &[9]);
    assert_eq!(page_slice(&indices, 99, 3), &[9]);
    assert!(page_slice(&indices, 0, 0).is_empty());
    assert!(page_slice(&[], 0, 5).is_empty());
    let exact: Vec<usize> = (0..6).collect();
    assert_eq!(page_slice(&exact, 1, 3), &[3, 4, 5]);
    assert_eq!(page_slice(&exact, 2, 3), &[3, 4, 5]);
    assert_eq!(page_count(10, 3), 4);
    assert_eq!(page_count(0, 3), 0);
    assert_eq!(page_count(10, 0), 0);
}

#[test]
fn tail_appends_and_carries_partial_between_chunks() {
    let mut tail = FileTail::new();
    assert_eq!(tail.apply_chunk(b"one\ntw", 6), 1);
    assert_eq!(tail.lines_vec(), vec!["one"]);
    assert_eq!(tail.partial, "tw");
    assert_eq!(tail.offset, 6);
    assert_eq!(tail.apply_chunk(b"o\nthree\n", 14), 2);
    assert_eq!(tail.lines_vec(), vec!["one", "two", "three"]);
    assert_eq!(tail.partial, "");
    assert_eq!(tail.text(), "one\ntwo\nthree");
}

#[test]
fn tail_splits_crlf_and_strips_carriage_returns() {
    let mut tail = FileTail::new();
    tail.apply_chunk(b"a\r\nb\r\n", 6);
    assert_eq!(tail.lines_vec(), vec!["a", "b"]);
}

#[test]
fn tail_drops_oversize_lines_whole() {
    let mut tail = FileTail::new();
    let mut chunk = vec![b'x'; MAX_LINE_BYTES + 10];
    chunk.push(b'\n');
    chunk.extend_from_slice(b"after\n");
    let added = tail.apply_chunk(&chunk, chunk.len() as u64);
    assert_eq!(added, 1);
    assert_eq!(tail.lines_vec(), vec!["after"]);
    // An oversize line arriving across chunks is also dropped whole.
    let mut tail = FileTail::new();
    let first = vec![b'y'; MAX_LINE_BYTES + 5];
    tail.apply_chunk(&first, first.len() as u64);
    let second = b"more tail\nok\n";
    let size = (first.len() + second.len()) as u64;
    assert_eq!(tail.apply_chunk(second, size), 1);
    assert_eq!(tail.lines_vec(), vec!["ok"]);
}

#[test]
fn tail_resets_when_the_file_shrinks() {
    let mut tail = FileTail::new();
    tail.apply_chunk(b"one\ntwo\n", 8);
    // File replaced by a shorter one, then new bytes arrive from 0.
    tail.apply_chunk(b"new\n", 4);
    assert!(tail.truncated);
    assert_eq!(tail.lines_vec(), vec!["new"]);
    assert_eq!(tail.offset, 4);
}

#[test]
fn tail_caps_retained_lines_and_bytes_from_the_head() {
    let mut tail = FileTail::new();
    let mut chunk = Vec::new();
    for index in 0..2500 {
        chunk.extend_from_slice(format!("line-{index}\n").as_bytes());
    }
    tail.apply_chunk(&chunk, chunk.len() as u64);
    assert_eq!(tail.lines.len(), MAX_RETAINED_LINES);
    assert!(tail.lines_vec()[0].starts_with("line-500"));
    assert!(tail.retained_bytes <= MAX_RETAINED_BYTES);
}

#[test]
fn tail_seed_applies_caps_and_from_initial_keeps_partial() {
    let tail = FileTail::from_initial(b"first\nsecond\npartial", 21);
    assert_eq!(tail.lines_vec(), vec!["first", "second"]);
    assert_eq!(tail.partial, "partial");
    assert_eq!(tail.offset, 21);

    let mut tail = FileTail::new();
    tail.seed(
        vec!["x".to_string(); MAX_RETAINED_LINES + 5],
        String::new(),
        9,
    );
    assert_eq!(tail.lines.len(), MAX_RETAINED_LINES);
    assert_eq!(tail.offset, 9);
}

/// Seed caps mirror live appends: a line over [`MAX_LINE_BYTES`] is
/// dropped whole, and an oversize trailing fragment is not kept as
/// the partial — the accumulator enters the oversize-skipping
/// state until the line's newline, exactly like a chunked append.
#[test]
fn tail_seed_drops_oversize_lines_and_partial() {
    let mut tail = FileTail::new();
    tail.seed(
        vec![
            String::from("keep"),
            "x".repeat(MAX_LINE_BYTES + 1),
            String::from("also-kept"),
        ],
        "y".repeat(MAX_LINE_BYTES + 1),
        9,
    );
    assert_eq!(tail.lines_vec(), vec!["keep", "also-kept"]);
    assert!(tail.partial.is_empty(), "oversize partial is not retained");
    assert_eq!(tail.offset, 9);
    // The rest of the oversize line is skipped to its newline, then
    // ordinary lines land again.
    tail.apply_chunk(b"tail of oversize\nok\n", 9 + 20);
    assert_eq!(tail.lines_vec(), vec!["keep", "also-kept", "ok"]);
}

/// The vm-launch section obeys the same render cap as the retained
/// tails: a launch log with more lines than [`LOG_RENDER_CAP`]
/// shows only its newest lines per frame (header + blank + capped
/// lines + blank), while the stored text stays whole for copy-all.
#[test]
fn visible_lines_caps_the_vm_launch_section() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    assert_eq!(studio.logs_ui.tab, LogTab::App);
    let launch: Vec<String> = (0..1000).map(|index| format!("launch-{index}")).collect();
    studio.logs_ui.set_vm_launch_text(launch.join("\n"));
    let shown = visible_lines(&studio);
    // Header, blank, the newest LOG_RENDER_CAP lines, trailing blank;
    // the App buffer itself is empty in this fixture.
    assert_eq!(shown.len(), LOG_RENDER_CAP + 3);
    assert_eq!(shown[2], format!("launch-{}", 1000 - LOG_RENDER_CAP));
    assert_eq!(shown[shown.len() - 2], format!("launch-{}", 1000 - 1));
    assert!(
        studio.logs_ui.vm_launch_text.contains("launch-0\n"),
        "retained launch text is untouched by the render cap"
    );
}

#[test]
fn large_copy_thresholds_are_exact() {
    assert!(!is_large_copy(499, 0));
    assert!(is_large_copy(500, 0));
    assert!(!is_large_copy(0, 65535));
    assert!(is_large_copy(0, 65536));
    assert!(!is_large_copy(499, 65535));
}

#[test]
fn count_lines_handles_crlf_and_trailing_partial() {
    assert_eq!(count_lines(""), 0);
    assert_eq!(count_lines("one"), 1);
    assert_eq!(count_lines("one\n"), 1);
    assert_eq!(count_lines("one\ntwo\n"), 2);
    assert_eq!(count_lines("one\ntwo"), 2);
    assert_eq!(count_lines("one\r\ntwo\r\n"), 2);
    assert_eq!(count_lines("one\r\ntwo"), 2);
    assert!(needs_large_copy_guard(&"a\n".repeat(500)));
    assert!(!needs_large_copy_guard("short\n"));
}

/// Render-range edges: empty, below/at the cap, above it (the
/// window ends at the newest line, so follow/snap-to-end keep
/// working), and the searching bypass (the pager bounds pages).
#[test]
fn render_range_edges() {
    assert_eq!(log_render_range(0, false), (0, 0));
    assert_eq!(log_render_range(0, true), (0, 0));
    assert_eq!(log_render_range(10, false), (0, 10));
    assert_eq!(log_render_range(LOG_RENDER_CAP, false), (0, LOG_RENDER_CAP));
    assert_eq!(
        log_render_range(LOG_RENDER_CAP + 1, false),
        (1, LOG_RENDER_CAP + 1)
    );
    assert_eq!(
        log_render_range(MAX_RETAINED_LINES, false),
        (MAX_RETAINED_LINES - LOG_RENDER_CAP, MAX_RETAINED_LINES)
    );
    assert_eq!(
        log_render_range(MAX_RETAINED_LINES, true),
        (0, MAX_RETAINED_LINES)
    );
}

/// A full 2000-line file tail renders only its last
/// [`LOG_RENDER_CAP`] lines — in follow and scrolled-up alike —
/// while a search page stays exactly the pager's slice.
#[test]
fn visible_lines_caps_the_render_but_not_the_retained_tail() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    studio.logs_ui.tab = LogTab::Qemu;
    let lines: Vec<String> = (0..MAX_RETAINED_LINES)
        .map(|index| format!("line-{index}"))
        .collect();
    studio.logs_ui.tails[0].seed(lines, String::new(), 0);
    assert_eq!(studio.logs_ui.tails[0].lines.len(), MAX_RETAINED_LINES);
    studio.logs_ui.filtered_cache = (0..MAX_RETAINED_LINES).collect();

    for follow in [true, false] {
        studio.logs_ui.follow = follow;
        let shown = visible_lines(&studio);
        assert_eq!(shown.len(), LOG_RENDER_CAP, "follow={follow}");
        assert_eq!(
            shown[0],
            format!("line-{}", MAX_RETAINED_LINES - LOG_RENDER_CAP)
        );
        assert_eq!(
            shown[LOG_RENDER_CAP - 1],
            format!("line-{}", MAX_RETAINED_LINES - 1)
        );
    }
    // Retained state is untouched by the render cap.
    assert_eq!(studio.logs_ui.tails[0].lines.len(), MAX_RETAINED_LINES);
    assert_eq!(studio.logs_ui.filtered_cache.len(), MAX_RETAINED_LINES);

    // Searching keeps the pager slice over the full filtered set.
    studio.logs_ui.query = String::from("line-1");
    let shown = visible_lines(&studio);
    let page_size = visible_page_size(studio.logs_ui.height_px);
    assert_eq!(shown.len(), page_size.min(MAX_RETAINED_LINES));
    assert_eq!(shown[0], "line-0");
    assert_eq!(shown[shown.len() - 1], format!("line-{}", shown.len() - 1));
}

#[test]
fn tab_mapping_is_stable() {
    assert_eq!(LogTab::App.file_index(), None);
    assert_eq!(LogTab::Qemu.file_index(), Some(0));
    assert_eq!(LogTab::Serial.file_index(), Some(1));
    assert_eq!(LogTab::from_index(0), LogTab::App);
    assert_eq!(LogTab::from_index(1), LogTab::Qemu);
    assert_eq!(LogTab::from_index(2), LogTab::Serial);
    assert_eq!(LogTab::from_index(9), LogTab::App);
}

/// The per-tick refresh is gated on a cheap input key: an unchanged
/// buffer costs one comparison, and every real input change refilters.
#[test]
fn filter_recompute_is_gated_on_the_unchanged_key() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    reset_filter_recompute_count();

    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 1, "the first refresh builds");
    recompute_log_filter(&mut studio);
    assert_eq!(
        filter_recompute_count(),
        1,
        "an unchanged key must not refilter"
    );

    studio.push_log("a brand new line");
    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 2, "a new log line refilters");

    studio.logs_ui.query = String::from("brand");
    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 3, "a query change refilters");

    studio.logs_ui.errors_only = true;
    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 4, "the errors toggle refilters");

    studio.logs_ui.frozen_len = Some(1);
    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 5, "the pause freeze refilters");

    studio.logs_ui.tab = LogTab::Qemu;
    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 6, "a tab switch refilters");

    studio.logs_ui.tails[0].apply_chunk(b"tail line\n", 10);
    recompute_log_filter(&mut studio);
    assert_eq!(filter_recompute_count(), 7, "new tail lines refilter");
}

/// The joined pane text is cached across identical frames: only a pane
/// input change rebuilds it.
#[test]
fn pane_body_is_cached_across_identical_frames() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    recompute_log_filter(&mut studio);
    reset_pane_rebuild_count();

    let first = pane_body(&studio);
    assert_eq!(pane_rebuild_count(), 1);
    let second = pane_body(&studio);
    assert_eq!(
        pane_rebuild_count(),
        1,
        "an identical frame reuses the cached body"
    );
    assert_eq!(first, second);

    // The pager is a pane input even when the page clamps to the same
    // slice: the key changes, so the body is rebuilt.
    studio.logs_ui.match_page = 1;
    let third = pane_body(&studio);
    assert_eq!(pane_rebuild_count(), 2);
    assert_eq!(third, first);

    // A new line refilters and rebuilds with new text.
    studio.push_log("fresh line");
    recompute_log_filter(&mut studio);
    let fourth = pane_body(&studio);
    assert_eq!(pane_rebuild_count(), 3);
    assert_ne!(fourth.text, first.text);
}

/// Golden: the cached pane is byte-identical to the uncached join for
/// a fixture with collapsed duplicates, an vm-launch section and an
/// empty-tab case.
#[test]
fn pane_body_matches_the_uncached_join_byte_for_byte() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    studio.logs.clear();
    studio.push_log("stamp wait");
    studio.push_log("stamp wait");
    studio.push_log("error: boom");
    studio
        .logs_ui
        .set_vm_launch_text(String::from("launch one\nlaunch two\n"));
    recompute_log_filter(&mut studio);

    let body = pane_body(&studio);
    assert!(!body.empty);
    assert_eq!(
        body.text,
        concat!(
            "VM launch\n\n",
            "launch one\n",
            "launch two\n\n",
            "stamp wait (x2)\n",
            "error: boom"
        )
    );
    assert_eq!(body.text, visible_lines(&studio).join("\n"));

    // Only the launch text changes: the revision is a pane key input,
    // so the cached body must rebuild with the new section instead of
    // serving the old one.
    studio
        .logs_ui
        .set_vm_launch_text(String::from("launch three\n"));
    let changed = pane_body(&studio);
    assert_ne!(changed.text, body.text);
    assert_eq!(changed.text, visible_lines(&studio).join("\n"));
    assert!(changed.text.contains("launch three"));
    assert!(!changed.text.contains("launch one"));

    // The empty-tab placeholder decision is part of the cached body.
    studio.logs.clear();
    studio.logs_ui.set_vm_launch_text(String::new());
    recompute_log_filter(&mut studio);
    let empty = pane_body(&studio);
    assert!(empty.empty);
    assert_eq!(empty.text, "");
    assert_eq!(empty.text, visible_lines(&studio).join("\n"));
}

/// Re-deriving the same launch text must not invalidate the pane: the
/// section is refreshed every tick, and a needless revision bump would
/// rebuild the whole pane each time.
#[test]
fn identical_launch_text_keeps_the_cached_pane() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    studio
        .logs_ui
        .set_vm_launch_text(String::from("launch one\n"));
    recompute_log_filter(&mut studio);
    reset_pane_rebuild_count();

    let first = pane_body(&studio);
    assert_eq!(pane_rebuild_count(), 1);
    studio
        .logs_ui
        .set_vm_launch_text(String::from("launch one\n"));
    let second = pane_body(&studio);
    assert_eq!(
        pane_rebuild_count(),
        1,
        "identical text keeps the revision and the cached body"
    );
    assert_eq!(first, second);

    studio
        .logs_ui
        .set_vm_launch_text(String::from("launch two\n"));
    let third = pane_body(&studio);
    assert_eq!(pane_rebuild_count(), 2, "changed text bumps the revision");
    assert_ne!(third.text, second.text);
    assert_eq!(third.text, visible_lines(&studio).join("\n"));
}

/// Tail revisions are unique per mutation, so a filter key built from
/// them can never mistake a replaced tail for the old one.
#[test]
fn tail_revision_changes_on_every_retained_lines_mutation() {
    let mut tail = FileTail::new();
    let initial = tail.revision;
    tail.apply_chunk(b"one\n", 4);
    let appended = tail.revision;
    assert_ne!(appended, initial);
    tail.apply_chunk(b"two\n", 8);
    assert_ne!(tail.revision, appended);
    let before_reset = tail.revision;
    tail.reset();
    assert_ne!(tail.revision, before_reset);
    // A fresh tail seeded from the same lines still has its own
    // revision (a replacement is never mistaken for the old tail).
    let mut other = FileTail::new();
    other.seed(vec![String::from("one")], String::new(), 0);
    assert_ne!(other.revision, tail.revision);
}

/// A multibyte character split across two reads must survive: the tail
/// carries the incomplete UTF-8 bytes into the next chunk instead of
/// decoding each chunk alone with `from_utf8_lossy`.
#[test]
fn tail_carries_a_split_multibyte_character_between_chunks() {
    let line = "привет мир\n";
    let bytes = line.as_bytes();
    // Split inside the two-byte 'п'.
    let mut tail = FileTail::new();
    assert_eq!(tail.apply_chunk(&bytes[..1], 1), 0);
    assert_eq!(tail.apply_chunk(&bytes[1..], bytes.len() as u64), 1);
    assert_eq!(tail.lines_vec(), vec!["привет мир"]);

    // A four-byte emoji fed one byte at a time.
    let line = "😀 ok\n";
    let mut tail = FileTail::new();
    for (index, byte) in line.as_bytes().iter().enumerate() {
        tail.apply_chunk(&[*byte], (index + 1) as u64);
    }
    assert_eq!(tail.lines_vec(), vec!["😀 ok"]);
}

/// A seeded initial tail can also end mid-character: the pending bytes
/// wait for the next chunk instead of being lost.
#[test]
fn tail_seed_carries_a_split_character_to_the_next_chunk() {
    let bytes = "ok\nд".as_bytes();
    let mut tail = FileTail::from_initial(&bytes[..bytes.len() - 1], 3);
    assert_eq!(tail.lines_vec(), vec!["ok"]);
    tail.apply_chunk(&bytes[bytes.len() - 1..], bytes.len() as u64);
    assert_eq!(tail.partial, "д");
}

/// Pausing freezes the rendered lines: lines appended (and evicted)
/// afterwards neither scroll the paused view nor trigger a refilter per
/// line, and Copy visible copies exactly the frozen text.
#[test]
fn pause_freezes_the_rendered_lines_across_eviction() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(directory.path());
    studio.logs.clear();
    for index in 0..300 {
        studio.push_log(format!("line-{index}"));
    }
    recompute_log_filter(&mut studio);
    let before = pane_body(&studio);
    studio.logs_ui.frozen_len = Some(app_view_len(&studio));
    let paused = pane_body(&studio);
    assert_eq!(paused, before, "the pause frame is what was on screen");
    // The first refresh after pausing rebuilds the key with the freeze
    // point; from then on the growing buffer behind it is irrelevant.
    recompute_log_filter(&mut studio);

    reset_filter_recompute_count();
    for index in 300..340 {
        studio.push_log(format!("line-{index}"));
    }
    recompute_log_filter(&mut studio);
    assert_eq!(
        filter_recompute_count(),
        0,
        "a paused view must not refilter for lines it cannot show"
    );
    assert_eq!(pane_body(&studio), paused, "eviction must not scroll it");
    assert_eq!(
        visible_lines(&studio).join("\n"),
        paused.text,
        "copy visible copies the frozen snapshot"
    );

    // Resume: the live view catches up with the buffer.
    studio.logs_ui.frozen_len = None;
    recompute_log_filter(&mut studio);
    let resumed = pane_body(&studio);
    assert!(resumed.text.contains("line-339"), "{}", resumed.text);
}
