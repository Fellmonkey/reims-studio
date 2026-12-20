//! Host-drop tests: the persistent drop token, per-file staging and the
//! staged-drop handler. Split out of `tests.rs` to keep both files
//! reviewable (and under the production-line ratchet).

/// Asserts the token shape both bridge config and start env rely
/// on: 32 random bytes rendered as 64 lowercase hex characters.
fn assert_host_drop_token_shape(token: &str) {
    assert_eq!(token.len(), 64, "32 bytes as hex: {token}");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{token} is not lowercase hex"
    );
}

#[test]
fn host_drop_token_reuses_the_persisted_file_across_loads() {
    use super::{HOST_DROP_TOKEN_FILE, host_drop_token};

    let directory = tempfile::tempdir().expect("temp dir");
    let vm_dir = directory.path().join("vms").join("testvm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    // A token file left behind by a previous GUI process (trailing
    // newline included, as an editor would leave it): two
    // independent loads — the restarted bridge and the start env —
    // must hand back exactly it, never a fresh secret.
    let persisted = "0123456789abcdef".repeat(4);
    std::fs::write(vm_dir.join(HOST_DROP_TOKEN_FILE), format!("{persisted}\n"))
        .expect("seed token file");

    assert_eq!(host_drop_token(&vm_dir), persisted);
    assert_eq!(host_drop_token(&vm_dir), persisted);
    // A valid file is read-only for this mechanism: never rewritten.
    assert_eq!(
        std::fs::read_to_string(vm_dir.join(HOST_DROP_TOKEN_FILE)).expect("read back"),
        format!("{persisted}\n")
    );
}

#[test]
fn host_drop_token_creates_a_missing_file_once_and_reuses_it() {
    use super::{HOST_DROP_TOKEN_FILE, host_drop_token};

    let directory = tempfile::tempdir().expect("temp dir");
    // The VM folder itself does not exist yet (first bridge start
    // or first engine start for this VM): load-or-create makes it.
    let vm_dir = directory.path().join("vms").join("testvm");

    let first = host_drop_token(&vm_dir);
    assert_host_drop_token_shape(&first);
    let path = vm_dir.join(HOST_DROP_TOKEN_FILE);
    assert_eq!(
        std::fs::read_to_string(&path).expect("token file created"),
        first,
        "the minted token is the one on disk"
    );
    #[cfg(unix)]
    crate::test_support::assert_owner_only(&path);
    // The next load (a restarted GUI, or the other handshake half)
    // reuses the file instead of minting again.
    assert_eq!(host_drop_token(&vm_dir), first);
    assert_eq!(
        std::fs::read_to_string(&path).expect("token file"),
        first,
        "still the same bytes: created once, then only read"
    );
}

#[test]
fn host_drop_token_regenerates_an_empty_or_garbage_file() {
    use super::{HOST_DROP_TOKEN_FILE, host_drop_token};

    // Empty, whitespace-only, truncated, and outright garbage all
    // count as "no usable token": each is replaced by a fresh valid
    // one, persisted, and then reused like any minted token.
    for (index, garbage) in ["", "  \n", "abc123", "not-a-token!!"].iter().enumerate() {
        let directory = tempfile::tempdir().expect("temp dir");
        let vm_dir = directory.path().join("vms").join(format!("testvm{index}"));
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let path = vm_dir.join(HOST_DROP_TOKEN_FILE);
        std::fs::write(&path, garbage).expect("seed corrupt token file");

        let regenerated = host_drop_token(&vm_dir);
        assert_host_drop_token_shape(&regenerated);
        assert_ne!(
            regenerated,
            garbage.trim(),
            "garbage is not kept as a token"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("rewritten token file"),
            regenerated,
            "the regenerated token is persisted"
        );
        assert_eq!(
            host_drop_token(&vm_dir),
            regenerated,
            "and reused from then on"
        );
    }
}

#[test]
fn mixed_drop_stages_the_valid_file_and_returns_the_failure() {
    use super::stage_dropped_files;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let source = directory.path().join("report.txt");
    std::fs::write(&source, b"hello").expect("source file");
    let missing = directory.path().join("gone.txt");
    let stage_dir = directory.path().join("stage");

    let outcome = stage_dropped_files(
        &[source.display().to_string(), missing.display().to_string()],
        &stage_dir,
        &tr,
    );

    // The payload carries exactly the staged valid file...
    assert_eq!(
        outcome.files,
        vec![stage_dir.join("incoming").join("report.txt")]
    );
    // ...and the missing one comes back as a named failure
    // instead of vanishing from the batch.
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].name, "gone.txt");
    assert!(
        outcome.failures[0].error.contains("gone.txt"),
        "{}",
        outcome.failures[0].error
    );
}

#[test]
fn all_valid_drop_stages_everything_without_failures() {
    use super::stage_dropped_files;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let directory = tempfile::tempdir().expect("temp dir");
    let mut paths = Vec::new();
    for name in ["a.txt", "b.txt"] {
        let source = directory.path().join(name);
        std::fs::write(&source, b"x").expect("source file");
        paths.push(source.display().to_string());
    }
    let stage_dir = directory.path().join("stage");

    let outcome = stage_dropped_files(&paths, &stage_dir, &tr);

    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(outcome.files.len(), 2, "{:?}", outcome.files);
}

#[test]
fn host_drop_partial_stage_delivers_and_warns_about_the_failure() {
    use crate::Message;
    use crate::test_support::host_drop_ready_studio;
    use crate::update;

    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = host_drop_ready_studio(directory.path());
    let _ = update(
        &mut studio,
        Message::HostDropStaged {
            pre_click: None,
            result: Ok(crate::bridge::StagedDrop {
                files: vec![std::path::PathBuf::from(
                    "share/.host-drop/1/incoming/report.txt",
                )],
                failures: vec![crate::bridge::DroppedFileFailure {
                    name: String::from("gone.txt"),
                    error: String::from("gone.txt no longer exists"),
                }],
            }),
        },
    );
    // The valid file still sends...
    assert!(
        studio.bridge.frontmost_write_pending,
        "a partial batch delivers its staged files"
    );
    // ...and the failure is not silent: a warning toast naming
    // it plus a log line carrying the reason.
    let toast = studio
        .toasts
        .items()
        .iter()
        .find(|toast| toast.description.as_deref() == Some("gone.txt"))
        .expect("partial-failure warning toast");
    assert_eq!(toast.kind, crate::ui::toast::Kind::Warning);
    assert!(toast.title.contains("was not delivered"), "{}", toast.title);
    assert!(
        studio
            .logs
            .entries()
            .any(|(line, _)| line.contains("gone.txt")),
        "the failure is logged"
    );
}
