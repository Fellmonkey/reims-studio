//! Host-drag token tests: the persistent token both the bridge and the
//! engine start env share for the live host-drag route.

/// Asserts the token shape both bridge config and start env rely
/// on: 32 random bytes rendered as 64 lowercase hex characters.
fn assert_host_drag_token_shape(token: &str) {
    assert_eq!(token.len(), 64, "32 bytes as hex: {token}");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{token} is not lowercase hex"
    );
}

#[test]
fn host_drag_token_reuses_the_persisted_file_across_loads() {
    use super::{HOST_DRAG_TOKEN_FILE, host_drag_token};

    let directory = tempfile::tempdir().expect("temp dir");
    let vm_dir = directory.path().join("vms").join("testvm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    // A token file left behind by a previous GUI process (trailing
    // newline included, as an editor would leave it): two
    // independent loads — the restarted bridge and the start env —
    // must hand back exactly it, never a fresh secret.
    let persisted = "0123456789abcdef".repeat(4);
    std::fs::write(vm_dir.join(HOST_DRAG_TOKEN_FILE), format!("{persisted}\n"))
        .expect("seed token file");

    assert_eq!(host_drag_token(&vm_dir), persisted);
    assert_eq!(host_drag_token(&vm_dir), persisted);
    // A valid file is read-only for this mechanism: never rewritten.
    assert_eq!(
        std::fs::read_to_string(vm_dir.join(HOST_DRAG_TOKEN_FILE)).expect("read back"),
        format!("{persisted}\n")
    );
}

#[test]
fn host_drag_token_creates_a_missing_file_once_and_reuses_it() {
    use super::{HOST_DRAG_TOKEN_FILE, host_drag_token};

    let directory = tempfile::tempdir().expect("temp dir");
    // The VM folder itself does not exist yet (first bridge start
    // or first engine start for this VM): load-or-create makes it.
    let vm_dir = directory.path().join("vms").join("testvm");

    let first = host_drag_token(&vm_dir);
    assert_host_drag_token_shape(&first);
    let path = vm_dir.join(HOST_DRAG_TOKEN_FILE);
    assert_eq!(
        std::fs::read_to_string(&path).expect("token file created"),
        first,
        "the minted token is the one on disk"
    );
    #[cfg(unix)]
    crate::test_support::assert_owner_only(&path);
    // The next load (a restarted GUI, or the other handshake half)
    // reuses the file instead of minting again.
    assert_eq!(host_drag_token(&vm_dir), first);
    assert_eq!(
        std::fs::read_to_string(&path).expect("token file"),
        first,
        "still the same bytes: created once, then only read"
    );
}

#[test]
fn host_drag_token_regenerates_an_empty_or_garbage_file() {
    use super::{HOST_DRAG_TOKEN_FILE, host_drag_token};

    // Empty, whitespace-only, truncated, and outright garbage all
    // count as "no usable token": each is replaced by a fresh valid
    // one, persisted, and then reused like any minted token.
    for (index, garbage) in ["", "  \n", "abc123", "not-a-token!!"].iter().enumerate() {
        let directory = tempfile::tempdir().expect("temp dir");
        let vm_dir = directory.path().join("vms").join(format!("testvm{index}"));
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let path = vm_dir.join(HOST_DRAG_TOKEN_FILE);
        std::fs::write(&path, garbage).expect("seed corrupt token file");

        let regenerated = host_drag_token(&vm_dir);
        assert_host_drag_token_shape(&regenerated);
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
            host_drag_token(&vm_dir),
            regenerated,
            "and reused from then on"
        );
    }
}
