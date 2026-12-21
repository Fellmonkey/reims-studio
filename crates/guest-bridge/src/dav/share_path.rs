//! On-disk containment for share paths: lexical resolution cannot see
//! links, so every guest-controlled path that reaches the filesystem is
//! checked against the share root here.

/// Rejects a lexically resolved share path whose on-disk spelling escapes
/// the share root through a symlink or junction.
///
/// `resolve_share_path` is lexical by design (PUT/DELETE targets need not
/// exist), but the filesystem still resolves links: `share/link -> outside`
/// would turn every later `open`/`create`/`remove` into an operation on the
/// link target. The deepest existing ancestor is canonicalized and must stay
/// under the canonical root; for write requests every existing component is
/// additionally required not to be a link at all, so a write can never be
/// redirected even to another place inside the share. Dangling links fail
/// closed (they cannot be canonicalized).
///
/// This is a check-then-use guard: a link created between the check and the
/// operation is not caught. The share is only mutated by this server, so the
/// remaining window is documented rather than eliminated here.
pub(crate) async fn ensure_share_containment(
    root: &std::path::Path,
    path: &std::path::Path,
    for_write: bool,
) -> Result<(), String> {
    let canonical_root = match tokio::fs::canonicalize(root).await {
        Ok(root) => root,
        // Nothing exists below a missing root yet, and the root itself is
        // host configuration, not guest input: there is no link to escape.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(String::from("share root unavailable")),
    };
    let mut existing = path;
    loop {
        match tokio::fs::symlink_metadata(existing).await {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                existing = existing
                    .parent()
                    .ok_or_else(|| String::from("unsafe path"))?;
            }
            Err(_) => return Err(String::from("unsafe path")),
        }
    }
    let canonical = tokio::fs::canonicalize(existing)
        .await
        .map_err(|_| String::from("unsafe path"))?;
    if !canonical.starts_with(&canonical_root) {
        return Err(String::from("unsafe path"));
    }
    if for_write {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| String::from("unsafe path"))?;
        let mut current = root.to_path_buf();
        for component in relative.components() {
            current.push(component);
            match tokio::fs::symlink_metadata(&current).await {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(String::from("unsafe path"));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ensure_share_containment;

    #[tokio::test]
    async fn share_containment_refuses_links_that_escape_the_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::write(outside.join("secret.txt"), b"secret").expect("secret");
        let link = root.join("link");
        if !reims_testkit::make_symlink(&outside, &link) {
            return;
        }
        assert!(
            ensure_share_containment(&root, &link.join("secret.txt"), false)
                .await
                .is_err(),
            "reading through an escaping link must be refused"
        );
        assert!(
            ensure_share_containment(&root, &link.join("new.txt"), true)
                .await
                .is_err(),
            "writing through an escaping link must be refused"
        );
    }

    #[tokio::test]
    async fn share_containment_allows_reads_through_inside_links_but_never_writes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        let inner = root.join("inner");
        std::fs::create_dir_all(&inner).expect("inner");
        std::fs::write(inner.join("file.txt"), b"data").expect("file");
        let link = root.join("alias");
        if !reims_testkit::make_symlink(&inner, &link) {
            return;
        }
        assert!(
            ensure_share_containment(&root, &link.join("file.txt"), false)
                .await
                .is_ok(),
            "a link that stays inside may be read"
        );
        assert!(
            ensure_share_containment(&root, &link.join("file.txt"), true)
                .await
                .is_err(),
            "a write must never go through a link"
        );
    }

    #[tokio::test]
    async fn share_containment_accepts_missing_targets_and_refuses_dangling_links() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        std::fs::create_dir_all(&root).expect("root");
        assert!(
            ensure_share_containment(&root, &root.join("a").join("b.txt"), true)
                .await
                .is_ok(),
            "a missing path under the root is a valid PUT/MKCOL target"
        );
        let link = root.join("dangling");
        if reims_testkit::make_symlink(&root.join("missing"), &link) {
            assert!(
                ensure_share_containment(&root, &link.join("x"), false)
                    .await
                    .is_err(),
                "a dangling link fails closed"
            );
        }
    }

    /// The lexical resolver and the on-disk guard are separate layers: a
    /// plain relative path is the only thing the resolver lets through,
    /// and the guard then accepts it when no link is involved.
    #[tokio::test]
    async fn share_containment_accepts_a_plain_existing_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        std::fs::create_dir_all(root.join("sub")).expect("sub");
        std::fs::write(root.join("sub").join("ok.txt"), b"ok").expect("file");
        assert!(
            ensure_share_containment(&root, &root.join("sub").join("ok.txt"), true)
                .await
                .is_ok()
        );
    }
}
