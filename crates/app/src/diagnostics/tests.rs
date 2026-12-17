use super::*;

#[derive(Debug)]
struct ParsedEntry {
    name: String,
    body: Vec<u8>,
    crc: u32,
    offset: usize,
    method: u16,
    version: u16,
    external_attrs: u32,
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(
        bytes[offset..offset + 2]
            .try_into()
            .expect("two-byte zip field in range"),
    )
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("four-byte zip field in range"),
    )
}

fn parse_zip(bytes: &[u8]) -> Vec<ParsedEntry> {
    let mut entries = Vec::new();
    let mut offset = 0usize;
    while read_u32(bytes, offset) == 0x0403_4B50 {
        let version = read_u16(bytes, offset + 4);
        let method = read_u16(bytes, offset + 8);
        let crc = read_u32(bytes, offset + 14);
        let compressed_size = read_u32(bytes, offset + 18) as usize;
        let stored_size = read_u32(bytes, offset + 22) as usize;
        assert_eq!(
            compressed_size, stored_size,
            "stored entries have equal sizes"
        );
        let name_len = read_u16(bytes, offset + 26) as usize;
        let extra_len = read_u16(bytes, offset + 28) as usize;
        let name_start = offset + 30;
        let body_start = name_start + name_len + extra_len;
        let name = String::from_utf8_lossy(&bytes[name_start..name_start + name_len]).into_owned();
        let body = bytes[body_start..body_start + compressed_size].to_vec();
        entries.push(ParsedEntry {
            name,
            body,
            crc,
            offset,
            method,
            version,
            external_attrs: 0,
        });
        offset = body_start + compressed_size;
    }

    let central_offset = offset;
    let eocd_offset = bytes.len() - 22;
    assert_eq!(read_u32(bytes, eocd_offset), 0x0605_4B50);
    assert_eq!(read_u16(bytes, eocd_offset + 8) as usize, entries.len());
    assert_eq!(read_u16(bytes, eocd_offset + 10) as usize, entries.len());
    assert_eq!(
        read_u32(bytes, eocd_offset + 12) as usize,
        eocd_offset - central_offset
    );
    assert_eq!(read_u32(bytes, eocd_offset + 16) as usize, central_offset);
    assert_eq!(read_u16(bytes, eocd_offset + 20), 0);

    let mut central = central_offset;
    for entry in &mut entries {
        assert_eq!(read_u32(bytes, central), 0x0201_4B50);
        assert_eq!(read_u16(bytes, central + 6), 20);
        assert_eq!(read_u32(bytes, central + 16), entry.crc);
        entry.external_attrs = read_u32(bytes, central + 38);
        assert_eq!(read_u32(bytes, central + 42) as usize, entry.offset);
        let name_len = read_u16(bytes, central + 28) as usize;
        let extra_len = read_u16(bytes, central + 30) as usize;
        let comment_len = read_u16(bytes, central + 32) as usize;
        assert_eq!(
            &bytes[central + 46..central + 46 + name_len],
            entry.name.as_bytes()
        );
        central += 46 + name_len + extra_len + comment_len;
    }
    assert_eq!(central, eocd_offset);
    entries
}

fn contains_bytes(haystack: &[u8], needle: &str) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
}

fn entry_names(entries: &[ParsedEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.name.as_str()).collect()
}

#[test]
fn crc32_matches_known_vectors() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

#[test]
fn zip_store_round_trips_and_points_central_offsets_at_local_headers() {
    let entries = vec![
        ZipEntry {
            name: "a.txt".to_owned(),
            body: b"hello".to_vec(),
        },
        ZipEntry {
            name: "dir/b.log".to_owned(),
            body: Vec::new(),
        },
        ZipEntry {
            name: "bin.dat".to_owned(),
            body: vec![0, 255, 10],
        },
    ];
    let zip = zip_store(&entries);
    assert_eq!(zip, zip_store(&entries), "zip output must be deterministic");

    let parsed = parse_zip(&zip);
    assert_eq!(parsed.len(), entries.len());
    for (parsed_entry, original) in parsed.iter().zip(entries.iter()) {
        assert_eq!(parsed_entry.name, original.name);
        assert_eq!(parsed_entry.body, original.body);
        assert_eq!(parsed_entry.crc, crc32(&original.body));
        assert_eq!(parsed_entry.method, 0);
        assert_eq!(parsed_entry.version, 20);
        assert_eq!(parsed_entry.external_attrs, 0o644u32 << 16);
    }
}

#[test]
fn redact_text_replaces_roots_longest_first_in_both_separator_styles() {
    let roots = vec![
        "C:\\Users\\alice".to_owned(),
        "C:\\Users\\alice\\app".to_owned(),
    ];
    let input = "C:\\Users\\alice\\app\\log.txt C:/Users/alice/app/log.txt \
                 C:\\Users\\alice\\other.txt";
    assert_eq!(
        redact_text(input, &roots),
        "<path>\\log.txt <path>/log.txt <path>\\other.txt"
    );
}

#[test]
fn redact_text_replaces_user_profiles() {
    assert_eq!(
        redact_text("D:\\Users\\bob\\Docs\\f.txt", &[]),
        "<user-home>\\Docs\\f.txt"
    );
    assert_eq!(
        redact_text("/home/carol/code/x /Users/dave/code/y", &[]),
        "<user-home>/code/x <user-home>/code/y"
    );
}

#[test]
fn redact_text_replaces_header_and_key_credentials() {
    assert_eq!(redact_text("Bearer abcDEF123456", &[]), "Bearer <redacted>");
    assert_eq!(
        redact_text("Authorization: Bearer abcDEF123456", &[]),
        "Authorization: <redacted>"
    );
    let input = "api_token=abcdef1234567890 password: hunter2hunter2 \
                 secret=\"s3cr3tvalue99\" passwd=passwdvalue123";
    let output = redact_text(input, &[]);
    assert_eq!(
        output,
        "api_token=<redacted> password: <redacted> secret=\"<redacted>\" \
         passwd=<redacted>"
    );
    assert!(!output.contains("abcdef1234567890"));
    assert!(!output.contains("hunter2hunter2"));
    assert!(!output.contains("s3cr3tvalue99"));
    assert!(!output.contains("passwdvalue123"));
    // Recognized secret keys redact regardless of value length.
    assert_eq!(redact_text("token=abc123", &[]), "token=<redacted>");
}

#[test]
fn redact_text_replaces_mac_and_uuid_values() {
    assert_eq!(
        redact_text(
            "aa:bb:cc:dd:ee:ff 123e4567-e89b-12d3-a456-426614174000",
            &[]
        ),
        "<mac> <uuid>"
    );
}

#[test]
fn redact_text_replaces_serial_like_values_and_keeps_gateway() {
    let input = "serial=ABC123456 MLB: C02XYZ1234 ROM=ROM12345 \
                 osk=oskvalue123 board-id=BD12345678 from=somewhere123 host=10.0.2.2";
    let output = redact_text(input, &[]);
    assert_eq!(
        output,
        "serial=<redacted> MLB: <redacted> ROM=<redacted> \
         osk=<redacted> board-id=<redacted> from=somewhere123 host=10.0.2.2"
    );
}

#[test]
fn redact_text_replaces_serial_phrase_values() {
    for (input, expected) in [
        ("its serial is C02FDGY9PN5T", "its serial is <redacted>"),
        (
            "serial number is C02FDGY9PN5T",
            "serial number is <redacted>",
        ),
        ("serial number C02FDGY9PN5T", "serial number <redacted>"),
        ("serial is \"C02FDGY9PN5T\"", "serial is \"<redacted>\""),
        ("serial is 'C02FDGY9PN5T'", "serial is '<redacted>'"),
        ("SERIAL IS C02FDGY9PN5T", "SERIAL IS <redacted>"),
        ("serial is ABC12345", "serial is <redacted>"),
    ] {
        assert_eq!(redact_text(input, &[]), expected, "{input}");
    }
    for input in [
        "serial is unavailable",
        "serial is unknown",
        "serial is not set",
        "serial is ABC123",
        "serial is c02fdgy9pn5t",
        "serial is ABCDEFGH",
    ] {
        assert_eq!(redact_text(input, &[]), input, "{input}");
    }
}

/// Regression `local/112`: a diagnostics bundle leaked a serial number
/// written as prose (`its serial is …`) because only `key=value` forms
/// were redacted.
#[test]
fn regression_local_112() {
    let input = DiagnosticsInput {
        generated_at_unix: 1_700_000_000,
        app_version: "9.9.9-test".to_owned(),
        host: HostSummary::default(),
        config_json: None,
        doctor_findings: Vec::new(),
        logs: vec![(
            "serial".to_owned(),
            "guest log: its serial is C02FDGY9PN5T\n".to_owned(),
        )],
        roots: Vec::new(),
    };

    let bundle = build_bundle(&input);
    assert!(
        !contains_bytes(&bundle, "C02FDGY9PN5T"),
        "bundle must not contain the serial value"
    );
    let parsed = parse_zip(&bundle);
    let mut found_redacted_phrase = false;
    for entry in &parsed {
        assert!(
            !contains_bytes(&entry.body, "C02FDGY9PN5T"),
            "entry {} must not contain the serial value",
            entry.name
        );
        if String::from_utf8_lossy(&entry.body).contains("its serial is <redacted>") {
            found_redacted_phrase = true;
        }
    }
    assert!(
        found_redacted_phrase,
        "an entry must keep the redacted phrase"
    );
}

#[test]
fn redact_json_replaces_sensitive_keys_recursively() {
    let mut value = serde_json::json!({
        "outer": {
            "api_token": "abc",
            "count": 3,
            "session": {"cookie": "xyz"}
        },
        "list": [
            {"password": "pw"},
            {"nested": {"serial": "sn", "machine": "m1", "keep": "yes"}}
        ],
        "token": {"whole": "value"},
        "name": "keep"
    });
    redact_json(&mut value);
    assert_eq!(value["outer"]["api_token"], "<redacted>");
    assert_eq!(value["outer"]["count"], 3);
    assert_eq!(value["outer"]["session"]["cookie"], "<redacted>");
    assert_eq!(value["list"][0]["password"], "<redacted>");
    assert_eq!(value["list"][1]["nested"]["serial"], "<redacted>");
    assert_eq!(value["list"][1]["nested"]["machine"], "<redacted>");
    assert_eq!(value["list"][1]["nested"]["keep"], "yes");
    assert_eq!(value["token"], "<redacted>");
    assert_eq!(value["name"], "keep");
}

#[test]
fn tail_text_keeps_short_and_exact_inputs() {
    assert_eq!(tail_text("short\n", 100), "short\n");
    assert_eq!(tail_text("12345", 5), "12345");
    assert_eq!(tail_text("", 0), "");
}

#[test]
fn tail_text_truncates_on_line_boundaries_within_size_bound() {
    let mut input = String::new();
    for index in 0..100 {
        input.push_str(&format!("line-{index:03}\n"));
    }
    let max_bytes = 90;
    let output = tail_text(&input, max_bytes);
    assert!(output.len() <= max_bytes + TRUNCATION_MARKER.len());
    assert!(output.contains(TRUNCATION_MARKER));

    let marker_at = output.find(TRUNCATION_MARKER).expect("marker present");
    let head = &output[..marker_at];
    let tail = &output[marker_at + TRUNCATION_MARKER.len()..];
    assert!(!head.is_empty());
    assert!(!tail.is_empty());
    assert!(input.starts_with(head), "head must be a whole-line prefix");
    assert!(input.ends_with(tail), "tail must be a whole-line suffix");
    assert!(head.ends_with('\n'));
    let tail_start = input.len() - tail.len();
    assert!(tail_start == 0 || input.as_bytes()[tail_start - 1] == b'\n');
    assert!(
        head.len() + tail.len() < input.len(),
        "middle must be omitted"
    );
}

#[test]
fn tail_text_handles_long_lines_unicode_and_zero_budget() {
    let long_line = "a".repeat(500);
    assert_eq!(tail_text(&long_line, 100), TRUNCATION_MARKER);
    assert_eq!(tail_text("anything", 0), TRUNCATION_MARKER);

    let mut unicode = String::new();
    for index in 0..80 {
        unicode.push_str(&format!("café line {index}\n"));
    }
    let output = tail_text(&unicode, 100);
    assert!(output.len() <= 100 + TRUNCATION_MARKER.len());
    let marker_at = output.find(TRUNCATION_MARKER).expect("marker present");
    let head = &output[..marker_at];
    let tail = &output[marker_at + TRUNCATION_MARKER.len()..];
    assert!(unicode.starts_with(head));
    assert!(unicode.ends_with(tail));
    assert!(head.is_empty() || head.ends_with('\n'));
}

#[test]
fn analyze_logs_reports_each_code_once_in_fixed_order() {
    let logs = vec![
        (
            "a.log".to_owned(),
            "low: out of memory\nwhpx failed with invalid parameter\n\
             qmp channel closed\nLimit-HostMemory refused\ncannot allocate again"
                .to_owned(),
        ),
        (
            "b.log".to_owned(),
            "device lost and vkerror_device_lost again".to_owned(),
        ),
        ("c.log".to_owned(), "No physical device found".to_owned()),
    ];
    let findings = analyze_logs(&logs);
    let codes: Vec<&str> = findings
        .iter()
        .map(|line| line.split(':').next().unwrap_or_default())
        .collect();
    assert_eq!(
        codes,
        vec![
            "GPU_DEVICE_LOST",
            "GPU_VULKAN_FLOOR",
            "WHPX_UNAVAILABLE",
            "QMP_CLOSED",
            "HOST_MEMORY_LIMIT",
            "LOW_MEMORY_HINT"
        ]
    );
    assert!(findings.iter().all(|line| line.contains(": ")));
}

#[test]
fn analyze_logs_reports_host_memory_limit_for_token_and_display_forms() {
    // Detail-line token (`Limit-HostMemory`, `Limit(HostMemory { ... })`
    // in Debug spelling): reported as HOST_MEMORY_LIMIT, on its own.
    let token = vec![(
        "qemu.log".to_owned(),
        "warn: Limit-HostMemory { held: 4096, len: 8192, limit: 16384 }".to_owned(),
    )];
    let findings = analyze_logs(&token);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].starts_with("HOST_MEMORY_LIMIT:"));
    assert!(
        findings[0].contains("guest RAM") && findings[0].contains("raising the VM's RAM"),
        "{}",
        findings[0]
    );

    // The token alongside a low-memory form reports both, in fixed
    // order (host-memory limit first) -- not only LOW_MEMORY_HINT.
    let both = vec![(
        "qemu.log".to_owned(),
        "out-of-host-memory; Limit-HostMemory refused".to_owned(),
    )];
    let findings = analyze_logs(&both);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings[0].starts_with("HOST_MEMORY_LIMIT:"));
    assert!(findings[1].starts_with("LOW_MEMORY_HINT:"));

    // Display sentence: both halves of the refusal wording, no token.
    let display = vec![(
        "qemu.log".to_owned(),
        "the runtime holds 4096 bytes of host memory, and 8192 more \
         would pass the consumer's limit of 16384"
            .to_owned(),
    )];
    let findings = analyze_logs(&display);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].starts_with("HOST_MEMORY_LIMIT:"));
}

#[test]
fn analyze_logs_reports_low_memory_for_os_oom_forms() {
    for trigger in [
        "out-of-host-memory",
        "outofmemory",
        "error_out_of_host_memory",
        "calls answered as when memory runs out",
        "out of memory",
        "cannot allocate",
    ] {
        let logs = vec![("qemu.log".to_owned(), format!("engine: {trigger}"))];
        let findings = analyze_logs(&logs);
        assert_eq!(findings.len(), 1, "{trigger}: {findings:?}");
        assert!(
            findings[0].starts_with("LOW_MEMORY_HINT:"),
            "{trigger}: {}",
            findings[0]
        );
    }
}

#[test]
fn analyze_logs_ignores_counts_telemetry_codes() {
    // Counts telemetry alone is not a failure signature.
    let logs = vec![(
        "qemu.log".to_owned(),
        "rt-host-bytes-most 123\nrt-submit-barriers 4\n\
         rt-idle-frees-host 2\nrt-refused-limit 1"
            .to_owned(),
    )];
    assert!(analyze_logs(&logs).is_empty());
}

#[test]
fn analyze_logs_ignores_precision_lines_for_graphics_floor() {
    let excluded = vec![(
        "x.log".to_owned(),
        "precision report: no physical device and below the floor".to_owned(),
    )];
    assert!(analyze_logs(&excluded).is_empty());

    let included = vec![(
        "x.log".to_owned(),
        "precision report: no physical device\nINCOMPATIBLE DRIVER".to_owned(),
    )];
    let findings = analyze_logs(&included);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].starts_with("GPU_VULKAN_FLOOR:"));
}

#[test]
fn analyze_logs_returns_empty_when_nothing_matches() {
    assert!(analyze_logs(&[]).is_empty());
    let logs = vec![("a.log".to_owned(), "ordinary startup complete".to_owned())];
    assert!(analyze_logs(&logs).is_empty());
}

#[test]
fn build_bundle_contains_expected_entries_without_secrets_or_roots() {
    let root = "C:\\Users\\alice\\PrivateApp".to_owned();
    let input = DiagnosticsInput {
        generated_at_unix: 1_700_000_000,
        app_version: "9.9.9-test".to_owned(),
        host: HostSummary::default(),
        config_json: Some(serde_json::json!({
            "api_token": "TOPSECRETVALUE",
            "nested": {
                "path": "C:\\Users\\alice\\PrivateApp\\vm.json",
                "serial": "SERIALSECRET"
            },
            "keep": "yes"
        })),
        doctor_findings: vec![format!(
            "doctor saw {root}\\thing and Bearer BEARERSECRET123"
        )],
        logs: vec![(
            "app".to_owned(),
            format!(
                "device lost at {root}\\vms\\x\nBearer LOGSECRET123456\n\
                 serial=LOGSECRETSERIAL\nplain tail line\n"
            ),
        )],
        roots: vec![root.clone()],
    };

    let bundle = build_bundle(&input);
    // Deterministic: the same input always produces the same bytes.
    assert_eq!(build_bundle(&input), bundle);
    for secret in [
        "TOPSECRETVALUE",
        "SERIALSECRET",
        "BEARERSECRET123",
        "LOGSECRET123456",
        "LOGSECRETSERIAL",
        "alice",
        "PrivateApp",
    ] {
        assert!(
            !contains_bytes(&bundle, secret),
            "bundle must not contain {secret}"
        );
    }
    assert!(!contains_bytes(&bundle, &root.replace('\\', "/")));

    let parsed = parse_zip(&bundle);
    assert_eq!(
        entry_names(&parsed),
        vec![
            "summary.txt",
            "doctor.txt",
            "findings.txt",
            "vm.json",
            "logs/app.log"
        ]
    );

    let summary = String::from_utf8_lossy(&parsed[0].body).into_owned();
    assert!(summary.contains("app_version: 9.9.9-test"));
    assert!(summary.contains("generated_at_unix: 1700000000"));
    assert!(summary.contains("entries: 5"));
    assert!(summary.contains(&format!("bundle_bytes: {}", bundle.len())));
    assert!(summary.contains("GPU_DEVICE_LOST:"));
    assert!(summary.contains("Bearer <redacted>"));
    assert!(summary.contains("<path>"));

    let doctor = String::from_utf8_lossy(&parsed[1].body).into_owned();
    assert!(doctor.contains("Bearer <redacted>"));
    assert!(doctor.contains("<path>"));

    let findings = String::from_utf8_lossy(&parsed[2].body).into_owned();
    assert!(findings.contains("GPU_DEVICE_LOST:"));

    let vm_json = String::from_utf8_lossy(&parsed[3].body).into_owned();
    assert!(vm_json.contains("\"keep\": \"yes\""));
    assert!(vm_json.contains("<redacted>"));
    assert!(vm_json.contains("<path>"));

    let log_body = String::from_utf8_lossy(&parsed[4].body).into_owned();
    assert!(log_body.contains("Bearer <redacted>"));
    assert!(log_body.contains("serial=<redacted>"));
    assert!(log_body.contains("plain tail line"));
}

#[test]
fn write_export_creates_parent_dirs_and_round_trips_through_parse_zip() {
    let directory = tempfile::tempdir().expect("temp dir");
    let target = directory.path().join("nested/deep/bundle.zip");
    let written = write_export(
        directory.path(),
        &target,
        1_700_000_000,
        vec![String::from("finding one")],
        vec![(String::from("qemu"), String::from("log line\n"))],
        Some(serde_json::json!({ "keep": "yes" })),
    )
    .expect("write export");
    let bytes = std::fs::read(&target).expect("read export");
    assert_eq!(written, bytes.len(), "the returned count is the file size");

    let parsed = parse_zip(&bytes);
    assert_eq!(
        entry_names(&parsed),
        vec![
            "summary.txt",
            "doctor.txt",
            "findings.txt",
            "vm.json",
            "logs/qemu.log"
        ]
    );
    let vm_json = String::from_utf8_lossy(&parsed[3].body).into_owned();
    assert!(vm_json.contains("\"keep\": \"yes\""), "{vm_json}");
    let log_body = String::from_utf8_lossy(&parsed[4].body).into_owned();
    assert!(log_body.contains("log line"), "{log_body}");
}

#[test]
fn build_bundle_detailed_entries_match_the_zip_and_stay_deterministic() {
    let input = DiagnosticsInput {
        generated_at_unix: 1_700_000_000,
        app_version: "9.9.9-test".to_owned(),
        host: HostSummary::default(),
        config_json: Some(serde_json::json!({ "keep": "yes" })),
        doctor_findings: vec![String::from("[ok] host: fine")],
        logs: vec![(
            "qemu".to_owned(),
            "device lost here\nordinary line\n".to_owned(),
        )],
        roots: vec![String::from("C:\\Users\\alice\\PrivateApp")],
    };

    let (bundle, entries) = build_bundle_detailed(&input);
    // The detailed bytes are the plain builder's bytes, every time.
    assert_eq!(bundle, build_bundle(&input));
    assert_eq!(
        build_bundle_detailed(&input),
        (bundle.clone(), entries.clone())
    );

    let parsed = parse_zip(&bundle);
    assert_eq!(parsed.len(), entries.len());
    for (parsed_entry, info) in parsed.iter().zip(entries.iter()) {
        assert_eq!(parsed_entry.name, info.name);
        assert_eq!(parsed_entry.body.len() as u64, info.size);
    }
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "summary.txt",
            "doctor.txt",
            "findings.txt",
            "vm.json",
            "logs/qemu.log"
        ]
    );
}

#[test]
fn write_export_detailed_outcome_matches_the_written_archive() {
    let directory = tempfile::tempdir().expect("temp dir");
    let target = directory.path().join("reports/bundle.zip");
    let outcome = write_export_detailed(
        directory.path(),
        &target,
        1_700_000_000,
        vec![String::from("finding one")],
        vec![(
            String::from("qemu"),
            String::from("device lost: serial is C02FDGY9PN5T token=TOPSECRETVALUE99\nplain\n"),
        )],
        Some(serde_json::json!({ "keep": "yes" })),
    )
    .expect("write detailed export");

    let bytes = std::fs::read(&target).expect("read export");
    assert_eq!(outcome.path, target);
    assert_eq!(outcome.bytes, bytes.len() as u64);
    // write_export stays a byte-identical thin wrapper.
    let plain_target = directory.path().join("reports/plain.zip");
    let plain_bytes = write_export(
        directory.path(),
        &plain_target,
        1_700_000_000,
        vec![String::from("finding one")],
        vec![(
            String::from("qemu"),
            String::from("device lost: serial is C02FDGY9PN5T token=TOPSECRETVALUE99\nplain\n"),
        )],
        Some(serde_json::json!({ "keep": "yes" })),
    )
    .expect("write plain export");
    assert_eq!(plain_bytes, bytes.len());
    assert_eq!(std::fs::read(&plain_target).expect("read plain"), bytes);

    let parsed = parse_zip(&bytes);
    let zip_names: Vec<&str> = entry_names(&parsed);
    let info_names: Vec<&str> = outcome
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(zip_names, info_names);
    for (parsed_entry, info) in parsed.iter().zip(outcome.entries.iter()) {
        assert_eq!(parsed_entry.body.len() as u64, info.size);
    }

    let summary_in_zip = String::from_utf8_lossy(&parsed[0].body).into_owned();
    assert_eq!(outcome.summary_text, summary_in_zip);
    assert!(outcome.summary_text.contains("entries: 5"));

    // The signature line carried a serial phrase and a token: the
    // finding's detail must show the redactions, never the secrets.
    assert_eq!(outcome.log_findings.len(), 1);
    let finding = &outcome.log_findings[0];
    assert_eq!(finding.code, "GPU_DEVICE_LOST");
    assert!(finding.detail.contains("device lost"), "{}", finding.detail);
    assert!(finding.detail.contains("<redacted>"), "{}", finding.detail);
    assert!(
        !finding.detail.contains("C02FDGY9PN5T"),
        "{}",
        finding.detail
    );
    assert!(
        !finding.detail.contains("TOPSECRETVALUE99"),
        "{}",
        finding.detail
    );
    assert!(!outcome.summary_text.contains("TOPSECRETVALUE99"));
}

#[test]
fn summary_for_clipboard_redacts_secrets_and_roots() {
    let text = "serial is C02FDGY9PN5T token=TOPSECRETVALUE99 \
                at C:\\Users\\alice\\PrivateApp\\reports\\x.zip";
    let copied = summary_for_clipboard(text, &[String::from("C:\\Users\\alice\\PrivateApp")]);
    assert!(!copied.contains("C02FDGY9PN5T"), "{copied}");
    assert!(!copied.contains("TOPSECRETVALUE99"), "{copied}");
    assert!(!copied.contains("alice"), "{copied}");
    assert!(copied.contains("<redacted>"), "{copied}");
    assert!(copied.contains("<path>"), "{copied}");
}

#[test]
fn build_bundle_without_config_uses_findings_fallback() {
    let input = DiagnosticsInput {
        generated_at_unix: 42,
        app_version: "1.0.0".to_owned(),
        host: HostSummary::default(),
        config_json: None,
        doctor_findings: Vec::new(),
        logs: Vec::new(),
        roots: Vec::new(),
    };
    let bundle = build_bundle(&input);
    let parsed = parse_zip(&bundle);
    assert_eq!(
        entry_names(&parsed),
        vec!["summary.txt", "doctor.txt", "findings.txt"]
    );
    let findings = String::from_utf8_lossy(&parsed[2].body).into_owned();
    assert_eq!(findings, "no known signatures matched");
}

#[test]
fn log_paths_match_collect_logs_locations() {
    let root = std::path::Path::new("portable");
    let paths = log_paths(root, "macos-tahoe");
    assert_eq!(
        paths.vm_launch,
        root.join("vms").join("macos-tahoe").join("vm-launch.log")
    );
    assert_eq!(
        paths.qemu,
        root.join("reims-ctl")
            .join("vms")
            .join("macos-tahoe")
            .join("logs")
            .join("qemu.log")
    );
    assert_eq!(
        paths.serial,
        root.join("reims-ctl")
            .join("vms")
            .join("macos-tahoe")
            .join("logs")
            .join("serial.log")
    );
}

#[test]
fn collect_logs_reads_the_logs_segment_in_order() {
    let directory = tempfile::tempdir().expect("temp dir");
    let paths = log_paths(directory.path(), "testvm");
    for (path, text) in [
        (&paths.vm_launch, "launch output"),
        (&paths.qemu, "qemu output"),
        (&paths.serial, "serial output"),
    ] {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("log parent");
        }
        std::fs::write(path, text).expect("seed log");
    }
    let logs = collect_logs(directory.path(), "testvm");
    let names: Vec<&str> = logs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["vm-launch", "qemu", "serial"]);
    assert_eq!(logs[1].1, "qemu output");
}

#[test]
fn initial_tail_aligns_to_a_line_boundary_and_reads_the_end() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("qemu.log");
    std::fs::write(&path, "first line\nsecond line\nthird\n").expect("seed");
    // Window starts mid-"first line": the partial line is dropped.
    let read = initial_tail(&path, 20);
    assert_eq!(read.file_size, 29);
    assert_eq!(String::from_utf8_lossy(&read.bytes), "second line\nthird\n");
    assert_eq!(read.start + read.bytes.len() as u64, read.file_size);

    let whole = initial_tail(&path, 4096);
    assert_eq!(whole.start, 0);
    assert_eq!(whole.bytes.len(), 29);

    let missing = initial_tail(&directory.path().join("nope.log"), 4096);
    assert_eq!(missing.file_size, 0);
    assert!(missing.bytes.is_empty());
}

#[test]
fn tail_chunk_reads_from_offset_capped_and_reports_size() {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("qemu.log");
    std::fs::write(&path, b"abcdefghij").expect("seed");
    let read = tail_chunk(&path, 4, 3);
    assert_eq!(read.bytes, b"efg");
    assert_eq!(read.file_size, 10);
    let past_end = tail_chunk(&path, 10, 3);
    assert!(past_end.bytes.is_empty());
    assert_eq!(past_end.file_size, 10);
    let missing = tail_chunk(&directory.path().join("nope.log"), 5, 3);
    assert_eq!(missing.file_size, 0);
    assert!(missing.bytes.is_empty());
}

/// The summary carries the host facts triage needs: OS, architecture,
/// session, monitor count and locale, one line each.
#[test]
fn summary_records_the_host_facts() {
    let input = DiagnosticsInput {
        generated_at_unix: 1,
        app_version: "9.9.9-test".to_owned(),
        host: HostSummary {
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            session: "wayland".to_owned(),
            monitors: 2,
            locale: "ru".to_owned(),
        },
        config_json: None,
        doctor_findings: Vec::new(),
        logs: Vec::new(),
        roots: Vec::new(),
    };

    let entry = build_summary(&input, 3, 100, "none");
    let text = String::from_utf8_lossy(&entry.body);
    for expected in [
        "host_os: linux",
        "host_arch: x86_64",
        "session: wayland",
        "monitors: 2",
        "locale: ru",
    ] {
        assert!(text.contains(expected), "{expected} missing from: {text}");
    }
}
