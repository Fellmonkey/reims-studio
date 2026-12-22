use super::{GuestWindowHandle, client_size, corrected_outer_size, find_guest_window};

#[test]
fn corrected_preserves_frame_and_aspect() {
    // Frame 16x39 around an 800x600 client; 16:9 guest -> height 450.
    assert_eq!(
        corrected_outer_size(800, 600, 816, 639, 1920, 1080),
        (816, 489)
    );
}

#[test]
fn corrected_rounds_height() {
    // 801 * 1080 / 1920 = 450.5625 -> 451, plus a 39px frame.
    assert_eq!(
        corrected_outer_size(801, 600, 817, 639, 1920, 1080),
        (817, 490)
    );
    // Exact .5 rounds up: 1000 * 1 / 2 = 500 for a 2:1 guest at width
    // 1000, no frame.
    assert_eq!(
        corrected_outer_size(1000, 500, 1000, 500, 2, 1),
        (1000, 500)
    );
    assert_eq!(corrected_outer_size(801, 10, 801, 10, 2, 1), (801, 401));
}

#[test]
fn corrected_clamps_client_height_to_minimum() {
    // 100px wide at 16:9 is 56px tall, clamped to the 300px minimum;
    // the 39px frame is added back below it.
    assert_eq!(
        corrected_outer_size(100, 100, 116, 139, 1920, 1080),
        (116, 339)
    );
}

#[test]
fn corrected_degenerate_inputs() {
    // Zero guest dimensions leave the outer size unchanged.
    assert_eq!(
        corrected_outer_size(800, 600, 816, 639, 0, 1080),
        (816, 639)
    );
    assert_eq!(
        corrected_outer_size(800, 600, 816, 639, 1920, 0),
        (816, 639)
    );
    assert_eq!(corrected_outer_size(800, 600, 816, 639, 0, 0), (816, 639));
    // Outer smaller than client: frame saturates to zero.
    assert_eq!(
        corrected_outer_size(800, 600, 400, 300, 1920, 1080),
        (800, 450)
    );
    // Zero client width: target height still clamps to 300.
    assert_eq!(corrected_outer_size(0, 0, 16, 39, 1920, 1080), (16, 339));
    // All zero with a real guest size: frame is zero, height clamps.
    assert_eq!(corrected_outer_size(0, 0, 0, 0, 1920, 1080), (0, 300));
}

#[test]
fn forget_saved_window_style_is_idempotent_for_unknown_handles() {
    // No entry exists for these handles (and off Windows there is no
    // table at all): forgetting must be a silent no-op, repeatedly.
    for raw in [0usize, 1, usize::MAX] {
        let handle = GuestWindowHandle::from_raw(raw);
        super::forget_saved_window_style(&handle);
        super::forget_saved_window_style(&handle);
        assert!(handle.is_null() == (raw == 0));
    }
}

#[test]
fn select_window_by_pid_picks_first_match() {
    // (window id, owner pid); windows without a readable pid
    // never match, and the first match wins.
    let candidates = [
        (100, Some(7)),
        (200, None),
        (300, Some(4242)),
        (400, Some(4242)),
        (500, Some(9)),
    ];
    assert_eq!(
        super::select_window_by_pid(&candidates, 4242),
        Some(300),
        "first matching window wins"
    );
    assert_eq!(super::select_window_by_pid(&candidates, 7), Some(100));
    assert_eq!(
        super::select_window_by_pid(&candidates, 0),
        None,
        "pid 0 never matches"
    );
    assert_eq!(
        super::select_window_by_pid(&candidates, 9999),
        None,
        "no candidate owned by pid"
    );
    assert_eq!(
        super::select_window_by_pid(&[], 4242),
        None,
        "empty client list"
    );
    assert_eq!(
        super::select_window_by_pid(&[(1, None), (2, None)], 4242),
        None,
        "no readable pids at all"
    );
}

#[test]
fn motif_hints_toggle_only_the_decorations_field() {
    // [flags, functions, decorations, input_mode, status]
    assert_eq!(super::motif_hints(true), [2, 0, 0, 0, 0]);
    assert_eq!(super::motif_hints(false), [2, 0x1F, 1, 0, 0]);
}

#[test]
fn motif_hints_encode_decode_round_trip() {
    for borderless in [true, false] {
        let hints = super::motif_hints(borderless);
        let bytes = super::encode_motif_hints(&hints);
        assert_eq!(bytes.len(), 20, "five 32-bit words");
        assert_eq!(super::decode_motif_hints(&bytes), Some(hints));
    }
    // Longer payloads decode their first five words; a torn or empty
    // payload is rejected instead of being padded.
    let mut longer = super::encode_motif_hints(&[2, 0x1F, 7, 0, 1]);
    longer.extend_from_slice(&[9, 0, 0, 0]);
    assert_eq!(super::decode_motif_hints(&longer), Some([2, 0x1F, 7, 0, 1]));
    assert_eq!(super::decode_motif_hints(&[0; 19]), None);
    assert_eq!(super::decode_motif_hints(&[]), None);
}

#[test]
fn select_largest_prefers_area_and_keeps_first_on_ties() {
    assert_eq!(super::select_largest(&[]), None);
    assert_eq!(
        super::select_largest(&[(10, 100), (20, 900), (30, 400)]),
        Some(20)
    );
    assert_eq!(
        super::select_largest(&[(10, 900), (20, 900)]),
        Some(10),
        "ties keep the earlier window, like the Windows strategy"
    );
}

#[test]
fn largest_visible_window_for_pid() {
    // (hwnd, owner pid, visible, area); mirrors the Linux
    // `select_largest` semantics through the Windows candidate
    // shape: pid filter, invisible skipped, non-positive areas
    // skipped, largest wins, ties keep the first, pid 0 -> None.
    type Candidate = (u64, u32, bool, i64);
    let cases: Vec<(&str, Vec<Candidate>, u32, Option<u64>)> = vec![
        (
            "pid zero never matches",
            vec![(10, 0, true, 9_999)],
            0,
            None,
        ),
        ("empty candidate list", vec![], 42, None),
        (
            "no candidate owned by pid",
            vec![(10, 7, true, 500), (11, 8, true, 500)],
            42,
            None,
        ),
        (
            "invisible candidates are skipped",
            vec![(10, 42, false, 10_000), (11, 42, true, 100)],
            42,
            Some(11),
        ),
        (
            "only invisible windows -> None",
            vec![(10, 42, false, 500), (11, 7, true, 500)],
            42,
            None,
        ),
        (
            "non-positive areas are skipped",
            vec![(10, 42, true, 0), (11, 42, true, -5), (12, 42, true, 50)],
            42,
            Some(12),
        ),
        (
            "only non-positive areas -> None",
            vec![(10, 42, true, 0), (11, 42, true, -5)],
            42,
            None,
        ),
        (
            "largest visible area wins",
            vec![
                (10, 42, true, 100),
                (11, 42, true, 900),
                (12, 42, true, 400),
            ],
            42,
            Some(11),
        ),
        (
            "larger window of another pid is ignored",
            vec![(10, 99, true, 9_999), (11, 42, true, 10)],
            42,
            Some(11),
        ),
        (
            "ties keep the first candidate",
            vec![(10, 42, true, 900), (11, 42, true, 900)],
            42,
            Some(10),
        ),
    ];
    for (label, candidates, pid, expected) in cases {
        assert_eq!(
            super::select_largest_visible_for_pid(&candidates, pid),
            expected,
            "{label}"
        );
    }
}

#[test]
fn geometry_size_rejects_zero_areas() {
    assert_eq!(super::geometry_size(120, 90), Some((120, 90)));
    assert_eq!(super::geometry_size(0, 90), None);
    assert_eq!(super::geometry_size(120, 0), None);
    assert_eq!(super::geometry_size(0, 0), None);
}

/// Saturation table for the `ConfigureWindow` clamps: in-range
/// values pass through, out-of-range values pin to the i16/u16
/// edges (negative coordinates saturate low, never wrap).
#[test]
fn clamp_helpers_saturate_at_the_configure_window_edges() {
    let i16_cases = [
        (i32::MIN, i16::MIN),
        (-40_000, i16::MIN),
        (-32_769, i16::MIN),
        (-32_768, i16::MIN),
        (-1, -1),
        (0, 0),
        (32_767, i16::MAX),
        (32_768, i16::MAX),
        (40_000, i16::MAX),
        (i32::MAX, i16::MAX),
    ];
    for (input, expected) in i16_cases {
        assert_eq!(super::clamp_i16(input), expected, "clamp_i16({input})");
    }
    let u16_cases = [
        (0_u32, 0_u16),
        (65_535, u16::MAX),
        (65_536, u16::MAX),
        (u32::MAX, u16::MAX),
    ];
    for (input, expected) in u16_cases {
        assert_eq!(super::clamp_u16(input), expected, "clamp_u16({input})");
    }
}

#[test]
fn window_id_rejects_null_and_unrepresentable_handles() {
    assert_eq!(super::window_id(&GuestWindowHandle::from_raw(0)), None);
    assert_eq!(super::window_id(&GuestWindowHandle::from_raw(42)), Some(42));
    #[cfg(target_pointer_width = "64")]
    assert_eq!(
        super::window_id(&GuestWindowHandle::from_raw(
            usize::try_from(u64::from(u32::MAX) + 1).expect("fits usize")
        )),
        None,
        "an XID wider than u32 is unrepresentable"
    );
}

/// The generic saved-state table behind both Linux tables and the
/// Windows one: first-save wins under `insert_if_absent`, and
/// forget removes exactly one key.
#[test]
fn saved_table_insert_get_forget() {
    use super::SavedTable;

    let table: SavedTable<u32, u32> = SavedTable::new();
    assert!(!table.contains(&7));
    assert_eq!(table.get(&7), None);

    assert!(table.insert_if_absent(7, 70));
    assert!(!table.insert_if_absent(7, 71), "first save wins");
    assert_eq!(table.get(&7), Some(70));
    assert!(table.contains(&7));

    assert!(table.insert_if_absent(8, 80));
    table.forget(&7);
    assert!(!table.contains(&7));
    assert_eq!(table.get(&8), Some(80), "forget drops only its key");
    table.forget(&7);
    assert_eq!(table.get(&8), Some(80), "double forget is a no-op");
}

#[cfg(target_os = "linux")]
#[test]
fn linux_window_ops_without_a_match_are_honest() {
    // With no reachable display, no `_NET_CLIENT_LIST` window
    // owned by pid 4242, and XID 1 (never allocated by an X
    // server), every operation must degrade to the stub-shaped
    // answers instead of fabricating a window — whether or not
    // this host happens to run an X server (see the module
    // docs; the live-server happy path is the ignored probe in
    // `linux::tests`).
    assert!(find_guest_window(4242).is_none());
    let handle = GuestWindowHandle::from_raw(1);
    assert!(client_size(&handle).is_none());
    assert!(!super::set_borderless(&handle, true));
    assert!(!super::set_borderless(&handle, false));
    assert!(!super::resize_preserving_aspect(&handle, 1920, 1080));
    super::forget_saved_window_style(&handle);
}

#[test]
fn null_and_zero_handles_are_rejected() {
    assert!(find_guest_window(0).is_none());
    let null_handle = GuestWindowHandle(0);
    assert!(super::window_style(&null_handle).is_none());
    assert!(client_size(&null_handle).is_none());
    assert!(!super::set_borderless(&null_handle, true));
    assert!(!super::set_borderless(&null_handle, false));
    assert!(!super::resize_preserving_aspect(&null_handle, 1920, 1080));
    assert!(!super::resize_preserving_aspect(
        &GuestWindowHandle(1),
        0,
        1080
    ));
    // Fullscreen surface: honest stub-shaped answers, never a panic.
    assert!(super::window_rect(&null_handle).is_none());
    assert!(!super::is_fullscreen(&null_handle));
    assert!(!super::window_is_foreground(&null_handle));
    #[cfg(windows)]
    assert_eq!(
        super::toggle_fullscreen(&null_handle),
        Err(super::FullscreenError::NoWindow)
    );
    #[cfg(target_os = "linux")]
    assert!(super::toggle_fullscreen(&null_handle).is_err());
    #[cfg(not(any(windows, target_os = "linux")))]
    assert_eq!(
        super::toggle_fullscreen(&null_handle),
        Err(super::FullscreenError::Unsupported)
    );
}

/// `GetGeometry` is parent-relative on X11; the translated root origin is
/// what makes a screen rectangle (and what the monitor lookup must see).
/// The table pins the combination without an X server.
#[test]
fn geometry_and_translated_origin_combine_into_a_screen_rect() {
    use super::{WindowRect, geometry_screen_rect};

    struct Case {
        geometry: (i16, i16, u16, u16),
        root_origin: (i16, i16),
        expected: WindowRect,
    }
    let cases = [
        // A decorated window: parent-relative (10, 20), but its root
        // origin is (500, 600) - the screen rect must use the latter.
        Case {
            geometry: (10, 20, 300, 200),
            root_origin: (500, 600),
            expected: WindowRect {
                left: 500,
                top: 600,
                right: 800,
                bottom: 800,
            },
        },
        // A direct root child: the translation equals the geometry.
        Case {
            geometry: (10, 20, 300, 200),
            root_origin: (10, 20),
            expected: WindowRect {
                left: 10,
                top: 20,
                right: 310,
                bottom: 220,
            },
        },
        // Negative origins (a monitor left of the root corner) stay signed.
        Case {
            geometry: (0, 0, 1920, 1080),
            root_origin: (-1920, 0),
            expected: WindowRect {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1080,
            },
        },
    ];
    for case in cases {
        assert_eq!(
            geometry_screen_rect(case.geometry, case.root_origin),
            case.expected,
            "geometry={:?} origin={:?}",
            case.geometry,
            case.root_origin
        );
    }
}

/// Live probe for the guest-window helpers against a real window owned by
/// another process (a PowerShell WinForms form created just for this).
///
/// Ignored by default because it needs an interactive Windows desktop and
/// briefly shows a window. Run explicitly:
/// `cargo test -p reims-platform guest_window -- --ignored`
#[cfg(windows)]
#[test]
#[ignore = "spawns a visible PowerShell window; run with --ignored on an interactive desktop"]
fn guest_window_ops_on_a_real_window() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::{resize_preserving_aspect, set_borderless, window_style};

    // Skip-guard: without an interactive desktop (a service session,
    // headless CI) the WinForms probe can never create its window, so
    // the probe must degrade to an honest skip here — and at the
    // spawn/timeout points below — instead of failing on expect.
    if std::env::var("SESSIONNAME").is_ok_and(|name| name == "Services") {
        eprintln!("skipping guest window probe: non-interactive (Services) session");
        return;
    }

    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;

    let script = "Add-Type -AssemblyName System.Windows.Forms; \
        $f = New-Object System.Windows.Forms.Form; \
        $f.Text = 'ReimsWindowProbe'; $f.Width = 900; $f.Height = 700; \
        $f.Show(); \
        [Console]::Out.WriteLine($f.Handle.ToInt64()); [Console]::Out.Flush(); \
        [System.Windows.Forms.Application]::Run()";
    let mut child = match Command::new("powershell.exe")
        .args(["-NoProfile", "-STA", "-Command", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("skipping guest window probe: cannot spawn PowerShell ({error})");
            return;
        }
    };
    let pid = child.id();
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("skipping guest window probe: PowerShell stdout unavailable");
        return;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(stdout).lines();
        let _ = tx.send(lines.next().and_then(Result::ok));
    });
    // No interactive desktop: the form never shows, so the probe
    // times out (or exits without a handle line) — an honest skip,
    // not a failure. Once a handle arrives the assertions below
    // run for real and must pass.
    let line = match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Some(line)) => line,
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("skipping guest window probe: PowerShell printed no window handle");
            return;
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("skipping guest window probe: no window within 30s (not interactive?)");
            return;
        }
    };
    let Ok(hwnd_value) = line.trim().parse::<i64>() else {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("skipping guest window probe: unparsable handle line {line:?}");
        return;
    };
    if hwnd_value == 0 {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("skipping guest window probe: PowerShell reported handle 0");
        return;
    }
    let handle = GuestWindowHandle(usize::try_from(hwnd_value).expect("probe HWND fits usize"));

    #[expect(
        clippy::disallowed_methods,
        reason = "the live probe must contain a panic from the WinForms message loop and report it as a skip"
    )]
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        std::thread::sleep(Duration::from_millis(300));
        let found = find_guest_window(pid).expect("find guest window by owner pid");
        assert_eq!(found, handle, "found window is the form window");

        let style_before = window_style(&handle).expect("style before");
        assert_ne!(style_before & WS_CAPTION, 0, "form has a caption");
        let size_before = client_size(&handle).expect("client size before");
        assert!(
            size_before.0 > 400 && size_before.1 > 300,
            "{size_before:?}"
        );

        assert!(set_borderless(&handle, true), "borderless on");
        // A second "on" while already stripped must not overwrite
        // the saved original style with the stripped one.
        assert!(set_borderless(&handle, true), "borderless on again");
        std::thread::sleep(Duration::from_millis(200));
        let style_borderless = window_style(&handle).expect("borderless style");
        assert_eq!(style_borderless & WS_CAPTION, 0, "caption stripped");
        assert_eq!(style_borderless & WS_THICKFRAME, 0, "frame stripped");
        let size_borderless = client_size(&handle).expect("borderless client size");
        assert!(
            size_borderless.1 > size_before.1,
            "borderless fills the monitor: {size_borderless:?} vs {size_before:?}"
        );

        assert!(set_borderless(&handle, false), "borderless off restores");
        std::thread::sleep(Duration::from_millis(200));
        let style_restored = window_style(&handle).expect("restored style");
        assert_ne!(style_restored & WS_CAPTION, 0, "caption restored");

        assert!(
            resize_preserving_aspect(&handle, 800, 600),
            "aspect resize runs"
        );
        std::thread::sleep(Duration::from_millis(200));
        let (width, height) = client_size(&handle).expect("client size after resize");
        let lhs = u64::from(width) * 600;
        let rhs = u64::from(height) * 800;
        assert!(
            lhs.abs_diff(rhs).saturating_mul(50) <= lhs.max(rhs),
            "client {width}x{height} is within 2% of 4:3"
        );
    }));
    let _ = child.kill();
    let _ = child.wait();
    result.expect("guest window probe assertions");
}
